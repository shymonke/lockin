# LockIn plan

## Done
- `284a67c`: native dashboard/calibration startup checkpoint; 109 tests passed.
- `ce516d3`: bounded startup cancellation and camera cleanup; 115 tests passed.
- `809dd58`: calibration resize continuity; 116 tests passed.
- `a559169`: stable camera selection and scoped tour errors; 118 tests passed.
- `36169bc`: preserve unreadable settings and report save failures; 120 tests passed.
- `3c78b3a`: timer-strip reflow and concise, bounded popups; 122 tests/build passed; pending user's visual check, do not revisit unless reported.
- `4dbb0c7`: calibrations isolated by camera device ID; conservative legacy migration; parent 123 tests/build passed.
- `d0db21f`: calibration cards/captions constrained to screen/window bounds; parent 125 tests/build passed.
- `f2377fd`: directional ball exit/fade before away sampling; shared timing preserves capture duration; parent 127 tests/build passed.

## Queue
4. Screen-perimeter gradient animation plus pill/ball gradient glows (one package).
5. Selectable colour themes across the whole UI, pill and ball.
- Phone-link HTTP risk deferred. Tech-stack write-up only if user asks.

## Decisions
- NO GUI/physical tests by builder or orchestrator: no cua-driver, app launch, screenshots or window resizing. User owns all visual checks. Verify only `cargo test --profile fast -j 1` and `cargo build --profile fast -j 1`.
- Every new brief includes verbatim: "Do NOT launch the app, use cua-driver, take screenshots, or run any GUI/physical test. Verify only with cargo test/build. End with a 'User visual checklist': at most 5 bullets I can check in under a minute."
- Fresh Opus 5.5 medium per package; never --resume-thread; 1–3 related items; NO subagents/task/delegation; grep/LSP then reads ≤150 lines. At most 1–2 user reference screenshots, only for visual packages.
- Never steer new requests into running builders. Append new requests to Queue for a later package.
- No Codex review unless user asks; then read-only, and user selects findings to fix. No self-initiated hardening/edge-case packages without a user-reported bug. Exception: finish already-running calibration storage.
- Loop: dispatch → `ruddr wait --turn` without polling → diff against last commit → independent cargo test/build → commit green on `wip/native-dashboard` → update plan in 1–2 lines → report ≤4 lines (change, tests, hash, visual checklist) → next package.
- At most two fresh corrective runs per package; then one-line Blocked entry and move on. Never push. Leave builder edits uncommitted for parent review.
- On 429: commit whatever is green, record retry time here, tell user, STOP; no waiting-period tests/reviews.
- Parent orchestrates/reviews; Opus builds. No Cloudflare/backend, single engine, native egui, no compiled-in webhook. Preserve user data.
