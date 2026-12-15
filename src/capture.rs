//! Frame plumbing: one worker thread per source, publishing the *latest* frame.
//!
//! Design note: there is deliberately no queue. Each worker overwrites a single
//! shared slot, so a slow encoder or a slow UI can never build up a backlog of
//! multi-megabyte frames (a 1080p BGRA frame is 7.9 MiB; an 8-deep queue would
//! be 63 MiB before any encoding happens).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use anyhow::{Result, anyhow};

/// A 4-bytes-per-pixel BGRA image. ScreenCaptureKit hands us BGRA natively and
/// ffmpeg accepts `-pix_fmt bgra`, so BGRA is the pipeline currency; only the
/// UI preview swizzles to RGBA.
#[derive(Clone)]
pub struct Image {
    pub width: usize,
    pub height: usize,
    pub bgra: Vec<u8>,
}

impl Image {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            bgra: vec![0; width * height * 4],
        }
    }

    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// RGBA bytes for egui texture upload.
    pub fn to_rgba(&self) -> Vec<u8> {
        let mut out = vec![0u8; self.bgra.len()];
        for (src, dst) in self.bgra.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = 255;
        }
        out
    }

    /// Nearest-neighbour resize. Cheap and good enough for the PiP overlay; the
    /// encoder does the real scaling work in ffmpeg.
    pub fn resized(&self, width: usize, height: usize) -> Image {
        if width == self.width && height == self.height {
            return self.clone();
        }
        let mut out = Image::new(width, height);
        if self.is_empty() || width == 0 || height == 0 {
            return out;
        }
        for y in 0..height {
            let sy = (y * self.height / height).min(self.height - 1);
            for x in 0..width {
                let sx = (x * self.width / width).min(self.width - 1);
                let si = (sy * self.width + sx) * 4;
                let di = (y * width + x) * 4;
                out.bgra[di..di + 4].copy_from_slice(&self.bgra[si..si + 4]);
            }
        }
        out
    }
}

pub type SharedImage = Arc<Mutex<Option<Arc<Image>>>>;

pub fn shared_slot() -> SharedImage {
    Arc::new(Mutex::new(None))
}

pub fn put(slot: &SharedImage, img: Image) {
    if let Ok(mut guard) = slot.lock() {
        *guard = Some(Arc::new(img));
    }
}

pub fn get(slot: &SharedImage) -> Option<Arc<Image>> {
    slot.lock().ok().and_then(|g| g.clone())
}

/// Human-readable state of a capture worker, shown as a status pill in the UI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Stopped,
    Starting,
    Live { width: usize, height: usize },
    NoPermission,
    Failed(String),
}

impl State {
    pub fn is_live(&self) -> bool {
        matches!(self, State::Live { .. })
    }
}

pub struct Worker {
    pub stop: Arc<AtomicBool>,
    pub join: Option<JoinHandle<()>>,
    pub state: Arc<Mutex<State>>,
    pub frames: Arc<AtomicU64>,
}

impl Worker {
    pub fn state(&self) -> State {
        self.state.lock().map(|s| s.clone()).unwrap_or(State::Stopped)
    }

    pub fn frame_count(&self) -> u64 {
        self.frames.load(Ordering::Relaxed)
    }

    fn set_state(shared: &Arc<Mutex<State>>, s: State) {
        if let Ok(mut g) = shared.lock() {
            *g = s;
        }
    }

    /// Signal the thread and wait for it to wind down. Workers block on a frame
    /// read, so this returns within roughly one frame interval.
    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ---------------------------------------------------------------------------
// Screen
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct ScreenConfig {
    pub target: scap::Target,
    pub fps: u32,
    pub resolution: scap::capturer::Resolution,
    pub show_cursor: bool,
}

pub fn spawn_screen(cfg: ScreenConfig, slot: SharedImage) -> Worker {
    let stop = Arc::new(AtomicBool::new(false));
    let state = Arc::new(Mutex::new(State::Starting));
    let frames = Arc::new(AtomicU64::new(0));

    let (stop_t, state_t, frames_t) = (stop.clone(), state.clone(), frames.clone());
    let join = thread::Builder::new()
        .name("screen-capture".into())
        .spawn(move || {
            if !scap::is_supported() {
                Worker::set_state(&state_t, State::Failed("unsupported OS".into()));
                return;
            }
            if !scap::has_permission() {
                Worker::set_state(&state_t, State::NoPermission);
                return;
            }

            let options = scap::capturer::Options {
                fps: cfg.fps.max(1),
                show_cursor: cfg.show_cursor,
                show_highlight: false,
                target: Some(cfg.target.clone()),
                crop_area: None,
                output_type: scap::frame::FrameType::BGRAFrame,
                output_resolution: cfg.resolution,
                excluded_targets: None,
            };

            let mut capturer = match scap::capturer::Capturer::build(options) {
                Ok(c) => c,
                Err(e) => {
                    Worker::set_state(&state_t, State::Failed(format!("{e}")));
                    return;
                }
            };

            capturer.start_capture();

            while !stop_t.load(Ordering::Relaxed) {
                match capturer.get_next_frame() {
                    Ok(scap::frame::Frame::BGRA(f)) => {
                        let (w, h) = (f.width.max(0) as usize, f.height.max(0) as usize);
                        if w == 0 || h == 0 || f.data.len() < w * h * 4 {
                            continue;
                        }
                        put(
                            &slot,
                            Image {
                                width: w,
                                height: h,
                                bgra: f.data,
                            },
                        );
                        frames_t.fetch_add(1, Ordering::Relaxed);
                        Worker::set_state(&state_t, State::Live { width: w, height: h });
                    }
                    // Any other pixel format would mean the options above were
                    // ignored; skip rather than mis-interpret the bytes.
                    Ok(_) => {}
                    Err(_) => break,
                }
            }

            capturer.stop_capture();
        })
        .expect("spawn screen worker");

    Worker {
        stop,
        join: Some(join),
        state,
        frames,
    }
}

// ---------------------------------------------------------------------------
// Camera
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct CameraConfig {
    /// Index into `nokhwa`'s camera list.
    pub index: u32,
    /// Preferred capture format; the driver picks the closest supported one.
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

pub fn spawn_camera(cfg: CameraConfig, slot: SharedImage) -> Worker {
    let stop = Arc::new(AtomicBool::new(false));
    let state = Arc::new(Mutex::new(State::Starting));
    let frames = Arc::new(AtomicU64::new(0));

    let (stop_t, state_t, frames_t) = (stop.clone(), state.clone(), frames.clone());
    let join = thread::Builder::new()
        .name("camera-capture".into())
        .spawn(move || {
            use nokhwa::pixel_format::RgbFormat;
            use nokhwa::utils::{
                CameraFormat, CameraIndex, FrameFormat, RequestedFormat, RequestedFormatType,
                Resolution,
            };

            if !nokhwa::nokhwa_check() {
                Worker::set_state(&state_t, State::NoPermission);
                return;
            }

            let index = CameraIndex::Index(cfg.index);
            let wanted = CameraFormat::new(
                Resolution::new(cfg.width, cfg.height),
                FrameFormat::MJPEG,
                cfg.fps,
            );
            let requested =
                RequestedFormat::new::<RgbFormat>(RequestedFormatType::Closest(wanted));

            let mut camera = match nokhwa::Camera::new(index, requested) {
                Ok(c) => c,
                Err(first_err) => {
                    // Fall back to whatever the device offers.
                    let fallback = RequestedFormat::new::<RgbFormat>(
                        RequestedFormatType::AbsoluteHighestFrameRate,
                    );
                    match nokhwa::Camera::new(CameraIndex::Index(cfg.index), fallback) {
                        Ok(c) => c,
                        Err(e) => {
                            Worker::set_state(
                                &state_t,
                                State::Failed(format!("{first_err} / {e}")),
                            );
                            return;
                        }
                    }
                }
            };

            if let Err(e) = camera.open_stream() {
                Worker::set_state(&state_t, State::Failed(format!("{e}")));
                return;
            }

            while !stop_t.load(Ordering::Relaxed) {
                let buffer = match camera.frame() {
                    Ok(b) => b,
                    Err(e) => {
                        Worker::set_state(&state_t, State::Failed(format!("{e}")));
                        break;
                    }
                };
                let decoded = match buffer.decode_image::<RgbFormat>() {
                    Ok(d) => d,
                    Err(e) => {
                        Worker::set_state(&state_t, State::Failed(format!("{e}")));
                        break;
                    }
                };

                let (w, h) = (decoded.width() as usize, decoded.height() as usize);
                let rgb = decoded.as_raw();
                let mut bgra = vec![0u8; w * h * 4];
                for (src, dst) in rgb.chunks_exact(3).zip(bgra.chunks_exact_mut(4)) {
                    dst[0] = src[2];
                    dst[1] = src[1];
                    dst[2] = src[0];
                    dst[3] = 255;
                }

                put(
                    &slot,
                    Image {
                        width: w,
                        height: h,
                        bgra,
                    },
                );
                frames_t.fetch_add(1, Ordering::Relaxed);
                Worker::set_state(&state_t, State::Live { width: w, height: h });
            }

            let _ = camera.stop_stream();
        })
        .expect("spawn camera worker");

    Worker {
        stop,
        join: Some(join),
        state,
        frames,
    }
}

// ---------------------------------------------------------------------------
// Enumeration helpers
// ---------------------------------------------------------------------------

pub fn displays() -> Vec<scap::Target> {
    if !scap::has_permission() {
        return Vec::new();
    }
    scap::get_all_targets()
        .into_iter()
        .filter(|t| matches!(t, scap::Target::Display(_)))
        .collect()
}

pub fn display_title(target: &scap::Target) -> String {
    match target {
        scap::Target::Display(d) => {
            if d.title.is_empty() {
                format!("Display {}", d.id)
            } else {
                d.title.clone()
            }
        }
        scap::Target::Window(w) => w.title.clone(),
    }
}

pub fn cameras() -> Result<Vec<nokhwa::utils::CameraInfo>> {
    let backend = nokhwa::native_api_backend().ok_or_else(|| anyhow!("no native camera backend"))?;
    nokhwa::query(backend).map_err(|e| anyhow!(e))
}

/// Ask macOS for camera access. Async: the answer lands in the returned flag.
pub fn request_camera_permission() -> Arc<AtomicBool> {
    let granted = Arc::new(AtomicBool::new(nokhwa::nokhwa_check()));
    let flag = granted.clone();
    nokhwa::nokhwa_initialize(move |ok| {
        flag.store(ok, Ordering::Relaxed);
    });
    granted
}
