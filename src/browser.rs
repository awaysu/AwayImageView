//! 瀏覽模式：用縮圖列出資料夾中的圖片。
//! 點一下縮圖在下方資訊列顯示基本資訊，連點兩下用看圖模式開啟。

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Condvar, Mutex};
use std::time::SystemTime;

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Button, Color32, Context, FontId, Key, Layout, Modifiers,
    Rect, RichText, Sense, Stroke, TextureHandle, ViewportCommand,
};
use image::ImageFormat;

use crate::app::{
    error_box, file_name, human_size, icon_img, is_image, scan_dir, spawn_self, tex_options,
    APP_NAME,
};
use crate::i18n::tr;
use crate::icons::{IconPair, Icons};
use crate::loader;

/// 縮圖產生的最大邊長
const THUMB_MAX: u32 = 256;
/// 可以選的縮圖顯示大小
const SIZES: &[f32] = &[80.0, 104.0, 128.0, 160.0, 200.0, 256.0];
const LABEL_H: f32 = 20.0;
const GAP: f32 = 10.0;
const ACCENT: Color32 = Color32::from_rgb(0, 160, 255);

struct ThumbData {
    color: egui::ColorImage,
    dims: (u32, u32),
    format: Option<ImageFormat>,
}

enum Thumb {
    Ready {
        tex: TextureHandle,
        dims: (u32, u32),
        format: Option<ImageFormat>,
    },
    Failed,
}

// ───────────────────────────── 背景產生縮圖 ─────────────────────────────

#[derive(Default)]
struct Queue {
    pending: VecDeque<PathBuf>,
    working: HashSet<PathBuf>,
}

struct Pool {
    q: Arc<(Mutex<Queue>, Condvar)>,
    rx: Receiver<(PathBuf, Result<ThumbData, String>)>,
}

impl Pool {
    fn new(ctx: Context) -> Self {
        let q: Arc<(Mutex<Queue>, Condvar)> = Arc::default();
        let (tx, rx) = channel();
        let n = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2)
            .clamp(2, 4);
        for _ in 0..n {
            let q = q.clone();
            let tx = tx.clone();
            let ctx = ctx.clone();
            std::thread::spawn(move || loop {
                let path = {
                    let mut g = q.0.lock().unwrap();
                    loop {
                        if let Some(p) = g.pending.pop_front() {
                            g.working.insert(p.clone());
                            break p;
                        }
                        g = q.1.wait(g).unwrap();
                    }
                };
                let res = make_thumb(&path);
                q.0.lock().unwrap().working.remove(&path);
                if tx.send((path, res)).is_err() {
                    break;
                }
                ctx.request_repaint();
            });
        }
        Self { q, rx }
    }

    /// 以新的順序取代等待中的工作（前面的先做；正在做的不重複）
    fn request(&self, paths: Vec<PathBuf>) {
        let mut g = self.q.0.lock().unwrap();
        let pending: VecDeque<PathBuf> =
            paths.into_iter().filter(|p| !g.working.contains(p)).collect();
        g.pending = pending;
        drop(g);
        self.q.1.notify_all();
    }
}

fn make_thumb(path: &Path) -> Result<ThumbData, String> {
    let (img, format, _) = loader::decode(path)?;
    let dims = (img.width(), img.height());
    let small = if dims.0 > THUMB_MAX || dims.1 > THUMB_MAX {
        img.thumbnail(THUMB_MAX, THUMB_MAX)
    } else {
        img
    };
    let rgba = small.to_rgba8();
    let color = egui::ColorImage::from_rgba_unmultiplied(
        [rgba.width() as usize, rgba.height() as usize],
        rgba.as_raw(),
    );
    Ok(ThumbData { color, dims, format })
}

// ───────────────────────────── 瀏覽視窗 ─────────────────────────────

/// 下方資訊列顯示的內容
struct Info {
    path: PathBuf,
    file_size: u64,
    modified: Option<SystemTime>,
    dims: Option<(u32, u32)>,
    format: Option<ImageFormat>,
    exif: Option<String>,
}

enum Act {
    OpenDir,
    ZoomIn,
    ZoomOut,
    Exit,
}

pub struct Browser {
    icons: Icons,
    pool: Pool,
    dir: PathBuf,
    files: Vec<PathBuf>,
    thumbs: HashMap<PathBuf, Thumb>,
    last_visible: Vec<PathBuf>,
    size_idx: usize,
    sel: Option<usize>,
    info: Option<Info>,
    /// 下一個畫面要捲到選取的縮圖
    scroll_to_sel: bool,
    cols: usize,
    last_title: String,
}

impl Browser {
    pub fn new(cc: &eframe::CreationContext<'_>, target: Option<PathBuf>) -> Self {
        crate::fonts::Fonts::new(&cc.egui_ctx);
        let mut b = Self {
            icons: Icons::load(&cc.egui_ctx),
            pool: Pool::new(cc.egui_ctx.clone()),
            dir: PathBuf::new(),
            files: Vec::new(),
            thumbs: HashMap::new(),
            last_visible: Vec::new(),
            size_idx: 3,
            sel: None,
            info: None,
            scroll_to_sel: false,
            cols: 1,
            last_title: String::new(),
        };
        let target = target
            .map(|p| std::path::absolute(&p).unwrap_or(p))
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default();
        b.open(&target);
        b
    }

    /// 開啟資料夾；給的是圖片檔時，開它所在的資料夾並選取它
    fn open(&mut self, target: &Path) {
        let (dir, select) = if target.is_dir() {
            (target.to_path_buf(), None)
        } else {
            (
                target.parent().map(Path::to_path_buf).unwrap_or_default(),
                Some(target.to_path_buf()),
            )
        };
        self.files = scan_dir(&dir);
        self.dir = dir;
        self.thumbs.clear();
        self.last_visible.clear();
        self.pool.request(Vec::new());
        self.sel = None;
        self.info = None;
        if let Some(s) = select {
            let s = file_name(&s).to_lowercase();
            if let Some(i) = self.files.iter().position(|f| file_name(f).to_lowercase() == s) {
                self.select(i);
            }
        }
    }

    fn select(&mut self, i: usize) {
        let Some(path) = self.files.get(i).cloned() else {
            return;
        };
        self.sel = Some(i);
        self.scroll_to_sel = true;
        let meta = std::fs::metadata(&path).ok();
        let (dims, format) = match self.thumbs.get(&path) {
            Some(Thumb::Ready { dims, format, .. }) => (Some(*dims), *format),
            _ => (
                image::image_dimensions(&path).ok(),
                ImageFormat::from_path(&path).ok(),
            ),
        };
        self.info = Some(Info {
            exif: loader::read_exif(&path).map(|e| e.summary),
            file_size: meta.as_ref().map(|m| m.len()).unwrap_or(0),
            modified: meta.and_then(|m| m.modified().ok()),
            dims,
            format,
            path,
        });
    }

    /// 用看圖模式開啟，並關掉瀏覽視窗
    fn open_viewer(&mut self, ctx: &Context, path: Option<PathBuf>) {
        let args: Vec<&std::ffi::OsStr> = path.iter().map(|p| p.as_os_str()).collect();
        match spawn_self(&args) {
            Ok(()) => ctx.send_viewport_cmd(ViewportCommand::Close),
            Err(e) => error_box(&t!("無法開啟看圖：{}", "Cannot open the viewer: {}", e)),
        }
    }

    fn receive(&mut self, ctx: &Context) {
        while let Ok((path, res)) = self.pool.rx.try_recv() {
            // 已經換到別的資料夾
            if !path.starts_with(&self.dir) {
                continue;
            }
            let t = match res {
                Ok(d) => Thumb::Ready {
                    tex: ctx.load_texture(path.to_string_lossy(), d.color, tex_options()),
                    dims: d.dims,
                    format: d.format,
                },
                Err(_) => Thumb::Failed,
            };
            // 資訊列還沒有尺寸時補上
            if let (Some(info), Thumb::Ready { dims, format, .. }) = (self.info.as_mut(), &t) {
                if info.path == path {
                    info.dims = Some(*dims);
                    info.format = info.format.or(*format);
                }
            }
            self.thumbs.insert(path, t);
        }
    }

    /// 看得到的縮圖先做，其餘的接在後面慢慢做
    fn schedule(&mut self, visible: Vec<PathBuf>) {
        if visible == self.last_visible {
            return;
        }
        let missing = |p: &&PathBuf| !self.thumbs.contains_key(*p);
        let mut order: Vec<PathBuf> = visible.iter().filter(missing).cloned().collect();
        let seen: HashSet<&PathBuf> = order.iter().collect();
        let rest: Vec<PathBuf> = self
            .files
            .iter()
            .filter(missing)
            .filter(|p| !seen.contains(p))
            .cloned()
            .collect();
        order.extend(rest);
        self.pool.request(order);
        self.last_visible = visible;
    }

    fn zoom(&mut self, d: i32) {
        let i = (self.size_idx as i32 + d).clamp(0, SIZES.len() as i32 - 1) as usize;
        if i != self.size_idx {
            self.size_idx = i;
            self.scroll_to_sel = true;
        }
    }

    fn toolbar(&self, ctx: &Context, acts: &mut Vec<Act>) {
        let ic = &self.icons;
        egui::TopBottomPanel::top("b_toolbar").show(ctx, |ui| {
            ui.add_space(3.0);
            ui.horizontal(|ui| {
                let v = ui.visuals_mut();
                v.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                v.widgets.inactive.bg_stroke = Stroke::NONE;
                ui.spacing_mut().button_padding = vec2(5.0, 5.0);
                ui.spacing_mut().item_spacing.x = 3.0;
                let mut btn = |ui: &mut egui::Ui, en: bool, icon: &IconPair, tip: &str, a: Act| {
                    if ui
                        .add_enabled(en, Button::image(icon_img(icon.tex(en), 26.0)))
                        .on_hover_text(tip)
                        .on_disabled_hover_text(tip)
                        .clicked()
                    {
                        acts.push(a);
                    }
                };
                btn(ui, true, &ic.folder_open, tr("開啟目錄", "Open folder"), Act::OpenDir);
                ui.separator();
                btn(ui, self.size_idx + 1 < SIZES.len(), &ic.zoom_in, tr("縮圖放大 (Ctrl+滾輪)", "Larger thumbnails (Ctrl+Wheel)"), Act::ZoomIn);
                btn(ui, self.size_idx > 0, &ic.zoom_out, tr("縮圖縮小 (Ctrl+滾輪)", "Smaller thumbnails (Ctrl+Wheel)"), Act::ZoomOut);
                ui.separator();
                btn(ui, true, &ic.exit, tr("離開瀏覽模式（回到看圖）", "Leave browse mode (back to the viewer)"), Act::Exit);
                ui.separator();
                ui.label(RichText::new(self.dir.display().to_string()).size(14.0));
            });
            ui.add_space(3.0);
        });
    }

    fn status_bar(&self, ctx: &Context) {
        egui::TopBottomPanel::bottom("b_status").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(t!("共 {} 張圖片", "{} images", self.files.len()));
                let Some(info) = &self.info else {
                    ui.separator();
                    ui.label(
                        RichText::new(tr(
                            "點一下縮圖顯示資訊，連點兩下用看圖開啟",
                            "Click a thumbnail for info, double-click to open it",
                        ))
                        .weak(),
                    );
                    return;
                };
                if let Some(i) = self.sel {
                    ui.separator();
                    ui.label(format!("{} / {}", i + 1, self.files.len()));
                }
                ui.separator();
                ui.label(RichText::new(file_name(&info.path)).strong());
                if let Some((w, h)) = info.dims {
                    ui.separator();
                    ui.label(t!("尺寸：{} × {} 像素", "Size: {} × {} px", w, h));
                }
                if let Some(f) = info.format {
                    ui.separator();
                    ui.label(t!("格式：{}", "Format: {}", format!("{f:?}").to_uppercase()));
                }
                ui.separator();
                ui.label(t!("檔案大小：{}", "File size: {}", human_size(info.file_size)));
                if let Some(m) = info.modified {
                    ui.separator();
                    ui.label(t!("修改日期：{}", "Modified: {}", local_time(m)));
                }
                if let Some(ex) = &info.exif {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(ex).color(Color32::from_rgb(200, 200, 160)));
                    });
                }
            });
        });
    }

    fn keys(&mut self, ctx: &Context, open: &mut Option<PathBuf>) {
        let n = self.files.len();
        if n == 0 {
            return;
        }
        let cols = self.cols.max(1) as i64;
        let mut d: i64 = 0;
        let mut home_end = None;
        ctx.input_mut(|i| {
            if i.consume_key(Modifiers::NONE, Key::ArrowLeft) {
                d = -1;
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowRight) {
                d = 1;
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                d = -cols;
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                d = cols;
            }
            if i.consume_key(Modifiers::NONE, Key::Home) {
                home_end = Some(0);
            }
            if i.consume_key(Modifiers::NONE, Key::End) {
                home_end = Some(n - 1);
            }
            if i.consume_key(Modifiers::NONE, Key::Enter) {
                if let Some(s) = self.sel {
                    *open = self.files.get(s).cloned();
                }
            }
        });
        let target = match (home_end, self.sel) {
            (Some(t), _) => Some(t),
            (None, _) if d == 0 => None,
            (None, None) => Some(0),
            (None, Some(s)) => Some((s as i64 + d).clamp(0, n as i64 - 1) as usize),
        };
        if let Some(t) = target {
            if Some(t) != self.sel {
                self.select(t);
            }
        }
    }

    fn grid(&mut self, ctx: &Context, open: &mut Option<PathBuf>) {
        let cell = SIZES[self.size_idx];
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(Color32::WHITE).inner_margin(GAP))
            .show(ctx, |ui| {
                if self.files.is_empty() {
                    ui.centered_and_justified(|ui| {
                        ui.label(
                            RichText::new(tr(
                                "此資料夾沒有圖片（按「開啟目錄」選擇其他資料夾）",
                                "No images in this folder (click \"Open folder\" to choose another)",
                            ))
                            .size(18.0)
                            .color(Color32::GRAY),
                        );
                    });
                    return;
                }
                // Ctrl + 滾輪改變縮圖大小
                if ui.rect_contains_pointer(ui.max_rect()) {
                    let zd = ui.input(|i| i.zoom_delta());
                    if zd > 1.01 {
                        self.zoom(1);
                    } else if zd < 0.99 {
                        self.zoom(-1);
                    }
                }
                let avail = ui.available_width();
                let cols = (((avail + GAP) / (cell + GAP)).floor() as usize).max(1);
                self.cols = cols;
                let rows = self.files.len().div_ceil(cols);
                let row_h = cell + LABEL_H + GAP;

                ui.spacing_mut().item_spacing = vec2(GAP, GAP);
                let mut area = egui::ScrollArea::vertical().auto_shrink([false, false]);
                if self.scroll_to_sel {
                    self.scroll_to_sel = false;
                    if let Some(s) = self.sel {
                        let y = (s / cols) as f32 * row_h;
                        let view_h = ui.available_height();
                        let off = ui
                            .ctx()
                            .data(|d| d.get_temp::<f32>(egui::Id::new("b_scroll")))
                            .unwrap_or(0.0);
                        if y < off {
                            area = area.vertical_scroll_offset(y);
                        } else if y + row_h > off + view_h {
                            area = area.vertical_scroll_offset(y + row_h - view_h);
                        }
                    }
                }
                let mut visible = Vec::new();
                let mut clicked = None;
                let out = area.show_rows(ui, cell + LABEL_H, rows, |ui, range| {
                    for r in range {
                        ui.horizontal(|ui| {
                            for c in 0..cols {
                                let i = r * cols + c;
                                let Some(path) = self.files.get(i) else { break };
                                visible.push(path.clone());
                                let (rect, resp) = ui.allocate_exact_size(
                                    vec2(cell, cell + LABEL_H),
                                    Sense::click(),
                                );
                                self.paint_cell(ui, rect, i, &resp);
                                if resp.double_clicked() {
                                    *open = Some(path.clone());
                                } else if resp.clicked() {
                                    clicked = Some(i);
                                }
                            }
                        });
                    }
                });
                ui.ctx()
                    .data_mut(|d| d.insert_temp(egui::Id::new("b_scroll"), out.state.offset.y));
                if let Some(i) = clicked {
                    self.select(i);
                    self.scroll_to_sel = false;
                }
                self.schedule(visible);
            });
    }

    fn paint_cell(&self, ui: &egui::Ui, rect: Rect, i: usize, resp: &egui::Response) {
        let p = ui.painter();
        let selected = self.sel == Some(i);
        if selected {
            p.rect_filled(rect.expand(3.0), 6.0, Color32::from_rgb(220, 238, 255));
            p.rect_stroke(rect.expand(3.0), 6.0, Stroke::new(2.0_f32, ACCENT));
        } else if resp.hovered() {
            p.rect_filled(rect.expand(3.0), 6.0, Color32::from_gray(235));
        }
        let path = &self.files[i];
        let img_area = Rect::from_min_size(rect.min, vec2(rect.width(), rect.width())).shrink(4.0);
        match self.thumbs.get(path) {
            Some(Thumb::Ready { tex, .. }) => {
                let s = tex.size_vec2();
                let k = (img_area.width() / s.x).min(img_area.height() / s.y);
                let r = Rect::from_center_size(img_area.center(), s * k);
                p.image(
                    tex.id(),
                    r,
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
            Some(Thumb::Failed) => {
                p.text(img_area.center(), Align2::CENTER_CENTER, "✖", FontId::proportional(28.0), Color32::from_rgb(200, 90, 80));
            }
            None => {
                p.rect_filled(img_area.shrink(img_area.width() * 0.2), 4.0, Color32::from_gray(238));
            }
        }
        // 檔名：一行放不下時以「…」結尾
        let mut job = egui::text::LayoutJob::simple_singleline(
            file_name(path),
            FontId::proportional(13.0),
            if selected { Color32::BLACK } else { Color32::from_gray(50) },
        );
        job.wrap = egui::text::TextWrapping {
            max_width: rect.width() - 4.0,
            max_rows: 1,
            break_anywhere: true,
            overflow_character: Some('…'),
        };
        let galley = ui.fonts(|f| f.layout_job(job));
        let pos = pos2(
            rect.center().x - galley.size().x / 2.0,
            rect.max.y - LABEL_H + (LABEL_H - galley.size().y) / 2.0,
        );
        p.galley(pos, galley, Color32::WHITE);
        resp.clone().on_hover_text(file_name(path));
    }

    fn update_title(&mut self, ctx: &Context) {
        let title = t!(
            "瀏覽模式 - {} - {}",
            "Browse - {} - {}",
            self.dir.display(),
            APP_NAME
        );
        if title != self.last_title {
            ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.last_title = title;
        }
    }
}

impl eframe::App for Browser {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.receive(ctx);
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id)
            }
        });

        // 拖曳資料夾或圖片進來：切換到那個資料夾
        let dropped = ctx.input(|i| i.raw.dropped_files.iter().find_map(|f| f.path.clone()));
        if let Some(p) = dropped {
            if p.is_dir() || is_image(&p) {
                self.open(&p);
            }
        }

        let mut acts = Vec::new();
        let mut open: Option<PathBuf> = None;
        self.toolbar(ctx, &mut acts);
        self.status_bar(ctx);
        self.keys(ctx, &mut open);
        self.grid(ctx, &mut open);

        for a in acts {
            match a {
                Act::OpenDir => {
                    let mut dlg = rfd::FileDialog::new().set_title(tr("開啟目錄", "Open Folder"));
                    if self.dir.is_dir() {
                        dlg = dlg.set_directory(&self.dir);
                    }
                    if let Some(d) = dlg.pick_folder() {
                        self.open(&d);
                    }
                }
                Act::ZoomIn => self.zoom(1),
                Act::ZoomOut => self.zoom(-1),
                Act::Exit => {
                    // 回到看圖：開選取的圖片（沒選就開第一張）
                    let p = self.sel.or(Some(0)).and_then(|i| self.files.get(i).cloned());
                    self.open_viewer(ctx, p);
                }
            }
        }
        if let Some(p) = open {
            self.open_viewer(ctx, Some(p));
        }
        self.update_title(ctx);
    }
}

// ───────────────────────────── 時間格式 ─────────────────────────────

/// 檔案修改時間，以本地時間 yyyy/mm/dd hh:mm 顯示
#[cfg(windows)]
fn local_time(t: SystemTime) -> String {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    let Ok(d) = t.duration_since(SystemTime::UNIX_EPOCH) else {
        return String::new();
    };
    // FILETIME：從 1601 年起算的 100 奈秒
    let ticks = d.as_nanos() as u64 / 100 + 116_444_736_000_000_000;
    let ft = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc: SYSTEMTIME = unsafe { std::mem::zeroed() };
    let mut local: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe {
        if FileTimeToSystemTime(&ft, &mut utc) == 0
            || SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) == 0
        {
            return String::new();
        }
    }
    format!(
        "{}/{:02}/{:02} {:02}:{:02}",
        local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute
    )
}

/// 其他系統：以 UTC 顯示
#[cfg(not(windows))]
fn local_time(t: SystemTime) -> String {
    let Ok(d) = t.duration_since(SystemTime::UNIX_EPOCH) else {
        return String::new();
    };
    let secs = d.as_secs() as i64;
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    // 從 1970-01-01 起的天數換成年月日
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year}/{month:02}/{day:02} {:02}:{:02} UTC",
        rem / 3600,
        rem % 3600 / 60
    )
}
