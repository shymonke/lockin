//! Today's tasks and side ideas: the cards, a task's row and pomodoros, and the rename field.

use crate::app::App;
use crate::theme::{self, strong};
use super::{help, secondary};
use super::layout::card_ui;
use eframe::egui::{self, pos2, vec2, Align, Color32, CornerRadius, Key, Layout, Margin, Rect, RichText, Sense, Stroke, Ui};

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

impl App {
    /// Today's tasks: the add row fixed on top, the list (and what's done today) scrolling below.
    pub(super) fn tasks_card(&mut self, ui: &mut Ui, rect: Rect) {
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
    pub(super) fn ideas_card(&mut self, ui: &mut Ui, rect: Rect) {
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
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn renaming_a_task_ends_on_enter_and_on_a_click_elsewhere() {
        let enter = egui::Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
        assert_eq!(rename_ends_with(vec![enter]), (true, "Read chapter 3 again".to_string()));
        assert_eq!(rename_ends_with(click(pos2(600.0, 500.0))).0, true, "a click elsewhere ends it");
    }
}
