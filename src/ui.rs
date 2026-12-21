//! Native windows: the always-on-top timer pill, the alert card and the calculator.
//! Visual language matches the dashboard (assets/app.css): soft slate, regular weights, gentle fades.

use crate::app::{App, Level};
use crate::hotkeys::Hotkey;
use crate::memes;
use crate::policy::{Gaze, Kind};
use crate::pomodoro::Phase;
use crate::theme::{self, display, icon, strong};
use eframe::egui::{
    self, pos2, vec2, Align2, Color32, CornerRadius, FontId, Id, Rect, Sense, Shape, Stroke, StrokeKind, Ui, ViewportBuilder,
    ViewportCommand, ViewportId,
};

/// Room each side of the bar inside its window for the glow (`crate::glow::PILL_HALO` plus the
/// hit region's pixel); the bar itself stays 550 × 56.
pub const GLOW_MARGIN: f32 = 6.0;
/// The timer bar's window.
pub const PILL: egui::Vec2 = vec2(554.0 + 2.0 * GLOW_MARGIN, 60.0 + 2.0 * GLOW_MARGIN);
/// The bar's inset within its window.
pub const PILL_INSET: f32 = 2.0 + GLOW_MARGIN;

/// The bar in a window whose client area starts at `min`.
pub fn pill_rect(min: egui::Pos2) -> Rect {
    Rect::from_min_size(min, PILL).shrink(PILL_INSET)
}

/// Seconds an alert card takes to grow out of the folded ball.
const EMERGE: f32 = 0.45;
/// Alert card geometry: window width; the card's top edge to the meme or tag; the meme with
/// its gap; the tag line; the penalty chips; the space the buttons and bottom edge take.
const ALERT_W: f32 = 440.0;
const ALERT_TOP: f32 = 20.0;
const ALERT_MEME: f32 = 196.0;
const ALERT_TAG: f32 = 22.0;
const ALERT_CHIPS: f32 = 26.0;
const ALERT_FOOT: f32 = 76.0;
/// Width the alert's title and body wrap to: the card inset 4 px each side, 24 px padding.
const ALERT_TEXT_W: f32 = ALERT_W - 8.0 - 48.0;

/// Heights of an alert's title and body wrapped to the card.
fn alert_text_heights(ctx: &egui::Context, line: &crate::copy::Line) -> (f32, f32) {
    ctx.fonts_mut(|f| {
        let t = f.layout(line.title.clone(), strong(20.0), theme::TEXT, ALERT_TEXT_W).size().y;
        let b = f.layout(line.body.clone(), FontId::proportional(14.0), theme::MUTED, ALERT_TEXT_W).size().y;
        (t, b)
    })
}

fn ease_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

fn mmss(secs: f64) -> String {
    let s = secs.max(0.0).ceil() as u64;
    format!("{:02}:{:02}", s / 60, s % 60)
}

/// Colour that glides to `target` instead of snapping.
fn soft_color(ctx: &egui::Context, id: Id, target: Color32) -> Color32 {
    let ch = |i: usize, v: u8| ctx.animate_value_with_time(id.with(i), v as f32, 0.45) as u8;
    Color32::from_rgb(ch(0, target.r()), ch(1, target.g()), ch(2, target.b()))
}

/// Draw `text` so its glyphs' visible ink, not its line box, is centred on `center`: icon fonts
/// sit their glyphs off the line box's middle, which left the pill's icons visibly off-centre.
pub(crate) fn centered_text(p: &egui::Painter, center: egui::Pos2, text: &str, font: FontId, color: Color32) {
    let galley = p.layout_no_wrap(text.to_owned(), font, color);
    let mut ink: Option<Rect> = None;
    for row in &galley.rows {
        for g in &row.row.glyphs {
            if g.uv_rect.is_nothing() {
                continue;
            }
            let r = Rect::from_min_size(row.pos + g.pos.to_vec2() + g.uv_rect.offset, g.uv_rect.size);
            ink = Some(ink.map_or(r, |i| i.union(r)));
        }
    }
    let mid = ink.map_or(galley.rect.center(), |r| r.center());
    p.galley(center - mid.to_vec2(), galley, color);
}

/// A pill button's hit area, hover wash and hint: the hint shows in the bar's status line while
/// hovered (a tooltip would cover the bar's own text inside its 60 px tall window).
fn pill_button(ui: &mut Ui, rect: Rect, id: &str, tip: &str, hint: &mut Option<String>) -> (egui::Response, f32) {
    let r = ui.interact(rect, ui.scope_id().with(id), Sense::click());
    if r.hovered() {
        *hint = Some(tip.to_owned());
    }
    let hover = ui.ctx().animate_bool_with_time(r.id, r.hovered(), 0.15);
    let wash = if r.is_pointer_button_down_on() { theme::HOVER } else { theme::RAISED };
    ui.painter().circle_filled(rect.center(), rect.width() / 2.0, wash.gamma_multiply(hover));
    (r, hover)
}

/// Round Phosphor-icon button with a fading hover wash.
fn icon_button(ui: &mut Ui, rect: Rect, id: &str, tip: &str, glyph: char, ink: Option<Color32>, hint: &mut Option<String>) -> bool {
    let (r, hover) = pill_button(ui, rect, id, tip, hint);
    let ink = ink.unwrap_or_else(|| theme::MUTED.lerp_to_gamma(theme::TEXT, hover));
    centered_text(ui.painter(), rect.center(), &glyph.to_string(), theme::icons(19.0), ink);
    r.clicked()
}

/// Camera toggle drawn with the painter (the Phosphor subset has no camera glyph); slashed when off.
fn camera_button(ui: &mut Ui, rect: Rect, on: bool, hint_keys: &str, hint: &mut Option<String>) -> bool {
    let tip = if on { format!("Camera on: click to turn it off{hint_keys}") } else { format!("Camera off: click to turn it on{hint_keys}") };
    let (r, hover) = pill_button(ui, rect, "cam", &tip, hint);
    let p = ui.painter();
    let ink = if on { theme::MUTED.lerp_to_gamma(theme::TEXT, hover) } else { theme::CAUTION };
    let stroke = Stroke::new(1.5, ink);
    let c = rect.center();
    // Body plus the bump on top, centred as one shape (bump 2.5 above a 11 px body).
    let body = Rect::from_center_size(c + vec2(0.0, 1.25), vec2(16.0, 11.0));
    p.rect_stroke(body, CornerRadius::same(3), stroke, StrokeKind::Middle);
    p.line_segment([pos2(c.x - 3.5, body.top()), pos2(c.x - 2.0, body.top() - 2.5)], stroke);
    p.line_segment([pos2(c.x - 2.0, body.top() - 2.5), pos2(c.x + 2.0, body.top() - 2.5)], stroke);
    p.line_segment([pos2(c.x + 2.0, body.top() - 2.5), pos2(c.x + 3.5, body.top())], stroke);
    p.circle_stroke(body.center(), 3.0, stroke);
    if !on {
        p.line_segment([pos2(c.x - 9.0, c.y - 8.0), pos2(c.x + 9.0, c.y + 9.0)], Stroke::new(3.5, Color32::from_rgb(27, 31, 39)));
        p.line_segment([pos2(c.x - 9.0, c.y - 8.0), pos2(c.x + 9.0, c.y + 9.0)], stroke);
    }
    r.clicked()
}

fn text_icon_button(ui: &mut Ui, rect: Rect, id: &str, tip: &str, text: &str, ink: Color32, hint: &mut Option<String>) -> bool {
    let (r, hover) = pill_button(ui, rect, id, tip, hint);
    centered_text(ui.painter(), rect.center(), text, strong(15.0), ink.lerp_to_gamma(theme::TEXT, hover));
    r.clicked()
}

/// Small round button with a painted check mark (the UI fonts have no ✓ glyph).
fn check_button(ui: &mut Ui, rect: Rect, tip: &str, hint: &mut Option<String>) -> bool {
    let (r, hover) = pill_button(ui, rect, "task-done", tip, hint);
    let p = ui.painter();
    let c = rect.center();
    let ink = Stroke::new(1.8, theme::FOCUS.lerp_to_gamma(theme::TEXT, hover));
    p.line_segment([pos2(c.x - 4.5, c.y + 0.5), pos2(c.x - 1.5, c.y + 3.5)], ink);
    p.line_segment([pos2(c.x - 1.5, c.y + 3.5), pos2(c.x + 4.5, c.y - 3.5)], ink);
    r.clicked()
}

/// Start an OS window move only for a primary-button drag. A drag with the middle or a side
/// button (Mouse 4/5) used to start one too, and the move loop waits for a left-button release,
/// which could leave LockIn's windows (calculator included) unresponsive meanwhile.
pub(crate) fn primary_drag_started(r: &egui::Response) -> bool {
    r.drag_started_by(egui::PointerButton::Primary) && r.ctx.input(|i| i.pointer.primary_down())
}

/// Where a primary press on the timer bar's own background landed this frame. Judged at the
/// press, not at the pointer's position when the frame runs: a quick press-and-drag can carry the
/// pointer off the bar before the frame that sees the press, and egui's hover then misses it.
/// Presses on the bar's buttons and fields (`controls`) are theirs, never a drag.
pub(crate) fn bar_press(ui: &Ui, bar: Rect, controls: &[Rect]) -> Option<egui::Pos2> {
    let at = ui.input(|i| if i.pointer.primary_pressed() { i.pointer.press_origin() } else { None })?;
    (bar.contains(at) && !controls.iter().any(|c| c.contains(at))).then_some(at)
}

/// Arc from 12 o'clock, clockwise, covering `frac` of the circle.
pub(crate) fn arc(p: &egui::Painter, c: egui::Pos2, r: f32, frac: f32, stroke: Stroke) {
    let frac = frac.clamp(0.0, 1.0);
    if frac <= 0.0 {
        return;
    }
    let n = (64.0 * frac).ceil().max(2.0) as usize;
    let pts = (0..=n)
        .map(|i| {
            let a = -std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * frac * i as f32 / n as f32;
            c + vec2(a.cos(), a.sin()) * r
        })
        .collect();
    p.add(Shape::line(pts, stroke));
}

impl App {
    /// The task strip deliberately lives outside the timer/button layout so concurrent pill work
    /// only needs to preserve this one call and its rectangle. Its buttons and field go into
    /// `controls` (a press there never drags the bar).
    fn pill_task_ui(&mut self, ui: &mut Ui, rect: Rect, hint: &mut Option<String>, controls: &mut Vec<Rect>) {
        let ctx = ui.ctx().clone();
        if self.pill_adding {
            controls.push(rect);
            let toggle = Rect::from_min_size(pos2(rect.right() - 61.0, rect.top()), vec2(58.0, rect.height()));
            let edit_rect = Rect::from_min_max(rect.min, pos2(toggle.left() - 5.0, rect.bottom()));
            let id = ui.scope_id().with("pill-task-add-field");
            let response = ui.put(
                edit_rect,
                egui::TextEdit::singleline(&mut self.pill_add_text)
                    .id(id)
                    .hint_text(if self.pill_add_idea { "Park an idea…" } else { "Add a task…" })
                    .font(FontId::proportional(11.5))
                    .frame(egui::Frame::NONE)
                    .margin(vec2(2.0, 1.0)),
            );
            if !response.has_focus() {
                response.request_focus();
                ctx.send_viewport_cmd(ViewportCommand::Focus);
            }
            let chip = ui.interact(toggle, ui.scope_id().with("pill-task-kind"), Sense::click());
            ui.painter().rect_filled(toggle, CornerRadius::same(255), theme::RAISED);
            ui.painter().text(
                toggle.center(),
                Align2::CENTER_CENTER,
                if self.pill_add_idea { "Idea" } else { "Task" },
                FontId::proportional(10.5),
                if self.pill_add_idea { theme::CAUTION } else { theme::GAZE },
            );
            if chip.clicked() {
                self.pill_add_idea = !self.pill_add_idea;
            }
            let (enter, shift, escape) = ctx.input(|i| (i.key_pressed(egui::Key::Enter), i.modifiers.shift, i.key_pressed(egui::Key::Escape)));
            if enter {
                let idea = self.pill_add_idea || shift;
                if idea {
                    self.tasks.add_idea(&self.pill_add_text, crate::tasks::now_secs());
                } else {
                    self.tasks.add_task(&self.pill_add_text, 1, crate::tasks::now_secs());
                }
                self.tasks.save();
                self.finish_pill_add();
            } else if escape {
                self.finish_pill_add();
            }
            return;
        }

        let plus = Rect::from_center_size(pos2(rect.right() - 10.0, rect.center().y), vec2(20.0, 20.0));
        controls.push(plus);
        if self.pill_return_hwnd == 0 && ui.rect_contains_pointer(plus) {
            // Capture on hover, before Windows activates the pill for the click.
            self.pill_return_hwnd = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow().0 as isize };
        }
        if text_icon_button(ui, plus, "task-add", "Quick add a task or idea", "+", theme::MUTED, hint) {
            self.pill_adding = true;
            self.pill_add_text.clear();
            self.pill_add_idea = false;
            ctx.request_repaint();
        }

        let Some(task) = self.tasks.active().cloned() else { return };
        let check = Rect::from_center_size(pos2(plus.left() - 15.0, rect.center().y), vec2(20.0, 20.0));
        controls.push(check);
        if check_button(ui, check, "Mark the active task done", hint) {
            self.complete_task_now(task.id);
        }

        let dots = task.estimate.max(task.actual).min(12);
        let dot_w = dots as f32 * 7.0 + if task.estimate.max(task.actual) > 12 { 20.0 } else { 0.0 };
        let right = check.left() - 6.0;
        let dot_x = right - dot_w;
        for i in 0..dots {
            let c = pos2(dot_x + 3.0 + i as f32 * 7.0, rect.center().y);
            if i < task.actual.min(task.estimate) {
                ui.painter().circle_filled(c, 2.2, theme::FOCUS);
            } else if i < task.estimate {
                ui.painter().circle_stroke(c, 2.2, Stroke::new(1.0, theme::MUTED));
            } else {
                ui.painter().circle_filled(c, 2.2, theme::CAUTION);
            }
        }
        if task.estimate.max(task.actual) > 12 {
            ui.painter().text(pos2(right - 17.0, rect.center().y), Align2::LEFT_CENTER, format!("+{}", task.estimate.max(task.actual) - 12), FontId::proportional(9.5), theme::MUTED);
        }
        let title_width = (dot_x - rect.left() - 4.0).max(15.0);
        let original_chars = task.title.chars().count();
        let mut title = task.title;
        while title.chars().count() > 1 {
            let shown = format!("{title}…");
            let width = ctx.fonts_mut(|f| f.layout_no_wrap(shown, FontId::proportional(11.5), theme::TEXT).size().x);
            if width <= title_width {
                break;
            }
            title.pop();
        }
        if title.chars().count() < original_chars {
            title.push('…');
        }
        ui.painter().text(rect.left_center(), Align2::LEFT_CENTER, title, FontId::proportional(11.5), theme::MUTED);
    }

    fn finish_pill_add(&mut self) {
        self.pill_adding = false;
        self.pill_add_text.clear();
        if self.pill_return_hwnd != 0 {
            let hwnd = windows::Win32::Foundation::HWND(self.pill_return_hwnd as *mut core::ffi::c_void);
            let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(hwnd) };
            self.pill_return_hwnd = 0;
        }
    }

    pub(crate) fn status(&self) -> (Color32, String) {
        let brain = self.s.brainrot;
        if let Some(left) = self.pomo.brb {
            return if left < 0.0 {
                (theme::ALERT, format!("Away {} too long", mmss(-left)))
            } else {
                (theme::BREAK, format!("Back in {}", mmss(left)))
            };
        }
        if self.away.active() { return (theme::CAUTION, "Away: timer paused".into()); }
        if self.alarm_active() {
            return (theme::ALERT, if brain { "Not locked in".into() } else { "Distracted".into() });
        }
        match self.pomo.phase {
            Phase::ShortBreak | Phase::LongBreak => {
                let label = if self.pomo.phase == Phase::LongBreak { "Long break" } else { "Break" };
                (theme::BREAK, if self.pomo.running { label.into() } else { format!("{label}, paused") })
            }
            Phase::Focus if !self.pomo.running => (theme::MUTED, if self.pomo_started() { "Paused".into() } else { "Ready to focus".into() }),
            Phase::Focus if self.pomo.distracted_hold => (theme::CAUTION, "Timer waits for you".into()),
            Phase::Focus if !self.s.camera_enabled => (theme::FOCUS, if brain { "Locked in".into() } else { "Focusing".into() }),
            Phase::Focus if self.cam.error.is_some() => (theme::CAUTION, "Camera unavailable".into()),
            Phase::Focus => match self.cam.gaze {
                Some(Gaze::Screen) => (theme::GAZE, "On your screen".into()),
                Some(Gaze::Book) => (theme::FOCUS, if brain { "Locked in on the book".into() } else { "On your book".into() }),
                Some(Gaze::Away) => (theme::CAUTION, "Looking away".into()),
                Some(Gaze::Absent) => (theme::CAUTION, "Not at your desk".into()),
                None => (theme::MUTED, "Starting the camera".into()),
            },
        }
    }

    /// Share of the current phase already done (penalty time included), for the ring.
    fn phase_progress(&self) -> f32 {
        let mins = match self.pomo.phase {
            Phase::Focus => self.s.focus_min,
            Phase::ShortBreak => self.s.short_break_min,
            Phase::LongBreak => self.s.long_break_min,
        };
        let total = mins as f64 * 60.0 + if self.pomo.phase == Phase::Focus { self.pomo.block_added_secs as f64 } else { 0.0 };
        (1.0 - self.pomo.remaining / total.max(1.0)) as f32
    }

    /// Root viewport: the always-on-top timer bar.
    pub fn pill_ui(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        if (self.cal.ball_pending || self.cal.ball.is_some()) && self.ball_frame(ui) {
            return;
        }
        let full = ui.max_rect();
        let rect = pill_rect(full.min);
        let hwnd = self.root_hwnd;

        // Place top-centre of its monitor's work area on first run (or after "Move the timer bar
        // back to the top"), then remember where the user drags it.
        let info = ctx.input(|i| i.viewport().clone());
        match (self.s.overlay_pos, crate::bounds::window_rect(hwnd), info.outer_rect) {
            (None, Some(w), _) => {
                let area = crate::bounds::work_area(w);
                // The bar itself 12 pt below the top, whatever room its window keeps for the glow.
                let top = ((12.0 - GLOW_MARGIN) * ctx.pixels_per_point()).round() as i32;
                crate::bounds::move_window(hwnd, area.l + (area.w() - w.w()) / 2, area.t + top);
                self.fold.ball = PILL / 2.0;
                self.s.overlay_pos = info.outer_rect.map(|r| [r.min.x.round(), r.min.y.round()]);
            }
            (Some(saved), _, Some(r)) if (r.min.x - saved[0]).abs() > 1.0 || (r.min.y - saved[1]).abs() > 1.0 => {
                self.s.overlay_pos = Some([r.min.x.round(), r.min.y.round()]);
            }
            _ => {}
        }
        let home = info.outer_rect.map(|r| r.min).or(self.s.overlay_pos.map(|[x, y]| pos2(x, y))).unwrap_or(pos2(0.0, 0.0));
        // Saved relative to the bar's original 554 × 60 window, so a ball placed before the glow
        // margin existed keeps its place on the bar.
        let ball_at = [(self.fold.ball.x - GLOW_MARGIN).round(), (self.fold.ball.y - GLOW_MARGIN).round()];
        if self.s.ball_offset != Some(ball_at) && !self.fold.dragging() {
            self.s.ball_offset = Some(ball_at);
        }

        // A new alert unfolds the pill; when it was folded, the card grows out of the ball.
        if let Some(a) = &self.alert {
            if self.alert_seen != Some(a.opened) {
                self.alert_seen = Some(a.opened);
                self.alert_from = (!self.fold.is_open()).then(|| self.fold.ball_center(home));
            }
        }
        let (status_tone, label) = self.status();
        let tone = soft_color(&ctx, Id::unique("pill-tone"), status_tone);
        // The ball keeps the calibration ball's blue and turns red for trouble. With gaze colours
        // on, it also shows where you look during focus: blue screen, green book, amber away.
        let watching = self.pomo.focusing() && self.s.camera_enabled;
        let ball_tone = if self.on_blocked_site() || self.alarm_active() {
            theme::ALERT
        } else if watching && self.s.ball_gaze_colors {
            match self.cam.gaze {
                Some(Gaze::Book) => theme::FOCUS,
                Some(Gaze::Away | Gaze::Absent) => theme::CAUTION,
                _ => theme::GAZE,
            }
        } else {
            theme::GAZE
        };
        let (fill, edge_color) = theme::pill_colors(self.s.pill_theme);
        let look = crate::fold::Look {
            tone: soft_color(&ctx, Id::unique("ball-tone"), ball_tone),
            ring: if self.pomo.phase == Phase::Focus { theme::FOCUS } else { theme::BREAK },
            fill,
            edge: edge_color,
            progress: self.phase_progress(),
            clock: self.s.pill_clock,
            halo: tone,
            glow: self.s.glow_effects,
        };
        let hold_open = self.alert.is_some() || self.pill_adding;
        let fold_after = self.s.pill_fold.then(|| std::time::Duration::from_secs(self.s.pill_fold_secs.max(1) as u64));
        if !self.fold.frame(ui, hwnd, PILL, &look, hold_open, fold_after) {
            return;
        }

        // Primary press on the bar itself (not a button or field): it drags at once, once the
        // press moves a few pixels; checked at the end, once every control's place is known.
        let bg = ui.interact(rect, ui.scope_id().with("pill-bg"), Sense::click());
        if bg.secondary_clicked() || bg.double_clicked() {
            self.open_dashboard();
        }
        // Configured opacity at rest; fully opaque while the pointer is over the bar.
        let hovered = ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| rect.contains(p)) || self.fold.dragging();
        let lift = ctx.animate_bool_with_time(Id::unique("pill-hover"), hovered, 0.2);
        let rest = self.s.pill_opacity.clamp(0.3, 1.0);
        ui.multiply_opacity(rest + (1.0 - rest) * lift);

        let edge = soft_color(&ctx, Id::unique("pill-edge"), if self.alarm_active() { theme::ALERT.gamma_multiply(0.7) } else { edge_color });
        let p = ui.painter().clone();
        if self.s.glow_effects {
            crate::glow::Body::pill(rect, fill, tone).draw(&p, &mut self.fold.glow[0]);
        } else {
            p.rect_filled(rect, CornerRadius::same(255), fill);
        }
        // Dark outer rim for light backgrounds, light inner hairline for dark ones.
        p.rect_stroke(rect, CornerRadius::same(255), Stroke::new(1.0, theme::RIM), StrokeKind::Inside);
        p.rect_stroke(rect.shrink(1.0), CornerRadius::same(255), Stroke::new(1.0, edge), StrokeKind::Inside);

        // Progress ring with the state dot in the middle.
        let cy = rect.center().y;
        let ring = pos2(rect.left() + 30.0, cy);
        let progress = ctx.animate_value_with_time(Id::unique("pill-progress"), self.phase_progress(), 0.6);
        p.circle_stroke(ring, 14.0, Stroke::new(2.5, theme::RAISED));
        arc(&p, ring, 14.0, progress, Stroke::new(2.5, tone));
        p.circle_filled(ring, 4.0, tone);

        // Buttons, right to left, with a hairline divider before them. Drawn first: a hovered
        // button's hint takes the status line below the clock.
        let mut hint: Option<String> = None;
        let size = 32.0;
        let mut x = rect.right() - 12.0 - size / 2.0;
        let mut next = || {
            let r = Rect::from_center_size(pos2(x, cy), vec2(size, size));
            x -= size + 2.0;
            r
        };
        let (app, calc, cam, brb, play) = (next(), next(), next(), next(), next());
        let mut controls = vec![app, calc, cam, brb, play];
        let divider = play.left() - 8.0;
        p.line_segment([pos2(divider, cy - 13.0), pos2(divider, cy + 13.0)], Stroke::new(1.0, theme::LINE));
        let keys = self.s.keybinds.clone();
        let keys_for = |hk| keys.hint(hk);
        if icon_button(ui, app, "app", &format!("Open LockIn{}", keys_for(Hotkey::Settings)), icon::APP, None, &mut hint) {
            self.open_dashboard();
        }
        if icon_button(ui, calc, "calc", &format!("Calculator{}", keys_for(Hotkey::Calculator)), icon::CALCULATOR, None, &mut hint) {
            self.calc_open = !self.calc_open;
            if self.calc_open {
                self.calc.open();
                self.calc_min = false;
            }
        }
        if camera_button(ui, cam, self.s.camera_enabled, &keys_for(Hotkey::Camera), &mut hint) {
            self.toggle_camera();
        }
        let back = self.pomo.brb.is_some() || self.alarm_active();
        let can_step_away = self.pomo.focusing();
        let (glyph, ink, tip) = if back {
            (icon::BACK, Some(theme::FOCUS), "I'm back")
        } else if can_step_away {
            (icon::COFFEE, None, "Step away without alarms")
        } else {
            (icon::COFFEE, Some(theme::MUTED.gamma_multiply(0.45)), "Step away works during a focus block")
        };
        if icon_button(ui, brb, "brb", &format!("{tip}{}", keys_for(Hotkey::Brb)), glyph, ink, &mut hint) && (back || can_step_away) {
            self.brb_or_back();
        }
        let (glyph, tip) = if self.pomo.running { (icon::PAUSE, "Pause") } else { (icon::PLAY, "Start") };
        if icon_button(ui, play, "play", &format!("{tip}{}", keys_for(Hotkey::StartPause)), glyph, Some(theme::TEXT), &mut hint) {
            self.toggle_timer();
        }

        // Clock and status as one vertically centred block.
        let text_x = rect.left() + 56.0;
        let clock = ctx.fonts_mut(|f| f.layout_no_wrap(mmss(self.pomo.remaining), display(24.0), theme::TEXT));
        // With a task row under the clock, the status moves up beside the clock so the gaze
        // label stays visible.
        let task_row = self.tasks.active().is_some() || self.pill_adding;
        let mut side = if task_row { label.clone() } else { String::new() };
        let mut sub = if task_row { String::new() } else { label };
        if self.pomo.block_added_secs > 0 && self.pomo.phase == Phase::Focus {
            let extra = format!("   +{}m", self.pomo.block_added_secs.div_ceil(60));
            if task_row { side.push_str(&extra) } else { sub.push_str(&extra) }
        }
        let gap = -5.0;
        let status_h = ctx.fonts_mut(|f| f.row_height(&FontId::proportional(11.5)));
        let block = clock.size().y + gap + status_h;
        let top = cy - block / 2.0;
        let (clock_w, clock_h) = (clock.size().x, clock.size().y);
        p.galley(pos2(text_x, top), clock, theme::TEXT);
        let sub_pos = pos2(text_x + 1.0, top + block - status_h);
        let text_right = divider - 7.0;
        let task_rect = Rect::from_min_max(sub_pos, pos2(text_right, sub_pos.y + 17.0));
        if let Some(h) = hint.clone().filter(|_| !self.pill_adding) {
            // A hovered button names itself where the status (or task) line was.
            let clip = p.with_clip_rect(Rect::from_min_max(sub_pos, pos2(text_right, rect.bottom())));
            clip.text(sub_pos, Align2::LEFT_TOP, h, FontId::proportional(11.5), theme::TEXT);
        } else {
            let clip = p.with_clip_rect(Rect::from_min_max(pos2(text_x, rect.top()), pos2(text_right, rect.bottom())));
            clip.text(sub_pos, Align2::LEFT_TOP, sub, FontId::proportional(11.5), theme::MUTED);
            self.pill_task_ui(ui, task_rect, &mut hint, &mut controls);
        }
        if !side.is_empty() {
            let clock_mid = top + clock_h / 2.0 + 1.0;
            let clip = p.with_clip_rect(Rect::from_min_max(pos2(text_x, rect.top()), pos2(text_right, rect.bottom())));
            clip.text(pos2(text_x + clock_w + 10.0, clock_mid), Align2::LEFT_CENTER, side, FontId::proportional(11.5), tone);
        }
        if let (Some(at), true) = (bar_press(ui, rect, &controls), hwnd != 0) {
            self.fold.press_pill(hwnd, at - full.min.to_vec2(), ctx.pixels_per_point());
        }
        if lift > 0.0 && lift < 1.0 {
            ctx.request_repaint();
        }
    }

    pub fn alert_window(&mut self, ctx: &egui::Context) {
        let Some(alert) = &self.alert else { return };
        let has_meme = alert.cat.is_some() || self.user_meme.is_some();
        let monitor = ctx.input_for(ViewportId::ROOT, |i| i.viewport().monitor_size).unwrap_or(vec2(1920.0, 1080.0));
        // Tall enough for the whole title and body (a long note scrolls in `alert_ui` once the
        // card would leave the screen), never shorter than the usual card.
        let (th, bh) = alert_text_heights(ctx, &alert.line);
        let chips = if alert.level == Level::Alarm { ALERT_CHIPS } else { 0.0 };
        let meme = if has_meme { ALERT_MEME } else { 0.0 };
        let need = ALERT_TOP + meme + ALERT_TAG + th + 2.0 + bh + 8.0 + chips + ALERT_FOOT;
        let size = vec2(ALERT_W, need.max(if has_meme { 410.0 } else { 196.0 }).min((monitor.y - 84.0 - 48.0).max(196.0)));
        let level = alert.level;
        let mut at = pos2((monitor.x - size.x) / 2.0, 84.0);
        // Out of the folded ball: the window starts with its top centre on the ball and glides
        // to its place while the card grows (see `alert_ui`).
        if let Some(from) = self.alert_from {
            let k = ease_out(alert.opened.elapsed().as_secs_f32() / EMERGE);
            if k < 1.0 {
                let start = from - vec2(size.x / 2.0, 4.0 + crate::fold::R);
                at = start + (at - start) * k;
            }
        }
        let builder = ViewportBuilder::default()
            .with_title("LockIn alert")
            .with_inner_size(size)
            .with_position(at)
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_taskbar(false)
            .with_always_on_top()
            .with_active(matches!(level, Level::Alarm | Level::Ask));
        let id = ViewportId::from_hash_of(("alert", alert.opened));
        ctx.show_viewport_immediate(id, builder, |ui, _| self.alert_ui(ui));
    }

    fn alert_ui(&mut self, ui: &mut Ui) {
        let Some(alert) = &mut self.alert else { return };
        let ctx = ui.ctx().clone();
        let mut t = alert.opened.elapsed().as_secs_f32();
        let (accent, tag) = match alert.level {
            Level::Alarm => (theme::ALERT, "Alarm"),
            Level::Warn => (theme::CAUTION, "Heads up"),
            Level::Ask => (theme::GAZE, "Quick question"),
            Level::Info => (theme::FOCUS, "LockIn"),
        };
        if self.alert_from.is_some() {
            if t < EMERGE {
                // The card grows out of the ball at the window's top centre.
                ctx.request_repaint();
                let k = ease_out(t / EMERGE);
                let full = ui.max_rect().shrink(4.0);
                let ball = Rect::from_center_size(pos2(full.center().x, full.top() + crate::fold::R), egui::Vec2::splat(crate::fold::R * 2.0));
                let r = Rect::from_min_max(ball.min.lerp(full.min, k), ball.max.lerp(full.max, k));
                let from = if matches!(alert.kind, Some(Kind::Site(_) | Kind::ScreenSite(_))) { theme::ALERT } else { accent };
                let radius = (crate::fold::R + (20.0 - crate::fold::R) * k) as u8;
                ui.painter().rect_filled(r, CornerRadius::same(radius), from.lerp_to_gamma(theme::SURFACE, k));
                return;
            }
            t -= EMERGE;
        }
        // Fade and settle in (an emerged card keeps its shell and fades in only the content).
        let emerged = self.alert_from.is_some();
        if emerged {
            ui.painter().rect_filled(ui.max_rect().shrink(4.0), CornerRadius::same(20), theme::SURFACE);
        }
        let a = (t / 0.25).min(1.0);
        let ease = 1.0 - (1.0 - a).powi(3);
        ui.multiply_opacity(ease);
        let drop = if emerged { 0.0 } else { (1.0 - ease) * 10.0 };
        let rect = ui.max_rect().shrink(4.0).translate(vec2(0.0, drop));
        let bg = ui.interact(rect, ui.scope_id().with("alert-bg"), Sense::click_and_drag());
        if primary_drag_started(&bg) {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
        let p = ui.painter().clone();
        p.rect_filled(rect, CornerRadius::same(20), theme::SURFACE);
        p.rect_stroke(rect, CornerRadius::same(20), Stroke::new(1.0, theme::LINE), StrokeKind::Inside);

        let mut y = rect.top() + 16.0;
        let meme_rect = Rect::from_min_size(pos2(rect.left() + 16.0, y), vec2(rect.width() - 32.0, 180.0));
        if let Some(m) = &self.user_meme {
            m.paint(&p, meme_rect, t);
            y += 196.0;
        } else if let Some(cat) = alert.cat {
            memes::paint_cat(&p, meme_rect, t, cat);
            y += 196.0;
        }
        p.circle_filled(pos2(rect.left() + 28.0, y + 8.0), 3.5, accent);
        p.text(pos2(rect.left() + 38.0, y + 8.0), Align2::LEFT_CENTER, tag, FontId::proportional(12.5), theme::MUTED);
        y += 22.0;
        let w = rect.width() - 48.0;
        let title = ctx.fonts_mut(|f| f.layout(alert.line.title.clone(), strong(20.0), theme::TEXT, w));
        let th = title.size().y;
        p.galley(pos2(rect.left() + 24.0, y), title, theme::TEXT);
        y += th + 2.0;
        // The body keeps clear of the chips and buttons; taller than the room left, it scrolls.
        let chips_h = if alert.level == Level::Alarm { ALERT_CHIPS } else { 0.0 };
        let room = (rect.bottom() - (ALERT_FOOT - 4.0) - 8.0 - chips_h - y).max(20.0);
        let body = ctx.fonts_mut(|f| f.layout(alert.line.body.clone(), FontId::proportional(14.0), theme::MUTED, w));
        let bh = body.size().y;
        if bh <= room {
            p.galley(pos2(rect.left() + 24.0, y), body, theme::MUTED);
        } else {
            let area = Rect::from_min_size(pos2(rect.left() + 24.0, y), vec2(w + 12.0, room));
            let mut b = ui.new_child(egui::UiBuilder::new().max_rect(area).layout(egui::Layout::top_down(egui::Align::Min)));
            egui::ScrollArea::vertical().id_salt("alert-body").auto_shrink([false; 2]).max_height(room).show(&mut b, |ui| {
                ui.set_max_width(w);
                ui.add(egui::Label::new(egui::RichText::new(alert.line.body.as_str()).size(14.0).color(theme::MUTED)).wrap());
            });
        }
        y += bh.min(room) + 8.0;
        if alert.level == Level::Alarm {
            let mut chips = Vec::new();
            if alert.added_secs > 0 {
                chips.push(format!("+{} min focus", alert.added_secs.div_ceil(60)));
            }
            if self.s.penalty_score && alert.kind.as_ref().is_some_and(|k| *k != Kind::BrbOverdue || self.s.penalty_brb_overdue) {
                chips.push(format!("-{} score", self.s.penalty_score_points));
            }
            if self.s.penalty_pause_timer && self.pomo.distracted_hold {
                chips.push("timer waits for you".into());
            }
            let mut x = rect.left() + 24.0;
            for c in chips {
                let g = ctx.fonts_mut(|f| f.layout_no_wrap(c, FontId::proportional(12.0), theme::ALERT));
                let r = Rect::from_min_size(pos2(x, y), g.size() + vec2(18.0, 8.0));
                p.rect_filled(r, CornerRadius::same(255), theme::ALERT.gamma_multiply(0.14));
                p.galley(r.min + vec2(9.0, 4.0), g, theme::ALERT);
                x = r.right() + 6.0;
            }
        }

        // Buttons.
        let btn_rect = Rect::from_min_max(pos2(rect.left() + 20.0, rect.bottom() - 56.0), pos2(rect.right() - 20.0, rect.bottom() - 16.0));
        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(btn_rect).layout(egui::Layout::left_to_right(egui::Align::Center)));
        let button = |text: &str, primary: bool| {
            let (fill, ink) = if primary { (theme::TEXT, theme::BG) } else { (theme::RAISED, theme::TEXT) };
            egui::Button::new(egui::RichText::new(text).font(strong(14.0)).color(ink)).fill(fill).corner_radius(255).min_size(vec2(0.0, 38.0))
        };
        let level = alert.level;
        let site = match &alert.kind {
            Some(Kind::Site(d) | Kind::ScreenSite(d)) => Some(d.clone()),
            _ => None,
        };
        match level {
            Level::Alarm => {
                if ui.add(button(if self.s.brainrot { "I'm locked in" } else { "I'm back" }, true)).clicked() {
                    self.im_back();
                }
                if let Some(d) = site {
                    if ui.add(button("It's for study", false)).clicked() {
                        self.policy.session_allowed.insert(d);
                        self.im_back();
                    }
                }
            }
            Level::Warn => {
                if ui.add(button("Got it", true)).clicked() {
                    self.alert = None;
                    self.user_meme = None;
                }
                if let Some(d) = site {
                    if ui.add(button("It's for study", false)).clicked() {
                        self.policy.session_allowed.insert(d);
                        self.alert = None;
                        self.user_meme = None;
                    }
                }
            }
            Level::Ask => {
                if self.alert.as_ref().is_some_and(|a| a.task_question.is_some()) {
                    if ui.add(button("Done", true)).clicked() {
                        self.answer_task_question(true);
                    } else if ui.add(button("Carry on", false)).clicked() {
                        self.answer_task_question(false);
                    }
                } else {
                    if ui.add(button("For study", true)).clicked() {
                        self.answer_ask(true);
                    } else if ui.add(button("Distraction", false)).clicked() {
                        self.answer_ask(false);
                    } else if let Some(a) = &mut self.alert {
                        ui.checkbox(&mut a.remember, "Remember");
                    }
                }
            }
            Level::Info => {
                if ui.add(button("OK", true)).clicked() {
                    self.alert = None;
                }
            }
        }
        if t < 0.3 {
            ctx.request_repaint();
        }
    }

    /// The screen-edge pulse: a click-through window that never takes focus, over the whole
    /// monitor the bar is on, existing only while a pulse runs (egui closes a viewport the frame
    /// it is no longer shown). Effects off or a calibration running, there is none.
    pub fn glow_window(&mut self, ctx: &egui::Context) {
        if !self.s.glow_effects || self.calibrating() {
            self.pulse.cancel();
            return;
        }
        if self.pulse.pending(self.pomo.running, self.pomo.phase) {
            // A start or phase change from this frame's clicks: `tick` looks at it next frame.
            ctx.request_repaint();
        }
        let Some((t, phase)) = self.pulse.at(std::time::Instant::now()) else { return };
        let Some(monitor) = crate::bounds::window_rect(self.root_hwnd).map(|w| crate::bounds::monitor_of(w).1) else {
            self.pulse.cancel();
            return;
        };
        // A pixel short of the monitor's height: Windows takes a topmost window covering a whole
        // monitor for a fullscreen app and can drop the taskbar behind it.
        let cover = crate::bounds::Px { b: monitor.b - 1, ..monitor };
        // Points of the bar's monitor for creation; the window is then put on the exact pixels.
        let ppp = ctx.pixels_per_point();
        let builder = ViewportBuilder::default()
            .with_title(crate::glow::WINDOW_TITLE)
            .with_position(pos2(cover.l as f32 / ppp, cover.t as f32 / ppp))
            .with_inner_size(vec2(cover.w() as f32 / ppp, cover.h() as f32 / ppp))
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top()
            .with_taskbar(false)
            .with_resizable(false)
            .with_mouse_passthrough(true)
            .with_active(false);
        let tint = if phase == Phase::Focus { theme::FOCUS } else { theme::BREAK };
        let mesh = &mut self.pulse.mesh;
        ctx.show_viewport_immediate(ViewportId::from_hash_of("glow"), builder, |ui, _| {
            let r = ui.max_rect();
            ui.painter().add(mesh.shape(crate::glow::perimeter_key(r, t, tint, theme::GAZE), |m| crate::glow::perimeter(m, r, t, tint, theme::GAZE)));
        });
        // Per-monitor scaling: winit may rescale the window on its first DPI change; put it back.
        if let Some(hwnd) = crate::bounds::own_window(crate::glow::WINDOW_TITLE) {
            if crate::bounds::window_rect(hwnd) != Some(cover) {
                crate::bounds::cover(hwnd, cover);
            }
        }
        ctx.request_repaint();
    }

    pub fn calc_window(&mut self, ctx: &egui::Context) {
        if !self.calc_open {
            self.calc_spawn = None;
            return;
        }
        // Position only at spawn; afterwards the user drags it and we just record where it went.
        let spawn = *self.calc_spawn.get_or_insert_with(|| {
            self.s.calc_pos.unwrap_or_else(|| {
                let m = ctx.input_for(ViewportId::ROOT, |i| i.viewport().monitor_size).unwrap_or(vec2(1920.0, 1080.0));
                [m.x - 260.0, 120.0]
            })
        });
        let h = if self.calc_min { 44.0 } else { 316.0 };
        let b = ViewportBuilder::default()
            .with_title("Normal Calculator")
            .with_inner_size(vec2(216.0, h))
            .with_position(pos2(spawn[0], spawn[1]))
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_taskbar(false)
            .with_always_on_top();
        ctx.show_viewport_immediate(ViewportId::from_hash_of("calc"), b, |ui, _| self.calc_ui(ui));
    }

    fn calc_ui(&mut self, ui: &mut Ui) {
        // Test-calculator look: 214 px wide, grey body, blue title bar, red <- C +/-, green tall =.
        const BODY: Color32 = Color32::from_rgb(0xda, 0xda, 0xda);
        const EDGE: Color32 = Color32::from_rgb(0xaa, 0xaa, 0xaa);
        const KEY: Color32 = Color32::from_rgb(0xf1, 0xf1, 0xf1);
        const KEY_HOVER: Color32 = Color32::from_rgb(0xea, 0xea, 0xea);
        const KEY_TEXT: Color32 = Color32::from_rgb(0x44, 0x44, 0x44);
        const TITLE: Color32 = Color32::from_rgb(0x42, 0x86, 0xf3);
        const RED: (Color32, Color32) = (Color32::from_rgb(0xe7, 0x4c, 0x3c), Color32::from_rgb(0xc0, 0x39, 0x2b));
        const GREEN: (Color32, Color32) = (Color32::from_rgb(0x2e, 0xcc, 0x71), Color32::from_rgb(0x27, 0xae, 0x60));

        let ctx = ui.ctx().clone();
        if let Some(r) = ctx.input(|i| i.viewport().outer_rect) {
            let pos = [r.min.x.round(), r.min.y.round()];
            if self.s.calc_pos != Some(pos) {
                self.s.calc_pos = Some(pos);
            }
        }
        let full = ui.max_rect();
        let w = 214.0;
        let total = Rect::from_min_size(full.min, vec2(w, full.height().min(if self.calc_min { 43.0 } else { 312.0 })));
        let p = ui.painter().clone();
        p.rect_filled(total, 5.0, Color32::from_rgb(0x99, 0x99, 0x99));
        p.rect_filled(Rect::from_min_max(total.min, total.max - vec2(0.0, 7.0)), 5.0, BODY);
        p.rect_stroke(total, 5.0, Stroke::new(1.0, EDGE), StrokeKind::Inside);

        // Title bar (drag handle).
        let title = Rect::from_min_size(total.min, vec2(w, 36.0));
        p.rect_filled(title, CornerRadius { nw: 4, ne: 4, sw: 0, se: 0 }, TITLE);
        let drag = ui.interact(title, ui.scope_id().with("calc-title"), Sense::click_and_drag());
        if primary_drag_started(&drag) {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
        p.text(title.left_center() + vec2(10.0, 0.0), Align2::LEFT_CENTER, "Normal Calculator", FontId::proportional(14.0), Color32::WHITE);
        let tb = |ui: &mut Ui, x: f32, id: &str, label: &str| {
            let r = Rect::from_center_size(pos2(title.left() + x, title.center().y), vec2(22.0, 22.0));
            let resp = ui.interact(r, ui.scope_id().with(id), Sense::click());
            ui.painter().rect_stroke(r, 4.0, Stroke::new(1.0, Color32::from_white_alpha(128)), StrokeKind::Inside);
            ui.painter().text(r.center(), Align2::CENTER_CENTER, label, strong(13.0), Color32::WHITE);
            resp.clicked()
        };
        if tb(ui, w - 50.0, "min", if self.calc_min { "□" } else { "_" }) {
            self.calc_min = !self.calc_min;
        }
        if tb(ui, w - 22.0, "close", "×") {
            self.calc_open = false;
        }
        if self.calc_min {
            return;
        }

        // Keyboard (our addition; the exam calculator is mouse-only).
        let mut keys = Vec::new();
        ctx.input(|i| {
            for e in &i.events {
                match e {
                    egui::Event::Text(t) => {
                        for ch in t.chars() {
                            let k = match ch {
                                '0'..='9' | '.' | '+' | '-' | '*' | '/' | '%' => Some(ch.to_string()),
                                'x' | 'X' => Some("*".into()),
                                '=' => Some("equals".into()),
                                _ => None,
                            };
                            keys.extend(k);
                        }
                    }
                    egui::Event::Key { key, pressed: true, modifiers, .. } if !modifiers.ctrl && !modifiers.alt => match key {
                        egui::Key::Enter => keys.push("equals".into()),
                        egui::Key::Backspace => keys.push("back".into()),
                        egui::Key::Delete | egui::Key::Escape => keys.push("clear".into()),
                        _ => {}
                    },
                    _ => {}
                }
            }
        });

        let body = Rect::from_min_size(title.left_bottom() + vec2(10.0, 10.0), vec2(w - 20.0, 0.0));
        let screen = |p: &egui::Painter, y: f32, text: &str, color: Color32| {
            let r = Rect::from_min_size(pos2(body.left(), y), vec2(body.width(), 30.0));
            p.rect_filled(r, 3.0, EDGE);
            p.rect_filled(Rect::from_min_max(r.min + vec2(1.0, 1.0), r.max - vec2(1.0, 3.0)), 2.0, Color32::WHITE);
            let clip = p.with_clip_rect(r.shrink(2.0));
            clip.text(r.right_center() - vec2(6.0, 1.0), Align2::RIGHT_CENTER, text, FontId::proportional(17.0), color);
            r
        };
        let view = self.calc.view();
        let (expr, disp, mem) = (view.expression.to_string(), view.display.to_string(), view.memory);
        screen(&p, body.top(), &expr, Color32::from_rgb(0x33, 0x33, 0x33));
        let r2 = screen(&p, body.top() + 37.0, &disp, Color32::BLACK);
        if mem {
            p.text(r2.left_top() + vec2(5.0, 2.0), Align2::LEFT_TOP, "M", strong(12.0), Color32::from_rgb(0x44, 0x44, 0x44));
        }

        // (id, label, col, row, colspan, rowspan, style) matching the CSS grid auto-placement.
        #[rustfmt::skip]
        const GRID: [(&str, &str, u8, u8, u8, u8, u8); 27] = [
            ("MC","MC",0,0,1,1,0),("MR","MR",1,0,1,1,0),("MS","MS",2,0,1,1,0),("M+","M+",3,0,1,1,0),("M-","M-",4,0,1,1,0),
            ("back","←",0,1,2,1,1),("clear","C",2,1,1,1,1),("negate","+/-",3,1,1,1,1),("sqrt","√",4,1,1,1,0),
            ("7","7",0,2,1,1,0),("8","8",1,2,1,1,0),("9","9",2,2,1,1,0),("/","/",3,2,1,1,0),("%","%",4,2,1,1,0),
            ("4","4",0,3,1,1,0),("5","5",1,3,1,1,0),("6","6",2,3,1,1,0),("*","*",3,3,1,1,0),("reciprocal","1/x",4,3,1,1,0),
            ("1","1",0,4,1,1,0),("2","2",1,4,1,1,0),("3","3",2,4,1,1,0),("-","-",3,4,1,1,0),("equals","=",4,4,1,2,2),
            ("0","0",0,5,2,1,0),(".",".",2,5,1,1,0),("+","+",3,5,1,1,0),
        ];
        let top = body.top() + 74.0;
        for (id, label, c, r, cs, rs, style) in GRID {
            let min = pos2(body.left() + c as f32 * 40.0, top + r as f32 * 30.0);
            let size = vec2(cs as f32 * 35.0 + (cs - 1) as f32 * 5.0, rs as f32 * 25.0 + (rs - 1) as f32 * 5.0);
            let rect = Rect::from_min_size(min, size);
            let resp = ui.interact(rect, ui.scope_id().with(id), Sense::click());
            let down = resp.is_pointer_button_down_on();
            let (fill, edge, text_col, font) = match style {
                1 => (RED.0, RED.1, Color32::WHITE, strong(12.0)),
                2 => (GREEN.0, GREEN.1, Color32::WHITE, strong(20.0)),
                _ => (if resp.hovered() { KEY_HOVER } else { KEY }, EDGE, KEY_TEXT, strong(12.0)),
            };
            let bottom = if down { 1.0 } else { 3.0 };
            p.rect_filled(rect, 4.0, edge);
            p.rect_filled(Rect::from_min_max(rect.min + vec2(1.0, 1.0), rect.max - vec2(1.0, bottom)), 3.0, fill);
            p.text(rect.center() - vec2(0.0, bottom / 2.0), Align2::CENTER_CENTER, label, font, text_col);
            if resp.clicked() {
                keys.push(id.to_string());
            }
        }
        for k in keys {
            let _ = self.calc.press(&k);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One frame of a bar with a background and one button, with `events`: (the background's
    /// hover, whether the button saw the press, `bar_press`).
    fn press_frame(ctx: &egui::Context, events: Vec<egui::Event>) -> (bool, bool, Option<egui::Pos2>) {
        let bar = Rect::from_min_size(pos2(10.0, 10.0), vec2(500.0, 56.0));
        let button = Rect::from_center_size(pos2(470.0, 38.0), vec2(32.0, 32.0));
        let raw = egui::RawInput { events, screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))), ..Default::default() };
        let mut out = (false, false, None);
        let _ = ctx.run_ui(raw, |ui| {
            let bg = ui.interact(bar, ui.scope_id().with("bg"), Sense::click());
            let b = ui.interact(button, ui.scope_id().with("button"), Sense::click());
            out = (bg.hovered(), b.is_pointer_button_down_on(), bar_press(ui, bar, &[button]));
        });
        out
    }

    fn press(at: egui::Pos2) -> egui::Event {
        egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() }
    }

    #[test]
    fn a_quick_press_and_drag_off_the_bar_still_grabs_it_but_a_button_press_never_does() {
        let ctx = egui::Context::default();
        press_frame(&ctx, vec![]);
        // Pressed on the bar, and the pointer already 300 px below it when the frame runs.
        let on_bar = pos2(150.0, 40.0);
        let (hovered, _, at) = press_frame(&ctx, vec![egui::Event::PointerMoved(on_bar), press(on_bar), egui::Event::PointerMoved(pos2(150.0, 340.0))]);
        assert!(!hovered, "the hover check the bar used to rely on misses this press");
        assert_eq!(at, Some(on_bar));
        press_frame(&ctx, vec![egui::Event::PointerButton { pos: pos2(150.0, 340.0), button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() }]);
        // Pressed on a button: the button's, not a drag.
        let on_button = pos2(470.0, 38.0);
        let (_, button_down, at) = press_frame(&ctx, vec![egui::Event::PointerMoved(on_button), press(on_button)]);
        assert!(button_down);
        assert_eq!(at, None);
    }
}
