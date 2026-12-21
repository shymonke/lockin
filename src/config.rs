//! User settings and stats, stored as JSON in `%APPDATA%\LockIn`.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Pose {
    /// Nose offset from the eye midpoint, in eye-distance units (left/right turn).
    pub yaw: f32,
    /// Nose drop between eyes and mouth (0 = at eyes, 1 = at mouth); grows when looking down.
    pub pitch: f32,
    /// Face box area as a fraction of the frame (grows when leaning in).
    pub area: f32,
    /// In-plane head roll in degrees. Older settings omit this field.
    pub roll: f32,
    /// Face-box centre in normalised frame coordinates. Older settings omit this field.
    pub center: [f32; 2],
    /// Distance between the eyes in frame heights (see `gaze_map::nearness`). 0 in settings
    /// saved before calibration version 4.
    pub gap: f32,
}

/// Head yaw/pitch/roll (degrees), iris x/y per eye, eye openness per eye, face area, face centre
/// x/y, the averaged horizontal/vertical eye-look blendshapes, and gaze pitch (head pitch plus the
/// eyes' vertical turn in the head, degrees): tipping the head down while the eyes stay on the
/// screen leaves it unchanged.
pub const GAZE_FEATURES: usize = 15;

/// One eye/head observation used by the per-user gaze classifier.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct FeatureSample {
    /// `GAZE_FEATURES` values in the order above. A `Vec` rather than an array so settings saved
    /// with an older feature set still parse; `Settings::load` drops those samples.
    pub values: Vec<f32>,
    /// Corner-to-corner eye widths (right, left) in camera pixels: how much detail the iris
    /// readings rest on. 0 when unknown (samples saved before version 2).
    pub eye_px: [f32; 2],
    /// Distance between the iris centres in frame heights (`Pose::gap`).
    pub eye_gap: f32,
    /// Taken while the head turned left and right with the eyes on the screen ball (the screen
    /// step's last phase); fits how far the eyes counter-rotate.
    pub turn: bool,
    /// Taken while the head tipped down and up with the eyes on the ball: fits the vertical gain.
    pub nod: bool,
    /// The ball's spot (fractions of the monitor) for a screen look; `None` for book and away.
    pub at: Option<[f32; 2]>,
}

/// How the calibration read its own check (the tour's last part, looks it didn't learn from),
/// judged by the engine selected at the time.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CalScore {
    /// Mean of the right shares for the screen, the book and looking away (0..1).
    pub score: f32,
    /// Median distance between where the map put the check spots and where they were, in
    /// monitor fractions.
    pub screen_error: Option<f32>,
    /// Share of check looks the eyes couldn't be judged on.
    pub unsure: f32,
    /// The check step that read worst, and its right share.
    pub weakest: String,
    pub weakest_score: f32,
    /// The engine that was judged: "New" (the only one now); older scores may name the removed
    /// "Classic, gaze only" or "Classic, combined".
    pub engine: String,
}

/// Calibration format: 2 added `eye_px` and the head-turn phase; 3 measures the iris's vertical
/// position from the eye corners instead of the lid centre; 4 keeps each screen look's ball spot
/// and the screen map fitted to them, which every engine now judges with, so older samples are
/// dropped (their head-pose averages stay).
pub const CAL_VERSION: u32 = 4;

/// One seating position's calibration: Screen, Book and Away samples taken together.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Calibration {
    /// Legacy pose averages retained for old settings and uncalibrated fallback/posture size.
    /// The screen pose's face area and centre also identify the position.
    pub screen: Option<Pose>,
    pub book: Option<Pose>,
    pub screen_samples: Vec<FeatureSample>,
    pub book_samples: Vec<FeatureSample>,
    pub away_samples: Vec<FeatureSample>,
    pub version: u32,
    /// Device ID (`camera::DeviceInfo::id`, the Media Foundation symbolic link) of the camera the
    /// samples came from: angles, face size and eye widths only compare within one camera, and
    /// this is the only thing a position is looked up by. Empty in settings saved before cameras
    /// were known by ID; `Settings::adopt_cameras` fills it in only where that is unambiguous.
    pub camera_id: String,
    /// Friendly name of that camera, for people and diagnostics. In settings saved before IDs it
    /// was the key (empty before cameras were told apart), so it is kept to adopt those by.
    pub camera: String,
    /// Taken in the calibration tour's leaning-back half.
    pub lean: bool,
    /// Gaze to monitor fitted from both halves of the tour (each half's position holds a copy).
    pub map: Option<crate::gaze_map::ScreenMap>,
    /// The tour's own check (sitting-up position only).
    pub score: Option<CalScore>,
}

impl Calibration {
    /// A position from the calibration tour's samples. The head-turn and head-tip phases move the
    /// head on purpose, so the pose averages leave them out.
    pub fn from_tour(
        screen: Vec<FeatureSample>,
        book: Vec<FeatureSample>,
        away: Vec<FeatureSample>,
        lean: bool,
        map: Option<crate::gaze_map::ScreenMap>,
    ) -> Calibration {
        let pose = |samples: &[FeatureSample]| {
            let still: Vec<&FeatureSample> = samples.iter().filter(|s| !s.turn && !s.nod).collect();
            (!still.is_empty()).then(|| {
                let n = still.len() as f32;
                let avg = |i: usize| still.iter().map(|s| s.values[i]).sum::<f32>() / n;
                let gap = still.iter().map(|s| s.eye_gap).sum::<f32>() / n;
                Pose { yaw: avg(0) / 70.0, pitch: avg(1) / 75.0 + 0.62, roll: avg(2), area: avg(9), center: [avg(10), avg(11)], gap }
            })
        };
        Calibration {
            screen: pose(&screen),
            book: pose(&book),
            screen_samples: screen,
            book_samples: book,
            away_samples: away,
            version: CAL_VERSION,
            camera_id: String::new(),
            camera: String::new(),
            lean,
            map,
            score: None,
        }
    }

    /// Samples from an older feature set or calibration format cannot be compared with new ones;
    /// dropping them (and the map fitted to them) makes the dashboard show those targets as not
    /// calibrated, so the user recalibrates.
    fn drop_stale_samples(&mut self) {
        let current = self.version >= CAL_VERSION;
        for samples in [&mut self.screen_samples, &mut self.book_samples, &mut self.away_samples] {
            samples.retain(|s| current && s.values.len() == GAZE_FEATURES);
        }
        if !current {
            self.map = None;
            self.score = None;
        }
    }

    fn is_empty(&self) -> bool {
        self.screen.is_none() && self.screen_samples.is_empty() && self.book_samples.is_empty() && self.away_samples.is_empty()
    }
}

/// Most seating positions kept at once, per camera.
pub const MAX_POSITIONS: usize = 3;

/// Display names for the calibrated positions: the tour's leaning-back one by that name, the rest
/// by face size in the screen pose (largest = nearest).
pub fn position_names<'a>(cals: impl IntoIterator<Item = &'a Calibration>) -> Vec<&'static str> {
    let cals: Vec<&Calibration> = cals.into_iter().collect();
    let mut order: Vec<usize> = (0..cals.len()).filter(|&i| !cals[i].lean).collect();
    let area = |i: usize| cals[i].screen.map_or(0.0, |p| p.area);
    order.sort_by(|&a, &b| area(b).total_cmp(&area(a)));
    let leaning = cals.iter().any(|c| c.lean);
    let ranked: &[&str] = match order.len() {
        1 if leaning => &["Sitting up"],
        1 => &["Your position"],
        2 => &["Near", "Far"],
        _ => &["Near", "Middle", "Far"],
    };
    let mut names = vec!["Leaning back"; cals.len()];
    for (rank, &i) in order.iter().enumerate() {
        names[i] = ranked.get(rank).copied().unwrap_or("Position");
    }
    names
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum CameraMode {
    /// One frame every `check_interval_secs`; speeds up only when something looks off.
    Interval,
    /// Two frames per second all the time.
    Always,
}

/// Timer bar look.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum PillTheme {
    /// Soft slate, like the main window.
    Slate,
    /// Near-black with a brighter edge, for light wallpapers.
    Midnight,
    /// See-through, only the text and ring stay solid.
    #[default]
    Glass,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum Sound {
    Builtin(String),
    File(PathBuf),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum Meme {
    Random,
    Builtin(String),
    /// Pick from the user media folder (GIF/PNG/JPG).
    UserFolder,
    Off,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    // Pomodoro
    pub focus_min: u32,
    pub short_break_min: u32,
    pub long_break_min: u32,
    pub long_break_every: u32,
    pub auto_start_breaks: bool,
    pub auto_start_focus: bool,
    pub brb_secs: u32,
    pub brb_auto_resume: bool,
    pub daily_goal_min: u32,

    // Penalties (each toggleable)
    pub penalty_add_time: bool,
    pub penalty_add_secs: u32,
    pub penalty_escalate: bool,
    pub penalty_max_add_secs: u32,
    pub penalty_pause_timer: bool,
    pub penalty_score: bool,
    pub penalty_score_points: u32,
    pub penalty_reset_streak: bool,
    pub penalty_brb_overdue: bool,

    // Camera layer
    pub camera_enabled: bool,
    /// Position in the device list, from settings saved before cameras were known by link: only
    /// read to pick the first camera while none is chosen by link or name, never to open one.
    pub camera_index: u32,
    /// The chosen camera's Media Foundation symbolic link (`camera::DeviceInfo::id`): the only
    /// thing it is opened by, so a camera plugged in ahead of it, or another of the same model,
    /// is never used in its place. Empty until a camera is chosen.
    pub camera_id: String,
    /// Name of the chosen camera: shown while it is unplugged and stamped on its calibrations for
    /// people to read (`Calibration::camera`). Never a lookup key: two of one model share it.
    pub camera_name: String,
    pub camera_mode: CameraMode,
    pub check_interval_secs: u32,
    pub absent_secs: u32,
    pub away_secs: u32,
    /// Looking away while leaning back from the screen (face clearly smaller than at calibration)
    /// is allowed this long instead of `away_secs`: thinking, not wandering off.
    pub think_secs: u32,
    pub screen_secs: u32,
    pub posture_hints: bool,
    pub lean_ratio: f32,
    pub phone_detection: bool,
    pub phone_check_secs: u32,
    /// Looking down below the screen counts as the book or desk, never as looking away, whichever
    /// way the head turns; the phone check (while `phone_detection` is on) is what catches a phone.
    pub down_is_book: bool,
    /// Phone link: answer phone automations (iOS Shortcuts, MacroDroid) on the local network.
    pub phone_link: bool,
    pub phone_link_port: u16,
    /// Pairing key the phone sends with each request; made when the link is first turned on.
    pub phone_link_key: String,
    /// Up to `MAX_POSITIONS` calibrated seating positions: the calibration tour saves sitting up
    /// and leaning back. Each check blends the two nearest the face's current size.
    pub calibrations: Vec<Calibration>,
    /// Settings saved before positions existed kept one calibration here; moved into
    /// `calibrations` on load.
    #[serde(skip_serializing)]
    pub calibration: Option<Calibration>,
    /// Dashboard shows only the tracking lines, not the camera picture (privacy / screen sharing).
    pub hide_camera_image: bool,
    /// Dashboard preview draws the whole face mesh; off draws only the eye outlines and irises.
    pub preview_mesh: bool,
    /// The camera card's "Stats for nerds": the tracking numbers and the why under the picture.
    pub stats_for_nerds: bool,

    // Screen layer
    pub screen_enabled: bool,
    pub blocked_sites: Vec<String>,
    pub ask_sites: Vec<String>,
    pub allowed_sites: Vec<String>,
    pub strikes_before_alarm: u32,
    pub blocked_dwell_secs: u32,

    // Alerts
    pub sound: Sound,
    pub warn_sound: bool,
    pub volume: f32,
    pub alarm_loop: bool,
    pub meme: Meme,
    pub media_dir: Option<PathBuf>,
    pub brainrot: bool,

    // Windows
    pub overlay_pos: Option<[f32; 2]>,
    /// Folded ball's centre within the timer bar's window (points); off-centre after the ball was
    /// dragged toward a screen edge. `None` = the bar's middle.
    pub ball_offset: Option<[f32; 2]>,
    pub overlay_click_through: bool,
    /// Timer bar opacity when not hovered (0.3..1).
    pub pill_opacity: f32,
    /// Fold the timer bar into a small status ball after `pill_fold_secs` without the mouse on it.
    pub pill_fold: bool,
    pub pill_fold_secs: u32,
    /// Draw the folded ball as a clock (phase ring and hand); off leaves the plain ball.
    pub pill_clock: bool,
    /// The folded ball takes the gaze colour during focus: blue on the screen, green on the book,
    /// amber looking away. Off, it stays blue and only turns red for alarms and blocked sites.
    pub ball_gaze_colors: bool,
    pub pill_theme: PillTheme,
    /// Gradient glow on the timer bar and ball, and a brief glow around the screen edge when the
    /// timer starts or the phase changes. Off draws plain shapes and never opens the edge window.
    pub glow_effects: bool,
    pub calc_pos: Option<[f32; 2]>,
    pub tour_done: bool,
    /// Start LockIn when the user signs in to Windows (HKCU Run entry).
    pub launch_at_startup: bool,
    pub keybinds: crate::hotkeys::Keybinds,
}

impl Default for Settings {
    fn default() -> Self {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect();
        Settings {
            focus_min: 25,
            short_break_min: 5,
            long_break_min: 15,
            long_break_every: 4,
            auto_start_breaks: true,
            auto_start_focus: false,
            brb_secs: 120,
            brb_auto_resume: false,
            daily_goal_min: 120,

            penalty_add_time: false,
            penalty_add_secs: 60,
            penalty_escalate: true,
            penalty_max_add_secs: 300,
            penalty_pause_timer: false,
            penalty_score: true,
            penalty_score_points: 5,
            penalty_reset_streak: true,
            penalty_brb_overdue: true,

            camera_enabled: false,
            camera_index: 0,
            camera_id: String::new(),
            camera_name: String::new(),
            camera_mode: CameraMode::Interval,
            check_interval_secs: 1,
            absent_secs: 30,
            away_secs: 20,
            think_secs: 60,
            screen_secs: 300,
            posture_hints: true,
            lean_ratio: 1.5,
            phone_detection: true,
            phone_check_secs: 45,
            down_is_book: true,
            phone_link: false,
            phone_link_port: 8787,
            phone_link_key: String::new(),
            calibrations: Vec::new(),
            calibration: None,
            hide_camera_image: false,
            preview_mesh: false,
            stats_for_nerds: false,

            screen_enabled: false,
            blocked_sites: s(&["x.com", "twitter.com", "instagram.com", "tiktok.com", "facebook.com"]),
            ask_sites: s(&["youtube.com", "reddit.com"]),
            allowed_sites: Vec::new(),
            strikes_before_alarm: 2,
            blocked_dwell_secs: 20,

            sound: Sound::Builtin("Siren".into()),
            warn_sound: true,
            volume: 0.8,
            alarm_loop: true,
            meme: Meme::Random,
            media_dir: None,
            brainrot: false,

            overlay_pos: None,
            ball_offset: None,
            overlay_click_through: false,
            pill_opacity: 0.92,
            pill_fold: true,
            pill_fold_secs: 6,
            pill_clock: false,
            ball_gaze_colors: true,
            pill_theme: PillTheme::Glass,
            glow_effects: true,
            calc_pos: None,
            tour_done: false,
            launch_at_startup: false,
            keybinds: crate::hotkeys::Keybinds::default(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AwayEvent {
    pub start_unix: u64,
    pub end_unix: Option<u64>,
    pub seconds: u64,
    pub closed_by: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Day {
    pub date: String,
    pub focus_secs: u64,
    pub blocks: u32,
    pub warnings: u32,
    pub distractions: u32,
    pub score_lost: u32,
    /// Timestamped confirmed absences; an interrupted process leaves the end unknown.
    pub away_events: Vec<AwayEvent>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Stats {
    pub days: Vec<Day>,
    /// Focus blocks finished in a row without a distraction alarm.
    pub clean_streak: u32,
    pub best_clean_streak: u32,
}

impl Stats {
    pub fn today(&mut self) -> &mut Day {
        let date = today_string();
        if self.days.last().map(|d| d.date != date).unwrap_or(true) {
            self.days.push(Day { date, ..Default::default() });
            // Keep a year of history.
            if self.days.len() > 366 {
                self.days.remove(0);
            }
        }
        self.days.last_mut().unwrap()
    }
    /// Called once, on transition into a confirmed physical absence.
    pub fn start_away(&mut self, unix: u64) {
        let day = self.today();
        day.distractions = day.distractions.saturating_add(1);
        day.away_events.push(AwayEvent { start_unix: unix, closed_by: "end not recorded".into(), ..Default::default() });
    }

    /// Keep an episode on its starting day even if today's dashboard has crossed midnight.
    pub fn end_away(&mut self, seconds: u64, reason: &str) {
        if let Some(e) = self.days.iter_mut().rev().find_map(|d| d.away_events.last_mut()).filter(|e| e.end_unix.is_none()) {
            e.seconds = seconds;
            e.end_unix = Some(e.start_unix.saturating_add(seconds));
            e.closed_by = reason.to_owned();
        }
    }
    /// Today's score out of 100: focus progress towards the goal minus penalties.
    pub fn score(&mut self, goal_min: u32) -> u32 {
        let d = self.today();
        let progress = (d.focus_secs as f64 / (goal_min.max(1) as f64 * 60.0) * 100.0).min(100.0) as i64;
        (progress - d.score_lost as i64).clamp(0, 100) as u32
    }
}

pub(crate) fn days_since_epoch_today() -> i64 {
    local_now_secs().div_euclid(86_400)
}

/// Local wall-clock seconds since the Unix epoch (UTC + local offset).
fn local_now_secs() -> i64 {
    let utc = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    utc + local_offset_secs()
}

pub(crate) fn local_offset_secs() -> i64 {
    use windows::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
    let mut tz = TIME_ZONE_INFORMATION::default();
    // SAFETY: plain out-parameter call.
    let id = unsafe { GetTimeZoneInformation(&mut tz) };
    let bias = match id {
        2 => tz.Bias + tz.DaylightBias, // TIME_ZONE_ID_DAYLIGHT
        1 => tz.Bias + tz.StandardBias,
        _ => tz.Bias,
    };
    -(bias as i64) * 60
}

/// Local calendar day (`YYYY-MM-DD`) of a Unix time in seconds.
pub fn local_day_of(unix_secs: u64) -> String {
    civil_from_days((unix_secs as i64 + local_offset_secs()).div_euclid(86_400))
}

pub fn today_string() -> String {
    civil_from_days(days_since_epoch_today())
}

pub(crate) fn civil_from_days(z: i64) -> String {
    // Howard Hinnant's days -> civil date.
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn data_dir() -> PathBuf {
    // `lockin --demo` points this at a throwaway folder so the user's data is never touched.
    if let Some(dir) = std::env::var_os("LOCKIN_DATA_DIR") {
        return PathBuf::from(dir);
    }
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("LockIn-Away")
}

/// What `load` could not read whole or had to leave alone, for a notice in the app (`take_load_note`).
static LOAD_NOTES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Data files that exist but could not be read, or not be backed up before parts of them were
/// dropped: saving would overwrite the only copy, so `save_to` leaves them alone this run.
static LEFT_UNTOUCHED: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// A note when a data file could only be read in part (or not at all) at start-up; one paragraph
/// per file.
pub fn take_load_note() -> Option<String> {
    let notes = std::mem::take(&mut *LOAD_NOTES.lock().unwrap());
    (!notes.is_empty()).then(|| notes.join("\n\n"))
}

fn load<T: for<'de> Deserialize<'de> + Serialize + Default>(name: &str) -> T {
    let (value, note) = load_from(&data_dir().join(name));
    LOAD_NOTES.lock().unwrap().extend(note);
    value
}

/// `path`'s value, and a note for the user when it could not be read whole.
fn load_from<T: for<'de> Deserialize<'de> + Serialize + Default>(path: &Path) -> (T, Option<String>) {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (T::default(), None),
        // Locked or unreadable right now (antivirus, sync tool): the file may be fine, so never
        // replace it with the defaults.
        Err(e) => {
            LEFT_UNTOUCHED.lock().unwrap().push(path.to_path_buf());
            return (T::default(), Some(format!("{name} couldn't be opened ({e}); defaults are in use and the file is left untouched, so changes this session won't be saved. Restart LockIn.")));
        }
    };
    if let Ok(v) = serde_json::from_slice(&bytes) {
        return (v, None);
    }
    // Written by another build (a value this one doesn't know) or damaged: keep a copy, then keep
    // every value this build can still read instead of starting over from the defaults.
    let (value, outcome) = match serde_json::from_slice::<serde_json::Value>(&bytes) {
        Ok(serde_json::Value::Object(file)) => {
            let (v, dropped) = salvage::<T>(file);
            (v, format!("{name}: kept everything except {} (back to defaults).", dropped.join(", ")))
        }
        _ => (T::default(), format!("{name} was damaged and couldn't be read; defaults are in use.")),
    };
    let note = match crate::tasks::keep_unreadable(path, &bytes) {
        Ok(backup) => format!("{outcome} The old file is saved as {}.", backup.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()),
        Err(e) => {
            LEFT_UNTOUCHED.lock().unwrap().push(path.to_path_buf());
            format!("{outcome} It couldn't be backed up ({e}), so it is left untouched and changes this session won't be saved.")
        }
    };
    (value, Some(note))
}

/// Settings-like value from a JSON object, field by field: each top-level value (and, for nested
/// objects such as the shortcuts, each of their values) that deserializes is kept; the rest keep
/// their defaults. Returns the names left out.
fn salvage<T: for<'de> Deserialize<'de> + Serialize + Default>(file: serde_json::Map<String, serde_json::Value>) -> (T, Vec<String>) {
    use serde_json::Value;
    let fits = |v: &Value| serde_json::from_value::<T>(v.clone()).is_ok();
    let mut cur = serde_json::to_value(T::default()).unwrap_or(Value::Object(Default::default()));
    let mut dropped = Vec::new();
    for (key, value) in file {
        let mut trial = cur.clone();
        trial[&key] = value.clone();
        if fits(&trial) {
            cur = trial;
            continue;
        }
        // Field by field inside a struct such as the shortcuts (its default is an object of
        // several fields): each readable entry is kept, entries this build doesn't know are
        // ignored. An enum such as the sound (a one-key object, or a string) is one value.
        let structured = cur.get(&key).and_then(Value::as_object).is_some_and(|d| d.len() > 1);
        match value {
            Value::Object(inner) if structured => {
                for (sub, v) in inner {
                    let mut trial = cur.clone();
                    trial[&key][&sub] = v;
                    if fits(&trial) {
                        cur = trial;
                    } else {
                        dropped.push(format!("{key}.{sub}"));
                    }
                }
            }
            _ => dropped.push(key),
        }
    }
    (serde_json::from_value(cur).unwrap_or_default(), dropped)
}

/// Write `value` to `path` (write-then-replace, so a crash never leaves a half-written file).
/// The error reads as a sentence for the user.
fn save_to<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if LEFT_UNTOUCHED.lock().unwrap().iter().any(|p| p == path) {
        return Err(std::io::Error::other(format!(
            "{name} couldn't be read or backed up at start-up, so it is left untouched; changes this session aren't saved."
        )));
    }
    let dir = path.parent().unwrap_or(Path::new("."));
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let result = (|| {
        std::fs::create_dir_all(dir)?;
        std::fs::write(&tmp, serde_json::to_vec_pretty(value).map_err(std::io::Error::other)?)?;
        crate::tasks::atomic_replace(&tmp, path)
    })();
    result.map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        std::io::Error::new(e.kind(), format!("{name} couldn't be saved ({e})."))
    })
}

impl Settings {
    pub fn load() -> Self {
        let mut s: Self = load("settings.json");
        s.migrate();
        // Every launch starts with a clickable timer bar; click-through lasts until LockIn quits.
        s.overlay_click_through = false;
        s
    }

    /// Older settings: one calibration becomes the first position; samples from an older feature
    /// set are dropped; at most `MAX_POSITIONS` per camera.
    pub(crate) fn migrate(&mut self) {
        if let Some(old) = self.calibration.take() {
            if self.calibrations.is_empty() && !old.is_empty() {
                self.calibrations.push(old);
            }
        }
        for c in &mut self.calibrations {
            c.drop_stale_samples();
        }
        self.calibrations.retain(|c| !c.is_empty());
        // Positions known by ID count against their camera; ones from before IDs against the name
        // (or no name) they were saved under. Separate fields, so an ID can't pass for a name.
        let mut per_camera = std::collections::HashMap::<(String, String), usize>::new();
        self.calibrations.retain(|c| {
            let name = if c.camera_id.is_empty() { c.camera.clone() } else { String::new() };
            let n = per_camera.entry((c.camera_id.clone(), name)).or_default();
            *n += 1;
            *n <= MAX_POSITIONS
        });
    }

    /// With the device list (`camera::list()`): carry a camera chosen before cameras were known by
    /// link over to its link, then file positions saved before IDs under a camera's ID where that
    /// is unambiguous. A chosen camera that isn't connected stays chosen, and unavailable, rather
    /// than another being used in its place. Positions that can't be told apart are kept, unused,
    /// never given to a camera on a guess and never dropped.
    pub fn adopt_cameras(&mut self, cameras: &[crate::camera::DeviceInfo]) {
        let only_one_named = |name: &str| {
            let mut named = cameras.iter().filter(|c| c.name == name);
            named.next().filter(|_| named.next().is_none())
        };
        if self.camera_id.is_empty() {
            let pick = if self.camera_name.is_empty() {
                // Nothing chosen by name (first run, or settings from before names): the
                // position is all there is to go on.
                cameras.get(self.camera_index as usize)
            } else {
                // Chosen by name: taken only when exactly one connected camera has it. Two of
                // one model can't be told apart by it, so neither is guessed at.
                only_one_named(&self.camera_name)
            };
            if let Some(c) = pick {
                self.select_camera(c);
            }
        }
        // A camera that already has positions under its ID keeps exactly those: older ones are
        // not mixed in. Positions saved before cameras were told apart (no name) go to the chosen
        // camera only while it is the one camera connected; ones saved under a name, to the one
        // connected camera with that name.
        let owned: std::collections::HashSet<String> = self.calibrations.iter().filter(|c| !c.camera_id.is_empty()).map(|c| c.camera_id.clone()).collect();
        let sole = match (self.connected_camera_id(cameras), cameras) {
            (Some(id), [_]) => Some(id.to_owned()),
            _ => None,
        };
        let mut claimed = std::collections::HashMap::<String, usize>::new();
        for c in self.calibrations.iter_mut().filter(|c| c.camera_id.is_empty()) {
            let target = if c.camera.is_empty() {
                sole.clone()
            } else {
                only_one_named(&c.camera).map(|d| d.id.clone())
            };
            let Some(id) = target.filter(|id| !owned.contains(id)) else { continue };
            let n = claimed.entry(id.clone()).or_default();
            if *n < MAX_POSITIONS {
                *n += 1;
                if c.camera.is_empty() {
                    c.camera.clone_from(&self.camera_name);
                }
                c.camera_id = id;
            }
        }
    }

    /// Use `camera` from now on (the Settings picker).
    pub fn select_camera(&mut self, camera: &crate::camera::DeviceInfo) {
        self.camera_id.clone_from(&camera.id);
        self.camera_name.clone_from(&camera.name);
    }

    /// The chosen camera's ID while it is connected, else `None`: its calibrations' key.
    pub fn connected_camera_id(&self, cameras: &[crate::camera::DeviceInfo]) -> Option<&str> {
        let connected = !self.camera_id.is_empty() && cameras.iter().any(|c| c.id == self.camera_id);
        connected.then_some(self.camera_id.as_str())
    }

    /// Indices into `calibrations` of the positions calibrated with the camera `camera_id`, in
    /// stored order. With no camera, none: positions not yet filed under an ID belong to no one.
    pub fn camera_slots(&self, camera_id: Option<&str>) -> Vec<usize> {
        let Some(id) = camera_id.filter(|id| !id.is_empty()) else { return Vec::new() };
        (0..self.calibrations.len()).filter(|&i| self.calibrations[i].camera_id == id).collect()
    }

    /// The positions calibrated with the camera `camera_id`: what the vision worker and dashboard
    /// work with.
    pub fn camera_calibrations(&self, camera_id: Option<&str>) -> Vec<Calibration> {
        self.calibrations.iter().filter(|c| camera_id.is_some_and(|id| !id.is_empty() && c.camera_id == id)).cloned().collect()
    }

    /// A calibration tour's positions replace the camera `camera_id`'s (and only its), filed
    /// under its ID with the chosen camera's name for people to read.
    pub fn replace_calibrations(&mut self, camera_id: &str, positions: impl IntoIterator<Item = Calibration>) {
        self.forget_calibrations(camera_id);
        for mut cal in positions.into_iter().take(MAX_POSITIONS) {
            cal.camera_id = camera_id.to_owned();
            cal.camera.clone_from(&self.camera_name);
            self.calibrations.push(cal);
        }
    }

    /// Drop every position of the camera `camera_id`; others, and ones not filed under an ID, stay.
    pub fn forget_calibrations(&mut self, camera_id: &str) {
        if !camera_id.is_empty() {
            self.calibrations.retain(|c| c.camera_id != camera_id);
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        save_to(&data_dir().join("settings.json"), self)
    }
}

impl Stats {
    pub fn load() -> Self {
        load("stats.json")
    }
    pub fn save(&self) -> std::io::Result<()> {
        save_to(&data_dir().join("stats.json"), self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_dates() {
        assert_eq!(civil_from_days(0), "1970-01-01");
        assert_eq!(civil_from_days(-1), "1969-12-31");
        assert_eq!(civil_from_days(20_757), "2026-10-31");
        assert_eq!(civil_from_days(11_016), "2000-02-29");
    }

    fn cal(camera: &str, area: f32) -> Calibration {
        Calibration { screen: Some(Pose { area, ..Default::default() }), camera: camera.into(), ..Default::default() }
    }

    fn areas(cals: &[Calibration]) -> Vec<f32> {
        cals.iter().map(|c| c.screen.unwrap().area).collect()
    }

    /// Saved, then loaded the way `Settings::load` does, from a file without `camera_id` fields
    /// (as written before positions were filed by ID) where `strip_ids`.
    fn reload(s: &Settings, strip_ids: bool) -> Settings {
        let mut v = serde_json::to_value(s).unwrap();
        if strip_ids {
            for c in v["calibrations"].as_array_mut().unwrap() {
                c.as_object_mut().unwrap().remove("camera_id");
            }
        }
        let mut s: Settings = serde_json::from_value(v).unwrap();
        s.migrate();
        s
    }

    #[test]
    fn calibrations_follow_their_camera_id_across_order_changes_and_reconnects() {
        use crate::camera::DeviceInfo;
        let dev = |id: &str, name: &str| DeviceInfo { id: id.into(), name: name.into() };
        let (webcam, camo, laptop) = (dev("usb#webcam", "Webcam"), dev("usb#camo", "Camo"), dev("pci#laptop", "Integrated"));
        let mut s = Settings::default();
        s.adopt_cameras(&[webcam.clone(), camo.clone()]);
        assert_eq!((s.camera_id.as_str(), s.camera_name.as_str()), ("usb#webcam", "Webcam"));
        s.replace_calibrations("usb#webcam", [cal("", 0.05)]);
        s.select_camera(&camo);
        s.replace_calibrations("usb#camo", [cal("", 0.06), cal("", 0.03)]);
        assert_eq!(s.calibrations[1].camera, "Camo", "the name is kept for people to read");
        // Plugged in ahead of the webcam: found by ID, with its own positions only.
        s.adopt_cameras(&[camo.clone(), webcam.clone()]);
        assert_eq!(s.connected_camera_id(&[camo.clone(), webcam.clone()]), Some("usb#camo"));
        assert_eq!(areas(&s.camera_calibrations(s.connected_camera_id(&[webcam.clone(), camo.clone()]))), [0.06, 0.03]);
        // Unplugged, the laptop camera now first, an unclaimed older position on file and the app
        // restarted: nothing is in use, nothing is re-filed, and the choice is kept.
        s.calibrations.push(cal("", 0.02));
        let mut s = reload(&s, false);
        s.adopt_cameras(&[laptop.clone(), webcam.clone()]);
        assert_eq!(s.connected_camera_id(&[laptop.clone(), webcam.clone()]), None);
        assert!(s.camera_calibrations(s.connected_camera_id(&[laptop.clone(), webcam.clone()])).is_empty(), "no other camera's positions, nor unclaimed ones");
        assert!(s.camera_slots(None).is_empty());
        assert_eq!((s.camera_id.as_str(), s.camera_name.as_str()), ("usb#camo", "Camo"));
        assert_eq!(s.calibrations.len(), 4, "every position kept");
        // Back again after another restart: its own positions.
        let mut s = reload(&s, false);
        let back = [webcam.clone(), laptop.clone(), camo.clone()];
        s.adopt_cameras(&back);
        assert_eq!(areas(&s.camera_calibrations(s.connected_camera_id(&back))), [0.06, 0.03]);
        assert_eq!(areas(&s.camera_calibrations(Some("usb#webcam"))), [0.05]);
        // Forgetting one camera's positions leaves the other's and the unclaimed one.
        s.forget_calibrations("usb#camo");
        assert_eq!(areas(&s.calibrations), [0.05, 0.02]);
        s.forget_calibrations("");
        assert_eq!(s.calibrations.len(), 2, "no camera forgets nothing");
    }

    #[test]
    fn two_cameras_of_one_model_keep_their_own_calibrations() {
        use crate::camera::DeviceInfo;
        let dev = |id: &str| DeviceInfo { id: id.into(), name: "Webcam".into() };
        let (a, b, laptop) = (dev("usb#a"), dev("usb#b"), DeviceInfo { id: "pci#laptop".into(), name: "Integrated".into() });
        let mut s = Settings::default();
        s.select_camera(&b);
        assert_eq!(s.connected_camera_id(&[b.clone(), a.clone()]), Some("usb#b"));
        assert_eq!(s.connected_camera_id(&[a.clone()]), None, "its twin is not used in its place");
        // Each calibrated to the limit: one's tour neither shows in nor replaces the other's.
        s.select_camera(&a);
        s.replace_calibrations("usb#a", [cal("", 0.01), cal("", 0.02), cal("", 0.03), cal("", 0.09)]);
        s.select_camera(&b);
        s.replace_calibrations("usb#b", [cal("", 0.04), cal("", 0.05), cal("", 0.06)]);
        let both = [a.clone(), b.clone()];
        assert_eq!(areas(&s.camera_calibrations(s.connected_camera_id(&both))), [0.04, 0.05, 0.06]);
        s.select_camera(&a);
        assert_eq!(areas(&s.camera_calibrations(s.connected_camera_id(&both))), [0.01, 0.02, 0.03], "at most MAX_POSITIONS");
        s.replace_calibrations("usb#a", [cal("", 0.07)]);
        // Limits are per camera across a reload, though both share a name.
        let mut s = reload(&s, false);
        s.adopt_cameras(&both);
        assert_eq!(areas(&s.camera_calibrations(Some("usb#a"))), [0.07]);
        assert_eq!(areas(&s.camera_calibrations(Some("usb#b"))), [0.04, 0.05, 0.06]);
        // Chosen by name only (older settings): with two of that name neither is guessed at, nor
        // the camera at the old position; one of them alone is taken.
        let legacy = || Settings { camera_index: 0, camera_name: "Webcam".into(), ..Default::default() };
        let mut s = legacy();
        s.adopt_cameras(&both);
        assert_eq!((s.camera_id.as_str(), s.connected_camera_id(&both)), ("", None));
        assert_eq!(s.camera_name, "Webcam", "kept for when it can be told apart");
        let mut s = legacy();
        s.adopt_cameras(&[laptop.clone()]);
        assert_eq!((s.camera_id.as_str(), s.connected_camera_id(&[laptop.clone()])), ("", None), "the camera now at its old position is not used");
        s.adopt_cameras(&[laptop.clone(), b.clone()]);
        assert_eq!((s.camera_id.as_str(), s.connected_camera_id(&[laptop, b])), ("usb#b", Some("usb#b")));
    }

    #[test]
    fn positions_saved_by_name_are_filed_by_id_only_when_unambiguous() {
        use crate::camera::DeviceInfo;
        let dev = |id: &str, name: &str| DeviceInfo { id: id.into(), name: name.into() };
        let (a, b, camo) = (dev("usb#a", "Webcam"), dev("usb#b", "Webcam"), dev("usb#camo", "Camo"));
        let old = Settings { calibrations: vec![cal("Webcam", 0.05), cal("Camo", 0.06), cal("", 0.08), cal("Webcam", 0.03)], ..Default::default() };
        let all = [a.clone(), b.clone(), camo.clone()];
        // A file from before IDs, with two cameras of one model and the phone camera connected.
        let mut s = reload(&old, true);
        s.select_camera(&a);
        s.adopt_cameras(&all);
        assert_eq!(areas(&s.camera_calibrations(Some("usb#camo"))), [0.06], "the one camera with its name");
        assert!(s.camera_calibrations(s.connected_camera_id(&all)).is_empty(), "two named Webcam: not given to the chosen one");
        assert!(s.camera_calibrations(Some("usb#b")).is_empty());
        assert_eq!(s.calibrations.len(), 4, "unclaimed positions are kept");
        assert_eq!(s.calibrations.iter().filter(|c| c.camera_id.is_empty()).count(), 3);
        // Saved and loaded again, then adopted again: the same, nothing claimed twice or lost.
        let mut again = reload(&s, false);
        again.adopt_cameras(&all);
        again.adopt_cameras(&all);
        assert_eq!(serde_json::to_value(&again).unwrap(), serde_json::to_value(&s).unwrap());
        // Later only `b` has that name connected: it takes both of them.
        let mut s = again;
        s.select_camera(&b);
        s.adopt_cameras(&[b.clone(), camo.clone()]);
        assert_eq!(areas(&s.camera_calibrations(Some("usb#b"))), [0.05, 0.03]);
        assert_eq!(s.calibrations[0].camera, "Webcam");
        // Saved before cameras were told apart (no name): only the one connected camera takes it.
        let mut s = reload(&Settings { calibrations: vec![cal("", 0.08)], ..Default::default() }, true);
        s.adopt_cameras(&[a.clone(), camo.clone()]);
        assert_eq!(s.camera_id, "usb#a");
        assert!(s.camera_calibrations(Some("usb#a")).is_empty(), "two cameras connected: not guessed");
        s.adopt_cameras(&[a.clone()]);
        assert_eq!(areas(&s.camera_calibrations(Some("usb#a"))), [0.08]);
        assert_eq!(s.calibrations[0].camera, "Webcam");
        // A camera with positions of its own keeps exactly those.
        let mut s = reload(&Settings { calibrations: vec![cal("Webcam", 0.05)], ..Default::default() }, true);
        s.select_camera(&a);
        s.replace_calibrations("usb#a", [cal("", 0.07)]);
        s.adopt_cameras(&[a.clone()]);
        assert_eq!(areas(&s.camera_calibrations(Some("usb#a"))), [0.07]);
        assert_eq!(s.calibrations.len(), 2, "the older one is kept, unclaimed");
    }

    #[test]
    fn samples_from_before_corner_referenced_eyes_are_dropped_but_poses_kept() {
        let sample = FeatureSample { values: vec![0.0; GAZE_FEATURES], eye_px: [30.0, 30.0], ..Default::default() };
        let cal = |version: u32| Calibration {
            screen: Some(Pose { area: 0.05, ..Default::default() }),
            screen_samples: vec![sample.clone()],
            version,
            ..Default::default()
        };
        let mut s = Settings { calibrations: vec![cal(2), cal(CAL_VERSION)], ..Default::default() };
        s.migrate();
        assert_eq!(s.calibrations.len(), 2, "positions stay, for head pose");
        assert!(s.calibrations[0].screen_samples.is_empty());
        assert_eq!(s.calibrations[0].screen.unwrap().area, 0.05);
        assert_eq!(s.calibrations[1].screen_samples.len(), 1);
    }

    #[test]
    fn a_settings_file_with_one_unknown_value_keeps_the_rest_and_the_shortcuts() {
        // A newer or older build wrote a theme and a sound this one can't read, plus one broken
        // shortcut: every other value, including the other shortcuts, must survive.
        let json = serde_json::json!({
            "focus_min": 50,
            "pill_theme": "Neon",
            "sound": { "Synth": "x" },
            "blocked_sites": ["news.com"],
            "overlay_pos": [-1500.0, 20.0],
            "keybinds": {
                "start_pause": { "ctrl": true, "alt": false, "shift": true, "win": false, "key": 80 },
                "calculator": "Ctrl+C",
                "click_through": { "ctrl": true, "alt": true, "key": 76 },
            },
        });
        let serde_json::Value::Object(file) = json else { unreachable!() };
        assert!(serde_json::from_value::<Settings>(serde_json::Value::Object(file.clone())).is_err(), "the whole file fails as one");
        let (s, mut dropped): (Settings, _) = salvage(file);
        dropped.sort();
        assert_eq!(dropped, ["keybinds.calculator", "pill_theme", "sound"]);
        assert_eq!(s.focus_min, 50);
        assert_eq!(s.blocked_sites, ["news.com"]);
        assert_eq!(s.overlay_pos, Some([-1500.0, 20.0]));
        assert_eq!(s.pill_theme, PillTheme::default());
        let k = &s.keybinds;
        assert_eq!(k.start_pause, Some(crate::hotkeys::Binding { ctrl: true, shift: true, key: 80, ..Default::default() }));
        assert_eq!(k.click_through, Some(crate::hotkeys::Binding { ctrl: true, alt: true, key: 76, ..Default::default() }));
        assert_eq!(k.calculator, crate::hotkeys::Keybinds::default().calculator);
        assert_eq!(k.brb, crate::hotkeys::Keybinds::default().brb, "missing entries take their defaults");
    }

    #[test]
    fn shortcuts_from_a_newer_build_keep_every_readable_entry() {
        // A newer build added an action this one doesn't know and wrote one shortcut in a format
        // this one can't read: the custom and explicitly unbound shortcuts must survive.
        let json = serde_json::json!({
            "keybinds": {
                "start_pause": { "ctrl": true, "shift": true, "key": 80 },
                "calculator": "Ctrl+C",
                "brb": null,
                "future_action": { "ctrl": true, "key": 70 },
            },
        });
        let serde_json::Value::Object(file) = json else { unreachable!() };
        let (s, dropped): (Settings, _) = salvage(file);
        assert_eq!(dropped, ["keybinds.calculator"]);
        let k = &s.keybinds;
        let defaults = crate::hotkeys::Keybinds::default();
        assert_eq!(k.start_pause, Some(crate::hotkeys::Binding { ctrl: true, shift: true, key: 80, ..Default::default() }));
        assert_eq!(k.brb, None, "an explicit unbind stays unbound");
        assert_eq!(k.calculator, defaults.calculator);
        assert_eq!(k.open, defaults.open, "missing entries take their defaults");
    }

    #[test]
    fn settings_from_before_shortcuts_existed_load_whole() {
        // 0.1.0 had no keybinds, fold or theme fields.
        let old = r#"{"focus_min":45,"short_break_min":7,"overlay_pos":[100.0,12.0],"pill_opacity":0.7,"tour_done":true}"#;
        let s: Settings = serde_json::from_str(old).unwrap();
        assert_eq!((s.focus_min, s.short_break_min, s.pill_opacity, s.tour_done), (45, 7, 0.7, true));
        assert_eq!(s.keybinds, crate::hotkeys::Keybinds::default());
    }

    #[test]
    fn glow_effects_start_on_for_older_settings_and_a_choice_to_turn_them_off_is_kept() {
        let old: Settings = serde_json::from_str(r#"{"focus_min":45,"pill_theme":"Slate"}"#).unwrap();
        assert!(old.glow_effects, "settings saved before the glow existed get it");
        let off = Settings { glow_effects: false, ..Settings::default() };
        let back: Settings = serde_json::from_str(&serde_json::to_string(&off).unwrap()).unwrap();
        assert!(!back.glow_effects);
    }

    fn fresh_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lockin-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_damaged_settings_file_is_copied_aside_without_replacing_earlier_copies() {
        let dir = fresh_dir("settings-damaged");
        let path = dir.join("settings.json");
        // Copies from earlier runs, under the old name and under this second's name, must survive.
        let earlier = ["settings.json.unreadable".to_string(), format!("settings.json.unreadable-{}", crate::tasks::now_secs())];
        for name in &earlier {
            std::fs::write(dir.join(name), name.as_bytes()).unwrap();
        }
        let damaged = br#"{"focus_min":45,"pill_theme":"FromTheFuture"}"#;
        std::fs::write(&path, damaged).unwrap();

        let (s, note): (Settings, _) = load_from(&path);
        assert_eq!(s.focus_min, 45);
        let note = note.unwrap();
        for name in &earlier {
            assert_eq!(std::fs::read(dir.join(name)).unwrap(), name.as_bytes());
        }
        let copies: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("settings.json.unreadable") && !earlier.contains(n))
            .collect();
        assert_eq!(copies.len(), 1, "{copies:?}");
        assert_eq!(std::fs::read(dir.join(&copies[0])).unwrap(), damaged);
        assert!(note.contains(&copies[0]), "{note}");

        // With the copy kept, saving over the damaged file is safe.
        save_to(&path, &s).unwrap();
        let back: Settings = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(back.focus_min, 45);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_data_file_that_cannot_be_read_or_copied_aside_is_never_saved_over() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = fresh_dir("settings-untouched");

        // Held open by another program: defaults this run, and the file outlives later saves.
        let locked = dir.join("settings.json");
        std::fs::write(&locked, br#"{"focus_min":45}"#).unwrap();
        {
            let _held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&locked).unwrap();
            let (s, note): (Settings, _) = load_from(&locked);
            assert_eq!(s.focus_min, Settings::default().focus_min);
            assert!(note.is_some());
        }
        assert!(save_to(&locked, &Settings::default()).is_err());
        assert_eq!(std::fs::read(&locked).unwrap(), br#"{"focus_min":45}"#);

        // Damaged, and no copy can be made (every backup name taken): the note must not claim a
        // copy, and the only one is never replaced.
        let damaged = dir.join("stats.json");
        std::fs::write(&damaged, b"{ broken").unwrap();
        let now = crate::tasks::now_secs();
        for secs in now..now + 3 {
            for n in 0..100 {
                let name = if n == 0 { format!("stats.json.unreadable-{secs}") } else { format!("stats.json.unreadable-{secs}-{n}") };
                std::fs::create_dir(dir.join(name)).unwrap();
            }
        }
        let (stats, note): (Stats, _) = load_from(&damaged);
        let note = note.unwrap();
        assert!(!note.contains("saved as"), "{note}");
        assert!(save_to(&damaged, &stats).is_err());
        assert_eq!(std::fs::read(&damaged).unwrap(), b"{ broken");
        let _ = std::fs::remove_dir_all(dir);
    }
}
