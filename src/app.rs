//! Application state and UI.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{
    Align, Color32, CornerRadius, FontId, Frame, Layout, Margin, Rect, RichText, Sense,
    Stroke, StrokeKind, Ui, pos2, vec2,
};

use crate::capture::{self, Image, SharedImage, State, Worker};
use crate::compose::Corner;
use crate::record::{self, Quality, Session, SessionConfig, Source};
use crate::theme;
use crate::widgets;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResChoice {
    P720,
    P1080,
    P1440,
    Native,
}

impl ResChoice {
    const ALL: [ResChoice; 4] = [
        ResChoice::P1080,
        ResChoice::P720,
        ResChoice::P1440,
        ResChoice::Native,
    ];

    fn label(self) -> &'static str {
        match self {
            ResChoice::P720 => "1280 · 720p",
            ResChoice::P1080 => "1920 · 1080p",
            ResChoice::P1440 => "2560 · 1440p",
            ResChoice::Native => "Native display",
        }
    }

    fn scap(self) -> scap::capturer::Resolution {
        match self {
            ResChoice::P720 => scap::capturer::Resolution::_720p,
            ResChoice::P1080 => scap::capturer::Resolution::_1080p,
            ResChoice::P1440 => scap::capturer::Resolution::_1440p,
            ResChoice::Native => scap::capturer::Resolution::Captured,
        }
    }
}

/// Rolling frames-per-second estimate from a monotonically increasing counter.
struct Meter {
    last_count: u64,
    last_at: Instant,
    fps: f32,
}

impl Meter {
    fn new() -> Self {
        Self {
            last_count: 0,
            last_at: Instant::now(),
            fps: 0.0,
        }
    }

    fn tick(&mut self, count: u64) {
        let dt = self.last_at.elapsed().as_secs_f32();
        if dt >= 0.5 {
            let delta = count.saturating_sub(self.last_count) as f32;
            self.fps = delta / dt;
            self.last_count = count;
            self.last_at = Instant::now();
        }
    }
}

struct Finished {
    path: Option<PathBuf>,
    error: Option<String>,
    seconds: f64,
    frames: u64,
}

struct Snapshot {
    path: PathBuf,
    after: Duration,
    requested: bool,
}

/// Headless self-test: record for N seconds, write the outcome to a file, quit.
struct AutoRecord {
    warmup: Duration,
    seconds: f64,
    started: bool,
    report: PathBuf,
}

pub struct PocCam {
    displays: Vec<(String, scap::Target)>,
    display_sel: usize,
    screen_perm: bool,

    cameras: Vec<String>,
    cam_sel: usize,
    camera_allowed: Arc<AtomicBool>,

    res: ResChoice,
    fps: u32,
    source: Source,
    corner: Corner,
    pip_frac: f32,
    quality: Quality,
    show_cursor: bool,
    out_dir: PathBuf,
    out_dir_edit: String,

    screen_slot: SharedImage,
    cam_slot: SharedImage,
    screen_worker: Option<Worker>,
    cam_worker: Option<Worker>,

    screen_tex: Option<egui::TextureHandle>,
    cam_tex: Option<egui::TextureHandle>,
    screen_tex_ver: u64,
    cam_tex_ver: u64,
    last_tex_upload: Instant,

    screen_meter: Meter,
    cam_meter: Meter,

    session: Option<Session>,
    stopping: bool,
    finished: Option<Finished>,
    toast: Option<(String, Instant)>,
    started: Instant,
    snapshot: Option<Snapshot>,
    autorecord: Option<AutoRecord>,
    cam_autostart: bool,

    ffmpeg_ok: bool,
}

impl PocCam {
    pub fn new(_cc: &eframe::CreationContext<'_>, camera_allowed: Arc<AtomicBool>) -> Self {
        let screen_perm = scap::has_permission();
        let displays = if screen_perm {
            capture::displays()
                .into_iter()
                .map(|t| (capture::display_title(&t), t))
                .collect()
        } else {
            Vec::new()
        };

        let cameras: Vec<String> = match capture::cameras() {
            Ok(list) => list
                .iter()
                .map(|info| {
                    let human = info.human_name();
                    if human.trim().is_empty() {
                        info.misc().to_string()
                    } else {
                        human
                    }
                })
                .collect(),
            Err(_) => Vec::new(),
        };

        let out_dir = default_output_dir();

        let mut app = Self {
            displays,
            display_sel: 0,
            screen_perm,
            cameras,
            cam_sel: 0,
            camera_allowed,
            res: ResChoice::P1080,
            fps: 30,
            source: env_source(),
            corner: Corner::BottomRight,
            pip_frac: 0.24,
            quality: Quality::Balanced,
            show_cursor: true,
            out_dir_edit: out_dir.display().to_string(),
            out_dir,
            screen_slot: capture::shared_slot(),
            cam_slot: capture::shared_slot(),
            screen_worker: None,
            cam_worker: None,
            screen_tex: None,
            cam_tex: None,
            screen_tex_ver: 0,
            cam_tex_ver: 0,
            last_tex_upload: Instant::now() - Duration::from_secs(1),
            screen_meter: Meter::new(),
            cam_meter: Meter::new(),
            session: None,
            stopping: false,
            finished: None,
            toast: None,
            started: Instant::now(),
            snapshot: snapshot_config(),
            autorecord: autorecord_config(),
            cam_autostart: true,
            ffmpeg_ok: record::ffmpeg_path().is_some(),
        };

        // Start capturing immediately so the window is never empty.
        if app.screen_perm && !app.displays.is_empty() {
            app.start_screen();
        }
        if app.camera_allowed.load(Ordering::Relaxed) && !app.cameras.is_empty() {
            app.start_camera();
        }
        app
    }

    // -- worker control ---------------------------------------------------

    fn start_screen(&mut self) {
        self.stop_screen();
        let Some((_, target)) = self.displays.get(self.display_sel) else {
            self.say("No display available — grant screen recording first.");
            return;
        };
        let cfg = capture::ScreenConfig {
            target: target.clone(),
            fps: self.fps,
            resolution: self.res.scap(),
            show_cursor: self.show_cursor,
        };
        self.screen_worker = Some(capture::spawn_screen(cfg, self.screen_slot.clone()));
    }

    fn stop_screen(&mut self) {
        if let Some(mut w) = self.screen_worker.take() {
            w.shutdown();
        }
        if let Ok(mut g) = self.screen_slot.lock() {
            *g = None;
        }
        self.screen_tex = None;
    }

    fn start_camera(&mut self) {
        self.stop_camera();
        if self.cameras.is_empty() {
            self.say("No camera found.");
            return;
        }
        let cfg = capture::CameraConfig {
            index: self.cam_sel as u32,
            width: 1280,
            height: 720,
            fps: 30,
        };
        self.cam_worker = Some(capture::spawn_camera(cfg, self.cam_slot.clone()));
    }

    fn stop_camera(&mut self) {
        if let Some(mut w) = self.cam_worker.take() {
            w.shutdown();
        }
        if let Ok(mut g) = self.cam_slot.lock() {
            *g = None;
        }
        self.cam_tex = None;
    }

    /// The camera permission prompt is asynchronous, so at construction time it
    /// is still unanswered. Start the worker as soon as macOS says yes.
    fn maybe_autostart_camera(&mut self) {
        if !self.cam_autostart || self.cam_worker.is_some() || self.cameras.is_empty() {
            return;
        }
        if self.camera_allowed.load(Ordering::Relaxed) {
            self.cam_autostart = false;
            self.start_camera();
        }
    }

    fn say(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    fn screen_state(&self) -> State {
        match &self.screen_worker {
            Some(w) => w.state(),
            None => State::Stopped,
        }
    }

    fn cam_state(&self) -> State {
        match &self.cam_worker {
            Some(w) => w.state(),
            None => State::Stopped,
        }
    }

    // -- textures ---------------------------------------------------------

    fn refresh_textures(&mut self, ctx: &egui::Context) {
        if self.last_tex_upload.elapsed() < Duration::from_millis(60) {
            return;
        }
        let mut uploaded = false;

        if let Some(worker) = &self.screen_worker {
            let count = worker.frame_count();
            if count != self.screen_tex_ver {
                if let Some(img) = capture::get(&self.screen_slot) {
                    self.screen_tex = Some(upload(ctx, "screen", &img, self.screen_tex.take()));
                    self.screen_tex_ver = count;
                    uploaded = true;
                }
            }
            self.screen_meter.tick(count);
        }

        if let Some(worker) = &self.cam_worker {
            let count = worker.frame_count();
            if count != self.cam_tex_ver {
                if let Some(img) = capture::get(&self.cam_slot) {
                    self.cam_tex = Some(upload(ctx, "camera", &img, self.cam_tex.take()));
                    self.cam_tex_ver = count;
                    uploaded = true;
                }
            }
            self.cam_meter.tick(count);
        }

        if uploaded {
            self.last_tex_upload = Instant::now();
        }
    }

    // -- recording --------------------------------------------------------

    fn can_record(&self) -> bool {
        if !self.ffmpeg_ok {
            return false;
        }
        match self.source {
            Source::Screen => self.screen_state().is_live(),
            Source::Camera => self.cam_state().is_live(),
            Source::Both => self.screen_state().is_live(),
        }
    }

    fn toggle_recording(&mut self) {
        if let Some(session) = &mut self.session {
            if !self.stopping {
                session.request_stop();
                self.stopping = true;
            }
            return;
        }
        if !self.can_record() {
            self.say("Nothing to record yet — start the screen or camera source first.");
            return;
        }

        let cfg = SessionConfig {
            source: self.source,
            corner: self.corner,
            pip_frac: self.pip_frac,
            fps: self.fps,
            quality: self.quality,
            dir: self.out_dir.clone(),
        };
        match Session::start(cfg, self.screen_slot.clone(), self.cam_slot.clone()) {
            Ok(session) => {
                self.finished = None;
                self.stopping = false;
                self.session = Some(session);
            }
            Err(e) => self.say(format!("{e:#}")),
        }
    }

    fn poll_session(&mut self) {
        let Some(session) = &self.session else {
            return;
        };
        if !session.is_done() {
            return;
        }
        let seconds = session.elapsed().as_secs_f64();
        let stats = self.session.take().map(|s| s.join()).unwrap_or_default();
        self.stopping = false;
        self.finished = Some(Finished {
            path: stats.path,
            error: stats.error,
            seconds,
            frames: stats.frames,
        });
    }

    fn apply_output_dir(&mut self) {
        let trimmed = self.out_dir_edit.trim();
        if trimmed.is_empty() {
            return;
        }
        let path = PathBuf::from(trimmed);
        self.out_dir = path;
    }

    // -- UI ---------------------------------------------------------------

    fn header(&mut self, ui: &mut Ui) {
        egui::Panel::top("header")
            .frame(
                Frame::NONE
                    .fill(theme::PANEL)
                    .inner_margin(Margin::symmetric(18, 12))
                    .stroke(Stroke::new(1.0, theme::BORDER)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (mark, _) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::hover());
                    let p = ui.painter();
                    p.rect_filled(mark, CornerRadius::same(8), theme::ACCENT.gamma_multiply(0.18));
                    p.circle_filled(mark.center(), 5.5, theme::ACCENT);

                    ui.add_space(2.0);
                    ui.label(RichText::new("PocCam").size(16.0).strong());
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("screen + camera capture")
                            .size(11.5)
                            .color(theme::MUTED),
                    );

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let cam = self.cam_state();
                        let cam_dot = match &cam {
                            State::Live { .. } => theme::GREEN,
                            State::Failed(_) | State::NoPermission => theme::RED,
                            State::Starting => theme::AMBER,
                            State::Stopped => theme::MUTED,
                        };
                        widgets::pill(
                            ui,
                            &format!("camera · {}", short_state(&cam)),
                            cam_dot,
                        );

                        let scr = self.screen_state();
                        let scr_dot = match &scr {
                            State::Live { .. } => theme::GREEN,
                            State::Failed(_) | State::NoPermission => theme::RED,
                            State::Starting => theme::AMBER,
                            State::Stopped => theme::MUTED,
                        };
                        widgets::pill(ui, &format!("screen · {}", short_state(&scr)), scr_dot);
                    });
                });
            });
    }

    fn sidebar(&mut self, ui: &mut Ui) {
        egui::Panel::right("controls")
            .exact_size(298.0)
            .resizable(false)
            .frame(
                Frame::NONE
                    .fill(theme::PANEL)
                    .inner_margin(Margin::symmetric(14, 14))
                    .stroke(Stroke::new(1.0, theme::BORDER)),
            )
            .show(ui, |ui| {
                // Fixed strip first, so the scrolled cards can never push the
                // record button out of view.
                egui::Panel::bottom("sidebar_record")
                    .frame(Frame::NONE)
                    .show(ui, |ui| {
                        ui.add_space(8.0);
                        self.record_area(ui);
                    });

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        self.source_card(ui);
                        ui.add_space(10.0);
                        self.devices_card(ui);
                        ui.add_space(10.0);
                        self.overlay_card(ui);
                        ui.add_space(10.0);
                        self.output_card(ui);
                    });
            });
    }

    fn source_card(&mut self, ui: &mut Ui) {
        widgets::card(ui, "Capture", |ui| {
            let labels = ["Screen", "Camera", "Both"];
            let idx = match self.source {
                Source::Screen => 0,
                Source::Camera => 1,
                Source::Both => 2,
            };
            if let Some(clicked) = widgets::segmented(ui, &labels, idx) {
                self.source = match clicked {
                    0 => Source::Screen,
                    1 => Source::Camera,
                    _ => Source::Both,
                };
            }

            ui.add_space(10.0);
            widgets::field_label(ui, "Frame rate");
            let mut fps_index = matches!(self.fps, 60).then_some(1).unwrap_or(0);
            if widgets::segmented(ui, &["30 fps", "60 fps"], fps_index) .is_some() {
                fps_index = 1 - fps_index;
                self.fps = if fps_index == 1 { 60 } else { 30 };
                if self.screen_worker.is_some() {
                    self.start_screen();
                }
                if self.cam_worker.is_some() {
                    self.start_camera();
                }
            }

            ui.add_space(10.0);
            widgets::field_label(ui, "Capture resolution");
            let mut res = self.res;
            egui::ComboBox::from_id_salt("res")
                .selected_text(res.label())
                .width(ui.available_width())
                .show_ui(ui, |ui| {
                    for choice in ResChoice::ALL {
                        ui.selectable_value(&mut res, choice, choice.label());
                    }
                });
            if res != self.res {
                self.res = res;
                if self.screen_worker.is_some() {
                    self.start_screen();
                }
            }

            ui.add_space(6.0);
            let mut cursor = self.show_cursor;
            if ui.checkbox(&mut cursor, RichText::new("Show pointer").size(12.5)).changed() {
                self.show_cursor = cursor;
                if self.screen_worker.is_some() {
                    self.start_screen();
                }
            }
        });
    }

    fn devices_card(&mut self, ui: &mut Ui) {
        widgets::card(ui, "Devices", |ui| {
            widgets::field_label(ui, "Display");
            if self.displays.is_empty() {
                ui.label(
                    RichText::new("Screen recording permission required")
                        .size(11.5)
                        .color(theme::AMBER),
                );
            } else {
                let current = self
                    .displays
                    .get(self.display_sel)
                    .map(|(name, _)| name.clone())
                    .unwrap_or_default();
                let mut chosen = self.display_sel;
                egui::ComboBox::from_id_salt("display")
                    .selected_text(current)
                    .width(ui.available_width())
                    .show_ui(ui, |ui| {
                        for (i, (name, _)) in self.displays.iter().enumerate() {
                            ui.selectable_value(&mut chosen, i, name);
                        }
                    });
                if chosen != self.display_sel {
                    self.display_sel = chosen;
                    if self.screen_worker.is_some() {
                        self.start_screen();
                    }
                }
            }

            ui.add_space(8.0);
            widgets::field_label(ui, "Camera");
            if self.cameras.is_empty() {
                ui.label(
                    RichText::new("No camera detected")
                        .size(11.5)
                        .color(theme::MUTED),
                );
            } else {
                let mut chosen = self.cam_sel;
                egui::ComboBox::from_id_salt("camera")
                    .selected_text(self.cameras.get(self.cam_sel).cloned().unwrap_or_default())
                    .width(ui.available_width())
                    .show_ui(ui, |ui| {
                        for (i, name) in self.cameras.iter().enumerate() {
                            ui.selectable_value(&mut chosen, i, name);
                        }
                    });
                if chosen != self.cam_sel {
                    self.cam_sel = chosen;
                    if self.cam_worker.is_some() {
                        self.start_camera();
                    }
                }
            }

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let screen_on = self.screen_worker.is_some();
                let label = if screen_on { "Stop screen" } else { "Start screen" };
                if ui.button(label).clicked() {
                    if screen_on {
                        self.stop_screen();
                    } else if !self.screen_perm {
                        self.request_screen_access();
                    } else {
                        self.start_screen();
                    }
                }

                let cam_on = self.cam_worker.is_some();
                let label = if cam_on { "Stop camera" } else { "Start camera" };
                if ui.button(label).clicked() {
                    if cam_on {
                        self.cam_autostart = false;
                        self.stop_camera();
                    } else if !self.camera_allowed.load(Ordering::Relaxed) {
                        self.camera_allowed = capture::request_camera_permission();
                        self.say("Waiting for camera permission…");
                    } else {
                        self.start_camera();
                    }
                }
            });

            if !self.screen_perm {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new("Screen recording is off.")
                            .size(11.0)
                            .color(theme::MUTED),
                    );
                    if widgets::link_button(ui, "Grant access").clicked() {
                        self.request_screen_access();
                    }
                });
            }
        });
    }

    fn request_screen_access(&mut self) {
        let granted = record::request_screen_permission();
        self.screen_perm = granted || scap::has_permission();
        if !self.screen_perm {
            self.say("Grant PocCam in System Settings → Privacy & Security → Screen Recording, then relaunch.");
        } else {
            self.displays = capture::displays()
                .into_iter()
                .map(|t| (capture::display_title(&t), t))
                .collect();
            self.start_screen();
        }
    }

    fn overlay_card(&mut self, ui: &mut Ui) {
        widgets::card(ui, "Webcam overlay", |ui| {
            let enabled = self.source == Source::Both;
            ui.add_enabled_ui(enabled, |ui| {
                widgets::field_label(ui, "Position");
                let corners = Corner::ALL;
                let idx = corners.iter().position(|c| *c == self.corner).unwrap_or(0);
                let names: Vec<&str> = corners.iter().map(|c| c.label()).collect();
                if let Some(clicked) = widgets::segmented(ui, &names[..2], if idx < 2 { idx } else { 0 }) {
                    self.corner = corners[clicked];
                }
                ui.add_space(4.0);
                if let Some(clicked) = widgets::segmented(ui, &names[2..], if idx >= 2 { idx - 2 } else { 0 }) {
                    self.corner = corners[clicked + 2];
                }

                ui.add_space(8.0);
                widgets::field_label(ui, "Size");
                ui.add(
                    egui::Slider::new(&mut self.pip_frac, 0.12..=0.45)
                        .custom_formatter(|v, _| format!("{:.0}% of width", v * 100.0)),
                );
            });
            if !enabled {
                ui.label(
                    RichText::new("Only used when capturing screen + camera.")
                        .size(11.0)
                        .color(theme::MUTED),
                );
            }
        });
    }

    fn output_card(&mut self, ui: &mut Ui) {
        widgets::card(ui, "Output", |ui| {
            widgets::field_label(ui, "Save to");
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.out_dir_edit)
                    .desired_width(ui.available_width())
                    .font(egui::TextStyle::Small),
            );
            if response.lost_focus() {
                self.apply_output_dir();
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if widgets::link_button(ui, "Open folder").clicked() {
                    self.apply_output_dir();
                    record::reveal(&self.out_dir);
                }
                if widgets::link_button(ui, "Use Documents").clicked() {
                    self.out_dir = default_output_dir();
                    self.out_dir_edit = self.out_dir.display().to_string();
                }
            });

            ui.add_space(10.0);
            widgets::field_label(ui, "Quality");
            let mut q = self.quality;
            egui::ComboBox::from_id_salt("quality")
                .selected_text(q.label())
                .width(ui.available_width())
                .show_ui(ui, |ui| {
                    for choice in Quality::ALL {
                        ui.selectable_value(&mut q, choice, choice.label());
                    }
                });
            self.quality = q;
        });
    }

    fn record_area(&mut self, ui: &mut Ui) {
        let recording = self.session.is_some();
        let ready = recording || self.can_record();
        let response = widgets::record_button(ui, recording, ready);

        let status = if !self.ffmpeg_ok {
            "ffmpeg missing — `brew install ffmpeg`".to_string()
        } else if self.stopping {
            "Finishing file…".to_string()
        } else if recording {
            self.session
                .as_ref()
                .map(|s| format!("{} · {} frames", clock(s.elapsed()), s.stats().frames))
                .unwrap_or_default()
        } else {
            format!("Saves to {}", short_path(&self.out_dir))
        };
        ui.add_space(6.0);
        ui.label(RichText::new(status).size(11.0).color(theme::MUTED));

        if response.clicked() {
            self.toggle_recording();
        }
    }

    fn footer(&mut self, ui: &mut Ui) {
        egui::Panel::bottom("footer")
            .frame(
                Frame::NONE
                    .fill(theme::PANEL)
                    .inner_margin(Margin::symmetric(18, 10))
                    .stroke(Stroke::new(1.0, theme::BORDER)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if self.session.is_some() {
                        let blink = (ui.ctx().input(|i| i.time) * 2.0) as i64 % 2 == 0;
                        let dot = if blink { theme::RED } else { theme::RED.gamma_multiply(0.35) };
                        let (r, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                        ui.painter().circle_filled(r.center(), 4.0, dot);
                        ui.label(RichText::new("REC").size(11.5).strong().color(theme::TEXT));

                        if let Some(session) = &self.session {
                            let stats = session.stats();
                            let size = if stats.width > 0 {
                                format!("{}×{}", stats.width, stats.height)
                            } else {
                                "warming up".to_string()
                            };
                            ui.add_space(6.0);
                            widgets::meta(ui, "elapsed", &clock(session.elapsed()));
                            widgets::meta(ui, "output", &size);
                            widgets::meta(ui, "frames", &stats.frames.to_string());
                            if stats.skipped > 0 {
                                widgets::meta(ui, "pacing", &format!("{} late", stats.skipped));
                            }
                        }
                    } else if let Some(done) = &self.finished {
                        if let Some(err) = &done.error {
                            ui.label(RichText::new("●").color(theme::RED).size(11.0));
                            ui.label(
                                RichText::new(format!("Recording failed: {err}"))
                                    .size(11.5)
                                    .color(theme::RED),
                            );
                        } else {
                            ui.label(RichText::new("●").color(theme::GREEN).size(11.0));
                            ui.label(
                                RichText::new(format!(
                                    "Saved {} · {} · {} frames",
                                    clock(Duration::from_secs_f64(done.seconds)),
                                    done.path
                                        .as_ref()
                                        .map(|p| short_path(p))
                                        .unwrap_or_else(|| "—".into()),
                                    done.frames
                                ))
                                .size(11.5)
                                .color(theme::TEXT),
                            );
                            if let Some(path) = &done.path {
                                let path = path.clone();
                                if widgets::link_button(ui, "Reveal").clicked() {
                                    record::reveal(&path);
                                }
                            }
                        }
                    } else {
                        ui.label(
                            RichText::new("Ready")
                                .size(11.5)
                                .color(theme::MUTED),
                        );
                        ui.label(
                            RichText::new("·")
                                .size(11.5)
                                .color(theme::BORDER),
                        );
                        widgets::meta(ui, "screen", &fps_text(&self.screen_state(), self.screen_meter.fps));
                        widgets::meta(ui, "camera", &fps_text(&self.cam_state(), self.cam_meter.fps));
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if let Some((msg, at)) = &self.toast {
                            if at.elapsed() < Duration::from_secs(6) {
                                ui.label(
                                    RichText::new(msg).size(11.0).color(theme::AMBER),
                                );
                            }
                        }
                    });
                });
            });
    }

    fn preview(&mut self, ui: &mut Ui) {
        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(theme::BG).inner_margin(Margin::same(14)))
            .show(ui, |ui| {
                let card = Frame::NONE
                    .fill(Color32::from_rgb(0x08, 0x09, 0x0C))
                    .stroke(Stroke::new(1.0, theme::BORDER))
                    .corner_radius(CornerRadius::same(theme::R_CARD))
                    .inner_margin(Margin::same(1))
                    .show(ui, |ui| {
                        let size = ui.available_size();
                        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                        self.paint_preview(ui, rect);
                    });
                let _ = card;
            });
    }

    fn paint_preview(&mut self, ui: &mut Ui, rect: Rect) {
        let painter = ui.painter().clone();
        painter.rect_filled(rect, CornerRadius::same(theme::R_CARD), Color32::from_rgb(0x08, 0x09, 0x0C));

        let screen_tex = self.screen_tex.clone();
        let cam_tex = self.cam_tex.clone();

        let main = match self.source {
            Source::Screen => screen_tex.as_ref().map(|t| (t, 0)),
            Source::Camera => cam_tex.as_ref().map(|t| (t, 1)),
            Source::Both => screen_tex.as_ref().map(|t| (t, 0)),
        };

        let Some((tex, kind)) = main else {
            self.paint_empty(ui, rect);
            return;
        };

        let tex_size = tex.resolution_vec2();
        if tex_size.x < 1.0 || tex_size.y < 1.0 {
            self.paint_empty(ui, rect);
            return;
        }

        let avail = rect.shrink(1.0);
        let image_rect = fit_rect(avail, tex_size.x / tex_size.y);

        painter.image(
            tex.id(),
            image_rect,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );

        // Webcam overlay preview for "Both": painted on the GPU instead of
        // composited on the CPU, so the preview costs nothing extra.
        if self.source == Source::Both {
            if let Some(cam) = &cam_tex {
                let (cw, ch) = (cam.resolution()[0] as usize, cam.resolution()[1] as usize);
                let pip = crate::compose::pip_rect(
                    image_rect.width().max(1.0) as usize,
                    image_rect.height().max(1.0) as usize,
                    cw,
                    ch,
                    self.pip_frac,
                    self.corner,
                );
                let scale = image_rect.width() / (image_rect.width().max(1.0));
                let pip_rect = Rect::from_min_size(
                    pos2(
                        image_rect.left() + pip.x as f32 * scale,
                        image_rect.top() + pip.y as f32 * scale,
                    ),
                    vec2(pip.w as f32 * scale, pip.h as f32 * scale),
                );
                painter.image(
                    cam.id(),
                    pip_rect,
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
                painter.rect_stroke(
                    pip_rect,
                    CornerRadius::same((pip.radius as f32 * scale) as u8),
                    Stroke::new(1.5, theme::ACCENT),
                    StrokeKind::Outside,
                );
            }
        }

        painter.rect_stroke(
            rect,
            CornerRadius::same(theme::R_CARD),
            Stroke::new(1.0, theme::BORDER),
            StrokeKind::Inside,
        );

        // Corner chip describing the source.
        let (label, live) = match kind {
            1 => (
                format!("CAMERA  {}×{}", tex_size.x as u32, tex_size.y as u32),
                self.cam_state().is_live(),
            ),
            _ => (
                format!("SCREEN  {}×{}", tex_size.x as u32, tex_size.y as u32),
                self.screen_state().is_live(),
            ),
        };
        let chip_pos = pos2(image_rect.left() + 12.0, image_rect.top() + 12.0);
        chip(&painter, chip_pos, &label, live);

        if self.source == Source::Both {
            let fps = self.screen_meter.fps;
            chip(
                &painter,
                pos2(image_rect.right() - 74.0, image_rect.top() + 12.0),
                &format!("{fps:.0} fps"),
                true,
            );
        }
    }

    fn paint_empty(&mut self, ui: &mut Ui, rect: Rect) {
        let screen = self.screen_state();
        let (title, detail) = match &screen {
            State::NoPermission => (
                "Screen recording permission needed".to_string(),
                "macOS requires you to enable PocCam in Privacy & Security, then relaunch the app."
                    .to_string(),
            ),
            State::Failed(e) => ("Capture failed".to_string(), e.clone()),
            State::Starting => ("Starting capture…".to_string(), String::new()),
            _ => match self.source {
                Source::Camera => ("No camera frame yet".to_string(), "Check camera permission and that a device is connected.".to_string()),
                _ => ("Waiting for the first frame".to_string(), "Pick a display in the Devices panel to begin.".to_string()),
            },
        };

        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect.shrink(24.0))
                .layout(Layout::centered_and_justified(egui::Direction::TopDown)),
        );
        child.vertical_centered(|ui| {
            ui.label(RichText::new(title).size(15.0).color(theme::TEXT));
            if !detail.is_empty() {
                ui.add_space(4.0);
                ui.label(RichText::new(detail).size(11.5).color(theme::MUTED));
            }
            if matches!(screen, State::NoPermission) {
                ui.add_space(10.0);
                if ui.button("Open System Settings").clicked() {
                    record::open_privacy_pane("ScreenCapture");
                }
            }
        });
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let toggle = ctx.input(|i| {
            (i.modifiers.command && i.key_pressed(egui::Key::R))
                || (i.key_pressed(egui::Key::Space) && !i.modifiers.command)
        });
        if toggle {
            self.toggle_recording();
        }
    }

    fn handle_snapshot(&mut self, ctx: &egui::Context) {
        let Some(snap) = &mut self.snapshot else {
            return;
        };
        if snap.requested || self.started.elapsed() < snap.after {
            return;
        }
        snap.requested = true;
        let path = snap.path.clone();
        ctx.request_screenshot(move |image| {
            let [w, h] = image.resolution();
            let mut bytes = Vec::with_capacity(w * h * 4);
            for px in image.pixels() {
                bytes.extend_from_slice(&px.to_array());
            }
            if let Some(buf) = image::RgbaImage::from_raw(w as u32, h as u32, bytes) {
                let _ = buf.save(&path);
                eprintln!("saved UI snapshot to {}", path.display());
            }
            std::process::exit(0);
        });
    }

    /// Drives `POCCAM_AUTORECORD`: start, run for N seconds, report, quit.
    /// Used to exercise the whole capture → composite → encode chain without a
    /// human clicking anything.
    fn handle_autorecord(&mut self) {
        let Some(auto) = &self.autorecord else {
            return;
        };
        let (warmup, seconds, started, report) =
            (auto.warmup, auto.seconds, auto.started, auto.report.clone());

        if self.started.elapsed() < warmup {
            return;
        }

        if !started {
            self.toggle_recording();
            if let Some(auto) = &mut self.autorecord {
                auto.started = true;
            }
            return;
        }

        match (&self.session, &self.finished) {
            (Some(session), _) if session.elapsed().as_secs_f64() >= seconds => {
                if !self.stopping {
                    if let Some(s) = &mut self.session {
                        s.request_stop();
                    }
                    self.stopping = true;
                }
            }
            (None, Some(done)) => {
                let outcome = match (&done.error, &done.path) {
                    (Some(err), _) => format!("error: {err}"),
                    (None, Some(path)) => format!(
                        "ok: {} frames={} seconds={:.2}",
                        path.display(),
                        done.frames,
                        done.seconds
                    ),
                    (None, None) => "error: no output path".to_string(),
                };
                let _ = std::fs::write(&report, outcome);
                std::process::exit(0);
            }
            (None, None) => {
                // Recording never actually began (usually: no permission).
                if self.started.elapsed() > warmup + Duration::from_secs(10) {
                    let screen = format!("{:?}", self.screen_state());
                    let cam = format!("{:?}", self.cam_state());
                    let _ = std::fs::write(
                        &report,
                        format!("error: recording did not start (screen={screen} camera={cam})"),
                    );
                    std::process::exit(0);
                }
            }
            _ => {}
        }
    }
}

impl eframe::App for PocCam {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        ctx.request_repaint_after(Duration::from_millis(33));

        self.poll_session();
        self.maybe_autostart_camera();
        self.refresh_textures(&ctx);
        self.screen_meter.tick(self.screen_worker.as_ref().map(|w| w.frame_count()).unwrap_or(0));
        self.cam_meter.tick(self.cam_worker.as_ref().map(|w| w.frame_count()).unwrap_or(0));
        self.handle_shortcuts(&ctx);

        self.header(ui);
        self.footer(ui);
        self.sidebar(ui);
        self.preview(ui);

        self.handle_autorecord();
        self.handle_snapshot(&ctx);
    }
}

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

fn upload(
    ctx: &egui::Context,
    name: &str,
    img: &Image,
    reuse: Option<egui::TextureHandle>,
) -> egui::TextureHandle {
    let rgba = img.to_rgba();
    let color = egui::ColorImage::from_rgba_unmultiplied([img.width, img.height], &rgba);
    match reuse {
        Some(mut handle) => {
            handle.set(color, egui::TextureOptions::LINEAR);
            handle
        }
        None => ctx.load_texture(name, color, egui::TextureOptions::LINEAR),
    }
}

fn fit_rect(avail: Rect, aspect: f32) -> Rect {
    if avail.width() <= 0.0 || avail.height() <= 0.0 {
        return avail;
    }
    let box_aspect = avail.width() / avail.height();
    let (w, h) = if aspect > box_aspect {
        (avail.width(), avail.width() / aspect)
    } else {
        (avail.height() * aspect, avail.height())
    };
    Rect::from_center_size(avail.center(), vec2(w, h))
}

fn chip(painter: &egui::Painter, pos: egui::Pos2, text: &str, live: bool) {
    let galley = painter.layout_no_wrap(
        text.to_owned(),
        FontId::proportional(10.5),
        Color32::from_gray(235),
    );
    let pad = vec2(8.0, 4.0);
    let rect = Rect::from_min_size(pos, galley.size() + pad * 2.0);
    painter.rect_filled(
        rect,
        CornerRadius::same(6),
        Color32::from_black_alpha(150),
    );
    let dot = pos2(rect.left() + pad.x + 2.0, rect.center().y);
    painter.circle_filled(dot, 3.0, if live { theme::GREEN } else { theme::AMBER });
    painter.galley(
        pos2(dot.x + 6.0, rect.center().y - galley.size().y / 2.0),
        galley,
        Color32::WHITE,
    );
}

fn short_state(state: &State) -> String {
    match state {
        State::Live { width, height } => format!("{width}×{height}"),
        State::Stopped => "off".into(),
        State::Starting => "starting".into(),
        State::NoPermission => "denied".into(),
        State::Failed(_) => "error".into(),
    }
}

fn fps_text(state: &State, fps: f32) -> String {
    match state {
        State::Live { .. } => format!("{fps:.0} fps"),
        _ => short_state(state),
    }
}

fn clock(d: Duration) -> String {
    let secs = d.as_secs();
    format!("{:02}:{:02}", secs / 60, secs % 60)
}

fn short_path(path: &std::path::Path) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    let full = path.display().to_string();
    if !home.is_empty() {
        if let Some(rest) = full.strip_prefix(&home) {
            let rest = rest.trim_start_matches('/');
            return if rest.is_empty() {
                "~".to_string()
            } else {
                format!("~/{rest}")
            };
        }
    }
    full
}

fn default_output_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join("Documents")
}

fn snapshot_config() -> Option<Snapshot> {
    let path = std::env::var_os("POCCAM_SNAPSHOT")?;
    let after = std::env::var("POCCAM_SNAPSHOT_AFTER")
        .ok()
        .and_then(|v| v.parse::<f32>().ok())
        .unwrap_or(4.0);
    Some(Snapshot {
        path: PathBuf::from(path),
        after: Duration::from_secs_f32(after),
        requested: false,
    })
}

fn autorecord_config() -> Option<AutoRecord> {
    let secs = std::env::var("POCCAM_AUTORECORD")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())?;
    let warmup = std::env::var("POCCAM_AUTORECORD_WARMUP")
        .ok()
        .and_then(|v| v.parse::<f32>().ok())
        .unwrap_or(3.0);
    let report = std::env::var_os("POCCAM_AUTORECORD_REPORT")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp/poccam_autorecord.txt"));
    Some(AutoRecord {
        warmup: Duration::from_secs_f32(warmup),
        seconds: secs,
        started: false,
        report,
    })
}

fn env_source() -> Source {
    match std::env::var("POCCAM_SOURCE")
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "screen" => Source::Screen,
        "camera" => Source::Camera,
        _ => Source::Both,
    }
}
