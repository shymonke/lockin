//! The calibrated screen map: where on the monitor a look lands, as fractions of the monitor
//! (x right, y down; the screen is 0..1 on both), with how far off the map's own fit was.
//!
//! Each calibration look at the ball keeps the ball's spot. A small ridge regression, refit with
//! Huber weights so a stray look can't drag it, maps the look's gaze angles to that spot. The
//! angles already hold the head (head yaw/pitch plus the eyes' turn in the head, with gains fitted
//! from the head-turn and head-tip steps); the map also takes how much nearer or farther than
//! usual the face is and where it sits in the frame, because the same spot on the monitor is a
//! smaller angle from farther back and a different one from beside it. One map covers sitting up
//! and leaning back: both halves of the tour feed it.

use crate::config::FeatureSample;
use crate::policy::{eyes_gaze_pitch, eyes_gaze_yaw};
use serde::{Deserialize, Serialize};

/// Map inputs: constant, gaze yaw, gaze pitch, each times the distance change, the distance
/// change, face centre x and y relative to sitting up.
pub const INPUTS: usize = 8;

/// Ridge penalty on the standardised inputs (the constant is free).
const RIDGE: f32 = 0.5;
/// Huber refits and their cut-off in robust standard deviations.
const HUBER_PASSES: usize = 4;
const HUBER_K: f32 = 1.345;
/// Floor for the fit's spread (screen fractions): a handful of perfect looks would otherwise make
/// the screen edge razor sharp.
const MIN_SIGMA: f32 = 0.02;
/// Fewest fitting looks, and the fewest distinct ball spots among them.
pub const MIN_LOOKS: usize = 30;
pub const MIN_SPOTS: usize = 6;

/// How near the face is, in log units: up by ln 2 when it comes twice as close. Two measures of
/// the same thing, averaged: the gap between the irises (shrinks with distance, and as the head
/// turns, so the turn is divided out) and the face box (its area shrinks with distance squared).
/// `gap` and `area` in frame-height units and frame fractions; `None` when either is unknown.
pub fn nearness(gap: f32, area: f32, head_yaw_deg: f32) -> Option<f32> {
    if !(gap > 0.0 && area > 0.0) {
        return None;
    }
    let gap = gap / head_yaw_deg.to_radians().cos().max(0.5);
    Some(0.5 * gap.ln() + 0.25 * area.ln())
}

/// `nearness` of a calibration or live look.
pub fn sample_nearness(s: &FeatureSample) -> Option<f32> {
    nearness(s.eye_gap, s.values[9], s.values[0])
}

/// Gaze yaw and pitch (degrees) with a user's fitted gains.
pub fn gaze_angles(s: &FeatureSample, yaw_gain: f32, pitch_gain: f32) -> [f32; 2] {
    [eyes_gaze_yaw(&s.values, s.eye_px, yaw_gain), eyes_gaze_pitch(&s.values, s.eye_px, pitch_gain)]
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ScreenMap {
    /// Eye gains (see `policy::fit_eye_gain`, `policy::fit_pitch_gain`) and whether each came
    /// from the user's own head-turn / head-tip step rather than the default.
    pub yaw_gain: f32,
    pub pitch_gain: f32,
    pub yaw_fitted: bool,
    pub pitch_fitted: bool,
    /// Sitting up: median nearness and face centre of the still screen looks.
    pub near0: f32,
    pub center0: [f32; 2],
    /// Input standardisation and the fitted weights for x and y.
    pub mean: [f32; INPUTS],
    pub scale: [f32; INPUTS],
    pub u: [f32; INPUTS],
    pub v: [f32; INPUTS],
    /// Robust spread of the fitting looks around their spots (x, y), screen fractions.
    pub sigma: [f32; 2],
    /// Session-only re-centring from the focus-block check (`vision::Worker::anchor`): added to
    /// every prediction. Never saved; a new calibration starts at zero.
    #[serde(skip)]
    pub drift: [f32; 2],
}

impl ScreenMap {
    fn inputs(&self, s: &FeatureSample) -> [f32; INPUTS] {
        let [yaw, pitch] = gaze_angles(s, self.yaw_gain, self.pitch_gain);
        let d = sample_nearness(s).map_or(0.0, |n| n - self.near0);
        [1.0, yaw, pitch, yaw * d, pitch * d, d, s.values[10] - self.center0[0], s.values[11] - self.center0[1]]
    }

    fn standardised(&self, s: &FeatureSample) -> [f32; INPUTS] {
        let x = self.inputs(s);
        std::array::from_fn(|i| (x[i] - self.mean[i]) / self.scale[i])
    }

    /// Where the look lands without the session's re-centring.
    pub fn predict_raw(&self, s: &FeatureSample) -> [f32; 2] {
        let z = self.standardised(s);
        let dot = |w: &[f32; INPUTS]| w.iter().zip(&z).map(|(a, b)| a * b).sum::<f32>();
        [dot(&self.u), dot(&self.v)]
    }

    /// Where on the monitor the look lands (0..1 is on the screen).
    pub fn predict(&self, s: &FeatureSample) -> [f32; 2] {
        let [u, v] = self.predict_raw(s);
        [u + self.drift[0], v + self.drift[1]]
    }

    /// Fit the map to `looks` (each with its ball spot in `at`); the gains and the sitting-up
    /// baseline come from the caller. `None` with too few looks or spots to pin it down.
    pub fn fit(looks: &[&FeatureSample], yaw_gain: (f32, bool), pitch_gain: (f32, bool), near0: f32, center0: [f32; 2]) -> Option<ScreenMap> {
        let mut spots: Vec<[f32; 2]> = looks.iter().filter_map(|s| s.at).collect();
        spots.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
        spots.dedup_by(|a, b| (a[0] - b[0]).abs() < 1e-3 && (a[1] - b[1]).abs() < 1e-3);
        let looks: Vec<&FeatureSample> = looks.iter().copied().filter(|s| s.at.is_some()).collect();
        if looks.len() < MIN_LOOKS || spots.len() < MIN_SPOTS {
            return None;
        }
        let mut map = ScreenMap {
            yaw_gain: yaw_gain.0,
            yaw_fitted: yaw_gain.1,
            pitch_gain: pitch_gain.0,
            pitch_fitted: pitch_gain.1,
            near0,
            center0,
            scale: [1.0; INPUTS],
            ..Default::default()
        };
        let raw: Vec<[f32; INPUTS]> = looks.iter().map(|s| map.inputs(s)).collect();
        let n = raw.len() as f32;
        for i in 1..INPUTS {
            let mean = raw.iter().map(|x| x[i]).sum::<f32>() / n;
            let var = raw.iter().map(|x| (x[i] - mean).powi(2)).sum::<f32>() / n;
            map.mean[i] = mean;
            // An input that didn't move (one posture, a head held dead still) gets no weight
            // rather than an enormous one.
            map.scale[i] = var.sqrt().max(1e-3);
        }
        let x: Vec<[f32; INPUTS]> = raw.iter().map(|r| std::array::from_fn(|i| (r[i] - map.mean[i]) / map.scale[i])).collect();
        let mut sigma = [0.0; 2];
        for (axis, sigma) in sigma.iter_mut().enumerate() {
            let y: Vec<f32> = looks.iter().map(|s| s.at.unwrap()[axis]).collect();
            let mut w = vec![1.0f32; y.len()];
            let mut beta = [0.0f32; INPUTS];
            for pass in 0..=HUBER_PASSES {
                beta = ridge(&x, &y, &w)?;
                let resid: Vec<f32> = x.iter().zip(&y).map(|(xi, yi)| yi - xi.iter().zip(&beta).map(|(a, b)| a * b).sum::<f32>()).collect();
                let s = robust_sd(&resid);
                *sigma = s;
                if pass == HUBER_PASSES {
                    break;
                }
                let k = HUBER_K * s.max(1e-4);
                for (wi, r) in w.iter_mut().zip(&resid) {
                    *wi = if r.abs() <= k { 1.0 } else { k / r.abs() };
                }
            }
            if axis == 0 { map.u = beta } else { map.v = beta }
        }
        map.sigma = sigma.map(|s| s.max(MIN_SIGMA));
        Some(map)
    }
}

/// 1.4826 × median absolute deviation: the standard deviation of the bulk, ignoring outliers.
pub fn robust_sd(r: &[f32]) -> f32 {
    let med = median(r.to_vec());
    1.4826 * median(r.iter().map(|x| (x - med).abs()).collect())
}

pub fn median(mut v: Vec<f32>) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f32::total_cmp);
    let m = v.len() / 2;
    if v.len() % 2 == 1 { v[m] } else { (v[m - 1] + v[m]) * 0.5 }
}

/// Weighted ridge regression (no penalty on input 0, the constant): solves
/// (XᵀWX + λI′) β = XᵀWy. `None` if the system is singular.
fn ridge(x: &[[f32; INPUTS]], y: &[f32], w: &[f32]) -> Option<[f32; INPUTS]> {
    let mut a = [[0f64; INPUTS]; INPUTS];
    let mut b = [0f64; INPUTS];
    for ((xi, &yi), &wi) in x.iter().zip(y).zip(w) {
        for r in 0..INPUTS {
            b[r] += (wi * xi[r] * yi) as f64;
            for c in 0..INPUTS {
                a[r][c] += (wi * xi[r] * xi[c]) as f64;
            }
        }
    }
    for (i, row) in a.iter_mut().enumerate().skip(1) {
        row[i] += RIDGE as f64;
    }
    solve(a, b).map(|s| s.map(|v| v as f32))
}

/// Gaussian elimination with partial pivoting.
fn solve(mut a: [[f64; INPUTS]; INPUTS], mut b: [f64; INPUTS]) -> Option<[f64; INPUTS]> {
    for col in 0..INPUTS {
        let pivot = (col..INPUTS).max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))?;
        if a[pivot][col].abs() < 1e-12 {
            return None;
        }
        a.swap(col, pivot);
        b.swap(col, pivot);
        let (head, tail) = a.split_at_mut(col + 1);
        let pivot_row = &head[col];
        for (i, row) in tail.iter_mut().enumerate() {
            let f = row[col] / pivot_row[col];
            for (x, p) in row[col..].iter_mut().zip(&pivot_row[col..]) {
                *x -= f * p;
            }
            b[col + 1 + i] -= f * b[col];
        }
    }
    let mut out = [0f64; INPUTS];
    for r in (0..INPUTS).rev() {
        let s: f64 = (r + 1..INPUTS).map(|c| a[r][c] * out[c]).sum();
        out[r] = (b[r] - s) / a[r][r];
    }
    out.iter().all(|v| v.is_finite()).then_some(out)
}

/// The screen map from a calibration tour's screen looks: eye gains from the head-turn and
/// head-tip steps (the default where those didn't fit), the sitting-up baseline from its still
/// looks, then the looks of both halves.
pub fn fit_tour(upright: &[FeatureSample], lean: &[FeatureSample]) -> Option<ScreenMap> {
    use crate::policy::{fit_eye_gain, fit_pitch_gain, DEFAULT_EYE_GAIN};
    let gain = |g: Option<f32>| (g.unwrap_or(DEFAULT_EYE_GAIN), g.is_some());
    let still: Vec<&FeatureSample> = upright.iter().filter(|s| !s.turn && !s.nod).collect();
    let near: Vec<f32> = still.iter().filter_map(|s| sample_nearness(s)).collect();
    if near.is_empty() {
        return None;
    }
    let center0 = [10, 11].map(|i| median(still.iter().map(|s| s.values[i]).collect()));
    let looks: Vec<&FeatureSample> = upright.iter().chain(lean).collect();
    ScreenMap::fit(&looks, gain(fit_eye_gain(upright)), gain(fit_pitch_gain(upright)), median(near), center0)
}

/// A simulated user for the tests: eyes `dist` cm from a 34 × 21 cm screen whose top edge holds
/// the camera, eyes turning in the head with their own gains, looks made the way
/// `vision::feature_sample` makes them, with a little deterministic jitter.
#[cfg(test)]
pub mod sim {
    use crate::config::FeatureSample;
    use crate::policy::{gaze_pitch, DEFAULT_EYE_GAIN, SCREEN_DOTS};

    const SCREEN_CM: [f32; 2] = [34.0, 21.0];
    /// Eyes this far below the camera (the screen's top edge).
    const EYES_BELOW_CM: f32 = 6.0;
    /// At `NEAR_CM`: face box share of the frame, iris gap in frame heights, eye width in pixels.
    const NEAR_CM: f32 = 55.0;
    const AREA: f32 = 0.08;
    const GAP: f32 = 0.2;
    const EYE_PX: f32 = 30.0;
    pub const OPEN: f32 = 0.28;

    #[derive(Clone, Copy)]
    pub struct User {
        pub yaw_gain: f32,
        pub pitch_gain: f32,
        pub dist: f32,
        /// Jitter in degrees, and the generator's state.
        pub jitter: f32,
        pub seed: u32,
    }

    impl User {
        pub fn new(dist: f32, seed: u32) -> User {
            User { yaw_gain: 3.4, pitch_gain: 2.9, dist, jitter: 0.4, seed }
        }

        /// Gaze angles (yaw right, pitch down, degrees) from the eyes to a monitor spot.
        pub fn to_spot(&self, at: [f32; 2]) -> [f32; 2] {
            let x = (at[0] - 0.5) * SCREEN_CM[0];
            let y = at[1] * SCREEN_CM[1] - EYES_BELOW_CM;
            [x.atan2(self.dist).to_degrees(), y.atan2(self.dist).to_degrees()]
        }

        fn noise(&mut self) -> f32 {
            self.seed = self.seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((self.seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0) * self.jitter
        }

        /// The head at `head` (yaw, pitch), the gaze at `gaze`, the lids `open`.
        pub fn look(&mut self, head: [f32; 2], gaze: [f32; 2], open: f32) -> FeatureSample {
            let turn = [gaze[0] + self.noise() - head[0], gaze[1] + self.noise() - head[1]];
            let ix = 0.5 + turn[0].to_radians().sin() / self.yaw_gain;
            let iy = 0.5 + 3.0 * turn[1].to_radians().sin() / self.pitch_gain;
            let k = NEAR_CM / self.dist;
            let px = EYE_PX * k;
            FeatureSample {
                values: vec![head[0], head[1], 0.0, ix, iy, ix, iy, open, open, AREA * k * k, 0.5, 0.5, 0.0, 0.0, gaze_pitch(head[1], iy, DEFAULT_EYE_GAIN)],
                eye_px: [px, px],
                eye_gap: GAP * k * head[0].to_radians().cos(),
                ..Default::default()
            }
        }

        /// Eyes on a monitor spot with the head at `head`, labelled with the spot.
        pub fn at(&mut self, spot: [f32; 2], head: [f32; 2]) -> FeatureSample {
            let g = self.to_spot(spot);
            FeatureSample { at: Some(spot), ..self.look(head, g, OPEN) }
        }

        /// Reading the book on the desk in front: head tipped 22°, eyes 45° down.
        pub fn book(&mut self, yaw: f32) -> FeatureSample {
            self.look([0.0, 22.0], [yaw, 45.0], 0.16)
        }

        /// Looking off to one side (`side` ±1), head turned part of the way.
        pub fn away(&mut self, side: f32, deg: f32) -> FeatureSample {
            self.look([side * 20.0, 0.0], [side * deg, 0.0], OPEN)
        }

        /// One half of the calibration tour as the tour keeps it: [screen, book, away].
        /// Sitting up: the nine spots, the head tip and the head turn; leaning back: the centre
        /// and the edges.
        pub fn tour_half(&mut self, lean: bool) -> [Vec<FeatureSample>; 3] {
            let dots = if lean { &SCREEN_DOTS[..5] } else { &SCREEN_DOTS[..] };
            let mut screen = Vec::new();
            for &d in dots {
                for _ in 0..8 {
                    screen.push(self.at(d, [0.0, 0.0]));
                }
            }
            if !lean {
                for k in 0..12 {
                    let h = -12.0 + 24.0 * k as f32 / 11.0;
                    screen.push(FeatureSample { nod: true, ..self.at(SCREEN_DOTS[0], [0.0, h]) });
                }
                for k in 0..12 {
                    let h = -30.0 + 60.0 * k as f32 / 11.0;
                    screen.push(FeatureSample { turn: true, ..self.at(SCREEN_DOTS[0], [h, 0.0]) });
                }
            }
            let book = (0..12).map(|k| self.book(-8.0 + 16.0 * k as f32 / 11.0)).collect();
            let away = (0..12).map(|k| self.away(if k % 2 == 0 { -1.0 } else { 1.0 }, 45.0 + k as f32)).collect();
            [screen, book, away]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::sim::User;
    use super::*;

    fn err(map: &ScreenMap, s: &FeatureSample) -> f32 {
        let [u, v] = map.predict(s);
        let at = s.at.unwrap();
        (u - at[0]).hypot(v - at[1])
    }

    /// A landmark-shaped fixture written directly in the same coordinate convention as the mesh:
    /// iris x grows to the image's right and iris y grows down the image. This intentionally does
    /// not use `sim::User` or invert `gaze_angles`.
    fn landmark_look(iris_x: f32, iris_y: f32) -> FeatureSample {
        FeatureSample {
            values: vec![
                0.0, 0.0, 0.0, iris_x, iris_y, iris_x, iris_y, 0.3, 0.3, 0.08, 0.5, 0.5, 0.0, 0.0,
                0.0,
            ],
            eye_px: [30.0, 30.0],
            eye_gap: 0.2,
            ..Default::default()
        }
    }

    #[test]
    fn hand_authored_landmarks_map_right_and_down_to_larger_screen_coordinates() {
        // Hand-authored linear map: centre is (0.5, 0.5); every positive gaze degree moves the
        // result 0.02 monitor widths/heights. Only the expected direction matters here.
        let mut map = ScreenMap {
            yaw_gain: 2.5,
            pitch_gain: 2.5,
            scale: [1.0; INPUTS],
            ..Default::default()
        };
        map.u[0] = 0.5;
        map.u[1] = 0.02;
        map.v[0] = 0.5;
        map.v[2] = 0.02;

        let centre = map.predict_raw(&landmark_look(0.5, 0.5));
        let left = map.predict_raw(&landmark_look(0.35, 0.5));
        let right = map.predict_raw(&landmark_look(0.65, 0.5));
        let up = map.predict_raw(&landmark_look(0.5, 0.3));
        let down = map.predict_raw(&landmark_look(0.5, 0.7));
        assert!(
            left[0] < centre[0] && centre[0] < right[0],
            "{left:?} {centre:?} {right:?}"
        );
        assert!(
            up[1] < centre[1] && centre[1] < down[1],
            "{up:?} {centre:?} {down:?}"
        );
    }

    #[test]
    fn map_lands_spots_it_never_saw_sitting_up_halfway_and_leaning_back() {
        let (mut up, mut back) = (User::new(55.0, 1), User::new(70.0, 2));
        let map = fit_tour(&up.tour_half(false)[0], &back.tour_half(true)[0]).unwrap();
        assert!(map.yaw_fitted && map.pitch_fitted);
        for dist in [55.0, 62.0, 70.0] {
            let mut u = User::new(dist, 9);
            for spot in crate::ball::CHECK_DOTS {
                let e = err(&map, &u.at(spot, [0.0, 0.0]));
                assert!(e < 0.06, "{dist} cm at {spot:?}: off by {e}");
            }
        }
        // Head turned 25° with the eyes still on a spot: the map holds the turn.
        let e = err(&map, &up.at([0.7, 0.3], [25.0, 0.0]));
        assert!(e < 0.06, "head turned: off by {e}");
    }

    #[test]
    fn map_fit_shrugs_off_stray_looks() {
        let mut up = User::new(55.0, 3);
        let mut screen = up.tour_half(false)[0].clone();
        // Glances off the ball labelled with the centre spot.
        let stray: Vec<FeatureSample> = (0..6).map(|k| FeatureSample { at: Some(SCREEN_DOTS_CENTRE), ..up.away(1.0, 40.0 + k as f32) }).collect();
        screen.extend(stray);
        let map = fit_tour(&screen, &[]).unwrap();
        for spot in crate::ball::CHECK_DOTS {
            let e = err(&map, &up.at(spot, [0.0, 0.0]));
            assert!(e < 0.06, "{spot:?}: off by {e}");
        }
    }
    const SCREEN_DOTS_CENTRE: [f32; 2] = crate::policy::SCREEN_DOTS[0];

    #[test]
    fn map_needs_enough_looks_and_spots() {
        let mut up = User::new(55.0, 4);
        let three: Vec<FeatureSample> = crate::policy::SCREEN_DOTS[..3].iter().flat_map(|&d| (0..20).map(move |_| d)).map(|d| up.at(d, [0.0, 0.0])).collect();
        assert!(fit_tour(&three, &[]).is_none(), "three spots can't pin a 2-D map");
    }

    #[test]
    fn nearness_follows_distance_and_ignores_a_head_turn() {
        let (mut near, mut far) = (User::new(50.0, 5), User::new(100.0, 5));
        let (a, b) = (sample_nearness(&near.at([0.5, 0.5], [0.0, 0.0])).unwrap(), sample_nearness(&far.at([0.5, 0.5], [0.0, 0.0])).unwrap());
        assert!(((a - b) - 2f32.ln()).abs() < 0.02, "twice as far: {}", a - b);
        let turned = sample_nearness(&near.at([0.5, 0.5], [30.0, 0.0])).unwrap();
        assert!((turned - a).abs() < 0.02);
    }
}
