# LockIn implementation state

## Done (verified)
- Independent `cargo test --profile fast -j 1`: 109 passed, 0 failed after startup package edits. Green checkpoint `284a67c` on `wip/native-dashboard`, not pushed.
- Recovered user requirements and exact screenshot paths under `D:/1 abhis/STUDY/.scratch/lockin-review3-image1.png` through `image7.png`.
- `cargo build --profile fast -j 1` passed; executable `target/fast/lockin.exe`.
- Physical startup smoke in unique `.scratch/lockin-startup-smoke-data` (PID 13804): new face-readiness/Stop card observed, empty-camera timeout returned dashboard with explicit face-not-seen error, retry plus visible Stop returned "Stopped before the end; nothing was changed." Evidence `.scratch/smoke-cal-wait.png`, `smoke-cal-expired.png`, `smoke-stopped.png` under parent directory.
- Camera review correction committed `ce516d3`: parent independently ran 115 passing tests. Startup UI abandons after 25 s or Stop without worker dependency; stale tour messages filtered by ID; preflight deadline includes ensure and is strict; activated source RAII shutdown; unavailable index no fallback. Parent one-line `camera_in_use` body aligned with no-fallback behavior.
- Latest linked artifact copied to `target/fast/lockin-verified.exe` and launched isolated PID 21976. Observed no-face timeout returning a truthful error. At 1920x1008/150% desktop, observed four task rows and five idea rows, no main-page scroll, settings button opens full visible settings and Done returns home (`final-home.png`, `final-settings.png`).
- Resize continuity correction `809dd58`: 116 independently passing tests; full `cargo build --profile fast -j 1` succeeded after owned smoke locks were released. Runtime linked artifact `lockin-resize-verified.exe` entered calibration ball path; individual screenshots do not prove absence of a brief compositor flash.
- Final camera correction `a559169`: parent independently verified 118 passing tests and successful `cargo build --profile fast -j 1`. Runtime `target/fast/lockin.exe --diag --watch 1` with isolated data exited 0, selected Iriun Webcam, emitted five Absent readings. This proves device-ID enumeration/open/capture path, not gaze accuracy.
- Device symbolic IDs now select cameras; legacy unique-name migration is conservative, ambiguous names require explicit selection. Generic background errors no longer end tours; tour completion cancels its clock. Real replug/multi-identical-camera hardware not exercised.
- Persistence package (uncommitted): `settings.json`/`stats.json` that can't be opened, or can't be copied aside, are left untouched for that session (no auto-save over them). Copies use `<name>.unreadable-<secs>[-n]` with create-new and never overwrite earlier copies. Save failures show a "Couldn't save" card once per distinct failure. Startup load notes for tasks, settings and stats are shown together. Isolated before/after harness scenarios (locked file, failed copy, same-second copies) observed; 120 tests passed.

## In progress
- No implementation controller active. Current verified executable: `target/fast/lockin.exe`. All changes committed locally on `wip/native-dashboard`; never pushed.

## Queue (packages in order)
1. Implementation packages complete through a559169; remaining items below are acceptance limits and explicitly reported risks, not silent passes.
2. Original review items are implemented and regression-covered; dashboard/settings acceptance observed. No additional 11-item implementation dispatch.
3. Real-face Space/click activity progression remains physically unverified; selected Iriun currently outputs offline slate and user is away.
4. Interrupted hover/drag and frame-perfect animation smoothness remain unverified. Deliberate blank-resize implementation removed, but snapshots establish endpoints only.
5. M4/M5 physical freeze not exercised: Cua supports left/right/middle only. Mixed-DPI/negative-origin monitor acceptance remains unverified.
6. Independent Codex low reviews completed (initial and post-fix). Remaining non-camera finding: optional phone-link HTTP replay risk. Settings/stats persistence failures fixed in the uncommitted persistence package (see Done). Timer-strip overlap and popup layout/readability come next as a separate UI package.
7. Deliver blunt technology-stack analysis with evidence versus alternatives, not unsupported RAM/speed superiority.

## Deferred
- Hardware scenarios unavailable on this machine must be marked unverified, not passed.

## Blocked
- Smoke cleanup verified: only pre-existing user LockIn PID 25668 remains. Owned smoke processes and five temporary launch/cleanup scripts removed. No current executable-lock blocker.
- Broader physical acceptance remains deferred for live face, M4/M5 driver support and mixed-DPI hardware. No full-calibration accuracy pass.
- Blocking camera driver/model calls are not interruptible; UI escape is bounded, not worker/camera termination. Phone HTTP review risk remains unresolved. A settings/stats write that fails at quit cannot be shown to the user.
- Calibration storage still keyed by camera friendly name; identical-name devices can share calibration despite distinct capture IDs. Device list refresh is startup-only. These are explicit remaining limitations, not claimed fixed.

## Technology stack assessment
- Confirmed: Rust application; egui/eframe with Glow for overlay and dashboard; tract ONNX for embedded local models; Media Foundation camera capture; Win32 hooks/window integration.
- This avoids a web frontend bridge and permits direct overlay integration, but makes layout, focus, hit testing, device lifecycle, model preprocessing and cancellation project responsibilities. Rust does not make unsafe OS boundaries or driver calls reliable automatically.
- Tauri/WebView2 could keep Rust vision while using HTML/CSS, at the cost of webview/IPC/runtime complexity; it does not remove native camera/overlay code.
- Electron supplies Chromium consistency and web tooling, with bundled browser/process packaging costs. No measured RAM comparison supports a numerical superiority claim.
- Python/OpenCV is useful for vision experimentation, but dependency distribution and native Windows overlay integration remain work; native OpenCV kernels do not all run in Python.
- MediaPipe is a face-landmark/blendshape pipeline alternative, not a replacement for attention calibration, dashboard, hooks or policy. The current pipeline already uses related model outputs.
- Neither framework migration nor model choice establishes attention accuracy. Full real-face calibration, smoothness and hardware acceptance remain unverified.

## Decisions
- No Cloudflare/backend. Single engine only. Native egui dashboard. No compiled-in webhook.
- Parent orchestrates/reviews; Opus 5.5 medium builds. Parent may make only one-line product fixes.
- NEVER resume thread `01a1b1d3` again. Fresh session each package; one to three related items; no Opus subagents/task/delegation.
- Reads <=150 lines; use grep/LSP first; no redundant rereads; only relevant screenshots.
- At most two simultaneous Opus edit-only packages with explicitly disjoint target files; UI packages always sequential. Parent runs tests after parallel work.
- Cheap read-only non-Opus scout for location research, returning file:line ranges and <=300 words.
- Wait with `ruddr wait --turn`; no polling or steering absent new user instructions. Kill violating/bloated runs and restart smaller.
- Reuse existing target dir; `cargo test --profile fast -j 1` and `cargo build --profile fast -j 1` for sequential packages.
- Review diff against last commit, independently test, commit green package, update this file. Maximum two corrective fresh runs per package; then record Blocked and move on.
- On 429 preserve green work, record retry time, continue read-only review/testing, no builder switch.
- Physical tests authorized; data directory `D:/1 abhis/STUDY/.scratch/lockin-review3-testdata`. Never modify user's real data.
- Leave changes uncommitted in each builder handoff; parent owns checkpoints. Never push.
