//! Today's numbers and history: the session strip (clock, buttons, today's stats) and its
//! reflow, and the year's pomodoro heatmap.

use crate::app::App;
use crate::hotkeys::Hotkey;
use crate::theme::{self, strong};
use super::{help, primary, secondary};
use super::layout::card_ui;
use eframe::egui::{self, pos2, vec2, Align, Align2, CornerRadius, FontId, Layout, Rect, RichText, Sense, Ui};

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

/// Width of the heatmap's weekday labels.
const HEAT_LABEL_W: f32 = 30.0;

/// Heatmap cell side for a card `width` wide: 53 weeks across, 4 to 13 points.
fn heat_cell(width: f32) -> f32 {
    ((width - HEAT_LABEL_W + 3.0) / 53.0 - 3.0).clamp(4.0, 13.0).floor()
}

/// The heatmap card's content height for `width`: the title row, the months and seven rows.
pub(super) fn heat_height(width: f32) -> f32 {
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
pub(super) struct StripParts {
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
    pub(super) fn height(&self, width: f32) -> f32 {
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

impl App {
    /// The year's pomodoro heatmap, its cells sized to the card's width.
    pub(super) fn history_card(&mut self, ui: &mut Ui, rect: Rect) {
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

    /// The strip's parts, measured: the clock and phase, the three buttons, today's numbers.
    pub(super) fn strip_parts(&mut self, ui: &Ui) -> StripParts {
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
            None if focus && self.away.active() => "Away: paused".into(),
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
        let date=crate::config::today_string();
        let live=self.away.elapsed(self.now());
        let events=&self.stats.today().away_events;
        let mut total=events.iter().map(|e|e.seconds).sum::<u64>();
        if self.away.active() && events.last().is_some_and(|e| e.end_unix.is_none() && crate::config::local_day_of(e.start_unix)==date) {total+=live;}
        stats.push((format!("{} ({})",mmss(total as f64),events.len()), "away today"));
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
    pub(super) fn session_strip(&mut self, ui: &mut Ui, rect: Rect, parts: &StripParts) {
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
                if *k=="away today" {
                    let live=self.away.elapsed(self.now());
                    let active=self.away.active();
                    c.interact(r,c.scope_id().with("away-events"),Sense::hover()).on_hover_ui(|ui|{
                        ui.strong("Recent away events (local time)");
                        let events=&self.stats.today().away_events;
                        if events.is_empty(){ ui.label("No confirmed absence today."); }
                        let fmt=|t:u64| { let n=(t as i64+crate::config::local_offset_secs()).rem_euclid(86400);format!("{:02}:{:02}:{:02}",n/3600,n/60%60,n%60) };
                        for (i,e) in events.iter().rev().take(12).enumerate() {
                            let open=active && i==0 && e.end_unix.is_none();
                            ui.label(format!("{} to {} | {} | {}", fmt(e.start_unix),e.end_unix.map(fmt).unwrap_or_else(|| if open {"now".into()} else {"unknown".into()}), mmss(if open {live as f64} else {e.seconds as f64}),if open {"away"} else {&e.closed_by}));
                        }
                    });
                }
                p.text(pos2(r.left(), mid + 11.0), Align2::LEFT_CENTER, *k, FontId::proportional(11.5), theme::MUTED);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
