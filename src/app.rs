//! App state and the per-frame logic: drains worker channels, runs the pomodoro, applies policy
//! actions (alerts, sounds, penalties) and starts/stops the camera and screen layers on demand.

use crate::audio;
use crate::calc::Calc;
use crate::config::{CameraMode, Meme, Settings, Stats};
use crate::copy;
use crate::hotkeys::{self, Hotkey};
use crate::memes::{self, CatStyle, UserMeme};
use crate::policy::{Action, Foreground, Gaze, Kind, Policy};
use crate::pomodoro::{Event, Phase, Pomodoro};
use crate::screen;
use crate::tasks::{self, TaskStore};
use crate::vision::{self, EyeOverlay, Face, Objects, PreviewSlot, TourKind};
use eframe::egui;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Instant;

mod dashboard;
pub mod demo;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    Info,
    Warn,
    Alarm,
    Ask,
}

pub struct Alert {
    pub level: Level,
    pub kind: Option<Kind>,
    pub ask_domain: Option<String>,
    pub task_question: Option<u64>,
    pub line: copy::Line,
    pub opened: Instant,
    pub auto_close: Option<f32>,
    pub cat: Option<CatStyle>,
    pub added_secs: u32,
    pub remember: bool,
}

#[derive(Default)]
pub struct CamView {
    pub gaze: Option<Gaze>,
    pub face: Option<Face>,
    pub eyes: Option<Vec<EyeOverlay>>,
    pub confidence: f32,
    pub l1_ms: f32,
    pub l2: Option<(Objects, f32)>,
    pub error: Option<String>,
    pub cameras: Vec<crate::camera::DeviceInfo>,
}

/// The calibration tour in progress.
#[derive(Default)]
pub struct CalState {
    /// From the button until the worker's result, or until the ball gives up on it.
    pub tour: Option<TourKind>,
    /// The current (or last) tour's number, sent with it to the worker and back on its messages:
    /// a stopped tour's late messages carry an older one and are dropped.
    pub id: u64,
    /// Waiting for the pill to fold into the ball (needs the egui context).
    pub ball_pending: bool,
    pub ball: Option<crate::ball::Ball>,
}

impl CalState {
    /// A new tour, `false` (nothing started) while another one is running.
    fn begin(&mut self, kind: TourKind) -> bool {
        if self.tour.is_some() || self.ball.is_some() {
            return false;
        }
        *self = CalState { tour: Some(kind), id: self.id.wrapping_add(1), ball_pending: true, ball: None };
        true
    }

    /// The tour ended (result or error), or never got going: the ball flies home, or isn't made.
    /// Its clock is cancelled too, so the worker stops sampling at its next look and applies
    /// nothing of it (`TourClock::cancelled`).
    fn end(&mut self) {
        if let Some(b) = self.ball.as_mut() {
            b.clock().cancel();
            b.sampling_done();
        }
        self.tour = None;
        self.ball_pending = false;
    }

    /// Whether worker message `m` is the running tour's own result; the tour is then ended. Only
    /// that ends one: a stopped tour's late result, or a camera error from the preview or
    /// monitoring, never ends or fills a newer tour.
    fn finish(&mut self, m: &vision::Msg) -> bool {
        let (tour, kind) = match m {
            vision::Msg::Calibrated(tour, _) => (*tour, TourKind::Calibrate),
            vision::Msg::Checked { tour, .. } => (*tour, TourKind::Check),
            vision::Msg::Anchored(tour, _) => (*tour, TourKind::Anchor),
            _ => return false,
        };
        let current = self.is_current(tour, kind);
        if current {
            self.end();
        }
        current
    }

    /// A worker message about tour `tour` of `kind` belongs to the tour running now.
    fn is_current(&self, tour: u64, kind: TourKind) -> bool {
        self.tour == Some(kind) && self.id == tour
    }
}

/// Phone link (see `crate::phone`).
struct PhoneLink {
    server: Option<crate::phone::Server>,
    shared: Arc<crate::phone::Shared>,
    tx: Sender<crate::phone::Event>,
    rx: Receiver<crate::phone::Event>,
    /// Last failure to start (port taken).
    error: Option<String>,
    /// This PC's LAN addresses, refreshed now and then while the dashboard shows them.
    ips: Vec<std::net::Ipv4Addr>,
    ips_at: Option<Instant>,
    /// Setup page URL and its QR code, kept until the URL changes.
    qr: Option<(String, crate::phone::QrModules)>,
    wake: egui::Context,
}

/// A settings or stats write that failed, kept until that file saves again.
struct SaveFailure {
    file: &'static str,
    error: String,
    /// The card has been shown; the same failure again stays quiet.
    shown: bool,
}

/// A saved calibration: the positions kept for the camera, a note, and its check score.
type CalSaved = (Vec<&'static str>, Option<String>, Option<crate::config::CalScore>);

pub struct App {
    pub s: Settings,
    saved_s: Settings,
    dirty_at: Option<Instant>,
    /// Failed writes, shown once each (when no other card is up) until that file saves again.
    save_failures: Vec<SaveFailure>,
    pub stats: Stats,
    pub tasks: TaskStore,
    pub pomo: Pomodoro,
    pub away: crate::away::Gate,
    pub policy: Policy,
    pub vision: Sender<vision::Cmd>,
    vision_rx: Receiver<vision::Msg>,
    screen: Sender<screen::Cmd>,
    screen_rx: Receiver<Option<Foreground>>,
    pub audio: audio::Tx,
    keys: Receiver<Hotkey>,
    t0: Instant,
    last_tick: Instant,
    last_stats_save: Instant,
    earned_seen: f64,
    block_clean: bool,
    /// Last re-centring result, for the dashboard.
    anchor: Option<Result<vision::Anchor, String>>,
    cam_running: Option<(String, f64)>,
    screen_running: bool,
    policy_live: bool,
    pub cam: CamView,
    pub fg: Option<Foreground>,
    pub alert: Option<Alert>,
    pub user_meme: Option<UserMeme>,
    pub calc: Calc,
    pub calc_open: bool,
    pub calc_min: bool,
    pub calc_spawn: Option<[f32; 2]>,
    pub cal: CalState,
    /// Calibration tours finished (saved or failed) since start, and the last one's outcome: the
    /// positions saved and a note, or the error. The dashboard shows a new outcome when the count
    /// moves (its window is hidden while the ball runs).
    cal_done: u64,
    /// Last calibration: the positions saved, a note, and its check score; or why it stopped.
    cal_result: Option<Result<CalSaved, String>>,
    /// Last Check tracking result and how many have finished (the dashboard shows a new one).
    check: Option<(Vec<vision::CheckStep>, Option<String>)>,
    check_done: u64,
    pub click_through: bool,
    pub pill_adding: bool,
    pub pill_add_idea: bool,
    pub pill_add_text: String,
    pub pill_return_hwnd: isize,
    dash: dashboard::Dash,
    phone: PhoneLink,
    /// Latest camera frame and its overlay, for the main window's preview.
    preview: PreviewSlot,
    first_tick: bool,
    preview_cam: Option<String>,
    seed: u64,
    /// Idle fold of the timer bar into the status ball.
    pub fold: crate::fold::Fold,
    /// The current alert's card grows out of the ball at this screen point (it was folded).
    pub alert_from: Option<egui::Pos2>,
    /// `opened` of the last alert the pill reacted to.
    pub alert_seen: Option<Instant>,
    /// Last failure writing the Windows startup entry, for the dashboard.
    startup_error: Option<String>,
    /// `lockin --demo`: the scripted showcase in progress.
    pub demo: Option<demo::Demo>,
    /// The timer bar's window (0 until its first frame).
    pub root_hwnd: isize,
    /// Screen-edge glow on a timer start or phase change (see `crate::glow`).
    pub pulse: crate::glow::Pulse,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, s: Settings) -> App {
        crate::theme::install(&cc.egui_ctx);
        let ctx = cc.egui_ctx.clone();
        let wake = move || ctx.request_repaint();

        let (vtx, vrx) = channel();
        let (vmsg_tx, vmsg_rx) = channel();
        let preview: PreviewSlot = Arc::new(Mutex::new(None));
        vision::spawn(vrx, vmsg_tx, Box::new(wake.clone()), preview.clone());
        let _ = vtx.send(vision::Cmd::SetPreviewMesh(s.preview_mesh));
        let _ = vtx.send(vision::Cmd::SetDownIsBook(s.down_is_book));
        let (stx, srx) = channel();
        let (smsg_tx, smsg_rx) = channel();
        screen::spawn(srx, smsg_tx, Box::new(wake.clone()));
        let (atx, arx) = channel();
        audio::spawn(arx);
        let (ktx, krx) = channel();
        hotkeys::spawn(ktx.clone(), Box::new(wake.clone()), &s.keybinds);
        crate::tray::spawn(ktx, Box::new(wake));
        // Re-point the startup entry at this exe, so sign-in starts the build that ran last.
        let startup_error = if s.launch_at_startup { crate::autostart::apply(true).err() } else { None };
        let (ptx, prx) = channel();

        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(7);
        let click_through = s.overlay_click_through;
        let s_ball_offset = s.ball_offset;
        let mut app = App {
            pomo: Pomodoro::new(&s),
            saved_s: s.clone(),
            s,
            dirty_at: None,
            save_failures: Vec::new(),
            stats: Stats::load(),
            away: Default::default(),
            tasks: TaskStore::load(),
            policy: Policy::default(),
            vision: vtx,
            vision_rx: vmsg_rx,
            screen: stx,
            screen_rx: smsg_rx,
            audio: atx,
            keys: krx,
            t0: Instant::now(),
            last_tick: Instant::now(),
            last_stats_save: Instant::now(),
            earned_seen: 0.0,
            block_clean: true,
            anchor: None,
            cam_running: None,
            screen_running: false,
            policy_live: false,
            cam: CamView { cameras: list_cameras(), ..Default::default() },
            fg: None,
            alert: None,
            user_meme: None,
            calc: {
                let mut c = Calc::default();
                c.open();
                c
            },
            calc_open: false,
            calc_min: false,
            calc_spawn: None,
            cal: CalState::default(),
            cal_done: 0,
            cal_result: None,
            check: None,
            check_done: 0,
            click_through,
            pill_adding: false,
            pill_add_idea: false,
            pill_add_text: String::new(),
            pill_return_hwnd: 0,
            dash: Default::default(),
            phone: PhoneLink {
                server: None,
                shared: Arc::new(crate::phone::Shared::default()),
                tx: ptx,
                rx: prx,
                error: None,
                ips: Vec::new(),
                ips_at: None,
                qr: None,
                wake: cc.egui_ctx.clone(),
            },
            preview,
            first_tick: true,
            preview_cam: None,
            seed,
            fold: {
                let mut f = crate::fold::Fold::default();
                // The ball's last place within the bar, if it still lies inside it (saved
                // relative to the bar's original window, without the glow margin).
                if let Some([x, y]) = s_ball_offset {
                    let m = crate::ui::GLOW_MARGIN;
                    let (x, y) = (x + m, y + m);
                    if (0.0..=crate::ui::PILL.x).contains(&x) && (0.0..=crate::ui::PILL.y).contains(&y) {
                        f.ball = egui::vec2(x, y);
                    }
                }
                f
            },
            alert_from: None,
            alert_seen: None,
            startup_error,
            demo: None,
            root_hwnd: 0,
            pulse: crate::glow::Pulse::default(),
        };
        // Settings changed here (an older choice carried over to its link, old calibrations
        // claimed) save as usual.
        app.s.adopt_cameras(&app.cam.cameras);
        app.send_calibrations();
        app.sync_phone_link();
        // One card for every file that could only be read in part: a second card would replace the first.
        let notes: Vec<String> = app.tasks.load_note.take().into_iter().chain(crate::config::take_load_note()).collect();
        if !notes.is_empty() {
            app.info(copy::Line { title: "Some saved data couldn't be read".into(), body: notes.join("\n\n") }, 30.0);
        }
        app
    }

    pub fn now(&self) -> f64 {
        self.t0.elapsed().as_secs_f64()
    }

    fn rand(&mut self) -> u64 {
        // xorshift: only used to vary memes.
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        self.seed
    }

    pub fn alarm_active(&self) -> bool {
        self.alert.as_ref().is_some_and(|a| a.level == Level::Alarm)
    }

    /// A calibration, check or re-centring tour is starting, running or flying home.
    pub fn calibrating(&self) -> bool {
        self.cal.tour.is_some() || self.cal.ball_pending || self.cal.ball.is_some()
    }

    // ---------------------------------------------------------------- user intents

    fn finish_absence(&mut self, end:f64, reason:&str) {
        if self.away.active() {
            let secs=self.away.elapsed(end);
            if let Some(ev)=self.stats.days.iter_mut().rev().find_map(|d| d.away_events.last_mut()).filter(|e| e.end_unix.is_none()) {
                ev.seconds=secs;
                ev.end_unix=Some(ev.start_unix.saturating_add(secs));
                ev.closed_by=reason.into();
            }
            self.saved("stats.json", self.stats.save());
        }
        self.away.reset();
    }

    fn presence_observation(&mut self, now:f64, obs:&crate::policy::CamObs) {
        if obs.face.is_some() || obs.person == Some(true) {
            self.finish_absence(now,"person detected");
            return;
        }
        let before=self.away.active();
        self.away.sample(now,false,obs.person);
        if self.away.active() && !before {
            self.stats.today().away_events.push(crate::config::AwayEvent {
                start_unix:crate::tasks::now_secs(), closed_by:"end not recorded".into(), ..Default::default()
            });
            self.stats.today().distractions+=1;
            self.tasks.add_distraction(); self.tasks.save();
            self.block_clean=false;
            self.saved("stats.json",self.stats.save());
        }
    }

    pub fn toggle_timer(&mut self) {
        self.finish_absence(self.now(),"manual timer change");
        if self.pomo.running && self.alarm_active() {
            self.clear_alarm(false);
        }
        self.pomo.toggle();
    }

    pub fn skip_phase(&mut self) {
        self.finish_absence(self.now(),"session ended");
        self.clear_alarm(false);
        self.pomo.skip(&self.s);
        self.block_clean = true;
    }

    pub fn reset_timer(&mut self) {
        self.finish_absence(self.now(),"session ended");
        self.clear_alarm(false);
        self.pomo.reset(&self.s);
        self.block_clean = true;
    }

    /// Ctrl+Alt+B / pill button: start a BRB pause, or end one / acknowledge an alarm.
    pub fn brb_or_back(&mut self) {
        if self.pomo.brb.is_some() || self.alarm_active() {
            self.im_back();
        } else if self.pomo.brb_start(&self.s) {
            self.alert = None;
        }
    }

    pub fn im_back(&mut self) {
        let was_brb = self.pomo.brb.is_some();
        self.pomo.back();
        if self.alarm_active() {
            self.clear_alarm(true);
        } else if was_brb {
            self.alert = None;
        }
    }

    fn clear_alarm(&mut self, greet: bool) {
        let now = self.now();
        self.policy.dismiss(now);
        let _ = self.audio.send(audio::Cmd::Stop);
        self.pomo.distracted_hold = false;
        self.user_meme = None;
        self.alert = None;
        if greet {
            self.info(copy::welcome_back(self.s.brainrot), 2.5);
        }
    }

    pub fn answer_ask(&mut self, study: bool) {
        let Some(alert) = self.alert.take() else { return };
        let Some(domain) = alert.ask_domain else { return };
        self.policy.answer_ask(&domain, study);
        if study && alert.remember && !self.s.allowed_sites.contains(&domain) {
            self.s.allowed_sites.push(domain.clone());
            self.s.ask_sites.retain(|d| d != &domain);
        }
        if !study && alert.remember && !self.s.blocked_sites.contains(&domain) {
            self.s.blocked_sites.push(domain.clone());
            self.s.ask_sites.retain(|d| d != &domain);
        }
    }

    pub fn answer_task_question(&mut self, done: bool) {
        let Some(alert) = self.alert.take() else { return };
        let Some(id) = alert.task_question else {
            self.alert = Some(alert);
            return;
        };
        if done {
            self.tasks.complete_task(id, &crate::config::today_string(), tasks::now_secs());
        }
        self.tasks.save();
    }

    pub fn complete_task_now(&mut self, id: u64) {
        if self.tasks.complete_task(id, &crate::config::today_string(), tasks::now_secs()) {
            if self.alert.as_ref().is_some_and(|a| a.task_question == Some(id)) {
                self.alert = None;
            }
            self.tasks.save();
        }
    }

    /// Run a ball script (see `TourKind`): the pill folds into the ball first, and sampling
    /// starts once the ball reaches its first spot and the camera and models are ready. `false`
    /// while another one is running (nothing is started).
    pub fn start_tour(&mut self, kind: TourKind) -> bool {
        self.cal.begin(kind)
    }

    /// A calibration tour's positions replace the camera in use's: sitting up, and leaning back
    /// when it was captured. Nothing is saved (or replaced) when the selected camera isn't in the
    /// device list any more: its ID is what the positions are kept under.
    fn save_tour(&mut self, t: vision::Toured) -> Result<CalSaved, String> {
        let score = t.upright.score.clone();
        let Some(camera) = self.camera_in_use() else {
            return Err("The selected camera is no longer listed; nothing was saved. Pick it in Settings, then calibrate again.".into());
        };
        self.s.replace_calibrations(&camera, std::iter::once(t.upright).chain(t.lean));
        self.send_calibrations();
        Ok((crate::config::position_names(&self.s.camera_calibrations(Some(&camera))), t.note, score))
    }

    fn end_tour(&mut self) {
        self.cal.end();
    }

    /// A tour that ended without a result: why, where its result would have shown.
    fn tour_failed(&mut self, kind: TourKind, why: String) {
        match kind {
            TourKind::Check => {
                self.check = Some((Vec::new(), Some(why)));
                self.check_done += 1;
            }
            TourKind::Calibrate => {
                self.cal_result = Some(Err(why));
                self.cal_done += 1;
            }
            TourKind::Anchor => self.anchor = Some(Err(why)),
        }
    }

    /// ID of the chosen camera while it is connected (the one `Camera::open(camera_id)` opens),
    /// else `None`, so no other camera's positions are used or replaced.
    fn camera_in_use(&self) -> Option<String> {
        self.s.connected_camera_id(&self.cam.cameras).map(str::to_owned)
    }

    /// The vision worker judges against the camera in use's positions only.
    fn send_calibrations(&self) {
        let _ = self.vision.send(vision::Cmd::SetCalibration(self.s.camera_calibrations(self.camera_in_use().as_deref())));
    }

    /// Start, stop or move the phone link to match the settings; its key is made on first use.
    fn sync_phone_link(&mut self) {
        if self.s.phone_link && self.s.phone_link_key.is_empty() {
            self.s.phone_link_key = crate::phone::new_key();
        }
        if let Ok(mut key) = self.phone.shared.key.lock() {
            key.clone_from(&self.s.phone_link_key);
        }
        let want = self.s.phone_link.then_some(self.s.phone_link_port);
        if self.phone.server.as_ref().map(|s| s.port) == want {
            return;
        }
        self.phone.server = None;
        self.phone.error = None;
        if let Some(port) = want {
            let ctx = self.phone.wake.clone();
            match crate::phone::Server::start(port, self.phone.shared.clone(), self.phone.tx.clone(), Arc::new(move || ctx.request_repaint())) {
                Ok(server) => self.phone.server = Some(server),
                Err(e) => self.phone.error = Some(e),
            }
        }
    }

    /// Called by the pill each frame while the screen-calibration ball runs; false once it has
    /// handed the window back.
    pub fn ball_frame(&mut self, ui: &mut egui::Ui) -> bool {
        let ctx = ui.ctx().clone();
        if std::mem::take(&mut self.cal.ball_pending) && self.cal.tour.is_some() {
            let info = ctx.input(|i| i.viewport().clone());
            let home = info.outer_rect.map(|r| r.min).or(self.s.overlay_pos.map(|[x, y]| egui::pos2(x, y))).unwrap_or(egui::Pos2::ZERO);
            // The whole monitor the bar is on, in points from its real origin (it may sit left of
            // or above the primary one).
            let ppp = ctx.pixels_per_point();
            let monitor = crate::bounds::window_rect(self.root_hwnd)
                .map(|w| crate::bounds::monitor_of(w).1)
                .map(|m| egui::Rect::from_min_max(egui::pos2(m.l as f32 / ppp, m.t as f32 / ppp), egui::pos2(m.r as f32 / ppp, m.b as f32 / ppp)))
                .unwrap_or_else(|| egui::Rect::from_min_size(egui::Pos2::ZERO, info.monitor_size.unwrap_or(egui::vec2(1920.0, 1080.0))));
            let script = self.cal.tour.map_or(crate::ball::TOUR, TourKind::script);
            // The fold carries on from wherever the timer bar is (open, folding, or the ball,
            // possibly off-centre near an edge), in its own colours.
            let (fill, edge) = crate::theme::pill_colors(self.s.pill_theme);
            let glow = self.s.glow_effects.then(|| self.status().0);
            let ball = crate::ball::Ball::new(script, home, monitor, self.fold.ball, self.fold.progress(), fill, edge, glow);
            self.fold.reset();
            self.fold.release_shape(self.root_hwnd);
            self.cal.ball = Some(ball);
            ctx.send_viewport_cmd(egui::ViewportCommand::MousePassthrough(true));
            self.dash.set_hidden(true);
            let _ = self.audio.send(audio::Cmd::Note { freq: 0.0, volume: 0.0 });
        }
        let Some(ball) = self.cal.ball.as_mut() else { return false };
        let hwnd = self.root_hwnd;
        let clock = ball.clock();
        for step in ball.frame(ui, crate::ui::PILL, hwnd) {
            match step {
                crate::ball::Step::StartSampling => {
                    if let Some(kind) = self.cal.tour {
                        let _ = self.vision.send(vision::Cmd::Tour { tour: self.cal.id, camera: self.s.camera_id.clone(), kind, clock: clock.clone() });
                    }
                }
                crate::ball::Step::Abandoned(why) => {
                    // The ball is already on its way home; whatever the worker sends about this
                    // tour from now on is dropped (`CalState::is_current`).
                    if let Some(kind) = self.cal.tour {
                        self.tour_failed(kind, why.to_string());
                    }
                    self.end_tour();
                }
                crate::ball::Step::Note(freq) => {
                    let _ = self.audio.send(audio::Cmd::Note { freq, volume: self.s.volume });
                }
                crate::ball::Step::Finished => {
                    self.cal.ball = None;
                    ctx.send_viewport_cmd(egui::ViewportCommand::MousePassthrough(self.click_through));
                    self.dash.set_hidden(false);
                    return false;
                }
            }
        }
        true
    }

    /// The foreground is a blocked site while monitoring runs (the ball turns red).
    pub fn on_blocked_site(&self) -> bool {
        self.policy_live && self.s.screen_enabled && self.policy.on_blocked_site()
    }

    /// The current phase has been running rather than freshly set up.
    pub fn pomo_started(&self) -> bool {
        self.pomo.started
    }

    /// Pill button / Ctrl+Alt+K. Persists like the settings switch; screen checks keep running.
    pub fn toggle_camera(&mut self) {
        self.s.camera_enabled = !self.s.camera_enabled;
    }

    fn set_click_through(&mut self, on: bool, ctx: &egui::Context) {
        self.click_through = on;
        self.s.overlay_click_through = on;
        // While the calibration ball tours the window stays click-through; the setting applies
        // when the pill is back. Folded, the window's hit shape is only the ball (see `fold`).
        let keep = self.cal.ball.is_some();
        ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::MousePassthrough(on || keep));
    }

    /// Apply what follows from settings the main window changed (`old` is how they were).
    fn settings_changed(&mut self, old: &Reacts, ctx: &egui::Context) {
        let new = Reacts::of(&self.s);
        if new.preview_mesh != old.preview_mesh {
            let _ = self.vision.send(vision::Cmd::SetPreviewMesh(self.s.preview_mesh));
        }
        if new.down_is_book != old.down_is_book {
            let _ = self.vision.send(vision::Cmd::SetDownIsBook(self.s.down_is_book));
        }
        if new.durations != old.durations {
            self.pomo.apply_durations(&self.s);
        }
        if self.s.overlay_click_through != self.click_through {
            self.set_click_through(self.s.overlay_click_through, ctx);
        }
        if new.camera_id != old.camera_id {
            self.cam.error = None;
            self.send_calibrations();
        }
        if new.keybinds != old.keybinds {
            hotkeys::set(&self.s.keybinds);
        }
        if new.launch_at_startup != old.launch_at_startup {
            self.startup_error = crate::autostart::apply(self.s.launch_at_startup).err();
        }
        if new.phone != old.phone {
            self.sync_phone_link();
        }
    }

    // ---------------------------------------------------------------- alerts

    fn info(&mut self, line: copy::Line, secs: f32) {
        self.alert = Some(Alert {
            level: Level::Info,
            kind: None,
            ask_domain: None,
            task_question: None,
            line,
            opened: Instant::now(),
            auto_close: Some(secs),
            cat: None,
            added_secs: 0,
            remember: false,
        });
    }

    /// Record how a settings/stats write went, so a failure reaches the user instead of vanishing.
    fn saved(&mut self, file: &'static str, result: std::io::Result<()>) {
        let error = match result {
            Ok(()) => return self.save_failures.retain(|f| f.file != file),
            Err(e) => e.to_string(),
        };
        if !self.save_failures.iter().any(|f| f.file == file && f.error == error) {
            self.save_failures.retain(|f| f.file != file);
            self.save_failures.push(SaveFailure { file, error, shown: false });
        }
    }

    /// Settings "Preview alert": show a warning card with the current meme choice.
    pub fn preview_alert(&mut self, ctx: &egui::Context) {
        let kind = Kind::Site("x.com".into());
        let cat = self.pick_cat(&kind, ctx);
        self.alert = Some(Alert {
            level: Level::Warn,
            line: copy::warn(&kind, self.s.brainrot),
            kind: Some(kind),
            ask_domain: None,
            task_question: None,
            opened: Instant::now(),
            auto_close: Some(10.0),
            cat,
            added_secs: 0,
            remember: false,
        });
    }

    fn pick_cat(&mut self, kind: &Kind, ctx: &egui::Context) -> Option<CatStyle> {
        self.user_meme = None;
        let r = self.rand();
        match &self.s.meme {
            Meme::Off => None,
            Meme::Builtin(name) => Some(CatStyle::from_name(name)),
            Meme::Random => Some(CatStyle::for_kind(kind, r)),
            Meme::UserFolder => {
                let dir = self.media_dir();
                let files = memes::media_files(&dir, &["gif", "png", "jpg", "jpeg"]);
                if !files.is_empty() {
                    self.user_meme = UserMeme::load(ctx, &files[(r % files.len() as u64) as usize]);
                }
                // Folder empty or file broken: fall back to a painted cat.
                self.user_meme.is_none().then(|| CatStyle::for_kind(kind, r))
            }
        }
    }

    pub fn media_dir(&self) -> std::path::PathBuf {
        self.s.media_dir.clone().unwrap_or_else(|| crate::config::data_dir().join("memes"))
    }

    fn raise_alarm(&mut self, kind: Kind, ctx: &egui::Context) {
        let penalize = kind != Kind::BrbOverdue || self.s.penalty_brb_overdue;
        let mut added = 0;
        if penalize {
            added = self.pomo.penalize(&self.s);
            if self.pomo.phase == Phase::Focus {
                self.tasks.add_distraction();
                self.tasks.save();
            }
            let day = self.stats.today();
            day.distractions += 1;
            if self.s.penalty_score {
                day.score_lost += self.s.penalty_score_points;
            }
            if self.s.penalty_reset_streak {
                self.stats.clean_streak = 0;
            }
            self.block_clean = false;
        }
        if self.s.penalty_pause_timer && kind != Kind::BrbOverdue {
            self.pomo.distracted_hold = true;
        }
        let _ = self.audio.send(audio::Cmd::Alarm { sound: self.s.sound.clone(), volume: self.s.volume, looping: self.s.alarm_loop });
        let cat = self.pick_cat(&kind, ctx);
        self.alert = Some(Alert {
            level: Level::Alarm,
            line: copy::alarm(&kind, self.s.brainrot),
            kind: Some(kind),
            ask_domain: None,
            task_question: None,
            opened: Instant::now(),
            auto_close: None,
            cat,
            added_secs: added,
            remember: false,
        });
    }

    fn on_action(&mut self, a: Action, ctx: &egui::Context) {
        match a {
            Action::Warn(kind) => {
                self.stats.today().warnings += 1;
                if !self.alarm_active() {
                    let cat = self.pick_cat(&kind, ctx);
                    self.alert = Some(Alert {
                        level: Level::Warn,
                        line: copy::warn(&kind, self.s.brainrot),
                        kind: Some(kind),
                        ask_domain: None,
                        task_question: None,
                        opened: Instant::now(),
                        auto_close: Some(8.0),
                        cat,
                        added_secs: 0,
                        remember: false,
                    });
                    if self.s.warn_sound {
                        let _ = self.audio.send(audio::Cmd::Warn { volume: self.s.volume });
                    }
                }
            }
            // Absence is timed independently; do not count a second event or add a penalty.
            Action::Alarm(Kind::Absent) => {},
            Action::Alarm(kind) => self.raise_alarm(kind, ctx),
            Action::Ask(domain) => {
                if !self.alarm_active() {
                    self.alert = Some(Alert {
                        level: Level::Ask,
                        line: copy::ask(&domain, self.s.brainrot),
                        kind: None,
                        ask_domain: Some(domain),
                        task_question: None,
                        opened: Instant::now(),
                        auto_close: None,
                        cat: None,
                        added_secs: 0,
                        remember: false,
                    });
                    if self.s.warn_sound {
                        let _ = self.audio.send(audio::Cmd::Warn { volume: self.s.volume });
                    }
                }
            }
            Action::PostureHint => {
                if self.alert.is_none() {
                    self.info(copy::posture(self.s.brainrot), 6.0);
                }
            }
            Action::Recovered => {
                if self.alarm_active() {
                    self.clear_alarm(true);
                }
            }
            Action::CameraFast(f) => {
                let _ = self.vision.send(vision::Cmd::Fast(f));
            }
            Action::RunL2 => {
                let _ = self.vision.send(vision::Cmd::RunL2);
            }
        }
    }

    // ---------------------------------------------------------------- per-frame logic

    pub fn tick(&mut self, ctx: &egui::Context) {
        let now = self.now();
        self.demo_tick(ctx);
        if std::mem::take(&mut self.first_tick) && !self.s.tour_done {
            // First run: open the main window, which starts the guided tour.
            self.open_dashboard();
        }

        while let Ok(k) = self.keys.try_recv() {
            match k {
                Hotkey::Calculator => {
                    self.calc_open = !self.calc_open;
                    if self.calc_open {
                        self.calc.open();
                        self.calc_min = false;
                    }
                }
                Hotkey::StartPause => self.toggle_timer(),
                Hotkey::Brb => self.brb_or_back(),
                Hotkey::Settings => {
                    // Also brings the timer bar back if anything hid it.
                    ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Minimized(false));
                    self.open_dashboard();
                }
                Hotkey::ClickThrough => self.set_click_through(!self.click_through, ctx),
                Hotkey::Camera => self.toggle_camera(),
                Hotkey::Autostart => {
                    // Flip what Windows will actually do, so the tray checkmark and the toggle agree.
                    self.s.launch_at_startup = !crate::autostart::enabled();
                    self.startup_error = crate::autostart::apply(self.s.launch_at_startup).err();
                    self.saved("settings.json", self.s.save());
                }
                Hotkey::Restart => {
                    self.shutdown();
                    // The new instance waits for this one to exit and release the single-instance mutex.
                    if let Ok(exe) = std::env::current_exe() {
                        let _ = std::process::Command::new(exe).args(std::env::args_os().skip(1)).env(crate::RESTART_ENV, "1").spawn();
                    }
                    std::process::exit(0);
                }
                Hotkey::Quit => {
                    self.shutdown();
                    std::process::exit(0);
                }
            }
        }

        let previous_hold = self.away.active();
        let track = self.pomo.focusing() && self.s.camera_enabled && !self.calibrating() && self.demo.is_none();
        if !track { self.finish_absence(now,"tracking stopped"); }
        else if self.away.stale(now) {
            let cutoff=self.away.last_verified(now);
            if self.away.active() { self.pomo.running=false; }
            self.finish_absence(cutoff,"signal lost; timer left paused");
        }
        let held_last=previous_hold;
        let mut actions = Vec::new();
        while let Ok(m) = self.vision_rx.try_recv() {
            // A late result of a tour already given up (stopped, timed out) is dropped.
            let finished = self.cal.finish(&m);
            match m {
                vision::Msg::Obs { obs, face, eyes, gaze, l1_ms, l2 } => {
                    self.cam.face = face;
                    self.cam.eyes = eyes;
                    self.cam.l1_ms = l1_ms;
                    if l2.is_some() {
                        self.cam.l2 = l2;
                    }
                    self.cam.gaze = gaze.map(|g| g.0);
                    self.cam.confidence = gaze.map_or(0.0, |g| g.1);
                    if self.policy_live && self.s.camera_enabled {
                        if track { self.presence_observation(now, &obs); }
                        actions.extend(self.policy.on_camera(obs, now, &self.s));
                        self.cam.gaze = self.policy.gaze;
                    }
                    // BRB auto-resume: back at the desk, looking at work.
                    if let Some(left) = self.pomo.brb {
                        let away = self.s.brb_secs as f64 - left;
                        if self.s.brb_auto_resume && away >= 5.0 && matches!(self.cam.gaze, Some(Gaze::Screen | Gaze::Book)) {
                            self.im_back();
                        }
                    }
                }
                vision::Msg::Calibrated(_, result) => {
                    if !finished {
                        continue;
                    }
                    self.cal_done += 1;
                    self.cal_result = Some(result.and_then(|t| self.save_tour(*t)));
                }
                vision::Msg::Checked { steps, error, .. } => {
                    if !finished {
                        continue;
                    }
                    self.check = Some((steps, error));
                    self.check_done += 1;
                }
                vision::Msg::Anchored(_, result) => {
                    if !finished {
                        continue;
                    }
                    if result.as_ref().is_ok_and(|a| a.recalibrate) {
                        self.info(
                            copy::Line {
                                title: "Tracking drifted".into(),
                                body: "Your eyes read far from the centre ball, more than a nudge can fix. Calibrate again when you have a minute.".into(),
                            },
                            10.0,
                        );
                    }
                    self.anchor = Some(result);
                }
                // The worker's tour clock starts now: the ball's cues start with it.
                vision::Msg::TourStarted(tour) => {
                    if self.cal.tour.is_some_and(|kind| self.cal.is_current(tour, kind)) {
                        if let Some(b) = self.cal.ball.as_mut() {
                            b.sampling_started();
                        }
                    }
                }
                // Preview or monitoring status: a failure stays shown until the worker reports a
                // capture that succeeded after it. A tour's own failure comes as its result, with
                // its number (`CalState::finish`), so this never ends a tour.
                vision::Msg::Error(e) => {
                    let cutoff=self.away.last_verified(now);
                    if self.away.active() { self.pomo.running=false; }
                    self.finish_absence(cutoff,"camera error");
                    self.cam.error = Some(e);
                }
                vision::Msg::Recovered => {
                    self.cam.error = None;
                }
            }
        }
        while let Ok(fg) = self.screen_rx.try_recv() {
            if self.policy_live && self.s.screen_enabled {
                actions.extend(self.policy.on_screen(fg.as_ref(), now, &self.s));
            }
            self.fg = fg;
        }
        // The phone link: a distracting app opened on the phone counts during focus.
        while let Ok(crate::phone::Event::Opened(app)) = self.phone.rx.try_recv() {
            if self.policy_live {
                actions.extend(self.policy.on_phone_app(&app, now, &self.s));
            }
        }
        if self.phone.server.is_some() {
            if let Ok(mut status) = self.phone.shared.status.lock() {
                *status = crate::phone::Status {
                    focus: self.pomo.focusing(),
                    phase: match self.pomo.phase {
                        Phase::Focus => "focus",
                        Phase::ShortBreak => "short_break",
                        Phase::LongBreak => "long_break",
                    },
                    remaining_secs: self.pomo.remaining,
                    running: self.pomo.running,
                };
            }
        }
        // The demo shows its own scripted alerts, whatever the camera and screen make of the room.
        if self.demo.is_none() {
            for a in actions {
                self.on_action(a, ctx);
            }
        }

        // Pomodoro.
        let dt = self.last_tick.elapsed().as_secs_f64().min(5.0);
        self.last_tick = Instant::now();
        for ev in self.pomo.tick(if held_last { 0.0 } else { dt }, &self.s) {
            match ev {
                Event::PhaseEnded(Phase::Focus) => {
                    let day = self.stats.today();
                    day.blocks += 1;
                    if self.block_clean {
                        self.stats.clean_streak += 1;
                        self.stats.best_clean_streak = self.stats.best_clean_streak.max(self.stats.clean_streak);
                    }
                    self.block_clean = true;
                    self.saved("stats.json", self.stats.save());
                    if self.alarm_active() {
                        self.clear_alarm(false);
                    }
                    let task = self.tasks.focus_completed(&crate::config::today_string());
                    self.tasks.save();
                    if let Some((id, title)) = task {
                        self.alert = Some(Alert {
                            level: Level::Ask,
                            kind: None,
                            ask_domain: None,
                            task_question: Some(id),
                            line: copy::Line { title: format!("Done with {title}?"), body: "Mark it done, or carry it into the next focus block.".into() },
                            opened: Instant::now(),
                            auto_close: None,
                            cat: None,
                            added_secs: 0,
                            remember: false,
                        });
                    } else {
                        self.info(copy::phase_done(true, self.s.brainrot), 8.0);
                    }
                    let _ = self.audio.send(audio::Cmd::Warn { volume: self.s.volume });
                }
                Event::PhaseEnded(_) => {
                    self.block_clean = true;
                    self.info(copy::phase_done(false, self.s.brainrot), 8.0);
                    let _ = self.audio.send(audio::Cmd::Warn { volume: self.s.volume });
                }
                Event::BrbOverdue => self.raise_alarm(Kind::BrbOverdue, ctx),
            }
        }
        let blocked = !self.s.glow_effects || self.calibrating();
        self.pulse.observe(Instant::now(), self.pomo.running, self.pomo.phase, blocked, crate::glow::system_animations);
        let earned = self.pomo.earned_secs - self.earned_seen;
        if earned >= 1.0 {
            let seconds = earned as u64;
            self.stats.today().focus_secs += seconds;
            self.tasks.add_earned_secs(&crate::config::today_string(), seconds);
            self.earned_seen += earned.floor();
        }

        self.sync_layers(now);

        if let Some(a) = &self.alert {
            if a.auto_close.is_some_and(|s| a.opened.elapsed().as_secs_f32() >= s) {
                self.alert = None;
                self.user_meme = None;
            }
        }
        // A failed save waits for a free moment: replacing an alarm or question with it would lose that.
        if self.alert.is_none() {
            if let Some(f) = self.save_failures.iter_mut().find(|f| !f.shown) {
                f.shown = true;
                let line = copy::Line { title: format!("Couldn't save {}", f.file), body: f.error.clone() };
                self.info(line, 30.0);
            }
        }

        // Persist settings (debounced; drags change positions every frame). A failed write is
        // tried again on the next change and at quit.
        if self.s != self.saved_s {
            let at = *self.dirty_at.get_or_insert_with(Instant::now);
            if at.elapsed().as_secs_f32() > 1.5 {
                self.saved("settings.json", self.s.save());
                self.saved_s = self.s.clone();
                self.dirty_at = None;
            }
        }
        if self.last_stats_save.elapsed().as_secs() >= 60 {
            self.saved("stats.json", self.stats.save());
            self.tasks.save();
            self.last_stats_save = Instant::now();
        }

        // Dashboard: live camera preview while it is on screen and the camera is on, and a state
        // snapshot a few times a second. Hidden to the tray it needs neither. A calibration step
        // keeps the camera running even while the screen step hides the window: closing it there
        // and reopening it for sampling fed the step dark warm-up frames.
        let dash_open = self.dash.is_visible();
        let want_preview = (dash_open && self.s.camera_enabled) || self.cal.tour.is_some();
        if want_preview.then_some(&self.s.camera_id) != self.preview_cam.as_ref() {
            let camera = want_preview.then(|| self.s.camera_id.clone());
            let _ = self.vision.send(vision::Cmd::Preview(camera.clone()));
            self.preview_cam = camera;
        }

        // Repaint cadence: animation only while an alert card is up, else often enough for the clocks.
        if self.alert.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(40));
        } else if dash_open {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        } else if self.pomo.running || self.dirty_at.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
        }
    }

    /// Start/stop the camera and screen layers to match what is needed right now.
    fn sync_layers(&mut self, now: f64) {
        let focusing = self.pomo.focusing();
        if focusing != self.policy_live {
            self.policy_live = focusing;
            if focusing {
                self.policy.restart(now);
            }
        }
        let want_cam = self.s.camera_enabled && (focusing || (self.pomo.brb.is_some() && self.s.brb_auto_resume));
        let interval = match self.s.camera_mode {
            CameraMode::Always => 0.5,
            CameraMode::Interval => self.s.check_interval_secs.max(1) as f64,
        };
        let want = want_cam.then_some((self.s.camera_id.as_str(), interval));
        if want != self.cam_running.as_ref().map(|(camera, i)| (camera.as_str(), *i)) {
            let want = want.map(|(camera, i)| (camera.to_owned(), i));
            let _ = self.vision.send(match want.clone() {
                Some((camera, interval)) => vision::Cmd::Start { camera, interval },
                None => vision::Cmd::Stop,
            });
            if want.is_none() {
                self.cam.gaze = None;
                self.cam.face = None;
                self.cam.eyes = None;
                self.cam.confidence = 0.0;
            }
            self.cam_running = want;
        }
        let want_screen = self.s.screen_enabled && focusing;
        if want_screen != self.screen_running {
            let _ = self.screen.send(screen::Cmd::Enable(want_screen));
            self.screen_running = want_screen;
        }
    }

    pub fn shutdown(&mut self) {
        self.finish_absence(self.now(),"session ended");
        self.pulse.cancel();
        let _ = self.vision.send(vision::Cmd::Quit);
        crate::tray::remove();
        // LockIn is closing: no window is left to report a failed write in.
        let _ = self.s.save();
        let _ = self.stats.save();
        self.tasks.save();
    }
}

fn list_cameras() -> Vec<crate::camera::DeviceInfo> {
    let _ = crate::camera::startup();
    crate::camera::list()
}

/// The settings the app acts on when the main window changes them (`App::settings_changed`).
/// Taken each main-window frame instead of a copy of all the settings, calibration samples
/// included; all of it is plain values. The phone link's key is synced where it is renewed.
#[derive(Clone, PartialEq)]
struct Reacts {
    preview_mesh: bool,
    down_is_book: bool,
    durations: [u32; 3],
    click_through: bool,
    camera_id: String,
    keybinds: crate::hotkeys::Keybinds,
    launch_at_startup: bool,
    phone: (bool, u16),
}

impl Reacts {
    fn of(s: &Settings) -> Reacts {
        Reacts {
            preview_mesh: s.preview_mesh,
            down_is_book: s.down_is_book,
            durations: [s.focus_min, s.short_break_min, s.long_break_min],
            click_through: s.overlay_click_through,
            camera_id: s.camera_id.clone(),
            keybinds: s.keybinds.clone(),
            launch_at_startup: s.launch_at_startup,
            phone: (s.phone_link, s.phone_link_port),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_given_up_tours_late_messages_never_reach_the_next_tour() {
        let mut cal = CalState::default();
        assert!(cal.begin(TourKind::Calibrate));
        let first = cal.id;
        assert!(!cal.begin(TourKind::Check), "one tour at a time");
        assert!(cal.is_current(first, TourKind::Calibrate));
        assert!(!cal.is_current(first, TourKind::Check));
        // Stopped on the startup card (or the card's limit ran out) while the worker was still
        // opening the camera: its result, or its `TourStarted`, comes in after.
        cal.end();
        assert!(!cal.is_current(first, TourKind::Calibrate), "nothing is saved from the stopped tour");
        // A new tour of the same kind is under way when the old one's messages arrive.
        assert!(cal.begin(TourKind::Calibrate));
        assert_ne!(cal.id, first);
        assert!(!cal.is_current(first, TourKind::Calibrate), "the old result doesn't end or fill the new tour");
        assert!(cal.is_current(cal.id, TourKind::Calibrate));
    }

    #[test]
    fn camera_errors_and_old_results_never_end_a_newer_tour_and_an_ended_tour_stops_its_clock() {
        use egui::{pos2, vec2, Color32, Rect, Vec2};
        let ball = || crate::ball::Ball::new(crate::ball::TOUR, pos2(0.0, 0.0), Rect::from_min_size(pos2(0.0, 0.0), vec2(1920.0, 1080.0)), Vec2::ZERO, 1.0, Color32::BLACK, Color32::WHITE, None);
        let mut cal = CalState::default();
        assert!(cal.begin(TourKind::Calibrate));
        let first = cal.id;
        cal.end();
        assert!(cal.begin(TourKind::Calibrate));
        cal.ball = Some(ball());
        let clock = cal.ball.as_ref().unwrap().clock();
        // The preview failed just before the new tour asked for the camera, and the stopped
        // tour's result came in late: the new tour runs on, its clock free to start.
        assert!(!cal.finish(&vision::Msg::Error("Camera unavailable: the selected camera is not connected".into())));
        assert!(!cal.finish(&vision::Msg::Calibrated(first, Err("Stopped".into()))));
        assert!(!cal.finish(&vision::Msg::Checked { tour: cal.id, steps: Vec::new(), error: None }), "another kind's result");
        assert!(cal.tour == Some(TourKind::Calibrate) && !clock.cancelled());
        assert!(clock.start_at(std::time::Instant::now()));
        // Its own result ends it, and its clock: the worker stops and applies nothing more.
        assert!(cal.finish(&vision::Msg::Calibrated(cal.id, Err("Face not seen".into()))));
        assert!(cal.tour.is_none() && clock.cancelled());
        assert!(!cal.finish(&vision::Msg::Calibrated(cal.id, Err("again".into()))), "ended once");
        // Ended before the worker began sampling: its clock never starts.
        cal.ball = None;
        assert!(cal.begin(TourKind::Check));
        cal.ball = Some(ball());
        let clock = cal.ball.as_ref().unwrap().clock();
        cal.end();
        assert!(clock.cancelled() && !clock.start_at(std::time::Instant::now()));
    }
}
