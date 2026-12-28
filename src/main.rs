#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod export;
mod folders;
mod media;
mod player;
mod theme;
mod timecode;
mod timeline;
mod zoom;

use eframe::egui;

/// Must match the name of the .desktop file, so the desktop can pair the
/// window with its launcher icon.
const APP_ID: &str = "easy-video-cropper";

fn main() -> eframe::Result {
    let icon = image::load_from_memory(include_bytes!("../assets/icon-256.png"))
        .expect("the bundled icon is a valid PNG")
        .into_rgba8();
    let icon = egui::IconData {
        width: icon.width(),
        height: icon.height(),
        rgba: icon.into_raw(),
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id(APP_ID)
            .with_title(app::TITLE)
            .with_icon(icon.clone())
            .with_inner_size([1000.0, 740.0])
            .with_min_inner_size([760.0, 460.0]),
        ..Default::default()
    };
    let file = std::env::args_os().nth(1).map(Into::into);
    eframe::run_native(
        APP_ID,
        options,
        Box::new(|cc| Ok(Box::new(app::App::new(cc, &icon, file)))),
    )
}
