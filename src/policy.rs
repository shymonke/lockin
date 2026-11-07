//! Focus policy: turns cheap observations into warnings, alarms and escalation requests. A long
//! "looking at screen" streak triggers a screen check against the site lists.
//!
//! Layers, cheapest first:
//! - L0 screen: foreground app/site, polled every second (no screenshots).
//! - L1 camera: face + iris/head features, one frame every few seconds; switches to fast sampling when off.
//! - L2 camera: object detector (person / phone), only on demand (face lost, long head-down).

use crate::config::{Calibration, FeatureSample, Pose, Settings, GAZE_FEATURES};
use crate::gaze_map::{gaze_angles, median, nearness, sample_nearness, ScreenMap};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gaze {
    Screen,
    Book,
    Away,
    Absent,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Absent,
    LookingAway,
    Phone,
    /// Blocked site/app opened (warning first, alarm on repeat or dwell).
    Site(String),
    /// Looked at the screen for long and the screen shows a blocked site.
    ScreenSite(String),
    BrbOverdue,
    /// The phone link reported a distracting app opened on the phone (warning first, then alarm).
    PhoneApp(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Warn(Kind),
    Alarm(Kind),
    /// Unknown-purpose site (e.g. YouTube): ask "is this for studying?".
    Ask(String),
    PostureHint,
    /// Condition behind the active alarm cleared.
    Recovered,
    /// Camera cadence: fast while something looks off.
    CameraFast(bool),
    /// Run the L2 detector on the next frame.
    RunL2,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct CamObs {
    pub face: Option<Pose>,
    /// Per-user eye/head classification from L1, when eye landmarks were usable.
    pub gaze: Option<(Gaze, f32)>,
    /// The face was seen but its look could not be judged this frame (no `gaze`: a blink, a frame
    /// too poor by `Quality`): keep the label, raise no alarm.
    pub uncertain: bool,
    /// Screen pose of the calibrated position this frame was judged against (lean-back and
    /// posture compare face size with it).
    pub reference: Option<Pose>,
    /// L2 results, present only when L2 ran on this frame.
    pub person: Option<bool>,
    pub phone: Option<bool>,
}

/// Uncalibrated: the head-pose classifier's defaults.
pub static NO_CALIBRATION: Calibration = Calibration {
    screen: None,
    book: None,
    screen_samples: Vec::new(),
    book_samples: Vec::new(),
    away_samples: Vec::new(),
    version: 0,
    camera_id: String::new(),
    camera: String::new(),
    lean: false,
    map: None,
    score: None,
};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Foreground {
    pub process: String,
    pub title: String,
    pub url: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SiteClass {
    Blocked,
    Ask,
    Allowed,
}

const BROWSERS: [&str; 9] =
    ["chrome.exe", "msedge.exe", "firefox.exe", "brave.exe", "opera.exe", "opera_gx.exe", "vivaldi.exe", "arc.exe", "zen.exe"];
/// Tab-title fingerprints for popular sites (used when the URL is unavailable).
const TITLE_HINTS: [(&str, &[&str]); 8] = [
    ("x.com", &[" / X", " on X: ", "X. It’s what’s happening"]),
    ("twitter.com", &[" / Twitter", "Twitter"]),
    ("instagram.com", &["Instagram"]),
    ("youtube.com", &["YouTube"]),
    ("reddit.com", &["Reddit", "reddit"]),
    ("tiktok.com", &["TikTok"]),
    ("facebook.com", &["Facebook"]),
    ("netflix.com", &["Netflix"]),
];

pub fn host_of(url: &str) -> Option<String> {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let host = rest.split(['/', '?', '#']).next()?.rsplit('@').next()?;
    let host = host.split(':').next()?.trim().to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host).to_string();
    (!host.is_empty() && host.contains('.')).then_some(host)
}

fn entry_matches(entry: &str, fg: &Foreground, host: Option<&str>) -> bool {
    let e = entry.trim().to_ascii_lowercase();
    if e.is_empty() {
        return false;
    }
    if e.ends_with(".exe") {
        return fg.process.eq_ignore_ascii_case(&e);
    }
    if let Some(h) = host {
        return h == e || h.ends_with(&format!(".{e}"));
    }
    if !BROWSERS.iter().any(|b| fg.process.eq_ignore_ascii_case(b)) {
        return false;
    }
    let title = fg.title.as_str();
    if let Some((_, hints)) = TITLE_HINTS.iter().find(|(d, _)| *d == e) {
        if hints.iter().any(|h| title.contains(h)) {
            return true;
        }
    }
    title.to_ascii_lowercase().contains(&e)
}

/// Classify the foreground against the lists. Allowed wins, then Blocked, then Ask.
pub fn classify_site(fg: &Foreground, s: &Settings, extra_blocked: &HashSet<String>) -> Option<(String, SiteClass)> {
    let host = fg.url.as_deref().and_then(host_of);
    let host = host.as_deref();
    let find = |list: &mut dyn Iterator<Item = &String>| {
        for e in list {
            if entry_matches(e, fg, host) {
                return Some(e.clone());
            }
        }
        None
    };
    if let Some(e) = find(&mut s.allowed_sites.iter()) {
        return Some((e, SiteClass::Allowed));
    }
    if let Some(e) = find(&mut s.blocked_sites.iter().chain(extra_blocked.iter())) {
        return Some((e, SiteClass::Blocked));
    }
    find(&mut s.ask_sites.iter()).map(|e| (e, SiteClass::Ask))
}

/// Default poses when the user has not calibrated (frontal laptop webcam measured ~0.6-0.65 pitch).
const DEFAULT_SCREEN: Pose = Pose { yaw: 0.0, pitch: 0.62, area: 0.0, roll: 0.0, center: [0.5, 0.5], gap: 0.0 };
const AWAY_DIST: f32 = 0.28;
const BOOK_PITCH_DROP: f32 = 0.22;

fn head_targets(cal: &Calibration) -> (Pose, Pose) {
    let screen = cal.screen.unwrap_or(DEFAULT_SCREEN);
    (screen, cal.book.unwrap_or(Pose { pitch: screen.pitch + BOOK_PITCH_DROP, ..screen }))
}

/// Yaw is noisier than pitch on a 5-point face; weight it down.
fn head_dist(p: Pose, to: Pose) -> f32 {
    (((p.yaw - to.yaw) * 0.8).powi(2) + (p.pitch - to.pitch).powi(2)).sqrt()
}

/// Head pose alone. `down`: anything at least as far down as the book is the desk, whichever way
/// the head turns (`Settings::down_is_book`); otherwise only straight down is.
pub fn classify_gaze(p: Pose, cal: &Calibration, down: bool) -> Gaze {
    let (screen, book) = head_targets(cal);
    let (ds, db) = (head_dist(p, screen), head_dist(p, book));
    let turned = ((p.yaw - screen.yaw) * 0.8).abs() > AWAY_DIST;
    if (down || !turned) && p.pitch >= book.pitch {
        // Even further down than the book pose: still the desk.
        return Gaze::Book;
    }
    if ds.min(db) > AWAY_DIST {
        return Gaze::Away;
    }
    if ds <= db { Gaze::Screen } else { Gaze::Book }
}

/// Eyes too small to read (sitting far back): head pose alone. It tells screen from book, but a
/// head turned or tipped off the screen while the eyes stay on it looks the same as looking away,
/// so only a clear turn (twice `AWAY_DIST` from screen and book) is Away; nearer gives `None`,
/// which keeps the last label.
pub fn classify_head_only(p: Pose, cal: &Calibration, down: bool) -> Option<Gaze> {
    let g = classify_gaze(p, cal, down);
    if g != Gaze::Away {
        return Some(g);
    }
    let (screen, book) = head_targets(cal);
    (head_dist(p, screen).min(head_dist(p, book)) > 2.0 * AWAY_DIST).then_some(Gaze::Away)
}

/// Head yaw plus the eyes' horizontal turn in the head (degrees, positive toward the image's
/// right). `iris_x` is the mean iris position across the eye's corner-to-corner width; an eye is
/// ~2.5× wider than its eyeball radius, so the offset maps to an angle via asin (as `gaze_pitch`).
/// Turning the head while the eyes stay on one spot leaves it unchanged.
pub fn gaze_yaw(head_yaw: f32, iris_x: f32) -> f32 {
    head_yaw + ((iris_x - 0.5) * 2.5).clamp(-1.0, 1.0).asin().to_degrees()
}

/// The desk below the book: looking at least as far down as the calibrated book, within its
/// sideways spread plus a margin. Writing, the bottom of the page and notes beside the book all
/// land here, and a narrow book calibration would otherwise call them outliers (Away). `None`
/// when the book was not calibrated clearly below the screen. Points are `[gaze yaw, gaze pitch]`.
#[derive(Clone)]
struct DownCone {
    pitch: f32,
    yaw: f32,
    half_width: f32,
}

impl DownCone {
    /// The book must sit at least this far below the screen for "further down" to mean the desk.
    const MIN_DROP_DEG: f32 = 3.0;
    /// Sideways slack beyond the widest book sample: gaze yaw gets noisy as the lids drop.
    const YAW_MARGIN_DEG: f32 = 12.0;

    fn new(screen: &[[f32; 2]], book: &[[f32; 2]]) -> Option<Self> {
        let mean = |s: &[[f32; 2]], i: usize| s.iter().map(|x| x[i]).sum::<f32>() / s.len() as f32;
        let pitch = mean(book, 1);
        if pitch < mean(screen, 1) + Self::MIN_DROP_DEG {
            return None;
        }
        let yaw = mean(book, 0);
        let spread = book.iter().map(|x| (x[0] - yaw).abs()).fold(0.0, f32::max);
        Some(DownCone { pitch, yaw, half_width: spread + Self::YAW_MARGIN_DEG })
    }

    fn contains(&self, v: [f32; 2]) -> bool {
        v[1] >= self.pitch && (v[0] - self.yaw).abs() <= self.half_width
    }
}

/// Wrong length (older feature set) or a non-finite value (degenerate landmarks): no classifier
/// can judge it, so the caller falls back to head pose.
fn usable(x: &FeatureSample) -> bool {
    x.values.len() == GAZE_FEATURES && x.values.iter().all(|v| v.is_finite())
}

/// Gaze yaw and pitch of a look with the map's fitted eye gains.
fn angles(s: &FeatureSample, map: &ScreenMap) -> [f32; 2] {
    gaze_angles(s, map.yaw_gain, map.pitch_gain)
}

/// Screen looks without the head-turn and head-tip steps (the head moved on purpose there).
fn still(s: &&FeatureSample) -> bool {
    !s.turn && !s.nod
}

/// Narrower than this (camera pixels, eye corner to corner) and the iris position is a guess.
pub const EYE_PX_MIN: f32 = 12.0;
/// Both lids this nearly shut (gap per eye width): a blink, not a look. Writing with the lids
/// lowered measures ~0.12.
const BLINK_OPEN: f32 = 0.07;
/// An eye narrower than this share of the other is turned away from the camera, and its iris
/// reading is the less reliable one.
const FORESHORTENED: f32 = 0.6;
/// Eye width over eyeball radius: maps the iris offset in the eye to its rotation (via asin).
pub const DEFAULT_EYE_GAIN: f32 = 2.5;

/// Why a look could not be judged from the eyes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unsure {
    /// Too few camera pixels across the eyes (sitting far, low-resolution camera).
    EyesSmall,
    Blink,
}

impl Unsure {
    pub fn text(self) -> &'static str {
        match self {
            Unsure::EyesSmall => "Eyes too small for the camera; move closer",
            Unsure::Blink => "Blink",
        }
    }
}

/// A sample the eyes can't be trusted on (live checks and calibration both skip it).
pub fn sample_issue(s: &FeatureSample) -> Option<Unsure> {
    if s.values.len() != GAZE_FEATURES {
        return None;
    }
    if s.values[7].max(s.values[8]) < BLINK_OPEN {
        return Some(Unsure::Blink);
    }
    let widest = s.eye_px[0].max(s.eye_px[1]);
    (widest > 0.0 && widest < EYE_PX_MIN).then_some(Unsure::EyesSmall)
}

/// An iris the mesh lost: its centre pinned at the eye's edge (`vision::eye_measure` clamps at
/// -0.25..1.25), or the two eyes pointing far apart. An eye turned away from the camera reads
/// poorly anyway (the engine outvotes it), so only the clear ones must hold their iris.
pub fn iris_lost(s: &FeatureSample) -> bool {
    if s.values.len() != GAZE_FEATURES {
        return false;
    }
    let v = &s.values;
    let [pr, pl] = s.eye_px;
    let known = pr > 0.0 && pl > 0.0;
    let clear = [!known || pr >= pl * FORESHORTENED, !known || pl >= pr * FORESHORTENED];
    let pinned = |x: f32, y: f32| !(0.02..=0.98).contains(&x) || y <= -0.24 || y >= 1.24;
    let lost = (clear[0] && pinned(v[3], v[4])) || (clear[1] && pinned(v[5], v[6]));
    lost || (clear[0] && clear[1] && (v[3] - v[5]).abs() > 0.3)
}

/// Below this `Quality::score` (or `Quality::head` for a head-pose reading) a live look is not
/// judged: the label holds ("Checking…"), so a poor frame never calls Away or rings an alarm.
pub const LIVE_QUALITY: f32 = 0.45;
/// Calibration looks under this are kept with a warning; re-centring leaves them out (`vision::unclear`).
pub const CAL_QUALITY: f32 = 0.65;

/// Something about a frame that makes its reading less trustworthy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Issue {
    /// Face mean brightness under 45 of 255.
    Dark,
    /// Face mean brightness over 225 of 255.
    Bright,
    /// Flat face crop (brightness spread under 8): a smeared lens, motion blur or fog.
    Blurry,
    /// Weak face detection or mesh presence, or the face partly out of the picture.
    Hidden,
    /// Face under 64 camera pixels across (judged only without a mesh).
    FaceSmall,
    /// Wider eye under 16 camera pixels across.
    EyesSmall,
    Blink,
    /// `iris_lost`.
    IrisLost,
    /// The gaze reading jumping between frames close together (`vision::JitterMeter`).
    Jitter,
}

impl Issue {
    pub const ALL: [Issue; 9] =
        [Issue::Dark, Issue::Bright, Issue::Blurry, Issue::Hidden, Issue::FaceSmall, Issue::EyesSmall, Issue::Blink, Issue::IrisLost, Issue::Jitter];

    /// Short label for the readout.
    pub fn text(self) -> &'static str {
        match self {
            Issue::Dark => "too dark",
            Issue::Bright => "washed out",
            Issue::Blurry => "blurry",
            Issue::Hidden => "face partly hidden",
            Issue::FaceSmall => "face too small",
            Issue::EyesSmall => "eyes too small",
            Issue::Blink => "eyes closed",
            Issue::IrisLost => "irises lost",
            Issue::Jitter => "tracking jittery",
        }
    }

    /// What to do about it.
    pub fn advice(self) -> &'static str {
        match self {
            Issue::Dark => "too dark: add light in front of you",
            Issue::Bright => "washed out: move the light behind the camera or away from the window",
            Issue::Blurry => "picture blurry: wipe the camera lens and hold still",
            Issue::Hidden => "face partly hidden: keep your whole face in the picture, hands and hair away from it",
            Issue::FaceSmall => "face too small: sit closer",
            Issue::EyesSmall => "eyes too small: sit closer",
            Issue::Blink => "eyes closed: keep them open on the ball",
            Issue::IrisLost => "irises lost: light your face from the front, and tilt glasses that glare",
            Issue::Jitter => "tracking jittery: add light and keep your head still",
        }
    }
}

impl std::fmt::Display for Issue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.text())
    }
}

/// As its `text`.
impl serde::Serialize for Issue {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.text())
    }
}

/// A set of `Issue`s (bit per variant, so `Quality` stays `Copy`).
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Issues(u16);

impl Issues {
    pub fn contains(self, i: Issue) -> bool {
        self.0 & (1 << i as u16) != 0
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn iter(self) -> impl Iterator<Item = Issue> {
        Issue::ALL.into_iter().filter(move |&i| self.contains(i))
    }

    fn insert(&mut self, i: Issue) {
        self.0 |= 1 << i as u16;
    }
}

impl std::fmt::Debug for Issues {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl serde::Serialize for Issues {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(self.iter().map(Issue::text))
    }
}

/// How far one frame's reading can be trusted, from signals the pipeline already has (`assess`).
/// Default: nothing wrong seen.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
pub struct Quality {
    /// 0..1 trust in the eye (gaze) reading: the product of each signal's factor.
    pub score: f32,
    /// 0..1 trust in head pose alone: the same without the eye-only signals (eye size, blink,
    /// lost iris, jitter). Head-pose readings (no mesh, eyes too small, uncalibrated) use it.
    pub head: f32,
    /// The signals past their warning threshold.
    pub issues: Issues,
    /// The signal that cost `score` the most, when any cost anything (it may be under its
    /// warning threshold, so not in `issues`): the advice to give.
    pub main: Option<Issue>,
}

impl Default for Quality {
    fn default() -> Self {
        Quality { score: 1.0, head: 1.0, issues: Issues::default(), main: None }
    }
}

impl Quality {
    /// Too poor to judge the eyes on (`LIVE_QUALITY`).
    pub fn low(&self) -> bool {
        self.score < LIVE_QUALITY
    }
}

/// Per-frame measurements `assess` scores, all cheap by-products of the face pipeline.
#[derive(Clone, Copy, Debug)]
pub struct Signals {
    /// Face detector score of the detection the face came from (0.5..1).
    pub detector: f32,
    /// Mesh face presence (probability); `None` without a mesh.
    pub presence: Option<f32>,
    /// Mean and spread of brightness (0..255) over the middle of the face box.
    pub luma: f32,
    pub contrast: f32,
    /// Shorter side of the face box, camera pixels.
    pub face_px: f32,
    /// Share of the face box outside the picture.
    pub outside: f32,
    /// Recent frame-to-frame gaze change, degrees (`vision::JitterMeter`); `None` when frames
    /// are too far apart to tell (3 s monitor checks).
    pub jitter: Option<f32>,
}

impl Default for Signals {
    fn default() -> Self {
        Signals { detector: 1.0, presence: None, luma: 128.0, contrast: 40.0, face_px: 200.0, outside: 0.0, jitter: None }
    }
}

fn smooth(lo: f32, hi: f32, x: f32) -> f32 {
    let t = ((x - lo) / (hi - lo)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Scores one frame. Each signal gives a factor in 0..1 (1 = fine) and the score is their
/// product, so one bad signal or a few mediocre ones make it low. Thresholds are deliberately
/// mild: a single borderline signal (dim light, 12-16 px eyes, a weak detection) costs some trust
/// but leaves the look judged; dark (under ~38 luma), tiny eyes (under 12 px), a lost iris, a
/// blink or steady jitter alone fall under `LIVE_QUALITY`.
pub fn assess(sig: &Signals, sample: Option<&FeatureSample>) -> Quality {
    let mut q = Quality::default();
    let mut worst = 1.0f32;
    let mut add = |q: &mut Quality, issue: Issue, factor: f32, flagged: bool, head: bool| {
        q.score *= factor;
        if head {
            q.head *= factor;
        }
        if flagged {
            q.issues.insert(issue);
        }
        if factor < worst {
            worst = factor;
            q.main = Some(issue);
        }
    };
    add(&mut q, Issue::Dark, smooth(25.0, 55.0, sig.luma), sig.luma < 45.0, true);
    add(&mut q, Issue::Bright, 1.0 - smooth(220.0, 250.0, sig.luma), sig.luma > 225.0, true);
    add(&mut q, Issue::Blurry, 0.4 + 0.6 * smooth(4.0, 12.0, sig.contrast), sig.contrast < 8.0, true);
    let presence = sig.presence.unwrap_or(1.0);
    let hidden = (0.5 + 0.5 * smooth(0.5, 0.7, sig.detector)) * (0.4 + 0.6 * smooth(0.5, 0.8, presence)) * (1.0 - 0.6 * smooth(0.05, 0.35, sig.outside));
    add(&mut q, Issue::Hidden, hidden, sig.detector < 0.6 || presence < 0.7 || sig.outside > 0.1, true);
    match sample.filter(|s| usable(s)) {
        // Without a mesh the face's own size is the detail head pose rests on.
        None => add(&mut q, Issue::FaceSmall, 0.6 + 0.4 * smooth(40.0, 90.0, sig.face_px), sig.face_px < 64.0, true),
        Some(s) => {
            let widest = s.eye_px[0].max(s.eye_px[1]);
            if widest > 0.0 {
                let f = if widest < EYE_PX_MIN { 0.35 } else { 0.7 + 0.3 * smooth(EYE_PX_MIN, 18.0, widest) };
                add(&mut q, Issue::EyesSmall, f, widest < 16.0, false);
            }
            if sample_issue(s) == Some(Unsure::Blink) {
                add(&mut q, Issue::Blink, 0.3, true, false);
            } else if iris_lost(s) {
                add(&mut q, Issue::IrisLost, 0.3, true, false);
            }
        }
    }
    if let Some(j) = sig.jitter {
        add(&mut q, Issue::Jitter, 1.0 - 0.6 * smooth(4.0, 12.0, j), j > 6.0, false);
    }
    q
}

/// Gaze yaw (degrees) from each eye on its own: head yaw plus that eye's turn, with `gain` in
/// place of the fixed 2.5. Turned far, the eye on the far side gets foreshortened and its iris
/// reading drifts, so the wider eye counts more, or alone once the other is much narrower.
pub fn eyes_gaze_yaw(v: &[f32], eye_px: [f32; 2], gain: f32) -> f32 {
    let turn = |x: f32| ((x - 0.5) * gain).clamp(-1.0, 1.0).asin().to_degrees();
    let (r, l) = (turn(v[3]), turn(v[5]));
    let [pr, pl] = eye_px;
    let eyes = if pr > 0.0 && pl > 0.0 {
        if pr < pl * FORESHORTENED {
            l
        } else if pl < pr * FORESHORTENED {
            r
        } else {
            (r * pr * pr + l * pl * pl) / (pr * pr + pl * pl)
        }
    } else {
        (r + l) * 0.5
    };
    v[0] + eyes
}

/// Head pitch plus the eyes' vertical rotation in the head (degrees, positive = down). `iris_y`
/// is offset from the eye-corner line in eye widths ×3 (see `vision::eye_measure`); an eye is
/// ~`gain`× wider than its eyeball radius (2.5 by default), so the offset maps to an angle via asin.
pub fn gaze_pitch(head_pitch: f32, iris_y: f32, gain: f32) -> f32 {
    let eye = ((iris_y - 0.5) / 3.0 * gain).clamp(-1.0, 1.0).asin().to_degrees();
    head_pitch + eye
}

/// Gaze pitch from each eye on its own, the clearer one counting more: wider (as in
/// `eyes_gaze_yaw`) and more open. Reading down at a page the lowered lids cover part of the
/// iris and pull its reading; an eye nearly shut while the other is open is left out.
pub fn eyes_gaze_pitch(v: &[f32], eye_px: [f32; 2], gain: f32) -> f32 {
    let pitch = [gaze_pitch(v[1], v[4], gain), gaze_pitch(v[1], v[6], gain)];
    let open = [v[7], v[8]];
    let [pr, pl] = eye_px;
    let known = pr > 0.0 && pl > 0.0;
    let weight = |i: usize, px: f32, other: f32| {
        let foreshortened = known && px < other * FORESHORTENED;
        if open[i] < BLINK_OPEN || foreshortened {
            0.0
        } else {
            open[i] * if known { px * px } else { 1.0 }
        }
    };
    let w = [weight(0, pr, pl), weight(1, pl, pr)];
    if w[0] + w[1] <= 0.0 {
        return (pitch[0] + pitch[1]) * 0.5;
    }
    (pitch[0] * w[0] + pitch[1] * w[1]) / (w[0] + w[1])
}

fn variance(xs: impl Iterator<Item = f32> + Clone) -> f32 {
    let n = xs.clone().count().max(1) as f32;
    let mean = xs.clone().sum::<f32>() / n;
    xs.map(|x| (x - mean).powi(2)).sum::<f32>() / n
}

/// The gain in 1.5..6 that best holds `angle` still over `phase` looks while the head swings
/// (head angle `head`) with the eyes on the ball. `None` with fewer than 8 looks, a swing under
/// `min_range` degrees, or when the eyes followed the head instead of staying on the ball (no gain
/// removes most of the swing then).
fn fit_gain(phase: &[&FeatureSample], head: usize, min_range: f32, angle: impl Fn(&FeatureSample, f32) -> f32) -> Option<f32> {
    const MIN_PHASE_SAMPLES: usize = 8;
    if phase.len() < MIN_PHASE_SAMPLES {
        return None;
    }
    let (lo, hi) = phase.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), s| (lo.min(s.values[head]), hi.max(s.values[head])));
    if hi - lo < min_range {
        return None;
    }
    let spread = |gain: f32| variance(phase.iter().map(|s| angle(s, gain)));
    let (gain, best) = (30..=120).map(|i| i as f32 * 0.05).map(|g| (g, spread(g))).min_by(|a, b| a.1.total_cmp(&b.1))?;
    (best < variance(phase.iter().map(|s| s.values[head])) * 0.35).then_some(gain)
}

fn clear_phase(screen: &[FeatureSample], pick: impl Fn(&FeatureSample) -> bool) -> Vec<&FeatureSample> {
    screen.iter().filter(|s| pick(s) && usable(s) && sample_issue(s).is_none()).collect()
}

/// The eye gain that best holds gaze yaw still while the head turns with the eyes on the ball
/// (the screen step's turn phase).
pub fn fit_eye_gain(screen: &[FeatureSample]) -> Option<f32> {
    fit_gain(&clear_phase(screen, |s| s.turn), 0, 12.0, |s, g| eyes_gaze_yaw(&s.values, s.eye_px, g))
}

/// The vertical eye gain that best holds gaze pitch still while the head tips down and up with
/// the eyes on the ball (the nod phase). Heads tip less far than they turn.
pub fn fit_pitch_gain(screen: &[FeatureSample]) -> Option<f32> {
    fit_gain(&clear_phase(screen, |s| s.nod), 1, 8.0, |s, g| eyes_gaze_pitch(&s.values, s.eye_px, g))
}

/// Calibration tour ball spots as fractions of the monitor (x right, y down): centre, the four
/// edges, then the corners, as near the bezel as the ball fits (`ball::TOUR` flies them).
pub const SCREEN_DOTS: [[f32; 2]; 9] =
    [[0.5, 0.45], [0.5, 0.04], [0.5, 0.95], [0.03, 0.5], [0.97, 0.5], [0.03, 0.05], [0.97, 0.05], [0.97, 0.95], [0.03, 0.95]];

/// Eye width (camera pixels) at which the mesh's 256 px crop stops being enlarged from the camera
/// frame: the crop is 1.5 face widths and an eye about a fifth of a face, so ~34 px. Below it the
/// iris landmarks rest on fewer real pixels and their error, in eye widths, grows as 1 / width.
const MESH_EYE_PX: f32 = 34.0;
/// Widest the margin grows for small eyes.
const MAX_EYE_NOISE: f32 = 2.5;

fn eye_width(s: &FeatureSample) -> f32 {
    s.eye_px[0].max(s.eye_px[1]).min(MESH_EYE_PX)
}

/// Median calibrated eye width, capped at `MESH_EYE_PX`; `None` when no sample has one.
fn median_eye(screen: &[&FeatureSample]) -> Option<f32> {
    let w: Vec<f32> = screen.iter().map(|s| eye_width(s)).filter(|&w| w > 0.0).collect();
    (!w.is_empty()).then(|| median(w))
}

/// How much noisier this sample's iris reading is than the calibration's (`median_eye`): the
/// calibrated width over this one's; 1 when this one is as clear or either width is unknown.
fn eye_noise(calibrated: Option<f32>, sample: &FeatureSample) -> f32 {
    let now = eye_width(sample);
    match calibrated {
        Some(c) if now > 0.0 => (c / now).clamp(1.0, MAX_EYE_NOISE),
        _ => 1.0,
    }
}

/// Calibrated book looks as a box in (gaze yaw, gaze pitch), 5th to 95th percentile, plus a
/// margin that shrinks when "away" samples sit close to it.
#[derive(Clone)]
struct Region {
    lo: [f32; 2],
    hi: [f32; 2],
    margin: f32,
}

impl Region {
    const MARGIN_DEG: f32 = 5.0;
    const MIN_MARGIN_DEG: f32 = 1.5;

    fn new(pts: &[[f32; 2]]) -> Region {
        let pct = |axis: usize, q: f32| {
            let mut v: Vec<f32> = pts.iter().map(|p| p[axis]).collect();
            v.sort_by(f32::total_cmp);
            v[((v.len() - 1) as f32 * q).round() as usize]
        };
        Region { lo: [pct(0, 0.05), pct(1, 0.05)], hi: [pct(0, 0.95), pct(1, 0.95)], margin: Self::MARGIN_DEG }
    }

    /// Degrees outside the box (0 inside).
    fn dist(&self, p: [f32; 2]) -> f32 {
        let d = |i: usize| (self.lo[i] - p[i]).max(p[i] - self.hi[i]).max(0.0);
        d(0).hypot(d(1))
    }

    /// Distance from the centre in box half-sizes (margin included), to split overlapping regions.
    fn depth(&self, p: [f32; 2]) -> f32 {
        let d = |i: usize| (p[i] - (self.lo[i] + self.hi[i]) * 0.5).abs() / ((self.hi[i] - self.lo[i]) * 0.5 + self.margin);
        d(0).hypot(d(1))
    }

    /// Margin for a reading `noise` times as noisy as calibration's (`eye_noise`): wider, but
    /// never past an away look (at most 90 % of the way there).
    fn shrink_for(&mut self, away: &[[f32; 2]], noise: f32) {
        self.margin = Self::MARGIN_DEG * noise;
        for &a in away {
            let d = self.dist(a);
            if d > 0.0 {
                self.margin = self.margin.min((d * 0.5 * noise).min(d * 0.9));
            }
        }
        self.margin = self.margin.max(Self::MIN_MARGIN_DEG);
    }
}

/// The monitor in screen-map coordinates (0..1 both ways) and its margin per axis: how far past
/// the edges a look still counts as the screen.
#[derive(Clone, Copy)]
struct Monitor {
    margin: [f32; 2],
}

impl Monitor {
    /// Twice the map's spread, within these bounds (monitor fractions); never over an away look
    /// (at most 90 % of the way to it), but not under the floor.
    const MIN_MARGIN: f32 = 0.03;
    const MAX_MARGIN: f32 = 0.3;
    const FLOOR: f32 = 0.015;

    fn new(map: &ScreenMap, noise: f32, away: &[[f32; 2]]) -> Monitor {
        let mut m = Monitor { margin: [0, 1].map(|i| (2.0 * map.sigma[i] * noise).clamp(Self::MIN_MARGIN, Self::MAX_MARGIN)) };
        for &a in away {
            let e = m.outside(a);
            if e * 0.9 < 1.0 {
                let f = e * 0.9;
                m.margin = m.margin.map(|x| (x * f).max(Self::FLOOR));
            }
        }
        m
    }

    /// How far outside the monitor, in margins (0 on it, 1 at the margin's edge).
    fn outside(&self, uv: [f32; 2]) -> f32 {
        let o = |i: usize| (-uv[i]).max(uv[i] - 1.0).max(0.0) / self.margin[i];
        o(0).hypot(o(1))
    }

    /// Distance from the centre in half-sizes (margin included), to split overlapping regions.
    fn depth(&self, uv: [f32; 2]) -> f32 {
        let d = |i: usize| (uv[i] - 0.5).abs() / (0.5 + self.margin[i]);
        d(0).hypot(d(1))
    }
}

fn on_monitor(uv: [f32; 2]) -> bool {
    (0.0..=1.0).contains(&uv[0]) && (0.0..=1.0).contains(&uv[1])
}

/// What decided a regions-engine label, for the preview readout and `--diag`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Why {
    Desk,
    ScreenRegion,
    BookRegion,
    /// Outside both regions but below the screen, with `down_is_book` on.
    Below,
    /// Past the screen's and the book's margins, by this many margins (the nearer of the two).
    Outside { margins: f32 },
    Unsure(Unsure),
}

impl Why {
    pub fn text(self) -> String {
        match self {
            Why::Desk => "below the book (desk)".into(),
            Why::ScreenRegion => "on the screen".into(),
            Why::BookRegion => "inside the book region".into(),
            Why::Below => "below the screen (book or desk)".into(),
            Why::Outside { margins } => format!("{margins:.1} margins outside screen and book"),
            Why::Unsure(u) => u.text().into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Decision {
    /// `None`: the eyes could not be judged this frame (see `why`).
    pub gaze: Option<(Gaze, f32)>,
    pub why: Why,
    /// Gaze angles used, degrees.
    pub yaw: f32,
    pub pitch: f32,
    /// Where the screen map put the look (monitor fractions; 0..1 is on it).
    pub uv: [f32; 2],
    pub gain: f32,
    /// `gain` came from a position's head-turn phase (not the default).
    pub fitted: bool,
    /// Margin widening for eyes smaller than at calibration (`eye_noise`; 1 = none).
    pub noise: f32,
    /// Two positions blended (`classify_posture`): how far toward the farther one, 0..1.
    pub blend: Option<f32>,
}

/// One position as the regions engine sees it: everything but the margins, which depend on the
/// live sample's eye width.
#[derive(Clone)]
struct RegionModel {
    map: ScreenMap,
    book: Region,
    /// Away looks: gaze angles (for the book margin) and where the map put them (for the screen's).
    away: Vec<([f32; 2], [f32; 2])>,
    cone: Option<DownCone>,
    /// `median_eye` of the screen looks.
    eye: Option<f32>,
    /// Median nearness of the still screen looks (`gaze_map::nearness`).
    near: f32,
}

impl RegionModel {
    const MIN_SAMPLES: usize = 5;

    /// `None` until the position has its screen map and all three targets.
    fn new(cal: &Calibration) -> Option<RegionModel> {
        let map = cal.map.clone()?;
        fn clear(s: &[FeatureSample]) -> Vec<&FeatureSample> {
            s.iter().filter(|x| usable(x) && sample_issue(x).is_none()).collect()
        }
        let (screen, book, away) = (clear(&cal.screen_samples), clear(&cal.book_samples), clear(&cal.away_samples));
        if screen.len() < Self::MIN_SAMPLES || book.len() < Self::MIN_SAMPLES || away.len() < Self::MIN_SAMPLES {
            return None;
        }
        let pts = |v: &[&FeatureSample]| v.iter().map(|s| angles(s, &map)).collect::<Vec<_>>();
        let book_pts = pts(&book);
        let cone = DownCone::new(&pts(&screen), &book_pts);
        let book_region = Region::new(&book_pts);
        // "Away" glances that went down to the desk, or that land on the screen or the book,
        // would squeeze the regions.
        let away = away
            .iter()
            .map(|s| (angles(s, &map), map.predict_raw(s)))
            .filter(|(a, uv)| !cone.as_ref().is_some_and(|c| c.contains(*a)) && book_region.dist(*a) > 0.0 && !on_monitor(*uv))
            .collect();
        let still_screen: Vec<&FeatureSample> = screen.iter().copied().filter(still).collect();
        let near = still_screen.iter().filter_map(|s| sample_nearness(s)).collect::<Vec<_>>();
        let near = if near.is_empty() { map.near0 } else { median(near) };
        Some(RegionModel { book: book_region, away, cone, eye: median_eye(&screen), near, map })
    }

    /// `t` of the way from `a` to `b` (one map serves both; see `gaze_map`): the book box, desk
    /// cone, eye width and nearness slide; the away looks of both count.
    fn blend(a: &RegionModel, b: &RegionModel, t: f32) -> RegionModel {
        let mix = |x: f32, y: f32| x + (y - x) * t;
        let book = Region {
            lo: [mix(a.book.lo[0], b.book.lo[0]), mix(a.book.lo[1], b.book.lo[1])],
            hi: [mix(a.book.hi[0], b.book.hi[0]), mix(a.book.hi[1], b.book.hi[1])],
            margin: Region::MARGIN_DEG,
        };
        // A cone only one end has would apply in full right up to the end without one: none.
        let cone = match (&a.cone, &b.cone) {
            (Some(x), Some(y)) => Some(DownCone { pitch: mix(x.pitch, y.pitch), yaw: mix(x.yaw, y.yaw), half_width: mix(x.half_width, y.half_width) }),
            _ => None,
        };
        RegionModel {
            map: a.map.clone(),
            book,
            away: a.away.iter().chain(&b.away).copied().collect(),
            cone,
            eye: match (a.eye, b.eye) {
                (Some(x), Some(y)) => Some(mix(x, y)),
                (x, y) => x.or(y),
            },
            near: mix(a.near, b.near),
        }
    }

    /// On the monitor (by the screen map, margins widened for eyes smaller than calibrated) or in
    /// the book region? Outside both with trustworthy eyes is Away, or with `down` the book when
    /// it is below the screen; untrustworthy eyes give no label rather than a guess.
    fn decide(&self, sample: &FeatureSample, down: bool, blend: Option<f32>) -> Decision {
        let p = angles(sample, &self.map);
        let uv = self.map.predict(sample);
        let noise = eye_noise(self.eye, sample);
        let decision = |gaze, why| Decision { gaze, why, yaw: p[0], pitch: p[1], uv, gain: self.map.yaw_gain, fitted: self.map.yaw_fitted, noise, blend };
        if let Some(u) = sample_issue(sample) {
            return decision(None, Why::Unsure(u));
        }
        if self.cone.as_ref().is_some_and(|c| c.contains(p)) {
            return decision(Some((Gaze::Book, 0.8)), Why::Desk);
        }
        // With `down`, looks below the screen are the book anyway; away looks down there don't
        // narrow the margins.
        let away: Vec<&([f32; 2], [f32; 2])> = self.away.iter().filter(|(_, uv)| !(down && uv[1] > 1.0)).collect();
        let monitor = Monitor::new(&self.map, noise, &away.iter().map(|a| a.1).collect::<Vec<_>>());
        let mut b = self.book.clone();
        b.shrink_for(&away.iter().map(|a| a.0).collect::<Vec<_>>(), noise);
        let (es, db) = (monitor.outside(uv), b.dist(p));
        let (in_s, in_b) = (es <= 1.0, db <= b.margin);
        if in_s || in_b {
            let screen_wins = in_s && (!in_b || monitor.depth(uv) <= b.depth(p));
            let (gaze, why, inside) = if screen_wins { (Gaze::Screen, Why::ScreenRegion, es == 0.0) } else { (Gaze::Book, Why::BookRegion, db == 0.0) };
            return decision(Some((gaze, if inside { 0.9 } else { 0.7 })), why);
        }
        if down && uv[1] > 1.0 {
            return decision(Some((Gaze::Book, 0.7)), Why::Below);
        }
        let by = (es - 1.0).min((db - b.margin) / Region::MARGIN_DEG).max(0.0);
        decision(Some((Gaze::Away, 0.5 + 0.5 * (1.0 - (-by / 1.2).exp()))), Why::Outside { margins: by })
    }
}

/// Regions engine against one position (the tests' view of `classify_posture`). `None` until it
/// has all three targets.
#[cfg(test)]
fn classify_regions(sample: &FeatureSample, cal: &Calibration, down: bool) -> Option<Decision> {
    if !usable(sample) {
        return None;
    }
    Some(RegionModel::new(cal)?.decide(sample, down, None))
}

/// Regions engine over the camera's positions: with the face between two calibrated distances
/// (sitting up and leaning back, by `gaze_map::nearness`), the book region and desk slide from
/// one position's to the other's by how far between them the face is, so a half-lean is judged
/// against a half-lean book. At or past the nearest or farthest position, that one decides alone.
/// Positions without their map or all three targets are left out; `None` when none has them.
pub fn classify_posture(sample: &FeatureSample, cals: &[Calibration], down: bool) -> Option<Decision> {
    if !usable(sample) {
        return None;
    }
    let mut models: Vec<RegionModel> = cals.iter().filter_map(RegionModel::new).collect();
    let here = sample_nearness(sample);
    models.sort_by(|a, b| b.near.total_cmp(&a.near));
    if let Some(n) = here {
        for pair in models.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            if n < a.near && n > b.near {
                let t = (a.near - n) / (a.near - b.near);
                return Some(RegionModel::blend(a, b, t).decide(sample, down, Some(t)));
            }
        }
    }
    let off = |m: &RegionModel| here.map_or(0.0, |n| (m.near - n).abs());
    let nearest = models.iter().min_by(|a, b| off(a).total_cmp(&off(b)))?;
    Some(nearest.decide(sample, down, None))
}

/// The calibrated position nearest the face's distance (`gaze_map::nearness`) and place. Keeps
/// `current` unless another is clearly nearer, so sitting between two positions doesn't flip
/// every check. Positions saved before the eye gap was kept compare by face size alone.
pub fn select_position(cals: &[Calibration], face: Pose, current: Option<usize>) -> Option<usize> {
    const HYSTERESIS: f32 = 0.15;
    let dist = |c: &Calibration| {
        let r = c.screen.filter(|r| r.area > 0.0 && face.area > 0.0)?;
        let near = match (nearness(face.gap, face.area, 0.0), nearness(r.gap, r.area, 0.0)) {
            (Some(a), Some(b)) => 2.0 * (a - b).abs(),
            _ => (face.area / r.area).ln().abs(),
        };
        Some(near + 3.0 * (face.center[0] - r.center[0]).hypot(face.center[1] - r.center[1]))
    };
    let best = cals.iter().enumerate().filter_map(|(i, c)| dist(c).map(|d| (i, d))).min_by(|a, b| a.1.total_cmp(&b.1))?;
    match current.and_then(|i| cals.get(i).and_then(dist).map(|d| (i, d))) {
        Some((i, d)) if d <= best.1 + HYSTERESIS => Some(i),
        _ => Some(best.0),
    }
}

/// One look judged as a live check does: the regions engine against the camera's positions
/// (`cal` is the position `select_position` chose), falling back to head pose without usable
/// eyes. `uncertain`: the face is there but the look couldn't be judged; the label holds.
#[derive(Clone, Copy, Debug, Default)]
pub struct Judged {
    pub gaze: Option<(Gaze, f32)>,
    /// What decided `gaze` (or why there is none).
    pub decision: Option<Decision>,
    pub uncertain: bool,
    /// `uncertain` because the frame's `Quality` was too poor (not a blink or tiny eyes alone).
    pub low_quality: bool,
}

/// `quality` gates the reading: an eye reading under `LIVE_QUALITY` (`Quality::score`), or a
/// head-pose one under it by `Quality::head`, gives no label rather than a guess.
pub fn judge(cals: &[Calibration], cal: &Calibration, face: Option<Pose>, sample: Option<&FeatureSample>, down: bool, quality: Quality) -> Judged {
    let held = Judged { uncertain: true, ..Default::default() };
    let poor = Judged { low_quality: true, ..held };
    let head = |p: Pose, confidence| {
        if quality.head < LIVE_QUALITY {
            poor
        } else {
            Judged { gaze: Some((classify_gaze(p, cal, down), confidence)), ..Default::default() }
        }
    };
    match (face, sample) {
        (Some(f), Some(s)) => match classify_posture(s, cals, down) {
            Some(d) => match (d.gaze, d.why) {
                (Some(_), _) if quality.low() => Judged { decision: Some(d), ..poor },
                (Some(g), _) => Judged { gaze: Some(g), decision: Some(d), ..Default::default() },
                // Eyes too small to read: head pose, at low confidence; a head merely off the
                // screen pose keeps the last label (the eyes may be on it).
                (None, Why::Unsure(Unsure::EyesSmall)) if quality.head < LIVE_QUALITY => Judged { decision: Some(d), ..poor },
                (None, Why::Unsure(Unsure::EyesSmall)) => match classify_head_only(f, cal, down) {
                    Some(g) => Judged { gaze: Some((g, 0.4)), decision: Some(d), ..Default::default() },
                    None => Judged { decision: Some(d), ..held },
                },
                (None, _) => Judged { decision: Some(d), ..held },
            },
            None => head(f, 0.45),
        },
        (Some(f), None) => head(f, 0.35),
        (None, _) => Judged { gaze: Some((Gaze::Absent, 1.0)), ..Default::default() },
    }
}

const FACE_LOST_L2_SECS: f64 = 3.0;
const PERSON_VALID_SECS: f64 = 20.0;
const POSTURE_SECS: f64 = 30.0;
const POSTURE_COOLDOWN: f64 = 600.0;
const REARM_SECS: f64 = 10.0;
/// Face area at most this fraction of the calibrated screen pose = leaning back (about 15 %
/// farther from the camera, since area falls with distance squared).
const LEAN_BACK_AREA: f32 = 0.75;
/// A head-down stretch gets its first phone check this far in (later ones every
/// `phone_check_secs`), but stretches starting back to back are checked at most this often.
const FIRST_PHONE_CHECK_SECS: f64 = 5.0;
const FIRST_PHONE_CHECK_GAP: f64 = 15.0;
/// The same phone app reported again within this long is one opening (automations can repeat).
const PHONE_APP_REPEAT_SECS: f64 = 15.0;
/// Judged looks in a row (nothing judged contradicting them between) a label change needs:
/// leaving the screen or book for Away takes two, as does switching between screen and book;
/// back from Away or Absent, the first label, and Absent itself (it has its own grace and person
/// check) take one. A run older than `PENDING_SECS` starts over.
const AWAY_LOOKS: u8 = 2;
const SWITCH_LOOKS: u8 = 2;
const PENDING_SECS: f64 = 5.0;

#[derive(Default)]
pub struct Policy {
    pub gaze: Option<Gaze>,
    gaze_since: f64,
    screen_since: Option<f64>,
    lean_since: Option<f64>,
    last_posture: Option<f64>,
    face_lost_since: Option<f64>,
    person_until: f64,
    last_l2: f64,
    last_phone_check: f64,
    phone_hits: u32,
    fast: bool,
    pub strikes: HashMap<String, u32>,
    strikes_date: String,
    site: Option<(String, SiteClass, f64)>,
    site_alarmed: bool,
    pub session_allowed: HashSet<String>,
    pub session_blocked: HashSet<String>,
    pending_ask: Option<String>,
    pub active: Option<Kind>,
    rearm_at: f64,
    /// A label change under way (`AWAY_LOOKS`): the new label, its first look's time, and how
    /// many judged looks in a row have agreed.
    pending: Option<(Gaze, f64, u8)>,
    /// This head-down stretch has had its phone check.
    book_checked: bool,
    /// Last report per phone app (lowercase name), for `PHONE_APP_REPEAT_SECS`.
    phone_apps: HashMap<String, f64>,
    /// Time of the previous camera look, to take unclear stretches out of the timers.
    last_look: Option<f64>,
}

impl Policy {
    /// The foreground is a blocked site or app right now (and not waved through for study).
    pub fn on_blocked_site(&self) -> bool {
        matches!(&self.site, Some((d, SiteClass::Blocked, _)) if !self.session_allowed.contains(d))
    }

    /// Monitoring (re)starts: forget timers, keep strikes and per-session choices.
    pub fn restart(&mut self, now: f64) {
        let keep = (
            std::mem::take(&mut self.strikes),
            std::mem::take(&mut self.strikes_date),
            std::mem::take(&mut self.session_allowed),
            std::mem::take(&mut self.session_blocked),
        );
        *self = Policy::default();
        (self.strikes, self.strikes_date, self.session_allowed, self.session_blocked) = keep;
        self.gaze_since = now;
        // No check yet this block: the first head-down stretch gets its early check on time.
        self.last_phone_check = now - FIRST_PHONE_CHECK_GAP;
    }

    /// User pressed "I'm back" (or answered the card).
    pub fn dismiss(&mut self, now: f64) {
        self.active = None;
        self.rearm_at = now + REARM_SECS;
        self.gaze_since = now;
        self.screen_since = self.screen_since.map(|_| now);
        self.face_lost_since = self.face_lost_since.map(|_| now);
        if let Some(site) = self.site.as_mut() {
            site.2 = now;
        }
        // Still on the blocked site after "I'm back"? The dwell timer restarts, so scrolling on alarms again.
        self.site_alarmed = false;
    }

    pub fn answer_ask(&mut self, domain: &str, study: bool) {
        if study {
            self.session_allowed.insert(domain.to_string());
        } else {
            self.session_blocked.insert(domain.to_string());
            // Re-evaluate as a blocked visit on the next screen poll.
            self.site = None;
        }
        self.pending_ask = None;
    }

    fn alarm(&mut self, kind: Kind, now: f64, out: &mut Vec<Action>) {
        if self.active.is_some() || now < self.rearm_at {
            return;
        }
        self.active = Some(kind.clone());
        out.push(Action::Alarm(kind));
    }

    fn set_fast(&mut self, fast: bool, out: &mut Vec<Action>) {
        if self.fast != fast {
            self.fast = fast;
            out.push(Action::CameraFast(fast));
        }
    }

    fn recover_if(&mut self, pred: impl Fn(&Kind) -> bool, out: &mut Vec<Action>) {
        if self.active.as_ref().is_some_and(pred) {
            self.active = None;
            out.push(Action::Recovered);
        }
    }

    /// One judged look `g`: the label changes once enough looks in a row agree (`AWAY_LOOKS`,
    /// `SWITCH_LOOKS`), and then counts from the run's first look.
    fn settle(&mut self, g: Gaze, now: f64) {
        if self.gaze == Some(g) {
            self.pending = None;
            return;
        }
        let need = match (self.gaze, g) {
            (_, Gaze::Away) => AWAY_LOOKS,
            (Some(Gaze::Screen | Gaze::Book), Gaze::Screen | Gaze::Book) => SWITCH_LOOKS,
            _ => 1,
        };
        let (first, n) = match self.pending {
            Some((p, first, n)) if p == g && now - first <= PENDING_SECS => (first, n + 1),
            _ => (now, 1),
        };
        if n >= need {
            self.pending = None;
            self.gaze = Some(g);
            self.gaze_since = first;
        } else {
            self.pending = Some((g, first, n));
            if self.gaze.is_none() {
                // No label yet and the first look is Away: on the screen until a second agrees.
                self.gaze = Some(Gaze::Screen);
                self.gaze_since = now;
            }
        }
    }

    pub fn on_camera(&mut self, obs: CamObs, now: f64, s: &Settings) -> Vec<Action> {
        let mut out = Vec::new();

        // L2 results.
        if obs.person == Some(true) {
            self.person_until = now + PERSON_VALID_SECS;
        }
        match obs.phone {
            Some(true) => self.phone_hits += 1,
            Some(false) => {
                self.phone_hits = 0;
                self.recover_if(|k| *k == Kind::Phone, &mut out);
            }
            None => {}
        }
        if s.phone_detection && self.phone_hits >= 2 {
            self.alarm(Kind::Phone, now, &mut out);
        }

        // L1: gaze from the face, or person-but-no-face = head down at the desk. `judged`: this
        // look says where you are; a face whose look couldn't be judged (a blink, a poor frame)
        // holds the label and neither raises nor clears an alarm.
        let (gaze, judged) = match obs.face {
            Some(p) => {
                self.face_lost_since = None;
                match obs.gaze {
                    Some(g) => (g.0, true),
                    None if obs.uncertain => match self.gaze {
                        // Someone is back in front of the camera, so not Absent.
                        Some(Gaze::Absent) | None => (Gaze::Screen, true),
                        Some(g) => (g, false),
                    },
                    None => (classify_gaze(p, s.calibrations.first().unwrap_or(&NO_CALIBRATION), s.down_is_book), true),
                }
            }
            None => {
                let since = *self.face_lost_since.get_or_insert(now);
                if now < self.person_until {
                    (Gaze::Book, true)
                } else {
                    if now - since >= FACE_LOST_L2_SECS && now - self.last_l2 >= FACE_LOST_L2_SECS {
                        self.last_l2 = now;
                        out.push(Action::RunL2);
                    }
                    (Gaze::Absent, true)
                }
            }
        };
        // Only time that ends in a judged look counts toward the label's timers (looking away,
        // away from the desk, the screen streak, posture): the stretch since the previous look is
        // left out when this one couldn't be judged, so a dark or blurry spell after a confirmed
        // Away never adds up to an alarm on its own.
        let since_last = self.last_look.map_or(0.0, |t| (now - t).max(0.0));
        self.last_look = Some(now);
        if judged {
            self.settle(gaze, now);
        } else {
            self.gaze_since += since_last;
            for t in [&mut self.screen_since, &mut self.lean_since].into_iter().flatten() {
                *t += since_last;
            }
            if let Some((_, first, _)) = self.pending.as_mut() {
                *first += since_last;
            }
        }
        let gaze = self.gaze.unwrap_or(gaze);
        let held = now - self.gaze_since;
        // A change under way asks for a quick next look to confirm or drop it.
        self.set_fast(matches!(gaze, Gaze::Away | Gaze::Absent) || self.pending.is_some() || self.phone_hits > 0, &mut out);
        // Leaning back from the screen (face clearly smaller than at calibration) while looking
        // away is usually thinking; it gets the longer grace.
        let reference = obs.reference.or_else(|| s.calibrations.first().and_then(|c| c.screen));
        let leaning_back = match (reference, obs.face) {
            (Some(cal), Some(p)) => cal.area > 0.0 && p.area <= cal.area * LEAN_BACK_AREA,
            _ => false,
        };
        let away_grace = if leaning_back { s.away_secs.max(s.think_secs) } else { s.away_secs };

        match gaze {
            _ if !judged => {}
            Gaze::Absent if held >= s.absent_secs as f64 => self.alarm(Kind::Absent, now, &mut out),
            Gaze::Away if held >= away_grace as f64 => self.alarm(Kind::LookingAway, now, &mut out),
            Gaze::Screen | Gaze::Book => {
                self.recover_if(|k| matches!(k, Kind::Absent | Kind::LookingAway), &mut out);
            }
            _ => {}
        }

        // Screen streak -> screen check.
        if gaze == Gaze::Screen {
            let since = *self.screen_since.get_or_insert(now);
            if judged && now - since >= s.screen_secs as f64 {
                match self.site.clone() {
                    Some((d, SiteClass::Blocked, _)) => self.alarm(Kind::ScreenSite(d), now, &mut out),
                    Some((d, SiteClass::Ask, _)) if !self.session_allowed.contains(&d) && self.pending_ask.is_none() => {
                        self.pending_ask = Some(d.clone());
                        out.push(Action::Ask(d));
                    }
                    _ => {}
                }
                self.screen_since = Some(now);
            }
            // Posture: leaning in towards the screen.
            if let (true, Some(cal), Some(p)) = (s.posture_hints, reference, obs.face) {
                if cal.area > 0.0 && p.area >= cal.area * s.lean_ratio {
                    let since = *self.lean_since.get_or_insert(now);
                    let cooled = self.last_posture.is_none_or(|t| now - t >= POSTURE_COOLDOWN);
                    if now - since >= POSTURE_SECS && cooled {
                        self.last_posture = Some(now);
                        out.push(Action::PostureHint);
                    }
                } else {
                    self.lean_since = None;
                }
            }
        } else {
            self.screen_since = None;
            self.lean_since = None;
        }

        // Head down: a phone in the lap looks like reading, and with `down_is_book` every look
        // down reads as the book. Check with L2 soon into each head-down stretch, then now and then.
        if s.phone_detection && gaze == Gaze::Book {
            let due = if self.phone_hits > 0 {
                self.last_phone_check + 5.0
            } else if !self.book_checked {
                (self.gaze_since + FIRST_PHONE_CHECK_SECS).max(self.last_phone_check + FIRST_PHONE_CHECK_GAP)
            } else {
                self.last_phone_check + s.phone_check_secs as f64
            };
            if now >= due && now - self.last_l2 >= 2.0 {
                self.book_checked = true;
                self.last_phone_check = now;
                self.last_l2 = now;
                out.push(Action::RunL2);
            }
        } else {
            self.book_checked = false;
        }
        out
    }

    /// Per-site strikes count for one day.
    fn roll_strikes_date(&mut self) {
        let today = crate::config::today_string();
        if self.strikes_date != today {
            self.strikes.clear();
            self.strikes_date = today;
        }
    }

    /// The phone link reported `app` opened on the phone during focus: a strike like a blocked
    /// site, so the first opening warns and the next one alarms.
    pub fn on_phone_app(&mut self, app: &str, now: f64, s: &Settings) -> Vec<Action> {
        let mut out = Vec::new();
        let key = app.to_lowercase();
        if self.phone_apps.get(&key).is_some_and(|&t| now - t < PHONE_APP_REPEAT_SECS) {
            return out;
        }
        self.phone_apps.insert(key.clone(), now);
        self.roll_strikes_date();
        let n = self.strikes.entry(format!("phone:{key}")).or_default();
        *n += 1;
        if *n >= s.strikes_before_alarm.max(1) {
            self.alarm(Kind::PhoneApp(app.to_string()), now, &mut out);
        } else {
            out.push(Action::Warn(Kind::PhoneApp(app.to_string())));
        }
        out
    }

    pub fn on_screen(&mut self, fg: Option<&Foreground>, now: f64, s: &Settings) -> Vec<Action> {
        let mut out = Vec::new();
        self.roll_strikes_date();
        let hit = fg.and_then(|fg| classify_site(fg, s, &self.session_blocked));
        let same = matches!((&hit, &self.site), (Some((d, c)), Some((sd, sc, _))) if d == sd && c == sc);
        if !same {
            // Leaving a site clears its alarm.
            if self.active.as_ref().is_some_and(|k| matches!(k, Kind::Site(_) | Kind::ScreenSite(_))) {
                self.recover_if(|_| true, &mut out);
            }
            self.site_alarmed = false;
            self.site = hit.as_ref().map(|(d, c)| (d.clone(), *c, now));
            match &hit {
                Some((d, SiteClass::Blocked)) if !self.session_allowed.contains(d) => {
                    let n = self.strikes.entry(d.clone()).or_default();
                    *n += 1;
                    if *n >= s.strikes_before_alarm.max(1) {
                        self.site_alarmed = true;
                        self.alarm(Kind::Site(d.clone()), now, &mut out);
                    } else {
                        out.push(Action::Warn(Kind::Site(d.clone())));
                    }
                }
                Some((d, SiteClass::Ask)) if !self.session_allowed.contains(d) && self.pending_ask.is_none() => {
                    self.pending_ask = Some(d.clone());
                    out.push(Action::Ask(d.clone()));
                }
                _ => {}
            }
        } else if let Some((d, SiteClass::Blocked, since)) = self.site.clone() {
            // Ignored the warning and stayed.
            if !self.site_alarmed && !self.session_allowed.contains(&d) && now - since >= s.blocked_dwell_secs as f64 {
                self.site_alarmed = true;
                self.alarm(Kind::Site(d), now, &mut out);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fg(process: &str, title: &str, url: Option<&str>) -> Foreground {
        Foreground { process: process.into(), title: title.into(), url: url.map(Into::into) }
    }
    fn face(pitch: f32) -> CamObs {
        CamObs { face: Some(Pose { yaw: 0.0, pitch, area: 0.05, ..Default::default() }), ..Default::default() }
    }
    fn alarms(a: &[Action]) -> Vec<&Action> {
        a.iter().filter(|x| matches!(x, Action::Alarm(_))).collect()
    }

    #[test]
    fn site_matching_by_url_title_and_process() {
        let s = Settings::default();
        let none = HashSet::new();
        let c = |f: Foreground| classify_site(&f, &s, &none);
        assert_eq!(c(fg("chrome.exe", "", Some("https://www.instagram.com/reel/1"))), Some(("instagram.com".into(), SiteClass::Blocked)));
        assert_eq!(c(fg("msedge.exe", "", Some("https://m.youtube.com/watch"))), Some(("youtube.com".into(), SiteClass::Ask)));
        assert_eq!(c(fg("chrome.exe", "Home / X", None)), Some(("x.com".into(), SiteClass::Blocked)));
        assert_eq!(c(fg("Code.exe", "instagram-clone - Visual Studio Code", None)), None, "titles only count in browsers");
        assert_eq!(c(fg("chrome.exe", "", Some("https://notx.com.evil.io/"))), None);
        let s2 = Settings { blocked_sites: vec!["steam.exe".into()], allowed_sites: vec!["youtube.com".into()], ..Default::default() };
        assert_eq!(classify_site(&fg("Steam.exe", "Steam", None), &s2, &none).map(|x| x.1), Some(SiteClass::Blocked));
        assert_eq!(classify_site(&fg("chrome.exe", "", Some("https://youtube.com")), &s2, &none).map(|x| x.1), Some(SiteClass::Allowed));
    }

    #[test]
    fn first_blocked_visit_warns_second_alarms() {
        let s = Settings::default();
        let mut p = Policy::default();
        let x = fg("chrome.exe", "", Some("https://x.com/home"));
        let notes = fg("chrome.exe", "", Some("https://notion.so"));
        assert_eq!(p.on_screen(Some(&x), 0.0, &s), vec![Action::Warn(Kind::Site("x.com".into()))]);
        assert!(p.on_screen(Some(&x), 1.0, &s).is_empty());
        assert!(p.on_screen(Some(&notes), 2.0, &s).is_empty());
        assert_eq!(p.on_screen(Some(&x), 3.0, &s), vec![Action::Alarm(Kind::Site("x.com".into()))]);
        assert_eq!(p.on_screen(Some(&notes), 4.0, &s), vec![Action::Recovered]);
    }

    #[test]
    fn staying_on_blocked_site_after_warning_alarms() {
        let s = Settings { blocked_dwell_secs: 20, ..Default::default() };
        let mut p = Policy::default();
        let insta = fg("chrome.exe", "Instagram", None);
        p.on_screen(Some(&insta), 0.0, &s);
        assert!(alarms(&p.on_screen(Some(&insta), 19.0, &s)).is_empty());
        assert_eq!(alarms(&p.on_screen(Some(&insta), 20.0, &s)).len(), 1);
        // "I'm back" but still scrolling: the dwell restarts and alarms again.
        p.dismiss(21.0);
        assert!(alarms(&p.on_screen(Some(&insta), 40.0, &s)).is_empty());
        assert_eq!(alarms(&p.on_screen(Some(&insta), 41.0, &s)).len(), 1);
    }

    #[test]
    fn ask_site_asks_once_and_answer_is_remembered() {
        let s = Settings::default();
        let mut p = Policy::default();
        let yt = fg("chrome.exe", "Lecture 4 - YouTube", None);
        assert_eq!(p.on_screen(Some(&yt), 0.0, &s), vec![Action::Ask("youtube.com".into())]);
        p.answer_ask("youtube.com", true);
        p.on_screen(None, 1.0, &s);
        assert!(p.on_screen(Some(&yt), 2.0, &s).is_empty());
    }

    #[test]
    fn ask_answered_distraction_becomes_blocked() {
        let s = Settings::default();
        let mut p = Policy::default();
        let yt = fg("chrome.exe", "Shorts - YouTube", None);
        p.on_screen(Some(&yt), 0.0, &s);
        p.answer_ask("youtube.com", false);
        assert_eq!(p.on_screen(Some(&yt), 1.0, &s), vec![Action::Warn(Kind::Site("youtube.com".into()))]);
    }

    #[test]
    fn absence_escalates_to_l2_and_alarms_only_without_a_person() {
        let s = Settings { absent_secs: 30, ..Default::default() };
        let mut p = Policy::default();
        p.restart(0.0);
        p.on_camera(face(0.55), 0.0, &s);
        let a = p.on_camera(CamObs::default(), 1.0, &s);
        assert!(a.contains(&Action::CameraFast(true)));
        assert!(p.on_camera(CamObs::default(), 4.0, &s).contains(&Action::RunL2));
        // L2 sees a person with the head down: counts as the desk, no alarm.
        p.on_camera(CamObs { person: Some(true), phone: Some(false), ..Default::default() }, 5.0, &s);
        assert_eq!(p.gaze, Some(Gaze::Book));
        assert!(alarms(&p.on_camera(CamObs::default(), 20.0, &s)).is_empty());
        // Person gone for good.
        p.on_camera(CamObs { person: Some(false), phone: Some(false), ..Default::default() }, 26.0, &s);
        assert!(alarms(&p.on_camera(CamObs::default(), 50.0, &s)).is_empty());
        assert_eq!(alarms(&p.on_camera(CamObs::default(), 56.0, &s)), vec![&Action::Alarm(Kind::Absent)]);
        let back = p.on_camera(face(0.55), 57.0, &s);
        assert!(back.contains(&Action::Recovered) && back.contains(&Action::CameraFast(false)));
    }

    #[test]
    fn long_screen_streak_checks_the_screen() {
        let s = Settings { screen_secs: 60, ..Default::default() };
        let mut p = Policy::default();
        p.restart(0.0);
        p.on_screen(Some(&fg("chrome.exe", "", Some("https://x.com"))), 0.0, &s);
        p.dismiss(0.0); // ignore the site warning flow here
        p.on_camera(face(0.55), 0.0, &s);
        assert!(alarms(&p.on_camera(face(0.55), 59.0, &s)).is_empty());
        assert_eq!(alarms(&p.on_camera(face(0.55), 61.0, &s)), vec![&Action::Alarm(Kind::ScreenSite("x.com".into()))]);
    }

    #[test]
    fn phone_needs_two_hits() {
        let s = Settings::default();
        let mut p = Policy::default();
        p.restart(0.0);
        let phone = |v| CamObs {
            face: Some(Pose { yaw: 0.0, pitch: 0.8, area: 0.05, ..Default::default() }),
            person: Some(true),
            phone: Some(v),
            ..Default::default()
        };
        assert!(alarms(&p.on_camera(phone(true), 1.0, &s)).is_empty());
        assert_eq!(alarms(&p.on_camera(phone(true), 6.0, &s)), vec![&Action::Alarm(Kind::Phone)]);
        assert!(p.on_camera(phone(false), 11.0, &s).contains(&Action::Recovered));
    }

    #[test]
    fn gaze_classification_uses_calibration() {
        let cal = Calibration {
            screen: Some(Pose { yaw: 0.05, pitch: 0.5, area: 0.06, ..Default::default() }),
            book: Some(Pose { yaw: 0.0, pitch: 0.85, area: 0.05, ..Default::default() }),
            ..Default::default()
        };
        let g = |yaw, pitch| classify_gaze(Pose { yaw, pitch, area: 0.05, ..Default::default() }, &cal, false);
        assert_eq!(g(0.05, 0.52), Gaze::Screen);
        assert_eq!(g(0.0, 0.8), Gaze::Book);
        assert_eq!(g(0.0, 1.1), Gaze::Book, "further down than the book is still the desk");
        assert_eq!(g(0.6, 0.5), Gaze::Away);
        assert_eq!(g(0.0, 0.1), Gaze::Away, "looking up");
        // Far down and turned: away, unless looking down counts as the book.
        assert_eq!(g(0.6, 1.1), Gaze::Away);
        assert_eq!(classify_gaze(Pose { yaw: 0.6, pitch: 1.1, area: 0.05, ..Default::default() }, &cal, true), Gaze::Book);
    }

    use crate::gaze_map::sim::{User, OPEN};

    /// Direct mesh-style landmark values, independent of the inverse-geometry simulator.
    fn hand_look(iris_x: f32, iris_y: f32) -> FeatureSample {
        FeatureSample {
            values: vec![
                0.0, 0.0, 0.0, iris_x, iris_y, iris_x, iris_y, 0.30, 0.30, 0.08, 0.5, 0.5, 0.0,
                0.0, 0.0,
            ],
            eye_px: [30.0; 2],
            eye_gap: 0.2,
            ..Default::default()
        }
    }

    fn hand_calibrated() -> Calibration {
        // By hand: centred irises are the monitor centre; irises lower in the eye are the book;
        // irises near the right corner land beyond the monitor. Positive image x/y must therefore
        // increase the map's x/y respectively.
        let screen = hand_look(0.50, 0.50);
        let book = hand_look(0.50, 0.72);
        let away = hand_look(0.85, 0.50);
        let mut map = ScreenMap {
            yaw_gain: DEFAULT_EYE_GAIN,
            pitch_gain: DEFAULT_EYE_GAIN,
            near0: sample_nearness(&screen).unwrap(),
            center0: [0.5, 0.5],
            scale: [1.0; crate::gaze_map::INPUTS],
            sigma: [0.03; 2],
            ..Default::default()
        };
        map.u[0] = 0.5;
        map.u[1] = 0.02;
        map.v[0] = 0.5;
        map.v[2] = 0.02;
        Calibration {
            screen: Some(Pose {
                pitch: 0.5,
                area: 0.08,
                center: [0.5, 0.5],
                gap: 0.2,
                ..Default::default()
            }),
            book: Some(Pose {
                pitch: 0.85,
                area: 0.08,
                center: [0.5, 0.5],
                gap: 0.2,
                ..Default::default()
            }),
            screen_samples: vec![screen; 6],
            book_samples: vec![book; 6],
            away_samples: vec![away; 6],
            map: Some(map),
            version: crate::config::CAL_VERSION,
            ..Default::default()
        }
    }

    #[test]
    fn hand_authored_landmarks_read_screen_book_and_away() {
        let cal = hand_calibrated();
        for (sample, expected) in [
            (hand_look(0.50, 0.50), Gaze::Screen),
            (hand_look(0.50, 0.72), Gaze::Book),
            (hand_look(0.85, 0.50), Gaze::Away),
        ] {
            assert_eq!(
                classify_regions(&sample, &cal, false)
                    .and_then(|d| d.gaze)
                    .map(|g| g.0),
                Some(expected)
            );
        }
    }

    /// A simulated user's calibration: sitting up at 55 cm and leaning back at 70 cm, one map.
    fn calibrated() -> Vec<Calibration> {
        let [s, b, a] = User::new(55.0, 1).tour_half(false);
        let [ls, lb, la] = User::new(70.0, 2).tour_half(true);
        let map = crate::gaze_map::fit_tour(&s, &ls).unwrap();
        vec![Calibration::from_tour(s, b, a, false, Some(map.clone())), Calibration::from_tour(ls, lb, la, true, Some(map))]
    }

    fn pose_of(s: &FeatureSample) -> Pose {
        Pose { area: s.values[9], center: [s.values[10], s.values[11]], gap: s.eye_gap, ..Default::default() }
    }

    /// What the regions engine says (`None`: not judged).
    fn engines(s: &FeatureSample, cals: &[Calibration], down: bool) -> Option<Gaze> {
        classify_posture(s, cals, down).and_then(|d| d.gaze).map(|g| g.0)
    }

    #[test]
    fn reads_screen_book_and_away_where_it_never_looked() {
        let cals = calibrated();
        for dist in [55.0, 70.0] {
            let mut u = User::new(dist, 21);
            for spot in crate::ball::CHECK_DOTS {
                assert_eq!(engines(&u.at(spot, [0.0, 0.0]), &cals, false), Some(Gaze::Screen), "{dist} cm at {spot:?}");
            }
            for yaw in [-5.0, 0.0, 6.0] {
                assert_eq!(engines(&u.book(yaw), &cals, false), Some(Gaze::Book), "{dist} cm book {yaw}");
            }
            for (side, deg) in [(-1.0, 50.0), (1.0, 48.0)] {
                for down in [false, true] {
                    assert_eq!(engines(&u.away(side, deg), &cals, down), Some(Gaze::Away), "{dist} cm away {side} {down}");
                }
            }
        }
    }

    #[test]
    fn head_turned_or_tipped_with_eyes_on_screen_stays_screen() {
        let cals = calibrated();
        let mut u = User::new(55.0, 22);
        for head in [[-35.0, 0.0], [25.0, 0.0], [35.0, 0.0], [0.0, 10.0], [0.0, -8.0]] {
            assert_eq!(engines(&u.at([0.6, 0.4], head), &cals, false), Some(Gaze::Screen), "head {head:?}");
        }
        // The same turn with the eyes following the head: off to the side.
        let g = u.to_spot([0.5, 0.45]);
        let following = u.look([35.0, 0.0], [35.0 + g[0], g[1]], OPEN);
        assert_eq!(engines(&following, &cals, false), Some(Gaze::Away));
    }

    #[test]
    fn looking_further_down_than_the_book_is_the_desk_not_away() {
        let cals = calibrated();
        let mut u = User::new(55.0, 23);
        // Writing below the page: head down further, lids nearly closed, gaze well past the book.
        let writing = u.look([0.0, 28.0], [0.0, 60.0], 0.12);
        // Just as far down but turned well to the side (a phone beside the desk): Away, unless
        // looking down counts as the book (then the phone check has to catch the phone).
        let side = u.look([30.0, 25.0], [48.0, 55.0], 0.12);
        // Turned the same way at the screen's height: Away either way.
        let level = u.look([30.0, 0.0], [48.0, 0.0], OPEN);
        for down in [false, true] {
            assert_eq!(engines(&writing, &cals, down), Some(Gaze::Book), "{down}");
            assert_eq!(engines(&level, &cals, down), Some(Gaze::Away), "{down}");
        }
        assert_eq!(engines(&side, &cals, false), Some(Gaze::Away));
        assert_eq!(engines(&side, &cals, true), Some(Gaze::Book));
        assert_eq!(classify_posture(&side, &cals, true).map(|d| d.why), Some(Why::Below));
    }

    #[test]
    fn recentring_moves_todays_reading_not_the_calibration() {
        let mut cals = calibrated();
        let mut u = User::new(55.0, 24);
        // Just past the right edge of the monitor: the engine's edge.
        let past = u.at([1.1, 0.5], [0.0, 0.0]);
        let new = |cals: &[Calibration]| classify_posture(&past, cals, false).and_then(|d| d.gaze).map(|g| g.0);
        assert_eq!(new(&cals), Some(Gaze::Away));
        // The session's check found the eyes reading a tenth of the screen to the right.
        fn set(cals: &mut [Calibration], drift: [f32; 2]) {
            cals.iter_mut().filter_map(|c| c.map.as_mut()).for_each(|m| m.drift = drift);
        }
        set(&mut cals, [-0.12, 0.0]);
        assert_eq!(new(&cals), Some(Gaze::Screen));
        // Far enough off: still Away, the away looks' own places (`predict_raw`) don't move with
        // the drift, so the screen's margin is the same.
        let off = u.at([1.7, 0.5], [0.0, 0.0]);
        assert_eq!(classify_posture(&off, &cals, false).and_then(|d| d.gaze).map(|g| g.0), Some(Gaze::Away));
    }

    #[test]
    fn leaning_back_gets_the_thinking_grace() {
        let s = Settings {
            away_secs: 20,
            think_secs: 60,
            calibrations: vec![Calibration {
                screen: Some(Pose { area: 0.06, ..Default::default() }),
                ..Default::default()
            }],
            ..Default::default()
        };
        let away = |area| CamObs {
            face: Some(Pose { area, ..Default::default() }),
            gaze: Some((Gaze::Away, 0.9)),
            ..Default::default()
        };
        let mut upright = Policy::default();
        upright.on_camera(away(0.06), 0.0, &s);
        upright.on_camera(away(0.06), 0.7, &s);
        assert_eq!(alarms(&upright.on_camera(away(0.06), 21.0, &s)).len(), 1);

        let mut back = Policy::default();
        back.on_camera(away(0.04), 0.0, &s);
        back.on_camera(away(0.04), 0.7, &s);
        assert!(alarms(&back.on_camera(away(0.04), 30.0, &s)).is_empty());
        assert_eq!(alarms(&back.on_camera(away(0.04), 61.0, &s)).len(), 1);
    }

    #[test]
    fn uncalibrated_or_unmapped_keeps_pose_default() {
        let cal = Calibration::default();
        assert_eq!(classify_regions(&FeatureSample::default(), &cal, false), None);
        // Samples without the screen map (saved before it existed) aren't judged either.
        let mut unmapped = calibrated()[0].clone();
        unmapped.map = None;
        let s = unmapped.screen_samples[0].clone();
        assert_eq!(classify_regions(&s, &unmapped, false), None);
        assert_eq!(
            classify_gaze(Pose { yaw: 0.0, pitch: 0.62, area: 0.05, ..Default::default() }, &cal, false),
            Gaze::Screen
        );
    }

    #[test]
    fn old_calibration_json_still_deserializes() {
        let old = r#"{"screen":{"yaw":0.1,"pitch":0.6,"area":0.08},"book":null}"#;
        let cal: Calibration = serde_json::from_str(old).unwrap();
        assert_eq!(cal.screen.unwrap().roll, 0.0);
        assert!(cal.screen_samples.is_empty() && cal.book_samples.is_empty() && cal.away_samples.is_empty());
    }

    #[test]
    fn samples_from_an_older_feature_set_are_ignored() {
        let mut cal = calibrated()[0].clone();
        cal.screen_samples.iter_mut().for_each(|s| s.values.truncate(12));
        assert_eq!(classify_regions(&cal.book_samples[0], &cal, false), None);
    }

    #[test]
    fn non_finite_features_are_not_judged() {
        let cal = calibrated()[0].clone();
        // Infinite gaze pitch with a book-like yaw used to land in the desk cone as Book.
        let mut down = cal.book_samples[3].clone();
        down.values[GAZE_FEATURES - 1] = f32::INFINITY;
        let mut nan = cal.screen_samples[3].clone();
        nan.values[4] = f32::NAN;
        assert_eq!(classify_regions(&down, &cal, false), None);
        assert_eq!(classify_regions(&nan, &cal, false), None);
    }

    #[test]
    fn gains_are_fitted_from_the_head_turn_and_tip_and_not_from_eyes_that_followed() {
        let cal = &calibrated()[0];
        let yaw = fit_eye_gain(&cal.screen_samples).expect("turn phase fits a gain");
        let pitch = fit_pitch_gain(&cal.screen_samples).expect("nod phase fits a gain");
        assert!((yaw - 3.4).abs() < 0.15 && (pitch - 2.9).abs() < 0.25, "yaw {yaw} pitch {pitch}");
        let mut u = User::new(55.0, 25);
        let turned: Vec<FeatureSample> = (-6..=6).map(|k| FeatureSample { turn: true, ..u.look([k as f32 * 5.0, 0.0], [k as f32 * 5.0, 0.0], OPEN) }).collect();
        let tipped: Vec<FeatureSample> = (-6..=6).map(|k| FeatureSample { nod: true, ..u.look([0.0, k as f32 * 2.0], [0.0, k as f32 * 2.0], OPEN) }).collect();
        assert_eq!((fit_eye_gain(&turned), fit_pitch_gain(&tipped)), (None, None));
    }

    #[test]
    fn eyes_smaller_than_calibrated_get_a_wider_margin() {
        let cals = calibrated();
        let mut u = User::new(55.0, 26);
        // Just past the right edge: outside at the calibrated eye size...
        let past = u.at([1.07, 0.5], [0.0, 0.0]);
        let d = classify_posture(&past, &cals, false).unwrap();
        assert_eq!((d.gaze.map(|g| g.0), d.noise), (Some(Gaze::Away), 1.0), "{d:?}");
        // ...but with the eyes half as many pixels across the reading is twice as noisy.
        let small = FeatureSample { eye_px: past.eye_px.map(|p| p / 2.0), ..past.clone() };
        let d = classify_posture(&small, &cals, false).unwrap();
        assert_eq!((d.gaze.map(|g| g.0), d.noise), (Some(Gaze::Screen), 2.0), "{d:?}");
        // Bigger than calibrated never narrows it, and a clear look away stays away.
        let big = FeatureSample { eye_px: past.eye_px.map(|p| p * 2.0), ..past };
        assert_eq!(classify_posture(&big, &cals, false).unwrap().noise, 1.0);
        let away = u.away(1.0, 48.0);
        let far = FeatureSample { eye_px: away.eye_px.map(|p| p / 2.0), ..away };
        assert_eq!(classify_posture(&far, &cals, false).and_then(|d| d.gaze).map(|g| g.0), Some(Gaze::Away));
    }

    #[test]
    fn pitch_follows_the_open_eye_when_a_lid_covers_the_other() {
        let mut u = User { jitter: 0.0, ..User::new(55.0, 27) };
        let mut s = u.look([0.0, 0.0], [0.0, 25.0], OPEN);
        let g = u.pitch_gain;
        let both = eyes_gaze_pitch(&s.values, s.eye_px, g);
        assert!((both - 25.0).abs() < 0.1, "{both}");
        // Left lid nearly down over the page, its iris reading pushed up.
        (s.values[6], s.values[8]) = (0.3, 0.05);
        assert!((eyes_gaze_pitch(&s.values, s.eye_px, g) - 25.0).abs() < 0.1);
        // Partly lowered: it still counts, but less than the open eye.
        s.values[8] = 0.14;
        let mixed = eyes_gaze_pitch(&s.values, s.eye_px, g);
        let mean = (gaze_pitch(0.0, s.values[4], g) + gaze_pitch(0.0, 0.3, g)) * 0.5;
        assert!(mixed < 25.0 && mixed > mean, "{mixed} vs mean {mean}");
    }

    #[test]
    fn head_alone_only_calls_a_clear_turn_away() {
        let cal = Calibration { screen: Some(Pose { yaw: 0.0, pitch: 0.6, ..Default::default() }), ..Default::default() };
        let head = |yaw: f32| Pose { yaw, pitch: 0.6, ..Default::default() };
        assert_eq!(classify_head_only(head(0.0), &cal, false), Some(Gaze::Screen));
        // Off the screen pose, as when the eyes turn back to it: not judged.
        assert_eq!(classify_gaze(head(0.45), &cal, false), Gaze::Away);
        assert_eq!(classify_head_only(head(0.45), &cal, false), None);
        assert_eq!(classify_head_only(head(0.8), &cal, false), Some(Gaze::Away));
    }

    #[test]
    fn foreshortened_eye_is_outvoted_by_the_clear_one() {
        let cals = calibrated();
        let mut u = User::new(55.0, 28);
        // Turned far: the far eye is narrow and its iris reading drifted; the near eye is right.
        let mut s = u.at([0.5, 0.45], [35.0, 0.0]);
        s.eye_px = [30.0, 14.0];
        s.values[5] = 0.95;
        assert_eq!(classify_posture(&s, &cals, false).and_then(|d| d.gaze).map(|g| g.0), Some(Gaze::Screen));
    }

    #[test]
    fn blinks_and_tiny_eyes_are_not_judged_by_any_engine() {
        let cals = calibrated();
        let mut u = User::new(55.0, 29);
        let blink = u.look([0.0, 0.0], u.to_spot([0.5, 0.5]), 0.03);
        let d = classify_posture(&blink, &cals, false).unwrap();
        assert_eq!((d.gaze, d.why), (None, Why::Unsure(Unsure::Blink)));
        let far = FeatureSample { eye_px: [9.0, 8.0], ..u.away(1.0, 50.0) };
        let d = classify_posture(&far, &cals, false).unwrap();
        assert_eq!((d.gaze, d.why), (None, Why::Unsure(Unsure::EyesSmall)));
        // `judge` holds the label on a blink, rather than guessing from shut eyes; that's not a
        // poor frame, so `low_quality` stays off.
        let j = judge(&cals, &cals[0], Some(pose_of(&blink)), Some(&blink), false, Quality::default());
        assert!(j.gaze.is_none() && j.uncertain && !j.low_quality, "{j:?}");
        // Calibration skips them too: the step keeps only clear looks.
        assert_eq!(sample_issue(&blink), Some(Unsure::Blink));
        assert_eq!(sample_issue(&FeatureSample { eye_px: [0.0; 2], ..u.book(0.0) }), None, "samples without a width are kept");
    }

    #[test]
    fn position_nearest_in_distance_wins_with_hysteresis() {
        let at = |area: f32, gap: f32| Calibration { screen: Some(Pose { area, gap, center: [0.5, 0.5], ..Default::default() }), ..Default::default() };
        let face = |area: f32, gap: f32| Pose { area, gap, center: [0.5, 0.5], ..Default::default() };
        // Face size alone (positions saved without the eye gap).
        let cals = [at(0.08, 0.0), at(0.03, 0.0)];
        assert_eq!(select_position(&cals, face(0.075, 0.2), None), Some(0));
        assert_eq!(select_position(&cals, face(0.032, 0.12), None), Some(1));
        // Just past the midpoint (geometric mean ≈ 0.049): stays on the current position.
        assert_eq!(select_position(&cals, face(0.046, 0.15), Some(0)), Some(0));
        assert_eq!(select_position(&cals, face(0.035, 0.12), Some(0)), Some(1));
        assert_eq!(select_position(&[], face(0.05, 0.15), None), None);
        // With the eye gap: a face box grown by a raised hand or hair doesn't move the position
        // when the eyes are as far apart as sitting back.
        let cals = [at(0.08, 0.2), at(0.03, 0.12)];
        assert_eq!(select_position(&cals, face(0.05, 0.11), None), Some(1));
    }

    #[test]
    fn away_needs_two_looks_and_is_timed_from_the_first() {
        let s = Settings { away_secs: 20, ..Default::default() };
        let obs = |g| CamObs { face: Some(Pose { area: 0.05, ..Default::default() }), gaze: Some((g, 0.6)), ..Default::default() };
        let mut p = Policy::default();
        p.on_camera(obs(Gaze::Screen), 0.0, &s);
        // One stray Away: label holds, but the camera speeds up for a second look.
        assert!(p.on_camera(obs(Gaze::Away), 1.0, &s).contains(&Action::CameraFast(true)));
        assert_eq!(p.gaze, Some(Gaze::Screen));
        p.on_camera(obs(Gaze::Screen), 1.7, &s);
        assert_eq!(p.gaze, Some(Gaze::Screen));
        // Two in a row: Away, timed from the first.
        p.on_camera(obs(Gaze::Away), 2.0, &s);
        p.on_camera(obs(Gaze::Away), 2.7, &s);
        assert_eq!(p.gaze, Some(Gaze::Away));
        assert_eq!(alarms(&p.on_camera(obs(Gaze::Away), 22.0, &s)).len(), 1);
        // Back on the screen takes one look and clears the alarm.
        assert!(p.on_camera(obs(Gaze::Screen), 23.0, &s).contains(&Action::Recovered));
        assert_eq!(p.gaze, Some(Gaze::Screen));
        // Two Away looks too far apart are no run.
        p.on_camera(obs(Gaze::Away), 30.0, &s);
        p.on_camera(obs(Gaze::Away), 30.0 + PENDING_SECS + 1.0, &s);
        assert_eq!(p.gaze, Some(Gaze::Screen));
    }

    #[test]
    fn alternating_noisy_looks_never_flicker_the_label() {
        let s = Settings { away_secs: 5, ..Default::default() };
        let obs = |g| CamObs { face: Some(Pose { area: 0.05, ..Default::default() }), gaze: Some((g, 0.6)), ..Default::default() };
        let mut p = Policy::default();
        p.restart(0.0);
        p.on_camera(obs(Gaze::Screen), 0.0, &s);
        let mut t = 0.0;
        for noise in [Gaze::Away, Gaze::Book] {
            for k in 0..80 {
                t += 0.7;
                let a = p.on_camera(obs(if k % 2 == 0 { noise } else { Gaze::Screen }), t, &s);
                assert_eq!(p.gaze, Some(Gaze::Screen), "{noise:?} at {t}");
                assert!(alarms(&a).is_empty());
            }
        }
        // Book needs two looks in a row too, and counts from the first.
        p.on_camera(obs(Gaze::Book), t + 1.0, &s);
        assert_eq!(p.gaze, Some(Gaze::Screen));
        p.on_camera(obs(Gaze::Book), t + 1.7, &s);
        assert_eq!((p.gaze, p.gaze_since), (Some(Gaze::Book), t + 1.0));
    }

    #[test]
    fn poor_frames_never_call_away_or_ring_the_alarm() {
        let s = Settings { away_secs: 20, ..Default::default() };
        let face = Some(Pose { area: 0.05, ..Default::default() });
        let away = CamObs { face, gaze: Some((Gaze::Away, 0.8)), ..Default::default() };
        let poor = CamObs { face, gaze: None, uncertain: true, ..Default::default() };
        let mut p = Policy::default();
        p.restart(0.0);
        p.on_camera(CamObs { gaze: Some((Gaze::Screen, 0.9)), ..away }, 0.0, &s);
        for k in 1..100 {
            assert!(alarms(&p.on_camera(poor, k as f64 * 0.7, &s)).is_empty());
            assert_eq!(p.gaze, Some(Gaze::Screen));
        }
        // An Away run with poor frames between still needs its own two clear looks...
        p.on_camera(away, 100.0, &s);
        p.on_camera(poor, 100.7, &s);
        assert_eq!(p.gaze, Some(Gaze::Screen));
        p.on_camera(away, 101.4, &s);
        // Timed from the first look, less the unclear stretch between the two.
        assert_eq!((p.gaze, p.gaze_since), (Some(Gaze::Away), 100.7));
        // ...and the poor spell after it doesn't count toward the grace: only judged time does.
        for k in 0..40 {
            assert!(alarms(&p.on_camera(poor, 102.0 + k as f64, &s)).is_empty());
        }
        let mut alarm_at = None;
        for k in 0..40 {
            let t = 142.0 + k as f64 * 0.5;
            if !alarms(&p.on_camera(away, t, &s)).is_empty() {
                alarm_at = Some(t);
                break;
            }
        }
        // Judged away time: 100.7 → 101.4 before the spell, then from the last poor frame (141) on.
        // The alarm needs 20 s of it: not before 141 + (20 − 0.7) = 160.3, the 160.5 look.
        let at = alarm_at.expect("a clear, lasting look away still rings the alarm");
        assert_eq!(at, 160.5);

        // At the source: a poor frame of an away look gives no label.
        let cals = calibrated();
        let mut u = User::new(55.0, 40);
        let look = u.away(1.0, 50.0);
        let dark = assess(&Signals { luma: 30.0, ..Default::default() }, Some(&look));
        let j = judge(&cals, &cals[0], Some(pose_of(&look)), Some(&look), false, dark);
        assert!(j.gaze.is_none() && j.uncertain && j.low_quality, "{j:?}");
        let clear = assess(&Signals::default(), Some(&look));
        let j = judge(&cals, &cals[0], Some(pose_of(&look)), Some(&look), false, clear);
        assert_eq!(j.gaze.map(|g| g.0), Some(Gaze::Away));
    }

    #[test]
    fn quality_is_low_for_dark_frames_tiny_eyes_lost_irises_and_jitter() {
        let mut u = User::new(55.0, 41);
        let look = u.at([0.5, 0.5], [0.0, 0.0]);
        let good = assess(&Signals { detector: 0.9, presence: Some(0.99), jitter: Some(1.0), ..Default::default() }, Some(&look));
        assert!(good.score > 0.95 && good.issues.is_empty() && !good.low(), "{good:?}");

        let dark = assess(&Signals { luma: 30.0, ..Default::default() }, Some(&look));
        assert!(dark.low() && dark.head < LIVE_QUALITY && dark.issues.contains(Issue::Dark) && dark.main == Some(Issue::Dark), "{dark:?}");
        // Dim but workable: trust drops, the look is still judged.
        let dim = assess(&Signals { luma: 44.0, ..Default::default() }, Some(&look));
        assert!(!dim.low() && dim.issues.contains(Issue::Dark), "{dim:?}");
        let washed = assess(&Signals { luma: 245.0, contrast: 5.0, ..Default::default() }, Some(&look));
        assert!(washed.low() && washed.issues.contains(Issue::Bright) && washed.issues.contains(Issue::Blurry), "{washed:?}");

        // Tiny eyes: the eyes can't be read, head pose still can.
        let tiny = FeatureSample { eye_px: [9.0, 8.0], ..look.clone() };
        let q = assess(&Signals::default(), Some(&tiny));
        assert!(q.low() && q.head >= LIVE_QUALITY && q.main == Some(Issue::EyesSmall), "{q:?}");
        let small = FeatureSample { eye_px: [14.0, 13.0], ..look.clone() };
        let q = assess(&Signals::default(), Some(&small));
        assert!(!q.low() && q.issues.contains(Issue::EyesSmall), "{q:?}");

        let mut lost = look.clone();
        lost.values[3] = 1.25;
        let q = assess(&Signals::default(), Some(&lost));
        assert!(q.low() && q.issues.contains(Issue::IrisLost), "{q:?}");

        let q = assess(&Signals { jitter: Some(12.0), ..Default::default() }, Some(&look));
        assert!(q.low() && q.head >= LIVE_QUALITY && q.main == Some(Issue::Jitter), "{q:?}");

        // A face half out of the picture with a weak mesh.
        let q = assess(&Signals { outside: 0.4, presence: Some(0.6), ..Default::default() }, Some(&look));
        assert!(q.low() && q.issues.contains(Issue::Hidden), "{q:?}");
        // No mesh: the face's size counts instead of the eyes'.
        let q = assess(&Signals { face_px: 40.0, ..Default::default() }, None);
        assert!(q.issues.contains(Issue::FaceSmall) && q.main == Some(Issue::FaceSmall), "{q:?}");
        // Mild problems together add up.
        let q = assess(&Signals { luma: 44.0, detector: 0.55, ..Default::default() }, Some(&small));
        assert!(q.low(), "{q:?}");
    }

    #[test]
    fn settings_from_the_classic_engine_keep_everything_else() {
        let old = r#"{"focus_min":40,"gaze_engine":"Classic","gaze_mode":"Combined","away_secs":33,"down_is_book":false,"preview_mesh":true,"blocked_sites":["news.com"]}"#;
        let mut s: Settings = serde_json::from_str(old).unwrap();
        s.migrate();
        assert_eq!((s.focus_min, s.away_secs, s.down_is_book, s.preview_mesh), (40, 33, false, true));
        assert_eq!(s.blocked_sites, ["news.com"]);
        let saved = serde_json::to_string(&s).unwrap();
        assert!(!saved.contains("gaze_engine") && !saved.contains("gaze_mode"), "{saved}");
        // A check score judged by Classic still loads, naming that engine.
        let score: crate::config::CalScore = serde_json::from_str(r#"{"score":0.9,"unsure":0.1,"weakest":"Book","weakest_score":0.7,"engine":"Classic, gaze only"}"#).unwrap();
        assert_eq!((score.score, score.engine.as_str()), (0.9, "Classic, gaze only"));
    }

    #[test]
    fn unsure_look_keeps_the_label_and_the_alarm() {
        let s = Settings { away_secs: 20, ..Default::default() };
        let face = Some(Pose { area: 0.05, ..Default::default() });
        let away = CamObs { face, gaze: Some((Gaze::Away, 0.8)), ..Default::default() };
        let unsure = CamObs { face, gaze: None, uncertain: true, ..Default::default() };
        let mut p = Policy::default();
        p.on_camera(away, 0.0, &s);
        p.on_camera(away, 0.7, &s);
        assert_eq!(alarms(&p.on_camera(away, 21.0, &s)).len(), 1);
        // A blink mid-alarm neither clears it nor reads as Screen.
        assert!(!p.on_camera(unsure, 22.0, &s).contains(&Action::Recovered));
        assert_eq!(p.gaze, Some(Gaze::Away));
    }

    #[test]
    fn settings_from_before_positions_keep_their_calibration() {
        let old = r#"{"calibration":{"screen":{"yaw":0.1,"pitch":0.6,"area":0.08},"screen_samples":[{"values":[1.0]}]}}"#;
        let mut s: Settings = serde_json::from_str(old).unwrap();
        s.migrate();
        assert_eq!(s.calibrations.len(), 1);
        assert_eq!(s.calibrations[0].screen.unwrap().area, 0.08);
        assert!(s.calibrations[0].screen_samples.is_empty(), "stale feature sets are dropped");
        assert!(!serde_json::to_string(&s).unwrap().contains("\"calibration\""));
    }

    #[test]
    fn half_leaning_back_is_judged_between_the_two_positions() {
        let cals = calibrated();
        // Halfway back in log distance (55 to 70 cm): the book region and desk slide half way,
        // and the one screen map keeps the screen where it is.
        let mut half = User::new(62.0, 30);
        let d = classify_posture(&half.at([0.4, 0.6], [0.0, 0.0]), &cals, false).unwrap();
        assert_eq!((d.gaze.map(|g| g.0), d.why), (Some(Gaze::Screen), Why::ScreenRegion), "{d:?}");
        assert!((d.blend.unwrap() - 0.5).abs() < 0.05, "{d:?}");
        assert_eq!(classify_posture(&half.book(0.0), &cals, false).and_then(|d| d.gaze).map(|g| g.0), Some(Gaze::Book));
        assert_eq!(classify_posture(&half.away(-1.0, 50.0), &cals, false).and_then(|d| d.gaze).map(|g| g.0), Some(Gaze::Away));
        // Closer than sitting up, or farther than leaning back: that one decides alone.
        for dist in [45.0, 85.0] {
            let d = classify_posture(&User::new(dist, 31).at([0.5, 0.5], [0.0, 0.0]), &cals, false).unwrap();
            assert_eq!((d.gaze.map(|g| g.0), d.blend), (Some(Gaze::Screen), None), "{dist} cm");
        }
        // A position missing a target is left out: the complete one decides alone.
        let mut partial = cals[1].clone();
        partial.book_samples.clear();
        let d = classify_posture(&half.at([0.4, 0.6], [0.0, 0.0]), &[cals[0].clone(), partial], false).unwrap();
        assert_eq!((d.gaze.map(|g| g.0), d.blend), (Some(Gaze::Screen), None));
    }

    #[test]
    fn head_down_gets_a_phone_check_soon_then_now_and_then() {
        let s = Settings { phone_check_secs: 45, ..Default::default() };
        let book = CamObs { face: Some(Pose { area: 0.05, ..Default::default() }), gaze: Some((Gaze::Book, 0.8)), ..Default::default() };
        let screen = CamObs { gaze: Some((Gaze::Screen, 0.8)), ..book };
        let l2 = |a: Vec<Action>| a.contains(&Action::RunL2);
        let mut p = Policy::default();
        p.restart(0.0);
        p.on_camera(screen, 99.0, &s);
        assert!(!l2(p.on_camera(book, 100.0, &s)));
        assert!(!l2(p.on_camera(book, 103.0, &s)));
        assert!(l2(p.on_camera(book, 106.0, &s)), "five seconds into the head-down stretch");
        assert!(!l2(p.on_camera(book, 140.0, &s)));
        assert!(l2(p.on_camera(book, 152.0, &s)), "then every phone_check_secs");
        // A new stretch right after gets its early check only once the gap has passed.
        p.on_camera(screen, 153.0, &s);
        p.on_camera(screen, 153.7, &s);
        assert!(!l2(p.on_camera(book, 160.0, &s)));
        assert!(!l2(p.on_camera(book, 160.7, &s)));
        assert!(l2(p.on_camera(book, 168.0, &s)));
        // Head already down when the block starts: the early check is on time too.
        let mut r = Policy::default();
        r.restart(0.0);
        assert!(!l2(r.on_camera(book, 0.0, &s)));
        assert!(!l2(r.on_camera(book, 3.0, &s)));
        assert!(l2(r.on_camera(book, 5.5, &s)));
        // Off: never.
        let off = Settings { phone_detection: false, ..s };
        let mut q = Policy::default();
        q.restart(0.0);
        assert!(!(100..200).step_by(3).any(|t| l2(q.on_camera(book, t as f64, &off))));
    }

    #[test]
    fn phone_app_warns_then_alarms_and_ignores_repeats() {
        let s = Settings { strikes_before_alarm: 2, ..Default::default() };
        let mut p = Policy::default();
        let insta = Kind::PhoneApp("Instagram".into());
        assert_eq!(p.on_phone_app("Instagram", 0.0, &s), vec![Action::Warn(insta.clone())]);
        // The automation firing again for the same opening.
        assert!(p.on_phone_app("instagram", 5.0, &s).is_empty());
        assert_eq!(p.on_phone_app("Instagram", 30.0, &s), vec![Action::Alarm(insta)]);
        // Each app has its own strikes.
        assert_eq!(p.on_phone_app("TikTok", 31.0, &s), vec![Action::Warn(Kind::PhoneApp("TikTok".into()))]);
    }
}
