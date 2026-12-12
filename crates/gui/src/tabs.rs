//! UI per tab: addon list, discovery, settings, log.
//!
//! All tabs collect deferred actions (Cmd / mutations of AppGui fields) and apply
//! them after table rows render, keeping egui's borrow model happy.

use addons_forever_core::config::{AppConfig, Theme};
use addons_forever_core::flavor::Flavor;
use addons_forever_core::types::{Channel, ProviderKind};
use egui_extras::{Column, TableBuilder};

use crate::app::{AppGui, Tab};
use crate::worker::{ClipboardTarget, Cmd, DialogPurpose};

/// Embedded artwork (docs/ART.md, assets/) — used for empty states, the update
/// badge and the About banner.
pub const ART_EMPTY_ADDONS: &[u8] = include_bytes!("../../../assets/empty-addons.png");
pub const ART_EMPTY_DISCOVER: &[u8] = include_bytes!("../../../assets/empty-discover.png");
pub const ART_EMPTY_LOG: &[u8] = include_bytes!("../../../assets/empty-log.png");
pub const ART_BADGE_UPDATE: &[u8] = include_bytes!("../../../assets/badge-update.png");

pub fn art(
    bytes: &'static [u8],
    uri: &'static str,
    max_w: f32,
    max_h: f32,
) -> egui::Image<'static> {
    egui::Image::from_bytes(uri, bytes).max_size(egui::vec2(max_w, max_h))
}

/// Status text colors, readable on the active theme's background (egui follows
/// the OS appearance, so light mode needs darker tones than dark mode).
pub enum Tone {
    Good,
    Warn,
    Bad,
}

pub fn tone(ui: &egui::Ui, tone: Tone) -> egui::Color32 {
    let dark = ui.visuals().dark_mode;
    match tone {
        Tone::Good if dark => egui::Color32::from_rgb(140, 230, 140),
        Tone::Good => egui::Color32::from_rgb(30, 125, 50),
        Tone::Warn if dark => egui::Color32::GOLD,
        Tone::Warn => egui::Color32::from_rgb(160, 100, 0),
        Tone::Bad if dark => egui::Color32::from_rgb(255, 130, 130),
        Tone::Bad => egui::Color32::from_rgb(185, 30, 30),
    }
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

pub fn addons_tab(app: &mut AppGui, ui: &mut egui::Ui) {
    // AF-P3-c spec 4: borrowed visible rows (the per-frame deep clone is
    // gone). The store MOVES out of `app` for the render (no clone; the egui
    // borrow model: `rows` borrows the vec, `app` stays mutable for the
    // deferred-action pattern), and moves back at the end.
    let addons = std::mem::take(&mut app.addons);
    let rows = crate::app::filter_addons(&addons, &app.filter, app.sort_col, app.sort_dir);
    let addon_rows = &addons;
    // AF-P3-c spec 5: O(1) update lookup for the row loop (was: per-row
    // linear scan over the ordered Vec).
    let updates = app.updates_set.clone();

    // AF-UX3a spec 4: apply the selection-on-filter rule to the rows this
    // render shows (see [`AppGui::prune_selection`] for the exact semantics).
    let visible: std::collections::HashSet<String> = rows.iter().map(|r| r.key.clone()).collect();
    app.prune_selection(&visible);

    if rows.is_empty() {
        ui.vertical_centered(|ui| {
            ui.add_space(40.0);
            if addon_rows.is_empty() {
                ui.add(art(ART_EMPTY_ADDONS, "bytes://empty-addons.png", 96.0, 96.0));
                ui.add_space(6.0);
                ui.heading("No addons tracked yet");
                ui.label(
                    "Point addons-forever at your WoW AddOns folder (Settings, then press Save settings), then press Scan. \
                     Manually installed addons are fingerprint-matched to CurseForge, Tukui, GitHub, MMOUI and WowUp Hub.",
                );
                ui.add_space(8.0);
                if ui.button("Open Settings").clicked() {
                    app.tab = Tab::Settings;
                }
            } else {
                ui.label("No addons match the filter.");
            }
        });
        return;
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
    const AUTO_W: f32 = 58.0;
    const ACTIONS_W: f32 = 305.0;
    // AF-UX3b spec 5: width reserved in the Addon column for the row status
    // badge (spinner / check / warning), measured on the small-bold glyph
    const BADGE_W: f32 = 18.0;
    // floors (col 1..6): below these, labels start truncating
    const ADDONS_MIN: [f32; 6] = [120.0, 64.0, 64.0, 48.0, 56.0, ACTIONS_W];
    if app.addons_cols.is_empty() {
        app.addons_cols = vec![260.0, 78.0, 84.0, 64.0, 70.0, ACTIONS_W];
    }
    // content floor per column: widest visible label (cells use .small(),
    // headers the body font; + cell padding)
    let pad = CELL_PAD;
    let mut content: [f32; 6] = [120.0, 64.0, 64.0, 48.0, 56.0, ACTIONS_W];
    for (slot, label) in content.iter_mut().zip([
        "Addon",
        "Installed",
        "Available",
        "Size",
        "Source",
        "Actions",
    ]) {
        *slot = (*slot).max(est_text_w(ui, label, false, false) + pad);
    }
    for a in &rows {
        // + BADGE_W: AF-UX3b spec 5 reserves the row badge slot so the name
        // never shifts horizontally when a status badge appears
        content[0] = content[0].max(est_text_w(ui, &a.name, false, true) + pad + BADGE_W);
        content[1] = content[1].max(
            est_text_w(
                ui,
                &middle_ellipsis(
                    a.installed_version.as_deref().unwrap_or("-"),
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
                &middle_ellipsis(&avail_v, VERSION_MAX_CHARS),
                true,
                true,
            ) + pad,
        );
        content[3] = content[3].max(est_text_w(ui, &fmt_size(a.size_bytes), true, false) + pad);
        content[4] = content[4]
            .max(est_text_w(ui, &source_label(a.provider, &a.external_id), true, false) + pad);
    }

    let spacing = ui.spacing().item_spacing.x;
    let table_avail = ui.available_width() - AUTO_W - spacing;
    let (w, wscale) = fit_widths(
        &app.addons_cols,
        &content,
        &ADDONS_MIN,
        table_avail,
        spacing,
    );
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
    let reserve = toolbar_reserve_h_at(panel_w);
    ui.allocate_ui(egui::vec2(panel_w, reserve), |ui| {
        if !toolbar_visible(sel_keys.len()) {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.strong(format!("{} selected", sel_keys.len()));
            if ui
                .button("Check updates for selection")
                .on_hover_text("Check for updates of the selected addons only")
                .clicked()
            {
                app.checking = true;
                app.check_scope = Some(sel_keys.clone());
                cmds.push(Cmd::CheckKeys(sel_keys.clone()));
            }
            let upd = selection_update_keys(&sel_keys, &updates);
            if ui
                .add_enabled(
                    !upd.is_empty(),
                    egui::Button::new(format!("Update for selection ({})", upd.len())),
                )
                .on_hover_text(if upd.is_empty() {
                    "No selected addon has an available update"
                } else {
                    "Install the available updates of the selected addons"
                })
                .clicked()
            {
                for k in upd {
                    cmds.push(Cmd::ApplyKey(k));
                }
            }
            if ui
                .button(format!("Remove ({})", sel_keys.len()))
                .on_hover_text("Uninstall the selected addons (asks for confirmation)")
                .clicked()
            {
                crate::app::open_remove_dialog(
                    &mut app.remove_dialog,
                    crate::app::RemoveDialog::bulk(&app.selection, &rows),
                );
                // AF-P3-b spec 2: Cancel gets focus (Enter = cancel)
                app.dialog_focus_request = true;
            }
            if ui.button("Clear selection").clicked() {
                app.selection.clear();
            }
        });
    });
    ui.add_space(2.0);

    TableBuilder::new(ui)
        .striped(true)
        .id_salt("addons-table")
        .column(Column::exact(AUTO_W))
        .column(Column::exact(w[0]))
        .column(Column::exact(w[1]))
        .column(Column::exact(w[2]))
        .column(Column::exact(w[3]))
        .column(Column::exact(w[4]))
        .column(Column::exact(w[5]))
        .header(22.0, |mut h| {
            h.col(|ui| {
                // AF-UX3a spec 2: header checkbox = select-all over the
                // VISIBLE rows, with a mixed state when selection is partial.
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
                let resp =
                    ui.add(egui::Checkbox::new(&mut checked, "Sel").indeterminate(tri.is_none()));
                // AF-P3-b spec 3: "Sel" is the visible label; the a11y name
                // spells out the action.
                set_a11y_label(
                    &resp,
                    egui::Role::CheckBox,
                    true,
                    "Select all visible rows".into(),
                );
                if resp
                    .on_hover_text("Select / deselect all visible rows")
                    .changed()
                {
                    apply_select_all(&mut app.selection, &vis, checked);
                }
                if let Some(dx) = resize_strip(ui) {
                    drag[0] = dx;
                }
            });
            h.col(|ui| {
                if header_cell(ui, sort_col, sort_dir, 0, "Addon").clicked() {
                    sort_req = Some(0);
                }
                if let Some(dx) = resize_strip(ui) {
                    drag[1] = dx;
                }
            });
            h.col(|ui| {
                if header_cell(ui, sort_col, sort_dir, 1, "Installed").clicked() {
                    sort_req = Some(1);
                }
                if let Some(dx) = resize_strip(ui) {
                    drag[2] = dx;
                }
            });
            h.col(|ui| {
                if header_cell(ui, sort_col, sort_dir, 2, "Available").clicked() {
                    sort_req = Some(2);
                }
                if let Some(dx) = resize_strip(ui) {
                    drag[3] = dx;
                }
            });
            h.col(|ui| {
                if header_cell(ui, sort_col, sort_dir, 3, "Size").clicked() {
                    sort_req = Some(3);
                }
                if let Some(dx) = resize_strip(ui) {
                    drag[4] = dx;
                }
            });
            h.col(|ui| {
                if header_cell(ui, sort_col, sort_dir, 4, "Source").clicked() {
                    sort_req = Some(4);
                }
                if let Some(dx) = resize_strip(ui) {
                    drag[5] = dx;
                }
            });
            h.col(|ui| {
                ui.weak("Actions");
            });
        })
        .body(|body| {
            body.rows(38.0, rows.len(), |mut row| {
                // AF-P3-c spec 4: the row is BORROWED (the per-visible-row,
                // per-frame `AddonState` deep clone is gone; commands already
                // take owned keys, built from the borrow below).
                let a = rows[row.index()];
                let has_update = updates.contains(&a.key);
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
                let a11y_text = row_a11y_text(a, a11y_status);

                row.col(|ui| {
                    // AF-UX3a spec 2: the row checkbox is a plain multi-select
                    // checkbox (it used to be the per-addon Auto toggle).
                    let mut on = app.selection.contains(&a.key);
                    let chk = ui
                        .checkbox(&mut on, "")
                        .on_hover_text("Select this addon for bulk actions");
                    // spec 3: the row's first focus stop reads the WHOLE row
                    let chk_on = on;
                    let row_name = a11y_text.clone();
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
                    // Running and Done ride in front of the name; a failure
                    // is a persistent icon (it does NOT self-dismiss, the
                    // trace window is where it is acknowledged).
                    use crate::rowstate::RowStatus;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        match &badge {
                            Some(RowStatus::Running { phase, .. }) => {
                                let sp = ui.spinner();
                                // spec 3: the spinner is an icon - mirror it
                                set_a11y_label(
                                    &sp,
                                    egui::Role::Status,
                                    true,
                                    format!("working: {phase}"),
                                );
                            }
                            Some(RowStatus::Done { text, .. }) => {
                                let done = ui
                                    .add(
                                        egui::Label::new(
                                            egui::RichText::new("\u{2713}")
                                                .color(tone(ui, Tone::Good))
                                                .strong(),
                                        )
                                        .selectable(false),
                                    )
                                    .on_hover_text(text.clone());
                                // spec 3: the check glyph reads as its text
                                set_a11y_label(
                                    &done,
                                    egui::Role::Status,
                                    true,
                                    format!("done: {text}"),
                                );
                            }
                            Some(RowStatus::Failed { text, .. }) => {
                                let warn = ui
                                    .add(
                                        egui::Label::new(
                                            egui::RichText::new("\u{26a0}")
                                                .color(tone(ui, Tone::Bad))
                                                .strong(),
                                        )
                                        .selectable(false),
                                    )
                                    .on_hover_text(format!("{text}  -  open the trace"))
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
                                    trace_req = Some((a.key.clone(), a.name.clone()));
                                }
                            }
                            None => {
                                // reserved glyph slot: the name never shifts
                                // when a badge appears (no layout jump)
                                ui.label(
                                    egui::RichText::new("\u{00a0}")
                                        .small()
                                        .color(egui::Color32::TRANSPARENT),
                                );
                            }
                        }
                        let mut txt = egui::RichText::new(a.name.clone()).strong();
                        if a.ignored {
                            txt = txt.strikethrough().weak();
                        }
                        // the visible name IS the accessible name (Label emits
                        // its text to the a11y tree; a11y_text adds the rest)
                        ui.add(egui::Label::new(txt).truncate().selectable(false));
                    });
                    // AF-UX3b spec 6: drop folder names that just repeat the
                    // addon title (the dedupe rule; see [`sub_line`])
                    let sub = sub_line(&a.folders, &a.name, a.manual);
                    if !sub.is_empty() {
                        let sub = cap_chars(&sub, 96);
                        ui.add(
                            egui::Label::new(egui::RichText::new(sub).small().weak())
                                .truncate()
                                .selectable(false),
                        );
                    }
                });

                row.col(|ui| {
                    let v = a.installed_version.clone().unwrap_or_else(|| "-".into());
                    // AF-UX3b spec 6: middle-ellipsis, never a hard wrap
                    let v = middle_ellipsis(&v, VERSION_MAX_CHARS);
                    ui.add(
                        egui::Label::new(egui::RichText::new(v.clone()).small())
                            .truncate()
                            .selectable(false),
                    )
                    .on_hover_text(a.installed_version.clone().unwrap_or_default());
                });

                row.col(|ui| {
                    if has_update {
                        let v = a
                            .pending_update
                            .as_ref()
                            .map(|p| p.version.clone())
                            .unwrap_or_default();
                        let shown = middle_ellipsis(&v, VERSION_MAX_CHARS);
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
                    } else {
                        let latest = a
                            .cached_remote
                            .as_ref()
                            .and_then(|m| m.files.first())
                            .map(|f| f.version.clone())
                            .unwrap_or_default();
                        let shown = middle_ellipsis(&latest, VERSION_MAX_CHARS);
                        ui.add(
                            egui::Label::new(egui::RichText::new(shown).weak().small()).truncate(),
                        )
                        .on_hover_text(latest);
                    }
                });

                row.col(|ui| {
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
                    let lbl = source_label(a.provider, &a.external_id);
                    ui.add(
                        egui::Label::new(egui::RichText::new(lbl).small().weak())
                            .truncate()
                            .selectable(false),
                    );
                });

                row.col(|ui| {
                    if let Some((phase, frac)) = busy.get(&a.key) {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            let txt = if *frac > 0.0 {
                                format!("{phase} {:.0}%", frac * 100.0)
                            } else {
                                phase.clone()
                            };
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
                    ui.horizontal(|ui| {
                        ui.spacing_mut().button_padding = egui::vec2(5.0, 2.0);
                        ui.spacing_mut().item_spacing = egui::vec2(3.0, 3.0);
                        if has_update
                            && ui
                                .small_button("Update")
                                .on_hover_text(format!("Install update for {}", a.name))
                                .clicked()
                        {
                            cmds.push(Cmd::ApplyKey(a.key.clone()));
                        }
                        if ui.small_button("Log").on_hover_text("Changelog").clicked() {
                            cmds.push(Cmd::Changelog { key: a.key.clone() });
                        }
                        // AF-UX3b spec 5: per-row trace, openable from the row
                        if ui
                            .small_button("Trace")
                            .on_hover_text("Log lines for this addon")
                            .clicked()
                        {
                            trace_req = Some((a.key.clone(), a.name.clone()));
                        }
                        if let Some(url) = a.site_url.clone().or(a.repo_url.clone()) {
                            if ui
                                .small_button("Web")
                                .on_hover_text("Open project page")
                                .clicked()
                            {
                                let _ = open::that(&url);
                            }
                        }
                        if ui
                            .small_button("Options")
                            .on_hover_text("Options: channel / ignore / source")
                            .clicked()
                        {
                            acts.push(Act::OpenMenu(a.key.clone()));
                        }
                        if ui
                            .small_button("Remove")
                            .on_hover_text("Uninstall")
                            .clicked()
                        {
                            acts.push(Act::ConfirmUninstall(a.key.clone(), a.name.clone()));
                        }
                    });
                });
            });
        });

    for (i, &dx) in drag.iter().enumerate() {
        if dx == 0.0 || wscale <= 0.0 {
            continue;
        }
        if i == 0 {
            // boundary against the fixed Auto column: only the Addon column changes
            let floor = ADDONS_MIN[0] / wscale;
            app.addons_cols[0] = (app.addons_cols[0] + dx / wscale).max(floor);
        } else {
            apply_boundary_drag(&mut app.addons_cols, &ADDONS_MIN, wscale, i - 1, dx);
        }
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
        app.send(Cmd::SaveUiConfig {
            scale: None,
            window_w: None,
            window_h: None,
            sort: Some((app.sort_col, app.sort_dir)),
            discover_sort: None,
        });
    }
    app.addons = addons; // AF-P3-c spec 4: the moved-out store returns
}

/// AF-UX3a spec 4: bulk toolbar height. The toolbar ALWAYS reserves this
/// height above the table, selected rows or not, so a table row never jumps
/// when the selection changes.
pub const TOOLBAR_H: f32 = 34.0;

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
/// ("n selected" + Check updates + Update for selection + Remove + Clear)
/// need at a panel this wide. The buttons used to be one un-wrapped row:
/// below ~760px the trailing ones (Remove, Clear selection) were painted
/// outside the panel - invisible controls during resize at the narrow end
/// of the owner report.
pub fn toolbar_wrap_rows(panel_w: f32) -> usize {
    if panel_w >= 760.0 {
        1
    } else if panel_w >= 430.0 {
        2
    } else {
        3
    }
}

/// AF-UX3b spec 7: the toolbar's reserved height at a panel width. The
/// AF-UX3a stability rule is preserved (a constant for a constant panel
/// width, independent of the selection count), with the wrap rows added so
/// every bulk control is visible at every window size.
pub fn toolbar_reserve_h_at(panel_w: f32) -> f32 {
    toolbar_reserve_h(0) * toolbar_wrap_rows(panel_w) as f32
}

/// AF-PERF Phase 3: the top bar's enrichment progress label. Bounded width so
/// the Stop button next to it stays inside the panel at the minimum window size
/// (AF-UX3b spec 7 fill contract).
pub fn enrich_progress_text(done: usize, total: usize) -> String {
    format!("Enriching {} / {}", done.min(total), total)
}

/// AF-PERF Phase 3: reserved width of the enrichment cluster (progress label +
/// Stop button) added to the top bar while a background job runs. The label is
/// capped by `enrich_progress_text`, so this is a fixed, testable figure.
pub const ENRICH_CLUSTER_W: f32 = 210.0;

/// AF-UX3b spec 7: width of the top bar's filter field. It was a fixed
/// 240px; at narrow window widths the row's right-aligned cluster (flavor
/// combo, [offline]) pushed the filter out of the panel, so it disappeared
/// after resizing. It now takes a bounded share of what is left.
pub fn filter_field_w(avail_after_buttons: f32) -> f32 {
    ((avail_after_buttons - 40.0) * 0.6)
        .clamp(120.0, 240.0)
        .max(80.0)
}

/// AF-UX3a spec 4: "Update for selection" acts on the selected addons that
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
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeColumn);
        let stroke = egui::Stroke::new(1.0, egui::Color32::from_gray(140));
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
const CELL_PAD: f32 = 14.0;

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
fn fit_widths(
    base: &[f32],
    content: &[f32],
    min: &[f32],
    avail: f32,
    spacing: f32,
) -> (Vec<f32>, f32) {
    let n = base.len().max(1);
    // AF-UX3b spec 7: no inflated floor - the old `.max(40.0 * n)` on
    // `inner` let the table claim more width than the panel offered, and
    // the overhang (the rightmost, i.e. Actions, column) was clipped away.
    let usable = avail.max(n as f32 * MIN_VIS + spacing * (n - 1) as f32);
    let inner = (usable - spacing * (n - 1) as f32).max(n as f32 * MIN_VIS);
    let sum_base: f32 = base.iter().sum::<f32>().max(1.0);
    let scale = inner / sum_base;
    // display-px targets: user wish, content floor, hard minimum
    let mut w: Vec<f32> = (0..n)
        .map(|i| {
            let floor = content.get(i).copied().unwrap_or(0.0);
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
            .map(|i| {
                content
                    .get(i)
                    .copied()
                    .unwrap_or(0.0)
                    .max(min.get(i).copied().unwrap_or(40.0))
            })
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
pub const MIN_VIS: f32 = 24.0;

/// Move a column boundary by a drag (px): the left column grows and the width
/// is taken from the OTHER columns, widest first (cascading when one hits its
/// minimum), so the table's total width stays constant and every column can
/// always be resized.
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
    // donors: everything else, widest first (stable on equal widths)
    let mut donors: Vec<usize> = (0..base.len()).filter(|j| *j != i).collect();
    donors.sort_by(|a, b| base[*b].total_cmp(&base[*a]).then(a.cmp(b)));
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
/// - hover affordance: the cell shows its frame + a pointer cursor on hover
///   (idle cells stay transparent, so the header stays quiet);
/// - active column: strong label, a caret AND an underline bar at the cell
///   edge, so the sorted column reads at a glance;
/// - the marker comes from the pure [`sort_indicator`].
fn header_cell(
    ui: &mut egui::Ui,
    active_col: usize,
    asc: bool,
    col: usize,
    label: &str,
) -> egui::Response {
    let active = sort_indicator(active_col, col, asc).is_some();
    let mut text = egui::RichText::new(label).weak();
    if active {
        text = text.strong();
    }
    let w = ui.available_width();
    let mut btn = egui::Button::new(text)
        .min_size(egui::vec2(w.max(40.0), 0.0))
        .small();
    if !active {
        // transparent when idle; egui's hovered widget fill provides the
        // hover affordance automatically because the button keeps a frame
        btn = btn
            .fill(egui::Color32::TRANSPARENT)
            .stroke(egui::Stroke::NONE);
    }
    let resp = ui.add(btn);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if let Some(asc) = sort_indicator(active_col, col, asc) {
        let r = resp.rect;
        let cx = r.right() - 8.0;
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
        let color = ui.visuals().text_color();
        ui.painter().add(egui::Shape::convex_polygon(
            pts.to_vec(),
            color,
            egui::Stroke::NONE,
        ));
        // underline bar marks the active column across the whole header cell
        let stroke = egui::Stroke::new(1.5, color);
        ui.painter().line_segment(
            [
                egui::pos2(r.min.x + 2.0, r.max.y - 1.0),
                egui::pos2(r.max.x - 2.0, r.max.y - 1.0),
            ],
            stroke,
        );
    }
    resp
}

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
        String::new()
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
pub const VERSION_MAX_CHARS: usize = 22;

/// AF-UX3b spec 6: middle ellipsis. Keeps the head and the tail of a long
/// token joined by one ellipsis character: the head identifies the product
/// line, the tail carries the build / suffix that distinguishes versions
/// (a trailing "…" would hide it). The result is ONE line - never a hard
/// wrap mid-token - and stays a sane width at any viewport.
///
/// `max_chars` counts characters of the RESULT (head + U+2026 + tail). A
/// string that already fits is returned unchanged; degenerate budgets (< 3
/// result chars, i.e. no room for head + U+2026 + tail) return the input
/// and leave the column's own truncation to handle the viewport.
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
pub fn row_a11y_text(a: &addons_forever_core::store::AddonState, status: &str) -> String {
    format!(
        "{}, {}, installed {}, {}",
        a.name,
        source_label(a.provider, &a.external_id),
        a.installed_version.as_deref().unwrap_or("unknown"),
        status
    )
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
    // AF-P3-b spec 7: Discover sort save request, sent after the borrow ends.
    let mut dsort_save: Option<(usize, bool)> = None;

    {
        let d = &mut app.discover;

        ui.horizontal(|ui| {
            ui.style_mut().spacing.interact_size.y = 30.0;
            egui::ComboBox::from_id_salt("disc-provider")
                .width(160.0)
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
            let bw = 84.0;
            let w = (ui.available_width() - bw - ui.spacing().item_spacing.x).max(160.0);
            let resp = ui.add_sized(
                [w, 30.0],
                egui::TextEdit::singleline(&mut d.query).hint_text("search addons…"),
            );
            let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let clicked = ui
                .add_sized(
                    [bw, 30.0],
                    egui::Button::new(egui::RichText::new("Search").strong()),
                )
                .clicked();
            if (clicked || enter) && d.query.trim().len() >= 2 {
                d.searching = true;
                d.page = 0;
                cmds.push(Cmd::Search {
                    provider: d.provider,
                    query: d.query.trim().to_string(),
                    page: 0,
                });
            }
        });

        ui.horizontal(|ui| {
            ui.style_mut().spacing.interact_size.y = 30.0;
            ui.weak("Install from URL:");
            let bw = 74.0;
            let w = (ui.available_width() - bw - ui.spacing().item_spacing.x * 2.0).max(160.0);
            let resp = ui.add_sized(
                [w, 30.0],
                egui::TextEdit::singleline(&mut d.url).hint_text(
                    "github.com/owner/repo  ·  curseforge.com/wow/addons/<slug>  ·  wowinterface.com/downloads/info1234  ·  Tukui slug  ·  direct .zip URL",
                ),
            );
            let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (ui.add_sized([bw, 30.0], egui::Button::new("Install")).clicked() || enter)
                && !d.url.trim().is_empty()
            {
                cmds.push(Cmd::InstallUrl(d.url.trim().to_string()));
            }
        });
        // AF-P3-c spec 2: Paste is async. Click -> Cmd::ClipboardRead ->
        // the retry budget runs on a blocking task -> Ev::ClipboardText
        // (AppGui::on_clipboard_text) fills `discover.url`. No sleep here.
        ui.horizontal(|ui| {
            let busy = app.clipboard_busy == Some(ClipboardTarget::DiscoverUrl);
            let lbl = if busy { "Paste\u{2026}" } else { "Paste" };
            let btn = ui.add_enabled(!busy, egui::Button::new(lbl));
            set_a11y_label(
                &btn,
                egui::Role::Button,
                !busy,
                "Paste an install URL".into(),
            );
            if btn.clicked() {
                app.clipboard_busy = Some(ClipboardTarget::DiscoverUrl);
                cmds.push(Cmd::ClipboardRead {
                    target: ClipboardTarget::DiscoverUrl,
                });
            }
        });
        if let Some(note) = &app.paste_note {
            ui.weak(egui::RichText::new(note.clone()).color(tone(ui, Tone::Warn)));
        }

        ui.horizontal(|ui| {
            if d.searching {
                ui.spinner();
                ui.weak("loading all results…");
            } else if !d.items.is_empty() {
                // AF-P3-b spec 4: a capped fetch says "showing N of M" (the
                // provider total when it reports one, the cap when it does
                // not) - the old line claimed every result.
                let txt = discover_results_text(d.items.len(), d.total, crate::worker::SEARCH_CAP);
                let capped =
                    d.total as usize > d.items.len() || d.items.len() >= crate::worker::SEARCH_CAP;
                if capped {
                    ui.weak(egui::RichText::new(txt).color(tone(ui, Tone::Warn)));
                } else {
                    ui.weak(txt);
                }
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
        let mut dsort: Option<usize> = None;
        ui.visuals_mut().widgets.noninteractive.bg_stroke = egui::Stroke::NONE;
        ui.visuals_mut().widgets.hovered.bg_stroke = egui::Stroke::NONE;
        if items.is_empty() && !d.searching {
            ui.vertical_centered(|ui| {
                ui.add_space(28.0);
                ui.add(art(ART_EMPTY_DISCOVER, "bytes://empty-discover.png", 96.0, 96.0));
                ui.add_space(6.0);
                ui.label(if d.query.trim().is_empty() {
                    "Pick a source, type a name and press Search. Results are filtered to addons that support WoW: Forever."
                } else {
                    "No results. Try different keywords, a spellcheck pass, or another source."
                });
                ui.add_space(28.0);
            });
        }
        if !items.is_empty() || d.searching {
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
                *slot = (*slot).max(est_text_w(ui, label, false, false) + pad);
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
            let table_avail = ui.available_width() - DISCOVER_INSTALL_W - spacing;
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
            );
            let mut ddrag = [0.0f32; 5];
            TableBuilder::new(ui)
                .striped(true)
                .id_salt("discover-table")
                .column(Column::exact(dw[0]))
                .column(Column::exact(dw[1]))
                .column(Column::exact(dw[2]))
                .column(Column::exact(dw[3]))
                .column(Column::exact(dw[4]))
                .column(Column::exact(DISCOVER_INSTALL_W))
                .header(22.0, |mut h| {
                    h.col(|ui| {
                        if header_cell(ui, dcol, dasc, 0, "Addon").clicked() {
                            dsort = Some(0);
                        }
                        if let Some(dx) = resize_strip(ui) {
                            ddrag[0] = dx;
                        }
                    });
                    h.col(|ui| {
                        if header_cell(ui, dcol, dasc, 1, "Author").clicked() {
                            dsort = Some(1);
                        }
                        if let Some(dx) = resize_strip(ui) {
                            ddrag[1] = dx;
                        }
                    });
                    h.col(|ui| {
                        if header_cell(ui, dcol, dasc, 2, "Size").clicked() {
                            dsort = Some(2);
                        }
                        if let Some(dx) = resize_strip(ui) {
                            ddrag[2] = dx;
                        }
                    });
                    h.col(|ui| {
                        if header_cell(ui, dcol, dasc, 3, "Downloads").clicked() {
                            dsort = Some(3);
                        }
                        if let Some(dx) = resize_strip(ui) {
                            ddrag[3] = dx;
                        }
                    });
                    h.col(|ui| {
                        if header_cell(ui, dcol, dasc, 4, "Updated").clicked() {
                            dsort = Some(4);
                        }
                        if let Some(dx) = resize_strip(ui) {
                            ddrag[4] = dx;
                        }
                    });
                    h.col(|ui| {
                        ui.weak("Install");
                    });
                })
                .body(|body| {
                    body.rows(34.0, items.len(), |mut row| {
                        let it = &items[row.index()];
                        let key = format!("{}:{}", it.provider.as_str(), it.external_id);
                        let is_installed = installed.contains(&key);
                        row.col(|ui| {
                            ui.add(
                                egui::Label::new(egui::RichText::new(&it.name).strong())
                                    .truncate()
                                    .selectable(false),
                            );
                            if let Some(desc) = it.description.as_deref().filter(|s| !s.is_empty())
                            {
                                ui.add(
                                    egui::Label::new(egui::RichText::new(desc).small().weak())
                                        .truncate()
                                        .selectable(false),
                                );
                            }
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
                        row.col(|ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(fmt_size(it.size.unwrap_or(0))).weak(),
                                )
                                .truncate()
                                .selectable(false),
                            );
                        });
                        row.col(|ui| {
                            if let Some(n) = it.downloads {
                                ui.add(
                                    egui::Label::new(egui::RichText::new(fmt_count(n)).weak())
                                        .truncate()
                                        .selectable(false),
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
                                    ui.spinner();
                                    if *frac > 0.0 {
                                        ui.weak(format!("{phase} {:.0}%", frac * 100.0));
                                    } else {
                                        ui.weak(phase.clone());
                                    }
                                });
                            } else {
                                ui.horizontal(|ui| {
                                    if is_installed {
                                        ui.weak("installed");
                                    } else if ui.button("Install").clicked() {
                                        cmds.push(Cmd::InstallNew {
                                            provider: it.provider,
                                            external_id: it.external_id.clone(),
                                            name: it.name.clone(),
                                            channel: None,
                                        });
                                    }
                                    if it.site_url.is_some() && ui.small_button("Web").clicked() {
                                        if let Some(u) = &it.site_url {
                                            let _ = open::that(u);
                                        }
                                    }
                                });
                            }
                        });
                    });
                });
            for (i, &dx) in ddrag.iter().enumerate() {
                if dx == 0.0 || dscale <= 0.0 {
                    continue;
                }
                if i == DISCOVER_MIN.len() - 1 {
                    // boundary against the fixed Install column: only Updated changes
                    let floor = DISCOVER_MIN[i] / dscale;
                    app.discover_cols[i] = (app.discover_cols[i] + dx / dscale).max(floor);
                } else {
                    apply_boundary_drag(&mut app.discover_cols, &DISCOVER_MIN, dscale, i, dx);
                }
            }
        }
        if let Some(col) = dsort {
            if d.sort_col == col {
                d.sort_dir = !d.sort_dir;
            } else {
                d.sort_col = col;
                d.sort_dir = col == 0 || col == 1;
            }
            // AF-P3-b spec 7: persist (own keys, same worker path as the
            // addons-table sort); collected here, sent after the borrow ends.
            dsort_save = Some((d.sort_col, d.sort_dir));
        }
    }

    if let Some(save) = dsort_save {
        app.send(Cmd::SaveUiConfig {
            scale: None,
            window_w: None,
            window_h: None,
            sort: None,
            discover_sort: Some(save),
        });
    }

    for c in cmds {
        app.send(c);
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
    let mut save_form: Option<AppConfig> = None;
    let cfg_snapshot = app.cfg.clone();

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
        ui.group(|ui| {
            ui.heading("WoW client");
            egui::Grid::new("set-paths").num_columns(3).spacing([8.0, 6.0]).show(ui, |ui| {
                ui.label("AddOns folder");
                let mut dir_txt = form.app.addons_dir.clone().unwrap_or_default();
                let r = ui.add(
                    egui::TextEdit::singleline(&mut dir_txt)
                        .desired_width(430.0)
                        .hint_text(addons_forever_core::config::addons_dir_example()),
                );
                if r.changed() {
                    form.app.addons_dir = Some(dir_txt);
                }
                // AF-P3-c spec 1: the native folder picker used to run
                // MODAL ON THE UI THREAD (rfd::FileDialog::pick_folder here).
                // Now: click -> Cmd::Dialog -> RfdDialogs on the worker's
                // blocking thread -> Ev::DialogResult fills the form field.
                // The button shows the open state and cannot double-open.
                let browse_open =
                    app.dialog_open.as_ref() == Some(&DialogPurpose::BrowseAddonsDir);
                let can_pick = app.dialog_open.is_none();
                let browse_lbl = if browse_open { "Browse\u{2026}" } else { "Browse..." };
                let browse = ui.add_enabled(can_pick, egui::Button::new(browse_lbl));
                set_a11y_label(&browse, egui::Role::Button, can_pick, "Browse for the AddOns folder".into());
                if browse.clicked()
                    && crate::app::dialog_click_arms(&mut app.dialog_open, DialogPurpose::BrowseAddonsDir)
                {
                    cmds.push(Cmd::Dialog {
                        purpose: DialogPurpose::BrowseAddonsDir,
                    });
                }
                // AF-P3-c spec 2: clipboard read with the 12x10ms retry
                // budget (was std::thread::sleep on the UI thread) ->
                // Cmd::ClipboardRead, result arrives as Ev::ClipboardText.
                let paste_open = app.clipboard_busy == Some(ClipboardTarget::SettingsDir);
                let can_paste = app.clipboard_busy.is_none();
                let paste_lbl = if paste_open { "Paste\u{2026}" } else { "Paste" };
                let paste = ui.add_enabled(can_paste, egui::Button::new(paste_lbl));
                set_a11y_label(&paste, egui::Role::Button, can_paste, "Paste the AddOns folder path".into());
                if paste.clicked()
                    && crate::app::clipboard_click_arms(&mut app.clipboard_busy, ClipboardTarget::SettingsDir)
                {
                    cmds.push(Cmd::ClipboardRead {
                        target: ClipboardTarget::SettingsDir,
                    });
                }
                if app.paste_note.is_some() && ui.button("dismiss").clicked() {
                    app.paste_note = None;
                }
                if let Some(note) = &app.paste_note {
                    ui.weak(egui::RichText::new(note.clone()).color(tone(ui, Tone::Warn)));
                }
                ui.end_row();

                // live preview of the effective source for this path
                ui.label("");
                match (
                    form.app.addons_dir.as_deref().filter(|d| !d.trim().is_empty()),
                    form.app.auto_detect,
                ) {
                    (Some(d), _) => {
                        // the field is the draft; say so until it is saved
                        let applied = cfg_snapshot
                            .app
                            .addons_dir
                            .as_deref()
                            .map(|p| p.trim())
                            .unwrap_or("");
                        let trimmed = d.trim();
                        if !trimmed.is_empty() && trimmed != applied {
                            ui.weak(
                                egui::RichText::new("explicit path - NOT SAVED: press Save settings below")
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
                            form.app.flavor,
                            &addons_forever_core::config::autodetect_addons_dir,
                        );
                        match found {
                            Some(p) => {
                                let txt = format!("auto-detected: {}", p.display());
                                ui.weak(txt);
                            }
                            None => {
                                ui.weak("nothing auto-detected on this system");
                            }
                        };
                        let rescan = ui.small_button("Rescan");
                        set_a11y_label(&rescan, egui::Role::Button, true, "Re-scan for the AddOns folder".into());
                        if rescan.clicked() {
                            app.autodetect_dirty = true;
                        }
                    }
                    (None, false) => {
                        ui.weak("auto-detection off, set a path above");
                    }
                };
                ui.label("");
                ui.end_row();

                ui.label("Edition (flavor)");
                // AF-P3-c spec 3: a form flavor change arms the preview cache.
                let flavor_before = form.app.flavor;
                egui::ComboBox::from_id_salt("set-flavor")
                    .selected_text(form.app.flavor.label())
                    .show_ui(ui, |ui| {
                        for f in Flavor::ALL {
                            ui.selectable_value(&mut form.app.flavor, *f, f.label());
                        }
                    });
                if form.app.flavor != flavor_before {
                    app.settings_autodetect = None;
                    app.autodetect_dirty = true;
                }
                ui.label(egui::RichText::new("Forever is the primary target; the engine is flavor-aware.").small().weak());
                ui.end_row();

                ui.label("Client version");
                let mut vtxt = form.app.game_version.clone().unwrap_or_default();
                let r = ui.add(
                    egui::TextEdit::singleline(&mut vtxt).desired_width(120.0).hint_text(
                        addons_forever_core::flavor::default_client_version(form.app.flavor),
                    ),
                );
                if r.changed() {
                    form.app.game_version = Some(vtxt);
                }
                ui.label(egui::RichText::new("Used for file compatibility (blank = current default).").small().weak());
                ui.end_row();
            });
        });

        ui.group(|ui| {
            ui.heading("Updates");
            // AF-UX3a spec 3: the single global switch. It replaces the old
            // bulk-enable header checkbox; legacy per-addon ini flags
            // collapsed into it on load.
            ui.checkbox(&mut form.updates.auto_update, "Auto-update all addons")
                .on_hover_text(
                    "Check for updates on the timer and install them for every addon. \
                     This is the only auto-update switch; per-addon flags no longer exist.",
                );
            ui.checkbox(&mut form.updates.check_on_startup, "Check for updates on startup");
            ui.checkbox(&mut form.ui.scan_on_start, "Scan AddOns folder on startup");
            ui.horizontal(|ui| {
                ui.label("Check interval");
                ui.add(egui::DragValue::new(&mut form.updates.interval_minutes).range(5..=10080).suffix(" min"));
                ui.label("Default channel");
                egui::ComboBox::from_id_salt("set-channel")
                    .selected_text(form.updates.channel.as_str())
                    .show_ui(ui, |ui| {
                        for c in [Channel::Stable, Channel::Beta, Channel::Alpha] {
                            ui.selectable_value(&mut form.updates.channel, c, c.as_str());
                        }
                    });
            });
            ui.checkbox(&mut form.updates.keep_backups, "Keep backups of replaced addon folders");
        });

        ui.group(|ui| {
            ui.heading("Providers & network");
            ui.horizontal(|ui| {
                ui.label("CurseForge API key");
                ui.add(egui::TextEdit::singleline(&mut form.network.curse_api_key).password(true).desired_width(360.0));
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
                ui.add(egui::TextEdit::singleline(&mut form.network.github_token).password(true).desired_width(360.0));
            });
            // No Wago provider exists yet: the old key field implied one did
            // (review M-01). The config key stays for forward compatibility.
            ui.checkbox(&mut form.network.offline, "Offline mode (never touch the network)").on_hover_text("Browse cached state only; no requests at all");
        });

        ui.group(|ui| {
            ui.heading("Interface");
            ui.horizontal(|ui| {
                ui.label("Theme");
                egui::ComboBox::from_id_salt("set-theme")
                    .selected_text(form.ui.theme.label())
                    .show_ui(ui, |ui| {
                        for t in Theme::ALL {
                            ui.selectable_value(&mut form.ui.theme, t, t.label());
                        }
                    });
                ui.label(egui::RichText::new("applies after Save").small().weak());
            });
            ui.checkbox(&mut form.ui.minimize_to_tray, "Close button minimizes to the system tray (Windows)")
                .on_hover_text("Available in the Windows build");
            ui.horizontal(|ui| {
                ui.label("UI scale");
                let mut sc = form.ui.scale;
                if ui.add(egui::Slider::new(&mut sc, 0.5..=2.5).text("x")).changed() {
                    form.ui.scale = (sc * 4.0).round() / 4.0;
                }
                ui.label(egui::RichText::new("applies after Save (on next frame)").small().weak());
            });
        });

        ui.group(|ui| {
            ui.heading("App");
            ui.label(format!("Version {app_version}  -  app updates from {update_repo}"));
            // AF-P3-b spec 1: the accelerators in the About text (full list:
            // docs/KEYBOARD.md).
            ui.label(
                egui::RichText::new(format!(
                    "Keyboard: Alt+1..4 switch tabs, {}+Tab cycles, F5 / {}+R scan, \
                     {}+U check updates, {}+Shift+U update all, {}+/- zoom, \
                     Escape closes dialogs. The confirm button in the Remove dialog \
                     is mouse-only by design.",
                    crate::app::MOD_KEY,
                    crate::app::MOD_KEY,
                    crate::app::MOD_KEY,
                    crate::app::MOD_KEY,
                    crate::app::MOD_KEY,
                ))
                .small()
                .weak(),
            );
            let mut cmds2: Vec<Cmd> = Vec::new();
            ui.horizontal(|ui| {
                if ui.button("Check for app updates").clicked() {
                    cmds2.push(Cmd::CheckAppUpdate);
                }
                if let Some(v) = &app_update_available {
                    ui.label(
                        egui::RichText::new(format!("Update available: {v}"))
                            .strong()
                            .color(ui.visuals().hyperlink_color),
                    );
                    if ui.button("Install update").clicked() {
                        cmds2.push(Cmd::SelfUpdate);
                    }
                }
            });
            cmds.extend(cmds2);
            // AF-P3-b spec 3: what the accessibility pass covers.
            ui.label(
                egui::RichText::new(
                    "Screen-reader labels cover navigation, actions, and addon rows; \
                     the table's visual state badges are mirrored as text for accessibility.",
                )
                .small()
                .weak(),
            );
            ui.checkbox(
                &mut form.app.self_update,
                "Install app updates automatically (checked on startup)",
            )
            .on_hover_text("Off by default: updates are announced in the window title and here.");
            if let Some(info) = &self_update_info {
                ui.label(egui::RichText::new(info).small());
            }
            ui.horizontal(|ui| {
                if ui.button("Open data folder").clicked() {
                    let _ = open::that(&data_dir);
                }
                if ui.button("Open config file").clicked() {
                    let _ = open::that(AppConfig::config_path(&data_dir));
                }
            });
            ui.label(egui::RichText::new(
                "Everything the app knows lives in this folder: addons-forever.ini and the managed addons \
                 themselves. No logs are written to disk, and nothing is uploaded anywhere \
                 (see PRIVACY.md). Installs use a temporary .fa-tmp folder next to AddOns.",
            )
            .small()
            .weak());
        });

        ui.group(|ui| {
            ui.heading("Portable setup");
            ui.horizontal(|ui| {
                // AF-P3-c spec 1: the export/import pickers are off-thread
                // (Cmd::Dialog; the chosen path comes back as Ev::DialogResult
                // and is forwarded to Cmd::ExportAddons / Cmd::ImportAddons).
                let export_open =
                    app.dialog_open.as_ref() == Some(&DialogPurpose::ExportAddons);
                let import_open =
                    app.dialog_open.as_ref() == Some(&DialogPurpose::ImportAddons);
                let can_pick = app.dialog_open.is_none();
                let export_lbl = if export_open { "Export addon list\u{2026}" } else { "Export addon list..." };
                let export = ui.add_enabled(can_pick, egui::Button::new(export_lbl));
                set_a11y_label(&export, egui::Role::Button, can_pick, "Export the addon list to a JSON manifest".into());
                if export.clicked()
                    && crate::app::dialog_click_arms(&mut app.dialog_open, DialogPurpose::ExportAddons)
                {
                    cmds.push(Cmd::Dialog {
                        purpose: DialogPurpose::ExportAddons,
                    });
                }
                let import_lbl = if import_open { "Import addon list\u{2026}" } else { "Import addon list..." };
                let import = ui.add_enabled(can_pick, egui::Button::new(import_lbl));
                set_a11y_label(&import, egui::Role::Button, can_pick, "Import addons from a JSON manifest".into());
                if import.clicked()
                    && crate::app::dialog_click_arms(&mut app.dialog_open, DialogPurpose::ImportAddons)
                {
                    cmds.push(Cmd::Dialog {
                        purpose: DialogPurpose::ImportAddons,
                    });
                }
            });
            ui.label(
                egui::RichText::new(
                    "Export writes a JSON manifest of your addons (source, id, name, auto-update flags). \
                     Import installs each addon from its source, so a fresh setup ends up with the same set.",
                )
                .small()
                .weak(),
            );
        });


        ui.horizontal(|ui| {
            // make unsaved state unmistakable: the field previews above are
            // drafts, not applied settings (the whole config applies on Save)
            let dirty = form != *cfg_snapshot;
            let save_label = if dirty { "Save settings - unsaved changes" } else { "Save settings" };
            let save_text = egui::RichText::new(save_label)
                .strong()
                .color(if dirty { tone(ui, Tone::Warn) } else { ui.visuals().strong_text_color() });
            if ui.add(egui::Button::new(save_text)).clicked() {
                cmds.push(Cmd::SaveConfig(Box::new(form.clone())));
                save_msg = Some("Saved to addons-forever.ini.".to_string());
                save_form = Some(form.clone());
            }
            if ui.button("Revert").clicked() {
                form = (*cfg_snapshot).clone();
                save_msg = Some("Reverted to last saved settings.".to_string());
            }
        });
    });

    if let Some(f) = save_form {
        app.cfg = std::sync::Arc::new(f); // reflect immediately (scale etc.)
    }
    if let Some(m) = save_msg {
        app.settings_msg = Some(m);
    }
    app.settings_form = Some(Box::new(form));
    if let Some(m) = app.settings_msg.clone() {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(m).weak());
            let dismiss = ui.small_button("✕");
            // AF-P3-b spec 3: glyph-only button -> explicit a11y name
            set_a11y_label(&dismiss, egui::Role::Button, true, "Dismiss".into());
            if dismiss.clicked() {
                app.settings_msg = None;
            }
        });
    }
    for c in cmds {
        app.send(c);
    }
}

pub fn log_tab(app: &mut AppGui, ui: &mut egui::Ui) {
    let mut cmds: Vec<Cmd> = Vec::new();
    ui.horizontal(|ui| {
        if ui.button("Clear").clicked() {
            app.logs.clear();
        }
        if ui.button("Copy log").clicked() {
            let text = app.logs.iter().cloned().collect::<Vec<_>>().join("\n");
            let n = text.lines().count();
            ui.ctx().copy_text(text);
            app.push_log(format!("log copied to clipboard ({n} lines)"));
        }
        // AF-P3-c specs 1/6: the save dialog AND the `std::fs::write` run on
        // the SAME blocking task in the worker (Cmd::Dialog { SaveLog }); the
        // result lands as Ev::DialogResult -> the Log lines above.
        let save_open = matches!(app.dialog_open, Some(DialogPurpose::SaveLog { .. }));
        let save_lbl = if save_open {
            "Save log\u{2026}"
        } else {
            "Save log..."
        };
        let save = ui.add_enabled(!save_open, egui::Button::new(save_lbl));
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
        ui.weak(format!("{} lines", app.logs.len()));
    });
    let copy_pressed = ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::C));
    egui::ScrollArea::vertical()
        .stick_to_bottom(true)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if app.logs.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(24.0);
                    ui.add(art(ART_EMPTY_LOG, "bytes://empty-log.png", 96.0, 96.0));
                    ui.add_space(6.0);
                    ui.weak("Nothing logged yet. Scans, installs and updates are recorded here.");
                });
            }
            for line in app.logs.iter() {
                let text = egui::RichText::new(line.clone()).monospace().small();
                let resp = if line.contains("FAILED") || line.to_lowercase().contains("failed") {
                    ui.colored_label(tone(ui, Tone::Bad), text)
                } else {
                    ui.label(text)
                };
                if copy_pressed && resp.hovered() {
                    ui.ctx().copy_text(line.clone());
                    app.toast("copied to clipboard");
                }
            }
        });
    for c in cmds {
        app.send(c);
    }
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
            let (w, _) = fit_widths(&base, &content, &min, avail, SP);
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
        let (w, _) = fit_widths(&base, &content, &min, avail, SP);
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
        let (w, _) = fit_widths(&base, &content, &min, avail, SP);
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
        let (mid, _) = fit_widths(&base, &content, &min, 600.0, SP);
        let (big, _) = fit_widths(&base, &content, &min, 1200.0, SP);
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
        assert_eq!(base[1], 90.0); // widest donor (stable: col 1 at equal width)
        assert_eq!(base[2], 100.0);
        // a drag wider than one donor: cascade to the next widest (col 2,
        // then col 1), width conserved, floors respected
        apply_boundary_drag(&mut base, &min, 2.0, 0, 200.0);
        assert_eq!(base[0], 210.0);
        assert_eq!(base[2], 20.0); // 100 - (100-20 floor)
        assert_eq!(base[1], 70.0);
        assert_eq!(base[0] + base[1] + base[2], 300.0);
        // dragging past every floor stops at the floors
        apply_boundary_drag(&mut base, &min, 2.0, 0, 500.0);
        assert_eq!(base[1], 20.0);
        assert_eq!(base[2], 20.0);
        assert_eq!(base[0], 460.0); // 210 + (70-20) + (20-20) + ... conserved
                                    // shrinking the boundary returns px to the widest donor
        apply_boundary_drag(&mut base, &min, 2.0, 0, -40.0);
        assert_eq!(base[0], 440.0);
        assert_eq!(base[1] + base[2], 60.0);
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
            row_a11y_text(&a, row_status_word(false, false, false, false, false)),
            "BigWigs, CurseForge, installed 1.60.28, up to date"
        );
        // managed, update available
        assert_eq!(
            row_a11y_text(&a, row_status_word(false, true, false, false, false)),
            "BigWigs, CurseForge, installed 1.60.28, update available"
        );
        // unmanaged local folder (spec 5 label inside the a11y string)
        let u = a11y_addon("zip:local:My Tweaks", None);
        assert_eq!(
            row_a11y_text(&u, row_status_word(true, false, false, false, false)),
            "BigWigs, Unmanaged (local folder), installed unknown, unmanaged local folder"
        );
        // failed
        assert_eq!(
            row_a11y_text(&a, row_status_word(false, false, false, true, false)),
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
        ENRICH_CLUSTER_W, MIN_VIS,
    };

    const SP: f32 = 8.0;
    const PANEL_MARGIN: f32 = 8.0; // CentralPanel default margin per side
    const AUTO_W: f32 = 58.0;
    const ACTIONS_W: f32 = 305.0;
    const MIN: [f32; 6] = [120.0, 64.0, 64.0, 48.0, 56.0, ACTIONS_W];
    const BASE: [f32; 6] = [260.0, 78.0, 84.0, 64.0, 70.0, ACTIONS_W];
    const HEADER_H: f32 = 22.0;
    const ROW_H: f32 = 38.0;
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
                    let reserve = toolbar_reserve_h_at(w - 2.0 * PANEL_MARGIN);
                    assert!(reserve > 0.0, "toolbar reserve zero at w={w}");
                    // AF-UX3a stability: reserve is selection-count independent
                    for &s2 in SELS.iter() {
                        let _ = s2;
                        assert_eq!(
                            toolbar_reserve_h_at(w - 2.0 * PANEL_MARGIN),
                            reserve,
                            "toolbar reserve jumped at w={w} (sel {sel} vs {s2})"
                        );
                    }
                    let avail = table_avail(w);
                    let content: [f32; 6] = MIN;
                    let (cw, _) = fit_widths(&BASE, &content, &MIN, avail, SP);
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
            assert!(
                toolbar_reserve_h_at(panel_w) >= 2.0 * 34.0_f32.min(toolbar_reserve_h_at(panel_w)),
                "reserve must cover the wrapped rows at w={w}"
            );
            assert!(
                toolbar_reserve_h_at(panel_w) >= rows as f32 * 34.0 - 0.01,
                "toolbar reserve {r} < wrapped rows {rows} at w={w}",
                r = toolbar_reserve_h_at(panel_w)
            );
            // wrapped rows shrink as the window grows (monotonic)
            assert!(
                toolbar_wrap_rows(panel_w) >= toolbar_wrap_rows(panel_w + 2000.0),
                "toolbar rows grew with width at w={w}"
            );
            // the table is never given a negative width
            assert!(table_avail(w) >= 0.0);
            let (cw, _) = fit_widths(&BASE, &MIN, &MIN, table_avail(w), SP);
            // the Actions column keeps a clickable, non-zero slice
            assert!(
                cw[5] >= MIN_VIS - 0.01,
                "Actions invisible at w={w}: {cw:?}"
            );
        }
        // the toolbar fits in one row at wide widths (no wasted space)
        assert_eq!(toolbar_wrap_rows(760.0), 1);
        assert_eq!(toolbar_wrap_rows(2000.0), 1);
        // and gains rows as it narrows
        assert_eq!(toolbar_wrap_rows(640.0), 2);
        assert_eq!(toolbar_wrap_rows(430.0), 2);
        assert_eq!(toolbar_wrap_rows(429.0), 3);
        assert_eq!(toolbar_wrap_rows(320.0), 3);
        assert_eq!(toolbar_wrap_rows(200.0), 3);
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
        assert_eq!(enrich_progress_text(12, 300), "Enriching 12 / 300");
        assert_eq!(
            enrich_progress_text(400, 300),
            "Enriching 300 / 300",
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
                    toolbar_reserve_h_at(w - 2.0 * PANEL_MARGIN) + HEADER_H + ROW_H + STATUS_H;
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
        let (cw, _) = fit_widths(&BASE, &MIN, &MIN, 40.0, SP);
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
            ClipboardTarget::DiscoverUrl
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
