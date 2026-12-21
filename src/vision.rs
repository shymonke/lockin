//! Camera L1 (MediaPipe Face Landmarker: BlazeFace face detector, then the mesh and blendshapes), L2 (RTMDet-tiny
//! person/phone), per-frame tracking quality, the calibration tour (calibrating and Check tracking) and the
//! dashboard preview feed. Models and camera frames stay in memory.

use crate::camera::{self, Camera, Frame};
use crate::config::{Calibration, FeatureSample, Pose};
use crate::policy::{sample_issue, select_position, CamObs, Decision, Gaze, Issue, Quality, Signals, Unsure, CAL_QUALITY};
use serde::Serialize;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tract_onnx::prelude::*;
mod status;

static FACE_DETECTOR: &[u8] = include_bytes!("../models/face_detector.onnx");
static MESH_MODEL: &[u8] = include_bytes!("../models/face_landmarks.onnx");
static BLENDSHAPES: &[u8] = include_bytes!("../models/face_blendshapes.onnx");
static RTMDET: &[u8] = include_bytes!("../models/rtmdet.onnx");

/// BlazeFace short-range input side (square, letterboxed).
const FACE_DET: usize = 128;
/// Anchors per layer group: stride 8 on a 16x16 grid (2 per cell), then three stride-16 layers on
/// 8x8 merged into one 6-per-cell group (MediaPipe `face_detection_short_range.pbtxt`).
const FACE_ANCHORS: [(usize, usize); 2] = [(8, 2), (16, 6)];
const FACE_ANCHOR_COUNT: usize = 896;
/// MediaPipe's `min_score_thresh` for the Face Landmarker detector.
const FACE_MIN_SCORE: f32 = 0.5;
/// Weighted NMS: detections overlapping the best this much are averaged into it.
const FACE_NMS_IOU: f32 = 0.3;
const MESH: usize = 256;
const MESH_POINTS: usize = 478;
const DET: usize = 416;
const COCO_PERSON: usize = 0;
const COCO_PHONE: usize = 67;

type Plan = Arc<TypedRunnableModel>;

fn load(bytes: &[u8], shape: &[usize]) -> TractResult<Plan> {
    tract_onnx::onnx()
        .model_for_read(&mut &bytes[..])?
        .with_input_fact(0, f32::fact(shape).into())?
        .into_optimized()?
        .into_runnable()
}

fn floats(t: &TValue) -> TractResult<&[f32]> {
    t.try_as_plain_ram()?.as_slice::<f32>()
}

#[derive(Clone, Copy, Debug)]
pub struct Face {
    pub score: f32,
    /// Box in normalised [0,1] frame coordinates: x, y, w, h.
    pub rect: [f32; 4],
    /// Right eye, left eye, nose tip, mouth centre in normalised frame coordinates (BlazeFace's
    /// first four keypoints; from the mesh, the iris centres, nose tip and mouth-corner midpoint).
    pub landmarks: [[f32; 2]; 4],
    aspect: f32,
}

impl Face {
    fn metric_points(&self) -> [[f32; 2]; 4] {
        self.landmarks.map(|p| [p[0] * self.aspect, p[1]])
    }

    /// Legacy pose ratios are retained so old settings and the uncalibrated fallback behave as before.
    pub fn pose(&self) -> Pose {
        let [re, le, nose, mouth] = self.metric_points();
        let eye = [(re[0] + le[0]) / 2.0, (re[1] + le[1]) / 2.0];
        let roll = (le[1] - re[1]).atan2(le[0] - re[0]);
        let rotate = |p: [f32; 2]| {
            let (s, c) = (-roll).sin_cos();
            let (x, y) = (p[0] - eye[0], p[1] - eye[1]);
            [x * c - y * s + eye[0], x * s + y * c + eye[1]]
        };
        let (re, le, nose, mouth) = (rotate(re), rotate(le), rotate(nose), rotate(mouth));
        let eye = [(re[0] + le[0]) / 2.0, (re[1] + le[1]) / 2.0];
        let mouth_y = mouth[1];
        let eye_dist = (le[0] - re[0]).abs().max(1e-4);
        Pose {
            yaw: (nose[0] - eye[0]) / eye_dist,
            pitch: (nose[1] - eye[1]) / (mouth_y - eye[1]).max(1e-4),
            area: self.rect[2] * self.rect[3],
            roll: roll.to_degrees(),
            center: [
                self.rect[0] + self.rect[2] * 0.5,
                self.rect[1] + self.rect[3] * 0.5,
            ],
            // Metric points are in frame heights (x scaled by the aspect ratio).
            gap: eye_dist,
        }
    }
}

/// BlazeFace short-range from `face_landmarker.task`, with its SSD anchors.
pub struct FaceModel {
    plan: Plan,
    /// Anchor centres in the 128x128 input, normalised.
    anchors: Vec<[f32; 2]>,
}

impl FaceModel {
    pub fn load() -> TractResult<Self> {
        let mut anchors = Vec::with_capacity(FACE_ANCHOR_COUNT);
        for (stride, per_cell) in FACE_ANCHORS {
            let cells = FACE_DET / stride;
            for y in 0..cells {
                for x in 0..cells {
                    let c = [(x as f32 + 0.5) / cells as f32, (y as f32 + 0.5) / cells as f32];
                    anchors.extend(std::iter::repeat_n(c, per_cell));
                }
            }
        }
        debug_assert_eq!(anchors.len(), FACE_ANCHOR_COUNT);
        Ok(Self { plan: load(FACE_DETECTOR, &[1, FACE_DET, FACE_DET, 3])?, anchors })
    }

    /// The most confident face, as MediaPipe's detector graph finds it: the frame letterboxed into
    /// 128x128 (RGB in -1..1), boxes decoded against the anchors, overlapping boxes averaged by
    /// score (weighted NMS), letterbox removed.
    pub fn detect(&self, f: &Frame) -> TractResult<Option<Face>> {
        let n = FACE_DET as f32;
        let (fw, fh) = (f.width as f32, f.height as f32);
        // Letterbox: the long side fills the input, the short side is centred with black bars.
        let scale = n / fw.max(fh);
        let (cw, ch) = (fw * scale / n, fh * scale / n);
        let (ox, oy) = ((1.0 - cw) * 0.5, (1.0 - ch) * 0.5);
        // A 1280-wide frame shrinks 10x: average a few points per input pixel instead of one.
        let step = 1.0 / scale;
        let taps = (step.ceil() as usize).clamp(1, 4);
        let mut data = vec![-1f32; FACE_DET * FACE_DET * 3];
        for y in 0..FACE_DET {
            let v = (y as f32 + 0.5) / n;
            if v < oy || v >= oy + ch {
                continue;
            }
            for x in 0..FACE_DET {
                let u = (x as f32 + 0.5) / n;
                if u < ox || u >= ox + cw {
                    continue;
                }
                let (sx, sy) = ((u - ox) / cw * fw, (v - oy) / ch * fh);
                let mut rgb = [0f32; 3];
                for ty in 0..taps {
                    for tx in 0..taps {
                        let dx = ((tx as f32 + 0.5) / taps as f32 - 0.5) * step;
                        let dy = ((ty as f32 + 0.5) / taps as f32 - 0.5) * step;
                        let p = sample_bilinear(f, sx + dx - 0.5, sy + dy - 0.5);
                        for c in 0..3 {
                            rgb[c] += p[c];
                        }
                    }
                }
                let k = 2.0 / (taps * taps) as f32;
                data[(y * FACE_DET + x) * 3..][..3].copy_from_slice(&rgb.map(|c| c * k - 1.0));
            }
        }
        let out = self.plan.run(tvec!(Tensor::from_shape(&[1, FACE_DET, FACE_DET, 3], &data)?.into()))?;
        // Regressors [1, 896, 16] and scores [1, 896, 1]; tf2onnx does not keep TFLite's order.
        let (mut boxes, mut logits) = (None, None);
        for t in out.iter() {
            match t.shape().last() {
                Some(16) => boxes = Some(floats(t)?),
                Some(1) => logits = Some(floats(t)?),
                _ => {}
            }
        }
        let (Some(boxes), Some(logits)) = (boxes, logits) else {
            return Err(std::io::Error::other("unexpected face detector output").into());
        };
        if boxes.len() < FACE_ANCHOR_COUNT * 16 || logits.len() < FACE_ANCHOR_COUNT {
            return Err(std::io::Error::other("unexpected face detector output").into());
        }
        // Box (x0, y0, x1, y1) and keypoints in the letterboxed input, normalised.
        let decode = |i: usize| {
            let r = &boxes[i * 16..][..16];
            let a = self.anchors[i];
            let (cx, cy) = (r[0] / n + a[0], r[1] / n + a[1]);
            let (w, h) = (r[2] / n, r[3] / n);
            let kp: [[f32; 2]; 4] = std::array::from_fn(|k| [r[4 + 2 * k] / n + a[0], r[5 + 2 * k] / n + a[1]]);
            ([cx - w / 2.0, cy - h / 2.0, cx + w / 2.0, cy + h / 2.0], kp)
        };
        let score = |i: usize| 1.0 / (1.0 + (-logits[i].clamp(-100.0, 100.0)).exp());
        let Some(best) = (0..FACE_ANCHOR_COUNT)
            .filter(|&i| score(i) >= FACE_MIN_SCORE)
            .max_by(|&a, &b| score(a).total_cmp(&score(b)))
        else {
            return Ok(None);
        };
        let (top, _) = decode(best);
        let iou = |b: &[f32; 4]| {
            let iw = (top[2].min(b[2]) - top[0].max(b[0])).max(0.0);
            let ih = (top[3].min(b[3]) - top[1].max(b[1])).max(0.0);
            let inter = iw * ih;
            let area = |r: &[f32; 4]| (r[2] - r[0]) * (r[3] - r[1]);
            inter / (area(&top) + area(b) - inter).max(1e-9)
        };
        let (mut sum_box, mut sum_kp, mut total) = ([0f32; 4], [[0f32; 2]; 4], 0f32);
        for i in (0..FACE_ANCHOR_COUNT).filter(|&i| score(i) >= FACE_MIN_SCORE) {
            let (b, kp) = decode(i);
            if iou(&b) < FACE_NMS_IOU {
                continue;
            }
            let s = score(i);
            total += s;
            for d in 0..4 {
                sum_box[d] += b[d] * s;
                sum_kp[d][0] += kp[d][0] * s;
                sum_kp[d][1] += kp[d][1] * s;
            }
        }
        // Back from the letterboxed input to frame coordinates.
        let unbox = |x: f32, y: f32| [(x - ox) / cw, (y - oy) / ch];
        let b = sum_box.map(|v| v / total);
        let [x0, y0] = unbox(b[0], b[1]);
        let [x1, y1] = unbox(b[2], b[3]);
        Ok(Some(Face {
            score: score(best),
            rect: [x0, y0, x1 - x0, y1 - y0],
            landmarks: sum_kp.map(|p| unbox(p[0] / total, p[1] / total)),
            aspect: fw / fh,
        }))
    }
}

/// One eye as the preview draws it: lid contour and iris centre in normalised frame coordinates
/// (0..1, not mirrored), iris radius in frame widths.
#[derive(Clone, Debug, Serialize)]
pub struct EyeOverlay {
    pub contour: Vec<[f32; 2]>,
    pub iris: [f32; 2],
    pub iris_r: f32,
    /// Lid gap over eye width.
    pub open: f32,
    /// Eye width, corner to corner, in camera pixels: the detail the iris reading rests on.
    pub px: f32,
}

/// What the preview draws over the picture and its readout shows. Coordinates are normalised
/// frame coordinates (0..1), not mirrored.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Overlay {
    /// Face box: x, y, w, h.
    pub face: Option<[f32; 4]>,
    /// The 478 mesh points with "Show the full face mesh" on (the detector's 4 keypoints without a
    /// mesh), else empty.
    pub landmarks: Vec<[f32; 2]>,
    /// Image-left eye (the subject's right) first.
    pub eyes: Vec<EyeOverlay>,
    /// Head yaw, pitch (positive = down), roll in degrees.
    pub head: Option<[f32; 3]>,
    /// The irises' turn in the eye, -1..1 each way (x right, y down); no head angle.
    pub gaze: Option<[f32; 2]>,
    /// Gaze yaw and pitch in degrees (head plus eyes), what the classifier steers by.
    pub gaze_deg: Option<[f32; 2]>,
    /// "screen", "book", "away", "absent", or "checking" when the look couldn't be judged (the
    /// label held); `None` without a face reading at all.
    pub label: Option<String>,
    pub confidence: f32,
    /// What decided the label and which calibrated position it used.
    pub why: Option<String>,
    /// This frame's tracking quality; `None` without a face.
    pub quality: Option<Quality>,
    /// The label was withheld because `quality` was too poor.
    pub low_quality: bool,
    pub person: Option<f32>,
    pub phone: Option<f32>,
    pub l1_ms: f32,
}

/// One preview frame: the camera picture downscaled to at most `PREVIEW_W` wide (aspect kept),
/// RGBA8 rows top-down, `width * height * 4` bytes, not mirrored.
pub struct PreviewFrame {
    pub seq: u64,
    pub rgba: Arc<Vec<u8>>,
    pub width: u32,
    pub height: u32,
    pub overlay: Overlay,
}

pub type PreviewSlot = Arc<Mutex<Option<PreviewFrame>>>;

/// Widest preview picture, pixels.
pub const PREVIEW_W: usize = 640;

#[derive(Clone)]
struct EyeMeasure {
    overlay: EyeOverlay,
    iris_x: f32,
    iris_y: f32,
}

/// Face Landmarker output for one face.
#[derive(Clone)]
pub(crate) struct Mesh {
    /// All 478 points in normalised frame coordinates (for the overlay).
    points: Vec<[f32; 2]>,
    /// Image-left eye first (the subject's right eye), then image-right.
    eyes: [EyeMeasure; 2],
    /// Yaw, pitch (positive = looking down), roll in degrees.
    head: [f32; 3],
    /// Eye-look blendshapes averaged over both eyes: horizontal (out minus in, signed so both eyes
    /// agree) and vertical (up minus down). `None` when the blendshape model was skipped.
    look: Option<[f32; 2]>,
    /// The mesh model's face presence, as a probability (over 0.5, or there is no mesh).
    presence: f32,
}

impl Mesh {
    pub(crate) fn overlays(&self) -> Vec<EyeOverlay> {
        self.eyes.iter().map(|e| e.overlay.clone()).collect()
    }

    pub(crate) fn head(&self) -> [f32; 3] {
        self.head
    }

    pub(crate) fn direction(&self) -> [f32; 2] {
        let x = (self.eyes[0].iris_x + self.eyes[1].iris_x) * 0.5;
        let y = (self.eyes[0].iris_y + self.eyes[1].iris_y) * 0.5;
        [
            ((x - 0.5) * 2.0).clamp(-1.0, 1.0),
            ((y - 0.5) * 2.0).clamp(-1.0, 1.0),
        ]
    }

    /// Face box and the detector's four keypoints (eyes = iris centres, nose tip, mouth-corner
    /// midpoint) taken from the mesh, in normalised frame coordinates.
    pub(crate) fn face_box(&self, score: f32, aspect: f32) -> Face {
        let mut min = [f32::INFINITY; 2];
        let mut max = [f32::NEG_INFINITY; 2];
        for p in &self.points {
            for d in 0..2 {
                min[d] = min[d].min(p[d]);
                max[d] = max[d].max(p[d]);
            }
        }
        Face {
            score,
            rect: [min[0], min[1], max[0] - min[0], max[1] - min[1]],
            landmarks: {
                let [rm, lm] = [61, 291].map(|i| self.points[i]);
                [self.points[468], self.points[473], self.points[1], [(rm[0] + lm[0]) * 0.5, (rm[1] + lm[1]) * 0.5]]
            },
            aspect,
        }
    }
}

/// Mesh indices for one eye: 16-point lid contour (outer corner, lower lid, inner corner, upper
/// lid), iris centre (the next four indices are the iris rim), upper and lower lid midpoints.
struct EyeIdx {
    contour: [usize; 16],
    iris: usize,
    upper: usize,
    lower: usize,
}

const EYES: [EyeIdx; 2] = [
    EyeIdx {
        contour: [33, 7, 163, 144, 145, 153, 154, 155, 133, 173, 157, 158, 159, 160, 161, 246],
        iris: 468,
        upper: 159,
        lower: 145,
    },
    EyeIdx {
        contour: [263, 249, 390, 373, 374, 380, 381, 382, 362, 398, 384, 385, 386, 387, 388, 466],
        iris: 473,
        upper: 386,
        lower: 374,
    },
];

/// Landmarks the blendshape model takes, in this order (MediaPipe `face_blendshapes_graph.cc`).
const BLENDSHAPE_INPUT: [usize; 146] = [
    0, 1, 4, 5, 6, 7, 8, 10, 13, 14, 17, 21, 33, 37, 39, 40, 46, 52, 53, 54, 55, 58, 61, 63, 65, 66, 67, 70, 78, 80,
    81, 82, 84, 87, 88, 91, 93, 95, 103, 105, 107, 109, 127, 132, 133, 136, 144, 145, 146, 148, 149, 150, 152, 153,
    154, 155, 157, 158, 159, 160, 161, 162, 163, 168, 172, 173, 176, 178, 181, 185, 191, 195, 197, 234, 246, 249, 251,
    263, 267, 269, 270, 276, 282, 283, 284, 285, 288, 291, 293, 295, 296, 297, 300, 308, 310, 311, 312, 314, 317, 318,
    321, 323, 324, 332, 334, 336, 338, 356, 361, 362, 365, 373, 374, 375, 377, 378, 379, 380, 381, 382, 384, 385, 386,
    387, 388, 389, 390, 397, 398, 400, 402, 405, 409, 415, 454, 466, 468, 469, 470, 471, 472, 473, 474, 475, 476, 477,
];
/// Blendshape output indices: eyeLook{Down,In,Out,Up}{Left,Right}.
const LOOK_DOWN: [usize; 2] = [11, 12];
const LOOK_IN: [usize; 2] = [13, 14];
const LOOK_OUT: [usize; 2] = [15, 16];
const LOOK_UP: [usize; 2] = [17, 18];

fn sample_bilinear(f: &Frame, x: f32, y: f32) -> [f32; 3] {
    let x = x.clamp(0.0, (f.width - 1) as f32);
    let y = y.clamp(0.0, (f.height - 1) as f32);
    let (x0, y0) = (x.floor() as usize, y.floor() as usize);
    let (x1, y1) = ((x0 + 1).min(f.width - 1), (y0 + 1).min(f.height - 1));
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let pixel = |px: usize, py: usize| &f.bgra[(py * f.width + px) * 4..][..3];
    let (p00, p10, p01, p11) = (pixel(x0, y0), pixel(x1, y0), pixel(x0, y1), pixel(x1, y1));
    let channel = |bgr: usize| {
        let top = p00[bgr] as f32 * (1.0 - fx) + p10[bgr] as f32 * fx;
        let bottom = p01[bgr] as f32 * (1.0 - fx) + p11[bgr] as f32 * fx;
        (top * (1.0 - fy) + bottom * fy) / 255.0
    };
    [channel(2), channel(1), channel(0)]
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn unit(v: [f32; 3]) -> [f32; 3] {
    let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-6);
    [v[0] / n, v[1] / n, v[2] / n]
}

/// Head angles from the mesh: the eye-corner line is the head's x axis, forehead-to-chin its y
/// axis. `p` is in crop pixels, where z shares x's scale; `crop_roll` is the crop's rotation.
fn head_angles(p: impl Fn(usize) -> [f32; 3], crop_roll: f32) -> [f32; 3] {
    let x = unit(sub(p(263), p(33)));
    let down = sub(p(152), p(10));
    let d = down[0] * x[0] + down[1] * x[1] + down[2] * x[2];
    let y = unit([down[0] - d * x[0], down[1] - d * x[1], down[2] - d * x[2]]);
    [
        x[2].atan2(x[0]).to_degrees(),
        y[2].atan2(y[1]).to_degrees(),
        (crop_roll + x[1].atan2(x[0])).to_degrees(),
    ]
}

fn eye_measure(
    idx: &EyeIdx,
    p: &impl Fn(usize) -> [f32; 3],
    to_frame: &impl Fn(f32, f32) -> [f32; 2],
    crop_px_to_frame_w: f32,
    frame_w: f32,
) -> Option<EyeMeasure> {
    let mut min = [f32::INFINITY; 2];
    let mut max = [f32::NEG_INFINITY; 2];
    for &i in &idx.contour {
        let q = p(i);
        for d in 0..2 {
            min[d] = min[d].min(q[d]);
            max[d] = max[d].max(q[d]);
        }
    }
    let width = (max[0] - min[0]).max(1e-3);
    let iris = p(idx.iris);
    let (upper, lower) = (p(idx.upper)[1], p(idx.lower)[1]);
    let iris_x = ((iris[0] - min[0]) / width).clamp(-0.25, 1.25);
    // Vertical displacement from the line through the eye corners, in eye-width units: the
    // corners sit on the skull, while the lids follow the eye up and down (measured from the lid
    // centre, a whole screen tour moved the reading under 1°) and the lid gap collapses in a
    // blink. The crop is rolled level, so the corner line is horizontal; the factor maps the
    // normal visible range approximately onto 0..1.
    let corners = (p(idx.contour[0])[1] + p(idx.contour[8])[1]) * 0.5;
    let iris_y = (0.5 + (iris[1] - corners) / width * 3.0).clamp(-0.25, 1.25);
    let open = ((lower - upper).abs() / width).clamp(0.0, 2.0);
    if !iris_x.is_finite() || !iris_y.is_finite() || !open.is_finite() {
        return None;
    }
    let rim: f32 = (1..5)
        .map(|k| {
            let r = p(idx.iris + k);
            (r[0] - iris[0]).hypot(r[1] - iris[1])
        })
        .sum();
    Some(EyeMeasure {
        overlay: EyeOverlay {
            contour: idx.contour.iter().map(|&i| to_frame(p(i)[0], p(i)[1])).collect(),
            iris: to_frame(iris[0], iris[1]),
            iris_r: rim / 4.0 * crop_px_to_frame_w,
            open,
            px: width * crop_px_to_frame_w * frame_w,
        },
        iris_x,
        iris_y,
    })
}

/// MediaPipe Face Landmarker: 478-point mesh (with irises) on a face crop, then 52 blendshapes
/// from a subset of those points.
pub struct MeshModel {
    mesh: Plan,
    blendshapes: Plan,
}

impl MeshModel {
    pub fn load() -> TractResult<Self> {
        Ok(Self {
            mesh: load(MESH_MODEL, &[1, MESH, MESH, 3])?,
            blendshapes: load(BLENDSHAPES, &[1, BLENDSHAPE_INPUT.len(), 2])?,
        })
    }

    /// `look` runs the blendshape model too. No live check needs it (the regions engine reads
    /// only the mesh's iris and lid points), so live checks skip it; calibration runs it (~1 ms)
    /// so saved looks keep real eye-look values, and `--diag` prints them.
    pub(crate) fn detect(&self, f: &Frame, face: &Face, look: bool) -> TractResult<Option<Mesh>> {
        let (fw, fh) = (f.width as f32, f.height as f32);
        let (re, le) = (face.landmarks[0], face.landmarks[1]);
        let roll = ((le[1] - re[1]) * fh).atan2((le[0] - re[0]) * fw);
        let center = [(face.rect[0] + face.rect[2] * 0.5) * fw, (face.rect[1] + face.rect[3] * 0.5) * fh];
        // MediaPipe's crop: the detection box squared on its long side, enlarged 1.5x, rotated level.
        let side = (face.rect[2] * fw).max(face.rect[3] * fh) * 1.5;
        if side.is_nan() || side < 16.0 || !roll.is_finite() {
            return Ok(None);
        }
        let (sn, cs) = roll.sin_cos();
        let to_px = |x: f32, y: f32| {
            let (lx, ly) = ((x / MESH as f32 - 0.5) * side, (y / MESH as f32 - 0.5) * side);
            [center[0] + lx * cs - ly * sn, center[1] + lx * sn + ly * cs]
        };
        // NHWC, RGB in 0..1.
        let mut data = vec![0f32; MESH * MESH * 3];
        for y in 0..MESH {
            for x in 0..MESH {
                let [sx, sy] = to_px(x as f32 + 0.5, y as f32 + 0.5);
                data[(y * MESH + x) * 3..][..3].copy_from_slice(&sample_bilinear(f, sx, sy));
            }
        }
        let out = self.mesh.run(tvec!(Tensor::from_shape(&[1, MESH, MESH, 3], &data)?.into()))?;
        let pts = floats(&out[0])?;
        let presence = floats(&out[1])?.first().copied().unwrap_or(f32::NEG_INFINITY);
        if pts.len() < MESH_POINTS * 3 {
            return Err(std::io::Error::other("unexpected face mesh output").into());
        }
        // Presence is a logit; below 0 the crop holds no face.
        if presence.is_nan() || presence <= 0.0 {
            return Ok(None);
        }
        let p = |i: usize| [pts[i * 3], pts[i * 3 + 1], pts[i * 3 + 2]];
        let to_frame = |x: f32, y: f32| {
            let [px, py] = to_px(x, y);
            [px / fw, py / fh]
        };
        let crop_px_to_frame_w = side / MESH as f32 / fw;
        let (Some(right), Some(left)) = (
            eye_measure(&EYES[0], &p, &to_frame, crop_px_to_frame_w, fw),
            eye_measure(&EYES[1], &p, &to_frame, crop_px_to_frame_w, fw),
        ) else {
            return Ok(None);
        };

        let look = if look {
            // The blendshape model takes the subset in frame pixels.
            let mut input = Vec::with_capacity(BLENDSHAPE_INPUT.len() * 2);
            for &i in &BLENDSHAPE_INPUT {
                input.extend(to_px(pts[i * 3], pts[i * 3 + 1]));
            }
            let out = self
                .blendshapes
                .run(tvec!(Tensor::from_shape(&[1, BLENDSHAPE_INPUT.len(), 2], &input)?.into()))?;
            let b = floats(&out[0])?;
            if b.len() < 52 {
                return Err(std::io::Error::other("unexpected blendshape output").into());
            }
            Some([
                ((b[LOOK_OUT[0]] - b[LOOK_IN[0]]) - (b[LOOK_OUT[1]] - b[LOOK_IN[1]])) * 0.5,
                ((b[LOOK_UP[0]] + b[LOOK_UP[1]]) - (b[LOOK_DOWN[0]] + b[LOOK_DOWN[1]])) * 0.5,
            ])
        } else {
            None
        };
        Ok(Some(Mesh {
            points: (0..MESH_POINTS).map(|i| to_frame(pts[i * 3], pts[i * 3 + 1])).collect(),
            eyes: [right, left],
            head: head_angles(p, roll),
            look,
            presence: 1.0 / (1.0 + (-presence.min(100.0)).exp()),
        }))
    }
}

pub(crate) fn feature_sample(face: &Face, mesh: &Mesh) -> FeatureSample {
    let h = mesh.head;
    // Skipped blendshapes (every live check) count as neutral; nothing judges by them.
    let look = mesh.look.unwrap_or([0.0; 2]);
    let p = face.pose();
    let [r, l] = &mesh.eyes;
    FeatureSample {
        values: vec![
            h[0],
            h[1],
            h[2],
            r.iris_x,
            r.iris_y,
            l.iris_x,
            l.iris_y,
            r.overlay.open,
            l.overlay.open,
            p.area,
            p.center[0],
            p.center[1],
            look[0],
            look[1],
            crate::policy::gaze_pitch(h[1], (r.iris_y + l.iris_y) * 0.5, crate::policy::DEFAULT_EYE_GAIN),
        ],
        eye_px: [r.overlay.px, l.overlay.px],
        eye_gap: p.gap,
        ..Default::default()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Objects {
    pub person: f32,
    pub phone: f32,
}

/// RTMDet-tiny (COCO), cut before NMS: per-anchor sigmoid scores for the 80 classes. Only the
/// best person and phone scores are used, so boxes are not decoded.
pub struct ObjectModel(Plan);

impl ObjectModel {
    pub fn load() -> TractResult<Self> {
        Ok(Self(load(RTMDET, &[1, 3, DET, DET])?))
    }

    pub fn detect(&self, f: &Frame) -> TractResult<Objects> {
        // MMDetection preprocessing: BGR, letterboxed top-left onto grey 114, mean/std normalised.
        const MEAN: [f32; 3] = [103.53, 116.28, 123.675];
        const STD: [f32; 3] = [57.375, 57.12, 58.395];
        const PAD: f32 = 114.0;
        let scale = (DET as f32 / f.width as f32).min(DET as f32 / f.height as f32);
        let (nw, nh) = (
            (f.width as f32 * scale) as usize,
            (f.height as f32 * scale) as usize,
        );
        let plane = DET * DET;
        let mut data = vec![0f32; 3 * plane];
        for c in 0..3 {
            data[c * plane..(c + 1) * plane].fill((PAD - MEAN[c]) / STD[c]);
        }
        for y in 0..nh {
            let sy = (y * f.height / nh).min(f.height - 1);
            for x in 0..nw {
                let sx = (x * f.width / nw).min(f.width - 1);
                let p = &f.bgra[(sy * f.width + sx) * 4..];
                let i = y * DET + x;
                for c in 0..3 {
                    data[c * plane + i] = (p[c] as f32 - MEAN[c]) / STD[c];
                }
            }
        }
        let input = Tensor::from_shape(&[1, 3, DET, DET], &data)?;
        let out = self.0.run(tvec!(input.into()))?;
        let mut o = Objects::default();
        for row in floats(&out[0])?.as_chunks::<80>().0 {
            o.person = o.person.max(row[COCO_PERSON]);
            o.phone = o.phone.max(row[COCO_PHONE]);
        }
        Ok(o)
    }
}

/// What a tour stopped by the user (Stop or Esc on its instruction card) reports.
pub const TOUR_STOPPED: &str = "Stopped before the end; nothing was changed.";

pub enum Cmd {
    /// Monitor the camera listed under `camera` (`camera::DeviceInfo::id`).
    Start { camera: String, interval: f64 },
    Stop,
    Fast(bool),
    RunL2,
    /// Live preview for the dashboard: `Some(camera)` on, `None` off.
    Preview(Option<String>),
    /// The calibrated positions (see `Settings::calibrations`).
    SetCalibration(Vec<Calibration>),
    /// `Settings::down_is_book`.
    SetDownIsBook(bool),
    /// Preview overlay carries the whole face mesh (`true`) or only the eyes.
    SetPreviewMesh(bool),
    /// A ball script started with the ball's (see `TourKind`).
    /// The tour's clock is the ball's, so both run (and hold for instructions) together. `tour`
    /// comes back on every message about it, so one the app has given up on is told apart.
    Tour { tour: u64, camera: String, kind: TourKind, clock: std::sync::Arc<crate::ball::TourClock> },
    Quit,
}

/// What a ball script is for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TourKind {
    /// `ball::TOUR`: keep its labelled looks as the camera's new positions (`Msg::Calibrated`).
    Calibrate,
    /// `ball::TOUR`: score each look against its label; nothing saved (`Msg::Checked`).
    Check,
    /// `ball::ANCHOR`: re-centre the screen map for this session (`Msg::Anchored`).
    Anchor,
}

impl TourKind {
    pub fn script(self) -> &'static [crate::ball::Cue] {
        match self {
            TourKind::Calibrate | TourKind::Check => crate::ball::TOUR,
            TourKind::Anchor => crate::ball::ANCHOR,
        }
    }
}

/// What a calibration tour saved: the sitting-up position (with the tour's check score), and the
/// leaning-back one when its looks were clear enough. `note` says why leaning back is missing,
/// names the steps whose looks were mostly left out with what to do ("Hard to read: Book (too
/// dark: add light in front of you)."), and adds the check's advice when it read under 80 %.
pub struct Toured {
    pub upright: Calibration,
    pub lean: Option<Calibration>,
    pub note: Option<String>,
}

/// What a re-centring found: where the eyes read the centre ball against where it was
/// (`measured`, monitor fractions), and the offset now applied to every look (`drift`).
/// `recalibrate`: they read too far off for a nudge to fix; nothing was changed.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Anchor {
    pub measured: [f32; 2],
    pub drift: [f32; 2],
    pub recalibrate: bool,
}

pub enum Msg {
    Obs {
        obs: CamObs,
        face: Option<Face>,
        eyes: Option<Vec<EyeOverlay>>,
        gaze: Option<(Gaze, f32)>,
        l1_ms: f32,
        l2: Option<(Objects, f32)>,
    },
    /// Calibration tour `.0` finished.
    Calibrated(u64, Result<Box<Toured>, String>),
    /// Check tracking finished: one entry per labelled cue of `ball::TOUR`.
    Checked {
        tour: u64,
        steps: Vec<CheckStep>,
        error: Option<String>,
    },
    /// Re-centring `.0` (Settings → Camera → Re-centre tracking) finished.
    Anchored(u64, Result<Anchor, String>),
    /// Tour `.0`'s clock starts now (camera open, its preflight passed): the ball starts its
    /// cues on this, so they and the labels share one clock.
    TourStarted(u64),
    Error(String),
    /// The first preview/monitoring capture that succeeded after an `Error` (shown until then).
    Recovered,
}

/// One look during Check tracking: when, what the engine said (as live checks would), and how
/// clear the frame was.
#[derive(Clone, Copy, Debug)]
pub struct CheckLook {
    pub t: f32,
    /// `None`: the face was there but the look couldn't be judged (label held).
    pub gaze: Option<Gaze>,
    /// Wider eye, camera pixels (0 without a mesh).
    pub eye_px: f32,
    pub position: Option<&'static str>,
    /// Default (nothing wrong seen) without a face.
    pub quality: Quality,
    /// Not judged because `quality` was too poor.
    pub low_quality: bool,
}

/// How one labelled cue of `ball::TOUR` read.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CheckStep {
    pub name: &'static str,
    pub expect: &'static str,
    pub looks: usize,
    /// Looks that read as `expect`.
    pub right: usize,
    /// Read as Away while `expect` was the screen or book.
    pub away: usize,
    /// Read as another of screen and book (Book while on the screen, Screen while reading, either
    /// while looking away).
    pub other: usize,
    /// Looks not judged (blink, eyes too small, a poor frame): the label would have held.
    pub unsure: usize,
    /// Of `unsure`, those held because the frame's quality was too poor.
    pub low_quality: usize,
    pub absent: usize,
    /// Median wider-eye width, camera pixels.
    pub eye_px: f32,
    /// Calibrated position used most.
    pub position: Option<&'static str>,
    /// When most of the step's looks weren't judged (or saw no face): what to do about the
    /// commonest cause, e.g. "too dark: add light in front of you".
    pub advice: Option<&'static str>,
}

fn expect_name(e: crate::ball::Expect) -> &'static str {
    match e {
        crate::ball::Expect::Screen => "screen",
        crate::ball::Expect::Book => "book",
        crate::ball::Expect::Away => "away",
    }
}

pub fn check_report(script: &[crate::ball::Cue], looks: &[CheckLook]) -> Vec<CheckStep> {
    use crate::ball::Expect;
    let mut start = 0.0;
    let mut out = Vec::new();
    for cue in script {
        let (from, to) = (start, start + cue.secs);
        start = to;
        let Some(expect) = cue.expect else { continue };
        let here: Vec<&CheckLook> = looks.iter().filter(|l| l.t >= from + crate::ball::settle(cue) && l.t < to).collect();
        let want = match expect {
            Expect::Screen => Gaze::Screen,
            Expect::Book => Gaze::Book,
            Expect::Away => Gaze::Away,
        };
        let count = |f: &dyn Fn(Option<Gaze>) -> bool| here.iter().filter(|l| f(l.gaze)).count();
        let mut px: Vec<f32> = here.iter().map(|l| l.eye_px).filter(|&p| p > 0.0).collect();
        px.sort_by(f32::total_cmp);
        let mut positions: Vec<&'static str> = here.iter().filter_map(|l| l.position).collect();
        positions.sort_unstable();
        let position = positions.chunk_by(|a, b| a == b).max_by_key(|run| run.len()).map(|run| run[0]);
        let mut causes = Reasons::default();
        let mut unjudged = 0;
        for l in &here {
            match l.gaze {
                Some(Gaze::Absent) => causes.add(Reject::NoFace),
                None => {
                    if let Some(i) = l.quality.main {
                        causes.add(Reject::Quality(i));
                    }
                }
                Some(_) => continue,
            }
            unjudged += 1;
        }
        out.push(CheckStep {
            name: cue.name,
            expect: expect_name(expect),
            looks: here.len(),
            right: count(&|g| g == Some(want)),
            away: count(&|g| g == Some(Gaze::Away) && want != Gaze::Away),
            other: count(&|g| matches!(g, Some(Gaze::Screen | Gaze::Book)) && g != Some(want)),
            unsure: count(&|g| g.is_none()),
            low_quality: here.iter().filter(|l| l.gaze.is_none() && l.low_quality).count(),
            absent: count(&|g| g == Some(Gaze::Absent)),
            eye_px: px.get(px.len() / 2).copied().unwrap_or(0.0),
            position,
            advice: (unjudged >= HARD_MIN && unjudged * 2 > here.len()).then(|| causes.commonest()).flatten().map(Reject::advice),
        });
    }
    out
}

/// The labelled cue of `script` at `t` seconds once the eyes have settled on it; `None` between
/// labelled cues and while they settle.
pub fn labelled_at(script: &[crate::ball::Cue], t: f32) -> Option<&crate::ball::Cue> {
    let (i, in_cue) = crate::ball::cue_at(script, t)?;
    let cue = &script[i];
    (cue.expect.is_some() && in_cue >= crate::ball::settle(cue)).then_some(cue)
}

/// Why a calibration look was left out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reject {
    /// No face, or no mesh on it.
    NoFace,
    Blink,
    /// Eyes too few camera pixels across (`policy::EYE_PX_MIN`).
    Small,
    /// `policy::iris_lost`.
    Iris,
    /// The gaze still moving: the eyes landing on the ball, or a glance elsewhere.
    Moving,
    /// The frame's `Quality::score` under `CAL_QUALITY`, by what cost it most.
    Quality(Issue),
}

const REJECTS: usize = 5 + Issue::ALL.len();

impl Reject {
    fn index(self) -> usize {
        match self {
            Reject::NoFace => 0,
            Reject::Blink => 1,
            Reject::Small => 2,
            Reject::Iris => 3,
            Reject::Moving => 4,
            Reject::Quality(i) => 5 + i as usize,
        }
    }

    fn from_index(i: usize) -> Reject {
        match i {
            0 => Reject::NoFace,
            1 => Reject::Blink,
            2 => Reject::Small,
            3 => Reject::Iris,
            4 => Reject::Moving,
            _ => Reject::Quality(Issue::ALL[i - 5]),
        }
    }

    /// What to do about it.
    fn advice(self) -> &'static str {
        match self {
            Reject::NoFace => "face not found: keep your face and both eyes in the camera picture",
            Reject::Blink => Issue::Blink.advice(),
            Reject::Small => Issue::EyesSmall.advice(),
            Reject::Iris => Issue::IrisLost.advice(),
            Reject::Moving => "eyes kept moving: hold them on the ball until it moves on",
            Reject::Quality(i) => i.advice(),
        }
    }
}

/// Left-out looks by reason (`Reject::index`).
#[derive(Clone, Debug, Default)]
struct Reasons([usize; REJECTS]);

impl Reasons {
    fn add(&mut self, r: Reject) {
        self.0[r.index()] += 1;
    }

    fn total(&self) -> usize {
        self.0.iter().sum()
    }

    fn commonest(&self) -> Option<Reject> {
        (0..REJECTS).filter(|&i| self.0[i] > 0).max_by_key(|&i| self.0[i]).map(Reject::from_index)
    }
}

/// A step with at least this many left-out (or, in Check tracking, unjudged) looks, more than it
/// kept, gets its own advice.
const HARD_MIN: usize = 3;

/// Looks the tour could not keep, by reason, overall (the error names the commonest) and per
/// step (cue name), with how many each step kept; and the kept looks with a warning (`unclear`:
/// an unclear frame or eyes still moving), by reason.
#[derive(Default, Debug)]
struct Skipped {
    all: Reasons,
    steps: Vec<(&'static str, usize, Reasons)>,
    unclear: Reasons,
}

impl Skipped {
    fn step(&mut self, name: &'static str) -> &mut (&'static str, usize, Reasons) {
        let i = match self.steps.iter().position(|s| s.0 == name) {
            Some(i) => i,
            None => {
                self.steps.push((name, 0, Reasons::default()));
                self.steps.len() - 1
            }
        };
        &mut self.steps[i]
    }

    fn keep(&mut self, name: &'static str, warn: Option<Reject>) {
        self.step(name).1 += 1;
        if let Some(r) = warn {
            self.unclear.add(r);
        }
    }

    fn reject(&mut self, name: &'static str, r: Reject) {
        self.all.add(r);
        self.step(name).2.add(r);
    }

    /// Advice for the commonest reason overall.
    fn why(&self) -> &'static str {
        self.all.commonest().unwrap_or(Reject::NoFace).advice()
    }

    /// The steps that left out most of their looks (`HARD_MIN`), each with advice for its
    /// commonest reason: "Hard to read: Book (too dark: add light in front of you); …."
    fn hard_steps(&self) -> Option<String> {
        let hard: Vec<String> = self
            .steps
            .iter()
            .filter(|(_, kept, r)| r.total() >= HARD_MIN && r.total() > *kept)
            .filter_map(|(name, _, r)| r.commonest().map(|c| format!("{name} ({})", c.advice())))
            .collect();
        (!hard.is_empty()).then(|| format!("Hard to read: {}.", hard.join("; ")))
    }
}

/// Gaze angle change between two looks of one cue (150 ms apart) above which the eyes were still
/// moving, with the default eye gains.
const MOVING_DEG: f32 = 5.0;

fn rough_gaze(s: &FeatureSample) -> [f32; 2] {
    crate::gaze_map::gaze_angles(s, crate::policy::DEFAULT_EYE_GAIN, crate::policy::DEFAULT_EYE_GAIN)
}

/// What's wrong with a tour look: `Err` leaves it out, `Ok(Some)` keeps it with a warning. Shut
/// or too-small eyes (`sample_issue`) and a lost iris (`policy::iris_lost`) can't be read; eyes
/// still moving since `prev` (the cue's previous rough gaze) or an unclear frame (`unclear`) leave
/// a re-centring look out but only warn while calibrating.
fn look_issue(s: &FeatureSample, now: [f32; 2], prev: Option<[f32; 2]>, quality: &Quality, anchor: bool) -> Result<Option<Reject>, Reject> {
    match sample_issue(s) {
        Some(Unsure::Blink) => return Err(Reject::Blink),
        Some(Unsure::EyesSmall) => return Err(Reject::Small),
        None => {}
    }
    if crate::policy::iris_lost(s) {
        return Err(Reject::Iris);
    }
    let moving = prev.is_some_and(|p| (p[0] - now[0]).hypot(p[1] - now[1]) > MOVING_DEG);
    match moving.then_some(Reject::Moving).or_else(|| unclear(quality)) {
        Some(r) if anchor => Err(r),
        warn => Ok(warn),
    }
}

/// A frame under `CAL_QUALITY` (dark, washed out, blurry, face partly hidden, jittery, or several
/// milder problems together), by what cost it most.
fn unclear(quality: &Quality) -> Option<Reject> {
    (quality.score < CAL_QUALITY).then(|| Reject::Quality(quality.main.unwrap_or(Issue::Hidden)))
}

/// A learned ball spot counts as covered with this many clear still looks. Sitting up covering
/// fewer than `SPOTS_WARN` of its 9 spots gets a note; leaning back's looks feed the screen map
/// only covering `LEAN_SPOTS_MIN` of its 5, since a few far looks at one spot would steer the
/// map's distance terms.
const SPOT_LOOKS: usize = 3;
const SPOTS_WARN: usize = 7;
const LEAN_SPOTS_MIN: usize = 4;

/// The learned spots (`FeatureSample::at`) with at least `SPOT_LOOKS` still looks.
fn covered(looks: &[FeatureSample]) -> Vec<[f32; 2]> {
    let mut spots: Vec<([f32; 2], usize)> = Vec::new();
    for at in looks.iter().filter(|s| !s.turn && !s.nod).filter_map(|s| s.at) {
        match spots.iter_mut().find(|(p, _)| *p == at) {
            Some((_, n)) => *n += 1,
            None => spots.push((at, 1)),
        }
    }
    spots.into_iter().filter(|(_, n)| *n >= SPOT_LOOKS).map(|(p, _)| p).collect()
}

/// The names of `TOUR`'s sitting-up screen spots that `covered` lacks.
fn missing_spots(have: &[[f32; 2]]) -> Vec<&'static str> {
    crate::ball::TOUR
        .iter()
        .filter(|c| c.act == crate::ball::Act::Look && c.expect == Some(crate::ball::Expect::Screen) && !c.lean && !c.check)
        .filter(|c| !have.contains(&c.at))
        .map(|c| c.name)
        .collect()
}

/// The targets (screen, book, away) without a single kept look: no face and readable eyes there.
fn unread(looks: [&Vec<FeatureSample>; 3]) -> String {
    let names = ["the screen", "your book", "looking away"].into_iter().zip(looks);
    names.filter(|(_, l)| l.is_empty()).map(|(n, _)| n).collect::<Vec<_>>().join(" or ")
}

/// The positions from the tour's kept looks, `[sitting up, leaning back][screen, book, away]`.
/// Sitting up needs a face and readable eyes at each target; leaning back without them is left
/// out with a note. Thin screen coverage and a screen map that won't fit (tracking then follows
/// head direction alone, as `policy` does for unmapped positions) are saved with a note.
fn tour_positions(kept: [[Vec<FeatureSample>; 3]; 2], skipped: &Skipped) -> Result<Toured, String> {
    let [[screen, book, away], [lean_screen, lean_book, lean_away]] = kept;
    let why = skipped.why();
    let hard = skipped.hard_steps();
    let missing = unread([&screen, &book, &away]);
    if !missing.is_empty() {
        let hint = hard.map_or(String::new(), |h| format!(" {h}"));
        return Err(format!("Your face and eyes weren't read at {missing} ({why}); calibrate again.{hint}"));
    }
    let lean_missing = unread([&lean_screen, &lean_book, &lean_away]);
    let spots = covered(&screen);
    let lean_spots = covered(&lean_screen).len();
    let far: &[FeatureSample] = if lean_missing.is_empty() && lean_spots >= LEAN_SPOTS_MIN { &lean_screen } else { &[] };
    let map = crate::gaze_map::fit_tour(&screen, far);
    let notes: Vec<String> = [
        (!lean_missing.is_empty()).then(|| format!("Leaning back wasn't saved: your face and eyes weren't read at {lean_missing} ({why}).")),
        (lean_missing.is_empty() && far.is_empty())
            .then(|| format!("Leaning back read only {lean_spots} of its 5 screen spots clearly, so the screen map leaves it out.")),
        (spots.len() < SPOTS_WARN).then(|| {
            let gaps = missing_spots(&spots).join(", ").to_lowercase();
            format!("Only {} of the 9 screen spots read clearly (missing: {gaps}); tracking there may be less reliable.", spots.len())
        }),
        map.is_none().then(|| format!("The screen looks didn't fit a screen map ({why}); tracking follows head direction only until you calibrate again.")),
        hard,
        skipped.unclear.commonest().map(|r| {
            let kept: usize = skipped.steps.iter().map(|s| s.1).sum();
            format!("{} of {kept} looks saved were unclear ({}); tracking may be less reliable.", skipped.unclear.total(), r.advice())
        }),
    ]
    .into_iter()
    .flatten()
    .collect();
    let note = (!notes.is_empty()).then(|| notes.join(" "));
    let lean = lean_missing.is_empty().then(|| Calibration::from_tour(lean_screen, lean_book, lean_away, true, map.clone()));
    Ok(Toured { upright: Calibration::from_tour(screen, book, away, false, map), lean, note })
}

/// The names of `TOUR`'s check steps, in order.
fn check_steps() -> Vec<&'static str> {
    crate::ball::TOUR.iter().filter(|c| c.check && c.expect.is_some()).map(|c| c.name).collect()
}

/// One look during the tour's check: its cue and what the camera saw.
struct CheckSample {
    name: &'static str,
    expect: crate::ball::Expect,
    /// The ball's spot for a screen look.
    at: Option<[f32; 2]>,
    face: Option<Pose>,
    sample: Option<FeatureSample>,
    quality: Quality,
}

/// Below this the check's advice joins the note.
const CHECK_WARN: f32 = 0.8;

/// The tour's positions with its check's score. A check under `CHECK_WARN` adds advice to the
/// note rather than discarding positions read from the face and eyes.
fn calibrated(kept: [[Vec<FeatureSample>; 3]; 2], skipped: &Skipped, checks: &[CheckSample], down: bool) -> Result<Toured, String> {
    let mut t = tour_positions(kept, skipped)?;
    let score = score_check(&t, checks, &check_steps(), down);
    if score.score < CHECK_WARN {
        let pct = |x: f32| (x * 100.0).round();
        let advice = format!(
            "The check read {}% right; {} was weakest ({}%). If it misreads, calibrate again following the ball closely.",
            pct(score.score),
            score.weakest.trim_start_matches("Check: ").to_lowercase(),
            pct(score.weakest_score)
        );
        t.note = Some(match t.note.take() {
            Some(n) => format!("{n} {advice}"),
            None => advice,
        });
    }
    t.upright.score = Some(score);
    Ok(t)
}

/// The check's looks judged against the new positions as live checks would (`policy::judge`,
/// with each look's quality): each target's share of looks read right, where a look that couldn't
/// be judged (a blink, eyes too small, a poor frame, no face) counts as not right, since live
/// checks would hold the last label on it; the worst of `steps` (one without any look scores 0);
/// how far the map put the check spots from the ball; and the share of looks not judged.
fn score_check(t: &Toured, looks: &[CheckSample], steps: &[&'static str], down: bool) -> crate::config::CalScore {
    use crate::ball::Expect;
    let cals: Vec<Calibration> = std::iter::once(t.upright.clone()).chain(t.lean.clone()).collect();
    let mut position = None;
    // Per target and per step: (right, looks).
    let mut targets = [(0usize, 0usize); 3];
    let mut per_step: Vec<(&'static str, usize, usize)> = steps.iter().map(|&n| (n, 0, 0)).collect();
    let mut unsure = 0;
    let mut errors = Vec::new();
    for l in looks {
        if let Some(f) = l.face {
            position = select_position(&cals, f, position);
        }
        let cal = position.and_then(|i| cals.get(i)).unwrap_or(&crate::policy::NO_CALIBRATION);
        let j = crate::policy::judge(&cals, cal, l.face, l.sample.as_ref(), down, l.quality);
        let want = match l.expect {
            Expect::Screen => Gaze::Screen,
            Expect::Book => Gaze::Book,
            Expect::Away => Gaze::Away,
        };
        unsure += j.gaze.is_none() as usize;
        let right = (j.gaze.map(|g| g.0) == Some(want)) as usize;
        let target = &mut targets[l.expect as usize];
        *target = (target.0 + right, target.1 + 1);
        match per_step.iter_mut().find(|s| s.0 == l.name) {
            Some(s) => (s.1, s.2) = (s.1 + right, s.2 + 1),
            None => per_step.push((l.name, right, 1)),
        }
        if let (Some(at), Some(s), Some(map)) = (l.at, &l.sample, &t.upright.map) {
            if sample_issue(s).is_none() && !l.quality.low() {
                let [u, v] = map.predict_raw(s);
                errors.push((u - at[0]).hypot(v - at[1]));
            }
        }
    }
    let share = |(right, n): (usize, usize)| if n == 0 { 0.0 } else { right as f32 / n as f32 };
    let (weakest, weakest_score) = per_step
        .iter()
        .map(|s| (s.0, share((s.1, s.2))))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map_or((String::new(), 0.0), |(n, s)| (n.to_string(), s));
    crate::config::CalScore {
        score: targets.iter().map(|&t| share(t)).sum::<f32>() / 3.0,
        screen_error: (!errors.is_empty()).then(|| crate::gaze_map::median(errors)),
        unsure: if looks.is_empty() { 1.0 } else { unsure as f32 / looks.len() as f32 },
        weakest,
        weakest_score,
        engine: "New".to_string(),
    }
}

const PERSON_MIN: f32 = 0.4;
/// RTMDet's quality-focal scores run lower than NanoDet's: hand-held phones scored 0.50-0.56 in
/// test photos, a phone-free portrait 0.12. The policy still needs two hits in a row.
const PHONE_MIN: f32 = 0.4;
const FAST_SECS: f64 = 0.7;
const PREVIEW_SECS: f64 = 1.0 / 12.0;
const L2_IDLE_DROP: Duration = Duration::from_secs(60);
/// The longest one frame may take before the camera counts as stalled: then the reader is
/// dropped (a stuck read can't be reused) and the next check reopens it. Generous because a
/// cold webcam's first frame takes a while (HP TrueVision: ~0.6 s after opening).
const CAMERA_FRAME_WAIT: Duration = Duration::from_secs(5);
const SLOW_CAMERA_ADVICE: &str = "The camera is sending frames too slowly; close other apps using it, then try again.";
/// What a preflight that ran out of time (`Worker::preflight`) says, by its commonest problem.
const PREFLIGHT_ADVICE: [&str; 3] = [
    "The camera didn't see your face with both eyes; sit in front of it and try again.",
    "Your eyes are too small in the camera picture; sit closer or pick a sharper camera, then try again.",
    "Your eyes read as closed; open them and look at the screen, then try again.",
];
/// `PREFLIGHT_ADVICE` entry for blinks.
const BLINKS: usize = 2;

/// A preflight's tally of the frames read so far: the run of good frames and each problem's count.
struct Preflight {
    need: usize,
    deadline: Instant,
    good: usize,
    why: [usize; 3],
}

impl Preflight {
    fn new(need: usize, deadline: Instant) -> Preflight {
        Preflight { need, deadline, good: 0, why: [0; 3] }
    }

    /// One frame read at `at`: `Some(Some(i))` problem `i` (resets the run), `Some(None)` a good
    /// frame, `None` a blink (says nothing about the camera; neither counts nor resets). `Some`
    /// once the preflight is over: `need` good frames in a row, the user stopped, or `deadline`
    /// passed, with the advice for the commonest problem. A frame judged at or after `deadline`
    /// is too late to pass it, even one that completes the run.
    fn judge(&mut self, issue: Option<Option<usize>>, cancelled: bool, at: Instant) -> Option<Result<(), &'static str>> {
        if cancelled {
            return Some(Err(TOUR_STOPPED));
        }
        match issue {
            Some(None) => self.good += 1,
            Some(Some(i)) => {
                self.why[i] += 1;
                self.good = 0;
            }
            None => self.why[BLINKS] += 1,
        }
        if at >= self.deadline {
            let worst = (0..self.why.len()).max_by_key(|&i| self.why[i]).unwrap_or(0);
            return Some(Err(PREFLIGHT_ADVICE[worst]));
        }
        (self.good >= self.need).then_some(Ok(()))
    }
}

/// What a tour whose camera and models were not ready by its preflight deadline says.
const STARTUP_SLOW: &str = "The camera took too long to start; close other apps using it, then try again.";

/// Whether a tour may go on to its next expensive step (opening the camera, loading models,
/// capturing): not once the user stopped it (a tour still queued behind other work included),
/// nor once its startup deadline has passed.
fn startup_gate(cancelled: bool, deadline: Instant, at: Instant) -> Result<(), &'static str> {
    if cancelled {
        Err(TOUR_STOPPED)
    } else if at >= deadline {
        Err(STARTUP_SLOW)
    } else {
        Ok(())
    }
}

/// A mesh older than this no longer seeds the next crop (the head may have moved a lot); the
/// 3 s monitor checks always re-detect, the 12 fps preview and calibration track.
const TRACK_MAX_AGE: Duration = Duration::from_millis(500);

/// The jitter `Signals` measure: the gaze change between frames at most `JITTER_WINDOW` apart,
/// smoothed (each new change counts half), so steady noise stays high while one saccade fades in
/// two or three frames. Frames further apart (3 s monitor checks), a blink or no eyes start over.
#[derive(Default)]
pub(crate) struct JitterMeter(Option<(Instant, [f32; 2], Option<f32>)>);

const JITTER_WINDOW: Duration = Duration::from_millis(400);

impl JitterMeter {
    pub(crate) fn update(&mut self, s: Option<&FeatureSample>) -> Option<f32> {
        let now = Instant::now();
        let prev = self.0.take();
        let s = s.filter(|s| s.values.len() == crate::config::GAZE_FEATURES && sample_issue(s).is_none())?;
        let g = rough_gaze(s);
        let jitter = match prev {
            Some((t, p, j)) if now.duration_since(t) <= JITTER_WINDOW => {
                let step = (g[0] - p[0]).hypot(g[1] - p[1]);
                Some(j.map_or(step, |j| 0.5 * (j + step)))
            }
            _ => None,
        };
        self.0 = Some((now, g, jitter));
        jitter
    }
}

/// This frame's `Quality` from what the pipeline already measured: the detection score, the
/// mesh's presence, brightness and contrast over the face (`face_stats`), the face's size and how
/// much of it is outside the picture, and the eyes (`policy::assess`).
pub(crate) fn frame_quality(f: &Frame, face: &Face, mesh: Option<&Mesh>, sample: Option<&FeatureSample>, jitter: Option<f32>) -> Quality {
    let [luma, contrast] = face_stats(f, face.rect);
    let [x, y, w, h] = face.rect;
    let overlap = |a: f32, len: f32| ((a + len).min(1.0) - a.max(0.0)).max(0.0);
    let inside = overlap(x, w) * overlap(y, h);
    let signals = Signals {
        detector: face.score,
        presence: mesh.map(|m| m.presence),
        luma,
        contrast,
        face_px: (w * f.width as f32).min(h * f.height as f32),
        outside: if w * h > 0.0 { (1.0 - inside / (w * h)).clamp(0.0, 1.0) } else { 1.0 },
        jitter,
    };
    crate::policy::assess(&signals, sample)
}

struct Analysis {
    face: Option<Face>,
    mesh: Option<Mesh>,
    gaze: Option<(Gaze, f32)>,
    /// What decided `gaze` (or why there is none).
    decision: Option<Decision>,
    feature: Option<FeatureSample>,
    /// `None` without a face.
    quality: Option<Quality>,
    /// The label was withheld for `quality`.
    low_quality: bool,
    obs: CamObs,
    l1_ms: f32,
    l2: Option<(Objects, f32)>,
}

struct Worker {
    tx: Sender<Msg>,
    wake: Box<dyn Fn() + Send>,
    preview: PreviewSlot,
    seq: u64,
    cam: Option<(String, Camera)>,
    face: Option<FaceModel>,
    mesh: Option<MeshModel>,
    obj: Option<(ObjectModel, Instant)>,
    last_objects: Option<Objects>,
    calibrations: Vec<Calibration>,
    /// Calibrated position the last face was judged against.
    position: Option<usize>,
    jitter: JitterMeter,
    /// The preview picture before the one in the slot: its buffer is reused once the dashboard
    /// has let go of it.
    spare: Option<Arc<Vec<u8>>>,
    down_is_book: bool,
    preview_mesh: bool,
    frame: Frame,
    /// Face box from the previous frame's mesh: seeds the next crop so the face detector only runs to
    /// (re)acquire the face, as in MediaPipe's tracking mode.
    track: Option<(Face, Instant)>,
    /// This session's re-centring of the screen maps (`anchor`), applied to every position, and
    /// the camera it was measured with: it survives the camera being released and reopened
    /// (a pause, a break), not a switch to another camera.
    drift: [f32; 2],
    drift_camera: Option<String>,
}

/// A same-camera close/reopen (pause, BRB) keeps session re-centring. Only selecting a different
/// camera invalidates it.
fn drift_for_camera<'a>(drift: [f32; 2], anchored_camera: Option<&'a str>, opened_camera: &str) -> ([f32; 2], Option<&'a str>) {
    if anchored_camera.is_some_and(|camera| camera != opened_camera) {
        ([0.0; 2], None)
    } else {
        (drift, anchored_camera)
    }
}

impl Worker {
    fn send(&self, m: Msg) {
        let _ = self.tx.send(m);
        (self.wake)();
    }

    fn ensure(&mut self, id: &str) -> Result<(), String> {
        let (drift, camera) = drift_for_camera(self.drift, self.drift_camera.as_deref(), id);
        let camera = camera.map(str::to_owned);
        if drift != self.drift {
            self.set_drift(drift);
        }
        self.drift_camera = camera;
        if self.cam.as_ref().map(|(i, _)| i.as_str()) != Some(id) {
            self.cam = None;
            let cam =
                Camera::open(id).map_err(|e| format!("Camera unavailable: {}", e.message()))?;
            self.cam = Some((id.to_owned(), cam));
        }
        if self.face.is_none() {
            self.face = Some(FaceModel::load().map_err(|e| format!("Face model failed: {e}"))?);
        }
        if self.mesh.is_none() {
            self.mesh = Some(MeshModel::load().map_err(|e| format!("Face mesh model failed: {e}"))?);
        }
        Ok(())
    }

    /// `calibrating` runs the blendshape model too (see `MeshModel::detect`).
    fn capture(&mut self, run_l2: bool, check_presence: bool) -> Result<Analysis, String> {
        self.capture_before(run_l2, false, check_presence, Instant::now() + CAMERA_FRAME_WAIT)
    }

    /// Capture no later than `deadline`. A failed or timed-out async read cannot safely be
    /// reused, so close its source now; `ensure` opens a fresh reader on the next attempt.
    fn capture_before(&mut self, run_l2: bool, calibrating: bool, check_presence: bool, deadline: Instant) -> Result<Analysis, String> {
        let read = {
            let (_, cam) = self.cam.as_mut().ok_or("camera closed")?;
            cam.grab_until(&mut self.frame, Some(deadline))
        };
        if !matches!(read, Ok(true)) {
            self.track = None;
            self.cam = None;
            return Err(read.map_or_else(|e| format!("Camera read failed: {}", e.message()), |_| SLOW_CAMERA_ADVICE.into()));
        }
        let t = Instant::now();
        let face_model = self.face.as_ref().unwrap();
        let mesh_model = self.mesh.as_ref().unwrap();
        let look = calibrating;
        let fresh = self.track.take().filter(|(_, at)| at.elapsed() < TRACK_MAX_AGE).map(|(f, _)| f);
        let mut mesh = match &fresh {
            Some(seed) => mesh_model.detect(&self.frame, seed, look).map_err(|e| e.to_string())?,
            None => None,
        };
        // No track, or the face left the tracked crop: detect it again.
        let detected = if mesh.is_none() {
            let d = face_model.detect(&self.frame).map_err(|e| e.to_string())?;
            if let Some(f) = &d {
                mesh = mesh_model.detect(&self.frame, f, look).map_err(|e| e.to_string())?;
            }
            d
        } else {
            None
        };
        // Features and the box always come from the mesh when there is one, so tracked and
        // freshly detected frames measure the face the same way.
        let score = detected.or(fresh).map_or(1.0, |f| f.score);
        let face = match &mesh {
            Some(m) => Some(m.face_box(score, self.frame.width as f32 / self.frame.height as f32)),
            None => detected,
        };
        self.track = mesh.as_ref().and(face).map(|f| (f, Instant::now()));
        let l1_ms = t.elapsed().as_secs_f32() * 1000.0;
        let feature = face
            .as_ref()
            .zip(mesh.as_ref())
            .map(|(f, m)| feature_sample(f, m));
        let jitter = self.jitter.update(feature.as_ref());
        let quality = face.as_ref().map(|f| frame_quality(&self.frame, f, mesh.as_ref(), feature.as_ref(), jitter));
        if let Some(f) = &face {
            self.position = select_position(&self.calibrations, f.pose(), self.position);
        }
        let cal = self.position.and_then(|i| self.calibrations.get(i)).unwrap_or(&crate::policy::NO_CALIBRATION);
        let crate::policy::Judged { gaze, decision, uncertain, low_quality } = crate::policy::judge(
            &self.calibrations,
            cal,
            face.map(|f| f.pose()),
            feature.as_ref(),
            self.down_is_book,
            quality.unwrap_or_default(),
        );
        let mut obs = CamObs {
            face: face.map(|f| f.pose()),
            gaze,
            uncertain,
            reference: cal.screen,
            ..Default::default()
        };
        let mut l2 = None;
        if run_l2 || (check_presence && face.is_none()) {
            if self.obj.is_none() {
                self.obj = Some((
                    ObjectModel::load().map_err(|e| format!("Object model failed: {e}"))?,
                    Instant::now(),
                ));
            }
            let (model, used) = self.obj.as_mut().unwrap();
            *used = Instant::now();
            let t = Instant::now();
            let o = model.detect(&self.frame).map_err(|e| e.to_string())?;
            obs.person = if o.person >= PERSON_MIN || face.is_some() { Some(true) } else {
                let [mean, spread] = face_stats(&self.frame, [0.,0.,1.,1.]);
                ((22.0..=242.0).contains(&mean) && spread >= 5.0).then_some(false)
            };
            obs.phone = Some(o.phone >= PHONE_MIN);
            self.last_objects = Some(o);
            l2 = Some((o, t.elapsed().as_secs_f32() * 1000.0));
        }
        Ok(Analysis {
            face,
            mesh,
            gaze,
            decision,
            feature,
            quality,
            low_quality,
            obs,
            l1_ms,
            l2,
        })
    }

    fn emit(&self, a: &Analysis) {
        self.send(Msg::Obs {
            obs: a.obs,
            face: a.face,
            eyes: a.mesh.as_ref().map(Mesh::overlays),
            gaze: a.gaze,
            l1_ms: a.l1_ms,
            l2: a.l2,
        });
    }

    fn preview(&mut self, a: &Analysis) -> Result<(), String> {
        // The dashboard may still hold the picture before the one in the slot; reuse it if not.
        let mut rgba = self.spare.take().and_then(|b| Arc::try_unwrap(b).ok()).unwrap_or_default();
        let (width, height) = downscale_rgba(&self.frame, &mut rgba);
        let label = match a.gaze {
            Some((g, _)) => Some(match g {
                Gaze::Screen => "screen",
                Gaze::Book => "book",
                Gaze::Away => "away",
                Gaze::Absent => "absent",
            }),
            None if a.obs.uncertain => Some("checking"),
            None => None,
        }
        .map(str::to_string);
        let position = self.position.and_then(|i| crate::config::position_names(&self.calibrations).get(i).copied());
        let why = match &a.decision {
            Some(d) => Some(format!(
                "{} · at {:.0}%, {:.0}% of the screen{} · eye gain {:.2}{}{}{}",
                d.why.text(),
                d.uv[0] * 100.0,
                d.uv[1] * 100.0,
                if self.drift != [0.0; 2] { " (re-centred)" } else { "" },
                d.gain,
                if d.fitted { " (fitted)" } else { "" },
                if d.noise > 1.05 { format!(" · margin ×{:.1} (eyes smaller than calibrated)", d.noise) } else { String::new() },
                d.blend.map_or(String::new(), |t| format!(" · {:.0}% leaned back", t * 100.0))
            )),
            None if a.feature.is_some() => Some("Not calibrated; head pose".to_string()),
            None => None,
        }
        .map(|w| match position {
            Some(p) if self.calibrations.len() > 1 => format!("{w} · {p}"),
            _ => w,
        });
        // A poor frame: say so first, with what was wrong.
        let why = match a.quality.filter(|_| a.low_quality) {
            Some(q) => {
                let issues: Vec<&str> = q.issues.iter().map(Issue::text).collect();
                let issues = if issues.is_empty() { q.main.map_or("several small problems", Issue::text).to_string() } else { issues.join(", ") };
                let held = format!("Tracking unclear ({issues}, quality {:.0}%); label held", q.score * 100.0);
                Some(why.map_or(held.clone(), |w| format!("{held} · {w}")))
            }
            None => why,
        };
        let last = self.last_objects;
        let overlay = Overlay {
            face: a.face.map(|f| f.rect),
            // Off: only the eye outlines and irises (in `eyes`) are drawn.
            landmarks: match (&a.mesh, a.face) {
                (Some(m), _) if self.preview_mesh => m.points.clone(),
                (None, Some(f)) if self.preview_mesh => f.landmarks.to_vec(),
                _ => Vec::new(),
            },
            eyes: a.mesh.as_ref().map(Mesh::overlays).unwrap_or_default(),
            head: a.mesh.as_ref().map(Mesh::head),
            gaze: a.mesh.as_ref().map(Mesh::direction),
            gaze_deg: match (&a.decision, &a.feature) {
                (Some(d), _) => Some([d.yaw, d.pitch]),
                (None, Some(s)) => Some([crate::policy::gaze_yaw(s.values[0], (s.values[3] + s.values[5]) * 0.5), s.values[14]]),
                _ => None,
            },
            label,
            confidence: a.gaze.map_or(0.0, |g| g.1),
            why,
            quality: a.quality,
            low_quality: a.low_quality,
            person: last.map(|o| o.person),
            phone: last.map(|o| o.phone),
            l1_ms: a.l1_ms,
        };
        self.seq = self.seq.wrapping_add(1);
        let frame = PreviewFrame {
            seq: self.seq,
            rgba: Arc::new(rgba),
            width,
            height,
            overlay,
        };
        let old = self.preview.lock().map_err(|_| "preview slot poisoned".to_string())?.replace(frame);
        self.spare = old.map(|f| f.rgba);
        (self.wake)();
        Ok(())
    }

    /// Before a ball script's clock starts: `need` frames in a row with one face and both eyes
    /// readable (`sample_issue`); poor light, a dim face or slow frames don't hold it up (the
    /// tour's note warns about unclear looks). Gives up at `deadline` naming the commonest problem
    /// (an empty chair included), or as soon as the user stops on the startup card (`clock`
    /// cancelled). The camera may have just been opened (another camera, a cold start), so the
    /// first frames often fail.
    fn preflight(&mut self, show_preview: bool, need: usize, deadline: Instant, clock: &crate::ball::TourClock) -> Result<(), String> {
        let mut run = Preflight::new(need, deadline);
        loop {
            let a = self.capture_before(false, true, false, run.deadline)?;
            if show_preview {
                self.preview(&a)?;
            }
            let issue = match (&a.face, &a.feature) {
                (Some(_), Some(s)) => match sample_issue(s) {
                    Some(Unsure::Blink) => None,
                    Some(Unsure::EyesSmall) => Some(Some(1)),
                    None => Some(None),
                },
                _ => Some(Some(0)),
            };
            if let Some(verdict) = run.judge(issue, clock.cancelled(), Instant::now()) {
                return verdict.map_err(Into::into);
            }
        }
    }

    fn set_drift(&mut self, drift: [f32; 2]) {
        self.drift = drift;
        for map in self.calibrations.iter_mut().filter_map(|c| c.map.as_mut()) {
            map.drift = drift;
        }
    }

    /// A ball script (see `TourKind`), started with the ball's: one look every 150 ms, judged
    /// exactly as live checks are (positions, quality gate, head-pose fallback). Its preflight
    /// deadline runs from when the worker takes it up, so opening the camera and loading the
    /// models count against it. Those calls can't be interrupted: a stop during them is seen
    /// straight after (the ball has already flown home, see `ball::Step::Abandoned`).
    fn tour(&mut self, tour: u64, camera: &str, kind: TourKind, show_preview: bool, clock: &crate::ball::TourClock) -> Result<Msg, String> {
        const STEP: Duration = Duration::from_millis(150);
        const FACE_WAIT: Duration = Duration::from_secs(15);
        /// Clear looks the re-centring needs, and how far off (monitor fractions) its median may
        /// read before a nudge can't fix it; the nudge moves half way and stops at `MAX_DRIFT`.
        const ANCHOR_LOOKS: usize = 4;
        const RECALIBRATE: f32 = 0.25;
        const MAX_DRIFT: f32 = 0.12;
        let anchor = kind == TourKind::Anchor;
        let deadline = Instant::now() + if anchor { Duration::from_secs(6) } else { FACE_WAIT };
        // A tour the user stopped while it waited in the queue never opens the camera.
        startup_gate(clock.cancelled(), deadline, Instant::now())?;
        if anchor && !self.calibrations.iter().any(|c| c.map.is_some()) {
            return Err("Not calibrated for this camera.".into());
        }
        self.ensure(camera)?;
        startup_gate(clock.cancelled(), deadline, Instant::now())?;
        let save = kind == TourKind::Calibrate;
        self.preflight(show_preview, if anchor { 3 } else { 8 }, deadline, clock)?;
        // One clock with the ball: it holds at each new activity while the user reads it. A stop
        // that lands as the preflight passes still ends the tour before anything is sampled.
        if !clock.start_at(Instant::now()) {
            return Err(TOUR_STOPPED.into());
        }
        self.send(Msg::TourStarted(tour));
        let script = kind.script();
        let total = crate::ball::duration(script);
        let mut looks = Vec::with_capacity((total / STEP.as_secs_f32()) as usize + 1);
        let mut kept: [[Vec<FeatureSample>; 3]; 2] = Default::default();
        let mut checks = Vec::new();
        let mut offsets = Vec::new();
        let mut skipped = Skipped::default();
        // The previous look's cue and rough gaze, for `Reject::Moving`.
        let mut prev: Option<(&'static str, [f32; 2])> = None;
        while clock.now() < total {
            if clock.cancelled() {
                return Err(TOUR_STOPPED.into());
            }
            let step_at = Instant::now();
            // Calibrating also reads the blendshapes, kept with the samples. A stalled camera
            // fails after `CAMERA_FRAME_WAIT`, not at the end of the tour.
            let a = self.capture_before(false, save, false, Instant::now() + CAMERA_FRAME_WAIT)?;
            let waiting = clock.waiting();
            let t = clock.now();
            match (kind, labelled_at(script, t)) {
                // While an instruction is up, nothing is learnt or scored.
                _ if waiting => {}
                (TourKind::Check, _) => {
                    let names = crate::config::position_names(&self.calibrations);
                    looks.push(CheckLook {
                        t,
                        gaze: a.gaze.map(|g| g.0),
                        eye_px: a.feature.as_ref().map_or(0.0, |s| s.eye_px[0].max(s.eye_px[1])),
                        position: self.position.and_then(|p| names.get(p).copied()),
                        quality: a.quality.unwrap_or_default(),
                        low_quality: a.low_quality,
                    });
                }
                (TourKind::Calibrate, Some(cue)) if cue.check => checks.push(CheckSample {
                    name: cue.name,
                    expect: cue.expect.unwrap_or(crate::ball::Expect::Screen),
                    at: (cue.expect == Some(crate::ball::Expect::Screen)).then_some(cue.at),
                    face: a.face.map(|f| f.pose()),
                    sample: a.feature.clone(),
                    quality: a.quality.unwrap_or_default(),
                }),
                (_, Some(cue)) => match a.feature.clone() {
                    None => skipped.reject(cue.name, Reject::NoFace),
                    Some(mut s) => {
                        let last = prev.filter(|p| p.0 == cue.name).map(|p| p.1);
                        let now = rough_gaze(&s);
                        prev = Some((cue.name, now));
                        match look_issue(&s, now, last, &a.quality.unwrap_or_default(), anchor) {
                            Err(r) => skipped.reject(cue.name, r),
                            Ok(_) if anchor => {
                                let map = self.position.and_then(|p| self.calibrations.get(p)).and_then(|c| c.map.as_ref());
                                if let Some(map) = map.or_else(|| self.calibrations.iter().find_map(|c| c.map.as_ref())) {
                                    let [u, v] = map.predict_raw(&s);
                                    offsets.push([cue.at[0] - u, cue.at[1] - v]);
                                }
                            }
                            Ok(warn) => {
                                skipped.keep(cue.name, warn);
                                s.turn = cue.act == crate::ball::Act::Turn;
                                s.nod = cue.act == crate::ball::Act::Nod;
                                s.at = (cue.expect == Some(crate::ball::Expect::Screen)).then_some(cue.at);
                                let target = match cue.expect {
                                    Some(crate::ball::Expect::Book) => 1,
                                    Some(crate::ball::Expect::Away) => 2,
                                    _ => 0,
                                };
                                kept[cue.lean as usize][target].push(s);
                            }
                        }
                    }
                },
                (_, None) => {}
            }
            if show_preview {
                self.preview(&a)?;
            }
            std::thread::sleep((step_at + STEP).saturating_duration_since(Instant::now()));
        }
        // Nothing of a stopped tour is applied here (re-centring, a calibration's reset).
        if clock.cancelled() {
            return Err(TOUR_STOPPED.into());
        }
        Ok(match kind {
            TourKind::Check => Msg::Checked { tour, steps: check_report(script, &looks), error: None },
            TourKind::Calibrate => Msg::Calibrated(tour, self.finish_calibration(kept, &skipped, &checks).map(Box::new)),
            TourKind::Anchor => Msg::Anchored(tour, if offsets.len() < ANCHOR_LOOKS {
                Err(format!("Couldn't read your eyes on the ball ({}); tracking is left as it was.", skipped.why()))
            } else {
                let measured = [0, 1].map(|k| crate::gaze_map::median(offsets.iter().map(|o| o[k]).collect()));
                let recalibrate = measured[0].hypot(measured[1]) > RECALIBRATE;
                if !recalibrate {
                    let d = self.drift;
                    self.set_drift([0, 1].map(|k| (d[k] + 0.5 * (measured[k] - d[k])).clamp(-MAX_DRIFT, MAX_DRIFT)));
                    self.drift_camera = Some(camera.to_owned());
                }
                Ok(Anchor { measured, drift: self.drift, recalibrate })
            }),
        })
    }

    /// The tour's positions (`calibrated`); a saved calibration starts without re-centring.
    fn finish_calibration(&mut self, kept: [[Vec<FeatureSample>; 3]; 2], skipped: &Skipped, checks: &[CheckSample]) -> Result<Toured, String> {
        let t = calibrated(kept, skipped, checks, self.down_is_book)?;
        self.set_drift([0.0; 2]);
        self.drift_camera = None;
        Ok(t)
    }

    fn release_l1(&mut self) {
        self.cam = None;
        self.face = None;
        self.mesh = None;
        self.track = None;
        self.obj = None;
    }
}

/// Mean and spread (standard deviation) of luma (0..255) over the middle of the face box: the
/// cheeks, nose and eyes, not the hair or background its corners hold. 144 taps.
fn face_stats(f: &Frame, rect: [f32; 4]) -> [f32; 2] {
    const GRID: usize = 12;
    let (mut sum, mut sq) = (0.0, 0.0);
    for gy in 0..GRID {
        for gx in 0..GRID {
            let fx = rect[0] + rect[2] * (0.2 + 0.6 * (gx as f32 + 0.5) / GRID as f32);
            let fy = rect[1] + rect[3] * (0.2 + 0.6 * (gy as f32 + 0.5) / GRID as f32);
            let x = ((fx.max(0.0) * f.width as f32) as usize).min(f.width.saturating_sub(1));
            let y = ((fy.max(0.0) * f.height as f32) as usize).min(f.height.saturating_sub(1));
            let p = &f.bgra[(y * f.width + x) * 4..][..3];
            let l = 0.114 * p[0] as f32 + 0.587 * p[1] as f32 + 0.299 * p[2] as f32;
            sum += l;
            sq += l * l;
        }
    }
    let n = (GRID * GRID) as f32;
    let mean = sum / n;
    [mean, (sq / n - mean * mean).max(0.0).sqrt()]
}

/// The frame as RGBA8 at most `PREVIEW_W` wide (aspect kept), each pixel the mean of the source
/// pixels it covers, into `out` (reused). Returns the size.
fn downscale_rgba(f: &Frame, out: &mut Vec<u8>) -> (u32, u32) {
    let width = f.width.min(PREVIEW_W);
    let height = (f.height * width).checked_div(f.width).map_or(0, |h| h.max(1));
    out.clear();
    out.resize(width * height * 4, 255);
    let span = |i: usize, n: usize, src: usize| {
        let a = i * src / n;
        (a, ((i + 1) * src / n).max(a + 1).min(src))
    };
    for y in 0..height {
        let (y0, y1) = span(y, height, f.height);
        for x in 0..width {
            let (x0, x1) = span(x, width, f.width);
            let mut bgr = [0u32; 3];
            for sy in y0..y1 {
                let row = &f.bgra[(sy * f.width + x0) * 4..(sy * f.width + x1) * 4];
                for p in row.as_chunks::<4>().0 {
                    bgr[0] += p[0] as u32;
                    bgr[1] += p[1] as u32;
                    bgr[2] += p[2] as u32;
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u32;
            let dst = &mut out[(y * width + x) * 4..][..3];
            dst.copy_from_slice(&[(bgr[2] / n) as u8, (bgr[1] / n) as u8, (bgr[0] / n) as u8]);
        }
    }
    (width as u32, height as u32)
}

pub fn spawn(rx: Receiver<Cmd>, tx: Sender<Msg>, wake: Box<dyn Fn() + Send>, preview: PreviewSlot) {
    std::thread::Builder::new()
        .name("vision".into())
        .stack_size(4 << 20)
        .spawn(move || {
            unsafe {
                let _ = windows::Win32::System::Com::CoInitializeEx(
                    None,
                    windows::Win32::System::Com::COINIT_MULTITHREADED,
                );
            }
            let _ = camera::startup();
            let mut w = Worker {
                tx,
                wake,
                preview,
                seq: 0,
                cam: None,
                face: None,
                mesh: None,
                obj: None,
                last_objects: None,
                calibrations: Vec::new(),
                position: None,
                jitter: JitterMeter::default(),
                spare: None,
                down_is_book: true,
                preview_mesh: false,
                frame: Frame {
                    width: 0,
                    height: 0,
                    bgra: Vec::new(),
                },
                track: None,
                drift: [0.0; 2],
                drift_camera: None,
            };
            let mut running: Option<(String, f64)> = None;
            let mut previewing = false;
            let mut camera_id = String::new();
            let mut fast = false;
            let mut want_l2 = false;
            let mut next_monitor = Instant::now();
            let mut next_preview = Instant::now();
            // Label of the last emitted check: a change gets confirmed after FAST_SECS instead of a full interval.
            let mut last_gaze: Option<Gaze> = None;
            let mut gaze_changed = false;
            let mut health = status::CameraStatus::default();
            loop {
                let active = running.is_some() || previewing;
                let deadline = match (running.is_some(), previewing) {
                    (true, true) => next_monitor.min(next_preview),
                    (true, false) => next_monitor,
                    (false, true) => next_preview,
                    (false, false) => Instant::now(),
                };
                let cmd = if active {
                    match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                        Ok(c) => Some(c),
                        Err(RecvTimeoutError::Timeout) => None,
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                } else {
                    match rx.recv() {
                        Ok(c) => Some(c),
                        Err(_) => return,
                    }
                };
                match cmd {
                    Some(Cmd::Start { camera, interval }) => {
                        camera_id.clone_from(&camera);
                        running = Some((camera, interval));
                        next_monitor = Instant::now();
                        continue;
                    }
                    Some(Cmd::Stop) => {
                        running = None;
                        fast = false;
                        want_l2 = false;
                        last_gaze = None;
                        if !previewing {
                            w.release_l1();
                        }
                        continue;
                    }
                    Some(Cmd::Preview(camera)) => {
                        previewing = camera.is_some();
                        if let Some(id) = camera {
                            camera_id = id;
                            next_preview = Instant::now();
                        } else {
                            if let Ok(mut slot) = w.preview.lock() {
                                *slot = None;
                            }
                            w.spare = None;
                            if running.is_none() {
                                w.release_l1();
                            }
                        }
                        continue;
                    }
                    Some(Cmd::SetCalibration(cals)) => {
                        w.calibrations = cals;
                        // A fresh calibration starts at zero (`finish_calibration`); the same
                        // positions sent again keep the session's re-centring.
                        let drift = w.drift;
                        w.set_drift(drift);
                        w.position = None;
                        continue;
                    }
                    Some(Cmd::SetDownIsBook(on)) => {
                        w.down_is_book = on;
                        continue;
                    }
                    Some(Cmd::SetPreviewMesh(on)) => {
                        w.preview_mesh = on;
                        continue;
                    }
                    Some(Cmd::Fast(on)) => {
                        fast = on;
                        if on {
                            next_monitor = next_monitor
                                .min(Instant::now() + Duration::from_secs_f64(FAST_SECS));
                        }
                        continue;
                    }
                    Some(Cmd::RunL2) => {
                        want_l2 = true;
                        next_monitor = Instant::now();
                        continue;
                    }
                    Some(Cmd::Tour { tour, camera, kind, clock }) => {
                        let msg = match w.tour(tour, &camera, kind, previewing, &clock) {
                            Ok(msg) => msg,
                            Err(error) => match kind {
                                TourKind::Calibrate => Msg::Calibrated(tour, Err(error)),
                                TourKind::Check => Msg::Checked { tour, steps: Vec::new(), error: Some(error) },
                                TourKind::Anchor => Msg::Anchored(tour, Err(error)),
                            },
                        };
                        w.send(msg);
                        camera_id = camera;
                        if running.is_none() && !previewing {
                            w.release_l1();
                        }
                        next_monitor = Instant::now();
                        next_preview = Instant::now();
                        continue;
                    }
                    Some(Cmd::Quit) => return,
                    None => {}
                }

                let now = Instant::now();
                let monitor_due = running.is_some() && now >= next_monitor;
                let preview_due = previewing && now >= next_preview;
                if !monitor_due && !preview_due {
                    continue;
                }
                let id = running.as_ref().map_or(camera_id.as_str(), |r| r.0.as_str());
                let res = w
                    .ensure(id)
                    .and_then(|_| w.capture(monitor_due && want_l2, monitor_due));
                match res {
                    Ok(a) => {
                        if let Some(m) = health.captured() {
                            w.send(m);
                        }
                        // While the main window previews, every analysed frame also feeds the
                        // policy: the work is already done, and the timer bar then keeps pace
                        // with the preview.
                        if running.is_some() {
                            w.emit(&a);
                            let g = a.gaze.map(|g| g.0);
                            gaze_changed = last_gaze.is_some() && g != last_gaze;
                            last_gaze = g;
                        }
                        if monitor_due {
                            want_l2 = false;
                        }
                        if preview_due {
                            if let Err(e) = w.preview(&a) {
                                w.send(Msg::Error(e));
                            }
                        }
                    }
                    Err(e) => {
                        w.cam = None;
                        w.send(health.failed(e));
                        next_monitor = Instant::now() + Duration::from_secs(10);
                        next_preview = Instant::now() + Duration::from_secs(2);
                        continue;
                    }
                }
                if monitor_due {
                    let interval = running.as_ref().unwrap().1;
                    next_monitor = Instant::now()
                        + Duration::from_secs_f64(if fast { FAST_SECS } else { interval });
                }
                if gaze_changed {
                    next_monitor = next_monitor.min(Instant::now() + Duration::from_secs_f64(FAST_SECS));
                    gaze_changed = false;
                }
                if preview_due {
                    next_preview += Duration::from_secs_f64(PREVIEW_SECS);
                    if next_preview < Instant::now() {
                        next_preview = Instant::now();
                    }
                }
                if w.obj
                    .as_ref()
                    .is_some_and(|(_, used)| used.elapsed() > L2_IDLE_DROP)
                {
                    w.obj = None;
                }
            }
        })
        .expect("spawn vision thread");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gaze_map::sim::User;

    #[test]
    fn preflight_with_no_face_gives_up_at_its_deadline_and_stops_when_asked() {
        const NO_FACE: Option<Option<usize>> = Some(Some(0));
        const GOOD: Option<Option<usize>> = Some(None);
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        // An empty chair: frames keep arriving, none with a face. It waits, then says so.
        let mut run = Preflight::new(8, at(15_000));
        for ms in (0..15_000).step_by(100) {
            assert_eq!(run.judge(NO_FACE, false, at(ms)), None, "still waiting at {ms} ms");
        }
        assert_eq!(run.judge(NO_FACE, false, at(15_000)), Some(Err(PREFLIGHT_ADVICE[0])));
        // Blinks neither pass it nor stop it from giving up.
        let mut run = Preflight::new(2, at(1_000));
        assert_eq!(run.judge(None, false, at(0)), None);
        assert_eq!(run.judge(None, false, at(100)), None);
        assert_eq!(run.judge(NO_FACE, false, at(1_000)), Some(Err(PREFLIGHT_ADVICE[BLINKS])));
        // Stop / Esc ends it on the next frame, even a good one.
        let mut run = Preflight::new(8, at(15_000));
        assert_eq!(run.judge(NO_FACE, false, at(0)), None);
        assert_eq!(run.judge(GOOD, true, at(100)), Some(Err(TOUR_STOPPED)));
        // A face that turns up passes only after `need` good frames in a row.
        let mut run = Preflight::new(3, at(15_000));
        assert_eq!(run.judge(GOOD, false, at(0)), None);
        assert_eq!(run.judge(GOOD, false, at(100)), None);
        assert_eq!(run.judge(NO_FACE, false, at(200)), None, "a lost face restarts the run");
        for ms in [300, 400] {
            assert_eq!(run.judge(GOOD, false, at(ms)), None);
        }
        assert_eq!(run.judge(GOOD, false, at(500)), Some(Ok(())));
    }

    #[test]
    fn preflight_deadline_is_strict_even_for_the_frame_that_would_pass_it() {
        const GOOD: Option<Option<usize>> = Some(None);
        const NO_FACE: Option<Option<usize>> = Some(Some(0));
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut run = Preflight::new(2, at(1_000));
        assert_eq!(run.judge(NO_FACE, false, at(0)), None);
        assert_eq!(run.judge(GOOD, false, at(900)), None);
        // The second good frame in a row, but judged at the deadline: too late.
        assert_eq!(run.judge(GOOD, false, at(1_000)), Some(Err(PREFLIGHT_ADVICE[0])));
        // Just before the deadline it still passes.
        let mut run = Preflight::new(2, at(1_000));
        assert_eq!(run.judge(GOOD, false, at(900)), None);
        assert_eq!(run.judge(GOOD, false, at(999)), Some(Ok(())));
    }

    #[test]
    fn a_stopped_or_late_tour_goes_no_further_in_its_startup() {
        let t0 = Instant::now();
        let deadline = t0 + Duration::from_secs(15);
        assert_eq!(startup_gate(false, deadline, t0), Ok(()));
        // Stopped while it waited behind other worker work, or while the camera opened.
        assert_eq!(startup_gate(true, deadline, t0), Err(TOUR_STOPPED));
        // Opening the camera and loading the models ate the whole preflight: no capture after.
        assert_eq!(startup_gate(false, deadline, deadline), Err(STARTUP_SLOW));
        // Stop wins over lateness, so the app reports what the user did.
        assert_eq!(startup_gate(true, deadline, deadline + Duration::from_secs(60)), Err(TOUR_STOPPED));
    }

    #[test]
    fn reopening_same_camera_keeps_drift_but_switching_camera_resets_it() {
        let drift = [0.08, -0.04];
        assert_eq!(drift_for_camera(drift, Some("usb#a"), "usb#a"), (drift, Some("usb#a")));
        assert_eq!(drift_for_camera(drift, Some("usb#a"), "usb#b"), ([0.0; 2], None));
    }

    fn pose(s: &FeatureSample) -> Pose {
        Pose { area: s.values[9], center: [s.values[10], s.values[11]], gap: s.eye_gap, ..Default::default() }
    }

    fn check_sample(name: &'static str, expect: crate::ball::Expect, s: FeatureSample) -> CheckSample {
        CheckSample { name, expect, at: s.at, face: Some(pose(&s)), sample: Some(s), quality: Quality::default() }
    }

    #[test]
    fn mostly_unsure_check_scores_unjudged_looks_as_wrong() {
        use crate::ball::Expect;
        let toured = tour_positions(simulated_tour(), &Skipped::default()).unwrap();
        let mut u = User::new(55.0, 12);
        let shut = |mut s: FeatureSample| {
            (s.values[7], s.values[8]) = (0.01, 0.01);
            s
        };
        let mut looks = Vec::new();
        for (name, expect, s) in [("screen", Expect::Screen, u.at([0.5, 0.5], [0.0, 0.0])), ("book", Expect::Book, u.book(0.0)), ("away", Expect::Away, u.away(1.0, 50.0))] {
            // One clear, correct look cannot rescue nine whose eyes were shut.
            looks.push(check_sample(name, expect, s.clone()));
            looks.extend((0..9).map(|_| check_sample(name, expect, shut(s.clone()))));
        }
        let score = score_check(&toured, &looks, &["screen", "book", "away"], false);
        assert!((score.score - 0.1).abs() < 1e-6, "{score:?}");
        assert!((score.unsure - 0.9).abs() < 1e-6, "{score:?}");
        assert_eq!(score.engine, "New");
    }

    #[test]
    fn embedded_models_load_in_tract() {
        FaceModel::load().unwrap();
        MeshModel::load().unwrap();
        ObjectModel::load().unwrap();
    }

    fn report_script() -> [crate::ball::Cue; 4] {
        use crate::ball::{Act, Cue, Expect, Toward};
        let cue = |act, secs, name, expect| Cue { act, at: [0.5, 0.5], secs, say: "", name, expect, lean: false, check: false, gate: false };
        [
            cue(Act::Look, 3.0, "Centre", Some(Expect::Screen)),
            cue(Act::Look, 1.0, "", None),
            cue(Act::Book, 4.0, "Book", Some(Expect::Book)),
            cue(Act::Away(Toward::Right), 3.8, "Looking away", Some(Expect::Away)),
        ]
    }

    fn check_look(t: f32, gaze: Option<Gaze>) -> CheckLook {
        CheckLook { t, gaze, eye_px: 30.0, position: Some("Near"), quality: Quality::default(), low_quality: false }
    }

    #[test]
    fn check_scores_each_step_after_the_eyes_settle() {
        let look = check_look;
        let looks = [
            // Still gliding there: not scored.
            look(0.2, Some(Gaze::Away)),
            look(1.0, Some(Gaze::Screen)),
            look(2.0, Some(Gaze::Screen)),
            look(2.9, None),
            // The unscored cue between.
            look(3.5, Some(Gaze::Away)),
            // Turning down to the book.
            look(5.0, Some(Gaze::Screen)),
            look(6.0, Some(Gaze::Book)),
            look(7.5, Some(Gaze::Away)),
            // The ball leaving for the edge, the head turning away: not scored; then one away
            // look and one that stayed on the book.
            look(8.5, Some(Gaze::Book)),
            look(8.0 + crate::ball::settle(&report_script()[3]) - 0.05, Some(Gaze::Book)),
            look(8.0 + crate::ball::settle(&report_script()[3]) + 0.05, Some(Gaze::Away)),
            look(11.5, Some(Gaze::Book)),
        ];
        let r = check_report(&report_script(), &looks);
        assert_eq!(r.len(), 3);
        assert_eq!((r[0].looks, r[0].right, r[0].unsure, r[0].away), (3, 2, 1, 0));
        assert_eq!((r[1].name, r[1].expect, r[1].looks, r[1].right, r[1].away, r[1].other), ("Book", "book", 2, 1, 1, 0));
        assert_eq!((r[2].expect, r[2].looks, r[2].right, r[2].away, r[2].other), ("away", 2, 1, 0, 1));
        assert_eq!((r[0].eye_px, r[0].position), (30.0, Some("Near")));
        assert!(r.iter().all(|s| s.advice.is_none() && s.low_quality == 0));
    }

    #[test]
    fn check_step_mostly_held_for_poor_frames_says_what_to_fix() {
        let dark = crate::policy::assess(&Signals { luma: 30.0, ..Default::default() }, None);
        let poor = |t| CheckLook { quality: dark, low_quality: true, ..check_look(t, None) };
        let looks = [
            check_look(1.0, Some(Gaze::Screen)),
            poor(1.3),
            poor(1.6),
            poor(1.9),
            poor(2.2),
            // The book reads fine but for one poor frame.
            check_look(5.0, Some(Gaze::Book)),
            check_look(5.5, Some(Gaze::Book)),
            check_look(6.0, Some(Gaze::Book)),
            poor(6.5),
        ];
        let r = check_report(&report_script(), &looks);
        assert_eq!((r[0].looks, r[0].unsure, r[0].low_quality), (5, 4, 4));
        assert_eq!(r[0].advice, Some("too dark: add light in front of you"));
        assert_eq!((r[1].low_quality, r[1].advice), (1, None));
    }

    /// Both halves of a simulated tour, as `tour` keeps them.
    fn simulated_tour() -> [[Vec<FeatureSample>; 3]; 2] {
        [User::new(55.0, 1).tour_half(false), User::new(70.0, 2).tour_half(true)]
    }

    fn skipped(r: Reject, n: usize) -> Skipped {
        let mut s = Skipped::default();
        (0..n).for_each(|_| s.all.add(r));
        s
    }

    #[test]
    fn tour_saves_sitting_up_and_leaning_back_with_one_screen_map() {
        let t = tour_positions(simulated_tour(), &Skipped::default()).unwrap();
        let lean = t.lean.expect("leaning back saved");
        assert!(!t.upright.lean && lean.lean && t.note.is_none());
        assert!(t.upright.map.is_some() && t.upright.map == lean.map);
        assert_eq!(lean.away_samples.len(), 12, "leaning back keeps its own away looks");
        assert_eq!(lean.version, crate::config::CAL_VERSION);
        // Leaning back over one spot: saved, but its few far looks don't steer the map.
        let mut short = simulated_tour();
        short[1][0].truncate(4);
        let t = tour_positions(short, &Skipped::default()).unwrap();
        assert!(t.lean.is_some() && t.note.unwrap().contains("Leaning back read only 1 of its 5"));
        assert_eq!(t.upright.map, crate::gaze_map::fit_tour(&simulated_tour()[0][0], &[]));
        // No face at the book leaning back: sitting up alone, saying why.
        let mut no_lean_book = simulated_tour();
        no_lean_book[1][1].clear();
        let t = tour_positions(no_lean_book, &skipped(Reject::NoFace, 9)).unwrap();
        let note = t.note.unwrap();
        assert!(t.lean.is_none() && note.contains("weren't read at your book (face not found"), "{note}");
    }

    #[test]
    fn sparse_screen_looks_are_saved_with_coverage_and_map_warnings() {
        // The bottom edge and bottom corners never read clearly: saved, naming them.
        let mut tour = simulated_tour();
        tour[0][0].retain(|s| s.at.is_none_or(|a| a[1] < 0.9));
        let t = tour_positions(tour, &skipped(Reject::Small, 9)).unwrap();
        let note = t.note.unwrap();
        assert!(t.upright.map.is_some() && note.contains("6 of the 9") && note.contains("bottom edge") && note.contains("bottom-right corner"), "{note}");
        // Eyes read at one screen spot only, nothing leaning back: too little for a map, so the
        // head-pose position is saved and the note says so.
        let mut one_spot = simulated_tour();
        let first = one_spot[0][0].iter().find_map(|s| s.at).unwrap();
        one_spot[0][0].retain(|s| s.at == Some(first));
        one_spot[1][0].clear();
        let t = calibrated(one_spot, &skipped(Reject::Small, 9), &[], false).unwrap();
        let note = t.note.unwrap();
        assert!(t.upright.map.is_none() && t.upright.screen.is_some() && t.lean.is_none(), "{note}");
        assert!(note.contains("1 of the 9") && note.contains("head direction only"), "{note}");
    }

    #[test]
    fn calibration_keeps_moving_eyes_with_a_warning_and_drops_unreadable_ones() {
        let mut user = User::new(55.0, 3);
        let s = user.at([0.5, 0.45], [0.0, 0.0]);
        let clear = crate::policy::assess(&Signals { detector: 0.9, presence: Some(0.99), jitter: Some(1.0), ..Default::default() }, Some(&s));
        let issue = |l: &FeatureSample, prev: Option<[f32; 2]>, anchor| look_issue(l, rough_gaze(l), prev, &clear, anchor);
        assert_eq!(issue(&s, None, false), Ok(None));
        // Looks either side of the 5° line, the eyes really turning towards the right edge.
        let moved = |x: f32, user: &mut User| {
            let to = user.at([x, 0.45], [0.0, 0.0]);
            let [a, b] = [rough_gaze(&s), rough_gaze(&to)];
            ((a[0] - b[0]).hypot(a[1] - b[1]), to)
        };
        let steps: Vec<(f32, FeatureSample)> = (1..50).map(|k| moved(0.5 + k as f32 * 0.01, &mut user)).collect();
        let under = steps.iter().filter(|m| m.0 <= MOVING_DEG).max_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
        let over = steps.iter().filter(|m| m.0 > MOVING_DEG).min_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
        assert!(under.0 > MOVING_DEG - 1.0 && over.0 < MOVING_DEG + 1.0, "{} {}", under.0, over.0);
        assert_eq!(issue(&under.1, Some(rough_gaze(&s)), false), Ok(None));
        assert_eq!(issue(&over.1, Some(rough_gaze(&s)), false), Ok(Some(Reject::Moving)), "calibrating keeps it, warned");
        assert_eq!(issue(&over.1, Some(rough_gaze(&s)), true), Err(Reject::Moving), "re-centring leaves it out");
        let mut lost = s.clone();
        lost.values[3] = 1.25;
        assert_eq!(issue(&lost, None, false), Err(Reject::Iris));
        // The far eye of a turned head may read anything: it isn't held against the look.
        let mut turned = lost.clone();
        turned.eye_px = [8.0, 30.0];
        assert_eq!(issue(&turned, None, false), Ok(None));
        let mut apart = s.clone();
        apart.values[5] = apart.values[3] + 0.35;
        assert_eq!(issue(&apart, None, false), Err(Reject::Iris));
        // Eyes under 12 px can't be read at all.
        let tiny = FeatureSample { eye_px: [10.0, 9.0], ..s.clone() };
        assert_eq!(issue(&tiny, None, false), Err(Reject::Small));
        // Kept moving looks are counted in the saved note.
        let mut warned = Skipped::default();
        warned.keep("Middle", issue(&over.1, Some(rough_gaze(&s)), false).unwrap());
        let note = tour_positions(simulated_tour(), &warned).unwrap().note.unwrap();
        assert!(note.contains("1 of 1 looks saved were unclear (eyes kept moving"), "{note}");
    }

    #[test]
    fn dim_or_jittery_tours_with_readable_eyes_save_the_same_positions_with_a_warning() {
        let tour = simulated_tour();
        let q = |sig: Signals| crate::policy::assess(&sig, Some(&tour[0][0][0]));
        let dim = q(Signals { luma: 30.0, ..Default::default() });
        let jittery = q(Signals { jitter: Some(10.0), ..Default::default() });
        assert!(dim.score < CAL_QUALITY && jittery.score < CAL_QUALITY, "{dim:?} {jittery:?}");
        let mut warned = Skipped::default();
        let n = tour.iter().flatten().map(Vec::len).sum::<usize>();
        for k in 0..n {
            warned.keep("Book", unclear(if k % 3 == 0 { &jittery } else { &dim }));
        }
        let clean = calibrated(simulated_tour(), &Skipped::default(), &[], false).unwrap();
        let t = calibrated(tour, &warned, &[], false).unwrap();
        assert!(t.upright.map == clean.upright.map && t.lean.is_some(), "the looks, not the light, make the positions");
        let note = t.note.unwrap();
        assert!(note.contains(&format!("{n} of {n} looks saved were unclear (too dark: add light in front of you)")), "{note}");
        // Without a face on the book, there is nothing to save.
        let mut no_book = simulated_tour();
        no_book[0][1].clear();
        let e = calibrated(no_book, &skipped(Reject::NoFace, 40), &[], false).err().unwrap();
        assert!(e.contains("weren't read at your book") && e.contains("face not found"), "{e}");
        let e = calibrated(Default::default(), &skipped(Reject::NoFace, 90), &[], false).err().unwrap();
        assert!(e.contains("the screen or your book or looking away"), "{e}");
    }

    #[test]
    fn a_poor_check_with_face_and_eyes_is_saved_with_its_advice() {
        let mut user = User::new(55.0, 5);
        let mut checks = Vec::new();
        // Every check step spent looking at the screen's centre: book and away read wrong.
        for c in crate::ball::TOUR.iter().filter(|c| c.check) {
            let Some(expect) = c.expect else { continue };
            (0..6).for_each(|_| checks.push(check_sample(c.name, expect, user.at([0.5, 0.5], [0.0, 0.0]))));
        }
        let t = calibrated(simulated_tour(), &Skipped::default(), &checks, false).unwrap();
        let score = t.upright.score.as_ref().unwrap();
        assert!(score.score < 0.5, "{score:?}");
        let note = t.note.unwrap();
        assert!(note.contains(&format!("The check read {}% right", (score.score * 100.0).round())), "{note}");
    }

    #[test]
    fn check_scores_unseen_looks_per_target_and_names_the_weakest() {
        use crate::ball::{Expect, CHECK_DOTS};
        let t = tour_positions(simulated_tour(), &Skipped::default()).unwrap();
        let mut user = User::new(58.0, 11);
        let mut looks = Vec::new();
        for spot in CHECK_DOTS {
            for _ in 0..5 {
                looks.push(check_sample("spot", Expect::Screen, user.at(spot, [0.0, 0.0])));
            }
        }
        for k in 0..6 {
            looks.push(check_sample("book", Expect::Book, user.book(k as f32)));
            looks.push(check_sample("away", Expect::Away, user.away(1.0, 48.0 + k as f32)));
        }
        let s = score_check(&t, &looks, &["spot", "book", "away"], true);
        assert!(s.score > 0.95 && s.unsure == 0.0, "{s:?}");
        assert!(s.screen_error.unwrap() < 0.06, "{s:?}");
        // Poor frames count as not judged, as they would live.
        let dark = crate::policy::assess(&Signals { luma: 30.0, ..Default::default() }, None);
        let poor: Vec<CheckSample> = looks.iter().map(|l| CheckSample { quality: dark, sample: l.sample.clone(), ..*l }).collect();
        let s = score_check(&t, &poor, &["spot", "book", "away"], true);
        assert!(s.score == 0.0 && s.unsure == 1.0 && s.screen_error.is_none(), "{s:?}");
        // The away step spent on the screen instead: that step scores 0 and is the weakest.
        for l in looks.iter_mut().filter(|l| l.name == "away") {
            let s = user.at([0.5, 0.5], [0.0, 0.0]);
            l.face = Some(pose(&s));
            l.sample = Some(FeatureSample { at: None, ..s });
        }
        let s = score_check(&t, &looks, &["spot", "book", "away"], true);
        assert_eq!((s.weakest.as_str(), s.weakest_score), ("away", 0.0));
        assert!((s.score - 2.0 / 3.0).abs() < 0.05, "{s:?}");
        // Eyes shut through the whole check: nothing judged reads as nothing right, and a step
        // the camera never saw is the weakest.
        let shut: Vec<CheckSample> = looks
            .iter()
            .filter(|l| l.name != "book")
            .map(|l| {
                let mut s = l.sample.clone().unwrap();
                (s.values[7], s.values[8]) = (0.02, 0.02);
                CheckSample { sample: Some(s), ..*l }
            })
            .collect();
        let s = score_check(&t, &shut, &["spot", "book", "away"], true);
        assert!(s.score == 0.0 && s.unsure == 1.0 && s.weakest_score == 0.0, "{s:?}");
    }

    #[test]
    fn tour_keeps_looks_only_from_settled_labelled_cues() {
        use crate::ball::{settle, TOUR};
        // The centre cue: its first moments are the eyes landing.
        assert!(labelled_at(TOUR, 0.1).is_none());
        assert_eq!(labelled_at(TOUR, settle(&TOUR[0]) + 0.1).map(|c| c.name), Some("Centre"));
        // The cue announcing the book is not labelled.
        let announce: f32 = TOUR.iter().take_while(|c| !(c.expect.is_none() && c.say.contains("book"))).map(|c| c.secs).sum();
        assert!(labelled_at(TOUR, announce + 1.5).is_none());
        // Leaning back's looks say so.
        let lean_at: f32 = TOUR.iter().take_while(|c| !c.lean).map(|c| c.secs).sum::<f32>() + 1.5;
        assert!(labelled_at(TOUR, lean_at).is_some_and(|c| c.lean));
    }

    /// Left half red, right half blue, as the camera's BGRA.
    fn halves(width: usize, height: usize) -> Frame {
        let mut bgra = vec![0u8; width * height * 4];
        for (i, p) in bgra.chunks_exact_mut(4).enumerate() {
            p.copy_from_slice(if i % width < width / 2 { &[0, 0, 255, 255] } else { &[255, 0, 0, 255] });
        }
        Frame { width, height, bgra }
    }

    #[test]
    fn preview_is_rgba_at_most_640_wide_and_not_mirrored() {
        let mut buf = Vec::new();
        for ((w, h), want) in [((1280, 720), (640, 360)), ((1920, 1080), (640, 360)), ((480, 640), (480, 640)), ((1000, 750), (640, 480))] {
            let size = downscale_rgba(&halves(w, h), &mut buf);
            assert_eq!(size, want);
            let (pw, ph) = (size.0 as usize, size.1 as usize);
            assert_eq!(buf.len(), pw * ph * 4);
            let px = |x: usize, y: usize| &buf[(y * pw + x) * 4..][..4];
            assert_eq!((px(2, ph / 2), px(pw - 3, ph / 2)), (&[255, 0, 0, 255][..], &[0, 0, 255, 255][..]), "{w}x{h}");
        }
        // The buffer is reused, not reallocated.
        let cap = buf.capacity();
        let ptr = buf.as_ptr();
        downscale_rgba(&halves(1280, 720), &mut buf);
        assert_eq!((buf.capacity(), buf.as_ptr()), (cap, ptr));
        // Frames no wider than the preview pass through unchanged.
        downscale_rgba(&halves(3, 1), &mut buf);
        assert_eq!(&buf[..], &[255, 0, 0, 255, 0, 0, 255, 255, 0, 0, 255, 255]);
        // Box filter: each preview pixel is the mean of the camera pixels it covers.
        let mut f = halves(1280, 2);
        for y in 0..2 {
            f.bgra[(y * 1280 + 1) * 4..][..4].copy_from_slice(&[255, 0, 0, 255]);
        }
        assert_eq!(downscale_rgba(&f, &mut buf), (640, 1));
        assert_eq!(&buf[..8], &[127, 0, 127, 255, 255, 0, 0, 255]);
    }

    #[test]
    fn frame_quality_reads_the_light_and_a_face_leaving_the_picture() {
        let frame = |level: fn(usize, usize) -> u8| {
            let (width, height) = (320, 240);
            let mut bgra = vec![255u8; width * height * 4];
            for (i, p) in bgra.chunks_exact_mut(4).enumerate() {
                let l = level(i % width, i / width);
                p[..3].copy_from_slice(&[l, l, l]);
            }
            Frame { width, height, bgra }
        };
        let face = |rect| Face { score: 0.9, rect, landmarks: [[0.0; 2]; 4], aspect: 4.0 / 3.0 };
        let lit = frame(|x, y| if (x / 4 + y / 4) % 2 == 0 { 90 } else { 170 });
        let q = frame_quality(&lit, &face([0.3, 0.3, 0.4, 0.4]), None, None, None);
        assert!(q.issues.is_empty() && q.score > 0.95, "{q:?}");
        let dark = frame(|x, y| if (x / 4 + y / 4) % 2 == 0 { 15 } else { 35 });
        let q = frame_quality(&dark, &face([0.3, 0.3, 0.4, 0.4]), None, None, None);
        assert!(q.low() && q.head < crate::policy::LIVE_QUALITY && q.issues.contains(Issue::Dark), "{q:?}");
        let flat = frame(|_, _| 128);
        assert!(frame_quality(&flat, &face([0.3, 0.3, 0.4, 0.4]), None, None, None).issues.contains(Issue::Blurry));
        // Half the face box past the right edge.
        let q = frame_quality(&lit, &face([0.8, 0.3, 0.4, 0.4]), None, None, None);
        assert!(q.issues.contains(Issue::Hidden), "{q:?}");
    }

    #[test]
    fn jitter_is_measured_between_close_frames_and_resets_on_a_blink() {
        let mut u = User { jitter: 0.0, ..User::new(55.0, 5) };
        let here = u.at([0.5, 0.5], [0.0, 0.0]);
        let there = u.at([1.0, 0.5], [0.0, 0.0]);
        let (a, b) = (rough_gaze(&here), rough_gaze(&there));
        let step = (a[0] - b[0]).hypot(a[1] - b[1]);
        assert!(step > 5.0, "{step}");
        let mut m = JitterMeter::default();
        assert_eq!(m.update(Some(&here)), None, "nothing to compare yet");
        assert_eq!(m.update(Some(&here)), Some(0.0));
        let j = m.update(Some(&there)).unwrap();
        assert!((j - step / 2.0).abs() < 1e-3, "{j} vs {step}");
        let j2 = m.update(Some(&here)).unwrap();
        assert!(j2 > j, "back and forth keeps it high: {j2}");
        let mut blink = here.clone();
        (blink.values[7], blink.values[8]) = (0.01, 0.01);
        assert_eq!(m.update(Some(&blink)), None);
        assert_eq!(m.update(Some(&here)), None, "starts over after a blink");
    }
}
