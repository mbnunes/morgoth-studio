#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod backend;
mod secrets;
mod ui;

fn main() -> eframe::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_env("MORGOTHSTUDIO_LOG").unwrap_or_else(|_| "warn".into()))
        .init();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("MorgothStudio")
            .with_app_id("morgothstudio")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([800.0, 500.0])
            .with_icon(eframe::icon_data::from_png_bytes(include_bytes!("../../../assets/morgothstudio-256.png")).expect("valid icon PNG")),
        persist_window: true,
        ..Default::default()
    };
    eframe::run_native("MorgothStudio", options, Box::new(|cc| Ok(Box::new(app::MorgothApp::new(cc)))))
}
