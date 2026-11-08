//! The settings view: its sections and their controls, site lists, the phone link's addresses,
//! and shortcut recording.

use crate::app::App;
use crate::config::{CameraMode, Meme, PillTheme, Sound};
use crate::hotkeys::{self, Binding, Hotkey};
use crate::theme::{self, strong};
use crate::vision::TourKind;
use super::{Section, Modal, pct, heading, help, primary, secondary};
use super::layout::card_ui;
use eframe::egui::{self, pos2, vec2, Align, Color32, CornerRadius, Key, Layout, Margin, Rect, RichText, Sense, Stroke, StrokeKind, Ui};
use std::time::Instant;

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
pub(super) fn vk_of(key: Key) -> Option<u32> {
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

pub(super) fn held(vk: i32) -> bool {
    // SAFETY: plain state query.
    unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(vk) as u16 & 0x8000 != 0 }
}

/// Modifiers held right now, read from Windows (egui doesn't report the Windows key).
pub(super) fn mods_now(key: u32) -> Binding {
    Binding { ctrl: held(0x11), alt: held(0x12), shift: held(0x10), win: held(0x5B) || held(0x5C), key }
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

impl App {
    /// Settings, in place of the home view: every section listed down the side (wrapped rows
    /// above the content when narrow), the section's settings scrolling on the right.
    pub(super) fn settings_view(&mut self, ui: &mut Ui, sec: Section) {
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
        let mapped = mine.iter().any(|c| c.map.is_some());
        let cals: Vec<_> = mine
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
            let r = ui
                .add_enabled(mapped && !self.calibrating(), secondary("Re-centre tracking"))
                .on_hover_text("The ball shows at the screen centre for two seconds; LockIn nudges its screen map to where your eyes read, or asks you to calibrate again if they read far off. Nothing is saved.")
                .on_disabled_hover_text(if mapped { "Wait for the running tour to end" } else { "Calibrate this camera first" });
            if r.clicked() {
                self.start_tour(TourKind::Anchor);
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
        });
        let s = &mut self.s;
        Self::group(ui, "How it decides", "LockIn maps where your eyes land on the monitor from your calibration (head turn and distance taken out), then checks the screen and your book region. It says “Checking…” instead of guessing when the picture is too dark, the eyes too small or the tracking unsteady, and needs consistent looks before “away”.", |ui| {
            switch(ui, "Looking down counts as my book", "Any look below the screen is the book or desk, never looking away, whichever way your head turns. A phone the camera can see is still caught by the phone check.", &mut s.down_is_book);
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

    pub(super) fn end_recording(&mut self) {
        self.dash.stop_recording();
    }

    /// Store `binding` for the action being recorded; one shortcut does one thing.
    pub(super) fn commit_binding(&mut self, binding: Option<Binding>) {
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
    fn recorded_keys_map_to_windows_codes() {
        assert_eq!(vk_of(Key::P), Some(0x50));
        assert_eq!(vk_of(Key::Num7), Some(0x37));
        assert_eq!(vk_of(Key::F5), Some(0x74));
        assert_eq!(vk_of(Key::ArrowLeft), Some(0x25));
    }
}
