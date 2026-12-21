#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod away;
mod audio;
mod autostart;
mod bounds;
mod ball;
mod calc;
mod camera;
mod config;
mod copy;
mod expr;
mod fold;
mod feedback;
mod gaze_map;
mod glow;
mod hotkeys;
mod memes;
mod phone;
mod policy;
mod pomodoro;
mod screen;
mod theme;
mod tasks;
mod tray;
mod ui;
mod vision;
mod window_frame;

use eframe::egui;

impl eframe::App for app::App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.tick(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if self.root_hwnd == 0 {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(RawWindowHandle::Win32(h)) = frame.window_handle().map(|h| h.as_raw()) {
                self.root_hwnd = h.hwnd.get();
            }
        }
        let ctx = ui.ctx().clone();
        self.demo_backdrop(&ctx);
        self.pill_ui(ui);
        self.alert_window(&ctx);
        self.calc_window(&ctx);
        self.dashboard_window(&ctx);
        self.glow_window(&ctx);
        window_frame::remove_overlay_frames();
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.shutdown();
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str)==Some("--self-test-away") {
        // Same presence gate and timer used by the GUI; no camera, filesystem or network.
        let s=config::Settings::default();
        let mut p=pomodoro::Pomodoro::new(&s);
        let mut g=away::Gate::default();
        p.toggle(); let mut ledger=config::Stats::default();
        for t in 0..=24 {
            p.tick(if t==0 || g.active() {0.0} else {1.0},&s);
            let before=g.active();
            match t {
                1 => g.sample(t as f64,false,Some(true)), // seated, no face
                5|8|11|14|17 => {g.sample(t as f64,false,Some(false));assert!(g.active());},
                18 => { ledger.end_away(g.elapsed(18.0), "person detected");g.sample(18.0,true,None); },
                _=>{}
            }
            if g.active() && !before {ledger.start_away(1000+t);}
        }
        let json=serde_json::to_string(&ledger).expect("serialize away ledger");
        let saved:config::Stats=serde_json::from_str(&json).expect("load away ledger");
        let d=saved.days.last().expect("test day");
        assert_eq!(d.distractions,1); assert_eq!(d.away_events.len(),1);
        let e=&d.away_events[0]; assert_eq!((e.start_unix,e.end_unix,e.seconds),(1005,Some(1018),13));
        assert_eq!(e.closed_by,"person detected"); assert_eq!(p.earned_secs,11.0);
        assert_eq!(p.remaining,s.focus_min as f64*60.0-11.0);
        return;
    }
    let diagnosed = match args.get(1).map(String::as_str) {
        Some("--diag") if args.get(2).map(String::as_str) == Some("--watch") => {
            Some(diag_watch(args.get(3).and_then(|s| s.parse().ok()).unwrap_or(20.0)))
        }
        Some("--diag") => Some(diag(&args[2..])),
        Some("--diag-screen") => return screen::diag(),
        _ => None,
    };
    if let Some(result) = diagnosed {
        return result.unwrap_or_else(|e| {
            eprintln!("{e}");
            std::process::exit(1)
        });
    }
    if !single_instance() {
        return;
    }
    // Release builds have no console, so a panic would vanish with the process: keep it in
    // %APPDATA%\LockIn\crash.log, then let the default hook run.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let line = format!("[{secs}] v{} {info}\n", env!("CARGO_PKG_VERSION"));
        let path = config::data_dir().join("crash.log");
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = std::io::Write::write_all(&mut f, line.as_bytes());
        }
        default_hook(info);
    }));
    // `--demo [marks.json]`: scripted showcase on a throwaway data folder (see app/demo.rs).
    let demo = (args.get(1).map(String::as_str) == Some("--demo")).then(|| args.get(2).map(std::path::PathBuf::from));
    let s = match &demo {
        Some(_) => app::demo::prepare(&config::Settings::load()),
        None => config::Settings::load(),
    };
    let icon = image::load_from_memory(include_bytes!("../assets/brand/png/app-icon-64.png"))
        .expect("embedded LockIn window icon")
        .into_rgba8();
    let (icon_width, icon_height) = icon.dimensions();
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("LockIn")
        .with_icon(egui::IconData { rgba: icon.into_raw(), width: icon_width, height: icon_height })
        .with_inner_size(ui::PILL)
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top()
        .with_taskbar(false)
        .with_resizable(false)
        .with_mouse_passthrough(s.overlay_click_through);
    if let Some([x, y]) = s.overlay_pos {
        viewport = viewport.with_position([x, y]);
    }
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    let _ = eframe::run_native(
        "LockIn",
        options,
        Box::new(move |cc| {
            let mut app = app::App::new(cc, s);
            if let Some(marks) = demo {
                app.demo_seed();
                app.demo = Some(app::demo::Demo::new(marks));
            }
            Ok(Box::new(app))
        }),
    );
}

/// Set on the instance spawned by "Restart LockIn".
pub const RESTART_ENV: &str = "LOCKIN_RESTART";

/// One overlay at a time (hotkeys and the camera are exclusive anyway). A restarted instance
/// waits for the old one to exit (its mutex is then abandoned and passes to us). The mutex is per
/// data folder: an instance started with its own `LOCKIN_DATA_DIR` (testing, demos) runs beside
/// the user's, never on the same settings.
fn single_instance() -> bool {
    use std::hash::{Hash, Hasher};
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{WAIT_ABANDONED, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};
    let wait_ms = if std::env::var_os(RESTART_ENV).is_some() { 15_000 } else { 0 };
    // Children (the restarted instance aside) need not see it.
    std::env::remove_var(RESTART_ENV);
    let name = match std::env::var_os("LOCKIN_DATA_DIR") {
        None => "Local\\LockIn.SingleInstance".to_string(),
        Some(dir) => {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            dir.hash(&mut h);
            format!("Local\\LockIn.SingleInstance.{:016x}", h.finish())
        }
    };
    // SAFETY: named mutex lives for the process lifetime (handle intentionally leaked).
    unsafe {
        let Ok(m) = CreateMutexW(None, false, &HSTRING::from(name)) else { return false };
        matches!(WaitForSingleObject(m, wait_ms), WAIT_OBJECT_0 | WAIT_ABANDONED)
    }
}

/// `lockin --diag --watch [secs]`: the live camera's label four times a second, judged exactly as
/// the app's live checks are (`policy::judge`: the selected camera's screen map, positions blended
/// by distance, head pose for eyes too small, the tracking-quality gate), one line per check: to
/// see where the label changes while you move, turn or sit back. `at` is where the screen map puts
/// the look (0..1 is on the monitor); `quality` is the frame's score and what lowered it.
fn diag_watch(secs: f64) -> Result<(), String> {
    use std::time::{Duration, Instant};
    let mut settings = config::Settings::load();
    let _ = camera::startup();
    let cameras = camera::list();
    settings.adopt_cameras(&cameras);
    let calibrations = settings.camera_calibrations(settings.connected_camera_id(&cameras));
    let names = config::position_names(&calibrations);
    let face = vision::FaceModel::load().expect("face model");
    let mesh = vision::MeshModel::load().expect("face mesh model");
    let mut cam = camera::Camera::open(&settings.camera_id).map_err(|e| format!("Camera unavailable: {}", e.message()))?;
    let mut f = camera::Frame { width: 0, height: 0, bgra: Vec::new() };
    let in_use = settings.connected_camera_id(&cameras).unwrap_or("not connected");
    println!("{:?} ({in_use}), {} calibrated positions; {secs:.0} s", settings.camera_name, calibrations.len());
    println!("{:>5}  {:<7} {:>6} {:>6} {:>6} {:>11} {:>11} {:>6} {:<6}  why · quality", "s", "label", "yaw", "pitch", "head↓", "at", "eyes px", "margin", "pos");
    let started = Instant::now();
    let mut position = None;
    let mut jitter = vision::JitterMeter::default();
    let mut i = 0u32;
    while started.elapsed().as_secs_f64() < secs {
        std::thread::sleep((started + Duration::from_millis(250 * i as u64)).saturating_duration_since(Instant::now()));
        i += 1;
        cam.grab(&mut f).map_err(|e| format!("Camera read failed: {}", e.message()))?;
        let t = started.elapsed().as_secs_f64();
        let Some(d) = face.detect(&f).unwrap() else {
            jitter.update(None);
            println!("{t:>5.1}  Absent");
            continue;
        };
        let down = settings.down_is_book;
        let Some(m) = mesh.detect(&f, &d, false).unwrap() else {
            jitter.update(None);
            let q = vision::frame_quality(&f, &d, None, None, None);
            let j = policy::judge(&calibrations, &policy::NO_CALIBRATION, Some(d.pose()), None, down, q);
            println!("{t:>5.1}  (no mesh: head pose) {:?} · {}", j.gaze.map(|g| g.0), quality_text(&q));
            continue;
        };
        let d = m.face_box(d.score, f.width as f32 / f.height as f32);
        let s = vision::feature_sample(&d, &m);
        position = policy::select_position(&calibrations, d.pose(), position);
        let cal = position.and_then(|i| calibrations.get(i)).unwrap_or(&policy::NO_CALIBRATION);
        let q = vision::frame_quality(&f, &d, Some(&m), Some(&s), jitter.update(Some(&s)));
        let j = policy::judge(&calibrations, cal, Some(d.pose()), Some(&s), down, q);
        let eyes = format!("{:.0} / {:.0}", s.eye_px[0], s.eye_px[1]);
        let pos = position.map_or("none", |i| names[i]);
        let label = match (j.gaze, j.decision) {
            // Head pose for eyes too small.
            (Some((g, _)), Some(r)) if matches!(r.why, policy::Why::Unsure(_)) => format!("{g:?}*"),
            (Some((g, _)), _) => format!("{g:?}"),
            (None, _) if j.low_quality => "(poor)".into(),
            (None, _) => "(hold)".into(),
        };
        match j.decision {
            Some(r) => println!(
                "{t:>5.1}  {label:<7} {:>6.1} {:>6.1} {:>6.1} {:>11} {eyes:>11} {:>5.1}x {pos:<6}  {}{} · {}",
                r.yaw,
                r.pitch,
                s.values[1],
                format!("{:.2}, {:.2}", r.uv[0], r.uv[1]),
                r.noise,
                r.why.text(),
                r.blend.map_or(String::new(), |t| format!(" ({:.0}% leaned back)", t * 100.0)),
                quality_text(&q)
            ),
            None => println!("{t:>5.1}  {label:<7} {:>39} {eyes:>11} {:>6} {pos:<6}  not calibrated: head pose · {}", "", "", quality_text(&q)),
        }
    }
    Ok(())
}

/// "quality 82%" or "quality 41% (too dark, eyes too small)".
fn quality_text(q: &policy::Quality) -> String {
    if q.issues.is_empty() {
        format!("quality {:.0}%", q.score * 100.0)
    } else {
        let issues: Vec<&str> = q.issues.iter().map(policy::Issue::text).collect();
        format!("quality {:.0}% ({})", q.score * 100.0, issues.join(", "))
    }
}

/// `lockin --diag [image ...]`: run the models on images (or the live camera when none given)
/// and print detections, poses and timings. Live, it first prints the camera's warm-up frames,
/// then times each stage over 60 frames at the preview's ~12 fps.
fn diag(images: &[String]) -> Result<(), String> {
    use std::time::{Duration, Instant};
    let ms = |t: Instant| t.elapsed().as_secs_f64() * 1e3;
    let mut settings = config::Settings::load();
    let cameras = if images.is_empty() {
        let _ = camera::startup();
        camera::list()
    } else {
        Vec::new()
    };
    settings.adopt_cameras(&cameras);
    // Live: the positions calibrated with the camera opened below; images: every position.
    let calibrations = if images.is_empty() { settings.camera_calibrations(settings.connected_camera_id(&cameras)) } else { settings.calibrations.clone() };
    let down = settings.down_is_book;
    let names = config::position_names(&calibrations);
    let t = Instant::now();
    let face = vision::FaceModel::load().expect("face model");
    println!("face model load {:.0} ms", ms(t));
    let t = Instant::now();
    let mesh = vision::MeshModel::load().expect("face mesh model");
    println!("face mesh model load {:.0} ms", ms(t));
    let t = Instant::now();
    let obj = vision::ObjectModel::load().expect("object model");
    println!("object model load {:.0} ms", ms(t));
    let report = |f: &camera::Frame| {
        let t = Instant::now();
        let d = face.detect(f).unwrap();
        let m = d.as_ref().and_then(|d| mesh.detect(f, d, true).unwrap());
        let l1 = ms(t);
        let t = Instant::now();
        let o = obj.detect(f).unwrap();
        let l2 = ms(t);
        println!("  capture {}x{}", f.width, f.height);
        match d {
            Some(d) => {
                // Side of the square the mesh resamples to 256 px: under 256 it is enlarged.
                let crop = (d.rect[2] * f.width as f32).max(d.rect[3] * f.height as f32) * 1.5;
                println!("  face crop {crop:.0} camera px -> 256 mesh px");
                let gaze = m.as_ref().map(|m| m.direction());
                let overlays = m.as_ref().map(|m| m.overlays()).unwrap_or_default();
                let feature = m.as_ref().map(|m| vision::feature_sample(&d, m));
                let position = policy::select_position(&calibrations, d.pose(), None);
                let calibration = position.and_then(|i| calibrations.get(i)).unwrap_or(&policy::NO_CALIBRATION);
                let quality = vision::frame_quality(f, &d, m.as_ref(), feature.as_ref(), None);
                let judged = policy::judge(&calibrations, calibration, Some(d.pose()), feature.as_ref(), down, quality);
                let regions = feature.as_ref().and_then(|s| policy::classify_posture(s, &calibrations, down));
                println!(
                    "  face {:.2} rect {:?} head {:?} gaze {:?} look {:?} label {:?} confidence {:.2}{} {} | person {:.2} phone {:.2} | L1+mesh {l1:.1} ms L2 {l2:.1} ms",
                    d.score,
                    d.rect.map(|v| (v * 100.0).round() / 100.0),
                    m.as_ref().map(|m| m.head().map(|v| (v * 10.0).round() / 10.0)),
                    gaze.map(|g| g.map(|v| (v * 100.0).round() / 100.0)),
                    feature.as_ref().map(|s| [s.values[12], s.values[13]].map(|v| (v * 100.0).round() / 100.0)),
                    judged.gaze.map(|g| g.0),
                    judged.gaze.map_or(0.0, |g| g.1),
                    if judged.low_quality { " (held: poor frame)" } else if judged.uncertain { " (held)" } else { "" },
                    quality_text(&quality),
                    o.person,
                    o.phone
                );
                match regions {
                    Some(r) => println!(
                        "    regions engine: {:?} ({}) at {:.2}, {:.2} of the screen, gaze yaw {:.1} pitch {:.1} eye gain {:.2}{} margin x{:.2} | position {}",
                        r.gaze,
                        r.why.text(),
                        r.uv[0],
                        r.uv[1],
                        r.yaw,
                        r.pitch,
                        r.gain,
                        if r.fitted { " fitted" } else { " default" },
                        r.noise,
                        position.map_or("none", |i| names[i])
                    ),
                    None => println!("    regions engine: not calibrated (head pose)"),
                }
                for (i, e) in overlays.iter().enumerate() {
                    println!("    eye {i}: iris [{:.4}, {:.4}] r {:.4} open {:.3} width {:.1} px contour {}", e.iris[0], e.iris[1], e.iris_r, e.open, e.px, e.contour.len());
                }
            }
            None => println!(
                "  no face, label Absent confidence 1.00 | person {:.2} phone {:.2} | L1+mesh {l1:.1} ms L2 {l2:.1} ms",
                o.person, o.phone
            ),
        }
    };
    // Stage timings at the preview cadence: face detector, mesh alone, mesh plus blendshapes, and the
    // tracked path the worker takes between detections (mesh seeded from the last frame's mesh).
    let timings = |grab: &mut dyn FnMut(&mut camera::Frame) -> Result<(), String>| {
        let mut f = camera::Frame { width: 0, height: 0, bgra: Vec::new() };
        let mut stages: [(&str, Vec<f64>); 6] = [
            ("grab (wait for frame)", Vec::new()),
            ("face detector box", Vec::new()),
            ("mesh only (live checks)", Vec::new()),
            ("mesh + blendshapes (calibration)", Vec::new()),
            ("tracked check (live)", Vec::new()),
            ("tracked check + blendshapes (calibration)", Vec::new()),
        ];
        let mut seed: Option<vision::Face> = None;
        let started = Instant::now();
        for i in 0..60u32 {
            std::thread::sleep((started + Duration::from_secs_f64(i as f64 / 12.0)).saturating_duration_since(Instant::now()));
            let t = Instant::now();
            grab(&mut f)?;
            stages[0].1.push(ms(t));
            let t = Instant::now();
            let Some(d) = face.detect(&f).unwrap() else { continue };
            stages[1].1.push(ms(t));
            let t = Instant::now();
            let _ = mesh.detect(&f, &d, false).unwrap();
            stages[2].1.push(ms(t));
            let t = Instant::now();
            let full = mesh.detect(&f, &d, true).unwrap();
            stages[3].1.push(ms(t));
            if let Some(s) = seed {
                let t = Instant::now();
                let _ = mesh.detect(&f, &s, false).unwrap();
                stages[4].1.push(ms(t));
                let t = Instant::now();
                let _ = mesh.detect(&f, &s, true).unwrap();
                stages[5].1.push(ms(t));
            }
            seed = full.map(|m| m.face_box(d.score, f.width as f32 / f.height as f32));
        }
        println!("{:<40} {:>3} {:>6} {:>6} {:>6} {:>6} {:>6}", "stage (ms)", "n", "min", "median", "p95", "max", "sd");
        for (name, v) in &mut stages {
            if v.is_empty() {
                println!("{name:<40}   0 (no face found)");
                continue;
            }
            v.sort_by(f64::total_cmp);
            let n = v.len();
            let mean = v.iter().sum::<f64>() / n as f64;
            let sd = (v.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / n as f64).sqrt();
            let q = |p: f64| v[((n - 1) as f64 * p).round() as usize];
            println!("{name:<40} {n:>3} {:>6.1} {:>6.1} {:>6.1} {:>6.1} {:>6.1}", v[0], q(0.5), q(0.95), v[n - 1], sd);
        }
        Ok::<_, String>(())
    };
    if images.is_empty() {
        let in_use = settings.connected_camera_id(&cameras).unwrap_or("not connected");
        println!("cameras: {cameras:?}; opening {:?} ({in_use}; {} calibrated positions)", settings.camera_name, calibrations.len());
        let opened = Instant::now();
        let mut cam = camera::Camera::open(&settings.camera_id).map_err(|e| format!("Camera unavailable: {}", e.message()))?;
        let mut f = camera::Frame { width: 0, height: 0, bgra: Vec::new() };
        let luma = |f: &camera::Frame| f.bgra.as_chunks::<4>().0.iter().map(|p| p[1] as u64).sum::<u64>() / (f.width * f.height).max(1) as u64;
        println!("warm-up (ms since open: mean brightness/255):");
        let mut line = String::new();
        while opened.elapsed() < Duration::from_millis(1500) {
            cam.grab(&mut f).map_err(|e| format!("Camera read failed: {}", e.message()))?;
            line += &format!(" {:.0}:{}", ms(opened), luma(&f));
        }
        println!(" {line}");
        report(&f);
        timings(&mut |f| cam.grab(f).map_err(|e| format!("Camera read failed: {}", e.message())))?;
    }
    let mut last = None;
    for path in images {
        let img = image::open(path).map_err(|e| format!("Couldn't open {path}: {e}"))?.to_rgba8();
        let (w, h) = img.dimensions();
        let mut bgra = img.into_raw();
        for p in bgra.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
        }
        println!("{path} {w}x{h}");
        let f = camera::Frame { width: w as usize, height: h as usize, bgra };
        report(&f);
        last = Some(f);
    }
    // Images: the same timings on the last image, shown 60 times.
    if let Some(img) = last {
        timings(&mut |f| {
            f.width = img.width;
            f.height = img.height;
            f.bgra.clone_from(&img.bgra);
            Ok(())
        })?;
    }
    Ok(())
}
