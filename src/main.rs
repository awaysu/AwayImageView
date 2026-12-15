#![windows_subsystem = "windows"]

#[macro_use]
mod i18n;
mod app;
mod browser;
mod fonts;
mod settings;
mod icons;
mod loader;

use eframe::egui;

fn main() -> eframe::Result<()> {
    // AwayImageView.exe <圖片>：看圖；AwayImageView.exe --browse <資料夾或圖片>：瀏覽模式
    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    let browse = first.as_deref() == Some(std::ffi::OsStr::new("--browse"));
    let initial = if browse { args.next() } else { first }.map(std::path::PathBuf::from);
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
        Box::new(move |cc| -> Result<Box<dyn eframe::App>, _> {
            if browse {
                Ok(Box::new(browser::Browser::new(cc, initial)))
            } else {
                Ok(Box::new(app::App::new(cc, initial)))
            }
        }),
    )
}
