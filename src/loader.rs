//! Decodificación de todos los formatos soportados. Se ejecuta siempre en hilos de trabajo.
//!
//! Resultado común: una lista de fotogramas RGBA8 (alfa SIN premultiplicar) más metadatos.
//! - Rasters (PNG, JPEG, GIF, WebP, BMP, TIFF, ICO, TGA, PNM, QOI, HDR, EXR, DDS): crate `image`
//!   (con orientación EXIF y animaciones GIF / APNG / WebP).
//! - Vectores (SVG, SVGZ): `resvg`, re-renderizable a cualquier resolución.
//! - PSD: crate `psd` (imagen compuesta).
//! - AI y PDF: PDFium (los .ai modernos son PDF por dentro).

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{
    AnimationDecoder, ColorType, DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbaImage,
};
use resvg::{tiny_skia, usvg};

/// Lado máximo de una textura en GPU (se reduce lo que lo supere).
pub const MAX_TEX: u32 = 8192;
const MAX_ANIM_BYTES: usize = 900 * 1024 * 1024;

pub const EXTENSIONS: &[&str] = &[
    "png", "apng", "jpg", "jpeg", "jpe", "jfif", "gif", "bmp", "dib", "tif", "tiff", "webp", "ico",
    "tga", "pbm", "pgm", "ppm", "pam", "pnm", "qoi", "hdr", "exr", "dds", "svg", "svgz", "psd",
    "ai", "pdf",
];

pub struct Request {
    pub path: PathBuf,
    /// Lado mayor (px) al que se rasteriza un vector.
    pub vector_px: u32,
    /// Página (PDF/AI), base 0.
    pub page: usize,
}

#[derive(Default)]
pub struct Frame {
    pub w: usize,
    pub h: usize,
    pub rgba: Vec<u8>,
    pub delay_ms: u32,
}

#[derive(Default)]
pub struct Loaded {
    pub frames: Vec<Frame>,
    /// Tamaño lógico (px de la imagen, o unidades del vector).
    pub logical: (f32, f32),
    pub pixels: (u32, u32),
    pub format: String,
    pub file_size: u64,
    pub vector: bool,
    /// Lado mayor de la textura renderizada (solo vectores).
    pub tex_px: u32,
    pub pages: usize,
    pub page: usize,
    pub exif: Vec<(String, String)>,
    pub truncated: bool,
}

impl Loaded {
    pub fn bytes(&self) -> usize {
        self.frames.iter().map(|f| f.rgba.len()).sum()
    }
}

enum Kind {
    Raster,
    Svg,
    Psd,
    Pdf,
    PostScript,
}

pub fn ext_of(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

pub fn is_supported(path: &Path) -> bool {
    EXTENSIONS.contains(&ext_of(path).as_str())
}

/// ¿Vale la pena precargarlo en segundo plano? (los vectores dependen de la resolución)
pub fn prefetchable(path: &Path) -> bool {
    !matches!(ext_of(path).as_str(), "svg" | "svgz" | "ai" | "pdf" | "eps")
}

fn es<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

pub fn load(req: &Request) -> Result<Loaded, String> {
    let bytes = std::fs::read(&req.path).map_err(|e| format!("No se pudo leer el archivo: {e}"))?;
    let size = bytes.len() as u64;
    let ext = ext_of(&req.path);
    let result = match detect(&bytes, &ext) {
        Kind::Svg => load_svg(&bytes, req.vector_px),
        Kind::Psd => load_psd(&bytes),
        Kind::Pdf => load_pdf(bytes, &ext, req.vector_px, req.page),
        Kind::PostScript => Err(
            "Este archivo es PostScript/EPS (formato antiguo de Illustrator, sin PDF).\n\
             Ábrelo en Illustrator y guárdalo con la opción «Crear archivo compatible con PDF»."
                .to_string(),
        ),
        Kind::Raster => load_raster(&bytes),
    };
    result.map(|mut l| {
        l.file_size = size;
        l
    })
}

fn detect(bytes: &[u8], ext: &str) -> Kind {
    if bytes.starts_with(b"8BPS") {
        return Kind::Psd;
    }
    let head = &bytes[..bytes.len().min(1024)];
    if head.windows(5).any(|w| w == b"%PDF-") {
        return Kind::Pdf;
    }
    if head.starts_with(b"%!PS") || bytes.starts_with(&[0xC5, 0xD0, 0xD3, 0xC6]) {
        return Kind::PostScript;
    }
    if matches!(ext, "svg" | "svgz") || looks_like_svg(bytes) {
        return Kind::Svg;
    }
    Kind::Raster
}

fn looks_like_svg(bytes: &[u8]) -> bool {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]).into_owned();
    let t = head.trim_start_matches('\u{feff}').trim_start();
    t.starts_with("<svg")
        || t.starts_with("<!DOCTYPE svg")
        || (t.starts_with("<?xml") && head.contains("<svg"))
}

// ───────────────────────────── Rasters ─────────────────────────────

fn load_raster(bytes: &[u8]) -> Result<Loaded, String> {
    let fmt = image::guess_format(bytes)
        .map_err(|_| "Formato de imagen no reconocido o archivo dañado".to_string())?;
    let name = format!("{fmt:?}").to_uppercase();
    let mut truncated = false;

    let (frames, orig) = match fmt {
        ImageFormat::Gif => {
            let d = image::codecs::gif::GifDecoder::new(Cursor::new(bytes)).map_err(es)?;
            collect_frames(d.into_frames(), &mut truncated)?
        }
        ImageFormat::Png => {
            let d = image::codecs::png::PngDecoder::new(Cursor::new(bytes)).map_err(es)?;
            if d.is_apng().unwrap_or(false) {
                let a = d.apng().map_err(es)?;
                collect_frames(a.into_frames(), &mut truncated)?
            } else {
                static_image(bytes)?
            }
        }
        ImageFormat::WebP => {
            let d = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes)).map_err(es)?;
            if d.has_animation() {
                collect_frames(d.into_frames(), &mut truncated)?
            } else {
                static_image(bytes)?
            }
        }
        _ => static_image(bytes)?,
    };

    let exif = if fmt == ImageFormat::Gif { Vec::new() } else { read_exif(bytes) };
    Ok(Loaded {
        frames,
        logical: (orig.0 as f32, orig.1 as f32),
        pixels: orig,
        format: name,
        vector: false,
        pages: 1,
        exif,
        truncated,
        ..Default::default()
    })
}

fn static_image(bytes: &[u8]) -> Result<(Vec<Frame>, (u32, u32)), String> {
    let reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(es)?;
    let mut dec = reader.into_decoder().map_err(es)?;
    let _ = dec.set_limits(image::Limits::no_limits());
    let orientation = dec.orientation().unwrap_or(Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(dec).map_err(es)?;
    img.apply_orientation(orientation);
    let rgba = to_rgba8(&img);
    let orig = rgba.dimensions();
    Ok((vec![make_frame(rgba, 0)], orig))
}

fn collect_frames(
    frames: image::Frames<'_>,
    truncated: &mut bool,
) -> Result<(Vec<Frame>, (u32, u32)), String> {
    let mut out: Vec<Frame> = Vec::new();
    let mut total = 0usize;
    let mut orig = (0u32, 0u32);
    for f in frames {
        let f = match f {
            Ok(f) => f,
            Err(e) => {
                if out.is_empty() {
                    return Err(es(e));
                }
                *truncated = true;
                break;
            }
        };
        let (n, d) = f.delay().numer_denom_ms();
        let mut delay = if d == 0 { 100 } else { n / d };
        if delay <= 10 {
            delay = 100; // mismo criterio que los navegadores
        }
        let buf = f.into_buffer();
        orig = buf.dimensions();
        total += buf.as_raw().len();
        if total > MAX_ANIM_BYTES {
            *truncated = true;
            break;
        }
        out.push(make_frame(buf, delay));
    }
    if out.is_empty() {
        return Err("El archivo no contiene fotogramas".into());
    }
    Ok((out, orig))
}

/// Convierte a RGBA8; las imágenes HDR/EXR (float lineal) reciben un mapeo gamma simple.
fn to_rgba8(img: &DynamicImage) -> RgbaImage {
    match img.color() {
        ColorType::Rgb32F | ColorType::Rgba32F => {
            let f = img.to_rgba32f();
            let (w, h) = f.dimensions();
            let mut out = Vec::with_capacity((w * h * 4) as usize);
            for p in f.pixels() {
                for c in 0..3 {
                    let v = p.0[c].clamp(0.0, 1.0).powf(1.0 / 2.2);
                    out.push((v * 255.0 + 0.5) as u8);
                }
                out.push((p.0[3].clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
            }
            RgbaImage::from_raw(w, h, out).unwrap_or_else(|| RgbaImage::new(1, 1))
        }
        _ => img.to_rgba8(),
    }
}

/// Crea el fotograma, reduciéndolo si excede el máximo de textura.
fn make_frame(buf: RgbaImage, delay_ms: u32) -> Frame {
    let (w, h) = buf.dimensions();
    let buf = if w > MAX_TEX || h > MAX_TEX {
        let s = MAX_TEX as f32 / w.max(h) as f32;
        let nw = ((w as f32 * s).round() as u32).max(1);
        let nh = ((h as f32 * s).round() as u32).max(1);
        image::imageops::resize(&buf, nw, nh, FilterType::Triangle)
    } else {
        buf
    };
    Frame { w: buf.width() as usize, h: buf.height() as usize, rgba: buf.into_raw(), delay_ms }
}

fn read_exif(bytes: &[u8]) -> Vec<(String, String)> {
    use exif::{In, Tag};
    let mut cur = Cursor::new(bytes);
    let Ok(exif) = exif::Reader::new().read_from_container(&mut cur) else {
        return Vec::new();
    };
    let wanted = [
        (Tag::Make, "Fabricante"),
        (Tag::Model, "Cámara"),
        (Tag::LensModel, "Objetivo"),
        (Tag::DateTimeOriginal, "Fecha de captura"),
        (Tag::ExposureTime, "Exposición"),
        (Tag::FNumber, "Apertura"),
        (Tag::PhotographicSensitivity, "ISO"),
        (Tag::FocalLength, "Distancia focal"),
        (Tag::Software, "Software"),
    ];
    let mut out = Vec::new();
    for (tag, label) in wanted {
        if let Some(f) = exif.get_field(tag, In::PRIMARY) {
            let v = f.display_value().with_unit(&exif).to_string();
            out.push((label.to_string(), v.trim_matches('"').to_string()));
        }
    }
    out
}

// ───────────────────────────── SVG ─────────────────────────────

fn fontdb() -> Arc<usvg::fontdb::Database> {
    static DB: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        db.load_system_fonts();
        Arc::new(db)
    })
    .clone()
}

fn load_svg(bytes: &[u8], px: u32) -> Result<Loaded, String> {
    let mut opt = usvg::Options::default();
    opt.fontdb = fontdb();
    let tree = usvg::Tree::from_data(bytes, &opt).map_err(|e| format!("SVG no válido: {e}"))?;
    let size = tree.size();
    let (lw, lh) = (size.width(), size.height());
    if !(lw > 0.0 && lh > 0.0) {
        return Err("El SVG no tiene tamaño".into());
    }
    let target = px.clamp(256, MAX_TEX) as f32;
    let scale = (target / lw.max(lh)).min(MAX_TEX as f32 / lw).min(MAX_TEX as f32 / lh);
    let pw = ((lw * scale).ceil() as u32).max(1);
    let ph = ((lh * scale).ceil() as u32).max(1);
    let mut pixmap =
        tiny_skia::Pixmap::new(pw, ph).ok_or("No hay memoria suficiente para renderizar el SVG")?;
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());

    let mut rgba = Vec::with_capacity((pw * ph * 4) as usize);
    for p in pixmap.pixels() {
        let c = p.demultiply();
        rgba.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
    }
    Ok(Loaded {
        frames: vec![Frame { w: pw as usize, h: ph as usize, rgba, delay_ms: 0 }],
        logical: (lw, lh),
        pixels: (lw.round() as u32, lh.round() as u32),
        format: "SVG (vectorial)".into(),
        vector: true,
        tex_px: pw.max(ph),
        pages: 1,
        ..Default::default()
    })
}

// ───────────────────────────── PSD ─────────────────────────────

fn load_psd(bytes: &[u8]) -> Result<Loaded, String> {
    let psd = psd::Psd::from_bytes(bytes).map_err(|e| format!("PSD no compatible: {e}"))?;
    let (w, h) = (psd.width(), psd.height());
    let buf = RgbaImage::from_raw(w, h, psd.rgba())
        .ok_or_else(|| "Los datos del PSD son inconsistentes".to_string())?;
    let frame = make_frame(buf, 0);
    Ok(Loaded {
        frames: vec![frame],
        logical: (w as f32, h as f32),
        pixels: (w, h),
        format: "PSD (Photoshop, imagen compuesta)".into(),
        pages: 1,
        ..Default::default()
    })
}

// ───────────────────────────── AI / PDF (PDFium) ─────────────────────────────

fn bind_pdfium() -> Result<pdfium_render::prelude::Pdfium, String> {
    use pdfium_render::prelude::Pdfium;
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            dirs.push(d.to_path_buf());
        }
    }
    dirs.push(PathBuf::from("."));
    for d in dirs {
        let lib = Pdfium::pdfium_platform_library_name_at_path(&d);
        if let Ok(b) = Pdfium::bind_to_library(&lib) {
            return Ok(Pdfium::new(b));
        }
    }
    Pdfium::bind_to_system_library().map(Pdfium::new).map_err(|_| {
        "Para abrir .ai y .pdf falta «pdfium.dll» junto a prisma.exe.\n\
         Descárgalo de github.com/bblanchon/pdfium-binaries (pdfium-win-x64) y copia bin\\pdfium.dll."
            .to_string()
    })
}

fn load_pdf(bytes: Vec<u8>, ext: &str, px: u32, page: usize) -> Result<Loaded, String> {
    use pdfium_render::prelude::PdfRenderConfig;
    let pdfium = bind_pdfium()?;
    let doc = pdfium
        .load_pdf_from_byte_vec(bytes, None)
        .map_err(|e| format!("PDFium no pudo abrir el documento: {e}"))?;
    let pages = doc.pages().len() as usize;
    if pages == 0 {
        return Err("El documento no tiene páginas".into());
    }
    let page_idx = page.min(pages - 1);
    let pg = doc.pages().get(page_idx as u16).map_err(|e| format!("No se pudo leer la página: {e}"))?;
    let (lw, lh) = (pg.width().value, pg.height().value);
    if !(lw > 0.0 && lh > 0.0) {
        return Err("Página sin tamaño".into());
    }
    let target = px.clamp(256, MAX_TEX) as f32;
    let scale = (target / lw.max(lh)).min(MAX_TEX as f32 / lw).min(MAX_TEX as f32 / lh);
    let pw = ((lw * scale).round() as i32).max(1);
    let ph = ((lh * scale).round() as i32).max(1);
    let bitmap = pg
        .render_with_config(&PdfRenderConfig::new().set_target_size(pw, ph))
        .map_err(|e| format!("Error al renderizar: {e}"))?;
    let (w, h) = (bitmap.width() as usize, bitmap.height() as usize);
    let rgba = bitmap.as_rgba_bytes();
    let format = if ext == "ai" { "AI (Adobe Illustrator, vectorial)" } else { "PDF (vectorial)" };
    Ok(Loaded {
        frames: vec![Frame { w, h, rgba, delay_ms: 0 }],
        logical: (lw, lh),
        pixels: (lw.round() as u32, lh.round() as u32),
        format: format.into(),
        vector: true,
        tex_px: w.max(h) as u32,
        pages,
        page: page_idx,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_kinds() {
        assert!(matches!(detect(b"8BPS\0\x01", "psd"), Kind::Psd));
        assert!(matches!(detect(b"%PDF-1.6\n", "ai"), Kind::Pdf));
        assert!(matches!(detect(b"%!PS-Adobe-3.0", "ai"), Kind::PostScript));
        assert!(matches!(detect(b"<svg xmlns='x'/>", "txt"), Kind::Svg));
        assert!(matches!(detect(b"\x89PNG\r\n\x1a\n", "png"), Kind::Raster));
    }

    #[test]
    fn supported_extensions() {
        assert!(is_supported(Path::new("a/b/foto.JPG")));
        assert!(is_supported(Path::new("logo.ai")));
        assert!(!is_supported(Path::new("notas.txt")));
    }
}
