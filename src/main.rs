//! PocCam — a macOS screen + camera capture proof of concept.

mod app;
mod capture;
mod compose;
mod record;
mod theme;
mod widgets;

fn main() -> eframe::Result {
    // Ask for camera access up front: the answer arrives asynchronously on
    // AVFoundation's queue, so the UI polls the flag rather than blocking.
    let camera_allowed = capture::request_camera_permission();

    // Registers PocCam in System Settings → Privacy & Security → Screen
    // Recording so there is a toggle to flip. macOS still requires the user to
    // flip it, and to relaunch the app afterwards.
    if std::env::var_os("POCCAM_REQUEST_SCREEN").is_some() {
        let granted = record::request_screen_permission();
        eprintln!("screen recording permission: granted={granted}");
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1120.0, 760.0])
            .with_min_inner_size([880.0, 600.0])
            .with_title("PocCam"),
        ..Default::default()
    };

    eframe::run_native(
        "PocCam",
        options,
        Box::new(move |cc| {
            theme::install(&cc.egui_ctx);
            Ok(Box::new(app::PocCam::new(cc, camera_allowed)))
        }),
    )
}
