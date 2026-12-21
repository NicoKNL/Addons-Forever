//! Dark vertical scroll bars. egui owns the hit target, scrolling, wheel,
//! drag capture, accessibility, keyboard focus and the only scroll state.
use egui::containers::scroll_area::{ScrollAreaOutput, ScrollBarVisibility};
use egui::{Color32, Pos2, Rect, Ui};

const WIDTH: f32 = 19.0;
const GAP: f32 = 6.0;
const MIN_GRIP: f32 = 32.0;

pub fn reserve(dark: bool) -> f32 {
    if dark {
        WIDTH + GAP
    } else {
        0.0
    }
}

pub fn visibility(dark: bool) -> ScrollBarVisibility {
    if dark {
        ScrollBarVisibility::AlwaysVisible
    } else {
        ScrollBarVisibility::VisibleWhenNeeded
    }
}

/// The panel belongs to the parent. Let only the interior own scroll
/// input and paint, leaving the pinstripe and all four rivets untouched.
pub fn framed_content(ui: &mut Ui) -> Ui {
    let outer = ui.available_rect_before_wrap();
    let pad = 14.0_f32.min(outer.width().min(outer.height()).max(0.0) * 0.2);
    let inner = outer.shrink(pad);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
    child.set_clip_rect(ui.clip_rect().intersect(inner));
    ui.advance_cursor_after_rect(outer);
    child
}

// Save only the scroll style. No other visual changes escape the widget.
pub fn begin(ui: &mut Ui, dark: bool) -> impl FnOnce(&mut Ui, &ScrollAreaOutput<()>) + 'static {
    let saved = ui.spacing().scroll;
    if dark {
        let minimum = ui.available_height().clamp(1.0, MIN_GRIP);
        let style = &mut ui.spacing_mut().scroll;
        style.floating = false;
        style.bar_width = WIDTH;
        style.bar_inner_margin = GAP;
        style.bar_outer_margin = 0.0;
        style.handle_min_length = minimum;
    }
    move |ui, out| {
        if dark {
            let minimum = ui.spacing().scroll.handle_min_length;
            ui.spacing_mut().scroll = saved;
            paint(ui, out, minimum);
        }
    }
}

fn thumb(track: Rect, view: f32, doc: f32, offset: f32, minimum: f32) -> Option<Rect> {
    let range = (doc - view).max(0.0);
    if range <= 0.0 || view <= 0.0 || !track.is_positive() {
        return None;
    }
    let h = (track.height() * view / doc)
        .max(minimum)
        .min(track.height());
    let travel = track.height() - h;
    let top = track.top() + travel * (offset / range).clamp(0.0, 1.0);
    Some(Rect::from_min_size(
        Pos2::new(track.left(), top),
        egui::vec2(track.width(), h),
    ))
}

fn paint(ui: &Ui, out: &ScrollAreaOutput<()>, minimum: f32) {
    let area = out.inner_rect;
    // Clip the native lane at the parent edge. Moving it left when the
    // native bar disappears would cover the last column or the frame.
    let left = area.right() + GAP;
    let track = Rect::from_min_max(
        egui::pos2(left, area.top()),
        egui::pos2(left + WIDTH, area.bottom()),
    );
    if !track.is_positive() || !ui.is_rect_visible(track) {
        return;
    }
    let p = ui.painter().with_clip_rect(track.intersect(ui.clip_rect()));
    // Opaque replacement at the native rail itself. No interact(), no second bar.
    p.rect_filled(track, 0.0, Color32::from_rgb(14, 16, 18));
    let Some(grip) = thumb(
        track,
        area.height(),
        out.content_size.y,
        out.state.clamped_offset().y,
        minimum,
    ) else {
        return;
    };
    p.rect_filled(track, 2.0, Color32::from_rgb(8, 8, 9));
    p.rect_stroke(
        track.shrink(0.5),
        2.0,
        egui::Stroke::new(1.0, Color32::from_rgb(109, 84, 49)),
        egui::StrokeKind::Inside,
    );
    p.vline(
        track.center().x,
        track.y_range(),
        egui::Stroke::new(3.0, Color32::from_rgb(39, 32, 24)),
    );

    // Preserve caps and the three ribs in the 38 x 152 texture. Only the
    // featureless metal above and below the ribbed center is stretchable.
    let center = grip.center().y;
    let unit = (grip.height() / 32.0).min(1.0);
    let src = [0.0_f32, 10.0, 54.0, 98.0, 142.0, 152.0];
    let ys = [
        grip.top(),
        grip.top() + 5.0 * unit,
        center - 11.0 * unit,
        center + 11.0 * unit,
        grip.bottom() - 5.0 * unit,
        grip.bottom(),
    ];
    let tex = crate::skin::textures(ui.ctx());
    for i in 0..5 {
        let dst = Rect::from_min_max(
            egui::pos2(grip.left(), ys[i]),
            egui::pos2(grip.right(), ys[i + 1]),
        );
        if dst.is_positive() {
            let uv = Rect::from_min_max(
                egui::pos2(0.0, src[i] / 152.0),
                egui::pos2(1.0, src[i + 1] / 152.0),
            );
            p.image(tex.scroll_thumb().id(), dst, uv, Color32::WHITE);
        }
    }
    if ui.rect_contains_pointer(grip) {
        p.rect_stroke(
            grip.shrink(1.0),
            2.0,
            egui::Stroke::new(1.0, crate::skin::ink::GOLD),
            egui::StrokeKind::Inside,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn af3_handle_fits_and_reaches_both_limits() {
        let track = Rect::from_min_size(egui::pos2(5.0, 12.0), egui::vec2(WIDTH, 600.0));
        for doc in [610.0, 900.0, 2700.0, 50000.0] {
            for q in [0.0, 0.1, 0.5, 0.99, 1.0] {
                let grip = thumb(track, 600.0, doc, (doc - 600.0) * q, MIN_GRIP).unwrap();
                assert!((grip.top() - track.top() - q * (600.0 - grip.height())).abs() < 0.001);
                assert!(
                    grip.height() >= MIN_GRIP - 0.001 && grip.bottom() <= track.bottom() + 0.001
                );
            }
        }
        assert!(thumb(track, 600.0, 0.0, 0.0, MIN_GRIP).is_none());
        assert!(thumb(track, 600.0, 600.0, 0.0, MIN_GRIP).is_none());
    }
}
