//! ARC-124: the "Vanilla WoW 2004" skin layer.
//!
//! One home for the redesign's build-time assets (the supplied skin PNGs, the
//! four font families + their OFL notices, embedded via `include_bytes!` -
//! no runtime files, no downloads), their decoded textures (loaded once per
//! context and cached), the atlas coordinates from the brief's `atlas.json`
//! (a build reference; the JSON itself is not shipped), the nine-slice paint
//! recipe from `Skin/Guide.txt`, and the font registration.
//!
//! Every texture draw here is DECORATION painted behind/around real egui
//! widgets. Interaction geometry, Responses, focus and accessibility
//! metadata stay with egui. The skin applies to the Dark appearance (the
//! brief's subject); Light keeps the pre-redesign chrome.
//!
//! The layer is delivered incrementally across the redesign phases (shell ->
//! widgets -> table -> the remaining screens); some items are consumed only
//! by a later phase, so the dead-code lint stays off for this module rather
//! than scattering per-item allows.
#![allow(dead_code)]

use std::sync::Arc;

use egui::{Color32, ColorImage, Pos2, Rect, TextureHandle, TextureOptions};

/// The bundled artwork. 2x transparent skins under `assets/skin/` (the brief
/// ships them at two pixels per logical point).
pub mod art {
    pub const FRAME: &[u8] = include_bytes!("../../../assets/skin/frame.png");
    pub const BOOK: &[u8] = include_bytes!("../../../assets/skin/book.png");
    pub const ICONS: &[u8] = include_bytes!("../../../assets/skin/icons.png");
    pub const MARKS: &[u8] = include_bytes!("../../../assets/skin/marks.png");

    pub const STEEL: &[u8] = include_bytes!("../../../assets/skin/parts/steel.png");
    pub const CRIMSON: &[u8] = include_bytes!("../../../assets/skin/parts/crimson.png");
    pub const SLIM: &[u8] = include_bytes!("../../../assets/skin/parts/slim.png");
    pub const UPDATE: &[u8] = include_bytes!("../../../assets/skin/parts/update.png");
    pub const INSET: &[u8] = include_bytes!("../../../assets/skin/parts/inset.png");
    pub const TAB: &[u8] = include_bytes!("../../../assets/skin/parts/tab.png");
    pub const ACTIVE_TAB: &[u8] = include_bytes!("../../../assets/skin/parts/active-tab.png");
    pub const PANEL: &[u8] = include_bytes!("../../../assets/skin/parts/panel.png");
    pub const DIALOG: &[u8] = include_bytes!("../../../assets/skin/parts/dialog.png");
    pub const TABLE_HEAD: &[u8] = include_bytes!("../../../assets/skin/parts/table-head.png");
    pub const BOX: &[u8] = include_bytes!("../../../assets/skin/parts/box.png");
    pub const CHECKED: &[u8] = include_bytes!("../../../assets/skin/parts/checked.png");
    pub const SOME: &[u8] = include_bytes!("../../../assets/skin/parts/some.png");
    pub const SCROLL_THUMB: &[u8] = include_bytes!("../../../assets/skin/parts/scroll-thumb.png");
    pub const FLOURISH: &[u8] = include_bytes!("../../../assets/skin/parts/flourish.png");
    pub const WORDMARK: &[u8] = include_bytes!("../../../assets/skin/parts/wordmark.png");

    /// The frame's ornaments, cut out of the original frame art (which now
    /// carries plain rails under them) so they can overhang the window body.
    pub const ORN_EAGLE_LEFT: &[u8] =
        include_bytes!("../../../assets/skin/parts/orn-eagle-left.png");
    pub const ORN_EAGLE_RIGHT: &[u8] =
        include_bytes!("../../../assets/skin/parts/orn-eagle-right.png");
    pub const ORN_CREST: &[u8] = include_bytes!("../../../assets/skin/parts/orn-crest.png");
    pub const ORN_KNOT_LEFT: &[u8] = include_bytes!("../../../assets/skin/parts/orn-knot-left.png");
    pub const ORN_KNOT_RIGHT: &[u8] =
        include_bytes!("../../../assets/skin/parts/orn-knot-right.png");

    pub const FONT_ECZAR: &[u8] =
        include_bytes!("../../../assets/skin/fonts/eczar/Eczar_700Bold.ttf");
    pub const FONT_LORA: &[u8] =
        include_bytes!("../../../assets/skin/fonts/lora/Lora_400Regular.ttf");
    pub const FONT_LORA_BOLD: &[u8] =
        include_bytes!("../../../assets/skin/fonts/lora/Lora_700Bold.ttf");
    pub const FONT_LATO: &[u8] =
        include_bytes!("../../../assets/skin/fonts/lato/Lato_400Regular.ttf");
    pub const FONT_LATO_BOLD: &[u8] =
        include_bytes!("../../../assets/skin/fonts/lato/Lato_700Bold.ttf");
    pub const FONT_DMMONO: &[u8] =
        include_bytes!("../../../assets/skin/fonts/dm-mono/DMMono_400Regular.ttf");

    /// The OFL notices travel with the redistributed fonts (the brief's
    /// license rule); embedded so the single portable binary carries them.
    pub const OFL_ECZAR: &str = include_str!("../../../assets/skin/fonts/eczar/OFL.txt");
    pub const OFL_LORA: &str = include_str!("../../../assets/skin/fonts/lora/OFL.txt");
    pub const OFL_LATO: &str = include_str!("../../../assets/skin/fonts/lato/OFL.txt");
    pub const OFL_DMMONO: &str = include_str!("../../../assets/skin/fonts/dm-mono/OFL.txt");
}

/// The icon atlas (`icons.png`, 1254 x 1254, 25 tiles) and the marks atlas
/// (`marks.png`, 320 x 256, 16 white glyphs on transparency). The rects are
/// the brief's `atlas.json` source-pixel rectangles, transcribed here so no
/// runtime JSON file exists.
pub mod atlas {
    use egui::{Pos2, Rect};

    pub const ICONS_PX: [u32; 2] = [1254, 1254];
    pub const MARKS_PX: [u32; 2] = [320, 256];

    /// AF124 (Audit A3): an atlas miss is a programming error dressed as
    /// artwork (the "unknown mark shows an up-arrow" trap). Loud once per
    /// name, silent forever after; the painted fallback stays stable.
    fn warn_unknown_atlas(kind: &str, name: &str) {
        use std::collections::HashSet;
        use std::sync::{Mutex, OnceLock};
        static SEEN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
        let set = SEEN.get_or_init(|| Mutex::new(HashSet::new()));
        let key = format!("{kind}\u{1}{name}");
        let fresh = set.lock().map(|mut g| g.insert(key)).unwrap_or(false);
        if fresh {
            tracing::warn!("unknown atlas {kind} name {name:?} (painted with the fallback)");
        }
    }

    /// `icons.png` tiles by atlas name (source px rect).
    pub fn icon_rect(name: &str) -> [u32; 4] {
        match name {
            "key" => [3, 3, 244, 244],
            "backpack" => [254, 3, 244, 244],
            "compass" => [505, 3, 244, 244],
            "gear" => [755, 3, 244, 244],
            "quill" => [1006, 3, 244, 244],
            "book" => [3, 254, 244, 244],
            "dungeon" => [254, 254, 244, 244],
            "helmet" => [505, 254, 244, 244],
            "quest-pin" => [755, 254, 244, 244],
            "forge" => [1006, 254, 244, 244],
            "auction" => [3, 505, 244, 244],
            "portal" => [254, 505, 244, 244],
            "map" => [505, 505, 244, 244],
            "plus" => [755, 505, 244, 244],
            "coins" => [1006, 505, 244, 244],
            "glove" => [3, 755, 244, 244],
            "globe" => [254, 755, 244, 244],
            "tools" => [505, 755, 244, 244],
            "potion" => [755, 755, 244, 244],
            "question" => [1006, 755, 244, 244],
            "scroll" => [3, 1006, 244, 244],
            "eye" => [254, 1006, 244, 244],
            "chest" => [505, 1006, 244, 244],
            "skull" => [755, 1006, 244, 244],
            "lens" => [1006, 1006, 244, 244],
            // an unknown category gets the stable generic icon (the guide's
            // backpack); never a network lookup, never a name exception.
            // AF124 (Audit A3): the miss is loud in diagnostics (once per
            // name) so a typo cannot silently masquerade as an update.
            _ => {
                warn_unknown_atlas("icon", name);
                [254, 3, 244, 244]
            }
        }
    }

    /// `marks.png` glyphs by atlas name (source px rect).
    pub fn mark_rect(name: &str) -> [u32; 4] {
        match name {
            "up" => [0, 0, 64, 64],
            "refresh" => [64, 0, 64, 64],
            "scan" => [128, 0, 64, 64],
            "folder" => [192, 0, 64, 64],
            "save" => [256, 0, 64, 64],
            "check" => [0, 64, 64, 64],
            "glass" => [64, 64, 64, 64],
            "close" => [128, 64, 64, 64],
            "globe" => [192, 64, 64, 64],
            "clock" => [256, 64, 64, 64],
            "chain" => [0, 128, 64, 64],
            "text" => [64, 128, 64, 64],
            "copy" => [128, 128, 64, 64],
            "open" => [192, 128, 64, 64],
            "trash" => [256, 128, 64, 64],
            "stop" => [0, 192, 64, 64],
            // AF124 (Audit A3): see icon_rect - the fallback is stable, the
            // name is reported.
            _ => {
                warn_unknown_atlas("mark", name);
                [0, 0, 64, 64]
            }
        }
    }

    /// Convert a source-px rect into a 0..1 uv Rect for the given image size.
    pub fn uv(rect: [u32; 4], img: [u32; 2]) -> Rect {
        let [x, y, w, h] = rect;
        let (iw, ih) = (img[0] as f32, img[1] as f32);
        Rect::from_min_max(
            Pos2::new(x as f32 / iw, y as f32 / ih),
            Pos2::new((x + w) as f32 / iw, (y + h) as f32 / ih),
        )
    }
}

/// Decode a PNG into a premultiplied egui `ColorImage` (the texture format).
fn decode_png(bytes: &[u8]) -> ColorImage {
    use png::ColorType;
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let mut reader = decoder
        .read_info()
        .expect("embedded skin PNG must be readable");
    let mut buf = vec![0u8; reader.output_buffer_size().unwrap_or(0)];
    let palette: Vec<u8> = reader
        .info()
        .palette
        .as_deref()
        .map(<[u8]>::to_vec)
        .unwrap_or_default();
    let info = reader
        .next_frame(&mut buf)
        .expect("embedded skin PNG must decode");
    let (w, h) = (info.width as usize, info.height as usize);
    match info.color_type {
        ColorType::Rgba => {}
        ColorType::Rgb => {
            let mut rgba = vec![0u8; w * h * 4];
            for i in 0..w * h {
                rgba[i * 4..i * 4 + 3].copy_from_slice(&buf[i * 3..i * 3 + 3]);
                rgba[i * 4 + 3] = 255;
            }
            buf = rgba;
        }
        ColorType::Grayscale => {
            let mut rgba = vec![0u8; w * h * 4];
            for i in 0..w * h {
                let g = buf.get(i).copied().unwrap_or(0);
                rgba[i * 4..i * 4 + 3].copy_from_slice(&[g, g, g]);
                rgba[i * 4 + 3] = 255;
            }
            buf = rgba;
        }
        ColorType::GrayscaleAlpha => {
            let mut rgba = vec![0u8; w * h * 4];
            for i in 0..w * h {
                let (g, a) = (
                    buf.get(i * 2).copied().unwrap_or(0),
                    buf.get(i * 2 + 1).copied().unwrap_or(0),
                );
                rgba[i * 4..i * 4 + 3].copy_from_slice(&[g, g, g]);
                rgba[i * 4 + 3] = a;
            }
            buf = rgba;
        }
        other => {
            if other != png::ColorType::Indexed || palette.is_empty() {
                panic!("unsupported skin PNG color type {other:?}");
            }
            let mut rgba = vec![0u8; w * h * 4];
            for i in 0..w * h {
                let idx = buf.get(i).copied().unwrap_or(0) as usize;
                if let Some(p) = idx.checked_mul(4).and_then(|o| palette.get(o..o + 4)) {
                    rgba[i * 4..i * 4 + 4].copy_from_slice(p);
                }
            }
            buf = rgba;
        }
    }
    // Straight PNG bytes. ColorImage performs the premultiplication.
    ColorImage::from_rgba_unmultiplied([w, h], &buf)
}

/// The decoded, uploaded textures. Linear filtering: the skin art is
/// painted art (the guide); the app's own pixel art keeps its existing
/// nearest-neighbor path elsewhere.
pub struct SkinTextures {
    frame: TextureHandle,
    wordmark: TextureHandle,
    flourish: TextureHandle,
    steel: TextureHandle,
    crimson: TextureHandle,
    slim: TextureHandle,
    update: TextureHandle,
    inset: TextureHandle,
    tab: TextureHandle,
    active_tab: TextureHandle,
    panel: TextureHandle,
    dialog: TextureHandle,
    table_head: TextureHandle,
    box_idle: TextureHandle,
    box_checked: TextureHandle,
    box_some: TextureHandle,
    scroll_thumb: TextureHandle,
    book: TextureHandle,
    icons: TextureHandle,
    marks: TextureHandle,
    /// in `ornament::ALL` order
    ornaments: Vec<TextureHandle>,
}

const TEXTURE_OPTS: TextureOptions = TextureOptions::LINEAR;

impl SkinTextures {
    fn load(ctx: &egui::Context) -> Self {
        let tex =
            |name: &str, bytes: &[u8]| ctx.load_texture(name, decode_png(bytes), TEXTURE_OPTS);
        Self {
            frame: tex("af-skin-frame", art::FRAME),
            wordmark: tex("af-skin-wordmark", art::WORDMARK),
            flourish: tex("af-skin-flourish", art::FLOURISH),
            steel: tex("af-skin-steel", art::STEEL),
            crimson: tex("af-skin-crimson", art::CRIMSON),
            slim: tex("af-skin-slim", art::SLIM),
            update: tex("af-skin-update", art::UPDATE),
            inset: tex("af-skin-inset", art::INSET),
            tab: tex("af-skin-tab", art::TAB),
            active_tab: tex("af-skin-active-tab", art::ACTIVE_TAB),
            panel: tex("af-skin-panel", art::PANEL),
            dialog: tex("af-skin-dialog", art::DIALOG),
            table_head: tex("af-skin-table-head", art::TABLE_HEAD),
            box_idle: tex("af-skin-box", art::BOX),
            box_checked: tex("af-skin-checked", art::CHECKED),
            box_some: tex("af-skin-some", art::SOME),
            scroll_thumb: tex("af-skin-scroll-thumb", art::SCROLL_THUMB),
            book: tex("af-skin-book", art::BOOK),
            icons: tex("af-skin-icons", art::ICONS),
            marks: tex("af-skin-marks", art::MARKS),
            ornaments: ornament::ALL.iter().map(|o| tex(o.name, o.bytes)).collect(),
        }
    }
}

/// The skin textures, decoded and uploaded once per context (cached).
pub fn textures(ctx: &egui::Context) -> Arc<SkinTextures> {
    let key = egui::Id::NULL.with("af-skin-textures");
    if let Some(t) = ctx.data_mut(|d| d.get_temp::<Arc<SkinTextures>>(key)) {
        return t;
    }
    let t = Arc::new(SkinTextures::load(ctx));
    ctx.data_mut(|d| d.insert_temp(key, t.clone()));
    t
}

/// Whether the vanilla skin is the active chrome this frame, mirrored into
/// the context so free widget helpers (header cells, row painters) that have
/// no `AppGui` handle can gate on it. Set by `paint_vanilla_backdrop`.
pub fn set_active(ctx: &egui::Context, on: bool) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::NULL.with("af-skin-active"), on));
}

/// Read the frame's skin-active mirror (false until the backdrop sets it).
pub fn active(ctx: &egui::Context) -> bool {
    ctx.data(|d| {
        d.get_temp::<bool>(egui::Id::NULL.with("af-skin-active"))
            .unwrap_or(false)
    })
}

/// The nine-slice source cuts per part shape, in source pixels from both
/// opposing edges (the guide's measured table), stored as logical-point caps
/// (the source is 2x, so `px / 2` points on each destination end).
pub mod cuts {
    /// (x cut px, y cut px) per the guide's texture recipe.
    pub const STEEL: (f32, f32) = (18.0, 18.0);
    pub const CRIMSON: (f32, f32) = (18.0, 18.0);
    pub const SLIM: (f32, f32) = (18.0, 18.0);
    pub const UPDATE: (f32, f32) = (18.0, 18.0);
    pub const INSET: (f32, f32) = (18.0, 18.0);
    pub const TAB: (f32, f32) = (26.0, 18.0);
    pub const ACTIVE_TAB: (f32, f32) = (26.0, 18.0);
    pub const PANEL: (f32, f32) = (26.0, 18.0);
    pub const DIALOG: (f32, f32) = (80.0, 56.0);
}

/// Paint a nine-slice: corners unchanged, edges stretched along one axis,
/// center from the middle patch. Caps use half the source cut in logical
/// points, clamped to at most half the destination (the guide's recipe); the
/// shared edges snap to the same coordinates on both sides of a seam so
/// adjacent quads never gap.
pub fn paint_nine(
    painter: &egui::Painter,
    tex: &TextureHandle,
    img_px: [u32; 2],
    cut: (f32, f32),
    rect: Rect,
    tint: Color32,
) {
    if rect.area() <= 0.0 {
        return;
    }
    let (iw, ih) = (img_px[0] as f32, img_px[1] as f32);
    let (cx, cy) = cut;
    // destination caps: cut px / 2 logical pt, clamped to half the rect
    let cap_x = (cx / 2.0).min(rect.width() / 2.0);
    let cap_y = (cy / 2.0).min(rect.height() / 2.0);
    let xs = [
        rect.min.x,
        rect.min.x + cap_x,
        rect.max.x - cap_x,
        rect.max.x,
    ];
    let ys = [
        rect.min.y,
        rect.min.y + cap_y,
        rect.max.y - cap_y,
        rect.max.y,
    ];
    let us = [0.0, cx / iw, 1.0 - cx / iw, 1.0];
    let vs = [0.0, cy / ih, 1.0 - cy / ih, 1.0];
    let id = tex.id();
    for i in 0..3 {
        for j in 0..3 {
            // degenerate middle spans (rect smaller than the caps) collapse
            let (x0, x1) = (xs[i].min(xs[i + 1]), xs[i + 1]);
            let (y0, y1) = (ys[j].min(ys[j + 1]), ys[j + 1]);
            if x1 - x0 <= 0.0 || y1 - y0 <= 0.0 {
                continue;
            }
            let r = Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y1));
            let uv = Rect::from_min_max(Pos2::new(us[i], vs[j]), Pos2::new(us[i + 1], vs[j + 1]));
            painter.image(id, r, uv, tint);
        }
    }
}

/// Part source sizes in px (the texture's own extent, for uv math).
pub mod px {
    pub const STEEL: [u32; 2] = [304, 80];
    pub const CRIMSON: [u32; 2] = [304, 80];
    pub const SLIM: [u32; 2] = [208, 60];
    pub const UPDATE: [u32; 2] = [208, 60];
    pub const INSET: [u32; 2] = [304, 80];
    pub const TAB: [u32; 2] = [372, 96];
    pub const PANEL: [u32; 2] = [240, 200];
    pub const DIALOG: [u32; 2] = [384, 288];
    pub const TABLE_HEAD: [u32; 2] = [384, 76];
    pub const CHECK_BOX: [u32; 2] = [40, 40];
    pub const SCROLL_THUMB: [u32; 2] = [38, 152];
    pub const FRAME: [u32; 2] = [1536, 1024];
    pub const FLOURISH: [u32; 2] = [384, 32];
    pub const WORDMARK: [u32; 2] = [1456, 124];
    pub const BOOK: [u32; 2] = [1536, 1024];
}

impl SkinTextures {
    pub fn steel(&self) -> &TextureHandle {
        &self.steel
    }
    pub fn crimson(&self) -> &TextureHandle {
        &self.crimson
    }
    pub fn slim(&self) -> &TextureHandle {
        &self.slim
    }
    pub fn update(&self) -> &TextureHandle {
        &self.update
    }
    pub fn inset(&self) -> &TextureHandle {
        &self.inset
    }
    pub fn tab(&self) -> &TextureHandle {
        &self.tab
    }
    pub fn active_tab(&self) -> &TextureHandle {
        &self.active_tab
    }
    pub fn panel(&self) -> &TextureHandle {
        &self.panel
    }
    pub fn dialog(&self) -> &TextureHandle {
        &self.dialog
    }
    pub fn table_head(&self) -> &TextureHandle {
        &self.table_head
    }
    pub fn scroll_thumb(&self) -> &TextureHandle {
        &self.scroll_thumb
    }
    pub fn frame(&self) -> &TextureHandle {
        &self.frame
    }
    pub fn wordmark(&self) -> &TextureHandle {
        &self.wordmark
    }
    pub fn flourish(&self) -> &TextureHandle {
        &self.flourish
    }
    pub fn book(&self) -> &TextureHandle {
        &self.book
    }

    /// Paint an `icons.png` tile (painted category/tab art).
    pub fn paint_icon(&self, painter: &egui::Painter, rect: Rect, name: &str, tint: Color32) {
        if rect.area() <= 0.0 {
            return;
        }
        let uv = atlas::uv(atlas::icon_rect(name), atlas::ICONS_PX);
        painter.image(self.icons.id(), rect, uv, tint);
    }

    /// Paint a `marks.png` glyph, tinted to the semantic foreground color.
    pub fn paint_mark(&self, painter: &egui::Painter, rect: Rect, name: &str, tint: Color32) {
        if rect.area() <= 0.0 {
            return;
        }
        let uv = atlas::uv(atlas::mark_rect(name), atlas::MARKS_PX);
        painter.image(self.marks.id(), rect, uv, tint);
    }

    /// One checkbox square (box / checked / some), scaled as a square.
    pub fn paint_check_state(&self, painter: &egui::Painter, rect: Rect, state: CheckState) {
        let tex = match state {
            CheckState::Off => &self.box_idle,
            CheckState::On => &self.box_checked,
            CheckState::Some => &self.box_some,
        };
        painter.image(
            tex.id(),
            rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
    }

    /// Source and destination share all grid edges. Only the two plain rail
    /// spans absorb extra width. The ornaments are not in frame.png: they
    /// are separate sprites (`paint_ornaments`), painted over this.
    pub fn paint_background(&self, painter: &egui::Painter, rect: Rect) {
        let w = rect.width();
        let h = rect.height();
        if w <= 0.0 || h <= 0.0 || !w.is_finite() || !h.is_finite() {
            return;
        }
        let ppp = painter.ctx().pixels_per_point();
        let snap = |p: f32| (p * ppp).round() / ppp;
        let s = frame_scale(rect.size());
        let x = [
            0.0,
            240.0 * s,
            w * 0.5 - 158.0 * s,
            w * 0.5 + 158.0 * s,
            w - 240.0 * s,
            w,
        ]
        .map(|v| snap(rect.min.x + v));
        let y = [0.0, 204.0 * s, h - 124.0 * s, h].map(|v| snap(rect.min.y + v));
        let u = [0.0_f32, 240.0, 610.0, 926.0, 1296.0, 1536.0].map(|v| v / 1536.0);
        let v = [0.0_f32, 204.0, 900.0, 1024.0].map(|p| p / 1024.0);
        let id = self.frame.id();
        for j in 0..3 {
            for i in 0..5 {
                if x[i] >= x[i + 1] || y[j] >= y[j + 1] {
                    continue;
                }
                let dst = Rect::from_min_max(Pos2::new(x[i], y[j]), Pos2::new(x[i + 1], y[j + 1]));
                let uv = Rect::from_min_max(Pos2::new(u[i], v[j]), Pos2::new(u[i + 1], v[j + 1]));
                painter.image(id, dst, uv, Color32::WHITE);
            }
        }
    }

    /// The eagles, the crest and the corner knots, placed where the frame
    /// art had them and then pushed outward by `overhang` (0 = flush, 1 =
    /// the full `ornament::Ornament::out` offset). With a transparent
    /// window margin around `body`, the pushed part hangs outside the
    /// rectangle. The painter's clip must allow that (see `chrome`).
    pub fn paint_ornaments(&self, painter: &egui::Painter, body: Rect, overhang: f32) {
        if body.width() <= 0.0 || body.height() <= 0.0 {
            return;
        }
        let s = frame_scale(body.size());
        for (o, tex) in ornament::ALL.iter().zip(&self.ornaments) {
            let r = o.rect_in(body, s, overhang);
            painter.image(
                tex.id(),
                r,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        }
    }
}

/// The frame art's scale for a body of `size` points (the art is drawn at
/// most at 0.94 of its 1536 x 1024 source pixels per point).
pub fn frame_scale(size: egui::Vec2) -> f32 {
    0.94_f32.min(size.x / 1536.0).min(size.y / 1024.0)
}

/// The ornament sprites: where each one sat in the original 1536 x 1024
/// frame art (its sprite canvas, baked drop shadow included), which corner
/// or edge it is anchored to, and how far it moves outward to overhang the
/// window body. All numbers are frame-art pixels.
pub mod ornament {
    use egui::{Pos2, Rect, Vec2};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Anchor {
        TopLeft,
        TopCenter,
        TopRight,
        BottomLeft,
        BottomRight,
    }

    pub struct Ornament {
        pub name: &'static str,
        pub bytes: &'static [u8],
        /// sprite canvas origin in the frame art, px
        pub at: [f32; 2],
        /// sprite size, px (the PNG's own extent)
        pub size: [f32; 2],
        pub anchor: Anchor,
        /// outward offset at full overhang, px
        pub out: [f32; 2],
    }

    pub const FRAME_W: f32 = 1536.0;
    pub const FRAME_H: f32 = 1024.0;

    /// The deepest overhang past the body edge, frame px: the window margin
    /// must be at least this deep for nothing to clip.
    pub const MAX_OVERHANG: f32 = 22.0;

    pub const ALL: [Ornament; 5] = [
        Ornament {
            name: "af-skin-orn-eagle-left",
            bytes: super::art::ORN_EAGLE_LEFT,
            at: [2.0, 1.0],
            size: [157.0, 207.0],
            anchor: Anchor::TopLeft,
            out: [-22.0, -22.0],
        },
        Ornament {
            name: "af-skin-orn-crest",
            bytes: super::art::ORN_CREST,
            at: [642.0, 1.0],
            size: [253.0, 63.0],
            anchor: Anchor::TopCenter,
            out: [0.0, -20.0],
        },
        Ornament {
            name: "af-skin-orn-eagle-right",
            bytes: super::art::ORN_EAGLE_RIGHT,
            at: [1378.0, 1.0],
            size: [156.0, 206.0],
            anchor: Anchor::TopRight,
            out: [22.0, -22.0],
        },
        Ornament {
            name: "af-skin-orn-knot-left",
            bytes: super::art::ORN_KNOT_LEFT,
            at: [2.0, 902.0],
            size: [135.0, 119.0],
            anchor: Anchor::BottomLeft,
            out: [-16.0, 16.0],
        },
        Ornament {
            name: "af-skin-orn-knot-right",
            bytes: super::art::ORN_KNOT_RIGHT,
            at: [1402.0, 912.0],
            size: [133.0, 106.0],
            anchor: Anchor::BottomRight,
            out: [16.0, 16.0],
        },
    ];

    impl Ornament {
        /// The sprite's rect for a frame painted into `body` at scale `s`.
        /// Corners keep their distance to their own corner, the crest keeps
        /// its distance to the center line (the frame's nine-slice grid).
        pub fn rect_in(&self, body: Rect, s: f32, overhang: f32) -> Rect {
            let [x, y] = self.at;
            let [w, h] = self.size;
            let left = match self.anchor {
                Anchor::TopLeft | Anchor::BottomLeft => body.min.x + x * s,
                Anchor::TopCenter => body.center().x + (x - FRAME_W / 2.0) * s,
                Anchor::TopRight | Anchor::BottomRight => body.max.x - (FRAME_W - x) * s,
            };
            let top = match self.anchor {
                Anchor::TopLeft | Anchor::TopCenter | Anchor::TopRight => body.min.y + y * s,
                Anchor::BottomLeft | Anchor::BottomRight => body.max.y - (FRAME_H - y) * s,
            };
            let shift = Vec2::new(self.out[0], self.out[1]) * s * overhang;
            Rect::from_min_size(Pos2::new(left, top) + shift, Vec2::new(w, h) * s)
        }
    }
}

/// The checkbox states of the atlas's three squares.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CheckState {
    Off,
    On,
    Some,
}

/// The skin's semantic palette (the guide's colors, named).
pub mod ink {
    use egui::Color32;
    /// #FFDC73 - heading gold
    pub const GOLD: Color32 = Color32::from_rgb(0xFF, 0xDC, 0x73);
    /// #FFF1AD - focus / active label
    pub const FOCUS: Color32 = Color32::from_rgb(0xFF, 0xF1, 0xAD);
    /// #FAF3E6 - body ivory
    pub const IVORY: Color32 = Color32::from_rgb(0xFA, 0xF3, 0xE6);
    /// #DCD8C8 - secondary value
    pub const VALUE: Color32 = Color32::from_rgb(0xDC, 0xD8, 0xC8);
    /// #B2AEAA - folder text
    pub const FOLDER: Color32 = Color32::from_rgb(0xB2, 0xAE, 0xAA);
    /// #C9B991 - provider / time
    pub const PROVIDER: Color32 = Color32::from_rgb(0xC9, 0xB9, 0x91);
    /// #71EF85 - update + arrow
    pub const UPDATE: Color32 = Color32::from_rgb(0x71, 0xEF, 0x85);
    /// #FFB19A - remove action
    pub const REMOVE: Color32 = Color32::from_rgb(0xFF, 0xB1, 0x9A);
    /// #121517 - odd row
    pub const ROW_ODD: Color32 = Color32::from_rgb(0x12, 0x15, 0x17);
    /// #1E2123 - even row
    pub const ROW_EVEN: Color32 = Color32::from_rgb(0x1E, 0x21, 0x23);
    /// #504022 - selected gradient, left
    pub const SEL_LEFT: Color32 = Color32::from_rgb(0x50, 0x40, 0x22);
    /// #302916 - selected gradient, right
    pub const SEL_RIGHT: Color32 = Color32::from_rgb(0x30, 0x29, 0x16);
    /// #0C1015 - log surface
    pub const LOG: Color32 = Color32::from_rgb(0x0C, 0x10, 0x15);
    /// #C7AF78 - log timestamp
    pub const TIMESTAMP: Color32 = Color32::from_rgb(0xC7, 0xAF, 0x78);
    /// #422611 - parchment ink
    pub const PARCH_INK: Color32 = Color32::from_rgb(0x42, 0x26, 0x11);
    /// #7A2C15 - parchment heading
    pub const PARCH_HEAD: Color32 = Color32::from_rgb(0x7A, 0x2C, 0x15);
    /// the deep navy behind the focus outline gap
    pub const OUTLINE_GAP: Color32 = Color32::from_rgb(0x0A, 0x0D, 0x10);
}

/// The skin's named font families (registered into egui by [`font::install`]).
pub mod font {
    use super::art;
    use egui::{FontDefinitions, FontFamily, FontId};

    pub const ECZAR: &str = "eczar-bold";
    pub const LORA: &str = "lora";
    pub const LORA_BOLD: &str = "lora-bold";
    pub const LATO: &str = "lato";
    pub const LATO_BOLD: &str = "lato-bold";
    pub const MONO: &str = "dm-mono";

    /// The guide's type scale (logical points).
    pub const GROUP_HEADING_PT: f32 = 24.0; // Eczar Bold 22-27
    pub const PARCH_HEADING_PT: f32 = 34.0; // Eczar Bold 33-36 (Help)
    pub const TAB_PT: f32 = 19.0; // Lora Bold
    pub const ACTION_PT: f32 = 16.0; // Lora Bold 15-17 (buttons, headers)
    pub const HELP_BODY_PT: f32 = 17.0; // Lora Regular
    pub const NAME_PT: f32 = 17.5; // Lato Bold
    pub const VALUE_PT: f32 = 15.5; // Lato Regular 15-16
    pub const FOLDER_PT: f32 = 14.0; // Lato Regular 14
    pub const ROW_ACTION_PT: f32 = 14.0; // Lato Bold 14
    pub const LOG_PT: f32 = 16.5; // DM Mono
    pub const MODAL_PATH_PT: f32 = 14.5; // DM Mono

    fn family(name: &'static str) -> FontFamily {
        FontFamily::Name(name.into())
    }

    pub fn group_heading() -> FontId {
        FontId::new(GROUP_HEADING_PT, family(ECZAR))
    }
    pub fn parch_heading() -> FontId {
        FontId::new(PARCH_HEADING_PT, family(ECZAR))
    }
    pub fn tab() -> FontId {
        FontId::new(TAB_PT, family(LORA_BOLD))
    }
    pub fn action() -> FontId {
        FontId::new(ACTION_PT, family(LORA_BOLD))
    }
    pub fn help_body() -> FontId {
        FontId::new(HELP_BODY_PT, family(LORA))
    }
    pub fn addon_name() -> FontId {
        FontId::new(NAME_PT, family(LATO_BOLD))
    }
    pub fn lato_bold_family() -> egui::FontFamily {
        family(LATO_BOLD)
    }
    pub fn value() -> FontId {
        FontId::new(VALUE_PT, family(LATO))
    }
    pub fn folder() -> FontId {
        FontId::new(FOLDER_PT, family(LATO))
    }
    pub fn row_action() -> FontId {
        FontId::new(ROW_ACTION_PT, family(LATO_BOLD))
    }
    pub fn log() -> FontId {
        FontId::new(LOG_PT, family(MONO))
    }
    pub fn modal_path() -> FontId {
        FontId::new(MODAL_PATH_PT, family(MONO))
    }

    /// Register the four redistributed families (named families for the
    /// explicit sites; Lato also leads the Proportional fallback chain and
    /// DM Mono leads Monospace - the OS faces stay behind them for any
    /// missing glyph, per the guide's fallback rule).
    pub fn install(defs: &mut FontDefinitions) {
        let data = |b: &'static [u8]| std::sync::Arc::new(egui::FontData::from_static(b));
        defs.font_data.insert(ECZAR.into(), data(art::FONT_ECZAR));
        defs.font_data.insert(LORA.into(), data(art::FONT_LORA));
        defs.font_data
            .insert(LORA_BOLD.into(), data(art::FONT_LORA_BOLD));
        defs.font_data.insert(LATO.into(), data(art::FONT_LATO));
        defs.font_data
            .insert(LATO_BOLD.into(), data(art::FONT_LATO_BOLD));
        defs.font_data.insert(MONO.into(), data(art::FONT_DMMONO));
        // AF124 (Audit F3): the six faces above are display fonts with real
        // cmap gaps (no U+2191/2193 arrow glyphs). A named family that
        // registers ONE face paints those code points as boxes - the Help
        // tab's missing-glyph defect. Every named family gets the full
        // deduplicated chain: its own primary face first, then the other
        // bundled skin faces, then egui's default proportional and
        // monospace chains (the system/bundled fallbacks).
        let skin_all = [ECZAR, LORA, LORA_BOLD, LATO, LATO_BOLD, MONO];
        let default_chains: Vec<String> = [FontFamily::Proportional, FontFamily::Monospace]
            .into_iter()
            .flat_map(|fam| {
                defs.families
                    .get(&fam)
                    .into_iter()
                    .flat_map(|d| d.iter().cloned())
            })
            .collect();
        let chain_for = |primary: &str| -> Vec<String> {
            let mut chain: Vec<String> = vec![primary.to_string()];
            let push = |name: &str, chain: &mut Vec<String>| {
                if !chain.iter().any(|c| c == name) {
                    chain.push(name.to_string());
                }
            };
            for f in skin_all {
                push(f, &mut chain);
            }
            for name in &default_chains {
                push(name, &mut chain);
            }
            chain
        };
        for name in skin_all {
            let chain = chain_for(name);
            defs.families.insert(FontFamily::Name(name.into()), chain);
        }
        if let Some(fam) = defs.families.get_mut(&FontFamily::Proportional) {
            fam.insert(0, LATO.to_string());
        }
        if let Some(fam) = defs.families.get_mut(&FontFamily::Monospace) {
            fam.insert(0, MONO.to_string());
        }
    }
}

/// The skin geometry tokens (logical points at 100%; the guide's landmarks).
pub mod geom {
    /// the 1440-wide wordmark box (728 x 62 with intentional transparent margins)
    pub const WORDMARK_W: f32 = 728.0;
    pub const WORDMARK_H: f32 = 62.0;
    /// title center at 8.4% of the client height (01: 87/1040, 08: 46/540)
    pub const TITLE_Y_FRAC: f32 = 0.0845;
    /// the tab strip's top at 12.1% of the client height (01: 126/1040, 08: 67/540)
    pub const TAB_TOP_FRAC: f32 = 0.121;
    /// the footer rule at 91.3% of the client height (01: y 950/1040)
    pub const FOOT_RULE_FRAC: f32 = 0.0865;
    pub const TAB_H: f32 = 48.0;
    pub const TAB_H_COMPACT: f32 = 33.0;
    pub const TAB_ICON: f32 = 34.0;
    pub const TAB_ICON_COMPACT: f32 = 24.0;
    pub const TAB_GAP: f32 = 5.0;
    /// the content column margins (01: x 50 of 1440, 08: x 28 of 820)
    pub const CONTENT_MARGIN: f32 = 50.0;
    pub const CONTENT_MARGIN_COMPACT: f32 = 28.0;
    /// the edition selector (01: 238 x 44)
    pub const SELECTOR_W: f32 = 238.0;
    pub const SELECTOR_H: f32 = 44.0;
    pub const SELECTOR_H_COMPACT: f32 = 34.0;
    /// the framed category-icon slot (01: icon 42, between checkbox and
    /// name, comfortable density only); the lane is the slot + the gaps
    pub const ROW_ICON: f32 = 42.0;
    pub const ROW_ICON_LANE: f32 = 54.0;
    /// the footer's small framed state icon (01: the app key, y 975 band)
    pub const FOOT_ICON: f32 = 26.0;
    /// the removal dialog medallion (07: the skull overlapping the top edge)
    pub const MEDALLION: f32 = 56.0;
}

/// Nine-slice WITHOUT the center cell (the border only): the corner caps +
/// the four stretched edges, so a host Frame's own fill is the field and
/// foreground content never sits under a painted patch.
fn paint_border_nine(
    painter: &egui::Painter,
    id: egui::TextureId,
    img_px: [u32; 2],
    (cx, cy): (f32, f32),
    rect: Rect,
) {
    let (iw, ih) = (img_px[0] as f32, img_px[1] as f32);
    let cap_x = (cx / 2.0).min(rect.width() / 2.0);
    let cap_y = (cy / 2.0).min(rect.height() / 2.0);
    let xs = [
        rect.min.x,
        rect.min.x + cap_x,
        rect.max.x - cap_x,
        rect.max.x,
    ];
    let ys = [
        rect.min.y,
        rect.min.y + cap_y,
        rect.max.y - cap_y,
        rect.max.y,
    ];
    let us = [0.0, cx / iw, 1.0 - cx / iw, 1.0];
    let vs = [0.0, cy / ih, 1.0 - cy / ih, 1.0];
    for i in 0..3 {
        for j in 0..3 {
            if i == 1 && j == 1 {
                continue; // the field is the host Frame's fill, not art
            }
            let (x0, x1) = (xs[i].min(xs[i + 1]), xs[i + 1]);
            let (y0, y1) = (ys[j].min(ys[j + 1]), ys[j + 1]);
            if x1 - x0 <= 0.0 || y1 - y0 <= 0.0 {
                continue;
            }
            let r = Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y1));
            let uv = Rect::from_min_max(Pos2::new(us[i], vs[j]), Pos2::new(us[i + 1], vs[j + 1]));
            painter.image(id, r, uv, Color32::WHITE);
        }
    }
}

/// Nine-slice the dialog art WITHOUT the center cell: the border only.
fn paint_nine_border(ctx: &egui::Context, painter: &egui::Painter, rect: Rect) {
    let tex = textures(ctx);
    paint_border_nine(painter, tex.dialog().id(), px::DIALOG, cuts::DIALOG, rect);
}

/// A control's skin state, resolved from an egui Response + enabled flag.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct State {
    pub hovered: bool,
    pub pressed: bool,
    pub focused: bool,
    pub disabled: bool,
}

impl State {
    pub fn of(resp: &egui::Response, enabled: bool) -> Self {
        Self {
            hovered: enabled && resp.hovered(),
            pressed: enabled && resp.is_pointer_button_down_on(),
            focused: enabled && resp.has_focus(),
            disabled: !enabled,
        }
    }

    /// The texture tint for the state: resting full, hover keeps the face
    /// (the center-out glow is painted on top), press darkens the center,
    /// disabled mutes the face while the label stays legible.
    pub fn tint(&self) -> Color32 {
        if self.disabled {
            Color32::from_rgb(150, 150, 150)
        } else if self.pressed {
            Color32::from_rgb(208, 208, 208)
        } else {
            Color32::WHITE
        }
    }
}

/// Paint the focus treatment: a 2 pt pale-gold outline with a 1 pt dark gap
/// (the guide), drawn around the control's rect.
pub fn paint_focus_ring(painter: &egui::Painter, rect: Rect, stroke: f32) {
    let gap = egui::Stroke::new(1.0 + stroke * 0.5, ink::OUTLINE_GAP);
    let ring = egui::Stroke::new(stroke, ink::FOCUS);
    painter.rect_stroke(rect.shrink(0.5), 0.0, gap, egui::StrokeKind::Inside);
    painter.rect_stroke(
        rect.shrink(0.5 + 1.0 + stroke * 0.25),
        0.0,
        ring,
        egui::StrokeKind::Inside,
    );
}

/// A subtle center-out hover glow. The nested rectangles are clipped to the
/// control, so the effect brightens the middle without painting an outline.
/// The animation also runs while unhovered so the glow fades away cleanly.
pub fn paint_hover_glow(ui: &egui::Ui, rect: Rect, id: egui::Id, hovered: bool) {
    let t = ui.ctx().animate_bool_with_time(id, hovered, 0.12);
    if t <= 0.001 || rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let p = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    let center = rect.center();
    let layers = 6;
    // Paint the large, faint layer first and the smaller, brighter layers on
    // top. Scaling every layer with `t` makes the glow travel outward from
    // the center instead of appearing as a rectangular rim.
    for layer in (0..layers).rev() {
        let f = (layer + 1) as f32 / layers as f32;
        let scale = (0.30 + 0.70 * f) * t;
        let layer_rect = Rect::from_center_size(center, rect.size() * scale);
        let alpha = ((5.0 + 13.0 * (1.0 - f)) * t).round() as u8;
        let rounding = layer_rect.width().min(layer_rect.height()) * 0.18;
        p.rect_filled(
            layer_rect,
            rounding,
            Color32::from_rgba_unmultiplied(255, 241, 173, alpha),
        );
    }
}

/// The window-size class driving the compact geometry switches.
pub fn compact(width_pt: f32) -> bool {
    width_pt < 1100.0
}

/// The skin's content inset (the guide: at 1440 the content spans x 50 to
/// 1390; at 820 x 28). The rails are a fixed art footprint, so the inset
/// tracks the window width between the two landmarks and holds at the ends.
pub fn content_margin(width_pt: f32) -> f32 {
    let m = geom::CONTENT_MARGIN * width_pt / 1440.0;
    m.clamp(geom::CONTENT_MARGIN_COMPACT, geom::CONTENT_MARGIN)
}

/// The reusable control painters (phase 2). Every helper paints the supplied
/// nine-slice face + the guide's interaction feedback (center-out hover glow,
/// press darken, focus ring) on `ui.painter()` and places the REAL egui widget into
/// the same rect with its own frame off, so the Response, hit area, focus,
/// keyboard and accessibility metadata stay egui's; the face is painted
/// BEFORE the glyph (insertion order = z) and the state overlays are painted
/// on the border after the Response exists.
pub mod ctl {
    use super::{
        ink, paint_focus_ring, paint_hover_glow, paint_nine, textures, SkinTextures, State,
    };
    use egui::{Color32, FontId, Id, Pos2, Rect, Stroke, TextureHandle};

    /// Which supplied part paints a control's face.
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub enum Part {
        /// raised iron - the secondary verbs
        Steel,
        /// lacquer-red - the one main action
        Crimson,
        /// the neutral row control
        Slim,
        /// the short red row control
        Update,
        /// the recessed field well
        Inset,
    }

    impl Part {
        fn geom(self) -> ([u32; 2], (f32, f32)) {
            use super::{cuts, px};
            match self {
                Part::Steel => (px::STEEL, cuts::STEEL),
                Part::Crimson => (px::CRIMSON, cuts::CRIMSON),
                Part::Slim => (px::SLIM, cuts::SLIM),
                Part::Update => (px::UPDATE, cuts::UPDATE),
                Part::Inset => (px::INSET, cuts::INSET),
            }
        }
        fn tex<'a>(&self, t: &'a SkinTextures) -> &'a TextureHandle {
            match self {
                Part::Steel => t.steel(),
                Part::Crimson => t.crimson(),
                Part::Slim => t.slim(),
                Part::Update => t.update(),
                Part::Inset => t.inset(),
            }
        }
    }

    /// Paint a control face at rest (or muted for a disabled control). The
    /// nine-slice carries the bevel; hover/press/focus ride the overlays.
    pub fn paint_face(ui: &egui::Ui, part: Part, rect: Rect, disabled: bool) {
        let tex = textures(ui.ctx());
        let (px, cut) = part.geom();
        let tint = if disabled {
            Color32::from_rgb(150, 150, 150)
        } else {
            Color32::WHITE
        };
        paint_nine(ui.painter(), part.tex(&tex), px, cut, rect, tint);
    }

    /// The interaction feedback on top of a face: the 2 pt pale-gold focus
    /// ring, the center-out hover glow, and the pressed darkening (a border
    /// inset, so the label stays legible - the guide's "darken the center"
    /// reads as the iron bevel collapsing inward).
    pub fn paint_state(ui: &egui::Ui, rect: Rect, st: State, id: Id) {
        let p = ui.painter();
        if st.focused {
            paint_focus_ring(p, rect.expand(1.0), 2.0);
        }
        paint_hover_glow(ui, rect, id, st.hovered);
        if st.pressed {
            p.rect_stroke(
                rect.shrink(2.0),
                2.0,
                Stroke::new(2.0, Color32::from_black_alpha(120)),
                egui::StrokeKind::Inside,
            );
        }
    }

    /// A control that is present but not enabled is painted muted and its
    /// label dimmed, yet keeps a legible face (the guide's disabled rule).
    pub fn disabled_ink(ink: Color32) -> Color32 {
        let [r, g, b, _] = ink.to_array();
        Color32::from_rgb(
            (r as u16 * 150 / 255) as u8,
            (g as u16 * 150 / 255) as u8,
            (b as u16 * 150 / 255) as u8,
        )
    }

    /// One native button owns input and accessibility. Paint inside the
    /// allocated Response even in a centered, tall or right-to-left row.
    #[allow(clippy::too_many_arguments)]
    fn face_button(
        ui: &mut egui::Ui,
        part: Part,
        label: &str,
        font: &FontId,
        ink: Color32,
        min_size: egui::Vec2,
        pad_x: f32,
        enabled: bool,
        mark: Option<&str>,
    ) -> egui::Response {
        let active = enabled && ui.is_enabled();
        let fg = if active { ink } else { disabled_ink(ink) };
        let dots = matches!(label, "⋯" | "⋮");
        let text = if dots { "" } else { label };
        let galley = ui.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), font.clone(), fg));
        let text_w = if text.is_empty() {
            0.0
        } else {
            galley.size().x
        };
        let h = min_size.y.max(galley.size().y + 6.0);
        let symbol = if mark.is_some() { h * 0.46 } else { 0.0 };
        let gap = if mark.is_some() && !text.is_empty() {
            6.0
        } else {
            0.0
        };
        let group = if dots { 16.0 } else { symbol + gap + text_w };
        let size = egui::vec2(min_size.x.max(group + 2.0 * pad_x), h);
        let resp = ui.add_enabled(enabled, egui::Button::new("").frame(false).min_size(size));
        let name = if dots {
            "More actions"
        } else if label.is_empty() {
            mark.unwrap_or("Action")
        } else {
            label
        };
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, active, name.to_owned()));
        let r = resp.rect;
        let c = r.center();
        let left = c.x - group * 0.5;
        paint_face(ui, part, r, !active);
        let p = ui.painter().with_clip_rect(r.intersect(ui.clip_rect()));
        if let Some(key) = mark {
            let square = Rect::from_center_size(
                Pos2::new(left + symbol * 0.5, c.y),
                egui::vec2(symbol, symbol),
            );
            textures(ui.ctx()).paint_mark(&p, square, key, fg);
        }
        if dots {
            for dx in [-5.0, 0.0, 5.0] {
                p.circle(Pos2::new(c.x + dx, c.y), 1.5, fg, Stroke::NONE);
            }
        } else if !text.is_empty() {
            let origin = Pos2::new(left + symbol + gap, c.y - galley.size().y * 0.5);
            p.galley(origin, galley, fg);
        }
        paint_state(ui, r, State::of(&resp, active), resp.id);
        resp
    }

    #[allow(clippy::too_many_arguments)]
    pub fn button(
        ui: &mut egui::Ui,
        part: Part,
        label: &str,
        font: &FontId,
        ink: Color32,
        min_h: f32,
        pad_x: f32,
        enabled: bool,
        mark: Option<&str>,
    ) -> egui::Response {
        face_button(
            ui,
            part,
            label,
            font,
            ink,
            egui::vec2(0.0, min_h),
            pad_x,
            enabled,
            mark,
        )
    }

    /// A recessed field well behind a real egui `TextEdit` (native caret,
    /// selection and editing preserved; the well is the art).
    pub fn field(ui: &mut egui::Ui, rect: Rect) {
        paint_face(ui, Part::Inset, rect, false);
    }

    /// The mockup's filter-well ornaments: the brass magnifier inside the
    /// left edge and the `Ctrl+F` accelerator chip inside the right edge. Pure
    /// decoration on the well; the caller keeps the native field (its text
    /// margin simply reserves the magnifier's column).
    pub fn field_ornaments(ui: &egui::Ui, rect: Rect, shortcut: &str) {
        let tex = textures(ui.ctx());
        let mag = (rect.height() * 0.42).min(16.0);
        let slot = Rect::from_center_size(
            Pos2::new(rect.min.x + 8.0 + mag / 2.0, rect.center().y),
            egui::vec2(mag, mag),
        );
        tex.paint_mark(ui.painter(), slot, "glass", ink::PROVIDER);
        if !shortcut.is_empty() {
            let font = egui::TextStyle::Button.resolve(ui.style());
            let g = ui
                .fonts_mut(|f| f.layout_no_wrap(shortcut.to_string(), font.clone(), ink::PROVIDER));
            let x = rect.max.x - g.size().x - 12.0;
            ui.painter().galley(
                egui::pos2(x, rect.center().y - g.size().y / 2.0),
                g,
                ink::PROVIDER,
            );
        }
    }

    /// The column budget should use this same font and padding.
    pub fn row_verb(
        ui: &mut egui::Ui,
        part: Part,
        label: &str,
        ink: Color32,
        enabled: bool,
    ) -> egui::Response {
        let pad = ui.spacing().button_padding.x;
        button(
            ui,
            part,
            label,
            &super::font::row_action(),
            ink,
            26.0,
            pad,
            enabled,
            None,
        )
    }

    /// AF124 (Audit C3): the width `button`/`row_verb` will occupy for a
    /// caption - so the caller can reserve the SAME lane whether or not the
    /// button renders (the Update lead slot: verbs after it stop sliding
    /// between rows).
    pub fn verb_w(ui: &egui::Ui, label: &str) -> f32 {
        let pad = ui.spacing().button_padding.x;
        // face_button paints three dots in a fixed group without a font.
        if matches!(label, "⋯" | "⋮") {
            return 16.0 + 2.0 * pad;
        }
        ui.fonts_mut(|f| {
            f.layout_no_wrap(label.to_owned(), super::font::row_action(), Color32::WHITE)
        })
        .size()
        .x + 2.0 * pad
    }

    /// A `panel.png` nine-slice behind an egui panel/dialog body.
    pub fn panel(ui: &egui::Ui, rect: Rect) {
        let tex = textures(ui.ctx());
        paint_nine(
            ui.painter(),
            tex.panel(),
            super::px::PANEL,
            super::cuts::PANEL,
            rect,
            Color32::WHITE,
        );
    }

    /// The bronze `table-head` painted across a header band, dividers and the
    /// live labels riding above it (the labels are painted by the header
    /// cells on the same insertion-ordered layer, i.e. over this).
    pub fn table_head(ui: &egui::Ui, rect: Rect) {
        let tex = textures(ui.ctx());
        paint_nine(
            ui.painter(),
            tex.table_head(),
            super::px::TABLE_HEAD,
            super::cuts::STEEL,
            rect,
            Color32::WHITE,
        );
    }

    /// The full Addons table head: the bronze `table-head` across the header
    /// band, the mockup's gold top rule + darker foot rule, and the short
    /// brass divider ticks at the column boundaries. Pure decoration painted
    /// on the panel's own layer BEFORE the header cells, so the live labels,
    /// carets and sort underline ride on top of it.
    pub fn table_head_band(ui: &egui::Ui, band: Rect, boundaries: &[f32], scale: f32) {
        table_head(ui, band);
        let p = ui.painter();
        // gold pinstripe across the top, dark seam at the foot
        p.line_segment(
            [
                Pos2::new(band.min.x, band.min.y + 0.5),
                Pos2::new(band.max.x, band.min.y + 0.5),
            ],
            Stroke::new(1.0, ink::GOLD.linear_multiply(0.7)),
        );
        p.line_segment(
            [
                Pos2::new(band.min.x, band.max.y - 0.5),
                Pos2::new(band.max.x, band.max.y - 0.5),
            ],
            Stroke::new(1.0, egui::Color32::from_black_alpha(150)),
        );
        // the column dividers: short brass ticks, clear of the labels
        let tick_h = (band.height() * 0.42).min(row_height_at(18.0, scale));
        let cy = band.center().y;
        for &x in boundaries {
            if x <= band.min.x + 1.0 || x >= band.max.x - 1.0 {
                continue;
            }
            p.line_segment(
                [
                    Pos2::new(x, cy - tick_h / 2.0),
                    Pos2::new(x, cy + tick_h / 2.0),
                ],
                Stroke::new(1.0, egui::Color32::from_rgb(0x6a, 0x5a, 0x38)),
            );
        }
    }

    /// The row band behind a striped Addons row: the guide's alternating
    /// `#121517` (odd) / `#1E2123` (even) fills, drawn where egui_extras
    /// would stripe - so the skin owns the row ground under the cells.
    pub fn row_band(ui: &egui::Ui, rect: Rect, odd: bool) {
        ui.painter()
            .rect_filled(rect, 0.0, if odd { ink::ROW_ODD } else { ink::ROW_EVEN });
    }

    /// The solid table field the skin paints behind the whole list: the
    /// guide's `#1E2123` even-row colour, so the leather backdrop never shows
    /// through the rows (egui_extras then stripes the odd rows in `ROW_ODD`).
    pub fn paint_table_ground(ui: &egui::Ui, rect: Rect) {
        ui.painter().rect_filled(rect, 0.0, ink::ROW_EVEN);
    }

    /// AF124 (Audit A6): `[ui] scale` reaches the UI through egui's zoom
    /// factor (applied once, scaling glyphs and spacing together); metrics
    /// stay logical.
    fn row_height_at(base: f32, _scale: f32) -> f32 {
        base
    }

    /// The selected-row band: the guide's `#504022 -> #302916` horizontal
    /// gradient, painted across a row rect (under the cells' own text).
    pub fn selection_band(ui: &egui::Ui, rect: Rect) {
        let p = ui.painter();
        let n = 24u32;
        let w = rect.width() / n as f32;
        for i in 0..n {
            let t = i as f32 / (n as f32 - 1.0);
            let c = Color32::from_rgb(
                lerp(ink::SEL_LEFT.r(), ink::SEL_RIGHT.r(), t),
                lerp(ink::SEL_LEFT.g(), ink::SEL_RIGHT.g(), t),
                lerp(ink::SEL_LEFT.b(), ink::SEL_RIGHT.b(), t),
            );
            let x0 = rect.min.x + i as f32 * w;
            p.rect_filled(
                Rect::from_min_max(
                    Pos2::new(x0, rect.min.y),
                    Pos2::new(x0 + w + 0.5, rect.max.y),
                ),
                0.0,
                c,
            );
        }
    }

    /// The `box`/`checked`/`some` checkbox square at the given box rect.
    pub fn checkbox(ui: &egui::Ui, rect: Rect, state: super::CheckState) {
        let tex = textures(ui.ctx());
        tex.paint_check_state(ui.painter(), rect, state);
    }

    /// The illustrated inventory slot: the framed icon square the mockups
    /// carry (01: icon 42). Dark inset ground, the atlas art inside, the
    /// guide's painted-icon recipe as strokes: black keyline, brass bevel,
    /// a 1 pt internal shadow along the top edge.
    pub fn slot_frame(ui: &egui::Ui, rect: Rect, icon: &str) {
        let p = ui.painter();
        let tex = textures(ui.ctx());
        p.rect_filled(rect, 3.0, Color32::from_rgb(0x0C, 0x0E, 0x11));
        let inner = rect.shrink(3.0);
        tex.paint_icon(p, inner, icon, Color32::WHITE);
        // the internal shadow (1 pt, the top + left inner edges)
        p.line_segment(
            [
                Pos2::new(inner.min.x + 1.0, inner.min.y + 0.5),
                Pos2::new(inner.max.x, inner.min.y + 0.5),
            ],
            Stroke::new(1.0, Color32::from_black_alpha(150)),
        );
        p.line_segment(
            [
                Pos2::new(inner.min.x + 0.5, inner.min.y + 1.0),
                Pos2::new(inner.min.x + 0.5, inner.max.y),
            ],
            Stroke::new(1.0, Color32::from_black_alpha(110)),
        );
        // black keyline + the brass bevel just inside it (the guide's recipe)
        p.rect_stroke(
            rect.shrink(0.5),
            3.0,
            Stroke::new(1.0, Color32::BLACK),
            egui::StrokeKind::Inside,
        );
        p.rect_stroke(
            rect.shrink(1.5),
            2.5,
            Stroke::new(1.5, Color32::from_rgb(0x9A, 0x7E, 0x4E)),
            egui::StrokeKind::Inside,
        );
    }

    /// AF124 (Project-Icons D/E): the neutral project-art frame. The SAME
    /// metal rim and dark field whether it holds real artwork or the initials
    /// placeholder; the image is CONTAINED uniformly (no stretch, no tint, no
    /// circle mask), and the rim sits OUTSIDE the picture.
    pub fn project_art_slot(
        ui: &egui::Ui,
        rect: Rect,
        texture: Option<&egui::TextureHandle>,
        title: &str,
        pad: f32,
    ) {
        let p = ui.painter();
        p.rect_filled(rect, 3.0, Color32::from_rgb(0x0C, 0x0E, 0x11));
        let inner = rect.shrink(pad.max(1.0));
        p.rect_filled(inner, 1.0, Color32::from_rgb(0x0A, 0x0C, 0x0F));
        match texture {
            Some(t) => {
                let isz = t.size_vec2();
                if isz.x > 0.0 && isz.y > 0.0 {
                    let scale = (inner.width() / isz.x).min(inner.height() / isz.y);
                    let dst = Rect::from_center_size(
                        inner.center(),
                        egui::vec2(
                            (isz.x * scale).min(inner.width()),
                            (isz.y * scale).min(inner.height()),
                        ),
                    );
                    p.image(
                        t.id(),
                        dst,
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }
            }
            None => {
                let init = crate::project_icons::initials(title);
                let pt = (inner.height() * 0.42).clamp(9.0, 22.0);
                p.text(
                    inner.center(),
                    egui::Align2::CENTER_CENTER,
                    init,
                    FontId::new(pt, super::font::lato_bold_family()),
                    ink::VALUE,
                );
            }
        }
        p.rect_stroke(
            rect.shrink(0.5),
            3.0,
            Stroke::new(1.0, Color32::BLACK),
            egui::StrokeKind::Inside,
        );
        p.rect_stroke(
            rect.shrink(1.5),
            2.5,
            Stroke::new(1.5, Color32::from_rgb(0x9A, 0x7E, 0x4E)),
            egui::StrokeKind::Inside,
        );
    }

    /// A gold state-word diamond bullet (the mockup's footer separators).
    pub fn diamond(p: &egui::Painter, c: Pos2, r: f32, tint: Color32) {
        p.add(egui::Shape::convex_polygon(
            vec![
                Pos2::new(c.x, c.y - r),
                Pos2::new(c.x + r * 0.72, c.y),
                Pos2::new(c.x, c.y + r),
                Pos2::new(c.x - r * 0.72, c.y),
            ],
            tint,
            Stroke::NONE,
        ));
    }

    /// The `flourish.png` ornament, pointing OUTWARD; `left` mirrors it for
    /// the left side of a band (the guide's mirroring rule).
    pub fn flourish(ui: &egui::Ui, rect: Rect, left: bool) {
        if rect.area() <= 0.0 {
            return;
        }
        let tex = textures(ui.ctx());
        let uv = if left {
            Rect::from_min_max(Pos2::new(1.0, 0.0), Pos2::new(0.0, 1.0))
        } else {
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0))
        };
        let h = rect.height().min(16.0);
        let r = Rect::from_center_size(rect.center(), egui::vec2(rect.width(), h));
        ui.painter()
            .image(tex.flourish().id(), r, uv, Color32::WHITE);
    }

    /// The dialog's ornate border: the `dialog.png` nine-slice drawn WITHOUT
    /// its center patch (the modal's own opaque Frame is the field, so the
    /// real labels/buttons paint crisply over it, never under art), plus the
    /// mockup's inner gold pinstripe and the four corner gems (07).
    pub fn dialog_face(ctx: &egui::Context, p: &egui::Painter, rect: Rect) {
        super::paint_nine_border(ctx, p, rect);
        p.rect_stroke(
            rect.shrink(10.5),
            0.0,
            Stroke::new(1.0, ink::GOLD.linear_multiply(0.55)),
            egui::StrokeKind::Inside,
        );
        // the four corner gems: tiny brass-rimmed sapphires on the frame line
        let gems = [
            rect.min,
            Pos2::new(rect.max.x, rect.min.y),
            rect.max,
            Pos2::new(rect.min.x, rect.max.y),
        ];
        for g in gems {
            p.circle(
                g,
                4.0,
                Color32::from_rgb(0x1B, 0x3A, 0x66),
                Stroke::new(1.0, ink::GOLD),
            );
            p.circle(
                Pos2::new(g.x - 1.0, g.y - 1.0),
                1.2,
                Color32::from_rgb(0x6E, 0x9B, 0xD8),
                Stroke::NONE,
            );
        }
    }

    /// The skull medallion that overlaps the dialog's top edge (07): a
    /// brass ring around the atlas skull on a dark disc.
    pub fn medallion(ctx: &egui::Context, p: &egui::Painter, center: Pos2, r: f32) {
        medallion_with(ctx, p, center, r, "skull");
    }

    /// The medallion with a chosen atlas icon (07's skull; 02's lens).
    pub fn medallion_with(
        ctx: &egui::Context,
        p: &egui::Painter,
        center: Pos2,
        r: f32,
        icon: &str,
    ) {
        let tex = textures(ctx);
        p.circle(center, r + 2.5, Color32::BLACK, Stroke::NONE);
        p.circle(center, r, Color32::from_rgb(0x15, 0x0E, 0x08), Stroke::NONE);
        p.circle(
            center,
            r,
            Color32::TRANSPARENT,
            Stroke::new(2.0, Color32::from_rgb(0xB4, 0x8A, 0x3F)),
        );
        let art = r * 1.34;
        tex.paint_icon(
            p,
            Rect::from_center_size(center, egui::vec2(art, art)),
            icon,
            Color32::WHITE,
        );
        p.circle(
            center,
            r,
            Color32::TRANSPARENT,
            Stroke::new(1.0, Color32::from_black_alpha(200)),
        );
        // the gold rule the mockup draws across the top, beaded at the medallion
        p.line_segment(
            [
                Pos2::new(center.x - r * 3.2, center.y),
                Pos2::new(center.x - r - 8.0, center.y),
            ],
            Stroke::new(1.0, ink::GOLD.linear_multiply(0.75)),
        );
        p.line_segment(
            [
                Pos2::new(center.x + r + 8.0, center.y),
                Pos2::new(center.x + r * 3.2, center.y),
            ],
            Stroke::new(1.0, ink::GOLD.linear_multiply(0.75)),
        );
        for s in [-1.0f32, 1.0] {
            diamond(
                p,
                Pos2::new(center.x + s * (r + 14.0), center.y),
                2.5,
                ink::GOLD,
            );
        }
    }

    fn lerp(a: u8, b: u8, t: f32) -> u8 {
        (a as f32 + (b as f32 - a as f32) * t).round() as u8
    }

    /// Strip the widget chrome for one skinned add (the mutate -> add ->
    /// restore pair the phase-2/3 toolbars use): every interactive class
    /// goes transparent + unstroked so the nine-slice art is the whole face.
    pub fn push_strip(ui: &mut egui::Ui, ink: Color32) -> egui::Visuals {
        let mut vs = egui::Visuals::clone(ui.visuals());
        for cls in [
            &mut vs.widgets.noninteractive,
            &mut vs.widgets.inactive,
            &mut vs.widgets.hovered,
            &mut vs.widgets.active,
        ] {
            cls.bg_fill = Color32::TRANSPARENT;
            cls.weak_bg_fill = Color32::TRANSPARENT;
            cls.bg_stroke = Stroke::NONE;
            cls.fg_stroke = Stroke::NONE;
        }
        vs.override_text_color = Some(ink);
        std::mem::replace(ui.visuals_mut(), vs)
    }

    /// Restore the visuals `push_strip` replaced.
    pub fn pop_strip(ui: &mut egui::Ui, saved: egui::Visuals) {
        *ui.visuals_mut() = saved;
    }

    /// The steel selector face + the separately-drawn brass dropdown arrow
    /// (the guide: "dropdown arrows drawn separately") - the edition
    /// selector's chrome, reused by the tab-level comboboxes.
    pub fn combo_face(ui: &egui::Ui, rect: Rect) {
        paint_face(ui, Part::Steel, rect, false);
        let tri = 5.0;
        let ax = rect.max.x - ui.spacing().button_padding.x - ui.spacing().icon_width * 0.5;
        let ay = rect.center().y;
        ui.painter().add(egui::Shape::convex_polygon(
            vec![
                Pos2::new(ax - tri, ay - tri * 0.6),
                Pos2::new(ax + tri, ay - tri * 0.6),
                Pos2::new(ax, ay + tri * 0.7),
            ],
            ink::GOLD,
            Stroke::NONE,
        ));
    }

    #[allow(clippy::too_many_arguments)]
    pub fn button_at(
        ui: &mut egui::Ui,
        part: Part,
        label: &str,
        font: &FontId,
        ink: Color32,
        size: egui::Vec2,
        enabled: bool,
        mark: Option<&str>,
    ) -> egui::Response {
        face_button(ui, part, label, font, ink, size, 5.0, enabled, mark)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn button_rtl(
        ui: &mut egui::Ui,
        part: Part,
        label: &str,
        font: &FontId,
        ink: Color32,
        min_h: f32,
        pad_x: f32,
        enabled: bool,
        mark: Option<&str>,
    ) -> egui::Response {
        button(ui, part, label, font, ink, min_h, pad_x, enabled, mark)
    }

    /// The green state-word check (03/04/05 "Installed" / "Saved" / the Log
    /// verbs): the atlas `check` mark, pure decoration beside the real label.
    pub fn check_bullet(ui: &egui::Ui, center: Pos2, r: f32) {
        let tex = textures(ui.ctx());
        tex.paint_mark(
            ui.painter(),
            Rect::from_center_size(center, egui::vec2(r * 2.0, r * 2.0)),
            "check",
            ink::UPDATE,
        );
    }

    /// The mockup's panel: the `panel.png` ornate border (border-only - the
    /// host Frame's opaque fill is the field, so content paints over it),
    /// the inner gold pinstripe and the four corner rivets (02-05).
    pub fn panel_frame(ui: &egui::Ui, rect: Rect) {
        let tex = textures(ui.ctx());
        super::paint_border_nine(
            ui.painter(),
            tex.panel().id(),
            super::px::PANEL,
            super::cuts::PANEL,
            rect,
        );
        let p = ui.painter();
        if rect.width() > 90.0 && rect.height() > 60.0 {
            p.rect_stroke(
                rect.shrink(7.5),
                0.0,
                Stroke::new(1.0, ink::GOLD.linear_multiply(0.38)),
                egui::StrokeKind::Inside,
            );
            for c in [rect.min, rect.max].into_iter().chain([
                Pos2::new(rect.max.x, rect.min.y),
                Pos2::new(rect.min.x, rect.max.y),
            ]) {
                let ix = if c.x == rect.min.x { 9.5 } else { -9.5 };
                let iy = if c.y == rect.min.y { 9.5 } else { -9.5 };
                let at = Pos2::new(c.x + ix, c.y + iy);
                p.circle(at, 2.4, Color32::from_rgb(0x8a, 0x6c, 0x33), Stroke::NONE);
                p.circle(
                    Pos2::new(at.x - 0.7, at.y - 0.7),
                    0.9,
                    Color32::from_rgb(0xE8, 0xCB, 0x86),
                    Stroke::NONE,
                );
            }
        }
    }

    /// The gold rule that trails a skinned group heading (04): hairline +
    /// terminal bead, drawn after the heading Response (nothing else lives
    /// on that line inside the group's margins).
    pub fn heading_rule(ui: &egui::Ui, y: f32, from_x: f32, to_x: f32) {
        if to_x - from_x < 24.0 {
            return;
        }
        let p = ui.painter();
        let fade = 16.0f32;
        let steps = 14u32;
        let w = (to_x - from_x) / steps as f32;
        for i in 0..steps {
            let t = i as f32 / (steps as f32 - 1.0);
            // bright near the heading, dimming toward the bead (the mockup)
            let a = 1.0 - t * 0.72;
            p.line_segment(
                [
                    Pos2::new(from_x + i as f32 * w, y),
                    Pos2::new(from_x + (i + 1) as f32 * w + 0.5, y),
                ],
                Stroke::new(1.0, ink::GOLD.linear_multiply(a)),
            );
        }
        diamond(
            p,
            Pos2::new(to_x - fade, y),
            2.2,
            ink::GOLD.linear_multiply(0.8),
        );
    }

    /// The brass ring that turns the empty-state pixel art into the mockup's
    /// medallion (a dark disc + keyline + brass bevel around the image).
    pub fn art_ring(ui: &egui::Ui, rect: Rect) {
        let p = ui.painter();
        // the mockup's 96-pt medallion around the app's own (native-pixel)
        // art: a fixed radius centered on the image, not scaled by its rect
        let r = 44.0f32;
        let c = rect.center();
        // the ring rides OVER the art (it is painted after the art widget):
        // strokes and beads only - a filled disc would bury the image
        p.circle(
            c,
            r + 1.5,
            Color32::TRANSPARENT,
            Stroke::new(3.5, Color32::from_black_alpha(170)),
        );
        p.circle(
            c,
            r,
            Color32::TRANSPARENT,
            Stroke::new(2.0, Color32::from_rgb(0xB4, 0x8A, 0x3F)),
        );
        p.circle(
            c,
            r + 3.5,
            Color32::TRANSPARENT,
            Stroke::new(1.0, Color32::from_black_alpha(200)),
        );
        // the beaded gold rules left and right (02)
        for s in [-1.0f32, 1.0] {
            let x0 = c.x + s * (r + 12.0);
            let x1 = c.x + s * (r + 74.0);
            let (a, b) = if s < 0.0 { (x1, x0) } else { (x0, x1) };
            p.line_segment(
                [Pos2::new(a, c.y), Pos2::new(b, c.y)],
                Stroke::new(1.0, ink::GOLD.linear_multiply(0.72)),
            );
            diamond(p, Pos2::new(b, c.y), 2.4, ink::GOLD);
        }
    }

    /// Keep a solid background behind every line in the session log.
    pub fn log_surface(ui: &egui::Ui, rect: Rect) {
        let p = ui.painter();
        p.rect_filled(rect, 2.0, ink::LOG);
        p.rect_stroke(
            rect.shrink(0.5),
            2.0,
            Stroke::new(1.0, ink::GOLD.linear_multiply(0.65)),
            egui::StrokeKind::Inside,
        );
        for c in [rect.min, rect.max].into_iter().chain([
            Pos2::new(rect.max.x, rect.min.y),
            Pos2::new(rect.min.x, rect.max.y),
        ]) {
            let ix = if c.x == rect.min.x { 5.5 } else { -5.5 };
            let iy = if c.y == rect.min.y { 5.5 } else { -5.5 };
            p.circle(
                Pos2::new(c.x + ix, c.y + iy),
                1.8,
                ink::GOLD.linear_multiply(0.8),
                Stroke::NONE,
            );
        }
    }
}

/// AF124 (Audit A4): the straight-alpha conversion contract.
#[cfg(test)]
mod af124_alpha_tests {
    use super::*;

    fn png_rgba(pixels: &[[u8; 4]], w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, w, h);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut wtr = enc.write_header().unwrap();
            let mut raw = Vec::with_capacity((w * h * 4) as usize);
            for p in pixels {
                raw.extend_from_slice(p);
            }
            wtr.write_image_data(&raw).unwrap();
        }
        out
    }

    #[test]
    fn half_alpha_white_converts_exactly_once() {
        // the audit's probe: a half-opacity white antialiased edge pixel
        let png = png_rgba(&[[255, 255, 255, 128]], 1, 1);
        let got = decode_png(&png);
        let want = ColorImage::from_rgba_unmultiplied([1, 1], &[255, 255, 255, 128]);
        assert_eq!(got.pixels[0], want.pixels[0], "double premultiply is back");
        // and a second alpha op is WRONG: the historical defect moved the
        // premultiplied value a second time
        let p = got.pixels[0];
        let second_op = Color32::from_rgba_premultiplied(
            (p.r() as u16 * p.a() as u16 / 255) as u8,
            (p.g() as u16 * p.a() as u16 / 255) as u8,
            (p.b() as u16 * p.a() as u16 / 255) as u8,
            p.a(),
        );
        assert_ne!(p, second_op, "the probe pixel must be alpha-sensitive");
    }

    #[test]
    fn named_families_carry_deduped_fallback_chains() {
        // AF124 (Audit F3): single-face named families painted boxes for
        // every glyph outside the display fonts' cmaps (U+2191/U+2193).
        let mut defs = egui::FontDefinitions::default();
        font::install(&mut defs);
        for name in [
            font::ECZAR,
            font::LORA,
            font::LORA_BOLD,
            font::LATO,
            font::LATO_BOLD,
            font::MONO,
        ] {
            let fam = &defs.families[&egui::FontFamily::Name(name.into())];
            assert_eq!(fam[0], name, "primary face first");
            assert!(fam.len() > 4, "{name} chain too short to fall back");
            let mut dedup = fam.clone();
            dedup.dedup();
            let mut seen = std::collections::HashSet::new();
            assert!(
                dedup.iter().all(|f| seen.insert(f.clone())),
                "{name} chain has repeats"
            );
        }
        // the defaults still lead with the skin's text faces
        assert_eq!(
            defs.families[&egui::FontFamily::Proportional][0],
            font::LATO
        );
        assert_eq!(defs.families[&egui::FontFamily::Monospace][0], font::MONO);
    }

    #[test]
    fn opaque_frame_and_book_pixels_are_untouched() {
        // fully opaque pixels round-trip exactly (no tint, no halo)
        let png = png_rgba(&[[10, 20, 30, 255], [240, 250, 255, 255]], 2, 1);
        let got = decode_png(&png);
        assert_eq!(got.pixels[0], Color32::from_rgb(10, 20, 30));
        assert_eq!(got.pixels[1], Color32::from_rgb(240, 250, 255));
    }
}
