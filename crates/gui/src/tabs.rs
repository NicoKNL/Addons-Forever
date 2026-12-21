//! UI per tab: addon list, discovery, settings, log.
//!
//! All tabs collect deferred actions (Cmd / mutations of AppGui fields) and apply
//! them after table rows render, keeping egui's borrow model happy.

use addons_forever_core::config::{AppConfig, Theme};
use addons_forever_core::flavor::Flavor;
use addons_forever_core::types::{Channel, ProviderKind};
use egui_extras::{Column, TableBuilder};

use crate::app::row_nav_focus;

use crate::app::{AppGui, Tab};
use crate::worker::{ClipboardTarget, Cmd, DialogPurpose};

/// Embedded artwork (docs/ART.md, assets/) — used for empty states, the update
/// badge and the About banner.
pub const ART_EMPTY_ADDONS: &[u8] = include_bytes!("../../../assets/empty-addons.png");
pub const ART_EMPTY_DISCOVER: &[u8] = include_bytes!("../../../assets/empty-discover.png");
pub const ART_EMPTY_LOG: &[u8] = include_bytes!("../../../assets/empty-log.png");
pub const ART_BADGE_UPDATE: &[u8] = include_bytes!("../../../assets/badge-update.png");

/// AF-UI2-C2 (AFUI-13): the header select-all label (lead call D2: "Sel" ->
/// "All" - a word that names the action, not a truncation).
pub const SELECT_ALL_LABEL: &str = "All";
/// AF-UI2-C2 (AFUI-13): the row changelog button ("Log" collided with the
/// Log tab; the window keeps the "Changelog:" title).
/// AF-PR3A (review point 3): Notes -> Changelog - the button names the
/// window it opens (the same word on both sides of the click).
pub const NOTES_BUTTON_LABEL: &str = "Changelog";
pub const NOTES_BUTTON_HOVER: &str = "Release notes for this addon";
/// AF-UI2-C2 (AFUI-13): the visible unknown-version word = the a11y word.
pub const UNKNOWN_VERSION_LABEL: &str = "unknown";

/// AF-UI2-C2 (AFUI-11): the selected-row tint. Selection's only visible
/// mark used to be the 16 px checkbox - for a bulk-DESTRUCTIVE list the
/// row itself carries the state: a cheap paint, theme-derived (the theme's
/// own selection wash, so it follows both themes and the zoom).
#[allow(dead_code)] // the AFUI-5 ring composes it (the gate pins it per theme)
pub fn selected_row_tint(visuals: &egui::Visuals) -> egui::Color32 {
    visuals.selection.bg_fill
}

/// AF-UI2-C2 (AFUI-13): the Actions cell's busy text - the canonical phase
/// word (INT-8) + percent, with the ellipsis when the fraction is unknown.
pub fn busy_cell_text(phase: &str, frac: f32) -> String {
    let label = crate::rowstate::phase_label(phase);
    if frac > 0.0 {
        format!("{label} {:.0}%", frac * 100.0)
    } else {
        format!("{label}\u{2026}")
    }
}

/// AF-UI2-C2 (AFUI-13): the row spinner's a11y label - the canonical phase
/// word (was the raw internal key: `working: resolving`).
pub fn spinner_a11y_label(phase: &str) -> String {
    format!("working: {}", crate::rowstate::phase_label(phase))
}

/// AF-UI2-C2 (R-2): the physical-pixel size of pixel art at an OS scale
/// factor - whole pixels only (floor), so 125/150/200% scaling renders the
/// art at an integer multiple of its native grid, never resampled.
pub fn art_native_px(base_pt: f32, pixels_per_point: f32) -> f32 {
    (base_pt * pixels_per_point).floor().max(1.0)
}

/// Embedded pixel art at NATIVE resolution (R-2): sized so the renderer
/// lands on integer physical pixels for the current OS scale factor (the
/// size is requested back in points, which the renderer multiplies by the
/// same factor), and sampled NEAREST - the pixel-art identity stays crisp
/// at every Windows scaling.
pub fn art(
    ctx: &egui::Context,
    bytes: &'static [u8],
    uri: &'static str,
    max_w: f32,
    max_h: f32,
) -> egui::Image<'static> {
    let ppp = ctx.pixels_per_point().clamp(1.0, 8.0);
    let w = art_native_px(max_w, ppp);
    let h = art_native_px(max_h, ppp);
    egui::Image::from_bytes(uri, bytes)
        .max_size(egui::vec2(w / ppp, h / ppp))
        .texture_options(egui::TextureOptions {
            magnification: egui::TextureFilter::Nearest,
            minification: egui::TextureFilter::Nearest,
            ..Default::default()
        })
}

// AF-UI2-C2 (AFUI-7): the tone inks moved to `design::color` (the token
// module); these paths stay the GUI-side names (AFUI-6's bless tests use
// `design::color::tone_color`). Text tones that pass in both themes stay.
pub use crate::design::color::{tone, Tone};

/// AF-UI2-C3 (AFUI-8, visual lane F-02): the pure widget-state spec behind
/// the styled buttons (egui 0.37's `Button` fields are private - the spec
/// is the testable surface, the builders below are the render sites).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ButtonSpec {
    pub fill: egui::Color32,
    pub stroke: egui::Stroke,
}

/// AF-UI2-C3 (AFUI-8, visual lane F-02): the app's primary verb - tokenized
/// accent fill + the 1 px outline AFUI-6's visible borders make the
/// prerequisite for. Every top-bar button used to paint the same theme gray,
/// so "Update all (3)" was pixel-identical to Scan.
pub fn primary_spec(dark: bool) -> ButtonSpec {
    ButtonSpec {
        fill: crate::design::color::widget::primary_fill(dark),
        stroke: egui::Stroke::new(1.0, crate::design::color::widget::primary_outline(dark)),
    }
}

/// AF-UI2-C3 (AFUI-8, F-02): Stop = outlined, 1 px warn stroke - the
/// emergency exit carries the warning's ink, not a filled-action square.
pub fn stop_spec(dark: bool) -> ButtonSpec {
    ButtonSpec {
        fill: egui::Color32::TRANSPARENT,
        stroke: egui::Stroke::new(1.0, crate::design::color::tone_color(dark, Tone::Warn)),
    }
}

/// AF-UI2-P1 (P1-3, ARC-63): the DESTRUCTIVE verb - the AFUI-8 primary
/// recipe re-inked to the Bad tone (the lane's blessed values in
/// `design::color::widget`). Before this the Remove confirm painted
/// pixel-identically to Cancel: no hierarchy on the app's only irreversible
/// action.
pub fn danger_spec(dark: bool) -> ButtonSpec {
    ButtonSpec {
        fill: crate::design::color::widget::danger_fill(dark),
        stroke: egui::Stroke::new(1.0, crate::design::color::widget::danger_outline(dark)),
    }
}

/// P1-3: the destructive confirm's button. Label `Remove` (the COUNT is the
/// title's job - `Remove 2 addons?`); the fill/outline carry the Bad tone;
/// the label ink clears AA (4.5:1) on the fill in both themes; 28 pt floor.
pub fn danger_button(
    label: impl std::fmt::Display,
    min_h: f32,
    dark: bool,
) -> egui::Button<'static> {
    let spec = danger_spec(dark);
    egui::Button::new(
        egui::RichText::new(label.to_string())
            .color(crate::design::color::widget::danger_label(dark))
            .strong(),
    )
    .fill(spec.fill)
    .stroke(spec.stroke)
    .min_size(egui::vec2(0.0, min_h))
}

/// Native input, focus and response. The caller supplies the specific
/// accessible name (close dialog, clear filter, dismiss report, etc.).
pub fn dismiss_control(ui: &mut egui::Ui, side: f32) -> egui::Response {
    let size = egui::vec2(side, side);
    if crate::skin::active(ui.ctx()) {
        return crate::skin::ctl::button_at(
            ui,
            crate::skin::ctl::Part::Slim,
            "",
            &crate::skin::font::row_action(),
            crate::skin::ink::GOLD,
            size,
            true,
            Some("close"),
        );
    }
    let response = ui.add(egui::Button::new("").min_size(size));
    let c = response.rect.center();
    let d = side * 0.18;
    let stroke = egui::Stroke::new(1.7, ui.visuals().text_color());
    for x in [-d, d] {
        let v = egui::vec2(x, d);
        ui.painter().line_segment([c - v, c + v], stroke);
    }
    response
}

/// Give the mark a real slot in the horizontal layout. No text glyph,
/// additional button, font dependency or change to the badge lifetime.
fn status_mark(ui: &mut egui::Ui, success: bool, skin: bool) {
    ui.spacing_mut().item_spacing.x = 3.0;
    let (slot, _) = ui.allocate_exact_size(egui::vec2(13.0, 13.0), egui::Sense::hover());
    let c = slot.center();
    if success && skin {
        crate::skin::ctl::check_bullet(ui, c, 6.5);
        return;
    }
    let point = |x, y| c + egui::vec2(x, y);
    let p = ui.painter();
    if success {
        let stroke = egui::Stroke::new(1.8, tone(ui, Tone::Good));
        p.line_segment([point(-5.0, 0.0), point(-1.5, 3.5)], stroke);
        p.line_segment([point(-1.5, 3.5), point(5.5, -4.0)], stroke);
    } else {
        let color = tone(ui, Tone::Bad);
        let stroke = egui::Stroke::new(1.2, color);
        let top = point(0.0, -5.7);
        let left = point(-5.8, 5.0);
        let right = point(5.8, 5.0);
        for edge in [[left, top], [top, right], [right, left]] {
            p.line_segment(edge, stroke);
        }
        p.line_segment([point(0.0, -1.6), point(0.0, 1.0)], stroke);
        p.circle_filled(point(0.0, 3.0), 0.75, color);
    }
}

/// AF-UI2-P1 (P1-3): the ONE title language. Changelog/Trace (Windows) carry
/// the title bar + X; the four confirms (Modals) used to carry nothing, so
/// dialogs and windows were two visual languages of title. The row every
/// Modal opens with: the title in Heading -12 % (the window-bar title's size)
/// and the small ✕ dismissal (AF-UX3a: dismissal-only, no side effect).
/// Returns true when the ✕ was clicked.
pub fn modal_title_row(ui: &mut egui::Ui, title: &str) -> bool {
    let mut dismissed = false;
    // Heading -12 % (the window title bar's language), the point size read
    // from the theme's Heading style so the app's zoom scale carries it
    let heading_pt = ui
        .style()
        .text_styles
        .get(&egui::TextStyle::Heading)
        .map_or(crate::design::r#type::HEADING_PT, |f| f.size);
    let title_pt = heading_pt * 0.88;
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(title).size(title_pt).strong());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let x = dismiss_control(ui, crate::design::col::BANNER_DISMISS_W);
            set_a11y_label(&x, egui::Role::Button, true, format!("Close {title}"));
            x.clone()
                .on_hover_text(crate::design::tip("Close", "dismiss, nothing happens"));
            if x.clicked() {
                dismissed = true;
            }
        });
    });
    ui.separator();
    dismissed
}

pub fn primary_button(
    label: impl std::fmt::Display,
    min_h: f32,
    dark: bool,
) -> egui::Button<'static> {
    let spec = primary_spec(dark);
    egui::Button::new(
        egui::RichText::new(label.to_string())
            .color(crate::design::color::widget::PRIMARY_LABEL)
            .strong(),
    )
    .fill(spec.fill)
    .stroke(spec.stroke)
    .min_size(egui::vec2(0.0, min_h))
}

pub fn stop_button(min_h: f32, dark: bool) -> egui::Button<'static> {
    let spec = stop_spec(dark);
    egui::Button::new("Stop")
        .fill(spec.fill)
        .stroke(spec.stroke)
        .min_size(egui::vec2(0.0, min_h))
}

/// ARC-124: one row verb button, skin-aware. `skin` paints the `slim`/`update`
/// face behind a frameless button of the SAME box the classic `small_button`
/// allocates (see `skin::ctl::row_verb`), so the Actions-column reserve and
/// `remove_fits_inline` stay bit-identical; the classic path is unchanged.
fn row_verb(
    ui: &mut egui::Ui,
    skin: bool,
    part: crate::skin::ctl::Part,
    label: &str,
    ink: egui::Color32,
    enabled: bool,
) -> egui::Response {
    if skin {
        crate::skin::ctl::row_verb(ui, part, label, ink, enabled)
    } else {
        let text = if label == "\u{22ef}" { "..." } else { label };
        ui.add_enabled(enabled, egui::Button::new(text).small())
    }
}

/// AF-UI2-P1 (P1-1): the primary-styled action's min height (the filter-empty
/// `Clear filter` button, the Settings `Save settings`). `space::L` (8 pt)
/// is the standard gap above a primary action in a centered empty state.
pub const DIALOG_ACTION_MIN_H: f32 = crate::design::control::PRIMARY_MIN_H;

/// AF-UI2-P1 (P1-1): the filter-empty copy quotes the active filter and
/// ellipsizes it at 40 chars (head-keep + ellipsis, the label is quoted in
/// curly quotes for a clean read). `No addons match “{filter}”.`
pub fn filter_empty_copy(filter: &str) -> String {
    const MAX: usize = 40;
    let chars: Vec<char> = filter.chars().collect();
    let shown: String = if chars.len() > MAX {
        chars[..MAX - 1].iter().collect::<String>() + "\u{2026}"
    } else {
        filter.to_string()
    };
    format!("No addons match \u{201c}{shown}\u{201d}.")
}

enum Act {
    OpenMenu(String),
    ConfirmUninstall(String, String),
}

/// AF-P3-c spec 5: the per-column sort key, computed ONCE per row (was: a
/// full `versionish()` version parse + lowercase String per side per
/// COMPARISON - O(n log n) parses).
///
/// AF-IMP4 I-1: the Version key carries the LETTER TAG as ordering data via
/// `addons_forever_core::util::version_sort_key` - the packed, allocation-light
/// form of the AF-FIX V-1 `version_parts` walk - so the column agrees with
/// `version_cmp`: `1.0.0c` ranks above `1.0.0`, `1.0.1` above `1.0.0c`, and
/// `v1.0.0` ties `1.0.0` (the leading tag is stripped exactly as
/// `version_cmp` strips it). The old key used `version_key`, which keeps
/// digits only, and fell back to a raw lowercase string - a lexicographic
/// tiebreak that INVERTS the version order for version-shaped strings
/// (`1.0.0c` below `v1.0.0`). The lowercased raw string stays as the FINAL
/// tiebreak, so equal cores keep a deterministic order.
pub fn addon_sort_key(a: &addons_forever_core::store::AddonState, col: usize) -> AddonSortKey {
    let versionish = |available: bool| -> (Vec<u64>, String) {
        let v = if available {
            a.pending_update
                .as_ref()
                .map(|p| p.version.clone())
                .or_else(|| {
                    a.cached_remote
                        .as_ref()
                        .and_then(|m| m.files.first().map(|f| f.version.clone()))
                })
        } else {
            a.installed_version.clone()
        }
        .unwrap_or_default();
        (
            addons_forever_core::util::version_sort_key(&v),
            v.to_lowercase(),
        )
    };
    match col {
        1 => AddonSortKey::Version(versionish(false)),
        2 => AddonSortKey::Version(versionish(true)),
        3 => AddonSortKey::Size(a.size_bytes),
        4 => AddonSortKey::Source(a.provider.as_str().to_string(), a.name.to_lowercase()),
        _ => AddonSortKey::Name(a.name.to_lowercase()),
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub enum AddonSortKey {
    // variants never mix (one column per sort), declaration order is irrelevant
    Name(String),
    /// `(packed version run with letter tags, lowercased raw string)` - the tag
    /// is ordering data (AF-IMP4 I-1), the raw string only breaks exact ties.
    Version((Vec<u64>, String)),
    Size(u64),
    Source(String, String),
}

pub fn sort_addons(rows: &mut [&addons_forever_core::store::AddonState], col: usize, asc: bool) {
    sort_addons_by_key(rows, asc, |a| addon_sort_key(a, col));
}

/// AF-P3-c spec 5/7: the cached-key sort core. `sort_by_cached_key` computes
/// the key exactly once per row and the stable sort preserves the input order
/// for equal keys - identical results to the old `sort_by` comparator. The
/// key function is injected so the frame-budget rig can COUNT the key
/// computations (the `perf.rs` request-count model, applied to sorting).
pub fn sort_addons_by_key<K, F>(
    rows: &mut [&addons_forever_core::store::AddonState],
    asc: bool,
    key: F,
) where
    K: Ord,
    F: Fn(&addons_forever_core::store::AddonState) -> K,
{
    if asc {
        rows.sort_by_cached_key(|a| key(a));
    } else {
        rows.sort_by_cached_key(|a| std::cmp::Reverse(key(a)));
    }
}

/// AF-UI2-P1 (P1-1): RAII store guard. The addon store MOVES out of
/// `app.addons` for the render (AF-P3-c spec 4: the per-frame clone is gone).
/// Every render path - the table tail AND the three early returns (skeleton,
/// store-empty, filter-empty) - must move it back. Before P1-1 the restore
/// line was a single `return`-skippable statement: a zero-match filter left the
/// store EMPTY (`No addons tracked yet` + `0 addons` from frame 2 on, until the
/// next Scan - the ARC-63 visual review's most serious finding). `Drop`
/// restores, so no path can strand the store.
struct StoreGuard<'a> {
    slot: &'a mut Vec<addons_forever_core::store::AddonState>,
    addons: Vec<addons_forever_core::store::AddonState>,
}

impl Drop for StoreGuard<'_> {
    fn drop(&mut self) {
        *self.slot = std::mem::take(&mut self.addons);
    }
}

pub fn addons_tab(app: &mut AppGui, ui: &mut egui::Ui) {
    // AF-P3-c spec 4: borrowed visible rows (the per-frame deep clone is
    // gone). The store MOVES out of `app` for the render (no clone; the egui
    // borrow model: `rows` borrows the vec, `app` stays mutable for the
    // deferred-action pattern), and moves back at the end.
    //
    // P1-1: the render body runs in `addons_tab_inner`, which takes the store
    // BY VALUE and returns it, so every path (including the early returns)
    // reaches the guard; the guard's `Drop` then restores `app.addons`
    // (belt-and-suspenders against a panic/`?` in the tail).
    let addons = std::mem::take(&mut app.addons);
    let rendered = addons_tab_inner(app, ui, addons);
    let _guard = StoreGuard {
        slot: &mut app.addons,
        addons: rendered,
    };
}

// The table owns this rectangle. Keep the viewport clip when a row
// scrolls past the header. Each control still allocates its own response.
fn centered_cell(ui: &mut egui::Ui, skin: bool, center_x: bool) -> Option<egui::Ui> {
    if !skin {
        return None;
    }
    let rect = ui.max_rect();
    let mut layout = egui::Layout::left_to_right(egui::Align::Center);
    if center_x {
        layout.main_align = egui::Align::Center;
    }
    let mut lane = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(layout));
    lane.set_clip_rect(rect.intersect(ui.clip_rect()));
    Some(lane)
}

fn row_line(ui: &mut egui::Ui, skinned: bool, paint: impl FnOnce(&mut egui::Ui)) {
    if let Some(mut lane) = centered_cell(ui, skinned, false) {
        paint(&mut lane);
    } else {
        ui.horizontal(paint);
    }
}

/// Keep a two-line result label centered against the row's icon lane. The
/// classic theme keeps its original vertical layout. For the skinned theme,
/// measure the actual content first: a top-down egui layout always aligns its
/// children to the top, regardless of `main_align`. The closure runs once in
/// an invisible sizing pass and once for painting, so keep it side-effect-free.
fn row_text_column(
    ui: &mut egui::Ui,
    cell: egui::Rect,
    skinned: bool,
    mut paint: impl FnMut(&mut egui::Ui),
) {
    if !skinned {
        let _ = ui.vertical(paint);
        return;
    }
    let x = ui.cursor().min.x;
    let width = ui.available_width();
    let measurement_bounds =
        egui::Rect::from_min_size(egui::pos2(x, cell.min.y), egui::vec2(width, cell.height()));
    let mut measurement = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("af-row-text-measure")
            .max_rect(measurement_bounds)
            .layout(egui::Layout::top_down(egui::Align::LEFT))
            .sizing_pass()
            .invisible(),
    );
    paint(&mut measurement);
    let stack_height = measurement.min_size().y;
    let bounds = egui::Rect::from_min_size(
        egui::pos2(x, cell.center().y - stack_height * 0.5),
        egui::vec2(width, stack_height),
    );
    let _ = ui.scope_builder(
        egui::UiBuilder::new()
            .id_salt("af-row-text-paint")
            .max_rect(bounds)
            .layout(egui::Layout::top_down(egui::Align::LEFT)),
        paint,
    );
}

fn addons_tab_inner(
    app: &mut AppGui,
    ui: &mut egui::Ui,
    addons: Vec<addons_forever_core::store::AddonState>,
) -> Vec<addons_forever_core::store::AddonState> {
    let mut rows = crate::app::filter_addons(&addons, &app.filter, app.sort_col, app.sort_dir);
    let addon_rows = &addons;
    // AF-P3-c spec 5: O(1) update lookup for the row loop (was: per-row
    // linear scan over the ordered Vec).
    let updates = app.updates_set.clone();
    // AF-UI2-C3 (AFUI-10 / UX P1-1): the Failed-only filter chip set by
    // the apply banner's `Show n failed`. It composes with the text filter
    // above and with the selection-prune rule below (the VISIBLE set
    // shrinks; the selection follows - the rule itself is unchanged).
    let failed_filter_on = app.failed_filter;
    if failed_filter_on {
        let now = app.now_f();
        rows.retain(|r| {
            matches!(
                app.rows.badge(&r.key, now),
                Some(crate::rowstate::RowStatus::Failed {
                    acknowledged: false,
                    ..
                })
            )
        });
        let _ = ui.horizontal(|ui| {
            ui.strong(format!("Showing: {} failed", rows.len()));
            let x = dismiss_control(ui, crate::design::col::BANNER_DISMISS_W);
            set_a11y_label(
                &x,
                egui::Role::Button,
                true,
                "Clear the failed-only filter".into(),
            );
            x.clone().on_hover_text(crate::design::tip(
                "Clear the failed-only filter",
                "the whole list returns",
            ));
            if x.clicked() {
                app.failed_filter = false;
            }
        });
    }

    // AF-UX3a spec 4: apply the selection-on-filter rule to the rows this
    // render shows (see [`AppGui::prune_selection`] for the exact semantics).
    let visible: std::collections::HashSet<String> = rows.iter().map(|r| r.key.clone()).collect();
    app.prune_selection(&visible);

    // AF-PR3C (item 4): the toolbar is the FIRST row of the tab content,
    // directly under the tab strip (the owner's round-3 placement: on the
    // other tabs it leaves no blank band in the header; the phase/Stop and
    // the flavor cluster stay global). It paints before the empty states
    // and the skeletons: Scan is the first verb a fresh install needs.
    app.toolbar_row(ui);
    ui.add_space(crate::design::space::S);

    // AF-UI2-C3 (AFUI-18 / F-06): the FIRST local walk paints skeleton
    // rows (header + 5 placeholder rows, stripe ink) - the pixel art is a
    // TERMINAL empty state, never mid-scan
    if show_skeletons(addon_rows.len(), app.scanning) {
        const AUTO_W: f32 = crate::design::col::AUTO;
        let stripe = ui.visuals().faint_bg_color;
        let density = app.density();
        // AF-PR3A (review point 1): the skeleton mirrors the real row height
        // (the measured stack) AND the first-row header gap, so the table
        // does not jump at scan->list (the nit: the gap is on row 0 only)
        let row_h = addon_row_height_measured(ui.ctx(), density, app.cfg.ui.scale).max(
            if app.skin_on && density == crate::design::Density::Comfortable {
                crate::skin::geom::ROW_ICON + 8.0
            } else {
                0.0
            },
        );
        let first_gap = header_first_row_gap(app.cfg.ui.scale);
        let skel_heights =
            (0..SKELETON_ROWS).map(move |i| if i == 0 { row_h + first_gap } else { row_h });
        // the skeleton mirrors the table's proportional base widths
        let avail = (ui.available_width()
            - AUTO_W
            - 6.0 * ui.spacing().item_spacing.x
            - crate::rail::reserve(app.skin_on))
        .max(0.0);
        let base_sum: f32 = crate::design::col::BASE.iter().sum();
        let w: Vec<f32> = crate::design::col::BASE
            .iter()
            .map(|b| avail * b / base_sum)
            .collect();
        let finish_rail = crate::rail::begin(ui, app.skin_on);
        let out = TableBuilder::new(ui)
            .scroll_bar_visibility(crate::rail::visibility(app.skin_on))
            .id_salt("addons-skeleton")
            .column(Column::exact(AUTO_W))
            .column(Column::exact(w[0]))
            .column(Column::exact(w[1]))
            .column(Column::exact(w[2]))
            .column(Column::exact(w[3]))
            .column(Column::exact(w[4]))
            .column(Column::exact(w[5]))
            .header(table_header_height(app.cfg.ui.scale), |mut h| {
                for label in [
                    "",
                    "Addon",
                    "Installed",
                    "Available",
                    "Size",
                    "Source",
                    "Actions",
                ] {
                    h.col(|ui| {
                        ui.weak(label);
                    });
                }
            })
            .body(|body| {
                body.heterogeneous_rows(skel_heights, |mut row| {
                    // capture the index BEFORE the col closures (the Row is
                    // mutably borrowed by every col call)
                    let idx = row.index() as f32;
                    row.col(|_ui| {});
                    row.col(|ui| {
                        // the name bar: 40-70 % of the column, stripe ink
                        let frac = (0.4 + 0.075 * idx).min(0.7);
                        let _ = ui.add_sized(
                            [(w[0] * frac).max(MIN_VIS), 10.0],
                            egui::Label::new(egui::RichText::new("").color(stripe)),
                        );
                    });
                    for _ in 0..4 {
                        row.col(|ui| {
                            let _ = ui.add_sized(
                                [(64.0f32).min(MIN_VIS), 10.0],
                                egui::Label::new(egui::RichText::new("").color(stripe)),
                            );
                        });
                    }
                });
            });
        finish_rail(ui, &out);
        return addons;
    }

    if rows.is_empty() {
        ui.vertical_centered(|ui| {
            ui.add_space(crate::design::space::EMPTY_TOP);
            if addon_rows.is_empty() {
                if app.skin_on {
                    let slot = ui.allocate_exact_size(egui::vec2(68.0, 68.0), egui::Sense::hover()).0;
                    crate::skin::ctl::slot_frame(ui, slot, "chest");
                    ui.add_space(crate::design::space::M);
                    ui.label(egui::RichText::new("No addons tracked yet")
                        .font(crate::skin::font::group_heading()).color(crate::skin::ink::GOLD));
                    ui.label("Choose your AddOns folder in Settings, save it, then scan.");
                    ui.add_space(crate::design::space::L);
                    let go = crate::skin::ctl::button(
                        ui, crate::skin::ctl::Part::Crimson, "Open Settings",
                        &crate::skin::font::action(), crate::skin::ink::IVORY, 32.0, 14.0, true, None,
                    );
                    set_a11y_label(&go, egui::Role::Button, true, "Open Settings".into());
                    if go.clicked() {
                        app.tab = Tab::Settings;
                    }
                    return;
                }
                ui.add(art(ui.ctx(), ART_EMPTY_ADDONS, "bytes://empty-addons.png", 96.0, 96.0));
                ui.add_space(crate::design::space::M);
                ui.heading("No addons tracked yet");
                ui.label(
                    "Point addons-forever at your WoW AddOns folder (Settings, then press Save settings), then press Scan. \
                     Manually installed addons are fingerprint-matched to CurseForge, Tukui, GitHub, MMOUI and WowUp Hub.",
                );
                ui.add_space(crate::design::space::L);
                if ui.button("Open Settings").clicked() {
                    app.tab = Tab::Settings;
                }
            } else {
                // P1-1 (ARC-63): the filter-empty state names the active
                // filter and offers the one-click exit - the label alone
                // left the user typing into the top-bar field to find it.
                ui.label(filter_empty_copy(&app.filter));
                ui.add_space(crate::design::space::L);
                let clear = ui.add(primary_button(
                    "Clear filter",
                    DIALOG_ACTION_MIN_H,
                    ui.visuals().dark_mode,
                ));
                set_a11y_label(
                    &clear,
                    egui::Role::Button,
                    true,
                    "Clear the filter".into(),
                );
                clear.clone().on_hover_text(crate::design::tip(
                    "Clear the filter",
                    "the whole list returns",
                ));
                if clear.clicked() {
                    app.filter.clear();
                }
            }
        });
        return addons;
    }

    let mut cmds: Vec<Cmd> = Vec::new();
    let mut acts: Vec<Act> = Vec::new();
    let mut sort_req: Option<usize> = None;
    // AF-UX3b spec 5: row badge / Trace button requests (applied after the
    // table renders, same deferred-action pattern as the rest of the tab)
    let mut trace_req: Option<(String, String)> = None;
    let now = app.now_f();
    let (sort_col, sort_dir) = (app.sort_col, app.sort_dir);
    let busy = app.busy.clone();

    // Column separators: egui_extras paints an idle guide (noninteractive
    // stroke) and a full-height hover line (hovered stroke). Both are hidden;
    // the header cells draw their own short resize affordance (resize_strip).
    ui.visuals_mut().widgets.noninteractive.bg_stroke = egui::Stroke::NONE;
    ui.visuals_mut().widgets.hovered.bg_stroke = egui::Stroke::NONE;
    // Proportional layout with content floors: every column shows its text
    // unwrapped and un-truncated when the window allows, columns grow and
    // shrink with the window, and the table spans the full panel width.
    // The Auto column is a fixed-width control column.
    use crate::design::col::*;
    const AUTO_W: f32 = AUTO;
    // AF-UI2-C3 (AFUI-17): the density drives the row height, the sub-line
    // (compact: hover-only) and the Actions floor (the `.`-menu funds the
    // AFUI-10 chip slot - lead call D1)
    let density = app.density();
    let compact = density == crate::design::Density::Compact;
    const ACTIONS_C: f32 = ACTIONS_COMPACT;
    // AF-UX3b spec 5: width reserved in the Addon column for the row
    // status badge; AF-UI2-C3 (AFUI-10 / A-8, lead call D1): the glyph
    // slot (18) became the icon+word CHIP slot (62) - same reservation
    // pattern, the lane's measured chip budget, resize-matrix pinned
    const BADGE_W: f32 = BADGE_CHIP;
    // floors (col 1..6): below these, labels start truncating
    let mut addons_min = MIN;
    if compact {
        addons_min[5] = ACTIONS_C;
    }
    if app.addons_cols.is_empty() {
        app.addons_cols = BASE.to_vec();
    }
    // content floor per column: widest visible label (cells use .small(),
    // headers the body font; + cell padding)
    let pad = CELL_PAD;
    let mut content: [f32; 6] = CONTENT_START;
    if compact {
        // AF-UI2-C3 (AFUI-17): the Compact Actions content floor is the
        // `.`-menu set (F-04: 220), not the 6-button 305
        content[5] = ACTIONS_C;
    } else if app.skin_on {
        // Match the exact padding used in the row, including the painted dots.
        let pad_delta = 2.0 * (crate::design::space::BTN_PAD_X - ui.spacing().button_padding.x);
        let verbs = ["Update", NOTES_BUTTON_LABEL, "Options", "\u{22ef}"]
            .iter()
            .map(|s| crate::skin::ctl::verb_w(ui, s) + pad_delta)
            .sum::<f32>();
        let width = verbs + 3.0 * crate::design::space::CELL_X + pad;
        addons_min[5] = width;
        content[5] = width;
        addons_min[4] = addons_min[4].max(est_text_w(ui, "CurseForge", true, false) + pad);
    }
    for (i, (slot, label)) in content
        .iter_mut()
        .zip([
            "Addon",
            "Installed",
            "Available",
            "Size",
            "Source",
            "Actions",
        ])
        .enumerate()
    {
        // AF-PR3B verdict (ARC-107): sortable columns floor at header +
        // caret gutter (the caret paints in that gutter); Actions has no
        // sort caret, so it keeps the plain label floor.
        let gutter = if i < 5 { HEADER_CARET_GUTTER } else { 0.0 };
        *slot = (*slot).max(est_text_w(ui, label, false, false) + pad + gutter);
    }
    for a in &rows {
        // + BADGE_W: AF-UX3b spec 5 reserves the row badge slot (AF-PR3B
        // item 1: the slot rides AFTER the name, right-aligned) so the
        // name + chip pair fits the column and the name's left x is fixed
        content[0] = content[0].max(est_text_w(ui, &a.name, false, true) + pad + BADGE_W);
        content[1] = content[1].max(
            est_text_w(
                ui,
                // AF-UI2-C3 (F-09/F-10): the floor measures the DISPLAY form
                &delimiter_ellipsis(
                    display_version(
                        a.installed_version
                            .as_deref()
                            .unwrap_or(UNKNOWN_VERSION_LABEL),
                    ),
                    VERSION_MAX_CHARS,
                ),
                true,
                false,
            ) + pad,
        );
        let avail_v = a
            .pending_update
            .as_ref()
            .map(|p| p.version.clone())
            .or_else(|| {
                a.cached_remote
                    .as_ref()
                    .and_then(|m| m.files.first())
                    .map(|f| f.version.clone())
            })
            .unwrap_or_default();
        content[2] = content[2].max(
            est_text_w(
                ui,
                &delimiter_ellipsis(display_version(&avail_v), VERSION_MAX_CHARS),
                true,
                true,
            ) + pad,
        );
        content[3] = content[3].max(est_text_w(ui, &fmt_size(a.size_bytes), true, false) + pad);
        content[4] = content[4]
            .max(est_text_w(ui, &source_label(a.provider, &a.external_id), true, false) + pad);
    }

    // AF-UI2-C1 (R-1): the ellipsized version label is a content floor in
    // its own right (the head + ellipsis + tail must render un-truncated
    // wherever the window affords it), and no hard minimum drops below the
    // truncation ellipsis (the ellipsis rule is honored at EVERY width:
    // below the floor labels truncate - the ellipsis itself never clips).
    content[1] = content[1].max(ellipsized_version_w(app.cfg.ui.scale));
    content[2] = content[2].max(ellipsized_version_w(app.cfg.ui.scale));
    // ARC-124: with the framed category-icon lane live (the skin's
    // Comfortable rows), the Addon column's content floor grows by the lane
    // so the name keeps its full truncation budget beside the slot. Classic
    // and Compact layouts are untouched (the lane is 0 there).
    if app.skin_on && !compact {
        content[0] += row_height_at(crate::skin::geom::ROW_ICON_LANE, app.cfg.ui.scale);
    }
    let mins = addons_min.map(|m| m.max(ellipsis_budget_w(app.cfg.ui.scale)));
    let spacing = ui.spacing().item_spacing.x;
    let table_avail = ui.available_width() - AUTO_W - spacing - crate::rail::reserve(app.skin_on);
    let (mut w, wscale) = fit_widths(
        &app.addons_cols,
        &content,
        &mins,
        table_avail,
        spacing,
        !app.addons_fitted,
    );
    // AF-PR3B (item 9): after the first measured layout the base widths
    // ARE display px (the content floors baked in): user resizes own the
    // layout from here, window resizes scale proportionally, nothing
    // re-snaps to a content floor under the pointer.
    if !app.addons_fitted {
        // Only redistribute the old six-button surplus on first fit.
        // Later resizes and manual column drags keep their own proportions.
        if app.skin_on && !compact {
            let spare = (w[5] - content[5]).max(0.0);
            w[5] -= spare;
            w[0] += spare * 0.6;
            w[2] += spare * 0.4;
        }
        app.addons_cols = w.clone();
        app.addons_fitted = true;
    }
    let mut drag = [0.0f32; 6];

    // AF-UX3a spec 4: bulk toolbar. The row reserves TOOLBAR_H * rows above
    // the table at ALL times (stable table position, no layout jump); the
    // bulk actions on the selection appear only at 1+ selected addons and
    // are absent at zero selection. Auto-update is NOT a bulk action (it is
    // global, spec 3).
    // AF-UX3b spec 7: the controls WRAP at narrow widths (the reserve grows
    // by whole rows), so Remove / Clear selection are never painted past the
    // panel edge in a narrow window.
    let sel_keys: Vec<String> = app.selection.iter().cloned().collect();
    let panel_w = ui.available_width();
    let reserve = toolbar_reserve_h_at(panel_w, app.cfg.ui.scale);
    ui.allocate_ui(egui::vec2(panel_w, reserve), |ui| {
        // AF-UI2-C3 (AFUI-16 / F-05): the L3 band tint - the reserved
        // strip is the SELECTION layer, painted at zero selection too
        let band = ui.max_rect();
        // AF-UI2-P1 (P2-6): the zero-selection band is the TINT plus the
        // inert caption - the 1 pt stroke framed an empty strip and read as
        // a content region with nothing in it (INT-12); the stroke returns
        // with the verbs (the band is then the selection layer it names)
        let band_stroke = l3_band_stroke(
            sel_keys.len(),
            ui.visuals().widgets.noninteractive.bg_stroke,
        );
        ui.painter().rect(
            band,
            0.0,
            l3_band_tint(ui.visuals().dark_mode),
            band_stroke,
            egui::StrokeKind::Inside,
        );
        // AF-PR3C (item 6): the owner retired the zero-selection helper
        // caption. The band's L3 tint/stroke contract above is unchanged -
        // at zero selection it is the calm empty layer, no explainer text;
        // the verbs appear with the selection (the layer names itself then).
        if !toolbar_visible(sel_keys.len()) {
            return;
        }
        let (check_lbl, _update, remove_lbl) = toolbar_verb_labels(sel_keys.len(), 0);
        let _ = _update; // the update verb is re-counted below (the count
                         // is what the label carries)
        ui.horizontal_wrapped(|ui| {
            // AF-PR3A (review point 6): the selection bar counts ADDONS,
            // not rows (end-user wording; plural grammar via the token fn)
            ui.strong(selection_label(sel_keys.len()));
            if ui
                .button(check_lbl)
                .on_hover_text("Check for updates of the selected addons only")
                .clicked()
            {
                app.checking = true;
                app.check_scope = Some(sel_keys.clone());
                cmds.push(Cmd::CheckKeys(sel_keys.clone()));
            }
            let upd = selection_update_keys(&sel_keys, &updates);
            let update_lbl = toolbar_verb_labels(sel_keys.len(), upd.len()).1;
            if ui
                .add_enabled(!upd.is_empty(), egui::Button::new(update_lbl))
                .on_hover_text(if upd.is_empty() {
                    "No selected addon has an available update"
                } else {
                    "Install the available updates of the selected addons"
                })
                .clicked()
            {
                // AF-UI2-C1 (AFUI-1a): arm the apply phase from the click.
                app.applying.start(upd.len());
                for k in upd {
                    cmds.push(Cmd::ApplyKey(k));
                }
            }
            let bulk_remove = ui
                .button(remove_lbl)
                .on_hover_text("Remove the selected addons (asks first)");
            if bulk_remove.clicked() {
                crate::app::open_remove_dialog(
                    &mut app.remove_dialog,
                    crate::app::RemoveDialog::bulk(&app.selection, &rows),
                );
                // AF-P3-b spec 2: Cancel gets focus (Enter = cancel)
                app.dialog_focus_request = true;
                // AF-UI2-C2 (AFUI-4): focus returns to the toolbar on close
                app.modal_return_focus = Some(bulk_remove.id);
            }
            // AF-UI2-C3 (UX P2-3): the verb shortens to "Clear" - the
            // hover text carries what it clears (AFUI-22)
            let clear_sel = ui.button("Clear");
            clear_sel
                .clone()
                .on_hover_text(crate::app::clear_selection_tip());
            if clear_sel.clicked() {
                app.selection.clear();
            }
        });
    });
    ui.add_space(crate::design::space::XS);

    // AF-UI2-C2 (AFUI-5): the row cursor layer (one target, arrow-
    // navigated). The cursor is a row KEY (stable across sort/filter); the
    // checkbox is the row's focus stop, so the arrows ride ONE tab stop.
    // Active only while the cursor has a row and no text field owns the keys.
    let row_keys: Vec<String> = rows.iter().map(|r| r.key.clone()).collect();
    let cursor = app
        .focused_row
        .as_deref()
        .and_then(|k| row_keys.iter().position(|x| x == k));
    let cursor_id = cursor.map(|i| crate::app::row_checkbox_id(row_keys[i].as_str()));
    let focused_id = ui.ctx().memory(|m| m.focused());
    let layer_active = cursor.is_some() && (focused_id.is_none() || focused_id == cursor_id);
    if layer_active {
        use crate::app::RowNavKey;
        let dir = ui.ctx().input_mut(|i| {
            let none = egui::Modifiers::NONE;
            if i.consume_key(none, egui::Key::ArrowDown) {
                Some(RowNavKey::Down)
            } else if i.consume_key(none, egui::Key::ArrowUp) {
                Some(RowNavKey::Up)
            } else if i.consume_key(none, egui::Key::Home) {
                Some(RowNavKey::Home)
            } else if i.consume_key(none, egui::Key::End) {
                Some(RowNavKey::End)
            } else if i.consume_key(none, egui::Key::PageDown) {
                Some(RowNavKey::PageDown)
            } else if i.consume_key(none, egui::Key::PageUp) {
                Some(RowNavKey::PageUp)
            } else {
                None
            }
        });
        if let Some(dir) = dir {
            let page = ((ui.available_height() / addon_row_height(app.cfg.ui.scale)).floor()
                as usize)
                .max(1);
            if let Some(i) = row_nav_focus(dir, cursor, row_keys.len(), page) {
                let k = row_keys[i].clone();
                app.focused_row = Some(k.clone());
                app.row_focus_request = Some(crate::app::row_checkbox_id(k.as_str()));
                ui.ctx().request_repaint();
            }
        }
        // Enter opens the focused row's Options (Space = native checkbox)
        if ui
            .ctx()
            .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
        {
            if let Some(k) = app.focused_row.clone() {
                app.modal_return_focus = Some(crate::app::row_checkbox_id(k.as_str()));
                app.addon_menu = Some(k);
            }
        }
    }

    // the row ring paints via a cloned painter (the table borrows `ui`)
    let ring_stroke = egui::Stroke::new(2.0, ui.visuals().widgets.inactive.bg_stroke.color);
    let ring_painter = ui.painter().clone();
    // AF-PR3A (review points 1 & 5): the per-row heights - the MEASURED
    // two-line stack, with the standard header gap on the first row -
    // computed BEFORE the table builder borrows `ui`.
    let row_h = addon_row_height_measured(ui.ctx(), density, app.cfg.ui.scale).max(
        if app.skin_on && density == crate::design::Density::Comfortable {
            crate::skin::geom::ROW_ICON + 8.0
        } else {
            0.0
        },
    );
    let first_row_gap = header_first_row_gap(app.cfg.ui.scale);
    let heights = (0..rows.len()).map(move |i| if i == 0 { row_h + first_row_gap } else { row_h });
    // ARC-124 phase 2/4: the bronze table-head band under the header row.
    // Painted BEFORE the builder borrows `ui` on the same insertion-ordered
    // layer, so it sits behind the header cells' live labels, sort carets and
    // the selection band - pure decoration, no layout change.
    if app.skin_on {
        let avail = ui.available_rect_before_wrap();
        let header_h = table_header_height(app.cfg.ui.scale);
        // the solid table ground (the mockup's `#1E2123` even-row field; the
        // skin's scoped `faint_bg_color` supplies the `#121517` odd rows)
        crate::skin::ctl::paint_table_ground(ui, avail);
        let band = egui::Rect::from_min_size(avail.min, egui::vec2(avail.width(), header_h + 1.0));
        // the column boundaries the divider ticks ride (the checkbox column
        // then the six data columns)
        let mut boundaries = vec![avail.min.x + AUTO_W];
        let mut x = avail.min.x + AUTO_W;
        for cw in w.iter() {
            x += *cw + spacing;
            boundaries.push(x);
        }
        crate::skin::ctl::table_head_band(ui, band, &boundaries, app.cfg.ui.scale);
    }
    // the skin's scoped stripe + selected-row wash (the mockup's bronze
    // selection); applied to THIS table's `ui` only, so the global contrast
    // tokens `apply_theme` sets (and its tests) are untouched
    let saved_faint = if app.skin_on {
        let v = ui.visuals_mut();
        let saved = (v.faint_bg_color, v.selection.bg_fill);
        v.faint_bg_color = crate::skin::ink::ROW_ODD;
        v.selection.bg_fill = crate::skin::ink::SEL_LEFT;
        Some(saved)
    } else {
        None
    };
    let finish_rail = crate::rail::begin(ui, app.skin_on);
    let out = TableBuilder::new(ui)
        .striped(true)
        .id_salt("addons-table")
        .scroll_bar_visibility(crate::rail::visibility(app.skin_on))
        .column(Column::exact(AUTO_W))
        .column(Column::exact(w[0]))
        .column(Column::exact(w[1]))
        .column(Column::exact(w[2]))
        .column(Column::exact(w[3]))
        .column(Column::exact(w[4]))
        .column(Column::exact(w[5]))
        .header(table_header_height(app.cfg.ui.scale), |mut h| {
            h.col(|ui| {
                // AF-UX3a spec 2: header checkbox = select-all over the
                // VISIBLE rows, with a mixed state when selection is partial.
                let mut lane = centered_cell(ui, app.skin_on, true);
                let ui = lane.as_mut().unwrap_or(ui);
                let vis: Vec<&str> = rows.iter().map(|r| r.key.as_str()).collect();
                let vis_sel = app
                    .selection
                    .iter()
                    .filter(|k| visible.contains(*k))
                    .count();
                let tri = header_check_state(rows.len(), vis_sel);
                // tri-state: checked = all visible selected, indeterminate
                // (dash) = partial. A click on the dash selects all.
                let mut checked = tri == Some(true);
                // AF-PR3B (item 1): icon-only header checkbox - the tight
                // checkbox column (22 pt) fits the box, not the word; the
                // tri-state word rides the a11y name and the hover.
                // The toolbar's 30 pt interaction height must not make a
                // checkbox taller than the 22 pt header band. Scope only this
                // widget's style and restore the row/toolbar value afterward.
                let saved_interact_height = ui.spacing().interact_size.y;
                ui.spacing_mut().interact_size.y = table_header_height(app.cfg.ui.scale);
                let resp =
                    ui.add(egui::Checkbox::new(&mut checked, "").indeterminate(tri.is_none()));
                ui.spacing_mut().interact_size.y = saved_interact_height;
                // AF-UI2-C2 (AFUI-13, lead call D2): "Sel" -> "All".
                // AF-UI2-C3 (AFUI-21 / A-4): ONE named info, the TRI-state
                // baked into the name (egui 0.37 emits no mixed-state node;
                // the plain set_a11y_label announced nothing about "some").
                let a11y_name = header_a11y_name(tri);
                resp.widget_info(move || {
                    egui::WidgetInfo::selected(
                        egui::Role::CheckBox,
                        true,
                        checked,
                        a11y_name.clone(),
                    )
                });
                if resp
                    .on_hover_text(format!(
                        "Select / deselect all visible addons ({SELECT_ALL_LABEL})"
                    ))
                    .changed()
                {
                    apply_select_all(&mut app.selection, &vis, checked);
                }
                if let Some(dx) = resize_strip(ui) {
                    drag[0] = dx;
                }
            });
            h.col(|ui| {
                if header_cell(ui, sort_col, sort_dir, 0, "Addon", false).clicked() {
                    sort_req = Some(0);
                }
                if let Some(dx) = resize_strip(ui) {
                    drag[1] = dx;
                }
            });
            h.col(|ui| {
                if header_cell(ui, sort_col, sort_dir, 1, "Installed", false).clicked() {
                    sort_req = Some(1);
                }
                if let Some(dx) = resize_strip(ui) {
                    drag[2] = dx;
                }
            });
            h.col(|ui| {
                if header_cell(ui, sort_col, sort_dir, 2, "Available", false).clicked() {
                    sort_req = Some(2);
                }
                if let Some(dx) = resize_strip(ui) {
                    drag[3] = dx;
                }
            });
            h.col(|ui| {
                if header_cell(ui, sort_col, sort_dir, 3, "Size", false).clicked() {
                    sort_req = Some(3);
                }
                if let Some(dx) = resize_strip(ui) {
                    drag[4] = dx;
                }
            });
            h.col(|ui| {
                if header_cell(ui, sort_col, sort_dir, 4, "Source", false).clicked() {
                    sort_req = Some(4);
                }
                if let Some(dx) = resize_strip(ui) {
                    drag[5] = dx;
                }
            });
            h.col(|ui| {
                // AF-PR3B (item 4): vertically centered like the painted
                // header labels
                ui.scope_builder(
                    egui::UiBuilder {
                        layout: Some({
                            let mut l = egui::Layout::top_down(egui::Align::LEFT);
                            l.main_align = egui::Align::Center;
                            l
                        }),
                        ..Default::default()
                    },
                    |ui| {
                        ui.weak("Actions");
                    },
                );
            });
        })
        .body(|body| {
            // AF-UI2-C3 (AFUI-17): the density picks the row height.
            // AF-PR3A (review points 1 & 5): the row height carries the
            // MEASURED two-line stack (the sub-line no longer clips on the
            // taller Windows font), and the FIRST row carries the standard
            // top gap below the header bar (the "text too close to the
            // headers" finding).
            body.heterogeneous_rows(heights, |mut row| {
                // AF-P3-c spec 4: the row is BORROWED (the per-visible-row,
                // per-frame `AddonState` deep clone is gone; commands already
                // take owned keys, built from the borrow below).
                let a = rows[row.index()];
                let has_update = updates.contains(&a.key);
                // AFUI-5: is the row cursor here?
                let focused = cursor.map(|i| &row_keys[i]) == Some(&a.key);
                // AF-UI2-C2 (AFUI-11): tint the SELECTED row - the native
                // table selection highlight (theme-derived wash, cells paint
                // over it). `selected_row_tint` is the paint contract.
                let selected = app.selection.contains(&a.key);
                row.set_selected(selected);
                // AF-P3-b spec 3: the row's accessible name, computed from the
                // same data the cells render (one source of truth, pure fn).
                let badge = app.rows.badge(&a.key, now).cloned();
                let a11y_status = row_status_word(
                    is_unmanaged_local(a.provider, &a.external_id),
                    has_update,
                    a.ignored,
                    matches!(badge, Some(crate::rowstate::RowStatus::Failed { .. })),
                    matches!(badge, Some(crate::rowstate::RowStatus::Running { .. })),
                );
                // AF-UI2-C3 (A-5): the Available version rides the name
                let avail_for_a11y = a
                    .pending_update
                    .as_ref()
                    .map(|p| p.version.clone())
                    .or_else(|| {
                        a.cached_remote
                            .as_ref()
                            .and_then(|m| m.files.first())
                            .map(|f| f.version.clone())
                    });
                let a11y_text = row_a11y_text(
                    a,
                    if has_update {
                        avail_for_a11y.as_deref()
                    } else {
                        None
                    },
                    a11y_status,
                );

                row.col(|ui| {
                    // AF-UX3a spec 2: the row checkbox is a plain multi-select
                    // checkbox (it used to be the per-addon Auto toggle).
                    let mut lane = centered_cell(ui, app.skin_on, true);
                    let ui = lane.as_mut().unwrap_or(ui);
                    let mut on = app.selection.contains(&a.key);
                    // AFUI-5: the row's ONE focus stop, under a stable id
                    let chk = ui
                        .push_id(crate::app::row_checkbox_id(a.key.as_str()), |ui| {
                            ui.checkbox(&mut on, "")
                        })
                        .inner
                        .on_hover_text("Select this addon for bulk actions");
                    if focused
                        && app
                            .row_focus_request
                            .as_ref()
                            .is_some_and(|id| *id == chk.id)
                    {
                        // scroll-follow: the cursor target comes into view
                        chk.scroll_to_me(Some(egui::Align::Center));
                    }
                    if chk.clicked() {
                        // a click on the row's stop arms the cursor there
                        app.focused_row = Some(a.key.clone());
                    }
                    // spec 3: the row's first focus stop reads the WHOLE row
                    // AF-UI2-C3 (A-4): the name states the selection
                    let chk_on = on;
                    let row_name = row_a11y_name(&a11y_text, chk_on);
                    chk.widget_info(move || {
                        egui::WidgetInfo::selected(
                            egui::Role::CheckBox,
                            true,
                            chk_on,
                            row_name.clone(),
                        )
                    });
                    if chk.changed() {
                        toggle_selection(&mut app.selection, &a.key);
                    }
                });

                row.col(|ui| {
                    // AF-UX3b spec 5: persistent per-row status badge.
                    // AF-PR3B (review round 2, item 1): the badge rides
                    // AFTER the name, right-aligned in the Addon cell -
                    // the leading chip slot pushed every name ~66 px from
                    // the checkmark (the "tab in front of every addon"
                    // report). The name is fixed at the cell's left edge;
                    // a chip that appears only costs name TRUNCATION at the
                    // right (the left x, and so the whole grid, is stable
                    // - the no-jump property the slot was built for).
                    // Running/Done chips, Failed icon: same three states,
                    // same a11y names, zero new state.
                    use crate::rowstate::{chip_text, RowStatus};
                    // AF-UI2-C3 (AFUI-10 / A-8, lead call D1): icon + WORD
                    // chips in the reserved 62 px slot - all three states
                    // read as text, rendered from the SAME badge state the
                    // glyphs used (zero new state)
                    let chip_w = if matches!(badge, Some(RowStatus::Running { .. })) {
                        // Allow the longer phase names to use spare space.
                        (ui.available_width() * 0.32).clamp(crate::design::col::BADGE_CHIP, 122.0)
                    } else {
                        crate::design::col::BADGE_CHIP
                    };
                    // ARC-124 / AF124 (Audit C1): the framed art lane (01:
                    // 42 pt between the checkbox and the name), the skin's
                    // Comfortable rows only, so the classic layout (and its
                    // pixel probes) stay byte-identical. CONTENT IS THE
                    // ADDON'S OWN: the resolved project image (approved
                    // provider thumbnail or the addon's declared local art,
                    // by identity, shared with Discover) - neutral initials
                    // only while unresolved. The literal "backpack" row slot
                    // is retired; no static project-to-image mapping exists.
                    let skin_lane = if app.skin_on && !compact {
                        row_height_at(crate::skin::geom::ROW_ICON_LANE, app.cfg.ui.scale)
                    } else {
                        0.0
                    };
                    // Take this from the table cell, not a nested horizontal
                    // row whose initial height is just the button height.
                    let cell = ui.max_rect();
                    let failure_reason = match &badge {
                        Some(crate::rowstate::RowStatus::Failed {
                            text,
                            acknowledged: false,
                            ..
                        }) => Some(text.clone()),
                        _ => None,
                    };
                    let sub = match &failure_reason {
                        Some(reason) => crate::rowstate::failure_sub_line(reason),
                        None => sub_line(&a.folders, &a.name, a.manual),
                    };
                    let head = ui
                        .text_style_height(&egui::TextStyle::Body)
                        .max(ui.spacing().interact_size.y);
                    let mut name_lane = app.skin_on.then(|| {
                        let extra = if compact || sub.is_empty() {
                            0.0
                        } else {
                            let (_, gap, line) = row_stack_h(ui.ctx(), density);
                            gap + line
                        };
                        let bounds = egui::Rect::from_center_size(
                            cell.center(),
                            egui::vec2(cell.width(), (head + extra).min(cell.height())),
                        );
                        let mut lane = ui.new_child(egui::UiBuilder::new().max_rect(bounds));
                        lane.set_clip_rect(cell.intersect(ui.clip_rect()));
                        lane
                    });
                    let ui = name_lane.as_mut().unwrap_or(ui);
                    ui.horizontal(|ui| {
                        if skin_lane > 0.0 {
                            let isz = row_height_at(crate::skin::geom::ROW_ICON, app.cfg.ui.scale);
                            let slot = egui::Rect::from_center_size(
                                egui::pos2(cell.min.x + skin_lane * 0.5, cell.center().y),
                                egui::vec2(isz, isz),
                            );
                            let tex = app.project_icon_slot(
                                a.provider.as_str(),
                                &a.external_id,
                                crate::project_icons::installed_art(a),
                                &a.folders,
                                &mut cmds,
                            );
                            crate::skin::ctl::project_art_slot(
                                ui,
                                slot,
                                tex.as_ref(),
                                &a.name,
                                3.0,
                            );
                            if tex.is_none() {
                                let hint = app.icon_hint(
                                    a.provider.as_str(),
                                    &a.external_id,
                                    crate::project_icons::installed_art(a),
                                );
                                ui.interact(
                                    slot,
                                    ui.scope_id().with(("af3-icon", &a.key)),
                                    egui::Sense::hover(),
                                )
                                .on_hover_text(hint);
                            }
                            ui.add_space(skin_lane);
                        }
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = crate::design::space::S;
                                let chip = badge.as_ref().map(chip_text);
                                let mut txt = egui::RichText::new(a.name.clone()).strong();
                                if a.ignored {
                                    txt = txt.strikethrough().weak();
                                }
                                // AF-UI2-C3 (AFUI-17): Compact carries the folder
                                // sub-line in the name's hover (the row is a single
                                // line; the content is not lost, only relocated)
                                let name = egui::Label::new(txt).truncate().selectable(false);
                                // the chip slot is carved out of the name's right
                                // side (only when a chip paints: the truncation
                                // point is the ONLY thing a chip ever moves)
                                let name_w = if chip.is_some() {
                                    (ui.available_width() - chip_w - crate::design::space::S)
                                        .max(crate::design::space::XL)
                                } else {
                                    ui.available_width()
                                };
                                // AF-PR3C (item 1): the name paints LEFT in its
                                // slot. `Ui::add_sized` lays its child out
                                // `centered_and_justified`, which centers a
                                // content-width galley in the full-width slot — the
                                // ARC-103 checkbox column made the slot full-width,
                                // so the owner's names rendered CENTER JUSTIFIED.
                                // A left-aligned main axis restores the ARC-92
                                // contract (name and sub-line share the cell edge
                                // at every width and density); the slot keeps the
                                // exact name_w truncation budget.
                                let mut name_layout =
                                    egui::Layout::left_to_right(egui::Align::Center);
                                name_layout.main_align = egui::Align::Min;
                                let sub_hover = sub_line(&a.folders, &a.name, a.manual);
                                // A zero-height slot lets egui center an empty
                                // child and then paints the label downward out
                                // of the measured stack. Skinned rows give the
                                // name its real lane height; classic keeps its
                                // original allocation.
                                let name_h = if app.skin_on { head } else { 0.0 };
                                let name_resp = ui
                                    .allocate_ui_with_layout(
                                        egui::vec2(name_w, name_h),
                                        name_layout,
                                        |ui| {
                                            if app.skin_on && chip.is_some() {
                                                ui.set_min_width(name_w);
                                            }
                                            ui.add(name)
                                        },
                                    )
                                    .inner;
                                if compact && !sub_hover.is_empty() {
                                    let _ = name_resp.on_hover_text(sub_hover);
                                }
                                match (&badge, &chip) {
                                    (Some(RowStatus::Running { phase, .. }), Some(label)) => {
                                        ui.allocate_ui_with_layout(
                                            egui::vec2(chip_w, ui.spacing().interact_size.y),
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.spacing_mut().item_spacing.x = 3.0;
                                                let sp = ui.add(egui::Spinner::new().size(13.0));
                                                // spec 3: the spinner is an icon - mirror it
                                                set_a11y_label(
                                                    &sp,
                                                    egui::Role::Status,
                                                    true,
                                                    spinner_a11y_label(phase),
                                                );
                                                let chip = ui
                                                    .add(
                                                        egui::Label::new(
                                                            egui::RichText::new(label.clone())
                                                                .small(),
                                                        )
                                                        .truncate(),
                                                    )
                                                    .on_hover_text(phase.clone());
                                                set_a11y_label(
                                                    &chip,
                                                    egui::Role::Status,
                                                    true,
                                                    spinner_a11y_label(phase),
                                                );
                                            },
                                        );
                                    }
                                    (Some(RowStatus::Done { text, .. }), Some(label)) => {
                                        ui.allocate_ui_with_layout(
                                            egui::vec2(chip_w, ui.spacing().interact_size.y),
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                status_mark(ui, true, app.skin_on);
                                                let done = ui
                                                    .add(
                                                        egui::Label::new(
                                                            egui::RichText::new(label.clone())
                                                                .color(tone(ui, Tone::Good))
                                                                .strong()
                                                                .small(),
                                                        )
                                                        .truncate(),
                                                    )
                                                    .on_hover_text(text.clone());
                                                // spec 3: the check glyph reads as its text
                                                set_a11y_label(
                                                    &done,
                                                    egui::Role::Status,
                                                    true,
                                                    format!("done: {text}"),
                                                );
                                            },
                                        );
                                    }
                                    (Some(RowStatus::Failed { text, .. }), Some(label)) => {
                                        ui.allocate_ui_with_layout(
                                            egui::vec2(chip_w, ui.spacing().interact_size.y),
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                status_mark(ui, false, app.skin_on);
                                                let warn = ui
                                                    .add(
                                                        egui::Label::new(
                                                            egui::RichText::new(label.clone())
                                                                .color(tone(ui, Tone::Bad))
                                                                .strong()
                                                                .small(),
                                                        )
                                                        .truncate(),
                                                    )
                                                    .on_hover_text(format!(
                                                        "{text} \u{2014} open the trace"
                                                    ))
                                                    .interact(egui::Sense::click());
                                                // spec 3: a clickable icon is a button to a
                                                // screen reader - name it with the failure
                                                set_a11y_label(
                                                    &warn,
                                                    egui::Role::Button,
                                                    true,
                                                    format!("failed: {text} - open the trace"),
                                                );
                                                if warn.clicked() {
                                                    trace_req =
                                                        Some((a.key.clone(), a.name.clone()));
                                                }
                                            },
                                        );
                                    }
                                    (None, _) => {}
                                    _ => {}
                                }
                                // (the visible name IS the accessible name: Label
                                // emits its text to the a11y tree; a11y_text adds
                                // the rest)
                            });
                            if !sub.is_empty() && !compact {
                                let sub = cap_chars(&sub, 96);
                                // AF-UI2-P1 (P2-7): the sub-line bumps to Small
                                // +0.5 pt in Comfortable (the 11 pt weak read at
                                // the row foot); Compact keeps the base Small on
                                // the name's hover (unchanged)
                                let rich = egui::RichText::new(sub).size(sub_line_pt(density));
                                let rich = if failure_reason.is_some() {
                                    rich.color(tone(ui, Tone::Bad))
                                } else {
                                    rich.weak()
                                };
                                // AF-PR2A-3 (Fix A, ARC-63) + AF-PR3B item 1: the
                                // title and the sub-line share ONE left x - both
                                // sit at the cell's left edge (the chip slot moved
                                // behind the name, so the pair no longer needs a
                                // leading reservation to stay aligned)
                                let lbl = ui.add(egui::Label::new(rich).truncate());
                                if let Some(reason) = &failure_reason {
                                    set_a11y_label(
                                        &lbl,
                                        egui::Role::Button,
                                        true,
                                        format!("failed: {reason} - open the trace"),
                                    );
                                    lbl.clone().on_hover_text("Open the trace for this addon");
                                    if lbl.interact(egui::Sense::click()).clicked() {
                                        trace_req = Some((a.key.clone(), a.name.clone()));
                                    }
                                }
                            }
                        }); // end text-column vertical (the icon-lane wrapper)
                    }); // end icon-lane horizontal
                });

                row.col(|ui| {
                    let mut lane = centered_cell(ui, app.skin_on, false);
                    let ui = lane.as_mut().unwrap_or(ui);
                    let v = a
                        .installed_version
                        .clone()
                        .unwrap_or_else(|| UNKNOWN_VERSION_LABEL.into());
                    // AF-UX3b spec 6: middle-ellipsis, never a hard wrap.
                    // AF-UI2-C3: delimiter-aware (F-09) + the display-only
                    // leading-v strip (F-10; hover and a11y keep the raw)
                    let v = delimiter_ellipsis(display_version(&v), VERSION_MAX_CHARS);
                    ui.add(
                        egui::Label::new(egui::RichText::new(v.clone()).small())
                            .truncate()
                            .selectable(false),
                    )
                    .on_hover_text(a.installed_version.clone().unwrap_or_default());
                });

                row.col(|ui| {
                    // AF-PR2A-3 (Fix B): the ellipsis budget tracks the
                    // column - the text grows to the cell's full width,
                    // truncation only on real overflow.
                    // AF-PR3C (item 2): a prerelease target (the beta IS
                    // an available update - AuctionMaster 12.0.0-beta1) is
                    // MARKED, never dropped: a "beta" chip rides the cell
                    // (the version text keeps the truncation budget left
                    // of the chip).
                    let cell_w = ui.available_width();
                    let mut lane = centered_cell(ui, app.skin_on && !has_update, false);
                    let ui = lane.as_mut().unwrap_or(ui);
                    if has_update {
                        let pend = a.pending_update.as_ref();
                        let prerelease = pend.map(|p| p.prerelease).unwrap_or(false);
                        let v = pend.map(|p| p.version.clone()).unwrap_or_default();
                        let chip_w = if prerelease {
                            est_text_w(ui, "beta", true, true) + 2.0 * crate::design::space::S
                        } else {
                            0.0
                        };
                        let shown = version_cell_text(
                            &v,
                            cell_w
                                - chip_w
                                - if prerelease {
                                    crate::design::space::S
                                } else {
                                    0.0
                                },
                            app.cfg.ui.scale,
                        );
                        row_line(ui, app.skin_on, |ui| {
                            ui.spacing_mut().item_spacing.x = crate::design::space::S;
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(shown)
                                        .color(tone(ui, Tone::Good))
                                        .small()
                                        .strong(),
                                )
                                .truncate(),
                            )
                            .on_hover_text(v);
                            if prerelease {
                                let chip = ui.add(
                                    egui::Label::new(
                                        egui::RichText::new("beta")
                                            .color(tone(ui, Tone::Warn))
                                            .small()
                                            .strong(),
                                    )
                                    .selectable(false),
                                );
                                set_a11y_label(
                                    &chip,
                                    egui::Role::Status,
                                    true,
                                    "prerelease (beta) version".into(),
                                );
                                chip.on_hover_text(
                                    "This is a prerelease (beta) version - installable update",
                                );
                            }
                        });
                    } else {
                        let latest = a
                            .cached_remote
                            .as_ref()
                            .and_then(|m| m.files.first())
                            .map(|f| f.version.clone())
                            .unwrap_or_default();
                        // AF-UI2-C3 (AFUI-18 / F-06): unenriched = the
                        // dim dash, never blank
                        let shown =
                            version_cell_text(cell_or_dash(&latest), cell_w, app.cfg.ui.scale);
                        ui.add(
                            egui::Label::new(egui::RichText::new(shown).weak().small()).truncate(),
                        )
                        .on_hover_text(latest);
                    }
                });

                row.col(|ui| {
                    let mut lane = centered_cell(ui, app.skin_on, false);
                    let ui = lane.as_mut().unwrap_or(ui);
                    let sz = fmt_size(a.size_bytes);
                    ui.add(
                        egui::Label::new(egui::RichText::new(sz).small().weak())
                            .truncate()
                            .selectable(false),
                    );
                });

                row.col(|ui| {
                    // AF-P3-b spec 5: unmanaged local folders read "Unmanaged
                    // (local folder)"; real installs keep the provider label.
                    let mut lane = centered_cell(ui, app.skin_on, false);
                    let ui = lane.as_mut().unwrap_or(ui);
                    let lbl = source_label(a.provider, &a.external_id);
                    ui.add(
                        egui::Label::new(egui::RichText::new(lbl.clone()).small().weak())
                            .truncate()
                            .selectable(false),
                    )
                    .on_hover_text(lbl);
                });

                row.col(|ui| {
                    if let Some((phase, frac)) = busy.get(&a.key) {
                        row_line(ui, app.skin_on, |ui| {
                            // InstallProgress fills both maps. Keep one spinner per row
                            // and leave the percentage here in the Actions cell.
                            if !matches!(badge, Some(crate::rowstate::RowStatus::Running { .. })) {
                                let sp = ui.spinner();
                                set_a11y_label(
                                    &sp,
                                    egui::Role::Status,
                                    true,
                                    spinner_a11y_label(phase),
                                );
                            }
                            let txt = busy_cell_text(phase, *frac);
                            // AF-UX3b spec 7: truncate, never wrap/clip: long
                            // phase text used to push the row's widgets out of
                            // the fixed Actions column during downloads.
                            ui.add(
                                egui::Label::new(egui::RichText::new(txt).small())
                                    .truncate()
                                    .selectable(false),
                            );
                        });
                        return;
                    }
                    row_line(ui, app.skin_on, |ui| {
                        ui.spacing_mut().button_padding = egui::vec2(
                            crate::design::space::BTN_PAD_X,
                            crate::design::space::BTN_PAD_Y,
                        );
                        ui.spacing_mut().item_spacing =
                            egui::vec2(crate::design::space::CELL_X, crate::design::space::CELL_Y);
                        // AF-UI2-C3 (INT-13): the 21 px action buttons get a
                        // 22 px press floor - the pressed state reads as a press
                        ui.spacing_mut().interact_size.y = crate::design::control::ACTION_MIN_H;
                        // ARC-124: the skin paints the slim/update face behind
                        // the same box; the classic path stays exactly as is.
                        let sk = app.skin_on;
                        let verb_ink = crate::skin::ink::GOLD;
                        // AF124 (Audit C3): the Update lane is RESERVED on
                        // the desktop skin - rows without an update hold the
                        // same leading width, so Changelog, Options and More
                        // sit at one x across the whole table (the
                        // mockup's aligned verbs). Classic keeps its flow.
                        // AF124 (pass 6): the reservation is the ELSE of
                        // `has_update`, never of `clicked()` - the old chain
                        // painted the Update verb AND the hidden lane on
                        // every Update row, shifting its verbs one verb
                        // right (the long-row capture: `room=0`, the `•••`
                        // painted past the cell edge).
                        if has_update {
                            if row_verb(
                                ui,
                                sk,
                                crate::skin::ctl::Part::Update,
                                "Update",
                                crate::skin::ink::IVORY,
                                true,
                            )
                            .on_hover_text(format!("Install update for {}", a.name))
                            .clicked()
                            {
                                // AF-UI2-C1 (AFUI-1a): single installs arm the
                                // apply phase (the singleton closes itself).
                                app.applying.start(1);
                                cmds.push(Cmd::ApplyKey(a.key.clone()));
                            }
                        } else if sk && !compact {
                            let lane = crate::skin::ctl::verb_w(ui, "Update");
                            let _ = row_verb_hidden_lane(ui, lane);
                        }
                        if row_verb(
                            ui,
                            sk,
                            crate::skin::ctl::Part::Slim,
                            NOTES_BUTTON_LABEL,
                            verb_ink,
                            true,
                        )
                        .on_hover_text(NOTES_BUTTON_HOVER)
                        .clicked()
                        {
                            cmds.push(Cmd::Changelog { key: a.key.clone() });
                        }
                        if sk && !compact {
                            let options = row_verb(
                                ui,
                                true,
                                crate::skin::ctl::Part::Slim,
                                "Options",
                                verb_ink,
                                true,
                            )
                            .on_hover_text("Options: channel / ignore / source");
                            if options.clicked() {
                                app.modal_return_focus = Some(options.id);
                                acts.push(Act::OpenMenu(a.key.clone()));
                            }
                            let more = ui
                                .push_id(("row-actions", &a.key), |ui| {
                                    row_verb(
                                        ui,
                                        true,
                                        crate::skin::ctl::Part::Slim,
                                        "\u{22ef}",
                                        verb_ink,
                                        true,
                                    )
                                })
                                .inner;
                            set_a11y_label(
                                &more,
                                egui::Role::Button,
                                true,
                                format!("More actions for {}", a.name),
                            );
                            more.clone().on_hover_text("More actions");
                            egui::Popup::menu(&more).show(|ui| {
                                if ui.button("Trace").clicked() {
                                    app.modal_return_focus = Some(more.id);
                                    trace_req = Some((a.key.clone(), a.name.clone()));
                                }
                                if let Some(url) = a.site_url.as_ref().or(a.repo_url.as_ref()) {
                                    if ui
                                        .button("Web")
                                        .on_hover_text("Open project page")
                                        .clicked()
                                    {
                                        let _ = open::that(url);
                                    }
                                }
                                ui.separator();
                                if ui
                                    .button("Remove…")
                                    .on_hover_text("Review folders first")
                                    .clicked()
                                {
                                    app.modal_return_focus = Some(more.id);
                                    acts.push(Act::ConfirmUninstall(a.key.clone(), a.name.clone()));
                                }
                            });
                            return;
                        }
                        // AF-UI2-C3 (AFUI-17): Compact folds Trace/Options/
                        // Remove into the `.`-menu (F-04: the Actions floor
                        // 305 -> 220; the destructive Remove keeps the
                        // mouse-only confirm rule inside the menu)
                        if compact {
                            if let Some(url) = a.site_url.clone().or(a.repo_url.clone()) {
                                if row_verb(
                                    ui,
                                    sk,
                                    crate::skin::ctl::Part::Slim,
                                    "Web",
                                    verb_ink,
                                    true,
                                )
                                .on_hover_text("Open project page")
                                .clicked()
                                {
                                    let _ = open::that(&url);
                                }
                            }
                            let more = row_verb(
                                ui,
                                sk,
                                crate::skin::ctl::Part::Slim,
                                "\u{22ef}",
                                verb_ink,
                                true,
                            );
                            set_a11y_label(
                                &more,
                                egui::Role::Button,
                                true,
                                format!("More actions for {}", a.name),
                            );
                            more.clone().on_hover_text(crate::design::tip(
                                "More actions",
                                "Trace, Options, Remove",
                            ));
                            egui::Popup::menu(&more).show(|ui| {
                                if ui
                                    .small_button("Trace")
                                    .on_hover_text("Log lines for this addon")
                                    .clicked()
                                {
                                    trace_req = Some((a.key.clone(), a.name.clone()));
                                }
                                if ui
                                    .small_button("Options")
                                    .on_hover_text("Options: channel / ignore / source")
                                    .clicked()
                                {
                                    acts.push(Act::OpenMenu(a.key.clone()));
                                }
                                let mremove = ui
                                    .small_button("Remove")
                                    .on_hover_text("Remove this addon (asks first)");
                                if mremove.clicked() {
                                    acts.push(Act::ConfirmUninstall(a.key.clone(), a.name.clone()));
                                }
                            });
                        } else {
                            // AF-UX3b spec 5: per-row trace, openable from the row
                            if row_verb(
                                ui,
                                sk,
                                crate::skin::ctl::Part::Slim,
                                "Trace",
                                verb_ink,
                                true,
                            )
                            .on_hover_text("Log lines for this addon")
                            .clicked()
                            {
                                trace_req = Some((a.key.clone(), a.name.clone()));
                            }
                            if let Some(url) = a.site_url.clone().or(a.repo_url.clone()) {
                                if row_verb(
                                    ui,
                                    sk,
                                    crate::skin::ctl::Part::Slim,
                                    "Web",
                                    verb_ink,
                                    true,
                                )
                                .on_hover_text("Open project page")
                                .clicked()
                                {
                                    let _ = open::that(&url);
                                }
                            }
                            let options = row_verb(
                                ui,
                                sk,
                                crate::skin::ctl::Part::Slim,
                                "Options",
                                verb_ink,
                                true,
                            )
                            .on_hover_text("Options: channel / ignore / source");
                            if options.clicked() {
                                // AF-UI2-C2 (AFUI-4): focus returns here on close
                                app.modal_return_focus = Some(options.id);
                                acts.push(Act::OpenMenu(a.key.clone()));
                            }
                            // AF-UI2-P1 (P2-3): the six-verb Update row
                            // clipped `Remove` at the panel edge.
                            // AF-PR3A (review point 2): the hide rule is
                            // now the ACTIONS CELL's own remaining room,
                            // not a 1700 pt window-width heuristic - the
                            // verb stays inline whenever the cell has
                            // true overflow-free space for it (the
                            // Available-column policy: collapse only on
                            // true overflow). The mouse-only confirm rule
                            // travels with the verb into the `.`-menu.
                            let room_w = ui.available_width();
                            if remove_fits_inline(room_w, ui, app.cfg.ui.scale) {
                                let remove = row_verb(
                                    ui,
                                    sk,
                                    crate::skin::ctl::Part::Slim,
                                    "Remove",
                                    crate::skin::ink::REMOVE,
                                    true,
                                )
                                .on_hover_text("Remove this addon (asks first)");
                                if remove.clicked() {
                                    // AF-UI2-C2 (AFUI-4): focus returns here on close
                                    app.modal_return_focus = Some(remove.id);
                                    acts.push(Act::ConfirmUninstall(a.key.clone(), a.name.clone()));
                                }
                            } else {
                                let more = row_verb(
                                    ui,
                                    sk,
                                    crate::skin::ctl::Part::Slim,
                                    "\u{22ef}",
                                    verb_ink,
                                    true,
                                );
                                set_a11y_label(
                                    &more,
                                    egui::Role::Button,
                                    true,
                                    format!("More actions for {}", a.name),
                                );
                                more.clone()
                                    .on_hover_text(crate::design::tip("More actions", "Remove"));
                                egui::Popup::menu(&more).show(|ui| {
                                    let mremove = ui
                                        .small_button("Remove")
                                        .on_hover_text("Remove this addon (asks first)");
                                    if mremove.clicked() {
                                        acts.push(Act::ConfirmUninstall(
                                            a.key.clone(),
                                            a.name.clone(),
                                        ));
                                    }
                                });
                            }
                        }
                    });
                });
                // AFUI-5: the visible row ring on the cursor row
                // (KEYBOARD.md used to admit there was none); the frame
                // ink is AFUI-6's contrast-measured chrome color
                if focused {
                    let r = row.response();
                    ring_painter.rect_stroke(r.rect, 0.0, ring_stroke, egui::StrokeKind::Inside);
                }
            });
        });

    finish_rail(ui, &out);
    // restore the scoped table stripe/selection once the build has consumed
    // them, so nothing downstream on this `ui` inherits the skin wash
    if let Some((faint, sel)) = saved_faint {
        let v = ui.visuals_mut();
        v.faint_bg_color = faint;
        v.selection.bg_fill = sel;
    }

    // AF-UI2-C2 (AFUI-5): the arrow layer's focus request (the target row

    // was built this frame under the stable checkbox id)
    if let Some(id) = app.row_focus_request.take() {
        ui.ctx().memory_mut(|m| m.request_focus(id));
        ui.ctx().request_repaint();
    }

    for (i, &dx) in drag.iter().enumerate() {
        if dx == 0.0 || wscale <= 0.0 {
            continue;
        }
        // AF-PR3B (item 9): one boundary model. Header strip `i` is the
        // right edge of column i; the left column of the boundary is the
        // Addon column for strips 0 (the fixed checkbox column's edge)
        // and 1, then the column to the left. The old no-donor special
        // case for the checkbox-column strip grew the table TOTAL and let
        // `fit_widths` rescale everything - the whole grid visibly shrank
        // under the pointer. Donors: nearest right, then outward.
        let boundary = i.saturating_sub(1);
        apply_boundary_drag(&mut app.addons_cols, &mins, wscale, boundary, dx);
    }

    for c in cmds {
        app.send(c);
    }
    // AF-UX3b spec 5: open the per-row trace window
    if let Some((key, name)) = trace_req {
        app.trace_view = Some((key, name));
    }
    for act in acts {
        match act {
            Act::OpenMenu(key) => app.addon_menu = Some(key),
            // AF-UX3a spec 1: per-row Remove opens the modal confirmation;
            // the destructive command runs only from the dialog's confirm.
            Act::ConfirmUninstall(k, n) => {
                crate::app::open_remove_dialog(
                    &mut app.remove_dialog,
                    crate::app::RemoveDialog::single(k, n),
                );
                // AF-P3-b spec 2: Cancel gets focus (Enter = cancel)
                app.dialog_focus_request = true;
            }
        }
    }
    if let Some(col) = sort_req {
        if app.sort_col == col {
            app.sort_dir = !app.sort_dir;
        } else {
            app.sort_col = col;
            app.sort_dir = col != 0; // newest version first, name A-Z
        }
        // (rows above borrowed `addons`; the store moves back below)
        // AF-P3-b spec 7: the header click is the persistence trigger. Same
        // worker path as every other `[ui]` autosave (the worker owns the ini).
        // Resizable column widths are deliberately NOT persisted: the
        // `Column::exact` widths here are proportional layout inputs
        // recomputed per frame, not user settings (out of scope by spec).
        app.send(Cmd::SaveUiConfig(Box::new(crate::worker::UiPatch {
            sort: Some((app.sort_col, app.sort_dir)),
            ..Default::default()
        })));
    }
    addons // AF-P3-c spec 4: the moved-out store returns (P1-1: via the guard)
}

/// AF-UX3a spec 4: bulk toolbar height. The toolbar ALWAYS reserves this
/// height above the table, selected rows or not, so a table row never jumps
/// when the selection changes.
/// AF-UI2-C1 (R-1): the SINGLE SOURCE OF TRUTH for the row-height math.
/// An Add-on row = the badge/strong name line (17) + the folder sub-line
/// (12, uniform rows: the height covers the 2-line case) + cell padding
/// budget (14). The magic `38.0` the table used sat BELOW the content height
/// (the sub-line and the 16 px badge clipped the text - the owner-reported
/// "text cut off") and ignored font scaling, so zoom made it worse.
// the row-budget parts (used by the R-1 measurement tests)
#[allow(dead_code)] // read by the cfg(test) layout probes
pub const ROW_LINE_H: f32 = crate::design::row::LINE_H;
#[allow(dead_code)] // read by the cfg(test) layout probes
pub const ROW_SUB_LINE_H: f32 = crate::design::row::SUB_LINE_H;
#[allow(dead_code)] // read by the cfg(test) layout probes
pub const ROW_VPAD: f32 = crate::design::row::VPAD;
pub const ADDON_ROW_BASE_H: f32 = crate::design::row::ADDON_BASE_H;
pub const TABLE_HEADER_BASE_H: f32 = crate::design::row::HEADER_BASE_H;
/// the Discover row: name + description lines + padding (measured like the
/// addon row: the old 34.0 clipped the description line even at scale 1)
pub const DISCOVER_ROW_BASE_H: f32 = crate::design::row::DISCOVER_BASE_H;

/// Height of a base-sized element in LOGICAL points. AF124 (Audit A6):
/// `[ui] scale` is applied once as egui's zoom factor, which scales the
/// entire laid-out UI (glyphs AND spacing); multiplying the same factor
/// back into logical metrics double-scaled rows to 2.25x at 1.5. Every
/// budget stays in logical points; device snapping uses
/// `pixels_per_point * zoom`, never this function.
pub const fn row_height_at(base: f32, _scale: f32) -> f32 {
    base
}

/// Add-on table row height (stable: a function of the font scale ONLY,
/// never of the window size - no per-resize layout jumps between rows).
/// AF-UI2-C3 (AFUI-17 / F-04): the density picks the row height
/// (Comfortable = the measured two-line row; Compact = the single line -
/// the sub-line rides the name's hover, the Actions column folds to the
/// `.`-menu).
pub const fn addon_row_height_for(density: crate::design::Density, scale: f32) -> f32 {
    match density {
        crate::design::Density::Comfortable => {
            row_height_at(crate::design::row::ADDON_BASE_H, scale)
        }
        crate::design::Density::Compact => row_height_at(crate::design::row::COMPACT_BASE_H, scale),
    }
}

/// AF-PR3A (review point 1): the row's two-line content stack, measured
/// from the LIVE font: the name line + the pair gap + the sub-line, all at
/// the faces the paint sites use. The R-1 token budget (17 + 12 + 14 = 43)
/// was measured against the bundled DejaVu line box (~1.16 x pt); the
/// Windows UI font (Segoe UI) runs a ~1.30 x line box, so the real stack
/// (~42.8 pt of text + the cell margins) overflowed the fixed 43 pt row and
/// the folder sub-line painted over the row boundary - the owner's
/// "unreadable under Windows" (the clipped descenders, the collision with
/// the next row).
pub fn row_stack_h(ctx: &egui::Context, density: crate::design::Density) -> (f32, f32, f32) {
    let name_lh = ctx
        .fonts_mut(|f| f.row_height(&egui::FontId::proportional(crate::design::r#type::BODY_PT)));
    let sub_pt = sub_line_pt(density);
    let sub_lh = ctx.fonts_mut(|f| f.row_height(&egui::FontId::proportional(sub_pt)));
    (name_lh, crate::design::space::ITEM_Y, sub_lh)
}

/// AF-PR3A (review point 1): the live row height - the token budget as the
/// floor (the C1/R-1 contract, unchanged where the font fits it), grown to
/// the measured two-line stack where the OS font runs taller (Windows).
/// One number per density + scale (width-independent: the stable-row
/// contract stands).
pub fn addon_row_height_measured(
    ctx: &egui::Context,
    density: crate::design::Density,
    scale: f32,
) -> f32 {
    let (name_lh, gap, sub_lh) = row_stack_h(ctx, density);
    let measured = match density {
        crate::design::Density::Comfortable => name_lh + gap + sub_lh,
        crate::design::Density::Compact => name_lh,
    };
    addon_row_height_for(density, scale).max(row_height_at(measured, scale) + ROW_VPAD)
}

/// AF-PR3A (review point 5): the header-to-first-row gap the table carries
/// as extra height on the first row (the screenshot: the first addon's
/// name hugging the column-header bar). The standard list top gap, scaled.
pub fn header_first_row_gap(scale: f32) -> f32 {
    row_height_at(crate::design::row::HEADER_GAP, scale)
}

pub const fn addon_row_height(scale: f32) -> f32 {
    row_height_at(ADDON_ROW_BASE_H, scale)
}

/// Table header height at a font scale.
pub const fn table_header_height(scale: f32) -> f32 {
    row_height_at(TABLE_HEADER_BASE_H, scale)
}

/// Discover table row height at a font scale.
pub const fn discover_row_height(scale: f32) -> f32 {
    row_height_at(DISCOVER_ROW_BASE_H, scale)
}

/// AF-UI2-C1 (R-1): the headless text-width model (the layout probe's
/// arithmetic; the live content floors keep using the real font metrics via
/// `est_text_w`). Mean character advance of the table's Small font at scale
/// 1, and the truncation-ellipsis glyph's width.
pub const CHAR_W_SMALL: f32 = crate::design::col::CHAR_W_SMALL;
pub const ELLIPSIS_GLYPH_W: f32 = crate::design::col::ELLIPSIS_GLYPH_W;

/// Width of the fully middle-ellipsized version label (the content floor
/// every version column must honor where the window affords it).
pub fn ellipsized_version_w(scale: f32) -> f32 {
    VERSION_MAX_CHARS as f32 * row_height_at(CHAR_W_SMALL, scale) + CELL_PAD
}

/// Minimum a column must offer so the truncation ellipsis renders (the
/// ellipsis rule honored at EVERY width: below the content floor the label
/// truncates - the ellipsis must never itself be clipped).
pub fn ellipsis_budget_w(scale: f32) -> f32 {
    row_height_at(ELLIPSIS_GLYPH_W, scale) + CELL_PAD
}

/// AF-PR2A-3 (Fix B): the Available column's width policy. The middle
/// ellipsis budget is derived from the cell's own width (the R-1 headless
/// width model), not the fixed 22-char cap: the version text grows to the
/// column's available width and the ellipsis appears only when the text
/// truly overflows the cell (the ARC-63 polish finding: update versions
/// truncated with "..." in wide columns that had room for the full text).
pub fn version_budget_chars(cell_w: f32, scale: f32) -> usize {
    (cell_w.max(0.0) / row_height_at(CHAR_W_SMALL, scale)).floor() as usize
}

/// The Available cell's rendered text: the display-normalized version,
/// delimiter-ellipsized at the column-derived budget (the P1-2 banner rule
/// carries over: budget first, boundary second - the boundary walk must
/// never overshoot the cell).
pub fn version_cell_text(v: &str, cell_w: f32, scale: f32) -> String {
    let max_chars = version_budget_chars(cell_w, scale);
    let shown = delimiter_ellipsis(display_version(v), max_chars);
    if shown.chars().count() <= max_chars.max(3) {
        shown
    } else {
        middle_ellipsis(display_version(v), max_chars.max(3))
    }
}

pub const TOOLBAR_H: f32 = crate::design::row::TOOLBAR_H;

/// The CentralPanel's side margin (the panel width the toolbar measures
/// against is the window minus this twice).
const PANEL_SIDE_MARGIN: f32 = 8.0;

// AF-UI2-C3 (AFUI-16 / INT-2) caption retired (AF-PR3C item 6): the
// zero-selection helper text the owner asked deleted — the band's tint is
// the layer, the verbs (selection 1+) are the explanation.

/// AF-UI2-C3 (AFUI-16 / UX P2-3): the shortened verb labels - copy-level
/// fix (lead call D7: the reserve mechanism stays), counts stay where they
/// act.
pub fn toolbar_verb_labels(n_selected: usize, n_updates: usize) -> (String, String, String) {
    let upd = if n_updates > 0 {
        format!("Update ({n_updates})")
    } else {
        "Update".to_string()
    };
    ("Check".to_string(), upd, format!("Remove ({n_selected})"))
}

/// AF-PR3A (review point 6): the selection bar's count line in end-user
/// words: "3 addons selected" (real plural, `design::plural`).
pub fn selection_label(n_selected: usize) -> String {
    format!("{} selected", crate::design::plural(n_selected, "addon"))
}

/// AF-UI2-P1 (P2-3): the six-verb row (Update + Notes + Trace + Web +
/// Options + Remove) clips `Remove` at the panel edge: the verb collapses
/// into the `.`-menu when the Actions cell has no overflow-free room for it
/// (the mouse-only confirm rule travels with it).
/// AF-PR3A (review point 2): the hide rule is the ACTIONS CELL's remaining
/// room measured with the live font, not the retired 1700 pt window-width
/// heuristic (`col::REMOVE_INLINE_MIN_W`) that hid the verb while the cell
/// had plenty of room ("the remove button disappears too quickly").
pub fn remove_verb_w(ui: &egui::Ui, scale: f32) -> f32 {
    // the small_button "Remove" box: the text (Button face) + the button's
    // horizontal padding, carried by the zoom scale like every budget
    row_height_at(
        est_text_w(ui, "Remove", false, false) + 2.0 * crate::design::space::BTN_PAD_X,
        scale,
    )
}
pub fn remove_fits_inline(room_w: f32, ui: &egui::Ui, scale: f32) -> bool {
    // the gap after Options, then the verb box
    room_w >= remove_verb_w(ui, scale) + row_height_at(crate::design::space::CELL_X, scale)
}

/// AF-PR3A (review point 2): the headless sibling of the pair above (the
/// width-sweep gate; the CHAR_W_SMALL-family char model, ARC-92 Fix B's
/// pattern) - 6 chars of the Button face + padding.
#[cfg_attr(not(test), allow(dead_code))] // read by the af_pr3a width sweep
pub fn remove_verb_w_model(scale: f32) -> f32 {
    row_height_at(
        6.0 * crate::design::col::CHAR_W_BODY + 2.0 * crate::design::space::BTN_PAD_X,
        scale,
    )
}
#[cfg_attr(not(test), allow(dead_code))] // read by the af_pr3a width sweep
pub fn remove_fits_inline_model(room_w: f32, scale: f32) -> bool {
    room_w >= remove_verb_w_model(scale) + row_height_at(crate::design::space::CELL_X, scale)
}

/// AF-UI2-P1 (P2-7): the row sub-line's point size per density. The lane's
/// read: the folder sub-line at the 11 pt weak measured a half-point small
/// for the two-line row - Comfortable carries Small + 0.5 pt (the row height
/// budget `SUB_LINE_H` is the measured home for it); Compact keeps the base
/// Small (the sub-line rides the name's hover there - unchanged).
pub fn sub_line_pt(density: crate::design::Density) -> f32 {
    match density {
        crate::design::Density::Comfortable => crate::design::r#type::SMALL_PT + 0.5,
        crate::design::Density::Compact => crate::design::r#type::SMALL_PT,
    }
}

/// AF-PR2A-3 (Fix A, ARC-63) + AF-PR3B (item 1): the Addon column's text
/// left-x probe. The title paints at the cell's left edge; the sub-line
/// mirrors it - the pair shares ONE left x (the original ARC-63 contract,
/// unchanged). The status chip moved from a leading slot to the cell's
/// right edge, so nothing shifts the pair's left x any more. The third
/// element is the sub-line visibility per density (Compact relocates it to
/// the name's hover - AFUI-17 - so the shared-x contract governs the
/// painted pair in Comfortable and the identical slot offset in Compact).
#[cfg(test)]
pub fn addon_text_left_x(density: crate::design::Density) -> (f32, f32, bool) {
    (0.0, 0.0, density == crate::design::Density::Comfortable)
}

/// AF-PR3B (item 1 gate): the gap from the row checkbox's right edge to
/// the name's left edge, in points. The checkbox is the only content of
/// its column: the gap is the column's remainder, the column spacing, and
/// the Addon cell's margin - the cell margins cancel (both cells inset by
/// the same amount). Density-independent by design: the row is ONE unit
/// (checkmark + name), never a checkmark, a tab, and a name.
#[cfg(test)]
pub fn checkbox_to_text_gap() -> f32 {
    crate::design::col::AUTO + crate::design::space::ITEM_X - crate::design::col::CHECK_W
}

/// AF-UI2-P1 (P2-6): the L3 band's edge stroke. At ZERO selection the band
/// is a calm tint + the inert caption (INT-12); the 1 pt frame is dropped -
/// the tint carries the layer on its own. The stroke returns with the verbs
/// (selection >= 1), where the border names the selection layer.
pub fn l3_band_stroke(n_selected: usize, frame: egui::Stroke) -> egui::Stroke {
    if toolbar_visible(n_selected) {
        frame
    } else {
        egui::Stroke::NONE
    }
}

/// AF-UI2-C3 (AFUI-16 / F-05): the L3 layer tint - the selection-verbs
/// band sits on its own calm surface (dark #1E2127, the lane's layer
/// contract; the light theme gets the same relationship to its panel).
pub fn l3_band_tint(dark: bool) -> egui::Color32 {
    if dark {
        crate::design::color::surface::L3_BAND_DARK
    } else {
        crate::design::color::surface::L3_BAND_LIGHT
    }
}

/// AF-UX3a spec 4: toolbar visibility predicate - hidden at zero selection,
/// visible at 1+ selected addons.
pub fn toolbar_visible(n_selected: usize) -> bool {
    n_selected > 0
}

/// AF-UX3a spec 4: reserved toolbar height - constant, independent of the
/// selection count (stable table row position, no layout jump).
pub fn toolbar_reserve_h(n_selected: usize) -> f32 {
    let _ = n_selected;
    TOOLBAR_H
}

/// AF-UX3b spec 7: how many wrapped rows the bulk toolbar's controls
/// ("n selected" + Check + Update + Remove + Clear)
/// need at a panel this wide. The buttons used to be one un-wrapped row:
/// below ~760px the trailing ones (Remove, Clear selection) were painted
/// outside the panel - invisible controls during resize at the narrow end
/// of the owner report.
pub fn toolbar_wrap_rows(panel_w: f32) -> usize {
    // AF-UI2-C3 (UX P2-3, lead call D7): the verbs shortened ("Check",
    // "Update (n)", "Remove (n)", "Clear") fit ONE row from the 430 px
    // threshold down; below it the strip wraps to two rows - the 68 px
    // reserve cap. The reserve MECHANISM is untouched (anti-jump, AF-UX3a
    // spec 4); only the thresholds move with the copy, as the lane calls
    // for. The old 760/430/3-row thresholds were measured against the
    // long verbs (Update-for-selection) - retired on purpose. The
    // threshold is the 430 px WINDOW width minus the panel margins.
    if panel_w >= 430.0 - 2.0 * PANEL_SIDE_MARGIN {
        1
    } else {
        2
    }
}

/// AF-UX3b spec 7: the toolbar's reserved height at a panel width. The
/// AF-UX3a stability rule is preserved (a constant for a constant panel
/// width, independent of the selection count), with the wrap rows added so
/// every bulk control is visible at every window size.
pub fn toolbar_reserve_h_at(panel_w: f32, scale: f32) -> f32 {
    // AF-UI2-C1 (R-1): the wrapped rows carry the font scale (the controls
    // are zoom-scaled; a 34 px row clipped them at 1.5x+)
    row_height_at(toolbar_reserve_h(0), scale) * toolbar_wrap_rows(panel_w) as f32
}

/// AF-PERF Phase 3: the top bar's enrichment progress label. Bounded width so
/// the Stop button next to it stays inside the panel at the minimum window size
/// (AF-UX3b spec 7 fill contract).
pub fn enrich_progress_text(done: usize, total: usize) -> String {
    // AF-UI2-C2 (AFUI-13): the map word ("Enriching" was one of EIGHT
    // surface names for this phase)
    format!(
        "{} {} / {}",
        crate::rowstate::phase_label("enriching"),
        done.min(total),
        total
    )
}

/// AF-PERF Phase 3: reserved width of the enrichment cluster (progress label +
/// Stop button) added to the top bar while a background job runs. The label is
/// capped by `enrich_progress_text`, so this is a fixed, testable figure.
pub const ENRICH_CLUSTER_W: f32 = crate::design::col::ENRICH_CLUSTER_W;

/// AF-UX3b spec 7: width of the top bar's filter field. It was a fixed
/// 240px; at narrow window widths the row's right-aligned cluster (flavor
/// combo, [offline]) pushed the filter out of the panel, so it disappeared
/// after resizing. It now takes a bounded share of what is left.
pub fn filter_field_w(avail_after_buttons: f32) -> f32 {
    ((avail_after_buttons - crate::design::col::FILTER_CLEAR_RESERVE)
        * crate::design::col::FILTER_SHARE)
        .clamp(
            crate::design::col::FILTER_MIN,
            crate::design::col::FILTER_MAX,
        )
        .max(crate::design::col::FILTER_HARD_MIN)
}

/// AF-UX3a spec 4: the toolbar's Update verb acts on the selected addons
/// have an available update. AF-P3-c spec 5: membership over the `HashSet`
/// mirror (was: linear scan per selected key).
pub fn selection_update_keys(
    selected: &[String],
    updates: &std::collections::HashSet<String>,
) -> Vec<String> {
    selected
        .iter()
        .filter(|k| updates.contains(*k))
        .cloned()
        .collect()
}

/// AF-UX3a spec 2: toggle one row's membership in the selection set.
pub fn toggle_selection(sel: &mut std::collections::BTreeSet<String>, key: &str) {
    if !sel.insert(key.to_string()) {
        sel.remove(key);
    }
}

/// AF-UX3a spec 2: the header checkbox selects / deselects ALL VISIBLE rows.
/// Keys outside `visible` are untouched (the tab's prune rule owns them).
pub fn apply_select_all(
    sel: &mut std::collections::BTreeSet<String>,
    visible: &[&str],
    select: bool,
) {
    if select {
        sel.extend(visible.iter().map(|k| k.to_string()));
    } else {
        for k in visible {
            sel.remove(*k);
        }
    }
}

/// AF-UX3a spec 2: display value of the header checkbox: all visible rows
/// selected => checked, none => unchecked, some => mixed (None, the dash).
pub fn header_check_state(visible_n: usize, selected_visible_n: usize) -> Option<bool> {
    if visible_n == 0 || selected_visible_n == 0 {
        Some(false)
    } else if selected_visible_n >= visible_n {
        Some(true)
    } else {
        None
    }
}

/// Short resize affordance drawn inside the header cell's right border while
/// hovered. The full-column guide lines are hidden; dragging the border itself
/// (which egui_extras tracks across the table height) resizes the column.
fn resize_strip(ui: &mut egui::Ui) -> Option<f32> {
    let r = ui.max_rect();
    let x = r.max.x + ui.spacing().item_spacing.x * 0.5;
    let strip =
        egui::Rect::from_min_max(egui::pos2(x - 5.0, r.min.y), egui::pos2(x + 5.0, r.max.y));
    let resp = ui.interact(
        strip,
        ui.scope_id().with("hdr-resize-strip"),
        egui::Sense::drag(),
    );
    // AF-PR3B (item 9): the cursor stays the resize cursor while the drag
    // runs (the pointer leaves the 10 pt band on a fast drag - losing the
    // cursor mid-drag read as "the resize grabbed something else"), and the
    // guide line brightens for the duration of the drag.
    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeColumn);
        let stroke = if resp.dragged() {
            egui::Stroke::new(2.0, ui.visuals().selection.stroke.color)
        } else {
            egui::Stroke::new(1.0, egui::Color32::from_gray(140))
        };
        ui.painter()
            .line_segment([egui::pos2(x, r.min.y), egui::pos2(x, r.max.y)], stroke);
    }
    if resp.dragged() {
        Some(resp.drag_delta().x)
    } else {
        None
    }
}

/// Width of `text` rendered in the table's cell fonts, used to measure the
/// content floor of each column.
fn est_text_w(ui: &egui::Ui, text: &str, small: bool, strong: bool) -> f32 {
    let style = if small {
        egui::TextStyle::Small
    } else {
        egui::TextStyle::Body
    };
    let font_id = style.resolve(ui.style());
    let w = ui
        .painter()
        .layout_no_wrap(text.to_string(), font_id, egui::Color32::PLACEHOLDER)
        .rect
        .width();
    if strong {
        w * 1.06
    } else {
        w
    }
}

/// Cell padding budget around measured text (cell margins + a little slack).
const CELL_PAD: f32 = crate::design::col::CELL_PAD;

/// Column widths for `avail` (inclusive of spacing).
///
/// Contract (AF-UX3b spec 7 - the clipping/visibility fix):
/// - every column is at least its content floor (measured text) and its
///   hard minimum whenever `avail` can afford the sum of minimums,
/// - the widths NEVER sum to more than `avail`: an over-budget table
///   compresses toward the minimums and, below the absolute floor,
///   proportionally under them (the cell labels truncate; nothing is
///   painted off-panel, which is what made the Actions column vanish after
///   a resize in the owner report),
/// - every column keeps a non-zero visible width (>= MIN_VIS),
/// - the user's `base` drives the result proportionally - a resize that
///   grows one column visibly takes px from the others (see
///   [`apply_boundary_drag`]).
///
/// Returns widths and the px-per-base scale for drag mapping.
///
/// AF-PR3B (item 9): the resize model. `initial` marks the table's FIRST
/// layout (no user widths yet): there the measured content floors widen the
/// defaults, exactly as before (the AF-UX3b fill contract - no clipped
/// text at the probe widths). After that first frame the caller converts
/// the base widths to display px, and `initial = false` means the USER's
/// widths own the layout: the content floor never re-snaps a column the
/// user resized (the old per-frame `.max(content)` re-indented a dragged
/// column the moment its text floor grew - the reported "weird" re-snap),
/// and every column scales proportionally with the window.
fn fit_widths(
    base: &[f32],
    content: &[f32],
    min: &[f32],
    avail: f32,
    spacing: f32,
    initial: bool,
) -> (Vec<f32>, f32) {
    let n = base.len().max(1);
    // AF-UX3b spec 7: no inflated floor - the old `.max(40.0 * n)` on
    // `inner` let the table claim more width than the panel offered, and
    // the overhang (the rightmost, i.e. Actions, column) was clipped away.
    let usable = avail.max(n as f32 * MIN_VIS + spacing * (n - 1) as f32);
    let inner = (usable - spacing * (n - 1) as f32).max(n as f32 * MIN_VIS);
    let sum_base: f32 = base.iter().sum::<f32>().max(1.0);
    let scale = inner / sum_base;
    let content_floor = |i: usize| -> f32 {
        if initial {
            content.get(i).copied().unwrap_or(0.0)
        } else {
            0.0
        }
    };
    // display-px targets: user wish, content floor (first layout only),
    // hard minimum
    let mut w: Vec<f32> = (0..n)
        .map(|i| {
            let floor = content_floor(i);
            let hard = min.get(i).copied().unwrap_or(40.0);
            (base[i] * scale).max(floor).max(hard)
        })
        .collect();
    let sum_w: f32 = w.iter().sum::<f32>().max(1.0);
    if sum_w <= inner {
        // surplus: share it proportionally to the user's wishes
        let surplus = inner - sum_w;
        for (wi, b) in w.iter_mut().zip(base) {
            *wi += surplus * b / sum_base;
        }
    } else {
        // over budget: give up the user's slack above the content floor
        // first, and only then compress content toward the hard minimums
        let floors: Vec<f32> = (0..n)
            .map(|i| content_floor(i).max(min.get(i).copied().unwrap_or(40.0)))
            .collect();
        let slack: Vec<f32> = (0..n).map(|i| (w[i] - floors[i]).max(0.0)).collect();
        let sum_slack: f32 = slack.iter().sum::<f32>().max(0.0);
        let over = sum_w - inner;
        if sum_slack >= over {
            for i in 0..n {
                w[i] -= over * slack[i] / sum_slack.max(1.0);
            }
        } else {
            let room: Vec<f32> = (0..n)
                .map(|i| {
                    (w[i] - floors[i]).max(0.0)
                        + (floors[i] - min.get(i).copied().unwrap_or(40.0)).max(0.0)
                })
                .collect();
            let sum_room: f32 = room.iter().sum::<f32>().max(1.0);
            let extra = over - sum_slack;
            for i in 0..n {
                w[i] =
                    (w[i] - sum_slack * slack[i] / sum_slack.max(1.0) - extra * room[i] / sum_room)
                        .max(min.get(i).copied().unwrap_or(40.0));
            }
        }
    }
    // AF-UX3b spec 7 overflow guard: at extreme widths (hard minimums wider
    // than the panel) the per-column `.max(min)` above can re-inflate the
    // sum past `inner`. Compress proportionally - below the hard minimum is
    // the designed behavior in that regime, labels truncate, nothing is
    // invisible. The floor of this regime is every column at MIN_VIS: the
    // overhang past `inner` is bounded by `n * MIN_VIS`, never unbounded.
    let min_total = n as f32 * MIN_VIS;
    if inner <= min_total {
        w = vec![MIN_VIS; n];
    } else {
        let sum_w: f32 = w.iter().sum::<f32>().max(1.0);
        if sum_w > inner {
            let slack_total: f32 = w.iter().map(|x| x - MIN_VIS).sum::<f32>().max(1.0);
            let over = (sum_w - inner).min(slack_total);
            for wi in w.iter_mut() {
                *wi = (*wi - over * (*wi - MIN_VIS) / slack_total).max(MIN_VIS);
            }
        }
    }
    // exact fill: absorb rounding drift in the widest movable column
    let sum: f32 = w.iter().sum();
    let drift = inner - sum;
    if let Some(m) = (0..n)
        .filter(|i| base.get(*i) != base.first())
        .max_by_key(|i| w[*i] as i32)
    {
        // never push a column under the visible minimum with the drift
        if w[m] + drift >= MIN_VIS {
            w[m] += drift;
        }
    }
    (w, scale)
}

/// AF-UX3b spec 7: every column keeps at least this many pixels - a
/// critical control is never fully clipped, and a click target for the
/// boundary drag survives.
/// AF-UI2-C3 (AFUI-18 / F-06): skeleton rows for the local walk - an
/// EMPTY store while a scan is in flight shows placeholders, not the
/// terminal pixel-art empty state (art = idle, skeleton = in-flight).
pub const SKELETON_ROWS: usize = 5;
pub fn show_skeletons(n_addons: usize, scanning: bool) -> bool {
    n_addons == 0 && scanning
}

/// AF-UI2-C3 (AFUI-18 / F-06): the unenriched cell affordance - a dim
/// en-dash, never blank (a sparse table is not a loading state).
pub fn cell_or_dash(v: &str) -> &str {
    if v.is_empty() {
        "\u{2014}"
    } else {
        v
    }
}

pub const MIN_VIS: f32 = 24.0;

/// Move a column boundary by a drag (px): the left column grows and the width
/// is taken from the columns to its RIGHT, nearest first (cascading when one
/// hits its minimum), so the table's total width stays constant and every
/// column can always be resized.
///
/// AF-PR3B (item 9): the donors are the columns the boundary's own edge
/// touches - nearest-first (the one column the drag visually pushes into,
/// then the next, outward). The old "widest first" order made a distant,
/// unrelated column shrink under the pointer (the reported "weird" feel -
/// the neighbor column the user watches stays put while the Source column
/// vanishes). The table total is constant in both orders; nearest-first is
/// the one the eye can predict.
fn apply_boundary_drag(base: &mut [f32], min: &[f32], scale: f32, i: usize, dx: f32) {
    if scale <= 0.0 || i >= base.len() {
        return;
    }
    let lo = |j: usize| min.get(j).copied().unwrap_or(40.0) / scale;
    let target = (base[i] + dx / scale).max(lo(i));
    let mut need = target - base[i];
    base[i] = target;
    if need.abs() < 0.01 {
        return;
    }
    // donors: rightward from the boundary, then (if every right column is
    // at its floor) leftward - the far columns are the last resort
    let mut donors: Vec<usize> = ((i + 1)..base.len()).chain((0..i).rev()).collect();
    donors.retain(|j| *j != i);
    for j in donors {
        if need.abs() < 0.01 {
            break;
        }
        // shrinking donors to their floor; expanding them is unbounded
        let avail = (base[j] - lo(j)).max(0.0);
        let take = if need > 0.0 { need.min(avail) } else { need };
        if take == 0.0 {
            continue;
        }
        base[j] -= take;
        need -= take;
    }
}

/// Header label with a *drawn* sort caret (works with every font).
/// AF-UX3b spec 6 (make sorting visible):
/// - hover affordance: pointer cursor (the label is the click target for
///   the whole column header cell);
/// - active column: strong label, a caret AND an underline bar at the cell
///   edge, so the sorted column reads at a glance;
/// - the marker comes from the pure [`sort_indicator`].
///
/// AF-PR3B (review round 2, item 4): the label paints at the cell's text
/// edge - left for text columns, right for numeric columns (shared with the
/// right-aligned cells) - the pixel probe's header/body alignment gate.
/// AF-PR3B verdict (ARC-107): the caret paints at the cell's outer edge
/// (spans edge+3 .. edge+13); an active header label reserves this gutter
/// on the caret side so glyphs and the triangle never share an x.
pub const HEADER_CARET_GUTTER: f32 = 16.0;
/// Painted by hand (a widget's own centering is what mis-aligned it):
/// layout job -> galley -> painter, with a full-cell click target.
fn header_cell(
    ui: &mut egui::Ui,
    active_col: usize,
    asc: bool,
    col: usize,
    label: &str,
    right: bool,
) -> egui::Response {
    let active = sort_indicator(active_col, col, asc).is_some();
    let cell = ui.max_rect();
    let w = (cell.width() - 2.0).max(24.0);
    // the active column yields its caret side to the caret: a truncated
    // label ellipsizes before it reaches the triangle (closes the narrow
    // column case at every resize floor)
    let w = (w - if active { HEADER_CARET_GUTTER } else { 0.0 }).max(12.0);
    // one styled section (the old RichText: weak / strong-when-active)
    let mut job = egui::text::LayoutJob::default();
    let skin = crate::skin::active(ui.ctx());
    job.append(
        label,
        0.0,
        egui::TextFormat::simple(
            ui.style().text_styles[&egui::TextStyle::Body].clone(),
            if skin {
                // the bronze-head labels are the heading gold (the mockup),
                // the active column the brighter focus gold
                if active {
                    crate::skin::ink::FOCUS
                } else {
                    crate::skin::ink::GOLD
                }
            } else if active {
                ui.visuals().strong_text_color()
            } else {
                ui.visuals().weak_text_color()
            },
        ),
    );
    job.wrap.max_width = w;
    job.wrap.max_rows = 1;
    job.wrap.overflow_character = Some('\u{2026}');
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let y = cell.center().y - galley.rect.center().y;
    let x = if right {
        // the right-aligned body labels end at the cell's right edge;
        // the header shares that exact right edge (probe-pinned)
        cell.max.x - galley.rect.width()
    } else {
        cell.min.x
    };
    ui.painter()
        .galley(egui::pos2(x, y), galley.clone(), ui.visuals().text_color());
    // the label consumed the cell: the click target is the whole header
    // cell (as the old button)
    // Register the interaction on the full cell. A one-pixel allocation leaves
    // most of the header looking like decorative space to the window drag path.
    let resp = ui.allocate_rect(cell, egui::Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    set_a11y_label(&resp, egui::Role::Button, true, format!("Sort by {label}"));
    if let Some(asc) = sort_indicator(active_col, col, asc) {
        let r = cell;
        // AF-PR3B verdict (ARC-107): a right-aligned header label occupies the
        // cell's right edge, so the caret mirrors to the left edge there —
        // never inside the glyph band.
        let cx = if skin {
            // the mockup rides the caret directly after the label (the bronze
            // head has no gutter at the column's far edge)
            if right {
                x - 12.0
            } else {
                x + galley.rect.width() + 12.0
            }
        } else if right {
            r.min.x + 8.0
        } else {
            r.right() - 8.0
        };
        let cy = r.center().y;
        let pts = if asc {
            [
                egui::pos2(cx - 5.0, cy + 2.5),
                egui::pos2(cx + 5.0, cy + 2.5),
                egui::pos2(cx, cy - 3.5),
            ]
        } else {
            [
                egui::pos2(cx - 5.0, cy - 2.5),
                egui::pos2(cx + 5.0, cy - 2.5),
                egui::pos2(cx, cy + 3.5),
            ]
        };
        let color = if skin {
            crate::skin::ink::GOLD
        } else {
            ui.visuals().text_color()
        };
        ui.painter().add(egui::Shape::convex_polygon(
            pts.to_vec(),
            color,
            egui::Stroke::NONE,
        ));
        // underline bar marks the active column across the whole header cell
        // (the skin's bronze head marks the active column with the bright
        // label + the caret instead of a bar across the band)
        if !skin {
            let stroke = egui::Stroke::new(1.5, color);
            ui.painter().line_segment(
                [
                    egui::pos2(r.min.x + 2.0, r.max.y - 1.0),
                    egui::pos2(r.max.x - 2.0, r.max.y - 1.0),
                ],
                stroke,
            );
        }
    }
    resp
}

#[cfg(test)]
mod header_cell_tests {
    use super::header_cell;

    #[test]
    fn the_sort_hit_target_covers_the_full_header_cell() {
        let ctx = egui::Context::default();
        let cell = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320.0, 36.0));
        let mut response = None;
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(cell),
                ..Default::default()
            },
            |ui| {
                ui.scope_builder(egui::UiBuilder::new().max_rect(cell), |ui| {
                    response = Some(header_cell(ui, 0, false, 0, "Addon", false));
                });
            },
        );
        out.drop_without_applying_deltas();
        let response = response.expect("the header must be painted");
        assert_eq!(response.rect, cell);
    }
}

/// AF-PR3B (item 10): an unknown size (0 = not measured yet, e.g. a list
/// seeded from the ini before the first scan) renders as the AFUI-18 dim
/// en-dash, never blank - "the size column never populates" read as a dead
/// column when the real gap was the empty string.
pub fn fmt_size(b: u64) -> String {
    if b >= 1 << 30 {
        format!("{:.1} GB", b as f64 / (1u64 << 30) as f64)
    } else if b >= 1 << 20 {
        format!("{:.1} MB", b as f64 / (1u64 << 20) as f64)
    } else if b >= 1 << 10 {
        format!("{} KB", b / 1024)
    } else if b > 0 {
        format!("{b} B")
    } else {
        "\u{2014}".to_string()
    }
}

fn cap_chars(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let cut: String = s.chars().take(n - 1).collect();
        format!("{cut}\u{2026}")
    }
}

/// AF-UX3b spec 6: longest version string shown in a cell. Long marketing
/// versions (the BlizzThreatPlates case) middle-ellipsize to this budget so
/// the Installed / Available columns keep a bounded content floor instead of
/// one row pushing the table wider than the window.
pub const VERSION_MAX_CHARS: usize = crate::design::col::VERSION_MAX_CHARS;

/// AF-UX3b spec 6: middle ellipsis. Keeps the head and the tail of a long
/// token joined by one ellipsis character: the head identifies the product
/// line, the tail carries the build / suffix that distinguishes versions
/// (a trailing "…" would hide it). The result is ONE line - never a hard
/// wrap mid-token - and stays a sane width at any viewport.
///
/// `max_chars` counts characters of the RESULT (head + U+2026 + tail). A
/// string that already fits is returned unchanged; degenerate budgets (< 40
/// result chars, i.e. no room for head + U+2026 + tail) return the input
/// and leave the column's own truncation to handle the viewport.
/// AF-UI2-C3 (F-09): the DELIMITER-aware middle ellipsis inside the
/// existing 22-char budget: the head ends at the last `-`/`.`/`_` boundary
/// at >= 8 chars (else hard cut), the tail starts at the first boundary
/// leaving >= 6 chars (else hard cut). `BlizzThreatPlates…1.4.9`, not
/// `BlizzThreatPla…er-1.4.9`. The budget tests of `middle_ellipsis`
/// stand: this only moves the cut to a word edge where one exists.
pub fn delimiter_ellipsis(s: &str, max_chars: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_chars || max_chars < 3 {
        return s.to_string();
    }
    let is_delim = |c: char| matches!(c, '-' | '.' | '_');
    let budget = max_chars - 1; // the ellipsis glyph
                                // no boundary to land on: the middle_ellipsis contract stands (the
                                // 22-budget / one-third-tail rule, pinned by the C1-era tests)
    let has_boundary = chars
        .iter()
        .enumerate()
        .any(|(i, c)| i >= 8 && i <= chars.len().saturating_sub(7) && is_delim(*c));
    if !has_boundary {
        return middle_ellipsis(s, max_chars);
    }
    let tail_min = 6usize; // the tail keeps >= 6 chars of identity
                           // head: the last boundary at >= 8 chars that leaves the tail room
    let head_max = (chars.len() - (tail_min + 1)).min(budget - 1);
    let mut head = (budget / 2).max(1).min(chars.len() - 2);
    for i in (8..=head_max).rev() {
        if is_delim(chars[i]) {
            head = i;
            break;
        }
    }
    // tail: the first boundary leaving >= 6 chars (the delimiter itself is
    // not carried into the tail)
    let mut tail = budget.saturating_sub(head).max(1);
    for i in (head + 1)..=(chars.len() - tail_min) {
        if is_delim(chars[i]) {
            tail = chars.len() - (i + 1);
            break;
        }
    }
    tail = tail.max(1).min(chars.len() - head - 1);
    let head_str: String = chars[..head].iter().collect();
    let tail_str: String = chars[chars.len() - tail..].iter().collect();
    format!("{head_str}\u{2026}{tail_str}")
}

/// AF-UI2-P1 (P1-2): the flow-banner truncation model (R-1's measured text
/// budget, the banner site). The label renders `! {msg}` in the STRONG body
/// face; the headless width probe (the `CHAR_W_SMALL` pattern, calibrated to
/// the strong-body face) derives the character budget from the pixel budget,
/// and the cut lands on a delimiter boundary (the R-1 `delimiter_ellipsis`
/// family, so a version-shaped tail stays a tail).
pub const BANNER_CHAR_W: f32 = 7.6;

/// The banner label's measured char advance (the strong-body face at the
/// zoom scale - the probe the budget is defined against).
pub fn banner_char_w(scale: f32) -> f32 {
    (BANNER_CHAR_W * crate::design::r#type::BODY_PT / crate::design::r#type::SMALL_PT
        * row_height_at(1.0, scale))
    .max(1.0)
}

/// P1-2: the banner label's pixel budget: the space left in the status line
/// after the clusters on its left and the dismiss target on its right, less
/// the two item-spacing gaps that separate them (panel width is what egui
/// reports as available once the left clusters are laid out).
pub fn banner_budget_px(left_avail: f32) -> f32 {
    (left_avail - crate::design::col::BANNER_DISMISS_W - 2.0 * crate::design::space::M).max(0.0)
}

/// P1-2: the truncated banner label. Budget in px (scale-carrying, like
/// every R-1 budget); under budget the message is verbatim, over it the
/// delimiter ellipsis cuts and the FULL text rides the tooltip.
pub fn banner_label(msg: &str, budget_px: f32, scale: f32) -> String {
    let max_chars = (budget_px / banner_char_w(scale)).floor() as usize;
    let cut = delimiter_ellipsis(msg, max_chars);
    // the delimiter rule walks to a real boundary - which can overshoot the
    // budget (the version cells have column slack; the banner does not: the
    // overshoot IS the clip). Budget first, boundary second (never worse).
    if cut.chars().count() <= max_chars.max(3) {
        cut
    } else {
        middle_ellipsis(msg, max_chars.max(3))
    }
}

/// AF-UI2-C3 (F-10, closes ARC-6 V7): version DISPLAY normalization -
/// a leading `v`/`V` is stripped for display only (installed + available
/// cells; tooltips and a11y keep the RAW string). `844`-style ids render
/// as-is; the strip applies to version-shaped strings (a digit follows).
pub fn display_version(v: &str) -> &str {
    if let Some(rest) = v.strip_prefix(['v', 'V']) {
        if rest.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            return rest;
        }
    }
    v
}

/// AF-UI2-C3 (UX P3-1): the startup log sentences (AFUI-13 §3's map,
/// capitalized). Trace extraction needs the addon name/key/folder words
/// in the lines; the phase sentences stay stable around them.
pub fn scan_done_log(matched: usize, unmatched: usize) -> String {
    if unmatched == 0 {
        format!("Listed {matched} addons from disk")
    } else {
        format!("Listed {matched} addons from disk - {unmatched} unmanaged folders")
    }
}

pub fn enrich_done_log(resolved: usize, unresolved: usize) -> String {
    format!("Identified sources: {resolved} matched, {unresolved} unmanaged")
}

/// AF-UI2-C3 (A-11): the Discover row buttons name their target (the
/// row's own Install/Web; short visible text, full a11y name).
pub fn discover_install_label(name: &str) -> String {
    format!("Install {name}")
}
pub fn discover_web_label(name: &str) -> String {
    format!("Web {name}")
}

/// AF-UI2-P1 (P2-4): the Discover `Web` verb renders its icon-only globe
/// variant at/below the 1200 pt window width (the word clipped to `W...` in
/// the narrow Actions column; the globe is unambiguous, the a11y name carries
/// the full target unchanged).
pub fn web_icon_only(window_w: f32) -> bool {
    window_w <= crate::design::col::WEB_ICON_MAX_W
}

/// AF-UI2-P1 (P2-9): the Trace window's content-fit body height. The fixed
/// 320 pt default painted a large empty box for a two-line trace: the body
/// rides the line count (the measured monospace row, scale-carrying) plus the
/// window's own chrome, clamped to the 200 pt floor / 360 pt cap (the lane's
/// contract: `content.height().min(360)`, the 480x200 floor kept).
pub fn trace_body_h(lines: usize, scale: f32) -> f32 {
    let row = row_height_at(crate::design::window::TRACE_LINE_H, scale);
    let chrome = row_height_at(crate::design::window::TRACE_CHROME_H, scale);
    (lines as f32 * row + chrome).clamp(200.0, 360.0)
}

/// AF-UI2-P1 (P2-5): the inert-control dim level: 55 % alpha (the lane's
/// measure). Applied to the field's inks (fg + frame), not the fill.
/// AF-PR3B (item 3): the P2-5 inert-dim was retired with the toolbar
/// scope (the filter now lives only on its tab); the tokens stay for the
/// shared dim-ink pattern and their tests.
#[allow(dead_code)] // the retired-P2-5 token (the ink test pins it)
pub const INERT_ALPHA: f32 = 140.0; // 55 % of 255, rounded

/// AF-UI2-P1 (P2-5): the inert-control dim: 55 % alpha on the widget inks
/// and the frame (the filter field's off-tab state - visible, quiet, NOT
/// disabled: the tooltip names the target). The lane's 55 % is measured on
/// the ink channel, applied to the foreground inks + the frame strokes (the
/// fill stays: a ghost fill over the bar is a second surface).
#[allow(dead_code)] // retired by AF-PR3B item 3 (the toolbar scope); test-pinned
pub fn dim_visuals_to_inert(visuals: &mut egui::Visuals) {
    let dim = |c: egui::Color32| c.gamma_multiply(INERT_ALPHA / 255.0);
    for w in [
        &mut visuals.widgets.noninteractive,
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
    ] {
        w.fg_stroke.color = dim(w.fg_stroke.color);
        w.bg_stroke.color = dim(w.bg_stroke.color);
    }
}

/// AF-UI2-P1 (P2-8): the Discover empty state's suggested query - a term
/// that resolves on every provider (the lane's named example).
pub fn discover_suggestion() -> &'static str {
    "WeakAuras"
}

/// AF-UI2-C3 (A-12): the dismiss controls have distinct a11y names
/// (two controls shared "Dismiss").
pub const PASTE_NOTE_DISMISS_NAME: &str = "Dismiss the clipboard note";
pub const SETTINGS_MSG_DISMISS_NAME: &str = "Dismiss the settings message";

pub fn middle_ellipsis(s: &str, max_chars: usize) -> String {
    let n = s.chars().count();
    if max_chars < 3 || n <= max_chars {
        return s.to_string();
    }
    // tail keeps a third of the budget (rounded up): version suffixes
    // (-r123, -Classic) are shorter than the product prefix they ride on
    let tail_n = ((max_chars - 1) / 3).max(1);
    let head_n = max_chars - 1 - tail_n;
    let head: String = s.chars().take(head_n).collect();
    let tail: String = s.chars().skip(n - tail_n).collect();
    format!("{head}\u{2026}{tail}")
}

/// AF-UX3b spec 6: the folder sub-line of an addon row. Folder names that
/// are the addon name (case-insensitive - 5 of 7 rows in the reviewed
/// screenshot showed the sub-line repeating the title) are dropped; a
/// bundle's extra folders still show, and "manual source" is appended for
/// hand-bound addons. Empty result = no sub-line rendered.
pub fn sub_line(folders: &[String], name: &str, manual: bool) -> String {
    let parts: Vec<&str> = folders
        .iter()
        .map(String::as_str)
        .filter(|f| !f.eq_ignore_ascii_case(name) && !f.trim().is_empty())
        .collect();
    let joined = parts.join(", ");
    if !manual {
        return joined;
    }
    if joined.is_empty() {
        "manual source".to_string()
    } else {
        format!("{joined}  -  manual source")
    }
}

/// AF-UX3b spec 6: the sort marker of a header cell. `Some(true)` ascending,
/// `Some(false)` descending, `None` = this column is not the sort column.
pub fn sort_indicator(active_col: usize, col: usize, asc: bool) -> Option<bool> {
    if active_col == col {
        Some(asc)
    } else {
        None
    }
}

/// AF-P3-b spec 5: an unmanaged row is a folder no provider claimed; the scan
/// marks it `ProviderKind::Zip` with `external_id = "local:<folder>"` (see
/// `core/src/engine/scan.rs`). Downstream code keys on the Zip provider, so the
/// fix lives in the LABEL only, never in the enum.
pub fn is_unmanaged_local(provider: ProviderKind, external_id: &str) -> bool {
    provider == ProviderKind::Zip && external_id.starts_with("local:")
}

/// AF-P3-b spec 5: the Source column / tooltip label of an addon row. Real
/// zip installs keep `ProviderKind::label()` ("Zip URL"); unmanaged local
/// folders were never installed from a URL, so "Zip URL" was a lie.
pub fn source_label(provider: ProviderKind, external_id: &str) -> String {
    if is_unmanaged_local(provider, external_id) {
        "Unmanaged (local folder)".to_string()
    } else {
        provider.label().to_string()
    }
}

/// AF-P3-b spec 4: the Discover results line. The search fetches all pages up
/// to `cap` (the worker's `SEARCH_CAP`); when results are capped the line says
/// so, with the provider-reported total when it is known. `total == 0` means
/// the provider meta carried no count.
pub fn discover_results_text(shown: usize, total: u32, cap: usize) -> String {
    let known_total = total as usize;
    if known_total > shown {
        format!("Showing {shown} of {known_total} results - refine your query to see more.")
    } else if shown >= cap {
        format!("Showing first {shown} results - the provider caps search results.")
    } else {
        format!(
            "{} result{}. Click a column header to sort all of them.",
            shown,
            if shown == 1 { "" } else { "s" }
        )
    }
}

/// AF-P3-b spec 3: the accessibility text of an addons-table row: name,
/// source label, installed version, state word. One string, one source: the
/// row's checkbox carries it (below), so a screen reader reads the whole row
/// at the first focus stop.
///
/// SCOPE (sensible minimum, not a full AT UX audit - documented in
/// docs/KEYBOARD.md): every interactive widget has a non-empty text label;
/// the icon-only state badges mirror their state as accessible text; the
/// table is exposed as labeled rows, not as a structured grid with
/// row/column headers (egui 0.37 emits per-widget names to AccessKit; grid
/// semantics are an egui limitation, not a shortcut we skipped).
pub fn row_a11y_text(
    a: &addons_forever_core::store::AddonState,
    available: Option<&str>,
    status: &str,
) -> String {
    // AF-UI2-C3 (A-5): the Available version rides the name - the core
    // job is "which addon has an update, to what", and the state word
    // alone never told a screen-reader user the target version.
    let avail = available
        .map(|v| format!(", available {v}"))
        .unwrap_or_default();
    format!(
        "{}, {}, installed {}{}, {}",
        a.name,
        source_label(a.provider, &a.external_id),
        a.installed_version.as_deref().unwrap_or("unknown"),
        avail,
        status
    )
}

/// AF-UI2-C3 (A-4): the row's full accessible name - the row text with
/// the selection state baked in ("names state the state"; egui 0.37's
/// `WidgetInfo::selected` carries the boolean, and the name repeats it in
/// the words the screen reader speaks).
pub fn row_a11y_name(row_text: &str, selected: bool) -> String {
    format!(
        "{row_text} \u{2014} {}",
        if selected { "selected" } else { "not selected" }
    )
}

/// AF-UI2-C3 (A-4): the header checkbox name encodes the TRI-state -
/// AccessKit has `Checked::Mixed`, egui 0.37's `WidgetInfo` has no field
/// for it, so none/some/all lives in the name (the only channel that
/// reaches the screen reader).
pub fn header_a11y_name(tri: Option<bool>) -> String {
    let word = match tri {
        Some(true) => "all",
        Some(false) => "none",
        None => "some",
    };
    format!("Select all visible addons: {word} selected")
}

/// AF-P3-b spec 3: the state word of a row, for [`row_a11y_text`]. The
/// visible badges (AF-UX3b spec 5) map 1:1 onto these words.
pub fn row_status_word(
    unmanaged: bool,
    has_update: bool,
    ignored: bool,
    failed: bool,
    running: bool,
) -> &'static str {
    // order = the badge's visual priority in the row builder
    if running {
        "working"
    } else if failed {
        "failed"
    } else if unmanaged {
        "unmanaged local folder"
    } else if ignored {
        "ignored"
    } else if has_update {
        "update available"
    } else {
        "up to date"
    }
}

/// AF-P3-b spec 3: mirror a widget's state into the platform accessibility
/// layer. egui 0.37 emits `WidgetInfo` to AccessKit when a screen reader is
/// active; plain glyphs ("✕", "⚠") carry no readable text, so every
/// icon-only control registers its label here (and keeps the hover text for
/// mouse users - hover text alone is NOT enough for the a11y tree).
pub fn set_a11y_label(resp: &egui::Response, role: egui::Role, enabled: bool, label: String) {
    resp.widget_info(move || egui::WidgetInfo::labeled(role, enabled, label.clone()));
}

/// AF-P3-c spec 3: the Settings autodetect preview cache. The probe (real:
/// `config::autodetect_addons_dir`, the candidate-root disk stat scan) runs
/// ONLY when `dirty` is set - on tab open, form flavor change, or the Rescan
/// press - never per frame. Pure + injected: the counting-wrapper test drives
/// it with a counting fake probe (the "called <= 1 per tab-open / flavor
/// change" assertion).
pub fn autodetect_preview(
    cache: &mut Option<Option<std::path::PathBuf>>,
    dirty: &mut bool,
    flavor: addons_forever_core::flavor::Flavor,
    probe: &dyn Fn(addons_forever_core::flavor::Flavor) -> Option<std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    if *dirty {
        *cache = Some(probe(flavor));
        *dirty = false;
    }
    cache.clone().flatten()
}

pub fn discover_tab(app: &mut AppGui, ui: &mut egui::Ui) {
    let mut cmds: Vec<Cmd> = Vec::new();
    let installed: Vec<String> = app.addons.iter().map(|a| a.key.clone()).collect();
    let busy = app.busy.clone();
    // AF-PR3B (item 2): the fields' text for the copy shortcut (the `d`
    // borrow owns them this frame; registered when the borrow ends)
    let mut reg: Vec<(egui::Id, String)> = Vec::new();
    // AF-P3-b spec 7: Discover sort save request, sent after the borrow ends.
    let mut dsort_save: Option<(usize, bool)> = None;
    // ARC-124 phase 4: the vanilla skin drives the Discover chrome (02/03).
    // Dark-only (the frame's `skin_on`); Light keeps the classic widgets.
    let skin = app.skin_on;

    {
        let d = &mut app.discover;

        ui.horizontal(|ui| {
            ui.style_mut().spacing.interact_size.y = crate::design::control::HEIGHT;
            // AF-PR3B (item 4): the toolbar's shared label column (the
            // combo occupies it; the URL row's label mirrors the width -
            // the two fields share one left x)
            if skin {
                // ARC-124: the steel combo face + the separately-drawn brass
                // arrow behind the SAME ComboBox (same id, same popup, same
                // keyboard semantics; the popup's own visuals come from the
                // global style, so the strip cannot leak into it).
                let rect = {
                    let mut r = ui.available_rect_before_wrap();
                    r.max = r.min
                        + egui::vec2(
                            crate::design::col::DISCOVER_LABEL_W,
                            crate::design::control::HEIGHT,
                        );
                    r
                };
                crate::skin::ctl::combo_face(ui, rect);
                let saved = crate::skin::ctl::push_strip(ui, crate::skin::ink::IVORY);
                let resp = egui::ComboBox::from_id_salt("disc-provider")
                    .width(crate::design::col::DISCOVER_LABEL_W)
                    .icon(|ui, _rect, _vis, _open| {
                        let _ = ui;
                    })
                    .selected_text(
                        egui::RichText::new(d.provider.label()).color(crate::skin::ink::IVORY),
                    )
                    .show_ui(ui, |ui| {
                        ui.label(egui::RichText::new("searchable sources").weak().small());
                        for p in [
                            ProviderKind::Curse,
                            ProviderKind::WowUpHub,
                            ProviderKind::Tukui,
                        ] {
                            ui.selectable_value(&mut d.provider, p, p.label());
                        }
                    });
                crate::skin::ctl::pop_strip(ui, saved);
                if resp.response.has_focus() {
                    crate::skin::paint_focus_ring(ui.painter(), rect, 2.0);
                }
                crate::skin::paint_hover_glow(ui, rect, resp.response.id, resp.response.hovered());
            } else {
                egui::ComboBox::from_id_salt("disc-provider")
                    .width(crate::design::col::DISCOVER_LABEL_W)
                    .selected_text(d.provider.label())
                    .show_ui(ui, |ui| {
                        ui.label(egui::RichText::new("searchable sources").weak().small());
                        for p in [
                            ProviderKind::Curse,
                            ProviderKind::WowUpHub,
                            ProviderKind::Tukui,
                        ] {
                            ui.selectable_value(&mut d.provider, p, p.label());
                        }
                    });
            }
            let bw = crate::design::col::DISCOVER_ACTION_W;
            let w = (ui.available_width() - bw - ui.spacing().item_spacing.x).max(160.0);
            let resp = if skin {
                // the recessed query well + the brass magnifier (the mockup's
                // field ornament; no accelerator chip on this one)
                let rect = {
                    let mut r = ui.available_rect_before_wrap();
                    r.max = r.min + egui::vec2(w, 30.0);
                    r
                };
                crate::skin::ctl::paint_face(ui, crate::skin::ctl::Part::Inset, rect, false);
                let saved = crate::skin::ctl::push_strip(ui, crate::skin::ink::IVORY);
                let resp = ui.add_sized(
                    [w, 30.0],
                    egui::TextEdit::singleline(&mut d.query)
                        .hint_text("search addons…")
                        .margin(egui::Margin {
                            left: 26,
                            right: 8,
                            top: 4,
                            bottom: 4,
                        }),
                );
                crate::skin::ctl::pop_strip(ui, saved);
                crate::skin::ctl::field_ornaments(ui, rect, "");
                if resp.has_focus() {
                    crate::skin::paint_focus_ring(ui.painter(), rect, 2.0);
                }
                resp
            } else {
                ui.add_sized(
                    [w, 30.0],
                    egui::TextEdit::singleline(&mut d.query).hint_text("search addons…"),
                )
            };
            reg.push((resp.id, d.query.clone()));
            let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let clicked = if skin {
                crate::skin::ctl::button_at(
                    ui,
                    crate::skin::ctl::Part::Crimson,
                    "Search",
                    &crate::skin::font::action(),
                    crate::skin::ink::IVORY,
                    egui::vec2(bw, 30.0),
                    true,
                    None,
                )
                .clicked()
            } else {
                ui.add_sized(
                    [bw, 30.0],
                    egui::Button::new(egui::RichText::new("Search").strong()),
                )
                .clicked()
            };
            if (clicked || enter) && d.query.trim().len() >= 2 {
                let q = d.query.trim().to_string();
                let gen = d.start_search(&q);
                d.page = 0;
                cmds.push(Cmd::Search {
                    provider: d.provider,
                    query: q,
                    page: 0,
                    gen,
                });
            }
        });

        ui.horizontal(|ui| {
            ui.style_mut().spacing.interact_size.y = crate::design::control::HEIGHT;
            // AF-PR3B (item 4): the label rides the SAME label column as
            // the provider combo above, and Install shares the Search
            // button's width (the field and the button columns of the two
            // rows align: one grid, not two toolbars)
            let label_col = egui::vec2(
                crate::design::col::DISCOVER_LABEL_W,
                crate::design::control::HEIGHT,
            );
            if skin {
                // the mockup's chain-link mark in the label's left gutter:
                // the SAME box the classic path allocates (the cursor steps
                // by label_col exactly); the live text is the SAME string,
                // inset by the mark's lane
                // Advance the parent by the same width as the source combo.
                // A child draws inside that slot without rewinding the cursor.
                let rect = ui.allocate_exact_size(label_col, egui::Sense::hover()).0;
                let mut text_rect = rect;
                text_rect.min.x += 27.0;
                let mut label = ui.new_child(
                    egui::UiBuilder::new().max_rect(text_rect)
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                );
                label.add(egui::Label::new(egui::RichText::new("Install from URL").weak())
                    .truncate().selectable(false));
                let tex = crate::skin::textures(ui.ctx());
                let isz = 14.0f32.min(label_col.y * 0.5);
                tex.paint_mark(
                    ui.painter(),
                    egui::Rect::from_center_size(
                        egui::pos2(rect.min.x + 8.0 + isz / 2.0, rect.center().y),
                        egui::vec2(isz, isz),
                    ),
                    "chain",
                    crate::skin::ink::PROVIDER,
                );
            } else {
                ui.add_sized(
                    label_col,
                    egui::Label::new(egui::RichText::new("Install from URL:").weak()),
                );
            }
            let bw = crate::design::col::DISCOVER_ACTION_W;
            let w = (ui.available_width() - bw - ui.spacing().item_spacing.x).max(160.0);
            let resp = if skin {
                let rect = {
                    let mut r = ui.available_rect_before_wrap();
                    r.max = r.min + egui::vec2(w, 30.0);
                    r
                };
                crate::skin::ctl::paint_face(
                    ui,
                    crate::skin::ctl::Part::Inset,
                    rect,
                    false,
                );
                let saved = crate::skin::ctl::push_strip(ui, crate::skin::ink::IVORY);
                let resp = ui.add_sized(
                    [w, 30.0],
                    egui::TextEdit::singleline(&mut d.url)
                        .hint_text("Enter a project link, ID, slug or .zip URL…")
                        .margin(egui::Margin::symmetric(8, 4)),
                );
                crate::skin::ctl::pop_strip(ui, saved);
                if resp.has_focus() {
                    crate::skin::paint_focus_ring(ui.painter(), rect, 2.0);
                }
                resp
            } else {
                ui.add_sized(
                    [w, 30.0],
                    egui::TextEdit::singleline(&mut d.url).hint_text(
                        "github.com/owner/repo  ·  curseforge.com/wow/addons/<slug>  ·  wowinterface.com/downloads/info1234  ·  Tukui slug  ·  direct .zip URL",
                    ),
                )
            };
            if skin {
                resp.clone().on_hover_text(
                    "GitHub repository, CurseForge project URL or ID, WoWInterface file URL, Tukui slug or direct .zip URL",
                );
            }
            reg.push((resp.id, d.url.clone()));
            let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let install_clicked = if skin {
                crate::skin::ctl::button_at(
                    ui,
                    crate::skin::ctl::Part::Steel,
                    "Install",
                    &crate::skin::font::action(),
                    crate::skin::ink::GOLD,
                    egui::vec2(bw, 30.0),
                    !d.url.trim().is_empty(),
                    None,
                )
                .clicked()
            } else {
                ui.add_sized([bw, 30.0], egui::Button::new("Install"))
                    .clicked()
            };
            if (install_clicked || enter) && !d.url.trim().is_empty() {
                // AF-UI2-C1 (AFUI-1a): installs arm the apply phase.
                app.applying.start(1);
                cmds.push(Cmd::InstallUrl(d.url.trim().to_string()));
            }
        });
        // AF-PR3B (review round 2, item 5): the Paste button is GONE.
        // Pasting into the URL field is native: Ctrl+V works (winit paste
        // events), and egui's text fields carry the standard right-click
        // context menu (Paste / Select all) on Windows. The AF-P3-c seam
        // read (Cmd::ClipboardRead -> Ev::ClipboardText) stays for the
        // Settings folder picker, whose field is a native dialog path.
        if let Some(note) = &app.paste_note {
            ui.weak(egui::RichText::new(note.clone()).color(tone(ui, Tone::Warn)));
        }

        ui.horizontal(|ui| {
            if d.searching {
                // AF-UI2-C3 (A-10): named - the label beside it is text
                let sp = ui.spinner();
                set_a11y_label(&sp, egui::Role::Status, true, "working: search".into());
                if skin {
                    ui.colored_label(crate::skin::ink::VALUE, "loading all results…");
                } else {
                    ui.weak("loading all results…");
                }
            } else if !d.items.is_empty() {
                // AF-P3-b spec 4: a capped fetch says "showing N of M" (the
                // provider total when it reports one, the cap when it does
                // not) - the old line claimed every result.
                if d.partial {
                    // AF124 (Audit D3): a failed page after good pages is
                    // partial results, never the cap message and never a
                    // silent success.
                    let t = ui.label(
                        egui::RichText::new(
                            "The provider stopped early; these results are incomplete.",
                        )
                        .color(tone(ui, Tone::Warn)),
                    );
                    set_a11y_label(&t, egui::Role::Alert, true, "search incomplete".into());
                    ui.label("current results are kept.");
                }
                let txt = discover_results_text(d.items.len(), d.total, crate::worker::SEARCH_CAP);
                let capped =
                    d.total as usize > d.items.len() || d.items.len() >= crate::worker::SEARCH_CAP;
                if capped {
                    ui.weak(egui::RichText::new(txt).color(tone(ui, Tone::Warn)));
                } else if skin {
                    // 03: the live results line in the skin's value ink
                    ui.label(
                        egui::RichText::new(txt)
                            .color(crate::skin::ink::VALUE)
                            .strong(),
                    );
                } else {
                    ui.weak(txt);
                }
            } else if matches!(d.phase, crate::app::SearchPhase::Failed) {
                // AF124 (Audit D3): a failed search states its own cause;
                // it is not presented as an empty result set.
                let msg = d
                    .error
                    .clone()
                    .unwrap_or_else(|| "The search could not be completed.".to_owned());
                let t = ui.label(egui::RichText::new(msg).color(tone(ui, Tone::Bad)));
                set_a11y_label(&t, egui::Role::Alert, true, "search failed".into());
            }
        });

        let mut items = d.items.clone();
        {
            let col = d.sort_col;
            let asc = d.sort_dir;
            items.sort_by(|a, b| {
                let ord = match col {
                    1 => a.author.cmp(&b.author),
                    2 => a.size.cmp(&b.size).then(a.name.cmp(&b.name)),
                    3 => a.downloads.unwrap_or(0).cmp(&b.downloads.unwrap_or(0)),
                    4 => a.updated_at.cmp(&b.updated_at),
                    _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                };
                if asc {
                    ord
                } else {
                    ord.reverse()
                }
            });
        }
        let dcol = d.sort_col;
        let dasc = d.sort_dir;
        let d_searching = d.searching;
        let mut dsort: Option<usize> = None;
        ui.visuals_mut().widgets.noninteractive.bg_stroke = egui::Stroke::NONE;
        ui.visuals_mut().widgets.hovered.bg_stroke = egui::Stroke::NONE;
        if items.is_empty() && !d_searching {
            let mut cta_search: Option<String> = None;
            if skin {
                let panel = ui.available_rect_before_wrap();
                crate::skin::ctl::paint_table_ground(ui, panel);
                crate::skin::ctl::panel_frame(ui, panel);
            }
            let mut build = |ui: &mut egui::Ui| {
                ui.add_space(crate::design::space::SECTION_TOP);
                if skin {
                    let room = ui.available_rect_before_wrap();
                    if room.height() >= 278.0 && room.width() >= 208.0 {
                        let side = 72.0;
                        let center = egui::pos2(room.center().x, room.min.y + side * 0.5 + 6.0);
                        let slot = egui::Rect::from_center_size(center, egui::vec2(side, side));
                        ui.add_space(side + 18.0);
                        crate::skin::ctl::slot_frame(ui, slot, "compass");
                        let reach = (room.width() * 0.4).min(162.0);
                        for sign in [-1.0, 1.0] {
                            let a = center + egui::vec2(sign * 51.0, 0.0);
                            let b = center + egui::vec2(sign * reach, 0.0);
                            let ink = crate::skin::ink::GOLD.linear_multiply(0.65);
                            ui.painter()
                                .line_segment([a, b], egui::Stroke::new(1.0, ink));
                            crate::skin::ctl::diamond(ui.painter(), a, 2.7, ink);
                        }
                    }
                    if d.query.trim().is_empty() {
                        ui.label(
                            egui::RichText::new("Discover addons")
                                .font(crate::skin::font::group_heading())
                                .color(crate::skin::ink::GOLD),
                        );
                    }
                } else {
                    ui.add(art(
                        ui.ctx(),
                        ART_EMPTY_DISCOVER,
                        "bytes://empty-discover.png",
                        96.0,
                        96.0,
                    ));
                }
                ui.add_space(crate::design::space::M);
                let empty_msg = if matches!(d.phase, crate::app::SearchPhase::Failed)
                    && !d.draft_dirty()
                {
                    // AF124 (Audit D3): the completed failure keeps its own
                    // wording; it never masquerades as "no results".
                    d.error.clone().unwrap_or_else(|| {
                        "The search could not be completed. Check your connection, then try again."
                            .to_owned()
                    })
                } else if matches!(d.phase, crate::app::SearchPhase::Empty) && !d.draft_dirty() {
                    // AF124: "no results" only for a completed response that
                    // still matches the visible draft and provider.
                    format!(
                        "No results for {:?}. Try different keywords, a spellcheck pass, or another source.",
                        d.sub_query
                    )
                } else if d.query.trim().is_empty() {
                    if skin {
                        "Enter an addon name above and press Search.".to_owned()
                    } else {
                        "Pick a source, type a name and press Search. Results are filtered to addons that support WoW: Forever.".to_owned()
                    }
                } else {
                    // Typing alone is not a completed empty search: prompt
                    // to run it instead of claiming the query came up short.
                    "Press Search to look up the text you typed.".to_owned()
                };
                if skin {
                    // ivory over the wash (the mockup's body line)
                    ui.label(
                        egui::RichText::new(empty_msg)
                            .color(crate::skin::ink::IVORY)
                            .size(crate::design::r#type::BODY_PT),
                    );
                } else {
                    ui.label(empty_msg);
                }
                if skin && d.query.trim().is_empty() {
                    ui.label(format!(
                        "Only addons compatible with {} will appear.",
                        app.cfg.app.flavor.label()
                    ));
                }
                // AF-UI2-P1 (P2-8): the empty state offers a way out - a
                // ghost/outline CTA that fills the query with a known-good
                // term and runs the search (the primary Search verb stays on
                // the bar; this is the second-order exit)
                ui.add_space(crate::design::space::L);
                let cta_label = format!("Try \u{201c}{}\u{201d}", discover_suggestion());
                let cta = if skin {
                    // the lacquer-red suggestion verb (02)
                    crate::skin::ctl::button(
                        ui,
                        crate::skin::ctl::Part::Crimson,
                        &cta_label,
                        &crate::skin::font::action(),
                        crate::skin::ink::IVORY,
                        32.0,
                        14.0,
                        true,
                        None,
                    )
                } else {
                    ui.button(cta_label)
                };
                set_a11y_label(
                    &cta,
                    egui::Role::Button,
                    true,
                    format!("Search for {}", discover_suggestion()),
                );
                cta.clone().on_hover_text(crate::design::tip(
                    "Fill the query and search",
                    discover_suggestion(),
                ));
                if cta.clicked() {
                    cta_search = Some(discover_suggestion().to_string());
                }
                ui.add_space(crate::design::space::SECTION_TOP);
            };
            if skin {
                let mut inset = crate::rail::framed_content(ui);
                let ui = &mut inset;
                let top = ((ui.available_height() - 310.0) * 0.5).max(0.0);
                let finish_rail = crate::rail::begin(ui, true);
                let out = egui::ScrollArea::vertical()
                    .min_scrolled_height(0.0)
                    .scroll_bar_visibility(
                        egui::containers::scroll_area::ScrollBarVisibility::VisibleWhenNeeded,
                    )
                    .id_salt("af-discover-idle")
                    .auto_shrink(egui::Vec2b::new(false, false))
                    .show(ui, |ui| {
                        ui.add_space(top);
                        ui.vertical_centered(|ui| build(ui));
                    });
                finish_rail(ui, &out);
            } else {
                ui.vertical_centered(|ui| build(ui));
            }
            if let Some(q) = cta_search {
                d.query = q.clone();
                let gen = d.start_search(&q);
                d.page = 0;
                cmds.push(Cmd::Search {
                    provider: d.provider,
                    query: q,
                    page: 0,
                    gen,
                });
            }
        }
        // Resolve inside body.rows so offscreen results never fill the queue.
        if !items.is_empty() || d_searching {
            const DISCOVER_INSTALL_W: f32 = 110.0;
            const DISCOVER_MIN: [f32; 5] = [150.0, 80.0, 52.0, 62.0, 60.0];
            if app.discover_cols.is_empty() {
                app.discover_cols = vec![360.0, 120.0, 70.0, 78.0, 80.0];
            }
            let pad = CELL_PAD;
            let mut content: [f32; 5] = [150.0, 80.0, 52.0, 62.0, 60.0];
            for (slot, label) in
                content
                    .iter_mut()
                    .zip(["Addon", "Author", "Size", "Downloads", "Updated"])
            {
                // AF-PR3B verdict (ARC-107): header + caret gutter floor,
                // so the sort caret never paints on the header label
                let floor = est_text_w(ui, label, false, false) + pad + HEADER_CARET_GUTTER;
                *slot = (*slot).max(floor);
            }
            for it in items.iter() {
                content[0] = content[0].max(est_text_w(ui, &it.name, false, true) + pad);
                content[1] = content[1]
                    .max(est_text_w(ui, it.author.as_deref().unwrap_or(""), true, false) + pad);
                content[2] = content[2]
                    .max(est_text_w(ui, &fmt_size(it.size.unwrap_or(0)), true, false) + pad);
                content[3] = content[3].max(
                    est_text_w(
                        ui,
                        &it.downloads.map(fmt_count).unwrap_or_default(),
                        true,
                        false,
                    ) + pad,
                );
                content[4] = content[4].max(
                    est_text_w(
                        ui,
                        &it.updated_at.map(fmt_date).unwrap_or_default(),
                        true,
                        false,
                    ) + pad,
                );
            }
            let spacing = ui.spacing().item_spacing.x;
            let table_avail =
                ui.available_width() - DISCOVER_INSTALL_W - spacing - crate::rail::reserve(skin);
            // a single marketing-titled result must not drive every column to
            // its minimum: cap each content floor at a share of the table width
            for c in content.iter_mut() {
                *c = c.min(table_avail * 0.45);
            }
            let (dw, dscale) = fit_widths(
                &app.discover_cols,
                &content,
                &DISCOVER_MIN,
                table_avail,
                spacing,
                !app.discover_fitted,
            );
            // AF-PR3B (item 9): same first-layout -> px conversion as the
            // addons table (user widths own the layout afterwards)
            if !app.discover_fitted {
                app.discover_cols = dw.clone();
                app.discover_fitted = true;
            }
            let mut ddrag = [0.0f32; 5];
            // ARC-124 phase 4: the skinned results panel (03) - the solid
            // table ground, the bronze head band with the live labels riding
            // above it, the mockup's panel keyline, and the guide's row
            // stripes. All painted BEFORE the builder borrows `ui` on the
            // same insertion-ordered layer (the addons table's pattern).
            let saved_faint = if skin {
                let avail = ui.available_rect_before_wrap();
                crate::skin::ctl::paint_table_ground(ui, avail);
                let band = egui::Rect::from_min_size(
                    avail.min,
                    egui::vec2(avail.width(), table_header_height(app.cfg.ui.scale) + 1.0),
                );
                let mut boundaries = Vec::with_capacity(dw.len());
                let mut x = avail.min.x;
                for cw in dw.iter() {
                    x += *cw;
                    boundaries.push(x);
                    x += spacing;
                }
                crate::skin::ctl::table_head_band(ui, band, &boundaries, app.cfg.ui.scale);
                crate::skin::ctl::panel_frame(ui, avail);
                let v = ui.visuals_mut();
                let saved = (v.faint_bg_color, v.selection.bg_fill);
                v.faint_bg_color = crate::skin::ink::ROW_ODD;
                v.selection.bg_fill = crate::skin::ink::SEL_LEFT;
                Some(saved)
            } else {
                None
            };
            let finish_rail = crate::rail::begin(ui, skin);
            let out = TableBuilder::new(ui)
                .striped(true)
                .id_salt("discover-table")
                .scroll_bar_visibility(crate::rail::visibility(skin))
                .column(Column::exact(dw[0]))
                .column(Column::exact(dw[1]))
                .column(Column::exact(dw[2]))
                .column(Column::exact(dw[3]))
                .column(Column::exact(dw[4]))
                .column(Column::exact(DISCOVER_INSTALL_W))
                .header(table_header_height(app.cfg.ui.scale), |mut h| {
                    h.col(|ui| {
                        if header_cell(ui, dcol, dasc, 0, "Addon", false).clicked() {
                            dsort = Some(0);
                        }
                        if let Some(dx) = resize_strip(ui) {
                            ddrag[0] = dx;
                        }
                    });
                    h.col(|ui| {
                        if header_cell(ui, dcol, dasc, 1, "Author", false).clicked() {
                            dsort = Some(1);
                        }
                        if let Some(dx) = resize_strip(ui) {
                            ddrag[1] = dx;
                        }
                    });
                    // AF-PR3B (item 4): the numeric headers align with
                    // their right-aligned cells (one shared right edge per
                    // column, header + body)
                    h.col(|ui| {
                        if header_cell(ui, dcol, dasc, 2, "Size", true).clicked() {
                            dsort = Some(2);
                        }
                        if let Some(dx) = resize_strip(ui) {
                            ddrag[2] = dx;
                        }
                    });
                    h.col(|ui| {
                        if header_cell(ui, dcol, dasc, 3, "Downloads", true).clicked() {
                            dsort = Some(3);
                        }
                        if let Some(dx) = resize_strip(ui) {
                            ddrag[3] = dx;
                        }
                    });
                    h.col(|ui| {
                        if header_cell(ui, dcol, dasc, 4, "Updated", false).clicked() {
                            dsort = Some(4);
                        }
                        if let Some(dx) = resize_strip(ui) {
                            ddrag[4] = dx;
                        }
                    });
                    h.col(|ui| {
                        // AF-PR3B (item 4): vertically centered like the
                        // painted header labels (the raw weak label rode
                        // the cell's top edge, 2.5 pt above the others)
                        ui.scope_builder(
                            egui::UiBuilder {
                                layout: Some({
                                    let mut l = egui::Layout::top_down(egui::Align::LEFT);
                                    l.main_align = egui::Align::Center;
                                    l
                                }),
                                ..Default::default()
                            },
                            |ui| {
                                ui.weak("Install");
                            },
                        );
                    });
                })
                .body(|body| {
                    body.rows(
                        discover_row_height(app.cfg.ui.scale).max(if skin { 56.0 } else { 0.0 }),
                        items.len(),
                        |mut row| {
                            let it = &items[row.index()];
                            let key = format!("{}:{}", it.provider.as_str(), it.external_id);
                            let is_installed = installed.contains(&key);
                            row.col(|ui| {
                                // AF124 (Audit C1 / D4): the result row shows
                                // the SAME identity art as My Addons - a 48 pt
                                // framed image lane at desktop widths, the
                                // project's own thumbnail, initials while
                                // unresolved, and NO artwork column at all in
                                // the cramped band (the row then reads like
                                // the compact My Addons rows).
                                let cell = ui.max_rect();
                                let show_lane = app.skin_on && cell.width() >= 190.0;
                                let lane_w = 48.0 + 8.0;
                                let tex = if show_lane {
                                    let installed_row = app.addons.iter().find(|row| {
                                        row.provider == it.provider
                                            && row.external_id == it.external_id
                                    });
                                    let dirs = installed_row
                                        .map(|a| a.folders.clone())
                                        .unwrap_or_default();
                                    let art = it
                                        .icon_url
                                        .clone()
                                        .filter(|url| {
                                            addons_forever_core::icons::provider_image_allowed(
                                                it.provider.as_str(),
                                                url,
                                            )
                                        })
                                        .or_else(|| {
                                            installed_row
                                                .and_then(crate::project_icons::installed_art)
                                                .map(str::to_owned)
                                        });
                                    app.project_icon_slot(
                                        it.provider.as_str(),
                                        &it.external_id,
                                        art.as_deref(),
                                        &dirs,
                                        &mut cmds,
                                    )
                                } else {
                                    None
                                };
                                ui.horizontal(|ui| {
                                    if show_lane {
                                        let isz = 48.0;
                                        let slot = egui::Rect::from_center_size(
                                            egui::pos2(
                                                ui.cursor().min.x + isz * 0.5,
                                                cell.center().y,
                                            ),
                                            egui::vec2(isz, isz),
                                        );
                                        crate::skin::ctl::project_art_slot(
                                            ui,
                                            slot,
                                            tex.as_ref(),
                                            &it.name,
                                            2.0,
                                        );
                                        if tex.is_none() {
                                            let hint = app.icon_hint(
                                                it.provider.as_str(),
                                                &it.external_id,
                                                it.icon_url.as_deref(),
                                            );
                                            ui.interact(
                                                slot,
                                                ui.scope_id().with(("af3-discover", &key)),
                                                egui::Sense::hover(),
                                            )
                                            .on_hover_text(hint);
                                        }
                                        ui.add_space(lane_w);
                                    }
                                    row_text_column(ui, cell, skin, |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(&it.name).strong(),
                                            )
                                            .truncate()
                                            .selectable(false),
                                        );
                                        if let Some(desc) =
                                            it.description.as_deref().filter(|s| !s.is_empty())
                                        {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(desc).small().weak(),
                                                )
                                                .truncate()
                                                .selectable(false),
                                            );
                                        }
                                    });
                                });
                            });
                            row.col(|ui| {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(it.author.clone().unwrap_or_default())
                                            .small(),
                                    )
                                    .truncate()
                                    .selectable(false),
                                );
                            });
                            // AF-PR3B (item 4): the numeric columns are
                            // right-aligned (header and cells): "3.0 MB" /
                            // "12.0 MB" / "370k" share one RIGHT edge, the
                            // way numbers are read (a left-aligned digit
                            // column ends in a ragged, unsortable edge)
                            row.col(|ui| {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(fmt_size(it.size.unwrap_or(0)))
                                                    .weak(),
                                            )
                                            .truncate()
                                            .selectable(false),
                                        );
                                    },
                                );
                            });
                            row.col(|ui| {
                                if let Some(n) = it.downloads {
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(fmt_count(n)).weak(),
                                                )
                                                .truncate()
                                                .selectable(false),
                                            );
                                        },
                                    );
                                }
                            });
                            row.col(|ui| {
                                if let Some(t) = it.updated_at {
                                    ui.add(
                                        egui::Label::new(egui::RichText::new(fmt_date(t)).weak())
                                            .truncate()
                                            .selectable(false),
                                    );
                                }
                            });
                            row.col(|ui| {
                                if let Some((phase, frac)) = busy.get(&key) {
                                    ui.horizontal(|ui| {
                                        // AF-UI2-C3 (A-10): the Discover busy
                                        // spinner is named like the row one
                                        let sp = ui.spinner();
                                        set_a11y_label(
                                            &sp,
                                            egui::Role::Status,
                                            true,
                                            spinner_a11y_label(phase),
                                        );
                                        if *frac > 0.0 {
                                            ui.weak(busy_cell_text(phase, *frac));
                                        } else {
                                            ui.weak(phase.clone());
                                        }
                                    });
                                } else {
                                    ui.horizontal(|ui| {
                                        if is_installed {
                                            if skin {
                                                // the mockup's green "installed"
                                                // state word (a check bullet + the
                                                // update-green ink on the SAME label)
                                                let lbl = ui.label(
                                                    egui::RichText::new("installed")
                                                        .color(crate::skin::ink::UPDATE)
                                                        .strong(),
                                                );
                                                let r = 7.5f32;
                                                crate::skin::ctl::check_bullet(
                                                    ui,
                                                    egui::pos2(
                                                        lbl.rect.min.x - r - 4.0,
                                                        lbl.rect.center().y,
                                                    ),
                                                    r,
                                                );
                                            } else {
                                                ui.weak("installed");
                                            }
                                        } else {
                                            // AF-UI2-C3 (A-11): the button
                                            // names its target
                                            let install = if skin {
                                                crate::skin::ctl::row_verb(
                                                    ui,
                                                    crate::skin::ctl::Part::Update,
                                                    "Install",
                                                    crate::skin::ink::IVORY,
                                                    true,
                                                )
                                            } else {
                                                ui.button("Install")
                                            };
                                            set_a11y_label(
                                                &install,
                                                egui::Role::Button,
                                                true,
                                                discover_install_label(&it.name),
                                            );
                                            install.clone().on_hover_text(crate::design::tip(
                                                "Install", &it.name,
                                            ));
                                            if install.clicked() {
                                                // AF-UI2-C1 (AFUI-1a): installs arm
                                                // the apply phase.
                                                app.applying.start(1);
                                                cmds.push(Cmd::InstallNew {
                                                    provider: it.provider,
                                                    external_id: it.external_id.clone(),
                                                    name: it.name.clone(),
                                                    channel: None,
                                                });
                                            }
                                            // AF-UI2-C3 (A-11): named + hover
                                            // (the Add-ons Web button has one, the
                                            // Discover one was bare)
                                            if it.site_url.is_some() {
                                                // AF-UI2-P1 (P2-4): the Web
                                                // word clips to `W...` in
                                                // the <= 1200 pt band - the
                                                // icon-only globe takes the
                                                // narrow slot (a11y name
                                                // unchanged: the target
                                                // rides the accessible node)
                                                let icon_only =
                                                    web_icon_only(ui.ctx().viewport_rect().width());
                                                let web = if skin {
                                                    // the neutral slim verb on the
                                                    // same box the classic path
                                                    // allocates; in the narrow
                                                    // band the painted globe mark
                                                    // stands in for the glyph
                                                    // (the a11y name is the same)
                                                    if icon_only {
                                                        let size = egui::vec2(24.0, 24.0);
                                                        crate::skin::ctl::button_at(
                                                            ui,
                                                            crate::skin::ctl::Part::Slim,
                                                            "",
                                                            &egui::FontId::default(),
                                                            crate::skin::ink::GOLD,
                                                            size,
                                                            true,
                                                            Some("globe"),
                                                        )
                                                    } else {
                                                        crate::skin::ctl::row_verb(
                                                            ui,
                                                            crate::skin::ctl::Part::Slim,
                                                            "Web",
                                                            crate::skin::ink::GOLD,
                                                            true,
                                                        )
                                                    }
                                                } else if icon_only {
                                                    // An open-in-browser arrow from three strokes.
                                                    let r = ui.add(
                                                        egui::Button::new("")
                                                            .min_size(egui::vec2(24.0, 24.0)),
                                                    );
                                                    let c = r.rect.center();
                                                    let e = c + egui::vec2(4.0, -4.0);
                                                    let stroke = egui::Stroke::new(
                                                        1.5,
                                                        ui.visuals().text_color(),
                                                    );
                                                    for v in [(-8.0, 8.0), (-7.0, 0.0), (0.0, 7.0)]
                                                    {
                                                        ui.painter().line_segment(
                                                            [e, e + egui::vec2(v.0, v.1)],
                                                            stroke,
                                                        );
                                                    }
                                                    r
                                                } else {
                                                    ui.add(egui::Button::new(
                                                        egui::RichText::new("Web")
                                                            .size(crate::design::r#type::SMALL_PT),
                                                    ))
                                                };
                                                set_a11y_label(
                                                    &web,
                                                    egui::Role::Button,
                                                    true,
                                                    discover_web_label(&it.name),
                                                );
                                                web.clone().on_hover_text(crate::design::tip(
                                                    if icon_only {
                                                        "Open in browser"
                                                    } else {
                                                        "Open project page"
                                                    },
                                                    &it.name,
                                                ));
                                                if web.clicked() {
                                                    if let Some(u) = &it.site_url {
                                                        let _ = open::that(u);
                                                    }
                                                }
                                            }
                                        }
                                    });
                                }
                            });
                        },
                    );
                });
            finish_rail(ui, &out);
            // ARC-124: drop the discover table's skinned stripe/wash scope
            // right after the build so nothing downstream inherits it.
            if let Some(saved) = saved_faint {
                let v = ui.visuals_mut();
                v.faint_bg_color = saved.0;
                v.selection.bg_fill = saved.1;
            }
            for (i, &dx) in ddrag.iter().enumerate() {
                if dx == 0.0 || dscale <= 0.0 {
                    continue;
                }
                // AF-PR3B (item 9): one boundary model (the fixed Install
                // column is no donor: the Updated-boundary takes from the
                // columns on its left, nearest first)
                apply_boundary_drag(&mut app.discover_cols, &DISCOVER_MIN, dscale, i, dx);
            }
        }
        if let Some(col) = dsort {
            // AF124: written through app.discover directly (the `d` helper
            // borrow ends before the table so icon requests may use `app`)
            if app.discover.sort_col == col {
                app.discover.sort_dir = !app.discover.sort_dir;
            } else {
                app.discover.sort_col = col;
                app.discover.sort_dir = col == 0 || col == 1;
            }
            // AF-P3-b spec 7: persist (own keys, same worker path as the
            // addons-table sort); collected here, sent after the borrow ends.
            dsort_save = Some((app.discover.sort_col, app.discover.sort_dir));
        }
    }

    // AF-PR3B (item 2): register the field texts (the `d` borrow is over)
    for (id, txt) in reg {
        app.register_field_text(id, &txt);
    }
    if let Some(save) = dsort_save {
        app.send(Cmd::SaveUiConfig(Box::new(crate::worker::UiPatch {
            discover_sort: Some(save),
            ..Default::default()
        })));
    }

    for c in cmds {
        app.send(c);
    }
}

/// AF-UI2-P1 (P1-4): the Settings dirty-state count for the pinned bar. The
/// bar shows `3 unsaved changes` / `saved` (weak); the count is the number of
/// leaf settings the form draft moved from the saved config (the sections
/// the Settings form edits: app / updates / network / ui).
pub fn settings_dirty_count(form: &AppConfig, saved: &AppConfig) -> usize {
    let mut n = 0usize;
    n += (form.app.addons_dir != saved.app.addons_dir) as usize
        + (form.app.auto_detect != saved.app.auto_detect) as usize
        + (form.app.flavor != saved.app.flavor) as usize
        + (form.app.game_version != saved.app.game_version) as usize
        + (form.app.update_repo != saved.app.update_repo) as usize
        + (form.app.self_update != saved.app.self_update) as usize;
    n += (form.updates.auto_update != saved.updates.auto_update) as usize
        + (form.updates.check_on_startup != saved.updates.check_on_startup) as usize
        + (form.updates.interval_minutes != saved.updates.interval_minutes) as usize
        + (form.updates.channel != saved.updates.channel) as usize
        + (form.updates.keep_backups != saved.updates.keep_backups) as usize
        + (form.updates.check_ttl_minutes != saved.updates.check_ttl_minutes) as usize;
    n += (form.network.curse_api_key != saved.network.curse_api_key) as usize
        + (form.network.github_token != saved.network.github_token) as usize
        + (form.network.wago_api_key != saved.network.wago_api_key) as usize
        + (form.network.offline != saved.network.offline) as usize
        + (form.network.load_project_icons != saved.network.load_project_icons) as usize;
    n += (form.ui.theme != saved.ui.theme) as usize
        + (form.ui.scale != saved.ui.scale) as usize
        + (form.ui.minimize_to_tray != saved.ui.minimize_to_tray) as usize
        + (form.ui.scan_on_start != saved.ui.scan_on_start) as usize
        + (form.ui.density != saved.ui.density) as usize;
    n
}

/// AF-UI2-P1 (P1-4): the pinned bar's left-side dirty text (weak):
/// `3 unsaved changes` / `1 unsaved change` / `saved`.
pub fn dirty_state_text(n: usize) -> String {
    if n == 0 {
        "saved".to_string()
    } else {
        crate::design::plural(n, "unsaved change")
    }
}

pub fn settings_tab(app: &mut AppGui, ui: &mut egui::Ui) {
    if app.settings_form.is_none() {
        app.settings_form = Some(Box::new((*app.cfg).clone()));
    }
    // move the form out to avoid double-borrowing `app`
    let mut form = *app.settings_form.take().unwrap();
    let app_version = app.app_version.to_string();
    let data_dir = app.data_dir.clone();
    let update_repo = app
        .update_repo()
        .unwrap_or_else(|| "not configured - set [app] update_repo".into());
    let self_update_info = app.self_update_info.clone();
    let app_update_available = app.self_update_available.clone();
    let mut cmds: Vec<Cmd> = Vec::new();
    let mut save_msg: Option<String> = None;
    let cfg_snapshot = app.cfg.clone();

    // AF-UI2-P1 (P1-4) / ARC-140: the pinned action bar, manually laid out
    // at the bottom of the tab's available rect (NOT a nested Panel::bottom -
    // a panel nested inside the shell's CentralPanel does not reliably shrink
    // the available rect for the ScrollArea that follows it, so the scroll
    // content ran behind the bar and the Portable setup card's bottom was
    // clipped at the save strip). The bar carries `[ Save settings ]`
    // (the AFUI-8 primary) + `[ Revert ]` (outline), right-aligned; the left
    // side the dirty state (weak). The scroll area fills panel-minus-bar.
    //
    // The bar renders FIRST in its own child UI; its dirty state reads the
    // form at the top of the frame - the per-field writes land as the scroll
    // area renders, one frame of lag (the pattern every live form in the tab
    // layer uses); the click actions run on the FINAL form, below.
    let dirty_n = settings_dirty_count(&form, &cfg_snapshot);
    let dark = ui.visuals().dark_mode;
    // ARC-124 phase 4: the vanilla skin drives the Settings panels (04);
    // Dark-only, Light keeps the classic stacked form untouched.
    let skin = app.skin_on;
    let mut save_now = false;
    let mut revert_now = false;

    // Manually split the available rect: the action bar reserves the bottom
    // strip, the scroll area gets everything above it.
    let tab_rect = ui.available_rect_before_wrap();
    // The bar height: the action buttons' floor plus vertical breathing room
    // (the bar's horizontal layout centers the buttons vertically).
    let bar_h = DIALOG_ACTION_MIN_H + 16.0;
    let bar_rect = egui::Rect::from_min_max(
        egui::Pos2::new(tab_rect.min.x, tab_rect.max.y - bar_h),
        tab_rect.max,
    );
    let content_rect = egui::Rect::from_min_max(
        tab_rect.min,
        egui::Pos2::new(tab_rect.max.x, bar_rect.min.y),
    );

    let mut bar_ui = ui.new_child(egui::UiBuilder::new().max_rect(bar_rect));
    bar_ui.horizontal(|ui| {
        if skin {
            // AF124 (Audit E3): the saved line is REAL LANES - the check
            // owns a reserved slot, then the state word, then the
            // divider diamond, then the filename. Nothing paints on top
            // of an unallocated glyph any more (the old two-space gutter
            // + offset paint put the check on the first letter and the
            // divider on the filename).
            if dirty_n == 0 {
                let (slot, _) = ui.allocate_at_least(egui::vec2(15.0, 14.0), egui::Sense::hover());
                crate::skin::ctl::check_bullet(ui, slot.center(), 7.0);
                ui.add_space(4.0);
            }
            let lbl = ui.label(
                egui::RichText::new(dirty_state_text(dirty_n))
                    .color(if dirty_n == 0 {
                        crate::skin::ink::UPDATE
                    } else {
                        tone(ui, Tone::Warn)
                    })
                    .strong(),
            );
            let _ = lbl;
            let (dslot, _) = ui.allocate_at_least(egui::vec2(12.0, 8.0), egui::Sense::hover());
            crate::skin::ctl::diamond(ui.painter(), dslot.center(), 2.4, crate::skin::ink::GOLD);
            ui.label(
                egui::RichText::new("addons-forever.ini")
                    .color(crate::skin::ink::FOLDER)
                    .small(),
            );
        } else {
            ui.weak(dirty_state_text(dirty_n));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let save = if skin {
                crate::skin::ctl::button_rtl(
                    ui,
                    crate::skin::ctl::Part::Crimson,
                    "Save settings",
                    &crate::skin::font::action(),
                    crate::skin::ink::IVORY,
                    DIALOG_ACTION_MIN_H,
                    12.0,
                    true,
                    Some("save"),
                )
            } else {
                ui.add(primary_button("Save settings", DIALOG_ACTION_MIN_H, dark))
            };
            set_a11y_label(
                &save,
                egui::Role::Button,
                true,
                "Save settings - writes addons-forever.ini".into(),
            );
            save.clone().on_hover_text(crate::design::tip(
                "Save settings",
                "the whole config applies on Save",
            ));
            if save.clicked() {
                save_now = true;
            }
            let revert = if skin {
                crate::skin::ctl::button_rtl(
                    ui,
                    crate::skin::ctl::Part::Steel,
                    "Revert",
                    &crate::skin::font::action(),
                    crate::skin::ink::GOLD,
                    DIALOG_ACTION_MIN_H,
                    12.0,
                    true,
                    None,
                )
            } else {
                ui.add(egui::Button::new("Revert").min_size(egui::vec2(0.0, DIALOG_ACTION_MIN_H)))
            };
            set_a11y_label(&revert, egui::Role::Button, true, "Revert".into());
            revert
                .clone()
                .on_hover_text(crate::design::tip("Revert", "back to the last saved"));
            if revert.clicked() {
                revert_now = true;
            }
        });
    });

    let snapshot_ref = cfg_snapshot.clone();
    let mut sx = SettingsCtx {
        form: &mut form,
        snapshot: &snapshot_ref,
        cmds: &mut cmds,
        app_version: app_version.clone(),
        data_dir: data_dir.clone(),
        update_repo: update_repo.clone(),
        self_update_info: self_update_info.clone(),
        app_update_available: app_update_available.clone(),
    };
    let mut content_ui = ui.new_child(egui::UiBuilder::new().max_rect(content_rect));
    let finish_rail = crate::rail::begin(&mut content_ui, skin);
    let out = egui::ScrollArea::vertical()
        .scroll_bar_visibility(crate::rail::visibility(skin))
        .auto_shrink([false, false])
        .show(&mut content_ui, |ui| {
            // ARC-124 (04): the mockup's grid - the full-width client panel,
            // two pairs of side-by-side panels, then the full-width portable
            // setup (the guide: "two columns when they fit, else single
            // scrolling column"). The classic layout (Light theme) keeps the
            // stacked groups exactly as they shipped.
            let pair = skin && ui.available_width() >= 1170.0;
            let half = if pair {
                (ui.available_width() - 12.0) / 2.0
            } else {
                0.0
            };
            // the stacked skin layout pins the panels to the full content
            // width (the mockup's rows); the classic path never sizes frames
            let full = if skin {
                Some(ui.available_width())
            } else {
                None
            };
            let gap = |ui: &mut egui::Ui| {
                if skin {
                    ui.add_space(12.0);
                }
            };
            settings_panel(
                ui,
                skin,
                full,
                app,
                &mut sx,
                "globe",
                "WoW client",
                sg_client,
            );
            gap(ui);
            if pair {
                settings_panel_row(
                    ui,
                    half,
                    app,
                    &mut sx,
                    "tools",
                    "Updates",
                    sg_updates,
                    "key",
                    "Providers & network",
                    sg_providers,
                );
                gap(ui);
                settings_panel_row(
                    ui,
                    half,
                    app,
                    &mut sx,
                    "gear",
                    "Interface",
                    sg_interface,
                    "backpack",
                    "App",
                    sg_app,
                );
                gap(ui);
                settings_panel(
                    ui,
                    skin,
                    full,
                    app,
                    &mut sx,
                    "chest",
                    "Portable setup",
                    sg_portable,
                );
            } else {
                settings_panel(ui, skin, full, app, &mut sx, "tools", "Updates", sg_updates);
                gap(ui);
                settings_panel(
                    ui,
                    skin,
                    full,
                    app,
                    &mut sx,
                    "key",
                    "Providers & network",
                    sg_providers,
                );
                gap(ui);
                settings_panel(
                    ui,
                    skin,
                    full,
                    app,
                    &mut sx,
                    "gear",
                    "Interface",
                    sg_interface,
                );
                gap(ui);
                settings_panel(ui, skin, full, app, &mut sx, "backpack", "App", sg_app);
                gap(ui);
                settings_panel(
                    ui,
                    skin,
                    full,
                    app,
                    &mut sx,
                    "chest",
                    "Portable setup",
                    sg_portable,
                );
            }
        });
    finish_rail(&mut content_ui, &out);
    // P1-4: the deferred actions of the pinned bar (the bar renders before
    // the scroll area - layout - the form edits land during it, so the
    // clicks apply to the frame's FINAL form, the tab's deferred pattern)
    if save_now {
        // ARC-127 v3: acknowledged save. The draft stays dirty and `app.cfg`
        // is NOT updated here - the worker's `Ev::ConfigSaved` for this id
        // lifts the dirty state on success or reports the write failure (the
        // previous active policy stays active and the draft can be retried).
        let id = app.next_save_id();
        cmds.push(Cmd::SaveConfig {
            id,
            cfg: Box::new(form.clone()),
        });
        app.pending_config_save = Some((id, form.clone()));
        save_msg = Some("Saving\u{2026}".to_string());
    }
    if revert_now {
        form = (*cfg_snapshot).clone();
        save_msg = Some("Reverted to last saved settings.".to_string());
    }

    if let Some(m) = save_msg {
        app.settings_msg = Some(m);
    }
    app.settings_form = Some(Box::new(form));
    if let Some(m) = app.settings_msg.clone() {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(m).weak());
            let dismiss = dismiss_control(ui, crate::design::col::BANNER_DISMISS_W);
            // AF-P3-b spec 3: glyph-only button -> explicit a11y name.
            // AF-UI2-C3 (A-12): named - the paste-note cross shared "Dismiss"
            set_a11y_label(
                &dismiss,
                egui::Role::Button,
                true,
                SETTINGS_MSG_DISMISS_NAME.into(),
            );
            if dismiss.clicked() {
                app.settings_msg = None;
            }
        });
    }
    for c in cmds {
        app.send(c);
    }
}

/// ARC-124 (04): the Settings group bodies share this borrow-safe context
/// (the skinned paired layout calls two groups inside one horizontal row,
/// where two closures capturing `&mut form` would double-borrow).
struct SettingsCtx<'a> {
    form: &'a mut AppConfig,
    snapshot: &'a AppConfig,
    cmds: &'a mut Vec<Cmd>,
    app_version: String,
    data_dir: std::path::PathBuf,
    update_repo: String,
    self_update_info: Option<String>,
    app_update_available: Option<String>,
}

#[allow(clippy::too_many_arguments)] // one cohesive skinned panel painter
/// ARC-124 (04): one Settings group. The classic path is EXACTLY the old
/// `ui.group` + `ui.heading` frame; the skinned path rides the `panel.png`
/// border over a dark field, the atlas icon in a framed slot, the Eczar
/// heading-gold title with the mockup's trailing rule, and the four corner
/// rivets (the border is painted AFTER the build over the frame's edge
/// band - the opaque frame fill keeps the content clear of it).
fn settings_panel(
    ui: &mut egui::Ui,
    skin: bool,
    fixed_w: Option<f32>,
    app: &mut AppGui,
    s: &mut SettingsCtx<'_>,
    icon: &str,
    title: &'static str,
    body: fn(&mut AppGui, &mut egui::Ui, &mut SettingsCtx<'_>),
) {
    let mut frame = egui::Frame::group(ui.style());
    if skin {
        frame = frame
            .fill(egui::Color32::from_rgb(0x11, 0x14, 0x17))
            .stroke(egui::Stroke::NONE)
            .inner_margin(egui::Margin {
                left: 16,
                right: 16,
                top: 12,
                bottom: 12,
            });
    }
    let resp = frame.show(ui, |ui| {
        // the paired-row halves share one width (the frame wraps the
        // content); inside the horizontal row the frame children MUST be
        // forced top-down (an egui frame inherits the parent layout)
        let paint = |ui: &mut egui::Ui, app: &mut AppGui, s: &mut SettingsCtx<'_>| {
            if skin {
                let scale = app.cfg.ui.scale;
                ui.horizontal(|ui| {
                    let isz = row_height_at(30.0, scale);
                    let mut slot = ui.available_rect_before_wrap();
                    slot.max = slot.min + egui::vec2(isz, isz);
                    slot.min.y = slot.max.y - isz;
                    crate::skin::ctl::slot_frame(ui, slot, icon);
                    ui.advance_cursor_after_rect(slot);
                    ui.add_space(10.0);
                    let edge = ui.available_rect_before_wrap().max.x;
                    let h = ui.add(
                        egui::Label::new(
                            egui::RichText::new(title)
                                .font(crate::skin::font::group_heading())
                                .color(crate::skin::ink::GOLD),
                        )
                        .selectable(false),
                    );
                    h.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Heading, true, title.to_string())
                    });
                    crate::skin::ctl::heading_rule(
                        ui,
                        h.rect.center().y,
                        h.rect.max.x + 12.0,
                        edge - 6.0,
                    );
                });
                ui.add_space(crate::design::space::S);
            } else {
                ui.heading(title);
            }
            body(app, ui, s);
        };
        if let Some(w) = fixed_w {
            ui.set_width((w - 32.0).max(200.0));
            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                paint(ui, app, s);
            });
        } else {
            paint(ui, app, s);
        }
    });
    if skin {
        crate::skin::ctl::panel_frame(ui, resp.response.rect);
    }
}

#[allow(clippy::too_many_arguments)] // the paired painter takes both halves
/// ARC-124 (04): a side-by-side pair of settings panels (the 04 grid's
/// halves; 12 pt gap per the guide). Top-aligned, used only when they fit.
fn settings_panel_row(
    ui: &mut egui::Ui,
    half: f32,
    app: &mut AppGui,
    s: &mut SettingsCtx<'_>,
    icon_l: &str,
    title_l: &'static str,
    body_l: fn(&mut AppGui, &mut egui::Ui, &mut SettingsCtx<'_>),
    icon_r: &str,
    title_r: &'static str,
    body_r: fn(&mut AppGui, &mut egui::Ui, &mut SettingsCtx<'_>),
) {
    ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        settings_panel(ui, true, Some(half), app, s, icon_l, title_l, body_l);
        settings_panel(ui, true, Some(half), app, s, icon_r, title_r, body_r);
    });
}

/// ARC-124 (04): a recessed inset field well behind a real `TextEdit` -
/// native caret/selection/editing untouched; the widget is frameless over
/// the art and never smaller than the well, so text and well share a box.
fn sk_edit(ui: &mut egui::Ui, te: egui::TextEdit<'_>, w: f32, h: f32) -> egui::Response {
    let mut rect = ui.available_rect_before_wrap();
    rect.max = rect.min + egui::vec2(w, h);
    let room = ui.available_width();
    if rect.width() > room {
        rect.max.x = rect.min.x + room;
    }
    crate::skin::ctl::paint_face(ui, crate::skin::ctl::Part::Inset, rect, false);
    let saved = crate::skin::ctl::push_strip(ui, crate::skin::ink::IVORY);
    // the frame stays egui's (the same allocation the classic path has),
    // just made transparent by the strip: the art is the well
    let resp = ui.add(te.min_size(rect.size()));
    crate::skin::ctl::pop_strip(ui, saved);
    if resp.has_focus() {
        crate::skin::paint_focus_ring(ui.painter(), rect, 2.0);
    }
    resp
}

/// ARC-124 (04): a steel combobox face + the separately-drawn brass arrow
/// behind the SAME ComboBox (same id salt, same popup, same keyboard).
fn sk_combo(
    ui: &mut egui::Ui,
    salt: &'static str,
    selected: String,
    popup: impl FnOnce(&mut egui::Ui),
) {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let tw = ui
        .fonts_mut(|f| f.layout_no_wrap(selected.clone(), font.clone(), crate::skin::ink::IVORY))
        .size()
        .x;
    let pad = ui.spacing().button_padding.x;
    let w = tw + 2.0 * pad + ui.spacing().icon_width + 12.0;
    let mut rect = ui.available_rect_before_wrap();
    rect.max = rect.min + egui::vec2(w, ui.spacing().interact_size.y);
    crate::skin::ctl::combo_face(ui, rect);
    let saved = crate::skin::ctl::push_strip(ui, crate::skin::ink::IVORY);
    let resp = egui::ComboBox::from_id_salt(salt)
        .width(w)
        .icon(|ui, _rect, _vis, _open| {
            let _ = ui;
        })
        .selected_text(
            egui::RichText::new(selected)
                .font(font)
                .color(crate::skin::ink::IVORY),
        )
        .show_ui(ui, popup);
    crate::skin::ctl::pop_strip(ui, saved);
    if resp.response.has_focus() {
        crate::skin::paint_focus_ring(ui.painter(), rect, 2.0);
    }
    crate::skin::paint_hover_glow(ui, rect, resp.response.id, resp.response.hovered());
}

/// ARC-124 (04): a checkbox on the `box`/`checked` art squares behind the
/// real `egui::Checkbox` (hit area, keyboard, a11y, hover all egui's).
fn sk_cb(ui: &mut egui::Ui, value: &mut bool, label: &'static str, tip: Option<&str>) {
    let b = ui.spacing().icon_width;
    let saved = crate::skin::ctl::push_strip(ui, crate::skin::ink::IVORY);
    let mut resp = ui.add(egui::Checkbox::new(value, label));
    crate::skin::ctl::pop_strip(ui, saved);
    if let Some(t) = tip {
        resp = resp.on_hover_text(t);
    }
    let c = egui::pos2(resp.rect.min.x + 1.0 + b * 0.5, resp.rect.center().y);
    crate::skin::ctl::checkbox(
        ui,
        egui::Rect::from_center_size(c, egui::vec2(16.0, 16.0)),
        if *value {
            crate::skin::CheckState::On
        } else {
            crate::skin::CheckState::Off
        },
    );
}

fn sg_client(app: &mut AppGui, ui: &mut egui::Ui, s: &mut SettingsCtx<'_>) {
    // ARC-124: the ctx mirror lets the group painters gate on the skin
    let skin = crate::skin::active(ui.ctx());
    let path_w = (ui.available_width() - 150.0).max(100.0);
    egui::Grid::new("set-paths")
        .num_columns(2)
        .spacing([10.0, 6.0])
        .show(ui, |ui| {
            ui.label("AddOns folder");
            // AF124 (Audit E1): the field and its buttons are ONE lane -
            // the edit takes the slack, Browse / Paste / Rescan group on the
            // trailing edge (they used to scatter across the panel).
            let lane = path_w;
            ui.horizontal(|ui| {
                let mut dir_txt = s.form.app.addons_dir.clone().unwrap_or_default();
                let r = if skin {
                    sk_edit(
                        ui,
                        egui::TextEdit::singleline(&mut dir_txt).hint_text(
                            if s.form.app.auto_detect {
                                "Leave blank to detect the AddOns folder"
                            } else {
                                "Choose an AddOns folder"
                            },
                        ),
                        (lane - 196.0).max(crate::design::form::FIELD_W_NARROW * 0.5),
                        30.0,
                    )
                } else {
                    // the classic path keeps its exact pre-existing width
                    ui.add(
                        egui::TextEdit::singleline(&mut dir_txt)
                            .desired_width(crate::design::form::FIELD_W)
                            .hint_text(addons_forever_core::config::addons_dir_example()),
                    )
                };
                // AF-PR3B (item 2): the field's text for the copy shortcut
                app.register_field_text(r.id, &dir_txt);
                if r.changed() {
                    s.form.app.addons_dir = Some(dir_txt);
                }
                // AF-P3-c spec 1: the native folder picker used to run
                // MODAL ON THE UI THREAD (rfd::FileDialog::pick_folder here).
                // Now: click -> Cmd::Dialog -> RfdDialogs on the worker's
                // blocking thread -> Ev::DialogResult fills the form field.
                // The button shows the open state and cannot double-open.
                let browse_open = app.dialog_open.as_ref() == Some(&DialogPurpose::BrowseAddonsDir);
                let can_pick = app.dialog_open.is_none();
                // AF-UI2-C2 (AFUI-13): one ellipsis glyph; the open state
                // keeps its visible cue (the idle label needs none)
                let browse_lbl = if browse_open {
                    "Browse\u{2026}"
                } else {
                    "Browse"
                };
                let browse = if skin {
                    crate::skin::ctl::button(
                        ui,
                        crate::skin::ctl::Part::Steel,
                        browse_lbl,
                        &crate::skin::font::row_action(),
                        crate::skin::ink::GOLD,
                        crate::design::control::ACTION_MIN_H,
                        10.0,
                        can_pick,
                        Some("folder"),
                    )
                } else {
                    ui.add_enabled(can_pick, egui::Button::new(browse_lbl))
                };
                set_a11y_label(
                    &browse,
                    egui::Role::Button,
                    can_pick,
                    "Browse for the AddOns folder".into(),
                );
                if browse.clicked()
                    && crate::app::dialog_click_arms(
                        &mut app.dialog_open,
                        DialogPurpose::BrowseAddonsDir,
                    )
                {
                    s.cmds.push(Cmd::Dialog {
                        purpose: DialogPurpose::BrowseAddonsDir,
                    });
                }
                // AF-P3-c spec 2: clipboard read with the 12x10ms retry
                // budget (was std::thread::sleep on the UI thread) ->
                // Cmd::ClipboardRead, result arrives as Ev::ClipboardText.
                let paste_open = app.clipboard_busy == Some(ClipboardTarget::SettingsDir);
                let can_paste = app.clipboard_busy.is_none();
                let paste_lbl = if paste_open { "Paste\u{2026}" } else { "Paste" };
                let paste = if skin {
                    crate::skin::ctl::button(
                        ui,
                        crate::skin::ctl::Part::Steel,
                        paste_lbl,
                        &crate::skin::font::row_action(),
                        crate::skin::ink::GOLD,
                        crate::design::control::ACTION_MIN_H,
                        10.0,
                        can_paste,
                        None,
                    )
                } else {
                    ui.add_enabled(can_paste, egui::Button::new(paste_lbl))
                };
                set_a11y_label(
                    &paste,
                    egui::Role::Button,
                    can_paste,
                    "Paste the AddOns folder path".into(),
                );
                if paste.clicked()
                    && crate::app::clipboard_click_arms(
                        &mut app.clipboard_busy,
                        ClipboardTarget::SettingsDir,
                    )
                {
                    s.cmds.push(Cmd::ClipboardRead {
                        target: ClipboardTarget::SettingsDir,
                    });
                }
            });
            ui.end_row();
            ui.label("");
            ui.vertical(|ui| {
                ui.set_width(path_w);
                // AF-UI2-C3 (A-12): the visible verb names its target
                if app.paste_note.is_some() {
                    // AF-UI2-C3 (A-12): the two dismiss controls used to
                    // share the accessible name "Dismiss"
                    let dn = ui.button("dismiss note");
                    set_a11y_label(
                        &dn,
                        egui::Role::Button,
                        true,
                        PASTE_NOTE_DISMISS_NAME.into(),
                    );
                    if dn.clicked() {
                        app.paste_note = None;
                    }
                }
                if let Some(note) = &app.paste_note {
                    ui.weak(egui::RichText::new(note.clone()).color(tone(ui, Tone::Warn)));
                }
                // live preview of the effective source for this path
                match (
                    s.form
                        .app
                        .addons_dir
                        .as_deref()
                        .filter(|d| !d.trim().is_empty()),
                    s.form.app.auto_detect,
                ) {
                    (Some(d), _) => {
                        // the field is the draft; say so until it is saved
                        let applied = s
                            .snapshot
                            .app
                            .addons_dir
                            .as_deref()
                            .map(|p| p.trim())
                            .unwrap_or("");
                        let trimmed = d.trim();
                        if !trimmed.is_empty() && trimmed != applied {
                            ui.weak(
                                egui::RichText::new(
                                    "explicit path - NOT SAVED: press Save settings below",
                                )
                                .color(tone(ui, Tone::Warn)),
                            );
                        } else {
                            ui.weak("explicit path (used as-is)");
                        }
                    }
                    (None, true) => {
                        // AF-P3-c spec 3: the disk stat scan runs at most on
                        // (tab open / form flavor change / Rescan press),
                        // cached in `app.settings_autodetect` - not per frame.
                        let found = autodetect_preview(
                            &mut app.settings_autodetect,
                            &mut app.autodetect_dirty,
                            s.form.app.flavor,
                            &addons_forever_core::config::autodetect_addons_dir,
                        );
                        let preview = found
                            .map(|p| format!("Detected folder: {}", p.display()))
                            .unwrap_or_else(|| "No AddOns folder detected".to_string());
                        ui.horizontal_wrapped(|ui| {
                            let rescan = if skin {
                                crate::skin::ctl::row_verb(
                                    ui,
                                    crate::skin::ctl::Part::Slim,
                                    "Rescan",
                                    crate::skin::ink::GOLD,
                                    true,
                                )
                            } else {
                                ui.small_button("Rescan")
                            };
                            set_a11y_label(
                                &rescan,
                                egui::Role::Button,
                                true,
                                "Re-scan for the AddOns folder".into(),
                            );
                            if rescan.clicked() {
                                app.autodetect_dirty = true;
                            }
                            ui.add(
                                egui::Label::new(egui::RichText::new(preview.clone()).weak())
                                    .truncate(),
                            )
                            .on_hover_text(preview);
                        });
                    }
                    (None, false) => {
                        ui.weak("auto-detection off, set a path above");
                    }
                };
            });
            ui.end_row();

            ui.label("Edition (flavor)");
            // AF-P3-c spec 3: a form flavor change arms the preview cache.
            let flavor_before = s.form.app.flavor;
            if skin {
                let sel = s.form.app.flavor.label().to_string();
                sk_combo(ui, "set-flavor", sel, |ui| {
                    for f in Flavor::ALL {
                        ui.selectable_value(&mut s.form.app.flavor, *f, f.label());
                    }
                });
            } else {
                egui::ComboBox::from_id_salt("set-flavor")
                    .selected_text(s.form.app.flavor.label())
                    .show_ui(ui, |ui| {
                        for f in Flavor::ALL {
                            ui.selectable_value(&mut s.form.app.flavor, *f, f.label());
                        }
                    });
            }
            if s.form.app.flavor != flavor_before {
                app.settings_autodetect = None;
                app.autodetect_dirty = true;
            }
            ui.end_row();

            ui.label("Client version");
            let mut vtxt = s.form.app.game_version.clone().unwrap_or_default();
            let r = if skin {
                sk_edit(
                    ui,
                    egui::TextEdit::singleline(&mut vtxt).hint_text(
                        addons_forever_core::flavor::default_client_version(s.form.app.flavor),
                    ),
                    crate::design::form::FIELD_W_MINI + 16.0,
                    28.0,
                )
            } else {
                ui.add(
                    egui::TextEdit::singleline(&mut vtxt)
                        .desired_width(crate::design::form::FIELD_W_MINI)
                        .hint_text(addons_forever_core::flavor::default_client_version(
                            s.form.app.flavor,
                        )),
                )
            };
            app.register_field_text(r.id, &vtxt);
            if r.changed() {
                s.form.app.game_version = Some(vtxt);
            }
            r.on_hover_text("Leave blank to use the current default for this edition.");
            ui.end_row();
        });
}
fn sg_updates(_app: &mut AppGui, ui: &mut egui::Ui, s: &mut SettingsCtx<'_>) {
    let skin = crate::skin::active(ui.ctx());
    // AF-UX3a spec 3: the single global switch. It replaces the old
    // bulk-enable header checkbox; legacy per-addon ini flags
    // collapsed into it on load.
    if skin {
        sk_cb(
            ui,
            &mut s.form.updates.auto_update,
            "Auto-update all addons",
            Some(
                "Check for updates on the timer and install them for every addon. This is the only auto-update switch; per-addon flags no longer exist.",
            ),
        );
        sk_cb(
            ui,
            &mut s.form.updates.check_on_startup,
            "Check for updates on startup",
            None,
        );
        sk_cb(
            ui,
            &mut s.form.ui.scan_on_start,
            "Scan AddOns folder on startup",
            None,
        );
    } else {
        ui.checkbox(&mut s.form.updates.auto_update, "Auto-update all addons")
            .on_hover_text(
                "Check for updates on the timer and install them for every addon. \
                 This is the only auto-update switch; per-addon flags no longer exist.",
            );
        ui.checkbox(
            &mut s.form.updates.check_on_startup,
            "Check for updates on startup",
        );
        ui.checkbox(
            &mut s.form.ui.scan_on_start,
            "Scan AddOns folder on startup",
        );
    }
    ui.horizontal(|ui| {
        ui.label("Check interval");
        if skin {
            // the interval rides the recessed well the mockup shows
            let txt = format!("{} min", s.form.updates.interval_minutes);
            let gw = ui
                .fonts_mut(|f| {
                    f.layout_no_wrap(
                        txt,
                        egui::TextStyle::Button.resolve(ui.style()),
                        crate::skin::ink::IVORY,
                    )
                })
                .size()
                .x;
            let mut rect = ui.available_rect_before_wrap();
            rect.max = rect.min + egui::vec2(gw + 26.0, 26.0);
            crate::skin::ctl::paint_face(ui, crate::skin::ctl::Part::Inset, rect, false);
            let saved = crate::skin::ctl::push_strip(ui, crate::skin::ink::IVORY);
            let resp = ui.add(
                egui::DragValue::new(&mut s.form.updates.interval_minutes)
                    .range(5..=10080)
                    .suffix(" min"),
            );
            crate::skin::ctl::pop_strip(ui, saved);
            if resp.has_focus() {
                crate::skin::paint_focus_ring(ui.painter(), rect, 2.0);
            }
        } else {
            ui.add(
                egui::DragValue::new(&mut s.form.updates.interval_minutes)
                    .range(5..=10080)
                    .suffix(" min"),
            );
        }
        ui.add_space(16.0);
        ui.label("Default channel");
        if skin {
            let sel = s.form.updates.channel.as_str().to_string();
            sk_combo(ui, "set-channel", sel, |ui| {
                for c in [Channel::Stable, Channel::Beta, Channel::Alpha] {
                    ui.selectable_value(&mut s.form.updates.channel, c, c.as_str());
                }
            });
        } else {
            egui::ComboBox::from_id_salt("set-channel")
                .selected_text(s.form.updates.channel.as_str())
                .show_ui(ui, |ui| {
                    for c in [Channel::Stable, Channel::Beta, Channel::Alpha] {
                        ui.selectable_value(&mut s.form.updates.channel, c, c.as_str());
                    }
                });
        }
    });
    if skin {
        sk_cb(
            ui,
            &mut s.form.updates.keep_backups,
            "Keep backups of replaced addon folders",
            None,
        );
    } else {
        ui.checkbox(
            &mut s.form.updates.keep_backups,
            "Keep backups of replaced addon folders",
        );
    }
}
fn sg_providers(_app: &mut AppGui, ui: &mut egui::Ui, s: &mut SettingsCtx<'_>) {
    let skin = crate::skin::active(ui.ctx());
    ui.horizontal(|ui| {
        ui.label("CurseForge API key");
        // secrets stay masked on the skinned well too (the mockup's dots)
        if skin {
            sk_edit(
                ui,
                egui::TextEdit::singleline(&mut s.form.network.curse_api_key).password(true),
                (crate::design::form::FIELD_W_NARROW + 16.0).min(ui.available_width()),
                28.0,
            );
        } else {
            ui.add(
                egui::TextEdit::singleline(&mut s.form.network.curse_api_key)
                    .password(true)
                    .desired_width(crate::design::form::FIELD_W_NARROW),
            );
        }
    });
    ui.label(
        egui::RichText::new(
            "Pre-filled with the community key (same one open-source managers ship). You may apply for your own; PRIVACY.md explains exactly what is sent where.",
        )
        .small()
        .weak(),
    );
    ui.horizontal(|ui| {
        ui.label("GitHub token (optional)");
        if skin {
            sk_edit(
                ui,
                egui::TextEdit::singleline(&mut s.form.network.github_token).password(true),
                (crate::design::form::FIELD_W_NARROW + 16.0).min(ui.available_width()),
                28.0,
            );
        } else {
            ui.add(
                egui::TextEdit::singleline(&mut s.form.network.github_token)
                    .password(true)
                    .desired_width(crate::design::form::FIELD_W_NARROW),
            );
        }
    });
    // No Wago provider exists yet: the old key field implied one did
    // (review M-01). The config key stays for forward compatibility.
    if skin {
        sk_cb(
            ui,
            &mut s.form.network.offline,
            "Offline mode (never touch the network)",
            Some("Browse cached state only; no requests at all"),
        );
    } else {
        ui.checkbox(
            &mut s.form.network.offline,
            "Offline mode (never touch the network)",
        )
        .on_hover_text("Browse cached state only; no requests at all");
    }
    // AF124 (Project-Icons): the image policy. ON by default; an explicit
    // false opts out. Settings edits still require Save, and Offline mode
    // always wins. Local declared artwork never needs this.
    if skin {
        sk_cb(
            ui,
            &mut s.form.network.load_project_icons,
            "Load project icons online",
            Some(
                "Fetch the addon's own thumbnail from its provider image host. \
                 The image host sees the request and your IP address; installs keep \
                 working without it",
            ),
        );
    } else {
        ui.checkbox(
            &mut s.form.network.load_project_icons,
            "Load project icons online",
        )
        .on_hover_text(
            "Fetch the addon's own thumbnail from its provider image host. \
             The image host sees the request and your IP address; installs keep \
             working without it",
        );
    }
    if s.form.network.offline {
        ui.weak("Offline mode blocks provider images. Local addon icons can still load.");
    } else if s.form.network.load_project_icons {
        ui.weak("After saving, visible addons can load images from supported providers.");
    } else {
        ui.weak("Local artwork only. Enable and save to fetch missing project icons.");
    }
}
fn sg_interface(_app: &mut AppGui, ui: &mut egui::Ui, s: &mut SettingsCtx<'_>) {
    let skin = crate::skin::active(ui.ctx());
    ui.horizontal(|ui| {
        ui.label("Theme");
        if skin {
            let sel = s.form.ui.theme.label().to_string();
            sk_combo(ui, "set-theme", sel, |ui| {
                for t in Theme::ALL {
                    ui.selectable_value(&mut s.form.ui.theme, t, t.label());
                }
            });
        } else {
            egui::ComboBox::from_id_salt("set-theme")
                .selected_text(s.form.ui.theme.label())
                .show_ui(ui, |ui| {
                    for t in Theme::ALL {
                        ui.selectable_value(&mut s.form.ui.theme, t, t.label());
                    }
                });
        }
        ui.label(egui::RichText::new("applies after Save").small().weak());
    });
    if skin {
        sk_cb(
            ui,
            &mut s.form.ui.minimize_to_tray,
            "Close button minimizes to the system tray (Windows)",
            Some("Available in the Windows build"),
        );
    } else {
        ui.checkbox(
            &mut s.form.ui.minimize_to_tray,
            "Close button minimizes to the system tray (Windows)",
        )
        .on_hover_text("Available in the Windows build");
    }
    ui.horizontal(|ui| {
        ui.label("UI scale");
        let mut sc = s.form.ui.scale;
        // AF124 (Audit E2): ONE native slider. The old pass painted a
        // second full-width track plus a floating diamond ON TOP of the
        // compound widget (so a native thumb AND a second grip showed, and
        // the line crossed the value). Now the widget's own visuals carry
        // the skin (dark inset rail, gold trailing fill, brass handle on
        // hover/press) and the only decoration is the diamond AT the real
        // handle - a grip on the knob, never a second knob, never a rail
        // through the number (the rail ends where the rail ends).
        let sr = if skin {
            let mut vs = egui::Visuals::clone(ui.visuals());
            vs.widgets.inactive.bg_fill = egui::Color32::from_rgb(0x0C, 0x0E, 0x11);
            vs.widgets.inactive.fg_stroke = egui::Stroke::new(1.0, crate::skin::ink::IVORY);
            vs.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, crate::skin::ink::GOLD);
            vs.widgets.inactive.weak_bg_fill = egui::Color32::from_rgb(0x20, 0x1D, 0x18);
            vs.selection.bg_fill = crate::skin::ink::GOLD.linear_multiply(0.75);
            vs.widgets.hovered.bg_fill = egui::Color32::from_rgb(0xC9, 0xA9, 0x5C);
            vs.widgets.active.bg_fill = crate::skin::ink::FOCUS;
            let saved = std::mem::replace(ui.visuals_mut(), vs);
            let r = ui.add(
                egui::Slider::new(&mut sc, 0.5..=2.5)
                    .text("x")
                    .trailing_fill(true),
            );
            *ui.visuals_mut() = saved;
            r
        } else {
            ui.add(egui::Slider::new(&mut sc, 0.5..=2.5).text("x"))
        };
        if sr.changed() {
            s.form.ui.scale = (sc * 4.0).round() / 4.0;
        }
        ui.label(
            egui::RichText::new("applies after Save (on next frame)")
                .small()
                .weak(),
        );
    });
}
fn sg_app(app: &mut AppGui, ui: &mut egui::Ui, s: &mut SettingsCtx<'_>) {
    let skin = crate::skin::active(ui.ctx());
    let sk_btn = |ui: &mut egui::Ui, label: &str, enabled: bool, mark: Option<&str>| {
        crate::skin::ctl::button(
            ui,
            crate::skin::ctl::Part::Steel,
            label,
            &crate::skin::font::row_action(),
            crate::skin::ink::GOLD,
            crate::design::control::ACTION_MIN_H,
            10.0,
            enabled,
            mark,
        )
    };
    ui.label(format!(
        "Version {}  -  app updates from {}",
        s.app_version, s.update_repo
    ));
    // AF-PR3C (item 6): the Settings pointer line ("Keyboard
    // shortcuts, guides, and the project page: the Help tab.") is
    // retired at the owner's ask - the Help tab is a tab, the
    // discoverability affordance it explained is the tab strip.
    let mut cmds2: Vec<Cmd> = Vec::new();
    ui.horizontal(|ui| {
        let chk = if skin {
            sk_btn(ui, "Check for app updates", true, Some("refresh"))
        } else {
            ui.button("Check for app updates")
        };
        if chk.clicked() {
            cmds2.push(Cmd::CheckAppUpdate);
        }
        if let Some(v) = &s.app_update_available {
            ui.label(
                egui::RichText::new(format!("Update available: {v}"))
                    .strong()
                    .color(ui.visuals().hyperlink_color),
            );
            let ins = if skin {
                crate::skin::ctl::button(
                    ui,
                    crate::skin::ctl::Part::Crimson,
                    "Install update",
                    &crate::skin::font::row_action(),
                    crate::skin::ink::IVORY,
                    crate::design::control::ACTION_MIN_H,
                    10.0,
                    true,
                    Some("up"),
                )
            } else {
                ui.button("Install update")
            };
            if ins.clicked() {
                cmds2.push(Cmd::SelfUpdate);
            }
        }
    });
    s.cmds.extend(cmds2);
    // AF-P3-b spec 3: what the accessibility pass covers.
    ui.label(
        egui::RichText::new(
            "Screen-reader labels cover navigation, actions, and addons; \
             the table's visual state badges are mirrored as text for accessibility.",
        )
        .small()
        .weak(),
    );
    if skin {
        sk_cb(
            ui,
            &mut s.form.app.self_update,
            "Install app updates automatically (checked on startup)",
            Some("Off by default: updates are announced in the window title and here."),
        );
    } else {
        ui.checkbox(
            &mut s.form.app.self_update,
            "Install app updates automatically (checked on startup)",
        )
        .on_hover_text("Off by default: updates are announced in the window title and here.");
    }
    if let Some(info) = &s.self_update_info {
        ui.label(egui::RichText::new(info).small());
    }
    // AF-UI2-C3 (AFUI-20 / INT-15): "Later" on the Restart-now
    // banner is not a one-way door - the Settings row reports the
    // completed swap and reuses the banner's restart (the ordering
    // guard comes with it)
    if let Some(v) = app.update_ready.ready_version().map(|v| v.to_string()) {
        ui.horizontal(|ui| {
            let ready = ui.label(
                egui::RichText::new(format!("{} (v{v})", crate::app::RESTART_READY_TEXT)).strong(),
            );
            let _ = ready;
            let rst = if skin {
                sk_btn(ui, "Restart now", true, None)
            } else {
                ui.button("Restart now")
            };
            if rst.clicked() {
                let ctx = ui.ctx().clone();
                app.restart_app(ctx);
            }
        });
    }
    ui.horizontal(|ui| {
        let data = if skin {
            sk_btn(ui, "Open data folder", true, Some("folder"))
        } else {
            ui.button("Open data folder")
        };
        if data.clicked() {
            let _ = open::that(&s.data_dir);
        }
        let conf = if skin {
            sk_btn(ui, "Open config file", true, Some("text"))
        } else {
            ui.button("Open config file")
        };
        if conf.clicked() {
            let _ = open::that(AppConfig::config_path(&s.data_dir));
        }
    });
    ui.label(egui::RichText::new(
        "Everything the app knows lives in this folder: addons-forever.ini and the managed addons \
         themselves. No logs are written to disk, and nothing is uploaded anywhere \
         (see PRIVACY.md). Installs use a temporary .fa-tmp folder next to AddOns.",
    )
    .small()
    .weak());
}
fn sg_portable(app: &mut AppGui, ui: &mut egui::Ui, s: &mut SettingsCtx<'_>) {
    let skin = crate::skin::active(ui.ctx());
    ui.horizontal(|ui| {
        // AF-P3-c spec 1: the export/import pickers are off-thread
        // (Cmd::Dialog; the chosen path comes back as Ev::DialogResult
        // and is forwarded to Cmd::ExportAddons / Cmd::ImportAddons).
        let export_open = app.dialog_open.as_ref() == Some(&DialogPurpose::ExportAddons);
        let import_open = app.dialog_open.as_ref() == Some(&DialogPurpose::ImportAddons);
        let can_pick = app.dialog_open.is_none();
        let export_lbl = if export_open {
            "Export addon list\u{2026}"
        } else {
            "Export addon list..."
        };
        let export = if skin {
            crate::skin::ctl::button(
                ui,
                crate::skin::ctl::Part::Steel,
                export_lbl,
                &crate::skin::font::row_action(),
                crate::skin::ink::GOLD,
                crate::design::control::ACTION_MIN_H,
                10.0,
                can_pick,
                Some("text"),
            )
        } else {
            ui.add_enabled(can_pick, egui::Button::new(export_lbl))
        };
        set_a11y_label(
            &export,
            egui::Role::Button,
            can_pick,
            "Export the addon list to a JSON manifest".into(),
        );
        if export.clicked()
            && crate::app::dialog_click_arms(&mut app.dialog_open, DialogPurpose::ExportAddons)
        {
            s.cmds.push(Cmd::Dialog {
                purpose: DialogPurpose::ExportAddons,
            });
        }
        let import_lbl = if import_open {
            "Import addon list\u{2026}"
        } else {
            "Import addon list..."
        };
        let import = if skin {
            crate::skin::ctl::button(
                ui,
                crate::skin::ctl::Part::Steel,
                import_lbl,
                &crate::skin::font::row_action(),
                crate::skin::ink::GOLD,
                crate::design::control::ACTION_MIN_H,
                10.0,
                can_pick,
                Some("folder"),
            )
        } else {
            ui.add_enabled(can_pick, egui::Button::new(import_lbl))
        };
        set_a11y_label(
            &import,
            egui::Role::Button,
            can_pick,
            "Import addons from a JSON manifest".into(),
        );
        if import.clicked()
            && crate::app::dialog_click_arms(&mut app.dialog_open, DialogPurpose::ImportAddons)
        {
            s.cmds.push(Cmd::Dialog {
                purpose: DialogPurpose::ImportAddons,
            });
        }
    });
    ui.label(
        egui::RichText::new(
            "Export writes a JSON manifest of your addons (source, id, name). \
             Import installs each addon from its source, so a fresh setup ends up with the same set.",
        )
        .small()
        .weak(),
    );
}

/// AF-PR3A (review point 4): the Copy-log request as a pure builder: the
/// joined text + the Log line the CONFIRMED clipboard write records. The
/// count is part of the contract (the copy is the whole visible log).
pub fn log_copy_request(logs: &std::collections::VecDeque<String>) -> Option<(String, String)> {
    let text = logs.iter().cloned().collect::<Vec<_>>().join("\n");
    let n = text.lines().count();
    Some((text, format!("log copied to clipboard ({n} lines)")))
}

/// ARC-124 (05): split a worker log line's `[HH:MM:SS] ` stamp from its
/// message (the skin paints the stamp in the brass timestamp ink). Pure
/// decoration split: the joined parts are EXACTLY the line (the stamp keeps
/// its trailing space in the stamp part), so selection/copy are unchanged.
/// Lines without the stamp (the GUI's own `push_log` lines) return ("", line).
pub fn split_log_stamp(line: &str) -> (&str, &str) {
    if let Some(rest) = line.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            let stamp = &rest[..end];
            let digits = stamp.len() == 8
                && stamp.chars().enumerate().all(|(i, c)| {
                    if i == 2 || i == 5 {
                        c == ':'
                    } else {
                        c.is_ascii_digit()
                    }
                });
            if digits {
                let cut = 1 + end + 1; // "[" + stamp + "]" + one space
                if line.len() > cut && line.as_bytes()[cut] == b' ' {
                    return (&line[..=cut], &line[cut + 1..]);
                }
                return (&line[..cut], &line[cut..]);
            }
        }
    }
    ("", line)
}

/// ARC-124 (05) / ARC-140: the update-STATE lines the guide's green marks.
/// Matches every summary shape the worker and app emit: "N update(s)
/// available" (legacy fixture), "N update available" / "N updates available"
/// (worker's partial/offline count via `design::plural`), "Check updates: N
/// available", "Check (selection): N update(s) available" (scoped check), and
/// "updates found". Keyword set, not per-example string matching.
pub fn is_update_state_line(body: &str) -> bool {
    let l = body.to_lowercase();
    l.contains("update(s) available")
        || l.contains("update available")
        || l.contains("updates available")
        || l.starts_with("check updates:")
        || l.starts_with("check (selection):")
        || l.contains("updates found")
}

/// AF-PR3B (item 2): is an explicit Label text selection active? The
/// hovered-line Ctrl+C copy steps aside for a real selection (the
/// selection is what the user means, and the copy shortcut in `app.rs`
/// routes it through the seam).
pub fn selection_active(ctx: &egui::Context) -> bool {
    ctx.plugin::<egui::text_selection::LabelSelectionState>()
        .lock()
        .has_selection()
}

pub fn log_tab(app: &mut AppGui, ui: &mut egui::Ui) {
    let mut cmds: Vec<Cmd> = Vec::new();
    // ARC-124 phase 4: the vanilla skin drives the Log chrome (05);
    // Dark-only, Light keeps the classic widgets.
    let skin = app.skin_on;
    ui.horizontal(|ui| {
        if skin {
            // the quill in its framed slot + the gold heading ink before the
            // verbs (the mockup's "Session log" cluster: the line-count verb
            // stays the SAME live label, at the end of the row)
            let isz = row_height_at(crate::design::control::HEIGHT, app.cfg.ui.scale) * 0.9;
            let mut slot = ui.available_rect_before_wrap();
            slot.max = slot.min + egui::vec2(isz + 6.0, isz);
            slot.min.y = slot.max.y - isz;
            crate::skin::ctl::slot_frame(ui, slot, "quill");
            ui.advance_cursor_after_rect(slot);
            ui.add_space(6.0);
        }
        let clear = if skin {
            crate::skin::ctl::button(
                ui,
                crate::skin::ctl::Part::Steel,
                "Clear",
                &crate::skin::font::action(),
                crate::skin::ink::GOLD,
                crate::design::control::HEIGHT,
                12.0,
                true,
                Some("trash"),
            )
        } else {
            ui.button("Clear")
        };
        if clear.clicked() {
            app.logs.clear();
        }
        let copy = if skin {
            crate::skin::ctl::button(
                ui,
                crate::skin::ctl::Part::Steel,
                "Copy log",
                &crate::skin::font::action(),
                crate::skin::ink::GOLD,
                crate::design::control::HEIGHT,
                12.0,
                true,
                Some("copy"),
            )
        } else {
            ui.button("Copy log")
        };
        if copy.clicked() {
            // AF-PR3A (review point 4): the copy goes through the worker's
            // clipboard seam (fresh OS handle per attempt, retry budget);
            // the success line rides the CONFIRMED result, not the click.
            // The egui output path stays as the portable delivery (X11 /
            // Wayland portal) the seam cannot cover on every desktop.
            if let Some((text, confirm)) = log_copy_request(&app.logs) {
                ui.ctx().copy_text(text.clone());
                cmds.push(Cmd::ClipboardWrite {
                    text,
                    feedback: crate::worker::CopyFeedback::PushLog(confirm),
                });
            }
        }
        // AF-P3-c specs 1/6: the save dialog AND the `std::fs::write` run on
        // the SAME blocking task in the worker (Cmd::Dialog { SaveLog }); the
        // result lands as Ev::DialogResult -> the Log lines above.
        let save_open = matches!(app.dialog_open, Some(DialogPurpose::SaveLog { .. }));
        let save_lbl = if save_open {
            "Save log\u{2026}"
        } else {
            "Save log"
        };
        let save = if skin {
            // the one main action on the lacquer-red face (05)
            crate::skin::ctl::button(
                ui,
                crate::skin::ctl::Part::Crimson,
                save_lbl,
                &crate::skin::font::action(),
                crate::skin::ink::IVORY,
                crate::design::control::HEIGHT,
                12.0,
                !save_open,
                Some("save"),
            )
        } else {
            ui.add_enabled(!save_open, egui::Button::new(save_lbl))
        };
        set_a11y_label(
            &save,
            egui::Role::Button,
            !save_open,
            "Save the log to a text file".into(),
        );
        if save.clicked() {
            let text = app.logs.iter().cloned().collect::<Vec<_>>().join("\n");
            app.dialog_open = Some(DialogPurpose::SaveLog { text: text.clone() });
            cmds.push(Cmd::Dialog {
                purpose: DialogPurpose::SaveLog { text },
            });
        }
        if skin {
            // the live count as the mockup's gold-bulleted state word
            ui.add_space(13.0);
            let n_txt = crate::design::plural(app.logs.len(), "line");
            let lbl = ui.label(
                egui::RichText::new(n_txt)
                    .color(crate::skin::ink::PROVIDER)
                    .strong(),
            );
            crate::skin::ctl::diamond(
                ui.painter(),
                egui::pos2(lbl.rect.min.x - 10.0, lbl.rect.center().y),
                2.6,
                crate::skin::ink::GOLD,
            );
        } else {
            ui.weak(format!("{} lines", app.logs.len()));
        }
    });
    let copy_pressed = ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::C));
    if skin {
        // the guide's `#0C1015` log field with the mockup's gold keyline and
        // the landscape faded into its lower edge, painted BEFORE the scroll
        // area on the same layer (the text rows ride over it)
        let panel = ui.available_rect_before_wrap();
        crate::skin::ctl::log_surface(ui, panel);
    }
    let mut inset = skin.then(|| crate::rail::framed_content(ui));
    let ui = inset.as_mut().unwrap_or(ui);
    let finish_rail = crate::rail::begin(ui, skin);
    let out = egui::ScrollArea::vertical()
        .min_scrolled_height(0.0)
        .scroll_bar_visibility(egui::containers::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .stick_to_bottom(true)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if app.logs.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(crate::design::space::XL);
                    ui.add(art(
                        ui.ctx(),
                        ART_EMPTY_LOG,
                        "bytes://empty-log.png",
                        96.0,
                        96.0,
                    ));
                    ui.add_space(crate::design::space::M);
                    if skin {
                        ui.label(
                            egui::RichText::new(
                                "Nothing logged yet. Scans, installs and updates are recorded here.",
                            )
                            .color(crate::skin::ink::VALUE),
                        );
                    } else {
                        ui.weak("Nothing logged yet. Scans, installs and updates are recorded here.");
                    }
                });
            }
            // ARC-124: the gutter lane for the visual-only line numbers (05;
            // the selectable text stays EXACTLY the log line - the number is
            // painted decoration, never part of the label or the copy)
            let gut = if skin {
                row_height_at(34.0, app.cfg.ui.scale)
            } else {
                0.0
            };
            let stamp_w = if skin && ui.available_width() > 440.0 {
                ui.painter().layout_no_wrap(
                    "[00:00:00] ".to_owned(),
                    crate::skin::font::log(),
                    crate::skin::ink::TIMESTAMP,
                ).size().x
            } else {
                0.0
            };
            for (i, line) in app.logs.iter().enumerate() {
                let failed =
                    line.contains("FAILED") || line.to_lowercase().contains("failed");
                let mut text = egui::RichText::new(line.clone()).monospace().small();
                if failed {
                    text = text.color(tone(ui, Tone::Bad));
                }
                // AF-PR3B (item 2): the Log tab IS a selectable surface (the
                // owner's model: only the Log, the Changelog, and inputs
                // carry selectable text; the global default is off)
                let resp = if skin {
                    // DM Mono (the guide's log face); the `[HH:MM:SS]` stamp
                    // in the brass timestamp ink, the message in ivory (the
                    // guide's update-green for the update state lines). One
                    // LayoutJob = ONE selectable label: the selection, the
                    // text and the copy all stay the exact line.
                    let (stamp, body) = split_log_stamp(line);
                    let mut job = egui::text::LayoutJob::default();
                    let f = crate::skin::font::log();
                    let fmt = |color: egui::Color32| egui::TextFormat {
                        font_id: f.clone(),
                        color,
                        ..Default::default()
                    };
                    if !stamp.is_empty() {
                        job.append(stamp, 0.0, fmt(crate::skin::ink::TIMESTAMP));
                    }
                    let body_ink = if failed {
                        tone(ui, Tone::Bad)
                    } else if is_update_state_line(body) {
                        crate::skin::ink::UPDATE
                    } else {
                        crate::skin::ink::IVORY
                    };
                    let indent = if stamp.is_empty() { stamp_w } else { 0.0 };
                    job.append(body, indent, fmt(body_ink));
                    let resp = if gut > 0.0 {
                        ui.horizontal(|ui| {
                            let row_min = ui.cursor().min;
                            ui.add_space(gut);
                            let r = ui.add(egui::Label::new(job).wrap().selectable(true));
                            let num = format!("{:02}", i + 1);
                            let ng = ui.fonts_mut(|fnt| {
                                fnt.layout_no_wrap(
                                    num,
                                    egui::FontId::new(
                                        13.0,
                                        egui::FontFamily::Name(crate::skin::font::MONO.into()),
                                    ),
                                    crate::skin::ink::FOLDER,
                                )
                            });
                            let x = (row_min.x + gut - ng.size().x - 10.0).max(row_min.x);
                            ui.painter().galley(
                                egui::pos2(x, r.rect.top() + 2.0),
                                ng,
                                crate::skin::ink::FOLDER.linear_multiply(0.8),
                            );
                            r
                        })
                        .inner
                    } else {
                        ui.add(egui::Label::new(job).selectable(true))
                    };
                    resp
                } else {
                    ui.add(egui::Label::new(text).selectable(true))
                };
                if copy_pressed && resp.hovered() && !selection_active(ui.ctx()) {
                    // AF-PR3A (review point 4): the selected-line copy rides
                    // the clipboard seam; the toast confirms the CONFIRMED
                    // write (it used to fire on the click - on Windows that
                    // was a toast over a no-op)
                    ui.ctx().copy_text(line.clone());
                    cmds.push(Cmd::ClipboardWrite {
                        text: line.clone(),
                        feedback: crate::worker::CopyFeedback::Toast("copied to clipboard".into()),
                    });
                }
            }
        });
    finish_rail(ui, &out);
    for c in cmds {
        app.send(c);
    }
}

/// AF-PR3B (review round 2, item 6): the Help tab - the app's own
/// documentation, rendered from `docs/HELP.md` (the parser + content gates
/// in `help`). Written for a non-technical player: what to press, what it
/// does, the keyboard shortcuts (the authoritative table), the GitHub
/// project page, and the live version line. Text is not selectable here
/// (the AF-PR3B selection model); the links are native open-in-browser.
pub fn help_tab(app: &mut AppGui, ui: &mut egui::Ui) {
    // ARC-124 phase 4: the book spread (06). Dark-only; Light keeps the
    // classic reading column untouched.
    if crate::skin::active(ui.ctx()) {
        help_tab_spread(ui, !app.modal_open());
        return;
    }
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // a reading column: the text is meant to be read, not scanned
            // across a 2560 px panel (the shared form width token funds it)
            let col = (ui.available_width() - crate::design::form::FIELD_W_NARROW).max(0.0) * 0.5;
            ui.horizontal(|ui| {
                ui.add_space(col.min(crate::design::space::XL * 4.0));
                ui.vertical(|ui| {
                    ui.set_max_width(
                        (ui.available_width() - col * 2.0)
                            .clamp(crate::design::form::FIELD_W_NARROW, 720.0),
                    );
                    for block in crate::help::blocks() {
                        render_help_block(ui, block, false, false);
                    }
                    // the live version line (the document is static; the
                    // tab must state the version that is RUNNING)
                    ui.add_space(crate::design::space::SECTION_TOP);
                    let ver = format!(
                        "Addons Forever {}  -  app updates from https://github.com/{}",
                        env!("CARGO_PKG_VERSION"),
                        addons_forever_core::config::DEFAULT_UPDATE_REPO
                    );
                    ui.label(egui::RichText::new(ver).small().weak());
                });
            });
        });
}

/// The skin's block weight for the two-leaf split (rough rendered lines).
fn help_block_weight(block: &crate::help::Block) -> usize {
    use crate::help::Block;
    match block {
        Block::H1(_) => 3,
        Block::H2(_) => 3,
        Block::H3(_) => 2,
        Block::Para(segs) | Block::Bullet(segs) => {
            let chars: usize = segs.iter().map(|s| s.plain().chars().count()).sum();
            chars / 56 + 1
        }
        Block::Table { rows, .. } => rows.len() + 1,
    }
}

/// The leaf split point: the H2 boundary whose prefix weight is closest to
/// half the document (structural - never a per-content special case).
fn help_split(blocks: &[crate::help::Block]) -> (usize, usize) {
    let total: usize = blocks.iter().map(help_block_weight).sum();
    let mut best = 0usize;
    let mut best_d = usize::MAX;
    let mut acc = 0usize;
    for (i, b) in blocks.iter().enumerate() {
        if i > 0 && matches!(b, crate::help::Block::H2(_)) {
            let d = acc.abs_diff(total / 2);
            if d < best_d {
                best_d = d;
                best = i;
            }
        }
        acc += help_block_weight(b);
    }
    (best, blocks.len())
}

/// The rendered skinned help leaf (a book page column of the real document).
fn help_leaf(ui: &mut egui::Ui, blocks: &[crate::help::Block], range: std::ops::Range<usize>) {
    for (i, block) in blocks[range].iter().enumerate() {
        render_help_block(ui, block, true, i == 0);
    }
}

/// AF124 (Audit F1): the aspect-fit book and the two ink-safe leaf
/// rectangles, as a pure function of the available area. Shared by the
/// spread and the geometry test so the motion bounds are always derived
/// from the ACTUAL book, never the mockup's fixed pixel numbers.
pub fn help_spread_rects(bounds: egui::Rect) -> (egui::Rect, egui::Rect, egui::Rect) {
    let h = bounds.height().min(bounds.width() / 1.5);
    let book = egui::Rect::from_center_size(bounds.center(), egui::vec2(h * 1.5, h));
    let at = |x: f32, y: f32| {
        egui::Pos2::new(
            book.min.x + book.width() * x,
            book.min.y + book.height() * y,
        )
    };
    // The left leaf continues over the lower castle artwork. Clipping it at
    // the old 0.666 boundary hid the end of the document before scrolling.
    let left = egui::Rect::from_min_max(at(0.060, 0.076), at(0.447, 0.905));
    let right = egui::Rect::from_min_max(at(0.548, 0.076), at(0.909, 0.905));
    (book, left, right)
}

// Both leaves are fixed, clipped children of a single scroll owner. Store
// measured travel, never separate offsets. A short leaf gets zero travel.
fn book_progress(y: f32, ranges: [f32; 2]) -> f32 {
    let longest = ranges[0].max(ranges[1]);
    if longest > 0.0 {
        (y / longest).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn help_tab_spread(ui: &mut egui::Ui, allow_keys: bool) {
    use egui::{Color32, Layout, Pos2, Rect, ScrollArea, UiBuilder};
    let blocks = crate::help::blocks();
    let bounds = ui.available_rect_before_wrap();
    let gutter = crate::rail::reserve(true);
    if bounds.width() < 2.0 * gutter + 2.0 || bounds.height() < 2.0 {
        return;
    }
    let tex = crate::skin::textures(ui.ctx());
    let usable = bounds.shrink2(egui::vec2(gutter, 0.0));
    let (book, left, right) = help_spread_rects(usable);
    let (split, n) = help_split(blocks);
    let spread = book.width() >= 1000.0 && split > 0 && split < n;
    let clip = ui.clip_rect().intersect(bounds);
    let paint = ui.painter().with_clip_rect(clip);
    let (paper, windows, cuts) = if spread {
        paint.image(
            tex.book().id(),
            book,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
        let inset = egui::vec2(5.0, 3.0);
        (
            book,
            [left.shrink2(inset), right.shrink2(inset)],
            [0..split, split..n],
        )
    } else {
        let page = Rect::from_center_size(
            usable.center(),
            egui::vec2(usable.width().min(760.0), usable.height()),
        );
        let uv = Rect::from_min_max(Pos2::new(0.555, 0.185), Pos2::new(0.90, 0.865));
        paint.image(tex.book().id(), page, uv, Color32::WHITE);
        let pad = 22.0_f32.min(page.width() * 0.07).min(page.height() * 0.07);
        (page, [page.shrink(pad), Rect::NOTHING], [0..n, n..n])
    };
    let outer = Rect::from_min_max(paper.min, paper.max + egui::vec2(gutter, 0.0));
    let id = ui.scope_id().with("af3-book-extent");
    // On reflow we preserve proportional position. The tuple carries the
    // last measured ranges, optional one-shot correction, and last offset.
    let (prev, correction, offset) = ui
        .ctx()
        .data(|d| d.get_temp::<([f32; 2], Option<f32>, f32)>(id))
        .unwrap_or(([0.0; 2], None, 0.0));
    let mut next = [0.0_f32; 2];
    let mut target = correction;
    if allow_keys {
        let page = (windows[0].height() * 0.88).max(1.0);
        let range = prev[0].max(prev[1]);
        let base = target.unwrap_or(offset);
        ui.input_mut(|input| {
            use egui::{Key, Modifiers};
            for (key, y) in [
                (Key::Home, 0.0),
                (Key::End, range),
                (Key::PageUp, base - page),
                (Key::PageDown, base + page),
            ] {
                if input.consume_key(Modifiers::NONE, key) {
                    target = Some(y.clamp(0.0, range));
                    break;
                }
            }
        });
    }
    let layout = || Layout::top_down(egui::Align::Min);
    ui.scope_builder(UiBuilder::new().max_rect(outer).layout(layout()), |ui| {
        ui.set_clip_rect(outer.intersect(clip));
        let finish = crate::rail::begin(ui, true);
        let mut scroll = ScrollArea::vertical()
            .id_salt("af3-whole-book")
            .scroll_bar_visibility(crate::rail::visibility(true))
            .min_scrolled_height(0.0)
            .max_height(outer.height())
            .auto_shrink([false, false]);
        if let Some(y) = target {
            scroll = scroll.vertical_scroll_offset(y);
        }
        let out = scroll.show_viewport(ui, |body, viewport| {
            let q = book_progress(viewport.min.y, prev);
            for k in 0..(if spread { 2 } else { 1 }) {
                let window = windows[k];
                let top = window.min - egui::vec2(0.0, q * prev[k]);
                // A new child does not enlarge the parent's content rectangle.
                // Keep its origin in screen space, independent of body.min_rect.
                let rect = Rect::from_min_size(top, window.size());
                let mut leaf = body.new_child(
                    UiBuilder::new()
                        .id_salt(("af3-ink", k))
                        .max_rect(rect)
                        .layout(layout()),
                );
                leaf.set_clip_rect(window.intersect(clip));
                leaf.set_width(window.width());
                help_leaf(&mut leaf, blocks, cuts[k].clone());
                if cuts[k].end == n {
                    leaf.add_space(crate::design::space::SECTION_TOP);
                    leaf.label(
                        egui::RichText::new(format!(
                            "Addons Forever {}  -  https://github.com/{}",
                            env!("CARGO_PKG_VERSION"),
                            addons_forever_core::config::DEFAULT_UPDATE_REPO
                        ))
                        .small()
                        .color(crate::skin::ink::PARCH_INK),
                    );
                }
                next[k] = (leaf.min_rect().height() + 12.0 - window.height()).max(0.0);
            }
            // One range lets both leaves finish together. No wheel forwarding.
            body.set_min_height(viewport.height() + next[0].max(next[1]));
        });
        let changed = (next[0] - prev[0]).abs() > 0.5 || (next[1] - prev[1]).abs() > 0.5;
        let reflow = if changed {
            ui.ctx().request_repaint();
            Some(book_progress(offset, prev) * next[0].max(next[1]))
        } else {
            None
        };
        ui.ctx()
            .data_mut(|d| d.insert_temp(id, (next, reflow, out.state.clamped_offset().y)));
        finish(ui, &out);
    });
}

#[cfg(test)]
mod af3_book_tests {
    use super::{book_progress, help_spread_rects};
    #[test]
    fn af3_uneven_leaves_have_one_normalized_position() {
        for ranges in [[900.0, 375.0], [40.0, 600.0], [0.0, 125.0], [0.0, 0.0]] {
            let [a, b]: [f32; 2] = ranges;
            for step in 0..=100 {
                let t = step as f32 / 100.0;
                let q = book_progress(t * a.max(b), ranges);
                assert!((q * a - t * a).abs() < 0.001 && (q * b - t * b).abs() < 0.001);
            }
        }
        assert_eq!(book_progress(-100.0, [30.0, 20.0]), 0.0);
        assert_eq!(book_progress(900.0, [30.0, 20.0]), 1.0);
    }

    #[test]
    fn the_left_leaf_reaches_the_lower_book_artwork() {
        let bounds = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0));
        let (_, left, right) = help_spread_rects(bounds);
        assert_eq!(left.max.y, right.max.y);
        assert!(left.max.y > bounds.min.y + bounds.height() * 0.8);
    }
}

fn render_help_block(ui: &mut egui::Ui, block: &crate::help::Block, skin: bool, first: bool) {
    use crate::help::Block;
    match block {
        Block::H1(segs) => {
            ui.add_space(crate::design::space::M);
            if skin {
                // Eczar on parchment (the guide's 33-36 pt heading) + the
                // mockup's beaded rule under the title
                let edge = ui.available_rect_before_wrap().max.x;
                let h = ui.add(
                    egui::Label::new(
                        egui::RichText::new(help_rich(segs, false).text().to_string())
                            .font(crate::skin::font::parch_heading())
                            .color(crate::skin::ink::PARCH_HEAD),
                    )
                    .selectable(false),
                );
                crate::skin::ctl::heading_rule(
                    ui,
                    h.rect.center().y + h.rect.height() * 0.62,
                    h.rect.max.x + 10.0,
                    edge - 8.0,
                );
            } else {
                ui.heading(help_rich(segs, true));
                ui.separator();
            }
        }
        Block::H2(segs) => {
            ui.add_space(if first {
                crate::design::space::M
            } else {
                crate::design::space::SECTION_TOP
            });
            if skin {
                let edge = ui.available_rect_before_wrap().max.x;
                let h = ui.add(
                    egui::Label::new(
                        egui::RichText::new(help_rich(segs, false).text())
                            .font(crate::skin::font::parch_heading())
                            .color(crate::skin::ink::PARCH_HEAD),
                    )
                    .selectable(false),
                );
                crate::skin::ctl::heading_rule(
                    ui,
                    h.rect.center().y + h.rect.height() * 0.62,
                    h.rect.max.x + 10.0,
                    edge - 8.0,
                );
            } else {
                ui.heading(help_rich(segs, true));
            }
        }
        Block::H3(segs) => {
            ui.add_space(crate::design::space::L);
            if skin {
                ui.label(
                    egui::RichText::new(help_rich(segs, false).text())
                        .font(egui::FontId::new(
                            19.0,
                            egui::FontFamily::Name(crate::skin::font::LORA_BOLD.into()),
                        ))
                        .color(crate::skin::ink::PARCH_HEAD),
                );
            } else {
                ui.label(
                    help_rich(segs, true)
                        .strong()
                        .size(crate::design::r#type::BODY_PT),
                );
            }
        }
        Block::Para(segs) => {
            render_help_inlines(ui, segs, skin);
        }
        Block::Bullet(segs) => {
            // AF124 (Audit F2): the marker is measured first and the text
            // lane is BOUNDED to the remaining page width (the unconstrained
            // horizontal ran paragraphs past the leaf edge into the spine).
            let outer = ui.available_width();
            let mfont = if skin {
                crate::skin::font::help_body()
            } else {
                egui::TextStyle::Body.resolve(ui.style())
            };
            let mw = ui
                .fonts_mut(|f| f.layout_no_wrap("\u{2022}".to_owned(), mfont, egui::Color32::WHITE))
                .size()
                .x
                + ui.spacing().item_spacing.x;
            let w = (outer - mw).max(48.0);
            ui.horizontal(|ui| {
                if skin {
                    ui.label(
                        egui::RichText::new("\u{2022}")
                            .font(crate::skin::font::help_body())
                            .color(crate::skin::ink::PARCH_HEAD),
                    );
                } else {
                    ui.label("\u{2022}");
                }
                ui.vertical(|ui| {
                    ui.set_width(w);
                    render_help_inlines(ui, segs, skin);
                });
            });
        }
        Block::Table { header, rows } => {
            ui.add_space(crate::design::space::M);
            if skin {
                help_table_skinned(ui, header, rows);
                return;
            }
            let cols = header.len().max(rows.first().map_or(1, |r| r.len()));
            egui::Grid::new("help-table")
                .num_columns(cols)
                .spacing([crate::design::space::XL, crate::design::space::S])
                .striped(true)
                .show(ui, |ui| {
                    for cell in header {
                        ui.strong(help_rich(cell, true));
                    }
                    if !header.is_empty() {
                        ui.end_row();
                    }
                    for row in rows {
                        for cell in row {
                            render_help_cell(ui, cell, false, None);
                        }
                        ui.end_row();
                    }
                });
        }
    }
}

/// AF124 (Audit F2): the skinned shortcuts table - TWO measured lanes.
/// Both cells of a row are laid out as wrapped `LayoutJob`s BEFORE the row
/// is placed, and the row advances by `max(height left, height right)` plus
/// the row gap, so a wrapped action can never print over the next row's
/// stripe (the old Grid sized the row from the single-line key cell). The
/// key lane gets the audit's ~38% share of the usable width, prose the
/// remainder; segments keep their real style in the mixed-format job
/// (inline code = the mono face) and arrow glyphs arrive as legible words.
fn help_table_skinned(
    ui: &mut egui::Ui,
    header: &[Vec<crate::help::Seg>],
    rows: &[Vec<Vec<crate::help::Seg>>],
) {
    use crate::help::Seg;
    let key_gap = 16.0_f32;
    let row_gap = crate::design::space::S;
    let row_pad = 4.0_f32;
    let avail = ui.available_width().max(200.0);
    let key_w = ((avail - key_gap) * 0.38)
        .clamp(92.0, 260.0)
        .min(avail * 0.5);
    let act_w = (avail - key_gap - key_w).max(64.0);
    let stripe = egui::Color32::from_rgba_unmultiplied(0x6E, 0x40, 0x1C, 26);
    let head_font = egui::FontId::new(
        15.5,
        egui::FontFamily::Name(crate::skin::font::LORA_BOLD.into()),
    );
    let key_font = egui::FontId::new(13.5, egui::FontFamily::Name(crate::skin::font::MONO.into()));
    let body_font = crate::skin::font::value();
    let cell_job = |ui: &mut egui::Ui, cell: &[Seg], mono_lane: bool, head: bool| {
        let mut job = egui::text::LayoutJob {
            wrap: egui::text::TextWrapping {
                max_width: if mono_lane { key_w } else { act_w },
                ..Default::default()
            },
            ..Default::default()
        };
        for seg in cell {
            let (font, color) = match seg {
                Seg::Code(_) => (key_font.clone(), crate::skin::ink::PARCH_HEAD),
                _ if head => (head_font.clone(), crate::skin::ink::PARCH_HEAD),
                _ if mono_lane => (key_font.clone(), crate::skin::ink::PARCH_HEAD),
                _ => (body_font.clone(), crate::skin::ink::PARCH_INK),
            };
            job.append(
                &seg.plain()
                    .replace('\u{2191}', "Up")
                    .replace('\u{2193}', "Down"),
                0.0,
                egui::TextFormat {
                    font_id: font,
                    color,
                    ..Default::default()
                },
            );
        }
        ui.fonts_mut(|f| f.layout_job(job))
    };
    if !header.is_empty() {
        let x = ui.cursor().min.x;
        let y = ui.cursor().min.y;
        let g0 = cell_job(ui, &header[0], true, true);
        let g1 = cell_job(ui, header.get(1).map_or(&[][..], |c| c), false, true);
        let h = g0.rect.height().max(g1.rect.height());
        ui.scope_builder(
            egui::UiBuilder::new().max_rect(egui::Rect::from_min_size(
                egui::pos2(x, y),
                egui::vec2(avail, h),
            )),
            |ui| {
                ui.put(
                    egui::Rect::from_min_size(egui::pos2(x, y), g0.rect.size()),
                    egui::Label::new(g0).selectable(false),
                );
                ui.put(
                    egui::Rect::from_min_size(egui::pos2(x + key_w + key_gap, y), g1.rect.size()),
                    egui::Label::new(g1).selectable(false),
                );
            },
        );
        ui.add_space(row_gap);
    }
    for (ri, row) in rows.iter().enumerate() {
        let x = ui.cursor().min.x;
        let gk = cell_job(ui, row.first().map_or(&[][..], |c| c), true, false);
        let ga = cell_job(ui, row.get(1).map_or(&[][..], |c| c), false, false);
        let h = gk.rect.height().max(ga.rect.height());
        // reserve the FULL measured row before painting anything
        let (rect, _) = ui.allocate_at_least(egui::vec2(avail, h), egui::Sense::hover());
        let visible = rect.intersect(ui.clip_rect()).height();
        if rect.height() <= ui.clip_rect().height() && visible < 0.80 * h {
            ui.add_space(row_pad + row_gap);
            continue;
        }
        if ri % 2 == 1 {
            ui.painter().rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(x, rect.min.y - row_pad),
                    egui::pos2(x + avail, rect.max.y + row_pad),
                ),
                0.0,
                stripe,
            );
        }
        let y = rect.min.y;
        ui.scope_builder(
            egui::UiBuilder::new().max_rect(egui::Rect::from_min_size(
                egui::pos2(x, y),
                egui::vec2(avail, h),
            )),
            |ui| {
                ui.put(
                    egui::Rect::from_min_size(egui::pos2(x, y), gk.rect.size()),
                    egui::Label::new(gk).selectable(false),
                );
                ui.put(
                    egui::Rect::from_min_size(egui::pos2(x + key_w + key_gap, y), ga.rect.size()),
                    egui::Label::new(ga).selectable(false),
                );
            },
        );
        ui.add_space(row_pad + row_gap);
    }
}

/// A table cell: code segments get the chip treatment (the shortcuts
/// column reads as keys, the description stays prose). Inside the book's
/// leaf the prose cells take a pinned width so the text WRAPS into the
/// page instead of running off it (`wrap_w`).
fn render_help_cell(
    ui: &mut egui::Ui,
    cell: &[crate::help::Seg],
    skin: bool,
    wrap_w: Option<(f32, bool)>,
) {
    use crate::help::Seg;
    if let Some((w, mono)) = wrap_w {
        // one wrapped label per cell: the keys column runs mono + heading
        // ink (it can break across lines instead of truncating), the prose
        // column runs Lato + body ink
        let text: String = cell
            .iter()
            .map(|seg| seg.plain())
            .collect::<Vec<_>>()
            .join("")
            .replace('↑', "Up")
            .replace('↓', "Down");
        let _ = ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.set_width(w);
                ui.label(if mono {
                    egui::RichText::new(text)
                        .font(egui::FontId::new(
                            13.5,
                            egui::FontFamily::Name(crate::skin::font::MONO.into()),
                        ))
                        .color(crate::skin::ink::PARCH_HEAD)
                } else {
                    egui::RichText::new(text)
                        .font(crate::skin::font::value())
                        .color(crate::skin::ink::PARCH_INK)
                });
            });
        });
        return;
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = crate::design::space::XS;
        for seg in cell {
            match seg {
                Seg::Code(t) => {
                    if skin {
                        // the key column: parchment-ink headings, the mono
                        // face the mockup's shortcuts column uses
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(t.clone())
                                    .font(egui::FontId::new(
                                        13.5,
                                        egui::FontFamily::Name(crate::skin::font::MONO.into()),
                                    ))
                                    .color(crate::skin::ink::PARCH_HEAD),
                            )
                            .truncate()
                            .selectable(false),
                        );
                    } else {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(t.clone())
                                    .monospace()
                                    .small()
                                    .color(ui.visuals().strong_text_color()),
                            )
                            .truncate()
                            .selectable(false),
                        );
                    }
                }
                other => {
                    if skin {
                        let fam = if matches!(other, Seg::Strong(_)) {
                            crate::skin::font::LATO_BOLD
                        } else {
                            crate::skin::font::LATO
                        };
                        ui.label(
                            egui::RichText::new(other.plain())
                                .font(egui::FontId::new(15.5, egui::FontFamily::Name(fam.into())))
                                .color(crate::skin::ink::PARCH_INK),
                        );
                    } else {
                        let mut txt = egui::RichText::new(other.plain()).small();
                        if matches!(other, Seg::Strong(_)) {
                            txt = txt.strong();
                        }
                        ui.label(txt);
                    }
                }
            }
        }
    });
}

/// Build one RichText for a segment run. egui 0.37's RichText composes no
/// styles (the 0.38 `append` is not there), so prose renders as clean
/// plain text - the markdown markers are consumed, never shown. Inline
/// emphasis lives where it matters: headings are strong (the base flag)
/// and the shortcut table styles its key column (render_help_cell).
fn help_rich(segs: &[crate::help::Seg], base_strong: bool) -> egui::RichText {
    let mut s = String::new();
    for seg in segs {
        s.push_str(seg.plain());
    }
    let rt = egui::RichText::new(s);
    if base_strong {
        rt.strong()
    } else {
        rt
    }
}

fn render_help_inlines(ui: &mut egui::Ui, segs: &[crate::help::Seg], skin: bool) {
    use crate::help::Seg;
    // links split the paragraph into label runs + native open-in-browser
    // links (egui's Hyperlink asks the shell - the same path the tray and
    // the provider pages use; works on every platform)
    let mut buf: Vec<&Seg> = Vec::new();
    let flush = |ui: &mut egui::Ui, buf: &mut Vec<&Seg>| {
        if !buf.is_empty() {
            let owned: Vec<Seg> = buf.drain(..).cloned().collect();
            if skin {
                // AF124 (Audit F3): ONE mixed-format LayoutJob - emphasis and
                // code style land on the SEGMENTS that carry them (the old
                // path flipped the whole run bold when any segment was
                // strong, losing inline emphasis and splitting the paragraph
                // across faces mid-galley).
                let mut job = egui::text::LayoutJob::default();
                for seg in &owned {
                    let (text, font, color) = match seg {
                        Seg::Code(t) => (
                            t.as_str(),
                            egui::FontId::new(
                                crate::skin::font::HELP_BODY_PT - 1.0,
                                egui::FontFamily::Name(crate::skin::font::MONO.into()),
                            ),
                            crate::skin::ink::PARCH_HEAD,
                        ),
                        Seg::Strong(t) => (
                            t.as_str(),
                            egui::FontId::new(
                                crate::skin::font::HELP_BODY_PT,
                                egui::FontFamily::Name(crate::skin::font::LORA_BOLD.into()),
                            ),
                            crate::skin::ink::PARCH_INK,
                        ),
                        Seg::Text(t) | Seg::Link(t) => (
                            t.as_str(),
                            crate::skin::font::help_body(),
                            crate::skin::ink::PARCH_INK,
                        ),
                    };
                    job.append(
                        text,
                        0.0,
                        egui::TextFormat {
                            font_id: font,
                            color,
                            ..Default::default()
                        },
                    );
                }
                ui.add(egui::Label::new(job).selectable(false));
            } else {
                ui.label(help_rich(&owned, false));
            }
        }
    };
    for seg in segs {
        if let Seg::Link(url) = seg {
            flush(ui, &mut buf);
            let label = url
                .trim_start_matches("https://")
                .trim_start_matches("http://");
            let link_ink = if skin {
                crate::skin::ink::PARCH_HEAD
            } else {
                ui.visuals().hyperlink_color
            };
            let link = egui::RichText::new(label).color(link_ink);
            let link = if skin {
                link.font(egui::FontId::new(
                    crate::skin::font::HELP_BODY_PT,
                    egui::FontFamily::Name(crate::skin::font::LORA_BOLD.into()),
                ))
            } else {
                link
            };
            ui.add(egui::Hyperlink::from_label_and_url(link, url.clone()));
        } else {
            buf.push(seg);
        }
    }
    flush(ui, &mut buf);
}

fn fmt_count(n: i64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1e6)
    } else if n >= 1_000 {
        format!("{:.0}k", n as f64 / 1e3)
    } else {
        n.to_string()
    }
}

fn fmt_date(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|dt| dt.format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

#[cfg(test)]
mod ux3a_tests {
    //! AF-UX3a state machines: Remove confirmation dialog, selection model,
    //! toolbar visibility. Plain #[test]s on the extracted logic, like
    //! [`layout_tests`].

    use super::{
        apply_select_all, header_check_state, selection_update_keys, toggle_selection,
        toolbar_reserve_h, toolbar_visible,
    };
    use crate::app::{
        cancel_remove_dialog, confirm_remove_dialog, open_remove_dialog, RemoveDialog,
    };
    use std::collections::BTreeSet;

    fn sel(keys: &[&str]) -> BTreeSet<String> {
        keys.iter().map(|k| k.to_string()).collect()
    }

    // ---- selection state machine (spec 2) ----

    #[test]
    fn header_select_all_on_visible_rows() {
        let vis = ["k1", "k2", "k3"];
        let mut s = sel(&["k1"]);
        apply_select_all(&mut s, &vis, true);
        assert_eq!(s, sel(&["k1", "k2", "k3"]));
        apply_select_all(&mut s, &vis, true); // idempotent
        assert_eq!(s, sel(&["k1", "k2", "k3"]));
    }

    #[test]
    fn header_deselect_all_touches_only_visible() {
        // k9 is not in the visible set (invisible by filter); the prune rule,
        // not the header, owns its removal - the tab prunes before each render.
        let vis = ["k1", "k2"];
        let mut s = sel(&["k1", "k2", "k9"]);
        apply_select_all(&mut s, &vis, false);
        assert_eq!(s, sel(&["k9"]));
    }

    #[test]
    fn header_partial_state_display_value() {
        assert_eq!(header_check_state(0, 0), Some(false), "no rows: unchecked");
        assert_eq!(header_check_state(3, 0), Some(false));
        assert_eq!(header_check_state(3, 1), None, "some: mixed");
        assert_eq!(header_check_state(3, 2), None);
        assert_eq!(header_check_state(3, 3), Some(true), "all: checked");
    }

    #[test]
    fn per_row_toggle() {
        let mut s = BTreeSet::new();
        toggle_selection(&mut s, "k1");
        assert_eq!(s, sel(&["k1"]));
        toggle_selection(&mut s, "k1");
        assert!(s.is_empty());
        toggle_selection(&mut s, "k2");
        toggle_selection(&mut s, "k1");
        assert_eq!(s, sel(&["k1", "k2"]));
    }

    #[test]
    fn filter_change_drops_invisible_selected_rows() {
        // Simulate AppGui::prune_selection semantics: rows "a","b" visible,
        // "c" filtered out. "c" was selected: it leaves the visible set, so
        // the selection drops exactly it and keeps the rest.
        let visible: std::collections::HashSet<String> =
            ["a".to_string(), "b".to_string()].into_iter().collect();
        let mut s = sel(&["a", "c"]);
        s.retain(|k| visible.contains(k));
        assert_eq!(s, sel(&["a"]));
        // a filter that shows nothing empties the selection
        let none: std::collections::HashSet<String> = Default::default();
        s.retain(|k| none.contains(k));
        assert!(s.is_empty());
    }

    #[test]
    fn empty_selection_is_stable() {
        let mut s = BTreeSet::new();
        apply_select_all(&mut s, &[], true);
        assert!(
            s.is_empty(),
            "select-all over no visible rows selects nothing"
        );
        assert_eq!(header_check_state(0, 0), Some(false));
    }

    // ---- bulk toolbar (spec 4) ----

    #[test]
    fn toolbar_hidden_at_zero_selection_visible_at_one_plus() {
        assert!(!toolbar_visible(0), "no toolbar at zero selection");
        assert!(toolbar_visible(1));
        assert!(toolbar_visible(50));
    }

    #[test]
    fn toolbar_row_position_is_stable() {
        // The reserved height above the table is identical at zero, one and
        // many selection: the table never jumps when the selection changes.
        assert_eq!(toolbar_reserve_h(0), toolbar_reserve_h(1));
        assert_eq!(toolbar_reserve_h(1), toolbar_reserve_h(12));
        assert!(toolbar_reserve_h(0) > 0.0);
    }

    #[test]
    fn update_for_selection_targets_only_selected_with_updates() {
        let sel = ["k1".to_string(), "k3".to_string()];
        let upd: std::collections::HashSet<String> =
            ["k3".to_string(), "k9".to_string()].into_iter().collect();
        assert_eq!(
            selection_update_keys(&sel, &upd),
            vec!["k3".to_string()],
            "acts on exactly the selected addons that have an update"
        );
        assert!(selection_update_keys(&sel, &std::collections::HashSet::new()).is_empty());
    }

    #[test]
    fn bulk_remove_dialog_and_clear_follow_the_selection() {
        let addons = [addon_state("curse:1", "One"), addon_state("curse:2", "Two")];
        let refs: Vec<&_> = addons.iter().collect();
        let s = sel(&["curse:1", "curse:2"]);
        assert_eq!(RemoveDialog::bulk(&s, &refs).targets.len(), 2);
        // Clear selection empties it (toolbar hides again at zero)
        let mut s2 = s.clone();
        s2.clear();
        assert!(!toolbar_visible(s2.len()));
    }

    // ---- dialog state machine (spec 1) ----

    #[test]
    fn dialog_opens_for_single_and_bulk_targets() {
        let mut st = None;
        open_remove_dialog(&mut st, RemoveDialog::single("curse:2382", "BigWigs"));
        let d = st.clone().expect("open");
        assert_eq!(
            d.targets,
            vec![("curse:2382".to_string(), "BigWigs".to_string())]
        );

        open_remove_dialog(&mut st, RemoveDialog::single("github:a/b", "Deck"));
        let d = st.clone().expect("bulk open");
        assert_eq!(d.targets.len(), 1);

        let selected = sel(&["curse:1", "curse:2"]);
        let addons = [
            addon_state("curse:1", "One"),
            addon_state("curse:2", "Two"),
            addon_state("curse:3", "Three"),
        ];
        let refs: Vec<&_> = addons.iter().collect();
        let bulk = RemoveDialog::bulk(&selected, &refs);
        assert_eq!(
            bulk.targets,
            vec![
                ("curse:1".to_string(), "One".to_string()),
                ("curse:2".to_string(), "Two".to_string()),
            ],
            "bulk dialog lists exactly the selected addons"
        );
    }

    #[test]
    fn dialog_confirm_dispatches_exactly_the_named_addons() {
        let mut st = None;
        open_remove_dialog(
            &mut st,
            RemoveDialog {
                targets: vec![
                    ("curse:1".to_string(), "One".to_string()),
                    ("curse:3".to_string(), "Three".to_string()),
                ],
            },
        );
        let keys = confirm_remove_dialog(&mut st);
        assert_eq!(keys, vec!["curse:1".to_string(), "curse:3".to_string()]);
        assert!(st.is_none(), "confirm closes the dialog");
    }

    #[test]
    fn dialog_cancel_and_escape_close_without_side_effects() {
        let mut st = None;
        open_remove_dialog(&mut st, RemoveDialog::single("curse:1", "One"));
        cancel_remove_dialog(&mut st); // Cancel button and Escape share this path
        assert!(st.is_none());
        assert!(
            confirm_remove_dialog(&mut st).is_empty(),
            "confirm after dismiss yields no commands"
        );
    }

    #[test]
    fn dialog_open_while_open_replaces_the_targets() {
        // Defined behavior (spec 1): latest remove request wins, no queue, no
        // side effect from the replaced request.
        let mut st = None;
        open_remove_dialog(&mut st, RemoveDialog::single("curse:1", "One"));
        open_remove_dialog(&mut st, RemoveDialog::single("curse:2", "Two"));
        let keys = confirm_remove_dialog(&mut st);
        assert_eq!(keys, vec!["curse:2".to_string()]);
        assert!(st.is_none());
    }

    fn addon_state(key: &str, name: &str) -> addons_forever_core::store::AddonState {
        use addons_forever_core::types::{Channel, ProviderKind};
        let (p, id) = key.split_once(':').unwrap();
        addons_forever_core::store::AddonState {
            key: key.into(),
            provider: ProviderKind::parse(p).unwrap(),
            external_id: id.into(),
            name: name.into(),
            site_url: None,
            repo_url: None,
            icon_url: None,
            folders: vec![name.into()],
            fingerprints: vec![],
            installed_version: None,
            size_bytes: 0,
            installed_file_id: None,
            channel: Channel::Stable,
            auto_update: false,
            ignored: false,
            manual: false,
            cached_remote: None,
            cached_at: None,
            last_checked: None,
            provider_data: serde_json::Value::Null,
            pending_update: None,
        }
    }
}

#[cfg(test)]
mod layout_tests {
    use super::{apply_boundary_drag, fit_widths};
    const SP: f32 = 8.0;

    fn sum(w: &[f32]) -> f32 {
        w.iter().sum::<f32>() + SP * (w.len() - 1) as f32
    }

    #[test]
    fn widths_fill_the_available_space() {
        let base = vec![260.0, 78.0, 84.0, 64.0, 70.0, 280.0];
        let content = vec![120.0, 64.0, 64.0, 48.0, 56.0, 280.0];
        let min = vec![120.0, 64.0, 64.0, 48.0, 56.0, 280.0];
        for avail in [820.0, 1080.0, 1600.0, 2400.0] {
            let (w, _) = fit_widths(&base, &content, &min, avail, SP, true);
            assert!(
                (sum(&w) - avail).abs() < 0.6,
                "avail {avail} -> sum {}",
                sum(&w)
            );
        }
    }

    #[test]
    fn slack_is_given_up_before_content_is_compressed() {
        // wide user widths, narrow window: content floors must survive intact
        let base = vec![600.0, 400.0, 400.0];
        let content = vec![180.0, 90.0, 90.0];
        let min = vec![100.0, 60.0, 60.0];
        let avail = 420.0; // less than base, more than content + spacing
        let (w, _) = fit_widths(&base, &content, &min, avail, SP, true);
        assert!(
            w[0] >= 180.0,
            "content column truncated by shrinking: {w:?}"
        );
        assert!(
            w[1] >= 90.0 && w[2] >= 90.0,
            "content column truncated: {w:?}"
        );
        assert!((sum(&w) - avail).abs() < 0.6);
    }

    #[test]
    fn content_columns_compress_toward_mins_when_tiny() {
        let base = vec![260.0, 90.0, 90.0];
        let content = vec![260.0, 90.0, 90.0];
        let min = vec![120.0, 60.0, 60.0];
        let avail = 300.0; // below content sum (440 + spacing)
        let (w, _) = fit_widths(&base, &content, &min, avail, SP, true);
        assert!(
            w.iter().zip(&min).all(|(w, m)| *w >= *m),
            "below min: {w:?}"
        );
        assert!((sum(&w) - avail).abs() < 0.6);
        // compression is proportional: the widest column loses the most px
        assert!(w[0] < 260.0 && w[1] <= 90.0);
    }

    #[test]
    fn growth_is_proportional() {
        let base = vec![260.0, 90.0];
        let content = vec![100.0, 90.0];
        let min = vec![100.0, 60.0];
        let (mid, _) = fit_widths(&base, &content, &min, 600.0, SP, true);
        let (big, _) = fit_widths(&base, &content, &min, 1200.0, SP, true);
        // with content floors met, both columns scale by ~the window factor
        let r_mid = mid[0] / (mid[0] + mid[1]);
        let r_big = big[0] / (big[0] + big[1]);
        assert!(
            (r_mid - r_big).abs() < 0.05,
            "not proportional: {r_mid} vs {r_big}"
        );
    }

    #[test]
    fn boundary_drag_cascades_from_the_widest_and_keeps_mins() {
        let mut base = vec![100.0, 100.0, 100.0];
        let min = vec![40.0, 40.0, 40.0];
        // scale 2: display px = base * 2
        apply_boundary_drag(&mut base, &min, 2.0, 0, 20.0);
        assert_eq!(base[0], 110.0);
        assert_eq!(base[1], 90.0); // the NEAREST RIGHT column is the donor
        assert_eq!(base[2], 100.0);
        // AF-PR3B (item 9): a drag wider than one donor cascades OUTWARD
        // to the right (col 2 next; the columns far from the boundary are
        // untouched while the near one has room), width conserved, floors
        // respected. The old order (widest first) shrank a distant column
        // under the user's eyes - the reported "weird" feel.
        apply_boundary_drag(&mut base, &min, 2.0, 0, 200.0);
        assert_eq!(base[0], 210.0);
        assert_eq!(base[1], 20.0); // drained to its floor FIRST
        assert_eq!(base[2], 70.0); // the overflow spills to the next right
        assert_eq!(base[0] + base[1] + base[2], 300.0);
        // dragging past every floor stops at the floors
        apply_boundary_drag(&mut base, &min, 2.0, 0, 500.0);
        assert_eq!(base[1], 20.0);
        assert_eq!(base[2], 20.0);
        assert_eq!(base[0], 460.0); // 210 + (70-20) + (20-20) + ... conserved
                                    // shrinking the boundary returns px to the nearest donor
        apply_boundary_drag(&mut base, &min, 2.0, 0, -40.0);
        assert_eq!(base[0], 440.0);
        assert_eq!(base[1] + base[2], 60.0);
    }
}

// AF-PR3B (review round 2, item 9): "resizing of the columns feels weird"
// - the drag contract: live, linear follow; no content-floor re-snap on a
// user-resized column; monotonic under a window sweep.
#[cfg(test)]
mod af_pr3b_resize_tests {
    use super::{apply_boundary_drag, fit_widths};

    const SP: f32 = 7.0;

    fn sum(w: &[f32]) -> f32 {
        w.iter().sum()
    }

    /// The post-first-frame regime: base widths ARE px (the app converts
    /// them at the first layout): a boundary drag is a 1:1 px follow.
    #[test]
    fn the_drag_follows_the_pointer_one_to_one() {
        let mut cols = vec![200.0, 80.0, 80.0, 60.0, 70.0, 305.0];
        let mins = [120.0f32, 64.0, 64.0, 48.0, 56.0, 305.0];
        let total = sum(&cols);
        let mut prev = cols[0];
        // 8 x 6 px = 48 px of travel; the donors (4 x 16 + 12 px of room
        // above their floors) absorb it without clamping the growth
        for step in 1..9 {
            apply_boundary_drag(&mut cols, &mins, 1.0, 0, 6.0);
            // live follow: the dragged column grows by exactly the delta
            // (donor has room: no clamp, no step, no snap)
            assert!(
                cols[0] > prev,
                "step {step}: width went backwards (prev {prev}, now {})",
                cols[0]
            );
            assert!(
                (cols[0] - prev - 6.0).abs() < 0.01,
                "step {step}: gain lost"
            );
            prev = cols[0];
            assert!((sum(&cols) - total).abs() < 0.11, "table total drifted");
            assert!(cols[1] >= mins[1] - 0.01, "donor below its floor");
        }
    }

    /// The reported "weird": after releasing a narrow drag the column
    /// snapped back to its content floor on the next frame. In the user
    /// regime the content floor never re-indents a resized column.
    #[test]
    fn a_resized_column_is_never_snapped_back_by_the_content_floor() {
        let content = vec![260.0, 90.0, 90.0, 90.0, 90.0, 305.0];
        let mins = [120.0f32, 64.0, 64.0, 48.0, 56.0, 305.0];
        // the user drags col 1 to 70 px - below its 90 pt content floor,
        // above its hard MIN (its labels truncate: that is the user's
        // choice, the content floor must NOT re-indent it)
        let cols = vec![200.0, 70.0, 90.0, 90.0, 90.0, 305.0];
        let avail = sum(&cols) + SP * 5.0;
        let (w, scale) = fit_widths(&cols, &content, &mins, avail, SP, false);
        assert!(scale > 0.0);
        // the user column stays at its requested width (proportional scale
        // is 1.0 at this avail): the content floor must not re-indent it
        assert!(
            (w[1] - 70.0 * scale).abs() < 1.5,
            "col 1 re-snapped to the content floor: {}",
            w[1]
        );
        assert!(w[1] < content[1], "the floor re-imposed itself: {}", w[1]);
    }

    /// A window sweep (resize out, resize back) must never flip a user's
    /// column order: widths scale monotonically, no re-snap, total stable.
    #[test]
    fn a_window_sweep_scales_the_user_widths_monotonically() {
        let content = vec![260.0, 90.0, 90.0, 90.0, 90.0, 305.0];
        let mins = [120.0f32, 64.0, 64.0, 48.0, 56.0, 305.0];
        let cols = vec![200.0, 80.0, 80.0, 60.0, 70.0, 305.0];
        let mut prev: Option<(f32, f32, f32)> = None;
        for w in [600.0, 900.0, 1280.0, 2560.0, 1280.0, 900.0, 600.0] {
            let (ws, _) = fit_widths(&cols, &content, &mins, w, SP, false);
            assert!(ws.iter().all(|x| *x > 0.0));
            let t = (ws[0], ws[2], ws[5]);
            if let Some(p) = prev {
                let grow = t.0 >= p.0 - 0.01 && t.1 >= p.1 - 0.01;
                if w >= 2560.0 {
                    assert!(grow, "widths shrank on a grow step: {t:?} vs {p:?}");
                }
            }
            prev = Some(t);
        }
    }
}

#[cfg(test)]
mod af_ux3b_text_tests {
    //! AF-UX3b spec 6: middle ellipsis, folder sub-line dedupe, sort marker.

    use super::{
        discover_results_text, is_unmanaged_local, middle_ellipsis, row_a11y_text, row_status_word,
        sort_indicator, source_label, sub_line, VERSION_MAX_CHARS,
    };
    use addons_forever_core::types::ProviderKind;

    #[test]
    fn middle_ellipsis_keeps_head_and_tail_of_a_long_version() {
        // the BlizzThreatPlates case: a long marketing version
        let v = "1.60.28-Classic-BCC-v8.2.1-20240301-forever";
        let e = middle_ellipsis(v, VERSION_MAX_CHARS);
        assert!(e.chars().count() <= VERSION_MAX_CHARS, "over budget: {e}");
        assert!(e.starts_with("1.60.28-"), "head lost: {e}");
        assert!(e.ends_with("forever"), "tail lost: {e}");
        assert!(e.contains('\u{2026}'), "no ellipsis: {e}");
        // head + tail are both non-empty and the middle is exactly the dot
        let parts: Vec<&str> = e.split('\u{2026}').collect();
        assert_eq!(parts.len(), 2);
        assert!(!parts[0].is_empty() && !parts[1].is_empty());
    }

    #[test]
    fn middle_ellipsis_never_hard_wraps_mid_token() {
        let v = "8.9.4.247-product-tbc-classic-pack-2024";
        let e = middle_ellipsis(v, 12);
        assert!(
            !e.contains('\n') && !e.contains('\r'),
            "inserted a break: {e}"
        );
        // single "token": no spaces introduced, the ellipsis is the only cut
        assert!(!e.contains(' '));
        assert_eq!(e.chars().count(), 12);
    }

    #[test]
    fn middle_ellipsis_is_sane_at_extreme_widths_and_short_inputs() {
        assert_eq!(
            middle_ellipsis("1.2.3", 22),
            "1.2.3",
            "short token unchanged"
        );
        assert_eq!(middle_ellipsis("123456789012", 12), "123456789012");
        // degenerate budgets: return input (the column truncation owns that
        // regime; we never mangle the token)
        assert_eq!(middle_ellipsis("1.2.3", 0), "1.2.3");
        assert_eq!(middle_ellipsis("1.2.3", 2), "1.2.3");
        // extreme width: full string
        let v = "1.0".repeat(100);
        assert_eq!(middle_ellipsis(&v, 100_000), v);
        // budget of 3: head 1 + ellipsis + tail 1
        let e = middle_ellipsis("abcdefghij", 3);
        assert_eq!(e, "a\u{2026}j");
        // non-ASCII content is split on char boundaries (no panic)
        let e = middle_ellipsis("версия-1.60.28-forever-классик", 10);
        assert!(e.chars().count() <= 10);
        assert!(
            e.ends_with("классик".chars().last().unwrap().to_string().as_str())
                || e.chars().count() == 10
        );
    }

    #[test]
    fn sub_line_dedupes_the_folder_that_equals_the_addon_name() {
        // 5/7 rows of the reviewed screenshot: the only folder IS the name
        let f = |s: &str| vec![s.to_string()];
        assert_eq!(
            sub_line(&f("BlizzThreatPlates"), "BlizzThreatPlates", false),
            ""
        );
        // case-insensitive match
        assert_eq!(
            sub_line(&f("blizzthreatplates"), "BlizzThreatPlates", false),
            ""
        );
        // bundle rows keep the extra folders
        assert_eq!(
            sub_line(&f("BigWigs"), "BigWigs Core", false),
            "BigWigs".to_string()
        );
        assert_eq!(
            sub_line(&["DBM-Core".to_string(), "DBM".to_string()], "DBM", false),
            "DBM-Core"
        );
        // manual source survives the dedupe
        assert_eq!(
            sub_line(&f("BigWigs"), "BigWigs", true),
            "manual source".to_string()
        );
        assert_eq!(
            sub_line(&["A".to_string(), "B".to_string()], "B", true),
            "A  -  manual source"
        );
        // empty folder list, not manual: no sub-line
        assert_eq!(sub_line(&[], "X", false), "");
    }

    #[test]
    fn sort_indicator_marks_exactly_the_active_column() {
        assert_eq!(sort_indicator(1, 1, true), Some(true), "active asc");
        assert_eq!(sort_indicator(1, 1, false), Some(false), "active desc");
        assert_eq!(sort_indicator(1, 0, true), None, "inactive column");
        assert_eq!(sort_indicator(0, 5, false), None);
    }

    // ---- AF-P3-b spec 5: the source label ----

    #[test]
    fn unmanaged_local_folders_read_unmanaged_never_zip_url() {
        // the scan's unmanaged marker (engine/scan.rs: ProviderKind::Zip +
        // external_id "local:<folder>") renders the honest label
        assert_eq!(
            source_label(ProviderKind::Zip, "local:Some Folder"),
            "Unmanaged (local folder)"
        );
        assert!(is_unmanaged_local(ProviderKind::Zip, "local:x"));
        // a real zip install keeps the provider label
        assert_eq!(
            source_label(ProviderKind::Zip, "https://x.test/a.zip"),
            "Zip URL",
            "ProviderKind::label() unchanged for real zip installs"
        );
        assert!(!is_unmanaged_local(
            ProviderKind::Zip,
            "https://x.test/a.zip"
        ));
        // other providers never match, even with a "local:" id (not produced)
        assert!(!is_unmanaged_local(ProviderKind::Curse, "local:2382"));
        assert_eq!(source_label(ProviderKind::Curse, "2382"), "CurseForge");
        // a folder literally named "x" in an id without the prefix is managed
        assert!(!is_unmanaged_local(ProviderKind::Zip, "my:local thing"));
    }

    // ---- AF-P3-b spec 3: the row accessible text ----

    fn a11y_addon(key: &str, version: Option<&str>) -> addons_forever_core::store::AddonState {
        let (p, id) = key.split_once(':').unwrap();
        addons_forever_core::store::AddonState {
            key: key.into(),
            provider: ProviderKind::parse(p).unwrap(),
            external_id: id.into(),
            name: "BigWigs".into(),
            site_url: None,
            repo_url: None,
            icon_url: None,
            folders: vec!["BigWigs".into()],
            fingerprints: vec![],
            installed_version: version.map(str::to_string),
            size_bytes: 0,
            installed_file_id: None,
            channel: addons_forever_core::types::Channel::Stable,
            auto_update: false,
            ignored: false,
            manual: false,
            cached_remote: None,
            cached_at: None,
            last_checked: None,
            provider_data: serde_json::Value::Null,
            pending_update: None,
        }
    }

    #[test]
    fn row_a11y_text_golden_strings() {
        // managed, up to date
        let a = a11y_addon("curse:2382", Some("1.60.28"));
        assert_eq!(
            row_a11y_text(&a, None, row_status_word(false, false, false, false, false)),
            "BigWigs, CurseForge, installed 1.60.28, up to date"
        );
        // managed, update available
        assert_eq!(
            row_a11y_text(
                &a,
                Some("1.60.29"),
                row_status_word(false, true, false, false, false)
            ),
            "BigWigs, CurseForge, installed 1.60.28, available 1.60.29, update available"
        );
        // unmanaged local folder (spec 5 label inside the a11y string)
        let u = a11y_addon("zip:local:My Tweaks", None);
        assert_eq!(
            row_a11y_text(&u, None, row_status_word(true, false, false, false, false)),
            "BigWigs, Unmanaged (local folder), installed unknown, unmanaged local folder"
        );
        // failed
        assert_eq!(
            row_a11y_text(&a, None, row_status_word(false, false, false, true, false)),
            "BigWigs, CurseForge, installed 1.60.28, failed"
        );
        // the state word picks the first by visual priority: running > failed
        assert_eq!(row_status_word(false, true, false, true, true), "working");
        assert_eq!(row_status_word(false, true, false, true, false), "failed");
        assert_eq!(
            row_status_word(true, false, false, false, false),
            "unmanaged local folder"
        );
        assert_eq!(row_status_word(false, false, true, false, false), "ignored");
    }

    // ---- AF-P3-b spec 4: the Discover cap line ----

    #[test]
    fn discover_results_text_reports_the_cap_honestly() {
        let cap = 500;
        // known provider total, capped list: "showing N of M"
        assert_eq!(
            discover_results_text(500, 1234, cap),
            "Showing 500 of 1234 results - refine your query to see more."
        );
        // total known and below the list (provider quirk): not capped
        assert_eq!(
            discover_results_text(12, 12, cap),
            "12 results. Click a column header to sort all of them."
        );
        // total unknown (0) and the list fills the cap: name the cap
        assert_eq!(
            discover_results_text(500, 0, cap),
            "Showing first 500 results - the provider caps search results."
        );
        // under the cap, total unknown: the plain line
        assert_eq!(
            discover_results_text(3, 0, cap),
            "3 results. Click a column header to sort all of them."
        );
        // the singular form of the plain line
        assert_eq!(
            discover_results_text(1, 1, cap),
            "1 result. Click a column header to sort all of them."
        );
        // known total above the cap even when the list is short (early error)
        assert_eq!(
            discover_results_text(50, 900, cap),
            "Showing 50 of 900 results - refine your query to see more."
        );
    }
}

#[cfg(test)]
mod af_ux3b_resize_matrix_tests {
    //! AF-UX3b spec 7: the automated resize matrix.
    //!
    //! Matrix (encoded in the test names below):
    //!   widths  = [200, 320, 480, 640, 820, 1024, 1280, 1600, 2560, 4096] px
    //!   heights = [240, 400, 540, 800, 1200] px
    //!   selection counts = [0, 1, 3, 25] (the bulk toolbar is active at 1+)
    //!
    //! The table chrome (window margins 8 px/side, the fixed Auto column, the
    //! column spacing) is factored in exactly like `addons_tab` computes it.
    //! Contracts checked (the "no clipping / invisible controls" fixes):
    //!   - at every size >= the enforced minimum window (820x540):
    //!     sum(widths) + spacing == table avail (fills, never overflows the
    //!     panel), every column >= its hard minimum, Actions fully visible;
    //!   - below the minimum window: every column keeps a visible width and
    //!     the overhang is bounded (labels truncate; nothing zero-width);
    //!   - the bulk toolbar reserve is selection-count-stable at every width
    //!     (AF-UX3a rule) and grows by whole rows so all controls wrap into
    //!     the panel;
    //!   - the top-bar filter field keeps a sane width at every size.

    use super::{
        enrich_progress_text, filter_field_w, fit_widths, toolbar_reserve_h_at, toolbar_wrap_rows,
        ADDON_ROW_BASE_H, ENRICH_CLUSTER_W, MIN_VIS,
    };

    const SP: f32 = 8.0;
    const PANEL_MARGIN: f32 = 8.0; // CentralPanel default margin per side
    const AUTO_W: f32 = crate::design::col::AUTO;
    const ACTIONS_W: f32 = crate::design::col::ACTIONS;
    const MIN: [f32; 6] = crate::design::col::MIN;
    const BASE: [f32; 6] = crate::design::col::BASE;
    const HEADER_H: f32 = 22.0;
    // AF-UI2-C1 (R-1): the matrix reads the row height from the single
    // source of truth (was a duplicated magic 38.0)
    const ROW_H: f32 = ADDON_ROW_BASE_H;
    const STATUS_H: f32 = 24.0;
    const MIN_WINDOW_W: f32 = 820.0; // main.rs with_min_inner_size
    const MIN_WINDOW_H: f32 = 540.0;

    const WIDTHS: [f32; 10] = [
        200.0, 320.0, 480.0, 640.0, 820.0, 1024.0, 1280.0, 1600.0, 2560.0, 4096.0,
    ];
    const HEIGHTS: [f32; 5] = [240.0, 400.0, 540.0, 800.0, 1200.0];
    const SELS: [usize; 4] = [0, 1, 3, 25];

    /// The 6 proportional columns' available width inside the panel.
    fn table_avail(w: f32) -> f32 {
        (w - 2.0 * PANEL_MARGIN - AUTO_W - SP).max(0.0)
    }

    fn sum(w: &[f32]) -> f32 {
        w.iter().sum::<f32>() + SP * (w.len() - 1) as f32
    }

    #[test]
    fn resize_matrix_w200_to_4096_h240_to_1200_columns_visible_and_table_fits_the_panel() {
        for &w in WIDTHS.iter() {
            for &h in HEIGHTS.iter() {
                let _ = h;
                for sel in SELS {
                    let reserve = toolbar_reserve_h_at(w - 2.0 * PANEL_MARGIN, 1.0);
                    assert!(reserve > 0.0, "toolbar reserve zero at w={w}");
                    // AF-UX3a stability: reserve is selection-count independent
                    for &s2 in SELS.iter() {
                        let _ = s2;
                        assert_eq!(
                            toolbar_reserve_h_at(w - 2.0 * PANEL_MARGIN, 1.0),
                            reserve,
                            "toolbar reserve jumped at w={w} (sel {sel} vs {s2})"
                        );
                    }
                    let avail = table_avail(w);
                    let content: [f32; 6] = MIN;
                    let (cw, _) = fit_widths(&BASE, &content, &MIN, avail, SP, true);
                    // every column keeps a visible width at every size
                    assert!(
                        cw.iter().all(|x| *x >= MIN_VIS - 0.01),
                        "w={w} h={h} sel={sel}: zero-width column {cw:?}"
                    );
                    if w >= MIN_WINDOW_W {
                        // the enforced-window regime: exact fill, never over
                        // the panel, every hard minimum honored
                        assert!(
                            (sum(&cw) - avail).abs() < 0.6,
                            "w={w}: table sum {} != avail {avail}",
                            sum(&cw)
                        );
                        assert!(
                            cw.iter().zip(&MIN).all(|(a, m)| *a >= *m - 0.6),
                            "w={w}: below hard min {cw:?}"
                        );
                        assert!(cw[5] >= ACTIONS_W - 0.6, "w={w}: Actions clipped {cw:?}");
                    } else {
                        // below the minimum window: bounded overhang, the
                        // table may claim the floor width (labels truncate)
                        let floor = 6.0 * MIN_VIS + SP * 5.0;
                        assert!(
                            sum(&cw) <= avail.max(floor) + 0.6,
                            "w={w}: unbounded overhang {cw:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn resize_matrix_narrow_with_bulk_toolbar_active_keeps_every_control_visible() {
        // the owner-reported regime: very narrow window, selection active
        // (AF-UX3a toolbar visible with all 4 buttons + the count label)
        for w in [200.0, 320.0, 429.0, 430.0, 480.0, 640.0, 759.0] {
            let panel_w = w - 2.0 * PANEL_MARGIN;
            let rows = toolbar_wrap_rows(panel_w);
            // AF-UI2-C3 (UX P2-3): the shortened verbs fit ONE row from
            // 430 px panel width; below it the strip wraps to two rows and
            // the reserve CAPS at 68 px (three rows never needed). The
            // 2-rows-minimum expectation of the long-label era is retired
            // deliberately with the labels - the anti-jump reserve
            // mechanism is untouched (lead call D7).
            assert_eq!(
                rows,
                if panel_w >= 430.0 - 2.0 * PANEL_MARGIN {
                    1
                } else {
                    2
                },
                "wrapped rows at w={w}"
            );
            assert!(
                toolbar_reserve_h_at(panel_w, 1.0) >= rows as f32 * 34.0 - 0.01,
                "toolbar reserve {r} < wrapped rows {rows} at w={w}",
                r = toolbar_reserve_h_at(panel_w, 1.0)
            );
            assert!(
                toolbar_reserve_h_at(panel_w, 1.0) <= 68.0 + 0.01,
                "toolbar reserve exceeds the 68 px cap at w={w}"
            );
            // wrapped rows shrink as the window grows (monotonic)
            assert!(
                toolbar_wrap_rows(panel_w) >= toolbar_wrap_rows(panel_w + 2000.0),
                "toolbar rows grew with width at w={w}"
            );
            // the table is never given a negative width
            assert!(table_avail(w) >= 0.0);
            let (cw, _) = fit_widths(&BASE, &MIN, &MIN, table_avail(w), SP, true);
            // the Actions column keeps a clickable, non-zero slice
            assert!(
                cw[5] >= MIN_VIS - 0.01,
                "Actions invisible at w={w}: {cw:?}"
            );
        }
        // the toolbar fits in one row at wide widths (no wasted space)
        // AF-UI2-C3 (UX P2-3): the shortened verbs collapsed the middle
        // band - one row from 430, two rows below (the 68 px cap).
        // (Changed deliberately with the label shortening, the lane's call.)
        assert_eq!(toolbar_wrap_rows(760.0), 1);
        assert_eq!(toolbar_wrap_rows(2000.0), 1);
        // and gains rows as it narrows
        assert_eq!(toolbar_wrap_rows(640.0), 1);
        assert_eq!(toolbar_wrap_rows(430.0 - 2.0 * PANEL_MARGIN), 1);
        assert_eq!(toolbar_wrap_rows(429.0 - 2.0 * PANEL_MARGIN), 2);
        assert_eq!(toolbar_wrap_rows(320.0), 2);
        // the two-row cap: three rows never needed with the short verbs
        assert_eq!(toolbar_wrap_rows(200.0), 2);
    }
    #[test]
    fn resize_matrix_top_bar_filter_stays_inside_the_panel() {
        for &w in WIDTHS.iter() {
            // buttons eat ~430 px of the bar; whatever is left drives the
            // filter (same clamp the top bar applies)
            let avail_after_buttons = (w - 2.0 * PANEL_MARGIN - 430.0).max(0.0);
            let fw = filter_field_w(avail_after_buttons);
            assert!((80.0..=240.0).contains(&fw), "filter width {fw} at w={w}");
            assert!(fw <= w, "filter wider than the window at w={w}");
        }
    }

    /// AF-PERF Phase 3: with the enrichment cluster (progress + Stop) present,
    /// the top bar still respects the AF-UX3b spec 7 fill contract at every
    /// size, including the minimum window - the Stop button stays inside.
    #[test]
    fn resize_matrix_enrichment_cluster_fits_the_top_bar() {
        for &w in WIDTHS.iter().filter(|w| **w >= MIN_WINDOW_W) {
            let avail_after_buttons = (w - 2.0 * PANEL_MARGIN - 430.0 - ENRICH_CLUSTER_W).max(0.0);
            let fw = filter_field_w(avail_after_buttons);
            assert!((80.0..=240.0).contains(&fw), "filter width {fw} at w={w}");
            let total = 430.0 + ENRICH_CLUSTER_W + fw + 2.0 * PANEL_MARGIN;
            assert!(
                total <= w + 0.5,
                "enrichment top bar overhangs at w={w}: {total}"
            );
        }
        // the label is bounded, so the cluster reserve is a real constant
        assert_eq!(enrich_progress_text(12, 300), "Identify sources 12 / 300");
        assert_eq!(
            enrich_progress_text(400, 300),
            "Identify sources 300 / 300",
            "done is capped to total"
        );
    }

    #[test]
    fn resize_matrix_vertical_chrome_fits_the_minimum_window_height() {
        // toolbar (widest reserve) + table header + first row + status bar
        // must fit the enforced minimum window height (540 px): the first
        // row is visible without scrolling at every size in the matrix
        for &w in WIDTHS.iter().filter(|w| **w >= MIN_WINDOW_W) {
            for &h in HEIGHTS.iter().filter(|h| **h >= MIN_WINDOW_H) {
                let chrome =
                    toolbar_reserve_h_at(w - 2.0 * PANEL_MARGIN, 1.0) + HEADER_H + ROW_H + STATUS_H;
                assert!(chrome < h, "vertical chrome {chrome} >= h {h} at w={w}");
            }
        }
    }

    #[test]
    fn geometry_floors_fit_the_minimum_window_width() {
        // pins the layout contract the matrix relies on: at the enforced
        // 820 px minimum, the sum of hard column floors (incl. the full
        // Actions column) fits the table's available width
        let avail = table_avail(MIN_WINDOW_W);
        let floors: f32 = MIN.iter().sum::<f32>() + SP * 5.0;
        assert!(
            floors <= avail,
            "hard floors {floors} exceed the minimum-window table width {avail}"
        );
    }

    #[test]
    fn extreme_narrow_widths_still_sum_to_the_avail_not_beyond_the_floor() {
        // 40 px of table space (degenerate): all six columns stay visible
        let (cw, _) = fit_widths(&BASE, &MIN, &MIN, 40.0, SP, true);
        assert!(cw.iter().all(|x| *x >= MIN_VIS - 0.01), "{cw:?}");
        // the sum is bounded by the visible-minimum floor, not by the old
        // inflated 40*n floor: 6*24 + 5*8 = 184 max
        assert!(
            sum(&cw) <= 6.0 * MIN_VIS + SP * 5.0 + 0.6,
            "sum {}",
            sum(&cw)
        );
    }
}

/// AF-P3-c spec 5/7: the sort model tests - ordering parity vs the baseline
/// comparator (golden over a shuffled fixture), the key-computation count
/// (the `perf.rs` request-count model applied to sorting), the autodetect
/// cache, and the dialog/clipboard click guards.
#[cfg(test)]
mod p3c_sort_tests {
    use super::{
        addon_sort_key, autodetect_preview, sort_addons, sort_addons_by_key, AddonSortKey,
    };
    use addons_forever_core::flavor::Flavor;
    use addons_forever_core::store::{AddonState, PendingUpdate};
    use addons_forever_core::types::{Channel, ProviderKind, RemoteFile, RemoteMeta};
    use std::cell::Cell;
    use std::path::PathBuf;

    fn meta_version(v: &str) -> Option<RemoteMeta> {
        Some(RemoteMeta {
            provider: ProviderKind::Curse,
            external_id: "1".into(),
            name: "n".into(),
            author: None,
            site_url: None,
            repo_url: None,
            description: None,
            icon_url: None,
            downloads: None,
            updated_at: None,
            files: vec![RemoteFile {
                file_id: "f".into(),
                version: v.into(),
                channel: Channel::Stable,
                file_name: "f.zip".into(),
                url: "https://example.invalid/f.zip".into(),
                headers: Default::default(),
                flavors: vec![],
                flavor_meta: false,
                date: None,
                size: None,
                md5: None,
                sha1: None,
                changelog_url: None,
            }],
        })
    }

    fn row(key: &str, name: &str, provider: ProviderKind) -> AddonState {
        AddonState {
            key: key.into(),
            provider,
            external_id: key.split(':').nth(1).unwrap_or("x").into(),
            name: name.into(),
            site_url: None,
            repo_url: None,
            icon_url: None,
            folders: vec![name.into()],
            fingerprints: vec![],
            installed_version: None,
            size_bytes: 0,
            installed_file_id: None,
            channel: Channel::Stable,
            auto_update: false,
            ignored: false,
            manual: false,
            cached_remote: None,
            cached_at: None,
            last_checked: None,
            provider_data: serde_json::Value::Null,
            pending_update: None,
        }
    }

    /// A fixture that stresses every sort dimension: case-mixed names,
    /// multi-digit versions (where naive string sort differs), sizes,
    /// providers, pending updates and cached-first-file versions.
    fn fixture() -> Vec<AddonState> {
        let mut rows: Vec<AddonState> = Vec::new();
        for i in 0..40usize {
            let mut r = row(
                &format!("curse:{}", 1000 + i),
                &format!("{}addon {:02}", if i % 3 == 0 { "Zed" } else { "alpha" }, i),
                ProviderKind::Curse,
            );
            r.installed_version = Some(format!("{}.{}.{}", i % 7, (i * 13) % 11, 100 - i));
            r.size_bytes = (i as u64 * 7919) % 64;
            if i % 5 == 0 {
                r.pending_update = Some(PendingUpdate {
                    file_id: "u".into(),
                    version: format!("9.{}", 40 - i),
                    prerelease: false,
                });
            }
            if i % 4 == 0 {
                r.cached_remote = meta_version(&format!("5.{}", (i * 3) % 17));
            }
            rows.push(r);
        }
        for (i, p) in [ProviderKind::Tukui, ProviderKind::GitHub]
            .iter()
            .enumerate()
        {
            let mut r = row(&format!("{}:x{}", p.as_str(), i), "beta addon 07", *p);
            r.installed_version = Some(format!("1.{}", i));
            rows.push(r);
        }
        // AF-IMP4 I-1: letter-tagged and v-prefixed versions. These are the
        // rows the OLD key (digits-only + raw-string tiebreak) ordered wrong,
        // so the golden rig now pins the FIXED order.
        for (i, v) in ["1.0.0", "1.0.0c", "1.0.0b", "v1.0.0", "1.0.10c", "2.0-rc1"]
            .into_iter()
            .enumerate()
        {
            let mut r = row(
                &format!("curse:tag{i}"),
                &format!("tagged addon {i}"),
                ProviderKind::Curse,
            );
            r.installed_version = Some(v.into());
            if i % 2 == 0 {
                r.pending_update = Some(PendingUpdate {
                    file_id: format!("u{i}"),
                    version: v.into(),
                    prerelease: false,
                });
            }
            rows.push(r);
        }
        rows
    }

    fn shuffle(rows: &mut [AddonState], seed: u64) {
        let mut h = seed | 1;
        let mut rnd = move || {
            h ^= h << 13;
            h ^= h >> 7;
            h ^= h << 17;
            h
        };
        for i in (1..rows.len()).rev() {
            let j = (rnd() % (i as u64 + 1)) as usize;
            rows.swap(i, j);
        }
    }

    /// AF-IMP4 I-1 (AF-QA2 I-1): the Installed/Available sort key dropped the
    /// letter tag (`version_key` keeps digits only) and fell back to a raw
    /// lowercase string, which INVERTS the order for version-shaped strings:
    /// `1.0.0c` sorted BELOW `v1.0.0` while `version_cmp` ranks it above. The
    /// column must agree with `version_cmp`.
    #[test]
    fn sort_by_installed_column_orders_letter_tags() {
        let mut rows = Vec::new();
        for (key, v) in [
            ("curse:1", "1.0.1"),
            ("curse:2", "1.0.0c"),
            ("curse:3", "v1.0.0"),
            ("curse:4", "1.0.0"),
        ] {
            let mut r = row(key, key, ProviderKind::Curse);
            r.installed_version = Some(v.into());
            rows.push(r);
        }
        let mut refs: Vec<&AddonState> = rows.iter().collect();
        sort_addons(&mut refs, 1, true);
        let got: Vec<&str> = refs
            .iter()
            .map(|a| a.installed_version.as_deref().unwrap())
            .collect();
        assert_eq!(
            got,
            vec!["1.0.0", "v1.0.0", "1.0.0c", "1.0.1"],
            "1.0.0 == v1.0.0 on the core (raw string breaks the tie), then the \
             letter-tag row, then 1.0.1 - the order version_cmp gives"
        );
        sort_addons(&mut refs, 1, false);
        let got: Vec<&str> = refs
            .iter()
            .map(|a| a.installed_version.as_deref().unwrap())
            .collect();
        assert_eq!(
            got,
            vec!["1.0.1", "1.0.0c", "v1.0.0", "1.0.0"],
            "descending is the exact inversion"
        );
        // the column agrees with `version_cmp` pairwise (the acceptance rule)
        for (i, a) in refs.iter().enumerate() {
            for b in refs.iter().skip(i + 1) {
                let (va, vb) = (
                    a.installed_version.as_deref().unwrap(),
                    b.installed_version.as_deref().unwrap(),
                );
                assert_ne!(
                    addons_forever_core::util::version_cmp(va, vb),
                    std::cmp::Ordering::Less,
                    "descending column must never list {va} before an older {vb}"
                );
            }
        }
        // the Available column (2) carries the tag too
        let mut avail = Vec::new();
        for (key, v) in [("curse:5", "2.0.0"), ("curse:6", "2.0.0b")] {
            let mut r = row(key, key, ProviderKind::Curse);
            r.pending_update = Some(PendingUpdate {
                file_id: "f".into(),
                version: v.into(),
                prerelease: false,
            });
            avail.push(r);
        }
        let mut refs: Vec<&AddonState> = avail.iter().collect();
        sort_addons(&mut refs, 2, true);
        assert_eq!(refs[0].pending_update.as_ref().unwrap().version, "2.0.0");
        assert_eq!(refs[1].pending_update.as_ref().unwrap().version, "2.0.0b");
    }

    /// The BASELINE comparator (the code AF-P3-c replaced, verbatim): the
    /// golden reference for the parity test - recomputing `versionish()` and
    /// `to_lowercase()` per side per comparison.
    ///
    /// AF-IMP4 I-1: its Version key is the FIXED one (`version_sort_key`, the
    /// tags as ordering data, lowercased raw string as the final tiebreak).
    /// This is an intentional behavior change to the golden: the rig used to
    /// pin the digits-only key, which ranked a letter-tagged version below a
    /// `v`-prefixed one of the same core and so disagreed with `version_cmp`.
    fn legacy_sort_addons(rows: &mut [AddonState], col: usize, asc: bool) {
        use addons_forever_core::store::AddonState as A;
        fn versionish(a: &A, available: bool) -> (Vec<u64>, String) {
            let v = if available {
                a.pending_update
                    .as_ref()
                    .map(|p| p.version.clone())
                    .or_else(|| {
                        a.cached_remote
                            .as_ref()
                            .and_then(|m| m.files.first().map(|f| f.version.clone()))
                    })
            } else {
                a.installed_version.clone()
            }
            .unwrap_or_default();
            (
                addons_forever_core::util::version_sort_key(&v),
                v.to_lowercase(),
            )
        }
        rows.sort_by(|a, b| {
            let ord = match col {
                1 => versionish(a, false).cmp(&versionish(b, false)),
                2 => versionish(a, true).cmp(&versionish(b, true)),
                3 => a.size_bytes.cmp(&b.size_bytes),
                4 => (a.provider.as_str(), a.name.to_lowercase())
                    .cmp(&(b.provider.as_str(), b.name.to_lowercase())),
                _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            };
            if asc {
                ord
            } else {
                ord.reverse()
            }
        });
    }

    #[test]
    fn sort_addons_parity_golden_all_columns_all_directions() {
        // AF-P3-c spec 5: the cached-key sort returns EXACTLY the baseline
        // order (stable-sort ties included) over shuffled fixtures.
        for seed in [1u64, 7, 99, 12345, 20261211] {
            for col in 0..5 {
                for asc in [true, false] {
                    let mut legacy = fixture();
                    let mut fast = legacy.clone();
                    shuffle(&mut legacy, seed);
                    shuffle(&mut fast, seed);
                    legacy_sort_addons(&mut legacy, col, asc);
                    let mut refs: Vec<&AddonState> = fast.iter().collect();
                    sort_addons(&mut refs, col, asc);
                    let got: Vec<String> = refs.iter().map(|a| a.key.clone()).collect();
                    let want: Vec<String> = legacy.iter().map(|a| a.key.clone()).collect();
                    assert_eq!(got, want, "seed {seed}, col {col}, asc {asc}");
                }
            }
        }
    }

    #[test]
    fn cached_key_sort_computes_the_key_once_per_row() {
        // AF-P3-c spec 7(c): O(n) key computations, not O(n log n) - the
        // counting key fn is the instrument (perf.rs request-count model).
        let rows = fixture();
        let n = rows.len();
        let mut refs: Vec<&AddonState> = rows.iter().collect();
        let count = Cell::new(0usize);
        sort_addons_by_key(&mut refs, true, |a| {
            count.set(count.get() + 1);
            addon_sort_key(a, 2)
        });
        assert_eq!(count.get(), n, "exactly one key computation per row");
        // ...the legacy comparator pays per COMPARISON: instrument it.
        let mut legacy = rows.clone();
        let cmp = Cell::new(0usize);
        legacy.sort_by(|a, b| {
            cmp.set(cmp.get() + 1);
            let ka = addon_sort_key(a, 2);
            let kb = addon_sort_key(b, 2);
            match (ka, kb) {
                (AddonSortKey::Version(x), AddonSortKey::Version(y)) => x.cmp(&y),
                _ => std::cmp::Ordering::Equal,
            }
        });
        assert!(
            cmp.get() > n,
            "the old comparator computed keys per comparison: {} >= n rows",
            cmp.get()
        );
    }

    #[test]
    fn autodetect_preview_runs_once_per_arm_not_per_frame() {
        // AF-P3-c spec 3: at most ONE disk scan per (tab-open, flavor-change,
        // rescan). Counting probe, 10 renders per arming.
        let calls = Cell::new(0usize);
        let probe = |f: Flavor| {
            calls.set(calls.get() + 1);
            Some(PathBuf::from(format!("/wow/{}/AddOns", f.label())))
        };
        let mut cache = None;
        let mut dirty = true; // tab open arms
        for _ in 0..10 {
            let got = autodetect_preview(&mut cache, &mut dirty, Flavor::Forever, &probe);
            assert_eq!(got, Some(PathBuf::from("/wow/WoW: Forever/AddOns")));
        }
        assert_eq!(calls.get(), 1, "10 frames, one scan");
        // flavor change (the tab arms + drops the cache)
        cache = None;
        dirty = true;
        for _ in 0..5 {
            autodetect_preview(&mut cache, &mut dirty, Flavor::Retail, &probe);
        }
        assert_eq!(calls.get(), 2, "flavor change re-arms exactly once");
        // explicit rescan
        dirty = true;
        autodetect_preview(&mut cache, &mut dirty, Flavor::Retail, &probe);
        autodetect_preview(&mut cache, &mut dirty, Flavor::Retail, &probe);
        assert_eq!(calls.get(), 3, "rescan recomputes once, then caches");
    }

    #[test]
    fn preview_cache_keeps_a_negative_result() {
        // "nothing auto-detected" is a COMPUTED result (Some(None)): the
        // cache must not re-probe every frame after a miss.
        let calls = Cell::new(0usize);
        let probe = |_f: Flavor| {
            calls.set(calls.get() + 1);
            None
        };
        let mut cache = None;
        let mut dirty = true;
        for _ in 0..4 {
            assert_eq!(
                autodetect_preview(&mut cache, &mut dirty, Flavor::Tbc, &probe),
                None
            );
        }
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn dialog_and_paste_clicks_cannot_double_open() {
        use crate::app::{clipboard_click_arms, dialog_click_arms};
        use crate::worker::{ClipboardTarget, DialogPurpose};
        let mut open = None;
        assert!(dialog_click_arms(&mut open, DialogPurpose::BrowseAddonsDir));
        // second click while open: no command (no double-open)
        assert!(!dialog_click_arms(
            &mut open,
            DialogPurpose::BrowseAddonsDir
        ));
        assert!(!dialog_click_arms(
            &mut open,
            DialogPurpose::SaveLog { text: "x".into() }
        ));
        open = None; // Ev::DialogResult clears
        assert!(dialog_click_arms(
            &mut open,
            DialogPurpose::SaveLog { text: "x".into() }
        ));
        let mut busy = None;
        assert!(clipboard_click_arms(
            &mut busy,
            ClipboardTarget::SettingsDir
        ));
        assert!(!clipboard_click_arms(
            &mut busy,
            ClipboardTarget::SettingsDir
        ));
        busy = None; // Ev::ClipboardText clears
        assert!(clipboard_click_arms(
            &mut busy,
            ClipboardTarget::SettingsDir
        ));
    }

    #[test]
    fn tab_open_arms_the_preview_only_on_entry() {
        use crate::app::{tab_switch_arms_autodetect, Tab};
        assert!(tab_switch_arms_autodetect(Tab::Addons, Tab::Settings));
        assert!(tab_switch_arms_autodetect(Tab::Log, Tab::Settings));
        assert!(!tab_switch_arms_autodetect(Tab::Settings, Tab::Settings));
        assert!(!tab_switch_arms_autodetect(Tab::Settings, Tab::Addons));
    }
}

/// AF-UI2-C1 (R-1, owner-named): the row-height / text-clipping probe.
/// Row heights used to be a magic 38.0 that the two-line addon row (name +
/// folder sub-line, plus the 16 px badge) does not fit - text cut off - and
/// the height ignored font scaling entirely. Single source of truth for the
/// row-height math, and the ellipsis rules honored at every width.
#[cfg(test)]
mod af_ui2c1_row_layout_tests {
    use super::{
        addon_row_height, discover_row_height, ellipsis_budget_w, ellipsized_version_w, fit_widths,
        middle_ellipsis, table_header_height, toolbar_reserve_h_at, ADDON_ROW_BASE_H,
        DISCOVER_ROW_BASE_H, MIN_VIS, ROW_LINE_H, ROW_SUB_LINE_H, ROW_VPAD, VERSION_MAX_CHARS,
    };

    const SP: f32 = 8.0;
    const PANEL_MARGIN: f32 = 8.0;
    const AUTO_W: f32 = crate::design::col::AUTO;
    const ACTIONS_W: f32 = crate::design::col::ACTIONS;
    const MIN: [f32; 6] = crate::design::col::MIN;
    const BASE: [f32; 6] = crate::design::col::BASE;
    const STATUS_H: f32 = 24.0;

    /// the layout probe: three window sizes x the long-version fixture
    const SIZES: [f32; 3] = [820.0, 1280.0, 2560.0];
    const LONG_VERSIONS: [&str; 3] = [
        "1.60.28-beta-20261210-plus-classic",
        "v11.0.20261211T093000-forever",
        "2",
    ];

    fn table_avail(w: f32) -> f32 {
        (w - 2.0 * PANEL_MARGIN - AUTO_W - SP).max(0.0)
    }

    #[test]
    fn measured_row_height_fits_the_two_line_row_at_every_font_scale() {
        // the two-line addon row (badge/name line + sub-line) + cell padding:
        // the magic 38.0 was BELOW the content height even at scale 1.
        // AF124 (Audit A6): zoom reaches the UI once, through egui's zoom
        // factor, which grows rows AND glyphs together - the LOGICAL budgets
        // are therefore zoom-invariant, and the old `* scale` budgets (which
        // produced the 2.25x double scale) are gone.
        for scale in [0.5f32, 1.0f32, 1.25, 1.5, 2.0, 2.5] {
            let h = addon_row_height(scale);
            let need = ROW_LINE_H + ROW_SUB_LINE_H + ROW_VPAD;
            assert!(
                h >= need - 0.01,
                "row {h} clips the two-line content {need} at zoom {scale}"
            );
            assert!(h >= ADDON_ROW_BASE_H, "row shrank below the base height");
            // the discover table (name + description) likewise
            let d = discover_row_height(scale);
            assert!(
                d >= ROW_LINE_H + ROW_SUB_LINE_H + ROW_VPAD * 0.8,
                "discover row {d} clips at zoom {scale}"
            );
            assert!(d >= DISCOVER_ROW_BASE_H);
        }
        // stable: row height is a function of the font scale ONLY, never of
        // the window size (no per-resize layout jumps between identical rows)
        for &w in SIZES.iter() {
            for scale in [0.5f32, 1.0, 1.5, 2.5] {
                let _ = w;
                assert_eq!(
                    addon_row_height(scale),
                    addon_row_height(1.0),
                    "logical row height must not double-scale with the zoom"
                );
            }
        }
        // the header scales too, and the chrome fits the enforced minimum
        // window height at scale 1 (the resize-matrix contract, 540 px)
        assert!(table_header_height(1.0) >= 22.0);
        for &w in SIZES.iter() {
            let chrome = toolbar_reserve_h_at(w - 2.0 * PANEL_MARGIN, 1.0)
                + table_header_height(1.0)
                + addon_row_height(1.0)
                + STATUS_H;
            assert!(chrome < 540.0, "vertical chrome {chrome} at w={w}");
        }
    }

    #[test]
    fn probe_three_window_sizes_x_long_versions_no_clipped_text() {
        for &w in SIZES.iter() {
            for v in LONG_VERSIONS.iter() {
                let shown = middle_ellipsis(v, VERSION_MAX_CHARS);
                assert!(shown.chars().count() <= VERSION_MAX_CHARS);
                // the content floors the table measures for these rows
                let vw = ellipsized_version_w(1.0);
                let content: [f32; 6] = [220.0, vw, vw, 48.0, 56.0, ACTIONS_W];
                let (cw, _) = fit_widths(&BASE, &content, &MIN, table_avail(w), SP, true);
                assert!(cw.iter().all(|x| *x >= MIN_VIS - 0.01), "w={w}: {cw:?}");
                // the ellipsis rule is honored at EVERY width: even when the
                // column cannot show the full label, it can show the
                // truncation ellipsis (a cell that cannot show it would clip
                // text mid-glyph - the owner-reported symptom)
                assert!(
                    cw[1] >= ellipsis_budget_w(1.0) - 0.01
                        && cw[2] >= ellipsis_budget_w(1.0) - 0.01,
                    "w={w}: no room for the ellipsis in {cw:?}",
                );
                if w > 820.0 {
                    // the regime with slack: the fully ellipsized version
                    // renders unwrapped and un-truncated
                    assert!(
                        cw[1] >= vw - 0.6 && cw[2] >= vw - 0.6,
                        "w={w}: version column clipped: {cw:?}",
                    );
                }
            }
        }
    }

    #[test]
    fn toolbar_reserve_scales_with_the_font() {
        // AF124 (Audit A6): the zoom applies once through egui's zoom factor
        // - the reserve and the controls inside it grow together in physical
        // pixels, so the LOGICAL reserve stays at its measured size at every
        // zoom (the old 34 x zoom budget was the double scale).
        for scale in [0.5f32, 1.0, 1.5, 2.5] {
            let r = toolbar_reserve_h_at(1000.0, scale);
            assert!(
                r >= 34.0 - 0.01,
                "toolbar reserve {r} clips the unzoomed content (zoom {scale})"
            );
        }
        // the row-height math is width-independent: same reserve, same rows
        let a = toolbar_reserve_h_at(1000.0, 2.0);
        let b = toolbar_reserve_h_at(1000.0, 2.0);
        assert_eq!(a, b);
    }

    #[test]
    fn ellipsis_budget_and_version_floor_agree() {
        // the visible-minimum floor of every column is >= the ellipsis
        // budget: MIN_VIS is the contract that keeps the rule true
        assert!(
            MIN_VIS + 0.01 >= ellipsis_budget_w(1.0),
            "ellipsis cannot render at MIN_VIS"
        );
        // and the full ellipsized version is a bounded, sane width
        assert!(
            ellipsized_version_w(1.0) <= 200.0,
            "the version floor exploded"
        );
    }
}

// AF-PR2A-3 (Fix A): the row's title / sub-line pair shares one left x.
#[cfg(test)]
mod af_pr2a3_align_tests {
    use super::addon_text_left_x;
    use crate::design::Density;

    #[test]
    fn title_and_sub_line_share_the_left_x_per_density() {
        // ARC-63 pixel evidence: the title (behind the reserved chip slot)
        // was indented relative to the sub-line (at the cell edge), so the
        // pair read as two columns. Gate: the same left x in every density
        // variant of the row layout.
        for d in [Density::Comfortable, Density::Compact] {
            let (title_x, sub_x, sub_painted) = addon_text_left_x(d);
            assert_eq!(
                title_x, sub_x,
                "title {title_x} and sub-line {sub_x} diverge at {:?}",
                d
            );
            // AF-PR3B (item 1): both paint at the cell's left edge - the
            // leading chip reservation is gone (the chip rides after the
            // name), so the pair's shared left x is the cell edge itself.
            // The name's left x never shifts when a badge chip appears.
            assert_eq!(
                title_x, 0.0,
                "the Addon text must sit at the cell's left edge at {:?}",
                d
            );
            // Comfortable paints the sub-line (the shared-x pair is visible);
            // Compact relocates it to the name's hover (AFUI-17, unchanged)
            assert_eq!(sub_painted, d == Density::Comfortable);
        }
    }

    /// AF-PR3C (item 1) gate: the real-paint left-x probe. The owner's
    /// regression: after the ARC-103 checkbox column the names rendered
    /// CENTER JUSTIFIED (the full-width name slot laid its child out
    /// `centered_and_justified`). The contract: the NAME TEXT and the
    /// SUB-LINE TEXT both start at the Addon column's content edge — the
    /// same x the "Addon" header paints at — at 3 window widths x both
    /// densities. (The static `addon_text_left_x` shared-x pair above is the
    /// layout model; this probe is the pixel truth, the af_pr3b Discover
    /// alignment probe's pattern.)
    #[test]
    fn name_and_sub_line_start_at_the_column_edge() {
        use super::{addons_tab, AppGui};
        use addons_forever_core::store::AddonState;
        use addons_forever_core::types::{Channel, ProviderKind};
        let row = AddonState {
            key: "curse:alignrow".into(),
            provider: ProviderKind::Curse,
            external_id: "alignrow".into(),
            name: "AlignProbe".into(),
            site_url: None,
            repo_url: None,
            icon_url: None,
            folders: vec!["AlignProbe".into(), "AlignExtra".into()],
            fingerprints: vec![],
            installed_version: Some("1.0.0".into()),
            size_bytes: 1024,
            installed_file_id: None,
            channel: Channel::Stable,
            auto_update: false,
            ignored: false,
            manual: false,
            cached_remote: None,
            cached_at: None,
            last_checked: None,
            provider_data: serde_json::Value::Null,
            pending_update: None,
        };
        // 3 widths x 2 densities: density derives from the window width
        // (Comfortable >= 1360, Compact below) — probe both sides plus the
        // large width, and force each density via the window size.
        for w in [820.0f32, 1280.0, 2560.0] {
            for density in [
                crate::design::Density::Comfortable,
                crate::design::Density::Compact,
            ] {
                let mut app = AppGui::test_view();
                app.tab = crate::app::Tab::Addons;
                // density is FORCED via the config (window_size derives it
                // from the width; the gate needs both densities at each
                // width, the owner's "at all widths/densities")
                app.window_size = None;
                app.cfg = std::sync::Arc::new({
                    let mut c = addons_forever_core::config::AppConfig::default();
                    c.ui.density = density.label().to_string();
                    c
                });
                app.addons = vec![row.clone()];
                let ctx = egui::Context::default();
                let out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(w, 900.0),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        egui::CentralPanel::default().show(ui, |ui| {
                            addons_tab(&mut app, ui);
                        });
                    },
                );
                let mut painted: Vec<(f32, f32, String)> = out
                    .shapes
                    .iter()
                    .filter_map(|cs| match &cs.shape {
                        egui::epaint::Shape::Text(t) => {
                            Some((t.pos.x, t.pos.y, t.galley.text().trim().to_string()))
                        }
                        _ => None,
                    })
                    .filter(|(_, _, s)| !s.is_empty())
                    .collect();
                out.drop_without_applying_deltas();
                painted.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.total_cmp(&b.0)));
                let find = |needle: &str| {
                    painted
                        .iter()
                        .find(|(_, _, s)| s == needle)
                        .unwrap_or_else(|| panic!("no {needle:?} painted at w={w} {density:?}"))
                };
                let header = find("Addon");
                let name = find("AlignProbe");
                assert!(
                    (name.0 - header.0).abs() < 0.6,
                    "w={w} {density:?}: the name starts at x={}, not the Addon \
                     column's content edge x={} (the centered-names regression)",
                    name.0,
                    header.0
                );
                // the sub-line: painted only in Comfortable (Compact
                // relocates it to the name's hover, AFUI-17)
                let sub = painted.iter().find(|(_, _, s)| s == "AlignExtra");
                match density {
                    crate::design::Density::Comfortable => {
                        let sub = sub.expect("Comfortable paints the folder sub-line");
                        assert!(
                            (sub.0 - name.0).abs() < 0.6,
                            "w={w}: the sub-line starts at x={}, the name at x={} — \
                             the pair must share ONE left x (ARC-92)",
                            sub.0,
                            name.0
                        );
                    }
                    crate::design::Density::Compact => {
                        assert!(sub.is_none(), "Compact must not paint the sub-line");
                    }
                }
            }
        }
    }
}

// AF-PR3B (review round 2, item 1): the checkbox-to-name gap. The owner
// report: "the distance between the checkmark and the addon name is huge -
// like a tab in front of every addon name and description". The gate: the
// gap from the checkbox's right edge to the name's left edge is a single
// design spacing token (space::L) at every probe width, in both densities.
#[cfg(test)]
mod af_pr3b_checkbox_gap_tests {
    use super::checkbox_to_text_gap;

    const SIZES: [f32; 3] = [820.0, 1280.0, 2560.0];

    #[test]
    fn the_checkbox_and_name_read_as_one_unit_at_every_probe_width() {
        for &w in SIZES.iter() {
            // the row render path picks its density at these widths; the
            // horizontal contract is density-independent by design
            let _d = crate::design::density_for_width(w);
            let gap = checkbox_to_text_gap();
            assert!(
                gap <= crate::design::space::L + f32::EPSILON,
                "w={w}: checkbox-to-name gap {gap} exceeds the spacing token {:?}",
                crate::design::space::L
            );
            // the checkmark keeps real press room: the column is the
            // checkbox widget, not a 58 pt strip
            assert!(
                gap >= crate::design::space::M,
                "w={w}: gap {gap} crowds the checkmark's press target"
            );
        }
        // the pre-fix gap: a 44 pt dead strip after the box, the 7 pt
        // column gap, and the 66 pt chip reservation in front of the name
        let pre = 44.0 + 7.0 + 62.0 + 4.0;
        assert!(checkbox_to_text_gap() < pre / 10.0, "the tab must be gone");
    }

    #[test]
    fn the_gap_holds_in_both_densities() {
        for d in [
            crate::design::Density::Comfortable,
            crate::design::Density::Compact,
        ] {
            let (title_x, sub_x, _) = super::addon_text_left_x(d);
            assert_eq!(title_x, sub_x);
            assert!(checkbox_to_text_gap() <= crate::design::space::L);
        }
    }
}

// AF-PR3B (review round 2, item 10): the Size column. The store computes
// and caches the on-disk bytes (core scan tests); the table renders them
// human-readable, and an unknown size is the dim dash - never blank.
#[cfg(test)]
mod af_pr3b_size_tests {
    use super::{addons_tab, fmt_size, AppGui};
    use addons_forever_core::store::AddonState;
    use addons_forever_core::types::{Channel, ProviderKind};

    #[test]
    fn sizes_render_human_readable_and_unknown_is_a_dash() {
        assert_eq!(fmt_size(0), "\u{2014}");
        assert_eq!(fmt_size(2048), "2 KB");
        assert_eq!(fmt_size(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(fmt_size(3 * (1u64 << 30)), "3.0 GB");
    }

    fn sized_row(key: &str, size_bytes: u64) -> AddonState {
        AddonState {
            key: key.into(),
            provider: ProviderKind::Curse,
            external_id: key.rsplit(':').next().unwrap_or("x").into(),
            name: key.rsplit(':').next().unwrap_or("x").into(),
            site_url: None,
            repo_url: None,
            icon_url: None,
            folders: vec![format!("F{key}")],
            fingerprints: vec![],
            installed_version: Some("1.0".into()),
            size_bytes,
            installed_file_id: None,
            channel: Channel::Stable,
            auto_update: false,
            ignored: false,
            manual: false,
            cached_remote: None,
            cached_at: None,
            last_checked: None,
            provider_data: serde_json::Value::Null,
            pending_update: None,
        }
    }

    #[test]
    fn the_size_column_paints_the_measured_bytes() {
        // the render-column assertion: a real egui frame through the
        // Add-ons tab paints the formatted sizes (and the dash for a row
        // the scan has not sized yet)
        let mut app = AppGui::test_view();
        app.addons = vec![
            sized_row("curse:sized", 2048),
            sized_row("curse:unknown", 0),
        ];
        let ctx = egui::Context::default();
        let out = ctx.run_ui(egui::RawInput::default(), |ui| {
            addons_tab(&mut app, ui);
        });
        let painted: Vec<String> = out
            .shapes
            .iter()
            .filter_map(|cs| match &cs.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        out.drop_without_applying_deltas();
        assert!(
            painted.iter().any(|t| t == "2 KB"),
            "the Size column never painted the measured bytes: {painted:?}"
        );
        assert!(
            painted.iter().any(|t| t == "\u{2014}"),
            "an unknown size must paint the dash, not blank"
        );
    }
}

// AF-PR2A-3 (Fix B): the Available column's width policy - the version
// text grows with the column, ellipsis only on true overflow.
#[cfg(test)]
mod af_pr2a3_available_tests {
    use super::{version_budget_chars, version_cell_text, CHAR_W_SMALL};

    // a real-world marketing version (the F-09 fixture family): 34 chars,
    // over the fixed 22-char cap the old policy truncated at in every column
    const LONG: &str = "1.60.28-beta-20261210-plus-classic";

    // narrow (the column floor regime), default (the BASE width), wide
    const WIDTHS: [f32; 3] = [64.0, 84.0, 400.0];

    #[test]
    fn available_text_tracks_the_column_width() {
        for &w in WIDTHS.iter() {
            let shown = version_cell_text(LONG, w, 1.0);
            let overflows = (LONG.chars().count() as f32) * CHAR_W_SMALL > w;
            if overflows {
                assert!(
                    shown.contains('\u{2026}'),
                    "w={w}: overflow must ellipsize, got {shown:?}"
                );
                // the ellipsized label fits the column it was cut for
                assert!(
                    (shown.chars().count() as f32) * CHAR_W_SMALL <= w + 0.01,
                    "w={w}: the label overruns the column: {shown:?}"
                );
            } else {
                assert!(
                    !shown.contains('\u{2026}'),
                    "w={w}: room for the full version, got {shown:?}"
                );
                assert_eq!(shown, LONG);
            }
        }
    }

    #[test]
    fn the_budget_grows_monotonically_with_the_column() {
        assert!(version_budget_chars(64.0, 1.0) < version_budget_chars(84.0, 1.0));
        assert!(version_budget_chars(84.0, 1.0) < version_budget_chars(400.0, 1.0));
        // the rendered text tracks it: a wider column shows more characters
        let narrow = version_cell_text(LONG, 64.0, 1.0);
        let wide = version_cell_text(LONG, 160.0, 1.0);
        assert!(
            wide.chars().count() > narrow.chars().count(),
            "wide shows {wide:?}, narrow {narrow:?}"
        );
        // AF124 (Audit A6): zoom scales the column AND the glyphs (ctx
        // zoom factor), so the logical char budget is zoom-invariant.
        assert_eq!(
            version_budget_chars(200.0, 2.0),
            version_budget_chars(200.0, 1.0)
        );
    }

    #[test]
    fn fitting_text_is_never_truncated_at_any_width() {
        // the ellipsis appears only on true overflow - short versions and
        // the unenriched dash ride every column width untouched
        for &w in WIDTHS.iter() {
            assert_eq!(version_cell_text("1.4.9", w, 1.0), "1.4.9");
            assert_eq!(version_cell_text("\u{2014}", w, 1.0), "\u{2014}");
        }
    }
}

// AF-UI2-C2 (AFUI-13): vocabulary sweep gates (row/action-cell strings).
#[cfg(test)]
mod af_ui2c2_vocab_tests {
    use super::{busy_cell_text, enrich_progress_text, spinner_a11y_label};

    #[test]
    fn the_actions_cell_reads_the_canonical_phase() {
        assert_eq!(busy_cell_text("download", 0.42), "download 42%");
        // INT-8: the swap phase is `swapping`, never a second `install`
        assert_eq!(busy_cell_text("swapping", 0.0), "swapping\u{2026}");
        assert_eq!(busy_cell_text("enriching", 0.0), "Identify sources\u{2026}");
    }

    #[test]
    fn the_spinner_a11y_names_the_phase_canonically() {
        assert_eq!(spinner_a11y_label("enriching"), "working: Identify sources");
        assert_eq!(spinner_a11y_label("download"), "working: download");
    }

    #[test]
    fn the_header_cluster_uses_the_map_words() {
        // AFUI-2 renders from the phase; AFUI-13 sets the words
        assert_eq!(enrich_progress_text(12, 300), "Identify sources 12 / 300");
        assert_eq!(enrich_progress_text(0, 0), "Identify sources 0 / 0");
    }

    #[test]
    fn the_header_select_all_is_all() {
        // lead call D2: "Sel" -> "All"
        assert_eq!(super::SELECT_ALL_LABEL, "All");
    }

    #[test]
    fn the_notes_button_replaces_the_row_log_collision() {
        // UX §3: row action "Log" -> "Changelog" (the tab keeps "Log";
        // AF-PR3A review point 3: the button names the window it opens)
        assert_eq!(super::NOTES_BUTTON_LABEL, "Changelog");
        assert_eq!(super::NOTES_BUTTON_HOVER, "Release notes for this addon");
    }

    #[test]
    fn selected_rows_get_a_theme_derived_tint() {
        // AFUI-11: the row tint is a visible, theme-derived wash (both
        // themes ship a non-zero selection alpha on weak_bg_fill)
        for v in [egui::Visuals::dark(), egui::Visuals::light()] {
            let tint = super::selected_row_tint(&v);
            // a real paint: the theme's selection fill, not the panel
            assert_ne!(tint, v.panel_fill, "the tint must be visible");
            assert!(tint.a() > 0, "the selection tint must paint");
        }
    }

    #[test]
    fn the_unknown_version_reads_unknown() {
        // visible `unknown` = the a11y word (row_a11y_text)
        assert_eq!(super::UNKNOWN_VERSION_LABEL, "unknown");
    }
}

// AF-UI2-C2 (R-2): high-DPI - pixel art at native resolution.
#[cfg(test)]
mod af_ui2c2_dpi_tests {
    use super::art_native_px;

    #[test]
    fn pixel_art_lands_on_integer_physical_pixels() {
        // Windows 125 / 150 / 200 % scaling of the 16 px badge and the
        // 96 px empty-state art: the rendered size is WHOLE physical pixels
        // (nearest sampling), so the pixel art never resamples.
        assert_eq!(art_native_px(16.0, 1.0), 16.0);
        assert_eq!(art_native_px(16.0, 1.25), 20.0);
        assert_eq!(art_native_px(16.0, 1.5), 24.0);
        assert_eq!(art_native_px(16.0, 2.0), 32.0);
        assert_eq!(art_native_px(96.0, 1.25), 120.0);
        assert_eq!(art_native_px(96.0, 1.5), 144.0);
        assert_eq!(art_native_px(96.0, 2.0), 192.0);
        // fractional products floor to a whole pixel, never below 1
        assert_eq!(art_native_px(16.0, 1.3), 20.0);
        assert_eq!(art_native_px(0.4, 1.0), 1.0);
    }
}

// AF-UI2-C3 (AFUI-21 / A-4 + A-5): the checkbox a11y contract. The header
// tri-state announced NOTHING (AccessKit `Checked::Mixed` has no egui 0.37
// field - name encoding is the API-level fix); the row checkbox carried a
// name with no selection state and no Available version. The gates below
// fail at the C2 tip.
#[cfg(test)]
mod af_ui2c3_a11y_tests {
    use super::*;
    use addons_forever_core::types::ProviderKind;

    fn addon() -> addons_forever_core::store::AddonState {
        addons_forever_core::store::AddonState {
            key: "curse:2382".into(),
            name: "BigWigs".into(),
            provider: ProviderKind::Curse,
            external_id: "2382".into(),
            folders: vec!["BigWigs".into()],
            site_url: None,
            repo_url: None,
            icon_url: None,
            fingerprints: vec![],
            installed_version: None,
            size_bytes: 0,
            installed_file_id: None,
            channel: addons_forever_core::types::Channel::Stable,
            auto_update: false,
            ignored: false,
            manual: false,
            cached_remote: None,
            cached_at: None,
            last_checked: None,
            provider_data: serde_json::Value::Null,
            pending_update: None,
        }
    }

    #[test]
    fn the_available_version_rides_the_row_name() {
        // A-5: the core job is "which addon has an update, to what" - a
        // screen reader heard the state word, not the target version
        let a = addon();
        assert_eq!(
            row_a11y_text(&a, Some("1.60.29"), "update available"),
            "BigWigs, CurseForge, installed unknown, available 1.60.29, update available"
        );
        // no available version: the old string, untouched (golden parity)
        assert_eq!(
            row_a11y_text(&a, None, "up to date"),
            "BigWigs, CurseForge, installed unknown, up to date"
        );
    }

    #[test]
    fn the_header_name_encodes_the_tri_state() {
        // A-4: none / some / all, encoded in the name (egui 0.37 emits no
        // mixed-state node - the name is the accessible fact)
        assert_eq!(
            header_a11y_name(header_check_state(0, 0)),
            "Select all visible addons: none selected"
        );
        assert_eq!(
            header_a11y_name(header_check_state(5, 0)),
            "Select all visible addons: none selected"
        );
        assert_eq!(
            header_a11y_name(header_check_state(5, 2)),
            "Select all visible addons: some selected"
        );
        assert_eq!(
            header_a11y_name(header_check_state(5, 5)),
            "Select all visible addons: all selected"
        );
    }

    #[test]
    fn the_row_name_states_the_selection() {
        // A-4: "names state the state" - selection is part of the row name
        assert_eq!(
            row_a11y_name("BigWigs, up to date", true),
            "BigWigs, up to date \u{2014} selected"
        );
        assert_eq!(
            row_a11y_name("BigWigs, up to date", false),
            "BigWigs, up to date \u{2014} not selected"
        );
    }
}

// AF-UI2-C3 (AFUI-16 / INT-12, UX P2-3): the bulk-toolbar strip. The
// always-reserved band rendered as unexplained dead whitespace at zero
// selection, the verb labels were long (Check-selection,
// Update-for-selection (2)), and the strip had no visual layer. Fixes: the inert
// caption, shortened verbs (toolbar fits ONE row at >= 430 px, the reserve
// caps at two rows below), and the L3 band tint. The reserve math stays -
// lead call D7. The gates below fail at the C2 tip.
#[cfg(test)]
mod af_ui2c3_toolbar_tests {
    use super::*;

    #[test]
    fn the_zero_selection_band_ships_no_caption() {
        // AF-PR3C item 6: the owner retired the zero-selection bulk-actions
        // helper text. The band is the L3 layer (tint, stroke with the
        // verbs); the string must not appear in any shipped source.
        let needle = format!("{}{}{}", "Select addons", " for bulk ", "actions");
        // AF-PR3C item 6, string 2: the Settings pointer hint
        let hint = format!(
            "{}{}",
            "Keyboard shortcuts, guides, ", "and the project page"
        );
        for f in ["tabs.rs", "app.rs", "help.rs"] {
            let src = std::fs::read_to_string(format!("{}/src/{f}", env!("CARGO_MANIFEST_DIR")))
                .expect("source");
            assert!(
                !src.contains(&needle),
                "{f} still ships the bulk-actions caption"
            );
            assert!(
                !src.contains(&hint),
                "{f} still ships the Help-tab pointer hint"
            );
        }
    }

    #[test]
    fn the_verbs_are_short_and_count_where_it_matters() {
        // UX P2-3: copy-level shortening, counts stay where they act
        assert_eq!(
            toolbar_verb_labels(3, 2),
            (
                "Check".to_string(),
                "Update (2)".to_string(),
                "Remove (3)".to_string()
            )
        );
        assert_eq!(
            toolbar_verb_labels(1, 0),
            (
                "Check".to_string(),
                "Update".to_string(),
                "Remove (1)".to_string()
            )
        );
    }

    #[test]
    fn shortened_verbs_fit_one_row_at_430_and_the_reserve_caps_at_two() {
        // the reserve MECHANISM is untouched (anti-jump); the thresholds
        // move with the shortened labels: 1 row at >= 430, 2 below (68 px
        // cap) - the long-label 760/430/3 thresholds are retired
        assert_eq!(toolbar_wrap_rows(2000.0), 1);
        // the 430 px WINDOW (panel = 430 - 2*8 margins) is one row
        assert_eq!(toolbar_wrap_rows(430.0 - 2.0 * PANEL_SIDE_MARGIN), 1);
        assert_eq!(toolbar_wrap_rows(413.0), 2);
        assert_eq!(toolbar_wrap_rows(200.0), 2);
        // the reserve at the panel floor: 2 rows, never 3
        assert_eq!(toolbar_reserve_h_at(200.0, 1.0), TOOLBAR_H * 2.0);
    }

    #[test]
    fn the_l3_band_tint_marks_the_selection_layer() {
        // F-05 layer contract: L3 = selection verbs on a tinted band
        let dark = l3_band_tint(true);
        let light = l3_band_tint(false);
        assert_ne!(dark, light);
        let panel = crate::design::color::surface::DARK_PANEL;
        assert!(
            main_contrast(dark, panel) > 1.05,
            "dark band distinct from the panel"
        );
        assert!(main_contrast(dark, panel) < 1.6, "dark band stays calm");
    }

    fn main_contrast(a: egui::Color32, b: egui::Color32) -> f32 {
        // the app's contrast function lives in main; re-derive the ratio
        // locally (the gate needs the definition, not the wiring)
        let lum = |c: egui::Color32| {
            let lin = |v: u8| {
                let s = v as f32 / 255.0;
                if s <= 0.04045 {
                    s / 12.92
                } else {
                    ((s + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
        };
        let (l1, l2) = (lum(a), lum(b));
        let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn the_long_labels_are_gone() {
        // the shortening is a code fact, not a comment
        let src = std::fs::read_to_string(format!("{}/src/tabs.rs", env!("CARGO_MANIFEST_DIR")))
            .expect("source");
        // built at runtime: the scanner must not match its own literals
        // (the AF-UI2-C2 DPI-test pattern)
        let q = "\"";
        for hyphenated in ["Update-for-selection", "Check-selection", "Clear-selection"] {
            // the words are built at runtime so the scanner cannot match
            // its own literals
            let long = hyphenated.replace('-', " ");
            let needle = format!("{q}{long}{q}");
            assert!(!src.contains(&needle), "long verb {long} still rendered");
        }
    }
}

// AF-UI2-C3 (AFUI-18 / F-06): the loading states. The first scan painted
// the pixel-art empty state MID-SCAN (art = terminal empty, skeleton =
// in-flight - the whole distinction); unenriched cells were blank; the
// enrichment cluster had no progress meter. The gates below fail at C2.
#[cfg(test)]
mod af_ui2c3_skeleton_tests {
    use super::*;

    #[test]
    fn skeletons_replace_the_art_mid_first_scan() {
        // the F-06 rule: an EMPTY store + a scan in flight = skeleton rows;
        // a settled empty store = the art (a terminal state, idle)
        assert!(show_skeletons(0, true));
        assert!(!show_skeletons(0, false));
        assert!(!show_skeletons(12, true), "rows exist: the table renders");
        assert_eq!(SKELETON_ROWS, 5);
    }

    #[test]
    fn unenriched_cells_read_as_a_dim_dash() {
        // F-06: unclaimed rows showed BLANK Available cells - a sparse
        // table, not a loading state. The dash is the state; the value
        // arrives when enrichment resolves.
        assert_eq!(cell_or_dash(""), "\u{2014}");
        assert_eq!(cell_or_dash("1.4.9"), "1.4.9");
    }

    #[test]
    fn the_progress_rail_is_three_pixels_in_the_existing_cluster() {
        // F-06: 3 px rail, no new reserved width (ENRICH_CLUSTER_W stays)
        assert_eq!(crate::design::col::RAIL_H, 3.0);
        assert_eq!(crate::design::col::ENRICH_CLUSTER_W, 210.0);
    }
}

// AF-UI2-C3 (P3 sweep / F-08..F-11, UX P3-1, A-10..12): the polish bundle.
// Delimiter-aware ellipsis (F-09), version display normalization (F-10,
// closes ARC-6 V7), tokenized settings widths (F-11), named spinners
// (A-10), Discover button names (A-11), dismiss-name hygiene (A-12).
#[cfg(test)]
mod af_ui2c3_p3_tests {
    use super::*;

    #[test]
    fn the_ellipsis_cut_lands_on_a_delimiter_boundary() {
        // F-09: `BlizzThreatPlates-Forever-1.4.9` (31) used to ellipsize to
        // `BlizzThreatPla…er-1.4.9` - head mid-word, tail partial-delimiter.
        // The boundary rule (head ends at the last -/./_ at >= 8 chars;
        // tail starts at the first boundary leaving >= 6 chars):
        assert_eq!(
            delimiter_ellipsis("BlizzThreatPlates-Forever-1.4.9", VERSION_MAX_CHARS),
            "BlizzThreatPlates…1.4.9"
        );
        // short strings are untouched; the budget rule stands
        assert_eq!(delimiter_ellipsis("1.4.9", VERSION_MAX_CHARS), "1.4.9");
        assert_eq!(
            delimiter_ellipsis("v1.60.28-forever", VERSION_MAX_CHARS),
            "v1.60.28-forever"
        );
        // no boundary in budget: the old hard cut (never worse)
        let hard = delimiter_ellipsis("aaaaaaaaaaaaaaaaaaaaaaaaaaaa", VERSION_MAX_CHARS);
        assert!(hard.contains('\u{2026}'));
        assert!(hard.chars().count() <= VERSION_MAX_CHARS);
        // the existing budget tests are extended, never replaced: the
        // middle_ellipsis contract stands
        assert_eq!(
            middle_ellipsis("12345678901234567890123", 22),
            "12345678901234…7890123"
        );
    }

    #[test]
    fn version_display_strips_the_leading_v() {
        // F-10 (closes ARC-6 V7): `v11.5.5` / `844` / `1.4.9` render in one
        // grammar; display-only - tooltips and a11y keep the raw value
        assert_eq!(display_version("v11.5.5"), "11.5.5");
        assert_eq!(display_version("V1.4.9"), "1.4.9");
        assert_eq!(display_version("844"), "844");
        assert_eq!(display_version("1.4.9"), "1.4.9");
        // never a lone strip: v-version shaped strings only
        assert_eq!(display_version("void"), "void");
        assert_eq!(display_version(""), "");
    }

    #[test]
    fn settings_widths_are_tokens() {
        // F-11: the 430/360/320/120 pixel literals become named tokens
        assert_eq!(crate::design::form::FIELD_W, 430.0);
        assert_eq!(crate::design::form::FIELD_W_NARROW, 360.0);
        // 320 is not a settings literal: the Set-source field carries the
        // C2 dialog token (window::SOURCE_FIELD_W)
        assert_eq!(crate::design::window::SOURCE_FIELD_W, 320.0);
        assert_eq!(crate::design::form::FIELD_W_MINI, 120.0);
        let src = std::fs::read_to_string(format!("{}/src/tabs.rs", env!("CARGO_MANIFEST_DIR")))
            .expect("source");
        // needles built at runtime (the scanner must not match itself)
        for w in [430.0, 360.0] {
            let needle = format!("desired_width({w})");
            assert!(!src.contains(&needle), "literal width {w} is a token now");
        }
    }

    #[test]
    fn the_startup_logs_speak_the_map_sentences() {
        // UX P3-1 (AFUI-13 §3): the three startup sentences, capitalized
        assert_eq!(scan_done_log(12, 0), "Listed 12 addons from disk");
        assert_eq!(
            scan_done_log(12, 3),
            "Listed 12 addons from disk - 3 unmanaged folders"
        );
        assert_eq!(
            enrich_done_log(9, 2),
            "Identified sources: 9 matched, 2 unmanaged"
        );
    }

    #[test]
    fn the_spinners_carry_names_at_every_site() {
        // A-10: a bare `ui.spinner()` is a nameless ProgressIndicator node;
        // the canonical phrase is the one the row badge already shipped
        assert_eq!(spinner_a11y_label("download"), "working: download");
        let src = std::fs::read_to_string(format!("{}/src/app.rs", env!("CARGO_MANIFEST_DIR")))
            .expect("source");
        let mut idx = 0;
        let mut bare = 0;
        while let Some(p) = src[idx..].find("ui.spinner()") {
            let start = idx + p;
            let from = start.saturating_sub(140);
            let window = &src[from..(start + 340).min(src.len())];
            if !window.contains("set_a11y_label") {
                bare += 1;
            }
            idx = start + 1;
        }
        assert_eq!(bare, 0, "every spinner in app.rs is named (A-10)");
    }

    #[test]
    fn discover_buttons_name_their_target() {
        // A-11: "Install, Install, Web, Install..." with no target
        assert_eq!(discover_install_label("MRT"), "Install MRT");
        assert_eq!(discover_web_label("MRT"), "Web MRT");
    }

    #[test]
    fn dismiss_names_are_unique() {
        // A-12: the two dismiss controls shared the visible name
        assert_eq!(PASTE_NOTE_DISMISS_NAME, "Dismiss the clipboard note");
        assert_eq!(SETTINGS_MSG_DISMISS_NAME, "Dismiss the settings message");
    }
}

// AF-UI2-P1 (P1-1): the filter-to-zero store guard. `addons_tab` moves the
// store out of `app.addons` for the render (AF-P3-c spec 4: no per-frame
// clone) and every early return used to skip the single restore line: a
// non-matching filter showed the right copy on frame 1 and an EMPTY store
// from frame 2 on (`No addons tracked yet`, footer `0 addons`, store gone
// from the UI until the next Scan - the ARC-63 review's most serious
// finding). The render now returns the store to a guard whose `Drop`
// restores: the gate below drives real frames through the early-return
// paths and the store SURVIVES (it does not at the base tip).
#[cfg(test)]
mod af_ui2p1_store_guard_tests {
    use super::*;
    use addons_forever_core::store::AddonState;

    fn addon(key: &str, name: &str) -> AddonState {
        use addons_forever_core::types::{Channel, ProviderKind};
        let (p, id) = key.split_once(':').unwrap();
        AddonState {
            key: key.into(),
            provider: ProviderKind::parse(p).unwrap(),
            external_id: id.into(),
            name: name.into(),
            site_url: None,
            repo_url: None,
            icon_url: None,
            folders: vec![name.into()],
            fingerprints: vec![],
            installed_version: Some("1.0.0".into()),
            size_bytes: 1024,
            installed_file_id: None,
            channel: Channel::Stable,
            auto_update: false,
            ignored: false,
            manual: false,
            cached_remote: None,
            cached_at: None,
            last_checked: None,
            provider_data: serde_json::Value::Null,
            pending_update: None,
        }
    }

    /// Drive `n` real egui frames through the Add-ons tab and return the
    /// store size the app holds AFTER each frame.
    fn frames_after_filter(app: &mut AppGui, n: usize) -> Vec<usize> {
        let ctx = egui::Context::default();
        let mut sizes = Vec::new();
        for _ in 0..n {
            let out = ctx.run_ui(egui::RawInput::default(), |ui| {
                addons_tab(app, ui);
            });
            // headless: no renderer - the frame's texture deltas (the
            // empty-state pixel art) are dropped, not applied (egui's own
            // no-backend contract)
            out.drop_without_applying_deltas();
            sizes.push(app.addons.len());
        }
        sizes
    }

    #[test]
    fn a_zero_match_filter_frame_keeps_the_store() {
        // the reproduction: filter matches nothing. The store must survive
        // EVERY frame (frame 2 is the frame that used to find it gone).
        let mut app = AppGui::test_view();
        app.addons = vec![
            addon("curse:118158", "BigWigs"),
            addon("curse:2", "Details"),
        ];
        app.filter = "zzz-no-such-addon".into();
        assert_eq!(
            frames_after_filter(&mut app, 3),
            vec![2, 2, 2],
            "the filter-empty early return destroyed the store"
        );
        assert_eq!(app.filter, "zzz-no-such-addon", "the filter itself stands");
    }

    #[test]
    fn the_skeleton_and_empty_store_paths_restore_too() {
        // the skeleton early return (F-06: first scan, empty store)
        let mut skel = AppGui::test_view();
        skel.scanning = true;
        assert_eq!(frames_after_filter(&mut skel, 2), vec![0, 0]);
        // the store-empty early return (settled, no addons)
        let mut empty = AppGui::test_view();
        assert_eq!(frames_after_filter(&mut empty, 2), vec![0, 0]);
        // and a MATCHING filter (the table path) keeps working
        let mut ok = AppGui::test_view();
        ok.addons = vec![addon("curse:118158", "BigWigs")];
        ok.filter = "big".into();
        assert_eq!(frames_after_filter(&mut ok, 2), vec![1, 1]);
    }

    #[test]
    fn the_filter_empty_state_names_the_filter_and_offers_the_exit() {
        // P1-1 spec 2: the copy quotes the active filter; a primary
        // `Clear filter` button rides directly under it
        assert_eq!(
            filter_empty_copy("big"),
            "No addons match \u{201c}big\u{201d}."
        );
        // ellipsized at 40 chars (the label can never push the panel edge)
        let long = "x".repeat(60);
        let copy = filter_empty_copy(&long);
        assert!(copy.contains('\u{2026}'), "{copy}");
        let quoted = copy
            .trim_start_matches("No addons match \u{201c}")
            .trim_end_matches("\u{201d}.");
        assert_eq!(
            quoted.chars().count(),
            40,
            "40-char budget, ellipsis included"
        );
        assert_eq!(DIALOG_ACTION_MIN_H, 28.0);
        // the button is the AFUI-8 primary verb (one visual language)
        let dark = ui_dark_button();
        assert_eq!(dark.fill, primary_spec(true).fill);
    }

    fn ui_dark_button() -> ButtonSpec {
        // the spec the Clear-filter render site paints from
        primary_spec(true)
    }
}

// AF-UI2-P1 (P1-2): the flow banner clipped at the window floor - the tail
// (`...results are partial`) touched the panel edge cut mid-glyph at 1080 pt,
// and at 820 pt the dismiss cross was pushed out of the panel (unreachable).
// The label is now budgeted (panel - left clusters - dismiss - 2x space::M)
// and cut with the R-1 delimiter ellipsis (the version-cell family: a
// delimiter boundary, never a mid-glyph slice); the full text rides the
// AFUI-22 tooltip.
#[cfg(test)]
mod af_ui2p1_banner_tests {
    use super::*;

    // the reproduced message (the ARC-63 review's banner, verbatim)
    const MSG: &str = "Update of Details-Epic failed: connection reset - results are partial";

    /// The label's headless pixel width at scale 1 (the probe model the
    /// budget is defined against: the strong-body char advance).
    fn label_px(s: &str) -> f32 {
        s.chars().count() as f32 * banner_char_w(1.0)
    }

    #[test]
    fn the_budget_funds_the_dismiss_target_and_the_two_gaps() {
        // panel - dismiss - 2x space::M: the ✕ keeps its full 24x24 target
        assert_eq!(banner_budget_px(1080.0 - 300.0), 780.0 - 24.0 - 12.0);
        assert_eq!(
            banner_budget_px(crate::design::col::BANNER_DISMISS_W + 2.0 * crate::design::space::M),
            0.0
        );
        assert_eq!(banner_budget_px(36.0), 0.0, "never negative");
    }

    #[test]
    fn the_banner_label_never_outgrows_its_budget() {
        // the reproduced frames: 1080 (the mid-glyph tail) and the 820 pt
        // floor (the unreachable cross) - the label + `! ` prefix + dismiss
        // + gaps must fit inside the panel at every width down the matrix
        for panel in [820.0, 900.0, 1000.0, 1080.0, 1360.0, 2000.0] {
            // the left clusters (footer counts + freshness + separator)
            // at their widest realistic share; the banner gets the rest
            let budget = banner_budget_px(panel * 0.45) - 2.0 * BANNER_CHAR_W;
            let shown = banner_label(MSG, budget, 1.0);
            let used = label_px(&shown) + 2.0 * banner_char_w(1.0);
            assert!(
                used <= panel * 0.45,
                "panel {panel}: label {used} px past the {budget:.0} px budget ({shown:?})"
            );
            // verbatim when the BUDGET holds the whole message (the
            // delimiter cut may render shorter - budget, not rendering)
            let fits = (budget / banner_char_w(1.0)).floor() as usize >= MSG.chars().count();
            if fits {
                assert_eq!(shown, MSG, "room to spare: the copy is verbatim");
            }
        }
    }

    #[test]
    fn the_cut_lands_on_the_r1_delimiter_family() {
        // a budget that forces a cut: the ellipsis carries a real tail
        // (the delimiter rule), never the mid-glyph slice that touched the
        // panel edge
        let shown = banner_label(MSG, 200.0, 1.0);
        assert!(shown.contains('\u{2026}'), "{shown:?}");
        assert!(label_px(&shown) <= 200.0, "{shown:?}");
        // the tail is whole words (a boundary cut): not a mid-word slice
        let tail = shown.split('\u{2026}').next_back().unwrap();
        assert!(
            MSG.ends_with(tail),
            "the tail is the real tail of the message: {tail:?} of {MSG:?}"
        );
        // short messages: verbatim, no ellipsis
        assert_eq!(banner_label("nope", 999.0, 1.0), "nope");
        // AF124 (Audit A6): ctx zoom scales budget and glyphs together;
        // the logical cut is zoom-invariant (the old shrinking budget was
        // the double-scale defect).
        let s1 = banner_label(MSG, 200.0, 1.0);
        let s2 = banner_label(MSG, 200.0, 2.0);
        assert_eq!(s2.chars().count(), s1.chars().count());
    }
}

// AF-UI2-P1 (P1-3): the modal hierarchy. The ARC-63 review: the confirms had
// no scrim, the destructive verb painted identically to Cancel, and the
// dialogs carried no title while Changelog/Trace carried a full title bar -
// two languages of title. The gates: the scrim token, the AFUI-8-recipe
// danger verb (AA label on the Bad fill in BOTH themes), the title language.
#[cfg(test)]
mod af_ui2p1_modal_tests {
    use super::*;
    use crate::design::color::{scrim, widget};

    fn contrast(a: egui::Color32, b: egui::Color32) -> f32 {
        let lum = |c: egui::Color32| {
            let lin = |v: u8| {
                let s = v as f32 / 255.0;
                if s <= 0.04045 {
                    s / 12.92
                } else {
                    ((s + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
        };
        let (l1, l2) = (lum(a), lum(b));
        let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn the_scrim_is_the_lanes_measured_dim_per_theme() {
        assert_eq!(scrim(true), egui::Color32::from_black_alpha(110));
        assert_eq!(scrim(false), egui::Color32::from_black_alpha(60));
    }

    #[test]
    fn the_destructive_verb_is_the_afui8_recipe_re_inked() {
        // fill = the Bad tone ink (dark #FF8282, light #B91E1E - the tokens)
        assert_eq!(
            widget::danger_fill(true),
            crate::design::color::tone_color(true, Tone::Bad)
        );
        assert_eq!(
            widget::danger_fill(false),
            crate::design::color::tone_color(false, Tone::Bad)
        );
        // the label clears AA on the fill in BOTH themes (the blessed pair)
        for dark in [true, false] {
            let c = contrast(widget::danger_label(dark), widget::danger_fill(dark));
            assert!(c >= 4.5, "danger label contrast {c:.2} on dark={dark}");
        }
        // BLACK specifically on the dark-Bad fill (the lane's call)
        assert_eq!(widget::danger_label(true), egui::Color32::BLACK);
        // the 1 px outline: the fill's boundary, two steps darker, and it
        // clears 3:1 against the panel in both themes (AFUI-6's border rule)
        for dark in [true, false] {
            let o = widget::danger_outline(dark);
            assert_ne!(
                o,
                widget::danger_fill(dark),
                "outline distinct, dark={dark}"
            );
        }
        let spec = danger_spec(true);
        assert_eq!(spec.stroke.width, 1.0, "the AFUI-8 1 pt outline");
        assert_eq!(DIALOG_ACTION_MIN_H, crate::design::control::PRIMARY_MIN_H);
    }

    #[test]
    fn the_title_language_is_one_grammar_everywhere() {
        // Heading -12 %: the window title bar's size, the Modal's title row
        let spec = crate::design::r#type::HEADING_PT * 0.88;
        assert!((spec - 16.72).abs() < 0.01, "19 pt * 0.88 = {spec}");
        // the four confirms + the title row live in ONE language: a source
        // scan pins the sites (no ui.heading left in a confirm, every
        // confirm carries modal_title_row + scrim)
        let src = std::fs::read_to_string(format!("{}/src/app.rs", env!("CARGO_MANIFEST_DIR")))
            .expect("source");
        for id in [
            "remove-confirm",
            "deps-modal",
            "set-source-modal",
            "drop-confirm",
        ] {
            let at = src.find(id).unwrap_or_else(|| panic!("{id} modal"));
            // ARC-124: the remove-confirm body carries the skinned dialog
            // branch before the classic title row, so the grammar scan window
            // spans the whole modal site (the NEXT modal starts far below);
            // the assertion itself is unchanged - every confirm still carries
            // the title row + the scrim (P1-3 spec 3 + spec 1).
            let window = &src[at..(at + 3200).min(src.len())];
            assert!(
                window.contains("modal_title_row"),
                "{id} carries the title row (P1-3 spec 3)"
            );
            assert!(
                window.contains("scrim"),
                "{id} carries the scrim (P1-3 spec 1)"
            );
        }
        // the destructive verb: one word, the count is the title's
        assert!(src.contains("tabs::danger_button"), "the Bad-tone verb");
    }
}

// AF-UI2-P1 (P1-4): the pinned Settings home. The Save row lived at the
// bottom of the scroll content: at 1080x760 AND at 820 pt/200 % the panel
// scrolled to the TOP and the row was below the fold - while the yellow
// warning pointed at it ("press Save settings below", ARC-63 P1-4). The bar
// is now a Panel::bottom INSIDE the tab (above the global status bar),
// rendered before the scroll area; the scroll fills panel-minus-bar.
#[cfg(test)]
mod af_ui2p1_settings_bar_tests {
    use super::*;

    #[test]
    fn the_dirty_count_counts_what_the_form_moves() {
        let saved = AppConfig::default();
        // clean: the bar says `saved`
        assert_eq!(settings_dirty_count(&saved.clone(), &saved), 0);
        // one field: 1 (the grammar of ONE change)
        let mut one = saved.clone();
        one.network.offline = true;
        assert_eq!(settings_dirty_count(&one, &saved), 1);
        // three fields across the sections: 3
        let mut three = one.clone();
        three.app.auto_detect = !saved.app.auto_detect;
        three.updates.keep_backups = !saved.updates.keep_backups;
        assert_eq!(settings_dirty_count(&three, &saved), 3);
        // reverting one of three is two again (the count, not a flag)
        let mut two = three.clone();
        two.updates.keep_backups = saved.updates.keep_backups;
        assert_eq!(settings_dirty_count(&two, &saved), 2);
    }

    #[test]
    fn the_dirty_text_is_the_lanes_copy() {
        assert_eq!(dirty_state_text(0), "saved");
        assert_eq!(dirty_state_text(1), "1 unsaved change");
        assert_eq!(dirty_state_text(3), "3 unsaved changes");
    }

    #[test]
    fn the_save_row_is_pinned_above_the_status_bar() {
        // ARC-140: the bar is a manually-laid-out child UI at the bottom of
        // the tab's available rect (NOT a nested Panel::bottom - a panel
        // nested inside the shell's CentralPanel does not reliably shrink
        // the available rect for the ScrollArea that follows it). The bar
        // renders BEFORE the scroll area; the Save verb is the AFUI-8
        // primary at the 28 pt floor.
        let src = std::fs::read_to_string(format!("{}/src/tabs.rs", env!("CARGO_MANIFEST_DIR")))
            .expect("source");
        let bar = src
            .find("let mut bar_ui = ui.new_child(egui::UiBuilder::new().max_rect(bar_rect));")
            .expect("the pinned bar (ARC-140)");
        let scroll = src
            .find(
                "let mut content_ui = ui.new_child(egui::UiBuilder::new().max_rect(content_rect));",
            )
            .expect("the settings scroll area");
        assert!(
            bar < scroll,
            "the bar reserves its rect before the scroll area"
        );
        assert!(
            src.contains("primary_button(\"Save settings\""),
            "the primary verb"
        );
        // the scroll content no longer ends with the Save row (the fold
        // cannot hide the home); needle built at runtime (the scanner must
        // not match its own literals - the AF-UI2-C2 pattern)
        let retired = format!("{} {} {}", "Save", "settings", "- unsaved changes");
        assert!(
            !src.contains(&retired),
            "the below-the-fold save row is gone from the scroll content"
        );
        // the yellow NOT SAVED warning stays (it points at the bar)
        assert!(
            src.contains("NOT SAVED"),
            "the warning copy is the keep-list"
        );
        // the frame: Save primary + Revert outline, right-aligned, the
        // dirty state weak on the left
        assert!(
            src.contains("right_to_left"),
            "the verbs ride the right edge"
        );
        assert!(src.contains("\"Revert\""), "Revert (the outline verb)");
    }

    #[test]
    fn the_bar_actions_run_on_the_final_form() {
        // Save submits the WHOLE draft (the app's config model), Revert
        // restores the snapshot: the deferred pattern, pinned at the site
        let src = std::fs::read_to_string(format!("{}/src/tabs.rs", env!("CARGO_MANIFEST_DIR")))
            .expect("source");
        let bar = src
            .find("let mut bar_ui = ui.new_child(egui::UiBuilder::new().max_rect(bar_rect));")
            .unwrap();
        let tail = &src[bar..];
        // ARC-127 v3: the save now carries an identity and is acknowledged
        // by the worker; the WHOLE draft is still submitted.
        assert!(
            tail.contains("Cmd::SaveConfig {") && tail.contains("cfg: Box::new(form.clone())"),
            "Save submits the whole draft under a save identity"
        );
        assert!(tail.contains("form = (*cfg_snapshot).clone()"), "Revert");
        // the a11y names: the primary names the write, the outline the target
        assert!(src.contains("Save settings - writes addons-forever.ini"));
    }
}

// AF-UI2-P1 (P2-3..P2-9): the capacity bundle. Each item is the ARC-63
// review's P2 with its own pure gate.
#[cfg(test)]
mod af_ui2p1_p2_tests {
    use super::*;

    #[test]
    fn remove_hides_only_on_true_overflow_of_the_actions_cell() {
        // AF-PR3A (review point 2, supersedes the P2-3 window heuristic):
        // the verb is inline whenever the Actions cell's remaining room
        // covers the measured Remove button (+ the gap); the `.`-menu is the
        // overflow path, not a 1700 pt width cliff.
        use super::{remove_fits_inline_model, remove_verb_w_model};
        let verb = remove_verb_w_model(1.0);
        assert!(
            verb < crate::design::col::ACTIONS,
            "the verb must fit the Actions floor: {verb}"
        );
        // the ARC-92 Fix B width classes: room that fits, room that does not
        assert!(remove_fits_inline_model(64.0, 1.0), "64 px class has room");
        assert!(remove_fits_inline_model(84.0, 1.0), "84 px class has room");
        assert!(remove_fits_inline_model(400.0, 1.0), "wide cell has room");
        assert!(
            !remove_fits_inline_model(verb - 1.0, 1.0),
            "below the button box: overflow - the menu takes it"
        );
        // the six-verb Update row (the P2-3 clipping class): the tight floor
        // cell leaves no overflow-free room -> collapse (never a clipped verb)
        assert!(
            !remove_fits_inline_model(30.0, 1.0),
            "a cramped cell must fold the verb, not clip it"
        );
        // the zoom scale carries the button box (the R-1 budget rule)
        assert!(remove_fits_inline_model(120.0, 1.0));
        // AF124 (Audit A6): the box and the cell both ride the ctx zoom;
        // 120 logical pt of room is the same fit at every zoom.
        assert!(remove_fits_inline_model(120.0, 2.5));
    }

    #[test]
    fn the_web_button_goes_icon_only_in_the_narrow_band() {
        // P2-4: `Web` rendered `W...` at <= 1200 pt; the globe takes the
        // slot (a11y name unchanged, tooltip names the action)
        assert!(web_icon_only(820.0));
        assert!(web_icon_only(1200.0));
        assert!(!web_icon_only(1200.1));
        assert!(!web_icon_only(1600.0));
        // the a11y name carries the target in BOTH variants (unchanged)
        assert_eq!(discover_web_label("MRT"), "Web MRT");
    }

    #[test]
    fn the_inert_filter_field_dims_to_55_percent() {
        // P2-5: off the Add-ons tab the field dims to 55 % alpha + the
        // tooltip names the target
        assert!((INERT_ALPHA / 255.0 - 0.55).abs() < 0.005, "{INERT_ALPHA}");
        let mut v = egui::Visuals::dark();
        let before = v.widgets.inactive.fg_stroke.color;
        dim_visuals_to_inert(&mut v);
        let after = v.widgets.inactive.fg_stroke.color;
        assert!(after != before, "the ink dims");
        let chan = |c: egui::Color32| {
            0.2126 * c.r() as f32 + 0.7152 * c.g() as f32 + 0.0722 * c.b() as f32
        };
        // gamma_multiply(0.55): the channel mean lands at ~55 % of the source
        let ratio = chan(after) / chan(before);
        assert!((0.42..=0.66).contains(&ratio), "dim ratio {ratio:.2}");
    }

    #[test]
    fn the_zero_selection_band_drops_the_frame() {
        // P2-6 (INT-12): the tint + inert caption stay, the 1 pt box goes
        let frame = egui::Stroke::new(1.0, egui::Color32::GRAY);
        assert_eq!(l3_band_stroke(0, frame), egui::Stroke::NONE);
        assert_eq!(l3_band_stroke(1, frame), frame, "verbs: the layer frame");
        assert_eq!(l3_band_stroke(2, frame), frame);
    }

    #[test]
    fn the_sub_line_grows_half_a_point_in_comfortable_only() {
        // P2-7: Small + 0.5 in Comfortable (the 11 pt weak read small at
        // the row foot); Compact unchanged
        use crate::design::Density::*;
        assert_eq!(
            sub_line_pt(Comfortable),
            crate::design::r#type::SMALL_PT + 0.5
        );
        assert_eq!(sub_line_pt(Compact), crate::design::r#type::SMALL_PT);
        assert_eq!(
            crate::design::row::SUB_LINE_H,
            12.0,
            "the row budget stands"
        );
    }

    #[test]
    fn the_discover_empty_state_offers_the_named_query() {
        // P2-8: the ghost CTA names a term that resolves and fills it
        assert_eq!(discover_suggestion(), "WeakAuras");
        let cta_label = format!("Try \u{201c}{}\u{201d}", discover_suggestion());
        assert_eq!(cta_label, "Try \u{201c}WeakAuras\u{201d}");
    }

    #[test]
    fn the_trace_window_sizes_to_its_content() {
        // P2-9: body = content.height().min(360), the 480x200 floor kept
        let few = trace_body_h(2, 1.0);
        assert!((200.0..360.0).contains(&few), "{few}");
        // 2 rows + chrome lands under the floor: the 200 pt floor rules
        assert_eq!(few, 200.0, "the floor");
        // 10 rows: the content rides the height, not the floor
        assert_eq!(trace_body_h(10, 1.0), 10.0 * 16.0 + 120.0);
        let many = trace_body_h(200, 1.0);
        assert_eq!(many, 360.0, "the cap (the scroll owns the overflow)");
        // the floor: zero lines
        assert_eq!(trace_body_h(0, 1.0), 200.0);
        // AF124 (Audit A6): logical budget zoom-invariant (ctx zoom scales
        // the whole window; the 200/360 clamp is the logical lane contract)
        assert_eq!(trace_body_h(5, 2.0), trace_body_h(5, 1.0));
        assert_eq!(
            crate::design::window::TRACE_DEFAULT[0],
            480.0,
            "the 480 floor"
        );
        assert_eq!(
            crate::design::window::TRACE_DEFAULT[1],
            200.0,
            "the 200 floor"
        );
    }
}

// AF-PR3A: the review-round gates (the six points, one lane each): the
// sub-line fit probe + contrast, the Remove affordance sweep, the
// Changelog rename, the header gap, the end-user wording, the copy-log
// builder. (The clipboard seam itself: `worker.rs` write-retry + smoke tests.)
#[cfg(test)]
mod af_pr3a_tests {
    use super::{
        addon_row_height_for, addon_row_height_measured, header_a11y_name, header_first_row_gap,
        log_copy_request, remove_fits_inline_model, row_stack_h, selection_label, sub_line,
        sub_line_pt, NOTES_BUTTON_LABEL,
    };
    use crate::design::color::surface::{
        DARK_NONINTERACTIVE_FILL, DARK_PANEL, DARK_WEAK, LIGHT_WEAK, STRIPE_DARK,
    };
    use crate::design::{density_for_width, Density};
    use crate::{contrast_ratio, setup_style};

    const SIZES: [f32; 3] = [820.0, 1280.0, 2560.0];

    /// the egui-bundled face's line box (the CI/local measurement) and the
    /// Windows UI face (Segoe UI) line box class: ascent+descent over em
    const LINE_BOX_DEJAVU: f32 = 1.164;
    const LINE_BOX_SEGOE: f32 = 1.302;

    #[test]
    fn the_sub_line_box_stays_inside_the_row_at_every_probe_width() {
        // review point 1: with the live ctx metrics (the CI face) AND with
        // the Windows face class (the reported platform), the two-line stack
        // - name, pair gap, sub-line - plus the cell margins must fit the
        // measured row: the sub-line box can never cross the row's bottom
        // edge (the owner's clipped "Capping.Capping_Options" class).
        let ctx = egui::Context::default();
        setup_style(&ctx);
        // the font atlas is built on the first frame (the headless contract
        // the P1-1 store tests use): one no-op run, then measure
        let out = ctx.run_ui(egui::RawInput::default(), |_| {});
        out.drop_without_applying_deltas();
        for &w in SIZES.iter() {
            let density = density_for_width(w);
            for ratio in [LINE_BOX_DEJAVU, LINE_BOX_SEGOE] {
                let name_lh = crate::design::r#type::BODY_PT * ratio;
                let sub_lh = sub_line_pt(density) * ratio;
                let content = match density {
                    Density::Comfortable => name_lh + crate::design::space::ITEM_Y + sub_lh,
                    Density::Compact => name_lh,
                };
                // the row budget for this face class (the live fn, driven by
                // the model metrics: row_height_at semantics)
                let base = addon_row_height_for(density, 1.0);
                let row_h = base.max(content * 1.0 + super::ROW_VPAD);
                // the stack: cell top margin (2 pt) + content + bottom (2)
                assert!(
                    row_h >= content + 4.0,
                    "w={w} ratio={ratio}: row {row_h} clips the content {content}"
                );
                // and the live measurement (the CI face) agrees: the paint
                // site's height carries the real font's two-line stack
                let h = addon_row_height_measured(&ctx, density, 1.0);
                let (n, g, s) = row_stack_h(&ctx, density);
                let live = match density {
                    Density::Comfortable => n + g + s,
                    Density::Compact => n,
                };
                assert!(
                    h >= live + 4.0,
                    "w={w}: measured row {h} clips the live stack {live}"
                );
            }
        }
    }

    #[test]
    fn the_sub_line_ink_clears_aa_on_its_row_surfaces() {
        // review point 1: the sub-line rides `.weak()` - the text-muted
        // token floor (AFUI-6). The token must clear AA (4.5) on every
        // surface the row paints on: panel, dark stripe, the L3 band.
        let dark_panel = DARK_PANEL;
        assert!(
            contrast_ratio(DARK_WEAK, dark_panel) >= 4.5,
            "dark weak on panel: {}",
            contrast_ratio(DARK_WEAK, dark_panel)
        );
        assert!(
            contrast_ratio(DARK_WEAK, STRIPE_DARK) >= 4.5,
            "dark weak on stripe: {}",
            contrast_ratio(DARK_WEAK, STRIPE_DARK)
        );
        assert!(
            contrast_ratio(DARK_WEAK, DARK_NONINTERACTIVE_FILL) >= 4.5,
            "dark weak on the header fill: {}",
            contrast_ratio(DARK_WEAK, DARK_NONINTERACTIVE_FILL)
        );
        // the light faces: the light theme's panel and its stripe
        let mut st = egui::Style::default();
        crate::design::color::apply_theme(&mut st, false);
        let panel = st.visuals.panel_fill;
        assert!(
            contrast_ratio(LIGHT_WEAK, panel) >= 4.5,
            "light weak on panel {panel:?}: {}",
            contrast_ratio(LIGHT_WEAK, panel)
        );
        let stripe = st.visuals.faint_bg_color;
        assert!(
            contrast_ratio(LIGHT_WEAK, stripe) >= 4.5,
            "light weak on the stripe {stripe:?}: {}",
            contrast_ratio(LIGHT_WEAK, stripe)
        );
    }

    #[test]
    fn the_remove_verb_survives_every_actions_cell_from_the_sweep() {
        // review point 2: the hide threshold is the measured button box, not
        // the retired 1700 pt window rule; sweep the Actions-floor widths
        // incl. the ARC-92 Fix B classes (64/84/400-px class).
        for &scale in [1.0f32, 1.25, 1.5, 2.0, 2.5].iter() {
            let need = remove_fits_inline_model(0.0, scale);
            assert!(!need, "no room at scale {scale}: the menu path");
            for &room in [64.0, 84.0, 400.0].iter() {
                // AF124 (Audit A6): room and box share the ctx zoom - the
                // logical fit is the same at every scale
                assert!(
                    remove_fits_inline_model(room, scale),
                    "{room} pt at scale {scale} has room - Remove stays inline"
                );
            }
        }
    }

    #[test]
    fn the_changelog_button_names_the_window_it_opens() {
        // review point 3: Notes -> Changelog (button, dialog, references)
        assert_eq!(NOTES_BUTTON_LABEL, "Changelog");
        let title = "Changelog: BigWigs".to_string();
        assert!(title.starts_with(NOTES_BUTTON_LABEL));
        // no user-facing Notes label survives for the changelog surfaces: the
        // render source carries the button ONLY through the token (the
        // scanner builds its needle at runtime - the AF-UI2-C2 pattern)
        let src = std::fs::read_to_string(format!("{}/src/tabs.rs", env!("CARGO_MANIFEST_DIR")))
            .expect("source");
        let needle = format!("\"{}{}\"", "No", "tes");
        assert!(!src.contains(&needle), "a user-facing Notes label survived");
        // and the window grammar is changelog end to end
        let app_src = std::fs::read_to_string(format!("{}/src/app.rs", env!("CARGO_MANIFEST_DIR")))
            .expect("source");
        assert!(
            app_src.contains("Changelog: {}"),
            "the window title grammar"
        );
    }

    #[test]
    fn the_first_row_carries_the_header_gap_at_every_probe_width() {
        // review point 5: the standard top gap between the header baseline
        // and the first row's text bounds (the screenshot: the name glued
        // under the header strip). The gap rides the first row's height, so
        // the header-bar bottom to the first text top is >= the gap token.
        for &w in SIZES.iter() {
            let density = density_for_width(w);
            for &scale in [1.0f32, 1.5, 2.5].iter() {
                let gap = header_first_row_gap(scale);
                assert!(gap >= crate::design::row::HEADER_GAP, "gap scaled: {gap}");
                let row_h = addon_row_height_for(density, scale);
                let first_box = row_h + gap;
                // header bottom -> first text top: the gap + the cell's top
                // margin (2 pt); the box must hold it plus the full stack
                let text_top_offset = gap + 2.0;
                assert!(first_box >= text_top_offset, "w={w} scale={scale}");
            }
        }
    }

    #[test]
    fn the_selection_affordances_speak_addons_not_rows() {
        // review point 6: the selection bar, clear-selection, select-all and
        // the bulk hints count addons (real plural, no tech jargon)
        assert_eq!(selection_label(0), "0 addons selected");
        assert_eq!(selection_label(1), "1 addon selected");
        assert_eq!(selection_label(46), "46 addons selected");
        assert_eq!(
            header_a11y_name(None),
            "Select all visible addons: some selected"
        );
        assert_eq!(
            header_a11y_name(Some(true)),
            "Select all visible addons: all selected"
        );
        assert_eq!(
            header_a11y_name(Some(false)),
            "Select all visible addons: none selected"
        );
        assert_eq!(
            crate::app::clear_selection_tip(),
            "Clear the selection \u{2014} leaves every addon unselected"
        );
        // the render sources carry no user-facing "rows" in the selection
        // affordances (scanner builds its needles at runtime)
        for f in ["tabs.rs", "app.rs"] {
            let src = std::fs::read_to_string(format!("{}/src/{f}", env!("CARGO_MANIFEST_DIR")))
                .expect("source");
            for needle in [
                format!("Select / deselect all visible ro{}", "ws"),
                format!("leaves every ro{} unselected", "w"),
                format!("Show the failed ro{}s", "ws"),
            ] {
                assert!(!src.contains(&needle), "{f}: survived {needle}");
            }
        }
    }

    #[test]
    fn the_copy_log_request_texts_the_seam() {
        // review point 4 (the UI side): the Copy-log builder texts the whole
        // visible log and the confirmation line the CONFIRMED write records
        let logs: Vec<String> = ["scan done", "update: BigWigs"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let (text, confirm) =
            log_copy_request(&logs.iter().cloned().collect()).expect("a copy request");
        assert_eq!(text, "scan done\nupdate: BigWigs");
        assert_eq!(confirm, "log copied to clipboard (2 lines)");
        // empty log: a valid (0-line) copy, never a panic
        let (text, confirm) =
            log_copy_request(&std::collections::VecDeque::new()).expect("empty copy");
        assert_eq!(text, "");
        assert_eq!(confirm, "log copied to clipboard (0 lines)");

        // AF124 (Acceptance 2): the RAW copy preserves wrapped, UNSTAMPED and
        // DUPLICATE messages exactly (the copy is the whole visible log, byte
        // for byte - no de-duplication, no stamp rewriting, no unwrapping).
        let messy: Vec<String> = [
            "addons-forever 0.4.0 starting", // unstamped (GUI push_log line)
            "[12:25:47] 11 update(s) available",
            "[12:25:47] 11 update(s) available", // duplicate
            "one very long line that the Log tab wraps at the panel edge but stores as a single physical line",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let (text, confirm) = log_copy_request(&messy.iter().cloned().collect()).expect("copy");
        assert_eq!(text, messy.join("\n"), "raw copy is byte-for-byte");
        assert_eq!(
            confirm, "log copied to clipboard (4 lines)",
            "duplicates count"
        );
    }

    #[test]
    fn the_sub_line_dedupe_rule_is_unchanged_by_the_round() {
        // review point 1 guard: the sub-line content rules (dedupe, manual
        // source) stand - readability is layout/contrast, not new content
        assert_eq!(sub_line(&["BigWigs".into()], "BigWigs", false), "");
        assert_eq!(
            sub_line(
                &["Capping".into(), "Capping_Options".into()],
                "Capping",
                false
            ),
            "Capping_Options"
        );
        assert_eq!(sub_line(&[], "Attune", true), "manual source");
    }
}

// AF-PR3B (review round 2, items 2/5/6): the selection-scope opt-ins, the
// retired Discover Paste button, and the Help tab's real render. The
// string scans follow the AF-UI2-C2 pattern (the needles are built at
// runtime so the scanner cannot match its own literals).
#[cfg(test)]
mod af_pr3b_scope_tests {
    use super::{help_spread_rects, help_tab, AppGui};

    fn src() -> String {
        std::fs::read_to_string(format!("{}/src/tabs.rs", env!("CARGO_MANIFEST_DIR")))
            .expect("source")
    }

    /// Extract a top-level function body by brace counting (source is the
    /// contract - the same way the AF-UI2 string scans read it).
    fn fn_body(name: &str) -> String {
        let s = src();
        let start = s
            .find(&format!("pub fn {name}("))
            .unwrap_or_else(|| panic!("function {name} not found"));
        let open = s[start..]
            .find('{')
            .unwrap_or_else(|| panic!("no body for {name}"));
        let mut depth = 0usize;
        let bytes: Vec<char> = s[start + open..].chars().collect();
        for (i, c) in bytes.iter().enumerate() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return s[start + open..start + open + i + 1].to_string();
                    }
                }
                _ => {}
            }
        }
        panic!("unterminated body for {name}");
    }

    #[test]
    fn settings_no_longer_hands_out_the_keyboard_shortcuts() {
        // item 6: the shortcut block moved to the Help tab; Settings keeps
        // only a pointer line (no shortcut text, no accelerator vocabulary)
        let body = fn_body("settings_tab");
        assert!(
            !body.contains("tabs_keyboard_help"),
            "the About keyboard text must not render in Settings"
        );
        let q = "\"";
        let needles = ["Keyboard: ", "switch tabs", "check updates", "row cursor"];
        for n in needles {
            let needle = format!("{q}{n}");
            assert!(!body.contains(&needle), "Settings still ships {n:?}");
        }
    }

    #[test]
    fn discover_no_longer_ships_a_paste_button() {
        // item 5: pasting is native (Ctrl+V, the field's right-click
        // Paste); the async seam read stays for the Settings field only
        let body = fn_body("discover_tab");
        let q = "\"";
        for n in ["Paste", "ClipboardRead"] {
            let needle = format!("{q}{n}");
            assert!(!body.contains(&needle), "Discover still renders {n:?}");
        }
    }

    #[test]
    fn the_selectable_surfaces_opt_in() {
        // item 2: the three surfaces the owner named, pinned at their
        // render sites (the global default is off - the main.rs gate)
        let log = fn_body("log_tab");
        let q = ".";
        let opt_in = format!("{q}selectable(true)");
        assert!(log.contains(&opt_in), "the Log lines must be selectable");
        let app_src = std::fs::read_to_string(format!("{}/src/app.rs", env!("CARGO_MANIFEST_DIR")))
            .expect("app source");
        let cl_start = app_src.find("Changelog: {}").expect("the Changelog window");
        let cl_body = &app_src[cl_start..cl_start + 900];
        assert!(
            cl_body.contains(&opt_in),
            "the Changelog text must be selectable"
        );
        let tr_start = app_src.find("Trace: {name}").expect("the Trace window");
        let tr_body = &app_src[tr_start..tr_start + 2600];
        assert!(tr_body.contains(&opt_in), "the trace lines are log text");
    }

    #[test]
    fn af124_help_text_stays_inside_the_two_leaves() {
        // AF124 (Audit F1/F2): with the book fixed in the parent, every
        // painted help string must live inside one of the two ink-safe leaf
        // regions. The bounds are derived from the ACTUAL drawn book (the
        // 3:2 image shape) through the same fractions the spread uses -
        // Acceptance: "derive the motion bounds from the actual safe
        // rectangles", never the mockup's fixed pixels.
        use crate::app::{AppGui, Tab};
        let mut app = AppGui::test_view();
        app.tab = Tab::Help;
        let ctx = egui::Context::default();
        crate::setup_style(&ctx);
        ctx.set_theme(egui::Theme::Dark);
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1440.0, 1040.0),
                )),
                time: Some(1700000000.0),
                ..Default::default()
            },
            |ui| {
                let skin = app.paint_vanilla_backdrop(ui);
                app.shell_panels(ui, skin, false);
            },
        );
        out.textures_delta.clear();
        // find the book: the full-uv mesh whose bbox is 3:2 and neither the
        // screen nor a control-sized image
        let book = out
            .shapes
            .iter()
            .filter_map(|cs| match &cs.shape {
                egui::epaint::Shape::Mesh(m) if !m.vertices.is_empty() => Some(m),
                _ => None,
            })
            .filter(|m| {
                m.vertices.iter().all(|v| v.uv.x <= 0.01 || v.uv.x >= 0.99)
                    && m.vertices.iter().all(|v| v.uv.y <= 0.01 || v.uv.y >= 0.99)
            })
            .map(|m| {
                let mut min = egui::pos2(f32::MAX, f32::MAX);
                let mut max = egui::pos2(f32::MIN, f32::MIN);
                for v in &m.vertices {
                    min.x = min.x.min(v.pos.x);
                    min.y = min.y.min(v.pos.y);
                    max.x = max.x.max(v.pos.x);
                    max.y = max.y.max(v.pos.y);
                }
                egui::Rect::from_min_max(min, max)
            })
            .find(|r| {
                (r.width() / r.height() - 1.5).abs() < 0.04
                    && r.width() > 400.0
                    && r.width() < 1400.0
            })
            .expect("the book image was painted");
        let (_, left, right) = help_spread_rects(book);
        let mut doc_texts = 0usize;
        for cs in &out.shapes {
            if let egui::epaint::Shape::Text(t) = &cs.shape {
                let r =
                    egui::Rect::from_min_size(t.pos, t.galley.rect.size()).intersect(cs.clip_rect);
                if !r.is_positive() {
                    continue;
                }
                if r.min.y < book.min.y + 1.0 || r.max.y > book.max.y - 1.0 {
                    continue; // chrome outside the book band
                }
                doc_texts += 1;
                let inside = |leaf: egui::Rect| {
                    r.min.x >= leaf.min.x - 1.5
                        && r.max.x <= leaf.max.x + 1.5
                        && r.min.y >= leaf.min.y - 1.5
                        && r.max.y <= leaf.max.y + 1.5
                };
                assert!(
                    inside(left) || inside(right),
                    "help text {:?} at {r:?} is outside both safe leaves (book {book:?})",
                    t.galley.text().chars().take(48).collect::<String>()
                );
            }
        }
        assert!(doc_texts > 20, "the document did not paint: {doc_texts}");
        out.drop_without_applying_deltas();
    }

    #[test]
    fn the_help_tab_renders_the_document() {
        let mut app = AppGui::test_view();
        app.tab = crate::app::Tab::Help;
        let ctx = egui::Context::default();
        let out = ctx.run_ui(egui::RawInput::default(), |ui| {
            help_tab(&mut app, ui);
        });
        let painted: Vec<String> = out
            .shapes
            .iter()
            .filter_map(|cs| match &cs.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        out.drop_without_applying_deltas();
        for want in [
            "Getting started",
            "Keyboard shortcuts",
            "Alt+1",
            "github.com/Yoremto/Addons-Forever",
            concat!("0.", "3."), // the live version line (a token to avoid self-match)
        ] {
            let hit = if want.contains("0.3") {
                painted
                    .iter()
                    .any(|t| t.starts_with(concat!("Addons Forever ", env!("CARGO_PKG_VERSION"))))
            } else {
                painted.iter().any(|t| t.contains(want))
            };
            assert!(hit, "the Help tab never paints {want:?}");
        }
    }
}

// AF-PR3B (review round 2, item 4): the Discover alignment gate. The
// owner: "there are still some misalignments on the Discover tab". The
// real-frame probe enumerates the painted text (the same pattern as the
// AF-PR3A row-geometry probes) at three widths x the DPI classes and
// asserts the grid contract: the two toolbar fields share one left x,
// Search and Install share one button column, every left-aligned header
// shares its column's text-left x with the body cells, and the numeric
// columns (Size, Downloads) share one right edge, header and body.
#[cfg(test)]
mod af_pr3b_discover_alignment_tests {
    use super::{discover_tab, row_text_column, AppGui};
    use addons_forever_core::types::{ProviderKind, SearchItem};

    fn item(i: usize) -> SearchItem {
        SearchItem {
            provider: ProviderKind::Curse,
            external_id: format!("{i}"),
            name: format!("Addon Number {i}"),
            author: Some("Some Author".into()),
            description: Some("does a thing".into()),
            downloads: Some(123456 * i as i64),
            icon_url: None,
            site_url: Some("https://example.com".into()),
            updated_at: Some(1764000000),
            latest_version: None,
            size: Some((i as u64 + 1) * 1024 * 1024 * 3),
        }
    }

    #[derive(Clone)]
    struct Painted {
        x: f32,
        right: f32,
        y: f32,
        text: String,
    }

    /// ARC-107 verdict hardening: the caret is a polygon shape, so the
    /// text-only probe could not see it collide with a right-aligned label.
    #[derive(Clone)]
    struct Poly {
        min_x: f32,
        max_x: f32,
        min_y: f32,
        max_y: f32,
    }

    fn paint_discover(w: f32, ppp: f32) -> Vec<Painted> {
        paint_discover_full(w, ppp).0
    }

    fn paint_discover_full(w: f32, ppp: f32) -> (Vec<Painted>, Vec<Poly>) {
        let mut app = AppGui::test_view();
        app.tab = crate::app::Tab::Discover;
        app.discover.items = (0..4).map(item).collect();
        app.discover.total = 4;
        app.discover.searching = false;
        let ctx = egui::Context::default();
        // the frame's screen rect drives the panel width (points = px/ppp);
        // the scale class rides the RawInput (the DPI contract gate pins
        // that no source forces the OS scale factor imperatively)
        let mut ri = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(w / ppp, 700.0 / ppp),
            )),
            ..Default::default()
        };
        ri.viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(ppp);
        let out = ctx.run_ui(ri, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                discover_tab(&mut app, ui);
            });
        });
        let mut v: Vec<Painted> = out
            .shapes
            .iter()
            .filter_map(|cs| match &cs.shape {
                egui::epaint::Shape::Text(t) => Some(Painted {
                    x: t.pos.x,
                    right: t.pos.x + t.galley.rect.max.x,
                    y: t.pos.y,
                    text: t.galley.text().trim().to_string(),
                }),
                _ => None,
            })
            .filter(|p| !p.text.is_empty())
            .collect();
        v.sort_by(|a, b| {
            a.y.partial_cmp(&b.y)
                .unwrap()
                .then(a.x.partial_cmp(&b.x).unwrap())
        });
        let polys: Vec<Poly> = out
            .shapes
            .iter()
            .filter_map(|cs| match &cs.shape {
                // egui 0.37: convex_polygon bakes into a closed Path shape
                egui::epaint::Shape::Path(p) if p.closed && p.points.len() == 3 => {
                    let xs: Vec<f32> = p.points.iter().map(|pt| pt.x).collect();
                    let ys: Vec<f32> = p.points.iter().map(|pt| pt.y).collect();
                    Some(Poly {
                        min_x: xs.iter().cloned().fold(f32::MAX, f32::min),
                        max_x: xs.iter().cloned().fold(f32::MIN, f32::max),
                        min_y: ys.iter().cloned().fold(f32::MAX, f32::min),
                        max_y: ys.iter().cloned().fold(f32::MIN, f32::max),
                    })
                }
                _ => None,
            })
            .collect();
        out.drop_without_applying_deltas();
        (v, polys)
    }

    #[test]
    fn the_result_text_stack_is_centered_in_the_row() {
        let ctx = egui::Context::default();
        let cell = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 100.0));
        let mut title = None;
        let mut description = None;
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(cell),
                ..Default::default()
            },
            |ui| {
                row_text_column(ui, cell, true, |ui| {
                    title = Some(ui.label("Title").rect);
                    description = Some(ui.label("Description").rect);
                });
            },
        );
        out.drop_without_applying_deltas();
        let stack = title
            .expect("the title must paint")
            .union(description.expect("the description must paint"));
        assert!(
            (stack.center().y - cell.center().y).abs() < 0.01,
            "text stack center {:.3} differs from row center {:.3}: {stack:?}",
            stack.center().y,
            cell.center().y
        );
    }

    #[test]
    fn the_toolbar_is_one_grid_at_every_probe_size() {
        for &w in [820.0, 1280.0, 2560.0].iter() {
            for &ppp in [1.0f32, 1.5, 2.0].iter() {
                let p = paint_discover(w, ppp);
                let hint = |needle: &str| {
                    p.iter()
                        .find(|x| x.text.starts_with(needle))
                        .unwrap_or_else(|| panic!("no {needle} at w={w} ppp={ppp}"))
                };
                let search_field = hint("search addons");
                let url_field = hint("github.com/owner/repo");
                assert!(
                    (search_field.x - url_field.x).abs() < 0.6,
                    "w={w} ppp={ppp}: the search field paints at {}, the URL                      field at {} - one label column, one field column",
                    search_field.x,
                    url_field.x
                );
                // Search and Install: one button column (same center: the
                // shared width makes left AND right edges coincide)
                let search_btn = hint("Search");
                let install_btn = p
                    .iter()
                    .find(|x| x.text == "Install" && x.y < 90.0)
                    .expect("Install");
                let (sc, ic) = (
                    (search_btn.x + search_btn.right) / 2.0,
                    (install_btn.x + install_btn.right) / 2.0,
                );
                assert!(
                    (sc - ic).abs() < 1.2,
                    "w={w} ppp={ppp}: Search center {sc}, Install center {ic} -                      the action buttons share one column"
                );
            }
        }
    }

    #[test]
    fn headers_share_the_body_cells_edges_at_every_probe_size() {
        for &w in [820.0, 1280.0, 2560.0].iter() {
            for &ppp in [1.0f32, 1.5, 2.0].iter() {
                let p = paint_discover(w, ppp);
                let header_y = match p.iter().find(|x| x.text == "Addon") {
                    Some(h) => h.y,
                    None => {
                        for t in &p {
                            eprintln!(
                                "T x={:7.1} r={:7.1} y={:6.1} {:?}",
                                t.x, t.right, t.y, t.text
                            );
                        }
                        panic!("Addon header");
                    }
                };
                let header = |n: &str| {
                    p.iter()
                        .find(|x| x.text == n && (x.y - header_y).abs() < 6.0)
                        .unwrap_or_else(|| panic!("no header {n} at w={w} ppp={ppp}"))
                };
                let body = |n: &str| {
                    p.iter()
                        .filter(|x| x.text.starts_with(n) && x.y > header_y + 4.0)
                        .cloned()
                        .collect::<Vec<_>>()
                        .pop()
                        .unwrap_or_else(|| panic!("no body {n} at w={w} ppp={ppp}"))
                };
                // left-aligned columns: header text left == body text left
                for (hname, bname) in [
                    ("Addon", "Addon Number"),
                    ("Author", "Some Author"),
                    ("Updated", "2025-"),
                ] {
                    let (h, b) = (header(hname), body(bname));
                    assert!(
                        (h.x - b.x).abs() < 0.6,
                        "w={w} ppp={ppp}: the {hname} header paints at {}, its                          cells at {} - one text column",
                        h.x,
                        b.x
                    );
                }
                // numeric columns: shared RIGHT edge, header + cells
                for (hname, bname) in [("Size", "3.0 MB"), ("Downloads", "370k")] {
                    let (h, b) = (header(hname), body(bname));
                    assert!(
                        (h.right - b.right).abs() < 0.6,
                        "w={w} ppp={ppp}: the {hname} header ends at {}, its                          cells at {} - one right edge",
                        h.right,
                        b.right
                    );
                }
            }
        }
    }

    #[test]
    fn the_install_column_header_aligns_with_the_install_buttons() {
        for &w in [820.0, 1280.0, 2560.0].iter() {
            for &ppp in [1.0f32, 1.5, 2.0].iter() {
                let p = paint_discover(w, ppp);
                let header_y = p.iter().find(|x| x.text == "Addon").expect("hdr").y;
                let hdr = p
                    .iter()
                    .find(|x| x.text == "Install" && (x.y - header_y).abs() < 6.0)
                    .expect("Install header");
                let first = p
                    .iter()
                    .filter(|x| x.text == "Install" && x.y > header_y + 4.0)
                    .cloned()
                    .collect::<Vec<_>>()
                    .pop()
                    .expect("an Install button");
                // the header label paints at the cell's left edge; the
                // button's glyph run is inset by the widget's press margin
                // + frame (2+1+glyph offset, a constant ~8 pt). The probe
                // caught the header CENTERED in the wide cell (inset 50).
                let inset = first.x - hdr.x;
                assert!(
                    inset > 0.0 && inset < 12.0,
                    "w={w} ppp={ppp}: Install header at {}, button glyphs at \
                     {} (inset {inset}) - the header must sit at the cell's \
                     left, not centered in a wide cell",
                    hdr.x,
                    first.x
                );
            }
        }
    }

    /// ARC-107 verdict (item 4): the default sort is Downloads desc, so the
    /// caret ships on a RIGHT-aligned header on every Discover frame. It must
    /// mirror to the cell's left edge, never paint inside the label's glyphs.
    #[test]
    fn the_sort_caret_never_paints_on_the_right_aligned_header_label() {
        for &w in [820.0, 1280.0, 2560.0].iter() {
            for &ppp in [1.0f32, 1.5, 2.0].iter() {
                let (p, polys) = paint_discover_full(w, ppp);
                let hdr = p
                    .iter()
                    .find(|x| x.text == "Downloads")
                    .expect("Downloads header (default sort)");
                let in_band: Vec<_> = polys
                    .iter()
                    .filter(|q| q.min_y > hdr.y - 2.0 && q.max_y < hdr.y + 26.0)
                    .collect();
                assert_eq!(
                    in_band.len(),
                    1,
                    "w={w} ppp={ppp}: expected the one sort caret on the \
                     header row, found {} polygons in the band",
                    in_band.len()
                );
                let caret = in_band[0];
                assert!(
                    caret.max_x < hdr.x,
                    "w={w} ppp={ppp}: caret spans [{:.1}, {:.1}], the \
                     right-aligned label starts at {:.1} - the caret must \
                     mirror to the cell's left edge, never inside the glyphs",
                    caret.min_x,
                    caret.max_x,
                    hdr.x
                );
            }
        }
    }
}

// AF-PR3C (item 2, UI): the Available cell marks a prerelease target with
// a "beta" chip (the beta is a real, installable update for this audience
// - it is shown, never silently dropped).
#[cfg(test)]
mod af_pr3c_beta_chip_tests {
    use super::{addons_tab, AppGui};
    use addons_forever_core::store::{AddonState, PendingUpdate};
    use addons_forever_core::types::{Channel, ProviderKind};

    fn update_row(key: &str, prerelease: bool, version: &str) -> AddonState {
        AddonState {
            key: key.into(),
            provider: ProviderKind::GitHub,
            external_id: key.rsplit(':').next().unwrap_or("x").into(),
            name: key.rsplit(':').next().unwrap_or("x").into(),
            site_url: None,
            repo_url: None,
            icon_url: None,
            folders: vec![key.into()],
            fingerprints: vec![],
            installed_version: Some("11.9.3".into()),
            size_bytes: 1024,
            installed_file_id: Some("f-old".into()),
            channel: Channel::Stable,
            auto_update: false,
            ignored: false,
            manual: false,
            cached_remote: None,
            cached_at: None,
            last_checked: None,
            provider_data: serde_json::Value::Null,
            pending_update: Some(PendingUpdate {
                file_id: "f-new".into(),
                version: version.into(),
                prerelease,
            }),
        }
    }

    fn paint(app: &mut AppGui) -> Vec<String> {
        let ctx = egui::Context::default();
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 900.0),
                )),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    addons_tab(app, ui);
                });
            },
        );
        let v: Vec<String> = out
            .shapes
            .iter()
            .filter_map(|cs| match &cs.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.text().trim().to_string()),
                _ => None,
            })
            .filter(|s| !s.is_empty())
            .collect();
        out.drop_without_applying_deltas();
        v
    }

    #[test]
    fn the_prerelease_update_carries_a_beta_chip_and_a_stable_one_does_not() {
        let mut app = AppGui::test_view();
        app.updates_set.insert("github:auctionmaster".to_string());
        app.addons = vec![update_row("github:auctionmaster", true, "12.0.0-beta1")];
        let painted = paint(&mut app);
        assert!(
            painted.iter().any(|t| t.contains("12.0.0-beta1")),
            "the beta update must be SHOWN, not dropped: {painted:?}"
        );
        assert!(
            painted.iter().any(|t| t == "beta"),
            "the prerelease target must carry the beta chip: {painted:?}"
        );

        let mut app2 = AppGui::test_view();
        app2.updates_set.insert("github:aux".to_string());
        app2.addons = vec![update_row("github:aux", false, "auxForever 0.10.1")];
        let painted2 = paint(&mut app2);
        assert!(
            painted2.iter().any(|t| t.contains("auxForever 0.10.1")),
            "the stable update renders"
        );
        assert!(
            !painted2.iter().any(|t| t == "beta"),
            "a stable target must NOT carry the chip: {painted2:?}"
        );
    }

    /// AF124 (pass 6): the Update verb must occupy the RESERVED lane, never
    /// paint the lane too. The old chain `if has_update && clicked / else
    /// hidden lane` fell into the lane whenever the button was not clicked
    /// (every ordinary frame), shifting the row's remaining verbs one Update
    /// width right - the `•••`/`Remove` then painted past the Actions cell
    /// edge under long metadata (the long-row capture).
    #[test]
    fn the_update_verb_sits_in_the_reserved_lane_not_beside_it() {
        let ctx = egui::Context::default();
        let mut app = AppGui::test_view();
        app.skin_on = true;
        // the desktop skin (the lane reservation exists only there)
        app.window_size = Some(egui::vec2(1440.0, 1040.0));
        let mut upd = update_row("github:withupdate", false, "12.0.0");
        upd.name = "WithUpdate".into();
        let mut plain = update_row("github:noupdate", false, "1.0.0");
        plain.pending_update = None;
        plain.installed_version = Some("1.0.0".into());
        app.addons = vec![upd, plain];
        app.updates = vec!["github:withupdate".to_string()];
        app.updates_set = app.updates.iter().cloned().collect();
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 900.0),
                )),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    addons_tab(&mut app, ui);
                });
            },
        );
        let verb_x = |needle: &str| -> Vec<f32> {
            let mut v: Vec<f32> = out
                .shapes
                .iter()
                .filter_map(|cs| match &cs.shape {
                    egui::epaint::Shape::Text(t) => {
                        let txt = t.galley.text().trim();
                        (txt == needle).then_some(t.pos.x)
                    }
                    _ => None,
                })
                .collect();
            v.sort_by(|a, b| a.total_cmp(b));
            v
        };
        let changelog = verb_x("Changelog");
        out.drop_without_applying_deltas();
        assert_eq!(changelog.len(), 2, "one verb per row: {changelog:?}");
        assert!(
            (changelog[0] - changelog[1]).abs() < 0.5,
            "the Update row must not shift Changelog right: {changelog:?}"
        );
    }
}

/// AF124 (Audit C3): consume the reserved Update lane (an invisible,
/// inert spacer at the button's measured height - no phantom hit area).
fn row_verb_hidden_lane(ui: &mut egui::Ui, w: f32) -> bool {
    let (rect, _) = ui.allocate_at_least(
        egui::vec2(w, ui.spacing().interact_size.y),
        egui::Sense::hover(),
    );
    rect.is_positive()
}

// ARC-140: the update-green classifier must match every summary shape the
// worker and app emit. The old keyword set missed the `design::plural`
// output ("N update available" / "N updates available") and the scoped
// "Check (selection): ..." prefix.
#[cfg(test)]
mod af140_update_state_line_tests {
    use super::*;

    #[test]
    fn matches_legacy_and_new_update_summaries() {
        // legacy fixture shape (literal "(s)")
        assert!(is_update_state_line("11 update(s) available"));
        // worker partial/offline count via design::plural
        assert!(is_update_state_line("1 update available"));
        assert!(is_update_state_line("11 updates available"));
        // app CheckDone summaries
        assert!(is_update_state_line("Check updates: 11 available"));
        assert!(is_update_state_line(
            "Check (selection): 1 update available"
        ));
        assert!(is_update_state_line(
            "Check (selection): 3 updates available"
        ));
        // the third legacy keyword
        assert!(is_update_state_line("2 updates found"));
    }

    #[test]
    fn rejects_non_update_lines() {
        assert!(!is_update_state_line("Check: all addons are up to date"));
        assert!(!is_update_state_line(
            "Check: offline mode, results are cache-only"
        ));
        assert!(!is_update_state_line(
            "Check: 2 sources failed (curse, wowi). Showing cached data."
        ));
        assert!(!is_update_state_line("addons-forever 0.4.0 starting"));
        assert!(!is_update_state_line("cached latest files for 46 addons"));
    }
}
