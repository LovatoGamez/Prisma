#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Prisma — visor de imágenes portable y de código abierto.

mod loader;
mod settings;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, pos2, vec2, Align2, Color32, Context, FontId, Key, Rect, Sense, TextureOptions, Vec2,
};
use loader::{Loaded, MAX_TEX};
use settings::Settings;

const CACHE_BUDGET: usize = 400 * 1024 * 1024;

fn main() -> eframe::Result {
    let arg = std::env::args_os().nth(1).map(PathBuf::from);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1100.0, 740.0])
            .with_min_inner_size([480.0, 320.0])
            .with_drag_and_drop(true)
            .with_icon(make_icon()),
        ..Default::default()
    };
    eframe::run_native(
        "Prisma",
        options,
        Box::new(move |cc| {
            setup_fonts(&cc.egui_ctx);
            cc.egui_ctx.set_visuals(egui::Visuals::dark());
            Ok(Box::new(App::new(&cc.egui_ctx, arg)))
        }),
    )
}

// ───────────────────────────── Utilidades ─────────────────────────────

/// Añade fuentes de Windows como respaldo (nombres de archivo en CJK, cirílico, árabe…).
fn setup_fonts(ctx: &Context) {
    let mut fonts = egui::FontDefinitions::default();
    let candidates = [
        ("win-segoe", r"C:\Windows\Fonts\segoeui.ttf"),
        ("win-yahei", r"C:\Windows\Fonts\msyh.ttc"),
        ("win-yugothic", r"C:\Windows\Fonts\YuGothM.ttc"),
        ("win-malgun", r"C:\Windows\Fonts\malgun.ttf"),
        ("win-symbols", r"C:\Windows\Fonts\seguisym.ttf"),
    ];
    for (name, path) in candidates {
        if let Ok(data) = std::fs::read(path) {
            fonts.font_data.insert(name.to_owned(), egui::FontData::from_owned(data).into());
            if let Some(list) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
                list.push(name.to_owned());
            }
        }
    }
    ctx.set_fonts(fonts);
}

fn make_icon() -> egui::IconData {
    let n = 64usize;
    let mut rgba = vec![0u8; n * n * 4];
    for y in 0..n {
        for x in 0..n {
            let (fx, fy) = (x as f32 / n as f32, y as f32 / n as f32);
            let (dx, dy) = ((fx - 0.5).abs() - 0.38, (fy - 0.5).abs() - 0.38);
            let d = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - 0.08;
            if d > 0.0 {
                continue;
            }
            let (cx, cy) = (fx - 0.5, fy - 0.5);
            let r = (cx * cx + cy * cy).sqrt();
            let mut c = [(40.0 + 180.0 * fx) as u8, (90.0 + 60.0 * fy) as u8, (230.0 - 120.0 * fx) as u8];
            if r < 0.22 {
                c = [245, 245, 250];
            } else if r < 0.30 {
                c = [30, 30, 50];
            }
            let i = (y * n + x) * 4;
            rgba[i..i + 4].copy_from_slice(&[c[0], c[1], c[2], 255]);
        }
    }
    egui::IconData { rgba, width: n as u32, height: n as u32 }
}

fn clean_path(p: &Path) -> String {
    p.display().to_string().trim_start_matches(r"\\?\").to_string()
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn human_size(b: u64) -> String {
    let b = b as f64;
    if b < 1024.0 {
        format!("{b:.0} B")
    } else if b < 1024.0 * 1024.0 {
        format!("{:.1} KB", b / 1024.0)
    } else if b < 1024.0 * 1024.0 * 1024.0 {
        format!("{:.2} MB", b / 1024.0 / 1024.0)
    } else {
        format!("{:.2} GB", b / 1024.0 / 1024.0 / 1024.0)
    }
}

fn list_dir(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && loader::is_supported(p))
        .collect();
    v.sort_by(|a, b| natord::compare_ignore_case(&file_name(a), &file_name(b)));
    v
}

fn draw_checker(p: &egui::Painter, r: Rect, anchor: egui::Pos2) {
    let tile = 16.0;
    let (c1, c2) = (Color32::from_gray(205), Color32::from_gray(160));
    p.rect_filled(r, 0.0, c1);
    let col0 = ((r.min.x - anchor.x) / tile).floor() as i32;
    let row0 = ((r.min.y - anchor.y) / tile).floor() as i32;
    let mut row = row0;
    loop {
        let y = anchor.y + row as f32 * tile;
        if y >= r.max.y {
            break;
        }
        let mut col = col0;
        loop {
            let x = anchor.x + col as f32 * tile;
            if x >= r.max.x {
                break;
            }
            if (row + col).rem_euclid(2) == 1 {
                let tr = Rect::from_min_max(pos2(x, y), pos2(x + tile, y + tile)).intersect(r);
                if tr.is_positive() {
                    p.rect_filled(tr, 0.0, c2);
                }
            }
            col += 1;
        }
        row += 1;
    }
}

fn draw_texture(p: &egui::Painter, tex: egui::TextureId, r: Rect, rot: u8, flip: bool) {
    let corners = if flip {
        [r.right_top(), r.left_top(), r.left_bottom(), r.right_bottom()]
    } else {
        [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom()]
    };
    let base = [pos2(0.0, 0.0), pos2(1.0, 0.0), pos2(1.0, 1.0), pos2(0.0, 1.0)];
    let mut mesh = egui::Mesh::with_texture(tex);
    for i in 0..4 {
        let uv = base[(i + 4 - (rot as usize % 4)) % 4];
        mesh.vertices.push(egui::epaint::Vertex { pos: corners[i], uv, color: Color32::WHITE });
    }
    mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
    p.add(egui::Shape::mesh(mesh));
}

// ───────────────────────────── Estado ─────────────────────────────

#[derive(Default)]
struct Keys {
    next: bool,
    prev: bool,
    first: bool,
    last: bool,
    open: bool,
    save: bool,
    fit: bool,
    actual: bool,
    zoom_in: bool,
    zoom_out: bool,
    rot_cw: bool,
    rot_ccw: bool,
    flip: bool,
    info: bool,
    help: bool,
    fullscreen: bool,
    esc: bool,
    slideshow: bool,
    pause: bool,
    delete: bool,
    bg: bool,
    upscale: bool,
    bars: bool,
    page_up: bool,
    page_down: bool,
    copy_path: bool,
    reveal: bool,
}

enum MsgKind {
    Show,
    Prefetch,
    Refine,
}

struct Msg {
    id: u64,
    path: PathBuf,
    kind: MsgKind,
    result: Result<Loaded, String>,
}

struct App {
    settings: Settings,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,

    files: Vec<PathBuf>,
    index: usize,
    last_dir: i32,
    current_path: Option<PathBuf>,

    loaded: Option<Arc<Loaded>>,
    texture: Option<egui::TextureHandle>,
    tex_nearest: bool,
    frame_idx: usize,
    next_frame_at: Instant,
    paused: bool,

    load_id: u64,
    loading: bool,
    refine_pending: bool,
    error: Option<String>,
    page: usize,

    cache: HashMap<PathBuf, Arc<Loaded>>,
    cache_order: VecDeque<PathBuf>,
    inflight: HashSet<PathBuf>,

    zoom: f32,
    fit: bool,
    offset: Vec2,
    rot: u8,
    flip: bool,
    canvas_rect: Rect,
    last_zoom_change: Instant,

    show_info: bool,
    show_help: bool,
    fullscreen: bool,
    slideshow: bool,
    last_slide: Instant,
    confirm_delete: bool,
    toast: Option<(String, Instant)>,
    last_title: String,
}

impl App {
    fn new(ctx: &Context, arg: Option<PathBuf>) -> Self {
        let (tx, rx) = channel();
        let mut app = App {
            settings: Settings::load(),
            tx,
            rx,
            files: Vec::new(),
            index: 0,
            last_dir: 1,
            current_path: None,
            loaded: None,
            texture: None,
            tex_nearest: false,
            frame_idx: 0,
            next_frame_at: Instant::now(),
            paused: false,
            load_id: 0,
            loading: false,
            refine_pending: false,
            error: None,
            page: 0,
            cache: HashMap::new(),
            cache_order: VecDeque::new(),
            inflight: HashSet::new(),
            zoom: 1.0,
            fit: true,
            offset: Vec2::ZERO,
            rot: 0,
            flip: false,
            canvas_rect: Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0)),
            last_zoom_change: Instant::now(),
            show_info: false,
            show_help: false,
            fullscreen: false,
            slideshow: false,
            last_slide: Instant::now(),
            confirm_delete: false,
            toast: None,
            last_title: String::new(),
        };
        if let Some(p) = arg {
            app.open_path(ctx, p);
        }
        app
    }

    fn toast(&mut self, s: impl Into<String>) {
        self.toast = Some((s.into(), Instant::now()));
    }

    // ── Carga ──

    fn open_path(&mut self, ctx: &Context, path: PathBuf) {
        let mut path = std::fs::canonicalize(&path).unwrap_or(path);
        if path.is_dir() {
            match list_dir(&path).first() {
                Some(p) => path = p.clone(),
                None => {
                    self.toast("La carpeta no contiene imágenes compatibles");
                    return;
                }
            }
        }
        let Some(dir) = path.parent().map(|p| p.to_path_buf()) else {
            return;
        };
        self.files = list_dir(&dir);
        match self.files.iter().position(|p| *p == path) {
            Some(i) => self.index = i,
            None => {
                self.files.insert(0, path.clone());
                self.index = 0;
            }
        }
        self.page = 0;
        self.begin_load(ctx, path);
    }

    fn show_current(&mut self, ctx: &Context) {
        if self.files.is_empty() {
            return;
        }
        let p = self.files[self.index].clone();
        self.page = 0;
        self.begin_load(ctx, p);
    }

    fn step(&mut self, ctx: &Context, delta: i32) {
        let n = self.files.len() as i32;
        if n == 0 {
            return;
        }
        self.last_dir = delta.signum();
        self.index = (self.index as i32 + delta).rem_euclid(n) as usize;
        self.show_current(ctx);
    }

    fn goto(&mut self, ctx: &Context, i: usize) {
        if i < self.files.len() {
            self.last_dir = if i >= self.index { 1 } else { -1 };
            self.index = i;
            self.show_current(ctx);
        }
    }

    fn initial_vector_px(&self, ctx: &Context) -> u32 {
        let s = ctx.screen_rect().size();
        (s.x.max(s.y) * ctx.pixels_per_point() * 1.5).clamp(1536.0, 4096.0) as u32
    }

    fn begin_load(&mut self, ctx: &Context, path: PathBuf) {
        self.load_id += 1;
        self.refine_pending = false;
        self.error = None;
        self.current_path = Some(path.clone());
        if self.page == 0 {
            if let Some(l) = self.cache.get(&path).cloned() {
                self.loading = false;
                self.apply_loaded(ctx, l, true);
                self.prefetch_next(ctx);
                return;
            }
        }
        self.loading = true;
        let px = self.initial_vector_px(ctx);
        self.spawn(ctx, self.load_id, path, MsgKind::Show, px, self.page);
    }

    fn spawn(&mut self, ctx: &Context, id: u64, path: PathBuf, kind: MsgKind, px: u32, page: usize) {
        if matches!(kind, MsgKind::Prefetch) {
            self.inflight.insert(path.clone());
        }
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let req = loader::Request { path: path.clone(), vector_px: px, page };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| loader::load(&req)))
                .unwrap_or_else(|_| {
                    Err("El decodificador falló con este archivo (dañado o no compatible).".to_string())
                });
            let _ = tx.send(Msg { id, path, kind, result });
            ctx.request_repaint();
        });
    }

    fn prefetch_next(&mut self, ctx: &Context) {
        let n = self.files.len();
        if n < 2 {
            return;
        }
        let idx = (self.index as i32 + self.last_dir.signum()).rem_euclid(n as i32) as usize;
        let p = self.files[idx].clone();
        if self.cache.contains_key(&p) || self.inflight.contains(&p) || !loader::prefetchable(&p) {
            return;
        }
        self.spawn(ctx, 0, p, MsgKind::Prefetch, 0, 0);
    }

    fn cache_put(&mut self, p: PathBuf, l: Arc<Loaded>) {
        if self.cache.insert(p.clone(), l).is_none() {
            self.cache_order.push_back(p);
        }
        while self.cache.values().map(|l| l.bytes()).sum::<usize>() > CACHE_BUDGET
            && self.cache_order.len() > 1
        {
            if let Some(old) = self.cache_order.pop_front() {
                self.cache.remove(&old);
            }
        }
    }

    fn poll(&mut self, ctx: &Context) {
        while let Ok(m) = self.rx.try_recv() {
            match m.kind {
                MsgKind::Prefetch => {
                    self.inflight.remove(&m.path);
                    if let Ok(l) = m.result {
                        if !l.vector {
                            self.cache_put(m.path, Arc::new(l));
                        }
                    }
                }
                MsgKind::Show => {
                    if m.id != self.load_id {
                        continue;
                    }
                    self.loading = false;
                    match m.result {
                        Ok(l) => {
                            let l = Arc::new(l);
                            if !l.vector {
                                self.cache_put(m.path.clone(), l.clone());
                            }
                            self.apply_loaded(ctx, l, true);
                            self.prefetch_next(ctx);
                        }
                        Err(e) => {
                            self.error = Some(e);
                            self.loaded = None;
                            self.texture = None;
                        }
                    }
                }
                MsgKind::Refine => {
                    if m.id != self.load_id {
                        continue;
                    }
                    self.refine_pending = false;
                    if let Ok(l) = m.result {
                        self.apply_loaded(ctx, Arc::new(l), false);
                    }
                }
            }
        }
    }

    fn apply_loaded(&mut self, ctx: &Context, l: Arc<Loaded>, reset_view: bool) {
        self.frame_idx = 0;
        self.next_frame_at = Instant::now() + Duration::from_millis(l.frames[0].delay_ms as u64);
        self.loaded = Some(l);
        if reset_view {
            self.fit = true;
            self.offset = Vec2::ZERO;
            self.rot = 0;
            self.flip = false;
            self.tex_nearest = false;
        }
        self.upload(ctx);
        ctx.request_repaint();
    }

    fn upload(&mut self, ctx: &Context) {
        let Some(l) = &self.loaded else {
            return;
        };
        let f = &l.frames[self.frame_idx.min(l.frames.len() - 1)];
        let img = egui::ColorImage::from_rgba_unmultiplied([f.w, f.h], &f.rgba);
        let opts = if self.tex_nearest { TextureOptions::NEAREST } else { TextureOptions::LINEAR };
        match &mut self.texture {
            Some(t) => t.set(img, opts),
            None => self.texture = Some(ctx.load_texture("imagen", img, opts)),
        }
    }

    // ── Vista ──

    fn zoom_at(&mut self, p: egui::Pos2, center: egui::Pos2, factor: f32) {
        let new = (self.zoom * factor).clamp(0.01, 64.0);
        let ratio = new / self.zoom;
        let pc = p - center;
        self.offset = pc - (pc - self.offset) * ratio;
        self.zoom = new;
        self.fit = false;
        self.last_zoom_change = Instant::now();
    }

    // ── Entrada ──

    fn read_keys(&self, ctx: &Context) -> Keys {
        ctx.input(|i| {
            let p = |k: Key| i.key_pressed(k);
            let cmd = i.modifiers.command;
            let shift = i.modifiers.shift;
            Keys {
                next: p(Key::ArrowRight)
                    || p(Key::ArrowDown)
                    || (p(Key::Space) && !shift)
                    || i.pointer.button_pressed(egui::PointerButton::Extra2),
                prev: p(Key::ArrowLeft)
                    || p(Key::ArrowUp)
                    || p(Key::Backspace)
                    || (p(Key::Space) && shift)
                    || i.pointer.button_pressed(egui::PointerButton::Extra1),
                first: p(Key::Home),
                last: p(Key::End),
                open: cmd && p(Key::O),
                save: cmd && p(Key::S),
                fit: p(Key::Num0),
                actual: p(Key::Num1),
                zoom_in: p(Key::Plus),
                zoom_out: p(Key::Minus),
                rot_cw: p(Key::R) && !shift,
                rot_ccw: (p(Key::R) && shift) || p(Key::L),
                flip: p(Key::H),
                info: p(Key::I),
                help: p(Key::F1),
                fullscreen: p(Key::F11) || p(Key::F),
                esc: p(Key::Escape),
                slideshow: !cmd && p(Key::S),
                pause: p(Key::P),
                delete: p(Key::Delete),
                bg: p(Key::B),
                upscale: p(Key::U),
                bars: p(Key::T),
                page_up: p(Key::PageUp),
                page_down: p(Key::PageDown),
                copy_path: cmd && shift && p(Key::C),
                reveal: p(Key::E),
            }
        })
    }

    fn handle_drops(&mut self, ctx: &Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        if let Some(path) = dropped.into_iter().find_map(|f| f.path) {
            self.open_path(ctx, path);
        }
    }

    fn perform(&mut self, ctx: &Context, k: Keys) {
        let c = self.canvas_rect.center();
        let ppp = ctx.pixels_per_point();

        if self.confirm_delete {
            if k.esc {
                self.confirm_delete = false;
            }
            if ctx.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Y)) {
                self.confirm_delete = false;
                self.delete_current(ctx);
            }
            return;
        }

        if k.open {
            self.open_dialog(ctx);
        }
        if k.save {
            self.save_dialog();
        }
        if k.next {
            self.step(ctx, 1);
        }
        if k.prev {
            self.step(ctx, -1);
        }
        if k.first {
            self.goto(ctx, 0);
        }
        if k.last && !self.files.is_empty() {
            self.goto(ctx, self.files.len() - 1);
        }
        if k.fit {
            self.fit = true;
            self.offset = Vec2::ZERO;
        }
        if k.actual {
            let f = (1.0 / ppp) / self.zoom;
            self.zoom_at(c, c, f);
        }
        if k.zoom_in {
            self.zoom_at(c, c, 1.25);
        }
        if k.zoom_out {
            self.zoom_at(c, c, 0.8);
        }
        if k.rot_cw {
            self.rot = (self.rot + 1) % 4;
        }
        if k.rot_ccw {
            self.rot = (self.rot + 3) % 4;
        }
        if k.flip {
            self.flip = !self.flip;
        }
        if k.info {
            self.show_info = !self.show_info;
        }
        if k.help {
            self.show_help = !self.show_help;
        }
        if k.fullscreen {
            self.fullscreen = !self.fullscreen;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
        }
        if k.esc {
            if self.show_help {
                self.show_help = false;
            } else if self.show_info {
                self.show_info = false;
            } else if self.slideshow {
                self.slideshow = false;
                self.toast("Presentación detenida");
            } else if self.fullscreen {
                self.fullscreen = false;
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            }
        }
        if k.slideshow {
            self.slideshow = !self.slideshow;
            self.last_slide = Instant::now();
            self.toast(if self.slideshow { "Presentación iniciada (Esc para detener)" } else { "Presentación detenida" });
        }
        if k.pause {
            self.paused = !self.paused;
            self.toast(if self.paused { "Animación en pausa" } else { "Animación reanudada" });
        }
        if k.delete && self.current_path.is_some() {
            self.confirm_delete = true;
        }
        if k.bg {
            self.settings.background = (self.settings.background + 1) % 3;
            self.settings.save();
            let n = ["Fondo oscuro", "Fondo claro", "Fondo de cuadros"][self.settings.background as usize];
            self.toast(n);
        }
        if k.upscale {
            self.settings.upscale_small = !self.settings.upscale_small;
            self.settings.save();
            self.toast(if self.settings.upscale_small { "Ajustar: ampliar imágenes pequeñas" } else { "Ajustar: solo reducir" });
        }
        if k.bars {
            self.settings.show_bars = !self.settings.show_bars;
            self.settings.save();
        }
        if let Some(l) = self.loaded.clone() {
            if k.page_down && l.page + 1 < l.pages {
                self.page = l.page + 1;
                if let Some(p) = self.current_path.clone() {
                    self.begin_load(ctx, p);
                }
            }
            if k.page_up && l.page > 0 {
                self.page = l.page - 1;
                if let Some(p) = self.current_path.clone() {
                    self.begin_load(ctx, p);
                }
            }
        }
        if k.copy_path {
            if let Some(p) = &self.current_path {
                ctx.copy_text(clean_path(p));
                self.toast("Ruta copiada al portapapeles");
            }
        }
        if k.reveal {
            self.reveal_in_explorer();
        }
    }

    fn open_dialog(&mut self, ctx: &Context) {
        let picked = rfd::FileDialog::new()
            .add_filter("Imágenes", loader::EXTENSIONS)
            .add_filter("Todos los archivos", &["*"])
            .pick_file();
        if let Some(p) = picked {
            self.open_path(ctx, p);
        }
    }

    fn save_dialog(&mut self) {
        let (Some(l), Some(path)) = (self.loaded.clone(), self.current_path.clone()) else {
            return;
        };
        let f = &l.frames[self.frame_idx.min(l.frames.len() - 1)];
        let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "imagen".into());
        let target = rfd::FileDialog::new()
            .add_filter("PNG", &["png"])
            .add_filter("JPEG", &["jpg", "jpeg"])
            .add_filter("WebP", &["webp"])
            .add_filter("BMP", &["bmp"])
            .set_file_name(format!("{stem}.png"))
            .save_file();
        if let Some(t) = target {
            match RgbaBuf::from_raw(f.w as u32, f.h as u32, f.rgba.clone()) {
                Some(buf) => match image::DynamicImage::ImageRgba8(buf).save(&t) {
                    Ok(_) => self.toast(format!("Guardado: {}", file_name(&t))),
                    Err(e) => self.toast(format!("No se pudo guardar: {e}")),
                },
                None => self.toast("No se pudo preparar la imagen"),
            }
        }
    }

    fn reveal_in_explorer(&mut self) {
        #[cfg(windows)]
        if let Some(p) = &self.current_path {
            use std::os::windows::process::CommandExt;
            let _ = std::process::Command::new("explorer")
                .raw_arg(format!("/select,\"{}\"", clean_path(p)))
                .spawn();
        }
    }

    fn delete_current(&mut self, ctx: &Context) {
        let Some(path) = self.current_path.clone() else {
            return;
        };
        match trash::delete(&path) {
            Ok(_) => {
                self.cache.remove(&path);
                self.files.retain(|p| *p != path);
                self.toast(format!("«{}» enviado a la papelera", file_name(&path)));
                if self.files.is_empty() {
                    self.loaded = None;
                    self.texture = None;
                    self.current_path = None;
                } else {
                    self.index = self.index.min(self.files.len() - 1);
                    self.show_current(ctx);
                }
            }
            Err(e) => self.toast(format!("No se pudo eliminar: {e}")),
        }
    }

    // ── Temporizadores ──

    fn tick_animation(&mut self, ctx: &Context) {
        let Some(l) = self.loaded.clone() else {
            return;
        };
        if l.frames.len() < 2 || self.paused {
            return;
        }
        let now = Instant::now();
        if now >= self.next_frame_at {
            self.frame_idx = (self.frame_idx + 1) % l.frames.len();
            let d = l.frames[self.frame_idx].delay_ms.max(20) as u64;
            self.next_frame_at = now + Duration::from_millis(d);
            self.upload(ctx);
        }
        ctx.request_repaint_after(self.next_frame_at.saturating_duration_since(Instant::now()));
    }

    fn tick_slideshow(&mut self, ctx: &Context) {
        if !self.slideshow || self.files.len() < 2 {
            return;
        }
        let secs = Duration::from_secs_f32(self.settings.slideshow_secs.max(0.5));
        if self.last_slide.elapsed() >= secs && !self.loading {
            self.last_slide = Instant::now();
            self.step(ctx, 1);
        }
        ctx.request_repaint_after(Duration::from_millis(250));
    }

    /// Los vectores se vuelven a rasterizar nítidos cuando el zoom supera la resolución actual.
    fn tick_refine(&mut self, ctx: &Context) {
        let Some(l) = self.loaded.clone() else {
            return;
        };
        if !l.vector || self.refine_pending || self.loading {
            return;
        }
        let since = self.last_zoom_change.elapsed();
        if since < Duration::from_millis(220) {
            ctx.request_repaint_after(Duration::from_millis(240));
            return;
        }
        let ppp = ctx.pixels_per_point();
        let need = (l.logical.0.max(l.logical.1) * self.zoom * ppp).ceil();
        if need > l.tex_px as f32 * 1.2 && l.tex_px < MAX_TEX {
            let px = ((need * 1.5) as u32).clamp(1024, MAX_TEX);
            if let Some(p) = self.current_path.clone() {
                self.refine_pending = true;
                self.spawn(ctx, self.load_id, p, MsgKind::Refine, px, l.page);
            }
        }
    }

    // ── Interfaz ──

    fn ui_bars(&mut self, ctx: &Context, k: &mut Keys) {
        if !self.settings.show_bars || self.fullscreen {
            return;
        }
        egui::TopBottomPanel::top("toolbar").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Abrir…").on_hover_text("Ctrl+O").clicked() {
                    k.open = true;
                }
                ui.separator();
                if ui.button("‹ Anterior").on_hover_text("← / Retroceso").clicked() {
                    k.prev = true;
                }
                if ui.button("Siguiente ›").on_hover_text("→ / Espacio").clicked() {
                    k.next = true;
                }
                ui.separator();
                if ui.button("Ajustar").on_hover_text("0").clicked() {
                    k.fit = true;
                }
                if ui.button("100%").on_hover_text("1").clicked() {
                    k.actual = true;
                }
                if ui.button("Girar").on_hover_text("R / Mayús+R").clicked() {
                    k.rot_cw = true;
                }
                if ui.button("Espejo").on_hover_text("H").clicked() {
                    k.flip = true;
                }
                ui.separator();
                if ui.button("Fondo").on_hover_text("B").clicked() {
                    k.bg = true;
                }
                if ui.button("Info").on_hover_text("I").clicked() {
                    k.info = true;
                }
                if ui.button("Presentación").on_hover_text("S").clicked() {
                    k.slideshow = true;
                }
                if ui.button("Pantalla completa").on_hover_text("F / F11").clicked() {
                    k.fullscreen = true;
                }
                if ui.button("Ayuda").on_hover_text("F1").clicked() {
                    k.help = true;
                }
            });
        });

        let ppp = ctx.pixels_per_point();
        let status = match (&self.current_path, &self.loaded) {
            (Some(p), Some(l)) => {
                let mut s = format!("{}/{}   {}", self.index + 1, self.files.len().max(1), file_name(p));
                s += &format!("   {}×{}", l.pixels.0, l.pixels.1);
                s += &format!("   {:.0}%", self.zoom * ppp * 100.0);
                s += &format!("   {}   {}", l.format, human_size(l.file_size));
                if l.pages > 1 {
                    s += &format!("   pág. {}/{}", l.page + 1, l.pages);
                }
                if l.frames.len() > 1 {
                    s += &format!("   {} fotogramas", l.frames.len());
                }
                s
            }
            (Some(p), None) if self.loading => format!("Cargando {}…", file_name(p)),
            _ => "Sin imagen — arrastra un archivo o pulsa Ctrl+O".to_string(),
        };
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.label(egui::RichText::new(status).weak());
        });
    }

    fn draw_canvas(&mut self, ctx: &Context, ui: &mut egui::Ui) {
        let rect = ui.max_rect();
        self.canvas_rect = rect;
        let resp = ui.interact(rect, egui::Id::new("canvas"), Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        let ppp = ctx.pixels_per_point();
        let dark = self.settings.background != 1;
        let fg = if dark { Color32::from_gray(190) } else { Color32::from_gray(60) };

        let Some(l) = self.loaded.clone() else {
            let msg = if let Some(e) = &self.error {
                format!("No se pudo abrir la imagen\n\n{e}")
            } else if self.loading {
                "Cargando…".to_string()
            } else {
                "Arrastra una imagen aquí\no pulsa Ctrl+O para abrir\n\nF1 = atajos de teclado".to_string()
            };
            painter.text(rect.center(), Align2::CENTER_CENTER, msg, FontId::proportional(18.0), fg);
            self.draw_overlays(ctx, &painter, rect);
            return;
        };
        let Some(tex_id) = self.texture.as_ref().map(|t| t.id()) else {
            return;
        };

        let (lw, lh) = l.logical;
        let (dw, dh) = if self.rot % 2 == 1 { (lh, lw) } else { (lw, lh) };

        let mut fit_zoom = (rect.width() / dw).min(rect.height() / dh);
        if !self.settings.upscale_small {
            fit_zoom = fit_zoom.min(1.0 / ppp);
        }
        if self.fit {
            self.zoom = fit_zoom;
            self.offset = Vec2::ZERO;
        }

        // Zoom con rueda / pellizco, centrado en el cursor.
        if resp.hovered() {
            if let Some(p) = resp.hover_pos() {
                let (scroll, zd) = ctx.input(|i| (i.raw_scroll_delta.y, i.zoom_delta()));
                let factor = zd * (scroll * 0.002).exp();
                if (factor - 1.0).abs() > 1e-4 {
                    self.zoom_at(p, rect.center(), factor);
                }
            }
        }
        // Arrastrar para mover.
        if resp.dragged() {
            self.offset += resp.drag_delta();
            self.fit = false;
            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
        } else if resp.hovered() && !self.fit {
            ctx.set_cursor_icon(egui::CursorIcon::Grab);
        }
        // Doble clic: alternar entre ajustar y 100 %.
        if resp.double_clicked() {
            if self.fit {
                let p = resp.interact_pointer_pos().unwrap_or(rect.center());
                let f = (1.0 / ppp) / self.zoom;
                self.zoom_at(p, rect.center(), f);
            } else {
                self.fit = true;
            }
        }

        let size = vec2(dw * self.zoom, dh * self.zoom);
        let maxx = ((size.x + rect.width()) / 2.0 - 80.0).max(0.0);
        let maxy = ((size.y + rect.height()) / 2.0 - 80.0).max(0.0);
        self.offset.x = self.offset.x.clamp(-maxx, maxx);
        self.offset.y = self.offset.y.clamp(-maxy, maxy);

        // Alinear a píxeles físicos para que el 100 % quede nítido.
        let min = rect.center() + self.offset - size / 2.0;
        let min = pos2((min.x * ppp).round() / ppp, (min.y * ppp).round() / ppp);
        let img_rect = Rect::from_min_size(min, size);

        // Píxeles de pantalla por píxel de textura → vecino más cercano al ampliar mucho.
        let tex_w = l.frames[self.frame_idx.min(l.frames.len() - 1)].w.max(1) as f32;
        let px_scale = self.zoom * lw / tex_w * ppp;
        let want_nearest = !l.vector && px_scale >= 2.0;
        if want_nearest != self.tex_nearest {
            self.tex_nearest = want_nearest;
            self.upload(ctx);
        }

        if self.settings.background == 2 {
            let vis = img_rect.intersect(rect);
            if vis.is_positive() {
                draw_checker(&painter, vis, img_rect.min);
            }
        }
        draw_texture(&painter, tex_id, img_rect, self.rot, self.flip);
        self.draw_overlays(ctx, &painter, rect);
    }

    fn draw_overlays(&mut self, ctx: &Context, painter: &egui::Painter, rect: Rect) {
        if self.loading && self.loaded.is_some() {
            painter.text(
                rect.right_top() + vec2(-14.0, 14.0),
                Align2::RIGHT_TOP,
                "Cargando…",
                FontId::proportional(14.0),
                Color32::from_gray(170),
            );
        }
        if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            painter.rect_filled(rect, 0.0, Color32::from_black_alpha(150));
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                "Suelta aquí para abrir",
                FontId::proportional(26.0),
                Color32::WHITE,
            );
        }
        let toast = self.toast.clone();
        if let Some((msg, t)) = toast {
            if t.elapsed() < Duration::from_millis(2800) {
                let galley = painter.layout_no_wrap(msg, FontId::proportional(15.0), Color32::WHITE);
                let r = Rect::from_center_size(
                    pos2(rect.center().x, rect.max.y - 44.0),
                    galley.size() + vec2(28.0, 16.0),
                );
                painter.rect_filled(r, 8.0, Color32::from_black_alpha(200));
                painter.galley(r.center() - galley.size() / 2.0, galley, Color32::WHITE);
                ctx.request_repaint_after(Duration::from_millis(300));
            } else {
                self.toast = None;
            }
        }
    }

    fn info_rows(&self) -> Vec<(String, String)> {
        let mut rows = Vec::new();
        if let Some(p) = &self.current_path {
            rows.push(("Archivo".to_string(), file_name(p)));
            if let Some(d) = p.parent() {
                rows.push(("Carpeta".to_string(), clean_path(d)));
            }
        }
        if let Some(l) = &self.loaded {
            rows.push(("Formato".to_string(), l.format.clone()));
            rows.push(("Tamaño en disco".to_string(), human_size(l.file_size)));
            if l.vector {
                rows.push(("Dimensiones".to_string(), format!("{:.0} × {:.0} (vectorial, resolución libre)", l.logical.0, l.logical.1)));
            } else {
                rows.push(("Dimensiones".to_string(), format!("{} × {} px", l.pixels.0, l.pixels.1)));
            }
            if l.pages > 1 {
                rows.push(("Páginas".to_string(), l.pages.to_string()));
            }
            if l.frames.len() > 1 {
                rows.push(("Fotogramas".to_string(), l.frames.len().to_string()));
            }
            if l.truncated {
                rows.push(("Aviso".to_string(), "Animación truncada por límite de memoria".to_string()));
            }
            rows.extend(l.exif.iter().cloned());
        }
        rows
    }

    fn ui_windows(&mut self, ctx: &Context) {
        if self.show_info {
            let rows = self.info_rows();
            let mut open = true;
            egui::Window::new("Información").open(&mut open).resizable(false).show(ctx, |ui| {
                egui::Grid::new("info_grid").num_columns(2).spacing([18.0, 4.0]).striped(true).show(ui, |ui| {
                    for (k, v) in &rows {
                        ui.label(egui::RichText::new(k).strong());
                        ui.label(v);
                        ui.end_row();
                    }
                });
            });
            if !open {
                self.show_info = false;
            }
        }
        if self.show_help {
            let mut open = true;
            egui::Window::new("Atajos de teclado").open(&mut open).resizable(false).show(ctx, |ui| {
                let rows = [
                    ("Ctrl+O", "Abrir archivo (o arrastra uno a la ventana)"),
                    ("← →  /  Espacio  /  Retroceso", "Imagen anterior / siguiente"),
                    ("Inicio / Fin", "Primera / última imagen de la carpeta"),
                    ("Rueda del ratón", "Zoom hacia el cursor"),
                    ("Arrastrar  /  doble clic", "Mover  /  alternar Ajustar ↔ 100 %"),
                    ("0  /  1  /  + / −", "Ajustar  /  tamaño real  /  zoom"),
                    ("R  /  Mayús+R  /  H", "Girar derecha / izquierda  /  espejo"),
                    ("B", "Fondo: oscuro, claro, cuadros"),
                    ("U", "Ajustar: ampliar o no las imágenes pequeñas"),
                    ("I", "Información y EXIF"),
                    ("S  /  P", "Presentación  /  pausar animación"),
                    ("Re Pág / Av Pág", "Página anterior / siguiente (PDF y AI)"),
                    ("F  /  F11  /  T", "Pantalla completa  /  ocultar barras"),
                    ("Ctrl+S", "Guardar como PNG, JPG, WebP o BMP"),
                    ("Ctrl+Mayús+C  /  E", "Copiar ruta  /  mostrar en el Explorador"),
                    ("Supr", "Enviar a la papelera"),
                ];
                egui::Grid::new("help_grid").num_columns(2).spacing([22.0, 5.0]).striped(true).show(ui, |ui| {
                    for (k, v) in rows {
                        ui.label(egui::RichText::new(k).strong().monospace());
                        ui.label(v);
                        ui.end_row();
                    }
                });
            });
            if !open {
                self.show_help = false;
            }
        }
        if self.confirm_delete {
            let name = self.current_path.as_deref().map(file_name).unwrap_or_default();
            egui::Window::new("Eliminar imagen")
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(format!("¿Enviar «{name}» a la papelera?"));
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.button("Sí (Enter)").clicked() {
                            self.confirm_delete = false;
                            self.delete_current(ctx);
                        }
                        if ui.button("Cancelar (Esc)").clicked() {
                            self.confirm_delete = false;
                        }
                    });
                });
        }
    }
}

type RgbaBuf = image::ImageBuffer<image::Rgba<u8>, Vec<u8>>;

impl eframe::App for App {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.poll(ctx);
        self.handle_drops(ctx);

        let mut keys = self.read_keys(ctx);
        self.ui_bars(ctx, &mut keys);
        self.perform(ctx, keys);

        self.tick_animation(ctx);
        self.tick_slideshow(ctx);
        self.tick_refine(ctx);

        let bg = match self.settings.background {
            1 => Color32::from_gray(238),
            _ => Color32::from_gray(22),
        };
        egui::CentralPanel::default().frame(egui::Frame::none().fill(bg)).show(ctx, |ui| {
            self.draw_canvas(ctx, ui);
        });
        self.ui_windows(ctx);

        let title = match &self.current_path {
            Some(p) => format!("{} — Prisma  ({}/{})", file_name(p), self.index + 1, self.files.len().max(1)),
            None => "Prisma".to_string(),
        };
        if title != self.last_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.last_title = title;
        }
    }
}
