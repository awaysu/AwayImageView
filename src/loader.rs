//! 背景執行緒解碼圖片，並預先讀取前後張，讓切換圖片幾乎即時。

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Condvar, Mutex};

use eframe::egui;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};

use crate::i18n::tr;

pub struct Decoded {
    pub image: DynamicImage,
    pub format: Option<ImageFormat>,
    pub file_size: u64,
    pub color: egui::ColorImage,
    pub exif: Option<Arc<ExifInfo>>,
}

pub struct ExifInfo {
    /// 顯示列用的簡短摘要
    pub summary: String,
    /// (欄位名稱, 值)
    pub fields: Vec<(String, String)>,
}

pub type LoadResult = (PathBuf, Result<Decoded, String>);

struct Queue {
    pending: VecDeque<PathBuf>,
    working: HashSet<PathBuf>,
}

struct Shared {
    q: Mutex<Queue>,
    cv: Condvar,
}

pub struct Loader {
    shared: Arc<Shared>,
    rx: Receiver<LoadResult>,
    /// GPU 可接受的最大貼圖邊長（由 UI 執行緒更新）
    pub max_side: Arc<AtomicUsize>,
}

impl Loader {
    pub fn new(ctx: egui::Context) -> Self {
        let shared = Arc::new(Shared {
            q: Mutex::new(Queue {
                pending: VecDeque::new(),
                working: HashSet::new(),
            }),
            cv: Condvar::new(),
        });
        let (tx, rx) = channel();
        let max_side = Arc::new(AtomicUsize::new(8192));
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2)
            .clamp(2, 3);

        for _ in 0..threads {
            let shared = shared.clone();
            let tx = tx.clone();
            let ctx = ctx.clone();
            let max_side = max_side.clone();
            std::thread::spawn(move || loop {
                let path = {
                    let mut q = shared.q.lock().unwrap();
                    loop {
                        if let Some(p) = q.pending.pop_front() {
                            q.working.insert(p.clone());
                            break p;
                        }
                        q = shared.cv.wait(q).unwrap();
                    }
                };
                let res = decode(&path).map(|(image, format, file_size)| {
                    let color = to_color_image(&image, max_side.load(Ordering::Relaxed));
                    Decoded {
                        image,
                        format,
                        file_size,
                        color,
                        exif: read_exif(&path).map(Arc::new),
                    }
                });
                shared.q.lock().unwrap().working.remove(&path);
                if tx.send((path, res)).is_err() {
                    break;
                }
                ctx.request_repaint();
            });
        }

        Self {
            shared,
            rx,
            max_side,
        }
    }

    /// 以新的優先順序取代等待中的工作（第一個最優先）。
    pub fn request(&self, paths: &[PathBuf]) {
        let mut q = self.shared.q.lock().unwrap();
        q.pending.clear();
        for p in paths {
            if !q.working.contains(p) && !q.pending.contains(p) {
                q.pending.push_back(p.clone());
            }
        }
        drop(q);
        self.shared.cv.notify_all();
    }

    pub fn try_recv(&self) -> Option<LoadResult> {
        self.rx.try_recv().ok()
    }
}

pub fn decode(path: &Path) -> Result<(DynamicImage, Option<ImageFormat>, u64), String> {
    let file_size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let mut reader = ImageReader::open(path)
        .map_err(|e| e.to_string())?
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    reader.no_limits();
    let format = reader.format();
    let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    let orientation = decoder.orientation().ok();
    let mut img = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    // 依照 EXIF 方向自動轉正
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    Ok((img, format, file_size))
}

fn tag_name_zh(tag: exif::Tag) -> Option<&'static str> {
    use exif::Tag;
    Some(match tag {
        Tag::Make => "相機製造商",
        Tag::Model => "相機型號",
        Tag::LensModel => "鏡頭",
        Tag::LensMake => "鏡頭製造商",
        Tag::DateTimeOriginal => "拍攝時間",
        Tag::DateTimeDigitized => "數位化時間",
        Tag::DateTime => "修改時間",
        Tag::ExposureTime => "曝光時間",
        Tag::FNumber => "光圈",
        Tag::PhotographicSensitivity => "ISO",
        Tag::FocalLength => "焦距",
        Tag::FocalLengthIn35mmFilm => "35mm 等效焦距",
        Tag::ExposureBiasValue => "曝光補償",
        Tag::ExposureProgram => "曝光程式",
        Tag::ExposureMode => "曝光模式",
        Tag::MeteringMode => "測光模式",
        Tag::Flash => "閃光燈",
        Tag::WhiteBalance => "白平衡",
        Tag::Orientation => "方向",
        Tag::Software => "軟體",
        Tag::Artist => "作者",
        Tag::Copyright => "版權",
        Tag::ImageDescription => "描述",
        Tag::PixelXDimension => "寬度",
        Tag::PixelYDimension => "高度",
        Tag::XResolution => "水平解析度",
        Tag::YResolution => "垂直解析度",
        Tag::ColorSpace => "色彩空間",
        Tag::GPSLatitude => "GPS 緯度",
        Tag::GPSLatitudeRef => "GPS 緯度參考",
        Tag::GPSLongitude => "GPS 經度",
        Tag::GPSLongitudeRef => "GPS 經度參考",
        Tag::GPSAltitude => "GPS 海拔",
        Tag::GPSAltitudeRef => "GPS 海拔參考",
        Tag::GPSDateStamp => "GPS 日期",
        Tag::GPSTimeStamp => "GPS 時間",
        _ => return None,
    })
}

fn exif_value(f: &exif::Field, ex: &exif::Exif) -> String {
    f.display_value()
        .with_unit(ex)
        .to_string()
        .trim()
        .trim_matches('"')
        .to_string()
}

fn gps_decimal(ex: &exif::Exif, tag: exif::Tag, ref_tag: exif::Tag) -> Option<f64> {
    let f = ex.get_field(tag, exif::In::PRIMARY)?;
    let exif::Value::Rational(v) = &f.value else {
        return None;
    };
    if v.len() < 3 {
        return None;
    }
    let mut d = v[0].to_f64() + v[1].to_f64() / 60.0 + v[2].to_f64() / 3600.0;
    if let Some(r) = ex.get_field(ref_tag, exif::In::PRIMARY) {
        let s = r.display_value().to_string();
        if s.contains('S') || s.contains('W') {
            d = -d;
        }
    }
    Some(d)
}

pub fn read_exif(path: &Path) -> Option<ExifInfo> {
    let file = std::fs::File::open(path).ok()?;
    let mut r = std::io::BufReader::new(file);
    let ex = exif::Reader::new().read_from_container(&mut r).ok()?;

    let mut fields = Vec::new();
    for f in ex.fields() {
        // 略過縮圖 (IFD1) 的欄位
        if f.ifd_num != exif::In::PRIMARY {
            continue;
        }
        let name = match tag_name_zh(f.tag) {
            Some(zh) if !crate::i18n::is_en() => format!("{zh} ({})", f.tag),
            _ => f.tag.to_string(),
        };
        let value = exif_value(f, &ex);
        if value.is_empty() || value.len() > 300 {
            continue;
        }
        fields.push((name, value));
    }
    let lat = gps_decimal(&ex, exif::Tag::GPSLatitude, exif::Tag::GPSLatitudeRef);
    let lon = gps_decimal(&ex, exif::Tag::GPSLongitude, exif::Tag::GPSLongitudeRef);
    if let (Some(lat), Some(lon)) = (lat, lon) {
        fields.push((tr("GPS 座標（十進位）", "GPS (decimal)").into(), format!("{lat:.6}, {lon:.6}")));
    }
    if fields.is_empty() {
        return None;
    }

    let get = |t: exif::Tag| {
        ex.get_field(t, exif::In::PRIMARY)
            .map(|f| exif_value(f, &ex))
            .filter(|s| !s.is_empty())
    };
    let mut parts = Vec::new();
    if let Some(d) = get(exif::Tag::DateTimeOriginal).or_else(|| get(exif::Tag::DateTime)) {
        parts.push(d);
    }
    let make = get(exif::Tag::Make).unwrap_or_default();
    let model = get(exif::Tag::Model).unwrap_or_default();
    let camera = if !make.is_empty() && model.to_lowercase().starts_with(&make.to_lowercase()) {
        model
    } else {
        format!("{make} {model}").trim().to_string()
    };
    if !camera.is_empty() {
        parts.push(camera);
    }
    let shot: Vec<String> = [
        get(exif::Tag::FNumber),
        get(exif::Tag::ExposureTime),
        get(exif::Tag::PhotographicSensitivity).map(|s| format!("ISO{s}")),
        get(exif::Tag::FocalLength),
    ]
    .into_iter()
    .flatten()
    .collect();
    if !shot.is_empty() {
        parts.push(shot.join(" "));
    }
    let summary = if parts.is_empty() {
        "EXIF".to_string()
    } else {
        parts.join("｜")
    };
    Some(ExifInfo { summary, fields })
}

/// 轉成 egui 貼圖用的影像；超過 GPU 上限時縮小（原圖保留不變）。
pub fn to_color_image(img: &DynamicImage, max_side: usize) -> egui::ColorImage {
    let max_side = max_side.max(256) as u32;
    if img.width() > max_side || img.height() > max_side {
        let small = img.resize(max_side, max_side, image::imageops::FilterType::Triangle);
        return to_color_image(&small, max_side as usize);
    }
    let size = [img.width() as usize, img.height() as usize];
    match img {
        DynamicImage::ImageRgb8(b) => egui::ColorImage::from_rgb(size, b.as_raw()),
        DynamicImage::ImageRgba8(b) => egui::ColorImage::from_rgba_unmultiplied(size, b.as_raw()),
        other => {
            let b = other.to_rgba8();
            egui::ColorImage::from_rgba_unmultiplied(size, b.as_raw())
        }
    }
}
