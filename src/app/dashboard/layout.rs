//! The home view's layout: the header, the cards' frame, the camera card with the tracking
//! drawn over it, and how the cards are placed at each window size.

use crate::app::App;
use crate::theme::{self, strong};
use crate::vision::Overlay;
use super::{Section, Modal, pct, open_url, secondary};
use super::stats::heat_height;
use eframe::egui::{self, pos2, vec2, Align, Align2, Color32, CornerRadius, FontId, Layout, Rect, RichText, Sense, Stroke, StrokeKind, Ui};

/// Narrower than this, the home view stacks its cards and scrolls.
const WIDE: f32 = 860.0;

/// A card over `rect` (surface, hairline, 12 px corners) and a child Ui inside its `pad`,
/// clipped to it: what is laid out inside can't spill past the card.
pub(super) fn card_ui(ui: &mut Ui, rect: Rect, pad: f32) -> Ui {
    ui.painter().rect(rect, CornerRadius::same(12), theme::SURFACE, Stroke::new(1.0, theme::LINE), StrokeKind::Inside);
    let inner = rect.shrink(pad);
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(Layout::top_down(Align::Min)));
    c.set_clip_rect(rect.shrink(1.0).intersect(ui.clip_rect()));
    c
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

impl App {
    pub(super) fn header(&mut self, ui: &mut Ui) {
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
    pub(super) fn camera_picker(&mut self, ui: &mut Ui, id: &str) {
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
    pub(super) fn home(&mut self, ui: &mut Ui) {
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

    /// The camera card: the label and the calibration buttons on top, the picture (mirrored,
    /// its own aspect, rounded like the card) with the tracking over it, the "Stats for nerds"
    /// switch under it and, while that is on, the tracking numbers above the switch.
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
                    Some("absent") => ("No face detected", theme::CAUTION),
                    Some("checking") if o.low_quality => ("Not sure: the picture is too unclear", theme::MUTED),
                    Some("checking") => ("Checking…", theme::MUTED),
                    _ => ("Reading your position", theme::MUTED),
                };
                let conf = match o.label.as_deref() {
                    Some("absent") | Some("checking") | None => String::new(),
                    _ if (o.why.is_none() || o.why.as_deref().is_some_and(|s|s.starts_with("Not calibrated; head pose"))) && (o.confidence == 0.45 || o.confidence == 0.35) => "head estimate".into(),
                    _ if o.confidence > 0.0 => format!("{} confidence",pct(o.confidence)),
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
        // Under the picture: the "Stats for nerds" row, and while that is on (and the card has
        // room to keep a usable picture) the numbers above it, one row each, cut short rather
        // than wrapped.
        let foot = Rect::from_min_max(pos2(inner.left(), inner.bottom() - 22.0), inner.max);
        let want = self.s.stats_for_nerds;
        let nerds = want && foot.top() - 6.0 - (top.bottom() + 8.0) >= 36.0 + 80.0;
        let read = Rect::from_min_max(pos2(inner.left(), foot.top() - if nerds { 36.0 } else { 0.0 }), pos2(inner.right(), foot.top()));
        let area = Rect::from_min_max(pos2(inner.left(), top.bottom() + 8.0), pos2(inner.right(), (read.top() - 6.0).max(top.bottom() + 8.0)));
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
        let mut f = c.new_child(egui::UiBuilder::new().max_rect(foot).layout(Layout::left_to_right(Align::Center)));
        let tip = if want { "Hide the tracking numbers" } else { "Show the tracking numbers: head and gaze angles, eyes found, check time, picture quality and why" };
        f.toggle_value(&mut self.s.stats_for_nerds, RichText::new("Stats for nerds").size(12.0)).on_hover_text(tip);
        let note = if want && !nerds { "Make the window taller to see them." } else if fresh { "" } else { "Frames stay in memory and are never saved." };
        f.add(egui::Label::new(RichText::new(note).size(12.0).color(theme::MUTED)).truncate());
        if !nerds {
            return;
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
                r.add(egui::Label::new(RichText::new("The numbers show while the camera is tracking.").size(12.0).color(theme::MUTED)).truncate());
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
}
