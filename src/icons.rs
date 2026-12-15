//! 工具列與按鈕用的圖示（編譯時嵌入執行檔）。
//! 每個圖示有彩色與灰階兩種，按鈕不能點時顯示灰階。

use eframe::egui::{self, ColorImage, TextureHandle};

pub struct IconPair {
    color: TextureHandle,
    gray: TextureHandle,
}

impl IconPair {
    /// 可以點用彩色，不能點用灰階
    pub fn tex(&self, enabled: bool) -> &TextureHandle {
        if enabled {
            &self.color
        } else {
            &self.gray
        }
    }
}

macro_rules! icons {
    ($($name:ident),* $(,)?) => {
        pub struct Icons {
            $(pub $name: IconPair,)*
        }

        impl Icons {
            pub fn load(ctx: &egui::Context) -> Self {
                Self {
                    $($name: load(
                        ctx,
                        stringify!($name),
                        include_bytes!(concat!("../assets/icons/", stringify!($name), ".png")),
                    ),)*
                }
            }
        }
    };
}

icons!(
    open, save_as, copy, undo, delete, rotate_left, rotate_right, prev, next, file_list, fit,
    zoom_in, zoom_out, actual_size, remove_bg, resize, crop, adjust, draw, edit, slideshow, exif,
    about, eyedropper, play, pause, stop, settings, new_file, close_file, browse, folder_open, exit,
);

fn load(ctx: &egui::Context, name: &str, bytes: &[u8]) -> IconPair {
    let img = image::load_from_memory(bytes)
        .expect("無法讀取內建圖示")
        .to_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    let color = ColorImage::from_rgba_unmultiplied(size, img.as_raw());

    // 灰階：依亮度轉灰並調淡（往白色靠 45%），保留透明度
    let mut gray = img.clone();
    for p in gray.pixels_mut() {
        let luma = 0.299 * p[0] as f32 + 0.587 * p[1] as f32 + 0.114 * p[2] as f32;
        let l = (luma + (255.0 - luma) * 0.45).round().clamp(0.0, 255.0) as u8;
        p[0] = l;
        p[1] = l;
        p[2] = l;
    }
    let gray = ColorImage::from_rgba_unmultiplied(size, gray.as_raw());

    let opts = crate::app::tex_options();
    IconPair {
        color: ctx.load_texture(format!("icon-{name}"), color, opts),
        gray: ctx.load_texture(format!("icon-{name}-gray"), gray, opts),
    }
}

/// 視窗左上角 / 工作列用的程式圖示
pub fn app_icon() -> egui::IconData {
    let img = image::load_from_memory(include_bytes!("../assets/icons/app.png"))
        .expect("無法讀取程式圖示")
        .to_rgba8();
    egui::IconData {
        width: img.width(),
        height: img.height(),
        rgba: img.into_raw(),
    }
}
