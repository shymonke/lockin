//! Keeping the main window's whole frame inside its monitor's work area. Windows' default
//! placement does not: 1180×720 points plus the title bar is taller than a 1080p work area at
//! 150 %. Once per showing the outer frame is shrunk and moved in; where a small or high-DPI work
//! area leaves less room than the usual minimum size, that minimum is lowered first (Windows never
//! sizes a window below its minimum, so the frame would not fit otherwise).

use crate::bounds::{self, Px};
use eframe::egui::{vec2, Vec2};

/// The main window's usual minimum inner size, points.
const MIN: Vec2 = vec2(560.0, 440.0);

pub(super) struct Fit {
    /// The window was just shown: its frame still has to be fitted.
    pending: bool,
    /// Minimum inner size, points: `MIN`, lowered for the work area of the last fit.
    pub(super) min: Vec2,
}

impl Default for Fit {
    fn default() -> Self {
        Fit {
            pending: false,
            min: MIN,
        }
    }
}

impl Fit {
    pub(super) fn shown(&mut self) {
        self.pending = true;
    }

    /// Before the window's frame is built: once it exists after a showing (and no button is held:
    /// a drag is the user's), lower `min` as its work area needs and return where its frame goes,
    /// for `bounds::place` once the viewport has applied that minimum.
    pub(super) fn plan(&mut self, title: &str) -> Option<(isize, Px)> {
        if !self.pending || bounds::primary_held() {
            return None;
        }
        let hwnd = bounds::own_window(title)?;
        self.pending = false;
        let (frame, client, scale) = bounds::frame(hwnd)?;
        let usual = (
            (MIN.x * scale).round() as i32,
            (MIN.y * scale).round() as i32,
        );
        let (to, min) = bounds::fit_frame(frame, client, bounds::work_area(frame), usual);
        self.min = vec2(min.0 as f32, min.1 as f32) / scale;
        (to != frame).then_some((hwnd, to))
    }
}
