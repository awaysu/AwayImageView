//! 開新檔案、另存新檔（含存檔選項：品質、壓縮、尺寸、透明背景）。

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, vec2, Align, Button, Color32, Context, Key, Layout, RichText, ViewportId};
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType as PngFilter, PngEncoder};
use image::imageops::FilterType;
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};

use super::{error_box, file_name, human_size, App, Current, ViewMode, MAX_DIM};
use crate::i18n::tr;

// ───────────────────────────── 存檔選項 ─────────────────────────────

/// ICO 可選的尺寸
const ICO_SIZES: &[u32] = &[16, 24, 32, 48, 64, 128, 256];

#[derive(Clone, PartialEq)]
pub(super) struct SaveOpts {
    /// JPEG 品質 1 ~ 100
    quality: u8,
    /// PNG 壓縮等級 1 ~ 9
    png_level: u8,
    /// 存成其他尺寸
    resize: bool,
    w: u32,
    h: u32,
    keep_ratio: bool,
    /// JPEG 不支援透明：透明部分用這個顏色填滿
    bg: Color32,
    /// ICO 邊長
    ico_size: u32,
}

/// 預估檔案大小（背景計算）
#[derive(Default)]
struct Estimate {
    /// 目前計算的是哪一組選項
    opts: Option<SaveOpts>,
    result: Option<Result<u64, String>>,
}

pub(super) struct SaveDialog {
    path: PathBuf,
    fmt: ImageFormat,
    image: Arc<DynamicImage>,
    opts: SaveOpts,
    estimate: Arc<Mutex<Estimate>>,
    changed_at: Instant,
}

impl SaveDialog {
    fn new(path: PathBuf, fmt: ImageFormat, image: Arc<DynamicImage>) -> Self {
        let (w, h) = (image.width(), image.height());
        Self {
            path,
            fmt,
            opts: SaveOpts {
                quality: 90,
                png_level: 6,
                resize: false,
                w,
                h,
                keep_ratio: true,
                bg: Color32::WHITE,
                ico_size: if w.max(h) >= 256 { 256 } else { 48 },
            },
            image,
            estimate: Arc::new(Mutex::new(Estimate::default())),
            changed_at: Instant::now(),
        }
    }

    /// 選項改變一小段時間後，在背景重新計算預估大小
    fn update_estimate(&mut self, ctx: &Context) {
        let mut est = self.estimate.lock().unwrap();
        if est.opts.as_ref() == Some(&self.opts) {
            return;
        }
        let wait = Duration::from_millis(350);
        let el = self.changed_at.elapsed();
        if el < wait {
            ctx.request_repaint_after(wait - el);
            return;
        }
        est.opts = Some(self.opts.clone());
        est.result = None;
        drop(est);
        let (img, fmt, opts) = (self.image.clone(), self.fmt, self.opts.clone());
        let shared = self.estimate.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let r = encode_image(&img, fmt, &opts).map(|b| b.len() as u64);
            let mut est = shared.lock().unwrap();
            // 計算期間選項又改了，就丟掉這個結果
            if est.opts.as_ref() == Some(&opts) {
                est.result = Some(r);
                ctx.request_repaint();
            }
        });
    }
}

fn format_name(fmt: ImageFormat) -> &'static str {
    match fmt {
        ImageFormat::Jpeg => "JPEG",
        ImageFormat::Png => "PNG",
        ImageFormat::Bmp => "BMP",
        ImageFormat::Gif => "GIF",
        ImageFormat::Tiff => "TIFF",
        ImageFormat::WebP => "WebP",
        ImageFormat::Ico => "ICO",
        _ => "?",
    }
}

fn ext_of(fmt: Option<ImageFormat>) -> &'static str {
    match fmt {
        Some(ImageFormat::Jpeg) => "jpg",
        Some(ImageFormat::Bmp) => "bmp",
        Some(ImageFormat::Gif) => "gif",
        Some(ImageFormat::Tiff) => "tif",
        Some(ImageFormat::WebP) => "webp",
        Some(ImageFormat::Ico) => "ico",
        _ => "png",
    }
}

/// 依存檔選項編碼成檔案內容
fn encode_image(img: &DynamicImage, fmt: ImageFormat, o: &SaveOpts) -> Result<Vec<u8>, String> {
    let resized;
    let img = if o.resize && (o.w, o.h) != (img.width(), img.height()) {
        resized = img.resize_exact(o.w.max(1), o.h.max(1), FilterType::Lanczos3);
        &resized
    } else {
        img
    };
    let is_float = matches!(
        img,
        DynamicImage::ImageRgb32F(_) | DynamicImage::ImageRgba32F(_)
    );
    let mut out = Cursor::new(Vec::new());
    let err = |e: image::ImageError| e.to_string();
    match fmt {
        ImageFormat::Jpeg => {
            let rgb = if img.color().has_alpha() {
                flatten(&img.to_rgba8(), o.bg)
            } else {
                img.to_rgb8()
            };
            let enc = JpegEncoder::new_with_quality(&mut out, o.quality.clamp(1, 100));
            rgb.write_with_encoder(enc).map_err(err)?;
        }
        ImageFormat::Png => {
            let enc = PngEncoder::new_with_quality(
                &mut out,
                CompressionType::Level(o.png_level.clamp(1, 9)),
                PngFilter::Adaptive,
            );
            if is_float {
                let im = if img.color().has_alpha() {
                    DynamicImage::ImageRgba16(img.to_rgba16())
                } else {
                    DynamicImage::ImageRgb16(img.to_rgb16())
                };
                im.write_with_encoder(enc).map_err(err)?;
            } else {
                img.write_with_encoder(enc).map_err(err)?;
            }
        }
        ImageFormat::Ico => {
            let s = o.ico_size;
            let im = img.resize(s, s, FilterType::Lanczos3);
            // 放在正方形透明底的中央
            let mut sq = RgbaImage::from_pixel(s, s, Rgba([0, 0, 0, 0]));
            let (x, y) = ((s - im.width()) / 2, (s - im.height()) / 2);
            image::imageops::overlay(&mut sq, &im.to_rgba8(), x as i64, y as i64);
            DynamicImage::ImageRgba8(sq).write_to(&mut out, fmt).map_err(err)?;
        }
        ImageFormat::Tiff if !is_float => img.write_to(&mut out, fmt).map_err(err)?,
        _ => {
            let im = if img.color().has_alpha() {
                DynamicImage::ImageRgba8(img.to_rgba8())
            } else {
                DynamicImage::ImageRgb8(img.to_rgb8())
            };
            im.write_to(&mut out, fmt).map_err(err)?;
        }
    }
    Ok(out.into_inner())
}

/// 把透明部分疊在底色上
fn flatten(src: &RgbaImage, bg: Color32) -> image::RgbImage {
    let [br, bgc, bb, _] = bg.to_array();
    image::RgbImage::from_fn(src.width(), src.height(), |x, y| {
        let p = src.get_pixel(x, y);
        let a = p[3] as u32;
        let mix = |c: u8, b: u8| ((c as u32 * a + b as u32 * (255 - a) + 127) / 255) as u8;
        image::Rgb([mix(p[0], br), mix(p[1], bgc), mix(p[2], bb)])
    })
}

// ───────────────────────────── 開新檔案 ─────────────────────────────

/// (名稱, 寬, 高)
const SIZE_PRESETS: &[(&str, u32, u32)] = &[
    ("640 × 480", 640, 480),
    ("800 × 600", 800, 600),
    ("1024 × 768", 1024, 768),
    ("1280 × 720 (HD)", 1280, 720),
    ("1920 × 1080 (Full HD)", 1920, 1080),
    ("2560 × 1440 (2K)", 2560, 1440),
    ("3840 × 2160 (4K)", 3840, 2160),
    ("1080 × 1080", 1080, 1080),
    ("A4 300 dpi (2480 × 3508)", 2480, 3508),
];

#[derive(Clone, Copy, PartialEq)]
enum NewBg {
    White,
    Black,
    Transparent,
}

pub(super) struct NewFileState {
    dir: PathBuf,
    name: String,
    w: u32,
    h: u32,
    bg: NewBg,
}

/// 資料夾中還沒被用掉的 New1.jpg、New2.jpg…
fn unused_new_name(dir: &Path) -> String {
    (1..)
        .map(|n| format!("New{n}.jpg"))
        .find(|n| !dir.join(n).exists())
        .unwrap_or_else(|| "New1.jpg".into())
}

/// 沒有開啟中的圖片時，新檔案預設放在「圖片」資料夾
fn default_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(|h| PathBuf::from(h).join("Pictures"))
        .filter(|p| p.is_dir())
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default()
}

fn new_file_id() -> ViewportId {
    ViewportId::from_hash_of("new_file")
}

fn save_opts_id() -> ViewportId {
    ViewportId::from_hash_of("save_opts")
}

impl App {
    /// 目前圖片所在的資料夾（沒有就用「圖片」資料夾）
    pub(super) fn current_dir(&self) -> PathBuf {
        self.current
            .as_ref()
            .map(|c| c.path.as_path())
            .or_else(|| self.files.get(self.index).map(PathBuf::as_path))
            .and_then(Path::parent)
            .filter(|d| d.is_dir())
            .map(Path::to_path_buf)
            .unwrap_or_else(default_dir)
    }

    pub(super) fn open_new_file(&mut self, ctx: &Context) {
        if self.new_file.is_none() {
            let dir = self.current_dir();
            self.new_file = Some(NewFileState {
                name: unused_new_name(&dir),
                dir,
                w: 1920,
                h: 1080,
                bg: NewBg::White,
            });
        }
        ctx.send_viewport_cmd_to(new_file_id(), egui::ViewportCommand::Focus);
    }

    fn create_new_file(&mut self, ctx: &Context, st: NewFileState) {
        let mut name = st.name.trim().to_owned();
        if Path::new(&name).extension().is_none() {
            name.push_str(".jpg");
        }
        let path = st.dir.join(&name);
        let fmt = ImageFormat::from_path(&path).ok();
        let (w, h) = (st.w.clamp(1, MAX_DIM), st.h.clamp(1, MAX_DIM));
        let image = match st.bg {
            NewBg::White => DynamicImage::ImageRgb8(image::RgbImage::from_pixel(w, h, image::Rgb([255; 3]))),
            NewBg::Black => DynamicImage::ImageRgb8(image::RgbImage::new(w, h)),
            NewBg::Transparent => DynamicImage::ImageRgba8(RgbaImage::new(w, h)),
        };
        let texture = Self::make_texture(ctx, &image, self.max_tex);
        self.cache.clear();
        self.want = None;
        self.load_error = None;
        self.files = vec![path.clone()];
        self.index = 0;
        self.current = Some(Current {
            path,
            image: Arc::new(image),
            format: fmt,
            file_size: 0,
            texture,
            undo: Vec::new(),
            modified: true,
            mtime: None,
            exif: None,
            new_file: true,
        });
        self.view = ViewMode::Auto;
        self.offset = egui::Vec2::ZERO;
        self.notify(t!(
            "已建立新圖片 {}（尚未存檔，請用「另存新檔」儲存）",
            "New image {} created (not saved yet; use \"Save as\")",
            name
        ));
    }

    pub(super) fn new_file_dialog(&mut self, ctx: &Context) {
        if self.new_file.is_none() {
            return;
        }
        let vb = self
            .dialog_vp(tr("開新檔案", "New Image"), [420.0, 400.0])
            .with_resizable(false);
        let Some(st) = self.new_file.as_mut() else {
            return;
        };
        let mut result: Option<bool> = None;
        ctx.show_viewport_immediate(new_file_id(), vb, |vctx, _| {
            egui::TopBottomPanel::bottom("nf_bottom")
                .frame(egui::Frame::side_top_panel(&vctx.style()).inner_margin(12.0))
                .show(vctx, |ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(Button::new(tr("取消", "Cancel")).min_size(vec2(90.0, 30.0))).clicked() {
                            result = Some(false);
                        }
                        let ok = !st.name.trim().is_empty();
                        if ui
                            .add_enabled(
                                ok,
                                Button::new(RichText::new(tr("建立", "Create")).strong())
                                    .min_size(vec2(90.0, 30.0)),
                            )
                            .clicked()
                        {
                            result = Some(true);
                        }
                    });
                });
            egui::CentralPanel::default().show(vctx, |ui| {
                ui.add_space(4.0);
                egui::Grid::new("nf_grid")
                    .num_columns(2)
                    .spacing([12.0, 12.0])
                    .show(ui, |ui| {
                        ui.label(tr("檔名", "File name"));
                        ui.add(egui::TextEdit::singleline(&mut st.name).desired_width(240.0));
                        ui.end_row();

                        ui.label(tr("常用尺寸", "Presets"));
                        let cur = SIZE_PRESETS
                            .iter()
                            .find(|p| (p.1, p.2) == (st.w, st.h))
                            .map(|p| p.0)
                            .unwrap_or(tr("自訂", "Custom"));
                        egui::ComboBox::from_id_salt("nf_preset")
                            .selected_text(cur)
                            .width(240.0)
                            .show_ui(ui, |ui| {
                                for (name, w, h) in SIZE_PRESETS {
                                    if ui.selectable_label((st.w, st.h) == (*w, *h), *name).clicked() {
                                        st.w = *w;
                                        st.h = *h;
                                    }
                                }
                            });
                        ui.end_row();

                        ui.label(tr("寬", "Width"));
                        ui.add(egui::DragValue::new(&mut st.w).range(1..=MAX_DIM).suffix(" px"));
                        ui.end_row();
                        ui.label(tr("高", "Height"));
                        ui.add(egui::DragValue::new(&mut st.h).range(1..=MAX_DIM).suffix(" px"));
                        ui.end_row();

                        ui.label(tr("背景", "Background"));
                        ui.horizontal(|ui| {
                            ui.radio_value(&mut st.bg, NewBg::White, tr("白色", "White"));
                            ui.radio_value(&mut st.bg, NewBg::Black, tr("黑色", "Black"));
                            ui.radio_value(&mut st.bg, NewBg::Transparent, tr("透明", "Transparent"));
                        });
                        ui.end_row();
                    });
                ui.add_space(10.0);
                ui.label(
                    RichText::new(t!(
                        "位置：{}\n建立後只在記憶體中，用「另存新檔」才會寫入檔案。",
                        "Folder: {}\nThe image stays in memory until you use \"Save as\".",
                        st.dir.display()
                    ))
                    .small()
                    .weak(),
                );
            });
            if vctx.input(|i| i.viewport().close_requested() || i.key_pressed(Key::Escape)) {
                result = Some(false);
            }
        });
        match result {
            Some(true) => {
                if self.confirm_discard() {
                    if let Some(st) = self.new_file.take() {
                        self.create_new_file(ctx, st);
                    }
                }
            }
            Some(false) => self.new_file = None,
            None => {}
        }
    }

    // ───────────────────────────── 另存新檔 ─────────────────────────────

    pub(super) fn save_as(&mut self) {
        let Some(cur) = &self.current else { return };
        let stem = cur
            .path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "image".into());
        let cur_ext = ext_of(cur.format);
        // 有透明背景（例如去背後）時，預設改存 PNG，避免 JPG 失去透明
        let cur_ext = if cur_ext == "jpg" && cur.image.color().has_alpha() {
            "png"
        } else {
            cur_ext
        };
        let mut filters: Vec<(&str, &[&str])> = vec![
            ("PNG (*.png)", &["png"]),
            ("JPEG (*.jpg)", &["jpg", "jpeg"]),
            ("BMP (*.bmp)", &["bmp"]),
            ("GIF (*.gif)", &["gif"]),
            ("TIFF (*.tif)", &["tif", "tiff"]),
            ("WebP (*.webp)", &["webp"]),
            ("ICO (*.ico)", &["ico"]),
        ];
        if let Some(pos) = filters.iter().position(|f| f.1.contains(&cur_ext)) {
            let f = filters.remove(pos);
            filters.insert(0, f);
        }
        let mut dlg = rfd::FileDialog::new()
            .set_title(tr("另存新檔", "Save As"))
            .set_file_name(format!("{stem}.{cur_ext}"));
        if let Some(dir) = cur.path.parent().filter(|d| d.is_dir()) {
            dlg = dlg.set_directory(dir);
        }
        for (name, exts) in &filters {
            dlg = dlg.add_filter(*name, exts);
        }
        let Some(mut path) = dlg.save_file() else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension(cur_ext);
        }
        let fmt = match ImageFormat::from_path(&path) {
            Ok(f) if !matches!(format_name(f), "?") => f,
            _ => {
                error_box(tr("不支援的副檔名", "Unsupported file extension"));
                return;
            }
        };
        // 選好檔名後，再選存檔選項
        self.save_dialog = Some(SaveDialog::new(path, fmt, cur.image.clone()));
    }

    fn finish_save(&mut self, dlg: &SaveDialog) {
        let res = encode_image(&dlg.image, dlg.fmt, &dlg.opts)
            .and_then(|bytes| std::fs::write(&dlg.path, bytes).map_err(|e| e.to_string()));
        match res {
            Ok(()) => {
                if let Some(c) = self.current.as_mut() {
                    c.modified = false;
                    // 新檔案存檔後，就改成看這個檔案
                    if c.new_file {
                        c.new_file = false;
                        c.path = dlg.path.clone();
                        c.format = Some(dlg.fmt);
                        c.file_size = std::fs::metadata(&dlg.path).map(|m| m.len()).unwrap_or(0);
                        c.mtime = super::file_mtime(&dlg.path);
                        self.files = vec![dlg.path.clone()];
                        self.index = 0;
                    }
                }
                self.notify(t!("已儲存：{}", "Saved: {}", dlg.path.display()));
                self.rescan();
            }
            Err(e) => error_box(&t!("儲存失敗：{}", "Save failed: {}", e)),
        }
    }

    pub(super) fn save_options_dialog(&mut self, ctx: &Context) {
        if self.save_dialog.is_none() {
            return;
        }
        let vb = self
            .dialog_vp(tr("存檔選項", "Save Options"), [460.0, 470.0])
            .with_min_inner_size([420.0, 360.0]);
        let Some(dlg) = self.save_dialog.as_mut() else {
            return;
        };
        let mut result: Option<bool> = None;
        let before = dlg.opts.clone();
        let (iw, ih) = (dlg.image.width(), dlg.image.height());
        let alpha = dlg.image.color().has_alpha();
        ctx.show_viewport_immediate(save_opts_id(), vb, |vctx, _| {
            egui::TopBottomPanel::bottom("so_bottom")
                .frame(egui::Frame::side_top_panel(&vctx.style()).inner_margin(12.0))
                .show(vctx, |ui| {
                    ui.horizontal(|ui| {
                        let est = dlg.estimate.lock().unwrap();
                        let text = match &est.result {
                            Some(Ok(n)) => t!("預估檔案大小：{}", "Estimated size: {}", human_size(*n)),
                            Some(Err(e)) => t!("無法預估：{}", "Cannot estimate: {}", e),
                            None => tr("預估檔案大小：計算中…", "Estimated size: calculating…").to_owned(),
                        };
                        drop(est);
                        ui.label(RichText::new(text).color(Color32::from_rgb(120, 200, 255)));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add(Button::new(tr("取消", "Cancel")).min_size(vec2(90.0, 30.0))).clicked() {
                                result = Some(false);
                            }
                            if ui
                                .add(
                                    Button::new(RichText::new(tr("儲存", "Save")).strong())
                                        .min_size(vec2(90.0, 30.0)),
                                )
                                .clicked()
                            {
                                result = Some(true);
                            }
                        });
                    });
                });
            egui::CentralPanel::default().show(vctx, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    let o = &mut dlg.opts;
                    ui.label(RichText::new(file_name(&dlg.path)).size(16.0).strong());
                    ui.label(
                        RichText::new(t!(
                            "格式：{}　原圖：{} × {} 像素",
                            "Format: {}   Original: {} × {} px",
                            format_name(dlg.fmt),
                            iw,
                            ih
                        ))
                        .weak(),
                    );
                    ui.add_space(6.0);
                    ui.separator();
                    ui.spacing_mut().slider_width = 220.0;

                    // ── 格式專用的選項
                    match dlg.fmt {
                        ImageFormat::Jpeg => {
                            ui.label(RichText::new(tr("壓縮品質", "Quality")).size(15.0).strong());
                            ui.add(egui::Slider::new(&mut o.quality, 1..=100).suffix(" %"));
                            ui.horizontal(|ui| {
                                for (label, q) in [
                                    (tr("低", "Low"), 60u8),
                                    (tr("中", "Medium"), 75),
                                    (tr("高", "High"), 90),
                                    (tr("最高", "Best"), 100),
                                ] {
                                    if ui.selectable_label(o.quality == q, format!("{label} ({q})")).clicked() {
                                        o.quality = q;
                                    }
                                }
                            });
                            ui.label(
                                RichText::new(tr(
                                    "品質越高畫質越好，檔案也越大。一般照片建議 85 ~ 92。",
                                    "Higher quality looks better but makes bigger files. 85 – 92 suits most photos.",
                                ))
                                .small()
                                .weak(),
                            );
                            if alpha {
                                ui.add_space(8.0);
                                ui.label(RichText::new(tr("透明部分填色", "Fill transparent areas with")).size(15.0).strong());
                                ui.horizontal(|ui| {
                                    ui.radio_value(&mut o.bg, Color32::WHITE, tr("白色", "White"));
                                    ui.radio_value(&mut o.bg, Color32::BLACK, tr("黑色", "Black"));
                                    ui.color_edit_button_srgba(&mut o.bg);
                                });
                                ui.label(
                                    RichText::new(tr("JPEG 不支援透明背景。", "JPEG doesn't support transparency."))
                                        .small()
                                        .weak(),
                                );
                            }
                        }
                        ImageFormat::Png => {
                            ui.label(RichText::new(tr("壓縮等級", "Compression level")).size(15.0).strong());
                            ui.add(egui::Slider::new(&mut o.png_level, 1..=9));
                            ui.label(
                                RichText::new(tr(
                                    "PNG 是無損壓縮，畫質都一樣。等級越高檔案越小，但存檔較慢。",
                                    "PNG is lossless, so quality is the same. Higher levels make smaller files but save slower.",
                                ))
                                .small()
                                .weak(),
                            );
                        }
                        ImageFormat::Ico => {
                            ui.label(RichText::new(tr("圖示尺寸", "Icon size")).size(15.0).strong());
                            ui.horizontal_wrapped(|ui| {
                                for s in ICO_SIZES {
                                    ui.radio_value(&mut o.ico_size, *s, format!("{s}"));
                                }
                            });
                        }
                        ImageFormat::WebP => {
                            ui.label(
                                RichText::new(tr("WebP 以無損方式儲存。", "WebP is saved losslessly."))
                                    .weak(),
                            );
                        }
                        ImageFormat::Gif => {
                            ui.label(
                                RichText::new(tr("GIF 最多 256 色，照片可能會有色階。", "GIF has at most 256 colors; photos may show banding."))
                                    .weak(),
                            );
                        }
                        _ => {
                            ui.label(RichText::new(tr("此格式沒有額外的壓縮選項。", "This format has no compression options.")).weak());
                        }
                    }

                    // ── 尺寸（ICO 用上面的圖示尺寸）
                    if dlg.fmt != ImageFormat::Ico {
                        ui.add_space(8.0);
                        ui.separator();
                        ui.checkbox(
                            &mut o.resize,
                            RichText::new(tr("存成其他尺寸（不影響目前圖片）", "Save at a different size (the image on screen is unchanged)"))
                                .size(15.0),
                        );
                        ui.add_enabled_ui(o.resize, |ui| {
                            let (ow, oh) = (o.w, o.h);
                            ui.horizontal(|ui| {
                                ui.label(tr("寬", "W"));
                                ui.add(egui::DragValue::new(&mut o.w).range(1..=MAX_DIM).suffix(" px"));
                                ui.label(tr("高", "H"));
                                ui.add(egui::DragValue::new(&mut o.h).range(1..=MAX_DIM).suffix(" px"));
                            });
                            ui.checkbox(&mut o.keep_ratio, tr("維持長寬比例", "Keep aspect ratio"));
                            if o.keep_ratio {
                                let r = iw as f64 / ih as f64;
                                if o.w != ow {
                                    o.h = ((o.w as f64 / r).round() as u32).clamp(1, MAX_DIM);
                                } else if o.h != oh {
                                    o.w = ((o.h as f64 * r).round() as u32).clamp(1, MAX_DIM);
                                }
                            }
                            ui.horizontal(|ui| {
                                for p in [25u32, 50, 75, 100] {
                                    if ui.button(format!("{p}%")).clicked() {
                                        o.w = (iw * p / 100).max(1);
                                        o.h = (ih * p / 100).max(1);
                                    }
                                }
                            });
                        });
                    }
                    ui.add_space(8.0);
                    ui.separator();
                    ui.label(RichText::new(dlg.path.display().to_string()).small().weak());
                });
            });
            if vctx.input(|i| i.viewport().close_requested() || i.key_pressed(Key::Escape)) {
                result = Some(false);
            }
        });
        if dlg.opts != before {
            dlg.changed_at = Instant::now();
        }
        dlg.update_estimate(ctx);
        match result {
            Some(true) => {
                if let Some(d) = self.save_dialog.take() {
                    self.finish_save(&d);
                }
            }
            Some(false) => self.save_dialog = None,
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Arc<DynamicImage> {
        let img = RgbaImage::from_fn(300, 200, |x, y| {
            Rgba([(x % 256) as u8, (y % 256) as u8, ((x * y) % 256) as u8, if x < 50 { 0 } else { 255 }])
        });
        Arc::new(DynamicImage::ImageRgba8(img))
    }

    #[test]
    fn encode_options() {
        let img = sample();
        let mut o = SaveDialog::new(PathBuf::from("a.jpg"), ImageFormat::Jpeg, img.clone()).opts;
        o.quality = 30;
        let low = encode_image(&img, ImageFormat::Jpeg, &o).unwrap();
        o.quality = 98;
        let high = encode_image(&img, ImageFormat::Jpeg, &o).unwrap();
        assert!(low.len() < high.len());
        // 透明部分填白色
        let dec = image::load_from_memory(&high).unwrap().to_rgb8();
        assert!(dec.get_pixel(10, 10)[0] > 240);

        // 存成其他尺寸
        o.resize = true;
        o.w = 150;
        o.h = 100;
        let png = encode_image(&img, ImageFormat::Png, &o).unwrap();
        let dec = image::load_from_memory(&png).unwrap();
        assert_eq!((dec.width(), dec.height()), (150, 100));
        assert!(dec.color().has_alpha());

        // ICO 為正方形
        o.ico_size = 48;
        let ico = encode_image(&img, ImageFormat::Ico, &o).unwrap();
        let dec = image::load_from_memory(&ico).unwrap();
        assert_eq!((dec.width(), dec.height()), (48, 48));
    }

    #[test]
    fn new_names() {
        let dir = std::env::temp_dir().join(format!("aiv-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(unused_new_name(&dir), "New1.jpg");
        std::fs::write(dir.join("New1.jpg"), b"x").unwrap();
        assert_eq!(unused_new_name(&dir), "New2.jpg");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
