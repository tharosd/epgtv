// Sous Windows, pas de fenêtre de console en plus de l'application.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod epg;
mod posters;
mod thumbs;

fn main() -> eframe::Result {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Guide TV")
        .with_app_id("epgtv")
        .with_inner_size([1400.0, 820.0])
        .with_min_inner_size([800.0, 400.0]);
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")) {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native("Guide TV", options, Box::new(|cc| Ok(Box::new(app::EpgApp::new(cc)))))
}
