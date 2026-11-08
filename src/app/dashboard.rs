//! Main window, drawn with egui in its own native window like the calculator and alert cards (it
//! used to be a WebView2 page). While open it has a taskbar button with the LockIn logo; closing or
//! minimising it ends window and button (LockIn stays in the tray); tray, bar or shortcut reopen it.
//!
//! Layout: the live camera with the tracking drawn over it and the year's pomodoro heatmap on the
//! left; the session clock, today's numbers, tasks and side ideas on the right (stacked below
//! 860 px). Settings open beside the content with a vertical list of sections, so every section
//! is visible at any width (a narrow window shows the list as wrapped rows above the section).
//! Ctrl+Tab / Ctrl+Shift+Tab step through the sections, Esc closes the topmost layer.

use super::App;
use crate::hotkeys::{self, Hotkey};
use crate::theme::{self, strong};
use crate::vision::{Overlay, TourKind};
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, CornerRadius, Id, Key, Layout, Margin, Rect, RichText, Sense, Stroke, StrokeKind,
    TextureHandle, Ui, ViewportBuilder, ViewportCommand, ViewportId,
};
use settings::{held, mods_now, vk_of};
use std::collections::VecDeque;
use std::time::Instant;

mod fit;
mod layout;
mod settings;
mod stats;
mod tasks;

/// The window's title (also how `window_frame` tells it from the frameless overlays).
pub const TITLE: &str = "LockIn main window";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Section {
    Session,
    Camera,
    Sites,
    Phone,
    Penalties,
    Alerts,
    Pill,
    Keys,
}

impl Section {
    pub const ALL: [Section; 8] =
        [Section::Session, Section::Camera, Section::Sites, Section::Phone, Section::Penalties, Section::Alerts, Section::Pill, Section::Keys];

    pub fn title(self) -> &'static str {
        match self {
            Section::Session => "Session",
            Section::Camera => "Camera",
            Section::Sites => "Sites",
            Section::Phone => "Phone",
            Section::Penalties => "Penalties",
            Section::Alerts => "Alerts",
            Section::Pill => "Timer bar",
            Section::Keys => "Shortcuts",
        }
    }

    /// The ids `lockin --demo` scripts use.
    pub fn from_id(id: &str) -> Option<Section> {
        Some(match id {
            "session" => Section::Session,
            "camera" => Section::Camera,
            "sites" => Section::Sites,
            "phone" => Section::Phone,
            "penalties" => Section::Penalties,
            "alerts" => Section::Alerts,
            "pill" => Section::Pill,
            "keys" => Section::Keys,
            _ => return None,
        })
    }

    fn step(self, by: i32) -> Section {
        let i = Section::ALL.iter().position(|s| *s == self).unwrap_or(0) as i32;
        Section::ALL[(i + by).rem_euclid(Section::ALL.len() as i32) as usize]
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Modal {
    Calibrate,
    Check,
    Feedback,
}

/// A spotlight step: target, title, text and the shortcuts it shows.
type TourStep = (&'static str, &'static str, &'static str, &'static [(Hotkey, &'static str)]);

/// The first-run spotlight tour.
const TOUR: [TourStep; 5] = [
    ("stage", "This is what LockIn sees", "Your eyes and where they point are drawn live. The label shows what LockIn thinks you are doing.", &[(Hotkey::Settings, "Open this window")]),
    ("calibrate", "Teach it your desk", "Calibrate once: follow a ball across your screen, read your book, look left and right, do it again leaning back, then a quick check. About 90 seconds, and it learns your setup.", &[]),
    ("session", "Start a focus block", "Monitoring only runs while a focus block counts down. The timer bar at the top of your screen shows the same clock.", &[(Hotkey::StartPause, "Start or pause")]),
    ("brb", "Stepping away", "Getting water? Step away pauses everything without alarms. Come back in time and the timer carries on where it stopped.", &[(Hotkey::Brb, "Step away, or I'm back")]),
    ("settings", "Shortcuts that work anywhere", "Blocked sites, penalties, sounds, the timer bar and your own shortcuts live in settings. Replay this tour from the question mark.", &[(Hotkey::Calculator, "Calculator"), (Hotkey::ClickThrough, "Timer bar click-through")]),
];

/// Main-window state that lives between frames (the app's data stays in `App`).
#[derive(Default)]
pub struct Dash {
    open: bool,
    /// Hidden while the calibration ball runs (the window stays, nothing is drawn).
    hidden: bool,
    raise: bool,
    fit: fit::Fit,
    pub settings: Option<Section>,
    modal: Option<Modal>,
    /// `cal_done` / `check_done` when the tour was started from here: the result shows when it moves.
    cal_from: Option<u64>,
    check_from: Option<u64>,
    tour: Option<usize>,
    targets: Vec<(&'static str, Rect)>,
    task_title: String,
    task_estimate: u32,
    idea_title: String,
    /// The task being renamed, its text, and whether the field still has to take the focus.
    editing: Option<(u64, String, bool)>,
    list_input: [String; 3],
    fb_message: String,
    fb_contact: String,
    fb_wait: Option<u32>,
    fb_error: Option<String>,
    /// Recording a shortcut: the action and the hook's capture counter when it began.
    recording: Option<(Hotkey, u32)>,
    rec_hint: Option<&'static str>,
    saved: Option<(Hotkey, Instant)>,
    tex: Option<TextureHandle>,
    tex_seq: Option<u64>,
    frame_size: [u32; 2],
    overlay: Option<Overlay>,
    frame_at: Option<Instant>,
    check_ms: VecDeque<f32>,
    gaze: Option<[f32; 2]>,
    toast: Option<(String, Instant)>,
    /// Physical [left, top, width, height] while open (`lockin --demo` records it).
    rect: Option<[i32; 4]>,
    demo_sheet: Option<&'static str>,
    /// The main window has the keyboard focus (last frame it was drawn).
    focused: bool,
    /// The timer bar was taken off always-on-top while the main window is in use.
    bar_lowered: bool,
}

impl Dash {
    pub fn open(&mut self) {
        self.open = true;
        self.raise = true;
        if self.task_estimate == 0 {
            self.task_estimate = 1;
        }
    }

    /// On screen (not closed, not hidden for the calibration ball).
    pub fn is_visible(&self) -> bool {
        self.open && !self.hidden
    }

    pub fn set_hidden(&mut self, hidden: bool) {
        if self.hidden && !hidden {
            self.raise = true;
        }
        self.hidden = hidden;
        if hidden {
            self.focused = false;
        }
        self.check_recording(true);
    }

    pub fn rect(&self) -> Option<[i32; 4]> {
        self.rect.filter(|_| self.is_visible())
    }

    fn toast(&mut self, text: impl Into<String>) {
        self.toast = Some((text.into(), Instant::now()));
    }

    /// Stop recording a shortcut: every binding is back in force.
    fn stop_recording(&mut self) {
        if self.recording.take().is_some() {
            hotkeys::pause(false);
        }
    }

    /// Recording pauses every global shortcut and captures the middle and side buttons
    /// system-wide, so it lasts only while the user is in it: the window open, shown and in focus,
    /// on Shortcuts, with no dialog or tour over it. Otherwise (Alt+Tab, settings closed from the
    /// header, the calibration ball hiding the window) it ends and the shortcuts come back.
    fn check_recording(&mut self, focused: bool) {
        let in_it = self.open && !self.hidden && focused && self.settings == Some(Section::Keys) && self.modal.is_none() && self.tour.is_none();
        if !in_it {
            self.stop_recording();
        }
    }

    fn close(&mut self) {
        self.open = false;
        self.focused = false;
        self.stop_recording();
        self.tex = None;
        self.tex_seq = None;
        self.overlay = None;
        self.rect = None;
    }
}

fn pct(x: f32) -> String {
    format!("{}%", (x * 100.0).round().abs() as i32)
}

/// A Check tracking step reads well: it had looks and at least 70 % came out as expected.
fn check_step_ok(s: &crate::vision::CheckStep) -> bool {
    s.looks > 0 && s.right as f32 / s.looks as f32 >= 0.7
}

/// Open a web address in the default browser.
pub fn open_url(url: &str) {
    use windows::core::HSTRING;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    // SAFETY: strings outlive the call; no window handle needed.
    unsafe {
        ShellExecuteW(None, &HSTRING::from("open"), &HSTRING::from(url), None, None, SW_SHOWNORMAL);
    }
}

fn heading(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).font(strong(16.0)).color(theme::TEXT));
}

fn help(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(12.5).color(theme::MUTED));
}

fn primary(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).font(strong(14.0)).color(theme::BG)).fill(theme::TEXT).min_size(vec2(0.0, 34.0))
}

fn secondary(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).size(14.0).color(theme::TEXT)).fill(theme::RAISED).min_size(vec2(0.0, 34.0))
}

/// Dialogs: padding inside, the widest they grow, the space kept clear around them in the
/// window, and the height their title and footer take outside the scrolling body.
const DIALOG_PAD: f32 = 24.0;
const DIALOG_W: f32 = 540.0;
const DIALOG_MARGIN: f32 = 24.0;
const DIALOG_CHROME: f32 = 136.0;

/// A dialog's content width in a window `window` wide.
fn dialog_width(window: f32) -> f32 {
    DIALOG_W.min(window - 2.0 * (DIALOG_MARGIN + DIALOG_PAD)).max(160.0)
}

/// The tallest a dialog's body gets before it scrolls in a window `window` tall: the title and
/// the footer stay in view whatever the body holds.
fn dialog_body_max(window: f32) -> f32 {
    (window - 2.0 * (DIALOG_MARGIN + DIALOG_PAD) - DIALOG_CHROME).max(72.0)
}

fn dialog_frame() -> egui::Frame {
    let shadow = egui::Shadow { offset: [0, 10], blur: 28, spread: 0, color: Color32::from_black_alpha(110) };
    egui::Frame::new().fill(theme::SURFACE).stroke(Stroke::new(1.0, theme::LINE)).corner_radius(CornerRadius::same(16)).inner_margin(Margin::same(DIALOG_PAD as i8)).shadow(shadow)
}

fn dialog_title(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).font(strong(20.0)).color(theme::TEXT)).wrap());
    ui.add_space(10.0);
}

/// The dialog's body: wraps to the dialog's width and scrolls only when taller than the window
/// allows (`dialog_body_max`), keeping clear of the scroll bar.
fn dialog_body<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let max = dialog_body_max(ui.ctx().content_rect().height());
    egui::ScrollArea::vertical()
        .id_salt("dialog-body")
        .max_height(max)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.set_max_width(ui.available_width() - 12.0);
            ui.spacing_mut().item_spacing.y = 8.0;
            add(ui)
        })
        .inner
}

/// The dialog's actions, right-aligned and always under the body: add the primary one first
/// (it lands rightmost), then the rest; they wrap onto another row when the window is narrow.
fn dialog_footer(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.add_space(18.0);
    // Top-aligned: centred, the row would sit in the middle of all the height left on screen.
    ui.with_layout(Layout::right_to_left(Align::Min).with_main_wrap(true), |ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        add(ui);
    });
}

/// A paragraph in a dialog body: wraps, never overflows.
fn para(ui: &mut Ui, text: &str, color: Color32) {
    ui.add(egui::Label::new(RichText::new(text).size(14.0).color(color)).wrap());
}

/// A small heading inside a dialog body, with more room above it than below.
fn dialog_heading(ui: &mut Ui, text: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(text).font(strong(14.5)).color(theme::TEXT));
}

/// A list item in a dialog body; wrapped lines hang clear of the bullet.
fn bullet(ui: &mut Ui, text: &str, size: f32, color: Color32) {
    ui.horizontal_top(|ui| {
        ui.label(RichText::new("•").size(size).color(color));
        ui.add(egui::Label::new(RichText::new(text).size(size).color(color)).wrap());
    });
}

impl App {
    pub fn open_dashboard(&mut self) {
        self.dash.open();
    }

    /// The main window, when open: one immediate viewport on the app thread.
    pub fn dashboard_window(&mut self, ctx: &egui::Context) {
        let shown = self.dash.open && !self.dash.hidden;
        // While the main window is the one in use, the timer bar stops floating over it (its
        // dialogs were covered by the ball); it is on top again as soon as the window loses
        // focus, hides for calibration or closes.
        let lower = shown && self.dash.focused;
        if lower != self.dash.bar_lowered {
            self.dash.bar_lowered = lower;
            let level = if lower { egui::WindowLevel::Normal } else { egui::WindowLevel::AlwaysOnTop };
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::WindowLevel(level));
        }
        if !shown {
            return;
        }
        let id = ViewportId::from_hash_of("dashboard");
        if std::mem::take(&mut self.dash.raise) {
            self.dash.fit.shown();
            ctx.send_viewport_cmd_to(id, ViewportCommand::Visible(true));
            ctx.send_viewport_cmd_to(id, ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd_to(id, ViewportCommand::Focus);
        }
        let fit_to = self.dash.fit.plan(TITLE);
        // Never above other apps; unowned, so it gets a taskbar button (icon inherited from the root).
        let builder = ViewportBuilder::default()
            .with_title(TITLE)
            .with_inner_size([1180.0, 720.0])
            .with_min_inner_size(self.dash.fit.min)
            .with_window_level(egui::WindowLevel::Normal)
            .with_taskbar(true)
            .with_active(true);
        ctx.show_viewport_immediate(id, builder, |ui, _| self.dashboard_ui(ui));
        // The viewport applied the builder's (lowered) minimum as its frame ended.
        if let Some((hwnd, to)) = fit_to.filter(|_| self.dash.is_visible()) {
            crate::bounds::place(hwnd, to);
        }
    }

    fn dashboard_ui(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let (close, minimized, outer) = ctx.input(|i| (i.viewport().close_requested(), i.viewport().minimized == Some(true), i.viewport().outer_rect));
        if close || minimized {
            // Into the tray: the window goes and gives its memory back.
            if close {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            }
            self.dash.close();
            return;
        }
        let ppp = ctx.pixels_per_point();
        self.dash.rect = outer.map(|r| [(r.min.x * ppp) as i32, (r.min.y * ppp) as i32, (r.width() * ppp) as i32, (r.height() * ppp) as i32]);
        if !self.s.tour_done && self.dash.tour.is_none() && self.dash.modal.is_none() {
            self.dash.tour = Some(0);
        }
        // `lockin --demo` opens and closes the settings on its timeline.
        let demo_sheet = self.demo.as_ref().and_then(|d| d.sheet);
        if demo_sheet != self.dash.demo_sheet {
            self.dash.demo_sheet = demo_sheet;
            self.dash.settings = demo_sheet.and_then(Section::from_id);
        }
        self.poll_preview(&ctx);
        self.dash.targets.clear();
        let before = super::Reacts::of(&self.s);

        // Explicit areas: the header, and under it either the home view or the settings (which
        // replace it), each bounded and clipped to the window.
        let full = ui.max_rect();
        ui.painter().rect_filled(full, CornerRadius::ZERO, theme::BG);
        let head = Rect::from_min_size(full.min, vec2(full.width(), 52.0));
        let mut h = ui.new_child(egui::UiBuilder::new().max_rect(head.shrink2(vec2(16.0, 9.0))).layout(Layout::left_to_right(Align::Center)));
        self.header(&mut h);
        ui.painter().hline(full.x_range(), head.bottom(), Stroke::new(1.0, theme::LINE));
        let body = Rect::from_min_max(pos2(full.left() + 16.0, head.bottom() + 12.0), pos2(full.right() - 16.0, full.bottom() - 12.0));
        let mut b = ui.new_child(egui::UiBuilder::new().max_rect(body).layout(Layout::top_down(Align::Min)));
        b.set_clip_rect(body.expand(2.0));
        match self.dash.settings {
            Some(sec) => self.settings_view(&mut b, sec),
            None => self.home(&mut b),
        }

        self.modals(&ctx);
        self.spotlight(&ctx);
        self.toast_ui(&ctx);
        let focused = ctx.input(|i| i.viewport().focused) != Some(false);
        self.dash.focused = focused;
        self.dash.check_recording(focused);
        self.keyboard(&ctx);
        if super::Reacts::of(&self.s) != before {
            self.settings_changed(&before, &ctx);
        }
    }

    /// Pull the newest camera frame into the preview texture.
    fn poll_preview(&mut self, ctx: &egui::Context) {
        // Only a frame not shown yet is copied out (its pixels' Arc and its overlay), under the lock.
        let shown = self.dash.tex_seq;
        let frame = match self.preview.lock().unwrap().as_ref() {
            Some(f) if Some(f.seq) == shown => return self.keep_polling(ctx),
            Some(f) => Some((f.seq, f.width, f.height, f.rgba.clone(), f.overlay.clone())),
            None => None,
        };
        match frame {
            Some((seq, w, h, rgba, overlay)) => {
                if rgba.len() == (w * h * 4) as usize && w > 0 {
                    let image = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
                    match &mut self.dash.tex {
                        Some(t) => t.set(image, egui::TextureOptions::LINEAR),
                        None => self.dash.tex = Some(ctx.load_texture("camera-preview", image, egui::TextureOptions::LINEAR)),
                    }
                }
                self.dash.tex_seq = Some(seq);
                self.dash.frame_size = [w, h];
                self.dash.check_ms.push_back(overlay.l1_ms);
                if self.dash.check_ms.len() > 36 {
                    self.dash.check_ms.pop_front();
                }
                self.dash.overlay = Some(overlay);
                self.dash.frame_at = Some(Instant::now());
            }
            None if self.dash.tex_seq.is_some() => {
                self.dash.tex = None;
                self.dash.tex_seq = None;
                self.dash.overlay = None;
            }
            _ => {}
        }
        self.keep_polling(ctx);
    }

    fn keep_polling(&self, ctx: &egui::Context) {
        if self.s.camera_enabled {
            ctx.request_repaint_after(std::time::Duration::from_millis(60));
        }
    }

    fn target(&mut self, name: &'static str, r: Rect) {
        self.dash.targets.push((name, r));
    }

    /// Window-wide keys: the shortcut recorder, Esc, Ctrl+Tab through the settings.
    fn keyboard(&mut self, ctx: &egui::Context) {
        if let Some((_, seq)) = self.dash.recording {
            // Middle and side buttons come from the mouse hook (they are swallowed meanwhile).
            let (cap_seq, cap) = hotkeys::captured();
            if cap_seq != seq {
                if let Some(b) = cap {
                    self.commit_binding(Some(b));
                    return;
                }
            }
            let events = ctx.input(|i| i.events.clone());
            for e in events {
                match e {
                    egui::Event::Key { key, pressed: true, .. } => {
                        let bare = !held(0x11) && !held(0x12) && !held(0x10) && !held(0x5B) && !held(0x5C);
                        match key {
                            Key::Escape if bare => return self.end_recording(),
                            Key::Backspace | Key::Delete if bare => return self.commit_binding(None),
                            _ => {}
                        }
                        let Some(vk) = vk_of(key) else { continue };
                        let b = mods_now(vk);
                        let fkey = (0x70..=0x87).contains(&vk);
                        if !fkey && !(b.ctrl || b.alt || b.win) {
                            // A bare key would stop typing it anywhere; function keys are the exception.
                            self.dash.rec_hint = Some("Hold Ctrl, Alt or Win with it");
                            continue;
                        }
                        return self.commit_binding(Some(b));
                    }
                    egui::Event::MouseWheel { delta, .. } if delta.y != 0.0 => {
                        let key = if delta.y < 0.0 { hotkeys::WHEEL_DOWN } else { hotkeys::WHEEL_UP };
                        return self.commit_binding(Some(mods_now(key)));
                    }
                    _ => {}
                }
            }
            return;
        }
        let (esc, tab, back) = ctx.input_mut(|i| {
            let esc = i.consume_key(egui::Modifiers::NONE, Key::Escape);
            let back = i.consume_key(egui::Modifiers::CTRL | egui::Modifiers::SHIFT, Key::Tab);
            let tab = i.consume_key(egui::Modifiers::CTRL, Key::Tab);
            (esc, tab, back)
        });
        if esc {
            if self.dash.tour.is_some() {
                self.end_tour_spotlight();
            } else if self.dash.modal.is_some() {
                if !self.tour_running() {
                    self.dash.modal = None;
                }
            } else {
                self.dash.settings = None;
            }
        }
        if let Some(sec) = self.dash.settings {
            if tab {
                self.dash.settings = Some(sec.step(1));
            } else if back {
                self.dash.settings = Some(sec.step(-1));
            }
        }
    }

    fn tour_running(&self) -> bool {
        self.cal.tour.is_some()
    }

    // ------------------------------------------------------------ modals

    /// The dashboard's dialogs share one frame: padded, no wider than `DIALOG_W` and never taller
    /// than the window (`dialog_body` scrolls a long body; the title and actions stay in view).
    /// Esc or a click outside closes one, except while a tour runs or feedback is sending.
    fn modals(&mut self, ctx: &egui::Context) {
        let Some(m) = self.dash.modal else { return };
        let mut close = false;
        let r = egui::Modal::new(Id::unique(("dash-modal", m as u8))).frame(dialog_frame()).show(ctx, |ui| {
            ui.set_width(dialog_width(ctx.content_rect().width()));
            match m {
                Modal::Calibrate => self.cal_modal(ui, &mut close),
                Modal::Check => self.check_modal(ui, &mut close),
                Modal::Feedback => self.feedback_modal(ui, &mut close),
            }
        });
        if close || (r.should_close() && !self.tour_running() && self.dash.fb_wait.is_none()) {
            self.dash.modal = None;
        }
    }

    /// What to do before starting a tour: three short essentials, the rest behind "More details".
    /// Each part's own instructions are on the card beside the ball when it starts. Check
    /// tracking runs the same tour, but its last part is scored rather than deciding what is saved.
    fn tour_intro(ui: &mut Ui, kind: TourKind) {
        for t in [
            "Sit where you usually study, facing the camera, with light in front of you.",
            "Follow the ball and do what the card beside it says.",
            "Space or Continue moves on. Esc or Stop ends the tour.",
        ] {
            bullet(ui, t, 14.0, theme::TEXT);
        }
        let last = if matches!(kind, TourKind::Calibrate) {
            "Last, sitting as usual, a short check: four new spots, your book, one look away. Only a calibration that reads these well is saved."
        } else {
            "Last, sitting as usual, a short check: four new spots, your book, one look away, scored like every other step."
        };
        egui::CollapsingHeader::new(RichText::new("More details").size(13.5).color(theme::MUTED)).id_salt("tour-details").default_open(false).show(ui, |ui| {
            for t in [
                "The ball visits the centre, edges and corners; then you tip and turn your head, eyes still on it.",
                "At the low chime read your book, then the bottom of the page; later look left and right past the screen. A rising chime calls you back.",
                "Then the same again leaning back, as you do to think.",
                last,
                "It starts once the camera sees both your eyes clearly; if it can't, it stops by itself and says why.",
                "Steps that come out too dark, too small or too unsteady say so in the result.",
            ] {
                bullet(ui, t, 13.0, theme::MUTED);
            }
        });
    }

    fn cal_modal(&mut self, ui: &mut Ui, close: &mut bool) {
        let finished = self.dash.cal_from.is_some_and(|from| self.cal_done != from);
        let running = self.dash.cal_from.is_some() && !finished;
        let title = match (&self.cal_result, finished, running) {
            (Some(Err(_)), true, _) => "Calibration stopped",
            (Some(Ok(_)), true, _) => "Calibrated",
            (_, _, true) => "Calibrating",
            _ => "Calibrate",
        };
        dialog_title(ui, title);
        dialog_body(ui, |ui| {
            if finished {
                match &self.cal_result {
                    Some(Err(e)) => para(ui, e, theme::TEXT),
                    Some(Ok((saved, note, score))) => {
                        para(ui, &format!("Saved for this camera: {}.", saved.join(" and ")), theme::TEXT);
                        if let Some(s) = score {
                            let mut t = format!("The check read {} right", pct(s.score));
                            if let Some(e) = s.screen_error {
                                t.push_str(&format!(", the check spots landing within {} of the screen of the ball", pct(e)));
                            }
                            if s.unsure > 0.05 {
                                t.push_str(&format!("; {} of its looks couldn't be judged (blinks, small eyes, unclear picture)", pct(s.unsure)));
                            }
                            t.push('.');
                            if !s.weakest.is_empty() && s.weakest_score < 1.0 {
                                t.push_str(&format!(" Weakest: {} ({}).", s.weakest.trim_start_matches("Check: ").to_lowercase(), pct(s.weakest_score)));
                            }
                            para(ui, &t, theme::TEXT);
                        }
                        if let Some(n) = note {
                            para(ui, n, theme::MUTED);
                        }
                        para(ui, "For more detail, Check tracking runs the whole tour without saving and scores every step.", theme::MUTED);
                    }
                    None => {}
                }
            } else if running {
                para(ui, "Watch for the ball. Esc or Stop on the card beside it ends the tour.", theme::TEXT);
            } else {
                para(ui, "About 90 seconds of looking. This window steps aside and the timer bar turns into a ball.", theme::TEXT);
                para(ui, "This replaces the positions saved for this camera.", theme::CAUTION);
                Self::tour_intro(ui, TourKind::Calibrate);
            }
        });
        dialog_footer(ui, |ui| {
            let ok = matches!(self.cal_result, Some(Ok(_)));
            let label = if finished && ok { "Check tracking" } else if finished { "Try again" } else { "Start" };
            if ui.add_enabled(!running, primary(label)).clicked() {
                if finished && ok {
                    self.dash.modal = Some(Modal::Check);
                    self.dash.check_from = None;
                } else if self.start_tour(TourKind::Calibrate) {
                    self.dash.cal_from = Some(self.cal_done);
                }
            }
            if ui.add_enabled(!running, secondary("Close")).clicked() {
                *close = true;
            }
        });
    }

    fn check_modal(&mut self, ui: &mut Ui, close: &mut bool) {
        let finished = self.dash.check_from.is_some_and(|from| self.check_done != from);
        let running = self.dash.check_from.is_some() && !finished;
        let title = match &self.check {
            Some((_, Some(_))) if finished => "Check tracking stopped",
            Some((steps, None)) if finished && steps.iter().all(check_step_ok) => "Tracking looks good",
            Some(_) if finished => "Some looks read wrong",
            _ => "Check tracking",
        };
        dialog_title(ui, title);
        dialog_body(ui, |ui| {
            if finished {
                // Lent out for the frame rather than copied.
                if let Some(check) = self.check.take() {
                    self.check_report(ui, &check.0, check.1.as_deref());
                    self.check = Some(check);
                }
            } else if running {
                para(ui, "Watch for the ball. Esc or Stop on the card beside it ends the tour.", theme::TEXT);
            } else {
                para(ui, "The calibration tour again, every look scored as a live check would judge it. About 90 seconds of looking.", theme::TEXT);
                para(ui, "Nothing is saved or changed.", theme::FOCUS);
                Self::tour_intro(ui, TourKind::Check);
            }
        });
        dialog_footer(ui, |ui| {
            if !finished && ui.add_enabled(!running, primary("Start")).clicked() && self.start_tour(TourKind::Check) {
                self.dash.check_from = Some(self.check_done);
            }
            if ui.add_enabled(!running, secondary("Close")).clicked() {
                *close = true;
            }
        });
    }

    fn check_report(&mut self, ui: &mut Ui, steps: &[crate::vision::CheckStep], error: Option<&str>) {
        if let Some(e) = error {
            para(ui, e, theme::TEXT);
            return;
        }
        let share = |s: &crate::vision::CheckStep| if s.looks > 0 { s.right as f32 / s.looks as f32 } else { 0.0 };
        let ok = check_step_ok;
        let failed: Vec<&crate::vision::CheckStep> = steps.iter().filter(|s| !ok(s)).collect();
        let lean = |s: &&crate::vision::CheckStep| s.name.starts_with("Leaning back");
        let mut advice = Vec::new();
        if self.s.camera_calibrations(self.camera_in_use().as_deref()).is_empty() {
            advice.push("Not calibrated for this camera: LockIn goes by head pose. Calibrate first.".to_string());
        } else if failed.is_empty() {
            advice.push("Every step read as expected.".into());
        } else {
            if failed.iter().any(|s| !lean(s) && s.expect == "screen") {
                advice.push("Parts of the screen read as something else. Calibrate again, following the ball right into the corners.".into());
            }
            if failed.iter().any(|s| !lean(s) && s.expect == "book") {
                advice.push("Your book didn't read as the book. Calibrate again, and at the book step look where your book really sits.".into());
            }
            if failed.iter().any(|s| s.expect == "away") {
                advice.push("Looking around the room didn't read as away. Calibrate again and look well clear of the screen and book at that step. With “Looking down counts as my book” on, looks down at the desk count as the book.".into());
            }
            if failed.iter().any(lean) {
                advice.push("Leaning back doesn't read right. Calibrate again and lean back as far as you really do when you think.".into());
            }
            let small: Vec<f32> = steps.iter().filter(|s| s.eye_px > 0.0 && s.eye_px < 16.0).map(|s| s.eye_px).collect();
            if let Some(min) = small.iter().copied().reduce(f32::min) {
                advice.push(format!("Your eyes are only {min:.0} px across in some steps: sit a little closer or add light in front of you."));
            }
            if failed.iter().any(|s| s.unsure > s.looks / 2) {
                advice.push("Many looks couldn't be judged (blinks, eyes too small or an unclear picture); LockIn keeps the last label for those rather than guessing.".into());
            }
        }
        for a in advice {
            bullet(ui, &a, 14.0, theme::TEXT);
        }
        dialog_heading(ui, "Step by step");
        let name_w = (ui.available_width() - 200.0).clamp(120.0, 240.0);
        for s in steps {
            let why = if s.looks == 0 {
                "no looks".to_string()
            } else {
                let mut parts = Vec::new();
                if s.away > 0 {
                    parts.push(format!("{} away", s.away));
                }
                if s.other > 0 {
                    let other = match s.expect {
                        "screen" => "book",
                        "book" => "screen",
                        _ => "screen or book",
                    };
                    parts.push(format!("{} as {other}", s.other));
                }
                if s.unsure > 0 {
                    parts.push(format!("{} not judged", s.unsure));
                }
                if s.absent > 0 {
                    parts.push(format!("{} no face", s.absent));
                }
                parts.join(", ")
            };
            ui.horizontal(|ui| {
                ui.add_sized([name_w, 18.0], egui::Label::new(RichText::new(s.name).size(13.0)).truncate());
                let (bar, _) = ui.allocate_exact_size(vec2(120.0, 8.0), Sense::hover());
                ui.painter().rect_filled(bar, CornerRadius::same(4), theme::RAISED);
                let tone = if ok(s) { theme::FOCUS } else { theme::CAUTION };
                ui.painter().rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * share(s), bar.height())), CornerRadius::same(4), tone);
                ui.label(RichText::new(format!("{}/{}", s.right, s.looks)).size(13.0));
            });
            let mut detail = format!("{} · eyes {:.0} px", if ok(s) { format!("read as {}", s.expect) } else { why }, s.eye_px);
            if let Some(p) = s.position {
                detail.push_str(&format!(" · {p}"));
            }
            if let Some(a) = &s.advice {
                detail.push_str(&format!(" · {a}"));
            }
            help(ui, &detail);
        }
    }

    fn feedback_modal(&mut self, ui: &mut Ui, close: &mut bool) {
        // A send in flight finishes when the counter moves past the one it started from.
        if let Some(from) = self.dash.fb_wait {
            let (seq, result) = crate::feedback::status();
            if seq != from {
                if let Some(r) = result {
                    self.dash.fb_wait = None;
                    match r {
                        Ok(()) => {
                            self.dash.fb_message.clear();
                            self.dash.toast("Thanks, your feedback was sent");
                            *close = true;
                            return;
                        }
                        Err(e) => self.dash.fb_error = Some(e),
                    }
                }
            }
        }
        let configured = crate::feedback::configured();
        dialog_title(ui, "Send feedback");
        dialog_body(ui, |ui| {
            if configured {
                para(ui, "A bug, an idea, something that annoyed you. Sent with the LockIn version and your contact, if you add one.", theme::TEXT);
            } else {
                para(ui, "A bug, an idea, something that annoyed you. Open it as a GitHub issue, or copy it with the app's details to send another way.", theme::TEXT);
            }
            ui.add(egui::TextEdit::multiline(&mut self.dash.fb_message).hint_text("What happened, or what would make LockIn better?").char_limit(crate::feedback::MAX_LEN).desired_rows(6).desired_width(f32::INFINITY));
            if configured {
                ui.add(egui::TextEdit::singleline(&mut self.dash.fb_contact).hint_text("Discord or email, if you want a reply (optional)").char_limit(200).desired_width(f32::INFINITY));
            }
            if let Some(e) = &self.dash.fb_error {
                para(ui, e, theme::ALERT);
            }
        });
        let has_text = !self.dash.fb_message.trim().is_empty();
        let busy = self.dash.fb_wait.is_some();
        dialog_footer(ui, |ui| {
            if configured && ui.add_enabled(has_text && !busy, primary(if busy { "Sending…" } else { "Send" })).clicked() {
                self.dash.fb_error = None;
                self.dash.fb_wait = Some(crate::feedback::status().0);
                let ctx = ui.ctx().clone();
                crate::feedback::send(&self.dash.fb_message, &self.dash.fb_contact, move || ctx.request_repaint());
            }
            let diagnostics = crate::feedback::diagnostics(&self.s);
            if ui.add_enabled(has_text, secondary("Copy with details")).clicked() {
                ui.ctx().copy_text(format!("{}\n\n---\n{diagnostics}", self.dash.fb_message.trim()));
                self.dash.toast("Copied your message and the app's details");
            }
            let issue = if configured { secondary("Open as GitHub issue") } else { primary("Open as GitHub issue") };
            if ui.add_enabled(has_text, issue).on_hover_text("Opens a prefilled issue in your browser; nothing is sent until you submit it there").clicked() {
                open_url(&crate::feedback::issue_url(&self.dash.fb_message, &diagnostics));
            }
            if ui.add_enabled(!busy, secondary("Cancel")).clicked() {
                *close = true;
            }
        });
        if busy {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
        }
    }

    // ------------------------------------------------------------ spotlight tour and toast

    fn end_tour_spotlight(&mut self) {
        self.dash.tour = None;
        self.s.tour_done = true;
    }

    fn spotlight(&mut self, ctx: &egui::Context) {
        let Some(i) = self.dash.tour else { return };
        let (target, title, text, keys) = TOUR[i];
        let screen = ctx.content_rect();
        let spot = self.dash.targets.iter().find(|(n, _)| *n == target).map(|(_, r)| r.expand(8.0));
        let layer = egui::LayerId::new(egui::Order::Foreground, Id::unique("tour-dim"));
        let p = ctx.layer_painter(layer);
        p.rect_filled(screen, CornerRadius::ZERO, Color32::from_black_alpha(140));
        if let Some(s) = spot {
            p.rect_stroke(s, CornerRadius::same(14), Stroke::new(2.0, theme::GAZE), StrokeKind::Outside);
        }
        let card_w = 340.0;
        let at = match spot {
            Some(s) if s.height() > screen.height() * 0.5 => s.min + vec2(24.0, 24.0),
            Some(s) => {
                let x = (s.center().x - card_w / 2.0).clamp(16.0, screen.right() - card_w - 16.0);
                let y = if s.bottom() + 210.0 < screen.bottom() { s.bottom() + 14.0 } else { (s.top() - 210.0).max(12.0) };
                pos2(x, y)
            }
            None => screen.center() - vec2(card_w / 2.0, 100.0),
        };
        let mut next = None;
        egui::Area::new(Id::unique("tour-card")).order(egui::Order::Tooltip).fixed_pos(at).show(ctx, |ui| {
            egui::Frame::new().fill(theme::SURFACE).stroke(Stroke::new(1.0, theme::LINE)).corner_radius(CornerRadius::same(16)).inner_margin(Margin::same(16)).show(ui, |ui| {
                ui.set_width(card_w);
                help(ui, &format!("{} of {}", i + 1, TOUR.len()));
                ui.label(RichText::new(title).font(strong(17.0)));
                ui.add(egui::Label::new(text).wrap());
                for (hk, d) in keys {
                    if let Some(b) = self.s.keybinds.get(*hk) {
                        ui.label(RichText::new(format!("{}   {d}", b.label())).size(13.0).color(theme::GAZE));
                    }
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new("Skip").frame(false)).clicked() {
                        next = Some(None);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let last = i + 1 == TOUR.len();
                        if ui.add(primary(if last { "Done" } else { "Next" })).clicked() {
                            next = Some((!last).then_some(i + 1));
                        }
                        if i > 0 && ui.add(secondary("Back")).clicked() {
                            next = Some(Some(i - 1));
                        }
                    });
                });
            });
        });
        match next {
            Some(Some(n)) => self.dash.tour = Some(n),
            Some(None) => self.end_tour_spotlight(),
            None => {}
        }
    }

    fn toast_ui(&mut self, ctx: &egui::Context) {
        let Some((text, at)) = self.dash.toast.clone() else { return };
        let t = at.elapsed().as_secs_f32();
        if t > 2.6 {
            self.dash.toast = None;
            return;
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
        let screen = ctx.content_rect();
        egui::Area::new(Id::unique("toast")).order(egui::Order::Tooltip).anchor(Align2::CENTER_BOTTOM, vec2(0.0, -24.0)).show(ctx, |ui| {
            let _ = screen;
            egui::Frame::new().fill(theme::TEXT).corner_radius(CornerRadius::same(255)).inner_margin(Margin::symmetric(16, 8)).show(ui, |ui| {
                ui.label(RichText::new(text).color(theme::BG).size(14.0));
            });
        });
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_sections_cycle_both_ways() {
        assert_eq!(Section::Keys.step(1), Section::Session);
        assert_eq!(Section::Session.step(-1), Section::Keys);
        assert_eq!(Section::Camera.step(1), Section::Sites);
    }

    #[test]
    fn recording_a_shortcut_ends_when_the_window_loses_focus_or_hides() {
        let recording = || {
            let mut d = Dash::default();
            d.open();
            d.settings = Some(Section::Keys);
            d.recording = Some((Hotkey::Calculator, 0));
            d
        };
        let mut d = recording();
        d.check_recording(true);
        assert!(d.recording.is_some(), "still in it");
        d.check_recording(false);
        assert!(d.recording.is_none(), "Alt+Tab away ends it");
        let mut d = recording();
        d.set_hidden(true);
        assert!(d.recording.is_none(), "the calibration ball hiding the window ends it");
        let mut d = recording();
        d.settings = None;
        d.check_recording(true);
        assert!(d.recording.is_none(), "closing settings ends it");
    }

    #[test]
    fn a_dialog_keeps_its_title_and_actions_on_screen_however_long_its_body() {
        for (w, h, paragraphs) in [(1280.0, 672.0, 40), (1180.0, 720.0, 40), (1180.0, 720.0, 1), (560.0, 440.0, 40), (560.0, 440.0, 1), (420.0, 320.0, 40)] {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(w, h));
            let (mut title, mut action, mut body, mut body_end) = (Rect::NOTHING, Rect::NOTHING, Rect::NOTHING, 0.0);
            for _ in 0..4 {
                let raw = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
                let _ = ctx.run_ui(raw, |ui| {
                    let ctx = ui.ctx().clone();
                    egui::Modal::new(Id::unique("test-dialog")).frame(dialog_frame()).show(&ctx, |ui| {
                        ui.set_width(dialog_width(w));
                        title = ui.label("Check tracking").rect;
                        ui.add_space(10.0);
                        body = dialog_body(ui, |ui| {
                            for _ in 0..paragraphs {
                                para(ui, "Each part waits for you: read the card beside the ball, then press Space or click Continue. Esc or Stop ends the tour.", theme::TEXT);
                            }
                            ui.min_rect()
                        });
                        body_end = ui.min_rect().bottom();
                        dialog_footer(ui, |ui| {
                            action = ui.add(primary("Start")).rect;
                            ui.add(secondary("Close"));
                        });
                    });
                });
            }
            assert!(screen.contains_rect(title), "{w}x{h}: title {title:?} off screen");
            assert!(screen.contains_rect(action), "{w}x{h}: action {action:?} off screen");
            assert!(action.top() > title.bottom(), "{w}x{h}: actions sit under the title");
            assert!(body.width() <= dialog_width(w), "{w}x{h}: body wider than the dialog");
            assert!(action.top() - body_end <= 30.0, "{w}x{h}: the actions follow the body, no empty band between");
        }
    }
}
