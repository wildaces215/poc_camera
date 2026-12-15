# PocCam

A macOS screen + camera capture proof of concept in Rust, with a picture-in-picture
webcam overlay and hardware-accelerated H.264 recording straight to `~/Documents`.

![status](https://img.shields.io/badge/platform-macOS%2013%2B-blue) ![rust](https://img.shields.io/badge/rust-1.85%2B-orange)

## Why these pieces

| Layer | Choice | Reason |
|---|---|---|
| UI | `egui` / `eframe` 0.38 | Immediate mode, GPU-drawn, one binary, no webview — an idle window costs ~60 MB, not ~140 MB like Electron/Tauri |
| Screen | `scap` 0.0.8 → ScreenCaptureKit | The modern macOS API (`CGDisplayStream` is deprecated); GPU-scaled frames straight to the requested resolution |
| Camera | `nokhwa` 0.10 → AVFoundation | Native backend, MJPEG decode to RGB without dragging in OpenCV |
| Encoder | `ffmpeg` subprocess → `h264_videotoolbox` | Hardware encode for free, and no GPL/x264 licensing inherited by this binary. Falls back to `libx264` automatically |

## Requirements

- macOS 13 or newer (ScreenCaptureKit + the modern permission flow)
- Rust 1.85+ — developed against **1.100.1**
- `ffmpeg` on `PATH`: `brew install ffmpeg`

## Build and run

```sh
./bundle.sh              # release build → target/PocCam.app
./bundle.sh release run  # build and launch
./bundle.sh debug        # debug build
```

The binary **must** run from the `.app` bundle. macOS reads
`NSCameraUsageDescription` from `Info.plist` and kills any process that touches
the camera without it — `cargo run` will get you a crash, not a permission prompt.

`bundle.sh` ad-hoc signs the bundle (`codesign --force --sign -`) so it has a
stable identity for TCC.

## Permissions (one-time, manual)

| Permission | Where | Notes |
|---|---|---|
| Camera | System Settings → Privacy & Security → **Camera** | Prompted automatically on first launch |
| Screen Recording | System Settings → Privacy & Security → **Screen Recording** | macOS requires you to **quit and relaunch** the app after enabling |

Toggling the app in the Screen Recording pane does not take effect in a running
process — the pre-flight check is evaluated per process launch. The app says so
in its own UI and links straight to the right Settings pane.

> **Rebuilding invalidates the grants.** Ad-hoc signatures change on every build,
> and macOS keys Screen Recording to the code signature. If the app suddenly asks
> for permission again after a rebuild, re-enable it in Settings and relaunch.

## Using it

- **Capture** — Screen / Camera / Both. "Both" burns the webcam in as a rounded
  picture-in-picture tile.
- **Frame rate** — 30 or 60 fps. **Resolution** — 720p / 1080p / 1440p / native.
- **Webcam overlay** — corner and size (12–45 % of frame width). The preview draws
  the overlay with the GPU; the recorder composites the same geometry on the CPU,
  so what you see is what gets written.
- **Output** — any folder, defaults to `~/Documents`. Files are named
  `PocCam_YYYY-MM-DD_HH-MM-SS_<mode>.mp4`.
- **Shortcuts** — `⌘R` or `Space` starts/stops recording.

Recording is paced to a fixed cadence: the recorder writes one frame per tick and
repeats the last frame if nothing new arrived, so a slow display never produces a
video with a drifting duration.

## Output

```
~/Documents/PocCam_2026-12-15_14-10-52_camera.mp4   # H.264 High, 1280x720, 30 fps, yuv420p
```

Verified with `ffprobe`: `codec_name=h264`, `profile=High`, `pix_fmt=yuv420p`,
`r_frame_rate=30/1`.

## Architecture

```
src/
├── main.rs        eframe boot, font/theme install, camera permission request
├── app.rs         state + UI (panels, sidebar, preview, recording session)
├── capture.rs     one worker thread per source; screen (scap) and camera (nokhwa)
├── compose.rs     rounded-corner PiP compositing in BGRA + unit tests
├── record.rs      ffmpeg subprocess, frame pacing, session stats, TCC helpers
├── theme.rs       colours, SF Pro system font, widget styling
└── widgets.rs     pills, cards, segmented controls, record button
```

Frame flow:

```
ScreenCaptureKit ──BGRA──┐
                         ├─► latest-frame slot ─► preview texture (GPU)
AVFoundation ──RGB─►BGRA─┘                     └─► recorder thread ─► ffmpeg ─► H.264
```

**Memory discipline:** there are no queues. Each worker overwrites a single shared
slot, so a slow encoder or a busy UI can never grow a backlog. One 1080p BGRA frame
is 7.9 MiB — an unbounded channel with an 8-frame backlog would be 63 MiB per
source before any encoding happens. Preview uploads are also throttled to ~15 fps,
separately from capture.

## Headless hooks (for testing)

| Variable | Effect |
|---|---|
| `POCCAM_SNAPSHOT=/path.png` | Save a PNG of the window, then exit |
| `POCCAM_SNAPSHOT_AFTER=secs` | Delay before that snapshot (default 4) |
| `POCCAM_AUTORECORD=secs` | Record for N seconds, write result, exit |
| `POCCAM_AUTORECORD_REPORT=/path` | Where that result line lands |
| `POCCAM_SOURCE=screen\|camera\|both` | Initial capture mode |
| `POCCAM_REQUEST_SCREEN=1` | Register the app in the Screen Recording pane at launch |

```sh
open -n target/PocCam.app \
  --env POCCAM_SOURCE=camera \
  --env POCCAM_AUTORECORD=5 \
  --env POCCAM_AUTORECORD_REPORT=/tmp/poccam_test.txt
```

```sh
cargo test   # compositing geometry and blit correctness
```

## Known limitations

- **No audio.** Video only.
- **One display at a time** — the primary display by default, selectable from the
  Devices panel.
- **Screen capture shows the PocCam window itself** (recursive mirror), because the
  app does not exclude its own window from the ScreenCaptureKit filter.
- **Ad-hoc signing** means rebuilt binaries need re-approval for Screen Recording.
  Sign with a Developer ID for a grant that survives rebuilds.
- PiP is nearest-neighbour scaled; fine for a 25 %-width tile, not for full-screen.
