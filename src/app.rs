use std::borrow::Cow;
use std::cmp::Ordering as CmpOrdering;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Button, Color32, Context, CursorIcon, Event,
    FontId, Key, Layout, Modifiers, Pos2, Rect, RichText, Sense, TextureFilter, TextureHandle,
    TextureOptions, TextureWrapMode, Vec2, ViewportBuilder, ViewportCommand, ViewportId,
};
use image::{DynamicImage, ImageFormat, RgbaImage};
use rfd::{MessageButtons, MessageDialog, MessageDialogResult, MessageLevel};

use crate::fonts::Fonts;
use crate::i18n::{self, tr, Lang};
use crate::icons::{IconPair, Icons};
use crate::loader::{self, ExifInfo, Loader};
use crate::settings::{self as cfg, AssocStatus, ASSOC_EXTS};

mod tools;
use tools::{Mode, ModeKind};

fn icon_img(t: &TextureHandle, size: f32) -> egui::Image<'static> {
    egui::Image::from_texture(egui::load::SizedTexture::new(t.id(), vec2(size, size)))
}

pub const APP_NAME: &str = "AwayImageView";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

const EXTS: &[&str] = &[
    "jpg", "jpeg", "jpe", "jfif", "png", "bmp", "gif", "tif", "tiff", "webp", "ico", "tga", "qoi",
    "pnm", "pbm", "pgm", "ppm", "hdr", "exr", "dds",
];
const MAX_DIM: u32 = 16384;

pub(crate) fn tex_options() -> TextureOptions {
    TextureOptions {
        magnification: TextureFilter::Linear,
        minification: TextureFilter::Linear,
        wrap_mode: TextureWrapMode::ClampToEdge,
        mipmap_mode: Some(TextureFilter::Linear),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum ViewMode {
    /// 預設：太大就縮到視窗內，小圖維持原尺寸
    Auto,
    /// 符合視窗大小
    Fit,
    /// 手動比例
    Manual,
}

#[derive(Clone)]
struct CacheEntry {
    image: Arc<DynamicImage>,
    format: Option<ImageFormat>,
    file_size: u64,
    texture: TextureHandle,
    exif: Option<Arc<ExifInfo>>,
}

struct Current {
    path: PathBuf,
    image: Arc<DynamicImage>,
    format: Option<ImageFormat>,
    file_size: u64,
    texture: TextureHandle,
    undo: Vec<Arc<DynamicImage>>,
    modified: bool,
    mtime: Option<SystemTime>,
    exif: Option<Arc<ExifInfo>>,
}

enum Action {
    Open,
    SaveAs,
    Copy,
    Undo,
    Delete,
    RotateLeft,
    RotateRight,
    Prev,
    Next,
    FileList,
    Fit,
    ZoomIn,
    ZoomOut,
    Actual,
    BgRemove,
    Resize,
    Crop,
    Adjust,
    Draw,
    OpenEditor,
    SlideshowAsk,
    Exif,
    Settings,
    About,
    ShowPlay,
    ShowPause,
    ShowEnd,
    ShowToggleControls,
}

struct Slideshow {
    interval: Duration,
    last: Instant,
    paused: bool,
    controls: bool,
    prev_view: ViewMode,
}

/// 設定視窗的狀態
struct SettingsState {
    /// 每個副檔名是否勾選
    checks: Vec<bool>,
    status: Vec<AssocStatus>,
    msg: Option<(String, bool)>,
}

impl SettingsState {
    fn new() -> Self {
        let status: Vec<AssocStatus> = ASSOC_EXTS.iter().map(|e| cfg::status(e)).collect();
        let any = status.iter().any(|s| s.registered);
        // 還沒設定過時預設全部勾選
        let checks = status.iter().map(|s| s.registered || !any).collect();
        Self {
            checks,
            status,
            msg: None,
        }
    }

    fn refresh(&mut self) {
        self.status = ASSOC_EXTS.iter().map(|e| cfg::status(e)).collect();
    }
}

pub struct App {
    icons: Icons,
    fonts: Fonts,
    mode: Option<Mode>,
    loader: Loader,
    cache: HashMap<PathBuf, CacheEntry>,
    files: Vec<PathBuf>,
    index: usize,
    want: Option<PathBuf>,
    current: Option<Current>,
    load_error: Option<String>,

    view: ViewMode,
    zoom: f32,
    offset: Vec2,
    last_view_rect: Rect,
    ppp: f32,
    max_tex: usize,

    status_msg: Option<(String, Instant)>,
    show_file_list: bool,
    file_list_scroll: u8,
    show_about: bool,
    show_exif: bool,
    settings: Option<SettingsState>,
    slideshow_ask: Option<u64>,
    slideshow: Option<Slideshow>,

    main_rect: Option<Rect>,
    was_focused: bool,
    frame_count: u64,
    last_title: String,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, initial: Option<PathBuf>) -> Self {
        cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
        let mut app = Self {
            icons: Icons::load(&cc.egui_ctx),
            fonts: Fonts::new(&cc.egui_ctx),
            mode: None,
            loader: Loader::new(cc.egui_ctx.clone()),
            cache: HashMap::new(),
            files: Vec::new(),
            index: 0,
            want: None,
            current: None,
            load_error: None,
            view: ViewMode::Auto,
            zoom: 1.0,
            offset: Vec2::ZERO,
            last_view_rect: Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0)),
            ppp: 1.0,
            max_tex: 8192,
            status_msg: None,
            show_file_list: false,
            file_list_scroll: 0,
            show_about: false,
            show_exif: false,
            settings: None,
            slideshow_ask: None,
            slideshow: None,
            main_rect: None,
            was_focused: true,
            frame_count: 0,
            last_title: String::new(),
        };
        if let Some(p) = initial {
            app.open_path(&p);
        }
        app
    }

    // ───────────────────────────── 檔案 / 載入 ─────────────────────────────

    fn open_path(&mut self, path: &Path) {
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        self.cache.clear();
        self.current = None;
        if path.is_dir() {
            self.files = scan_dir(&path);
            if self.files.is_empty() {
                self.notify(tr("此資料夾沒有圖片", "This folder has no images"));
            } else {
                self.go_to(0);
            }
            return;
        }
        let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        let mut files = scan_dir(&dir);
        if !files.iter().any(|f| same_path(f, &path)) {
            files.push(path.clone());
            sort_files(&mut files);
        }
        let idx = files.iter().position(|f| same_path(f, &path)).unwrap_or(0);
        self.files = files;
        self.go_to(idx);
    }

    fn rescan(&mut self) {
        let Some(cur) = self.files.get(self.index).cloned() else {
            return;
        };
        let Some(dir) = cur.parent() else { return };
        let files = scan_dir(dir);
        if let Some(i) = files.iter().position(|f| same_path(f, &cur)) {
            self.files = files;
            self.index = i;
        } else if !files.is_empty() {
            let i = self.index.min(files.len() - 1);
            self.files = files;
            self.current = None;
            self.go_to(i);
        } else {
            self.files.clear();
            self.current = None;
            self.want = None;
        }
    }

    fn go_to(&mut self, i: usize) {
        if self.files.is_empty() {
            return;
        }
        let i = i.min(self.files.len() - 1);
        self.index = i;
        let path = self.files[i].clone();
        self.load_error = None;
        self.file_list_scroll = 3;
        if let Some(e) = self.cache.get(&path).cloned() {
            self.set_current_from(e, path);
        } else {
            self.want = Some(path);
        }
        self.schedule();
    }

    fn set_current_from(&mut self, e: CacheEntry, path: PathBuf) {
        let mtime = file_mtime(&path);
        self.current = Some(Current {
            path,
            image: e.image,
            format: e.format,
            file_size: e.file_size,
            texture: e.texture,
            undo: Vec::new(),
            modified: false,
            mtime,
            exif: e.exif,
        });
        self.want = None;
        self.view = if self.slideshow.is_some() {
            ViewMode::Fit
        } else {
            ViewMode::Auto
        };
        self.offset = Vec2::ZERO;
    }

    /// 目前這張 + 前後鄰居要保留在快取中的索引
    fn window_paths(&self) -> Vec<PathBuf> {
        let n = self.files.len() as i64;
        if n == 0 {
            return Vec::new();
        }
        let i = self.index as i64;
        let mut out = Vec::new();
        for d in [0i64, 1, -1, 2, -2] {
            let k = (i + d).rem_euclid(n) as usize;
            let p = self.files[k].clone();
            if !out.contains(&p) {
                out.push(p);
            }
        }
        out
    }

    fn schedule(&mut self) {
        let keep = self.window_paths();
        let wanted: Vec<PathBuf> = keep
            .iter()
            .take(4)
            .filter(|p| !self.cache.contains_key(*p))
            .cloned()
            .collect();
        self.loader.request(&wanted);
        let keep: HashSet<PathBuf> = keep.into_iter().collect();
        self.cache.retain(|p, _| keep.contains(p));
    }

    fn receive_loaded(&mut self, ctx: &Context) {
        while let Some((path, res)) = self.loader.try_recv() {
            match res {
                Ok(d) => {
                    let color = if d.color.size[0].max(d.color.size[1]) > self.max_tex {
                        loader::to_color_image(&d.image, self.max_tex)
                    } else {
                        d.color
                    };
                    let texture =
                        ctx.load_texture(path.to_string_lossy(), color, tex_options());
                    let entry = CacheEntry {
                        image: Arc::new(d.image),
                        format: d.format,
                        file_size: d.file_size,
                        texture,
                        exif: d.exif,
                    };
                    if self.want.as_ref() == Some(&path) {
                        self.set_current_from(entry.clone(), path.clone());
                    }
                    if self.window_paths().contains(&path) {
                        self.cache.insert(path, entry);
                    }
                }
                Err(e) => {
                    if self.want.as_ref() == Some(&path) {
                        self.want = None;
                        self.current = None;
                        self.load_error = Some(t!(
                            "無法開啟圖片：{}\n{}",
                            "Cannot open image: {}\n{}",
                            file_name(&path),
                            e
                        ));
                    }
                }
            }
        }
    }

    fn notify(&mut self, msg: impl Into<String>) {
        self.status_msg = Some((msg.into(), Instant::now()));
    }

    fn confirm_discard(&self) -> bool {
        match &self.current {
            Some(c) if c.modified && self.slideshow.is_none() => {
                MessageDialog::new()
                    .set_level(MessageLevel::Warning)
                    .set_title(APP_NAME)
                    .set_description(tr(
                        "目前圖片已修改但尚未儲存，確定要放棄變更嗎？",
                        "The image has unsaved changes. Discard them?",
                    ))
                    .set_buttons(MessageButtons::YesNo)
                    .show()
                    == MessageDialogResult::Yes
            }
            _ => true,
        }
    }

    fn step(&mut self, d: i64, wrap: bool) {
        let n = self.files.len() as i64;
        if n == 0 {
            return;
        }
        let mut i = self.index as i64 + d;
        if wrap {
            i = i.rem_euclid(n);
        } else if i < 0 {
            self.notify(tr("已經是第一張", "Already at the first image"));
            return;
        } else if i >= n {
            self.notify(tr("已經是最後一張", "Already at the last image"));
            return;
        }
        if !self.confirm_discard() {
            return;
        }
        self.go_to(i as usize);
    }

    // ───────────────────────────── 編輯動作 ─────────────────────────────

    fn make_texture(ctx: &Context, img: &DynamicImage, max: usize) -> TextureHandle {
        ctx.load_texture("current-edited", loader::to_color_image(img, max), tex_options())
    }

    /// 套用一個會改變圖片的動作（可 Ctrl+Z 復原）
    fn modify(&mut self, ctx: &Context, f: impl FnOnce(&DynamicImage) -> DynamicImage) {
        let max = self.max_tex;
        let Some(cur) = self.current.as_mut() else {
            return;
        };
        let new = Arc::new(f(&cur.image));
        cur.undo.push(cur.image.clone());
        cur.texture = Self::make_texture(ctx, &new, max);
        cur.image = new;
        cur.modified = true;
        self.offset = Vec2::ZERO;
    }

    /// 替換顯示中的圖片（不記錄復原）
    fn replace_image(&mut self, ctx: &Context, img: Arc<DynamicImage>) {
        let max = self.max_tex;
        if let Some(cur) = self.current.as_mut() {
            cur.texture = Self::make_texture(ctx, &img, max);
            cur.image = img;
        }
    }

    fn undo(&mut self, ctx: &Context) {
        let max = self.max_tex;
        let Some(cur) = self.current.as_mut() else {
            return;
        };
        match cur.undo.pop() {
            Some(prev) => {
                cur.texture = Self::make_texture(ctx, &prev, max);
                cur.image = prev;
                cur.modified = !cur.undo.is_empty();
                self.offset = Vec2::ZERO;
                self.notify(tr("已回上一動作", "Undone"));
            }
            None => self.notify(tr("沒有可以回復的動作", "Nothing to undo")),
        }
    }

    fn open_dialog(&mut self) {
        if !self.confirm_discard() {
            return;
        }
        let mut dlg = rfd::FileDialog::new()
            .set_title(tr("開啟圖片", "Open Image"))
            .add_filter(tr("圖片", "Images"), EXTS)
            .add_filter(tr("所有檔案", "All files"), &["*"]);
        if let Some(dir) = self.files.get(self.index).and_then(|p| p.parent()) {
            dlg = dlg.set_directory(dir);
        }
        if let Some(p) = dlg.pick_file() {
            self.open_path(&p);
        }
    }

    fn save_as(&mut self) {
        let Some(cur) = &self.current else { return };
        let stem = cur
            .path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "image".into());
        let cur_ext = match cur.format {
            Some(ImageFormat::Jpeg) => "jpg",
            Some(ImageFormat::Bmp) => "bmp",
            Some(ImageFormat::Gif) => "gif",
            Some(ImageFormat::Tiff) => "tif",
            Some(ImageFormat::WebP) => "webp",
            Some(ImageFormat::Ico) => "ico",
            _ => "png",
        };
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
        if let Some(dir) = cur.path.parent() {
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
        match save_image(&cur.image, &path) {
            Ok(()) => {
                if let Some(c) = self.current.as_mut() {
                    c.modified = false;
                }
                self.notify(t!("已儲存：{}", "Saved: {}", path.display()));
                self.rescan();
            }
            Err(e) => error_box(&t!("儲存失敗：{}", "Save failed: {}", e)),
        }
    }

    fn copy(&mut self) {
        let Some(cur) = &self.current else { return };
        let rgba = cur.image.to_rgba8();
        let data = arboard::ImageData {
            width: rgba.width() as usize,
            height: rgba.height() as usize,
            bytes: Cow::Owned(rgba.into_raw()),
        };
        match arboard::Clipboard::new().and_then(|mut c| c.set_image(data)) {
            Ok(()) => self.notify(tr("已複製到剪貼簿", "Copied to clipboard")),
            Err(e) => self.notify(t!("複製失敗：{}", "Copy failed: {}", e)),
        }
    }

    fn delete(&mut self) {
        let Some(path) = self.files.get(self.index).cloned() else {
            return;
        };
        let ok = MessageDialog::new()
            .set_level(MessageLevel::Warning)
            .set_title(tr("刪除", "Delete"))
            .set_description(t!(
                "確定要刪除「{}」嗎？\n（檔案會移到資源回收筒）",
                "Delete \"{}\"?\n(The file will be moved to the Recycle Bin.)",
                file_name(&path)
            ))
            .set_buttons(MessageButtons::YesNo)
            .show()
            == MessageDialogResult::Yes;
        if !ok {
            return;
        }
        match trash::delete(&path) {
            Ok(()) => {
                let i = self.index;
                self.cache.remove(&path);
                self.files.remove(i);
                self.current = None;
                self.want = None;
                if self.files.is_empty() {
                    self.notify(tr("已刪除，資料夾已無圖片", "Deleted. No more images in this folder"));
                } else {
                    self.go_to(i.min(self.files.len() - 1));
                    self.notify(t!("已刪除：{}", "Deleted: {}", file_name(&path)));
                }
            }
            Err(e) => error_box(&t!("刪除失敗：{}", "Delete failed: {}", e)),
        }
    }

    fn open_editor(&mut self) {
        let Some(path) = self.files.get(self.index).cloned() else {
            return;
        };
        if let Err(e) = open_in_editor(&path) {
            error_box(&t!("無法開啟編輯程式：{}", "Cannot open the editor: {}", e));
        }
    }

    // ───────────────────────────── 檢視比例 ─────────────────────────────

    fn image_size(&self) -> Option<Vec2> {
        self.current
            .as_ref()
            .map(|c| vec2(c.image.width() as f32, c.image.height() as f32))
    }

    fn fit_zoom(&self, avail: Vec2, size: Vec2) -> f32 {
        ((avail.x * self.ppp) / size.x)
            .min((avail.y * self.ppp) / size.y)
            .max(0.0001)
    }

    /// 比例以「實體像素」計算：100% = 1 個圖片像素對應 1 個螢幕像素
    fn effective_zoom(&self, avail: Vec2, size: Vec2) -> f32 {
        match self.view {
            ViewMode::Auto => self.fit_zoom(avail, size).min(1.0),
            ViewMode::Fit => self.fit_zoom(avail, size),
            ViewMode::Manual => self.zoom,
        }
    }

    fn zoom_to(&mut self, new: f32, anchor: Option<Pos2>) {
        let Some(size) = self.image_size() else { return };
        let rect = self.last_view_rect;
        let old = self.effective_zoom(rect.size(), size);
        let new = new.clamp(0.01, 64.0);
        let ratio = new / old;
        match anchor {
            Some(a) => {
                let rel = a - rect.center();
                self.offset = rel - (rel - self.offset) * ratio;
            }
            None => self.offset *= ratio,
        }
        self.view = ViewMode::Manual;
        self.zoom = new;
    }

    fn zoom_by(&mut self, factor: f32, anchor: Option<Pos2>) {
        let Some(size) = self.image_size() else { return };
        let z = self.effective_zoom(self.last_view_rect.size(), size);
        self.zoom_to(z * factor, anchor);
    }

    fn clamp_offset(&mut self, disp: Vec2, avail: Vec2) {
        for (o, d, a) in [
            (&mut self.offset.x, disp.x, avail.x),
            (&mut self.offset.y, disp.y, avail.y),
        ] {
            if d <= a {
                *o = 0.0;
            } else {
                let lim = (d - a) / 2.0;
                *o = o.clamp(-lim, lim);
            }
        }
    }

    // ───────────────────────────── 動作分派 ─────────────────────────────

    fn do_action(&mut self, ctx: &Context, a: Action) {
        match a {
            Action::Prev => self.step(-1, self.slideshow.is_some()),
            Action::Next => self.step(1, self.slideshow.is_some()),
            Action::Open => self.open_dialog(),
            Action::SaveAs => self.save_as(),
            Action::Copy => self.copy(),
            Action::Undo => self.undo(ctx),
            Action::Delete => self.delete(),
            Action::RotateLeft => self.modify(ctx, |img| img.rotate270()),
            Action::RotateRight => self.modify(ctx, |img| img.rotate90()),
            Action::FileList => {
                self.show_file_list = true;
                self.file_list_scroll = 3;
                ctx.send_viewport_cmd_to(file_list_id(), ViewportCommand::Focus);
            }
            Action::Fit => {
                self.view = ViewMode::Fit;
                self.offset = Vec2::ZERO;
            }
            Action::ZoomIn => self.zoom_by(1.25, None),
            Action::ZoomOut => self.zoom_by(0.8, None),
            Action::Actual => {
                self.view = ViewMode::Manual;
                self.zoom = 1.0;
                self.offset = Vec2::ZERO;
            }
            Action::BgRemove => self.toggle_mode(ctx, ModeKind::Bg),
            Action::Resize => self.toggle_mode(ctx, ModeKind::Resize),
            Action::Crop => self.toggle_mode(ctx, ModeKind::Crop),
            Action::Adjust => self.toggle_mode(ctx, ModeKind::Adjust),
            Action::Draw => self.toggle_mode(ctx, ModeKind::Draw),
            Action::OpenEditor => self.open_editor(),
            Action::SlideshowAsk => {
                if !self.files.is_empty() {
                    self.slideshow_ask = Some(5);
                }
            }
            Action::Exif => {
                self.show_exif = true;
                ctx.send_viewport_cmd_to(exif_id(), ViewportCommand::Focus);
            }
            Action::Settings => {
                if self.settings.is_none() {
                    self.settings = Some(SettingsState::new());
                }
                ctx.send_viewport_cmd_to(settings_id(), ViewportCommand::Focus);
            }
            Action::About => {
                self.show_about = true;
                ctx.send_viewport_cmd_to(about_id(), ViewportCommand::Focus);
            }
            Action::ShowPlay => {
                if let Some(s) = self.slideshow.as_mut() {
                    s.paused = false;
                    s.last = Instant::now();
                }
            }
            Action::ShowPause => {
                if let Some(s) = self.slideshow.as_mut() {
                    s.paused = true;
                }
            }
            Action::ShowToggleControls => {
                if let Some(s) = self.slideshow.as_mut() {
                    s.controls = !s.controls;
                }
            }
            Action::ShowEnd => self.end_slideshow(ctx),
        }
    }

    fn collect_hotkeys(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        let in_show = self.slideshow.is_some();
        ctx.input_mut(|i| {
            if i.consume_key(Modifiers::COMMAND, Key::Z) {
                actions.push(Action::Undo);
            }
            for ev in &i.events {
                match ev {
                    Event::Copy => actions.push(Action::Copy),
                    // 數字鍵區 * + - / 以及 [ ] 用輸入字元判斷，不受鍵盤配置影響
                    Event::Text(t) => match t.as_str() {
                        "*" => actions.push(Action::Fit),
                        "+" => actions.push(Action::ZoomIn),
                        "-" => actions.push(Action::ZoomOut),
                        "/" => actions.push(Action::Actual),
                        "[" if !in_show => actions.push(Action::RotateLeft),
                        "]" if !in_show => actions.push(Action::RotateRight),
                        _ => {}
                    },
                    _ => {}
                }
            }
            if i.key_pressed(Key::ArrowLeft) {
                actions.push(Action::Prev);
            }
            if i.key_pressed(Key::ArrowRight) || i.key_pressed(Key::Space) {
                actions.push(Action::Next);
            }
            if i.key_pressed(Key::Delete) && !in_show {
                actions.push(Action::Delete);
            }
            if i.key_pressed(Key::Escape) && in_show {
                actions.push(Action::ShowEnd);
            }
        });
    }

    // ───────────────────────────── 主畫面 UI ─────────────────────────────

    fn toolbar(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        let has = self.current.is_some();
        let has_files = !self.files.is_empty();
        let can_undo = self.current.as_ref().is_some_and(|c| !c.undo.is_empty());
        let active = self.mode.as_ref().map(|m| m.kind());
        // 編輯中（右邊有設定區域）或有對話視窗時，其他按鈕不能按
        let free = active.is_none() && self.slideshow_ask.is_none();
        let tools_ok = has && self.slideshow_ask.is_none();
        let ic = &self.icons;
        egui::TopBottomPanel::top("toolbar").show(ctx, |ui| {
            ui.add_space(3.0);
            ui.horizontal_wrapped(|ui| {
                // 只顯示 icon：平常透明，滑鼠移上去才有底色
                let v = ui.visuals_mut();
                v.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                v.widgets.inactive.bg_stroke = egui::Stroke::NONE;
                ui.spacing_mut().button_padding = vec2(5.0, 5.0);
                ui.spacing_mut().item_spacing.x = 3.0;

                let mut btn =
                    |ui: &mut egui::Ui, en: bool, sel: bool, icon: &IconPair, tip: &str, a: Action| {
                        let img = icon_img(icon.tex(en), 26.0);
                        if ui
                            .add_enabled(en, Button::image(img).selected(sel))
                            .on_hover_text(tip)
                            .on_disabled_hover_text(tip)
                            .clicked()
                        {
                            actions.push(a);
                        }
                    };
                let tool = |k: ModeKind| active == Some(k);
                btn(ui, free, false, &ic.open, tr("開啟圖片", "Open image"), Action::Open);
                btn(ui, free && has, false, &ic.save_as, tr("另存新檔（可選擇格式）", "Save as (choose format)"), Action::SaveAs);
                btn(ui, free && has, false, &ic.copy, tr("複製到剪貼簿 (Ctrl+C)", "Copy to clipboard (Ctrl+C)"), Action::Copy);
                btn(ui, free && can_undo, false, &ic.undo, tr("回上一動作 (Ctrl+Z)", "Undo (Ctrl+Z)"), Action::Undo);
                btn(ui, free && has_files, false, &ic.delete, tr("刪除 (Del)", "Delete (Del)"), Action::Delete);
                ui.separator();
                btn(ui, free && has, false, &ic.rotate_left, tr("左轉 90 度 ( [ )", "Rotate left 90° ( [ )"), Action::RotateLeft);
                btn(ui, free && has, false, &ic.rotate_right, tr("右轉 90 度 ( ] )", "Rotate right 90° ( ] )"), Action::RotateRight);
                ui.separator();
                btn(ui, free && has_files, false, &ic.prev, tr("上一張 (←)", "Previous (←)"), Action::Prev);
                btn(ui, free && has_files, false, &ic.next, tr("下一張 (→ / 空白鍵)", "Next (→ / Space)"), Action::Next);
                btn(ui, free && has_files, false, &ic.file_list, tr("檔案列表", "File list"), Action::FileList);
                ui.separator();
                btn(ui, has, false, &ic.fit, tr("顯示符合視窗大小 (數字鍵 *)", "Fit to window (Numpad *)"), Action::Fit);
                btn(ui, has, false, &ic.zoom_in, tr("顯示放大 (數字鍵 + / Ctrl+滾輪)", "Zoom in (Numpad + / Ctrl+Wheel)"), Action::ZoomIn);
                btn(ui, has, false, &ic.zoom_out, tr("顯示縮小 (數字鍵 - / Ctrl+滾輪)", "Zoom out (Numpad - / Ctrl+Wheel)"), Action::ZoomOut);
                btn(ui, has, false, &ic.actual_size, tr("顯示符合原始大小 (數字鍵 /)", "Actual size (Numpad /)"), Action::Actual);
                btn(ui, free && has_files, false, &ic.slideshow, tr("投影機模式", "Slideshow"), Action::SlideshowAsk);
                ui.separator();
                // 去背 ~ 繪製：點一下開啟右邊設定區域，再點一下關閉
                btn(ui, tools_ok, tool(ModeKind::Bg), &ic.remove_bg, tr("去背（再點一次關閉）", "Remove background (click again to close)"), Action::BgRemove);
                btn(ui, tools_ok, tool(ModeKind::Resize), &ic.resize, tr("更改長寬大小（再點一次關閉）", "Resize (click again to close)"), Action::Resize);
                btn(ui, tools_ok, tool(ModeKind::Crop), &ic.crop, tr("裁切（再點一次關閉）", "Crop (click again to close)"), Action::Crop);
                btn(ui, tools_ok, tool(ModeKind::Adjust), &ic.adjust, tr("調整：亮度 / 對比 / 飽和（再點一次關閉）", "Adjust: brightness / contrast / saturation (click again to close)"), Action::Adjust);
                btn(ui, tools_ok, tool(ModeKind::Draw), &ic.draw, tr("繪製：文字 / 直線（再點一次關閉）", "Draw: text / lines (click again to close)"), Action::Draw);
                btn(ui, free && has_files, false, &ic.edit, tr("開啟編輯（預設編輯軟體，無則用小畫家）", "Open in editor (default editor, or Paint)"), Action::OpenEditor);
                ui.separator();
                btn(ui, free && has, false, &ic.exif, tr("EXIF 資訊", "EXIF info"), Action::Exif);
                btn(ui, true, false, &ic.settings, tr("設定：語言 / 圖片關聯性", "Settings: language / file associations"), Action::Settings);
                btn(ui, true, false, &ic.about, tr("關於", "About"), Action::About);
            });
            ui.add_space(3.0);
        });
    }
    fn status_bar(&mut self, ctx: &Context) {
        let zoom_text = self.image_size().map(|s| {
            format!(
                "{:.0}%",
                self.effective_zoom(self.last_view_rect.size(), s) * 100.0
            )
        });
        let msg = match &self.status_msg {
            Some((m, t)) if t.elapsed() < Duration::from_secs(3) => {
                ctx.request_repaint_after(Duration::from_millis(500));
                Some(m.clone())
            }
            _ => None,
        };
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.horizontal(|ui| {
                if let Some(cur) = &self.current {
                    let fmt = cur
                        .format
                        .map(|f| format!("{f:?}").to_uppercase())
                        .unwrap_or_else(|| tr("未知", "Unknown").into());
                    ui.label(t!("格式：{}", "Format: {}", fmt));
                    ui.separator();
                    ui.label(t!(
                        "尺寸：{} × {} 像素",
                        "Size: {} × {} px",
                        cur.image.width(),
                        cur.image.height()
                    ));
                    ui.separator();
                    ui.label(t!("色彩：{:?}", "Color: {:?}", cur.image.color()));
                    ui.separator();
                    ui.label(t!("檔案大小：{}", "File size: {}", human_size(cur.file_size)));
                    ui.separator();
                    ui.label(t!("顯示比例：{}", "Zoom: {}", zoom_text.unwrap_or_default()));
                    ui.separator();
                    ui.label(format!("{} / {}", self.index + 1, self.files.len()));
                    ui.separator();
                    ui.label(file_name(&cur.path));
                    if cur.modified {
                        ui.colored_label(
                            Color32::from_rgb(255, 170, 60),
                            tr("（已修改，尚未儲存）", "(modified, not saved)"),
                        );
                    }
                } else if self.want.is_some() {
                    ui.label(tr("載入中…", "Loading…"));
                } else {
                    ui.label(tr(
                        "沒有圖片（按「開啟圖片」或拖曳圖片到視窗）",
                        "No image (click \"Open image\" or drop an image here)",
                    ));
                }
                if self.want.is_some() && self.current.is_some() {
                    ui.separator();
                    ui.label(tr("載入中…", "Loading…"));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    // EXIF 摘要放在最右邊
                    if let Some(ex) = self.current.as_ref().and_then(|c| c.exif.as_ref()) {
                        ui.label(RichText::new(&ex.summary).color(Color32::from_rgb(200, 200, 160)))
                            .on_hover_text(tr(
                                "按工具列「EXIF 資訊」查看全部欄位",
                                "Click \"EXIF info\" on the toolbar to see all fields",
                            ));
                        ui.separator();
                    }
                    if let Some(m) = msg {
                        ui.colored_label(Color32::from_rgb(120, 200, 255), m);
                    }
                });
            });
        });
    }

    fn central(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        let in_show = self.slideshow.is_some();
        let bg = if in_show {
            Color32::BLACK
        } else {
            Color32::from_gray(30)
        };
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(bg))
            .show(ctx, |ui| {
                let rect = ui.max_rect();
                let resp = ui.allocate_rect(rect, Sense::click_and_drag());
                self.last_view_rect = rect;
                let painter = ui.painter_at(rect);

                let Some((size, tex, alpha)) = self.current.as_ref().map(|c| {
                    (
                        vec2(c.image.width() as f32, c.image.height() as f32),
                        c.texture.id(),
                        c.image.color().has_alpha() || matches!(self.mode, Some(Mode::Bg(_))),
                    )
                }) else {
                    let text = if let Some(e) = &self.load_error {
                        e.clone()
                    } else if self.want.is_some() {
                        tr("載入中…", "Loading…").to_owned()
                    } else {
                        tr(
                            "請按「開啟圖片」或將圖片拖曳到這裡",
                            "Click \"Open image\" or drop an image here",
                        )
                        .to_owned()
                    };
                    painter.text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        text,
                        FontId::proportional(20.0),
                        Color32::GRAY,
                    );
                    return;
                };

                // Ctrl + 滾輪縮放（以滑鼠位置為中心）
                if resp.contains_pointer() {
                    let zd = ui.input(|i| i.zoom_delta());
                    if (zd - 1.0).abs() > 1e-4 {
                        let p = ui.input(|i| i.pointer.hover_pos());
                        self.zoom_by(zd, p);
                    }
                }
                // 拖曳移動（裁切 / 繪製時左鍵給工具用，改用右鍵或中鍵平移）
                let tool_drag = self.mode.as_ref().is_some_and(|m| m.uses_left_drag());
                if (!tool_drag && resp.dragged())
                    || resp.dragged_by(egui::PointerButton::Secondary)
                    || resp.dragged_by(egui::PointerButton::Middle)
                {
                    self.offset += resp.drag_delta();
                }

                let z = self.effective_zoom(rect.size(), size);
                let disp = size * z / self.ppp;
                self.clamp_offset(disp, rect.size());
                let pannable = disp.x > rect.width() + 0.5 || disp.y > rect.height() + 0.5;
                if pannable && resp.hovered() && !tool_drag {
                    ctx.set_cursor_icon(if resp.dragged() {
                        CursorIcon::Grabbing
                    } else {
                        CursorIcon::Grab
                    });
                }

                // 對齊實體像素，原始大小時不會模糊
                let center = rect.center() + self.offset;
                let min = center - disp / 2.0;
                let min = pos2(
                    (min.x * self.ppp).round() / self.ppp,
                    (min.y * self.ppp).round() / self.ppp,
                );
                let img_rect = Rect::from_min_size(min, disp);
                if alpha {
                    paint_checker(&painter, img_rect, rect);
                }
                painter.image(
                    tex,
                    img_rect,
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    Color32::WHITE,
                );

                if self.mode.is_some() {
                    self.mode_canvas(ui, &resp, &painter, img_rect, size);
                }

                if in_show && resp.clicked() {
                    actions.push(Action::ShowToggleControls);
                }
            });
    }

    // ───────────────────────────── 投影機模式 ─────────────────────────────

    fn start_slideshow(&mut self, ctx: &Context, secs: u64) {
        self.slideshow = Some(Slideshow {
            interval: Duration::from_secs(secs),
            last: Instant::now(),
            paused: false,
            controls: false,
            prev_view: self.view,
        });
        self.show_file_list = false;
        self.view = ViewMode::Fit;
        self.offset = Vec2::ZERO;
        ctx.send_viewport_cmd(ViewportCommand::Fullscreen(true));
    }

    fn end_slideshow(&mut self, ctx: &Context) {
        if let Some(s) = self.slideshow.take() {
            self.view = s.prev_view;
            self.offset = Vec2::ZERO;
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
            ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
        }
    }

    fn slideshow_tick(&mut self, ctx: &Context) {
        let Some(s) = &self.slideshow else { return };
        if s.paused || self.want.is_some() {
            return;
        }
        let el = s.last.elapsed();
        if el >= s.interval {
            self.step(1, true);
            if let Some(s) = self.slideshow.as_mut() {
                s.last = Instant::now();
            }
            ctx.request_repaint_after(Duration::from_millis(100));
        } else {
            ctx.request_repaint_after(s.interval - el);
        }
    }

    fn slideshow_overlay(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        let Some(s) = &self.slideshow else { return };
        if !s.controls {
            return;
        }
        let paused = s.paused;
        let secs = s.interval.as_secs();
        let ic = &self.icons;
        let info = t!(
            "{} / {}　每 {} 秒　{}",
            "{} / {}   every {} s   {}",
            self.index + 1,
            self.files.len(),
            secs,
            if paused {
                tr("（已暫停）", "(paused)")
            } else {
                tr("（播放中）", "(playing)")
            }
        );
        egui::Area::new(egui::Id::new("slideshow_controls"))
            .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -40.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style())
                    .inner_margin(14.0)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(info).size(16.0));
                            ui.add_space(12.0);
                            let b = |icon: &IconPair, t: &str, en: bool| {
                                Button::image_and_text(
                                    icon_img(icon.tex(en), 28.0),
                                    RichText::new(t).size(18.0),
                                )
                            };
                            if ui.add_enabled(paused, b(&ic.play, tr("播放", "Play"), paused)).clicked() {
                                actions.push(Action::ShowPlay);
                            }
                            if ui.add_enabled(!paused, b(&ic.pause, tr("暫停", "Pause"), !paused)).clicked() {
                                actions.push(Action::ShowPause);
                            }
                            if ui.add(b(&ic.stop, tr("結束", "End"), true)).clicked() {
                                actions.push(Action::ShowEnd);
                            }
                        });
                    });
            });
    }

    // ───────────────────────────── 對話視窗 ─────────────────────────────

    fn dialog_vp(&self, title: &str, size: [f32; 2]) -> ViewportBuilder {
        let mut b = ViewportBuilder::default()
            .with_title(title)
            .with_inner_size(size);
        if let Some(r) = self.main_rect {
            b = b.with_position(r.center() - vec2(size[0], size[1]) / 2.0);
        }
        b
    }

    fn slideshow_ask_dialog(&mut self, ctx: &Context) {
        let Some(mut secs) = self.slideshow_ask else {
            return;
        };
        let vb = self
            .dialog_vp(tr("投影機模式", "Slideshow"), [300.0, 230.0])
            .with_resizable(false);
        let mut result: Option<bool> = None;
        ctx.show_viewport_immediate(ViewportId::from_hash_of("slideshow_ask"), vb, |vctx, _| {
            egui::CentralPanel::default().show(vctx, |ui| {
                ui.heading(tr("多久換下一張照片？", "Seconds per image?"));
                ui.add_space(8.0);
                for s in [3u64, 5, 8, 12] {
                    ui.radio_value(&mut secs, s, t!("{} 秒", "{} seconds", s));
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button(tr("　開始播放　", "  Start  ")).clicked() {
                        result = Some(true);
                    }
                    if ui.button(tr("　取消　", "  Cancel  ")).clicked() {
                        result = Some(false);
                    }
                });
            });
            if vctx.input(|i| i.key_pressed(Key::Enter)) {
                result = Some(true);
            }
            if vctx.input(|i| i.viewport().close_requested() || i.key_pressed(Key::Escape)) {
                result = Some(false);
            }
        });
        match result {
            Some(true) => {
                self.slideshow_ask = None;
                self.start_slideshow(ctx, secs);
            }
            Some(false) => self.slideshow_ask = None,
            None => self.slideshow_ask = Some(secs),
        }
    }

    fn file_list_dialog(&mut self, ctx: &Context) {
        if !self.show_file_list {
            return;
        }
        let vb = self.dialog_vp(tr("檔案列表", "File List"), [420.0, 640.0]);
        let mut close = false;
        let mut goto: Option<usize> = None;
        let files = &self.files;
        let index = self.index;
        let scroll = self.file_list_scroll > 0;
        let dir = files
            .get(index)
            .and_then(|p| p.parent())
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        ctx.show_viewport_immediate(file_list_id(), vb, |vctx, _| {
            vctx.memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id)
                }
            });
            egui::TopBottomPanel::top("fl_top").show(vctx, |ui| {
                ui.add_space(4.0);
                ui.label(RichText::new(&dir).small());
                ui.label(t!(
                    "共 {} 張圖片（↑↓ 切換）",
                    "{} images (↑↓ to switch)",
                    files.len()
                ));
                ui.add_space(4.0);
            });
            egui::CentralPanel::default().show(vctx, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for (i, f) in files.iter().enumerate() {
                            let r = ui.selectable_label(
                                i == index,
                                format!("{:>4}.  {}", i + 1, file_name(f)),
                            );
                            if i == index && scroll {
                                r.scroll_to_me(Some(Align::Center));
                            }
                            if r.clicked() {
                                goto = Some(i);
                            }
                        }
                    });
            });
            vctx.input(|i| {
                if i.key_pressed(Key::ArrowUp) || i.key_pressed(Key::ArrowLeft) {
                    goto = Some(index.saturating_sub(1));
                }
                if i.key_pressed(Key::ArrowDown) || i.key_pressed(Key::ArrowRight) {
                    goto = Some((index + 1).min(files.len().saturating_sub(1)));
                }
                if i.viewport().close_requested() || i.key_pressed(Key::Escape) {
                    close = true;
                }
            });
        });
        self.file_list_scroll = self.file_list_scroll.saturating_sub(1);
        if close {
            self.show_file_list = false;
        }
        if let Some(i) = goto {
            if i != self.index && self.mode.is_some() {
                self.notify(tr(
                    "請先完成或取消右邊的編輯設定",
                    "Finish or cancel the edit panel on the right first",
                ));
            } else if i != self.index && self.confirm_discard() {
                self.go_to(i);
            }
        }
    }

    fn exif_dialog(&mut self, ctx: &Context) {
        if !self.show_exif {
            return;
        }
        let vb = self.dialog_vp(tr("EXIF 資訊", "EXIF Info"), [520.0, 640.0]);
        let mut close = false;
        let name = self
            .current
            .as_ref()
            .map(|c| file_name(&c.path))
            .unwrap_or_default();
        let exif = self.current.as_ref().and_then(|c| c.exif.clone());
        ctx.show_viewport_immediate(exif_id(), vb, |vctx, _| {
            egui::TopBottomPanel::top("exif_top").show(vctx, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&name).strong());
                    if let Some(ex) = &exif {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button(tr("複製全部", "Copy all")).clicked() {
                                let text: String = ex
                                    .fields
                                    .iter()
                                    .map(|(k, v)| format!("{k}\t{v}\n"))
                                    .collect();
                                vctx.copy_text(text);
                            }
                        });
                    }
                });
                ui.add_space(4.0);
            });
            egui::CentralPanel::default().show(vctx, |ui| match &exif {
                None => {
                    ui.centered_and_justified(|ui| {
                        ui.label(tr("此圖片沒有 EXIF 資訊", "This image has no EXIF data"));
                    });
                }
                Some(ex) => {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            egui::Grid::new("exif_grid")
                                .num_columns(2)
                                .striped(true)
                                .spacing([16.0, 6.0])
                                .show(ui, |ui| {
                                    for (k, v) in &ex.fields {
                                        ui.label(RichText::new(k).strong());
                                        ui.label(v);
                                        ui.end_row();
                                    }
                                });
                        });
                }
            });
            if vctx.input(|i| i.viewport().close_requested() || i.key_pressed(Key::Escape)) {
                close = true;
            }
        });
        if close {
            self.show_exif = false;
        }
    }

    fn about_dialog(&mut self, ctx: &Context) {
        if !self.show_about {
            return;
        }
        let vb = self
            .dialog_vp(tr("關於", "About"), [420.0, 330.0])
            .with_resizable(false);
        let mut close = false;
        ctx.show_viewport_immediate(about_id(), vb, |vctx, _| {
            egui::CentralPanel::default().show(vctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(8.0);
                    ui.heading(RichText::new(APP_NAME).size(26.0).strong());
                    ui.label(RichText::new(t!("版本 v{}", "Version v{}", VERSION)).size(16.0));
                    ui.add_space(6.0);
                    ui.label(tr(
                        "快速、輕量的看圖程式（以 Rust 開發）",
                        "A fast, lightweight image viewer (written in Rust)",
                    ));
                    ui.separator();
                    ui.label("Copyright © 2026 AwayImageView. All rights reserved.");
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(tr(
                            "本軟體使用 egui / eframe、image、rfd、arboard、trash 等\n開放原始碼函式庫（MIT / Apache-2.0 授權）。",
                            "Built with open-source libraries such as egui / eframe,\nimage, rfd, arboard and trash (MIT / Apache-2.0).",
                        ))
                        .small(),
                    );
                    ui.separator();
                    ui.label(t!("目前版本：v{}", "Current version: v{}", VERSION));
                    ui.label(
                        RichText::new(tr(
                            "版本規則：主版本.次版本.修訂號，每次更新修訂號 +1",
                            "Versioning: major.minor.patch, patch +1 on every update",
                        ))
                        .small(),
                    );
                    ui.add_space(10.0);
                    if ui.button(tr("　確定　", "  OK  ")).clicked() {
                        close = true;
                    }
                });
            });
            if vctx.input(|i| {
                i.viewport().close_requested()
                    || i.key_pressed(Key::Escape)
                    || i.key_pressed(Key::Enter)
            }) {
                close = true;
            }
        });
        if close {
            self.show_about = false;
        }
    }

    fn settings_dialog(&mut self, ctx: &Context) {
        if self.settings.is_none() {
            return;
        }
        let vb = self
            .dialog_vp(tr("設定", "Settings"), [520.0, 640.0])
            .with_min_inner_size([420.0, 480.0]);
        let Some(st) = self.settings.as_mut() else {
            return;
        };
        let mut close = false;
        let mut new_lang: Option<Lang> = None;
        ctx.show_viewport_immediate(settings_id(), vb, |vctx, _| {
            egui::TopBottomPanel::bottom("settings_bottom")
                .frame(egui::Frame::side_top_panel(&vctx.style()).inner_margin(12.0))
                .show(vctx, |ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(Button::new(tr("關閉", "Close")).min_size(vec2(90.0, 30.0)))
                            .clicked()
                        {
                            close = true;
                        }
                    });
                });
            egui::CentralPanel::default().show(vctx, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        // ── 語言
                        ui.add_space(4.0);
                        ui.label(RichText::new(tr("語言", "Language")).size(18.0).strong());
                        ui.add_space(4.0);
                        let mut lang = i18n::lang();
                        ui.horizontal(|ui| {
                            ui.radio_value(&mut lang, Lang::Zh, RichText::new("中文").size(15.0));
                            ui.add_space(16.0);
                            ui.radio_value(&mut lang, Lang::En, RichText::new("English").size(15.0));
                        });
                        if lang != i18n::lang() {
                            new_lang = Some(lang);
                        }
                        ui.add_space(10.0);
                        ui.separator();

                        // ── 圖片關聯性
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(tr("圖片關聯性", "File associations"))
                                .size(18.0)
                                .strong(),
                        );
                        ui.label(
                            RichText::new(tr(
                                "勾選要用本程式開啟的圖片格式，按「套用」後會出現在檔案總管的「開啟檔案」清單。",
                                "Check the image types to open with this program. After \"Apply\" it appears in Explorer's \"Open with\" list.",
                            ))
                            .weak(),
                        );
                        ui.add_space(6.0);
                        egui::Grid::new("assoc_grid")
                            .num_columns(2)
                            .striped(true)
                            .spacing([24.0, 6.0])
                            .show(ui, |ui| {
                                for (i, ext) in ASSOC_EXTS.iter().enumerate() {
                                    ui.checkbox(&mut st.checks[i], format!(".{ext}"));
                                    let s = st.status[i];
                                    if s.is_default {
                                        ui.colored_label(
                                            Color32::from_rgb(110, 200, 120),
                                            tr("✔ 已是預設程式", "✔ Default app"),
                                        );
                                    } else if s.registered {
                                        ui.label(tr("已登記（非預設）", "Registered (not default)"));
                                    } else {
                                        ui.label(RichText::new(tr("未設定", "Not set")).weak());
                                    }
                                    ui.end_row();
                                }
                            });
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if ui.button(tr("全選", "Select all")).clicked() {
                                st.checks.iter_mut().for_each(|c| *c = true);
                            }
                            if ui.button(tr("全不選", "Select none")).clicked() {
                                st.checks.iter_mut().for_each(|c| *c = false);
                            }
                        });
                        ui.add_space(8.0);
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .add(
                                    Button::new(RichText::new(tr("套用", "Apply")).strong())
                                        .min_size(vec2(90.0, 30.0)),
                                )
                                .clicked()
                            {
                                let sel: Vec<&str> = ASSOC_EXTS
                                    .iter()
                                    .zip(&st.checks)
                                    .filter(|(_, c)| **c)
                                    .map(|(e, _)| *e)
                                    .collect();
                                st.msg = Some(match cfg::apply(&sel) {
                                    Ok(()) => (
                                        tr(
                                            "已套用。要設為預設程式，請按「設為預設程式…」。",
                                            "Applied. To make it the default app, click \"Set as default…\".",
                                        )
                                        .to_owned(),
                                        true,
                                    ),
                                    Err(e) => (t!("套用失敗：{}", "Failed: {}", e), false),
                                });
                                st.refresh();
                            }
                            if ui
                                .add(Button::new(tr("設為預設程式…", "Set as default…")).min_size(vec2(0.0, 30.0)))
                                .on_hover_text(tr(
                                    "開啟 Windows「預設應用程式」設定，選擇用 AwayImageView 開啟各種圖片",
                                    "Opens Windows Default apps, where you choose AwayImageView for each image type",
                                ))
                                .clicked()
                            {
                                let sel: Vec<&str> = ASSOC_EXTS
                                    .iter()
                                    .zip(&st.checks)
                                    .filter(|(_, c)| **c)
                                    .map(|(e, _)| *e)
                                    .collect();
                                // 先登記，Windows 設定頁才看得到本程式
                                if !st.status.iter().any(|s| s.registered) {
                                    let _ = cfg::apply(&sel);
                                    st.refresh();
                                }
                                cfg::open_default_apps_settings();
                            }
                            if ui
                                .add(Button::new(tr("移除全部關聯", "Remove all")).min_size(vec2(0.0, 30.0)))
                                .clicked()
                            {
                                st.msg = Some(match cfg::remove_all() {
                                    Ok(()) => (tr("已移除所有關聯", "All associations removed").to_owned(), true),
                                    Err(e) => (t!("移除失敗：{}", "Failed: {}", e), false),
                                });
                                st.checks.iter_mut().for_each(|c| *c = false);
                                st.refresh();
                            }
                            if ui.button(tr("重新整理", "Refresh")).clicked() {
                                st.refresh();
                            }
                        });
                        if let Some((m, ok)) = &st.msg {
                            ui.add_space(6.0);
                            let c = if *ok {
                                Color32::from_rgb(120, 200, 255)
                            } else {
                                Color32::from_rgb(255, 120, 100)
                            };
                            ui.colored_label(c, m);
                        }
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(tr(
                                "說明：Windows 10 / 11 不允許程式自行變更預設程式，需由你在 Windows 設定中確認。只會修改目前使用者的設定，不需要系統管理員權限。",
                                "Note: Windows 10 / 11 doesn't let programs change the default app by themselves; you confirm it in Windows Settings. Only the current user's settings are changed; no admin rights needed.",
                            ))
                            .small()
                            .weak(),
                        );
                    });
            });
            if vctx.input(|i| i.viewport().close_requested() || i.key_pressed(Key::Escape)) {
                close = true;
            }
        });
        if let Some(l) = new_lang {
            i18n::set_lang(l);
            if let Err(e) = cfg::save_lang(l) {
                self.notify(t!("無法儲存設定：{}", "Cannot save settings: {}", e));
            }
            self.last_title.clear();
            ctx.request_repaint();
        }
        if close {
            self.settings = None;
        }
    }

    // ───────────────────────────── 其他 ─────────────────────────────

    fn on_focus_regained(&mut self) {
        if self.slideshow.is_some() || self.mode.is_some() {
            return;
        }
        let reload = self
            .current
            .as_ref()
            .filter(|c| !c.modified)
            .map(|c| (c.path.clone(), c.mtime))
            .filter(|(p, m)| file_mtime(p) != *m)
            .map(|(p, _)| p);
        self.rescan();
        if let Some(p) = reload {
            // 檔案在外部（例如小畫家）被修改過，重新讀取
            self.cache.remove(&p);
            self.go_to(self.index);
        }
    }

    fn update_title(&mut self, ctx: &Context) {
        let title = match &self.current {
            Some(c) => format!(
                "{}{} - {APP_NAME}",
                file_name(&c.path),
                if c.modified { " *" } else { "" }
            ),
            None => APP_NAME.to_owned(),
        };
        if title != self.last_title {
            ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.last_title = title;
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.frame_count += 1;
        self.max_tex = ctx.input(|i| i.max_texture_side).max(1024);
        self.loader.max_side.store(self.max_tex, Ordering::Relaxed);
        self.ppp = ctx.pixels_per_point();
        self.main_rect = ctx.input(|i| i.viewport().outer_rect);

        self.receive_loaded(ctx);

        let focused = ctx.input(|i| i.focused);
        if focused && !self.was_focused && self.frame_count > 5 {
            self.on_focus_regained();
        }
        self.was_focused = focused;

        let dropped: Option<PathBuf> =
            ctx.input(|i| i.raw.dropped_files.iter().find_map(|f| f.path.clone()));
        if let Some(p) = dropped {
            if self.mode.is_some() {
                self.notify(tr(
                    "請先完成或取消右邊的編輯設定",
                    "Finish or cancel the edit panel on the right first",
                ));
            } else if self.confirm_discard() {
                self.open_path(&p);
            }
        }

        // 主視窗不讓按鈕保留鍵盤焦點，避免空白鍵觸發按鈕（編輯時要輸入數字或文字，除外）
        if self.mode.is_none() {
            ctx.memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id)
                }
            });
        }

        let modal = self.slideshow_ask.is_some() || self.mode.is_some();
        // 有對話視窗時，點主視窗會把對話視窗帶到最前面
        if self.slideshow_ask.is_some() && ctx.input(|i| i.pointer.any_pressed()) {
            ctx.send_viewport_cmd_to(
                ViewportId::from_hash_of("slideshow_ask"),
                ViewportCommand::Focus,
            );
        }

        let mut actions = Vec::new();
        if !modal {
            self.collect_hotkeys(ctx, &mut actions);
        }
        if self.slideshow.is_some() {
            self.slideshow_overlay(ctx, &mut actions);
        } else {
            self.toolbar(ctx, &mut actions);
            self.status_bar(ctx);
            self.mode_panels(ctx);
        }
        self.central(ctx, &mut actions);
        for a in actions {
            self.do_action(ctx, a);
        }

        self.slideshow_ask_dialog(ctx);
        self.file_list_dialog(ctx);
        self.exif_dialog(ctx);
        self.about_dialog(ctx);
        self.settings_dialog(ctx);
        self.slideshow_tick(ctx);
        self.update_title(ctx);
    }
}

// ───────────────────────────── 工具函式 ─────────────────────────────

fn file_list_id() -> ViewportId {
    ViewportId::from_hash_of("file_list")
}

fn exif_id() -> ViewportId {
    ViewportId::from_hash_of("exif")
}

fn about_id() -> ViewportId {
    ViewportId::from_hash_of("about")
}

fn settings_id() -> ViewportId {
    ViewportId::from_hash_of("settings")
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn file_mtime(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

fn is_image(p: &Path) -> bool {
    p.extension()
        .map(|e| EXTS.contains(&e.to_string_lossy().to_lowercase().as_str()))
        .unwrap_or(false)
}

fn scan_dir(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
                .map(|e| e.path())
                .filter(|p| is_image(p))
                .collect()
        })
        .unwrap_or_default();
    sort_files(&mut files);
    files
}

fn sort_files(files: &mut [PathBuf]) {
    files.sort_by(|a, b| natural_cmp(&file_name(a), &file_name(b)));
}

/// 自然排序：img2 會排在 img10 前面
fn natural_cmp(a: &str, b: &str) -> CmpOrdering {
    let mut ai = a.chars().peekable();
    let mut bi = b.chars().peekable();
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return CmpOrdering::Equal,
            (None, _) => return CmpOrdering::Less,
            (_, None) => return CmpOrdering::Greater,
            (Some(ca), Some(cb)) if ca.is_ascii_digit() && cb.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(&c) = ai.peek() {
                    if !c.is_ascii_digit() {
                        break;
                    }
                    na.push(c);
                    ai.next();
                }
                let mut nb = String::new();
                while let Some(&c) = bi.peek() {
                    if !c.is_ascii_digit() {
                        break;
                    }
                    nb.push(c);
                    bi.next();
                }
                let ta = na.trim_start_matches('0');
                let tb = nb.trim_start_matches('0');
                let ord = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if ord != CmpOrdering::Equal {
                    return ord;
                }
            }
            (Some(ca), Some(cb)) => {
                let ord = ca
                    .to_lowercase()
                    .cmp(cb.to_lowercase());
                if ord != CmpOrdering::Equal {
                    return ord;
                }
                ai.next();
                bi.next();
            }
        }
    }
}

fn human_size(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1024.0 * 1024.0 * 1024.0 {
        format!("{:.2} GB", b / 1024.0 / 1024.0 / 1024.0)
    } else if b >= 1024.0 * 1024.0 {
        format!("{:.2} MB", b / 1024.0 / 1024.0)
    } else if b >= 1024.0 {
        format!("{:.1} KB", b / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn error_box(msg: &str) {
    MessageDialog::new()
        .set_level(MessageLevel::Error)
        .set_title(APP_NAME)
        .set_description(msg)
        .set_buttons(MessageButtons::Ok)
        .show();
}

fn paint_checker(painter: &egui::Painter, rect: Rect, clip: Rect) {
    let r = rect.intersect(clip);
    if r.width() <= 0.0 || r.height() <= 0.0 {
        return;
    }
    let s = 16.0;
    painter.rect_filled(r, 0.0, Color32::from_gray(250));
    let i0 = ((r.min.x - rect.min.x) / s).floor() as i64;
    let i1 = ((r.max.x - rect.min.x) / s).ceil() as i64;
    let j0 = ((r.min.y - rect.min.y) / s).floor() as i64;
    let j1 = ((r.max.y - rect.min.y) / s).ceil() as i64;
    if (i1 - i0) * (j1 - j0) > 60_000 {
        return;
    }
    let dark = Color32::from_gray(205);
    for j in j0..j1 {
        for i in i0..i1 {
            if (i + j).rem_euclid(2) == 0 {
                let cell = Rect::from_min_size(
                    pos2(rect.min.x + i as f32 * s, rect.min.y + j as f32 * s),
                    vec2(s, s),
                )
                .intersect(r);
                painter.rect_filled(cell, 0.0, dark);
            }
        }
    }
}

/// 把接近指定顏色的像素設為透明
fn remove_colors(src: &RgbaImage, colors: &[[u8; 3]], tolerance: f32) -> RgbaImage {
    let mut out = src.clone();
    if colors.is_empty() {
        return out;
    }
    let t2 = (tolerance * tolerance) as i32;
    for p in out.pixels_mut() {
        for c in colors {
            let dr = p[0] as i32 - c[0] as i32;
            let dg = p[1] as i32 - c[1] as i32;
            let db = p[2] as i32 - c[2] as i32;
            if dr * dr + dg * dg + db * db <= t2 {
                p[3] = 0;
                break;
            }
        }
    }
    out
}

fn save_image(img: &DynamicImage, path: &Path) -> Result<(), String> {
    use image::codecs::jpeg::JpegEncoder;
    let fmt = ImageFormat::from_path(path)
        .map_err(|_| tr("不支援的副檔名", "Unsupported file extension").to_string())?;
    let is_float = matches!(
        img,
        DynamicImage::ImageRgb32F(_) | DynamicImage::ImageRgba32F(_)
    );
    match fmt {
        ImageFormat::Jpeg => {
            let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
            let mut w = std::io::BufWriter::new(file);
            let enc = JpegEncoder::new_with_quality(&mut w, 92);
            img.to_rgb8().write_with_encoder(enc).map_err(|e| e.to_string())
        }
        ImageFormat::Ico => {
            let im = if img.width() > 256 || img.height() > 256 {
                img.resize(256, 256, image::imageops::FilterType::Lanczos3)
            } else {
                img.clone()
            };
            im.to_rgba8()
                .save_with_format(path, fmt)
                .map_err(|e| e.to_string())
        }
        ImageFormat::Png | ImageFormat::Tiff if !is_float => {
            img.save_with_format(path, fmt).map_err(|e| e.to_string())
        }
        _ => {
            let r = if img.color().has_alpha() {
                DynamicImage::ImageRgba8(img.to_rgba8()).save_with_format(path, fmt)
            } else {
                DynamicImage::ImageRgb8(img.to_rgb8()).save_with_format(path, fmt)
            };
            r.map_err(|e| e.to_string())
        }
    }
}

#[cfg(windows)]
fn open_in_editor(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let wide = |s: &std::ffi::OsStr| s.encode_wide().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let verb = wide(std::ffi::OsStr::new("edit"));
    let file = wide(path.as_os_str());
    // 用系統預設的「編輯」程式開啟
    let r = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if r as isize > 32 {
        return Ok(());
    }
    // 沒有預設編輯程式時改用小畫家
    std::process::Command::new("mspaint")
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(not(windows))]
fn open_in_editor(path: &Path) -> Result<(), String> {
    std::process::Command::new("xdg-open")
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}
