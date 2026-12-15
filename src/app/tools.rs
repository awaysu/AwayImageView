//! 在主視窗右邊設定區域進行的編輯：去背、更改長寬大小、裁切、調整、繪製。
//! 所有結果都只改記憶體中的圖片，存檔前不會覆蓋原檔案；套用後可用 Ctrl+Z 復原。

use std::f32::consts::FRAC_PI_4;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, vec2, Align, Align2, Button, Color32, Context, CursorIcon, FontFamily, FontId, Key,
    Layout, Modifiers, PointerButton, Pos2, Rect, RichText, Sense, Stroke, TextureHandle, Vec2,
};
use image::{DynamicImage, ImageFormat, RgbaImage};
use rfd::{MessageButtons, MessageDialog, MessageDialogResult, MessageLevel};

use super::{error_box, icon_img, remove_colors, tex_options, App, ViewMode, APP_NAME, MAX_DIM};
use crate::fonts::{blend_pixel, DrawFont};
use crate::i18n::tr;
use crate::icons::Icons;

/// (名稱, 寬, 高)；寬 = 0 代表原圖比例
const RATIOS: &[(&str, f32, f32)] = &[
    ("原圖比例", 0.0, 0.0),
    ("1 : 1", 1.0, 1.0),
    ("4 : 3", 4.0, 3.0),
    ("3 : 4", 3.0, 4.0),
    ("3 : 2", 3.0, 2.0),
    ("2 : 3", 2.0, 3.0),
    ("16 : 9", 16.0, 9.0),
    ("9 : 16", 9.0, 16.0),
    ("5 : 4", 5.0, 4.0),
    ("4 : 5", 4.0, 5.0),
];

/// 比例的顯示名稱（原圖比例依介面語言顯示）
fn ratio_name(i: usize) -> &'static str {
    let (name, rw, _) = RATIOS[i];
    if rw == 0.0 {
        tr("原圖比例", "Original")
    } else {
        name
    }
}

const ACCENT: Color32 = Color32::from_rgb(0, 160, 255);
const PANEL_WIDTH: f32 = 340.0;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum ModeKind {
    Bg,
    Resize,
    Crop,
    Adjust,
    Draw,
}

pub(super) enum Mode {
    Bg(BgState),
    Resize(ResizeState),
    Crop(CropState),
    Adjust(AdjustState),
    Draw(DrawState),
}

impl Mode {
    pub(super) fn kind(&self) -> ModeKind {
        match self {
            Mode::Bg(_) => ModeKind::Bg,
            Mode::Resize(_) => ModeKind::Resize,
            Mode::Crop(_) => ModeKind::Crop,
            Mode::Adjust(_) => ModeKind::Adjust,
            Mode::Draw(_) => ModeKind::Draw,
        }
    }

    /// 這個模式下滑鼠左鍵是給工具用的（平移改用右鍵或中鍵）
    pub(super) fn uses_left_drag(&self) -> bool {
        match self {
            Mode::Crop(_) | Mode::Draw(_) => true,
            Mode::Bg(st) => st.picking,
            _ => false,
        }
    }

    fn has_changes(&self) -> bool {
        match self {
            Mode::Bg(st) => !st.colors.is_empty(),
            Mode::Resize(st) => (st.w, st.h) != (st.base.width(), st.base.height()),
            Mode::Crop(st) => st.sel.is_some(),
            Mode::Adjust(st) => st.vals != [0.0; 3],
            Mode::Draw(st) => !st.objs.is_empty(),
        }
    }
}

pub(super) struct BgState {
    preview_src: RgbaImage,
    orig_tex: TextureHandle,
    colors: Vec<[u8; 3]>,
    tolerance: f32,
    picking: bool,
    dirty: bool,
    saved_msg: Option<String>,
}

pub(super) struct ResizeState {
    base: Arc<DynamicImage>,
    by_percent: bool,
    percent: f32,
    w: u32,
    h: u32,
    keep_ratio: bool,
    applied: (u32, u32),
    last_target: (u32, u32),
    changed_at: Instant,
}

pub(super) struct CropState {
    by_ratio: bool,
    ratio_idx: usize,
    /// 選取範圍（圖片像素座標）
    sel: Option<Rect>,
    drag: Option<CropDrag>,
}

enum CropDrag {
    New(Pos2),
    Move(Vec2),
}

pub(super) struct AdjustState {
    preview_src: RgbaImage,
    orig_tex: TextureHandle,
    /// 亮度、對比、飽和（-100 ~ 100）
    vals: [f32; 3],
    applied: [f32; 3],
}

#[derive(Clone, Copy, PartialEq)]
enum Tool {
    Select,
    Text,
    Line,
    Rect,
    Ellipse,
}

impl Tool {
    /// 拖曳產生的圖形種類（選取 / 文字不是）
    fn figure(self) -> Option<Figure> {
        match self {
            Tool::Line => Some(Figure::Line),
            Tool::Rect => Some(Figure::Rect),
            Tool::Ellipse => Some(Figure::Ellipse),
            _ => None,
        }
    }
}

/// 用線條畫的圖形：直線、空心長方形、空心圓（橢圓）
#[derive(Clone, Copy, PartialEq)]
enum Figure {
    Line,
    Rect,
    Ellipse,
}

#[derive(Clone, PartialEq)]
enum Shape {
    Text {
        pos: Pos2,
        text: String,
        size: f32,
        font: usize,
        color: Color32,
    },
    /// 直線：a、b 是兩個端點；長方形 / 圓：a、b 是外框的兩個對角
    Stroke {
        fig: Figure,
        a: Pos2,
        b: Pos2,
        width: f32,
        color: Color32,
    },
}

enum DrawDrag {
    Move { idx: usize, last: Pos2 },
    EndA(usize),
    EndB(usize),
}

#[derive(Clone, Copy)]
enum Part {
    Body,
    A,
    B,
}

pub(super) struct DrawState {
    objs: Vec<Shape>,
    sel: Option<usize>,
    tool: Tool,
    text_size: f32,
    font: usize,
    text_color: Color32,
    line_width: f32,
    line_color: Color32,
    drag: Option<DrawDrag>,
    /// 正在新增、還沒確定的物件
    creating: Option<usize>,
    /// 上一個畫面中每個物件在螢幕上的範圍（點選用）
    hit: Vec<Rect>,
    focus_text: bool,
    /// 回上一步用：已確定的狀態與歷史
    committed: Vec<Shape>,
    history: Vec<Vec<Shape>>,
}

enum Outcome {
    Apply,
    Cancel,
    Save,
}

/// 圖片像素座標 <-> 螢幕座標
struct Xf {
    rect: Rect,
    s: f32,
}

impl Xf {
    fn to_img(&self, p: Pos2) -> Pos2 {
        ((p - self.rect.min) / self.s).to_pos2()
    }
    fn to_scr(&self, q: Pos2) -> Pos2 {
        self.rect.min + q.to_vec2() * self.s
    }
}

fn confirm(msg: &str) -> bool {
    MessageDialog::new()
        .set_level(MessageLevel::Warning)
        .set_title(APP_NAME)
        .set_description(msg)
        .set_buttons(MessageButtons::YesNo)
        .show()
        == MessageDialogResult::Yes
}

impl App {
    // ───────────────────────────── 開啟 / 關閉 ─────────────────────────────

    /// 工具列「去背 ~ 繪製」：點一下開啟右邊設定區域，再點一下關閉
    pub(super) fn toggle_mode(&mut self, ctx: &Context, kind: ModeKind) {
        if self.current.is_none() {
            return;
        }
        if let Some(m) = &self.mode {
            let k = m.kind();
            if m.has_changes() && !confirm(tr(
                    "右邊的設定還沒套用，確定要放棄嗎？",
                    "The settings on the right haven't been applied. Discard them?",
                )) {
                return;
            }
            self.cancel_mode(ctx);
            if k == kind {
                return;
            }
        }
        match kind {
            ModeKind::Bg => self.open_bg(),
            ModeKind::Resize => self.open_resize(),
            ModeKind::Crop => self.open_crop(),
            ModeKind::Adjust => self.open_adjust(),
            ModeKind::Draw => self.open_draw(ctx),
        }
    }

    /// 預覽用的縮小圖
    fn preview_source(&self) -> Option<(RgbaImage, TextureHandle)> {
        let cur = self.current.as_ref()?;
        let max = self.max_tex.min(2048) as u32;
        let src = if cur.image.width().max(cur.image.height()) > max {
            cur.image
                .resize(max, max, image::imageops::FilterType::Triangle)
                .to_rgba8()
        } else {
            cur.image.to_rgba8()
        };
        Some((src, cur.texture.clone()))
    }

    fn open_bg(&mut self) {
        let Some((src, tex)) = self.preview_source() else {
            return;
        };
        self.mode = Some(Mode::Bg(BgState {
            preview_src: src,
            orig_tex: tex,
            colors: Vec::new(),
            tolerance: 30.0,
            picking: true,
            dirty: true,
            saved_msg: None,
        }));
    }

    fn open_resize(&mut self) {
        let Some(cur) = &self.current else { return };
        let (w, h) = (cur.image.width(), cur.image.height());
        self.mode = Some(Mode::Resize(ResizeState {
            base: cur.image.clone(),
            by_percent: true,
            percent: 100.0,
            w,
            h,
            keep_ratio: true,
            applied: (w, h),
            last_target: (w, h),
            changed_at: Instant::now(),
        }));
        // 即時預覽以原始大小顯示
        self.view = ViewMode::Manual;
        self.zoom = 1.0;
        self.offset = Vec2::ZERO;
    }

    fn open_crop(&mut self) {
        self.mode = Some(Mode::Crop(CropState {
            by_ratio: true,
            ratio_idx: 0,
            sel: None,
            drag: None,
        }));
        self.view = ViewMode::Auto;
        self.offset = Vec2::ZERO;
    }

    fn open_adjust(&mut self) {
        let Some((src, tex)) = self.preview_source() else {
            return;
        };
        self.mode = Some(Mode::Adjust(AdjustState {
            preview_src: src,
            orig_tex: tex,
            vals: [0.0; 3],
            applied: [0.0; 3],
        }));
    }

    fn open_draw(&mut self, ctx: &Context) {
        let Some(cur) = &self.current else { return };
        let h = cur.image.width().min(cur.image.height()) as f32;
        self.fonts.ensure_draw_fonts(ctx);
        self.mode = Some(Mode::Draw(DrawState {
            objs: Vec::new(),
            sel: None,
            tool: Tool::Text,
            text_size: (h / 12.0).round().clamp(12.0, 1000.0),
            font: 0,
            text_color: Color32::RED,
            line_width: (h / 200.0).round().clamp(2.0, 200.0),
            line_color: Color32::RED,
            drag: None,
            creating: None,
            hit: Vec::new(),
            focus_text: false,
            committed: Vec::new(),
            history: Vec::new(),
        }));
    }

    fn cancel_mode(&mut self, ctx: &Context) {
        match self.mode.take() {
            Some(Mode::Adjust(st)) => {
                if let Some(cur) = self.current.as_mut() {
                    cur.texture = st.orig_tex;
                }
            }
            Some(Mode::Bg(st)) => {
                if let Some(cur) = self.current.as_mut() {
                    cur.texture = st.orig_tex;
                }
            }
            Some(Mode::Resize(st)) => self.replace_image(ctx, st.base),
            _ => {}
        }
    }

    // ───────────────────────────── 右邊設定區域 ─────────────────────────────

    /// 各模式的右邊設定區域與下方按鈕列（要在中央畫面之前呼叫）
    pub(super) fn mode_panels(&mut self, ctx: &Context) {
        let mut outcome: Option<Outcome> = None;
        let mut resize_preview: Option<((u32, u32), Arc<DynamicImage>)> = None;
        let fonts = &self.fonts.draw;
        let icons = &self.icons;
        let (img_w, img_h) = self
            .current
            .as_ref()
            .map(|c| (c.image.width() as f32, c.image.height() as f32))
            .unwrap_or((1.0, 1.0));
        let typing = ctx.wants_keyboard_input();

        match self.mode.as_mut() {
            None => return,

            Some(Mode::Bg(st)) => {
                let has = !st.colors.is_empty();
                mode_bar(ctx, &mut outcome, tr("確定", "OK"), has, Some(has), tr("返回", "Back"), |ui| {
                    ui.label(RichText::new(tr("去背", "Remove Background")).size(16.0).strong());
                    ui.separator();
                    ui.label(
                        RichText::new(tr(
                            "「儲存」另存 PNG；「確定」回到看圖並套用去背",
                            "\"Save\" saves as PNG; \"OK\" returns to the viewer and applies the removal",
                        ))
                        .weak(),
                    );
                });
                side_panel(ctx, "bg_panel", |ui| bg_panel_ui(ui, st, icons));
                if !typing
                    && ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Z))
                    && st.colors.pop().is_some()
                {
                    st.dirty = true;
                    st.saved_msg = None;
                }
                if st.dirty {
                    st.dirty = false;
                    let img = remove_colors(&st.preview_src, &st.colors, st.tolerance);
                    if let Some(cur) = self.current.as_mut() {
                        cur.texture = ctx.load_texture("bg-preview", to_color(&img), tex_options());
                    }
                }
            }

            Some(Mode::Resize(st)) => {
                mode_bar(ctx, &mut outcome, tr("確定", "OK"), true, None, tr("取消", "Cancel"), |ui| {
                    ui.label(RichText::new(tr("更改長寬大小", "Resize")).size(16.0).strong());
                    ui.separator();
                    ui.label(
                        RichText::new(tr(
                            "左邊即時以原始大小 (100%) 顯示結果；存檔前不會覆蓋原檔案",
                            "Live preview at actual size (100%) on the left; the original file is not overwritten until you save",
                        ))
                        .weak(),
                    );
                });
                side_panel(ctx, "resize_panel", |ui| resize_panel_ui(ui, st));
                // 數值停下來 0.15 秒後才更新預覽，拖曳滑桿時不會卡
                let target = (st.w, st.h);
                if target != st.last_target {
                    st.last_target = target;
                    st.changed_at = Instant::now();
                }
                if target != st.applied {
                    let wait = Duration::from_millis(150);
                    let el = st.changed_at.elapsed();
                    if el >= wait {
                        st.applied = target;
                        resize_preview = Some((target, st.base.clone()));
                    } else {
                        ctx.request_repaint_after(wait - el);
                    }
                }
                if !typing && ctx.input(|i| i.key_pressed(Key::Escape)) {
                    outcome = Some(Outcome::Cancel);
                }
            }

            Some(Mode::Crop(st)) => {
                mode_bar(
                    ctx,
                    &mut outcome,
                    tr("完成裁切", "Crop"),
                    st.sel.is_some(),
                    None,
                    tr("取消", "Cancel"),
                    |ui| {
                        ui.label(RichText::new(tr("裁切", "Crop")).size(16.0).strong());
                        ui.separator();
                        ui.label(
                            RichText::new(tr(
                                "在左邊圖片上按住左鍵拖曳選取範圍｜Enter 完成、Esc 取消",
                                "Drag with the left mouse button on the image to select | Enter to crop, Esc to cancel",
                            ))
                            .weak(),
                        );
                    },
                );
                side_panel(ctx, "crop_panel", |ui| crop_panel_ui(ui, st, img_w, img_h));
                if !typing {
                    ctx.input(|i| {
                        if i.key_pressed(Key::Enter) && st.sel.is_some() {
                            outcome = Some(Outcome::Apply);
                        }
                        if i.key_pressed(Key::Escape) {
                            outcome = Some(Outcome::Cancel);
                        }
                    });
                }
            }

            Some(Mode::Adjust(st)) => {
                mode_bar(ctx, &mut outcome, tr("確定", "OK"), true, None, tr("取消", "Cancel"), |ui| {
                    ui.label(RichText::new(tr("調整", "Adjust")).size(16.0).strong());
                    ui.separator();
                    ui.label(
                        RichText::new(tr(
                            "結果即時顯示；按「確定」後套用到圖片，存檔前不會覆蓋原檔案",
                            "Changes preview live; press \"OK\" to apply. The original file is not overwritten until you save",
                        ))
                        .weak(),
                    );
                });
                side_panel(ctx, "adjust_panel", |ui| {
                    header(
                        ui,
                        tr("調整", "Adjust"),
                        tr("拖曳滑桿或直接輸入數字", "Drag the sliders or type a number"),
                    );
                    ui.spacing_mut().slider_width = 200.0;
                    for (i, name) in [
                        tr("亮度", "Brightness"),
                        tr("對比", "Contrast"),
                        tr("飽和", "Saturation"),
                    ]
                    .iter()
                    .enumerate()
                    {
                        ui.label(RichText::new(*name).size(16.0));
                        ui.add(
                            egui::Slider::new(&mut st.vals[i], -100.0..=100.0)
                                .step_by(1.0)
                                .fixed_decimals(0),
                        );
                        ui.add_space(12.0);
                    }
                    if ui.add(Button::new(tr("重設", "Reset")).min_size(vec2(90.0, 30.0))).clicked() {
                        st.vals = [0.0; 3];
                    }
                });
                if st.vals != st.applied {
                    st.applied = st.vals;
                    let img = adjust_rgba(&st.preview_src, st.vals);
                    if let Some(cur) = self.current.as_mut() {
                        cur.texture =
                            ctx.load_texture("adjust-preview", to_color(&img), tex_options());
                    }
                }
            }

            Some(Mode::Draw(st)) => {
                // 沒有在操作時，把變更記錄成一個「回上一步」的步驟
                let busy = ctx.input(|i| i.pointer.any_down())
                    || typing
                    || st.creating.is_some()
                    || st.drag.is_some();
                if !busy && st.objs != st.committed {
                    let prev = std::mem::replace(&mut st.committed, st.objs.clone());
                    st.history.push(prev);
                }
                mode_bar(ctx, &mut outcome, tr("完成", "Done"), true, None, tr("取消", "Cancel"), |ui| {
                    ui.label(RichText::new(tr("繪製", "Draw")).size(16.0).strong());
                    ui.separator();
                    ui.label(
                        RichText::new(tr(
                            "按「完成」前文字與直線都是物件，可點選調整；完成後才會畫到圖片上",
                            "Text and lines stay editable objects until you press \"Done\", then they are drawn onto the image",
                        ))
                        .weak(),
                    );
                });
                side_panel(ctx, "draw_panel", |ui| draw_panel_ui(ui, st, fonts, icons));
                if !typing {
                    ctx.input_mut(|i| {
                        if i.consume_key(Modifiers::COMMAND, Key::Z) {
                            draw_undo(st);
                        }
                        if i.key_pressed(Key::Delete) && st.creating.is_none() {
                            if let Some(idx) = st.sel.take() {
                                st.objs.remove(idx);
                                st.hit.clear();
                                st.drag = None;
                            }
                        }
                        if i.key_pressed(Key::Escape) && st.creating.is_none() {
                            st.sel = None;
                        }
                    });
                }
            }
        }

        if let Some((target, base)) = resize_preview {
            let preview = if target == (base.width(), base.height()) {
                base
            } else {
                Arc::new(base.resize_exact(
                    target.0,
                    target.1,
                    image::imageops::FilterType::Triangle,
                ))
            };
            self.replace_image(ctx, preview);
        }

        match outcome {
            Some(Outcome::Apply) => self.apply_mode(ctx),
            Some(Outcome::Cancel) => self.cancel_mode(ctx),
            Some(Outcome::Save) => self.save_bg(),
            None => {}
        }
    }

    fn save_bg(&mut self) {
        let Some(Mode::Bg(st)) = &self.mode else { return };
        let Some(cur) = &self.current else { return };
        let stem = cur
            .path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "image".into());
        let mut dlg = rfd::FileDialog::new()
            .set_title(tr("儲存去背圖片 (PNG)", "Save background-removed image (PNG)"))
            .add_filter("PNG (*.png)", &["png"])
            .set_file_name(t!("{}_去背.png", "{}_nobg.png", stem));
        if let Some(dir) = cur.path.parent() {
            dlg = dlg.set_directory(dir);
        }
        let Some(mut out) = dlg.save_file() else {
            return;
        };
        out.set_extension("png");
        let full = remove_colors(&cur.image.to_rgba8(), &st.colors, st.tolerance);
        match full.save_with_format(&out, ImageFormat::Png) {
            Ok(()) => {
                if let Some(Mode::Bg(st)) = self.mode.as_mut() {
                    st.saved_msg = Some(t!("已儲存：{}", "Saved: {}", out.display()));
                }
                self.notify(t!(
                    "去背圖片已儲存：{}",
                    "Background-removed image saved: {}",
                    out.display()
                ));
            }
            Err(e) => error_box(&t!("儲存失敗：{}", "Save failed: {}", e)),
        }
    }

    fn apply_mode(&mut self, ctx: &Context) {
        let Some(mode) = self.mode.take() else { return };
        let Some(cur) = &self.current else { return };
        let (w, h) = (cur.image.width(), cur.image.height());
        match mode {
            Mode::Bg(st) => {
                let full = remove_colors(&cur.image.to_rgba8(), &st.colors, st.tolerance);
                self.modify(ctx, move |_| DynamicImage::ImageRgba8(full));
                self.notify(tr(
                    "已套用去背（尚未存檔，可 Ctrl+Z 復原）",
                    "Background removed (not saved yet; Ctrl+Z to undo)",
                ));
            }
            Mode::Resize(st) => {
                let target = (st.w, st.h);
                self.replace_image(ctx, st.base.clone());
                if target != (st.base.width(), st.base.height()) {
                    self.modify(ctx, |img| {
                        img.resize_exact(
                            target.0,
                            target.1,
                            image::imageops::FilterType::Lanczos3,
                        )
                    });
                    self.view = ViewMode::Manual;
                    self.zoom = 1.0;
                    self.notify(tr(
                        "已更改大小（尚未存檔，可 Ctrl+Z 復原）",
                        "Image resized (not saved yet; Ctrl+Z to undo)",
                    ));
                }
            }
            Mode::Crop(st) => {
                let Some(sel) = st.sel else { return };
                let x0 = (sel.min.x.round().max(0.0) as u32).min(w - 1);
                let y0 = (sel.min.y.round().max(0.0) as u32).min(h - 1);
                let x1 = (sel.max.x.round() as u32).clamp(x0 + 1, w);
                let y1 = (sel.max.y.round() as u32).clamp(y0 + 1, h);
                self.modify(ctx, |img| img.crop_imm(x0, y0, x1 - x0, y1 - y0));
                self.view = ViewMode::Auto;
                self.offset = Vec2::ZERO;
                self.notify(tr(
                    "已裁切（尚未存檔，可 Ctrl+Z 復原）",
                    "Image cropped (not saved yet; Ctrl+Z to undo)",
                ));
            }
            Mode::Adjust(st) => {
                if st.vals == [0.0; 3] {
                    if let Some(cur) = self.current.as_mut() {
                        cur.texture = st.orig_tex;
                    }
                    return;
                }
                let v = st.vals;
                self.modify(ctx, move |img| {
                    DynamicImage::ImageRgba8(adjust_rgba(&img.to_rgba8(), v))
                });
                self.notify(tr(
                    "已套用調整（尚未存檔，可 Ctrl+Z 復原）",
                    "Adjustments applied (not saved yet; Ctrl+Z to undo)",
                ));
            }
            Mode::Draw(st) => {
                if st.objs.is_empty() {
                    return;
                }
                let mut rgba = cur.image.to_rgba8();
                for o in &st.objs {
                    match o {
                        Shape::Text {
                            pos,
                            text,
                            size,
                            font,
                            color,
                        } => self.fonts.rasterize_text(
                            &mut rgba,
                            *font,
                            text,
                            (pos.x, pos.y),
                            *size,
                            color.to_srgba_unmultiplied(),
                        ),
                        Shape::Stroke {
                            fig,
                            a,
                            b,
                            width,
                            color,
                        } => {
                            let c = color.to_srgba_unmultiplied();
                            match fig {
                                Figure::Line => raster_line(&mut rgba, *a, *b, *width, c),
                                Figure::Rect => raster_rect(&mut rgba, *a, *b, *width, c),
                                Figure::Ellipse => raster_ellipse(&mut rgba, *a, *b, *width, c),
                            }
                        }
                    }
                }
                self.modify(ctx, move |_| DynamicImage::ImageRgba8(rgba));
                self.notify(tr(
                    "已將繪製的物件畫到圖片上（尚未存檔，可 Ctrl+Z 復原）",
                    "Objects drawn onto the image (not saved yet; Ctrl+Z to undo)",
                ));
            }
        }
    }

    // ───────────────────────────── 畫布互動 ─────────────────────────────

    /// 在主畫面圖片上處理去背 / 裁切 / 繪製的滑鼠操作與顯示
    pub(super) fn mode_canvas(
        &mut self,
        ui: &egui::Ui,
        resp: &egui::Response,
        painter: &egui::Painter,
        img_rect: Rect,
        size: Vec2,
    ) {
        let xf = Xf {
            rect: img_rect,
            s: img_rect.width() / size.x,
        };
        let fonts = &self.fonts.draw;
        match self.mode.as_mut() {
            Some(Mode::Bg(st)) => bg_canvas(st, ui, resp, painter, &xf, size),
            Some(Mode::Crop(st)) => {
                let ratio = crop_ratio(st, size.x, size.y);
                crop_canvas(st, ratio, ui, resp, painter, &xf, size)
            }
            Some(Mode::Draw(st)) => draw_canvas(st, fonts, ui, resp, painter, &xf),
            _ => {}
        }
        // 讓右邊設定區域立刻反映畫布上的變化
        if resp.clicked()
            || resp.drag_started()
            || resp.dragged()
            || resp.drag_stopped()
            || resp.secondary_clicked()
        {
            ui.ctx().request_repaint();
        }
    }
}

fn to_color(img: &RgbaImage) -> egui::ColorImage {
    egui::ColorImage::from_rgba_unmultiplied(
        [img.width() as usize, img.height() as usize],
        img.as_raw(),
    )
}

// ───────────────────────────── 共用 UI ─────────────────────────────

fn side_panel(ctx: &Context, id: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::SidePanel::right(id.to_owned())
        .exact_width(PANEL_WIDTH)
        .resizable(false)
        .frame(egui::Frame::side_top_panel(&ctx.style()).inner_margin(18.0))
        .show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, add);
        });
}

fn header(ui: &mut egui::Ui, title: &str, sub: &str) {
    ui.label(RichText::new(title).size(22.0).strong());
    ui.label(RichText::new(sub).weak());
    ui.add_space(6.0);
    ui.separator();
    ui.add_space(6.0);
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(8.0);
    ui.label(RichText::new(title).size(15.0).strong());
    ui.add_space(2.0);
}

/// 下方的「說明 …… 取消 /（儲存）/ 確定」列
fn mode_bar(
    ctx: &Context,
    outcome: &mut Option<Outcome>,
    ok_label: &str,
    ok_enabled: bool,
    save: Option<bool>,
    cancel_label: &str,
    info: impl FnOnce(&mut egui::Ui),
) {
    egui::TopBottomPanel::bottom("mode_bar")
        .frame(
            egui::Frame::side_top_panel(&ctx.style())
                .inner_margin(egui::Margin::symmetric(14.0, 8.0)),
        )
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                info(ui);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add_enabled(
                            ok_enabled,
                            Button::new(RichText::new(ok_label).size(16.0).strong())
                                .min_size(vec2(110.0, 34.0)),
                        )
                        .clicked()
                    {
                        *outcome = Some(Outcome::Apply);
                    }
                    if let Some(en) = save {
                        if ui
                            .add_enabled(
                                en,
                                Button::new(RichText::new(tr("儲存", "Save")).size(16.0))
                                    .min_size(vec2(100.0, 34.0)),
                            )
                            .clicked()
                        {
                            *outcome = Some(Outcome::Save);
                        }
                    }
                    if ui
                        .add(Button::new(RichText::new(cancel_label).size(16.0)).min_size(vec2(90.0, 34.0)))
                        .clicked()
                    {
                        *outcome = Some(Outcome::Cancel);
                    }
                });
            });
        });
}

fn icon_button(icons_tex: &TextureHandle, label: &str) -> Button<'static> {
    Button::image_and_text(icon_img(icons_tex, 22.0), RichText::new(label).size(15.0))
        .min_size(vec2(0.0, 32.0))
}

// ───────────────────────────── 去背 ─────────────────────────────

fn bg_panel_ui(ui: &mut egui::Ui, st: &mut BgState, icons: &Icons) {
    header(
        ui,
        tr("去背", "Remove Background"),
        tr(
            "用點滴在左邊圖片上點選要去除的背景顏色",
            "Use the eyedropper to click the background colors to remove on the image",
        ),
    );
    ui.horizontal(|ui| {
        if ui
            .add(icon_button(icons.eyedropper.tex(true), tr("點滴", "Eyedropper")).selected(st.picking))
            .on_hover_text(tr(
                "開啟後，在左邊圖片上點選要去背的顏色",
                "When on, click a color on the image to remove it",
            ))
            .clicked()
        {
            st.picking = !st.picking;
        }
        let can = !st.colors.is_empty();
        if ui
            .add_enabled(can, icon_button(icons.undo.tex(can), tr("回上一步", "Undo")))
            .on_hover_text(tr("取消最後一次選的顏色 (Ctrl+Z)", "Remove the last picked color (Ctrl+Z)"))
            .clicked()
        {
            st.colors.pop();
            st.dirty = true;
            st.saved_msg = None;
        }
    });

    section(ui, tr("容許度", "Tolerance"));
    ui.spacing_mut().slider_width = 200.0;
    if ui
        .add(
            egui::Slider::new(&mut st.tolerance, 0.0..=160.0)
                .step_by(1.0)
                .fixed_decimals(0),
        )
        .changed()
    {
        st.dirty = true;
    }

    section(ui, tr("已選顏色", "Selected colors"));
    if st.colors.is_empty() {
        ui.label(RichText::new(tr("（尚未選取）", "(none yet)")).weak());
    } else {
        ui.horizontal_wrapped(|ui| {
            for c in &st.colors {
                let (r, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
                ui.painter()
                    .rect_filled(r, 3.0, Color32::from_rgb(c[0], c[1], c[2]));
                ui.painter()
                    .rect_stroke(r, 3.0, Stroke::new(1.0_f32, Color32::GRAY));
            }
        });
        if ui.button(tr("清除全部", "Clear all")).clicked() {
            st.colors.clear();
            st.dirty = true;
            st.saved_msg = None;
        }
    }

    ui.add_space(12.0);
    ui.separator();
    ui.label(
        RichText::new(tr(
            "•「儲存」另存為 PNG 檔（保留透明背景）\n•「確定」回到看圖並套用去背\n• 存檔前不會覆蓋原檔案\n• 右鍵拖曳平移圖片，Ctrl+滾輪縮放",
            "• \"Save\" saves as a PNG file (keeps transparency)\n• \"OK\" returns to the viewer and applies the removal\n• The original file is not overwritten until you save\n• Right-drag to pan, Ctrl+wheel to zoom",
        ))
        .weak(),
    );
    if let Some(m) = &st.saved_msg {
        ui.add_space(8.0);
        ui.colored_label(Color32::from_rgb(120, 200, 255), m);
    }
}

fn bg_canvas(
    st: &mut BgState,
    ui: &egui::Ui,
    resp: &egui::Response,
    painter: &egui::Painter,
    xf: &Xf,
    size: Vec2,
) {
    if !st.picking {
        return;
    }
    let (pw, ph) = (st.preview_src.width() as f32, st.preview_src.height() as f32);
    let k = pw / size.x;
    let to_px = |p: Pos2| -> (u32, u32) {
        let q = xf.to_img(p);
        (
            (q.x * k).clamp(0.0, pw - 1.0) as u32,
            (q.y * k).clamp(0.0, ph - 1.0) as u32,
        )
    };
    if let Some(p) = resp.hover_pos().filter(|p| xf.rect.contains(*p)) {
        ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        let (x, y) = to_px(p);
        let px = st.preview_src.get_pixel(x, y);
        let sw = Rect::from_min_size(p + vec2(16.0, 16.0), vec2(26.0, 26.0));
        painter.rect_filled(sw, 4.0, Color32::from_rgb(px[0], px[1], px[2]));
        painter.rect_stroke(sw, 4.0, Stroke::new(2.0_f32, Color32::WHITE));
    }
    if resp.clicked_by(PointerButton::Primary) {
        if let Some(p) = resp.interact_pointer_pos().filter(|p| xf.rect.contains(*p)) {
            let (x, y) = to_px(p);
            let px = st.preview_src.get_pixel(x, y);
            let c = [px[0], px[1], px[2]];
            if !st.colors.contains(&c) {
                st.colors.push(c);
                st.dirty = true;
                st.saved_msg = None;
            }
        }
    }
}

// ───────────────────────────── 更改長寬大小 ─────────────────────────────

fn resize_panel_ui(ui: &mut egui::Ui, st: &mut ResizeState) {
    let (bw, bh) = (st.base.width(), st.base.height());
    header(
        ui,
        tr("更改長寬大小", "Resize"),
        &t!("原始大小　{} × {} 像素", "Original size: {} × {} px", bw, bh),
    );

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for (val, label) in [
            (true, tr("依百分比", "By percentage")),
            (false, tr("依像素", "By pixels")),
        ] {
            if ui
                .add_sized(
                    [(PANEL_WIDTH - 40.0) / 2.0, 36.0],
                    egui::SelectableLabel::new(st.by_percent == val, RichText::new(label).size(16.0)),
                )
                .clicked()
            {
                st.by_percent = val;
            }
        }
    });
    ui.add_space(8.0);

    if st.by_percent {
        section(ui, tr("比例", "Scale"));
        ui.spacing_mut().slider_width = 200.0;
        ui.add(
            egui::Slider::new(&mut st.percent, 1.0..=1000.0)
                .logarithmic(true)
                .step_by(1.0)
                .fixed_decimals(0)
                .suffix(" %"),
        );
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            for p in [25.0f32, 50.0, 75.0, 100.0, 150.0, 200.0] {
                if ui
                    .add(egui::SelectableLabel::new(
                        (st.percent - p).abs() < 0.05,
                        RichText::new(format!("{p}%")).size(15.0),
                    ))
                    .clicked()
                {
                    st.percent = p;
                }
            }
        });
        let p = st.percent as f64 / 100.0;
        st.w = ((bw as f64 * p).round() as u32).clamp(1, MAX_DIM);
        st.h = ((bh as f64 * p).round() as u32).clamp(1, MAX_DIM);
    } else {
        section(ui, tr("像素", "Pixels"));
        let (ow, oh) = (st.w, st.h);
        egui::Grid::new("resize_px")
            .num_columns(3)
            .spacing([12.0, 10.0])
            .show(ui, |ui| {
                ui.label(RichText::new(tr("寬度", "Width")).size(15.0));
                ui.add_sized([150.0, 32.0], egui::DragValue::new(&mut st.w).range(1..=MAX_DIM));
                ui.label(tr("像素", "px"));
                ui.end_row();
                ui.label(RichText::new(tr("高度", "Height")).size(15.0));
                ui.add_sized([150.0, 32.0], egui::DragValue::new(&mut st.h).range(1..=MAX_DIM));
                ui.label(tr("像素", "px"));
                ui.end_row();
            });
        if st.keep_ratio {
            if st.w != ow {
                st.h = ((st.w as f64 * bh as f64 / bw as f64).round() as u32).clamp(1, MAX_DIM);
            } else if st.h != oh {
                st.w = ((st.h as f64 * bw as f64 / bh as f64).round() as u32).clamp(1, MAX_DIM);
            }
        }
        ui.checkbox(&mut st.keep_ratio, RichText::new(tr("維持長寬比", "Keep aspect ratio")).size(15.0));
        st.percent = (st.w as f32 / bw as f32 * 100.0).clamp(1.0, 1000.0);
    }

    ui.add_space(12.0);
    egui::Frame::none()
        .fill(ACCENT.gamma_multiply(0.12))
        .stroke(Stroke::new(1.0_f32, ACCENT.gamma_multiply(0.6)))
        .inner_margin(14.0)
        .rounding(8.0)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new(tr("新的大小", "New size")).size(14.0).weak());
            ui.label(
                RichText::new(t!("{} × {} 像素", "{} × {} px", st.w, st.h))
                    .size(24.0)
                    .strong()
                    .color(ACCENT),
            );
            ui.label(
                RichText::new(t!(
                    "{} × {}　→　{} × {}（{:.0}%）",
                    "{} × {}  →  {} × {} ({:.0}%)",
                    bw,
                    bh,
                    st.w,
                    st.h,
                    st.w as f32 / bw as f32 * 100.0
                ))
                .weak(),
            );
        });
}

// ───────────────────────────── 裁切 ─────────────────────────────

fn crop_ratio(st: &CropState, w: f32, h: f32) -> Option<f32> {
    if !st.by_ratio {
        return None;
    }
    let (_, rw, rh) = RATIOS[st.ratio_idx];
    Some(if rw == 0.0 { w / h } else { rw / rh })
}

/// 依比例取最大、置中的範圍（沒有比例就是整張）
fn full_rect(ratio: Option<f32>, w: f32, h: f32) -> Rect {
    let (mut cw, mut ch) = (w, h);
    if let Some(r) = ratio {
        if w / h > r {
            cw = h * r;
        } else {
            ch = w / r;
        }
    }
    Rect::from_center_size(Pos2::new(w / 2.0, h / 2.0), vec2(cw, ch))
}

/// 比例改變時，把現有選取範圍調整成新比例（面積與中心大致不變）
fn refit(sel: Rect, ratio: Option<f32>, w: f32, h: f32) -> Rect {
    let Some(r) = ratio else { return sel };
    let area = sel.width() * sel.height();
    let mut nw = (area * r).sqrt();
    let mut nh = nw / r;
    let k = (w / nw).min(h / nh).min(1.0);
    nw *= k;
    nh *= k;
    let mut c = sel.center();
    c.x = c.x.clamp(nw / 2.0, w - nw / 2.0);
    c.y = c.y.clamp(nh / 2.0, h - nh / 2.0);
    Rect::from_center_size(c, vec2(nw, nh))
}

fn crop_panel_ui(ui: &mut egui::Ui, st: &mut CropState, w: f32, h: f32) {
    header(
        ui,
        tr("裁切", "Crop"),
        tr(
            "在左邊圖片上按住滑鼠左鍵拖曳選取範圍",
            "Drag with the left mouse button on the image to select an area",
        ),
    );

    section(ui, tr("裁切方式", "Crop mode"));
    let before = (st.by_ratio, st.ratio_idx);
    ui.radio_value(&mut st.by_ratio, true, RichText::new(tr("按照比例", "Fixed ratio")).size(15.0));
    ui.add_enabled_ui(st.by_ratio, |ui| {
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            egui::ComboBox::from_id_salt("crop_ratio")
                .selected_text(ratio_name(st.ratio_idx))
                .width(160.0)
                .show_ui(ui, |ui| {
                    for i in 0..RATIOS.len() {
                        ui.selectable_value(&mut st.ratio_idx, i, ratio_name(i));
                    }
                });
        });
    });
    ui.radio_value(
        &mut st.by_ratio,
        false,
        RichText::new(tr("自訂（自由拖曳）", "Free (drag freely)")).size(15.0),
    );
    if (st.by_ratio, st.ratio_idx) != before {
        let ratio = crop_ratio(st, w, h);
        st.sel = st.sel.map(|s| refit(s, ratio, w, h));
    }

    section(ui, tr("選取範圍", "Selection"));
    match st.sel {
        Some(r) => {
            ui.label(
                RichText::new(t!(
                    "{} × {} 像素",
                    "{} × {} px",
                    r.width().round(),
                    r.height().round()
                ))
                .size(20.0)
                .strong()
                .color(ACCENT),
            );
            ui.label(
                RichText::new(t!(
                    "起點 ({}, {})",
                    "Origin ({}, {})",
                    r.min.x.round(),
                    r.min.y.round()
                ))
                .weak(),
            );
        }
        None => {
            ui.label(RichText::new(tr("（尚未選取）", "(nothing selected)")).weak());
        }
    }
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        if ui
            .add(Button::new(tr("全選", "Select all")).min_size(vec2(90.0, 30.0)))
            .clicked()
        {
            st.sel = Some(full_rect(crop_ratio(st, w, h), w, h));
        }
        if ui
            .add_enabled(
                st.sel.is_some(),
                Button::new(tr("清除選取", "Clear selection")).min_size(vec2(90.0, 30.0)),
            )
            .clicked()
        {
            st.sel = None;
        }
    });

    ui.add_space(12.0);
    ui.separator();
    ui.label(
        RichText::new(tr(
            "• 拖曳選取框內部可以移動\n• 右鍵拖曳平移圖片，Ctrl+滾輪縮放\n• Enter 完成裁切、Esc 取消",
            "• Drag inside the selection to move it\n• Right-drag to pan, Ctrl+wheel to zoom\n• Enter to crop, Esc to cancel",
        ))
        .weak(),
    );
}

fn crop_canvas(
    st: &mut CropState,
    ratio: Option<f32>,
    ui: &egui::Ui,
    resp: &egui::Response,
    painter: &egui::Painter,
    xf: &Xf,
    size: Vec2,
) {
    let clamp_img = |p: Pos2| Pos2::new(p.x.clamp(0.0, size.x), p.y.clamp(0.0, size.y));

    if resp.drag_started_by(PointerButton::Primary) {
        if let Some(o) = ui.input(|i| i.pointer.press_origin()) {
            let io = xf.to_img(o);
            st.drag = match st.sel.filter(|s| s.contains(io)) {
                Some(sel) => Some(CropDrag::Move(io - sel.min)),
                None => Some(CropDrag::New(clamp_img(io))),
            };
        }
    }
    if resp.dragged_by(PointerButton::Primary) {
        if let (Some(d), Some(p)) = (&st.drag, resp.interact_pointer_pos()) {
            let ip = xf.to_img(p);
            match d {
                CropDrag::New(o) => st.sel = Some(constrained_rect(*o, ip, ratio, size)),
                CropDrag::Move(off) => {
                    if let Some(sel) = st.sel {
                        let mut min = ip - *off;
                        min.x = min.x.clamp(0.0, size.x - sel.width());
                        min.y = min.y.clamp(0.0, size.y - sel.height());
                        st.sel = Some(Rect::from_min_size(min, sel.size()));
                    }
                }
            }
        }
    }
    if resp.drag_stopped() {
        st.drag = None;
        if st.sel.is_some_and(|s| s.width() < 2.0 || s.height() < 2.0) {
            st.sel = None;
        }
    }

    if let Some(h) = resp.hover_pos() {
        let inside = st.sel.is_some_and(|s| s.contains(xf.to_img(h)));
        ui.ctx().set_cursor_icon(if inside {
            CursorIcon::Move
        } else {
            CursorIcon::Crosshair
        });
    }

    let view = painter.clip_rect();
    let dim = Color32::from_black_alpha(150);
    match st.sel {
        Some(sel) => {
            let r = Rect::from_min_max(xf.to_scr(sel.min), xf.to_scr(sel.max));
            let img = xf.rect;
            // 選取框外變暗
            for part in [
                Rect::from_min_max(img.min, egui::pos2(img.max.x, r.min.y)),
                Rect::from_min_max(egui::pos2(img.min.x, r.max.y), img.max),
                Rect::from_min_max(egui::pos2(img.min.x, r.min.y), egui::pos2(r.min.x, r.max.y)),
                Rect::from_min_max(egui::pos2(r.max.x, r.min.y), egui::pos2(img.max.x, r.max.y)),
            ] {
                let part = part.intersect(view);
                if part.width() > 0.0 && part.height() > 0.0 {
                    painter.rect_filled(part, 0.0, dim);
                }
            }
            // 三分線
            let thin = Stroke::new(1.0_f32, Color32::from_white_alpha(110));
            for k in 1..3 {
                let t = k as f32 / 3.0;
                let x = r.min.x + r.width() * t;
                let y = r.min.y + r.height() * t;
                painter.line_segment([egui::pos2(x, r.min.y), egui::pos2(x, r.max.y)], thin);
                painter.line_segment([egui::pos2(r.min.x, y), egui::pos2(r.max.x, y)], thin);
            }
            painter.rect_stroke(r, 0.0, Stroke::new(2.0_f32, Color32::WHITE));
            let label = format!("{} × {}", sel.width().round(), sel.height().round());
            let pos = egui::pos2(r.min.x, (r.min.y - 6.0).max(view.min.y + 18.0)) + vec2(6.0, -2.0);
            let galley_rect = painter.text(
                pos,
                Align2::LEFT_BOTTOM,
                &label,
                FontId::proportional(14.0),
                Color32::WHITE,
            );
            painter.rect_filled(galley_rect.expand(3.0), 3.0, Color32::from_black_alpha(160));
            painter.text(
                pos,
                Align2::LEFT_BOTTOM,
                label,
                FontId::proportional(14.0),
                Color32::WHITE,
            );
        }
        None => {
            painter.rect_filled(xf.rect.intersect(view), 0.0, Color32::from_black_alpha(60));
        }
    }
}

/// 由起點與目前點算出選取框，套用比例並限制在圖片內
fn constrained_rect(o: Pos2, p: Pos2, ratio: Option<f32>, size: Vec2) -> Rect {
    let dx = p.x - o.x;
    let dy = p.y - o.y;
    let maxw = if dx >= 0.0 { size.x - o.x } else { o.x };
    let maxh = if dy >= 0.0 { size.y - o.y } else { o.y };
    let mut w = dx.abs().min(maxw);
    let mut h = dy.abs().min(maxh);
    if let Some(r) = ratio {
        let (mut rw, mut rh) = (dx.abs(), dy.abs());
        if rh == 0.0 || rw / rh > r {
            rw = rh * r;
        } else {
            rh = rw / r;
        }
        if rw > maxw {
            rw = maxw;
            rh = rw / r;
        }
        if rh > maxh {
            rh = maxh;
            rw = rh * r;
        }
        w = rw;
        h = rh;
    }
    let x0 = if dx >= 0.0 { o.x } else { o.x - w };
    let y0 = if dy >= 0.0 { o.y } else { o.y - h };
    Rect::from_min_size(Pos2::new(x0, y0), vec2(w, h))
}

// ───────────────────────────── 調整 ─────────────────────────────

/// 亮度 / 對比 / 飽和（各 -100 ~ 100）
fn adjust_rgba(src: &RgbaImage, v: [f32; 3]) -> RgbaImage {
    let bright = v[0] / 100.0 * 128.0;
    let c = (v[1] + 100.0) / 100.0;
    let contrast = c * c;
    let sat = 1.0 + v[2] / 100.0;
    let mut lut = [0f32; 256];
    for (i, l) in lut.iter_mut().enumerate() {
        *l = (i as f32 - 128.0) * contrast + 128.0 + bright;
    }
    let mut out = src.clone();
    for p in out.pixels_mut() {
        let mut r = lut[p[0] as usize];
        let mut g = lut[p[1] as usize];
        let mut b = lut[p[2] as usize];
        if sat != 1.0 {
            let gray = 0.299 * r + 0.587 * g + 0.114 * b;
            r = gray + (r - gray) * sat;
            g = gray + (g - gray) * sat;
            b = gray + (b - gray) * sat;
        }
        p[0] = r.round().clamp(0.0, 255.0) as u8;
        p[1] = g.round().clamp(0.0, 255.0) as u8;
        p[2] = b.round().clamp(0.0, 255.0) as u8;
    }
    out
}

// ───────────────────────────── 繪製 ─────────────────────────────

fn draw_can_undo(st: &DrawState) -> bool {
    st.objs != st.committed || !st.history.is_empty()
}

/// 回上一步：先取消還沒確定的變更，否則回到前一個狀態
fn draw_undo(st: &mut DrawState) {
    if st.objs != st.committed {
        st.objs = st.committed.clone();
    } else if let Some(prev) = st.history.pop() {
        st.objs = prev.clone();
        st.committed = prev;
    }
    st.sel = None;
    st.creating = None;
    st.drag = None;
    st.hit.clear();
}

/// 確定新增的文字（空白文字就不新增）
fn finish_creating(st: &mut DrawState) {
    if let Some(i) = st.creating.take() {
        if let Some(Shape::Text { text, .. }) = st.objs.get(i) {
            if text.trim().is_empty() {
                st.objs.remove(i);
                st.sel = None;
                st.hit.clear();
            }
        }
    }
}

fn cancel_creating(st: &mut DrawState) {
    if let Some(i) = st.creating.take() {
        if i < st.objs.len() {
            st.objs.remove(i);
        }
        st.sel = None;
        st.hit.clear();
    }
}

fn shape_label(i: usize, o: &Shape) -> String {
    match o {
        Shape::Text { text, .. } => {
            let first: String = text.lines().next().unwrap_or("").chars().take(14).collect();
            t!("{}. 文字「{}」", "{}. Text \"{}\"", i + 1, first)
        }
        Shape::Stroke { fig, .. } => match fig {
            Figure::Line => t!("{}. 直線", "{}. Line", i + 1),
            Figure::Rect => t!("{}. 長方形", "{}. Rectangle", i + 1),
            Figure::Ellipse => t!("{}. 圓形", "{}. Ellipse", i + 1),
        },
    }
}

fn draw_panel_ui(ui: &mut egui::Ui, st: &mut DrawState, fonts: &[DrawFont], icons: &Icons) {
    header(
        ui,
        tr("繪製", "Draw"),
        tr(
            "按「完成」前都是物件，可以點選調整",
            "Everything stays an editable object until you press \"Done\"",
        ),
    );
    let locked = st.creating.is_some() || st.drag.is_some();

    // 工具（新增中不能切換）
    ui.label(RichText::new(tr("工具", "Tools")).size(15.0).strong());
    ui.add_enabled_ui(!locked, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for (t, label) in [
                (Tool::Select, tr("選取", "Select")),
                (Tool::Text, tr("文字", "Text")),
                (Tool::Line, tr("直線", "Line")),
                (Tool::Rect, tr("長方形", "Rect")),
                (Tool::Ellipse, tr("圓形", "Ellipse")),
            ] {
                if ui
                    .add_sized(
                        [57.0, 34.0],
                        egui::SelectableLabel::new(st.tool == t, RichText::new(label).size(15.0)),
                    )
                    .clicked()
                {
                    st.tool = t;
                    st.sel = None;
                }
            }
        });
    });
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let can = draw_can_undo(st);
        if ui
            .add_enabled(can, icon_button(icons.undo.tex(can), tr("回上一步", "Undo")))
            .on_hover_text(tr(
                "回上一步，刪除的物件也可以找回來 (Ctrl+Z)",
                "Undo; deleted objects can be restored too (Ctrl+Z)",
            ))
            .clicked()
        {
            draw_undo(st);
        }
        let can_del = st.sel.is_some() && !locked;
        if ui
            .add_enabled(can_del, icon_button(icons.delete.tex(can_del), tr("刪除", "Delete")))
            .on_hover_text(tr("刪除選取的物件 (Del)", "Delete the selected object (Del)"))
            .clicked()
        {
            if let Some(i) = st.sel.take() {
                st.objs.remove(i);
                st.hit.clear();
            }
        }
    });
    ui.add_space(4.0);
    ui.separator();

    let DrawState {
        objs,
        sel,
        tool,
        text_size,
        font,
        text_color,
        line_width,
        line_color,
        focus_text,
        creating,
        ..
    } = st;

    let mut finish = false;
    let mut cancel = false;
    match (*sel).and_then(|i| objs.get_mut(i)) {
        Some(Shape::Text {
            text,
            size,
            font: f,
            color,
            ..
        }) => {
            let is_new = creating.is_some();
            section(
                ui,
                if is_new {
                    tr("新增文字", "New text")
                } else {
                    tr("選取的文字", "Selected text")
                },
            );
            let id = egui::Id::new("draw_text_edit");
            let r = ui.add(
                egui::TextEdit::multiline(text)
                    .id(id)
                    .hint_text(tr("輸入文字", "Enter text"))
                    .desired_rows(3)
                    .desired_width(f32::INFINITY),
            );
            if *focus_text {
                *focus_text = false;
                r.request_focus();
                let n = text.chars().count();
                let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
                state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                    egui::text::CCursor::new(0),
                    egui::text::CCursor::new(n),
                )));
                state.store(ui.ctx(), id);
            }
            ui.add_space(6.0);
            text_props(ui, "sel_text", size, f, color, fonts);
            *text_size = *size;
            *font = *f;
            *text_color = *color;
            if is_new {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(
                            Button::new(RichText::new(tr("確定新增", "Add")).strong())
                                .min_size(vec2(110.0, 32.0)),
                        )
                        .clicked()
                    {
                        finish = true;
                    }
                    if ui
                        .add(Button::new(tr("取消新增", "Discard")).min_size(vec2(100.0, 32.0)))
                        .clicked()
                    {
                        cancel = true;
                    }
                });
                ui.label(
                    RichText::new(tr(
                        "新增完成前不能切換工具或選其他物件",
                        "Finish adding before switching tools or selecting other objects",
                    ))
                        .color(Color32::from_rgb(255, 190, 80)),
                );
            }
        }
        Some(Shape::Stroke {
            fig, width, color, ..
        }) => {
            section(
                ui,
                match fig {
                    Figure::Line => tr("選取的直線", "Selected line"),
                    Figure::Rect => tr("選取的長方形", "Selected rectangle"),
                    Figure::Ellipse => tr("選取的圓形", "Selected ellipse"),
                },
            );
            line_props(ui, "sel_line", width, color);
            *line_width = *width;
            *line_color = *color;
        }
        None => {
            if matches!(*tool, Tool::Select | Tool::Text) {
                section(ui, tr("新文字的設定", "New text settings"));
                text_props(ui, "def_text", text_size, font, text_color, fonts);
            }
            if *tool != Tool::Text {
                section(
                    ui,
                    match tool.figure() {
                        Some(Figure::Rect) => tr("新長方形的設定", "New rectangle settings"),
                        Some(Figure::Ellipse) => tr("新圓形的設定", "New ellipse settings"),
                        _ => tr("新線條的設定", "New line settings"),
                    },
                );
                line_props(ui, "def_line", line_width, line_color);
            }
        }
    }
    if finish {
        finish_creating(st);
    }
    if cancel {
        cancel_creating(st);
    }

    // 物件清單
    ui.add_space(8.0);
    ui.separator();
    section(ui, &t!("物件清單（{}）", "Objects ({})", st.objs.len()));
    if st.objs.is_empty() {
        ui.label(RichText::new(tr("（還沒有物件）", "(no objects yet)")).weak());
    } else {
        let locked = st.creating.is_some() || st.drag.is_some();
        egui::ScrollArea::vertical()
            .id_salt("draw_objs")
            .max_height(170.0)
            .show(ui, |ui| {
                ui.add_enabled_ui(!locked, |ui| {
                    for i in 0..st.objs.len() {
                        let label = shape_label(i, &st.objs[i]);
                        if ui
                            .add_sized(
                                [ui.available_width(), 24.0],
                                egui::SelectableLabel::new(st.sel == Some(i), label),
                            )
                            .clicked()
                        {
                            st.sel = Some(i);
                        }
                    }
                });
            });
    }

    ui.add_space(10.0);
    ui.separator();
    ui.label(
        RichText::new(tr(
            "• 文字：點圖片新增，輸入後按「確定新增」\n• 直線：在圖片上拖曳（按住 Shift 鎖定 45°）\n• 長方形 / 圓形：在圖片上拖曳出外框（按住 Shift 為正方形 / 正圓）\n• 點物件可選取、拖曳移動，拖端點 / 角落可調整\n• 右鍵拖曳平移圖片，Ctrl+滾輪縮放",
            "• Text: click the image to add, type, then press \"Add\"\n• Line: drag on the image (hold Shift to snap to 45°)\n• Rectangle / ellipse: drag out its box (hold Shift for a square / circle)\n• Click an object to select it, drag to move; drag its ends / corners to adjust\n• Right-drag to pan, Ctrl+wheel to zoom",
        ))
        .weak(),
    );
}

fn text_props(
    ui: &mut egui::Ui,
    id: &str,
    size: &mut f32,
    font: &mut usize,
    color: &mut Color32,
    fonts: &[DrawFont],
) {
    ui.spacing_mut().slider_width = 150.0;
    egui::Grid::new(id)
        .num_columns(2)
        .spacing([10.0, 10.0])
        .show(ui, |ui| {
            ui.label(tr("大小", "Size"));
            ui.add(
                egui::Slider::new(size, 4.0..=1000.0)
                    .logarithmic(true)
                    .step_by(1.0)
                    .fixed_decimals(0)
                    .suffix(" px"),
            );
            ui.end_row();
            ui.label(tr("字型", "Font"));
            egui::ComboBox::from_id_salt((id, "font"))
                .selected_text(
                    fonts
                        .get(*font)
                        .map(|f| f.name())
                        .unwrap_or(tr("預設", "Default")),
                )
                .width(200.0)
                .show_ui(ui, |ui| {
                    for (i, f) in fonts.iter().enumerate() {
                        ui.selectable_value(
                            font,
                            i,
                            RichText::new(f.name()).family(f.family.clone()).size(15.0),
                        );
                    }
                });
            ui.end_row();
            ui.label(tr("顏色", "Color"));
            color_row(ui, color);
            ui.end_row();
        });
}

fn line_props(ui: &mut egui::Ui, id: &str, width: &mut f32, color: &mut Color32) {
    ui.spacing_mut().slider_width = 150.0;
    egui::Grid::new(id)
        .num_columns(2)
        .spacing([10.0, 10.0])
        .show(ui, |ui| {
            ui.label(tr("粗細", "Width"));
            ui.add(
                egui::Slider::new(width, 1.0..=200.0)
                    .logarithmic(true)
                    .step_by(1.0)
                    .fixed_decimals(0)
                    .suffix(" px"),
            );
            ui.end_row();
            ui.label(tr("顏色", "Color"));
            color_row(ui, color);
            ui.end_row();
        });
}

fn color_row(ui: &mut egui::Ui, color: &mut Color32) {
    ui.horizontal(|ui| {
        ui.color_edit_button_srgba(color);
        for c in [
            Color32::RED,
            Color32::from_rgb(255, 200, 0),
            Color32::from_rgb(0, 170, 0),
            Color32::from_rgb(0, 110, 255),
            Color32::BLACK,
            Color32::WHITE,
        ] {
            let (r, resp) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::click());
            ui.painter().rect_filled(r, 3.0, c);
            let stroke = if *color == c {
                Stroke::new(2.0_f32, ACCENT)
            } else {
                Stroke::new(1.0_f32, Color32::GRAY)
            };
            ui.painter().rect_stroke(r, 3.0, stroke);
            if resp.clicked() {
                *color = c;
            }
        }
    });
}

fn dist_seg(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let len2 = ab.length_sq();
    if len2 <= f32::EPSILON {
        return p.distance(a);
    }
    let t = ((p - a).dot(ab) / len2).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

/// 以 45° 為單位鎖定角度
fn snap45(from: Pos2, to: Pos2) -> Pos2 {
    let v = to - from;
    let a = (v.angle() / FRAC_PI_4).round() * FRAC_PI_4;
    from + Vec2::angled(a) * v.length()
}

/// 長方形 / 圓按住 Shift：外框鎖定為正方形
fn snap_square(from: Pos2, to: Pos2) -> Pos2 {
    let v = to - from;
    let m = v.x.abs().max(v.y.abs());
    from + vec2(m * v.x.signum(), m * v.y.signum())
}

/// 點到長方形邊框的距離
fn dist_rect_border(p: Pos2, r: Rect) -> f32 {
    let c = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom()];
    (0..4)
        .map(|i| dist_seg(p, c[i], c[(i + 1) % 4]))
        .fold(f32::INFINITY, f32::min)
}

/// 點到橢圓線的近似距離（正值在外、負值在內），中心 c、半徑 r
fn ellipse_dist(p: Pos2, c: Pos2, r: Vec2) -> f32 {
    let (rx, ry) = (r.x.max(0.5), r.y.max(0.5));
    let (x, y) = (p.x - c.x, p.y - c.y);
    let f = x * x / (rx * rx) + y * y / (ry * ry) - 1.0;
    let gx = 2.0 * x / (rx * rx);
    let gy = 2.0 * y / (ry * ry);
    let g = (gx * gx + gy * gy).sqrt();
    if g < 1e-6 {
        return f * rx.min(ry);
    }
    f / g
}

/// 圖形在螢幕上離 p 多遠（點選用）
fn stroke_dist(fig: Figure, p: Pos2, a: Pos2, b: Pos2) -> f32 {
    match fig {
        Figure::Line => dist_seg(p, a, b),
        Figure::Rect => dist_rect_border(p, Rect::from_two_pos(a, b)),
        Figure::Ellipse => {
            let r = Rect::from_two_pos(a, b);
            ellipse_dist(p, r.center(), r.size() / 2.0).abs()
        }
    }
}

fn hit_test(st: &DrawState, xf: &Xf, p: Pos2) -> Option<(usize, Part)> {
    if let Some(i) = st.sel {
        if let Some(Shape::Stroke { a, b, .. }) = st.objs.get(i) {
            if xf.to_scr(*a).distance(p) < 9.0 {
                return Some((i, Part::A));
            }
            if xf.to_scr(*b).distance(p) < 9.0 {
                return Some((i, Part::B));
            }
        }
    }
    for i in (0..st.objs.len()).rev() {
        match &st.objs[i] {
            Shape::Stroke {
                fig, a, b, width, ..
            } => {
                let d = stroke_dist(*fig, p, xf.to_scr(*a), xf.to_scr(*b));
                if d <= (width * xf.s / 2.0).max(6.0) {
                    return Some((i, Part::Body));
                }
            }
            Shape::Text { .. } => {
                if st.hit.get(i).is_some_and(|r| r.expand(4.0).contains(p)) {
                    return Some((i, Part::Body));
                }
            }
        }
    }
    None
}

fn draw_canvas(
    st: &mut DrawState,
    fonts: &[DrawFont],
    ui: &egui::Ui,
    resp: &egui::Response,
    painter: &egui::Painter,
    xf: &Xf,
) {
    st.hit.resize(st.objs.len(), Rect::NOTHING);
    let shift = ui.input(|i| i.modifiers.shift);

    if resp.drag_started_by(PointerButton::Primary) {
        if let Some(o) = ui.input(|i| i.pointer.press_origin()) {
            match (hit_test(st, xf, o), st.creating) {
                // 新增文字中：只能拖曳正在新增的那段文字
                (Some((i, _)), Some(c)) if i == c => {
                    st.drag = Some(DrawDrag::Move {
                        idx: i,
                        last: xf.to_img(o),
                    });
                }
                (_, Some(_)) => {}
                (Some((i, part)), None) => {
                    st.sel = Some(i);
                    st.drag = Some(match part {
                        Part::Body => DrawDrag::Move {
                            idx: i,
                            last: xf.to_img(o),
                        },
                        Part::A => DrawDrag::EndA(i),
                        Part::B => DrawDrag::EndB(i),
                    });
                }
                (None, None) if st.tool.figure().is_some() && xf.rect.contains(o) => {
                    let a = xf.to_img(o);
                    st.objs.push(Shape::Stroke {
                        fig: st.tool.figure().unwrap_or(Figure::Line),
                        a,
                        b: a,
                        width: st.line_width,
                        color: st.line_color,
                    });
                    st.hit.push(Rect::NOTHING);
                    let i = st.objs.len() - 1;
                    st.sel = Some(i);
                    st.creating = Some(i);
                    st.drag = Some(DrawDrag::EndB(i));
                }
                (None, None) => {
                    st.sel = None;
                    st.drag = None;
                }
            }
        }
    }

    if resp.dragged_by(PointerButton::Primary) {
        if let Some(p) = resp.interact_pointer_pos() {
            let ip = xf.to_img(p);
            let constrain = |fig: Figure, from: Pos2, to: Pos2| {
                if !shift {
                    to
                } else if fig == Figure::Line {
                    snap45(from, to)
                } else {
                    snap_square(from, to)
                }
            };
            match &mut st.drag {
                Some(DrawDrag::Move { idx, last }) => {
                    let d = ip - *last;
                    *last = ip;
                    match st.objs.get_mut(*idx) {
                        Some(Shape::Text { pos, .. }) => *pos += d,
                        Some(Shape::Stroke { a, b, .. }) => {
                            *a += d;
                            *b += d;
                        }
                        None => {}
                    }
                }
                Some(DrawDrag::EndA(i)) => {
                    if let Some(Shape::Stroke { fig, a, b, .. }) = st.objs.get_mut(*i) {
                        *a = constrain(*fig, *b, ip);
                    }
                }
                Some(DrawDrag::EndB(i)) => {
                    if let Some(Shape::Stroke { fig, a, b, .. }) = st.objs.get_mut(*i) {
                        *b = constrain(*fig, *a, ip);
                    }
                }
                None => {}
            }
        }
    }

    if resp.drag_stopped() {
        st.drag = None;
        // 圖形拖曳放開就算新增完成；太小的視為誤觸，刪除
        if let Some(i) = st.creating {
            if let Some(Shape::Stroke { fig, a, b, .. }) = st.objs.get(i) {
                st.creating = None;
                let (sa, sb) = (xf.to_scr(*a), xf.to_scr(*b));
                let tiny = match fig {
                    Figure::Line => sa.distance(sb) < 3.0,
                    _ => (sa.x - sb.x).abs() < 3.0 || (sa.y - sb.y).abs() < 3.0,
                };
                if tiny {
                    st.objs.remove(i);
                    st.sel = None;
                    st.hit.clear();
                }
            }
        }
    }

    if resp.clicked_by(PointerButton::Primary) && st.creating.is_none() {
        if let Some(p) = resp.interact_pointer_pos() {
            match hit_test(st, xf, p) {
                Some((i, _)) => st.sel = Some(i),
                None if st.tool == Tool::Text && xf.rect.contains(p) => {
                    st.objs.push(Shape::Text {
                        pos: xf.to_img(p),
                        text: tr("文字", "Text").to_owned(),
                        size: st.text_size,
                        font: st.font,
                        color: st.text_color,
                    });
                    st.hit.push(Rect::NOTHING);
                    let i = st.objs.len() - 1;
                    st.sel = Some(i);
                    st.creating = Some(i);
                    st.focus_text = true;
                }
                None => st.sel = None,
            }
        }
    }

    if let Some(h) = resp.hover_pos() {
        let hit = hit_test(st, xf, h);
        let icon = if st.drag.is_some()
            || hit.is_some_and(|(i, _)| st.creating.is_none() || st.creating == Some(i))
        {
            CursorIcon::Move
        } else if st.creating.is_some() {
            CursorIcon::NotAllowed
        } else {
            match st.tool {
                Tool::Select => CursorIcon::Default,
                Tool::Text => CursorIcon::Text,
                Tool::Line | Tool::Rect | Tool::Ellipse => CursorIcon::Crosshair,
            }
        };
        ui.ctx().set_cursor_icon(icon);
    }

    // 顯示物件
    st.hit.resize(st.objs.len(), Rect::NOTHING);
    for (i, o) in st.objs.iter().enumerate() {
        match o {
            Shape::Text {
                pos,
                text,
                size,
                font,
                color,
            } => {
                let family = fonts
                    .get(*font)
                    .map(|f| f.family.clone())
                    .unwrap_or(FontFamily::Proportional);
                let fsize = (size * xf.s).clamp(1.0, 600.0);
                let shown = if text.is_empty() { " " } else { text.as_str() };
                let r = painter.text(
                    xf.to_scr(*pos),
                    Align2::LEFT_TOP,
                    shown,
                    FontId::new(fsize, family),
                    *color,
                );
                st.hit[i] = Rect::from_min_size(r.min, r.size().max(vec2(fsize * 0.6, fsize)));
            }
            Shape::Stroke {
                fig,
                a,
                b,
                width,
                color,
            } => {
                let (a, b) = (xf.to_scr(*a), xf.to_scr(*b));
                let w = (width * xf.s).max(1.0);
                let stroke = Stroke::new(w, *color);
                let r = Rect::from_two_pos(a, b);
                match fig {
                    Figure::Line => {
                        painter.line_segment([a, b], stroke);
                        painter.circle_filled(a, w / 2.0, *color);
                        painter.circle_filled(b, w / 2.0, *color);
                    }
                    Figure::Rect => {
                        painter.rect_stroke(r, 0.0, stroke);
                    }
                    Figure::Ellipse => {
                        painter.add(egui::Shape::ellipse_stroke(r.center(), r.size() / 2.0, stroke));
                    }
                }
                st.hit[i] = r.expand(w / 2.0);
            }
        }
    }

    // 選取的物件加上框線 / 端點
    if let Some(i) = st.sel {
        match st.objs.get(i) {
            Some(Shape::Text { .. }) => {
                if let Some(r) = st.hit.get(i) {
                    painter.rect_stroke(r.expand(4.0), 2.0, Stroke::new(1.5_f32, ACCENT));
                }
            }
            Some(Shape::Stroke { fig, a, b, .. }) => {
                let (a, b) = (xf.to_scr(*a), xf.to_scr(*b));
                if *fig == Figure::Ellipse {
                    painter.rect_stroke(
                        Rect::from_two_pos(a, b),
                        0.0,
                        Stroke::new(1.0_f32, ACCENT.gamma_multiply(0.7)),
                    );
                }
                for p in [a, b] {
                    let r = Rect::from_center_size(p, vec2(10.0, 10.0));
                    painter.rect_filled(r, 1.0, Color32::WHITE);
                    painter.rect_stroke(r, 1.0, Stroke::new(1.5_f32, ACCENT));
                }
            }
            None => st.sel = None,
        }
    }
}

/// 逐點計算覆蓋率後混色（只跑外框 bbox 範圍內的像素）
fn raster_by(img: &mut RgbaImage, bbox: Rect, color: [u8; 4], cov: impl Fn(Pos2) -> f32) {
    let x0 = (bbox.min.x - 1.0).floor().max(0.0) as i64;
    let y0 = (bbox.min.y - 1.0).floor().max(0.0) as i64;
    let x1 = ((bbox.max.x + 1.0).ceil() as i64).min(img.width() as i64);
    let y1 = ((bbox.max.y + 1.0).ceil() as i64).min(img.height() as i64);
    for y in y0..y1 {
        for x in x0..x1 {
            let c = cov(Pos2::new(x as f32 + 0.5, y as f32 + 0.5));
            if c > 0.0 {
                blend_pixel(img, x, y, color, c.min(1.0));
            }
        }
    }
}

/// 抗鋸齒、圓頭的粗線
fn raster_line(img: &mut RgbaImage, a: Pos2, b: Pos2, width: f32, color: [u8; 4]) {
    let r = width / 2.0;
    let bbox = Rect::from_two_pos(a, b).expand(r);
    raster_by(img, bbox, color, |p| (r - dist_seg(p, a, b) + 0.5).clamp(0.0, 1.0));
}

/// 抗鋸齒的空心長方形（線條置中在外框上，直角轉角）
fn raster_rect(img: &mut RgbaImage, a: Pos2, b: Pos2, width: f32, color: [u8; 4]) {
    let r = width / 2.0;
    let rect = Rect::from_two_pos(a, b);
    let c = rect.center();
    let h = rect.size() / 2.0;
    // 以「切比雪夫」距離計算，轉角保持直角
    let sd = |p: Pos2, hx: f32, hy: f32| ((p.x - c.x).abs() - hx).max((p.y - c.y).abs() - hy);
    raster_by(img, rect.expand(r), color, |p| {
        let outer = (0.5 - sd(p, h.x + r, h.y + r)).clamp(0.0, 1.0);
        let inner = if h.x - r <= 0.0 || h.y - r <= 0.0 {
            1.0
        } else {
            (0.5 + sd(p, h.x - r, h.y - r)).clamp(0.0, 1.0)
        };
        outer * inner
    });
}

/// 抗鋸齒的空心橢圓（線條置中在橢圓上）
fn raster_ellipse(img: &mut RgbaImage, a: Pos2, b: Pos2, width: f32, color: [u8; 4]) {
    let r = width / 2.0;
    let rect = Rect::from_two_pos(a, b);
    let (c, radius) = (rect.center(), rect.size() / 2.0);
    raster_by(img, rect.expand(r), color, |p| {
        (r - ellipse_dist(p, c, radius).abs() + 0.5).clamp(0.0, 1.0)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raster_shapes_preview() {
        let mut img = RgbaImage::from_pixel(400, 300, image::Rgba([255, 255, 255, 255]));
        let red = [220, 30, 30, 255];
        raster_rect(&mut img, Pos2::new(20.0, 20.0), Pos2::new(180.0, 140.0), 8.0, red);
        raster_ellipse(&mut img, Pos2::new(210.0, 20.0), Pos2::new(380.0, 140.0), 8.0, [30, 90, 220, 255]);
        raster_ellipse(&mut img, Pos2::new(40.0, 170.0), Pos2::new(160.0, 290.0), 3.0, [0, 0, 0, 255]);
        raster_rect(&mut img, Pos2::new(380.0, 290.0), Pos2::new(220.0, 170.0), 20.0, [0, 160, 0, 128]);
        // 外框上一定有顏色、中心一定是白色
        assert_ne!(img.get_pixel(20, 80)[1], 255);
        assert_eq!(img.get_pixel(100, 80)[1], 255);
        assert_ne!(img.get_pixel(295, 20)[1], 255);
        assert_eq!(img.get_pixel(295, 80)[1], 255);
        if let Ok(dir) = std::env::var("RASTER_PREVIEW_DIR") {
            img.save(std::path::Path::new(&dir).join("raster.png")).unwrap();
        }
    }
}
