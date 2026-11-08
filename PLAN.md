# Morning

## Commits
- `36169bc`: preserve unreadable settings and report save failures; 120 tests.
- `3c78b3a`: timer-strip reflow and concise bounded popups; 122 tests; user PASS.
- `4dbb0c7`: isolate calibrations by camera device ID; 123 tests; user check pending.
- `d0db21f`: constrain calibration cards/captions to screen; 125 tests; bounds work, appearance discussion pending.
- `f2377fd`: directional ball exit before look-away capture; 127 tests; user PASS.
- `918d961`: gradient pill/ball glows and screen-edge pulse; 136 tests; checks 11–14 pending.
- `51e64d5`: calibration warns/saves, dashboard split, clippy and reachable diagnostic panic cleanup; 136 tests, build and clippy PASS.
- Night changes share one green checkpoint because 27 baseline clippy errors prevented earlier all-green commits; nothing pushed; dispatching stopped.
- Home: normal non-topmost window; outer frame and minimum client size fit its monitor's work area, including decoration/DPI. Ball clock defaults off; saved choices stay. User visual check pending.
- Camera banner: preview recovery previously left the error latched outside a focus block. First successful capture after failure now sends `Recovered`; failed reads close the reader. Physical-camera check pending.
- v0.1.3 parent verification: 139 tests, fast build, clippy (`-D warnings`) and release build passed. Extracted Windows ZIP executable loaded all embedded models and completed image diagnostics (exit 0) from outside the repo with isolated data. Earlier geometry smoke passed 12 work-area/DPI cases; GUI/physical checks remain user-owned.

## User status (Nov 8)
- Glows: liked. Ball clock: optional, now off by default.
- Home layout: provisionally accepted; long task/idea lists not stress-tested.
- Calibration: NOT fully tested; animation smoothing pending, not started.
- Perimeter (screen-edge) effects implemented; full selectable UI themes not added.

## Queue
- Ready for v0.1.3 publication: Home bounds/normal stacking, ball clock default off and camera recovery status; code gates passed, visual/physical checks remain user-owned.
- Home now has a logo taskbar entry while visible; minimise/X destroys the viewport and removes its taskbar entry, leaving LockIn in the tray. Overlays remain taskbar-free; user visual check pending.
- Camera "Stats for nerds": saved toggle, off by default, hides numeric diagnostics/Why and skips their formatting; status/errors/actions stay visible. Code gates passed; user visual check pending.
- Timer transitions no longer start tracking tours: removed automatic block-start re-centring and its setting. Re-centre is explicit in Settings → Camera; Calibrate/Check remain explicit. Whether the original report included a full tour is unconfirmed; user interaction check pending.
- Calibration animation smoothing: queued; preserve Space/click progression and directional look-away exits.
- Cheap scout only for an independent unmapped issue; current timer/camera call sites are already located, so no extra paid scout dispatched.

## My visual checklist
1. Normal/dim lighting and mild jitter: calibration completes and saves, with warnings rather than quality errors.
2. Thin screen-spot coverage still saves with an honest warning; if a map cannot fit, the note explains head-direction-only tracking.
3. No readable face/eyes for an entire required activity: calibration fails without replacing saved positions.
4. Space/Continue progression, Stop/Esc and left/right ball exit remain unchanged.
5. A weak calibration check still saves its real score; Check tracking still opens and reports results.
6. Home at full/narrow width: header, camera, history, tasks and ideas remain as before.
7. Timer strip reflows as before; clock, actions, statistics and goal bar remain readable.
8. Tasks/ideas: add, complete, reorder and rename still work; Enter/click-away ends renaming.
9. Settings and Ctrl+Tab navigation still work; camera positions retain counts, gains and score.
10. Calibrate/Check/feedback popups, first-run tour and toast retain appearance and dismissal behavior.
11. Glows: pill gradient/halo remains legible and unclipped on varied backgrounds; halo extends the clickable outline by about 7 pt.
12. Glows: Start/Resume/Skip produces one soft screen-edge pulse that fades; clicks pass through and focus stays put.
13. Glows: fold/unfold is continuous and gaze/warning colours remain distinct; no screen-edge pulse during calibration.
14. Glows: Settings → Timer bar → Look → Glow effects OFF restores plain shapes and disables the screen pulse.
15. If the ball disappears: was Win+D, Win+M or Show Desktop used just beforehand?
16. If it disappears: does Win+Tab show it on another virtual desktop?
17. If it disappears: was a fullscreen/always-on-top app covering it, or was the dashboard recently focused?
18. If it disappears: does hovering its old location restore it, or only the tray click?
19. Overlay windows (pill, alerts, calculator) remain frameless; the calibration ball still pulses at look targets.
20. CLI diagnostics: an unavailable camera/read failure or bad image path reports an error and exits 1 rather than panicking.

## Ball visibility: options for user
- Recommended: two-tone dark/light ring — readable across backgrounds without screen capture; a sharper outline than the current appearance.
- Stronger gradient halo — `918d961` already adds core/halo gradients; assess checks 11–14 first, since more bloom may distract or wash out.
- Calibration-only dim vignette — isolates the target but covers study content and changes the calibration scene.
- Adaptive background contrast — tunes colours locally but adds screen-sampling cost/privacy surface and possible flicker.
- Card appearance: screen bounds work; discuss size, density and placement together before changing it.

## Blocked / deferred
- Ball disappearance remains UNFIXED and unproven: code inspection did not establish whether Windows hid/minimized it or lost its topmost state; need observations 15–18, not a speculative force-show workaround.
- Themes remain deferred until the user selects a ball-visibility option; no theme product edits were made.
- Phone link (HTTP) is out of the current work queue until requested; the implemented feature stays.

## Decisions
- No GUI/physical tests, app launches, cua-driver, screenshots, resizing or killing LockIn processes; user owns visuals; never touch real settings/data.
- Parent orchestrates/reviews; fresh Opus 5.5 medium via Ruddr, never --resume-thread; 1–3 related items; at most two fresh corrective runs then one-line Blocked entry; push only when the user authorizes it (Nov 8: after the Home fix is verified).
- Every brief: "Do NOT launch the app, use cua-driver, take screenshots, or run any GUI/physical test. Verify only with cargo test/build. End with a 'User visual checklist' of at most 5 bullets."
- Every brief: "NO subagents/task/delegation. grep/LSP first, read ≤150 lines per read, no re-reads."
- Every brief: "Delete code your change makes obsolete. No new settings, flags, abstractions or features beyond the request. No defensive code for impossible cases. Smallest diff that fully solves it."
- Every brief: "Don't grow src/app/dashboard.rs, src/vision.rs or src/policy.rs net-larger; put new logic in focused modules."
- Never steer new requests into running builders; queue separately; no Codex review unless asked, and user chooses which findings to fix.
- Review diff --stat then targeted ranges for duplication/dead code/unused parameters/magic numbers/copies/per-frame allocations; parent runs cargo test --profile fast -j 1, cargo build --profile fast -j 1 and cargo clippy --profile fast -j 1 -- -D warnings; commit only green on wip/native-dashboard.
- On 429: checkpoint green edits, record retry time, wait in this chat until retry-after +2 minutes using sleeps ≤55 minutes; fresh builder, no cron/second orchestrator; stop on third nightly 429.
- No ball-visibility redesign/card restyling/themes without user choice; single engine/native egui/no Cloudflare/backend/compiled-in webhook.
