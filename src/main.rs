#![windows_subsystem = "windows"]

#[macro_use]
mod i18n;
mod app;
mod fonts;
mod settings;
mod icons;
mod loader;

use eframe::egui;

fn main() -> eframe::Result<()> {
    let initial = std::env::args_os().nth(1).map(std::path::PathBuf::from);
    i18n::set_lang(settings::load_lang());

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(app::APP_NAME)
            .with_icon(std::sync::Arc::new(icons::app_icon()))
            .with_maximized(true)
            .with_min_inner_size([480.0, 320.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };

    eframe::run_native(
        app::APP_NAME,
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, initial)))),
    )
}
