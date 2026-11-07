//! Main window, drawn with egui in its own native window like the calculator and alert cards (it
//! used to be a WebView2 page). It lives in the tray: closing or minimising it ends the window and
//! gives its memory back; the tray icon, the timer bar's button or the shortcut open it again.
//!
//! Layout: the live camera with the tracking drawn over it and the year's pomodoro heatmap on the
//! left; the session clock, today's numbers, tasks and side ideas on the right (stacked below
//! 860 px). Settings open beside the content with a vertical list of sections, so every section
//! is visible at any width (a narrow window shows the list as wrapped rows above the section).
//! Ctrl+Tab / Ctrl+Shift+Tab step through the sections, Esc closes the topmost layer.

use super::App;
use crate::config::{CameraMode, Meme, PillTheme, Sound};
use crate::hotkeys::{self, Binding, Hotkey};
use crate::theme::{self, strong};
use crate::vision::{Overlay, TourKind};
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, CornerRadius, FontId, Id, Key, Layout, Margin, Rect, RichText, Sense, Stroke,
    StrokeKind, TextureHandle, Ui, ViewportBuilder, ViewportCommand, ViewportId,
};
use std::collections::VecDeque;
use std::time::Instant;

/// The window's title (also how `window_frame` tells it from the frameless overlays).
pub const TITLE: &str = "LockIn main window";
/// Narrower than this, the home view stacks its cards and scrolls.
const WIDE: f32 = 860.0;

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

fn mmss(secs: f64) -> String {
    let s = secs.max(0.0).ceil() as u64;
    format!("{:02}:{:02}", s / 60, s % 60)
}

fn mins(secs: u64) -> String {
    let m = secs / 60;
    if m >= 60 {
        format!("{}h {}m", m / 60, m % 60)
    } else {
        format!("{m}m")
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

/// A card over `rect` (surface, hairline, 12 px corners) and a child Ui inside its `pad`,
/// clipped to it: what is laid out inside can't spill past the card.
fn card_ui(ui: &mut Ui, rect: Rect, pad: f32) -> Ui {
    ui.painter().rect(rect, CornerRadius::same(12), theme::SURFACE, Stroke::new(1.0, theme::LINE), StrokeKind::Inside);
    let inner = rect.shrink(pad);
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(Layout::top_down(Align::Min)));
    c.set_clip_rect(rect.shrink(1.0).intersect(ui.clip_rect()));
    c
}

/// Width of the heatmap's weekday labels.
const HEAT_LABEL_W: f32 = 30.0;

/// Heatmap cell side for a card `width` wide: 53 weeks across, 4 to 13 points.
fn heat_cell(width: f32) -> f32 {
    ((width - HEAT_LABEL_W + 3.0) / 53.0 - 3.0).clamp(4.0, 13.0).floor()
}

/// The heatmap card's content height for `width`: the title row, the months and seven rows.
fn heat_height(width: f32) -> f32 {
    28.0 + 6.0 + 14.0 + (heat_cell(width) + 3.0) * 7.0
}

/// Session strip geometry: card padding, one row's height and the gap between rows.
const STRIP_PAD: f32 = 10.0;
const STRIP_ROW: f32 = 44.0;
const STRIP_ROW_GAP: f32 = 6.0;
/// Gaps: clock to phase, between buttons, between groups on a row, between stat columns, and
/// before the numbers when they share the clock's row.
const CLOCK_GAP: f32 = 8.0;
const BUTTON_GAP: f32 = 8.0;
const GROUP_GAP: f32 = 14.0;
const STAT_GAP: f32 = 20.0;
const STATS_GAP: f32 = 28.0;
/// The daily-goal bar under its value.
const GOAL_BAR: f32 = 110.0;

/// The session strip's text and the width each part needs (see `plan_strip`).
struct StripParts {
    clock: String,
    clock_w: f32,
    phase: String,
    sub: String,
    text_w: f32,
    /// Start / pause, step away, skip.
    buttons: [f32; 3],
    goal_frac: f32,
    /// Value and label, the daily goal first.
    stats: Vec<(String, &'static str)>,
    stat_w: Vec<f32>,
}

impl StripParts {
    fn buttons_w(&self) -> f32 {
        self.buttons.iter().sum::<f32>() + BUTTON_GAP * 2.0
    }

    fn plan(&self, width: f32) -> StripPlan {
        plan_strip(width, self.clock_w + CLOCK_GAP + self.text_w, self.buttons_w(), &self.stat_w)
    }

    /// The strip card's height when it is `width` wide.
    fn height(&self, width: f32) -> f32 {
        strip_rows_height(self.plan(width - 2.0 * STRIP_PAD).rows)
    }
}

/// Where each part of the session strip sits: (row, x from the left).
#[derive(Debug, PartialEq)]
struct StripPlan {
    rows: usize,
    clock: (usize, f32),
    buttons: (usize, f32),
    stats: Vec<(usize, f32)>,
}

/// Lays the strip out in `width`: the clock group and buttons on the left with the numbers
/// right-aligned when all fit on one row; otherwise the numbers start a row of their own
/// (wrapping by column), and the buttons drop under the clock when even those two don't fit.
fn plan_strip(width: f32, clock: f32, buttons: f32, stats: &[f32]) -> StripPlan {
    let stats_w = stats.iter().sum::<f32>() + STAT_GAP * stats.len().saturating_sub(1) as f32;
    if clock + GROUP_GAP + buttons + STATS_GAP + stats_w <= width {
        let mut x = width - stats_w;
        let stats = stats
            .iter()
            .map(|w| {
                let at = (0, x);
                x += w + STAT_GAP;
                at
            })
            .collect();
        return StripPlan { rows: 1, clock: (0, 0.0), buttons: (0, clock + GROUP_GAP), stats };
    }
    let buttons = if clock + GROUP_GAP + buttons <= width { (0, clock + GROUP_GAP) } else { (1, 0.0) };
    let mut row = buttons.0 + 1;
    let mut x = 0.0;
    let mut placed = Vec::new();
    for &w in stats {
        if x > 0.0 && x + w > width {
            row += 1;
            x = 0.0;
        }
        placed.push((row, x));
        x += w + STAT_GAP;
    }
    StripPlan { rows: row + 1, clock: (0, 0.0), buttons, stats: placed }
}

/// The strip card's height for `rows` rows.
fn strip_rows_height(rows: usize) -> f32 {
    2.0 * STRIP_PAD + rows as f32 * STRIP_ROW + rows.saturating_sub(1) as f32 * STRIP_ROW_GAP
}

/// The small drawn marks on list buttons (the UI fonts lack ✓ and friends).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mark {
    Check,
    Cross,
    Plus,
    Minus,
    Up,
    Down,
    /// A ring, filled when `on` (the active task).
    Dot,
}

/// A 24-point round button with a drawn mark, a hover wash and a tooltip.
fn mark_button(ui: &mut Ui, mark: Mark, on: bool, tip: &str) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
    let hover = ui.ctx().animate_bool_with_time(r.id, r.hovered() || r.has_focus(), 0.12);
    let p = ui.painter();
    p.circle_filled(rect.center(), 12.0, theme::HOVER.gamma_multiply(hover));
    let ink = match mark {
        Mark::Check => theme::FOCUS.lerp_to_gamma(theme::TEXT, hover),
        Mark::Dot if on => theme::FOCUS,
        _ => theme::MUTED.lerp_to_gamma(theme::TEXT, hover),
    };
    let s = Stroke::new(1.8, ink);
    let c = rect.center();
    match mark {
        Mark::Check => {
            p.line_segment([c + vec2(-5.0, 0.5), c + vec2(-1.5, 4.0)], s);
            p.line_segment([c + vec2(-1.5, 4.0), c + vec2(5.0, -4.0)], s);
        }
        Mark::Cross => {
            p.line_segment([c + vec2(-4.0, -4.0), c + vec2(4.0, 4.0)], s);
            p.line_segment([c + vec2(-4.0, 4.0), c + vec2(4.0, -4.0)], s);
        }
        Mark::Plus => {
            p.line_segment([c + vec2(-5.0, 0.0), c + vec2(5.0, 0.0)], s);
            p.line_segment([c + vec2(0.0, -5.0), c + vec2(0.0, 5.0)], s);
        }
        Mark::Minus => {
            p.line_segment([c + vec2(-5.0, 0.0), c + vec2(5.0, 0.0)], s);
        }
        Mark::Up | Mark::Down => {
            let d = if mark == Mark::Up { -1.0 } else { 1.0 };
            p.line_segment([c + vec2(-5.0, -2.5 * d), c + vec2(0.0, 2.5 * d)], s);
            p.line_segment([c + vec2(0.0, 2.5 * d), c + vec2(5.0, -2.5 * d)], s);
        }
        Mark::Dot => {
            p.circle_stroke(c, 5.0, s);
            if on {
                p.circle_filled(c, 3.0, ink);
            }
        }
    }
    if r.has_focus() {
        p.circle_stroke(c, 11.5, Stroke::new(1.5, theme::GAZE));
    }
    r.on_hover_text(tip)
}

/// A task's pomodoros as dots: filled done, hollow still estimated, amber over the estimate.
fn pomodoro_dots(ui: &mut Ui, actual: u32, estimate: u32) {
    let n = actual.max(estimate).min(12) as usize;
    if n == 0 {
        return;
    }
    let (rect, _) = ui.allocate_exact_size(vec2(n as f32 * 8.0, 10.0), Sense::hover());
    let p = ui.painter();
    for i in 0..n as u32 {
        let c = pos2(rect.left() + 4.0 + i as f32 * 8.0, rect.center().y);
        if i < actual.min(estimate) {
            p.circle_filled(c, 2.6, theme::FOCUS);
        } else if i < estimate {
            p.circle_stroke(c, 2.6, Stroke::new(1.0, theme::MUTED));
        } else {
            p.circle_filled(c, 2.6, theme::CAUTION);
        }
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

fn icon_btn(ui: &mut Ui, glyph: char, tip: &str, on: bool) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::click());
    let hover = ui.ctx().animate_bool_with_time(r.id, r.hovered() || r.has_focus() || on, 0.15);
    ui.painter().circle_filled(rect.center(), 17.0, theme::RAISED.gamma_multiply(hover));
    if r.has_focus() {
        ui.painter().circle_stroke(rect.center(), 16.5, Stroke::new(1.5, theme::GAZE));
    }
    crate::ui::centered_text(ui.painter(), rect.center(), &glyph.to_string(), theme::icons(18.0), theme::MUTED.lerp_to_gamma(theme::TEXT, hover));
    r.on_hover_text(tip)
}

/// iOS-style switch.
fn toggle(ui: &mut Ui, on: &mut bool) -> egui::Response {
    let (rect, mut r) = ui.allocate_exact_size(vec2(40.0, 22.0), Sense::click());
    if r.clicked() {
        *on = !*on;
        r.mark_changed();
    }
    let k = ui.ctx().animate_bool_with_time(r.id, *on, 0.15);
    let fill = theme::RAISED.lerp_to_gamma(theme::FOCUS.gamma_multiply(0.55), k);
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(11), fill);
    if r.has_focus() {
        p.rect_stroke(rect.expand(2.0), CornerRadius::same(13), Stroke::new(1.5, theme::GAZE), StrokeKind::Outside);
    }
    let x = egui::lerp(rect.left() + 11.0..=rect.right() - 11.0, k);
    p.circle_filled(pos2(x, rect.center().y), 8.0, theme::TEXT.lerp_to_gamma(theme::MUTED, 1.0 - k));
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, *on, ""));
    r
}

/// A settings row: the label (and help) on the left, wrapping, the control on the right.
fn row(ui: &mut Ui, label: &str, hint: &str, control: impl FnOnce(&mut Ui)) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let control_w = 150.0_f32.min(ui.available_width() * 0.45);
        let label_w = (ui.available_width() - control_w - 8.0).max(80.0);
        ui.allocate_ui_with_layout(vec2(label_w, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.set_width(label_w);
            ui.add(egui::Label::new(RichText::new(label).size(14.0).color(theme::TEXT)).wrap());
            if !hint.is_empty() {
                ui.add(egui::Label::new(RichText::new(hint).size(12.0).color(theme::MUTED)).wrap());
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), control);
    });
    ui.add_space(4.0);
}

fn num(ui: &mut Ui, label: &str, hint: &str, v: &mut u32, min: u32, max: u32, unit: &str) {
    row(ui, label, hint, |ui| {
        if !unit.is_empty() {
            ui.label(RichText::new(unit).size(12.5).color(theme::MUTED));
        }
        ui.add(egui::DragValue::new(v).range(min..=max).speed(0.2));
    });
}

fn switch(ui: &mut Ui, label: &str, hint: &str, v: &mut bool) {
    row(ui, label, hint, |ui| {
        toggle(ui, v);
    });
}

fn choice<T: PartialEq + Clone>(ui: &mut Ui, id: &str, v: &mut T, options: &[(T, &str)]) {
    let current = options.iter().find(|(o, _)| o == v).map_or("", |o| o.1).to_string();
    egui::ComboBox::from_id_salt(id).selected_text(current).width(150.0).show_ui(ui, |ui| {
        for (o, name) in options {
            ui.selectable_value(v, o.clone(), *name);
        }
    });
}

/// Windows virtual-key code for an egui key (shortcut recording).
fn vk_of(key: Key) -> Option<u32> {
    use Key::*;
    let name = key.name();
    if name.len() == 1 {
        let c = name.chars().next()?;
        if c.is_ascii_alphanumeric() {
            return Some(c.to_ascii_uppercase() as u32);
        }
    }
    if let Some(n) = name.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
        if (1..=24).contains(&n) {
            return Some(0x6F + n);
        }
    }
    Some(match key {
        Space => 0x20,
        PageUp => 0x21,
        PageDown => 0x22,
        End => 0x23,
        Home => 0x24,
        ArrowLeft => 0x25,
        ArrowUp => 0x26,
        ArrowRight => 0x27,
        ArrowDown => 0x28,
        Insert => 0x2D,
        Delete => 0x2E,
        Enter => 0x0D,
        Tab => 0x09,
        Minus => 0xBD,
        Plus | Equals => 0xBB,
        Comma => 0xBC,
        Period => 0xBE,
        Semicolon => 0xBA,
        Slash => 0xBF,
        Backslash => 0xDC,
        OpenBracket => 0xDB,
        CloseBracket => 0xDD,
        Backtick => 0xC0,
        Quote => 0xDE,
        _ => return None,
    })
}

fn held(vk: i32) -> bool {
    // SAFETY: plain state query.
    unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(vk) as u16 & 0x8000 != 0 }
}

/// Modifiers held right now, read from Windows (egui doesn't report the Windows key).
fn mods_now(key: u32) -> Binding {
    Binding { ctrl: held(0x11), alt: held(0x12), shift: held(0x10), win: held(0x5B) || held(0x5C), key }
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
        let builder = ViewportBuilder::default()
            .with_title(TITLE)
            .with_inner_size([1180.0, 720.0])
            .with_min_inner_size([560.0, 440.0])
            .with_taskbar(false)
            .with_active(true);
        let id = ViewportId::from_hash_of("dashboard");
        if std::mem::take(&mut self.dash.raise) {
            ctx.send_viewport_cmd_to(id, ViewportCommand::Visible(true));
            ctx.send_viewport_cmd_to(id, ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd_to(id, ViewportCommand::Focus);
        }
        ctx.show_viewport_immediate(id, builder, |ui, _| self.dashboard_ui(ui));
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

    fn header(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let (mark, _) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::hover());
            let c = mark.center();
            let p = ui.painter();
            crate::ui::arc(p, c, 9.5, 0.8, Stroke::new(3.0, theme::FOCUS));
            p.line_segment([c, c + vec2(6.5, -6.5)], Stroke::new(3.0, theme::GAZE));
            p.circle_filled(c, 2.0, theme::TEXT);
            ui.label(RichText::new("LockIn").font(strong(17.0)));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let open = self.dash.settings.is_some();
                let r = icon_btn(ui, '\u{e434}', if open { "Close settings" } else { "Settings" }, open);
                self.target("settings", r.rect);
                if r.clicked() {
                    self.dash.settings = if open { None } else { Some(Section::Session) };
                }
                if icon_btn(ui, '\u{e3e8}', "Show me around", false).clicked() {
                    self.dash.settings = None;
                    self.dash.tour = Some(0);
                }
                if ui.add(secondary("GitHub")).on_hover_text("LockIn on GitHub").clicked() {
                    open_url(env!("CARGO_PKG_REPOSITORY"));
                }
                if ui.add(secondary("Feedback")).on_hover_text("Report a bug or suggest something").clicked() {
                    self.dash.modal = Some(Modal::Feedback);
                    self.dash.fb_error = None;
                }
                self.camera_picker(ui, "head-camera");
            });
        });
    }

    /// Picks by link (`Settings::select_camera`); a chosen camera that is unplugged stays chosen
    /// and shows as not connected, so nothing else is used in its place.
    fn camera_picker(&mut self, ui: &mut Ui, id: &str) {
        let cams = &self.cam.cameras;
        if cams.is_empty() && self.s.camera_name.is_empty() {
            ui.label(RichText::new("No camera found").color(theme::MUTED));
            return;
        }
        // Two of one model share a name: numbered, so either can be picked.
        let label = |n: usize| {
            let name = &cams[n].name;
            if cams.iter().filter(|c| c.name == *name).count() > 1 {
                format!("{name} ({})", cams[..=n].iter().filter(|c| c.name == *name).count())
            } else {
                name.clone()
            }
        };
        let current = cams.iter().position(|c| c.id == self.s.camera_id);
        let shown = match current {
            Some(n) => label(n),
            None if self.s.camera_name.is_empty() => "Pick a camera".into(),
            None => format!("{} (not connected)", self.s.camera_name),
        };
        let mut picked = current;
        egui::ComboBox::from_id_salt(id).selected_text(shown).width(180.0).show_ui(ui, |ui| {
            for n in 0..cams.len() {
                ui.selectable_value(&mut picked, Some(n), label(n));
            }
        });
        if let Some(n) = picked.filter(|_| picked != current) {
            let camera = cams[n].clone();
            self.s.select_camera(&camera);
        }
    }

    /// Home: tasks over side ideas in the right column, full height, each list scrolling inside
    /// its own card (at least three rows each at a laptop's maximised size); on the left the
    /// session strip, the camera and the year's heatmap. The page itself never scrolls; a small
    /// window stacks the cards and scrolls instead.
    fn home(&mut self, ui: &mut Ui) {
        let r = ui.max_rect();
        let gap = 12.0;
        if r.width() >= WIDE && r.height() >= 420.0 {
            let right_w = (r.width() * 0.42).clamp(360.0, 560.0);
            let left = Rect::from_min_max(r.min, pos2(r.right() - right_w - gap, r.bottom()));
            let right = Rect::from_min_max(pos2(r.right() - right_w, r.top()), r.max);
            let parts = self.strip_parts(ui);
            let strip = Rect::from_min_size(left.min, vec2(left.width(), parts.height(left.width())));
            self.session_strip(ui, strip, &parts);
            let heat_h = heat_height(left.width() - 28.0) + 28.0;
            let cam = Rect::from_min_max(pos2(left.left(), strip.bottom() + gap), pos2(left.right(), left.bottom() - heat_h - gap));
            self.stage_card(ui, cam);
            self.history_card(ui, Rect::from_min_max(pos2(left.left(), cam.bottom() + gap), left.max));
            let tasks = Rect::from_min_size(right.min, vec2(right.width(), ((right.height() - gap) * 0.55).round()));
            self.tasks_card(ui, tasks);
            self.ideas_card(ui, Rect::from_min_max(pos2(right.left(), tasks.bottom() + gap), right.max));
        } else {
            let mut c = ui.new_child(egui::UiBuilder::new().max_rect(r).layout(Layout::top_down(Align::Min)));
            egui::ScrollArea::vertical().id_salt("dash-stack").auto_shrink([false; 2]).show(&mut c, |ui| {
                let w = ui.available_width();
                let parts = self.strip_parts(ui);
                for (kind, h) in [(4, parts.height(w)), (1, 300.0), (2, 240.0), (0, 300.0), (3, heat_height(w - 28.0) + 28.0)] {
                    let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
                    match kind {
                        0 => self.stage_card(ui, rect),
                        1 => self.tasks_card(ui, rect),
                        2 => self.ideas_card(ui, rect),
                        3 => self.history_card(ui, rect),
                        _ => self.session_strip(ui, rect, &parts),
                    }
                    ui.add_space(gap);
                }
            });
        }
    }

    // ------------------------------------------------------------ camera stage

    /// The camera card: the label and the calibration buttons on top, the picture (mirrored,
    /// its own aspect, rounded like the card) with the tracking over it, the readout under it.
    fn stage_card(&mut self, ui: &mut Ui, rect: Rect) {
        self.target("stage", rect);
        let mut c = card_ui(ui, rect, 12.0);
        let inner = c.max_rect();
        let p = c.painter().clone();
        let fresh = self.dash.frame_at.is_some_and(|t| t.elapsed().as_secs_f32() < 2.5);
        // Top row: the label, then the buttons on the right.
        let top = Rect::from_min_size(inner.min, vec2(inner.width(), 32.0));
        let (text, tone, conf) = match (&self.cam.error, self.dash.overlay.as_ref().filter(|_| fresh)) {
            (Some(e), _) => (e.clone(), theme::ALERT, String::new()),
            (None, Some(o)) => {
                let (t, c) = match o.label.as_deref() {
                    Some("screen") => ("Looking at your screen", theme::GAZE),
                    Some("book") => ("Looking at your book", theme::FOCUS),
                    Some("away") => ("Looking away", theme::CAUTION),
                    Some("absent") => ("No one at the desk", theme::ALERT),
                    Some("checking") if o.low_quality => ("Not sure: the picture is too unclear", theme::MUTED),
                    Some("checking") => ("Checking…", theme::MUTED),
                    _ => ("Reading your position", theme::MUTED),
                };
                let conf = match o.label.as_deref() {
                    Some("absent") | Some("checking") | None => String::new(),
                    _ if o.confidence > 0.0 => pct(o.confidence),
                    _ => String::new(),
                };
                (t.to_string(), c, conf)
            }
            _ => ("Waiting for the camera".to_string(), theme::MUTED, String::new()),
        };
        let mut tools = c.new_child(egui::UiBuilder::new().max_rect(top).layout(Layout::right_to_left(Align::Center)));
        if tools.add(secondary("Check tracking")).on_hover_text("The calibration tour without saving: see how reliably each look reads").clicked() {
            self.dash.modal = Some(Modal::Check);
            self.dash.check_from = None;
        }
        let cal = tools.add(secondary("Calibrate"));
        self.target("calibrate", cal.rect);
        if cal.clicked() {
            self.dash.modal = Some(Modal::Calibrate);
            self.dash.cal_from = None;
        }
        let chip_right = cal.rect.left() - 8.0;
        let chip_text = if conf.is_empty() { text } else { format!("{text}   {conf}") };
        p.circle_filled(pos2(top.left() + 6.0, top.center().y), 4.5, tone);
        p.with_clip_rect(Rect::from_min_max(top.min, pos2(chip_right, top.bottom()))).text(
            pos2(top.left() + 18.0, top.center().y),
            Align2::LEFT_CENTER,
            chip_text,
            FontId::proportional(15.0),
            theme::TEXT,
        );
        // Readout lines at the bottom, one row each, cut short rather than wrapped.
        let read = Rect::from_min_max(pos2(inner.left(), inner.bottom() - 34.0), inner.max);
        let area = Rect::from_min_max(pos2(inner.left(), top.bottom() + 8.0), pos2(inner.right(), read.top() - 6.0));
        let [fw, fh] = self.dash.frame_size;
        let aspect = if fw > 0 && fh > 0 { fw as f32 / fh as f32 } else { 16.0 / 9.0 };
        let size = if area.width() / area.height().max(1.0) > aspect { vec2(area.height() * aspect, area.height()) } else { vec2(area.width(), area.width() / aspect) };
        let img = Rect::from_center_size(area.center(), size);
        let picture = self.dash.tex.as_ref().map(|t| t.id());
        match picture {
            Some(tex) => {
                if self.s.hide_camera_image {
                    p.rect_filled(img, CornerRadius::same(10), theme::BG);
                } else {
                    // Mirrored like a mirror, with rounded corners of its own.
                    let uv = Rect::from_min_max(pos2(1.0, 0.0), pos2(0.0, 1.0));
                    p.add(egui::epaint::RectShape::filled(img, CornerRadius::same(10), Color32::from_white_alpha(240)).with_texture(tex, uv));
                }
                if let Some(o) = self.dash.overlay.take() {
                    self.draw_overlay(&p.with_clip_rect(img), img, &o);
                    self.dash.overlay = Some(o);
                }
            }
            None => {
                p.rect_filled(img, CornerRadius::same(10), theme::BG);
                let text = if !self.s.camera_enabled && self.cal.tour.is_none() {
                    "The camera is off".to_string()
                } else {
                    self.cam.error.clone().unwrap_or_else(|| "Starting your camera…".into())
                };
                p.text(img.center(), Align2::CENTER_CENTER, text, FontId::proportional(15.0), theme::MUTED);
            }
        }
        let mut r = c.new_child(egui::UiBuilder::new().max_rect(read).layout(Layout::top_down(Align::Min)));
        r.spacing_mut().item_spacing.y = 2.0;
        match self.dash.overlay.as_ref().filter(|_| fresh) {
            Some(o) => {
                let mut sorted: Vec<f32> = self.dash.check_ms.iter().copied().collect();
                sorted.sort_by(f32::total_cmp);
                let at = |q: f32| sorted[((sorted.len() - 1) as f32 * q).round() as usize].round();
                let ms = if sorted.len() >= 6 { format!("{:.0} ms ({}–{})", o.l1_ms, at(0.05), at(0.95)) } else { format!("{:.0} ms", o.l1_ms) };
                let eyes = match o.eyes.len() {
                    2 => format!("both, {:.0} / {:.0} px", o.eyes[0].px, o.eyes[1].px),
                    1 => "one found".into(),
                    _ => "not found".into(),
                };
                let deg = |v: Option<[f32; 2]>| v.map_or("–".to_string(), |g| format!("{:.0}°  {:.0}°", g[0], g[1]));
                let quality = o.quality.as_ref().map_or("–".to_string(), |q| {
                    let issues: Vec<String> = q.issues.iter().map(|i| i.to_string()).collect();
                    if issues.is_empty() { pct(q.score) } else { format!("{} · {}", pct(q.score), issues.join(", ")) }
                });
                let line = format!(
                    "Head {}    Gaze {}    Eyes {eyes}    Check {ms}    Quality {quality}",
                    o.head.map_or("–".to_string(), |h| format!("{:.0}°  {:.0}°", h[0], h[1])),
                    deg(o.gaze_deg)
                );
                r.add(egui::Label::new(RichText::new(line).size(12.5).color(theme::TEXT)).truncate());
                r.add(egui::Label::new(RichText::new(format!("Why  {}", o.why.as_deref().unwrap_or(""))).size(12.0).color(theme::MUTED)).truncate());
            }
            None => {
                r.add(egui::Label::new(RichText::new("Frames stay in memory and are never saved.").size(12.0).color(theme::MUTED)).truncate());
            }
        }
    }

    fn draw_overlay(&mut self, p: &egui::Painter, img: Rect, o: &Overlay) {
        let at = |x: f32, y: f32| pos2(img.left() + (1.0 - x) * img.width(), img.top() + y * img.height());
        let soft = Color32::from_rgba_unmultiplied(155, 176, 240, 190);
        for &[x, y] in &o.landmarks {
            p.circle_filled(at(x, y), 1.2, Color32::from_rgba_unmultiplied(155, 176, 240, 70));
        }
        let mut irises = Vec::new();
        for e in &o.eyes {
            if e.contour.len() > 2 {
                let mut pts: Vec<_> = e.contour.iter().map(|&[x, y]| at(x, y)).collect();
                pts.push(pts[0]);
                p.add(egui::Shape::line(pts, Stroke::new(1.4, soft)));
            }
            let c = at(e.iris[0], e.iris[1]);
            let r = (e.iris_r * img.width()).max(2.5);
            p.circle_filled(c, r * 2.2, theme::GAZE.gamma_multiply(0.18));
            p.circle_stroke(c, r, Stroke::new(1.6, theme::GAZE));
            p.circle_filled(c, (r * 0.35).max(1.5), theme::TEXT);
            irises.push(c);
        }
        // The gaze arrow glides; the rest snaps to the frame it was measured on.
        if let (Some(g), false) = (o.gaze, irises.is_empty()) {
            let prev = self.dash.gaze.unwrap_or(g);
            let k = 0.5;
            let g = [prev[0] + (g[0] - prev[0]) * k, prev[1] + (g[1] - prev[1]) * k];
            self.dash.gaze = Some(g);
            let c = irises.iter().fold(egui::Vec2::ZERO, |a, p| a + p.to_vec2()) / irises.len() as f32;
            let len = o.face.map_or(120.0, |f| f[2] * img.width()) * 0.9;
            let tip = pos2(c.x - g[0] * len, c.y + g[1] * len);
            p.line_segment([c.to_pos2(), tip], Stroke::new(3.0, theme::GAZE.gamma_multiply(0.8)));
        }
    }

    // ------------------------------------------------------------ history heatmap

    /// The year's pomodoro heatmap, its cells sized to the card's width.
    fn history_card(&mut self, ui: &mut Ui, rect: Rect) {
        let today = crate::config::days_since_epoch_today();
        let by_day: std::collections::HashMap<&str, &crate::tasks::DayHistory> = self.tasks.history.iter().map(|d| (d.date.as_str(), d)).collect();
        // Monday 52 weeks back; day 0 (1970-01-01) was a Thursday.
        let weekday = |z: i64| (z + 3).rem_euclid(7); // 0 = Monday
        let start = today - weekday(today) - 52 * 7;
        let mut total = 0;
        for z in start..=today {
            total += by_day.get(crate::config::civil_from_days(z).as_str()).map_or(0, |d| d.completed_focus);
        }
        let streak = self.tasks.current_streak(&crate::config::today_string());
        let mut ui = card_ui(ui, rect, 14.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("{total} pomodoro{} in the last year", if total == 1 { "" } else { "s" })).font(strong(15.0)));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                help(ui, &format!("{streak} day{} current streak", if streak == 1 { "" } else { "s" }));
            });
        });
        ui.add_space(6.0);
        let w = ui.available_width();
        let cell = heat_cell(w);
        let step = cell + 3.0;
        let (grid_rect, resp) = ui.allocate_exact_size(vec2(HEAT_LABEL_W + step * 53.0, 14.0 + step * 7.0), Sense::hover());
        let p = ui.painter();
        let grid = grid_rect.min + vec2(HEAT_LABEL_W, 14.0);
        for (row, name) in [(0, "Mon"), (2, "Wed"), (4, "Fri")] {
            p.text(pos2(grid_rect.left(), grid.y + row as f32 * step + cell / 2.0), Align2::LEFT_CENTER, name, FontId::proportional(10.5), theme::MUTED);
        }
        let levels = [theme::RAISED, theme::FOCUS.gamma_multiply(0.3), theme::FOCUS.gamma_multiply(0.5), theme::FOCUS.gamma_multiply(0.75), theme::FOCUS];
        let mut tip = None;
        let mut last_month = String::new();
        for i in 0..53 * 7 {
            let z = start + i;
            let date = crate::config::civil_from_days(z);
            let (col, rw) = ((i / 7) as f32, (i % 7) as f32);
            if &date[8..] <= "07" && date[5..7] != last_month[..] {
                last_month = date[5..7].to_string();
                const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
                let m: usize = date[5..7].parse().unwrap_or(1);
                p.text(pos2(grid.x + col * step, grid_rect.top()), Align2::LEFT_TOP, MONTHS[m - 1], FontId::proportional(10.5), theme::MUTED);
            }
            let day = by_day.get(date.as_str());
            let n = day.map_or(0, |d| d.completed_focus);
            let level = match n {
                0 => 0,
                1..=2 => 1,
                3..=4 => 2,
                5..=7 => 3,
                _ => 4,
            };
            let cell_rect = Rect::from_min_size(grid + vec2(col * step, rw * step), vec2(cell, cell));
            let future = z > today;
            p.rect_filled(cell_rect, CornerRadius::same(2), if future { levels[0].gamma_multiply(0.3) } else { levels[level] });
            if resp.hover_pos().is_some_and(|h| cell_rect.contains(h)) && !future {
                tip = Some(format!("{date} · {n} pomodoro{} · {} focus", if n == 1 { "" } else { "s" }, mins(day.map_or(0, |d| d.earned_secs))));
            }
        }
        if let Some(t) = tip {
            resp.on_hover_text_at_pointer(t);
        }
    }

    // ------------------------------------------------------------ session

    /// The strip's parts, measured: the clock and phase, the three buttons, today's numbers.
    fn strip_parts(&mut self, ui: &Ui) -> StripParts {
        use crate::pomodoro::Phase;
        let width = |s: &str, font: FontId| ui.ctx().fonts_mut(|f| f.layout_no_wrap(s.to_owned(), font, theme::TEXT).size().x);
        let focus = self.pomo.phase == Phase::Focus;
        let clock = mmss(self.pomo.remaining);
        // Reserve the widest digit for every digit, so the phase beside the clock never jitters.
        let digit = (0..10).map(|d| width(&d.to_string(), theme::display(34.0))).fold(0.0, f32::max);
        let clock_w = clock.chars().map(|ch| if ch.is_ascii_digit() { digit } else { width(&ch.to_string(), theme::display(34.0)) }).sum::<f32>().ceil();
        let phase = match self.pomo.brb {
            Some(left) if left >= 0.0 => format!("Away, back in {}", mmss(left)),
            Some(left) => format!("Away {} too long", mmss(-left)),
            None if focus && self.pomo.distracted_hold => "Focus, paused while distracted".into(),
            None if focus => "Focus".into(),
            None if self.pomo.phase == Phase::LongBreak => "Long break".into(),
            None => "Short break".into(),
        };
        let every = self.s.long_break_every.max(1);
        let mut sub = String::new();
        if focus {
            sub = format!("Round {} of {every}", self.pomo.completed_focus % every + 1);
            if self.pomo.block_added_secs > 0 {
                sub.push_str(&format!(" · +{} penalty", mins(self.pomo.block_added_secs as u64)));
            }
        }
        let text_w = width(&phase, FontId::proportional(14.0)).max(width(&sub, FontId::proportional(12.0))).ceil();
        // Buttons keep the width of their longest label, so pressing one never reflows the strip.
        let pad = 2.0 * ui.spacing().button_padding.x;
        let start_w = ["Start focus", "Start break", "Resume", "Pause"].iter().map(|t| width(t, strong(14.0))).fold(0.0, f32::max) + pad;
        let away_w = ["Step away", "I'm back"].iter().map(|t| width(t, FontId::proportional(14.0))).fold(0.0, f32::max) + pad;
        let skip_w = width("Skip", FontId::proportional(14.0)) + pad;
        let goal = self.s.daily_goal_min;
        let score = self.stats.score(goal);
        let (focus_secs, distractions) = {
            let day = self.stats.today();
            (day.focus_secs, day.distractions)
        };
        let value = |v: &str| width(v, strong(16.0));
        let label = |k: &str| width(k, FontId::proportional(11.5));
        let mut stats = vec![(format!("{} of {}", mins(focus_secs), mins(goal as u64 * 60)), "focused today")];
        stats.push((score.to_string(), "score"));
        stats.push((self.stats.clean_streak.to_string(), "clean in a row"));
        stats.push((distractions.to_string(), "distractions"));
        let stat_w = stats.iter().enumerate().map(|(i, (v, k))| value(v).max(label(k)).max(if i == 0 { GOAL_BAR } else { 0.0 }).ceil()).collect();
        StripParts {
            clock,
            clock_w,
            phase,
            sub,
            text_w,
            buttons: [start_w.ceil(), away_w.ceil(), skip_w.ceil()],
            goal_frac: (focus_secs as f32 / 60.0 / goal.max(1) as f32).min(1.0),
            stats,
            stat_w,
        }
    }

    /// The clock, the phase, start / step away / skip, and today's numbers. One row when they
    /// fit; narrower, the numbers move under the clock, then the buttons too (`plan_strip`).
    /// Every part keeps its measured width, so nothing squeezes another into wrapping.
    fn session_strip(&mut self, ui: &mut Ui, rect: Rect, parts: &StripParts) {
        use crate::pomodoro::Phase;
        self.target("session", rect);
        let mut c = card_ui(ui, rect, STRIP_PAD);
        let inner = c.max_rect();
        let plan = parts.plan(inner.width());
        let at = |(row, x): (usize, f32), w: f32| {
            let top = inner.top() + row as f32 * (STRIP_ROW + STRIP_ROW_GAP);
            Rect::from_min_size(pos2(inner.left() + x, top), vec2(w, STRIP_ROW)).intersect(inner)
        };
        let p = c.painter().clone();
        let color = if self.pomo.distracted_hold { theme::CAUTION } else { theme::TEXT };
        let clock = at(plan.clock, parts.clock_w + CLOCK_GAP + parts.text_w);
        let mid = clock.center().y;
        p.text(pos2(clock.left(), mid), Align2::LEFT_CENTER, &parts.clock, theme::display(34.0), color);
        let tx = clock.left() + parts.clock_w + CLOCK_GAP;
        if parts.sub.is_empty() {
            p.text(pos2(tx, mid), Align2::LEFT_CENTER, &parts.phase, FontId::proportional(14.0), theme::TEXT);
        } else {
            p.text(pos2(tx, mid - 8.0), Align2::LEFT_CENTER, &parts.phase, FontId::proportional(14.0), theme::TEXT);
            p.text(pos2(tx, mid + 9.0), Align2::LEFT_CENTER, &parts.sub, FontId::proportional(12.0), theme::MUTED);
        }

        let focus = self.pomo.phase == Phase::Focus;
        let mut row = c.new_child(egui::UiBuilder::new().max_rect(at(plan.buttons, parts.buttons_w())).layout(Layout::left_to_right(Align::Center)));
        row.spacing_mut().item_spacing.x = BUTTON_GAP;
        let start = if self.pomo.running {
            "Pause"
        } else if self.pomo.started {
            "Resume"
        } else if focus {
            "Start focus"
        } else {
            "Start break"
        };
        let keys = self.s.keybinds.hint(Hotkey::StartPause);
        if row.add(primary(start).min_size(vec2(parts.buttons[0], 34.0))).on_hover_text(format!("Start or pause{keys}")).clicked() {
            self.toggle_timer();
        }
        let back = self.pomo.brb.is_some() || self.alarm_active();
        let can = back || (self.pomo.running && focus);
        let brb_keys = self.s.keybinds.hint(Hotkey::Brb);
        let tip = if back { format!("Back to work{brb_keys}") } else { format!("Pause for {:.1} min without alarms{brb_keys}", self.s.brb_secs as f32 / 60.0) };
        let b = row
            .add_enabled(can, secondary(if back { "I'm back" } else { "Step away" }).min_size(vec2(parts.buttons[1], 34.0)))
            .on_hover_text(tip)
            .on_disabled_hover_text("Step away works during a running focus block");
        self.target("brb", b.rect);
        if b.clicked() {
            self.brb_or_back();
        }
        if row.add(secondary("Skip").min_size(vec2(parts.buttons[2], 34.0))).on_hover_text("Skip to the next phase").clicked() {
            self.skip_phase();
        }

        // Today's numbers, each in its own measured column: value over its label.
        for (i, (((v, k), w), spot)) in parts.stats.iter().zip(&parts.stat_w).zip(&plan.stats).enumerate() {
            let r = at(*spot, *w);
            let mid = r.center().y;
            if i == 0 {
                p.text(pos2(r.left(), mid - 11.0), Align2::LEFT_CENTER, v, strong(16.0), theme::TEXT);
                let bar = Rect::from_min_size(pos2(r.left(), mid + 1.0), vec2(GOAL_BAR, 4.0));
                p.rect_filled(bar, CornerRadius::same(2), theme::RAISED);
                p.rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * parts.goal_frac, bar.height())), CornerRadius::same(2), theme::FOCUS);
                p.text(pos2(r.left(), mid + 14.0), Align2::LEFT_CENTER, *k, FontId::proportional(11.5), theme::MUTED);
            } else {
                p.text(pos2(r.left(), mid - 8.0), Align2::LEFT_CENTER, v, strong(16.0), theme::TEXT);
                p.text(pos2(r.left(), mid + 11.0), Align2::LEFT_CENTER, *k, FontId::proportional(11.5), theme::MUTED);
            }
        }
    }

    /// Today's tasks: the add row fixed on top, the list (and what's done today) scrolling below.
    fn tasks_card(&mut self, ui: &mut Ui, rect: Rect) {
        let mut ui = card_ui(ui, rect, 14.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Today’s tasks").font(strong(15.0)));
            ui.add(egui::Label::new(RichText::new("One stays active through each focus block").size(12.0).color(theme::MUTED)).truncate());
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let field = ui.add(egui::TextEdit::singleline(&mut self.dash.task_title).hint_text("Add a task…").char_limit(160).desired_width((ui.available_width() - 150.0).max(80.0)));
            ui.label(RichText::new("Est.").size(12.5).color(theme::MUTED)).on_hover_text("Estimate, in pomodoros");
            ui.add(egui::DragValue::new(&mut self.dash.task_estimate).range(1..=99).speed(0.1));
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if ui.add(secondary("Add")).clicked() || enter {
                if self.tasks.add_task(&self.dash.task_title, self.dash.task_estimate.max(1), crate::tasks::now_secs()).is_some() {
                    self.tasks.save();
                    self.dash.task_title.clear();
                }
                if enter {
                    field.request_focus();
                }
            }
        });
        ui.add_space(6.0);
        let open: Vec<crate::tasks::Task> = self.tasks.tasks.iter().filter(|t| t.done_at.is_none()).cloned().collect();
        let today = crate::config::today_string();
        let done: Vec<crate::tasks::Task> = self.tasks.tasks.iter().filter(|t| t.done_at.is_some_and(|d| crate::config::local_day_of(d) == today)).cloned().collect();
        let active = self.tasks.active_task;
        egui::ScrollArea::vertical().id_salt("task-list").auto_shrink([false; 2]).show(&mut ui, |ui| {
            if open.is_empty() {
                help(ui, "Add the first thing you want to finish.");
            }
            let n = open.len();
            for (i, t) in open.iter().enumerate() {
                self.task_row(ui, t, Some(t.id) == active, i, n);
            }
            ui.add_space(2.0);
            egui::CollapsingHeader::new(RichText::new(format!("Done today  {}", done.len())).size(13.0).color(theme::MUTED)).id_salt("done-today").show(ui, |ui| {
                if done.is_empty() {
                    help(ui, "Nothing checked off yet.");
                }
                for t in &done {
                    ui.horizontal(|ui| {
                        ui.add(egui::Label::new(RichText::new(&t.title).strikethrough().color(theme::MUTED)).truncate());
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if mark_button(ui, Mark::Cross, false, "Delete task").clicked() {
                                self.tasks.delete_task(t.id);
                                self.tasks.save();
                            }
                            ui.label(RichText::new(format!("{}/{} pomodoros", t.actual, t.estimate)).size(12.0).color(theme::MUTED));
                        });
                    });
                }
            });
        });
    }

    /// One open task: done, its title (click to rename) over its pomodoros, then its controls.
    fn task_row(&mut self, ui: &mut Ui, t: &crate::tasks::Task, is_active: bool, i: usize, n: usize) {
        egui::Frame::new()
            .fill(if is_active { theme::RAISED } else { Color32::TRANSPARENT })
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::symmetric(6, 4))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    if mark_button(ui, Mark::Check, false, "Mark done").clicked() {
                        self.complete_task_now(t.id);
                    }
                    // The controls take a fixed width on the right; the title gets the rest.
                    let mut clicked = None;
                    let title_w = (ui.available_width() - 6.0 * 26.0 - 24.0).max(60.0);
                    ui.vertical(|ui| {
                        ui.set_width(title_w);
                        ui.spacing_mut().item_spacing.y = 1.0;
                        match &mut self.dash.editing {
                            Some((id, text, start)) if *id == t.id => {
                                if rename_field(ui, text, title_w, start) {
                                    clicked = Some("rename");
                                }
                            }
                            _ => {
                                let r = ui.add(egui::Label::new(RichText::new(&t.title).size(14.0)).truncate().sense(Sense::click())).on_hover_text("Click to rename");
                                if r.clicked() {
                                    self.dash.editing = Some((t.id, t.title.clone(), true));
                                }
                            }
                        }
                        ui.horizontal(|ui| {
                            pomodoro_dots(ui, t.actual, t.estimate);
                            ui.label(RichText::new(format!("{}/{} · {} distractions", t.actual, t.estimate, t.distractions)).size(11.5).color(theme::MUTED));
                        });
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        if mark_button(ui, Mark::Cross, false, "Delete").clicked() {
                            clicked = Some("delete");
                        }
                        if mark_button(ui, Mark::Plus, false, "Increase the estimate").clicked() {
                            clicked = Some("more");
                        }
                        ui.label(RichText::new(t.estimate.to_string()).font(strong(13.0)));
                        if mark_button(ui, Mark::Minus, false, "Decrease the estimate").clicked() {
                            clicked = Some("less");
                        }
                        if i + 1 < n && mark_button(ui, Mark::Down, false, "Move down").clicked() {
                            clicked = Some("down");
                        }
                        if i > 0 && mark_button(ui, Mark::Up, false, "Move up").clicked() {
                            clicked = Some("up");
                        }
                        if mark_button(ui, Mark::Dot, is_active, if is_active { "Active" } else { "Make active" }).clicked() {
                            clicked = Some("active");
                        }
                    });
                    let changed = match clicked {
                        Some("rename") => {
                            let (id, text, _) = self.dash.editing.take().unwrap();
                            self.tasks.rename_task(id, &text)
                        }
                        Some("delete") => self.tasks.delete_task(t.id),
                        Some("more") => self.tasks.set_estimate(t.id, t.estimate + 1),
                        Some("less") => self.tasks.set_estimate(t.id, t.estimate.saturating_sub(1)),
                        Some("down") => self.tasks.move_task(t.id, 1),
                        Some("up") => self.tasks.move_task(t.id, -1),
                        Some("active") => self.tasks.set_active(t.id),
                        _ => false,
                    };
                    if changed {
                        self.tasks.save();
                    }
                });
            });
    }

    /// Side ideas: the add row fixed on top, the list scrolling below.
    fn ideas_card(&mut self, ui: &mut Ui, rect: Rect) {
        let mut ui = card_ui(ui, rect, 14.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Side ideas").font(strong(15.0)));
            ui.add(egui::Label::new(RichText::new("Park it now, revisit it after studying").size(12.0).color(theme::MUTED)).truncate());
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let field = ui.add(egui::TextEdit::singleline(&mut self.dash.idea_title).hint_text("Something to look up…").char_limit(160).desired_width((ui.available_width() - 60.0).max(80.0)));
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if ui.add(secondary("Add")).clicked() || enter {
                if self.tasks.add_idea(&self.dash.idea_title, crate::tasks::now_secs()).is_some() {
                    self.tasks.save();
                    self.dash.idea_title.clear();
                }
                if enter {
                    field.request_focus();
                }
            }
        });
        ui.add_space(6.0);
        let ideas: Vec<(u64, String, bool)> = self.tasks.ideas.iter().map(|i| (i.id, i.title.clone(), i.done)).collect();
        egui::ScrollArea::vertical().id_salt("idea-list").auto_shrink([false; 2]).show(&mut ui, |ui| {
            if ideas.is_empty() {
                help(ui, "Ideas can wait here without interrupting the block.");
            }
            for (id, title, done) in ideas {
                ui.horizontal(|ui| {
                    let mut checked = done;
                    if ui.checkbox(&mut checked, "").on_hover_text(if done { "Reopen" } else { "Check off" }).changed() {
                        self.tasks.toggle_idea(id);
                        self.tasks.save();
                    }
                    let text = RichText::new(&title).size(14.0);
                    let w = (ui.available_width() - 30.0).max(40.0);
                    ui.add_sized([w, 24.0], egui::Label::new(if done { text.strikethrough().color(theme::MUTED) } else { text }).truncate());
                    if mark_button(ui, Mark::Cross, false, "Delete idea").clicked() {
                        self.tasks.delete_idea(id);
                        self.tasks.save();
                    }
                });
            }
        });
    }

    // ------------------------------------------------------------ settings

    /// Settings, in place of the home view: every section listed down the side (wrapped rows
    /// above the content when narrow), the section's settings scrolling on the right.
    fn settings_view(&mut self, ui: &mut Ui, sec: Section) {
        let r = ui.max_rect();
        let mut c = card_ui(ui, r, 0.0);
        let inner = r.shrink2(vec2(18.0, 12.0));
        let title = Rect::from_min_size(inner.min, vec2(inner.width(), 34.0));
        let mut t = c.new_child(egui::UiBuilder::new().max_rect(title).layout(Layout::left_to_right(Align::Center)));
        t.label(RichText::new("Settings").font(strong(20.0)));
        t.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.add(secondary("Done")).on_hover_text("Back to the main view (Esc)").clicked() {
                self.end_recording();
                self.dash.settings = None;
            }
        });
        let below = Rect::from_min_max(pos2(inner.left(), title.bottom() + 8.0), inner.max);
        let nav_button = |ui: &mut Ui, s: Section, on: bool, w: f32| {
            let b = egui::Button::new(RichText::new(s.title()).size(14.0).color(if on { theme::TEXT } else { theme::MUTED }))
                .fill(if on { theme::RAISED } else { Color32::TRANSPARENT })
                .min_size(vec2(w, 32.0));
            ui.add(b)
        };
        let mut pick = None;
        let body = if below.width() >= 620.0 {
            let nav = Rect::from_min_size(below.min, vec2(150.0, below.height()));
            let mut n = c.new_child(egui::UiBuilder::new().max_rect(nav).layout(Layout::top_down_justified(Align::Min)));
            n.spacing_mut().item_spacing.y = 4.0;
            for s in Section::ALL {
                if nav_button(&mut n, s, s == sec, 150.0).clicked() {
                    pick = Some(s);
                }
            }
            c.painter().vline(nav.right() + 12.0, below.y_range(), Stroke::new(1.0, theme::LINE));
            Rect::from_min_max(pos2(nav.right() + 24.0, below.top()), below.max)
        } else {
            let mut n = c.new_child(egui::UiBuilder::new().max_rect(below).layout(Layout::left_to_right(Align::Min).with_main_wrap(true)));
            n.spacing_mut().item_spacing = vec2(4.0, 4.0);
            for s in Section::ALL {
                if nav_button(&mut n, s, s == sec, 0.0).clicked() {
                    pick = Some(s);
                }
            }
            let used = n.min_rect().bottom();
            c.painter().hline(below.x_range(), used + 6.0, Stroke::new(1.0, theme::LINE));
            Rect::from_min_max(pos2(below.left(), used + 12.0), below.max)
        };
        let mut b = c.new_child(egui::UiBuilder::new().max_rect(body).layout(Layout::top_down(Align::Min)));
        b.set_clip_rect(body.expand(2.0));
        egui::ScrollArea::vertical().id_salt(("settings-body", sec as u8)).auto_shrink([false; 2]).show(&mut b, |ui| {
            ui.set_max_width(ui.available_width().min(760.0) - 12.0);
            match sec {
                Section::Session => self.sec_session(ui),
                Section::Camera => self.sec_camera(ui),
                Section::Sites => self.sec_sites(ui),
                Section::Phone => self.sec_phone(ui),
                Section::Penalties => self.sec_penalties(ui),
                Section::Alerts => self.sec_alerts(ui),
                Section::Pill => self.sec_pill(ui),
                Section::Keys => self.sec_keys(ui),
            }
            ui.add_space(12.0);
        });
        if let Some(s) = pick {
            self.end_recording();
            self.dash.settings = Some(s);
        }
    }

    fn group(ui: &mut Ui, title: &str, text: &str, add: impl FnOnce(&mut Ui)) {
        ui.add_space(10.0);
        if !title.is_empty() {
            heading(ui, title);
        }
        if !text.is_empty() {
            ui.add(egui::Label::new(RichText::new(text).size(12.5).color(theme::MUTED)).wrap());
        }
        ui.add_space(4.0);
        add(ui);
        ui.add_space(8.0);
        ui.separator();
    }

    fn sec_session(&mut self, ui: &mut Ui) {
        let s = &mut self.s;
        Self::group(ui, "Focus blocks", "New lengths apply from the next block.", |ui| {
            num(ui, "Focus", "", &mut s.focus_min, 1, 240, "min");
            num(ui, "Short break", "", &mut s.short_break_min, 1, 60, "min");
            num(ui, "Long break", "", &mut s.long_break_min, 1, 120, "min");
            num(ui, "Long break after", "", &mut s.long_break_every, 1, 12, "blocks");
            switch(ui, "Start breaks on their own", "", &mut s.auto_start_breaks);
            switch(ui, "Start the next focus block on its own", "", &mut s.auto_start_focus);
            num(ui, "Daily goal", "", &mut s.daily_goal_min, 10, 900, "min");
        });
        let keys = s.keybinds.get(Hotkey::Brb).map(|b| format!("{} or ", b.label())).unwrap_or_default();
        Self::group(ui, "Stepping away", &format!("{keys}“Step away” pauses everything without alarms. Come back in time or the alarm rings."), |ui| {
            num(ui, "Time allowed", "", &mut s.brb_secs, 15, 1800, "sec");
            switch(ui, "Resume when the camera sees me working again", "", &mut s.brb_auto_resume);
        });
        if ui.add(secondary("Reset timer")).clicked() {
            self.reset_timer();
        }
    }

    fn sec_camera(&mut self, ui: &mut Ui) {
        let camera = self.camera_in_use();
        // A summary of each position (counts, gains, score), not a copy of its sample clouds.
        let slots = self.s.camera_slots(camera.as_deref());
        let mine: Vec<&crate::config::Calibration> = slots.iter().map(|&k| &self.s.calibrations[k]).collect();
        let names = crate::config::position_names(mine.iter().copied());
        let cals: Vec<([usize; 3], Option<f32>, Option<f32>, Option<f32>)> = mine
            .iter()
            .map(|c| {
                let map = c.map.as_ref();
                (
                    [c.screen_samples.len(), c.book_samples.len(), c.away_samples.len()],
                    map.filter(|m| m.yaw_fitted).map(|m| m.yaw_gain),
                    map.filter(|m| m.pitch_fitted).map(|m| m.pitch_gain),
                    c.score.as_ref().map(|s| s.score),
                )
            })
            .collect();
        let mut forget = None;
        Self::group(ui, "Calibration", "Teach LockIn your screen, your book and looking away, sitting up and leaning back, then a short check it scores itself on: one ball tour, about 90 seconds. Redo it if you move the laptop. Check tracking runs the same tour without saving and shows how reliably each look reads.", |ui| {
            if cals.is_empty() {
                help(ui, "Not calibrated yet: LockIn goes by head pose.");
            }
            for (i, ((counts, gain, pitch, score), name)) in cals.iter().zip(&names).enumerate() {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(*name).font(strong(14.0)));
                    let n = |v: usize, t: &str| RichText::new(format!("{t} {}", if v > 0 { v.to_string() } else { "–".into() })).size(12.5).color(if v > 0 { theme::FOCUS } else { theme::MUTED });
                    ui.label(n(counts[0], "Screen"));
                    ui.label(n(counts[1], "Book"));
                    ui.label(n(counts[2], "Away"));
                    let g = |v: Option<f32>| v.map_or("–".into(), |v| format!("{v:.2}"));
                    if gain.is_some() || pitch.is_some() {
                        ui.label(RichText::new(format!("eye gain {} / {}", g(*gain), g(*pitch))).size(12.5).color(theme::MUTED))
                            .on_hover_text("How far your eyes turn back while your head turns and tips (from the head-turn and head-tip steps)");
                    }
                    if let Some(sc) = score {
                        ui.label(RichText::new(format!("check {}", pct(*sc))).size(12.5).color(theme::MUTED));
                    }
                    if ui.small_button("Forget").clicked() {
                        forget = Some(i);
                    }
                });
            }
            let anchor = match &self.anchor {
                None => None,
                Some(Err(e)) => Some(format!("Last re-centring: {e}")),
                Some(Ok(a)) if a.recalibrate => Some("Last re-centring read your eyes too far from the centre ball to nudge: calibrate again.".into()),
                Some(Ok(a)) => Some(format!(
                    "Last re-centring: tracking shifted {} of the screen {} and {} {}.",
                    pct(a.drift[0]),
                    if a.drift[0] < 0.0 { "left" } else { "right" },
                    pct(a.drift[1]),
                    if a.drift[1] < 0.0 { "up" } else { "down" }
                )),
            };
            if let Some(a) = anchor {
                help(ui, &a);
            }
            ui.horizontal_wrapped(|ui| {
                if ui.add(primary(if cals.is_empty() { "Calibrate" } else { "Calibrate again" })).clicked() {
                    self.dash.settings = None;
                    self.dash.modal = Some(Modal::Calibrate);
                    self.dash.cal_from = None;
                }
                if ui.add(secondary("Check tracking")).clicked() {
                    self.dash.settings = None;
                    self.dash.modal = Some(Modal::Check);
                    self.dash.check_from = None;
                }
                if ui.add(secondary("Forget all")).clicked() {
                    if let Some(camera) = &camera {
                        self.s.forget_calibrations(camera);
                        self.send_calibrations();
                        self.dash.toast("Calibration cleared");
                    }
                }
            });
        });
        if let Some(i) = forget {
            let slots = self.s.camera_slots(camera.as_deref());
            if let Some(&k) = slots.get(i) {
                self.s.calibrations.remove(k);
                self.send_calibrations();
                self.dash.toast("Position forgotten");
            }
        }
        Self::group(ui, "Camera", "", |ui| {
            row(ui, "Camera in use", "", |ui| self.camera_picker(ui, "settings-camera"));
        });
        let s = &mut self.s;
        Self::group(ui, "How it decides", "LockIn maps where your eyes land on the monitor from your calibration (head turn and distance taken out), then checks the screen and your book region. It says “Checking…” instead of guessing when the picture is too dark, the eyes too small or the tracking unsteady, and needs consistent looks before “away”.", |ui| {
            switch(ui, "Looking down counts as my book", "Any look below the screen is the book or desk, never looking away, whichever way your head turns. A phone the camera can see is still caught by the phone check.", &mut s.down_is_book);
            switch(ui, "Re-centre tracking when a focus block starts", "The ball shows at the screen centre for two seconds; LockIn nudges its screen map to where your eyes read, or asks you to calibrate again if they read far off.", &mut s.recentre_each_block);
        });
        Self::group(ui, "When to check", "", |ui| {
            switch(ui, "Use the camera during focus blocks", "", &mut s.camera_enabled);
            row(ui, "How often", "", |ui| choice(ui, "camera-mode", &mut s.camera_mode, &[(CameraMode::Interval, "Every few seconds (saves power)"), (CameraMode::Always, "Continuously, 2 per second")]));
            num(ui, "Check every", "", &mut s.check_interval_secs, 1, 30, "sec");
            switch(ui, "Hide the camera picture", "Only the tracking lines show here, handy when sharing your screen", &mut s.hide_camera_image);
            switch(ui, "Show the full face mesh", "Off, the preview draws only your eyes and where they point", &mut s.preview_mesh);
            help(ui, "Frames stay in memory and are never saved. The camera turns off during breaks.");
        });
        Self::group(ui, "When to alert", "", |ui| {
            num(ui, "Away from the desk for", "", &mut s.absent_secs, 5, 600, "sec");
            num(ui, "Looking away for", "", &mut s.away_secs, 5, 600, "sec");
            num(ui, "Leaning back to think for", "Looking away while sitting back from the screen gets this longer allowance", &mut s.think_secs, 5, 600, "sec");
            num(ui, "On the screen for", "Then the open site is checked against your lists", &mut s.screen_secs, 10, 3600, "sec");
            switch(ui, "Look for a phone while my head is down", "First check a few seconds into each time you look down, then every so often", &mut s.phone_detection);
            num(ui, "Then check every", "", &mut s.phone_check_secs, 10, 600, "sec");
            switch(ui, "Nudge me when I lean into the screen", "", &mut s.posture_hints);
        });
    }

    fn site_list(&mut self, ui: &mut Ui, which: usize, placeholder: &str) {
        let list = match which {
            0 => &mut self.s.blocked_sites,
            1 => &mut self.s.ask_sites,
            _ => &mut self.s.allowed_sites,
        };
        ui.horizontal_wrapped(|ui| {
            if list.is_empty() {
                help(ui, "Nothing here yet.");
            }
            let mut remove = None;
            for (i, d) in list.iter().enumerate() {
                egui::Frame::new().fill(theme::RAISED).corner_radius(CornerRadius::same(255)).inner_margin(Margin::symmetric(10, 3)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(d).size(13.0));
                        if ui.add(egui::Button::new(RichText::new("×").size(13.0)).frame(false)).on_hover_text(format!("Remove {d}")).clicked() {
                            remove = Some(i);
                        }
                    });
                });
            }
            if let Some(i) = remove {
                list.remove(i);
            }
        });
        ui.horizontal(|ui| {
            let input = &mut self.dash.list_input[which];
            let field = ui.add(egui::TextEdit::singleline(input).hint_text(placeholder).desired_width(ui.available_width() - 70.0));
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if ui.add(secondary("Add")).clicked() || enter {
                let v = normalize_site(input);
                if !v.is_empty() && !list.contains(&v) {
                    list.push(v);
                }
                input.clear();
            }
        });
    }

    fn sec_sites(&mut self, ui: &mut Ui) {
        Self::group(ui, "Blocked", "First visit shows a warning. The next one, or staying too long, rings the alarm. App names like discord.exe work too.", |ui| {
            self.site_list(ui, 0, "x.com or discord.exe");
            num(ui, "Alarm on visit", "", &mut self.s.strikes_before_alarm, 1, 10, "");
            num(ui, "Alarm anyway after staying", "", &mut self.s.blocked_dwell_secs, 5, 600, "sec");
        });
        Self::group(ui, "Ask me first", "Sites that can be study or distraction. LockIn asks once per session.", |ui| self.site_list(ui, 1, "youtube.com"));
        Self::group(ui, "Always fine", "", |ui| self.site_list(ui, 2, "notion.so"));
        Self::group(ui, "", "", |ui| switch(ui, "Watch the active app and tab during focus blocks", "Only the app name, window title and address bar are read", &mut self.s.screen_enabled));
    }

    fn sec_phone(&mut self, ui: &mut Ui) {
        Self::group(ui, "Phone link", "Your phone asks LockIn when a distracting app opens, through an iPhone Shortcuts automation or MacroDroid on Android. During a focus block LockIn answers “block”: the phone goes to its home screen, and it counts like a blocked site (a warning, then the alarm). Phone and laptop must be on the same Wi-Fi; nothing leaves your network.", |ui| {
            switch(ui, "Answer my phone", "Windows asks once to let LockIn on private networks", &mut self.s.phone_link);
            let mut port = self.s.phone_link_port as u32;
            num(ui, "Port", "", &mut port, 1024, 65535, "");
            self.s.phone_link_port = port as u16;
            if !self.s.phone_link {
                help(ui, "Off. Turn it on for the address and a QR code to scan with your phone.");
                return;
            }
            let Some(info) = self.phone_info() else {
                help(ui, self.phone.error.as_deref().unwrap_or("Starting…"));
                return;
            };
            let (bases, qr) = info;
            let Some(base) = bases.first() else {
                help(ui, "This PC isn't on a local network LockIn can find. Connect it to your Wi-Fi.");
                return;
            };
            if let Some((side, dark)) = qr {
                let m = 4.0;
                let (rect, _) = ui.allocate_exact_size(vec2((side as f32 + 8.0) * m, (side as f32 + 8.0) * m), Sense::hover());
                ui.painter().rect_filled(rect, CornerRadius::same(8), Color32::WHITE);
                for (i, d) in dark.iter().enumerate() {
                    if *d {
                        let (x, y) = ((i % side) as f32, (i / side) as f32);
                        ui.painter().rect_filled(Rect::from_min_size(rect.min + vec2((x + 4.0) * m, (y + 4.0) * m), vec2(m, m)), CornerRadius::ZERO, Color32::BLACK);
                    }
                }
            }
            help(ui, "Scan it with your phone's camera. It opens a page with this address to paste and the steps for Shortcuts and MacroDroid.");
            let url = format!("{base}/phone?app=Instagram&key={}", self.s.phone_link_key);
            ui.horizontal(|ui| {
                let mut shown = url.clone();
                ui.add(egui::TextEdit::singleline(&mut shown).desired_width(ui.available_width() - 70.0));
                if ui.add(secondary("Copy")).clicked() {
                    ui.ctx().copy_text(url.clone());
                    self.dash.toast("Address copied");
                }
            });
            if bases.len() > 1 {
                help(ui, &format!("This PC's other addresses: {}", bases[1..].join(", ")));
            }
            row(ui, "Pairing key", "Every request carries it; a new key cuts off phones set up with the old one", |ui| {
                if ui.add(secondary("New key")).clicked() {
                    self.s.phone_link_key = crate::phone::new_key();
                    self.sync_phone_link();
                    self.dash.toast("New key: set your phone up again with the new address");
                }
                ui.label(RichText::new(&self.s.phone_link_key).monospace());
            });
        });
    }

    fn sec_penalties(&mut self, ui: &mut Ui) {
        let s = &mut self.s;
        Self::group(ui, "Extra time", "", |ui| {
            switch(ui, "Add time to the focus block", "", &mut s.penalty_add_time);
            num(ui, "Per distraction", "", &mut s.penalty_add_secs, 10, 900, "sec");
            switch(ui, "Double it each time in the same block", "", &mut s.penalty_escalate);
            num(ui, "At most per block", "", &mut s.penalty_max_add_secs, 10, 3600, "sec");
        });
        Self::group(ui, "Other penalties", "", |ui| {
            switch(ui, "Pause the timer until I'm back", "", &mut s.penalty_pause_timer);
            switch(ui, "Take points off today's score", "", &mut s.penalty_score);
            num(ui, "Points", "", &mut s.penalty_score_points, 1, 50, "");
            switch(ui, "Reset the clean-block streak", "", &mut s.penalty_reset_streak);
            switch(ui, "Count a late return from a pause", "", &mut s.penalty_brb_overdue);
        });
    }

    fn sec_alerts(&mut self, ui: &mut Ui) {
        let files = crate::memes::media_files(&self.media_dir(), &["mp3", "wav"]);
        let mut sounds: Vec<(Sound, String)> = crate::audio::BUILTINS.iter().map(|b| (Sound::Builtin(b.to_string()), b.to_string())).collect();
        sounds.extend(files.into_iter().map(|p| (Sound::File(p.clone()), p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())));
        let mut test = false;
        let mut stop = false;
        Self::group(ui, "Sound", "", |ui| {
            row(ui, "Alarm", "", |ui| {
                let opts: Vec<(Sound, &str)> = sounds.iter().map(|(s, n)| (s.clone(), n.as_str())).collect();
                choice(ui, "sound", &mut self.s.sound, &opts);
            });
            row(ui, "Volume", "", |ui| {
                ui.add(egui::Slider::new(&mut self.s.volume, 0.0..=1.0).show_value(false));
            });
            switch(ui, "Keep ringing until I'm back", "", &mut self.s.alarm_loop);
            switch(ui, "Soft chime for warnings and questions", "", &mut self.s.warn_sound);
            ui.horizontal(|ui| {
                test = ui.add(secondary("Play")).clicked();
                stop = ui.add(secondary("Stop")).clicked();
            });
        });
        if test {
            let _ = self.audio.send(crate::audio::Cmd::Alarm { sound: self.s.sound.clone(), volume: self.s.volume, looping: false });
        }
        if stop {
            let _ = self.audio.send(crate::audio::Cmd::Stop);
        }
        let mut example = false;
        let mut folder = false;
        Self::group(ui, "Picture", "", |ui| {
            row(ui, "On alerts", "", |ui| {
                let mut opts: Vec<(Meme, &str)> = vec![(Meme::Random, "A cat that fits the moment")];
                opts.extend(crate::memes::BUILTINS.iter().map(|b| (Meme::Builtin(b.to_string()), *b)));
                opts.push((Meme::UserFolder, "From my memes folder"));
                opts.push((Meme::Off, "No picture"));
                choice(ui, "meme", &mut self.s.meme, &opts);
            });
            ui.horizontal_wrapped(|ui| {
                example = ui.add(secondary("Show an example")).clicked();
                folder = ui.add(secondary("Open my memes folder")).clicked();
            });
            help(ui, "Drop GIF, PNG or JPG pictures and MP3 or WAV sounds into that folder.");
        });
        if example {
            let ctx = ui.ctx().clone();
            self.preview_alert(&ctx);
            self.dash.toast("Example alert shown");
        }
        if folder {
            let dir = self.media_dir();
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::process::Command::new("explorer").arg(&dir).spawn();
        }
        Self::group(ui, "", "", |ui| switch(ui, "Brainrot wording", "Alerts get a lot less polite", &mut self.s.brainrot));
    }

    fn sec_pill(&mut self, ui: &mut Ui) {
        let mut home = false;
        let mut calc = false;
        let hint = self.s.keybinds.get(Hotkey::ClickThrough).map(|b| format!("Turn off with {}. ", b.label())).unwrap_or_default();
        let s = &mut self.s;
        Self::group(ui, "Look", "", |ui| {
            row(ui, "Theme", "", |ui| choice(ui, "pill-theme", &mut s.pill_theme, &[(PillTheme::Slate, "Slate"), (PillTheme::Midnight, "Midnight"), (PillTheme::Glass, "Glass")]));
            row(ui, "Opacity", "It turns fully visible while your mouse is over it", |ui| {
                ui.add(egui::Slider::new(&mut s.pill_opacity, 0.3..=1.0).show_value(false));
            });
            switch(ui, "Glow effects", "A soft glow on the bar and ball, and a brief glow around the screen edge when the timer starts or the phase changes", &mut s.glow_effects);
        });
        Self::group(ui, "Ball", "When idle the bar folds into a ball. Drag the ball or the bar anywhere on the screen; rest the mouse on the ball or click it to open the bar. It turns red on a blocked site or alarm.", |ui| {
            switch(ui, "Fold into a ball when idle", "It opens again under the mouse or for an alert", &mut s.pill_fold);
            switch(ui, "Clock around the ball", "A ring that fills as the block runs, with a hand at its end", &mut s.pill_clock);
            switch(ui, "Ball shows where you look", "During focus: blue on the screen, green on the book, amber looking away. Off, it stays blue", &mut s.ball_gaze_colors);
            num(ui, "Fold after", "", &mut s.pill_fold_secs, 2, 120, "sec");
        });
        Self::group(ui, "Behaviour", "", |ui| {
            switch(ui, "Clicks pass through the timer bar", &format!("{hint}Always off again when LockIn starts"), &mut s.overlay_click_through);
            ui.horizontal_wrapped(|ui| {
                home = ui.add(secondary("Move the timer bar back to the top")).clicked();
                calc = ui.add(secondary("Open the calculator")).clicked();
            });
        });
        if home {
            self.s.overlay_pos = None;
        }
        if calc {
            self.calc_open = true;
            self.calc_min = false;
            self.calc.open();
        }
    }

    fn sec_keys(&mut self, ui: &mut Ui) {
        let taken = hotkeys::taken();
        let mut start = None;
        let mut defaults = false;
        let mut quit = false;
        Self::group(ui, "Shortcuts", "They work anywhere in Windows. Click one, then press the keys, scroll the wheel, or press the middle or a side button (Mouse 4 / 5). Esc cancels, Backspace removes it.", |ui| {
            for (hk, _, label) in hotkeys::ALL {
                let hint = if taken.contains(&hk) { "Another app already uses this shortcut" } else { "" };
                row(ui, label, hint, |ui| {
                    let text = match (self.dash.recording, self.dash.saved) {
                        (Some((h, _)), _) if h == hk => self.dash.rec_hint.unwrap_or("Press a shortcut…").to_string(),
                        (_, Some((h, at))) if h == hk && at.elapsed().as_secs_f32() < 0.8 => "Saved".into(),
                        _ => self.s.keybinds.get(hk).map_or("Not set".into(), |b| b.label()),
                    };
                    let recording = self.dash.recording.is_some_and(|(h, _)| h == hk);
                    let b = egui::Button::new(RichText::new(text).size(13.5).color(if recording { theme::GAZE } else { theme::TEXT }))
                        .fill(theme::RAISED)
                        .stroke(if recording { Stroke::new(1.5, theme::GAZE) } else { Stroke::NONE })
                        .min_size(vec2(150.0, 32.0));
                    if ui.add(b).clicked() {
                        start = Some(hk);
                    }
                });
            }
            help(ui, "A bare wheel or side button stops doing its usual job everywhere while bound; hold Ctrl or Alt with it to keep both. Unbound buttons always reach other apps.");
            defaults = ui.add(secondary("Restore the defaults")).clicked();
        });
        if let Some(hk) = start {
            self.end_recording();
            self.dash.recording = Some((hk, hotkeys::captured().0));
            self.dash.rec_hint = None;
            hotkeys::pause(true);
        }
        if defaults {
            self.end_recording();
            self.s.keybinds = Default::default();
        }
        let startup_error = self.startup_error.clone();
        Self::group(ui, "Windows", "", |ui| {
            switch(ui, "Start LockIn when I sign in", "Starts the copy of LockIn you opened last, so a newer build takes over by itself", &mut self.s.launch_at_startup);
            if let Some(e) = startup_error {
                ui.label(RichText::new(e).size(12.5).color(theme::ALERT));
            }
            help(ui, "LockIn stays in the notification area, not on the taskbar. Closing or minimising this window tucks it away there.");
        });
        Self::group(ui, "", "", |ui| quit = ui.add(secondary("Quit LockIn")).clicked());
        if quit {
            self.shutdown();
            std::process::exit(0);
        }
    }

    fn end_recording(&mut self) {
        self.dash.stop_recording();
    }

    /// Store `binding` for the action being recorded; one shortcut does one thing.
    fn commit_binding(&mut self, binding: Option<Binding>) {
        let Some((hk, _)) = self.dash.recording else { return };
        let mut k = self.s.keybinds.clone();
        if let Some(b) = binding {
            for (other, _, _) in hotkeys::ALL {
                if other != hk && k.get(other) == Some(b) {
                    set_bind(&mut k, other, None);
                }
            }
        }
        set_bind(&mut k, hk, binding);
        self.s.keybinds = k;
        self.dash.saved = Some((hk, Instant::now()));
        self.end_recording();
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

    /// The phone link's addresses and setup QR code (refreshed now and then while shown).
    fn phone_info(&mut self) -> Option<(Vec<String>, Option<crate::phone::QrModules>)> {
        self.phone.server.as_ref()?;
        if self.phone.ips_at.is_none_or(|t| t.elapsed().as_secs() >= 10) {
            self.phone.ips = crate::phone::lan_ips();
            self.phone.ips_at = Some(Instant::now());
        }
        let port = self.s.phone_link_port;
        let bases: Vec<String> = self.phone.ips.iter().map(|ip| format!("http://{ip}:{port}")).collect();
        let setup = bases.first().map(|b| format!("{b}/?key={}", self.s.phone_link_key));
        if setup.as_ref() != self.phone.qr.as_ref().map(|q| &q.0) {
            self.phone.qr = setup.and_then(|url| crate::phone::qr_modules(&url).map(|m| (url, m)));
        }
        Some((bases, self.phone.qr.as_ref().map(|q| q.1.clone())))
    }
}

fn set_bind(k: &mut hotkeys::Keybinds, hk: Hotkey, b: Option<Binding>) {
    match hk {
        Hotkey::StartPause => k.start_pause = b,
        Hotkey::Brb => k.brb = b,
        Hotkey::Settings => k.open = b,
        Hotkey::Camera => k.camera = b,
        Hotkey::Calculator => k.calculator = b,
        Hotkey::ClickThrough => k.click_through = b,
        Hotkey::Autostart | Hotkey::Restart | Hotkey::Quit => {}
    }
}

/// "https://www.X.com/path" → "x.com"; app names pass through lower-cased.
fn normalize_site(input: &str) -> String {
    let v = input.trim().to_lowercase();
    let v = v.split_once("://").map_or(v.as_str(), |(_, rest)| rest);
    let v = v.strip_prefix("www.").unwrap_or(v);
    v.split(['/', '?', '#']).next().unwrap_or("").to_string()
}

/// The task-rename field; true once editing ends (Enter, Esc or a click elsewhere): the caller
/// commits the text. It takes the focus once, as it opens (`start`): asking every frame took the
/// focus straight back, so Enter or a click elsewhere never ended the rename.
fn rename_field(ui: &mut Ui, text: &mut String, width: f32, start: &mut bool) -> bool {
    let r = ui.add(egui::TextEdit::singleline(text).char_limit(160).desired_width(width));
    if std::mem::take(start) {
        r.request_focus();
    }
    r.lost_focus()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sites_are_stored_as_bare_domains() {
        assert_eq!(normalize_site("https://www.YouTube.com/watch?v=1"), "youtube.com");
        assert_eq!(normalize_site("  Discord.exe "), "discord.exe");
        assert_eq!(normalize_site("reddit.com/r/x#top"), "reddit.com");
    }

    #[test]
    fn settings_sections_cycle_both_ways() {
        assert_eq!(Section::Keys.step(1), Section::Session);
        assert_eq!(Section::Session.step(-1), Section::Keys);
        assert_eq!(Section::Camera.step(1), Section::Sites);
    }

    #[test]
    fn recorded_keys_map_to_windows_codes() {
        assert_eq!(vk_of(Key::P), Some(0x50));
        assert_eq!(vk_of(Key::Num7), Some(0x37));
        assert_eq!(vk_of(Key::F5), Some(0x74));
        assert_eq!(vk_of(Key::ArrowLeft), Some(0x25));
    }

    fn frame(ctx: &egui::Context, events: Vec<egui::Event>, ui: impl FnMut(&mut Ui)) {
        let raw = egui::RawInput { events, screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))), ..Default::default() };
        let _ = ctx.run_ui(raw, ui);
    }

    fn click(at: egui::Pos2) -> Vec<egui::Event> {
        let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        vec![egui::Event::PointerMoved(at), button(true), button(false)]
    }

    /// Runs the rename field for a few frames with `events` in the second; true once it ended.
    fn rename_ends_with(events: Vec<egui::Event>) -> (bool, String) {
        let ctx = egui::Context::default();
        let mut text = "Read chapter 3".to_string();
        let mut done = false;
        let mut start = true;
        let mut run = |events| {
            frame(&ctx, events, |ui| {
                if !done {
                    done = rename_field(ui, &mut text, 300.0, &mut start);
                }
            })
        };
        run(vec![]);
        run(vec![]);
        run(vec![egui::Event::Text(" again".into())]);
        run(events);
        for _ in 0..3 {
            run(vec![]);
        }
        (done, text)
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
    fn renaming_a_task_ends_on_enter_and_on_a_click_elsewhere() {
        let enter = egui::Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
        assert_eq!(rename_ends_with(vec![enter]), (true, "Read chapter 3 again".to_string()));
        assert_eq!(rename_ends_with(click(pos2(600.0, 500.0))).0, true, "a click elsewhere ends it");
    }

    #[test]
    fn the_session_strip_reflows_without_overlap_or_overflow_at_any_width() {
        // Clock group, buttons, stats: a usual focus block, and a long phase with a penalty.
        for (clock, buttons, stats) in [(190.0, 270.0, [110.0, 32.0, 72.0, 64.0]), (330.0, 270.0, [140.0, 40.0, 72.0, 64.0])] {
            let mut last_rows = usize::MAX;
            for width in (330..=1500).step_by(5).map(|w| w as f32) {
                let plan = plan_strip(width, clock, buttons, &stats);
                let mut parts = vec![(plan.clock, clock), (plan.buttons, buttons)];
                parts.extend(plan.stats.iter().copied().zip(stats));
                for &((row, x), w) in &parts {
                    assert!(row < plan.rows, "{width}: row {row} of {}", plan.rows);
                    assert!(x >= 0.0 && x + w <= width, "{width}: part at {x} wide {w} leaves the strip");
                }
                for (i, &((ra, xa), wa)) in parts.iter().enumerate() {
                    for &((rb, xb), wb) in &parts[i + 1..] {
                        assert!(ra != rb || xa + wa <= xb || xb + wb <= xa, "{width}: parts overlap on row {ra}");
                    }
                }
                assert!(plan.rows <= last_rows, "{width}: a wider strip never needs more rows");
                last_rows = plan.rows;
            }
            assert_eq!(last_rows, 1, "a wide strip is one row");
        }
        assert_eq!(plan_strip(560.0, 190.0, 270.0, &[110.0, 32.0, 72.0, 64.0]).rows, 2, "narrow: the numbers get their own row");
        assert_eq!(plan_strip(420.0, 190.0, 270.0, &[110.0, 32.0, 72.0, 64.0]).rows, 3, "narrower: the buttons drop under the clock");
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
