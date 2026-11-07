//! Gradient surfaces and soft glows for the timer bar, the ball and the screen-edge pulse.
//!
//! egui has no gradient fills, so these are meshes with per-vertex colours: a stadium (the bar,
//! the ball, and every shape of the fold between them) filled from a centre vertex, with a one
//! pixel feather and a soft halo outside it, and a frame of quads around a monitor for the pulse.
//! Each mesh is rebuilt in place, in a `Cache` that keeps its buffers, only when its inputs
//! change; vertex counts are fixed, so nothing grows with time or screen size.
//!
//! The screen-edge pulse (`Pulse`) is one gentle swell and fade when the timer starts or the
//! phase changes. It never starts while effects are off, Windows animations are off, or a
//! calibration runs, and stops at once when any of those turns on.

use crate::pomodoro::Phase;
use eframe::egui::{pos2, vec2, Color32, Mesh, Pos2, Rect, Shape, Vec2};
use std::f32::consts::{FRAC_PI_2, PI, TAU};
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Halo reach outside the timer bar (points).
pub const PILL_HALO: f32 = 6.0;
/// Halo reach outside the folded ball (points).
pub const BALL_HALO: f32 = 7.0;
const PILL_HALO_ALPHA: f32 = 0.22;
const BALL_HALO_ALPHA: f32 = 0.34;
/// The bar's surface: this much lighter at the top and darker at the bottom, and the status
/// colour washed in from the left by at most this much. Small enough that text keeps its contrast.
const SURFACE_LIGHT: f32 = 0.04;
const SURFACE_DARK: f32 = 0.12;
const SURFACE_WASH: f32 = 0.08;
/// The ball's core: lit toward white at its highlight, shaded toward black at its bottom edge.
const CORE_LIGHT: f32 = 0.38;
const CORE_SHADE: f32 = 0.22;
/// Segments per half circle of a stadium.
const CAP_SEGMENTS: usize = 20;
/// Points of a stadium's outline.
const OUTLINE: usize = 2 * (CAP_SEGMENTS + 1);

/// One mesh kept between frames: rebuilt in place (its buffers kept) only when its key changes.
/// egui drops last frame's copy before the next frame, so the rebuild needs no new allocation.
#[derive(Default)]
pub struct Cache {
    key: Option<u64>,
    mesh: Arc<Mesh>,
}

impl Cache {
    pub fn shape(&mut self, key: u64, build: impl FnOnce(&mut Mesh)) -> Shape {
        if self.key != Some(key) {
            let mesh = Arc::make_mut(&mut self.mesh);
            // `Mesh::clear` frees the vertex buffer; keep both.
            mesh.indices.clear();
            mesh.vertices.clear();
            build(mesh);
            self.key = Some(key);
        }
        Shape::Mesh(self.mesh.clone())
    }
}

fn hash_of(parts: &[f32], colors: &[Color32]) -> u64 {
    let mut h = std::hash::DefaultHasher::new();
    for p in parts {
        p.to_bits().hash(&mut h);
    }
    for c in colors {
        c.to_array().hash(&mut h);
    }
    h.finish()
}

/// `base` moved toward the opaque colour `rgb` by `t`, keeping `base`'s alpha (premultiplied).
fn toward(base: Color32, rgb: Color32, t: f32) -> Color32 {
    let a = base.a() as f32 / 255.0;
    let scaled = |c: u8| (c as f32 * a).round() as u8;
    let target = Color32::from_rgba_premultiplied(scaled(rgb.r()), scaled(rgb.g()), scaled(rgb.b()), base.a());
    base.lerp_to_gamma(target, t.clamp(0.0, 1.0))
}

fn lerp(a: f32, b: f32, k: f32) -> f32 {
    // Exactly `a` at 0 and `b` at 1, so the fold's ends match the bar and the ball.
    a * (1.0 - k) + b * k
}

/// A filled stadium (half circles at the ends; a circle when square) with its halo. `k` blends
/// the bar's surface (0) into the ball's lit core (1), so every frame of the fold is one shape.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Body {
    pub rect: Rect,
    /// The bar's background.
    pub fill: Color32,
    /// The ball's colour.
    pub tone: Color32,
    pub k: f32,
    /// Opaque halo colour, drawn at `halo_alpha` against the edge and fading out over `halo_width`.
    pub halo: Color32,
    pub halo_alpha: f32,
    pub halo_width: f32,
}

impl Body {
    /// The open timer bar; `status` tints its halo and the wash behind the progress ring.
    pub fn pill(rect: Rect, fill: Color32, status: Color32) -> Body {
        Body { rect, fill, tone: fill, k: 0.0, halo: status, halo_alpha: PILL_HALO_ALPHA, halo_width: PILL_HALO }
    }

    /// A ball of `radius` at `c`: lit `tone` core glowing in `halo`.
    pub fn ball(c: Pos2, radius: f32, tone: Color32, halo: Color32) -> Body {
        let rect = Rect::from_center_size(c, Vec2::splat(radius * 2.0));
        Body { rect, fill: tone, tone, k: 1.0, halo, halo_alpha: BALL_HALO_ALPHA, halo_width: BALL_HALO }
    }

    /// The clock's backing disc: the bar's surface, shrunk, with the ball's halo.
    pub fn disc(c: Pos2, radius: f32, fill: Color32, halo: Color32) -> Body {
        Body { fill, tone: fill, k: 0.0, ..Body::ball(c, radius, fill, halo) }
    }

    /// The fold `k` of the way from the bar (`fill`, halo `from`) to the ball (halo `to`): to
    /// `ball` in `tone` with `core`, else to the clock's `disc`. Equal to those at 1.
    pub fn fold(rect: Rect, k: f32, fill: Color32, tone: Color32, from: Color32, to: Color32, core: bool) -> Body {
        let k = k.clamp(0.0, 1.0);
        let halo = Body { rect, fill, tone: fill, k: 0.0, halo: from.lerp_to_gamma(to, k), halo_alpha: lerp(PILL_HALO_ALPHA, BALL_HALO_ALPHA, k), halo_width: lerp(PILL_HALO, BALL_HALO, k) };
        if core {
            Body { fill: if k >= 1.0 { tone } else { fill }, tone, k, ..halo }
        } else {
            halo
        }
    }

    pub fn key(&self) -> u64 {
        let r = self.rect;
        hash_of(&[r.min.x, r.min.y, r.max.x, r.max.y, self.k, self.halo_alpha, self.halo_width], &[self.fill, self.tone, self.halo])
    }

    /// Paint through `cache`. The painter's opacity (the bar's resting opacity, the clock fading
    /// in) goes into the cached colours: egui would otherwise copy the mesh to fade it each frame.
    pub fn draw(&self, p: &eframe::egui::Painter, cache: &mut Cache) {
        let opacity = p.opacity();
        let shape = cache.shape(self.key() ^ opacity.to_bits() as u64, |m| {
            self.build(m);
            if opacity < 1.0 {
                for v in &mut m.vertices {
                    v.color = v.color.gamma_multiply(opacity);
                }
            }
        });
        let mut p = p.clone();
        p.set_opacity(1.0);
        p.add(shape);
    }

    /// Outline point `i` of the stadium and its outward normal.
    fn outline(&self, i: usize) -> (Pos2, Vec2) {
        let r = self.rect;
        let radius = r.width().min(r.height()) / 2.0;
        let cy = r.center().y;
        let (centre, angle) = if i <= CAP_SEGMENTS {
            (pos2(r.right() - radius, cy), -FRAC_PI_2 + PI * i as f32 / CAP_SEGMENTS as f32)
        } else {
            (pos2(r.left() + radius, cy), FRAC_PI_2 + PI * (i - CAP_SEGMENTS - 1) as f32 / CAP_SEGMENTS as f32)
        };
        let n = vec2(angle.cos(), angle.sin());
        (centre + n * radius, n)
    }

    /// The bar's surface colour at `q`: lit from above, the status colour from the left.
    fn surface(&self, q: Pos2) -> Color32 {
        let r = self.rect;
        let v = ((q.y - r.top()) / r.height().max(1.0)).clamp(0.0, 1.0);
        let u = ((q.x - r.left()) / r.width().max(1.0)).clamp(0.0, 1.0);
        let lit = toward(self.fill, Color32::WHITE, SURFACE_LIGHT * (1.0 - v));
        let shaded = toward(lit, Color32::BLACK, SURFACE_DARK * v);
        toward(shaded, self.halo, SURFACE_WASH * (1.0 - u))
    }

    /// The ball's rim colour at `q`: its tone, shaded toward the bottom.
    fn core_edge(&self, q: Pos2) -> Color32 {
        let r = self.rect;
        let v = ((q.y - r.top()) / r.height().max(1.0)).clamp(0.0, 1.0);
        toward(self.tone, Color32::BLACK, CORE_SHADE * v)
    }

    fn highlight(&self) -> Pos2 {
        let radius = self.rect.width().min(self.rect.height()) / 2.0;
        self.rect.center() + vec2(-0.28, -0.32) * radius
    }

    pub fn build(&self, m: &mut Mesh) {
        let k = self.k.clamp(0.0, 1.0);
        let halo = self.halo.gamma_multiply(self.halo_alpha.clamp(0.0, 1.0));
        let outer = self.halo_width > 0.0 && self.halo_alpha > 0.0;
        let layers = if outer { 4 } else { 2 };
        m.reserve_vertices(1 + layers * OUTLINE);
        m.reserve_triangles(OUTLINE + (layers - 1) * OUTLINE * 2);
        // Centre: the bar's middle, moving to the ball's highlight as it folds.
        let centre = self.rect.center().lerp(self.highlight(), k);
        let lit = toward(self.tone, Color32::WHITE, CORE_LIGHT);
        m.colored_vertex(centre, self.surface(centre).lerp_to_gamma(lit, k));
        // Layers: the fill's edge half a pixel in, the feather half a pixel out, then the halo.
        let reach = [-0.5, 0.5, 0.5 + 0.35 * self.halo_width, 0.5 + self.halo_width];
        let alpha = [1.0, 1.0, 0.32, 0.0];
        for layer in 0..layers {
            for i in 0..OUTLINE {
                let (q, n) = self.outline(i);
                let at = q + n * reach[layer];
                let color = if layer == 0 { self.surface(q).lerp_to_gamma(self.core_edge(q), k) } else { halo.gamma_multiply(alpha[layer]) };
                m.colored_vertex(at, if layer == 1 && !outer { Color32::TRANSPARENT } else { color });
            }
        }
        let at = |layer: usize, i: usize| (1 + layer * OUTLINE + i % OUTLINE) as u32;
        for i in 0..OUTLINE {
            m.add_triangle(0, at(0, i), at(0, i + 1));
            for layer in 1..layers {
                m.add_triangle(at(layer - 1, i), at(layer - 1, i + 1), at(layer, i));
                m.add_triangle(at(layer, i), at(layer - 1, i + 1), at(layer, i + 1));
            }
        }
    }
}

// ------------------------------------------------------------------ screen-edge pulse

/// The pulse's whole length (seconds): a swell over `RISE`, then a slow fade.
pub const PULSE_SECS: f32 = 1.6;
const RISE: f32 = 0.35;
/// Strongest the edge colour gets, right at the screen edge.
const PEAK: f32 = 0.5;
/// Points per monitor edge of the pulse's frame.
const EDGE_SEGMENTS: usize = 12;

/// The pulse's strength `t` seconds in: 0 at the start, a smooth rise to 1 at `RISE`, a smooth
/// fall to 0 at `PULSE_SECS`, and 0 outside.
pub fn envelope(t: f32) -> f32 {
    if !(0.0..PULSE_SECS).contains(&t) {
        0.0
    } else if t < RISE {
        (t / RISE * FRAC_PI_2).sin()
    } else {
        let x = (t - RISE) / (PULSE_SECS - RISE);
        1.0 - x * x * (3.0 - 2.0 * x)
    }
}

/// How deep the glow reaches in from the edges of a `size` monitor (points).
pub fn depth(size: Vec2) -> f32 {
    (size.x.min(size.y) * 0.06).clamp(36.0, 90.0)
}

/// The frame of glow around `rect` (the monitor), `t` seconds into the pulse: `tint` at the top
/// shading into `accent` at the bottom, turning a little as it fades. Fully transparent at `depth`.
pub fn perimeter(m: &mut Mesh, rect: Rect, t: f32, tint: Color32, accent: Color32) {
    const POINTS: usize = 4 * EDGE_SEGMENTS;
    let strength = PEAK * envelope(t);
    let turn = 0.6 * (t / PULSE_SECS).clamp(0.0, 1.0);
    let d = depth(rect.size());
    let (c, half) = (rect.center(), rect.size() / 2.0);
    let corners = [rect.left_top(), rect.right_top(), rect.right_bottom(), rect.left_bottom()];
    let inward = [vec2(1.0, 1.0), vec2(-1.0, 1.0), vec2(-1.0, -1.0), vec2(1.0, -1.0)];
    let point = |i: usize| {
        let (edge, j) = (i / EDGE_SEGMENTS, i % EDGE_SEGMENTS);
        let (a, b) = (corners[edge], corners[(edge + 1) % 4]);
        let f = j as f32 / EDGE_SEGMENTS as f32;
        // Corners go in diagonally; along an edge, straight in.
        let n = if j == 0 { inward[edge] } else { (inward[edge] + inward[(edge + 1) % 4]) / 2.0 };
        (a.lerp(b, f), n)
    };
    let reach = [0.0, 0.35, 1.0];
    let alpha = [1.0, 0.3, 0.0];
    m.reserve_vertices(3 * POINTS);
    m.reserve_triangles(4 * POINTS);
    for layer in 0..3 {
        for i in 0..POINTS {
            let (q, n) = point(i);
            let rel = (q - c) / half;
            let angle = rel.y.atan2(rel.x);
            let mix = 0.5 + 0.5 * (angle + FRAC_PI_2 - turn * TAU / 4.0).cos();
            let color = accent.lerp_to_gamma(tint, mix).gamma_multiply(strength * alpha[layer]);
            m.colored_vertex(q + n * d * reach[layer], color);
        }
    }
    let at = |layer: usize, i: usize| (layer * POINTS + i % POINTS) as u32;
    for i in 0..POINTS {
        for layer in 1..3 {
            m.add_triangle(at(layer - 1, i), at(layer - 1, i + 1), at(layer, i));
            m.add_triangle(at(layer, i), at(layer - 1, i + 1), at(layer, i + 1));
        }
    }
}

/// Key for `perimeter`'s mesh (its colours change every frame of the pulse).
pub fn perimeter_key(rect: Rect, t: f32, tint: Color32, accent: Color32) -> u64 {
    hash_of(&[rect.min.x, rect.min.y, rect.max.x, rect.max.y, t], &[tint, accent])
}

/// Title of the pulse's window (also how `crate::window_frame` recognises it).
pub const WINDOW_TITLE: &str = "LockIn glow";

/// When to show the screen-edge pulse: on a timer start (or resume) and on a phase change.
#[derive(Default)]
pub struct Pulse {
    /// Timer state last seen (`running`, phase); `None` before the first look.
    seen: Option<(bool, Phase)>,
    started: Option<Instant>,
    phase: Option<Phase>,
    /// The frame's mesh, rebuilt in place each frame of the pulse.
    pub mesh: Cache,
}

impl Pulse {
    /// The timer state changed since the last `observe` (worth a frame to look at it).
    pub fn pending(&self, running: bool, phase: Phase) -> bool {
        self.seen != Some((running, phase))
    }

    /// Look at the timer. `blocked` (effects off, a calibration running) stops any pulse and
    /// starts none; a change seen while blocked is not replayed later. `motion` asks whether
    /// Windows animations are on, only when a pulse would start.
    pub fn observe(&mut self, now: Instant, running: bool, phase: Phase, blocked: bool, motion: impl FnOnce() -> bool) {
        let before = self.seen.replace((running, phase));
        if blocked {
            self.cancel();
            return;
        }
        let Some((was_running, was_phase)) = before else { return };
        if ((running && !was_running) || phase != was_phase) && motion() {
            self.started = Some(now);
            self.phase = Some(phase);
        }
    }

    pub fn cancel(&mut self) {
        self.started = None;
    }

    /// Seconds into the running pulse and the phase it marks; `None` (and the pulse over) once
    /// `PULSE_SECS` have passed.
    pub fn at(&mut self, now: Instant) -> Option<(f32, Phase)> {
        let t = now.saturating_duration_since(self.started?);
        if t >= Duration::from_secs_f32(PULSE_SECS) {
            self.started = None;
            return None;
        }
        Some((t.as_secs_f32(), self.phase.unwrap_or(Phase::Focus)))
    }
}

/// Windows' "Show animations" (Settings → Accessibility → Visual effects) is on.
pub fn system_animations() -> bool {
    use windows::core::BOOL;
    use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS};
    let mut on = BOOL(1);
    // SAFETY: SPI_GETCLIENTAREAANIMATION writes one BOOL to the out-parameter.
    let ok = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some((&mut on as *mut BOOL).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) };
    ok.is_err() || on.as_bool()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PillTheme;
    use crate::theme;

    fn built(b: &Body) -> Mesh {
        let mut m = Mesh::default();
        b.build(&mut m);
        m
    }

    /// How far `q` lies outside the stadium drawn in `r` (negative inside).
    fn outside(r: Rect, q: Pos2) -> f32 {
        let radius = r.width().min(r.height()) / 2.0;
        let x = q.x.clamp(r.left() + radius, r.right() - radius);
        q.distance(pos2(x, r.center().y)) - radius
    }

    const THEMES: [PillTheme; 3] = [PillTheme::Slate, PillTheme::Midnight, PillTheme::Glass];
    const TONES: [Color32; 5] = [theme::GAZE, theme::FOCUS, theme::CAUTION, theme::ALERT, theme::BREAK];

    #[test]
    fn the_bar_glow_stays_inside_its_window_and_hit_region_and_fades_to_nothing() {
        let window = Rect::from_min_size(Pos2::ZERO, crate::ui::PILL);
        let bar = crate::ui::pill_rect(Pos2::ZERO);
        // `crate::fold` gives the open bar this hit region (also what Windows draws).
        let region = bar.expand(PILL_HALO + 1.0);
        assert!(window.contains_rect(region), "the window leaves room for the whole halo");
        for t in THEMES {
            let m = built(&Body::pill(bar, theme::pill_colors(t).0, theme::FOCUS));
            for v in &m.vertices {
                assert!(outside(bar, v.pos) <= PILL_HALO + 1.0, "{:?} outside the hit region", v.pos);
            }
            let rim = &m.vertices[m.vertices.len() - OUTLINE..];
            assert!(rim.iter().all(|v| v.color == Color32::TRANSPARENT), "the halo ends fully transparent");
        }
    }

    #[test]
    fn the_bar_surface_keeps_its_theme_opacity_and_stays_close_to_its_colour() {
        for t in THEMES {
            let fill = theme::pill_colors(t).0;
            for status in TONES {
                let m = built(&Body::pill(crate::ui::pill_rect(Pos2::ZERO), fill, status));
                // The centre and the fill's edge: what text and icons sit on.
                for v in &m.vertices[..=OUTLINE] {
                    assert_eq!(v.color.a(), fill.a(), "never more see-through than the theme");
                    for (a, b) in v.color.to_array().iter().zip(fill.to_array()).take(3) {
                        assert!(a.abs_diff(b) <= 32, "{t:?}: surface {:?} drifts from fill {fill:?}", v.color);
                    }
                }
            }
        }
    }

    #[test]
    fn a_lit_ball_keeps_its_status_colour_lighter_at_the_highlight_than_at_the_bottom() {
        let dominant = |c: Color32| (0..3).max_by_key(|&i| c.to_array()[i]).unwrap();
        let sum = |c: Color32| c.r() as u32 + c.g() as u32 + c.b() as u32;
        for tone in TONES {
            let m = built(&Body::ball(pos2(50.0, 50.0), 11.0, tone, tone));
            for v in &m.vertices[..=OUTLINE] {
                assert_eq!(dominant(v.color), dominant(tone), "{tone:?} reads as another colour at {:?}", v.pos);
            }
            let bottom = m.vertices[1..=OUTLINE].iter().max_by(|a, b| a.pos.y.total_cmp(&b.pos.y)).unwrap();
            assert!(sum(m.vertices[0].color) > sum(tone) && sum(tone) > sum(bottom.color));
        }
    }

    #[test]
    fn the_fold_starts_as_the_bar_and_ends_as_the_ball_or_the_clock_disc() {
        let same = |a: &Mesh, b: &Mesh| {
            assert_eq!(a.indices, b.indices);
            for (x, y) in a.vertices.iter().zip(&b.vertices) {
                assert!(x.pos.distance(y.pos) < 1e-3, "{:?} vs {:?}", x.pos, y.pos);
                assert_eq!(x.color, y.color);
            }
        };
        let (fill, status, tone) = (theme::pill_colors(PillTheme::Glass).0, theme::FOCUS, theme::CAUTION);
        let bar = crate::ui::pill_rect(Pos2::ZERO);
        let c = bar.center();
        for core in [true, false] {
            same(&built(&Body::fold(bar, 0.0, fill, if core { tone } else { fill }, status, tone, core)), &built(&Body::pill(bar, fill, status)));
        }
        let ball = Rect::from_center_size(c, Vec2::splat(22.0));
        same(&built(&Body::fold(ball, 1.0, fill, tone, status, tone, true)), &built(&Body::ball(c, 11.0, tone, tone)));
        same(&built(&Body::fold(ball, 1.0, fill, fill, status, tone, false)), &built(&Body::disc(c, 11.0, fill, tone)));
    }

    #[test]
    fn a_cached_mesh_is_reused_unchanged_and_rebuilt_in_its_own_buffers() {
        let mut cache = Cache::default();
        let a = Body::pill(crate::ui::pill_rect(Pos2::ZERO), theme::SURFACE, theme::FOCUS);
        let first = cache.shape(a.key(), |m| a.build(m));
        let Shape::Mesh(first) = first else { panic!() };
        let again = cache.shape(a.key(), |_| panic!("same inputs rebuilt"));
        let Shape::Mesh(again) = again else { panic!() };
        assert!(Arc::ptr_eq(&first, &again));
        let buffer = first.vertices.as_ptr();
        // Last frame's shapes are gone by the next frame.
        drop((first, again));
        let b = Body { k: 0.5, ..a };
        let Shape::Mesh(next) = cache.shape(b.key(), |m| b.build(m)) else { panic!() };
        assert_eq!(next.vertices.as_ptr(), buffer, "rebuilt without a new allocation");
        assert_eq!(next.vertices, built(&b).vertices);
    }

    #[test]
    fn the_pulse_swells_once_and_fades_without_flicker() {
        assert_eq!(envelope(0.0), 0.0);
        assert_eq!(envelope(RISE), 1.0);
        assert_eq!(envelope(PULSE_SECS), 0.0);
        assert_eq!(envelope(-0.1), 0.0);
        let steps: Vec<f32> = (0..=170).map(|i| envelope(i as f32 * 0.01)).collect();
        for (i, w) in steps.windows(2).enumerate() {
            let t = i as f32 * 0.01;
            assert!((w[1] - w[0]).abs() < 0.05, "a jump at {t}s");
            if t + 0.01 <= RISE {
                assert!(w[1] >= w[0], "dips while rising at {t}s");
            } else if t >= RISE {
                assert!(w[1] <= w[0], "rises again at {t}s");
            }
        }
    }

    #[test]
    fn the_edge_glow_covers_the_monitor_edges_and_fades_inward_within_its_depth() {
        let monitor = Rect::from_min_size(pos2(-1366.0, -200.0), vec2(1366.0, 768.0));
        let d = depth(monitor.size());
        let mut m = Mesh::default();
        perimeter(&mut m, monitor, RISE, theme::FOCUS, theme::GAZE);
        let n = m.vertices.len() / 3;
        let edge_distance = |p: Pos2| (p.x - monitor.left()).min(monitor.right() - p.x).min(p.y - monitor.top()).min(monitor.bottom() - p.y);
        for v in &m.vertices[..n] {
            assert!(edge_distance(v.pos).abs() < 1e-3, "the outer ring sits on the screen edge");
            assert!(v.color.a() > 0 && v.color.a() as f32 <= PEAK * 255.0 + 1.0);
        }
        for v in &m.vertices[2 * n..] {
            assert!((edge_distance(v.pos) - d).abs() < 1e-2 && v.color == Color32::TRANSPARENT);
        }
        for corner in [monitor.left_top(), monitor.right_top(), monitor.right_bottom(), monitor.left_bottom()] {
            assert!(m.vertices[..n].iter().any(|v| v.pos.distance(corner) < 1e-3), "corner {corner:?} uncovered");
        }
        let mut start = Mesh::default();
        perimeter(&mut start, monitor, 0.0, theme::FOCUS, theme::GAZE);
        assert!(start.vertices.iter().all(|v| v.color == Color32::TRANSPARENT), "it fades in from nothing");
    }

    #[test]
    fn the_pulse_marks_starts_and_phase_changes_only_while_allowed_and_then_ends() {
        let t0 = Instant::now();
        let at = |s: f32| t0 + Duration::from_secs_f32(s);
        let yes = || true;
        let mut p = Pulse::default();
        // LockIn starting with a timer already running is no transition.
        p.observe(at(0.0), true, Phase::Focus, false, yes);
        assert_eq!(p.at(at(0.1)), None);
        p.observe(at(1.0), false, Phase::Focus, false, yes);
        assert_eq!(p.at(at(1.1)), None, "pausing is not a start");
        p.observe(at(2.0), true, Phase::Focus, false, yes);
        assert_eq!(p.at(at(2.5)).map(|x| x.1), Some(Phase::Focus));
        assert_eq!(p.at(at(2.01 + PULSE_SECS)), None);
        assert_eq!(p.at(at(2.1)), None, "over for good");
        p.observe(at(5.0), false, Phase::ShortBreak, false, yes);
        assert_eq!(p.at(at(5.2)).map(|x| x.1), Some(Phase::ShortBreak), "a phase change counts while stopped");
        // A calibration (or effects off) stops it at once, and what changed meanwhile never replays.
        p.observe(at(5.3), true, Phase::ShortBreak, true, yes);
        assert_eq!(p.at(at(5.4)), None);
        p.observe(at(6.0), true, Phase::ShortBreak, false, yes);
        assert_eq!(p.at(at(6.1)), None);
        // Windows animations off: no pulse, and the setting is only asked on a transition.
        let asked = std::cell::Cell::new(0);
        p.observe(at(7.0), true, Phase::ShortBreak, false, || { asked.set(asked.get() + 1); true });
        assert_eq!(asked.get(), 0);
        p.observe(at(8.0), true, Phase::Focus, false, || { asked.set(asked.get() + 1); false });
        assert_eq!((asked.get(), p.at(at(8.1))), (1, None));
    }
}
