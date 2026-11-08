//! The gaze ball: the timer pill folds into the gaze-coloured ball, which plays the calibration
//! tour across the monitor (the user follows it with their eyes, tips or turns their head, looks
//! at their book or around the room, then does it again leaning back), then flies home and
//! unfolds back into the pill. The vision worker samples while the tour runs; if the camera or
//! models are still starting, the ball breathes at its first spot until they are ready. The same
//! tour calibrates (its labelled looks become the positions) and checks tracking (each look is
//! judged as live checks would, and scored against its label).
//!
//! During the tour the pill window grows to a large click-through square that follows the ball.
//! The ball is drawn in screen coordinates against the window's actual position, so it stays put
//! on screen even when a move and a resize land a frame apart. Each resize is applied by the OS
//! right away (`set_geometry`), before the frame that asked is painted: eframe queues viewport
//! commands until after the frame is shown, so a commanded resize showed the last picture
//! stretched to the new size (a huge smeared pill), and drawing nothing instead left a blank.
//! Every frame draws the pill or ball at its place on screen, whatever size the window has.
//! A size the OS does not apply is refused explicitly: the tour is given up before it starts, and
//! on the way home the pill unfolds in the window as it is.
//!
//! Each new activity holds the tour (`TourClock`) with an instruction card beside the ball until
//! the user presses Space or clicks Continue; only the card then takes the mouse (the window's
//! hit region), the rest of the screen stays click-through. Esc or Stop on the card ends the tour.
//!
//! The tour runs on the monitor the timer bar is on (its whole area, in points from its real
//! origin, so monitors left of or above the primary one work).

use crate::fold::{morph, Glow, MORPH};
use crate::glow::Body;
use crate::policy::SCREEN_DOTS as DOTS;
use crate::theme;
use eframe::egui::{self, pos2, vec2, Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, Ui, Vec2, ViewportCommand};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Rising C-major pentatonic, one note per spot (repeating on long scripts).
const NOTES: [f32; 6] = [523.25, 587.33, 659.25, 783.99, 880.0, 1046.5];
/// Falling pair when a book or away cue starts ("look away now") and rising pair when the ball
/// calls the eyes back: the user can't see the ball during those cues.
const TO_BOOK: [f32; 2] = [659.25, 440.0];
const FROM_BOOK: [f32; 2] = [440.0, 880.0];
/// Note marking the start of the head turn.
const TURN_NOTE: f32 = 783.99;
const FLY: f32 = 0.55;
/// Glide from one spot to the next at the start of a cue.
const MOVE: f32 = 0.42;
/// Once a look-away cue runs, the ball glides to the monitor edge on that side and fades out over
/// this long; it stays hidden for the rest of the cue. `settle` keeps these seconds out of the looks.
const EXIT: f32 = 0.8;
/// Time for the OS to apply the final pill size/position before the pill trusts its own position.
const SETTLE: f32 = 0.2;
/// Longest the ball keeps asking for a resize the OS does not apply before treating it as refused.
const RESIZE_MAX: f32 = 0.35;
/// What the app reports when the window cannot grow to hold the tour.
pub const RESIZE_REFUSED: &str = "The window couldn't grow to show the calibration ball; nothing was changed. Try again.";
/// Longest wait in the middle for the worker's result (camera gone) before flying home anyway.
const HOLD_MAX: f32 = 6.0;
const R: f32 = 11.0;
/// Ball window side. The window trails the ball by a frame or two while it glides, so it is
/// large enough that the ball never leaves it mid-move, and holds the guide card beside it.
const BALL_WIN: f32 = 800.0;
/// Widest guide card (fits beside the ball on the window's inward half).
const CARD_W: f32 = 360.0;
/// Clearance kept between text or a card and the monitor's edges.
const EDGE: f32 = 12.0;
/// The startup card while the worker looks for a clear face. Preflight gives up on its own
/// (15 s for calibration and checks, 6 s for re-centring) and says what was wrong.
const STARTING: &str = "Sit facing the camera\nThe tour starts once the camera sees your face with both eyes clearly. If it can't, it stops by itself and says why.";
/// Longest the startup card waits for the worker, whatever it is stuck on (a camera driver that
/// never returns from opening): past the worker's own preflight limit and one stalled frame, so
/// the worker's advice normally comes first.
const START_MAX: f32 = 25.0;
pub const START_TIMEOUT: &str = "The camera didn't respond; close other apps using it or pick another camera in Settings, then try again.";

/// Whether the startup card gives up now, and why: the user stopped, or the worker has not
/// started the tour within `START_MAX` seconds.
fn startup_abandon(stopped: bool, waited: f32) -> Option<&'static str> {
    if stopped {
        Some(crate::vision::TOUR_STOPPED)
    } else if waited >= START_MAX {
        Some(START_TIMEOUT)
    } else {
        None
    }
}

/// How a Grow or Shrink resize went this frame.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Resize {
    /// The OS applied the asked geometry.
    Done,
    /// Not applied yet; ask again next frame.
    Retry,
    /// Still not applied after `RESIZE_MAX`: refused, never taken as applied.
    Refused,
}

fn resize_outcome(applied: bool, waited: f32) -> Resize {
    if applied {
        Resize::Done
    } else if waited >= RESIZE_MAX {
        Resize::Refused
    } else {
        Resize::Retry
    }
}

/// A window's outer top-left, client top-left and client size, in physical pixels.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Geo {
    outer: (i32, i32),
    client: (i32, i32),
    size: (i32, i32),
}

impl Geo {
    /// The window has its outer top-left at `outer` and a `size` client area (a pixel of rounding
    /// either way).
    fn fits(self, outer: (i32, i32), size: (i32, i32)) -> bool {
        let near = |a: (i32, i32), b: (i32, i32)| (a.0 - b.0).abs() <= 1 && (a.1 - b.1).abs() <= 1;
        near(self.outer, outer) && near(self.size, size)
    }
}

/// Move the window's outer top-left to `outer` and size its client area to `size` (physical
/// pixels) now, then read back what the OS applied; `None` if the window can't be queried.
fn set_geometry(hwnd: isize, outer: (i32, i32), size: (i32, i32)) -> Option<Geo> {
    use windows::Win32::Foundation::{HWND, POINT, RECT};
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, GetWindowRect, SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER};
    let h = HWND(hwnd as *mut _);
    let read = || -> Option<(RECT, RECT, POINT)> {
        let (mut w, mut c, mut o) = (RECT::default(), RECT::default(), POINT::default());
        // SAFETY: queries on this process's window with stack out-parameters.
        unsafe {
            GetWindowRect(h, &mut w).ok()?;
            GetClientRect(h, &mut c).ok()?;
            ClientToScreen(h, &mut o).as_bool().then_some(())?;
        }
        Some((w, c, o))
    };
    let (w, c, _) = read()?;
    // Any frame around the client area (none on the borderless pill) keeps its thickness.
    let edge = ((w.right - w.left) - (c.right - c.left), (w.bottom - w.top) - (c.bottom - c.top));
    // SAFETY: as above; a refusal shows in the read-back.
    let _ = unsafe { SetWindowPos(h, None, outer.0, outer.1, size.0 + edge.0, size.1 + edge.1, SWP_NOZORDER | SWP_NOACTIVATE) };
    let (w, c, o) = read()?;
    Some(Geo { outer: (w.left, w.top), client: (o.x, o.y), size: (c.right - c.left, c.bottom - c.top) })
}

/// What a cue asks of the user.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Act {
    /// Eyes on the ball, head still.
    Look,
    /// Ball rests; tip the head down and up with the eyes on it.
    Nod,
    /// Ball rests with arrows; turn the head left and right with the eyes on it.
    Turn,
    /// Eyes on the book until the rising chime; the ball dims in the middle.
    Book,
    /// Eyes past that side of the screen, into the room, until the rising chime; the ball glides
    /// off to that edge and disappears first (`path`).
    Away(Toward),
}

/// Which way a look-away cue sends the eyes (and the ball).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Toward {
    Left,
    Right,
}

/// What a cue's looks are: calibration keeps them as that target, Check tracking scores them
/// against it. `None` for cues that only move or explain.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Expect {
    Screen,
    Book,
    Away,
}

#[derive(Clone, Copy, Debug)]
pub struct Cue {
    pub act: Act,
    /// Ball spot as fractions of the monitor (x right, y down); book and away cues rest it here.
    pub at: [f32; 2],
    pub secs: f32,
    /// Caption beside the ball ("" for none).
    pub say: &'static str,
    /// The step's name in the Check tracking report.
    pub name: &'static str,
    pub expect: Option<Expect>,
    /// Taken leaning back: calibration saves these looks as the leaning-back position.
    pub lean: bool,
    /// The tour's own check: calibration doesn't learn from these looks, it judges them with the
    /// positions it just made and saves the score (`config::CalScore`).
    pub check: bool,
    /// Starts a new activity: the tour holds at its start (nothing sampled) with the instruction
    /// on screen until the user continues (Space, or the card's Continue).
    pub gate: bool,
}

impl Cue {
    const fn leaning(self) -> Cue {
        Cue { lean: true, ..self }
    }

    const fn checking(self) -> Cue {
        Cue { check: true, ..self }
    }

    const fn gated(self) -> Cue {
        Cue { gate: true, ..self }
    }
}

const fn cue(act: Act, at: [f32; 2], secs: f32, say: &'static str) -> Cue {
    Cue { act, at, secs, say, name: "", expect: None, lean: false, check: false, gate: false }
}

const fn step(act: Act, at: [f32; 2], secs: f32, say: &'static str, name: &'static str, expect: Expect) -> Cue {
    Cue { act, at, secs, say, name, expect: Some(expect), lean: false, check: false, gate: false }
}

const LOOK: f32 = 2.2;
const CHECK: f32 = 2.0;

/// Spots for the tour's check, between the ones it learns from.
pub const CHECK_DOTS: [[f32; 2]; 4] = [[0.27, 0.3], [0.73, 0.25], [0.7, 0.72], [0.3, 0.78]];

/// The calibration tour: centre, edges and corners with the head still, the nod and the head turn
/// with the eyes on the ball, the book and the bottom of the page, looking left and right past
/// the screen; then leaning back: the centre, edges, book, left and right; then a short check at
/// new spots, the book and one look away, sitting as usual. Each new activity waits for the user
/// to read it and continue (`Cue::gate`); the spots within one follow by themselves.
pub const TOUR: &[Cue] = &[
    step(Act::Look, DOTS[0], LOOK, "Follow the ball with your eyes\nKeep your head still. The ball moves on by itself to the edges and corners.", "Centre", Expect::Screen).gated(),
    step(Act::Look, DOTS[1], LOOK, "", "Top edge", Expect::Screen),
    step(Act::Look, DOTS[2], LOOK, "", "Bottom edge", Expect::Screen),
    step(Act::Look, DOTS[3], LOOK, "", "Left edge", Expect::Screen),
    step(Act::Look, DOTS[4], LOOK, "", "Right edge", Expect::Screen),
    step(Act::Look, DOTS[5], LOOK, "", "Top-left corner", Expect::Screen),
    step(Act::Look, DOTS[6], LOOK, "", "Top-right corner", Expect::Screen),
    step(Act::Look, DOTS[7], LOOK, "", "Bottom-right corner", Expect::Screen),
    step(Act::Look, DOTS[8], LOOK, "", "Bottom-left corner", Expect::Screen),
    step(Act::Nod, DOTS[0], 3.0, "Tip your head down and up\nKeep your eyes on the ball while your head moves, slowly.", "Head tipped, eyes on screen", Expect::Screen).gated(),
    step(Act::Turn, DOTS[0], 3.0, "Turn your head left and right\nKeep your eyes on the ball while your head moves, slowly.", "Head turned, eyes on screen", Expect::Screen).gated(),
    step(Act::Book, DOTS[0], 5.0, "Read your book\nLook at your book. At the next low chime, look at the bottom of the page or where you write. A rising chime calls you back.", "Book", Expect::Book).gated(),
    step(Act::Book, DOTS[0], 4.0, "Now the bottom of the page\nor where you write", "Bottom of the page", Expect::Book),
    step(Act::Away(Toward::Left), DOTS[0], 3.5 + EXIT, "Look to your left\nPast the screen, into the room, until the rising chime.", "Looking left", Expect::Away).gated(),
    step(Act::Away(Toward::Right), DOTS[0], 3.5 + EXIT, "Look to your right\nPast the screen, into the room, until the rising chime.", "Looking right", Expect::Away).gated(),
    step(Act::Look, DOTS[0], LOOK, "Lean back, as you do to think\nStay leaned back and follow the ball again.", "Leaning back: centre", Expect::Screen).leaning().gated(),
    step(Act::Look, DOTS[1], LOOK, "", "Leaning back: top edge", Expect::Screen).leaning(),
    step(Act::Look, DOTS[2], LOOK, "", "Leaning back: bottom edge", Expect::Screen).leaning(),
    step(Act::Look, DOTS[3], LOOK, "", "Leaning back: left edge", Expect::Screen).leaning(),
    step(Act::Look, DOTS[4], LOOK, "", "Leaning back: right edge", Expect::Screen).leaning(),
    step(Act::Book, DOTS[0], 5.0, "Still leaning back: read your book\nUntil the rising chime.", "Leaning back: book", Expect::Book).leaning().gated(),
    step(Act::Away(Toward::Left), DOTS[0], 3.0 + EXIT, "Still leaning back: look to your left\nPast the screen, until the rising chime.", "Leaning back: left", Expect::Away).leaning().gated(),
    step(Act::Away(Toward::Right), DOTS[0], 3.0 + EXIT, "Still leaning back: look to your right\nPast the screen, until the rising chime.", "Leaning back: right", Expect::Away).leaning().gated(),
    step(Act::Look, CHECK_DOTS[0], CHECK, "Sit as usual: a quick check\nFollow the ball to four new spots.", "Check: upper left", Expect::Screen).checking().gated(),
    step(Act::Look, CHECK_DOTS[1], CHECK, "", "Check: upper right", Expect::Screen).checking(),
    step(Act::Look, CHECK_DOTS[2], CHECK, "", "Check: lower right", Expect::Screen).checking(),
    step(Act::Look, CHECK_DOTS[3], CHECK, "", "Check: lower left", Expect::Screen).checking(),
    step(Act::Book, DOTS[0], 4.0, "Check: read your book\nUntil the rising chime.", "Check: book", Expect::Book).checking().gated(),
    step(Act::Away(Toward::Right), DOTS[0], 3.0 + EXIT, "Check: look to your right\nPast the screen, until the rising chime.", "Check: looking away", Expect::Away).checking().gated(),
    cue(Act::Look, DOTS[0], 1.5, "Done"),
];

/// Re-centring (Settings → Camera → Re-centre tracking): two and a half seconds on the screen centre.
pub const ANCHOR: &[Cue] = &[step(Act::Look, DOTS[0], 2.6, "Re-centring tracking\nlook at the ball", "Centre", Expect::Screen)];

/// Seconds a script runs.
pub fn duration(script: &[Cue]) -> f32 {
    script.iter().map(|c| c.secs).sum()
}

/// The cue running `t` seconds into `script` and the seconds into it; `None` once it is over.
pub fn cue_at(script: &[Cue], t: f32) -> Option<(usize, f32)> {
    let mut start = 0.0;
    for (i, c) in script.iter().enumerate() {
        if t < start + c.secs {
            return Some((i, t - start));
        }
        start += c.secs;
    }
    None
}

/// Seconds of a labelled cue skipped before its looks count: the ball's glide and the eyes
/// catching up, for the book the turn of the head to it, and for looking away the ball's whole
/// exit (`EXIT`) and then the turn of the head into the room.
pub fn settle(cue: &Cue) -> f32 {
    match cue.act {
        Act::Book => 1.5,
        Act::Away(_) => EXIT + 1.5,
        _ => 0.9,
    }
}

/// Where a cue leaves the ball: a look-away cue at the monitor edge on its side.
fn exit_spot(cue: &Cue) -> [f32; 2] {
    match cue.act {
        Act::Away(Toward::Left) => [0.0, cue.at[1]],
        Act::Away(Toward::Right) => [1.0, cue.at[1]],
        _ => cue.at,
    }
}

/// The ball `in_cue` seconds into cue `i` of `script` (held at a gate, 0): its spot in monitor
/// fractions, how much of it shows (1 whole, 0 hidden), and whether it glides in from the last
/// cue's spot. A look-away cue waits at its spot for Continue, then glides to its edge, fading
/// out over the second half, and stays hidden; the next cue glides back in from that edge.
fn path(script: &[Cue], i: usize, in_cue: f32) -> ([f32; 2], f32, bool) {
    let cue = &script[i];
    // Exactly `a` at 0 and `b` at 1, so a landed ball sits on its target spot.
    let mix = |a: [f32; 2], b: [f32; 2], k: f32| [a[0] * (1.0 - k) + b[0] * k, a[1] * (1.0 - k) + b[1] * k];
    if let Act::Away(_) = cue.act {
        let k = in_cue / EXIT;
        return (mix(cue.at, exit_spot(cue), glide(k)), 1.0 - glide(2.0 * k - 1.0), false);
    }
    let from = if i == 0 { cue.at } else { exit_spot(&script[i - 1]) };
    // A gated cue's ball is already at its spot while the card is read.
    let moves = from != cue.at && !cue.gate;
    (if moves { mix(from, cue.at, glide(in_cue / MOVE)) } else { cue.at }, 1.0, moves)
}

/// The tour's one clock, shared by the ball (what it shows) and the vision worker (which cue each
/// look belongs to): seconds into the script, held at the start of every gated cue until the user
/// continues. While held, nothing is sampled and the ball shows the instruction. Started by the
/// worker once its camera is ready; cancelling it ends the worker's tour.
pub struct TourClock {
    state: std::sync::Mutex<ClockState>,
}

#[derive(Debug)]
struct ClockState {
    /// Script times of the gated cues' starts, in order, and how many have been passed.
    gates: Vec<f32>,
    passed: usize,
    /// Script time when the clock last stopped or started, and since when it has been running.
    base: f32,
    running_since: Option<Instant>,
    started: bool,
    cancelled: bool,
}

impl TourClock {
    pub fn new(script: &[Cue]) -> std::sync::Arc<TourClock> {
        let mut start = 0.0;
        let mut gates = Vec::new();
        for c in script {
            if c.gate {
                gates.push(start);
            }
            start += c.secs;
        }
        let state = ClockState { gates, passed: 0, base: 0.0, running_since: None, started: false, cancelled: false };
        std::sync::Arc::new(TourClock { state: std::sync::Mutex::new(state) })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ClockState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The worker begins sampling: the clock runs from 0 (and holds at once on a gate there).
    /// False, and the clock never runs, once the user has stopped (Stop / Esc while starting).
    pub fn start_at(&self, at: Instant) -> bool {
        let mut s = self.lock();
        if s.cancelled {
            return false;
        }
        if !s.started {
            s.started = true;
            s.running_since = Some(at);
        }
        true
    }

    /// Script seconds at `at`; stops at the next gate not yet passed.
    pub fn now_at(&self, at: Instant) -> f32 {
        let mut s = self.lock();
        let Some(since) = s.running_since else { return s.base };
        let t = s.base + at.saturating_duration_since(since).as_secs_f32();
        match s.gates.get(s.passed).copied() {
            Some(gate) if t >= gate => {
                s.base = gate;
                s.running_since = None;
                gate
            }
            _ => t,
        }
    }

    pub fn now(&self) -> f32 {
        self.now_at(Instant::now())
    }

    /// Held at a gate, waiting for the user (never before the start or after cancelling).
    pub fn waiting_at(&self, at: Instant) -> bool {
        self.now_at(at);
        let s = self.lock();
        s.started && !s.cancelled && s.running_since.is_none() && s.passed < s.gates.len()
    }

    pub fn waiting(&self) -> bool {
        self.waiting_at(Instant::now())
    }

    /// The user continues past the gate the clock is held at; nothing happens otherwise.
    pub fn proceed_at(&self, at: Instant) {
        if self.waiting_at(at) {
            let mut s = self.lock();
            s.passed += 1;
            s.running_since = Some(at);
        }
    }

    pub fn proceed(&self) {
        self.proceed_at(Instant::now())
    }

    pub fn cancel(&self) {
        let mut s = self.lock();
        s.cancelled = true;
        s.running_since = None;
    }

    pub fn cancelled(&self) -> bool {
        self.lock().cancelled
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Stage {
    /// Pill folding into the ball.
    Fold,
    /// Window growing to the ball window around the folded ball, which stays drawn.
    Grow,
    /// Ball flying from the pill to the first spot.
    Out,
    /// At the first spot, sampling asked for: the worker opens the camera and waits (bounded, see
    /// `vision` preflight) for a clear face; its tour clock then starts (`sampling_started`), so
    /// the cues and the worker's labels run on one clock. Stop / Esc cancel.
    Starting,
    /// Playing the script (vision sampling runs).
    Tour,
    /// Waiting at the last spot for the worker to finish.
    Hold,
    /// Flying back to where the pill lives.
    Home,
    /// Window shrinking back to the pill around the ball, which stays drawn.
    Shrink,
    /// Ball unfolding into the pill.
    Unfold,
    /// Window is pill-sized again; wait for the OS to apply it.
    Settle,
}

pub struct Ball {
    script: &'static [Cue],
    stage: Stage,
    since: Instant,
    /// Pill outer position (points) to return to.
    home: Pos2,
    /// The monitor the tour runs on (points, real origin).
    monitor: Rect,
    /// The folded ball's centre within the pill window: the tour leaves from it and comes back
    /// to it, so the fold and unfold stay where the timer bar's ball sits.
    ball: Vec2,
    /// The timer bar's colours, so the fold and unfold match it.
    fill: Color32,
    edge: Color32,
    /// The bar's status colour while glow effects are on: the fold's halo starts from it.
    glow: Option<Color32>,
    /// Gradient meshes: the fold, and the ball on tour.
    meshes: [crate::glow::Cache; 2],
    /// Last cue whose entry sound played.
    cued: Option<usize>,
    done_sampling: bool,
    /// The worker started its tour clock.
    started: bool,
    /// The window's client area on screen (points) as the OS applied it this frame, when this
    /// frame resized it: egui only learns the new geometry next frame.
    client: Option<Rect>,
    clock: Arc<TourClock>,
    /// The instruction card takes the mouse (window not click-through, hit region on the card).
    input: Option<Rect>,
}

/// Side effects the pill performs for the ball this frame.
pub enum Step {
    /// Start the vision worker's sampling now.
    StartSampling,
    /// Play a note (Hz); several in one frame play one after another.
    Note(f32),
    /// Animation finished; the pill takes the window back.
    Finished,
    /// The tour was given up here (Stop / Esc, or the worker never started it): the ball is
    /// flying home without waiting for the worker, whose late result is to be ignored.
    Abandoned(&'static str),
}

fn ease(t: f32) -> f32 {
    // Ease-out like the old CSS dot's cubic-bezier(.3,.7,.2,1).
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// The `t` (0..1) at which `ease` reaches `k`.
fn unease(k: f32) -> f32 {
    1.0 - (1.0 - k.clamp(0.0, 1.0)).cbrt()
}

/// Smoothstep for the ball's glides: half the peak speed of `ease`, so the window keeps up.
fn glide(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn lerp(a: Pos2, b: Pos2, t: f32) -> Pos2 {
    a + (b - a) * t
}

/// The instruction card's parts, in local coordinates.
struct Card {
    card: Rect,
    /// `None` on the startup card, which has nothing to continue to.
    proceed: Option<Rect>,
    stop: Rect,
}

impl Ball {
    /// `ball` is the folded ball's centre in the pill window and `folded` how far the timer bar
    /// is folded right now (0 open, 1 the ball): the fold carries on from there.
    /// `glow` is the bar's status colour when glow effects are on.
    #[allow(clippy::too_many_arguments)]
    pub fn new(script: &'static [Cue], home: Pos2, monitor: Rect, ball: Vec2, folded: f32, fill: Color32, edge: Color32, glow: Option<Color32>) -> Ball {
        let since = Instant::now().checked_sub(Duration::from_secs_f32(MORPH * unease(folded))).unwrap_or_else(Instant::now);
        Ball {
            script,
            stage: Stage::Fold,
            since,
            home,
            monitor,
            ball,
            fill,
            edge,
            glow,
            meshes: Default::default(),
            cued: None,
            done_sampling: false,
            started: false,
            client: None,
            clock: TourClock::new(script),
            input: None,
        }
    }

    /// The tour's clock, shared with the vision worker.
    pub fn clock(&self) -> Arc<TourClock> {
        self.clock.clone()
    }

    /// The worker reported the sampling finished (or failed).
    pub fn sampling_done(&mut self) {
        self.done_sampling = true;
    }

    /// The worker's tour clock started: the cues start now.
    pub fn sampling_started(&mut self) {
        self.started = true;
    }

    /// Give the tour up without the worker: it is told to stop (seen at its next check; a camera
    /// still opening finishes first) and the ball goes home on the next frame.
    fn abandon(&mut self, why: &'static str) -> Step {
        self.clock.cancel();
        self.done_sampling = true;
        Step::Abandoned(why)
    }

    fn spot(&self, at: [f32; 2]) -> Pos2 {
        self.monitor.min + vec2(at[0] * self.monitor.width(), at[1] * self.monitor.height())
    }

    fn first(&self) -> Pos2 {
        self.spot(self.script[0].at)
    }

    fn last(&self) -> Pos2 {
        self.spot(self.script[self.script.len() - 1].at)
    }

    /// The timer bar's ball on screen.
    fn home_ball(&self) -> Pos2 {
        self.home + self.ball
    }

    fn go(&mut self, stage: Stage) {
        self.stage = stage;
        self.since = Instant::now();
    }

    /// Move the ball window over screen point `c` and draw the ball there.
    fn show_at(&mut self, ui: &Ui, p: &egui::Painter, c: Pos2, look: Look) -> Option<Card> {
        ui.ctx().send_viewport_cmd(ViewportCommand::OuterPosition(c - Vec2::splat(BALL_WIN / 2.0)));
        let monitor = Rect::from_min_max(self.local(ui, self.monitor.min), self.local(ui, self.monitor.max));
        self.draw(p, self.local(ui, c), self.monitor.center() - c, text_area(monitor, p.clip_rect()), look)
    }

    /// Screen point (points) → this frame's local coordinates, using where the OS has the window now.
    fn local(&self, ui: &Ui, screen: Pos2) -> Pos2 {
        // Painter coordinates are relative to the client area, so use its origin, not the frame's.
        let at = self.client.map(|r| r.min).or_else(|| ui.ctx().input(|i| i.viewport().inner_rect.map(|r| r.min))).unwrap_or(self.home);
        ui.max_rect().min + (screen - at)
    }

    /// Grow or Shrink: put the window's outer top-left at `pos` with a `size` client area
    /// (points) now, before this frame is painted, and say whether the OS applied it. `waited`
    /// is the time since the stage began.
    fn resize(&mut self, ui: &Ui, hwnd: isize, size: Vec2, pos: Pos2, waited: f32) -> Resize {
        let ppp = ui.ctx().pixels_per_point();
        let px = |v: f32| (v * ppp).round() as i32;
        let (outer, want) = ((px(pos.x), px(pos.y)), (px(size.x), px(size.y)));
        let got = if hwnd != 0 { set_geometry(hwnd, outer, want) } else { None };
        if let Some(g) = got {
            let pt = |v: i32| v as f32 / ppp;
            self.client = Some(Rect::from_min_size(pos2(pt(g.client.0), pt(g.client.1)), vec2(pt(g.size.0), pt(g.size.1))));
        }
        resize_outcome(got.is_some_and(|g| g.fits(outer, want)), waited)
    }

    /// Entry sounds for cue `i`: a note when the ball lands on a spot (the rising pair after a
    /// book or away cue), the falling pair for those cues, the turn note for the head turn.
    fn sounds(&self, i: usize, out: &mut Vec<Step>) {
        let cue = &self.script[i];
        let after_dim = i > 0 && matches!(self.script[i - 1].act, Act::Book | Act::Away(_));
        match cue.act {
            Act::Look if after_dim => out.extend(FROM_BOOK.map(Step::Note)),
            Act::Look => {
                let n = self.script[..i].iter().filter(|c| c.act == Act::Look).count();
                out.push(Step::Note(NOTES[n % NOTES.len()]));
            }
            Act::Book | Act::Away(_) => out.extend(TO_BOOK.map(Step::Note)),
            Act::Turn => out.push(Step::Note(TURN_NOTE)),
            Act::Nod => {}
        }
    }

    /// The card takes the mouse: the window stops being click-through, but only the card (and
    /// the ball beside it) is hit-tested, so clicks elsewhere still reach the apps below.
    fn take_input(&mut self, ui: &Ui, hwnd: isize, area: Rect) {
        if self.input == Some(area) {
            return;
        }
        let ctx = ui.ctx();
        if self.input.is_none() {
            ctx.send_viewport_cmd(ViewportCommand::MousePassthrough(false));
            // Space and Esc need the keyboard.
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
        if hwnd != 0 {
            let ppp = ctx.pixels_per_point();
            let r = area.translate(-ui.max_rect().min.to_vec2());
            let px = |v: f32| (v * ppp).round() as i32;
            let shape = crate::bounds::Px { l: px(r.left()), t: px(r.top()), r: px(r.right()), b: px(r.bottom()) };
            crate::bounds::set_hit_shape(hwnd, Some(shape), px(14.0));
        }
        self.input = Some(area);
    }

    /// Back to click-through everywhere.
    fn release_input(&mut self, ui: &Ui, hwnd: isize) {
        if self.input.take().is_some() {
            ui.ctx().send_viewport_cmd(ViewportCommand::MousePassthrough(true));
            if hwnd != 0 {
                crate::bounds::set_hit_shape(hwnd, None, 0);
            }
        }
    }

    /// Advance and draw one frame. `pill` is the pill window size; `hwnd` the window.
    pub fn frame(&mut self, ui: &mut Ui, pill: Vec2, hwnd: isize) -> Vec<Step> {
        let ctx = ui.ctx().clone();
        ctx.request_repaint();
        let t = self.since.elapsed().as_secs_f32();
        let mut out = Vec::new();
        self.client = None;
        let p = ui.painter().clone();
        let breathe = (t * std::f32::consts::PI).sin().abs();
        match self.stage {
            Stage::Fold | Stage::Unfold | Stage::Settle => {
                // Settle keeps drawing the bare pill shell so nothing flickers before the pill
                // takes over.
                let k = match self.stage {
                    Stage::Fold => ease(t / MORPH),
                    Stage::Unfold => 1.0 - ease(t / MORPH),
                    _ => 0.0,
                };
                let full = Rect::from_min_size(self.local(ui, self.home), pill).shrink(crate::ui::PILL_INSET);
                let ball = self.local(ui, self.home_ball());
                let glow = self.glow.map(|from| Glow { cache: &mut self.meshes[0], from, to: theme::GAZE });
                morph(&p, full, ball, k, self.fill, theme::GAZE, self.edge, R, glow);
                match self.stage {
                    Stage::Fold if t >= MORPH => self.go(Stage::Grow),
                    Stage::Unfold if t >= MORPH => self.go(Stage::Settle),
                    Stage::Settle if t >= SETTLE => return vec![Step::Finished],
                    _ => {}
                }
            }
            Stage::Grow | Stage::Shrink => {
                let grow = self.stage == Stage::Grow;
                let (size, pos) = if grow { (Vec2::splat(BALL_WIN), self.home_ball() - Vec2::splat(BALL_WIN / 2.0)) } else { (pill, self.home) };
                let outcome = self.resize(ui, hwnd, size, pos, t);
                // egui still lays out for the old size this frame; the paint uses the new one.
                let p = match self.client {
                    Some(c) => p.with_clip_rect(Rect::from_min_size(ui.max_rect().min, c.size())),
                    None => p,
                };
                // The closed ball where the pill folds, whatever size the window has right now.
                let full = Rect::from_min_size(self.local(ui, self.home), pill).shrink(crate::ui::PILL_INSET);
                let ball = self.local(ui, self.home_ball());
                let glow = self.glow.map(|from| Glow { cache: &mut self.meshes[0], from, to: theme::GAZE });
                morph(&p, full, ball, 1.0, self.fill, theme::GAZE, self.edge, R, glow);
                match outcome {
                    Resize::Retry => {}
                    Resize::Done => self.go(if grow { Stage::Out } else { Stage::Unfold }),
                    Resize::Refused if grow => {
                        // The tour can't be shown: give it up and go back to the pill.
                        out.push(self.abandon(RESIZE_REFUSED));
                        self.go(Stage::Shrink);
                    }
                    Resize::Refused => {
                        // Unfold in the window as the OS left it; the pill stays where it was.
                        eprintln!("ball: pill size {size:?} at {pos:?} refused; got {:?}", self.client);
                        self.go(Stage::Unfold);
                    }
                }
            }
            Stage::Out | Stage::Home => {
                let (from, to) = if self.stage == Stage::Out { (self.home_ball(), self.first()) } else { (self.last(), self.home_ball()) };
                self.show_at(ui, &p, lerp(from, to, glide(t / FLY)), Look::plain());
                if t >= FLY {
                    if self.stage == Stage::Out {
                        // The worker's preflight decides when the tour can start (or gives up).
                        out.push(Step::StartSampling);
                        self.go(Stage::Starting);
                    } else {
                        self.go(Stage::Shrink);
                    }
                }
            }
            Stage::Starting => {
                let look = Look { breathe: Some(breathe), say: STARTING, gate: true, proceed: false, ..Look::plain() };
                let card = self.show_at(ui, &p, self.first(), look);
                if self.done_sampling {
                    // Stopped, or the camera or its preflight failed, before the tour began.
                    self.release_input(ui, hwnd);
                    self.go(Stage::Home);
                } else if self.started {
                    self.release_input(ui, hwnd);
                    self.cued = None;
                    self.go(Stage::Tour);
                } else {
                    let stop = match card {
                        Some(card) => {
                            let ball = Rect::from_center_size(self.local(ui, self.first()), Vec2::splat(R * 4.0));
                            self.take_input(ui, hwnd, card.card.union(ball));
                            let stop = ui.interact(card.stop, ui.scope_id().with("tour-start-stop"), Sense::click()).clicked();
                            stop || ctx.input(|i| i.key_pressed(egui::Key::Escape))
                        }
                        None => {
                            self.release_input(ui, hwnd);
                            false
                        }
                    };
                    // Home now, not when the worker answers: it may be stuck opening the camera.
                    if let Some(why) = startup_abandon(stop, t) {
                        out.push(self.abandon(why));
                        self.release_input(ui, hwnd);
                    }
                }
            }
            Stage::Tour => {
                let waiting = self.clock.waiting();
                let now = self.clock.now();
                match cue_at(self.script, now).filter(|_| !self.done_sampling) {
                    Some((i, in_cue)) => {
                        let cue = self.script[i];
                        let (at, show, moves) = path(self.script, i, in_cue);
                        let center = self.spot(at);
                        // Running, a look-away cue's ball leaves for its edge with no caption.
                        let away = !waiting && matches!(cue.act, Act::Away(_));
                        // Sounds and the pulse land with the ball, once the user has continued.
                        let landed = in_cue - if moves { MOVE } else { 0.0 };
                        if !waiting && landed >= 0.0 && self.cued != Some(i) {
                            self.cued = Some(i);
                            self.sounds(i, &mut out);
                        }
                        let resting = matches!(cue.act, Act::Nod | Act::Turn | Act::Book);
                        let pulse = if !waiting && cue.act == Act::Look && landed >= 0.0 { landed } else { f32::INFINITY };
                        let labelled = self.script.iter().filter(|c| c.expect.is_some()).count();
                        let step = self.script[..=i].iter().filter(|c| c.expect.is_some()).count().max(1);
                        let look = Look {
                            since_pulse: pulse,
                            breathe: (resting || waiting).then_some(breathe),
                            dim: !waiting && cue.act == Act::Book,
                            show,
                            say: if away { "" } else { cue.say },
                            turn: (!waiting && cue.act == Act::Turn).then(|| (in_cue * std::f32::consts::PI).sin()),
                            act: Some(cue.act),
                            lean: cue.lean,
                            step: Some((step.min(labelled), labelled)),
                            name: if away { "" } else { cue.name },
                            gate: waiting,
                            proceed: true,
                        };
                        let card = self.show_at(ui, &p, center, look);
                        match card.filter(|_| waiting) {
                            Some(card) => {
                                let ball = Rect::from_center_size(self.local(ui, center), Vec2::splat(R * 4.0));
                                self.take_input(ui, hwnd, card.card.union(ball));
                                let proceed = card.proceed.is_some_and(|r| ui.interact(r, ui.scope_id().with("tour-continue"), Sense::click()).clicked());
                                let stop = ui.interact(card.stop, ui.scope_id().with("tour-stop"), Sense::click()).clicked();
                                let (space, esc) = ctx.input(|i| (i.key_pressed(egui::Key::Space) || i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Escape)));
                                if stop || esc {
                                    // Home now; the worker ends its tour at its next look.
                                    out.push(self.abandon(crate::vision::TOUR_STOPPED));
                                    self.release_input(ui, hwnd);
                                } else if proceed || space {
                                    self.clock.proceed();
                                    self.release_input(ui, hwnd);
                                }
                            }
                            None => self.release_input(ui, hwnd),
                        }
                    }
                    None => {
                        self.release_input(ui, hwnd);
                        self.go(if self.done_sampling { Stage::Home } else { Stage::Hold });
                    }
                }
            }
            Stage::Hold => {
                self.show_at(ui, &p, self.last(), Look { breathe: Some(breathe), ..Look::plain() });
                if self.done_sampling || t >= HOLD_MAX {
                    self.go(Stage::Home);
                }
            }
        }
        out
    }

    /// The ball at `c` (local): halo, a thump on the beat, a fading ping ring, the head-turn
    /// arrows, and the instruction card or a caption, kept within `area`. Returns the card while
    /// one is shown.
    fn draw(&mut self, p: &egui::Painter, c: Pos2, inward: Vec2, area: Rect, look: Look) -> Option<Card> {
        if look.show <= 0.0 {
            // Gone for the look away: nothing at all on screen.
            return None;
        }
        let since_pulse = look.since_pulse;
        let thump = if since_pulse < 0.3 { (1.0 - (since_pulse / 0.3 - 0.4).abs() / 0.6).max(0.0) } else { 0.0 };
        let halo = 6.0 + 4.0 * thump.max(look.breathe.unwrap_or(0.0));
        let halo_alpha = 0.2 + 0.1 * thump;
        let tone = if look.dim { theme::GAZE.gamma_multiply(0.45) } else { theme::GAZE }.gamma_multiply(look.show);
        if self.glow.is_some() {
            // At rest exactly the folded ball's glow, so the fold hands over without a jump.
            let ball = Body::ball(c, R, tone, tone);
            Body { halo_width: halo + 1.0, halo_alpha: ball.halo_alpha * (1.0 + 0.5 * thump), ..ball }.draw(p, &mut self.meshes[1]);
        } else {
            p.circle_filled(c, R + halo, tone.gamma_multiply(halo_alpha));
            p.circle_filled(c, R, tone);
        }
        p.circle_stroke(c, R + 0.5, Stroke::new(1.0, Color32::from_black_alpha(150).gamma_multiply(look.show)));
        if since_pulse < 0.6 {
            let k = since_pulse / 0.6;
            let ring = (R + 6.0) * (1.0 + 1.6 * k);
            p.circle_stroke(c, ring, Stroke::new(2.0, theme::GAZE.gamma_multiply(0.8 * (1.0 - k))));
        }
        if let Some(swing) = look.turn {
            // Arrows either side, swinging with the expected head turn: "turn, eyes here".
            let stroke = Stroke::new(2.5, theme::GAZE.gamma_multiply(0.85));
            for side in [-1.0f32, 1.0] {
                let x = c.x + side * (R + 22.0 + 6.0 * (swing * side).max(0.0));
                let tip = egui::pos2(x + side * 6.0, c.y);
                p.line_segment([egui::pos2(x, c.y - 7.0), tip], stroke);
                p.line_segment([egui::pos2(x, c.y + 7.0), tip], stroke);
            }
        }
        if look.gate && !look.say.is_empty() {
            return Some(card(p, area, c, inward, &look));
        }
        // Running: the activity's title (or where in the tour this is) under the ball, small.
        let title = look.say.split_once('\n').map_or(look.say, |s| s.0);
        let text = match look.step {
            Some((n, of)) if title.is_empty() && !look.name.is_empty() => format!("{} · {n} of {of}", look.name),
            Some((n, of)) if !look.name.is_empty() => format!("{title} · {n} of {of}"),
            _ => title.to_string(),
        };
        if !text.is_empty() {
            caption(p, area, c, text);
        }
        None
    }
}

/// Where text and cards may go, in local coordinates: on the monitor (`monitor`, clear of its
/// edges) and inside the window as the OS has it this frame (`viewport`).
fn text_area(monitor: Rect, viewport: Rect) -> Rect {
    monitor.shrink(EDGE).intersect(viewport)
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Side {
    Right,
    Left,
    Below,
    Above,
}

/// `r` moved the least to lie inside `area`; its top-left stays inside when it is too big.
fn inside(r: Rect, area: Rect) -> Rect {
    let x = r.min.x.min(area.max.x - r.width()).max(area.min.x);
    let y = r.min.y.min(area.max.y - r.height()).max(area.min.y);
    Rect::from_min_size(pos2(x, y), r.size())
}

/// Where something of `size` goes beside the ball at `c`, `gap` from its centre: on the first of
/// `sides` where it fits within `area`, slid along that side as needed; failing all, the first
/// side pushed inside (over the ball if it must). The ball itself never moves.
fn place(area: Rect, c: Pos2, size: Vec2, gap: f32, sides: &[Side]) -> Rect {
    let beside = |side| {
        let min = match side {
            Side::Right => pos2(c.x + gap, c.y - size.y / 2.0),
            Side::Left => pos2(c.x - gap - size.x, c.y - size.y / 2.0),
            Side::Below => pos2(c.x - size.x / 2.0, c.y + gap),
            Side::Above => pos2(c.x - size.x / 2.0, c.y - gap - size.y),
        };
        Rect::from_min_size(min, size)
    };
    // Half a point of slack for the window's rounding to whole pixels.
    let room = area.expand(0.5);
    sides
        .iter()
        .find_map(|&side| {
            // Slid along its side only, so it never comes nearer the ball.
            let want = beside(side);
            let slid = inside(want, area).min;
            let min = match side {
                Side::Right | Side::Left => pos2(want.min.x, slid.y),
                Side::Below | Side::Above => pos2(slid.x, want.min.y),
            };
            let r = Rect::from_min_size(min, size);
            room.contains_rect(r).then_some(r)
        })
        .unwrap_or_else(|| inside(beside(sides[0]), area))
}

/// The card's sides by preference: towards the middle of the monitor (`inward`) on its main axis,
/// then the other axis, then away from the middle.
fn card_sides(inward: Vec2) -> [Side; 4] {
    let (h, h_away) = if inward.x > 0.0 { (Side::Right, Side::Left) } else { (Side::Left, Side::Right) };
    let (v, v_away) = if inward.y >= 0.0 { (Side::Below, Side::Above) } else { (Side::Above, Side::Below) };
    if inward.x.abs() > inward.y.abs() { [h, v, v_away, h_away] } else { [v, h, h_away, v_away] }
}

/// The running caption under the ball at `c` (above it near the bottom), wrapped to and kept
/// within `area`. Returns its plate.
fn caption(p: &egui::Painter, area: Rect, c: Pos2, text: String) -> Rect {
    let pad = vec2(10.0, 5.0);
    let g = p.layout(text, FontId::proportional(16.0), theme::TEXT, (area.width() - pad.x * 2.0).max(80.0));
    let plate = place(area, c, g.size() + pad * 2.0, R + 22.0 - pad.y, &[Side::Below, Side::Above]);
    p.rect_filled(plate, 8.0, Color32::from_black_alpha(210));
    p.galley(plate.min + pad, g, theme::TEXT);
    plate
}

/// The instruction card beside the ball at `c`, preferably on the side facing the middle of the
/// monitor (`inward`), always within `area`: a direction mark for the activity, the instruction
/// in large type, where in the tour this is, and Stop / Continue. Dark plate so it reads over
/// anything.
fn card(p: &egui::Painter, area: Rect, c: Pos2, inward: Vec2, look: &Look) -> Card {
    const PAD: f32 = 18.0;
    const MARK: f32 = 44.0;
    let (title, rest) = look.say.split_once('\n').unwrap_or((look.say, ""));
    let text_w = CARD_W - MARK - PAD * 3.0;
    let title = p.layout(title.to_owned(), theme::strong(22.0), theme::TEXT, text_w);
    let body = (!rest.is_empty()).then(|| p.layout(rest.replace('\n', " "), FontId::proportional(16.0), theme::MUTED, text_w));
    let text_h = title.size().y + body.as_ref().map_or(0.0, |b| b.size().y + 6.0);
    let buttons_h = 36.0;
    let h = PAD + text_h.max(MARK) + 14.0 + buttons_h + PAD;
    let card = place(area, c, vec2(CARD_W, h), R + 26.0, &card_sides(inward));
    p.rect_filled(card, 14.0, Color32::from_rgba_unmultiplied(16, 18, 23, 240));
    p.rect_stroke(card, 14.0, Stroke::new(1.0, Color32::from_white_alpha(40)), egui::StrokeKind::Inside);
    let mark_c = pos2(card.left() + PAD + MARK / 2.0, card.top() + PAD + MARK / 2.0);
    direction_mark(p, mark_c, MARK / 2.0, look);
    let tx = card.left() + PAD * 2.0 + MARK;
    let ty = card.top() + PAD;
    let title_h = title.size().y;
    p.galley(pos2(tx, ty), title, theme::TEXT);
    if let Some(b) = body {
        p.galley(pos2(tx, ty + title_h + 6.0), b, theme::MUTED);
    }
    let row = card.bottom() - PAD - buttons_h / 2.0;
    if let Some((n, of)) = look.step {
        p.text(pos2(card.left() + PAD, row), Align2::LEFT_CENTER, format!("Step {n} of {of}"), FontId::proportional(13.0), theme::MUTED);
    }
    let stop_w = if look.proceed { 64.0 } else { 110.0 };
    let proceed = look.proceed.then(|| Rect::from_min_size(pos2(card.right() - PAD - 150.0, row - buttons_h / 2.0), vec2(150.0, buttons_h)));
    let stop_right = proceed.map_or(card.right() - PAD, |r| r.left() - 8.0);
    let stop = Rect::from_min_size(pos2(stop_right - stop_w, row - buttons_h / 2.0), vec2(stop_w, buttons_h));
    if let Some(proceed) = proceed {
        p.rect_filled(proceed, 8.0, theme::TEXT);
        p.text(proceed.center(), Align2::CENTER_CENTER, "Continue  (Space)", theme::strong(14.0), theme::BG);
    }
    p.rect_filled(stop, 8.0, theme::RAISED);
    p.text(stop.center(), Align2::CENTER_CENTER, if proceed.is_some() { "Stop" } else { "Stop  (Esc)" }, FontId::proportional(14.0), theme::TEXT);
    Card { card, proceed, stop }
}

/// A plain mark for what the activity asks: a target for following the ball, a vertical or
/// horizontal double arrow for tipping or turning the head, an arrow down to the book, left or
/// right into the room, and up-left for leaning back.
fn direction_mark(p: &egui::Painter, c: Pos2, r: f32, look: &Look) {
    p.circle_filled(c, r, theme::RAISED);
    let s = Stroke::new(2.5, theme::GAZE);
    let arrow = |from: Pos2, to: Pos2| {
        p.line_segment([from, to], s);
        let d = (to - from).normalized() * 6.0;
        let n = vec2(-d.y, d.x);
        p.line_segment([to, to - d + n], s);
        p.line_segment([to, to - d - n], s);
    };
    let a = r * 0.55;
    match look.act {
        _ if look.lean && look.act == Some(Act::Look) => arrow(c + vec2(a, a) * 0.8, c - vec2(a, a) * 0.8),
        Some(Act::Nod) => {
            arrow(c, c - vec2(0.0, a));
            arrow(c, c + vec2(0.0, a));
        }
        Some(Act::Turn) => {
            arrow(c, c - vec2(a, 0.0));
            arrow(c, c + vec2(a, 0.0));
        }
        Some(Act::Book) => arrow(c - vec2(0.0, a), c + vec2(0.0, a)),
        Some(Act::Away(Toward::Right)) => arrow(c - vec2(a, 0.0), c + vec2(a, 0.0)),
        Some(Act::Away(Toward::Left)) => arrow(c + vec2(a, 0.0), c - vec2(a, 0.0)),
        _ => {
            p.circle_stroke(c, a, s);
            p.circle_filled(c, 4.0, theme::GAZE);
        }
    }
}

/// How the ball looks this frame.
#[derive(Clone, Copy)]
struct Look {
    /// Seconds since the last beat landed (`INFINITY` for none).
    since_pulse: f32,
    /// Slow breathing while resting, 0..1.
    breathe: Option<f32>,
    /// Book cue: the eyes are elsewhere.
    dim: bool,
    /// How much of the ball shows: 1 whole, fading out to 0 (hidden) as it leaves for a look away.
    show: f32,
    say: &'static str,
    /// Head-turn arrows' swing, -1..1.
    turn: Option<f32>,
    /// What the cue asks (for the instruction card's mark).
    act: Option<Act>,
    lean: bool,
    /// Labelled step number and count.
    step: Option<(usize, usize)>,
    name: &'static str,
    /// Held at a gate: the instruction card is up.
    gate: bool,
    /// The card offers Continue (every gate but the startup card).
    proceed: bool,
}

impl Look {
    fn plain() -> Look {
        Look { since_pulse: f32::INFINITY, breathe: None, dim: false, show: 1.0, say: "", turn: None, act: None, lean: false, step: None, name: "", gate: false, proceed: true }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tour_cues_follow_one_another_and_end() {
        assert_eq!(cue_at(TOUR, 0.0), Some((0, 0.0)));
        assert_eq!(cue_at(TOUR, 21.0).map(|c| TOUR[c.0].act), Some(Act::Nod));
        assert_eq!(cue_at(TOUR, duration(TOUR)), None);
        // Every labelled step has a report name, and the tour learns all three targets sitting
        // up and leaning back, and checks all three sitting up.
        assert!(TOUR.iter().all(|c| c.expect.is_none() || !c.name.is_empty()));
        for expect in [Expect::Screen, Expect::Book, Expect::Away] {
            for (lean, check) in [(false, false), (true, false), (false, true)] {
                assert!(TOUR.iter().any(|c| c.expect == Some(expect) && c.lean == lean && c.check == check), "{expect:?} lean {lean} check {check}");
            }
        }
        // Sitting up, then leaning back, then the check: each part in one run, never mixed.
        let part = |c: &Cue| c.expect.map(|_| (c.check as u8) * 2 + c.lean as u8);
        let parts: Vec<u8> = TOUR.iter().filter_map(part).collect();
        assert!(parts.windows(2).all(|w| w[0] <= w[1]) && parts.iter().all(|&p| p != 3), "{parts:?}");
        // The check's spots are none the tour learns from.
        assert!(TOUR.iter().filter(|c| c.check && c.act == Act::Look).all(|c| !TOUR.iter().any(|l| !l.check && l.expect == Some(Expect::Screen) && l.at == c.at)));
    }

    #[test]
    fn the_tour_clock_holds_at_each_new_activity_until_the_user_continues() {
        let clock = TourClock::new(TOUR);
        let t0 = Instant::now();
        let at = |s: f32| t0 + Duration::from_secs_f32(s);
        assert!(!clock.waiting_at(at(0.0)), "nothing to read before the camera is ready");
        assert!(clock.start_at(at(0.0)));
        // The first activity's card is up: reading for a minute moves nothing on.
        assert!(clock.waiting_at(at(60.0)));
        assert_eq!(clock.now_at(at(60.0)), 0.0);
        clock.proceed_at(at(60.0));
        assert!(!clock.waiting_at(at(61.0)));
        assert!((clock.now_at(at(61.0)) - 1.0).abs() < 1e-3, "the clock runs from where it stopped");
        // The nine screen spots flow on by themselves; the head tip (the next activity) holds.
        let nod = 9.0 * LOOK;
        assert!((clock.now_at(at(60.0 + nod - 0.5)) - (nod - 0.5)).abs() < 1e-3);
        assert!(clock.waiting_at(at(60.0 + nod + 30.0)));
        let held = clock.now_at(at(60.0 + nod + 30.0));
        assert!((held - nod).abs() < 1e-3);
        assert_eq!(cue_at(TOUR, held).map(|c| TOUR[c.0].act), Some(Act::Nod));
        // Continuing twice at one gate passes only that one.
        clock.proceed_at(at(100.0));
        clock.proceed_at(at(100.0));
        assert!(!clock.waiting_at(at(100.5)));
        // Stop: no more waiting, the clock stands still.
        clock.cancel();
        assert!(clock.cancelled() && !clock.waiting_at(at(200.0)));
        assert_eq!(clock.now_at(at(300.0)), clock.now_at(at(200.0)));
    }

    #[test]
    fn looking_away_the_ball_leaves_for_that_edge_and_is_gone_before_any_look_counts() {
        let mut start = 0.0;
        let mut sides = Vec::new();
        for (i, c) in TOUR.iter().enumerate() {
            let Act::Away(toward) = c.act else {
                start += c.secs;
                continue;
            };
            sides.push((toward, c.lean, c.check));
            let edge = if toward == Toward::Left { 0.0 } else { 1.0 };
            assert!(c.gate, "{}: the card is read with the ball in place", c.name);
            // Held at the gate (and the moment Continue is pressed): whole, at its spot.
            assert_eq!(path(TOUR, i, 0.0), (c.at, 1.0, false), "{}", c.name);
            // Gliding off: towards the asked side only, still visible.
            let (mid, show, _) = path(TOUR, i, EXIT / 2.0);
            assert!((mid[0] - c.at[0]) * (edge - c.at[0]) > 0.0 && (mid[1] - c.at[1]).abs() < 1e-6 && show > 0.0, "{}: {mid:?} {show}", c.name);
            // At the edge and gone, and still gone at the first counted look and to the cue's end.
            for t in [EXIT, settle(c), c.secs - 1e-3] {
                let (at, show, _) = path(TOUR, i, t);
                assert_eq!((at, show), ([edge, c.at[1]], 0.0), "{} at {t}", c.name);
            }
            // No look from the exit or the head's turn is kept or scored; after it, all are.
            let mut t = 0.0;
            while t < settle(c) - 1e-3 {
                assert!(crate::vision::labelled_at(TOUR, start + t).is_none(), "{} at {t}", c.name);
                t += 0.05;
            }
            assert_eq!(crate::vision::labelled_at(TOUR, start + settle(c) + 1e-3).map(|l| l.name), Some(c.name));
            assert!(c.secs - settle(c) >= 1.5 - 1e-4, "{}: away looks kept as before", c.name);
            // The next cue brings the ball back: at its spot behind a card, else gliding in from the edge.
            let n = &TOUR[i + 1];
            let back = path(TOUR, i + 1, 0.0);
            if n.gate {
                assert_eq!(back, (n.at, 1.0, false), "{}", n.name);
            } else {
                assert_eq!(back, ([edge, c.at[1]], 1.0, true), "{}", n.say);
            }
            if !matches!(n.act, Act::Away(_)) {
                assert_eq!(path(TOUR, i + 1, MOVE), (n.at, 1.0, back.2), "{}", n.name);
            }
            start += c.secs;
        }
        let (l, r) = (Toward::Left, Toward::Right);
        assert_eq!(sides, [(l, false, false), (r, false, false), (l, true, false), (r, true, false), (r, false, true)]);
        // Every screen target is still sampled exactly where it was, the ball whole on it.
        for (i, c) in TOUR.iter().enumerate().filter(|(_, c)| c.expect == Some(Expect::Screen)) {
            assert_eq!(path(TOUR, i, settle(c)), (c.at, 1.0, path(TOUR, i, 0.0).2), "{}", c.name);
        }
    }

    #[test]
    fn a_look_away_waits_for_continue_with_the_ball_shown_then_hides_on_the_shared_clock() {
        let i = TOUR.iter().position(|c| c.act == Act::Away(Toward::Left)).unwrap();
        let start: f32 = TOUR[..i].iter().map(|c| c.secs).sum();
        let clock = TourClock::new(TOUR);
        let t0 = Instant::now();
        let at = |s: f32| t0 + Duration::from_secs_f32(s);
        assert!(clock.start_at(at(0.0)));
        // Continue through every earlier activity, a long read at each.
        let mut s = 0.0;
        loop {
            s += 1000.0;
            if (clock.now_at(at(s)) - start).abs() < 1e-3 {
                break;
            }
            clock.proceed_at(at(s));
        }
        // Reading the card: the clock holds, the ball stays whole at its spot, nothing counts.
        assert!(clock.waiting_at(at(s + 30.0)));
        let (j, in_cue) = cue_at(TOUR, clock.now_at(at(s + 30.0))).unwrap();
        assert_eq!(j, i);
        assert_eq!(path(TOUR, j, in_cue).1, 1.0);
        assert!(crate::vision::labelled_at(TOUR, clock.now_at(at(s + 30.0))).is_none());
        clock.proceed_at(at(s + 30.0));
        // The worker's clock and the ball's agree: hidden by the time the first look counts.
        let first = at(s + 30.0 + settle(&TOUR[i]) + 0.01);
        let (j, in_cue) = cue_at(TOUR, clock.now_at(first)).unwrap();
        assert_eq!((j, path(TOUR, j, in_cue).1), (i, 0.0));
        assert!(crate::vision::labelled_at(TOUR, clock.now_at(first)).is_some());
        // Stopped mid look away: the clock stands still and the tour ends.
        clock.cancel();
        assert!(clock.cancelled() && !clock.waiting_at(at(s + 100.0)));
    }

    #[test]
    fn a_tour_stopped_while_starting_never_runs() {
        // Stop / Esc on the startup card, just before the worker's preflight passes.
        let clock = TourClock::new(TOUR);
        let t0 = Instant::now();
        let at = |s: f32| t0 + Duration::from_secs_f32(s);
        clock.cancel();
        assert!(!clock.start_at(at(1.0)), "the worker is told not to sample");
        assert!(!clock.waiting_at(at(2.0)), "no instruction comes up");
        clock.proceed_at(at(3.0));
        assert_eq!(clock.now_at(at(60.0)), 0.0, "the script never moves");
    }

    #[test]
    fn a_resize_counts_only_once_the_os_applied_it_and_a_refusal_is_never_taken_as_applied() {
        let geo = Geo { outer: (100, 200), client: (100, 200), size: (800, 800) };
        let ask = |outer, size, waited| resize_outcome(geo.fits(outer, size), waited);
        // Applied, give or take a pixel of rounding, on the very frame that asked.
        assert_eq!(ask((100, 200), (800, 800), 0.0), Resize::Done);
        assert_eq!(ask((101, 199), (799, 801), 0.0), Resize::Done);
        // Not the asked size or place: asked again, then refused, however long it waits.
        assert_eq!(ask((100, 200), (1000, 1000), 0.0), Resize::Retry);
        assert_eq!(ask((100, 200), (1000, 1000), RESIZE_MAX - 0.01), Resize::Retry);
        assert_eq!(ask((100, 200), (1000, 1000), RESIZE_MAX), Resize::Refused);
        assert_eq!(ask((300, 200), (800, 800), 60.0), Resize::Refused);
    }

    #[test]
    fn the_startup_card_leaves_on_stop_or_after_its_limit_without_the_worker() {
        assert_eq!(startup_abandon(false, 0.0), None);
        assert_eq!(startup_abandon(false, START_MAX - 0.1), None, "the worker's 15 s preflight answers first");
        assert_eq!(startup_abandon(true, 0.5), Some(crate::vision::TOUR_STOPPED));
        assert_eq!(startup_abandon(false, START_MAX), Some(START_TIMEOUT));
        // Giving up tells the worker to stop: a tour still queued or opening the camera never
        // starts its clock.
        let mut ball = Ball::new(TOUR, Pos2::ZERO, Rect::from_min_size(Pos2::ZERO, vec2(1920.0, 1080.0)), Vec2::ZERO, 1.0, Color32::BLACK, Color32::WHITE, None);
        let clock = ball.clock();
        assert!(matches!(ball.abandon(START_TIMEOUT), Step::Abandoned(START_TIMEOUT)));
        assert!(clock.cancelled() && !clock.start_at(Instant::now()));
    }

    #[test]
    fn no_look_is_kept_while_an_instruction_is_on_screen() {
        // Held at a gate the clock reads the gated cue's very start, before its settle time: the
        // worker labels nothing there, whatever it captures while the user reads.
        let mut start = 0.0;
        for c in TOUR {
            if c.gate {
                assert!(crate::vision::labelled_at(TOUR, start).is_none(), "{}", c.name);
            }
            start += c.secs;
        }
        assert!(TOUR[0].gate && TOUR.iter().filter(|c| c.gate).count() >= 7);
    }

    /// Runs `f` with a painter and the text area and local ball centre `show_at` gets for the ball
    /// at screen point `at` on `monitor`, with the window placed as `show_at` asks.
    fn on_screen(monitor: Rect, at: Pos2, mut f: impl FnMut(&egui::Painter, Rect, Pos2)) {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::splat(BALL_WIN));
        let raw = egui::RawInput { screen_rect: Some(viewport), ..Default::default() };
        let _ = ctx.run_ui(raw, |ui| {
            let to_local = Pos2::ZERO - (at - Vec2::splat(BALL_WIN / 2.0));
            let area = text_area(monitor.translate(to_local), viewport);
            f(ui.painter(), area, at + to_local);
        });
    }

    /// Spots on each edge and corner, the ball's centre right on the edge or just inside it.
    fn edge_spots(monitor: Rect) -> Vec<Pos2> {
        let k = [0.0, 0.03, 0.5, 0.97, 1.0];
        k.iter().flat_map(|&x| k.iter().map(move |&y| (x, y))).filter(|&(x, y)| x != 0.5 || y != 0.5).map(|(x, y)| monitor.min + vec2(x * monitor.width(), y * monitor.height())).collect()
    }

    const MONITORS: [Rect; 3] = [
        Rect { min: pos2(0.0, 0.0), max: pos2(1920.0, 1080.0) },
        // Left of and above the primary monitor.
        Rect { min: pos2(-1366.0, -200.0), max: pos2(0.0, 568.0) },
        Rect { min: pos2(-1280.0, -720.0), max: pos2(0.0, 0.0) },
    ];

    #[test]
    fn instruction_cards_and_their_buttons_stay_on_screen_and_off_the_ball_at_every_edge() {
        let longest = TOUR.iter().map(|c| c.say).max_by_key(|s| s.len()).unwrap();
        let long = "Look at the book on your desk\nKeep your head still and look down at the book or notes in front of you, as you would while studying, until the ball comes back. Then look at the ball again and wait for the next step.";
        for monitor in MONITORS {
            for at in edge_spots(monitor) {
                for (say, proceed) in [(STARTING, false), (longest, true), (long, true)] {
                    on_screen(monitor, at, |p, area, c| {
                        let look = Look { say, gate: true, proceed, step: proceed.then_some((3, 9)), act: Some(Act::Look), ..Look::plain() };
                        let card = card(p, area, c, monitor.center() - at, &look);
                        let why = format!("{monitor:?} at {at:?}: {:?} outside {area:?}", card.card);
                        assert!(area.expand(0.5).contains_rect(card.card), "{why}");
                        assert!(card.card.contains_rect(card.stop) && card.proceed.is_none_or(|r| card.card.contains_rect(r)), "{why}");
                        assert_eq!(card.proceed.is_some(), proceed);
                        assert!(!card.card.intersects(Rect::from_center_size(c, Vec2::splat(R * 2.0))), "{why} covers the ball");
                    });
                }
            }
        }
    }

    #[test]
    fn captions_wrap_and_stay_on_screen_going_above_the_ball_at_the_bottom() {
        let long = "Follow the ball with your eyes only, keeping your head still and facing the screen · 3 of 9".to_string();
        for monitor in MONITORS {
            for at in edge_spots(monitor) {
                on_screen(monitor, at, |p, area, c| {
                    for text in ["Look at the ball · 3 of 9".to_string(), long.clone()] {
                        let plate = caption(p, area, c, text);
                        let why = format!("{monitor:?} at {at:?}: {plate:?} outside {area:?}");
                        assert!(area.expand(0.5).contains_rect(plate), "{why}");
                        assert!(!plate.intersects(Rect::from_center_size(c, Vec2::splat(R * 2.0))), "{why} covers the ball");
                    }
                });
            }
            // Near the bottom (over the taskbar) the caption reads above the ball.
            let low = pos2(monitor.center().x, monitor.max.y - 0.03 * monitor.height());
            on_screen(monitor, low, |p, area, c| assert!(caption(p, area, c, "Look at the ball · 3 of 9".into()).max.y < c.y - R));
        }
    }
}
