//! 字型：介面用的中文字型，以及「繪製」功能可選的系統字型。

use ab_glyph::{Font, FontVec, PxScale, ScaleFont};
use eframe::egui::{self, FontData, FontDefinitions, FontFamily};

/// 「繪製」可選的字型（中文名稱, 英文名稱, 檔名, ttc 索引）
const DRAW_FONTS: &[(&str, &str, &str, u32)] = &[
    ("微軟正黑體", "Microsoft JhengHei", "msjh.ttc", 0),
    ("微軟正黑體 粗體", "Microsoft JhengHei Bold", "msjhbd.ttc", 0),
    ("新細明體", "PMingLiU", "mingliu.ttc", 1),
    ("標楷體", "DFKai-SB", "kaiu.ttf", 0),
    ("微軟雅黑", "Microsoft YaHei", "msyh.ttc", 0),
    ("Arial", "Arial", "arial.ttf", 0),
    ("Arial 粗體", "Arial Bold", "arialbd.ttf", 0),
    ("Times New Roman", "Times New Roman", "times.ttf", 0),
    ("Courier New", "Courier New", "cour.ttf", 0),
    ("Georgia", "Georgia", "georgia.ttf", 0),
    ("Verdana", "Verdana", "verdana.ttf", 0),
    ("Segoe UI", "Segoe UI", "segoeui.ttf", 0),
    ("Impact", "Impact", "impact.ttf", 0),
    ("Comic Sans MS", "Comic Sans MS", "comic.ttf", 0),
];

const UI_CJK_FONTS: &[&str] = &["msjh.ttc", "msyh.ttc", "mingliu.ttc", "simsun.ttc"];

pub struct DrawFont {
    name_zh: &'static str,
    name_en: &'static str,
    pub family: FontFamily,
    pub ab: FontVec,
}

impl DrawFont {
    /// 依目前介面語言回傳顯示名稱
    pub fn name(&self) -> &'static str {
        crate::i18n::tr(self.name_zh, self.name_en)
    }
}

pub struct Fonts {
    defs: FontDefinitions,
    /// 繪製文字時，主要字型沒有的字（例如中文）改用這個
    cjk: Option<FontVec>,
    pub draw: Vec<DrawFont>,
    draw_loaded: bool,
}

fn font_dir() -> std::path::PathBuf {
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
    std::path::Path::new(&windir).join("Fonts")
}

impl Fonts {
    /// 載入介面字型（微軟正黑體優先），否則中文會顯示成方塊。
    pub fn new(ctx: &egui::Context) -> Self {
        let mut defs = FontDefinitions::default();
        let mut cjk = None;
        for name in UI_CJK_FONTS {
            if let Ok(bytes) = std::fs::read(font_dir().join(name)) {
                cjk = FontVec::try_from_vec_and_index(bytes.clone(), 0).ok();
                defs.font_data
                    .insert("cjk".to_owned(), FontData::from_owned(bytes));
                defs.families
                    .entry(FontFamily::Proportional)
                    .or_default()
                    .insert(0, "cjk".to_owned());
                defs.families
                    .entry(FontFamily::Monospace)
                    .or_default()
                    .push("cjk".to_owned());
                break;
            }
        }
        ctx.set_fonts(defs.clone());
        Self {
            defs,
            cjk,
            draw: Vec::new(),
            draw_loaded: false,
        }
    }

    /// 第一次使用「繪製」時才載入系統字型
    pub fn ensure_draw_fonts(&mut self, ctx: &egui::Context) {
        if self.draw_loaded {
            return;
        }
        self.draw_loaded = true;
        let mut defs = self.defs.clone();
        for (i, (name_zh, name_en, file, index)) in DRAW_FONTS.iter().enumerate() {
            let Ok(bytes) = std::fs::read(font_dir().join(file)) else {
                continue;
            };
            let Ok(ab) = FontVec::try_from_vec_and_index(bytes.clone(), *index) else {
                continue;
            };
            let key = format!("draw-{i}");
            let mut fd = FontData::from_owned(bytes);
            fd.index = *index;
            defs.font_data.insert(key.clone(), fd);
            let family = FontFamily::Name(key.clone().into());
            let mut chain = vec![key];
            if defs.font_data.contains_key("cjk") {
                chain.push("cjk".to_owned());
            }
            defs.families.insert(family.clone(), chain);
            self.draw.push(DrawFont {
                name_zh: *name_zh,
                name_en: *name_en,
                family,
                ab,
            });
        }
        ctx.set_fonts(defs);
    }

    /// 把文字畫進圖片（左上角為 pos，size 為像素高度）
    pub fn rasterize_text(
        &self,
        img: &mut image::RgbaImage,
        font: usize,
        text: &str,
        pos: (f32, f32),
        size: f32,
        color: [u8; 4],
    ) {
        let Some(primary) = self.draw.get(font).map(|f| &f.ab) else {
            return;
        };
        let scale = PxScale::from(size);
        let sp = primary.as_scaled(scale);
        let line_h = sp.height() + sp.line_gap();
        for (li, line) in text.split('\n').enumerate() {
            let baseline = pos.1 + sp.ascent() + li as f32 * line_h;
            let mut x = pos.0;
            for ch in line.chars() {
                let font: &FontVec = if primary.glyph_id(ch).0 != 0 {
                    primary
                } else {
                    self.cjk
                        .as_ref()
                        .filter(|c| c.glyph_id(ch).0 != 0)
                        .unwrap_or(primary)
                };
                let gid = font.glyph_id(ch);
                let glyph = gid.with_scale_and_position(scale, ab_glyph::point(x, baseline));
                if let Some(outlined) = font.outline_glyph(glyph) {
                    let bb = outlined.px_bounds();
                    outlined.draw(|gx, gy, cov| {
                        let px = bb.min.x as i64 + gx as i64;
                        let py = bb.min.y as i64 + gy as i64;
                        blend_pixel(img, px, py, color, cov);
                    });
                }
                x += font.as_scaled(scale).h_advance(gid);
            }
        }
    }
}

/// 以覆蓋率 cov（0~1）把 color 疊到像素上
pub fn blend_pixel(img: &mut image::RgbaImage, x: i64, y: i64, color: [u8; 4], cov: f32) {
    if x < 0 || y < 0 || x >= img.width() as i64 || y >= img.height() as i64 {
        return;
    }
    let a = (cov.clamp(0.0, 1.0) * color[3] as f32 / 255.0).clamp(0.0, 1.0);
    if a <= 0.0 {
        return;
    }
    let p = img.get_pixel_mut(x as u32, y as u32);
    let da = p[3] as f32 / 255.0;
    let out_a = a + da * (1.0 - a);
    if out_a <= 0.0 {
        return;
    }
    for c in 0..3 {
        let v = (color[c] as f32 * a + p[c] as f32 * da * (1.0 - a)) / out_a;
        p[c] = v.round().clamp(0.0, 255.0) as u8;
    }
    p[3] = (out_a * 255.0).round() as u8;
}
