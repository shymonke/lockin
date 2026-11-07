# LockIn implementation state

## Done (verified)
- Independent `cargo test --profile fast -j 1`: 109 passed, 0 failed after startup package edits. Green checkpoint `284a67c` on `wip/native-dashboard`, not pushed.
- Recovered user requirements and exact screenshot paths under `D:/1 abhis/STUDY/.scratch/lockin-review3-image1.png` through `image7.png`.
- `cargo build --profile fast -j 1` passed; executable `target/fast/lockin.exe`.
- Physical startup smoke in unique `.scratch/lockin-startup-smoke-data` (PID 13804): new face-readiness/Stop card observed, empty-camera timeout returned dashboard with explicit face-not-seen error, retry plus visible Stop returned "Stopped before the end; nothing was changed." Evidence `.scratch/smoke-cal-wait.png`, `smoke-cal-expired.png`, `smoke-stopped.png` under parent directory.

## In progress
- Current startup hang package is built, regression-tested, and physically verified for no-face timeout and Stop cancellation. Remaining acceptance checks are queued below, not claimed complete.
- Fresh startup package removed the readiness deadlock: start worker preflight immediately, bounded face check, startup Stop/Esc, deterministic cancellation/deadline regressions. Targets src/ball.rs, src/app.rs, src/vision.rs, README.md. Included in green checkpoint.
- Isolated launcher must use a UNIQUE data directory: earlier wrapper launches exited due to existing single-instance mutex. Space-free PowerShell wrapper through Cua successfully launched isolated PID 13804. Direct Cua exe launch PID 24892 used default real data; no data-edit actions taken there.

## Queue (packages in order)
1. Review non-UI fixes: shortcut recovery with unknown/malformed entries (`src/config.rs`, `src/hotkeys.rs`); unclear-camera grace timing (`src/policy.rs`, `src/vision.rs`). Split corrective packages by nonoverlapping files if needed.
2. Review layout/settings/rename: no page scrolling at screenshot desktop sizes; at least three tasks and three ideas before local list scroll; smaller camera; settings visible and usable; rename focus commits. Targets `src/app/dashboard.rs`, `src/app.rs`.
3. Review calibration gates/guidance: replace cartoon head; explicit Space/click per activity; no sampling during instruction waits. Targets `src/ball.rs`, `src/vision.rs`, `src/app.rs` as required.
4. Review animation continuity and press-origin drag: ball/pill hover and interrupted reversal; calibration resize without stretched frame or blank flash; drag must not fight hover. Targets `src/fold.rs`, `src/ui.rs`, `src/ball.rs`, `src/app.rs`.
5. Review glyphs/clipping/input shapes and focus-loss shortcut recording. Targets `src/theme.rs`, `src/app/dashboard.rs`, `src/hotkeys.rs`.
6. Physical/visual acceptance after UI packages committed: isolated data only; screenshot or observed behavior required. Check dashboard/settings, calibration Space/click, animations/drag, calculator M4/M5, available camera/monitor scenarios.
7. Final fresh read-only Codex `gpt-6.1` low security/correctness/maintainability review; sandbox danger-full-access, brief explicitly read-only, do not edit files. Explain actual stack versus Tauri/WebView2, Electron, Python/OpenCV, MediaPipe; separate evidence and inference.

## Deferred
- Hardware scenarios unavailable on this machine must be marked unverified, not passed.

## Blocked
- Final Codex review blocked: `gpt-6.1` rejected with model_not_found for ChatGPT account; `gpt-6.1-sol` failed provider initialization twice ("session ended while waiting for initialize: failed"). No completed independent review.
- Cua cleanup limitation: kill_app rejects its earlier launch PID 13804 as foreign process; shell Stop-Process lacks access. Smoke instance may remain open. Do not conflate old and test instances.
- Latest Opus handoff admits blank calibration resize frames (up to 0.35 s) and possible keyboard-focus refusal; investigate actual UI before acceptance.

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
