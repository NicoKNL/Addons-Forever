//! ARC-124: DEV-ONLY headless snapshot renderer (test module).
//!
//! There is no display server in this environment, so the verification
//! checklist's "capture the running UI" path runs here: the REAL AppGui
//! paint pass executes through egui's offscreen `run_ui`, the tessellated
//! triangle output is rasterized in software (textured triangles, the font
//! atlas, and the skin textures - the same meshes a GL backend draws), and
//! the result is written as a PNG.
//!
//! Gated behind `AF_SNAPSHOT=1` (output dir `AF_SNAPSHOT_DIR`, default
//! `/tmp/af-snap`): the normal suite stays side-effect free.

use std::collections::HashMap;

use addons_forever_core::store::{AddonState, PendingUpdate};
use addons_forever_core::types::{Channel, ProviderKind};
use egui::epaint::{ClippedPrimitive, Mesh, Primitive};
use egui::{Color32, ColorImage, Pos2, Rect, TextureId, Vec2};

use crate::app::{AppGui, Tab};

/// Frozen "last check" stamp for every capture: the footer clock renders
/// `fmt_ts(last_check)`, and wall-clock now() drifts minute to minute - the
/// Help top/end pair must show byte-identical chrome (kit rule 26: "a
/// changed clock or hover also fails the strict comparison").
const SNAPSHOT_CHECK_TS: i64 = 1_700_000_000 - 900;

// ---------------------------------------------------------------- raster

struct Raster {
    w: usize,
    h: usize,
    buf: Vec<Color32>, // premultiplied
}

impl Raster {
    fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            buf: vec![Color32::from_rgb(0, 0, 0); w * h],
        }
    }

    fn clear(&mut self, c: Color32) {
        self.buf.iter_mut().for_each(|p| *p = c);
    }

    fn blend(&mut self, x: usize, y: usize, src: Color32) {
        let dst = &mut self.buf[y * self.w + x];
        let ia = (255 - src.a()) as u16;
        let mix = |s: u8, d: u8| (s as u16 + (d as u16 * ia) / 255).min(255) as u8;
        *dst = Color32::from_rgba_premultiplied(
            mix(src.r(), dst.r()),
            mix(src.g(), dst.g()),
            mix(src.b(), dst.b()),
            (src.a() as u16 + (dst.a() as u16 * ia) / 255).min(255) as u8,
        );
    }

    /// Premultiplied sample. The font atlas (Managed(0)) carries glyph
    /// coverage as gray (glow uploads it as the red channel): the coverage
    /// becomes white ink's alpha there.
    fn sample(tex: &ColorImage, uv: Pos2, font: bool) -> Color32 {
        let (w, h) = (tex.size[0] as f32, tex.size[1] as f32);
        let fx = (uv.x * w).clamp(0.0, (w - 0.5).max(0.0));
        let fy = (uv.y * h).clamp(0.0, (h - 0.5).max(0.0));
        let at = |ix: usize, iy: usize| -> Color32 {
            let p = &tex.pixels[iy * tex.size[0] + ix];
            if font {
                // glyph coverage rides the gray value: premultiplied white
                // at that coverage (an opaque quad would paint black fringes)
                Color32::from_rgba_premultiplied(p.r(), p.r(), p.r(), p.r())
            } else {
                *p
            }
        };
        if tex.size[0] < 2 || tex.size[1] < 2 {
            return at(fx as usize, fy as usize);
        }
        let x0 = fx.floor() as usize;
        let y0 = fy.floor() as usize;
        let x1 = (x0 + 1).min(tex.size[0] - 1);
        let y1 = (y0 + 1).min(tex.size[1] - 1);
        let tx = fx - x0 as f32;
        let ty = fy - y0 as f32;
        let p00 = at(x0, y0);
        let p10 = at(x1, y0);
        let p01 = at(x0, y1);
        let p11 = at(x1, y1);
        let lerp = |a: u8, b: u8, c: u8, d: u8| -> u8 {
            let top = a as f32 * (1.0 - tx) + b as f32 * tx;
            let bot = c as f32 * (1.0 - tx) + d as f32 * tx;
            (top * (1.0 - ty) + bot * ty) as u8
        };
        Color32::from_rgba_premultiplied(
            lerp(p00.r(), p10.r(), p01.r(), p11.r()),
            lerp(p00.g(), p10.g(), p01.g(), p11.g()),
            lerp(p00.b(), p10.b(), p01.b(), p11.b()),
            lerp(p00.a(), p10.a(), p01.a(), p11.a()),
        )
    }

    fn mesh(&mut self, mesh: &Mesh, tex: &ColorImage, clip: Rect, ppp: f32) {
        let font = mesh.texture_id == TextureId::Managed(0);
        let cx0 = (clip.min.x * ppp).floor().max(0.0) as usize;
        let cy0 = (clip.min.y * ppp).floor().max(0.0) as usize;
        let cx1 = ((clip.max.x * ppp).ceil() as usize).min(self.w.saturating_sub(1));
        let cy1 = ((clip.max.y * ppp).ceil() as usize).min(self.h.saturating_sub(1));
        for tri in mesh.indices.as_chunks::<3>().0 {
            let v = [
                &mesh.vertices[tri[0] as usize],
                &mesh.vertices[tri[1] as usize],
                &mesh.vertices[tri[2] as usize],
            ];
            let px = [v[0].pos.x * ppp, v[1].pos.x * ppp, v[2].pos.x * ppp];
            let py = [v[0].pos.y * ppp, v[1].pos.y * ppp, v[2].pos.y * ppp];
            let area = (px[1] - px[0]) * (py[2] - py[0]) - (px[2] - px[0]) * (py[1] - py[0]);
            if area.abs() < 1e-6 {
                continue;
            }
            let min_x = px
                .iter()
                .copied()
                .fold(f32::INFINITY, f32::min)
                .floor()
                .max(cx0 as f32) as usize;
            let max_x = px
                .iter()
                .copied()
                .fold(f32::NEG_INFINITY, f32::max)
                .ceil()
                .min(cx1 as f32) as usize;
            let min_y = py
                .iter()
                .copied()
                .fold(f32::INFINITY, f32::min)
                .floor()
                .max(cy0 as f32) as usize;
            let max_y = py
                .iter()
                .copied()
                .fold(f32::NEG_INFINITY, f32::max)
                .ceil()
                .min(cy1 as f32) as usize;
            if min_x > max_x || min_y > max_y {
                continue;
            }
            for y in min_y..=max_y {
                for x in min_x..=max_x {
                    let fx = x as f32 + 0.5;
                    let fy = y as f32 + 0.5;
                    let w0 = ((px[1] - fx) * (py[2] - fy) - (px[2] - fx) * (py[1] - fy)) / area;
                    let w1 = ((fx - px[0]) * (py[2] - fy) - (fx - px[2]) * (py[0] - fy)) / area;
                    let w2 = 1.0 - w0 - w1;
                    if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                        continue;
                    }
                    let u = w0 * v[0].uv.x + w1 * v[1].uv.x + w2 * v[2].uv.x;
                    let vv = w0 * v[0].uv.y + w1 * v[1].uv.y + w2 * v[2].uv.y;
                    let ch = |g: fn(&Color32) -> u8| {
                        (w0 * g(&v[0].color) as f32
                            + w1 * g(&v[1].color) as f32
                            + w2 * g(&v[2].color) as f32) as u8
                    };
                    let vc = Color32::from_rgba_premultiplied(
                        ch(Color32::r),
                        ch(Color32::g),
                        ch(Color32::b),
                        ch(Color32::a),
                    );
                    let t = Self::sample(tex, Pos2::new(u, vv), font);
                    let src = Color32::from_rgba_premultiplied(
                        (vc.r() as u16 * t.r() as u16 / 255) as u8,
                        (vc.g() as u16 * t.g() as u16 / 255) as u8,
                        (vc.b() as u16 * t.b() as u16 / 255) as u8,
                        (vc.a() as u16 * t.a() as u16 / 255) as u8,
                    );
                    self.blend(x, y, src);
                }
            }
        }
    }
}

// ---------------------------------------------------------------- render

/// One offscreen frame of the real shell: `size` in logical points.
pub fn render(
    app: &mut AppGui,
    size: [f32; 2],
    ppp: f32,
    dark: bool,
) -> (usize, usize, Vec<Color32>) {
    render_with(app, size, ppp, dark, false)
}

/// `dialogs` also runs the real modal pass (the Remove confirmation renders
/// its own Modal + scrim exactly as the live `ui` fn does after the panels).
pub fn render_with(
    app: &mut AppGui,
    size: [f32; 2],
    ppp: f32,
    dark: bool,
    dialogs: bool,
) -> (usize, usize, Vec<Color32>) {
    render_inner(app, size, ppp, dark, dialogs, None)
}

/// AF124 (Acceptance 2): the scrolled-Help capture injects real wheel
/// events over the leaves after the first frames (the motion is the
/// widget's own, not a hand-set offset). One leaf is scrolled per frame,
/// since a frame carries exactly one pointer position.
///
/// `render_inner` is the single entry; `wheels` carries one (pos, dy) per
/// leaf to scroll, delivered on consecutive frames 3, 4, ...
fn render_inner(
    app: &mut AppGui,
    size: [f32; 2],
    ppp: f32,
    dark: bool,
    dialogs: bool,
    wheels: Option<Vec<(egui::Pos2, f32)>>,
) -> (usize, usize, Vec<Color32>) {
    render_inner_ex(app, size, ppp, dark, dialogs, wheels, None)
}

/// `pre` runs once against the CAPTURE context (before the first frame), so
/// fixtures can upload textures exactly like the live app would.
#[allow(clippy::type_complexity)] // capture plumbing: pre-upload hook signature
fn render_inner_ex(
    app: &mut AppGui,
    size: [f32; 2],
    ppp: f32,
    dark: bool,
    dialogs: bool,
    wheels: Option<Vec<(egui::Pos2, f32)>>,
    mut pre: Option<&mut dyn FnMut(&mut AppGui, &egui::Context)>,
) -> (usize, usize, Vec<Color32>) {
    app.window_size = Some(Vec2::new(size[0], size[1]));
    let ctx = egui::Context::default();
    crate::setup_style(&ctx);
    ctx.set_theme(if dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    });
    // ARC-131: do NOT call ctx.set_pixels_per_point(ppp) here. It internally
    // calls set_zoom_factor, which triggers egui's screen_rect adjustment on
    // the first pass: the snapshot's screen_rect is overwritten with the
    // default 10000x10000 viewport scaled by the zoom ratio, and the bottom
    // panel persists a footer band sized for that bogus height. Instead the
    // input below pins native_pixels_per_point so pixels_per_point resolves
    // directly with zoom_factor staying at 1.0.
    if let Some(pre) = pre.as_mut() {
        pre(app, &ctx);
    }

    fn paint(app: &mut AppGui, ui: &mut egui::Ui, dialogs: bool) {
        // AF124 (Audit G): the capture runs the app's OWN shell builder
        // (backdrop, header band, tab strip + cluster, footer, tab body) -
        // no reassembled copy that can drift from the running window.
        // The window chrome exactly as the live `ui` lays it out: the body
        // is the content rect inside the transparent margin.
        let body = ui.ctx().content_rect();
        ui.scope_builder(egui::UiBuilder::new().max_rect(body), |ui| {
            let skin = app.paint_vanilla_backdrop(ui);
            if !skin {
                app.classic_caption(ui);
            }
            app.shell_panels(ui, skin, dialogs);
        });
        app.chrome_over(ui, body);
    }
    // the live window's margin (the skin is the dark theme)
    let margin = crate::chrome::margin_for(Vec2::new(size[0], size[1]), dark, false);

    let input = |frame: usize| {
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(size[0], size[1]))),
            time: Some(1700000000.0 + frame as f64 * 0.4),
            safe_area_insets: Some(crate::chrome::insets(margin)),
            ..Default::default()
        };
        // ARC-131: pin native_pixels_per_point so that the capture's
        // set_pixels_per_point call resolves to zoom_factor 1.0 (a no-op).
        // Without this, egui's set_zoom_factor screen_rect adjustment on the
        // first pass overwrites the snapshot's screen_rect with the default
        // 10000x10000 viewport scaled by the zoom ratio, and the bottom
        // panel persists a footer band sized for that bogus height.
        raw.viewports.insert(
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                native_pixels_per_point: Some(ppp),
                ..Default::default()
            },
        );
        if let Some(ws) = wheels.as_ref() {
            if !ws.is_empty() {
                // park the virtual pointer over the leaf that receives this
                // frame's wheel: one wheel per frame, one pointer per frame
                let hover = frame.saturating_sub(3).min(ws.len() - 1);
                if frame >= 2 {
                    raw.events.push(egui::Event::PointerMoved(ws[hover].0));
                }
                if let Some(i) = frame.checked_sub(3) {
                    if let Some((_, dy)) = ws.get(i) {
                        raw.events.push(egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta: Vec2::new(0.0, *dy),
                            phase: egui::TouchPhase::Move,
                            source: egui::MouseWheelSource::Wheel,
                            modifiers: egui::Modifiers::NONE,
                        });
                    }
                }
            }
        }
        raw
    };
    // run until the texture deltas come back clean (the font atlas and the
    // lazily loaded skin textures settle over a couple of frames)
    let mut textures: HashMap<TextureId, ColorImage> = HashMap::new();
    let mut prims: Vec<ClippedPrimitive> = Vec::new();
    let mut ppp_out = ppp;
    let mut settled = false;
    // wheels land in frames 3..3+len; keep running until they are delivered,
    // else the texture-settle break below exits before the scroll ever happens
    let wheel_delivered = wheels.as_ref().map_or(0, |w| w.len() + 4);
    for frame in 0..16 {
        let mut out = ctx.run_ui(input(frame), |ui| paint(app, ui, dialogs));
        for (id, deltas) in &out.textures_delta.set {
            for delta in deltas {
                let img = match &delta.image {
                    egui::epaint::ImageData::Color(c) => c.as_ref().clone(),
                };
                match delta.pos {
                    Some([px, py]) if textures.contains_key(id) => {
                        let base = textures.get_mut(id).unwrap();
                        let bw = base.size[0];
                        for y in 0..img.size[1] {
                            let ty = py + y;
                            if ty >= base.size[1] {
                                continue;
                            }
                            for x in 0..img.size[0] {
                                let tx = px + x;
                                if tx >= bw {
                                    continue;
                                }
                                base.pixels[ty * bw + tx] = img.pixels[y * img.size[0] + x];
                            }
                        }
                    }
                    _ => {
                        textures.insert(*id, img);
                    }
                }
            }
        }
        // one pass's textures + shapes are a pair ONLY when the pass
        // introduced no texture growth: the atlas can expand between frames
        // (late glyphs), which reflows UVs and invalidates the older image.
        settled = out.textures_delta.set.is_empty() && !out.shapes.is_empty();
        out.textures_delta.clear();
        prims = ctx.tessellate(out.shapes.clone(), out.pixels_per_point);
        ppp_out = out.pixels_per_point;
        if settled && frame + 1 >= wheel_delivered {
            break;
        }
    }
    assert!(settled, "textures never settled - snapshot render is stale");
    let w = (size[0] * ppp_out).round() as usize;
    let h = (size[1] * ppp_out).round() as usize;
    let mut r = Raster::new(w, h);
    // a light "desktop" behind a transparent margin, so the ornament
    // overhang is visible in the capture
    r.clear(if margin > 0.0 {
        Color32::from_rgb(196, 202, 210)
    } else {
        ctx.global_style().visuals.panel_fill
    });
    let white = ColorImage::from_rgb([1, 1], &[255, 255, 255]);
    for cp in &prims {
        if let Primitive::Mesh(m) = &cp.primitive {
            if m.indices.is_empty() {
                continue;
            }
            let tex = textures.get(&m.texture_id).unwrap_or(&white);
            r.mesh(m, tex, cp.clip_rect, ppp_out);
        }
    }
    (w, h, r.buf)
}

/// Write the premultiplied buffer out as a standard (unpremultiplied) PNG.
fn write_png(path: &str, w: usize, h: usize, premul: &[Color32]) {
    use png::{Compression, Encoder};
    let mut raw = Vec::with_capacity(w * h * 4);
    for p in premul {
        let (r, g, b, a) = (p.r() as u32, p.g() as u32, p.b() as u32, p.a() as u32);
        let div = |v: u32| {
            v.checked_mul(255)
                .and_then(|x| x.checked_div(a))
                .unwrap_or(0)
        };
        let (rr, gg, bb) = (div(r), div(g), div(b));
        raw.extend_from_slice(&[rr as u8, gg as u8, bb as u8, a as u8]);
    }
    let file = std::fs::File::create(path).expect("snapshot png path");
    let mut enc = Encoder::new(&file, w as u32, h as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(Compression::Fast);
    let mut writer = enc.write_header().expect("snapshot png header");
    writer.write_image_data(&raw).expect("snapshot png data");
}

// ---------------------------------------------------------------- fixtures

pub fn snap_addon(
    key: &str,
    name: &str,
    folder: &str,
    v: &str,
    remote: Option<&str>,
    size: u64,
) -> AddonState {
    AddonState {
        key: key.into(),
        provider: ProviderKind::Curse,
        external_id: key.replace("curse:", ""),
        name: name.into(),
        site_url: None,
        repo_url: None,
        icon_url: None,
        folders: vec![folder.into()],
        fingerprints: vec![],
        installed_version: Some(v.into()),
        size_bytes: size,
        installed_file_id: None,
        channel: Channel::Stable,
        auto_update: false,
        ignored: false,
        manual: false,
        cached_remote: remote.map(|_r| addons_forever_core::types::RemoteMeta {
            provider: ProviderKind::Curse,
            external_id: key.replace("curse:", ""),
            name: name.into(),
            author: Some("Fixture Author".into()),
            site_url: Some("https://example.invalid".into()),
            repo_url: None,
            description: Some("A fixture addon for the visual snapshots.".into()),
            icon_url: None,
            downloads: Some(4242),
            updated_at: None,
            files: vec![],
        }),
        cached_at: None,
        last_checked: Some(SNAPSHOT_CHECK_TS),
        provider_data: serde_json::Value::Null,
        pending_update: remote.map(|r| PendingUpdate {
            file_id: "fixture-file".into(),
            version: r.into(),
            prerelease: false,
        }),
    }
}

fn fixture_app(tab: Tab) -> AppGui {
    let mut app = AppGui::test_view();
    let rows = vec![
        snap_addon(
            "curse:1001",
            "Dungeon Journal Plus",
            "DungeonJournalPlus",
            "1.4.6",
            None,
            3_355_443,
        ),
        snap_addon(
            "curse:1002",
            "Leveling Guide BiS",
            "LevelingGuideBiS",
            "1.16.2",
            Some("1.16.3"),
            19_400_000,
        ),
        snap_addon(
            "curse:1003",
            "Quest Pin Tracker",
            "QuestPinTracker",
            "1.5.1",
            None,
            1_258_291,
        ),
        snap_addon(
            "curse:1004",
            "Forge Assistant",
            "ForgeAssistant",
            "2.11.8",
            Some("2.12.0"),
            8_808_039,
        ),
        snap_addon(
            "curse:1005",
            "Auction Market Mini",
            "AuctionMarketMini",
            "2.16.5",
            Some("2.17.0"),
            4_718_592,
        ),
        snap_addon(
            "curse:1006",
            "Layer Swap UI",
            "LayerSwapUI",
            "1.14.83",
            None,
            1_677_721,
        ),
        snap_addon(
            "curse:1007",
            "World Map Extras",
            "WorldMapExtras",
            "1.60.41",
            Some("1.60.42-forever"),
            57_900_000,
        ),
        snap_addon(
            "curse:1008",
            "Action Bar Pro",
            "ActionBarPro",
            "1.60.42",
            None,
            4_404_019,
        ),
        snap_addon(
            "curse:1009",
            "Merchant Helpers",
            "MerchantHelpers",
            "0.1.179",
            None,
            3_774_873,
        ),
        snap_addon(
            "curse:1010",
            "Bag Mover",
            "BagMover",
            "2.4.2",
            None,
            45 * 1024,
        ),
        snap_addon(
            "curse:1011",
            "Open World Map",
            "OpenWorldMap",
            "0.8.18",
            None,
            561_900_000,
        ),
        snap_addon(
            "curse:1012",
            "Raid Timer Lite",
            "RaidTimerLite",
            "0.3.0",
            None,
            88 * 1024,
        ),
    ];
    app.updates = rows
        .iter()
        .filter(|a| a.pending_update.is_some())
        .map(|a| a.key.clone())
        .collect();
    app.updates_set = app.updates.iter().cloned().collect();
    app.addons = rows;
    app.last_check = Some(SNAPSHOT_CHECK_TS);
    app.check_clean = true;
    app.tab = tab;
    app.logs = std::collections::VecDeque::from_iter(
        [
            "addons-forever 1.0.0 starting",
            "[12:25:29] watching the AddOns folder (offline fixture)",
            "[12:25:30] listed 46 addons from disk; identifying sources in the background",
            "[12:25:47] identified sources: 45 matched, 1 unmanaged",
            "[12:25:47] 11 update(s) available",
            "[12:25:59] Check updates: 11 available",
            "[12:26:00] 11 updates available",
            "[12:26:01] Check (selection): 3 updates available",
            "cached latest files for 46 addons",
            "[12:26:02] fetching one file failed: network offline (fixture)",
        ]
        .iter()
        .map(|s| s.to_string()),
    );
    app
}

// ---------------------------------------------------------------- gated capture

fn out_dir() -> String {
    std::env::var("AF_SNAPSHOT_DIR").unwrap_or_else(|_| "/tmp/af-snap".into())
}

fn snap(name: &str, tab: Tab, size: [f32; 2], ppp: f32, dark: bool) {
    snap_zoom(name, tab, size, ppp, dark, 1.0);
}

/// The APP-zoom axis (cfg.ui.scale) is separate from the OS display scale
/// (ppp): this capture pins ppp and drives the in-app zoom.
fn snap_zoom(name: &str, tab: Tab, size: [f32; 2], ppp: f32, dark: bool, zoom: f32) {
    std::fs::create_dir_all(out_dir()).ok();
    let mut app = fixture_app(tab);
    app.tab = tab;
    let mut c = (*app.cfg).clone();
    c.ui.scale = zoom;
    app.cfg = std::sync::Arc::new(c);
    app.applied_scale = zoom;
    // the WINDOW physical size stays fixed (as a real resize-free zoom does);
    // the zoom therefore shrinks the logical point budget (1440 pt at zoom
    // 2.5 => 576 pt of layout room)
    let logical = [size[0] / zoom, size[1] / zoom];
    // ARC-131: fold the app zoom into the capture ppp. render_inner_ex pins
    // native_pixels_per_point from this value and never calls set_zoom_factor,
    // so egui's screen_rect adjustment cannot corrupt the first-pass layout.
    let effective_ppp = ppp * zoom;
    let (w, h, buf) = render_inner_ex(&mut app, logical, effective_ppp, dark, false, None, None);
    let zoom_tag = if (zoom - 1.0).abs() < 0.001 {
        String::new()
    } else {
        format!("-z{zoom}")
    };
    let path = format!(
        "{}/{}-{}x{}-p{}{}.png",
        out_dir(),
        name,
        size[0] as i32,
        size[1] as i32,
        ppp,
        zoom_tag
    );
    write_png(&path, w, h, &buf);
    eprintln!("snapshot: {path}");
}

/// Screen 07: the removal confirmation modal over the Addons table. The
/// dialog is opened from the real bulk path (a selection + the confirm), so
/// the capture shows the actual dialog state, not a fake.
fn snap_remove(name: &str, size: [f32; 2], ppp: f32, dark: bool) {
    std::fs::create_dir_all(out_dir()).ok();
    let mut app = fixture_app(Tab::Addons);
    // select the two fixtures that carry an update (Forge, Auction)
    app.selection.insert("curse:1004".into());
    app.selection.insert("curse:1005".into());
    let targets: Vec<(String, String)> = app
        .addons
        .iter()
        .filter(|a| app.selection.contains(&a.key))
        .map(|a| (a.key.clone(), a.name.clone()))
        .collect();
    app.remove_dialog = Some(crate::app::RemoveDialog { targets });
    let (w, h, buf) = render_with(&mut app, size, ppp, dark, true);
    let path = format!(
        "{}/{}-{}x{}-p{}.png",
        out_dir(),
        name,
        size[0] as i32,
        size[1] as i32,
        ppp
    );
    write_png(&path, w, h, &buf);
    eprintln!("snapshot: {path}");
}

/// Screen 03: the results state. The fixtures seed the SAME structures the
/// worker's search result fills (an offline scratch fixture, no network).
fn snap_discover_results(name: &str, size: [f32; 2], ppp: f32, dark: bool) {
    std::fs::create_dir_all(out_dir()).ok();
    let mut app = fixture_app(Tab::Discover);
    let item = |id: &str, n: &str, a: &str, d: &str, dl: i64, mb: u64, days: i64, site: bool| {
        addons_forever_core::types::SearchItem {
            provider: ProviderKind::Curse,
            external_id: id.into(),
            name: n.into(),
            author: Some(a.into()),
            description: Some(d.into()),
            downloads: Some(dl),
            icon_url: None,
            site_url: site.then(|| format!("https://example.invalid/{id}")),
            updated_at: Some(chrono::Utc::now().timestamp() - days * 86_400),
            latest_version: None,
            size: Some(mb * 1_048_576),
        }
    };
    app.discover.query = "map".into();
    app.discover.total = 4;
    app.discover.items = vec![
        // one result matches an installed fixture addon (the Installed verb)
        item(
            "1011",
            "Open World Map",
            "OpenMap",
            "Browse detailed zone maps.",
            190_890,
            562,
            3,
            true,
        ),
        item(
            "2001",
            "Leatrix Maps",
            "Leatrix",
            "Explore the world map, terrain and scale.",
            21_580_043,
            58,
            1,
            true,
        ),
        item(
            "2002",
            "TomTom",
            "Cladhaire",
            "Add waypoints and a direction arrow.",
            18_744_913,
            1,
            4,
            true,
        ),
        item(
            "2003",
            "HandyNotes",
            "Nevcairiel",
            "Place your own notes on the map.",
            14_019_882,
            1,
            2,
            false,
        ),
    ];
    let (w, h, buf) = render(&mut app, size, ppp, dark);
    let path = format!(
        "{}/{}-{}x{}-p{}.png",
        out_dir(),
        name,
        size[0] as i32,
        size[1] as i32,
        ppp
    );
    write_png(&path, w, h, &buf);
    eprintln!("snapshot: {path}");
}

#[test]
fn af124_snapshots() {
    if std::env::var_os("AF_SNAPSHOT").is_none() {
        return;
    }
    snap("01-my-addons", Tab::Addons, [1440.0, 1040.0], 1.0, true);
    {
        let mut app = fixture_app(Tab::Addons);
        let now = app.now_f();
        app.updates.clear();
        app.updates_set.clear();
        for row in &mut app.addons {
            row.pending_update = None;
            app.rows.done(&row.key, "Updated", now);
        }
        let count = app.addons.len();
        app.apply_banner = Some(crate::rowstate::ApplyReport {
            total: count,
            updated: count,
            failed: 0,
            stopped: false,
        });
        let size = [1440.0, 1040.0];
        let (w, h, buf) = render_inner(&mut app, size, 1.0, true, false, None);
        emit("v4-clean-batch", size, 1.0, w, h, &buf);
    }
    // A settled app never exercises these transient buttons and badges.
    for (name, dark, ppp) in [
        ("v4-status-dark", true, 1.0),
        ("v4-status-hidpi", true, 1.5),
        ("v4-status-light", false, 1.0),
    ] {
        let mut app = fixture_app(Tab::Addons);
        let now = app.now_f();
        // Keep the four examples first under either sort order.
        app.addons.truncate(4);
        app.updates.clear();
        app.updates_set.clear();
        for row in &mut app.addons {
            row.pending_update = None;
        }
        app.rows.done("curse:1001", "Updated", now);
        app.rows.done("curse:1002", "Updated", now);
        app.rows.failed("curse:1003", "Download timed out", now);
        app.rows.running("curse:1004", "download", 0.35);
        app.busy
            .insert("curse:1004".into(), ("download".into(), 0.35));
        app.apply_banner = Some(crate::rowstate::ApplyReport {
            total: 3,
            updated: 2,
            failed: 1,
            stopped: false,
        });
        let size = [1440.0, 1040.0];
        let (w, h, buf) = render_inner(&mut app, size, ppp, dark, false, None);
        emit(name, size, ppp, w, h, &buf);
    }
    snap("08-compact", Tab::Addons, [820.0, 540.0], 1.0, true);
    snap("02-discover", Tab::Discover, [1440.0, 1040.0], 1.0, true);
    snap_hover("v4-hover", [1440.0, 1040.0], 1.0, true);
    snap_discover_results("03-search-results", [1440.0, 1040.0], 1.0, true);
    snap("04-settings", Tab::Settings, [1440.0, 1040.0], 1.0, true);
    snap("05-log", Tab::Log, [1440.0, 1040.0], 1.0, true);
    snap("06-help", Tab::Help, [1440.0, 1040.0], 1.0, true);
    snap("01-light", Tab::Addons, [1440.0, 1040.0], 1.0, false);
    snap(
        "04-settings-light",
        Tab::Settings,
        [1440.0, 1040.0],
        1.0,
        false,
    );
    snap(
        "02-discover-light",
        Tab::Discover,
        [1440.0, 1040.0],
        1.0,
        false,
    );
    snap("08-compact-light", Tab::Addons, [820.0, 540.0], 1.0, false);
    // the verification checklist's battery: extra window widths and OS
    // scaling (ppp 1.5 = 150%, 2.0 = 200%); the fixtures stay offline.
    snap("01-1280", Tab::Addons, [1280.0, 860.0], 1.0, true);
    snap("01-2560", Tab::Addons, [2560.0, 1440.0], 1.0, true);
    // the resize matrix boundaries: the density switch at 1360 (Compact
    // below, Comfortable from) and the 1100 band edge, both sides, plus a
    // wide SHORT window (the vertical reflow extreme)
    snap("09-w1099", Tab::Addons, [1099.0, 860.0], 1.0, true);
    snap("09-w1100", Tab::Addons, [1100.0, 860.0], 1.0, true);
    snap("09-w1359", Tab::Addons, [1359.0, 860.0], 1.0, true);
    snap("09-w1360", Tab::Addons, [1360.0, 860.0], 1.0, true);
    snap("09-wide-short", Tab::Addons, [1600.0, 560.0], 1.0, true);
    snap(
        "02-discover-2560",
        Tab::Discover,
        [2560.0, 1440.0],
        1.0,
        true,
    );
    snap("04-1280", Tab::Settings, [1280.0, 860.0], 1.0, true);
    snap("06-1280", Tab::Help, [1280.0, 860.0], 1.0, true);
    snap("01-scale150", Tab::Addons, [1440.0, 1040.0], 1.5, true);
    snap("01-scale200", Tab::Addons, [1440.0, 1040.0], 2.0, true);
    // the full OS display-scale ladder (100/125/150/175/200)
    snap("01-scale125", Tab::Addons, [1440.0, 1040.0], 1.25, true);
    snap("01-scale175", Tab::Addons, [1440.0, 1040.0], 1.75, true);
    // the app-zoom axis SEPARATELY (cfg.ui.scale at ppp 1): the extremes
    // 0.5 and 2.5 reflow, the chrome stays in the window
    snap_zoom("01-zoom05", Tab::Addons, [1440.0, 1040.0], 1.0, true, 0.5);
    snap_zoom("01-zoom25", Tab::Addons, [1440.0, 1040.0], 1.0, true, 2.5);
    snap("04-scale150", Tab::Settings, [1440.0, 1040.0], 1.5, true);
    snap("05-scale150", Tab::Log, [1440.0, 1040.0], 1.5, true);
    snap("08-scale150", Tab::Addons, [820.0, 540.0], 1.5, true);
    snap_remove("07-remove", [1440.0, 1040.0], 1.0, true);
    // Separate fresh runs. Each run scrolls over exactly ONE leaf.
    snap_help_scrolled("06b-help-end", [1440.0, 1040.0], 1.0, true, 0.28);
    snap_help_scrolled("06c-help-end-right", [1440.0, 1040.0], 1.0, true, 0.72);
    snap_icon_fixture("01-art-fixture", [1440.0, 1040.0], 1.0, true);
    // the remaining named states from the Acceptance capture list
    snap_missing_image("01b-missing-image", [1440.0, 1040.0], 1.0, true);
    snap_long_row("01c-long-row", [1440.0, 1040.0], 1.0, true);
    snap_overflow_open("01d-overflow-open", [1440.0, 1040.0], 1.0, true);
    snap_active_job("01e-active-job", [1440.0, 1040.0], 1.0, true);
    for (name, tab) in [("01f-45-rows", Tab::Addons), ("05b-long-log", Tab::Log)] {
        let mut app = fixture_app(tab);
        app.tab = tab;
        if tab == Tab::Addons {
            app.addons = (1..=45)
                .map(|id| {
                    snap_addon(
                        &format!("curse:{id}"),
                        &format!("Test addon {id:02}"),
                        &format!("Example{id}"),
                        "1.0",
                        None,
                        1024,
                    )
                })
                .collect();
            app.updates.clear();
            app.updates_set.clear();
        } else {
            app.logs
                .extend((1..=160).map(|n| format!("[13:24:54] Test log line {n}")));
        }
        let size = [1440.0, 1040.0];
        let (w, h, buf) = render_inner(&mut app, size, 1.0, true, false, None);
        emit(name, size, 1.0, w, h, &buf);
    }
    snap_settings_scrolled("04b-settings-end", [1440.0, 1040.0], 1.0, true);
}

/// AF124 (Acceptance 2, "every group ... reachable"): the Settings scroll
/// area at the END of the document - the bottom groups (Portable, Import,
/// Export) sit clear above the fixed Save bar.
fn snap_settings_scrolled(name: &str, size: [f32; 2], ppp: f32, dark: bool) {
    std::fs::create_dir_all(out_dir()).ok();
    let mut app = fixture_app(Tab::Settings);
    app.tab = Tab::Settings;
    let wheels = vec![(egui::pos2(size[0] * 0.5, size[1] * 0.5), -9_000.0)];
    let (w, h, buf) = render_inner(&mut app, size, ppp, dark, false, Some(wheels));
    emit(name, size, ppp, w, h, &buf);
}

/// Capture a settled hover state over the Discover tab. A zero-delta wheel
/// event parks the pointer there without changing any application state.
fn snap_hover(name: &str, size: [f32; 2], ppp: f32, dark: bool) {
    std::fs::create_dir_all(out_dir()).ok();
    let mut app = fixture_app(Tab::Addons);
    let pointer = egui::pos2(size[0] * 0.28, 175.0);
    let wheels = vec![(pointer, 0.0)];
    let (w, h, buf) = render_inner(&mut app, size, ppp, dark, false, Some(wheels));
    emit(name, size, ppp, w, h, &buf);
}

/// Keep the same book, content and viewport for the left and right probes.
fn snap_help_scrolled(name: &str, size: [f32; 2], ppp: f32, dark: bool, side: f32) {
    std::fs::create_dir_all(out_dir()).ok();
    let mut app = fixture_app(Tab::Help);
    app.tab = Tab::Help;
    let wheels = vec![(egui::pos2(size[0] * side, size[1] * 0.55), -9_000.0)];
    let (w, h, buf) = render_inner(&mut app, size, ppp, dark, false, Some(wheels));
    emit(name, size, ppp, w, h, &buf);
}

/// Paint-only fixture. The store is seeded, so this cannot test provider I/O.
fn snap_icon_fixture(name: &str, size: [f32; 2], ppp: f32, dark: bool) {
    std::fs::create_dir_all(out_dir()).ok();
    let mut app = fixture_app(Tab::Addons);
    app.tab = Tab::Addons;
    let mut pre = |app: &mut AppGui, ctx: &egui::Context| {
        let gen = app.icon_gen();
        // a tiny deterministic 24x24 gradient (the same bytes every run)
        let mut px = Vec::with_capacity(24 * 24 * 4);
        for y in 0..24u32 {
            for x in 0..24u32 {
                px.push((x * 10) as u8);
                px.push((y * 10) as u8);
                px.push(160);
                px.push(255);
            }
        }
        let img = egui::ColorImage::from_rgba_unmultiplied([24, 24], &px);
        let first = app
            .addons
            .first()
            .map(|a| (a.provider.as_str().to_string(), a.external_id.clone()));
        if let Some((provider, external_id)) = first {
            let ident = crate::project_icons::IconIdent {
                provider,
                external_id,
            };
            let dirs: Vec<_> = app.addons[0]
                .folders
                .iter()
                .map(|name| std::path::PathBuf::from(name.as_str()))
                .collect();
            let rev = crate::project_icons::revision_of(None, &dirs);
            app.icon_store
                .insert_ready(&ident, &rev, gen, gen, img, ctx);
        }
    };
    let (w, h, buf) = render_inner_ex(&mut app, size, ppp, dark, false, None, Some(&mut pre));
    emit(name, size, ppp, w, h, &buf);
}

fn emit(name: &str, size: [f32; 2], ppp: f32, w: usize, h: usize, buf: &[Color32]) {
    let path = format!(
        "{}/{}-{}x{}-p{}.png",
        out_dir(),
        name,
        size[0] as i32,
        size[1] as i32,
        ppp
    );
    write_png(&path, w, h, buf);
    eprintln!("snapshot: {path}");
}

/// AF124 (Acceptance 1): the MISSING-IMAGE half of the icon pair - every
/// identity unresolved (the fixture has no provider image URL), so every row
/// falls back to the initials placeholder and no artwork slot is painted.
fn snap_missing_image(name: &str, size: [f32; 2], ppp: f32, dark: bool) {
    std::fs::create_dir_all(out_dir()).ok();
    let mut app = fixture_app(Tab::Addons);
    app.tab = Tab::Addons;
    let (w, h, buf) = render_inner(&mut app, size, ppp, dark, false, None);
    emit(name, size, ppp, w, h, &buf);
}

/// AF124 (Acceptance 2, "multiline metadata"): one row with an absurdly long
/// name, long folder and long installed/available versions - the measured
/// row must wrap, not clip or collide with the verb lane.
fn snap_long_row(name: &str, size: [f32; 2], ppp: f32, dark: bool) {
    std::fs::create_dir_all(out_dir()).ok();
    let mut app = fixture_app(Tab::Addons);
    app.tab = Tab::Addons;
    if let Some(row) = app.addons.get_mut(1) {
        row.name = "Decurion's Enormously Elaborate Boss Mod with Cooldown Rings, Timers, Alerts \
             and an Absurdly Long Display Name"
            .into();
        row.folders =
            vec!["DecurionsEnormouslyElaborateBossModWithCooldownRingsTimersAndAlerts".into()];
        row.installed_version = Some("v1.23.45-classic-beta-6-alpha-9-final-2-really".into());
        row.pending_update = Some(PendingUpdate {
            file_id: "fixture-file".into(),
            version: "v1.24.0-classic-beta-7-alpha-10-final-3-really".into(),
            prerelease: true,
        });
    }
    let (w, h, buf) = render_inner(&mut app, size, ppp, dark, false, None);
    emit(name, size, ppp, w, h, &buf);
}

/// AF124 (Acceptance 2, "OVERFLOW-OPEN"): the row's overflow menu open -
/// Trace / Options / Remove presented for the focused identity.
fn snap_overflow_open(name: &str, size: [f32; 2], ppp: f32, dark: bool) {
    std::fs::create_dir_all(out_dir()).ok();
    let mut app = fixture_app(Tab::Addons);
    app.tab = Tab::Addons;
    app.addon_menu = app.addons.first().map(|a| a.key.clone());
    let (w, h, buf) = render_inner(&mut app, size, ppp, dark, true, None);
    emit(name, size, ppp, w, h, &buf);
}

/// AF124 (Acceptance 2, "ACTIVE-JOB"): mid-batch apply - the top bar shows
/// `Updating x / N` + Stop, the toolbar gates itself off (same JobGates).
fn snap_active_job(name: &str, size: [f32; 2], ppp: f32, dark: bool) {
    std::fs::create_dir_all(out_dir()).ok();
    let mut app = fixture_app(Tab::Addons);
    app.tab = Tab::Addons;
    app.applying.start(6);
    app.applying.done = 2;
    app.applying.current = "Bag of Holdings".into();
    let (w, h, buf) = render_inner(&mut app, size, ppp, dark, false, None);
    emit(name, size, ppp, w, h, &buf);
}
