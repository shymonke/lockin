# LockIn

Local study focus tracker for Windows. A small always-on-top timer bar runs your pomodoro and watches
for distraction in layers: cheap checks run all the time, heavier ones only when something looks off.
Nothing leaves your machine unless you send feedback from the main window. Camera frames are
analysed in memory and never saved. The screen layer never captures pixels.

[![LockIn demo (56 s); click for the full-resolution video](.github/demo.gif)](https://github.com/shymonke/lockin/releases/download/v0.1.0/lockin-demo.mp4)

**[Download for Windows](https://github.com/shymonke/lockin/releases/latest)**: unzip and run `lockin.exe`.

## What you see

- **Timer bar** (always on top): clock, status ("On your book", "Back in 1:42", "Distracted"), and
  buttons for start/pause, step away, camera on/off, the calculator and the main window, and a ring
  that fills as the block runs. Hovering a button names it (and its shortcut) in the status line.
  Press and drag anywhere on the bar to move it: it follows from the first few pixels, with no
  hold. Settings → Timer bar sets its theme (Glass by default, Slate, Midnight), resting opacity
  (fully visible on hover) and fold delay; every theme has a dark outer rim and a light inner edge
  so it stays visible on light pages and dark ones. Double- or right-click opens the main window.
  Click-through (Settings → Timer bar, or a shortcut you bind) lets clicks pass to the window below
  until you turn it off or restart LockIn. After a few idle seconds it folds into a ball whose
  centre shows where you look during focus (blue screen, green book,
  amber away; red on a blocked site or alarm). Settings → Timer bar → "Ball shows where you look"
  off keeps it blue except for red; "Clock around the ball" (off by default) adds a ring that fills
  with the phase (green focus, blue break) and a hand at its end. Folded, only the
  ball takes the mouse: grab it and drag it straight away (right into a corner); click it, or rest
  the mouse on it for a moment, and it unfolds. Alerts unfold it too, and alert cards grow out of
  the ball. The bar and the ball always stay whole inside the work area of their monitor (the
  taskbar left clear), after a drag, an unfold near an edge, a scaling change, a monitor unplugged
  or a saved position from another layout; monitors left of or above the main one work too.
  Minimising (Win+M, Win+D) never hides it. The bar and the ball have a soft gradient surface and
  a glow in their status colour, and when the timer starts or the phase changes a gentle glow
  swells and fades around the edges of the bar's monitor (about 1.5 s, click-through, never takes
  focus; skipped during calibration and when Windows' "Show animations" is off). Settings → Timer
  bar → "Glow effects" off draws the plain bar and ball and never shows the edge glow.
- **Tray icon**: click opens the main window; right-click for start/pause, step away, the
  calculator, click-through (each with its current shortcut), Start with Windows (checked while
  on), Restart and Quit. Only the main window has a taskbar button (the LockIn logo), and only
  while it is open: closing or minimising it removes the button and tucks LockIn into the tray
  (freeing the window's memory); opening it again brings back one button. The timer bar, ball,
  glows, calibration, alerts and calculator never appear on the taskbar.
- **Main window** (Ctrl+Alt+O, which also brings the timer bar back): an ordinary window, never
  kept on top; each time it opens, its whole frame is shrunk and moved into the work area of its
  monitor (taskbar left clear) when it would not fit, its minimum size lowered where a small or
  high-DPI work area needs it. It fits the window without
  scrolling the page. On the right, today's tasks over the side ideas, full height, each list
  scrolling inside its own card under a fixed add row. On the left the session strip (clock, phase,
  start / step-away / skip, today's numbers): every part keeps its measured width, the numbers sit on
  the right when everything fits on one row, move to a row of their own when it doesn't, and the
  buttons drop under the clock in a very narrow window; nothing wraps or overlaps. Then your live
  camera at its own aspect ratio (nothing
  cropped, rounded corners) with the tracking drawn over it — eye outlines, irises, a gaze arrow;
  Settings → Camera → "Show the full face mesh" adds the 478 mesh points (off by default) — its
  plain-language label ("Looking at your book", 87 %, or "Not sure: the picture is too unclear")
  and Calibrate / Check tracking above it, and below it a "Stats for nerds" switch (off by default,
  remembered) that adds a one-line readout (head, gaze, eye widths, check time, tracking quality,
  why), then the year's pomodoro heatmap. Below 860 px wide the cards
  stack and the page scrolls. Settings replace the home view, with every section (Session, Camera,
  Sites, Phone, Penalties, Alerts, Timer bar, Shortcuts) listed down the side; in a narrow window
  the sections wrap into rows above the settings, so none is ever hidden behind a sideways scroll.
  Ctrl+Tab / Ctrl+Shift+Tab step through them, Tab moves between controls, Esc or Done goes back.
  The header has the camera picker, Feedback, GitHub, the tour and Settings. While the main window
  has the focus the timer bar stops floating over it (its dialogs stay readable) and is on top
  again once you switch away. Calibrate, Check tracking and Feedback open as one kind of padded
  dialog: title, a body that scrolls only when it is taller than the window, and the actions always
  in view at the bottom right; Esc or a click outside closes it, except while a tour runs or
  feedback is sending. Before a tour the dialog shows only three essentials (sit facing the camera,
  follow the ball and its card, Space/Continue and Esc/Stop) plus the replacement warning, with the
  rest under "More details"; each part's instructions appear on the card beside the ball. Alert
  cards grow to fit their text and scroll a body too long for the screen above their buttons.
  A short spotlight tour runs on first open and replays from the
  question mark. "Hide the camera picture" shows only the tracking lines (screen sharing). With the
  camera off the preview stops too and the camera is released (its light goes out). A camera
  failure (it can't be opened or a read fails) is the red label above the picture until a frame
  is read again: the camera is closed and reopened 2 s later (10 s when only a focus block is
  watching), and the label clears with the first frame that comes through.
- **Alert cards**: warnings, alarms and questions with painted cats (scuba cat and friends) or your
  own GIFs, plus a built-in or custom sound.
- **Tasks** (Pomodoro style): one list for the day, each task with an estimate in pomodoros. The
  active task sits on the timer bar with its pomodoro dots (filled = done, hollow = still estimated,
  amber = over the estimate), a check-off button and "+" for quick add (a Task/Idea chip or
  Shift+Enter files it as a side idea for after studying). When a focus block ends, LockIn asks
  "Done with …?" (Done, or carry it into the next block); ticking a task off mid-block makes the next
  one active straight away. Distraction alarms are counted against the active task.
- **History**: a GitHub-style year of focus days in the main window (pomodoros per day, streak).
  Tasks, ideas and history live in `tasks.json` next to the settings.
- **Calculator** (Ctrl+Alt+C): a small on-screen calculator with memory keys, styled like the basic
  calculators used in computer-based tests.

## How it decides

```mermaid
flowchart LR
  P[Focus block running] --> L0[Screen: app + URL, every second]
  P --> L1[Camera: face, head pose, both irises, every 3 s]
  L1 --> C{Your calibration}
  C -- screen / book --> OK[fine]
  C -- away / absent --> F[check faster, 0.7 s]
  L1 -- face lost / long head-down --> L2[Object model: person, phone]
  L1 -- blink / poor frame --> H[label holds]
  L1 -- long screen streak --> SC[screen check vs site lists]
  L0 --> R{rules}
  F --> R
  L2 --> R
  SC --> R
  R -- first strike --> W[warning card + chime]
  R -- confirmed --> A[alarm: sound + cat + penalties]
```

- **Gaze**: MediaPipe Face Landmarker, its own pipeline: the BlazeFace detector finds the face, then
  the face mesh reads 478 points on it (eye outlines, irises, head pose); during calibration its
  52 blendshapes (eye-look up/down/in/out) are kept with the looks too. From each look LockIn takes
  the head yaw, pitch and roll, each iris's place in its eye, the lid gaps, the face's size and
  place in the picture and the gap between the irises. Your calibration fits a **screen map**:
  where on the monitor a look lands (0 to 1 across and down), from the gaze angles (head angle
  plus the eyes' turn in the head, with your own eye gains), how much nearer or farther than usual
  you sit and where your face is in the frame. While the main window previews (12 fps) and during
  calibration, each frame's crop comes from the previous mesh and the detector only runs to find
  the face again; those frames also update the timer bar's label, and a changed label is
  re-checked within 0.7 s instead of waiting for the next interval.
- **Tracking quality**: every analysed frame gets a score (0 to 100 %) from what the pipeline
  already measures, no extra model: brightness over the middle of the face (under 45 of 255 is too
  dark, over 225 washed out) and its contrast (a flat, blurry crop), the detector's score, the mesh's
  face presence and how much of the face box is outside the picture (face partly hidden), the
  wider eye's width (under 16 px small, under 12 px too small to read), a blink, an iris pinned at
  its eye's corner or the two eyes pointing far apart, and, when frames come under 0.4 s apart
  (preview, calibration), how much the gaze reading jumps from frame to frame (jitter). Each gives a
  factor and the score is their product. Under 45 % the look isn't judged: the label holds
  ("Checking…"), so a poor frame never calls Away or rings an alarm. One mild problem alone (dim
  light, 12–16 px eyes, a weak detection) only lowers the score; dark (under ~38), eyes under 12 px,
  a lost iris or steady jitter each fall under it, as do several mild ones together. Head pose
  alone (no mesh, eyes too small) goes by the same score without the eye signals. The preview's
  Why says when a label was held for it and what was wrong; `lockin --diag` prints the score.
  Unclear stretches don't count toward any timer either: time adds to "Looking away for", the
  screen streak and the posture nudge only when it ends in a judged look, so after a confirmed
  look away, a minute of darkness followed by one clear look away doesn't ring the alarm at once;
  the grace still needs its full length of judged time. (No face at all is not unclear: that is
  Away from the desk, timed as before.)
- **Phone and person**: RTMDet-tiny (COCO) runs when the face is lost and while your head is down:
  5 s into each head-down stretch (at most every 15 s), then every "Then check every" (45 s); two
  phone sightings in a row ring the phone alarm. It only sees phones in frame.
- **Calibration tour** (main window → Calibrate, ~90 s of looking): the main window steps aside and
  the timer bar folds into a ball. Each new part (following the ball, tipping and turning the head,
  the book, looking left, looking right, leaning back, the check) waits with a card beside the ball:
  the instruction in large type, a plain direction mark, Stop and Continue. The card, and the
  caption under the ball while a part runs, stay whole on the ball's monitor (over the taskbar
  too): beside the ball towards the middle, else above, below or on the other side, captions
  wrapped; the ball itself keeps its spot at the edge. Nothing is sampled until
  you press Space or click Continue; only the card takes the mouse, the rest of the screen stays
  click-through; Esc or Stop ends the tour and nothing changes. The ball and the vision worker run
  on one clock, so the looks are labelled with the step you are actually doing. The spots within a
  part follow on by themselves, with a soft note on each:
  0. First a start check, before the clock, while the ball rests at the first spot with a card
     ("Sit facing the camera", Stop / Esc to cancel): one face with both eyes readable (at least
     12 px across, open) for eight frames in a row; dim light or slow frames don't hold it up.
     Within 15 s of the worker taking the tour up (opening the camera and loading the models count
     against it; a frame read after that is too late), or the tour ends and the dialog says which
     of those failed (an empty chair reads as no face). A camera that stops
     delivering a frame is closed at the deadline and reopened on the next attempt. Nothing is
     sampled before the check passes. Stop / Esc sends the ball home at once, and so does the card
     itself after 25 s if the camera never answers (a driver stuck opening it): the worker can't
     interrupt a camera that is opening, so it stops at its next step, and anything it reports
     about that tour afterwards is ignored. Stop on a later part's card also goes home at once.
  1. Sitting as usual: the middle, the four edges and the four corners (as near the bezel as the
     ball fits) with your head still; then, with the ball resting in the middle, tip your head
     toward the keyboard and back, and turn it slowly left and right (arrows either side), eyes on
     the ball. The head tip and turn measure how far your eyes turn back while your head moves
     (the vertical and horizontal "eye gains").
  2. At a low chime, read your book, then look at the bottom of the page or where you write; at the
     next one, look to your left past the screen, then to your right. After Continue the ball
     glides off to that side's monitor edge, fades out and stays hidden while you look away; it
     comes back for the next step. A rising chime calls you back.
  3. Leaning back as you do to think: the middle and the four edges, the book, left and right.
  4. Sitting as usual again, the check: four spots the tour didn't learn from, the book and one
     look away.

  Each step's looks become that target's samples, minus the first moments while the eyes land
  (0.9 s, 1.5 s for the book; for looking away the ball's 0.8 s exit plus 1.5 s, each look-away
  step 0.8 s longer so as many looks count). Skipped too: blinks, eyes too small in the picture,
  frames without a face, and an iris the mesh lost at the eye's corner (or the two eyes pointing
  far apart). A step that left out most of its looks (at least 3, more than it kept) is named with
  what to do about its commonest reason in the saved note or the error. Looks whose tracking
  quality is under 65 % (too dark, washed out, blurry, face partly hidden, jittery) or where the
  eyes were still moving (over 5° since the step's previous look) are kept, and the note says how
  many and what to fix, for example "unclear (too dark: add light in front of you)". The screen
  looks of both halves, each with the ball's spot, fit the screen map. The tour then judges its
  check as live checks would (poor frames count as not right) and saves two positions for the
  camera in use, **Sitting up** and **Leaning back**, replacing its earlier ones; the dialog shows
  the check's score, how far from the ball the map put the check spots and the weakest step.
  Nothing is saved only when sitting up has no readable face and eyes at the screen, the book or
  looking away. Fewer than 7 of the 9 spots covered (at least 3 clear looks each) is saved with a
  note naming the missing ones; screen looks too few for a map are saved with a note, tracking by
  head direction only (and no re-centring) until you calibrate again; a check under 80 % right is
  saved with advice. Leaning back without a readable face and eyes at one of its targets is left
  out, with a note; its screen looks feed the map only when they cover 4 of its 5 spots.
  The camera stays on through the tour. Redo it when you move the laptop. Uncalibrated, LockIn
  falls back to head pose.
- **Re-centring** (Settings → Camera → "Re-centre tracking", needs a calibration for the camera in
  use; never automatic, the timer never starts it): the ball shows at the middle of the screen for
  about two seconds. Where your eyes read it against where it is (the median of the clear looks)
  moves the screen map half way there, at most 12 % of the screen each way, for the rest of the
  session; read more than 25 % off, nothing changes and a card asks you to calibrate again.
  Settings → Camera shows the last result. A new calibration, or another camera, starts at zero.
- **Check tracking** (after calibrating, main window, or Settings → Camera; ~90 s): the same tour,
  nothing saved. Each look is judged exactly as a live check would be, and the report shows, per
  step, how many looks read right, what the rest read as (away, the other target, not judged, no
  face), how many were held for a poor frame, the eye width and the position used, with what to
  redo; a step mostly not judged says what to fix (for example "too dark: add light in front of you").
- **Positions**: Settings → Camera lists the camera in use's positions (Forget one, or all).
  A camera without its own calibration goes by head pose until you calibrate it; switching cameras
  back and forth keeps each one's positions. Cameras, and their positions, are told apart by
  Windows device ID (symbolic link), not name: two cameras of one model each keep their own, and
  the chosen one is found again when a phone camera or capture card changes the device order. The
  chosen camera unplugged is reported as unavailable instead of opening another, no other
  camera's positions are used, and its own are kept for when it comes back. Positions saved by
  older versions (by name) go to the one connected camera with that name, or with no name to the
  only camera connected, and only if it has none of its own; otherwise they stay on file unused.
  Positions saved before the screen map (calibration version 4) keep only their head pose until
  you calibrate again.
  Each position shows its sample counts, the fitted eye gains and the check score.
- **Camera mode**: LockIn asks the camera for its largest mode 1280 to 1920 px wide at 15 fps or
  more (1080p at 30 fps on most webcams, 4K webcams, phone cameras and capture cards), else the
  smallest wider one, else the largest from 640 px. Sitting back, the face crop the mesh reads is
  smaller than its 256 px input and gets enlarged, so these extra pixels are real iris detail.
- **Looking down** (Settings → Camera → "Looking down counts as my book", on by default): a look
  below the screen region that isn't the screen or the book counts as the book or desk, whichever
  way your head turns, never as looking away. Off, only looks at least as far down as your book and
  within its sideways range plus 12° count as the desk; further to the side is away. Either way
  "away" calibration looks down there are ignored. A phone held low out of the camera's view looks
  the same as a book and can't be told apart; the phone check only catches phones in frame.
- **Leaning back**: looking away while your face is clearly smaller than at calibration (sitting back,
  about 15 % farther) is allowed "Leaning back to think for" (60 s) instead of "Looking away for" (20 s).
- **Engine**: one, judging from the screen map (the Classic engines and their Settings switch are
  gone; settings saved with them load with everything else kept, and a saved check score still
  names the engine it was judged by):
  - On the monitor is Screen: the map's point within the monitor plus a margin of
    twice the map's own spread at calibration (3 % to 30 % of the screen), never reaching a
    calibrated away look. The book is a region in gaze angles (5th to 95th percentile of the book
    looks plus up to 5°, less where away looks sit close). Outside both is Away (or the book, below
    the screen, with "Looking down counts as my book"). With your face between the sitting-up and
    leaning-back distances, the book region and the desk slide from one position's to the other's
    by how far back you sit, so a half-lean is judged against a half-lean book; at either end that
    position decides alone. Distance comes from the gap between the irises (corrected for a head
    turn) and the face box together. Each eye's turn is computed on its own with your fitted eye
    gains (2.5 without the head-turn and head-tip steps); the eye with more pixels across counts
    more, and once one is under 60 % of the other's width (head turned far) only the clearer eye
    counts. Up and down, a more open eye also counts more and a nearly shut one is left out, as a
    lowered lid over a page covers part of the iris. Eyes smaller than at calibration (sitting back)
    read noisier, so the margin grows with the ratio of the widths, up to 2.5×. A blink or a poor
    frame gives no label ("Checking…") and keeps the last one; eyes under 12 px across fall back to
    head pose, which can say Screen or Book but only calls Away for a clear turn (twice the head
    classifier's away distance): otherwise the eyes may be back on the screen, so the label holds.
  - The label changes only on agreeing evidence: leaving the screen or book for Away takes two
    judged looks in a row (the first asks for a quick second look 0.7 s later), and so does
    switching between screen and book; back from Away or Absent takes one. Looks that couldn't be
    judged in between neither confirm nor cancel a change; one not confirmed within 5 s starts
    over. The new label's timer ("looking away for") counts from the run's first look. Noisy looks
    alternating away and screen never flip the label, and an alarm only rings on a judged look:
    past the grace with only poor frames, it waits for the next clear Away look.
  - Limits: the quality thresholds come from the models' documented ranges and simulated looks,
    not yet from many webcams and rooms. A camera that keeps the face under ~38 of 255 holds the
    label nearly all the time, so the camera then can't call Away at all (the screen layer still
    works). Jitter is only measured between frames under 0.4 s apart, so the 3 s checks with the
    main window closed don't see it. Brightness is read on the face, not the whole picture.
  Live checks skip the blendshape model (~1 ms; nothing judges by it); calibration runs it so the
  saved looks keep their eye-look values. The 478-point mesh takes ~32 ms either way and can't be
  trimmed: the gaze angles come from its iris and eyelid points, computed in one pass. Each check
  uses the frame the camera just captured: the reader queues about three frames, so LockIn reads
  past the queued ones (otherwise checks would see ~100 ms old frames).
  The main window's readout (camera card, "Stats for nerds") shows the live gaze yaw and pitch,
  each eye's width in pixels, under
  Check this frame's time plus the 5th–95th percentile range of the last ~3 s, and under Why what
  decided the label (on the screen, book region, desk, below the screen, margins outside, blink,
  eyes too small), where on the screen the map put the look (and whether it was re-centred), the
  eye gain, the wider margin for small eyes, how far between sitting up and leaning back the book
  region was taken and, with several positions, which one is nearest. The gaze line drawn from
  the eyes shows only the irises' turn in the eye (no head angle); the label goes by the Gaze
  readout. `lockin --diag` prints the same, with the label and tracking quality, for the camera
  selected in Settings, with the capture size and how many camera pixels the mesh's 256 px face
  crop covers.
- **Sites**: the first visit to a blocked site warns; the second visit, or staying past the limit,
  rings the alarm. Ask-sites (YouTube, Reddit) get "for study or distraction?". App names such as
  `discord.exe` work too.
- **Phone link** (Settings → Phone, off by default): phone automations ask LockIn when a distracting
  app opens. LockIn listens on the local network (port 8787; Windows Firewall asks once) and answers
  `GET` or `POST /phone?app=NAME&key=KEY` with `block` during a focus block, `ok` otherwise
  (breaks, paused, stepped away). A `block` counts like a blocked site: the first opening of an app
  that day warns, the next rings the alarm (each app has its own strikes; the same app again within
  15 s is the same opening). `app` and `key` may also come as form fields or a JSON body, the key
  as an `X-LockIn-Key` header. `GET /status?key=KEY` returns the timer as JSON. Settings shows a QR
  code for the phone: it opens a setup page (`/?key=KEY`) with the address to paste and the steps:
  - **iPhone, Shortcuts**: Automation → App → your apps, Is Opened, Run Immediately → Get Contents
    of URL (the address) → If Contents of URL is `block`: Show Notification, Go to Home Screen.
  - **Android, MacroDroid**: trigger Application Launched → HTTP Request (GET, the address, save the
    response in a variable) → If the variable is `block`: Launch Home Screen.

  Every request needs the pairing key ("New key" replaces it). It only works on the same network,
  and when the laptop can't be reached the request fails and the app just opens. It isn't a hard
  block: the app shows for a moment, and the automation can be switched off.
- **Stepping away** (Ctrl+Alt+B): pauses timer and monitoring without alarms; come back in time or the
  alarm rings. Optional auto-resume when the camera sees you working again.
- **Penalties** (each a switch): extra focus time (doubling, capped), timer waits for you, score
  points, clean-block streak, late return from a pause.

## Shortcuts

Defaults below; rebind any of them in Settings → Shortcuts. A shortcut can be a key combo or a mouse
input: wheel up/down, middle click, or the side buttons (Mouse 4 / 5), with or without modifiers.
Key combos use `RegisterHotKey`; mouse shortcuts use a low-level mouse hook that is installed only
while one is bound, or while Settings records a shortcut (middle and side buttons are captured
there by the hook; recording stops, and every shortcut is back, as soon as the main window loses
focus, hides or leaves Shortcuts). A bound mouse input is consumed (a bare wheel-down binding stops scrolling);
anything not bound, including Mouse 4 / 5 without the bound modifiers, always reaches the window
under the cursor, and a button's release is only held back when its own press was. Only the left
button moves LockIn's windows (a middle- or side-button drag on the timer bar, an alert or the
calculator used to start a system window move too).

| Keys | Action |
|---|---|
| Ctrl+Alt+P | Start / pause |
| Ctrl+Alt+B | Step away / I'm back |
| Ctrl+Alt+C | Calculator |
| Ctrl+Alt+K | Camera on/off (screen checks keep running) |
| Ctrl+Alt+O | Main window (and show the timer bar) |
| (none) | Timer bar click-through on/off; unbound by default so it cannot be turned on by accident |

**Start with Windows** (Settings → Shortcuts → Windows, or the tray menu) adds a per-user Run entry
for the exe you started; it is rewritten on every start, so sign-in launches the build you ran last.

## Resource use

The main window is native egui now: no WebView2 helper processes, so LockIn's own process is the
whole footprint. Measured on this build (`--profile fast`, 150 % scaling, separate data folder,
camera idle, main window closed, ~5 s after start): 37 MB private, 88 MB working set. The main
window open with the live preview has not been measured on this build yet; the WebView2-era figure
for that state was 57 MB LockIn + ~151 MB WebView2 helpers (208 MB). Per check (release,
1280×720): face detector ~10 ms, mesh + blendshapes ~40 ms (the tracked checks between detections
skip the detector), object model 145–160 ms (one core).

## Build and run

Rust (GNU toolchain; MSVC works too) plus a C toolchain for `tract`'s assembly kernels (MinGW gcc).

```
cargo build --release
target\release\lockin.exe
```

The release profile's whole-program LTO is what needs the RAM: about 3.3 GB at peak and 11–13
minutes. For everyday builds and tests use the incremental `fast` profile (no LTO, same model speed):

```
cargo build --profile fast --target-dir target-fast
cargo test --profile fast --target-dir target-fast
```

After one-file changes these peak around 1.5 GB to build and well under 1 GB to rerun the tests. The
first build of the dependencies needs 4–6 GB once; `-j 2` builds fewer crates in parallel.

The main window is drawn natively with egui, like the timer bar, the alert cards and the
calculator: no WebView2 runtime, no `WebView2Loader.dll`, no browser helper processes. The four
models are compiled into the exe (`include_bytes!`), so `lockin.exe` is the only file to run; a
distributed build also carries `LICENSE`, `THIRD_PARTY_NOTICES.md` and the license files it lists.

Diagnostics (print only, nothing saved):

- `lockin --diag` opens the live camera, prints its warm-up frames' brightness, one full report (face,
  mesh, head pose, eye look, gaze label, person/phone), then each stage's time over 60 frames at the
  preview's 12 fps (min, median, p95, max, spread). The app must be closed: it holds the camera. A
  camera that can't be opened or read, or an image that can't be opened, prints why and exits with
  code 1.
- `lockin --diag img1.jpg img2.png` prints that report for each image, then the stage times on the
  last one.
- `lockin --diag-screen` prints what the screen layer sees (app, title, URL) for 15 s.

Data lives in `%APPDATA%\LockIn` (`settings.json`, `stats.json`, `tasks.json`, `memes\`), outside the
app folder, so a new build reads the same settings; settings it has never seen take their defaults.
A file it cannot read whole is first copied to `settings.json.unreadable-<time>` (`-1`, `-2`… when
that name is taken; earlier copies are never overwritten), and every value it can still read is kept,
field by field and each shortcut on its own; only the unreadable ones fall back to their defaults,
and a card names them and the copy. A file that exists but cannot be opened (locked by another
program, no permission), or cannot be copied aside, is left untouched: LockIn runs on defaults or
the readable values and does not save over it that session, and the card says so. A failed save
shows a "Couldn't save" card once per failure; settings are tried again on the next change and at
quit, stats every minute (a failure at quit cannot be shown). Settings from
before shortcuts, the fold or the themes existed load whole. A `gaze_engine` / `gaze_mode` left by
0.1.2 (the removed Classic engine) is ignored. If LockIn crashes, the panic message is appended to
`crash.log` there. `LOCKIN_DATA_DIR` points LockIn at another data folder; an instance started that
way runs beside the normal one (it has its own single-instance lock), handy for testing.

**Feedback.** No feedback address is built into LockIn: anything inside a downloadable exe can be
extracted, so a shared webhook there would be public. The feedback form (main window → Feedback)
always offers *Open as GitHub issue* (a prefilled issue in your browser; nothing is sent until you
submit it) and *Copy with details* (the message plus version and a few non-personal settings). To
post straight from the app, set an endpoint on that PC only: the `LOCKIN_FEEDBACK_WEBHOOK`
environment variable, or the first line of `%APPDATA%\LockIn\feedback-webhook.txt`, an `https://`
Discord webhook URL. It is read at send time, never logged or shown, and errors never contain it.
Anyone who can read that PC's files can read it, so give it only to people you'd trust with it, and
delete/recreate the webhook in Discord if it leaks. A private endpoint for everyone would need a
server of your own in front of the webhook; LockIn does not include one.

## Development

`powershell -ExecutionPolicy Bypass -File scripts/dev.ps1` builds and launches, then rebuilds and
relaunches on changes to `src/`, `assets/`, `models/` or `Cargo.toml` (debounced 1 s). The running copy
lives in `run/` so builds never hit a locked exe; a failed build keeps the old app running. `-Release`
builds release, `-Once` builds and launches without watching. Close any other LockIn first (single
instance). For throwaway settings set `$env:APPDATA = Join-Path $env:TEMP 'LockIn-dev'` before starting.

Data lives in the folder above; with `LOCKIN_DATA_DIR` set, the dev copy can run next to your real one.

### Demo video

1. `powershell -ExecutionPolicy Bypass -File scripts/demo.ps1` (needs FFmpeg on PATH and a release
   build in `target-fast`). It closes LockIn, covers the screen with a plain backdrop, records it while
   `lockin --demo` plays every feature on a fixed ~135 s timeline (most of it the calibration tour), then restarts LockIn. The demo runs on
   a throwaway data folder (`%TEMP%\LockIn-demo`), so your settings, tasks and stats are untouched; it
   moves the mouse itself. Sit in front of the camera and follow the calibration ball with your eyes.
   Footage lands in `demo-video/assets/footage/` (git-ignored).
2. `cd demo-video && node build.mjs` turns the footage into a HyperFrames composition: one sped-up,
   reframed clip per scene with its caption, plus the intro and end cards. Shot framing and speeds
   are the `SHOTS` table in `build.mjs`; captions come from the demo's script in `src/app/demo.rs`.
3. `npm run dev` previews it in the browser; `npm run render` writes the MP4.

## Limits

- The book pose needs the camera to still see your face while you read; if it can't, the person check
  stops "head down at the desk" from counting as absent.
- No pen detection: COCO detectors have no pen class. Phones and people are detected.
- URL reading uses UI Automation on Chromium browsers and Firefox; otherwise tab titles are used for
  known sites.

## Credits

Model sources, licenses and conversions: `models/NOTICE.md`; `scripts/fetch_models.py` rebuilds them.

- MediaPipe Face Landmarker: face detector (BlazeFace short-range), face mesh and blendshape models
  (Google, Apache-2.0), converted to ONNX.
- RTMDet-tiny (OpenMMLab, Apache-2.0), cut before NMS.
- Icons: [Phosphor](https://phosphoricons.com) (MIT), subset in `assets/fonts/`.
- Inference: [tract](https://github.com/sonos/tract). UI (timer bar, main window, alerts,
  calculator): [egui](https://github.com/emilk/egui).
