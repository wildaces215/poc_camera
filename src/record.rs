//! Recording: raw BGRA frames are piped into ffmpeg, which encodes H.264 with
//! VideoToolbox (hardware) and muxes to MP4.
//!
//! ffmpeg is driven as a subprocess rather than linked: no C toolchain dance on
//! the Rust side, hardware encode for free, and an LGPL/GPL licensing decision
//! the user can make on their own terms instead of inheriting it here.

use std::borrow::Cow;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::capture::{self, Image, SharedImage};
use crate::compose::{self, Corner};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Screen,
    Camera,
    Both,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    Compact,
    Balanced,
    High,
    Max,
}

impl Quality {
    pub const ALL: [Quality; 4] = [Quality::Balanced, Quality::High, Quality::Max, Quality::Compact];

    pub fn label(self) -> &'static str {
        match self {
            Quality::Compact => "Compact · 4 Mbit/s",
            Quality::Balanced => "Balanced · 10 Mbit/s",
            Quality::High => "High · 20 Mbit/s",
            Quality::Max => "Max · 40 Mbit/s",
        }
    }

    fn bitrate(self) -> &'static str {
        match self {
            Quality::Compact => "4M",
            Quality::Balanced => "10M",
            Quality::High => "20M",
            Quality::Max => "40M",
        }
    }
}

pub fn ffmpeg_path() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join("ffmpeg"))
        .find(|p| p.is_file())
}

/// Prefer the hardware encoder; fall back to libx264 when VideoToolbox is
/// missing from this ffmpeg build.
fn preferred_encoder() -> &'static str {
    static ENCODER: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    ENCODER.get_or_init(|| {
        let output = Command::new("ffmpeg")
            .args(["-hide_banner", "-encoders"])
            .output();
        match output {
            Ok(out) => {
                let text = String::from_utf8_lossy(&out.stdout);
                if text.contains("h264_videotoolbox") {
                    "h264_videotoolbox"
                } else {
                    "libx264"
                }
            }
            Err(_) => "libx264",
        }
    })
}

pub struct Recorder {
    child: Child,
    stdin: Option<ChildStdin>,
    pub path: PathBuf,
    pub width: usize,
    pub height: usize,
    pub bytes: u64,
}

impl Recorder {
    pub fn start(path: &Path, width: usize, height: usize, fps: u32, quality: Quality) -> Result<Self> {
        if ffmpeg_path().is_none() {
            bail!("ffmpeg not found on PATH — install it with `brew install ffmpeg`");
        }
        let encoder = preferred_encoder();
        let size = format!("{width}x{height}");
        let rate = fps.max(1).to_string();
        let vf = "scale=trunc(iw/2)*2:trunc(ih/2)*2";

        let mut cmd = Command::new("ffmpeg");
        cmd.args(["-hide_banner", "-loglevel", "error", "-y"])
            .args(["-f", "rawvideo", "-pix_fmt", "bgra"])
            .args(["-s", &size, "-framerate", &rate, "-i", "pipe:0"])
            .args(["-vf", vf])
            .args(["-c:v", encoder, "-b:v", quality.bitrate()])
            .args(["-pix_fmt", "yuv420p"]);

        if encoder == "h264_videotoolbox" {
            // Software fallback if the hardware session cannot be created.
            cmd.args(["-allow_sw", "1"]);
        } else {
            cmd.args(["-preset", "veryfast"]);
        }

        let child = cmd
            .args(["-movflags", "+faststart"])
            .arg(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("failed to launch ffmpeg for {}", path.display()))?;

        let mut child = child;
        let stdin = child.stdin.take();

        Ok(Self {
            child,
            stdin,
            path: path.to_path_buf(),
            width,
            height,
            bytes: 0,
        })
    }

    pub fn write(&mut self, frame: &[u8]) -> Result<()> {
        let expected = self.width * self.height * 4;
        if frame.len() != expected {
            bail!(
                "frame is {} bytes but the encoder expects {expected}",
                frame.len()
            );
        }
        let Some(stdin) = self.stdin.as_mut() else {
            bail!("encoder stdin already closed");
        };
        stdin.write_all(frame)?;
        self.bytes += frame.len() as u64;
        Ok(())
    }

    /// Close the pipe and wait for ffmpeg to finish the `faststart` remux.
    pub fn finish(mut self) -> Result<PathBuf> {
        self.stdin.take();
        let output = self.child.wait_with_output()?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            bail!("ffmpeg exited with {}: {}", output.status, err.trim());
        }
        Ok(self.path)
    }
}

// ---------------------------------------------------------------------------
// Recording session (thread + shared stats)
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct SessionConfig {
    pub source: Source,
    pub corner: Corner,
    pub pip_frac: f32,
    pub fps: u32,
    pub quality: Quality,
    pub dir: PathBuf,
}

#[derive(Clone, Default, Debug)]
pub struct Stats {
    pub width: usize,
    pub height: usize,
    pub frames: u64,
    pub skipped: u64,
    pub path: Option<PathBuf>,
    pub error: Option<String>,
    pub done: bool,
}

pub struct Session {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    stats: Arc<Mutex<Stats>>,
    pub started: Instant,
}

impl Session {
    pub fn start(cfg: SessionConfig, screen: SharedImage, cam: SharedImage) -> Result<Self> {
        std::fs::create_dir_all(&cfg.dir)
            .with_context(|| format!("cannot create {}", cfg.dir.display()))?;
        if ffmpeg_path().is_none() {
            bail!("ffmpeg not found on PATH — install it with `brew install ffmpeg`");
        }

        let stop = Arc::new(AtomicBool::new(false));
        let stats = Arc::new(Mutex::new(Stats::default()));

        let (stop_t, stats_t, cfg_t) = (stop.clone(), stats.clone(), cfg.clone());
        let join = thread::Builder::new()
            .name("recorder".into())
            .spawn(move || record_loop(cfg_t, screen, cam, stop_t, stats_t))?;

        Ok(Self {
            stop,
            join: Some(join),
            stats,
            started: Instant::now(),
        })
    }

    pub fn stats(&self) -> Stats {
        self.stats.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    pub fn is_done(&self) -> bool {
        self.stats().done
    }

    pub fn request_stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    pub fn join(mut self) -> Stats {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
        self.stats()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

fn record_loop(
    cfg: SessionConfig,
    screen: SharedImage,
    cam: SharedImage,
    stop: Arc<AtomicBool>,
    stats: Arc<Mutex<Stats>>,
) {
    let interval = Duration::from_secs_f64(1.0 / cfg.fps.max(1) as f64);
    let mut recorder: Option<Recorder> = None;
    let mut composite_buf: Vec<u8> = Vec::new();
    let mut next_tick = Instant::now();

    while !stop.load(Ordering::Relaxed) {
        let screen_frame = capture::get(&screen);
        let cam_frame = capture::get(&cam);

        if recorder.is_none() {
            let dims = match cfg.source {
                Source::Screen | Source::Both => {
                    screen_frame.as_ref().map(|f| (f.width, f.height))
                }
                Source::Camera => cam_frame.as_ref().map(|f| (f.width, f.height)),
            };
            if let Some((w, h)) = dims.filter(|(w, h)| *w > 1 && *h > 1) {
                let path = output_path(&cfg, w, h);
                match Recorder::start(&path, w, h, cfg.fps, cfg.quality) {
                    Ok(r) => {
                        if let Ok(mut s) = stats.lock() {
                            s.width = w;
                            s.height = h;
                        }
                        recorder = Some(r);
                    }
                    Err(e) => {
                        if let Ok(mut s) = stats.lock() {
                            s.error = Some(format!("{e:#}"));
                            s.done = true;
                        }
                        return;
                    }
                }
            } else {
                // Nothing captured yet; wait for the first frame.
                thread::sleep(Duration::from_millis(20));
                next_tick = Instant::now();
                continue;
            }
        }

        let Some(rec) = recorder.as_mut() else {
            continue;
        };

        let result: Result<()> = (|| {
            let payload: Cow<'_, [u8]> = match cfg.source {
                Source::Screen => match screen_frame.as_ref() {
                    Some(img) if img.width == rec.width && img.height == rec.height => {
                        Cow::Borrowed(img.bgra.as_slice())
                    }
                    Some(img) => Cow::Owned(img.resized(rec.width, rec.height).bgra),
                    None => return Ok(()),
                },
                Source::Camera => match cam_frame.as_ref() {
                    Some(img) if img.width == rec.width && img.height == rec.height => {
                        Cow::Borrowed(img.bgra.as_slice())
                    }
                    Some(img) => Cow::Owned(img.resized(rec.width, rec.height).bgra),
                    None => return Ok(()),
                },
                Source::Both => {
                    let Some(img) = screen_frame.as_ref() else {
                        return Ok(());
                    };
                    let mut base: Cow<'_, Image> = Cow::Borrowed(img.as_ref());
                    if img.width != rec.width || img.height != rec.height {
                        base = Cow::Owned(img.resized(rec.width, rec.height));
                    }
                    match cam_frame.as_ref() {
                        Some(cam) => {
                            compose::composite(&base, cam, cfg.pip_frac, cfg.corner, &mut composite_buf);
                            Cow::Borrowed(composite_buf.as_slice())
                        }
                        // No webcam frame yet: still record the screen so the
                        // session is not lost.
                        None => Cow::Owned(base.bgra.clone()),
                    }
                }
            };
            rec.write(&payload)
        })();

        match result {
            Ok(()) => {
                if let Ok(mut s) = stats.lock() {
                    s.frames += 1;
                }
            }
            Err(e) => {
                if let Ok(mut s) = stats.lock() {
                    s.error = Some(format!("{e:#}"));
                    s.done = true;
                }
                return;
            }
        }

        next_tick += interval;
        match next_tick.checked_duration_since(Instant::now()) {
            Some(wait) => thread::sleep(wait),
            None => {
                if let Ok(mut s) = stats.lock() {
                    s.skipped += 1;
                }
                next_tick = Instant::now();
            }
        }
    }

    if let Some(rec) = recorder.take() {
        match rec.finish() {
            Ok(path) => {
                if let Ok(mut s) = stats.lock() {
                    s.path = Some(path);
                }
            }
            Err(e) => {
                if let Ok(mut s) = stats.lock() {
                    s.error = Some(format!("{e:#}"));
                }
            }
        }
    }
    if let Ok(mut s) = stats.lock() {
        s.done = true;
    }
}

fn output_path(cfg: &SessionConfig, w: usize, h: usize) -> PathBuf {
    let stamp = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S");
    let suffix = match cfg.source {
        Source::Screen => "screen".to_string(),
        Source::Camera => "camera".to_string(),
        Source::Both => format!("{}x{}_pip", w, h),
    };
    cfg.dir.join(format!("PocCam_{stamp}_{suffix}.mp4"))
}

/// `open <path>` in Finder — macOS only, harmless no-op elsewhere.
pub fn reveal(path: &Path) {
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open").arg(path).spawn();
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
    }
}

/// Ask macOS to grant screen recording. Returns the pre-flight result; the
/// useful answer usually requires a relaunch, which macOS enforces itself.
pub fn request_screen_permission() -> bool {
    if scap::has_permission() {
        return true;
    }
    let granted = scap::request_permission();
    if !granted {
        let _ = Command::new("open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
            .spawn();
    }
    granted
}

pub fn open_privacy_pane(section: &str) {
    let url = format!("x-apple.systempreferences:com.apple.preference.security?Privacy_{section}");
    if let Err(e) = Command::new("open").arg(&url).spawn() {
        eprintln!("cannot open System Settings: {e}");
    }
}
