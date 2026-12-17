#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod index;
mod jobs;
mod model;
mod scanner;
mod ui;

fn main() -> Result<(), eframe::Error> {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("SpaceFinder — largest files explorer")
            .with_inner_size([1280.0, 820.0])
            .with_min_inner_size([940.0, 620.0]),
        ..Default::default()
    };
    eframe::run_native(
        "SpaceFinder",
        options,
        Box::new(|cc| Ok(Box::new(ui::App::new(cc)))),
    )
}
