//! The window's own chrome: the OS title bar and border are off
//! (`with_decorations(false)`), so this module supplies what they did. It
//! adds the minimize, maximize and close buttons, the drag area that moves
//! the window, and the resize edges.
//!
//! With the skin on, the window is also transparent and a margin is kept
//! free around the app body. The frame's eagles, crest and corner knots
//! hang out over that margin, which makes the window outline non
//! rectangular. The margin is handed to egui as safe-area insets
//! (`insets`), so `ctx.content_rect()` is the body: panels, modals and
//! windows all stay inside it without knowing about the margin. Maximized
//! or full screen, the margin is zero and the ornaments sit flush.
//!
//! Clicks on the transparent margin still land on this window (the OS hit
//! tests the whole rectangle); the margin is kept shallow for that reason.

use egui::{Color32, CursorIcon, Id, Pos2, Rect, ResizeDirection, Sense, Stroke, Vec2};

use crate::skin;

/// The margin's depth in frame-art pixels: the deepest ornament overhang
/// (`skin::ornament::MAX_OVERHANG`) plus the sprites' baked shadow.
pub const MARGIN_PX: f32 = skin::ornament::MAX_OVERHANG + 10.0;

/// The deepest margin the window can carry at its minimum size, in points
/// (the frame scale at the minimum size times `MARGIN_PX`, rounded up).
pub const MIN_MARGIN_ROOM: f32 = 18.0;

/// The minimum window, in points: the 820 x 540 body floor plus room for
/// the margin on every side, so the body never drops under the floor.
pub const MIN_OUTER: [f32; 2] = [
    crate::design::window::MIN[0] + 2.0 * MIN_MARGIN_ROOM,
    crate::design::window::MIN[1] + 2.0 * MIN_MARGIN_ROOM,
];

/// The transparent margin around the body for a window of `viewport`
/// points. Zero without the skin and when the window fills the screen.
/// Never so deep that the body drops below the minimum layout size.
pub fn margin_for(viewport: Vec2, skin_on: bool, fills_screen: bool) -> f32 {
    if !skin_on || fills_screen || !viewport.x.is_finite() || !viewport.y.is_finite() {
        return 0.0;
    }
    let want = MARGIN_PX * skin::frame_scale(viewport);
    let [min_w, min_h] = crate::design::window::MIN;
    let room = ((viewport.x - min_w) * 0.5).min((viewport.y - min_h) * 0.5);
    want.ceil().min(room.floor()).max(0.0)
}

/// The margin as egui safe-area insets (equal on every side).
pub fn insets(margin: f32) -> egui::SafeAreaInsets {
    egui::SafeAreaInsets(egui::epaint::MarginF32::same(margin))
}

/// How far the ornaments move out (0 = flush, 1 = the full overhang) for a
/// body painted at frame scale `s` inside a margin of `margin` points.
pub fn overhang_for(margin: f32, s: f32) -> f32 {
    if margin <= 0.0 || s <= 0.0 {
        return 0.0;
    }
    (margin / (MARGIN_PX * s)).clamp(0.0, 1.0)
}

/// The soft drop shadow the OS no longer draws, painted into the margin.
pub fn paint_shadow(ctx: &egui::Context, body: Rect, margin: f32) {
    if margin <= 0.0 {
        return;
    }
    let mut p = ctx.layer_painter(egui::LayerId::background());
    p.set_clip_rect(ctx.viewport_rect());
    let shadow = egui::epaint::Shadow {
        offset: [0, (margin * 0.25) as i8],
        blur: (margin * 0.9).min(255.0) as u8,
        spread: 0,
        color: Color32::from_black_alpha(150),
    };
    p.add(shadow.as_shape(body, 0.0));
}

/// The three caption verbs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Caption {
    Minimize,
    Maximize,
    Close,
}

impl Caption {
    fn label(self, maximized: bool) -> &'static str {
        match self {
            Caption::Minimize => "Minimize",
            Caption::Maximize if maximized => "Restore",
            Caption::Maximize => "Maximize",
            Caption::Close => "Close",
        }
    }

    fn command(self, maximized: bool) -> egui::ViewportCommand {
        match self {
            Caption::Minimize => egui::ViewportCommand::Minimized(true),
            Caption::Maximize => egui::ViewportCommand::Maximized(!maximized),
            Caption::Close => egui::ViewportCommand::Close,
        }
    }
}

/// Whether the window is maximized or full screen (no margin, no resize).
pub fn fills_screen(ctx: &egui::Context) -> bool {
    ctx.input(|i| {
        let v = i.viewport();
        v.maximized.unwrap_or(false) || v.fullscreen.unwrap_or(false)
    })
}

fn caption_gap(side: f32) -> f32 {
    (side * 0.2).round()
}

/// Minimize, maximize and close, laid out right to left from `right_top`
/// (the close button's top-right corner). Skinned faces when `skin_on`,
/// the theme's own widget visuals otherwise. Returns the rect they cover.
pub fn caption_buttons(ui: &mut egui::Ui, right_top: Pos2, side: f32, skin_on: bool) -> Rect {
    let maximized = fills_screen(ui.ctx());
    let gap = caption_gap(side);
    let mut x = right_top.x;
    let mut covered = Rect::NOTHING;
    for verb in [Caption::Close, Caption::Maximize, Caption::Minimize] {
        let rect = Rect::from_min_size(Pos2::new(x - side, right_top.y), Vec2::splat(side));
        x -= side + gap;
        covered = covered.union(rect);
        let id = Id::unique(("af-caption", verb as u8));
        let resp = ui.interact(rect, id, Sense::click());
        let label = verb.label(maximized);
        crate::tabs::set_a11y_label(&resp, egui::Role::Button, true, label.into());
        let resp = resp.on_hover_text(label);
        paint_caption(ui, &resp, verb, maximized, skin_on);
        if resp.clicked() {
            ui.ctx().send_viewport_cmd(verb.command(maximized));
        }
    }
    covered
}

fn paint_caption(
    ui: &egui::Ui,
    resp: &egui::Response,
    verb: Caption,
    maximized: bool,
    skin_on: bool,
) {
    let rect = resp.rect;
    let ink = if skin_on {
        let part = if verb == Caption::Close {
            skin::ctl::Part::Crimson
        } else {
            skin::ctl::Part::Steel
        };
        skin::ctl::paint_face(ui, part, rect, false);
        if verb == Caption::Close {
            skin::ink::IVORY
        } else {
            skin::ink::GOLD
        }
    } else {
        let v = ui.style().interact(resp);
        let close_hot =
            verb == Caption::Close && (resp.hovered() || resp.is_pointer_button_down_on());
        let fill = if close_hot {
            Color32::from_rgb(196, 43, 28)
        } else if resp.hovered() || resp.is_pointer_button_down_on() {
            v.weak_bg_fill
        } else {
            Color32::TRANSPARENT
        };
        ui.painter().rect_filled(rect, 3.0, fill);
        if close_hot {
            Color32::WHITE
        } else {
            v.fg_stroke.color
        }
    };
    let p = ui.painter();
    let c = rect.center();
    let r = (rect.width() * 0.2).round().max(3.0);
    let stroke = Stroke::new((rect.width() / 16.0).clamp(1.0, 2.0), ink);
    match verb {
        Caption::Minimize => {
            p.line_segment(
                [
                    Pos2::new(c.x - r, c.y + r * 0.6),
                    Pos2::new(c.x + r, c.y + r * 0.6),
                ],
                stroke,
            );
        }
        Caption::Maximize if maximized => {
            let back =
                Rect::from_center_size(c + Vec2::new(r * 0.3, -r * 0.3), Vec2::splat(r * 1.6));
            let front =
                Rect::from_center_size(c + Vec2::new(-r * 0.3, r * 0.3), Vec2::splat(r * 1.6));
            p.rect_stroke(back, 0.0, stroke, egui::StrokeKind::Middle);
            p.rect_filled(front, 0.0, Color32::from_black_alpha(160));
            p.rect_stroke(front, 0.0, stroke, egui::StrokeKind::Middle);
        }
        Caption::Maximize => {
            p.rect_stroke(
                Rect::from_center_size(c, Vec2::splat(r * 2.0)),
                0.0,
                stroke,
                egui::StrokeKind::Middle,
            );
        }
        Caption::Close => {
            p.line_segment([c + Vec2::new(-r, -r), c + Vec2::new(r, r)], stroke);
            p.line_segment([c + Vec2::new(-r, r), c + Vec2::new(r, -r)], stroke);
        }
    }
    if skin_on {
        skin::ctl::paint_state(ui, rect, skin::State::of(resp, true));
    } else if resp.has_focus() {
        p.rect_stroke(
            rect,
            3.0,
            ui.visuals().selection.stroke,
            egui::StrokeKind::Inside,
        );
    }
}

/// The title-bar stand-in: press and drag moves the window, a double click
/// toggles maximize. Add it BEFORE the widgets that share its rect (later
/// widgets win the hit test), or over space that has none.
pub fn drag_area(ui: &mut egui::Ui, rect: Rect) {
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let resp = ui.interact(rect, Id::unique("af-chrome-drag"), Sense::click_and_drag());
    if resp.double_clicked() {
        let maximized = fills_screen(ui.ctx());
        ui.ctx()
            .send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
    } else if resp.drag_started_by(egui::PointerButton::Primary) {
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
    }
}

/// The resize edges around `body`: a thin band straddling each edge (it
/// reaches into the margin, and inside the body when there is none) plus
/// larger corner squares. Added last so they win over the widgets beneath.
/// macOS resizes borderless windows natively from the window edge (winit
/// cannot start a resize there), so this is a no-op on macOS.
pub fn resize_edges(ui: &mut egui::Ui, body: Rect, margin: f32) {
    if cfg!(target_os = "macos") || fills_screen(ui.ctx()) {
        return;
    }
    for (dir, rect) in resize_zones(body, margin) {
        let resp = ui.interact(
            rect,
            Id::unique(("af-chrome-resize", dir_key(dir))),
            Sense::drag(),
        );
        if resp.hovered() || resp.dragged() {
            ui.ctx().set_cursor_icon(cursor_for(dir));
        }
        if resp.drag_started_by(egui::PointerButton::Primary) {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
        }
    }
}

/// The edge bands and corner squares, edges first (corners win the hit
/// test where they overlap, being added later).
pub fn resize_zones(body: Rect, margin: f32) -> Vec<(ResizeDirection, Rect)> {
    let out = margin.clamp(0.0, 6.0);
    let inside = 4.0;
    let o = body.expand(out);
    let i = body.shrink(inside);
    let c = 14.0_f32.max(out + inside);
    let sq = Vec2::splat(c);
    use ResizeDirection as D;
    vec![
        (
            D::North,
            Rect::from_min_max(o.min, Pos2::new(o.max.x, i.min.y)),
        ),
        (
            D::South,
            Rect::from_min_max(Pos2::new(o.min.x, i.max.y), o.max),
        ),
        (
            D::West,
            Rect::from_min_max(o.min, Pos2::new(i.min.x, o.max.y)),
        ),
        (
            D::East,
            Rect::from_min_max(Pos2::new(i.max.x, o.min.y), o.max),
        ),
        (D::NorthWest, Rect::from_min_size(o.min, sq)),
        (
            D::NorthEast,
            Rect::from_min_size(Pos2::new(o.max.x - c, o.min.y), sq),
        ),
        (
            D::SouthWest,
            Rect::from_min_size(Pos2::new(o.min.x, o.max.y - c), sq),
        ),
        (D::SouthEast, Rect::from_min_max(o.max - sq, o.max)),
    ]
}

fn dir_key(d: ResizeDirection) -> u8 {
    use ResizeDirection as D;
    match d {
        D::North => 0,
        D::South => 1,
        D::East => 2,
        D::West => 3,
        D::NorthEast => 4,
        D::SouthEast => 5,
        D::NorthWest => 6,
        D::SouthWest => 7,
    }
}

fn cursor_for(d: ResizeDirection) -> CursorIcon {
    use ResizeDirection as D;
    match d {
        D::North => CursorIcon::ResizeNorth,
        D::South => CursorIcon::ResizeSouth,
        D::East => CursorIcon::ResizeEast,
        D::West => CursorIcon::ResizeWest,
        D::NorthEast => CursorIcon::ResizeNorthEast,
        D::SouthEast => CursorIcon::ResizeSouthEast,
        D::NorthWest => CursorIcon::ResizeNorthWest,
        D::SouthWest => CursorIcon::ResizeSouthWest,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_margin_without_the_skin_or_when_filling_the_screen() {
        let v = Vec2::new(1440.0, 1040.0);
        assert_eq!(margin_for(v, false, false), 0.0);
        assert_eq!(margin_for(v, true, true), 0.0);
        assert!(margin_for(v, true, false) > 0.0);
    }

    #[test]
    fn the_body_never_drops_below_the_layout_floor() {
        let [min_w, min_h] = crate::design::window::MIN;
        for w in [MIN_OUTER[0], 900.0, 1080.0, 1440.0, 2560.0, 3840.0] {
            for h in [MIN_OUTER[1], 600.0, 680.0, 1040.0, 1440.0, 2160.0] {
                let m = margin_for(Vec2::new(w, h), true, false);
                assert!(w - 2.0 * m >= min_w, "{w}x{h}: margin {m}");
                assert!(h - 2.0 * m >= min_h, "{w}x{h}: margin {m}");
            }
        }
        // below the outer floor (a zoomed-in UI) the margin collapses
        assert_eq!(margin_for(Vec2::new(700.0, 500.0), true, false), 0.0);
    }

    #[test]
    fn the_margin_holds_the_full_ornament_overhang() {
        for (w, h) in [(1080.0, 680.0), (1440.0, 1040.0), (2560.0, 1440.0)] {
            let v = Vec2::new(w, h);
            let m = margin_for(v, true, false);
            let body = Rect::from_min_size(Pos2::new(m, m), v - Vec2::splat(2.0 * m));
            let s = skin::frame_scale(body.size());
            assert_eq!(overhang_for(m, s), 1.0, "{w}x{h}");
            let window = Rect::from_min_size(Pos2::ZERO, v);
            for o in &skin::ornament::ALL {
                let r = o.rect_in(body, s, 1.0);
                assert!(
                    window.contains_rect(r),
                    "{} clips at {w}x{h}: {r:?}",
                    o.name
                );
            }
        }
    }

    #[test]
    fn ornaments_sit_flush_without_a_margin() {
        assert_eq!(overhang_for(0.0, 0.7), 0.0);
        let body = Rect::from_min_size(Pos2::ZERO, Vec2::new(1440.0, 1040.0));
        let s = skin::frame_scale(body.size());
        for o in &skin::ornament::ALL {
            assert!(
                body.contains_rect(o.rect_in(body, s, 0.0).shrink(0.01)),
                "{}",
                o.name
            );
        }
    }

    #[test]
    fn ornament_sizes_match_their_art() {
        for o in &skin::ornament::ALL {
            let img = image::load_from_memory(o.bytes).expect(o.name);
            assert_eq!(
                [img.width() as f32, img.height() as f32],
                o.size,
                "{} size table drifted from the PNG",
                o.name
            );
        }
    }

    #[test]
    fn resize_zones_cover_every_edge_and_stay_in_the_window() {
        let body = Rect::from_min_max(Pos2::new(20.0, 20.0), Pos2::new(1060.0, 660.0));
        let window = body.expand(20.0);
        let zones = resize_zones(body, 20.0);
        assert_eq!(zones.len(), 8);
        for (_, r) in &zones {
            assert!(window.contains_rect(*r));
        }
        // flush (no margin): the bands sit inside the body
        for (_, r) in resize_zones(body, 0.0) {
            assert!(body.contains_rect(r));
        }
    }
}
