//! Idle timer bar: after a few seconds without the mouse on it, the pill folds into a small ball
//! drawn like the LockIn mark: a clock ring that fills with the phase, a hand at its end, and the
//! calibration ball's blue in the middle (amber looking away, red on a blocked site or alarm).
//! Resting the mouse on it, clicking it, an alert or a quick add unfolds the pill again.
//!
//! The window keeps the pill's size the whole time: resizing it to a small square made Windows
//! flash the old picture stretched or squeezed for a frame. Instead the window's hit shape (its
//! region) follows what is drawn: the pill, the morph, or only the ball, so the rest of the strip
//! lets clicks through to the window below while the ball itself can be grabbed.
//!
//! Both the pill and the ball drag straight away (a few pixels of movement tell a drag from a
//! click), and the window always stays whole inside the work area of its monitor (taskbar left
//! clear, monitors at negative coordinates and their own scaling included), see `crate::bounds`.
//! Near an edge the ball sits off-centre in the window, so it can reach the corner while the pill
//! it unfolds into still fits on screen; the ball keeps its place on screen through unfold and
//! fold.

use crate::bounds::{self, Px};
use crate::theme;
use eframe::egui::{self, vec2, CornerRadius, Pos2, Rect, Stroke, StrokeKind, Ui, Vec2};
use std::time::{Duration, Instant};

/// Pill ⇄ ball morph time, shared with the calibration ball so both unfold alike.
pub const MORPH: f32 = 0.45;
/// Ball radius.
pub const R: f32 = 11.0;
/// The clock ball's outer edge (its backing disc) from the centre.
pub const EXTENT: f32 = R + 5.5 + 1.75 + 3.0;
/// Folded, a cursor within this distance of the ball's centre unfolds it.
const HOVER: f32 = 32.0;
/// The cursor rests this long on the ball before it unfolds, so a quick grab drags the ball.
const DWELL: Duration = Duration::from_millis(300);
/// Movement (physical pixels) with the button held that makes a press a drag, not a click.
const DRAG_PX: i32 = 3;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stage {
    Open,
    Folding,
    Folded,
    Unfolding,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DragKind {
    Ball,
    Pill,
}

#[derive(Clone, Copy, Debug)]
struct Drag {
    kind: DragKind,
    /// Cursor minus the dragged point (ball centre or window corner), physical pixels.
    grab: (i32, i32),
    start: (i32, i32),
    moved: bool,
}

pub struct Fold {
    pub stage: Stage,
    since: Instant,
    /// Last time the cursor was over the pill (or the ball).
    touched: Instant,
    /// Ball centre within the window (points): the pill's middle unless the ball was dragged
    /// toward an edge.
    pub ball: Vec2,
    hover_from: Option<Instant>,
    /// The ball was just dropped with the cursor still on it: no unfold until the cursor leaves.
    hover_block: bool,
    drag: Option<Drag>,
    /// Hit shape last given to the window (window pixels, corner radius); `None` = whole window.
    shape: Option<Option<(Px, i32)>>,
    /// Gradient meshes: the bar or the morph, the clock's disc, the ball's core.
    pub glow: [crate::glow::Cache; 3],
}

impl Default for Fold {
    fn default() -> Self {
        Fold {
            stage: Stage::Open,
            since: Instant::now(),
            touched: Instant::now(),
            ball: crate::ui::PILL / 2.0,
            hover_from: None,
            hover_block: false,
            drag: None,
            shape: None,
            glow: Default::default(),
        }
    }
}

fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// Whether a press that has travelled `(dx, dy)` physical pixels is a drag yet.
pub fn is_drag(dx: i32, dy: i32) -> bool {
    dx.abs().max(dy.abs()) >= DRAG_PX
}

impl Fold {
    /// Ball centre on screen (points) for a window at `home`.
    pub fn ball_center(&self, home: Pos2) -> Pos2 {
        home + self.ball
    }

    pub fn is_open(&self) -> bool {
        self.stage == Stage::Open
    }

    pub fn dragging(&self) -> bool {
        self.drag.is_some_and(|d| d.moved)
    }

    fn go(&mut self, stage: Stage) {
        self.stage = stage;
        self.since = Instant::now();
    }

    /// Snap back to the full pill (calibration takes the window over). The ball keeps its place
    /// in the bar, so the next fold goes where the last one was.
    pub fn reset(&mut self) {
        self.stage = Stage::Open;
        self.touched = Instant::now();
        self.drag = None;
    }

    /// How far folded the bar is drawn right now: 0 the pill, 1 the ball.
    pub fn progress(&self) -> f32 {
        let t = self.since.elapsed().as_secs_f32() / MORPH;
        match self.stage {
            Stage::Open => 0.0,
            Stage::Folded => 1.0,
            Stage::Folding => ease(t),
            Stage::Unfolding => 1.0 - ease(t),
        }
    }

    /// The whole window takes the mouse again (the calibration ball resizes and moves it).
    pub fn release_shape(&mut self, hwnd: isize) {
        if hwnd != 0 && self.shape != Some(None) {
            bounds::set_hit_shape(hwnd, None, 0);
            self.shape = Some(None);
        }
    }

    /// The pill's background was pressed with the primary button at `at` (window points): it
    /// follows the cursor once the press moves a few pixels.
    pub fn press_pill(&mut self, hwnd: isize, at: Pos2, ppp: f32) {
        if let Some(w) = bounds::window_rect(hwnd) {
            let grab = ((at.x * ppp).round() as i32, (at.y * ppp).round() as i32);
            self.drag = Some(Drag { kind: DragKind::Pill, grab, start: (w.l + grab.0, w.t + grab.1), moved: false });
        }
    }

    /// The ball was pressed at `at` (window points).
    fn press_ball(&mut self, hwnd: isize, at: Pos2, ppp: f32) {
        if let Some(w) = bounds::window_rect(hwnd) {
            let px = |v: f32| (v * ppp).round() as i32;
            let start = (w.l + px(at.x), w.t + px(at.y));
            let centre = (w.l + px(self.ball.x), w.t + px(self.ball.y));
            self.drag = Some(Drag { kind: DragKind::Ball, grab: (start.0 - centre.0, start.1 - centre.1), start, moved: false });
        }
    }

    /// Follow the cursor while the button is held; on release a ball press that never moved is a
    /// click and unfolds it.
    fn drag_step(&mut self, hwnd: isize, ppp: f32) {
        let Some(mut d) = self.drag else { return };
        let (Some(c), Some(win)) = (bounds::cursor(), bounds::window_rect(hwnd)) else { return };
        if !bounds::primary_held() {
            self.drag = None;
            if d.kind == DragKind::Ball {
                if d.moved {
                    self.hover_block = true;
                } else {
                    self.touched = Instant::now();
                    self.go(Stage::Unfolding);
                }
            }
            return;
        }
        d.moved |= is_drag(c.0 - d.start.0, c.1 - d.start.1);
        self.drag = Some(d);
        if !d.moved {
            return;
        }
        let target = (c.0 - d.grab.0, c.1 - d.grab.1);
        let size = (win.w(), win.h());
        let at = match d.kind {
            DragKind::Pill => {
                self.ball = crate::ui::PILL / 2.0;
                let r = win.at(target.0, target.1);
                bounds::clamp(r, bounds::work_area(r))
            }
            DragKind::Ball => {
                let area = bounds::work_area(Px::new(target.0, target.1, 1, 1));
                let (w, off) = bounds::fold_layout(target, (EXTENT * ppp).ceil() as i32, size, area);
                self.ball = vec2(off.0 as f32, off.1 as f32) / ppp;
                w
            }
        };
        if (at.l, at.t) != (win.l, win.t) {
            bounds::move_window(hwnd, at.l, at.t);
        }
    }

    /// Advance one frame; true when the full pill should be drawn. `hwnd` is the timer bar's
    /// window, `hold_open` true while something needs the full pill, `fold_after` the idle delay
    /// (`None` = never fold).
    pub fn frame(&mut self, ui: &mut Ui, hwnd: isize, pill: Vec2, look: &Look, hold_open: bool, fold_after: Option<Duration>) -> bool {
        let ctx = ui.ctx().clone();
        let now = Instant::now();
        let ppp = ctx.pixels_per_point();
        let origin = ui.max_rect().min;
        self.drag_step(hwnd, ppp);
        if self.drag.is_some() {
            ctx.request_repaint();
        } else if let Some(w) = bounds::window_rect(hwnd) {
            // Restored from an old position, a monitor unplugged, the scaling changed: back inside.
            let inside = bounds::clamp(w, bounds::work_area(w));
            if inside != w {
                bounds::move_window(hwnd, inside.l, inside.t);
            }
        }
        let cursor = bounds::cursor().zip(bounds::window_rect(hwnd)).map(|(c, w)| origin + vec2((c.0 - w.l) as f32, (c.1 - w.t) as f32) / ppp);
        let pill_rect = Rect::from_min_size(origin, pill).shrink(crate::ui::PILL_INSET);
        let ball = origin + self.ball;
        // The hover zone stays inside the pill's height: a cursor that unfolds the ball must also
        // hold the pill open, or one resting at the zone's edge would unfold and refold forever.
        let on_ball = cursor.is_some_and(|c| c.distance(ball) <= HOVER.min(pill_rect.height() / 2.0));
        if !on_ball {
            self.hover_block = false;
        }
        let over = match self.stage {
            Stage::Folded => {
                let resting = on_ball && !self.hover_block && self.drag.is_none();
                let since = if resting { *self.hover_from.get_or_insert(now) } else { now };
                if !resting {
                    self.hover_from = None;
                } else if now - since < DWELL {
                    ctx.request_repaint_after(DWELL - (now - since));
                }
                resting && now - since >= DWELL
            }
            _ => cursor.is_some_and(|c| pill_rect.contains(c)) || self.drag.is_some(),
        };
        if over || hold_open {
            self.touched = now;
        }
        // A press on the ball (folded, or still mostly the ball while unfolding) grabs the ball.
        // Judged where the button went down, not where the cursor is by the time this frame runs.
        let press = ctx.input(|i| if i.pointer.primary_pressed() { i.pointer.press_origin() } else { None });
        if let (Some(at), None, true) = (press, self.drag, hwnd != 0) {
            let ballish = match self.stage {
                Stage::Folded => true,
                Stage::Unfolding => self.since.elapsed().as_secs_f32() < MORPH * 0.5,
                _ => false,
            };
            if ballish && at.distance(ball) <= HOVER.min(pill_rect.height() / 2.0) {
                self.go(Stage::Folded);
                self.press_ball(hwnd, at - origin.to_vec2(), ppp);
            }
        }
        let p = ui.painter().clone();
        let (draw_pill, _k) = match self.stage {
            Stage::Open => {
                match fold_after {
                    Some(after) if !hold_open && self.drag.is_none() => {
                        let idle = self.touched.elapsed();
                        if idle >= after {
                            self.go(Stage::Folding);
                            ctx.request_repaint();
                        } else {
                            ctx.request_repaint_after(after - idle);
                        }
                    }
                    _ => {}
                }
                (true, 0.0)
            }
            Stage::Folding | Stage::Unfolding => {
                ctx.request_repaint();
                if self.stage == Stage::Folding && (over || hold_open) {
                    // Changed course mid-fold: unfold from the current shape (k stays put).
                    let back = 1.0 - ease(self.since.elapsed().as_secs_f32() / MORPH).cbrt();
                    self.stage = Stage::Unfolding;
                    self.since = now - Duration::from_secs_f32(back * MORPH);
                }
                let t = self.since.elapsed().as_secs_f32();
                let k = if self.stage == Stage::Folding { ease(t / MORPH) } else { 1.0 - ease(t / MORPH) };
                // The pill shrinks into the ball's own disc and the clock fades in over the last
                // part, so the folded ball takes over without a pop.
                let [body, disc, core] = &mut self.glow;
                let glow = |cache| look.glow.then_some(Glow { cache, from: look.halo, to: look.tone });
                if look.clock {
                    morph(&p, pill_rect, ball, k, look.fill, look.fill, look.edge, EXTENT, glow(body));
                    let mut q = p.clone();
                    q.multiply_opacity(((k - 0.6) / 0.4).clamp(0.0, 1.0));
                    clock_ball(&q, ball, look, [disc, core]);
                } else {
                    morph(&p, pill_rect, ball, k, look.fill, look.tone, look.edge, R, glow(body));
                }
                if t >= MORPH {
                    let next = if self.stage == Stage::Folding { Stage::Folded } else { Stage::Open };
                    self.go(next);
                }
                (false, k)
            }
            Stage::Folded => {
                if hold_open || (over && self.drag.is_none()) {
                    self.go(Stage::Unfolding);
                    ctx.request_repaint();
                }
                // Cursor polling for the hover (the ball sees no events once the cursor is off it).
                ctx.request_repaint_after(Duration::from_millis(150));
                let [_, disc, core] = &mut self.glow;
                clock_ball(&p, ball, look, [disc, core]);
                (false, 1.0)
            }
        };
        // Hit shape: what is drawn, so the empty rest of the strip lets clicks through. While
        // morphing it stays the whole pill: reshaping the window every frame of the morph made it
        // hitch, and the morph never leaves the pill's rect.
        if hwnd != 0 {
            let shape = if self.stage == Stage::Folded {
                let halo = if look.glow { 2.0 * crate::glow::BALL_HALO } else { 0.0 };
                Rect::from_center_size(ball, Vec2::splat(EXTENT * 2.0 + 2.0 + halo))
            } else {
                pill_rect.expand(if look.glow { crate::glow::PILL_HALO + 1.0 } else { 1.0 })
            };
            let to_px = |v: f32| (v * ppp).round() as i32;
            let r = shape.translate(-origin.to_vec2());
            let px = Px { l: to_px(r.left()), t: to_px(r.top()), r: to_px(r.right()), b: to_px(r.bottom()) };
            let want = Some((px, px.h() / 2));
            if self.shape != Some(want) {
                bounds::set_hit_shape(hwnd, Some(px), px.h() / 2);
                self.shape = Some(want);
            }
        }
        draw_pill
    }
}

/// The bar's halo and gradient during a morph: halo colour `from` on the pill, `to` on the ball.
pub struct Glow<'a> {
    pub cache: &'a mut crate::glow::Cache,
    pub from: egui::Color32,
    pub to: egui::Color32,
}

/// The pill ⇄ ball morph: `k` 0 is the full pill rect, 1 a disc of `radius` at `ball`. The fill
/// blends from the pill's to `tone` and the edge fades out on the way. With `glow`, the fill is the
/// gradient surface turning into the ball's lit core (when `tone` differs from `fill`) and the
/// halo follows the shape.
#[allow(clippy::too_many_arguments)]
pub fn morph(p: &egui::Painter, full: Rect, ball: Pos2, k: f32, fill: egui::Color32, tone: egui::Color32, edge: egui::Color32, radius: f32, glow: Option<Glow<'_>>) {
    let small = Rect::from_center_size(ball, Vec2::splat(radius * 2.0));
    let rect = Rect::from_min_max(full.min.lerp(small.min, k), full.max.lerp(small.max, k));
    match glow {
        Some(g) => crate::glow::Body::fold(rect, k, fill, tone, g.from, g.to, tone != fill).draw(p, g.cache),
        None => {
            p.rect_filled(rect, CornerRadius::same(255), fill.lerp_to_gamma(tone, k));
        }
    }
    p.rect_stroke(rect, CornerRadius::same(255), Stroke::new(1.0, edge.gamma_multiply(1.0 - k)), StrokeKind::Inside);
}

/// Colours and progress for the folded ball (and the fold morph).
pub struct Look {
    /// Ball colour: calibration blue, amber looking away, red on a blocked site or alarm.
    pub tone: egui::Color32,
    /// Clock ring colour (green focus, blue break, like the logo's ring).
    pub ring: egui::Color32,
    /// Theme background and edge of the pill.
    pub fill: egui::Color32,
    pub edge: egui::Color32,
    /// Share of the phase done, 0..1.
    pub progress: f32,
    /// Clock ring and hand around the ball; off draws the plain ball.
    pub clock: bool,
    /// The bar's status colour: its halo, which the ball's own takes over as it folds.
    pub halo: egui::Color32,
    /// Gradient surfaces and halos (Settings → Timer bar → Glow effects).
    pub glow: bool,
}

/// The LockIn mark as a live clock: the phase fills the ring with round ends, a hand points at
/// where it has reached, and the state-coloured ball sits in the middle. `glow` holds the
/// disc's and the core's meshes.
fn clock_ball(p: &egui::Painter, c: Pos2, look: &Look, glow: [&mut crate::glow::Cache; 2]) {
    use crate::glow::Body;
    let [disc_mesh, core_mesh] = glow;
    // A dark rim keeps the ball readable on light pages and busy wallpapers alike.
    let rim = Stroke::new(1.0, egui::Color32::from_black_alpha(150));
    let mut core = |p: &egui::Painter, halo: bool| {
        if look.glow {
            let ball = Body::ball(c, R, look.tone, look.tone);
            Body { halo_alpha: if halo { ball.halo_alpha } else { 0.0 }, ..ball }.draw(p, core_mesh);
        } else {
            p.circle_filled(c, R, look.tone);
        }
    };
    if !look.clock {
        core(p, true);
        p.circle_stroke(c, R + 0.5, rim);
        return;
    }
    let ring_r = R + 5.5;
    let width = 3.5;
    let disc = ring_r + width / 2.0 + 3.0;
    if look.glow {
        Body::disc(c, disc, look.fill, look.tone).draw(p, disc_mesh);
    } else {
        p.circle_filled(c, disc, look.fill);
    }
    p.circle_stroke(c, disc - 0.5, rim);
    p.circle_stroke(c, disc - 1.5, Stroke::new(1.0, look.edge));
    p.circle_stroke(c, ring_r, Stroke::new(width, theme::RAISED));
    let frac = look.progress.clamp(0.0, 1.0);
    let angle = |f: f32| -std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * f;
    let at = |f: f32, r: f32| c + egui::vec2(angle(f).cos(), angle(f).sin()) * r;
    if frac > 0.0 {
        crate::ui::arc(p, c, ring_r, frac, Stroke::new(width, look.ring));
        // Round caps, as in the logo.
        p.circle_filled(at(0.0, ring_r), width / 2.0, look.ring);
        p.circle_filled(at(frac, ring_r), width / 2.0, look.ring);
    }
    core(p, false);
    // Hand toward the ring's end, drawn into the ball in the theme's dark, with the logo's light hub.
    p.line_segment([c, at(frac, R - 2.5)], Stroke::new(2.2, theme::BG));
    p.circle_filled(c, 2.4, theme::TEXT);
}
