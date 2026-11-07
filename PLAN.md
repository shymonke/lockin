# LockIn night plan

## Done
- `36169bc`: settings preservation/save notices; 120 tests.
- `3c78b3a`: timer reflow/concise popups; 122 tests; user PASS.
- `4dbb0c7`: camera-ID calibration isolation; 123 tests; user visual check pending.
- `d0db21f`: screen-bounded calibration cards/captions; 125 tests; user says bounds work, appearance discussion only.
- `f2377fd`: look-away ball exit before capture; 127 tests; user PASS; dashboard, fold, drag and settings PASS.
- `918d961`: gradient pill/ball glows and screen pulse; 136 tests; user checks 11–14 pending; halo extends click outline ~7 pt.
- Themes builder interrupted before product edits; themes deferred until user chooses ball-visibility design.

## Queue
1. Blocked — disappearing ball: code inspection cannot distinguish OS hide/minimize/topmost loss; no speculative force-show fix; needs user's state observation during disappearance.
2. Calibration implemented: light/jitter/coverage/fit/score warn and save; missing face/eyes still fails; parent 136 tests/build pass; commit waits for baseline clippy cleanup (27 errors).
3. Ball visibility options documented below; card appearance unchanged pending discussion.
4. Dashboard split implemented: 2570→969 lines plus layout/tasks/settings/stats modules; parent 136 tests/build pass; unchanged 27 baseline clippy errors block commit until cleanup.
5. Clippy warnings cleanup and reachable production camera/file/network unwrap review; behaviour unchanged.
6. Write Morning commit lines, numbered user checklist (including glows 11–14), design options and one-line blockers; stop dispatching.
- Deferred: themes until user selects visibility option; phone HTTP; tech-stack write-up only on request.
- Commit gate: baseline clippy has 27 errors (type complexity, enum names, iterator/style lints); keep package edits uncommitted until queued lint cleanup makes test/build/clippy all green.

## Ball visibility: options for user
- Recommended: two-tone dark/light ring — readable on varied backgrounds, no capture cost; sharper outline than the current look.
- Stronger gradient halo — `918d961` already adds a gradient core/halo; check glows first, since more bloom can distract or wash out.
- Calibration-only dim vignette — isolates the target; covers study content and could affect the calibration scene.
- Adaptive background contrast — locally tunes the ball; screen-sampling cost/privacy surface and possible colour flicker.
- Card appearance: bounds work per user; discuss size, density and placement before any visual change.

## Decisions
- No GUI/physical tests, app launches, cua-driver, screenshots, resizing or killing LockIn processes; user owns visuals; never touch real settings/data.
- Parent orchestrates/reviews; fresh Opus 5.5 medium via Ruddr per package, never --resume-thread; 1–3 related items; at most two fresh corrective runs then mark Blocked and move on; never push.
- Every brief includes verbatim: "Do NOT launch the app, use cua-driver, take screenshots, or run any GUI/physical test. Verify only with cargo test/build. End with a 'User visual checklist' of at most 5 bullets."
- Every brief includes verbatim: "NO subagents/task/delegation. grep/LSP first, read ≤150 lines per read, no re-reads."
- Every brief includes verbatim: "Delete code your change makes obsolete. No new settings, flags, abstractions or features beyond the request. No defensive code for impossible cases. Smallest diff that fully solves it."
- Every brief includes verbatim: "Don't grow src/app/dashboard.rs, src/vision.rs or src/policy.rs net-larger; put new logic in focused modules."
- Never steer new instructions into running builder; append requests to Queue for later. No Codex review unless asked; user picks findings to fix; no unsolicited hardening packages.
- Parent reviews diff --stat then targeted ranges for duplication/dead code/unused params/magic numbers/clones/per-frame allocations; runs cargo test --profile fast -j 1, cargo build --profile fast -j 1, cargo clippy --profile fast -j 1 -- -D warnings; commit on wip/native-dashboard only if green.
- On 429: checkpoint green edits, record retry time, wait in this chat until retry-after +2 minutes (sleep chunks ≤55 minutes), then fresh builder for unfinished package; no cron/second orchestrator; stop on third nightly 429.
- No visibility redesign or calibration card restyling without user's choice; no Cloudflare/backend; single engine/native egui/no compiled-in webhook.
