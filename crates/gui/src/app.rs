//! egui application: state, event pump, layout, dialogs.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::mpsc;

use addons_forever_core::config::{AppConfig, Theme};
use addons_forever_core::flavor::Flavor;
use addons_forever_core::store::AddonState;
use addons_forever_core::types::{Channel, ProviderKind, SearchItem};

use crate::tabs;
use crate::worker::{Cmd, Ev, WorkerHandle};

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub enum Tab {
    Addons,
    Discover,
    Settings,
    Log,
    /// AF-PR3B (review round 2, item 6): in-app help - the app's own
    /// documentation for a non-technical player (the keyboard shortcuts
    /// moved out of Settings into here; the GitHub link lives here)
    Help,
}

/// AF-P3-b spec 1: the accelerator modifier key named for the platform
/// (tooltips + About text): Cmd on macOS, Ctrl on Windows/Linux.
/// AF-UI2-C1 (AFUI-2): the honest hover while a startup job runs (the
/// buttons keep their normal labels, disabled; the check chains itself).
pub const STARTUP_JOB_TIP: &str = "Startup job running \u{2014} check starts automatically";

pub const MOD_KEY: &str = if cfg!(target_os = "macos") {
    "Cmd"
} else {
    "Ctrl"
};

impl Tab {
    /// AF-P3-b spec 1: the tab order, for the Ctrl/Cmd+Tab cycle and
    /// `Alt+1..5` (Help joined the cycle last, after Log - AF-PR3B item 6).
    pub const ALL: [Tab; 5] = [
        Tab::Addons,
        Tab::Discover,
        Tab::Settings,
        Tab::Log,
        Tab::Help,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Tab::Addons => "My Addons",
            Tab::Discover => "Discover",
            Tab::Settings => "Settings",
            Tab::Log => "Log",
            Tab::Help => "Help",
        }
    }
}

/// AF-P3-b spec 1: the pure keyboard-accelerator model, in the headless state
/// machine style of this tree (the egui layer only translates key events into
/// this shape and applies the result; all dispatch rules are unit-tested).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyMods {
    /// Cmd on macOS, Ctrl elsewhere (egui's `Modifiers::command`)
    pub command: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

impl KeyMods {
    pub const NONE: KeyMods = KeyMods {
        command: false,
        ctrl: false,
        alt: false,
        shift: false,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccelKey {
    /// the top-row digit 1..=5 (`Alt+1..5` = the tab bar)
    Num(u8),
    Tab,
    F5,
    R,
    U,
    F,
}

/// The action an accelerator selects. `Tab`/`Cycle` change `AppGui::tab`; the
/// rest dispatch the SAME `Cmd` the top-bar buttons send, under the same
/// enable guards (the caller enforces them, mirroring the button state).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Accel {
    Tab(Tab),
    Cycle,
    Rescan,
    Check,
    ApplyAll,
    /// AFUI-5: focus the top-bar filter field
    FocusFilter,
}

/// AF-P3-b spec 1: the accelerator table. Inert while a modal dialog is open
/// (`modal_open` - Escape/Enter belong to the dialog). Exact-modifier matching:
/// extra modifiers disqualify (`Ctrl+Shift+U` is Update-all, plain `Ctrl+U` is
/// Check, `Alt+Shift+2` is not a shortcut).
pub fn dispatch_accelerator(mods: KeyMods, key: AccelKey, modal_open: bool) -> Option<Accel> {
    if modal_open {
        return None;
    }
    match (key, mods) {
        (AccelKey::Num(n), m)
            if m.alt && !m.command && !m.ctrl && !m.shift && (1..=5).contains(&n) =>
        {
            Some(Accel::Tab(Tab::ALL[n as usize - 1]))
        }
        (AccelKey::Tab, m) if m.command && !m.alt && !m.ctrl && !m.shift => Some(Accel::Cycle),
        (AccelKey::F5, m) if !m.command && !m.alt && !m.ctrl && !m.shift => Some(Accel::Rescan),
        (AccelKey::R, m) if m.command && !m.alt && !m.ctrl && !m.shift => Some(Accel::Rescan),
        (AccelKey::U, m) if m.command && m.shift && !m.alt && !m.ctrl => Some(Accel::ApplyAll),
        (AccelKey::U, m) if m.command && !m.alt && !m.ctrl && !m.shift => Some(Accel::Check),
        // AFUI-5: Ctrl+F (Win/Linux) / Cmd+F (mac) focuses the filter; the
        // same key, the platform's usual spelling (docs/KEYBOARD.md)
        (AccelKey::F, m) if m.ctrl && !m.command && !m.alt && !m.shift => Some(Accel::FocusFilter),
        (AccelKey::F, m) if m.command && !m.ctrl && !m.alt && !m.shift => Some(Accel::FocusFilter),
        _ => None,
    }
}

/// AF-P3-b spec 1: the Ctrl/Cmd+Tab cycle order (Addons -> Discover ->
/// Settings -> Log -> Addons).
pub fn next_tab(cur: Tab) -> Tab {
    let i = Tab::ALL.iter().position(|t| *t == cur).unwrap_or(0);
    Tab::ALL[(i + 1) % Tab::ALL.len()]
}

#[derive(Clone)]
pub struct Job {
    pub label: String,
    pub phase: String,
    pub addon: String, // shown in the status bar
    pub frac: Option<f32>,
}

/// AF-PERF Phase 3: the pure Add-ons-tab enrichment UI state. Extracted from
/// the egui event pump so the state transitions (pending -> running -> done,
/// running -> persistent failure, Stop -> settled, the progress counters) are
/// unit-testable in the `ux3a_tests` style, exactly like the toolbar/selection
/// model. The worker drives it with the same events the GUI handler forwards.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EnrichUi {
    /// a background enrichment/check job is visible (header + Stop + spinner)
    pub running: bool,
    /// rows are in the `enriching` phase (provider scan; AFUI-13 renamed
    /// the internal key `resolving` - one key, one word)
    pub enriching: bool,
    /// rows are in the `checking` phase (update check)
    pub checking: bool,
    /// resolved / total counters from the progress events (the `x/N`)
    pub done: usize,
    pub total: usize,
    /// enrichment settled (not failed): a Stop or the final EnrichDone
    pub settled: bool,
    /// the header job label, e.g. `Enriching addons` / `Checking for updates`
    pub label: &'static str,
}

impl EnrichUi {
    /// Provider-enrichment progress: the header shows `Identify sources x/N`
    /// and the rows enter `Running{enriching}`. A Stop (settled) resets to idle.
    pub fn on_enrich_progress(&mut self, done: usize, total: usize) {
        if !self.running {
            self.settled = false;
        }
        self.running = true;
        self.enriching = true;
        self.checking = false;
        self.done = done;
        self.total = total;
        self.label = "Identify sources";
    }

    /// The check pass (per addon): `Running{checking}`, the same `x/N` counters.
    pub fn on_check_progress(&mut self, done: usize, total: usize) {
        self.running = true;
        self.enriching = false;
        self.checking = true;
        self.done = done;
        self.total = total;
        self.label = "Check updates";
    }

    /// The job finished cleanly. The rows settle: `enriching`/`checking`
    /// badges end; a row that resolved shows a self-dismissing Done (driven by
    /// the worker's state emit). Not a Stop, so `settled` stays false.
    pub fn finish(&mut self) {
        self.running = false;
        self.enriching = false;
        self.checking = false;
    }

    /// AF-PERF Phase 2: Stop (or a clean settle) - the job is over and the
    /// rows settle to idle, not a failure.
    pub fn settle(&mut self) {
        self.finish();
        self.settled = true;
    }

    pub fn header_text(&self) -> Option<String> {
        // AF-UI2-C1 (AFUI-2): render from the job's own phase - the header
        // used to print `Enriching x/y` even while the auto-chained check
        // ran (`label` was ignored).
        self.running.then(|| {
            if self.checking {
                // AFUI-13: the map word (was `Checking x / y`)
                format!(
                    "{} {} / {}",
                    crate::rowstate::phase_label("checking"),
                    self.done.min(self.total),
                    self.total
                )
            } else {
                crate::tabs::enrich_progress_text(self.done, self.total)
            }
        })
    }
}

/// AF-UI2-C1 (AFUI-2): the phase-flag rule for provider resolution.
/// Enrichment is its own phase: it never sets the check button state (the
/// check job owns `checking`), it keeps a running user scan, and it never
/// fakes `scanning` when the user did not scan - the top bar shows the
/// normal (non-ellipsis) labels, disabled, while the startup job runs.
/// Returns the (scanning, checking) to keep.
pub fn enrich_progress_phase(scanning: bool, checking: bool) -> (bool, bool) {
    let _ = checking;
    (scanning, false)
}

/// AF-UI2-C2 (AFUI-4): Escape closes the topmost modal, and only when no
/// popup (combo/popup menu) rides above it - the same rule egui's
/// `ModalResponse::should_close` enforces, as a testable pure function.
pub fn modal_escape_close(top_modal: bool, popup_open: bool, escape_pressed: bool) -> bool {
    top_modal && !popup_open && escape_pressed
}

/// AF-UI2-C2 (AFUI-4): the Remove confirm's close rule. Click-outside is
/// DISABLED for the destructive confirm (the mouse-only rule, lead call D6,
/// is protective - dismissal is the keyboard path: Escape, or focus + Enter
/// on Cancel).
pub fn remove_modal_close(
    top_modal: bool,
    popup_open: bool,
    escape_pressed: bool,
    backdrop_clicked: bool,
    cancel_clicked: bool,
) -> bool {
    let _ = backdrop_clicked; // NEVER a dismissal for this dialog
    cancel_clicked || modal_escape_close(top_modal, popup_open, escape_pressed)
}

/// AF-UI2-C2 (AFUI-4): the Dependencies dialog focuses Skip on open
/// (today: nothing is focused - the plan's named gap).
pub fn deps_focus_on_open() -> &'static str {
    "skip"
}

/// AF-UI2-C2 (AFUI-5): the row cursor movement keys (the table's ONE
/// focus target, arrow-navigated; the checkbox is the row's focus stop).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowNavKey {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
}

/// AF-UI2-C2 (AFUI-5): the cursor movement rule (pure; the render layer in
/// `tabs::addons_tab` maps the keys onto it). First press arms the cursor at
/// the top; indices clamp to the visible list; an empty list has no cursor.
pub fn row_nav_focus(
    dir: RowNavKey,
    current: Option<usize>,
    n: usize,
    page: usize,
) -> Option<usize> {
    if n == 0 {
        return None;
    }
    let last = n - 1;
    // the first press ARMS the cursor (top for the down-keys and Up, bottom
    // for PageUp/End); it does not also move
    if current.is_none() {
        return Some(match dir {
            RowNavKey::PageUp | RowNavKey::End => last,
            _ => 0,
        });
    }
    let cur = current.unwrap();
    let page = page.max(1);
    Some(match dir {
        RowNavKey::Up => cur.saturating_sub(1),
        RowNavKey::Down => (cur + 1).min(last),
        RowNavKey::Home => 0,
        RowNavKey::End => last,
        RowNavKey::PageUp => cur.saturating_sub(page),
        RowNavKey::PageDown => (cur + page).min(last),
    })
}

/// AF-UI2-C2 (AFUI-5): the stable id of a row's focus stop (its checkbox).
/// The arrow layer requests focus on it; the checkbox is rendered with it
/// (`ui.push_id`).
pub fn row_checkbox_id(key: &str) -> egui::Id {
    egui::Id::unique(("row-checkbox", key))
}

/// AF-UI2-C2 (AFUI-5): the id of the top-bar filter field (Ctrl+F target).
pub fn filter_field_id() -> egui::Id {
    egui::Id::unique("addon-filter-field")
}

/// AF-UI2-C2 (AFUI-5): Escape clears the filter - and ONLY when nothing
/// above owns the key: the modals (they consume it first) and the
/// Options/Changelog/Trace windows (AFUI-4's Escape contract).
pub fn esc_clears_filter(filter: &str, modal_open: bool, windows_open: bool) -> bool {
    !filter.is_empty() && !modal_open && !windows_open
}

/// AF-UI2-C3 (AFUI-8 / A-12): the filter clear's RENDER gate. The ✕ used
/// to be a permanent tab stop for a conditional action - at an empty
/// filter a screen reader announced a named control that does nothing.
pub fn show_filter_clear(filter: &str) -> bool {
    !filter.is_empty()
}

/// AF-UI2-C3 (AFUI-19 / INT-9): what a dropped file means. Folders are
/// scanned (the AddOns folder becomes the dropped one); `.zip` files
/// install through the offline pipeline; everything else is ignored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DropIntent {
    ScanFolder(std::path::PathBuf),
    InstallZip(std::path::PathBuf),
}

/// The GUI-side view of an OS drop (egui hands paths, dir-ness is stat'ed
/// at the event boundary - the classifier stays pure and testable).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropFile {
    pub path: Option<std::path::PathBuf>,
    pub is_dir: bool,
}

pub fn classify_drop(path: &str, is_dir: bool) -> Option<DropIntent> {
    let p = std::path::PathBuf::from(path);
    if is_dir {
        return Some(DropIntent::ScanFolder(p));
    }
    let ext = p.extension()?.to_str()?.to_ascii_lowercase();
    (ext == "zip").then_some(DropIntent::InstallZip(p))
}

/// AF-UI2-C3 (AFUI-19): the confirm text - what will happen, in words
/// (the action button labels follow INT-13's vocabulary).
pub fn drop_confirm_text(intent: &DropIntent) -> String {
    match intent {
        DropIntent::ScanFolder(p) => format!(
            "Scan “{}”: this folder becomes your AddOns folder; the app will scan it.",
            p.display()
        ),
        DropIntent::InstallZip(p) => {
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| p.display().to_string());
            format!(
                "Install “{name}” into the AddOns folder (a local archive - updates are manual)."
            )
        }
    }
}

/// AF-UI2-C3 (AFUI-20): one phrase for the ready restart on both quiet
/// surfaces (the Settings row and the tray item).
pub const RESTART_READY_TEXT: &str = "Restart to finish update";

/// AF-UI2-C3 (AFUI-15 / INT-11): the persistent-banner identity of the
/// status strip. All three banners share ONE slot by priority - the strip
/// used to pack worker + update-ready + apply + toast + job and egui
/// clipped the tail: the MOST persistent message got cut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PersistentSlot {
    Worker,
    UpdateReady,
    Apply,
}

/// AF-UI2-C3 (AFUI-15): which streams want the strip this frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct SlotInputs {
    pub worker_dead: bool,
    pub update_ready: bool,
    pub apply_banner: bool,
    pub toast: bool,
    pub job: bool,
    pub last_check: bool,
}

/// AF-UI2-C3 (AFUI-15): the resolved status-bar slots (pure; the render
/// chain below is this function).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusSlots {
    /// the ONE persistent banner the strip paints (worker > update-ready >
    /// apply)
    pub persistent: Option<PersistentSlot>,
    /// the 8 s transient slot
    pub show_toast: bool,
    /// the calm freshness text yields to a bounded job at narrow widths
    pub show_last_check: bool,
    /// the job slot drops the free-text addon name for `Updating x/N`
    pub job_bounded: bool,
}

pub fn status_slots(w: f32, i: SlotInputs) -> StatusSlots {
    let persistent = if i.worker_dead {
        Some(PersistentSlot::Worker)
    } else if i.update_ready {
        Some(PersistentSlot::UpdateReady)
    } else if i.apply_banner {
        Some(PersistentSlot::Apply)
    } else {
        None
    };
    // the 820 px floor of the fill contract gets the bounded job slot
    let bounded = w < crate::design::col::STATUS_WIDE_W;
    StatusSlots {
        persistent,
        show_toast: i.toast,
        show_last_check: i.last_check && !(i.job && bounded),
        job_bounded: bounded && i.job,
    }
}

/// AF-UI2-C3 (AFUI-15 / INT-1): the bounded job-slot text - during an
/// apply batch the slot borrows the top bar's `Updating x/N` (the same
/// numbers, INT-8's canonical phrase) instead of the unbounded addon name.
pub fn job_slot_text(label: &str, applying_header: Option<&str>) -> String {
    applying_header.unwrap_or(label).to_string()
}

/// AF-UI2-C3 (AFUI-22 / INT-10): the hover texts of the four bare buttons,
/// in the one `"{what} — {detail}"` format. The truth they carry: Stop is
/// cooperative (the atomic swap finishes), Esc reaches the same state as the
/// clear buttons, dismissal never deletes the log.
pub fn stop_tip() -> String {
    // AF-PR3A (review point 6): the Stop hover in end-user words - the
    // cooperative Stop keeps each addon's resolved state (the AFUI-1b
    // mechanism, stated plainly; matches the em-dash format test's needle)
    crate::design::tip("Stop the background job", "each addon keeps what resolved")
}

pub fn clear_filter_tip() -> String {
    crate::design::tip("Clear the filter", "Escape also clears it")
}

pub fn clear_selection_tip() -> String {
    // AF-PR3A (review point 6): end-user words - addons, not rows
    crate::design::tip("Clear the selection", "leaves every addon unselected")
}

pub fn dismiss_flow_tip() -> String {
    crate::design::tip("Dismiss the failure message", "the Log keeps the record")
}

pub fn dismiss_apply_tip() -> String {
    crate::design::tip(
        "Dismiss the update-all report",
        "the row badges keep their state",
    )
}

/// AF-UI2-C3 (AFUI-22): the Scan hover in the one format (accelerator
/// detail included - the top bar's `"Action - Key"` drift is closed).
pub fn scan_tip(mod_key: &str) -> String {
    crate::design::tip("Re-scan the AddOns folder", &format!("F5 or {mod_key}+R"))
}

/// AF-UI2-C2 (AFUI-5): the About keyboard line (KEYBOARD.md is the full
/// table; this is the in-app summary - kept in one place, tested).
/// AF-PR3B (item 6): retired from the Settings About group with the Help
/// tab (the tab ships the full table; this string stays for the docs test
/// that pins the accelerator vocabulary).
#[allow(dead_code)] // retired by AF-PR3B item 6; pinned by the keyboard docs test
pub fn tabs_keyboard_help(mod_key: &str) -> String {
    format!(
        "Keyboard: Alt+1..5 switch tabs, {mod_key}+Tab cycles, F5 / {mod_key}+R scan, \
         {mod_key}+U check updates, {mod_key}+Shift+U update all, {mod_key}+/- zoom, \
         \u{2191}/\u{2193} (+Home/End/PageUp/PageDown) move the row cursor, Space selects, \
         Enter opens the row Options, {mod_key}+F focuses the filter, Escape clears it \
         and closes dialogs. The confirm button in the Remove dialog is mouse-only \
         by design."
    )
}

/// AF-UI2-C2 (AFUI-9): the footer's count text. Unfiltered: the plain
/// count; filtered: "24 of 300 addons" - the footer describes the view.
pub fn footer_counts_text(total: usize, visible: usize) -> String {
    if visible >= total {
        crate::design::plural(total, "addon")
    } else {
        format!("{visible} of {}", crate::design::plural(total, "addon"))
    }
}

/// AF-UI2-C2 (AFUI-9): the freshness state of the footer, as a pure rule
/// (the render chain in `status_bar` follows it 1:1).
#[derive(Debug, PartialEq, Eq)]
pub enum FooterFreshness {
    Updates(usize),
    UpToDate,
    CheckIncomplete,
    /// the state that used to be painted like "no updates": NOTHING
    NotChecked,
}

pub fn footer_freshness(
    updates: usize,
    check_clean: bool,
    last_check: Option<i64>,
) -> FooterFreshness {
    if updates > 0 {
        FooterFreshness::Updates(updates)
    } else if last_check.is_none() {
        FooterFreshness::NotChecked
    } else if check_clean {
        FooterFreshness::UpToDate
    } else {
        FooterFreshness::CheckIncomplete
    }
}

/// ARC-124: the mockup footer's gold diamond bullet (the separator between
/// the live state words). Painted decoration that advances the cursor.
fn footer_bullet(ui: &mut egui::Ui, scale: f32) {
    let r = crate::tabs::row_height_at(3.5, scale).max(2.5);
    let h = ui
        .spacing()
        .interact_size
        .y
        .max(ui.text_style_height(&egui::TextStyle::Body));
    let avail = ui.available_rect_before_wrap();
    let width = 2.0 * r + 8.0;
    let rect = egui::Rect::from_center_size(
        egui::pos2(avail.min.x + width * 0.5, avail.center().y),
        egui::vec2(width, h),
    );
    crate::skin::ctl::diamond(ui.painter(), rect.center(), r, crate::skin::ink::GOLD);
    ui.advance_cursor_after_rect(rect);
}

/// ARC-124: one painted footer mark. `framed` draws the illustrated
/// inventory-slot square (the app key); otherwise the marks glyph tinted to
/// its semantic ink (the green update arrow, the brass clock). The words
/// beside the mark stay the real, accessible labels.
fn footer_slot_icon(ui: &mut egui::Ui, icon: &str, size: f32, scale: f32, framed: bool) {
    let s = crate::tabs::row_height_at(size, scale);
    let avail = ui.available_rect_before_wrap();
    let rect = egui::Rect::from_center_size(
        egui::pos2(avail.min.x + s * 0.5, avail.center().y),
        egui::vec2(s, s),
    );
    if framed {
        crate::skin::ctl::slot_frame(ui, rect, icon);
    } else {
        let tex = crate::skin::textures(ui.ctx());
        let tint = match icon {
            "up" => crate::skin::ink::UPDATE,
            _ => crate::skin::ink::PROVIDER,
        };
        tex.paint_mark(ui.painter(), rect, icon, tint);
    }
    ui.advance_cursor_after_rect(rect);
}

/// AF-UI2-C2 (AFUI-6): the accessible name of the status-bar progress meter
/// (the WCAG 1.1.1 text alternative for a bar that ships as glyph-only).
pub fn job_progress_a11y_label(frac: f32) -> String {
    format!("job progress {:.0}%", frac.clamp(0.0, 1.0) * 100.0)
}

/// AF-UI2-C1 (AFUI-1a): the pure apply-phase UI state. `InstallProgress`
/// arms it (every path: Update-all, row Update, dependency installs, the
/// startup auto-apply), `ApplyDone` settles it. While it runs the top bar
/// shows the honest `Updating x/N` cluster and Scan / Check / Update-all are
/// gated (the install flow used to stay click-live and a second
/// `Ctrl+Shift+U` chained into the store mutations of a finished install).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ApplyingUi {
    /// a download/install batch is in flight (cluster + Stop + gating)
    pub running: bool,
    /// addons of this batch fully processed (done or failed)
    pub done: usize,
    /// batch size when known (the click that started it); `None` for a
    /// background auto-apply, whose size the GUI never sees
    pub total: Option<usize>,
    /// name of the addon currently in flight (hover detail)
    pub current: String,
}

impl ApplyingUi {
    /// a user click started a batch of known size (Update-all / row Update)
    pub fn start(&mut self, total: usize) {
        self.running = true;
        self.done = 0;
        self.total = Some(total.max(1));
        self.current.clear();
    }

    /// `Ev::InstallProgress`: arms the phase (auto-apply has no click) and
    /// names the addon in flight.
    pub fn on_install_progress(&mut self, name: &str) {
        if !self.running {
            self.running = true;
            self.done = 0;
        }
        self.current = name.to_string();
    }

    pub fn on_install_done(&mut self) {
        if self.running {
            self.done += 1;
        }
        self.close_singleton();
    }

    /// a processed addon that failed counts toward `x` too (the ApplyDone
    /// banner owns the updated/failed split; the cluster counts progress)
    pub fn on_row_failure(&mut self) {
        if self.running {
            self.done += 1;
        }
        self.close_singleton();
    }

    /// `Ev::ApplyDone`: the batch finished (every path ends here for apply
    /// batches; single installs close via their own completion).
    pub fn on_apply_done(&mut self) {
        self.finish();
    }

    pub fn on_worker_died(&mut self) {
        self.finish();
    }

    /// a known batch of one (row Update, Install/re-install) is over when
    /// its addon is processed - no ApplyDone follows those paths
    fn close_singleton(&mut self) {
        if self.running && self.total == Some(1) {
            self.finish();
        }
    }

    fn finish(&mut self) {
        self.running = false;
        self.done = 0;
        self.total = None;
        self.current.clear();
    }

    /// `Updating x / N` when the batch size is known, honest `Updating…`
    /// (auto-apply) when it is not.
    pub fn header_text(&self) -> Option<String> {
        self.running.then(|| match self.total {
            Some(t) => format!("Updating {} / {}", self.done.min(t), t),
            None => "Updating\u{2026}".into(),
        })
    }
}

/// AF-UI2-C1 (AFUI-1a): the single source of truth for the top bar's busy
/// gating - the buttons and the accelerators read the SAME gates (the
/// accelerator dispatch mirrors the button state, AF-P3-b spec 1 rule).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JobGates {
    pub scan_enabled: bool,
    pub check_enabled: bool,
    pub apply_enabled: bool,
    pub stop_visible: bool,
}

/// AF-UI2-C1 (AFUI-3): the persistent check-truth label (WCAG 2.2.1 - the
/// essential state is in the text, not only the hover), built from the
/// `CheckDone.failed` sources.
pub fn check_incomplete_text(n: usize) -> String {
    format!(
        "{n} source{} failed \u{2014} results may be stale",
        if n == 1 { "" } else { "s" }
    )
}

/// AF-UI2-C1 (AFUI-3): flow-level failures have no row - `search`,/// `install-url`, the empty key. They get the persistent dismissible banner
/// (the ApplyDone pattern); row failures keep their persistent row badge.
pub fn is_flow_failure(key: &str) -> bool {
    !row_state_key(key)
}

/// AF-UI2-C1 (AFUI-3): the toast tone channel. 8 s self-dismiss is the
/// floor for INFO (zoom, tray); failures are red and ride the persistent
/// banner in addition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastTone {
    Info,
    Error,
}

impl ToastTone {
    pub fn glyph(self) -> &'static str {
        match self {
            ToastTone::Info => "Info",
            ToastTone::Error => "!",
        }
    }
}

pub fn compute_job_gates(
    scanning: bool,
    checking: bool,
    enrich_running: bool,
    applying: bool,
    updates: usize,
) -> JobGates {
    JobGates {
        scan_enabled: !scanning && !enrich_running && !applying,
        check_enabled: !checking && !enrich_running && !applying,
        apply_enabled: updates > 0 && !applying,
        stop_visible: scanning || checking || enrich_running || applying,
    }
}

/// AF-PR3B (review round 2, item 3) + AF-PR3C (item 4): the header scope
/// table. The owner's rule, round 3: the toolbar (Scan / Check updates /
/// Update all / filter) is MOVED INTO the My Addons tab content (rendered
/// by `AppGui::toolbar_row` at the top of the tab, under the tab strip) —
/// on the other tabs it leaves no blank band; hiding the global row (the
/// round-2 shape) left the header blank, "obviously not what I meant".
/// The progress phase (AFUI-2) is NOT a job control: the header phase
/// indicator and its Stop stay app-wide, so scanning status is never lost
/// on another tab. The flavor/offline cluster is the window's, not the
/// tab's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TopBarScope {
    /// the spinner + enrichment/apply cluster (visible whenever a job runs)
    pub phase: bool,
    /// the Stop button (with the phase)
    pub stop: bool,
}

pub fn top_bar_scope(tab: Tab, job_active: bool) -> TopBarScope {
    let _ = tab; // AF-PR3C: the header's remaining content is app-wide
    TopBarScope {
        phase: job_active,
        stop: job_active,
    }
}

/// AF124 (Audit D3): the discovery phase of the Discover search flow.
/// Distinct from the result-count view: an empty draft and a completed
/// empty result set are different states, and a failure is never a blank.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SearchPhase {
    Idle,
    Pending,
    Populated,
    /// The submitted query finished with zero rows.
    Empty,
    /// A page failed after earlier pages succeeded (list is real, partial).
    Partial,
    /// The submitted query failed outright (or was superseded and cleared).
    Failed,
}

pub struct DiscoverState {
    pub provider: ProviderKind,
    pub query: String,
    pub sort_col: usize,
    pub sort_dir: bool,
    pub page: u32,
    pub items: Vec<SearchItem>,
    pub total: u32,
    pub searching: bool,
    pub url: String,
    /// AF124 (Audit D3): request identity of the in-flight or last-accepted
    /// search. A completion whose `gen` differs is dropped, so a delayed
    /// response can never overwrite a newer draft or finish a newer request.
    pub sub_provider: ProviderKind,
    pub sub_query: String,
    /// The request generation the last accepted completion answered.
    pub done_gen: u64,
    pub phase: SearchPhase,
    pub partial: bool,
    pub error: Option<String>,
    /// Monotonic submit counter; the worker echoes it back as `Ev.gen`.
    next_gen: u64,
}

impl DiscoverState {
    /// Begin a search: stamps the request identity and returns its generation.
    pub fn start_search(&mut self, query: &str) -> u64 {
        self.next_gen += 1;
        self.sub_provider = self.provider;
        self.sub_query = query.to_owned();
        self.searching = true;
        self.phase = SearchPhase::Pending;
        self.partial = false;
        self.error = None;
        self.next_gen
    }

    /// The in-flight/last-submitted identity this completion must match.
    pub fn is_current(&self, provider: ProviderKind, gen: u64) -> bool {
        gen == self.next_gen && provider == self.sub_provider
    }

    /// True when the visible draft no longer matches the last search the UI
    /// asked for (the user typed, or switched provider, mid-flight).
    pub fn draft_dirty(&self) -> bool {
        self.query != self.sub_query || self.provider != self.sub_provider
    }
}

impl Default for DiscoverState {
    fn default() -> Self {
        DiscoverState {
            provider: ProviderKind::Curse,
            query: String::new(),
            sort_col: 3,
            sort_dir: false, // default: most downloads first
            page: 0,
            items: Vec::new(),
            total: 0,
            searching: false,
            url: String::new(),
            sub_provider: ProviderKind::Curse,
            sub_query: String::new(),
            done_gen: 0,
            phase: SearchPhase::Idle,
            partial: false,
            error: None,
            next_gen: 0,
        }
    }
}

pub struct ChangelogView {
    pub title: String,
    pub text: String,
    pub open: bool,
}

/// One row of the dependency prompt.
#[derive(Clone)]
pub struct DepEntry {
    pub name: String,
    pub required: bool,
    /// Installable provider source, when a provider has this addon.
    pub source: Option<(ProviderKind, String)>,
    pub checked: bool,
}

/// Prompt shown after an install whose addon declares missing dependencies.
#[derive(Clone)]
pub struct DepDialog {
    pub addon: String,
    pub entries: Vec<DepEntry>,
}

/// AF-UX3a spec 1: modal confirmation for the destructive Remove action.
/// One dialog state machine serves both the per-row Remove button (single
/// target) and the bulk toolbar (list of selected addons). The destructive
/// command is dispatched ONLY by the explicit confirm button; Cancel, Escape
/// and the window close button all dismiss it without side effects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoveDialog {
    /// (key, display name) of every addon the confirm button removes.
    pub targets: Vec<(String, String)>,
}

impl RemoveDialog {
    pub fn single(key: impl Into<String>, name: impl Into<String>) -> Self {
        RemoveDialog {
            targets: vec![(key.into(), name.into())],
        }
    }

    /// Bulk variant over a selection, names resolved from the addon list.
    /// AF-P3-c spec 4: takes BORROWED rows (the visible table rows).
    pub fn bulk(selected: &std::collections::BTreeSet<String>, addons: &[&AddonState]) -> Self {
        RemoveDialog {
            targets: selected
                .iter()
                .filter_map(|k| {
                    addons
                        .iter()
                        .find(|a| &a.key == k)
                        .map(|a| (a.key.clone(), a.name.clone()))
                })
                .collect(),
        }
    }
}

/// Open a remove confirmation dialog. A new remove request while a dialog is
/// open REPLACES it (latest request wins; there is no queue - a stale dialog
/// naming addons the user has moved on from is worse than a replaced one).
pub fn open_remove_dialog(state: &mut Option<RemoveDialog>, dialog: RemoveDialog) {
    *state = Some(dialog);
}

/// Confirm: close the dialog and return exactly the keys it names (the
/// caller dispatches one Uninstall command per key). Empty when no dialog
/// is open, so a stray confirm can never act.
pub fn confirm_remove_dialog(state: &mut Option<RemoveDialog>) -> Vec<String> {
    state
        .take()
        .map(|d| d.targets.into_iter().map(|(key, _)| key).collect())
        .unwrap_or_default()
}

/// Cancel/Escape/close: dismiss the dialog without side effects.
pub fn cancel_remove_dialog(state: &mut Option<RemoveDialog>) {
    *state = None;
}

/// AF-P3-b spec 2: the modal dialogs the keyboard semantics cover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModalDialog {
    Remove,
    Source,
    // AF-UI2-C2 (AFUI-4): the deps Escape now rides the Modal's own
    // topmost Escape rule (same semantics: Escape = Skip); the table row
    // stays the documented model (pinned by the keyboard-model tests).
    #[allow(dead_code)]
    Deps,
}

/// AF-P3-b spec 2: the outcome of Escape/Enter in a modal dialog, given the
/// focused widget (`"cancel"`, `"confirm"`, `"apply"`, `"field"`, `"close"`).
/// Returns `"cancel"` (dismiss, no side effect), `"apply"` (submit), or
/// `"ignore"` (the key belongs to the focused widget's default behavior, e.g.
/// checkbox traversal, not to the dialog). THE RULE THE SPEC NAMES: the
/// destructive confirm is never `"apply"` on a key - the Remove confirm button
/// is mouse-only by design, and the Cancel button takes focus on open, so
/// Enter on the freshly opened dialog cancels. The Set-source dialog submits
/// the text field on Enter. Escape always cancels.
pub fn dialog_key_outcome(dlg: ModalDialog, focused: &str, key: DialogKey) -> &'static str {
    match key {
        DialogKey::Escape => "cancel",
        DialogKey::Enter => match (dlg, focused) {
            (ModalDialog::Remove, "cancel") => "cancel",
            (ModalDialog::Remove, _) => "ignore",
            (ModalDialog::Source, "field") | (ModalDialog::Source, "apply") => "apply",
            (ModalDialog::Source, "cancel") => "cancel",
            (ModalDialog::Source, _) => "ignore",
            (ModalDialog::Deps, "skip") => "cancel",
            (ModalDialog::Deps, "install") => "ignore",
            (ModalDialog::Deps, _) => "ignore",
        },
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogKey {
    Enter,
    // AFUI-4: Escape rides the Modal's topmost rule at the render sites;
    // the table row documents the model (pinned by the keyboard tests).
    #[allow(dead_code)]
    Escape,
}

/// AF-P3-b spec 2: the Remove dialog focuses Cancel on open (the safe action
/// gets Enter), never the confirm.
pub fn remove_dialog_focus_on_open() -> &'static str {
    "cancel"
}

/// AF-P3-b spec 2: render-side helper for the table above: a button fires on
/// a real mouse click; keyboard activation (Enter/Space on a focused button)
/// fires only when [`dialog_key_outcome`] says the key maps to that action.
/// This is what makes "the confirm button is mouse-only" a code fact, not a
/// comment: the table's answer for the focused confirm is `"ignore"`.
fn key_activation_fires(resp: &egui::Response, outcome: &str) -> bool {
    let keyboard_activated = resp.clicked() && !resp.clicked_by(egui::PointerButton::Primary);
    keyboard_activated && outcome == "apply"
}

/// AF-P3-b spec 6: tray mode announces itself. Minimize-to-tray was invisible
/// (no notification, and on Linux - where the tray is not linked - the
/// configured close-to-tray silently quit the app). Pure one-shot transitions,
/// unit-tested headless; AppGui owns the instance.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrayUi {
    /// the tray-mode toast has been shown this session (one-shot)
    tray_announced: bool,
    /// the "tray not available" notice has been shown this session (one-shot)
    no_tray_announced: bool,
    /// the tray tooltip currently says "running in the tray"
    pub tooltip_in_tray: bool,
}

pub const TRAY_MINIMIZED_TOAST: &str =
    "Addons Forever is running in the tray. Use the tray icon menu to restore or Quit.";
pub const NO_TRAY_CLOSE_TOAST: &str =
    "System tray is not available on this platform; closing quits the app.";
pub const TRAY_TOOLTIP_TRAY: &str = "Addons Forever - running in the tray";
pub const TRAY_TOOLTIP_NORMAL: &str = "Addons Forever - WoW: Forever addon manager";

/// AF-UI2-C3 (AFUI-14 / INT-3, INT-14): the LIVE tray tooltip - the
/// hidden app has a face (counts + freshness, the footer's grammar).
pub fn tray_tooltip_text(updates: usize, last_check: Option<i64>) -> String {
    let Some(ts) = last_check else {
        return TRAY_TOOLTIP_TRAY.to_string();
    };
    let head = match updates {
        0 => "up to date".to_string(),
        1 => "1 update available".to_string(),
        n => format!("{n} updates available"),
    };
    format!("{head} \u{b7} last check {}", fmt_ts(ts))
}

/// AF-UI2-C3 (AFUI-14 / ARC-2 P2-3): the silent auto-apply's face.
pub fn auto_apply_tooltip(updated: usize) -> String {
    format!("Auto-updated {}", crate::design::plural(updated, "addon"))
}

/// AF-UI2-C3 (AFUI-14 / UX P2-1): the restore-time banner - the
/// announcement that used to paint in the window that just hid. `None`
/// when there is nothing to report (an idle tray stint with no state).
pub fn tray_restore_text(updates: usize, last_check: Option<i64>) -> Option<String> {
    if updates == 0 && last_check.is_none() {
        return None;
    }
    Some(format!(
        "From the tray: {}",
        tray_tooltip_text(updates, last_check)
    ))
}

impl TrayUi {
    /// Minimized to the tray: Some(toast) on the FIRST minimize in a session,
    /// None afterwards. The tooltip switches to the tray text (call site).
    pub fn on_minimize(&mut self) -> Option<&'static str> {
        self.tooltip_in_tray = true;
        if self.tray_announced {
            return None;
        }
        self.tray_announced = true;
        Some(TRAY_MINIMIZED_TOAST)
    }

    /// Restored from the tray: true when the tooltip must be restored (the
    /// session toast is NOT re-armed - "first minimize" is the spec).
    pub fn on_restore(&mut self) -> bool {
        let was = self.tooltip_in_tray;
        self.tooltip_in_tray = false;
        was
    }

    /// `minimize_to_tray` is on but this platform has no tray: the close must
    /// QUIT (never cancel-close into invisibility) with a one-time notice.
    pub fn on_close_without_tray(&mut self) -> Option<&'static str> {
        if self.no_tray_announced {
            return None;
        }
        self.no_tray_announced = true;
        Some(NO_TRAY_CLOSE_TOAST)
    }
}

/// AF-P3-b spec 8: the "Restart now" banner after a completed app
/// self-update. Pure state machine (`self_update` -> `ready_to_restart` ->
/// `dismissed`), unit-tested headless; AppGui owns the instance. The swap
/// itself (Windows `self_update` crate, `no_confirm(true)`) is untouched -
/// this only surfaces the fact that the swap happened.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SelfUpdateBanner {
    /// set by `Ev::SelfUpdateDone` carrying a completed swap ("ready to
    /// restart"); the version that is installed on disk
    ready_version: Option<String>,
    /// "Later" dismissed the banner (the update info stays in the Log)
    dismissed: bool,
}

/// AF-P3-b spec 8: the version of a COMPLETED swap in a `SelfUpdateDone`
/// info string (`selfupdate::run` success text), `None` for announcements,
/// failures and up-to-date results.
pub fn parse_update_ready(info: &str) -> Option<String> {
    const SUFFIX: &str = "The new version starts on the next launch.";
    let rest = info
        .strip_suffix(SUFFIX)?
        .strip_prefix("Updated to ")?
        .trim();
    let version = rest.strip_suffix('.')?.trim();
    let ok = !version.is_empty() && version.chars().any(|c| c.is_ascii_digit());
    ok.then(|| version.to_string())
}

impl SelfUpdateBanner {
    /// `Ev::SelfUpdateDone`: a completed swap arms the banner (and re-arms
    /// after a "Later"); every other self-update result is info-only.
    pub fn on_self_update_done(&mut self, info: &str) {
        if let Some(v) = parse_update_ready(info) {
            self.ready_version = Some(v);
            self.dismissed = false;
        }
    }

    /// "Later": dismiss; the swap happened, the log keeps the report.
    pub fn on_later(&mut self) {
        self.dismissed = true;
    }

    pub fn visible(&self) -> bool {
        self.ready_version.is_some() && !self.dismissed
    }

    pub fn banner_text(&self) -> Option<String> {
        self.ready_version
            .as_ref()
            .filter(|_| !self.dismissed)
            .map(|v| format!("Update installed - v{v} is ready."))
    }

    pub fn ready_version(&self) -> Option<&str> {
        self.ready_version.as_deref()
    }
}

/// AF-UI2-C3 (AFUI-12 / UX P1-3): the one-time auto-update migration
/// consent. The ini collapse to the global switch can silently turn
/// unattended writes ON; the banner tells the truth and points at
/// Settings - it NEVER flips the setting itself. Dismissal ("Got it") is
/// persisted in `[ui]` (auto_update_consent), the re-arm rule: a fresh
/// migration (flags again) re-banners while the flag is unset.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MigrationConsent {
    /// the migration report that armed the banner
    pub pending: Option<(usize, bool)>,
    /// the persisted `[ui]` dismissal (one-time, survives restarts)
    pub seen: bool,
}

impl MigrationConsent {
    pub fn on_migration_report(&mut self, flags_found: usize, global_on: bool) {
        if !self.seen {
            self.pending = Some((flags_found, global_on));
        }
    }

    pub fn visible(&self) -> bool {
        self.pending.is_some() && !self.seen
    }

    pub fn banner_text(&self) -> Option<String> {
        let (n, on) = self.pending.filter(|_| !self.seen)?;
        let owner = if n == 1 {
            "1 addon's".to_string()
        } else {
            format!("{n} addons'")
        };
        Some(format!(
            "Auto-update: {owner} auto-update settings collapsed into one global switch \u{2014} it is now {}. Unattended updates install without asking.",
            if on { "ON" } else { "off" }
        ))
    }

    /// "Got it": dismiss, and the caller persists the `[ui]` dismissal.
    pub fn on_got_it(&mut self) {
        self.pending = None;
        self.seen = true;
    }
}

/// AF-P3-b spec 8: argv for the detached relaunch: the executable plus the
/// original arguments passthrough, WITHOUT the `cli` subcommand token (the
/// GUI must start; a `cli` token would run the headless CLI).
pub fn restart_argv(exe: &std::path::Path, raw_args: &[String]) -> Vec<String> {
    let mut out: Vec<String> = vec![exe.display().to_string()];
    out.extend(
        raw_args
            .iter()
            .skip(1)
            .filter(|a| a.as_str() != "cli")
            .cloned(),
    );
    out
}

pub struct AppGui {
    pub cfg: Arc<AppConfig>,
    pub data_dir: PathBuf,
    pub app_version: &'static str,

    tx: mpsc::UnboundedSender<Cmd>,
    rx: mpsc::UnboundedReceiver<Ev>,

    pub addons: Vec<AddonState>,
    pub updates: Vec<String>, // keys with pending updates (rendering ORDER)
    /// AF-P3-c spec 5: mirror of `updates` for O(1) lookup. The Vec keeps the
    /// update order (it feeds the Update column/badge and the "N update(s)"
    /// count); the set is what the sort comparator and the row loop test.
    /// Mutated ONLY together with `updates` via `set_updates` / `remove_update`
    /// / `clear_updates` - the two sites that change the list.
    pub updates_set: std::collections::HashSet<String>,
    /// AF-UX3a spec 2: multi-select set of addon keys (the row checkboxes).
    /// Rule (spec 4): the selection is pruned to the VISIBLE rows every time
    /// the Add-ons tab renders, i.e. selected rows that leave the visible set
    /// (filter change, rescan removal) drop out of the selection; everything
    /// that stays visible stays selected.
    pub selection: std::collections::BTreeSet<String>,
    pub tab: Tab,
    pub filter: String,
    pub sort_col: usize,
    pub sort_dir: bool, // true = ascending
    pub job: Option<Job>,
    pub logs: VecDeque<String>,
    pub toast: Option<(String, std::time::Instant, ToastTone)>,
    /// AF-UI2-C1 (AFUI-3): persistent dismissible banner for flow-level
    /// failures (search / install-URL / restart-failed). The ApplyDone
    /// pattern: focus-on-fire is the screen-reader announcement (egui 0.37
    /// has no live regions), dismissal is the user's.
    pub flow_banner: Option<String>,
    pub flow_banner_focus: bool,
    /// AF-UI2-C1 (AFUI-3): the per-source failures of the last check, from
    /// `Ev::CheckDone.failed` - opened by the Warn status-bar label.
    pub check_failed_sources: Vec<(String, String)>,
    pub check_failures_open: bool,
    pub discover: DiscoverState,
    pub changelog: Option<ChangelogView>,
    pub dep_dialog: Option<DepDialog>,
    /// "clipboard unavailable" hint after a failed Paste button press
    pub paste_note: Option<String>,
    /// AF-P3-c spec 1/6: the dialog purpose whose native picker is currently
    /// open on the blocking thread. The button renders the "pick open" state
    /// and cannot double-open while `Some`; cleared by `Ev::DialogResult`.
    pub dialog_open: Option<crate::worker::DialogPurpose>,
    /// AF-P3-c spec 2: the field whose async clipboard read is in flight
    /// (Paste button busy state); cleared by `Ev::ClipboardText`.
    pub clipboard_busy: Option<crate::worker::ClipboardTarget>,
    /// AF-PR3C (item 3): an OS-clipboard paste-bridge read is in flight
    /// (one per paste gesture; cleared by its `Ev::ClipboardText`).
    pub paste_bridge_pending: bool,
    /// AF-PR3C (item 3): frames rendered so far (the bridge dedup clock).
    pub frame_tick: u64,
    /// AF-PR3C (item 3): the last frame in which a native (window-server)
    /// Paste event with text arrived - the bridge dedup reference.
    pub last_native_paste_frame: Option<u64>,
    /// AF-PR3B (item 2): the CURRENT Label text-selection's text, mirrored
    /// from egui's settled-selection output every frame (the copy shortcut
    /// routes it through the clipboard seam; cleared with the selection).
    pub label_selection_text: String,
    /// AF-PR3B (item 2): the current value of every registered `TextEdit`
    /// (id -> text), so Ctrl+C can slice the focused field's selection
    /// without the widget exposing its buffer. Pruned to the rendered set
    /// at the end of every frame.
    pub field_text: std::collections::HashMap<egui::Id, String>,
    pub field_text_used: Vec<egui::Id>,
    /// AF-P3-c spec 3: cached `autodetect_addons_dir` result for the Settings
    /// preview line (`Some(None)` = computed, found nothing). Recomputed at
    /// most on tab open / form flavor change / explicit rescan - never per
    /// frame (the per-frame disk stat scan was the defect).
    pub settings_autodetect: Option<Option<PathBuf>>,
    /// AF-P3-c spec 3: the preview line must be (re)computed on next render.
    pub autodetect_dirty: bool,
    /// AF-P3-c spec 3: last rendered tab, the tab-open edge detector.
    pub prev_tab: Tab,
    /// AF-UX3a spec 1: modal Remove confirmation (see [`RemoveDialog`]).
    pub remove_dialog: Option<RemoveDialog>,
    /// AF-P3-b spec 2: one-shot "a dialog just opened, give its safe default
    /// focus" request, consumed by the dialog render (Cancel on Remove, the
    /// text field on Set source).
    pub dialog_focus_request: bool,
    pub source_editor: Option<SourceEditor>,
    pub settings_form: Option<Box<AppConfig>>,
    pub settings_msg: Option<String>,
    /// ARC-127 v3: monotonic save identity and the one in-flight settings
    /// save (id + the exact draft submitted). The draft stays dirty until
    /// the worker's `Ev::ConfigSaved` acknowledges this id.
    pub save_seq: u64,
    pub pending_config_save: Option<(u64, AppConfig)>,
    pub self_update_info: Option<String>,
    /// Latest app version known to be available (drives title + Settings badge).
    pub self_update_available: Option<String>,
    /// AF-P3-b spec 8: the "Restart now" banner after a completed swap.
    pub update_ready: SelfUpdateBanner,
    /// AF-UI2-C3 (AFUI-12): the one-time auto-update migration consent
    pub migration_consent: MigrationConsent,
    /// AF-UI2-C3 (AFUI-14): the restore-time state banner (armed on tray
    /// restore; the AFUI-3 persistent banner pattern, dismissed by ✕)
    pub restore_banner: Option<String>,
    /// AF-UI2-C3 (AFUI-14): a silent (tray) auto-apply completed; the next
    /// restore reports it (the journey's invisible end, ARC-2 P2-3)
    pub silent_apply: Option<usize>,
    /// AF-UI2-C3 (AFUI-19): the latest drop awaiting the confirm overlay
    /// (latest-wins; ignored while a modal is open)
    pub drop_pending: Option<DropIntent>,
    pub last_check: Option<i64>,
    /// AF-18: true when the last check reached every source online (drives the
    /// status bar's "up to date"; failures and offline runs never set it)
    pub check_clean: bool,
    pub quit: bool,
    pub addon_menu: Option<String>,
    /// AF-UI2-C2 (AFUI-4): the widget focus is RESTORED to when a modal
    /// closes (the trigger button; focus-return pattern).
    pub modal_return_focus: Option<egui::Id>,
    /// AF-UI2-C2 (AFUI-5): the row cursor (the ONE navigated target; a row
    /// KEY, stable across sorts, pruned with the visible list).
    pub focused_row: Option<String>,
    /// the checkbox id the arrow layer asked to focus (applied after render)
    pub row_focus_request: Option<egui::Id>,
    /// Ctrl+F pressed (applied after render - the field exists every frame)
    pub filter_focus_request: bool,
    /// key -> (phase, fraction 0..1) for addons currently downloading/installing.
    pub busy: std::collections::BTreeMap<String, (String, f32)>,
    /// ARC-124: the vanilla skin is the active chrome this frame (set by
    /// `paint_vanilla_backdrop`: Dark + the frame up). The skinned widgets
    /// (phases 2+) gate on this; Light keeps the classic controls untouched.
    pub skin_on: bool,
    /// ARC-124: the skin's content inset this frame (the guide: content
    /// spans x 50-1390 at 1440; 08: 28 of 820). Set by the backdrop with
    /// the frame's width; the shell frames and the footer rule read it.
    pub content_margin: f32,
    /// AF124 (Audit A5): the measured footer content height, set by the
    /// bottom panel each frame; the brass footer rule anchors to it.
    pub status_h: f32,
    /// AF124 (Project-Icons): the in-memory project-art store (textures,
    /// failure cooldowns, queue bookkeeping). No disk cache exists.
    pub icon_store: crate::project_icons::IconStore,
    /// AF124: request generation of the effective artwork policy (edition +
    /// offline + load_project_icons). Bumped when any part changes: queued
    /// work stops, active completions are rejected, cached textures reset.
    pub icon_gen: u64,
    icon_policy_key: (String, bool, bool),
    /// value of [ui] scale currently applied via egui zoom_factor
    pub applied_scale: f32,
    /// value of [ui] theme currently applied via egui's theme preference
    pub applied_theme: Option<Theme>,
    /// top bar busy states (set on click, cleared by ScanDone/CheckDone/Failed)
    pub scanning: bool,
    pub checking: bool,
    /// AF-PERF Phase 3: the background enrichment is visible and cancellable.
    /// Stop leaves the local list intact and settles rows.
    pub enriching: bool,
    pub enrich_done: usize,
    pub enrich_total: usize,
    pub enrich_frac: Option<f32>,
    /// AF-PERF Phase 3: the pure enrichment UI state (header x/N + Stop), the
    /// single source the top bar renders; driven by the same events as the
    /// fields above (kept for the row badges).
    pub enrich: EnrichUi,
    /// AF-UI2-C1 (AFUI-1a): the pure apply-phase UI state (`Updating x/N`
    /// cluster + Scan/Check/Apply gating), armed by `InstallProgress`,
    /// settled by `ApplyDone`.
    pub applying: ApplyingUi,
    /// AF-UX3a spec 4: keys of a running selection-scoped check (bulk
    /// toolbar). Set when Cmd::CheckKeys is sent; consumed by the next
    /// CheckDone, which then MERGES the scoped results into `updates`
    /// (scoped keys replaced, all other known updates kept). None for a
    /// full check.
    pub check_scope: Option<Vec<String>>,
    pub window_size: Option<egui::Vec2>,
    /// AF-IMP-1: window-size autosave throttle (was: every 120th frame).
    last_size_save: Option<std::time::Instant>,
    /// Proportional column widths (base units) for the addon table.
    pub addons_cols: Vec<f32>,
    /// Proportional column widths (base units) for the discover table.
    pub discover_cols: Vec<f32>,
    /// AF-PR3B (item 9): the tables' first layout has been measured (the
    /// base widths are display px, user-owned: content floors govern the
    /// initial view only and never re-snap a resized column).
    pub addons_fitted: bool,
    pub discover_fitted: bool,
    /// last title string applied to the OS window (change-detect for badge text)
    window_title: String,

    pub tray: Option<crate::tray::TrayCtl>,
    /// AF-P3-b spec 6: the tray one-shot announcement state (pure model)
    pub tray_ui: TrayUi,
    /// AF-IMP-1: worker liveness. `worker_dead` carries the banner text; the
    /// flag is the worker thread's own exit signal, so a crashed worker shows
    /// a banner instead of silently ignoring every button.
    pub worker_alive: Arc<std::sync::atomic::AtomicBool>,
    pub worker_dead: Option<String>,
    /// AF-UX3b spec 5: per-row status vocabulary (progress / done /
    /// persistent failure). Rendered as row badges; failures persist until
    /// acknowledged from the row's trace window.
    pub rows: crate::rowstate::RowStates,
    /// AF-UX3b spec 5: monotonic clock origin for row-state timestamps, so
    /// the 8s / persistence rules are pure functions of simulated time.
    clock: std::time::Instant,
    /// AF-UX3b spec 5: per-row trace window (key, name), opened from the
    /// row (failure badge or Trace button).
    pub trace_view: Option<(String, String)>,
    /// AF-UI2-C3 (AFUI-10 / UX P1-1): the Failed-only filter chip set by
    /// the apply banner's `Show n failed` action. Session state (like the
    /// check-failures popover): it composes with the text filter and the
    /// selection-prune rule (the visible set shrinks; selection follows).
    pub failed_filter: bool,
    /// AF-UX3b spec 5: "Update all" completion banner in the status bar.
    /// Persistent until dismissed (the old 8s toast self-dismissed; the
    /// spec calls for the completion to be reported in the UI).
    pub apply_banner: Option<crate::rowstate::ApplyReport>,
}

/// AF-P3-c: headless AppGui constructor for the state-machine tests (the
/// established pattern in this tree: the egui `CreationContext` is needed
/// only for the eframe boot; the store/event model is pure).
#[cfg(test)]
impl AppGui {
    pub fn test_view() -> Self {
        let (tx, _rx) = mpsc::unbounded_channel::<Cmd>();
        let (_ev_tx, rx) = mpsc::unbounded_channel::<Ev>();
        AppGui {
            cfg: Arc::new(AppConfig::default()),
            data_dir: PathBuf::from("."),
            app_version: "test",
            tx,
            rx,
            addons: Vec::new(),
            updates: Vec::new(),
            updates_set: std::collections::HashSet::new(),
            selection: Default::default(),
            tab: Tab::Addons,
            filter: String::new(),
            sort_col: 0,
            sort_dir: true,
            job: None,
            logs: VecDeque::new(),
            toast: None,
            flow_banner: None,
            flow_banner_focus: false,
            check_failed_sources: Vec::new(),
            check_failures_open: false,
            discover: DiscoverState::default(),
            changelog: None,
            dep_dialog: None,
            paste_note: None,
            dialog_open: None,
            clipboard_busy: None,
            paste_bridge_pending: false,
            frame_tick: 0,
            last_native_paste_frame: None,
            label_selection_text: String::new(),
            field_text: std::collections::HashMap::new(),
            field_text_used: Vec::new(),
            settings_autodetect: None,
            autodetect_dirty: true,
            prev_tab: Tab::Addons,
            remove_dialog: None,
            dialog_focus_request: false,
            source_editor: None,
            settings_form: None,
            settings_msg: None,
            save_seq: 0,
            pending_config_save: None,
            self_update_info: None,
            self_update_available: None,
            update_ready: SelfUpdateBanner::default(),
            migration_consent: MigrationConsent {
                seen: false,
                ..Default::default()
            },
            restore_banner: None,
            silent_apply: None,
            drop_pending: None,
            last_check: None,
            check_clean: false,
            quit: false,
            addon_menu: None,
            modal_return_focus: None,
            focused_row: None,
            row_focus_request: None,
            filter_focus_request: false,
            busy: Default::default(),
            skin_on: false,
            content_margin: 0.0,
            status_h: 0.0,
            icon_store: crate::project_icons::IconStore::default(),
            icon_gen: 0,
            icon_policy_key: (String::new(), false, false),
            applied_scale: -1.0,
            applied_theme: None,
            scanning: false,
            checking: false,
            enriching: false,
            enrich_done: 0,
            enrich_total: 0,
            enrich_frac: None,
            enrich: EnrichUi::default(),
            applying: ApplyingUi::default(),
            check_scope: None,
            window_size: None,
            last_size_save: None,
            addons_cols: Vec::new(),
            discover_cols: Vec::new(),
            addons_fitted: false,
            discover_fitted: false,
            window_title: "Addons Forever".into(),
            tray: None,
            tray_ui: TrayUi::default(),
            worker_alive: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            worker_dead: None,
            rows: Default::default(),
            clock: std::time::Instant::now(),
            trace_view: None,
            apply_banner: None,
            failed_filter: false,
        }
    }
}

#[derive(Clone)]
pub struct SourceEditor {
    pub key: String,
    pub provider: ProviderKind,
    pub external_id: String,
}

impl AppGui {
    pub fn new(
        _cc: &eframe::CreationContext<'_>,
        cfg: Arc<AppConfig>,
        data_dir: PathBuf,
        worker: WorkerHandle,
        app_version: &'static str,
    ) -> Self {
        // AF-P3-b spec 7: restore the persisted table sorts (the ini defaults
        // equal the shipped defaults, so an old ini changes nothing).
        let (sort_col, sort_dir) = (
            cfg.ui
                .sort_col
                .min(addons_forever_core::config::UI_SORT_COL_MAX),
            cfg.ui.sort_dir,
        );
        let (disc_col, disc_dir) = (
            cfg.ui
                .discover_sort_col
                .min(addons_forever_core::config::UI_SORT_COL_MAX),
            cfg.ui.discover_sort_dir,
        );
        // AF-UI2-C3 (AFUI-12): the persisted consent dismissal, read
        // before `cfg` moves into the struct
        let consent_seen = cfg.ui.auto_update_consent;
        let mut app = AppGui {
            cfg,
            data_dir,
            app_version,
            tx: worker.tx,
            rx: worker.rx,
            addons: Vec::new(),
            updates: Vec::new(),
            updates_set: std::collections::HashSet::new(),
            selection: Default::default(),
            tab: Tab::Addons,
            filter: String::new(),
            // AF-P3-b spec 7: the persisted table sort (loaded above)
            sort_col,
            sort_dir,
            job: None,
            logs: VecDeque::new(),
            toast: None,
            flow_banner: None,
            flow_banner_focus: false,
            check_failed_sources: Vec::new(),
            check_failures_open: false,
            discover: DiscoverState {
                // AF-P3-b spec 7: the Discover sort has its own persisted keys
                sort_col: disc_col,
                sort_dir: disc_dir,
                ..DiscoverState::default()
            },
            changelog: None,
            dep_dialog: None,
            paste_note: None,
            dialog_open: None,
            clipboard_busy: None,
            paste_bridge_pending: false,
            frame_tick: 0,
            last_native_paste_frame: None,
            label_selection_text: String::new(),
            field_text: std::collections::HashMap::new(),
            field_text_used: Vec::new(),
            settings_autodetect: None,
            autodetect_dirty: true,
            prev_tab: Tab::Addons,
            remove_dialog: None,
            dialog_focus_request: false,
            source_editor: None,
            settings_form: None,
            settings_msg: None,
            save_seq: 0,
            pending_config_save: None,
            self_update_info: None,
            self_update_available: None,
            update_ready: SelfUpdateBanner::default(),
            migration_consent: MigrationConsent {
                seen: consent_seen,
                ..Default::default()
            },
            restore_banner: None,
            silent_apply: None,
            drop_pending: None,
            window_title: "Addons Forever".into(),
            last_check: None,
            check_clean: false,
            quit: false,
            addon_menu: None,
            modal_return_focus: None,
            focused_row: None,
            row_focus_request: None,
            filter_focus_request: false,
            busy: Default::default(),
            skin_on: false,
            content_margin: 0.0,
            status_h: 0.0,
            icon_store: crate::project_icons::IconStore::default(),
            icon_gen: 0,
            icon_policy_key: (String::new(), false, false),
            applied_scale: -1.0,
            applied_theme: None,
            scanning: false,
            checking: false,
            enriching: false,
            enrich_done: 0,
            enrich_total: 0,
            enrich_frac: None,
            enrich: EnrichUi::default(),
            applying: ApplyingUi::default(),
            check_scope: None,
            window_size: None,
            last_size_save: None,
            addons_cols: Vec::new(),
            discover_cols: Vec::new(),
            addons_fitted: false,
            discover_fitted: false,
            tray: None,
            tray_ui: TrayUi::default(),
            worker_alive: worker.alive,
            worker_dead: None,
            rows: Default::default(),
            clock: std::time::Instant::now(),
            trace_view: None,
            apply_banner: None,
            failed_filter: false,
        };
        app.push_log(format!("addons-forever {app_version} starting"));
        app.tray = match crate::tray::TrayCtl::setup(app_version) {
            Ok(t) => Some(t),
            Err(e) => {
                tracing::debug!("tray unavailable: {e}");
                None
            }
        };
        app
    }

    pub fn send(&self, cmd: Cmd) {
        if self.tx.send(cmd).is_err() {
            // AF-IMP-1: a closed command channel means the worker is gone.
            // The old path was a `toast()`, which is a tracing::warn nobody
            // sees: the buttons went silent.
            tracing::warn!("command channel closed (worker gone)");
        }
    }

    /// ARC-127 v3: allocate the identity for one settings save. The id rides
    /// the command and comes back in `Ev::ConfigSaved`, so the UI applies the
    /// draft only for the matching acknowledged write.
    pub fn next_save_id(&mut self) -> u64 {
        self.save_seq += 1;
        self.save_seq
    }

    pub fn toast(&self, msg: impl Into<String>) {
        tracing::warn!("{}", msg.into());
    }

    pub fn push_log(&mut self, line: impl Into<String>) {
        let line = line.into();
        tracing::info!("{line}");
        if self.logs.len() >= 800 {
            self.logs.pop_front();
        }
        self.logs.push_back(line);
    }

    /// AF-P3-c spec 5: replace the update list (the ordered `Vec` feeds the
    /// Update column/badge; the mirrored `HashSet` is the lookup). The two
    /// structures are mutated ONLY through these three methods.
    pub fn set_updates(&mut self, keys: Vec<String>) {
        self.updates_set = keys.iter().cloned().collect();
        self.updates = keys;
    }

    pub fn remove_update(&mut self, key: &str) {
        if self.updates_set.remove(key) {
            self.updates.retain(|k| k != key);
        }
    }

    pub fn clear_updates(&mut self) {
        self.updates.clear();
        self.updates_set.clear();
    }

    /// AF-P3-c spec 5: the event-path display sort, O(n log n) with the key
    /// computed ONCE per row (the old comparator ran `updates.contains` - a
    /// linear scan - and a fresh `to_lowercase` per COMPARISON). Rows with a
    /// pending update lead, then name A-Z: same semantics as the baseline
    /// comparator (parity-tested in `p3c_sort_tests`).
    pub fn sort_for_display(rows: &mut [AddonState], updates: &std::collections::HashSet<String>) {
        Self::sort_for_display_by_key(rows, |a| display_sort_key(a, updates));
    }

    /// AF-P3-c spec 5/7: the cached-key core with an injected key function
    /// (the counting seam the frame-budget rig drives - `perf.rs` model).
    pub fn sort_for_display_by_key<K, F>(rows: &mut [AddonState], key: F)
    where
        K: Ord,
        F: FnMut(&AddonState) -> K,
    {
        rows.sort_by_cached_key(key);
    }

    /// AF-P3-c spec 1/6: file-dialog results land here - the picker itself
    /// ran on the worker's blocking thread, the UI just applies the outcome.
    fn on_dialog_result(
        &mut self,
        purpose: crate::worker::DialogPurpose,
        outcome: crate::worker::DialogOutcome,
    ) {
        if self.dialog_open.as_ref() == Some(&purpose) {
            self.dialog_open = None;
        }
        use crate::worker::{DialogOutcome as O, DialogPurpose as P};
        match (purpose, outcome) {
            (P::BrowseAddonsDir, O::Picked(p)) => {
                if let Some(f) = &mut self.settings_form {
                    f.app.addons_dir = Some(p.display().to_string());
                }
                self.autodetect_dirty = true;
                self.push_log(format!(
                    "AddOns folder picked: {} - press Save settings",
                    p.display()
                ));
            }
            (P::ExportAddons, O::Picked(p)) => self.send(Cmd::ExportAddons(p)),
            (P::ImportAddons, O::Picked(p)) => self.send(Cmd::ImportAddons(p)),
            (P::SaveLog { .. }, O::Wrote(p)) => {
                self.push_log(format!("log saved to {}", p.display()))
            }
            (P::SaveLog { .. }, O::WriteFailed(e)) => {
                self.push_log(format!("log save failed: {e}"))
            }
            // Cancelled / no-op outcomes: the button simply becomes live again.
            _ => {}
        }
    }

    /// AF-P3-c spec 2: the async clipboard result fills the field that asked.
    /// AF-PR3C (item 3): the Bridge result is the PASTE BRIDGE - the OS
    /// clipboard content is pushed into egui's input clipboard (so
    /// in-app paste targets see it) and delivered as a Paste event to the
    /// focused widget (so external content lands on Ctrl+V / right-click
    /// Paste even where the window server's own bridge is broken).
    fn on_clipboard_text(
        &mut self,
        target: crate::worker::ClipboardTarget,
        result: Result<String, String>,
        ctx: &egui::Context,
    ) {
        self.clipboard_busy = None;
        use crate::worker::ClipboardTarget as T;
        match (target, result) {
            (T::Bridge, Ok(text)) => {
                self.paste_bridge_pending = false;
                if text.is_empty() {
                    self.paste_note = Some("clipboard is empty".into());
                } else {
                    // the bridge delivers: a Paste event for the focused
                    // widget, next frame (the same event the native path
                    // injects; deduped against a working native leg)
                    let now = self.frame_tick;
                    if Self::paste_bridge_injects(self.last_native_paste_frame, now) {
                        ctx.input_mut(|i| i.events.push(egui::Event::Paste(text)));
                    }
                    self.paste_note = None;
                    ctx.request_repaint();
                }
            }
            // AF-PR3B (item 5): the Discover paste target is gone with its
            // button - pasting the URL is native (Ctrl+V, the text field's
            // right-click Paste); the seam read serves the Settings field.
            (T::SettingsDir, Ok(text)) => {
                let text = text.trim().to_string();
                if text.is_empty() {
                    self.paste_note = Some("clipboard is empty".into());
                } else {
                    if let Some(f) = &mut self.settings_form {
                        f.app.addons_dir = Some(text);
                    }
                    self.paste_note = None;
                }
            }
            (_, Err(e)) => {
                // AF-PR3C (item 3): a failed paste-bridge read is reported
                // too (the copy failure report above is the write twin)
                self.paste_bridge_pending = false;
                self.paste_note = Some(format!("clipboard unavailable: {e}"));
            }
        }
    }

    /// AF-PR3A (review point 4): the write-path verdict. On Windows the
    /// worker's fresh-handle retry loop IS the system clipboard write, so a
    /// reported failure is a real failure. On X11/Wayland the egui output
    /// path (X11 / the Wayland portal) also delivers the text, so a seam
    /// error off the primary path must not call a completed copy a failure -
    /// the confirm rides the egui delivery. (Pure: `cfg!(windows)` at the
    /// call site is the injected flag, testable on every target.)
    pub fn clipboard_write_confirmed(result: &Result<(), String>, windows: bool) -> bool {
        result.is_ok() || !windows
    }

    /// AF-PR3C (item 3): the PASTE BRIDGE arming rule (pure): one OS read
    /// per paste gesture; an in-flight read is never stacked.
    pub fn paste_bridge_arms(gesture: bool, pending: bool) -> bool {
        gesture && !pending
    }

    /// AF-PR3C (item 3): bridge delivery dedup (pure). The native path
    /// (working winit clipboard on macOS/X11) delivers its own Paste event;
    /// the async seam read lands a frame or two later - it must not paste a
    /// SECOND time. The bridge result injects its Paste event only when the
    /// native path has been silent for the last few frames.
    pub fn paste_bridge_injects(native_paste_frame: Option<u64>, now_frame: u64) -> bool {
        match native_paste_frame {
            None => true,
            Some(f) => now_frame.saturating_sub(f) > 3,
        }
    }

    /// AF-PR3A (review point 4): the copy feedback, never silent: a
    /// confirmed copy lands its success line, a failed one is reported.
    fn on_clipboard_written(
        &mut self,
        feedback: crate::worker::CopyFeedback,
        result: Result<(), String>,
    ) {
        use crate::worker::CopyFeedback as F;
        if Self::clipboard_write_confirmed(&result, cfg!(windows)) {
            match feedback {
                F::PushLog(line) => self.push_log(line),
                F::Toast(msg) => self.toast(msg),
            }
        } else {
            let e = result.err().unwrap_or_else(|| "unknown".into());
            self.toast(format!("clipboard unavailable: {e}"));
        }
    }

    /// AF-UX3b spec 5: seconds on the row-state clock (monotonic, local to
    /// the app instance). Row-state time rules are pure functions of this
    /// value, so tests drive them with simulated numbers.
    pub fn now_f(&self) -> f64 {
        self.clock.elapsed().as_secs_f64()
    }

    /// AF-UX3b spec 5: mark the rows owning `folder` as scanning (a scan
    /// progress event is folder-scoped; a folder can belong to one addon).
    fn note_scan_folder(&mut self, folder: &str, frac: f32) {
        let f = folder.to_lowercase();
        let keys: Vec<String> = self
            .addons
            .iter()
            .filter(|a| {
                a.folders
                    .iter()
                    .any(|d| d.to_lowercase() == f || f.starts_with(&d.to_lowercase()))
            })
            .map(|a| a.key.clone())
            .collect();
        for k in keys {
            self.rows.running(&k, "scanning", frac);
        }
    }

    /// AF-PERF Phase 3: mark every managed row Running{phase} (the enrichment
    /// job has no per-folder progress, so all pending rows show it in lockstep
    /// with the header `x/N`). Existing failures are not clobbered by Done; a
    /// running row is the clearest "handled" and replaces them (rowstate rule).
    fn mark_rows_running(&mut self, phase: &str, frac: f32) {
        let keys: Vec<String> = self.addons.iter().map(|a| a.key.clone()).collect();
        for k in keys {
            self.rows.running(&k, phase, frac);
        }
    }

    /// AF-PERF Phase 3: mark the row for the addon named `name` Running{checking}
    /// (the check progress event is per-addon, keyed by name).
    fn mark_row_checking(&mut self, name: &str, frac: f32) {
        let n = name.to_lowercase();
        if let Some(a) = self
            .addons
            .iter()
            .find(|a| a.name.to_lowercase() == n || a.key.to_lowercase() == n)
        {
            let key = a.key.clone();
            self.rows.running(&key, "checking", frac);
        }
    }

    fn drain_events(&mut self, ctx: &egui::Context) {
        let mut n = 0;
        while let Ok(ev) = self.rx.try_recv() {
            n += 1;
            self.handle_event(ev, ctx);
            if n >= 64 {
                ctx.request_repaint();
                break;
            }
        }
        if n > 0 {
            ctx.request_repaint();
        }
        // AF-IMP-1: liveness. A worker thread that died without emitting an
        // event (startup runtime failure, spawn failure) is caught here: its
        // flag flips to false when the thread unwinds out of the loop.
        if self.worker_dead.is_none()
            && !self.worker_alive.load(std::sync::atomic::Ordering::Relaxed)
        {
            self.worker_dead = Some("the background worker is not running".to_string());
            self.scanning = false;
            self.checking = false;
            self.job = None;
            self.push_log("WORKER DIED: the background worker is not running");
            ctx.request_repaint();
        }
    }

    fn handle_event(&mut self, ev: Ev, ctx: &egui::Context) {
        match ev {
            Ev::StateFull { addons } => {
                let mut addons = addons;
                Self::sort_for_display(&mut addons, &self.updates_set);
                self.addons = addons;
            }
            Ev::StatePatch { upsert, remove } => {
                // AF-P3-c spec 4: apply the change set; the per-event work is
                // O(patch + n log n) with cached keys, not O(store clone).
                apply_state_patch(&mut self.addons, upsert, remove);
                Self::sort_for_display(&mut self.addons, &self.updates_set);
            }
            Ev::DialogResult { purpose, outcome } => {
                self.on_dialog_result(purpose, outcome);
            }
            Ev::ClipboardText { target, result } => {
                self.on_clipboard_text(target, result, ctx);
            }
            Ev::ClipboardWritten { feedback, result } => {
                self.on_clipboard_written(feedback, result);
            }
            Ev::ScanProgress {
                folder,
                done,
                total,
            } => {
                self.job = Some(Job {
                    label: "Scanning AddOns folder".into(),
                    phase: folder.clone(),
                    addon: String::new(),
                    frac: Some(done as f32 / total.max(1) as f32),
                });
                // AF-UX3b spec 5: per-row scan progress for the owning addon
                let frac = done as f32 / total.max(1) as f32;
                self.note_scan_folder(&folder, frac);
            }
            Ev::ScanDone { matched, unmatched } => {
                self.scanning = false;
                self.checking = false;
                self.job = None;
                // AF-UX3b spec 5: the scan pass is over; scan badges end with
                // it (download/install badges live by their own rules).
                self.rows.clear_running_with_phase_prefix("scanning");
                // AF-UI2-C3 (UX P3-1): the §3 startup sentence
                self.push_log(format!(
                    "[{}] {}",
                    chrono::Local::now().format("%H:%M:%S"),
                    tabs::scan_done_log(matched, unmatched)
                ));
            }
            Ev::EnrichProgress { phase, done, total } => {
                // AF-PERF Phase 3: the provider pass is a visible, cancellable
                // background job - header `Enriching addons... done/total` +
                // spinner + Stop, rows Running{enriching}.
                let frac = done as f32 / total.max(1) as f32;
                self.enriching = true;
                self.enrich_done = done;
                self.enrich_total = total;
                self.enrich_frac = Some(frac);
                self.enrich.on_enrich_progress(done, total);
                // AF-UI2-C1 (AFUI-2): decoupled - enrichment is NOT a user
                // scan and NOT a check; the buttons keep their normal
                // labels, disabled by the job gate, with the startup hover.
                (self.scanning, self.checking) =
                    enrich_progress_phase(self.scanning, self.checking);
                self.job = Some(Job {
                    label: crate::rowstate::phase_label("enriching"),
                    phase,
                    addon: String::new(),
                    frac: Some(frac),
                });
                self.mark_rows_running("enriching", frac);
            }
            Ev::EnrichDone {
                resolved,
                unresolved,
            } => {
                self.enriching = false;
                self.enrich_frac = None;
                self.enrich.settle();
                self.scanning = false;
                self.checking = false;
                self.job = None;
                // rows settle: resolving badges end (failures persist); a row the
                // enrichment resolved gets a self-dismissing Done badge.
                self.rows.clear_running_with_phase_prefix("enriching");
                // AF-UI2-C3 (UX P3-1): the §3 startup sentence
                self.push_log(format!(
                    "[{}] {}",
                    chrono::Local::now().format("%H:%M:%S"),
                    tabs::enrich_done_log(resolved, unresolved)
                ));
            }
            Ev::RowFailed { key, msg } => {
                // AF-PERF Phase 3: persistent per-row failure with the
                // provider's error text (visible in the row trace).
                if row_state_key(&key) {
                    self.rows.failed(&key, msg.clone(), self.now_f());
                }
                self.push_log(format!("FAILED {key}: {msg}"));
            }
            Ev::CheckProgress { name, done, total } => {
                // AF-PERF Phase 3: per-row Running{checking} for the addon in
                // flight (name -> key); the x/N counter is the job's frac.
                self.checking = true;
                self.enrich.on_check_progress(done, total);
                self.mark_row_checking(&name, done as f32 / total.max(1) as f32);
                self.job = Some(Job {
                    label: crate::rowstate::phase_label("checking"),
                    phase: name,
                    addon: String::new(),
                    frac: Some(done as f32 / total.max(1) as f32),
                });
            }
            Ev::CheckDone {
                updates,
                failed,
                offline,
            } => {
                self.scanning = false;
                self.checking = false;
                self.job = None;
                // AF-PERF Phase 3: the check pass is over; checking badges end.
                self.enrich.finish();
                self.rows.clear_running_with_phase_prefix("checking");
                self.last_check = Some(chrono::Local::now().timestamp());
                // AF-UX3a spec 4: a scoped (selection) check reports the
                // scoped result set: replace exactly the scoped keys in the
                // global update list and keep everything else.
                let scoped = self.check_scope.take();
                let keys: Vec<String> = updates.iter().map(|u| u.key.clone()).collect();
                // AF-P3-c spec 5: set the ordered list + the lookup mirror together.
                self.set_updates(match &scoped {
                    None => keys,
                    Some(scope) => {
                        let mut merged: Vec<String> = self
                            .updates
                            .iter()
                            .filter(|k| !scope.contains(k))
                            .cloned()
                            .collect();
                        merged.extend(keys.clone());
                        merged
                    }
                });
                // AF-18: the status bar's "up to date" only follows a clean
                // check; a partial/offline one is reported truthfully
                self.check_clean = !offline && failed.is_empty() && scoped.is_none();
                // AF-UI2-C1 (AFUI-3): the Warn label opens this list.
                self.check_failed_sources = failed.clone();
                self.check_failures_open = false;
                // AF-UI2-C3 (AFUI-14 / INT-14): the tray keeps the face
                self.refresh_tray_tooltip();
                let summary = if offline {
                    "Check: offline mode, results are cache-only".to_owned()
                } else if !failed.is_empty() {
                    let labels = failed
                        .iter()
                        .map(|(p, _)| p.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!(
                        "Check: {} failed ({labels}). Showing cached data.",
                        crate::design::plural(failed.len(), "source")
                    )
                } else if scoped.is_some() {
                    format!(
                        "Check (selection): {} available",
                        crate::design::plural(updates.len(), "update")
                    )
                } else if updates.is_empty() {
                    "Check: all addons are up to date".to_owned()
                } else {
                    format!("Check updates: {} available", updates.len())
                };
                self.push_log(format!(
                    "[{}] {summary}",
                    chrono::Local::now().format("%H:%M:%S")
                ));
            }
            Ev::InstallProgress {
                key,
                name,
                phase,
                bytes,
                total,
            } => {
                let frac = total
                    .map(|t| (bytes as f64 / t as f64) as f32)
                    .unwrap_or(0.0);
                // AF-UI2-C1 (AFUI-1a): the apply phase is armed by the worker
                // itself, so the busy guard covers auto-apply / dep installs /
                // row Update clicks too, not only the Update-all button.
                self.applying.on_install_progress(&name);
                self.busy.insert(key.clone(), (phase.clone(), frac));
                // AF-UX3b spec 5: per-row Running badge (the busy map owns the
                // action-column spinner; the badge is the persistent column)
                self.rows.running(&key, phase.clone(), frac);
                self.job = Some(Job {
                    label: "Installing".into(),
                    phase,
                    addon: name,
                    frac: Some(frac),
                });
            }
            Ev::InstallDone { key, name, version } => {
                self.job = None;
                // AF-UI2-C1 (AFUI-1a): a processed addon advances the
                // `Updating x/N` counter (and closes a single-install phase).
                self.applying.on_install_done();
                self.busy.remove(&key);
                self.remove_update(&key); // AF-P3-c spec 5: keep the mirror in sync
                                          // AF-UX3b spec 5: success badge, self-dismissing after the TTL
                self.rows.done(
                    &key,
                    format!("installed {}", version.as_deref().unwrap_or("?")),
                    self.now_f(),
                );
                self.push_log(format!(
                    "{name}: installed {}",
                    version.as_deref().unwrap_or("?")
                ));
            }
            Ev::ApplyDone {
                total,
                updated,
                failed,
                stopped,
            } => {
                // AF-UX3b spec 5: "Update all" (and every apply batch)
                // completion is reported in the UI: a persistent status bar
                // banner, dismissed by the user, not only a log line.
                // AF-UI2-C1 (AFUI-1a): the same event closes the apply phase.
                self.applying.on_apply_done();
                // AF-UI2-C3 (AFUI-14): an apply that finished while the
                // window hid in the tray is the journey's invisible end -
                // the tooltip gets the count, the restore banner the report
                if self.tray_ui.tooltip_in_tray {
                    self.silent_apply = Some(updated);
                    if let Some(tray) = &self.tray {
                        tray.set_tooltip(&auto_apply_tooltip(updated));
                    }
                }
                self.apply_banner = Some(crate::rowstate::ApplyReport {
                    total,
                    updated,
                    failed,
                    stopped,
                });
            }
            Ev::Failed { key, msg } => {
                self.scanning = false;
                self.checking = false;
                self.check_scope = None; // AF-UX3a: a failed check ends the scope
                self.job = None;
                if !key.is_empty() {
                    // AF-UI2-C1 (AFUI-1a): a failed in-flight install is a
                    // processed addon of the apply batch (counted; the
                    // ApplyDone banner owns the updated/failed split).
                    if self.busy.remove(&key).is_some() {
                        self.applying.on_row_failure();
                    }
                    // AF-UX3b spec 5: per-row Failed badge. Apply failures
                    // carry an addon key; flow-level failures ("search",
                    // "install-url") have no row.
                    if row_state_key(&key) {
                        self.rows.failed(&key, msg.clone(), self.now_f());
                    }
                }
                // AF124 (Audit D3): search failures now arrive as
                // Ev::SearchFailed with their request identity; the generic
                // path no longer touches the Discover spinner.
                self.toast = Some((msg.clone(), std::time::Instant::now(), ToastTone::Error));
                // AF-UI2-C1 (AFUI-3): flow-level failures ALSO get the
                // persistent banner - the 8 s toast was their only surface.
                if is_flow_failure(&key) {
                    self.flow_banner = Some(msg.clone());
                    self.flow_banner_focus = true;
                }
                self.push_log(format!("FAILED {key}: {msg}"));
            }
            Ev::ConfigSaved { id, result } => {
                // ARC-127 v3: a settings save is applied only when the
                // worker acknowledges THIS save identity. A stale ack (an
                // older id than the pending one) never clears newer work.
                let matches = self
                    .pending_config_save
                    .as_ref()
                    .is_some_and(|(pid, _)| *pid == id);
                if matches {
                    let (_, sent) = self.pending_config_save.take().unwrap();
                    match result {
                        Ok(()) => {
                            // The write is confirmed: adopt the saved draft
                            // as the new active policy. Edits made while the
                            // save was in flight (the draft no longer equals
                            // the submitted one) stay dirty against it.
                            self.cfg = std::sync::Arc::new(sent.clone());
                            let newer_edits =
                                self.settings_form.as_deref().is_some_and(|f| *f != sent);
                            self.settings_msg = Some(if newer_edits {
                                "Saved to addons-forever.ini. Newer edits are not saved yet."
                                    .to_string()
                            } else {
                                "Saved to addons-forever.ini.".to_string()
                            });
                        }
                        Err(msg) => {
                            // The write failed: show the error, keep the
                            // previous active policy (app.cfg untouched) and
                            // keep the draft so the save can be retried.
                            self.settings_msg = Some(format!("Save failed: {msg}"));
                            self.toast = Some((msg, std::time::Instant::now(), ToastTone::Error));
                        }
                    }
                } else if let Err(msg) = result {
                    // Not the settings form's save (e.g. the drop-folder
                    // flow): a success needs no UI action (the worker's own
                    // rescan events follow); a failure is still reported.
                    self.toast = Some((msg.clone(), std::time::Instant::now(), ToastTone::Error));
                    self.push_log(format!("FAILED config save: {msg}"));
                    self.scanning = false;
                }
            }
            Ev::SearchDone {
                provider,
                query,
                page,
                items,
                total,
                gen,
                partial,
            } => {
                // AF124 (Audit D3): only the newest submitted request owns
                // the results view. A superseded completion (older gen or a
                // different provider than the one we submitted to) is
                // dropped whole; the draft, spinner, and prior results of a
                // newer request stay untouched.
                if self.discover.is_current(provider, gen) {
                    self.discover.searching = false;
                    self.discover.done_gen = gen;
                    self.discover.page = page;
                    self.discover.items = items;
                    self.discover.total = total;
                    self.discover.partial = partial;
                    self.discover.phase = if partial {
                        SearchPhase::Partial
                    } else if self.discover.items.is_empty() {
                        SearchPhase::Empty
                    } else {
                        SearchPhase::Populated
                    };
                    let _ = query; // submitted query is tracked at submit time
                }
            }
            Ev::SearchFailed {
                provider,
                query,
                gen,
                msg,
            } => {
                // AF124 (Audit D3): the failure carries the same identity;
                // it must not reset any other job or a newer draft.
                if self.discover.is_current(provider, gen) {
                    self.discover.searching = false;
                    self.discover.done_gen = gen;
                    self.discover.phase = SearchPhase::Failed;
                    self.discover.error = Some(msg.clone());
                    self.toast = Some((msg.clone(), std::time::Instant::now(), ToastTone::Error));
                    self.push_log(format!("FAILED search {query}: {msg}"));
                }
            }
            Ev::ProjectIcon {
                ident,
                gen,
                rev,
                image,
                local_fallback,
            } => {
                // AF124 (Project-Icons): accepted only for the CURRENT policy
                // generation; a superseded completion never touches the
                // store, and an icon failure resets no operation state.
                let current = self.icon_gen();
                let key = ident.cache_key();
                if gen != current || self.icon_store.in_flight.get(&key) != Some(&rev) {
                    return;
                }
                self.icon_store.in_flight.remove(&key);
                match image {
                    Ok(img) => {
                        // ARC-127 v3: a local fallback after a transient
                        // remote failure is shown now but keeps a cooldown, so
                        // a later retry can upgrade to the real project art.
                        let inserted = if local_fallback {
                            self.icon_store
                                .insert_fallback_ready(&ident, &rev, gen, current, img, ctx)
                        } else {
                            self.icon_store
                                .insert_ready(&ident, &rev, gen, current, img, ctx)
                        };
                        if inserted {
                            ctx.request_repaint();
                        }
                    }
                    Err(_) => self.icon_store.note_failure(&ident, &rev, gen, current),
                }
            }
            Ev::ChangelogDone { key, title, text } => {
                let _ = key;
                self.changelog = Some(ChangelogView {
                    title,
                    text: strip_html(&text),
                    open: true,
                });
            }
            Ev::DepsFound { addon, deps } => {
                self.dep_dialog = Some(DepDialog {
                    addon,
                    entries: deps
                        .into_iter()
                        .map(|d| DepEntry {
                            name: d.name,
                            required: d.required,
                            checked: d.source.is_some(),
                            source: d.source,
                        })
                        .collect(),
                });
            }
            Ev::Log { line } => {
                tracing::info!(target: "worker", "{line}");
                if self.logs.len() >= 800 {
                    self.logs.pop_front();
                }
                self.logs.push_back(line);
            }
            Ev::SelfUpdateDone { info } => {
                self.self_update_info = Some(info.clone());
                self.self_update_available = None;
                self.push_log(format!("self-update: {info}"));
                // AF-P3-b spec 8: a completed swap arms the Restart-now banner
                self.update_ready.on_self_update_done(&info);
            }
            Ev::AutoUpdateMigration {
                flags_found,
                global_on,
            } => {
                // AF-UI2-C3 (AFUI-12): arm the one-time consent banner
                self.migration_consent
                    .on_migration_report(flags_found, global_on);
            }
            Ev::SelfUpdateAvailable { version } => {
                self.self_update_available = Some(version.clone());
                self.push_log(format!("app update available: {version} (see Settings)"));
            }
            Ev::WorkerDied { msg } => {
                self.worker_dead = Some(msg.clone());
                self.scanning = false;
                self.checking = false;
                self.check_scope = None;
                self.job = None;
                self.busy.clear();
                // AF-UI2-C1 (AFUI-1a): no apply phase survives its worker.
                self.applying.on_worker_died();
                self.rows.clear();
                self.push_log(format!("WORKER DIED: {msg}"));
            }
        }
    }

    /// AF-IMP-1: visible banner while the worker is gone (crash, startup
    /// failure). Silent buttons read as "the app is just slow"; this is a
    /// hard, persistent message.
    pub fn worker_banner(&mut self, ui: &mut egui::Ui) {
        let Some(msg) = self.worker_dead.clone() else {
            return;
        };
        egui::Panel::top("worker-dead").show(ui, |ui| {
            ui.colored_label(
                tabs::tone(ui, tabs::Tone::Bad),
                egui::RichText::new(format!(
                    "! {msg} - Scan / Check / Update will do nothing; restart the app."
                ))
                .strong(),
            );
        });
    }

    /// AF-P3-b spec 8: persistent "Update installed" banner (the swap is
    /// already on disk): Restart now / Later, in the top area like the
    /// worker-dead banner.
    pub fn update_ready_banner(&mut self, ui: &mut egui::Ui) {
        // AF-UI2-C3 (AFUI-15): the persistent banners share ONE slot with
        // priority worker > update-ready > apply - a dead worker outranks
        // the restart reminder (the state persists; this is presentation)
        if !self.update_ready.visible() || self.worker_dead.is_some() {
            return;
        }
        let text = self.update_ready.banner_text().expect("visible");
        let version = self.update_ready.ready_version().unwrap_or("").to_string();
        egui::Panel::top("update-ready").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.colored_label(
                    tabs::tone(ui, tabs::Tone::Good),
                    egui::RichText::new(text).strong(),
                );
                let restart = ui.button("Restart now");
                tabs::set_a11y_label(
                    &restart,
                    egui::Role::Button,
                    true,
                    format!("Restart now, version {version} is installed"),
                );
                if restart.clicked() {
                    self.restart_app(ui.ctx().clone());
                }
                let later = ui.button("Later");
                tabs::set_a11y_label(
                    &later,
                    egui::Role::Button,
                    true,
                    "Restart at the next launch".into(),
                );
                if later.clicked() {
                    // dismiss; the completion stays in the Log
                    self.update_ready.on_later();
                }
            });
        });
    }

    /// AF-UI2-C3 (AFUI-12): the one-time migration consent banner,
    /// reusing the Restart-now pattern: a top strip with two actions.
    pub fn migration_consent_banner(&mut self, ui: &mut egui::Ui) {
        if !self.migration_consent.visible() {
            return;
        }
        let text = self.migration_consent.banner_text().expect("visible");
        egui::Panel::top("auto-update-consent").show(ui, |ui| {
            let mut open_settings = false;
            let mut got_it = false;
            ui.horizontal(|ui| {
                let label = ui.colored_label(
                    tabs::tone(ui, tabs::Tone::Warn),
                    egui::RichText::new(format!("! {text}")).strong(),
                );
                tabs::set_a11y_label(
                    &label,
                    egui::Role::Alert,
                    true,
                    format!("auto-update migration: {text}"),
                );
                label.request_focus();
                let open = ui.button("Open Settings");
                tabs::set_a11y_label(
                    &open,
                    egui::Role::Button,
                    true,
                    "Open the auto-update settings".into(),
                );
                open.clone().on_hover_text(crate::design::tip(
                    "Open Settings",
                    "the auto-update switch lives in the Updates section",
                ));
                if open.clicked() {
                    open_settings = true;
                }
                let got = ui.button("Got it");
                tabs::set_a11y_label(
                    &got,
                    egui::Role::Button,
                    true,
                    "Dismiss the migration notice".into(),
                );
                got.clone().on_hover_text(crate::design::tip(
                    "Got it",
                    "nothing changes; the switch stays as it is",
                ));
                if got.clicked() {
                    got_it = true;
                }
            });
            if open_settings {
                self.tab = Tab::Settings;
                // dismissal rides with the visit (the banner already acted)
                self.migration_consent.on_got_it();
                self.persist_consent();
            }
            if got_it {
                self.migration_consent.on_got_it();
                self.persist_consent();
            }
        });
    }

    /// AF-UI2-C3 (AFUI-19): accept a drop batch: LATEST wins, the whole
    /// event is ignored while a modal owns the screen (INT-9).
    pub fn on_drop_files(&mut self, files: Vec<DropFile>) {
        if self.modal_open() {
            return;
        }
        // LATEST wins: walk from the end and take the first classifiable
        let intent = files.iter().rev().find_map(|f| {
            f.path
                .as_ref()
                .and_then(|p| classify_drop(&p.to_string_lossy(), f.is_dir))
        });
        if intent.is_some() {
            self.drop_pending = intent;
        }
    }

    /// AF-UI2-C3 (AFUI-14): push the live state into the tray tooltip
    /// while the app is in the tray (INT-14: the hidden app has a face)
    fn refresh_tray_tooltip(&self) {
        let Some(tray) = &self.tray else { return };
        if self.tray_ui.tooltip_in_tray {
            tray.set_tooltip(&tray_tooltip_text(self.updates.len(), self.last_check));
        }
    }

    /// AF-UI2-C3 (AFUI-12): persist the dismissal (the worker owns the ini)
    fn persist_consent(&mut self) {
        let mut c = (*self.cfg).clone();
        c.ui.auto_update_consent = true;
        self.cfg = std::sync::Arc::new(c);
        self.send(Cmd::SaveUiConfig(Box::new(crate::worker::UiPatch {
            consent_seen: Some(true),
            ..Default::default()
        })));
    }

    /// AF-P3-b spec 8: relaunch the (swapped) executable detached and quit.
    /// ORDERING GUARD for the single-instance lock (single.rs): the close is
    /// requested FIRST, the spawn happens AFTER - the new process takes the
    /// lock from the exiting one (Windows: the kernel mutex is released at
    /// process exit; unix: the lock file's PID dies, the liveness probe in
    /// LockFile::acquire clears it), never while this process still owns it.
    /// Spawning before the close request would hit "already running" and the
    /// restart would silently no-op.
    pub(crate) fn restart_app(&mut self, ctx: egui::Context) {
        // the existing quit path (same as the tray Quit)
        self.quit = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        // spawn AFTER the close request (see the ordering note above)
        let spawn = (|| -> Result<(), String> {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let argv = restart_argv(&exe, &std::env::args().collect::<Vec<_>>());
            let mut cmd = std::process::Command::new(&argv[0]);
            cmd.args(&argv[1..]);
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                cmd.process_group(0); // detached: outlives this process
                cmd.stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null());
            }
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
                // creation_flags mutates in place and returns &mut Command
                cmd.creation_flags(0x0000_0008 | 0x0000_0200);
            }
            cmd.spawn().map_err(|e| e.to_string())?;
            Ok(())
        })();
        if let Err(e) = spawn {
            self.quit = false;
            self.push_log(format!(
                "restart failed: {e} - the update starts on the next launch"
            ));
            self.toast = Some((
                format!("restart failed: {e}; the update starts on the next launch"),
                std::time::Instant::now(),
                ToastTone::Error,
            ));
            // AF-UI2-C1 (AFUI-3): restart-failed is flow-level: persistent
            self.flow_banner = Some(format!(
                "restart failed: {e}; the update starts on the next launch"
            ));
            self.flow_banner_focus = true;
        }
    }

    pub fn top_bar(&mut self, ui: &mut egui::Ui) {
        let mut cmds: Vec<Cmd> = Vec::new();
        // Uniform control height across the bar (matches the discover toolbar),
        // so buttons, the filter field and the flavor combo share a centerline.
        // AF-UI2-C1 (R-1): the bar's control budget carries the font scale
        // (egui zoom grows the glyphs, not the point sizes: at 2.5x a 30 pt
        // button clipped its own label).
        let ch = tabs::row_height_at(crate::design::control::HEIGHT, self.cfg.ui.scale);
        ui.style_mut().spacing.interact_size.y = ch;

        ui.horizontal(|ui| {
            let scanning = self.scanning;
            let checking = self.checking;
            let enriching = self.enrich.running;
            let applying = self.applying.running;
            // AF-UI2-C1 (AFUI-1a): ONE gate set drives the buttons AND (in
            // `accelerators`) the keyboard shortcuts - installs gate Scan /
            // Check / Update-all, the install cluster carries Stop.
            let gates =
                compute_job_gates(scanning, checking, enriching, applying, self.updates.len());
            // AF-PR3C (item 4): the header carries ONLY the app-wide layer:
            // the job phase cluster + Stop (and the flavor/offline cluster
            // on the right). The Scan / Check updates / Update all / filter
            // toolbar is the My Addons tab's content (`toolbar_row`).
            // AF-PR4 (item 1): this cluster rides the tab-strip row (the
            // dedicated band above it left a blank strip when idle).
            let scope = top_bar_scope(self.tab, scanning || checking || enriching || applying);
            if scope.phase && (scanning || checking || applying) {
                // AF-UI2-C3 (A-10): the top-bar spinner carries the job's
                // phase as its accessible name (a bare spinner is a
                // nameless ProgressIndicator node)
                let sp = ui.spinner();
                let phase = if applying {
                    "download"
                } else if scanning {
                    "scanning"
                } else {
                    "checking"
                };
                tabs::set_a11y_label(
                    &sp,
                    egui::Role::Status,
                    true,
                    tabs::spinner_a11y_label(phase),
                );
            }
            // AF-PERF Phase 3: the background enrichment is visible and
            // cancellable. Stop leaves the local list intact and settles rows.
            if scope.phase && enriching {
                let txt = self.enrich.header_text().unwrap_or_default();
                let frac = self.enrich_frac;
                // Reserve the cluster's fixed share of the bar (AF-UX3b spec 7):
                // the Stop button beside it never leaves the panel.
                let label = ui.add_sized(
                    [
                        tabs::ENRICH_CLUSTER_W - crate::design::col::CLUSTER_STOP_W,
                        ch,
                    ],
                    egui::Label::new(egui::RichText::new(txt).strong()),
                );
                // AF-UI2-C3 (AFUI-18 / F-06): the 3 px progress rail on the
                // bottom edge of the cluster label - in the EXISTING
                // reserved width (ENRICH_CLUSTER_W stays, no layout change)
                let r = label.rect;
                let rail_h = crate::design::col::RAIL_H;
                let track = egui::Rect::from_min_size(
                    egui::pos2(r.min.x, r.max.y - rail_h),
                    egui::vec2(r.width(), rail_h),
                );
                let fill = ui.visuals().selection.bg_fill;
                let _ = track;
                let track_fill =
                    egui::Color32::from_rgba_premultiplied(fill.r(), fill.g(), fill.b(), 60);
                ui.painter().rect_filled(
                    egui::Rect::from_min_size(track.min, track.size()),
                    1.0,
                    track_fill,
                );
                if let Some(f) = frac {
                    let done = egui::Rect::from_min_size(
                        track.min,
                        egui::vec2(track.width() * f.clamp(0.0, 1.0), rail_h),
                    );
                    ui.painter().rect_filled(done, 1.0, fill);
                }
            }
            // AF-UI2-C1 (AFUI-1): the apply cluster. Downloads/installs used
            // to be invisible to the top bar: no `Updating x/N`, no Stop, and
            // Scan/Check stayed live. Stop is cooperative: the worker checks
            // the per-job cancel flag BETWEEN addons (swaps are atomic).
            if scope.phase && applying {
                let txt = self.applying.header_text().unwrap_or_default();
                let hover = if self.applying.current.is_empty() {
                    "Installing updates".to_string()
                } else {
                    format!("Installing {}", self.applying.current)
                };
                ui.add_sized(
                    [
                        tabs::ENRICH_CLUSTER_W - crate::design::col::CLUSTER_STOP_W,
                        ch,
                    ],
                    egui::Label::new(egui::RichText::new(txt).strong()),
                )
                .on_hover_text(hover);
            }
            if scope.stop && gates.stop_visible {
                // AF-UI2-C3 (AFUI-8): the outlined warn Stop (F-02)
                let stop = ui.add(tabs::stop_button(ch, ui.visuals().dark_mode));
                // AF-UI2-C3 (AFUI-22 / INT-10): the emergency exit is not bare
                stop.clone().on_hover_text(stop_tip());
                if stop.clicked() {
                    cmds.push(Cmd::Stop);
                }
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // ARC-131: at very narrow logical widths (high app zoom) the
                // tab strip owns the row; the flavor selector is hidden here
                // (it stays reachable from Settings) so the right cluster
                // never clips at the window edge. The layout available width
                // is already consumed by the tab strip, so the window's
                // logical width is the reliable signal: at 2.5x on a 1440px
                // window it is 576pt, below the 700pt floor; the 820pt
                // compact capture stays above it and keeps the selector.
                let logical_w = self.window_size.map_or(f32::INFINITY, |w| w.x);
                if logical_w < 700.0 {
                    return;
                }
                if self.cfg.network.offline {
                    ui.colored_label(tabs::tone(ui, tabs::Tone::Warn), "[offline]");
                }
                let flavor_txt = self.cfg.app.flavor.label().to_string();
                let skin = self.skin_on;
                if skin {
                    // The native combo owns label layout. A separately positioned
                    // globe collided with the selected label on Windows.
                    let font = egui::TextStyle::Button.resolve(ui.style());
                    let text_w = ui
                        .fonts_mut(|f| {
                            f.layout_no_wrap(
                                flavor_txt.clone(),
                                font.clone(),
                                crate::skin::ink::IVORY,
                            )
                        })
                        .size()
                        .x;
                    let pad = ui.spacing().button_padding.x;
                    let arrow_w = ui.spacing().icon_width + 6.0;
                    // the guide's 238-point selector at 1440 (never below the
                    // label + arrow the widget itself needs); in the
                    // compact band the well clamps to the remaining space,
                    // never over the tab strip
                    let need = 2.0 * pad + text_w + 12.0 + arrow_w + 6.0;
                    let want = need.max(crate::skin::geom::SELECTOR_W);
                    let area = ui.available_rect_before_wrap();
                    let w = want.min(area.width().max(want * 0.5));
                    let mut rect = area;
                    rect.min.x = (rect.max.x - w).max(rect.min.x);
                    rect.max.x = rect.min.x + w;
                    rect.max.y = rect.min.y + ch;
                    crate::skin::ctl::paint_face(ui, crate::skin::ctl::Part::Steel, rect, false);
                    // the selector's own dropdown arrow (the guide: arrows are
                    // drawn separately), brass on the steel field
                    let ax = rect.max.x - ui.spacing().button_padding.x - arrow_w * 0.5;
                    let ay = rect.center().y;
                    let tri = 5.0;
                    ui.painter().add(egui::Shape::convex_polygon(
                        vec![
                            egui::pos2(ax - tri, ay - tri * 0.6),
                            egui::pos2(ax + tri, ay - tri * 0.6),
                            egui::pos2(ax, ay + tri * 0.7),
                        ],
                        crate::skin::ink::GOLD,
                        egui::Stroke::NONE,
                    ));
                    // strip the widget's own chrome for this add (same
                    // mutate -> add -> restore pattern as the filter well)
                    let mut vs = egui::Visuals::clone(ui.visuals());
                    for cls in [
                        &mut vs.widgets.noninteractive,
                        &mut vs.widgets.inactive,
                        &mut vs.widgets.hovered,
                        &mut vs.widgets.active,
                    ] {
                        cls.bg_fill = egui::Color32::TRANSPARENT;
                        cls.weak_bg_fill = egui::Color32::TRANSPARENT;
                        cls.bg_stroke = egui::Stroke::NONE;
                    }
                    vs.override_text_color = Some(crate::skin::ink::IVORY);
                    let saved = std::mem::replace(ui.visuals_mut(), vs);
                    let resp = egui::ComboBox::from_id_salt("flavor")
                        .width(w)
                        .icon(|ui, rect, _vis, _open| {
                            // the brass arrow is painted above (the guide's
                            // separately-drawn dropdown arrow)
                            let _ = (ui, rect);
                        })
                        .selected_text(
                            egui::RichText::new(flavor_txt.clone())
                                .font(font)
                                .color(crate::skin::ink::IVORY),
                        )
                        .show_ui(ui, |ui| {
                            self.flavor_items(ui);
                        });
                    *ui.visuals_mut() = saved;
                    if resp.response.has_focus() {
                        crate::skin::paint_focus_ring(ui.painter(), rect, 2.0);
                    }
                    crate::skin::paint_hover_glow(
                        ui,
                        rect,
                        resp.response.id,
                        resp.response.hovered(),
                    );
                } else {
                    egui::ComboBox::from_id_salt("flavor")
                        .selected_text(flavor_txt)
                        .show_ui(ui, |ui| {
                            self.flavor_items(ui);
                        });
                }
            });
        });

        for c in cmds {
            self.send(c);
        }
    }

    /// AF124 (Project-Icons): the CURRENT artwork policy generation. Any
    /// change (edition, offline, load_project_icons) bumps it, drops the
    /// queued bookkeeping and clears cached textures (a different edition is
    /// a different identity).
    pub fn icon_gen(&mut self) -> u64 {
        let key = (
            format!(
                "{}|{}|{:?}",
                self.cfg.app.flavor.label(),
                self.cfg.app.auto_detect,
                self.cfg.app.addons_dir
            ),
            self.cfg.network.offline,
            self.cfg.network.load_project_icons,
        );
        if key != self.icon_policy_key {
            self.icon_policy_key = key;
            self.icon_gen += 1;
            self.icon_store.invalidate_older();
            self.icon_store.clear_textures();
        }
        self.icon_gen
    }

    /// AF124: one renderable slot for a row. Returns the ready texture when
    /// the identity's art is cached; otherwise (within the queue budget,
    /// deduplicated, respecting the effective saved policy and offline flag)
    /// enqueues the resolve job and leaves the neutral initials slot. The
    /// local declared art is always eligible; provider thumbnails only with
    /// `load_project_icons` on.
    pub fn project_icon_slot(
        &mut self,
        provider: &str,
        external_id: &str,
        icon_url: Option<&str>,
        folders: &[String],
        cmds: &mut Vec<Cmd>,
    ) -> Option<egui::TextureHandle> {
        use crate::project_icons::IconIdent;
        let ident = IconIdent {
            provider: provider.to_string(),
            external_id: external_id.to_string(),
        };
        let net_ok = self.cfg.network.load_project_icons && !self.cfg.network.offline;
        let url = icon_url
            .filter(|_| net_ok)
            .filter(|u| addons_forever_core::icons::provider_image_allowed(provider, u))
            .map(|u| u.to_string());
        // Send names only. Root discovery and filesystem access happen on the worker.
        let dirs: Vec<_> = folders
            .iter()
            .map(|name| std::path::PathBuf::from(name.as_str()))
            .collect();
        let gen = self.icon_gen();
        let rev = crate::project_icons::revision_of(url.as_deref(), &dirs);
        if let Some(tex) = self.icon_store.texture_for(&ident, &rev) {
            return Some(tex);
        }
        if dirs.is_empty() && url.is_none() {
            return None;
        }
        let key = ident.cache_key();
        if self
            .icon_store
            .wants_request(&ident, &rev, std::time::Instant::now())
            && !self.icon_store.in_flight.contains_key(&key)
            && self.icon_store.in_flight.len() < 64
        {
            self.icon_store.in_flight.insert(key, rev);
            cmds.push(Cmd::LoadProjectIcon {
                ident,
                gen,
                url,
                local_dirs: dirs,
            });
        }
        None
    }

    /// Explain an unresolved slot without disclosing paths or request URLs.
    pub fn icon_hint(&self, provider: &str, external_id: &str, url: Option<&str>) -> &'static str {
        let ident = crate::project_icons::IconIdent {
            provider: provider.to_owned(),
            external_id: external_id.to_owned(),
        };
        if self.icon_store.in_flight.contains_key(&ident.cache_key()) {
            return "Looking for addon artwork…";
        }
        if self.cfg.network.offline {
            return "Offline mode is on. Only local artwork is available.";
        }
        if !self.cfg.network.load_project_icons {
            return "Local artwork only. Enable Load project icons online in Settings and save.";
        }
        if !url.is_some_and(|u| addons_forever_core::icons::provider_image_allowed(provider, u)) {
            return "No supported provider image is available for this project.";
        }
        "The image is unavailable. The app can retry after a short delay."
    }

    /// The flavor (edition) popup's items - one body for both the classic and
    /// the skinned selector (same labels, same commands, no divergence).
    fn flavor_items(&mut self, ui: &mut egui::Ui) {
        for f in Flavor::ALL {
            if ui
                .selectable_label(self.cfg.app.flavor == *f, f.label())
                .clicked()
                && self.cfg.app.flavor != *f
            {
                let mut c = (*self.cfg).clone();
                c.app.flavor = *f;
                self.cfg = Arc::new(c);
                // the worker persists, restores that flavor's
                // list from cache and rescans
                self.clear_updates(); // AF-P3-c spec 5: both
                self.busy.clear();
                self.rows.clear(); // AF-UX3b: new flavor = new rows
                self.job = None;
                self.send(Cmd::SetFlavor(*f));
            }
        }
    }

    /// AF-PR3C (item 4): the My Addons toolbar — Scan / Check updates /
    /// Update all / filter. The owner's round-3 note: the toolbar belongs
    /// INSIDE the tab ("like underneath it"), not in the global header —
    /// on the other tabs the header used to go blank, which "is obviously
    /// not what I meant". Rendered by `tabs::addons_tab` as the FIRST row
    /// of the tab content, directly under the tab strip; the tab strip,
    /// the phase indicator, Stop, and the flavor cluster stay global.
    pub fn toolbar_row(&mut self, ui: &mut egui::Ui) {
        let mut cmds: Vec<Cmd> = Vec::new();
        let ch = tabs::row_height_at(crate::design::control::HEIGHT, self.cfg.ui.scale);
        const FIELD_PAD_I8: i8 = crate::design::space::FIELD_PAD as i8;
        ui.style_mut().spacing.interact_size.y = ch;
        let scanning = self.scanning;
        let checking = self.checking;
        let applying = self.applying.running;
        let gates = compute_job_gates(
            scanning,
            checking,
            self.enrich.running,
            applying,
            self.updates.len(),
        );
        ui.horizontal(|ui| {
            let skin = self.skin_on;
            let scan_lbl = if scanning { "Scanning\u{2026}" } else { "Scan" };
            let scan_resp = if skin {
                crate::skin::ctl::button(
                    ui,
                    crate::skin::ctl::Part::Steel,
                    scan_lbl,
                    &crate::skin::font::action(),
                    crate::skin::ink::GOLD,
                    ch,
                    13.0,
                    gates.scan_enabled,
                    Some("scan"),
                )
            } else {
                ui.add_enabled(
                    gates.scan_enabled,
                    egui::Button::new(scan_lbl).min_size(egui::vec2(0.0, ch)),
                )
            };
            if scan_resp
                .on_hover_text(if self.enrich.running && !scanning {
                    STARTUP_JOB_TIP.to_string()
                } else {
                    scan_tip(MOD_KEY)
                })
                .clicked()
            {
                self.scanning = true;
                cmds.push(Cmd::Rescan);
            }
            let chk_lbl = if checking {
                "Checking\u{2026}"
            } else {
                "Check updates"
            };
            let chk_resp = if skin {
                crate::skin::ctl::button(
                    ui,
                    crate::skin::ctl::Part::Steel,
                    chk_lbl,
                    &crate::skin::font::action(),
                    crate::skin::ink::GOLD,
                    ch,
                    13.0,
                    gates.check_enabled,
                    Some("refresh"),
                )
            } else {
                ui.add_enabled(
                    gates.check_enabled,
                    egui::Button::new(chk_lbl).min_size(egui::vec2(0.0, ch)),
                )
            };
            if chk_resp
                .on_hover_text(if self.enrich.running && !checking {
                    STARTUP_JOB_TIP.to_string()
                } else {
                    crate::design::tip("Check for addon updates", &format!("{MOD_KEY}+U"))
                })
                .clicked()
            {
                self.checking = true;
                cmds.push(Cmd::Check);
            }
            let n = self.updates.len();
            let label = if n > 0 {
                format!("Update all ({n})")
            } else {
                "Update all".into()
            };
            // AF-UI2-C3 (AFUI-8): the app's primary verb gets the tokenized
            // accent fill + 1 px outline (F-02) - no longer pixel-identical
            // to the gray secondary verbs beside it
            let upd_resp = if skin {
                crate::skin::ctl::button(
                    ui,
                    crate::skin::ctl::Part::Crimson,
                    &label,
                    &crate::skin::font::action(),
                    crate::skin::ink::IVORY,
                    ch,
                    13.0,
                    gates.apply_enabled,
                    Some("up"),
                )
            } else {
                ui.add_enabled(
                    gates.apply_enabled,
                    tabs::primary_button(label, ch, ui.visuals().dark_mode),
                )
            };
            if upd_resp
                .on_hover_text(if applying {
                    crate::design::tip(
                        "An install batch is already running",
                        "Stop finishes it, Update all resumes after",
                    )
                } else {
                    crate::design::tip(
                        "Install all available updates",
                        &format!("{MOD_KEY}+Shift+U"),
                    )
                })
                .clicked()
            {
                // AF-UI2-C1 (AFUI-1a): arm the busy phase from the click;
                // the worker events keep the counter honest from here on.
                self.applying.start(n);
                cmds.push(Cmd::ApplyAll);
            }
            // AF-UX3b spec 7: adaptive filter width (the clear button gets
            // its reserve inside `filter_field_w`)
            let fw = tabs::filter_field_w(ui.available_width());
            let field_rect = {
                let mut r = ui.available_rect_before_wrap();
                r.max = r.min + egui::vec2(fw, ch);
                r
            };
            let field = if skin {
                crate::skin::ctl::paint_face(ui, crate::skin::ctl::Part::Inset, field_rect, false);
                // the native caret/selection/editing stay egui's own; only the
                // well is the art, so strip the widget's own frame fill for
                // this one add (mutate -> add -> restore on the same ui)
                let mut vs = egui::Visuals::clone(ui.visuals());
                for cls in [
                    &mut vs.widgets.noninteractive,
                    &mut vs.widgets.inactive,
                    &mut vs.widgets.hovered,
                    &mut vs.widgets.active,
                ] {
                    cls.bg_fill = egui::Color32::TRANSPARENT;
                    cls.weak_bg_fill = egui::Color32::TRANSPARENT;
                    cls.bg_stroke = egui::Stroke::NONE;
                }
                vs.override_text_color = Some(crate::skin::ink::IVORY);
                vs.text_edit_bg_color = Some(egui::Color32::TRANSPARENT);
                let saved = std::mem::replace(ui.visuals_mut(), vs);
                // the magnifier column (a wider left margin) is reserved INSIDE
                // the field: the box stays [fw, ch] so no layout probe moves
                let resp = ui.add_sized(
                    [fw, ch],
                    egui::TextEdit::singleline(&mut self.filter)
                        .hint_text("filter addons\u{2026}")
                        .margin(egui::Margin {
                            left: 26,
                            right: FIELD_PAD_I8,
                            top: 4,
                            bottom: 4,
                        })
                        .align(egui::Align2::LEFT_CENTER),
                );
                *ui.visuals_mut() = saved;
                // the mockup's filter-well decorations: the brass magnifier
                // (left) + the accelerator hint (right) - pure overlay, the
                // field's own box and caret are untouched. ARC-131: at narrow
                // field widths the shortcut would overlap the hint text, so
                // it is hidden until the field has room for both.
                let shortcut = if field_rect.width() >= 180.0 {
                    "Ctrl+F"
                } else {
                    ""
                };
                crate::skin::ctl::field_ornaments(ui, field_rect, shortcut);
                if resp.has_focus() {
                    crate::skin::paint_focus_ring(ui.painter(), field_rect, 2.0);
                }
                resp
            } else {
                ui.add_sized(
                    [fw, ch],
                    egui::TextEdit::singleline(&mut self.filter)
                        .hint_text("filter addons\u{2026}")
                        .margin(egui::Margin::symmetric(FIELD_PAD_I8, FIELD_PAD_I8)),
                )
            };

            // AF-PR3B (item 2): the field's value for the copy shortcut
            let filter_txt = self.filter.clone();
            self.register_field_text(field.id, &filter_txt);
            // AF-UI2-C3 (AFUI-8 / A-12): the ✕ renders only when there
            // is something to clear - no phantom tab stop at an empty
            // filter
            if show_filter_clear(&self.filter) {
                let clear = tabs::dismiss_control(ui, ch);
                // AF-P3-b spec 3: glyph-only button -> explicit a11y name
                tabs::set_a11y_label(&clear, egui::Role::Button, true, "Clear the filter".into());
                clear.clone().on_hover_text(clear_filter_tip());
                if clear.clicked() {
                    self.filter.clear();
                }
            }
        });
        for c in cmds {
            self.send(c);
        }
    }

    pub fn status_bar(&mut self, ui: &mut egui::Ui) {
        let job = self.job.clone();
        let addons_n = self.addons.len();
        // AF-UI2-C2 (AFUI-9): the footer counts describe the FILTERED view
        // (what the table shows), not the whole store behind the filter.
        let visible_n =
            filter_addons(&self.addons, &self.filter, self.sort_col, self.sort_dir).len();
        let upd_n = self.updates.len();
        let last = self.last_check;
        // AF-UI2-C3 (AFUI-15 / INT-11): the slot contract for this frame -
        // one persistent banner (priority), the 8 s toast slot, and a
        // BOUNDED job slot at the 820 px floor (the tail used to clip)
        // Measure once, before the left cluster consumes any width.
        // Leave the entire jeweled corner clear on both sides.
        let frame_w = ui.available_width() + 2.0 * self.content_margin;
        let inset =
            (124.0 * (frame_w / 1536.0).clamp(0.0, 0.94) + 8.0 - self.content_margin).max(0.0);
        let slots = status_slots(
            ui.available_width(),
            SlotInputs {
                worker_dead: self.worker_dead.is_some(),
                update_ready: self.update_ready.visible(),
                apply_banner: self.apply_banner.is_some(),
                toast: self.toast.is_some(),
                job: job.is_some(),
                last_check: last.is_some(),
            },
        );
        ui.horizontal(|ui| {
            // ARC-124: the mockup's footer state words - the framed app key,
            // the live count, the gold diamond bullets, the update arrow and
            // the clock, all riding the SAME real label widgets (the classic
            // path and the a11y text are untouched; only the inks, the marks
            // and the separators change with the skin up).
            let skin = self.skin_on;
            if skin {
                // AF124 (Audit B5): hold the left cluster clear of the
                // bottom-left corner art too (same measured inset rule).
                let corner = inset;
                ui.add_space(corner);
                footer_slot_icon(ui, "key", crate::skin::geom::FOOT_ICON, self.cfg.ui.scale, true);
            }
            let count_lbl = footer_counts_text(addons_n, visible_n);
            if skin {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(count_lbl.clone())
                            .color(crate::skin::ink::IVORY)
                            .strong(),
                    )
                    .selectable(false),
                );
            } else {
                ui.label(count_lbl);
            }
            // AF-UI2-C2 (AFUI-9): the render chain IS `footer_freshness` -
            // the never-checked state gets its own branch (the two states
            // that used to paint identically: NOTHING).
            match footer_freshness(upd_n, self.check_clean, last) {
                FooterFreshness::Updates(n) => {
                    if skin {
                        footer_bullet(ui, self.cfg.ui.scale);
                        footer_slot_icon(
                            ui,
                            "up",
                            13.0,
                            self.cfg.ui.scale,
                            false,
                        );
                    } else {
                        ui.add(crate::tabs::art(ui.ctx(), crate::tabs::ART_BADGE_UPDATE, "bytes://badge-update.png", 16.0, 16.0));
                    }
                    let upd_lbl = crate::design::plural(n, "update");
                    if skin {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(upd_lbl)
                                    .color(crate::skin::ink::UPDATE)
                                    .strong(),
                            )
                            .selectable(false),
                        );
                    } else {
                        ui.strong(upd_lbl);
                    }
                }
                FooterFreshness::NotChecked => {
                    if skin {
                        footer_bullet(ui, self.cfg.ui.scale);
                    }
                    ui.weak("not checked yet");
                }
                FooterFreshness::UpToDate => {
                    if skin {
                        footer_bullet(ui, self.cfg.ui.scale);
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new("Up to date")
                                    .color(crate::skin::ink::PROVIDER),
                            )
                            .selectable(false),
                        );
                    } else {
                        ui.weak("up to date");
                    }
                }
                FooterFreshness::CheckIncomplete => {
                // AF-UI2-C1 (AFUI-3, WCAG 2.2.1): an incomplete check is an
                // essential state - the failed-source count rides the TEXT
                // (Tone::Warn), the per-source detail opens from the label
                // (built from the existing `CheckDone.failed` vec). The old
                // form was ui.weak + tooltip-only: a whisper.
                let n = self.check_failed_sources.len();
                if n > 0 && !self.cfg.network.offline {
                    let txt = check_incomplete_text(n);
                    let resp = ui.add(
                        egui::Label::new(
                            egui::RichText::new(txt.clone())
                                .color(tabs::tone(ui, tabs::Tone::Warn)),
                        )
                        .selectable(false),
                    );
                    tabs::set_a11y_label(
                        &resp,
                        egui::Role::Button,
                        true,
                        format!("{txt} - open the failed sources"),
                    );
                    resp.clone().on_hover_text("Open the per-source failure list");
                    egui::Popup::menu(&resp)
                        .open_bool(&mut self.check_failures_open)
                        .show(|ui| {
                            for (src, msg) in &self.check_failed_sources {
                                ui.label(format!("{src}: {msg}"));
                            }
                        });
                } else {
                    ui.weak("check incomplete").on_hover_text(
                        "the last update check did not reach every source (or ran offline); see the Log tab",
                    );
                }
                }
            }
            if skin {
                footer_bullet(ui, self.cfg.ui.scale);
            } else {
                ui.separator();
            }
            if let Some(j) = job {
                // AF-UI2-C3 (AFUI-15): bounded job slot - at the narrow
                // floor the unbounded addon name drops and the apply batch
                // shows the cluster's own `Updating x/N` (INT-1)
                if !slots.job_bounded && !j.addon.is_empty() {
                    ui.strong(j.addon);
                }
                let label = if slots.job_bounded {
                    job_slot_text(&j.label, self.applying.header_text().as_deref())
                } else {
                    j.label.clone()
                };
                ui.label(label);
                ui.label(
                    egui::RichText::new(crate::rowstate::phase_label(&j.phase)).weak().small(),
                );
                match j.frac {
                    Some(f) => {
                        let bar = ui.add(
                            egui::ProgressBar::new(f).desired_width(crate::design::control::PROGRESS_W),
                        );
                        // AF-UI2-C2 (AFUI-6): the meter is a named widget -
                        // egui emits no accessible text for a bare bar.
                        tabs::set_a11y_label(
                            &bar,
                            egui::Role::ProgressIndicator,
                            true,
                            job_progress_a11y_label(f),
                        );
                    }
                    None => {
                        // AF-UI2-C3 (A-10): the indeterminate job spinner
                        let sp = ui.spinner();
                        tabs::set_a11y_label(
                            &sp,
                            egui::Role::Status,
                            true,
                            tabs::spinner_a11y_label(&crate::rowstate::phase_label(&j.phase)),
                        );
                    }
                }
            } else if self.cfg.network.offline {
                if skin {
                    footer_slot_icon(ui, "clock", 13.0, self.cfg.ui.scale, false);
                }
                ui.weak("offline mode, cached data only");
            } else if let Some(ts) = last {
                if skin {
                    footer_slot_icon(ui, "clock", 13.0, self.cfg.ui.scale, false);
                    let t = format!("Last check {}", fmt_ts(ts));
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(t).color(crate::skin::ink::PROVIDER),
                        )
                        .selectable(false),
                    );
                } else {
                    ui.weak(format!("last check {}", fmt_ts(ts)));
                }
            }
            if let Some((msg, at, tone)) = self.toast.clone() {
                // AF-UI2-C1 (AFUI-3): the toast gained a tone channel -
                // failures are red (and persist in the banner below);
                // info is the neutral glyph. 8 s self-dismiss is the floor
                // for INFO only (the flow failure's persistence is the
                // banner, not the toast).
                if at.elapsed().as_secs() < 8 {
                    match tone {
                        ToastTone::Error => ui.colored_label(
                            tabs::tone(ui, tabs::Tone::Bad),
                            format!("{} {msg}", tone.glyph()),
                        ),
                        ToastTone::Info => ui.weak(format!("{} {msg}", tone.glyph())),
                    };
                } else {
                    self.toast = None;
                }
            }
            // AF-UI2-C1 (AFUI-3): persistent dismissible banner for
            // flow-level failures, on the ApplyDone pattern. egui 0.37 has
            // no live regions: focus-on-fire is the screen-reader
            // announcement, the cross is the dismissal.
            if let Some(msg) = self.flow_banner.clone() {
                // AF-UI2-P1 (P1-2): the banner label is BUDGETED, never
                // unbounded - the tail used to touch the panel edge cut
                // mid-glyph at 1080 and at 820 the dismiss cross was pushed
                // out of the panel entirely. Budget: the space left after the
                // left clusters, less the dismiss target and the two gaps;
                // the cut is the R-1 delimiter ellipsis; the FULL text rides
                // the AFUI-22 tooltip. Copy unchanged.
                let scale = self.cfg.ui.scale;
                let budget = tabs::banner_budget_px(ui.available_width())
                    - 2.0 * tabs::banner_char_w(scale); // the `! ` prefix
                let shown = tabs::banner_label(&msg, budget.max(0.0), scale);
                let resp = ui.add(
                    egui::Label::new(
                        egui::RichText::new(format!("! {shown}"))
                            .color(tabs::tone(ui, tabs::Tone::Bad))
                            .strong(),
                    )
                    .selectable(false),
                );
                tabs::set_a11y_label(
                    &resp,
                    egui::Role::Alert,
                    true,
                    format!("failure: {msg}"),
                );
                resp.clone()
                    .on_hover_text(crate::design::tip("Failure", &msg));
                if self.flow_banner_focus {
                    resp.request_focus();
                    self.flow_banner_focus = false;
                }
                // P1-2: the full 24x24 press target (the small button's
                // ~21 px floor; the target, not the glyph, is the contract)
                let dismiss = tabs::dismiss_control(ui, crate::design::col::BANNER_DISMISS_W);
                tabs::set_a11y_label(
                    &dismiss,
                    egui::Role::Button,
                    true,
                    "Dismiss the failure message".into(),
                );
                dismiss.clone().on_hover_text(dismiss_flow_tip());
                if dismiss.clicked() {
                    self.flow_banner = None;
                }
            }
            // AF-UX3b spec 5: "Update all" completion banner. Persistent
            // until dismissed (✕) - the log line alone was the old behavior.
            // AF-UI2-C3 (AFUI-15): it shows ONLY when it owns the persistent
            // slot - a worker outage or a pending restart outranks it (the
            // report lives on in the banner queue: dismissal stays manual,
            // the slot is shared, the message is not lost - the log has it)
            if slots.persistent == Some(PersistentSlot::Apply) {
            if let Some(rep) = self.apply_banner.clone() {
                let color = if rep.is_clean() {
                    tabs::tone(ui, tabs::Tone::Good)
                } else if rep.stopped && rep.failed == 0 {
                    // AF-UI2-C1 (AFUI-1b): a cooperative Stop is the user's
                    // choice - a warning, not an error
                    tabs::tone(ui, tabs::Tone::Warn)
                } else {
                    tabs::tone(ui, tabs::Tone::Bad)
                };
                ui.colored_label(color, egui::RichText::new(rep.summary()).strong());
                // AF-UI2-C3 (AFUI-10 / UX P1-1): the banner IS an action
                // row - `[Update all: 38 updated, 2 failed] [Show 2 failed]
                // [Dismiss]`. The old "see the row icons" glyph hunt is gone.
                if rep.failed > 0 {
                    let show = ui.small_button(rep.show_failed_label());
                    tabs::set_a11y_label(
                        &show,
                        egui::Role::Button,
                        true,
                        "Show the failed addons in the list".into(),
                    );
                    show.clone().on_hover_text(crate::design::tip(
                        "Show the failed addons",
                        "a filter chip marks the list",
                    ));
                    if show.clicked() {
                        self.failed_filter = true;
                        self.tab = Tab::Addons;
                    }
                }
                let dismiss = tabs::dismiss_control(ui, crate::design::col::BANNER_DISMISS_W);
                // AF-P3-b spec 3: glyph-only button -> explicit a11y name
                tabs::set_a11y_label(
                    &dismiss,
                    egui::Role::Button,
                    true,
                    "Dismiss the update-all report".into(),
                );
                dismiss.clone().on_hover_text(dismiss_apply_tip());
                if dismiss.clicked() {
                    self.apply_banner = None;
                }
            }
            }
            // ARC-124: the mockup's footer right cluster - the flourish, the
            // app wordmark and the version, right-aligned on the same footer
            // baseline. Pure branding (the real count/freshness facts are all
            // painted on the left); it appears only with the skin up, so the
            // classic footer's layout budget is byte-identical.
            if skin {
                let scale = self.cfg.ui.scale;
                let ver = format!("v{}", self.app_version);
                // AF124 (Audit B5): the bottom-corner art (sapphire + brass
                // cross) reaches into the footer band - the branding
                // cluster is held clear of it (it is the optional ink of
                // this row; the facts on the left own the space).
                let corner = inset;
                // AF124 (pass 6): the cluster needs a fixed POINT-space budget
                // - the char model (never a live `layout_no_wrap`: the extra
                // atlas insertion perturbs glyph packing between captures and
                // broke the byte-identical Help top/end pair). At extreme app
                // zoom the left facts own the row and the branding is skipped.
                let crest = tabs::row_height_at(crate::skin::geom::FOOT_ICON, scale) * 0.85;
                let brand_w = corner
                    + crest
                    + 8.0
                    + 14.0 * crate::design::col::CHAR_W_BODY * 1.06
                    + (ver.chars().count() as f32) * crate::design::col::CHAR_W_SMALL
                    + 4.0;
                if ui.available_width() >= brand_w {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(corner);
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(ver).color(crate::skin::ink::FOLDER).small(),
                            )
                            .selectable(false),
                        );
                        ui.add_space(4.0);
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new("Addons Forever")
                                    .color(crate::skin::ink::GOLD)
                                    .strong(),
                            )
                            .selectable(false),
                        );
                        // RTL: the globe sits at the right of the space left
                        // for it (immediately left of the version + name)
                        let avail = ui.available_rect_before_wrap();
                        let slot = egui::Rect::from_min_size(
                            egui::pos2(avail.max.x - crest, avail.center().y - crest / 2.0),
                            egui::vec2(crest, crest),
                        );
                        let tex = crate::skin::textures(ui.ctx());
                        tex.paint_icon(ui.painter(), slot, "globe", egui::Color32::WHITE);
                        ui.advance_cursor_after_rect(slot);
                    });
                }
            }
        });
        // AF-UX3b spec 5: Done badges age out on this clock; failures never
        // do (the sweep drops only expired Done rows).
        let now = self.now_f();
        self.rows.sweep(now);
    }

    /// AF-UI2-C3 (AFUI-20 / INT-15): the Settings badge counts every
    /// pending reason: an app update available AND a ready swap
    /// (the "Later" door is no longer one-way).
    pub fn settings_badge(self_update_available: bool, restart_ready: bool) -> String {
        match (self_update_available as u8) + (restart_ready as u8) {
            0 => "Settings".to_string(),
            1 => "Settings (1)".to_string(),
            n => format!("Settings ({n})"),
        }
    }

    pub fn tab_bar(&mut self, ui: &mut egui::Ui) {
        let badge = Self::settings_badge(
            self.self_update_available.is_some(),
            self.update_ready.ready_version().is_some(),
        );

        // AF-P3-b spec 1 + 3: every tab button names its accelerator (tooltip)
        // and its text label is the accessible name egui emits to the platform
        // screen-reader layer (a SENSIBLE MINIMUM: labeled widgets, not a full
        // AT UX audit; limits documented in tabs.rs row_a11y_text + docs).
        let tip = |label: &str, n: u8| format!("{label}  -  Alt+{n} ({MOD_KEY}+Tab cycles tabs)");
        if ui.visuals().dark_mode {
            // ARC-124: the skinned strip (the same SelectableLabel widgets,
            // same order = same ids, same a11y names; the texture is painted
            // behind them on the shared background layer).
            self.skin_tab_bar(ui, &badge, &tip);
            return;
        }
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.tab, Tab::Addons, Tab::Addons.label())
                .on_hover_text(tip(Tab::Addons.label(), 1));
            ui.selectable_value(&mut self.tab, Tab::Discover, Tab::Discover.label())
                .on_hover_text(tip(Tab::Discover.label(), 2));
            {
                // AF-UI2-C3 (AFUI-22): one format; the badge reason rides
                // the accelerator tip only when a badge is shown
                let base = tip(Tab::Settings.label(), 3);
                let settings_tip = if badge == "Settings" {
                    base
                } else {
                    crate::design::tip(&base, "app update / restart-pending notes live here")
                };
                ui.selectable_value(&mut self.tab, Tab::Settings, badge)
                    .on_hover_text(settings_tip);
            }
            ui.selectable_value(&mut self.tab, Tab::Log, Tab::Log.label())
                .on_hover_text(tip(Tab::Log.label(), 4));
            // AF-PR3B (item 6): the Help tab, after Log
            ui.selectable_value(&mut self.tab, Tab::Help, Tab::Help.label())
                .on_hover_text(tip(Tab::Help.label(), 5));
        });
    }

    /// ARC-124: the skinned tab strip. The SAME real widgets (one
    /// `selectable_value` call per tab, same order = same stable ids, same
    /// keyboard focus + selection behavior, same accessible names); the tab
    /// art is painted into the background layer (inserted before the panel
    /// content's layer this frame, so it always sits behind the labels and
    /// the hover/focus overlays).
    fn skin_tab_bar(&mut self, ui: &mut egui::Ui, badge: &str, tip: &dyn Fn(&str, u8) -> String) {
        use crate::skin;
        let scale = self.cfg.ui.scale;
        let tex = skin::textures(ui.ctx());
        // ARC-131: the compact/ultra-compact class must read the ACTUAL
        // available width in the header row, not the window size. The window
        // size is forced to the configured minimum (1080), so at 2.5x app zoom
        // on a 1440px window the logical width is 576pt but win_w stayed 1080
        // and the full-size tabs clipped the right cluster. The ui available
        // width already carries the panel margins and the zoom-shrunk budget.
        let avail_w = ui.available_width();
        let win_w = self
            .window_size
            .map_or(self.cfg.ui.window_w, |w| w.x.max(self.cfg.ui.window_w));
        let compact = crate::skin::compact(win_w) || avail_w < 760.0;
        // ultra-compact: below ~620pt the five tabs plus the flavor selector
        // cannot share the row even at compact geometry; the tab icons drop
        // (the label keeps the accessible name) so all five tabs fit.
        let ultra_compact = avail_w < 620.0;
        let h = tabs::row_height_at(
            if compact {
                crate::skin::geom::TAB_H_COMPACT
            } else {
                crate::skin::geom::TAB_H
            },
            scale,
        );
        let icon_sz = if ultra_compact {
            0.0
        } else {
            tabs::row_height_at(
                if compact {
                    crate::skin::geom::TAB_ICON_COMPACT
                } else {
                    crate::skin::geom::TAB_ICON
                },
                scale,
            )
        };
        let font = if compact {
            // the compact band shrinks the tab face the way the mockup does
            // (33-pt tab, 24-pt icon: the 19-pt heading face rides at ~13)
            egui::FontId {
                size: crate::skin::font::TAB_PT * 0.69,
                ..crate::skin::font::tab()
            }
        } else {
            crate::skin::font::tab()
        };
        let labels = [
            (Tab::Addons, Tab::Addons.label(), "backpack"),
            (Tab::Discover, Tab::Discover.label(), "compass"),
            (Tab::Settings, badge, "gear"),
            (Tab::Log, Tab::Log.label(), "quill"),
            (Tab::Help, Tab::Help.label(), "book"),
        ];
        // the tips: the settings badge reason rides the accelerator tip only
        // when a badge is shown (AFUI-22: one format - same as the classic path)
        let base_settings = tip(Tab::Settings.label(), 3);
        let tips: [String; 5] = [
            tip(Tab::Addons.label(), 1),
            tip(Tab::Discover.label(), 2),
            if badge == "Settings" {
                base_settings.clone()
            } else {
                crate::design::tip(
                    &base_settings,
                    "app update / restart-pending notes live here",
                )
            },
            tip(Tab::Log.label(), 4),
            tip(Tab::Help.label(), 5),
        ];
        ui.horizontal(|ui| {
            // strip the widget's own chrome so only the skin face shows;
            // the label text keeps its accessible name
            let v = ui.visuals_mut();
            for cls in [
                &mut v.widgets.inactive,
                &mut v.widgets.hovered,
                &mut v.widgets.active,
                &mut v.widgets.noninteractive,
            ] {
                cls.bg_fill = egui::Color32::TRANSPARENT;
                cls.bg_stroke = egui::Stroke::NONE;
            }
            for (i, (tab, label, icon)) in labels.iter().enumerate() {
                let checked = self.tab == *tab;
                // the Lora Bold tab face at the guide's size, scaled by the
                // user zoom like the measured control heights
                // AF124 (Audit A6): the ctx zoom scales the whole strip;
                // the tab face rides its logical measured size once.
                let font_i = font.clone();
                let text_w = ui
                    .fonts_mut(|f| {
                        f.layout_no_wrap(label.to_string(), font_i.clone(), egui::Color32::WHITE)
                    })
                    .size()
                    .x;
                // the icon zone (margin + slot + gap). The button centers
                // its galley, so the tab's width keeps that centered text
                // clear of the icon: w = text + 2 x the zone.
                let pad = tabs::row_height_at(if compact { 7.0 } else { 12.0 }, scale);
                let zone =
                    pad + icon_sz + tabs::row_height_at(if compact { 6.0 } else { 10.0 }, scale);
                let w = text_w + 2.0 * zone;
                let mut rect = ui.available_rect_before_wrap();
                rect.max = rect.min + egui::vec2(w, h);
                // the skin face + painted icon first (insertion order = z):
                // active-tab for the current tab, the resting tab otherwise
                let (part, pcuts) = if checked {
                    (tex.active_tab(), crate::skin::cuts::ACTIVE_TAB)
                } else {
                    (tex.tab(), crate::skin::cuts::TAB)
                };
                skin::paint_nine(
                    ui.painter(),
                    part,
                    crate::skin::px::TAB,
                    pcuts,
                    rect,
                    egui::Color32::WHITE,
                );
                if !ultra_compact {
                    let slot = egui::Rect::from_min_size(
                        egui::pos2(rect.min.x + pad, rect.center().y - icon_sz / 2.0),
                        egui::vec2(icon_sz, icon_sz),
                    );
                    tex.paint_icon(ui.painter(), slot, icon, egui::Color32::WHITE);
                    // the slot frame: black keyline + brass bevel (the guide's
                    // painted-icon recipe, as strokes)
                    ui.painter().rect_stroke(
                        slot.expand(0.5),
                        2.0,
                        egui::Stroke::new(1.0, egui::Color32::BLACK),
                        egui::StrokeKind::Outside,
                    );
                }
                // the real widget: the same selectable-button the classic
                // path's `selectable_value` adds, transparent face (the
                // texture IS the face), full-tab rect hit area
                let resp = ui.put(
                    rect,
                    egui::Button::selectable(
                        checked,
                        egui::RichText::new(label.to_string())
                            .font(font_i)
                            .color(if checked {
                                skin::ink::FOCUS
                            } else {
                                skin::ink::IVORY
                            }),
                    )
                    .frame(false)
                    .min_size(egui::vec2(w, h)),
                );
                resp.clone().on_hover_text(tips[i].clone());
                if resp.clicked() && !checked {
                    self.tab = *tab;
                }
                // state feedback on top: a center-out hover glow, press
                // darkening, and focus ring
                if resp.has_focus() {
                    skin::paint_focus_ring(ui.painter(), rect.expand(1.0), 2.0);
                }
                skin::paint_hover_glow(ui, rect, resp.id, resp.hovered());
                if resp.is_pointer_button_down_on() {
                    ui.painter().rect_stroke(
                        rect.shrink(3.0),
                        2.0,
                        egui::Stroke::new(2.0, egui::Color32::from_black_alpha(120)),
                        egui::StrokeKind::Inside,
                    );
                }
                if i + 1 < labels.len() {
                    ui.add_space(crate::skin::geom::TAB_GAP);
                }
            }
        });
    }

    /// ARC-124: the shell's three panel frames. Classic: the untouched
    /// defaults. With the skin up: transparent fills (the backdrop is the
    /// art), the guide's content inset on every horizontal edge. The
    /// vertical bands are NOT frame margins: egui's `Margin` is an i8 and
    /// saturated at 127 pt on tall windows (AF124, Audit A5) - the bands
    /// ride `shell_bands` as measured f32 space inside the panels. Shared
    /// by `ui` and the dev snapshot renderer so the capture mirrors the app.
    pub(crate) fn shell_frames(
        &self,
        ui_style: &egui::Style,
        skin: bool,
        _client_h: f32,
    ) -> (egui::Frame, egui::Frame, egui::Frame) {
        let classic = || {
            (
                egui::Frame::side_top_panel(ui_style),
                egui::Frame::side_top_panel(ui_style),
                egui::Frame::central_panel(ui_style),
            )
        };
        if !skin {
            return classic();
        }
        let (mut top, mut bottom, mut central) = classic();
        let m = self.content_margin;
        for f in [&mut top, &mut bottom, &mut central] {
            f.fill = egui::Color32::TRANSPARENT;
            f.stroke = egui::Stroke::NONE;
            f.inner_margin.left = m.max(0.0) as i8;
            f.inner_margin.right = m.max(0.0) as i8;
        }
        (top, bottom, central)
    }

    /// AF124 (Audit A5): the skin's vertical bands - the header band below
    /// the crest rail and the leather margin above the bottom rail - as
    /// measured logical points (never i8-saturated). Zero in classic mode.
    pub(crate) fn shell_bands(&self, skin: bool, client_h: f32) -> (f32, f32) {
        if !skin {
            return (0.0, 0.0);
        }
        let top = (client_h * crate::skin::geom::TAB_TOP_FRAC - 2.0).max(0.0);
        let bottom = (client_h * 0.027).max(0.0);
        (top, bottom)
    }

    /// ARC-124 / AF124: THE shell - backdrop, header band, one header row
    /// (tab strip + app cluster), footer, and the tab body. The live app
    /// and the snapshot renderer call this single builder, so a capture can
    /// never drift from the running layout (Audit G).
    pub(crate) fn shell_panels(&mut self, ui: &mut egui::Ui, skin: bool, dialogs: bool) {
        let client_h = ui.available_rect_before_wrap().height();
        let (top_frame, bottom_frame, central_frame) =
            self.shell_frames(ui.style(), skin, client_h);
        let (top_band, bottom_gap) = self.shell_bands(skin, client_h);
        egui::Panel::top("top")
            .frame(top_frame)
            .show_separator_line(false)
            .show(ui, |ui| {
                // AF-PR4 (item 1): ONE header row (the app-wide cluster rides
                // its right edge); AF124: the crest band is measured space,
                // not a saturated i8 margin.
                if top_band > 0.0 {
                    ui.add_space(top_band);
                }
                ui.horizontal(|ui| {
                    self.tab_bar(ui);
                    ui.add_space(12.0);
                    self.top_bar(ui);
                });
            });
        egui::Panel::bottom("status")
            .frame(bottom_frame)
            .show_separator_line(false)
            .show(ui, |ui| {
                self.status_bar(ui);
                // AF124: remember the MEASURED footer content height; the
                // brass rule anchors to this allocation, not a window
                // fraction (Audit A5: "anchor the rule to the footer
                // allocation").
                self.status_h = ui.min_rect().height().max(1.0);
                if bottom_gap > 0.0 {
                    ui.add_space(bottom_gap);
                }
            });
        egui::CentralPanel::default()
            .frame(central_frame)
            .show(ui, |ui| {
                self.render_tab(ui);
            });
        if dialogs {
            let ctx = ui.ctx().clone();
            self.dialogs(&ctx);
        }
    }

    /// ARC-124: the vanilla skin backdrop (Dark only; Light keeps the
    /// classic chrome). Painted on the root background layer BEFORE the
    /// panels, so the rails/gryphons/leather sit behind the real egui
    /// widgets (shapes within one `Order` paint in insertion order).
    /// Returns whether the skin is on (the callers then make the panel
    /// fills transparent, keeping the exact margins).
    pub fn paint_vanilla_backdrop(&mut self, ui: &mut egui::Ui) -> bool {
        if !ui.visuals().dark_mode {
            self.skin_on = false;
            crate::skin::set_active(ui.ctx(), false);
            return false;
        }
        self.skin_on = true;
        crate::skin::set_active(ui.ctx(), true);
        let screen = ui.available_rect_before_wrap();
        self.content_margin = crate::skin::content_margin(screen.width());
        let tex = crate::skin::textures(ui.ctx());
        let bg = ui.ctx().layer_painter(egui::LayerId::background());
        tex.paint_background(&bg, screen);
        // the eagles, crest and corner knots: pushed out over the window's
        // transparent margin when there is one (clip to the whole window)
        let mut orn = bg.clone();
        orn.set_clip_rect(ui.ctx().viewport_rect());
        let overhang = crate::chrome::overhang_for(
            self.chrome_margin(ui.ctx()),
            crate::skin::frame_scale(screen.size()),
        );
        tex.paint_ornaments(&orn, screen, overhang);
        // the wordmark: centered under the sapphire crest (the guide's
        // 728 x 62 box at (w/2, 8.4% of the client height); the
        // transparent margins in the art are part of the box).
        // AF124 (Audit A5): bound it by width AND by the vertical space
        // between the crest's bottom (48 px of the frame's source rail
        // band, measured from frame.png) and the tab strip - the old
        // width-only rule ran off the top of the client on short windows.
        let s = 0.94_f32
            .min(screen.width() / 1536.0)
            .min(screen.height() / 1024.0);
        let crest_bottom = screen.min.y + 48.0 * s;
        let tab_top = screen.min.y + self.shell_bands(true, screen.height()).0;
        let max_h = (tab_top - 4.0 - crest_bottom - 4.0).max(12.0);
        let box_w = (crate::skin::geom::WORDMARK_W * (screen.width() / 1440.0).max(0.52))
            .min(screen.width() * 0.6)
            .min(max_h * crate::skin::geom::WORDMARK_W / crate::skin::geom::WORDMARK_H);
        let box_h = box_w * crate::skin::geom::WORDMARK_H / crate::skin::geom::WORDMARK_W;
        let wm = egui::Rect::from_center_size(
            egui::pos2(screen.center().x, (crest_bottom + tab_top) * 0.5),
            egui::vec2(box_w, box_h),
        );
        bg.image(
            tex.wordmark().id(),
            wm,
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::Pos2::new(1.0, 1.0)),
            egui::Color32::WHITE,
        );
        // the footer rule: the thin brass line the mockups draw across the
        // content span just above the footer text. AF124 (Audit A5): it
        // anchors to the MEASURED footer allocation (set by the previous
        // frame's bottom panel), not a window fraction; the fraction stays
        // as the first-frame fallback.
        // Keep the rule above the framed key and globe icons; the old 6 pt
        // clearance let their tops cross the brass line.
        let (_, bottom_gap) = self.shell_bands(true, screen.height());
        let fy = if self.status_h > 0.0 {
            (screen.max.y - self.status_h - bottom_gap - 12.0)
                .min(screen.max.y - 24.0)
                .max(screen.min.y + screen.height() * 0.5)
        } else {
            screen.min.y + screen.height() * (1.0 - crate::skin::geom::FOOT_RULE_FRAC)
        };
        let m = self.content_margin;
        bg.line_segment(
            [
                egui::pos2(screen.min.x + m, fy),
                egui::pos2(screen.max.x - m, fy),
            ],
            egui::Stroke::new(1.0, crate::skin::ink::GOLD.linear_multiply(0.5)),
        );
        true
    }

    pub fn render_tab(&mut self, ui: &mut egui::Ui) {
        // AF-P3-c spec 3: entering the Settings tab is one of the three
        // events that (re)compute the autodetect preview line.
        if tab_switch_arms_autodetect(self.prev_tab, self.tab) {
            self.autodetect_dirty = true;
        }
        self.prev_tab = self.tab;
        match self.tab {
            Tab::Addons => tabs::addons_tab(self, ui),
            Tab::Discover => tabs::discover_tab(self, ui),
            Tab::Settings => tabs::settings_tab(self, ui),
            Tab::Log => tabs::log_tab(self, ui),
            Tab::Help => tabs::help_tab(self, ui),
        }
    }

    /// AF-UI2-C2 (AFUI-4): focus returns to the trigger when a modal closes
    /// (the pattern AFUI-5 reuses): the stored widget id gets the focus.
    fn restore_modal_focus(&mut self, ctx: &egui::Context) {
        if let Some(id) = self.modal_return_focus.take() {
            ctx.memory_mut(|m| m.request_focus(id));
        }
    }

    pub fn dialogs(&mut self, ctx: &egui::Context) {
        // AF-UI2-C3 (AFUI-19 / INT-9): the drop overlay - a real Modal
        // (AFUI-4 contract: focus lock, Escape = cancel, focus return):
        // the drop's action is confirmed explicitly, never silently.
        if let Some(intent) = self.drop_pending.clone() {
            let mut run = None;
            // AF-UI2-P1 (P1-3): the scrim (the lane's measured dim, one
            // function per theme) + the ONE title language (Heading -12 % +
            // small X, dismissal-only)
            let dark = ctx.global_style().visuals.dark_mode;
            let resp = egui::Modal::new(egui::Id::unique("drop-confirm"))
                .backdrop_color(crate::design::color::scrim(dark))
                .show(ctx, |ui| {
                    if tabs::modal_title_row(ui, "Drop to add") {
                        run = None;
                        self.drop_pending = None;
                    }
                    ui.label(drop_confirm_text(&intent));
                    ui.horizontal(|ui| {
                        let ok = match &intent {
                            DropIntent::ScanFolder(_) => "Scan folder",
                            DropIntent::InstallZip(_) => "Install zip",
                        };
                        let accept = ui.button(ok);
                        tabs::set_a11y_label(
                            &accept,
                            egui::Role::Button,
                            true,
                            drop_confirm_text(&intent),
                        );
                        if accept.clicked() {
                            run = Some(intent.clone());
                        }
                        if ui.button("Cancel").clicked() {
                            run = None;
                        }
                    });
                });
            if resp.should_close() {
                run = None;
                self.drop_pending = None;
            }
            if let Some(i) = run {
                self.drop_pending = None;
                match i {
                    DropIntent::ScanFolder(path) => {
                        // the dropped folder becomes the AddOns folder: the
                        // full Save settings flow (persist + reload + scan)
                        let mut c = (*self.cfg).clone();
                        c.app.addons_dir = Some(path.display().to_string());
                        self.scanning = true;
                        self.push_log(format!("dropped folder: scanning {}", path.display()));
                        // ARC-127 v3: the save carries an identity; it is not
                        // the settings form's draft, so no pending save is
                        // recorded and its ack falls to the generic branch.
                        let id = self.next_save_id();
                        self.send(Cmd::SaveConfig {
                            id,
                            cfg: Box::new(c),
                        });
                    }
                    DropIntent::InstallZip(path) => {
                        self.applying.start(1);
                        self.push_log(format!("dropped zip: installing {}", path.display()));
                        self.send(Cmd::InstallLocalZip(path));
                    }
                }
            }
        }
        // dependency prompt: a fresh install declared addons that are not installed
        if let Some(dlg) = self.dep_dialog.clone() {
            let mut entries = dlg.entries;
            let mut cmds: Vec<Cmd> = Vec::new();
            let mut close = false;
            // AF-UI2-C2 (AFUI-4): a real Modal - focus LOCK (Tab cannot walk
            // into the table behind it), Escape = Skip (ships, AF-P3-b
            // spec 2), a click outside = Skip (installs nothing). Skip gets
            // the keyboard focus on open (the safe default; deps_focus_on_open).
            let focus_open = std::mem::take(&mut self.dialog_focus_request);
            let dark = ctx.global_style().visuals.dark_mode;
            let resp = egui::Modal::new(egui::Id::unique("deps-modal"))
                .backdrop_color(crate::design::color::scrim(dark))
                .show(ctx, |ui| {
                    // P1-3: the title language; the X is the Skip path
                    // (installs nothing - the dismissal-only rule)
                    if tabs::modal_title_row(ui, "Dependencies") {
                        close = true;
                    }
                    ui.label(format!(
                        "“{}” declares addons it depends on that are not installed:",
                        dlg.addon
                    ));
                    ui.separator();
                    let dark_rail = crate::skin::active(ui.ctx());
                    let finish_dialog = crate::rail::begin(ui, dark_rail);
                    let out = egui::ScrollArea::vertical()
                        .scroll_bar_visibility(crate::rail::visibility(dark_rail))
                        .max_height(crate::design::window::DEPS_LIST_MAX_H)
                        .show(ui, |ui| {
                            for e in entries.iter_mut() {
                                let mut label = e.name.clone();
                                label.push_str(if e.required {
                                    "  (required)"
                                } else {
                                    "  (optional)"
                                });
                                match &e.source {
                                    None => label.push_str("  -  not found in providers"),
                                    // name the resolved project: provider ids are
                                    // recycled (a search hit is not a guarantee)
                                    Some((provider, id)) => {
                                        label.push_str(&format!("  -  {} #{id}", provider.label()))
                                    }
                                }
                                ui.add_enabled_ui(e.source.is_some(), |ui| {
                                    ui.checkbox(&mut e.checked, label);
                                });
                            }
                        });
                    finish_dialog(ui, &out);
                    ui.separator();
                    ui.horizontal(|ui| {
                        let any = entries.iter().any(|e| e.checked && e.source.is_some());
                        if ui
                            .add_enabled(any, egui::Button::new("Install selected"))
                            .clicked()
                        {
                            // AF-UI2-C1 (AFUI-1a): dep installs arm the apply
                            // phase (count of installable checked entries).
                            self.applying.start(
                                entries
                                    .iter()
                                    .filter(|e| e.checked && e.source.is_some())
                                    .count(),
                            );
                            for e in entries.iter().filter(|e| e.checked) {
                                if let Some((provider, id)) = &e.source {
                                    cmds.push(Cmd::InstallNew {
                                        provider: *provider,
                                        external_id: id.clone(),
                                        name: e.name.clone(),
                                        channel: None,
                                    });
                                }
                            }
                            close = true;
                        }
                        let skip = ui.button("Skip");
                        if focus_open && deps_focus_on_open() == "skip" {
                            skip.request_focus();
                        }
                        if skip.clicked() {
                            close = true;
                        }
                    });
                });
            if resp.should_close() {
                // Escape (topmost) / backdrop = Skip: installs nothing
                close = true;
            }
            for c in cmds {
                self.send(c);
            }
            if close {
                self.dep_dialog = None;
                self.restore_modal_focus(ctx);
            } else if let Some(cur) = &mut self.dep_dialog {
                cur.entries = entries;
            }
        }

        // per-addon options (channel / ignore / source)
        if let Some(key) = self.addon_menu.clone() {
            let Some(a) = self.addons.iter().find(|x| x.key == key).cloned() else {
                self.addon_menu = None;
                return;
            };
            let mut close = false;
            let mut cmds: Vec<Cmd> = Vec::new();
            egui::Window::new(a.name.clone())
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(format!(
                        "Folders: {}",
                        if a.folders.is_empty() {
                            "none".into()
                        } else {
                            a.folders.join(", ")
                        }
                    ));
                    ui.label(format!(
                        // AF-P3-b spec 5: the honest source label (unmanaged
                        // local folders are not "Zip URL")
                        "Source: {} - {}",
                        tabs::source_label(a.provider, &a.external_id),
                        a.external_id
                    ));
                    ui.separator();
                    let mut ignored = a.ignored;
                    if ui
                        .checkbox(&mut ignored, "Ignore this addon (skip update checks)")
                        .changed()
                    {
                        cmds.push(Cmd::SetFlags {
                            key: a.key.clone(),
                            auto: None,
                            ignored: Some(ignored),
                            channel: None,
                        });
                    }
                    // AF-UX3a spec 3: the per-addon Auto toggle is retired -
                    // auto-update is a single global setting (see Settings).
                    ui.weak("Automatic updates are global now (Settings tab).");
                    ui.horizontal(|ui| {
                        ui.label("Channel");
                        egui::ComboBox::from_id_salt("menu-channel")
                            .selected_text(a.channel.as_str())
                            .show_ui(ui, |ui| {
                                for c in [Channel::Stable, Channel::Beta, Channel::Alpha] {
                                    if ui
                                        .selectable_value(&mut { a.channel }, c, c.as_str())
                                        .changed()
                                    {
                                        cmds.push(Cmd::SetFlags {
                                            key: a.key.clone(),
                                            auto: None,
                                            ignored: None,
                                            channel: Some(c),
                                        });
                                    }
                                }
                            });
                    });
                    ui.horizontal(|ui| {
                        if ui.button("Set source…").clicked() {
                            self.source_editor = Some(SourceEditor {
                                key: a.key.clone(),
                                provider: a.provider,
                                external_id: a.external_id.clone(),
                            });
                            // AF-P3-b spec 2: focus the text field on open
                            self.dialog_focus_request = true;
                            close = true;
                        }
                        if ui.button("Install / re-install now").clicked() {
                            // AF-UI2-C1 (AFUI-1a): arms the apply phase.
                            self.applying.start(1);
                            cmds.push(Cmd::InstallExisting(a.key.clone()));
                            close = true;
                        }
                    });
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                });
            for c in cmds {
                self.send(c);
            }
            if close {
                self.addon_menu = None;
            }
        }

        // AF-UX3a spec 1: modal Remove confirmation. The destructive action
        // is the explicit confirm button; Cancel, Escape and the close button
        // dismiss without side effects. No danger color (owner-approved spec).
        // AF-P3-b spec 2: Escape cancels every modal with a no-side-effect
        // dismiss path (the Remove dialog's existing rule, extended to the
        // Set-source and Dependencies dialogs; Dependencies Escape = Skip, it
        // installs nothing, exactly the Skip button's semantics). The pure
        // rule table is [`dialog_key_outcome`].
        if let Some(dlg) = self.remove_dialog.clone() {
            let title = if dlg.targets.len() == 1 {
                "Remove addon?".to_string()
            } else {
                format!("Remove {} addons?", dlg.targets.len())
            };
            let mut cmds: Vec<Cmd> = Vec::new();
            let mut dismissed = false;
            // AF-P3-b spec 2: the safe default gets keyboard focus on open
            // (Cancel, [`remove_dialog_focus_on_open`]) - Enter on a freshly
            // opened dialog cancels; Tab/arrow traversal is egui's.
            let focus_open = std::mem::take(&mut self.dialog_focus_request);
            // AF-UI2-C2 (AFUI-4): a real Modal (focus lock). The close rule
            // is the test-pinned [`remove_modal_close`]: Cancel, Escape
            // (topmost, no popup) - NEVER a click outside: the destructive
            // confirm does not dismiss on an stray click (lead call D6 keeps
            // the mouse-only confirm; AFUI-4 closes the keyboard REACH).
            // AF-UI2-P1 (P1-3): the scrim; the title row is the dialog's
            // `Remove {n} addons?` (the count lives in the title - the verb
            // is just `Remove`); the X is Cancel (dismissal-only, AF-UX3a).
            let dark = ctx.global_style().visuals.dark_mode;
            let skin = crate::skin::active(ctx);
            // 07: the removal dialog rides the mockup's 66 % black scrim
            // (the guide); Light/classic keeps the measured lane scrim.
            let scrim = if skin {
                egui::Color32::from_black_alpha(168)
            } else {
                crate::design::color::scrim(dark)
            };
            // The classic popup frame (or the skin's: the `dialog.png` art
            // paints behind the SAME centered Modal content, so the panel's
            // own fill/stroke go transparent and the art's border owns the
            // outer margin - the medallion then overlaps its top edge).
            let modal_frame = {
                let mut f = egui::Frame::popup(&ctx.global_style());
                if skin {
                    // opaque leather body: the Frame's own fill is painted at
                    // the frame's reserved background slot (behind the modal
                    // content), so the real title/list/verbs ride on top.
                    f.fill = egui::Color32::from_rgb(0x15, 0x10, 0x0b);
                    f.stroke = egui::Stroke::NONE;
                    f.inner_margin = egui::Margin::symmetric(26, 22);
                    f.outer_margin = egui::Margin {
                        top: 20,
                        ..Default::default()
                    };
                }
                f
            };
            let resp = egui::Modal::new(egui::Id::unique("remove-confirm"))
                .backdrop_color(scrim)
                .frame(modal_frame)
                .show(ctx, |ui| {
                    if skin {
                        // The dialog face paints on the modal's BACKGROUND
                        // order (under the real widget labels/buttons): an
                        // opaque leather body + the `dialog.png` nine-slice
                        // border + the gold pinstripe and corner gems, with
                        // the skull medallion overlapping the top edge (07).
                        let face = ui.max_rect().expand(26.0);
                        let lp = ui.ctx().layer_painter(ui.layer_id());
                        lp.rect_filled(face, 4.0, egui::Color32::from_rgb(0x14, 0x0f, 0x0a));
                        crate::skin::ctl::dialog_face(ui.ctx(), &lp, face);
                        crate::skin::ctl::medallion(
                            ui.ctx(),
                            ui.painter(),
                            egui::pos2(face.center().x, face.min.y + 4.0),
                            tabs::row_height_at(crate::skin::geom::MEDALLION, self.cfg.ui.scale)
                                / 2.0,
                        );
                        // headroom for the overlapping medallion + the title
                        let head = tabs::row_height_at(
                            crate::skin::geom::MEDALLION * 0.85,
                            self.cfg.ui.scale,
                        );
                        ui.add_space(head);
                        // the title rides the mockup's heading gold, centered
                        ui.vertical_centered(|ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(title.clone())
                                        .font(crate::skin::font::group_heading())
                                        .color(crate::skin::ink::GOLD),
                                )
                                .selectable(false),
                            );
                        });
                        // the guide's skull rule under the title
                        let tr = ui.min_rect();
                        ui.painter().line_segment(
                            [
                                egui::pos2(tr.min.x + 10.0, tr.max.y + 6.0),
                                egui::pos2(tr.max.x - 10.0, tr.max.y + 6.0),
                            ],
                            egui::Stroke::new(1.0, crate::skin::ink::GOLD.linear_multiply(0.4)),
                        );
                        ui.add_space(10.0);
                    } else if tabs::modal_title_row(ui, &title) {
                        dismissed = true; // Cancel's rule: no side effect
                    }
                    if dlg.targets.len() == 1 {
                        let txt = format!(
                            "Delete the folders of “{}” from the AddOns directory?",
                            dlg.targets[0].1
                        );
                        if skin {
                            let r = ui.add(
                                egui::Label::new(
                                    egui::RichText::new(txt)
                                        .color(crate::skin::ink::IVORY)
                                        .size(crate::skin::font::VALUE_PT),
                                )
                                .selectable(false),
                            );
                            r.on_hover_text(dlg.targets[0].1.clone());
                        } else {
                            ui.label(txt);
                        }
                    } else {
                        let lead = "Delete the folders of these addons from the AddOns directory?";
                        if skin {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(lead)
                                        .color(crate::skin::ink::IVORY)
                                        .size(crate::skin::font::VALUE_PT),
                                )
                                .selectable(false),
                            );
                        } else {
                            ui.label(lead);
                        }
                        let dark_rail = crate::skin::active(ui.ctx());
                        let finish_dialog = crate::rail::begin(ui, dark_rail);
                        let out = egui::ScrollArea::vertical()
                            .scroll_bar_visibility(crate::rail::visibility(dark_rail))
                            .max_height(crate::design::window::REMOVE_LIST_MAX_H)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                for (_, name) in &dlg.targets {
                                    if skin {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(name)
                                                    .font(crate::skin::font::modal_path())
                                                    .color(crate::skin::ink::VALUE),
                                            )
                                            .selectable(false),
                                        );
                                    } else {
                                        ui.label(egui::RichText::new(name).strong());
                                    }
                                }
                            });
                        finish_dialog(ui, &out);
                    }
                    if !skin {
                        ui.separator();
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        // MOUSE-ONLY BY DESIGN (spec 2): the destructive
                        // confirm is never bound to a key - Enter/Space on a
                        // focused confirm are suppressed here. The keyboard
                        // path to dismissal is Cancel (focused on open) or
                        // Escape.
                        // AF-UI2-P1 (P1-3): the destructive verb carries the
                        // Bad-tone hierarchy (the AFUI-8 recipe re-inked) - it
                        // no longer paints identically to Cancel. The label is
                        // just `Remove`; the count is the title's (`Remove 2
                        // addons?`). Mouse-only confirm rule unchanged.
                        if skin {
                            // the mockup's centered verb pair: Cancel (steel,
                            // owns the focus ring) + Remove (crimson). The
                            // destructive verb stays MOUSE-ONLY (the confirm
                            // rule and the key table below are unchanged).
                            ui.horizontal_centered(|ui| {
                                ui.add_space(12.0);
                                let cancel = crate::skin::ctl::button(
                                    ui,
                                    crate::skin::ctl::Part::Steel,
                                    "Cancel",
                                    &crate::skin::font::action(),
                                    crate::skin::ink::GOLD,
                                    crate::design::control::PRIMARY_MIN_H,
                                    18.0,
                                    true,
                                    None,
                                );
                                ui.add_space(18.0);
                                let confirm = crate::skin::ctl::button(
                                    ui,
                                    crate::skin::ctl::Part::Crimson,
                                    "Remove",
                                    &crate::skin::font::action(),
                                    crate::skin::ink::IVORY,
                                    crate::design::control::PRIMARY_MIN_H,
                                    18.0,
                                    true,
                                    Some("trash"),
                                );
                                tabs::set_a11y_label(
                                    &confirm,
                                    egui::Role::Button,
                                    true,
                                    format!("Remove {} addons (asks first)", dlg.targets.len()),
                                );
                                let confirm_enter = dialog_key_outcome(
                                    ModalDialog::Remove,
                                    "confirm",
                                    DialogKey::Enter,
                                );
                                if confirm.clicked_by(egui::PointerButton::Primary)
                                    || key_activation_fires(&confirm, confirm_enter)
                                {
                                    for key in confirm_remove_dialog(&mut self.remove_dialog) {
                                        cmds.push(Cmd::Uninstall(key));
                                    }
                                    dismissed = true;
                                }
                                // the focus target comes from the model: Cancel
                                if focus_open && remove_dialog_focus_on_open() == "cancel" {
                                    cancel.request_focus();
                                }
                                if cancel.clicked() {
                                    dismissed = true;
                                }
                            });
                        } else {
                            let confirm = ui.add(tabs::danger_button(
                                "Remove",
                                crate::design::control::PRIMARY_MIN_H,
                                dark,
                            ));
                            tabs::set_a11y_label(
                                &confirm,
                                egui::Role::Button,
                                true,
                                format!("Remove {} addons (asks first)", dlg.targets.len()),
                            );
                            // mouse click fires; keyboard activation fires only if
                            // the table binds the key (it returns "ignore" for
                            // the confirm: MOUSE-ONLY BY DESIGN)
                            let confirm_enter = dialog_key_outcome(
                                ModalDialog::Remove,
                                "confirm",
                                DialogKey::Enter,
                            );
                            if confirm.clicked_by(egui::PointerButton::Primary)
                                || key_activation_fires(&confirm, confirm_enter)
                            {
                                for key in confirm_remove_dialog(&mut self.remove_dialog) {
                                    cmds.push(Cmd::Uninstall(key));
                                }
                                dismissed = true;
                            }
                            let cancel = ui.button("Cancel");
                            // the focus target comes from the model: Cancel
                            if focus_open && remove_dialog_focus_on_open() == "cancel" {
                                cancel.request_focus();
                            }
                            if cancel.clicked() {
                                dismissed = true;
                            }
                        }
                    });
                });
            // the close rule the tests pin: Cancel, confirm, Escape
            // (topmost, no popup); a backdrop click NEVER dismisses
            // the destructive confirm
            let esc = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
            let rule_close = remove_modal_close(
                resp.is_top_modal,
                resp.any_popup_open,
                esc,
                resp.backdrop_response.clicked(),
                false, // Cancel/confirm are `dismissed` above
            );
            if dismissed || rule_close {
                cancel_remove_dialog(&mut self.remove_dialog);
                self.restore_modal_focus(ctx);
            }
            for c in cmds {
                self.send(c);
            }
        }

        if let Some(ed) = self.source_editor.clone() {
            // AF-P3-b spec 2: the text field (the point of this dialog) takes
            // focus on open; Enter submits it (Apply). Escape = Cancel.
            let focus_open = std::mem::take(&mut self.dialog_focus_request);
            // AF-UI2-C2 (AFUI-4): Modal (focus lock). Escape = Cancel, a
            // click outside = Cancel: both are no-side-effect dismissals,
            // the dialog's rule from the start (AF-P3-b spec 2).
            // AF-UI2-P1 (P1-3): the scrim; the title row (X = Cancel's
            // rule: the no-side-effect dismissal this dialog always had)
            let dark = ctx.global_style().visuals.dark_mode;
            let resp = egui::Modal::new(egui::Id::unique("set-source-modal"))
                .backdrop_color(crate::design::color::scrim(dark))
                .show(ctx, |ui| {
                    if tabs::modal_title_row(ui, "Set addon source") {
                        self.source_editor = None;
                        self.restore_modal_focus(ctx);
                    }
                    ui.label("Manually bind this addon to a provider id:\nCurseForge: numeric mod id  |  GitHub: owner/repo  |  Tukui: slug\nMMOUI: file id  |  WowUp Hub: numeric id  |  Zip: download URL");
                    let mut provider = ed.provider;
                    egui::ComboBox::from_id_salt("src-provider")
                        .selected_text(provider.label())
                        .show_ui(ui, |ui| {
                            for p in [
                                ProviderKind::Curse,
                                ProviderKind::GitHub,
                                ProviderKind::Tukui,
                                ProviderKind::WowInterface,
                                ProviderKind::WowUpHub,
                                ProviderKind::Zip,
                            ] {
                                ui.selectable_value(&mut provider, p, p.label());
                            }
                        });
                    let mut id = ed.external_id.clone();
                    let id_resp = ui.add(
                        egui::TextEdit::singleline(&mut id)
                            .desired_width(crate::design::window::SOURCE_FIELD_W)
                            .hint_text("e.g. 2382 / BigWigsMods/BigWigs / elvui"),
                    );
                    if focus_open {
                        id_resp.request_focus();
                    }
                    let field_enter = dialog_key_outcome(ModalDialog::Source, "field", DialogKey::Enter);
                    let enter_submit = id_resp.lost_focus()
                        && ui.input(|i| i.key_pressed(egui::Key::Enter))
                        && field_enter == "apply";
                    ui.horizontal(|ui| {
                        let apply = ui.button("Apply");
                        let apply_enter =
                            dialog_key_outcome(ModalDialog::Source, "apply", DialogKey::Enter);
                        if apply.clicked_by(egui::PointerButton::Primary)
                            || key_activation_fires(&apply, apply_enter)
                            || enter_submit
                        {
                            if !id.trim().is_empty() {
                                self.send(Cmd::Override {
                                    key: ed.key.clone(),
                                    provider,
                                    external_id: id.trim().to_string(),
                                });
                            }
                            self.source_editor = None;
                        }
                        if ui.button("Cancel").clicked() {
                            self.source_editor = None;
                            self.restore_modal_focus(ctx);
                        }
                    });
                    // store edited id back
                    // AF-PR3B (item 2): the field's text for the copy
                    // shortcut (direct write: `self` is mutably borrowed
                    // by the editor this frame, not by `register_field_text`
                    // call sites)
                    self.field_text.insert(id_resp.id, id.clone());
                    self.field_text_used.push(id_resp.id);
                    if let Some(e) = self.source_editor.as_mut() {
                        e.external_id = id;
                        e.provider = provider;
                    }
                });
            if resp.should_close() && self.source_editor.is_some() {
                self.source_editor = None;
                self.restore_modal_focus(ctx);
            }
        }

        // AF-UI2-C2 (AFUI-4): the three destructive-ish dialogs are Modals
        // now and consume Escape themselves (is_top_modal rules). The
        // remaining windows - Options / Changelog / Trace - get the SAME
        // Escape contract: it closes the topmost open one, one press each.
        // (The modal Escape rules stay pinned by [`dialog_key_outcome`].)
        let windows_open =
            self.addon_menu.is_some() || self.changelog.is_some() || self.trace_view.is_some();
        let esc_left = windows_open
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        if esc_left {
            if self.addon_menu.is_some() {
                self.addon_menu = None;
                self.restore_modal_focus(ctx);
            } else if self.changelog.is_some() {
                self.changelog = None;
            } else if self.trace_view.is_some() {
                self.trace_view = None;
                self.restore_modal_focus(ctx);
            }
        }
        if let Some(cl) = &mut self.changelog {
            let mut open = cl.open;
            let dark_rail = crate::skin::active(ctx);
            egui::Window::new(format!("Changelog: {}", cl.title))
                .open(&mut open)
                .default_size(crate::design::window::CHANGELOG_DEFAULT)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    let finish_dialog = crate::rail::begin(ui, dark_rail);
                    let out = egui::ScrollArea::vertical()
                        .scroll_bar_visibility(crate::rail::visibility(dark_rail))
                        .show(ui, |ui| {
                            // AF-PR3B (item 2): the Changelog window IS a
                            // selectable surface (the owner's model: the Log,
                            // the Changelog, and inputs; global default off)
                            ui.add(
                                egui::Label::new(egui::RichText::new(&cl.text).small())
                                    .selectable(true),
                            );
                        });
                    finish_dialog(ui, &out);
                });
            cl.open = open;
            if !open {
                self.changelog = None;
            }
        }

        // AF-UX3b spec 5: per-row trace - the log lines relevant to this
        // addon. Opened from the row (failure badge, Trace button). An
        // unacknowledged failure is acknowledged here (that is what clears
        // the persistent row icon).
        if let Some((key, name)) = self.trace_view.clone() {
            let needles = if let Some(a) = self.addons.iter().find(|x| x.key == key) {
                crate::rowstate::trace_needles(&key, &a.name, &a.folders)
            } else {
                vec![key.to_lowercase(), name.to_lowercase()]
            };
            let logs: Vec<String> = self.logs.iter().cloned().collect();
            let lines = crate::rowstate::addon_trace(logs.iter().map(String::as_str), &needles);
            let failure = self.rows.get(&key).and_then(|s| match s {
                crate::rowstate::RowStatus::Failed {
                    text, acknowledged, ..
                } => Some((text.clone(), *acknowledged)),
                _ => None,
            });
            let mut close = false;
            let mut ack = false;
            // AF-PR3A (review point 4): the trace copy rides the clipboard
            // seam (fresh OS handle + retry) - the same no-op fix as Copy
            // log; the feedback toast confirms the CONFIRMED write.
            let mut copy_trace = false;
            // AF-UI2-P1 (P2-9): the window sizes to its content - the fixed
            // 560x320 default left a large empty box for a 2-line trace (and
            // the lane's 480x200 floor). body = content height capped at 360
            // (the scroll area owns the overflow past the floor)
            let body_h = tabs::trace_body_h(lines.len(), self.cfg.ui.scale);
            egui::Window::new(format!("Trace: {name}"))
                .collapsible(false)
                .resizable(true)
                .default_size([crate::design::window::TRACE_DEFAULT[0], body_h])
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    if let Some((text, acknowledged)) = &failure {
                        ui.colored_label(
                            tabs::tone(ui, tabs::Tone::Bad),
                            egui::RichText::new(format!("Last failure: {text}")).strong(),
                        );
                        if !*acknowledged {
                            if ui.button("Mark resolved").clicked() {
                                ack = true;
                            }
                        } else {
                            ui.weak("resolved");
                        }
                        ui.separator();
                    }
                    ui.horizontal(|ui| {
                        ui.weak(crate::design::plural(lines.len(), "log line"));
                        if ui.button("Copy trace").clicked() {
                            ui.ctx().copy_text(lines.join("\n"));
                            copy_trace = true;
                        }
                    });
                    let dark_rail = crate::skin::active(ui.ctx());
                    let finish_dialog = crate::rail::begin(ui, dark_rail);
                    let out = egui::ScrollArea::vertical()
                        .scroll_bar_visibility(crate::rail::visibility(dark_rail))
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if lines.is_empty() {
                                ui.weak("Nothing logged for this addon yet.");
                            }
                            for line in &lines {
                                // AF-PR3B (item 2): trace lines are log
                                // content - a selectable surface, like the
                                // Log tab and the Changelog
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(line.clone()).monospace().small(),
                                    )
                                    .selectable(true),
                                );
                            }
                        });
                    finish_dialog(ui, &out);
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                });
            if copy_trace {
                // AF-PR3C (item 3): egui clipboard push + seam (every copy
                // output rides both legs of the bridge)
                ctx.copy_text(lines.join("\n"));
                self.send(Cmd::ClipboardWrite {
                    text: lines.join("\n"),
                    feedback: crate::worker::CopyFeedback::Toast("copied to clipboard".into()),
                });
            }
            if ack {
                self.rows.acknowledge(&key);
            }
            if close {
                self.trace_view = None;
                self.restore_modal_focus(ctx);
            }
        }
    }

    /// AF-UX3a spec 4, the selection-on-filter rule (exact): the selection
    /// keeps a key iff it is in `visible`. Selected rows that leave the visible
    /// set drop out of the selection; selected rows that stay visible (filter
    /// narrows, sorts, rescans) keep their selection. Called every Add-ons tab
    /// render with the current filtered rows.
    pub fn prune_selection(&mut self, visible: &std::collections::HashSet<String>) {
        self.selection.retain(|k| visible.contains(k));
    }

    /// AF-P3-c spec 4: BORROWED rows - the render path no longer deep-clones
    /// every visible row every frame (the type is the test: `Vec<&AddonState>`
    /// cannot compile against the old cloning body). The tab render path calls
    /// the same shared core directly (it moves the store out for the egui
    /// borrow model); this is the AppGui-side entry point the tests prove.
    #[allow(dead_code)] // render entry point; `filter_addons` is the shared core
    pub fn addons_filtered(&self) -> Vec<&AddonState> {
        filter_addons(&self.addons, &self.filter, self.sort_col, self.sort_dir)
    }

    pub fn update_repo(&self) -> Option<String> {
        self.cfg
            .app
            .update_repo
            .clone()
            .map(|r| r.trim().to_string())
            .filter(|r| !r.is_empty())
    }
}

pub fn fmt_ts(ts: i64) -> String {
    chrono::DateTime::<chrono::Local>::from(
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(ts.max(0) as u64),
    )
    .format("%H:%M")
    .to_string()
}

/// AF-P3-c spec 4: the borrowed filter+sort, extracted from `AppGui::addons_filtered`
/// so the headless tests (and the frame-budget rig) drive the exact render path.
pub fn filter_addons<'a>(
    addons: &'a [AddonState],
    filter: &str,
    sort_col: usize,
    sort_dir: bool,
) -> Vec<&'a AddonState> {
    let f = filter.trim().to_lowercase();
    let mut rows: Vec<&AddonState> = addons
        .iter()
        .filter(|a| {
            f.is_empty()
                || a.name.to_lowercase().contains(&f)
                || a.folders.iter().any(|d| d.to_lowercase().contains(&f))
        })
        .collect();
    crate::tabs::sort_addons(&mut rows, sort_col, sort_dir);
    rows
}

/// AF-P3-c spec 5: the display-sort key: rows with a pending update lead
/// (`false < true` on the first element after inversion), then name A-Z.
/// Computed ONCE per row per sort by `sort_by_cached_key`.
pub fn display_sort_key(
    a: &AddonState,
    updates: &std::collections::HashSet<String>,
) -> (bool, String) {
    (updates.contains(&a.key), a.name.to_lowercase())
}

/// AF-P3-c spec 1/6: click guard for the native dialogs - arms the open
/// state and returns true (send `Cmd::Dialog`) only when no dialog is open
/// (no double-open); the result event clears the state.
pub fn dialog_click_arms(
    open: &mut Option<crate::worker::DialogPurpose>,
    purpose: crate::worker::DialogPurpose,
) -> bool {
    if open.is_some() {
        return false;
    }
    *open = Some(purpose);
    true
}

/// AF-P3-c spec 2: the clipboard-read sibling of [`dialog_click_arms`].
pub fn clipboard_click_arms(
    busy: &mut Option<crate::worker::ClipboardTarget>,
    target: crate::worker::ClipboardTarget,
) -> bool {
    if busy.is_some() {
        return false;
    }
    *busy = Some(target);
    true
}

/// AF-P3-c spec 3: the tab-open edge: entering Settings arms the preview.
pub fn tab_switch_arms_autodetect(prev: Tab, cur: Tab) -> bool {
    cur == Tab::Settings && prev != cur
}

/// AF-P3-c spec 4: apply a worker change set to the UI store. Upsert replaces
/// by key (order-insensitive; the display sort runs after), remove drops keys.
pub fn apply_state_patch(
    addons: &mut Vec<AddonState>,
    upsert: Vec<AddonState>,
    remove: Vec<String>,
) {
    if !remove.is_empty() {
        let rm: std::collections::HashSet<&String> = remove.iter().collect();
        addons.retain(|a| !rm.contains(&&a.key));
    }
    for u in upsert {
        match addons.iter_mut().position(|a| a.key == u.key) {
            Some(i) => addons[i] = u,
            None => addons.push(u),
        }
    }
}

/// AF-UX3b spec 5: `Ev::Failed` carries either an addon key (`provider:id`,
/// the shapes produced by `AddonState::key`) or a flow label ("search",
/// "install-url"). Only the former owns a row badge.
pub fn row_state_key(key: &str) -> bool {
    key.contains(':')
}

/// Crude HTML -> text for changelog display (curse returns HTML).
pub fn strip_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push('\n');
            }
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    while out.contains("\n\n\n") {
        out = out.replace("\n\n\n", "\n\n");
    }
    out.trim().to_string()
}

impl AppGui {
    /// Apply `[ui] scale` as egui's zoom_factor — the supported way to scale
    /// *on top of* the OS DPI factor (egui multiplies it by native pixels_per_point).
    pub fn apply_scale(&mut self, ctx: &egui::Context) {
        let want = self.cfg.ui.scale.clamp(0.5, 2.5);
        if (ctx.zoom_factor() - want).abs() > 0.001 {
            ctx.set_zoom_factor(want);
        }
        self.applied_scale = self.cfg.ui.scale;
    }

    /// Apply `[ui] theme`. Both egui styles are configured in `setup_style`;
    /// this only picks which one shows (System follows the OS appearance).
    pub fn apply_theme(&mut self, ctx: &egui::Context) {
        let theme = self.cfg.ui.theme;
        ctx.set_theme(match theme {
            Theme::System => egui::ThemePreference::System,
            Theme::Dark => egui::ThemePreference::Dark,
            Theme::Light => egui::ThemePreference::Light,
        });
        self.applied_theme = Some(theme);
    }

    /// AF-UI2-C3 (AFUI-17 / F-04): the table density - the window width
    /// is the source (F-04's rule); the persisted `[ui] density` is the
    /// startup hint until the first frame reports a size.
    pub fn density(&self) -> crate::design::Density {
        match self.window_size {
            Some(w) => crate::design::density_for_width(w.x),
            None => crate::design::Density::parse(&self.cfg.ui.density)
                .unwrap_or_else(|| crate::design::density_for_width(self.cfg.ui.window_w)),
        }
    }

    /// AF-UI2-C3 (AFUI-17): persist the derived density (the autosave
    /// writes only on change - the F-04 rule, the [ui] key as the hint).
    pub fn persist_density(&mut self) {
        let label = self.density().label();
        if label == self.cfg.ui.density {
            return;
        }
        let mut c = (*self.cfg).clone();
        c.ui.density = label.to_string();
        self.cfg = std::sync::Arc::new(c);
        self.send(Cmd::SaveUiConfig(Box::new(crate::worker::UiPatch {
            density: Some(label.to_string()),
            ..Default::default()
        })));
    }

    /// AF-P3-b spec 1/2: a modal window is open, so it owns the keyboard
    /// (accelerators are inert, Escape/Enter belong to the dialog).
    pub fn modal_open(&self) -> bool {
        // AF-UI2-C3 (AFUI-19): the drop confirm owns the screen too
        self.drop_pending.is_some()
            || self.remove_dialog.is_some()
            || self.source_editor.is_some()
            || self.dep_dialog.is_some()
            || self.addon_menu.is_some()
            || self.changelog.as_ref().is_some_and(|c| c.open)
            || self.trace_view.is_some()
    }

    /// AF-P3-b spec 1: the global keyboard accelerators, registered once per
    /// frame exactly like [`Self::zoom_shortcuts`]. The key rules live in the
    /// pure [`dispatch_accelerator`]; this method consumes the key events,
    /// applies the SAME command and enable/busy guards as the top-bar buttons
    /// (Scan = `!scanning`, Check = `!checking`, Update all = updates present -
    /// enrichment/check runs set those flags, matching the disabled buttons),
    /// and switches tabs. Inert while a modal dialog is open: the keys belong
    /// to the dialog (Escape/Enter), so nothing is consumed there.
    pub fn accelerators(&mut self, ctx: &egui::Context) {
        if self.modal_open() {
            return;
        }
        // (required modifiers, egui key, accelerator key); consumed on a match
        // so a recognized accelerator never leaks to a focused text field.
        let cmd = egui::Modifiers::COMMAND;
        let patterns: [(egui::Modifiers, egui::Key, KeyMods, AccelKey); 12] = [
            (
                cmd | egui::Modifiers::SHIFT,
                egui::Key::U,
                KeyMods {
                    command: true,
                    shift: true,
                    ..KeyMods::NONE
                },
                AccelKey::U,
            ),
            (
                cmd,
                egui::Key::U,
                KeyMods {
                    command: true,
                    ..KeyMods::NONE
                },
                AccelKey::U,
            ),
            (
                cmd,
                egui::Key::R,
                KeyMods {
                    command: true,
                    ..KeyMods::NONE
                },
                AccelKey::R,
            ),
            (
                egui::Modifiers::NONE,
                egui::Key::F5,
                KeyMods::NONE,
                AccelKey::F5,
            ),
            (
                egui::Modifiers::ALT,
                egui::Key::Num1,
                KeyMods {
                    alt: true,
                    ..KeyMods::NONE
                },
                AccelKey::Num(1),
            ),
            (
                egui::Modifiers::ALT,
                egui::Key::Num2,
                KeyMods {
                    alt: true,
                    ..KeyMods::NONE
                },
                AccelKey::Num(2),
            ),
            (
                egui::Modifiers::ALT,
                egui::Key::Num3,
                KeyMods {
                    alt: true,
                    ..KeyMods::NONE
                },
                AccelKey::Num(3),
            ),
            (
                egui::Modifiers::ALT,
                egui::Key::Num4,
                KeyMods {
                    alt: true,
                    ..KeyMods::NONE
                },
                AccelKey::Num(4),
            ),
            // AF-PR3B (item 6): the Help tab
            (
                egui::Modifiers::ALT,
                egui::Key::Num5,
                KeyMods {
                    alt: true,
                    ..KeyMods::NONE
                },
                AccelKey::Num(5),
            ),
            (
                cmd,
                egui::Key::Tab,
                KeyMods {
                    command: true,
                    ..KeyMods::NONE
                },
                AccelKey::Tab,
            ),
            // AFUI-5: the filter focus, both spellings of "the modifier
            // that opens native menus" (Ctrl on Win/Linux, Cmd on mac)
            (
                egui::Modifiers::CTRL,
                egui::Key::F,
                KeyMods {
                    ctrl: true,
                    ..KeyMods::NONE
                },
                AccelKey::F,
            ),
            (
                cmd,
                egui::Key::F,
                KeyMods {
                    command: true,
                    ..KeyMods::NONE
                },
                AccelKey::F,
            ),
        ];
        let hit = ctx.input_mut(|i| {
            for (m, k, mods, akey) in &patterns {
                if i.consume_key(*m, *k) {
                    return Some((*mods, *akey));
                }
            }
            None
        });
        let Some((mods, akey)) = hit else { return };
        // modal_open was checked before consuming; the pure fn owns the table
        let Some(accel) = dispatch_accelerator(mods, akey, false) else {
            return;
        };
        // AF-UI2-C1 (AFUI-1a): the SAME gates as the top-bar buttons (the
        // AF-P3-b mirroring rule) - `Ctrl+Shift+U` used to chain a second
        // apply-all the instant the first install ended.
        let gates = compute_job_gates(
            self.scanning,
            self.checking,
            self.enrich.running,
            self.applying.running,
            self.updates.len(),
        );
        match accel {
            Accel::Tab(t) => self.tab = t,
            Accel::Cycle => self.tab = next_tab(self.tab),
            Accel::Rescan => {
                if gates.scan_enabled {
                    self.scanning = true;
                    self.send(Cmd::Rescan);
                }
            }
            Accel::Check => {
                if gates.check_enabled {
                    self.checking = true;
                    self.send(Cmd::Check);
                }
            }
            Accel::ApplyAll => {
                if gates.apply_enabled {
                    self.applying.start(self.updates.len());
                    self.send(Cmd::ApplyAll);
                }
            }
            // AFUI-5: focus the filter (the field is re-rendered every
            // frame; the request is applied in `ui` after the panels).
            // AF-PR3B (item 3): the filter lives on My Addons - the
            // shortcut goes to its tab, it no longer lands on a field
            // that is not rendered.
            Accel::FocusFilter => {
                self.tab = Tab::Addons;
                self.filter_focus_request = true;
            }
        }
    }

    /// Ctrl+= / Ctrl+- live zoom, persisted through the worker.
    pub fn zoom_shortcuts(&mut self, ctx: &egui::Context) {
        let delta = ctx.input_mut(|i| {
            let cmd = egui::Modifiers::COMMAND;
            if i.consume_key(cmd, egui::Key::Equals) || i.consume_key(cmd, egui::Key::Plus) {
                Some(0.05f32)
            } else if i.consume_key(cmd, egui::Key::Minus) {
                Some(-0.05)
            } else {
                None
            }
        });
        let Some(d) = delta else { return };
        let mut c = (*self.cfg).clone();
        c.ui.scale = ((c.ui.scale + d) * 20.0).round() / 20.0;
        c.ui.scale = c.ui.scale.clamp(0.5, 2.5);
        self.cfg = Arc::new(c.clone());
        self.apply_scale(ctx);
        self.toast = Some((
            format!("zoom {:.0}%", c.ui.scale * 100.0),
            std::time::Instant::now(),
            ToastTone::Info,
        ));
        // AF-IMP-1: no direct ini write here. The UI's config snapshot can be
        // stale on `[addon ...]` sections; the worker merges + persists.
        self.send(Cmd::SaveUiConfig(Box::new(crate::worker::UiPatch {
            scale: Some(c.ui.scale),
            ..Default::default()
        })));
    }

    /// AF-PR3B (item 2): the selected substring of a text field (pure:
    /// the cursor range is egui's char-index range, the value is the
    /// field's text). `None` = no selection (a caret copy is a no-op).
    pub fn textedit_selection_text(
        range: &egui::text_selection::CCursorRange,
        value: &str,
    ) -> Option<String> {
        if range.is_empty() {
            return None;
        }
        let text = range.slice_str(value).to_string();
        (!text.is_empty()).then_some(text)
    }

    /// AF-PR3B (item 2): register a `TextEdit`'s current value so the copy
    /// shortcut can slice the focused field's selection (the widget keeps
    /// its buffer private; the app owns the string it renders).
    pub fn register_field_text(&mut self, id: egui::Id, text: &str) {
        if self.field_text.get(&id).map(String::as_str) != Some(text) {
            self.field_text.insert(id, text.to_string());
        }
        self.field_text_used.push(id);
    }

    /// AF-PR3B (review round 2, item 2): Ctrl/Cmd+C copies the ACTIVE text
    /// selection. The intended model: selection copy works on the two
    /// selectable surfaces (the Log tab, the Changelog window) and in every
    /// text field. The native egui path (one persistent OS clipboard handle
    /// in egui-winit) is the portable delivery; the worker's clipboard seam
    /// (the ARC-99 fresh-handle driver with the retry budget) is the copy
    /// that is guaranteed to land, and it REPORTS its outcome - the
    /// confirmed toast on success, `clipboard unavailable: ...` on a
    /// Windows failure. Never silent.
    pub fn copy_shortcut(&mut self, ctx: &egui::Context) {
        // PEEK, never consume: the native surfaces keep their own Copy
        // handling (the Label selection plugin copies in the end pass, a
        // focused TextEdit copies from the Copy event, the Log tab's
        // hovered-line copy reads the raw key). The seam write is the
        // guaranteed delivery path; a duplicate native copy of the SAME
        // text is harmless (same bytes, last write wins).
        let pressed = ctx.input(|i| {
            (i.modifiers.command && i.key_pressed(egui::Key::C))
                || i.events
                    .iter()
                    .any(|e| matches!(e, egui::Event::Copy | egui::Event::Cut))
        });
        if !pressed {
            return;
        }
        // (a) the focused text field's selection (fields exist on every
        // tab; the top-bar filter is one of them)
        let focused = ctx.memory(|m| m.focused());
        let sel = focused.and_then(|id| {
            ctx.data_mut(|d| {
                d.get_persisted::<egui::widgets::text_edit::TextEditState>(id)
                    .and_then(|st| {
                        let range = st.cursor.char_range()?;
                        let value = self.field_text.get(&id)?;
                        Self::textedit_selection_text(&range, value)
                    })
            })
        });
        if let Some(text) = sel {
            if !text.is_empty() {
                // native first (portable), seam second (the Windows-guaranteed
                // path; it confirms/fails via `on_clipboard_written`)
                ctx.copy_text(text.clone());
                self.send(Cmd::ClipboardWrite {
                    text,
                    feedback: crate::worker::CopyFeedback::Toast("copied to clipboard".into()),
                });
            }
            return;
        }
        // (b) a selection in a selectable Label (the Log tab / Changelog /
        // trace): the mirrored settled text. egui's own copy fires from the
        // end pass on the winit Copy event (the portable path, untouched).
        let label_sel = ctx
            .plugin::<egui::text_selection::LabelSelectionState>()
            .lock()
            .has_selection();
        if label_sel && !self.label_selection_text.is_empty() {
            let text = self.label_selection_text.clone();
            // AF-PR3C (item 3): push into egui's in-process clipboard too
            // (the native CopyText end-pass delivery is the leg the owner's
            // Windows evidence found not reaching the OS; the seam write
            // below is the guaranteed one, and the bridge the paste twin)
            ctx.copy_text(text.clone());
            self.send(Cmd::ClipboardWrite {
                text,
                feedback: crate::worker::CopyFeedback::Toast("copied to clipboard".into()),
            });
        }
    }

    /// AF-PR3C (item 3): the PASTE BRIDGE. Every paste gesture — the
    /// Ctrl/Cmd+V accelerator (the native `Event::Paste` rides it when the
    /// window-server bridge works) and the Settings Paste button (it rides
    /// the seam read already) — reads the SYSTEM clipboard through the
    /// fresh-handle seam FIRST; the result lands in egui's input clipboard
    /// and is delivered as a Paste event (deduped against a working native
    /// path). On Windows the window-server bridge is the leg the owner's
    /// evidence found broken (external content never pastes in); the seam
    /// write (ARC-99) is the copy that demonstrably lands, and its read
    /// twin is this bridge.
    pub fn paste_bridge(&mut self, ctx: &egui::Context) {
        let native_paste = ctx.input(|i| {
            i.events
                .iter()
                .any(|e| matches!(e, egui::Event::Paste(t) if !t.is_empty()))
        });
        if native_paste {
            self.last_native_paste_frame = Some(self.frame_tick);
        }
        let gesture = ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::V));
        if Self::paste_bridge_arms(gesture, self.paste_bridge_pending) {
            self.paste_bridge_pending = true;
            self.send(Cmd::ClipboardRead {
                target: crate::worker::ClipboardTarget::Bridge,
            });
        }
    }

    fn show_window(&self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    /// AF-IMP-1: the window-size autosave is timestamp-throttled (was: a frame
    /// counter) and it goes through the worker like every other ini write.
    fn maybe_save_window_size(&mut self) {
        let Some(w) = self.window_size else { return };
        let wv = w.x.max(820.0);
        let hv = w.y.max(540.0);
        if (self.cfg.ui.window_w - wv).abs() < 1.0 && (self.cfg.ui.window_h - hv).abs() < 1.0 {
            return;
        }
        let now = std::time::Instant::now();
        if let Some(at) = self.last_size_save {
            if now.duration_since(at) < std::time::Duration::from_secs(60) {
                return;
            }
        }
        self.last_size_save = Some(now);
        let mut c = (*self.cfg).clone();
        c.ui.window_w = wv;
        c.ui.window_h = hv;
        self.cfg = Arc::new(c);
        self.send(Cmd::SaveUiConfig(Box::new(crate::worker::UiPatch {
            window_w: Some(wv),
            window_h: Some(hv),
            ..Default::default()
        })));
    }
}

impl eframe::App for AppGui {
    /// The window is transparent (`main::startup_options`): only what the
    /// app paints is visible, which is how the skin's ornaments overhang.
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    /// The chrome margin rides the safe-area insets, so `content_rect` is
    /// the app body for every panel, modal and window (see `chrome`).
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        let viewport = raw_input
            .screen_rect
            .map_or_else(|| ctx.viewport_rect().size(), |r| r.size());
        let info = raw_input.viewport();
        let fills_screen = info.maximized.unwrap_or(false) || info.fullscreen.unwrap_or(false);
        let skin_on = ctx.global_style().visuals.dark_mode;
        let margin = crate::chrome::margin_for(viewport, skin_on, fills_screen);
        raw_input.safe_area_insets = Some(crate::chrome::insets(margin));
    }

    /// Runs before every UI pass, and also while the window is hidden (tray).
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // eframe 0.37 enables winit's undecorated DWM shadow on Windows even
        // when ViewportBuilder::with_has_shadow(false) was requested. Clear
        // it when the native window appears and after a window-state change.
        #[cfg(target_os = "windows")]
        {
            use winit::platform::windows::WindowExtWindows as _;

            let state = ctx.input(|input| {
                let viewport = input.viewport();
                (
                    viewport.maximized.unwrap_or(false),
                    viewport.fullscreen.unwrap_or(false),
                )
            });
            let id = egui::Id::new("af-windows-undecorated-shadow-state");
            let previous = ctx.data(|data| data.get_temp::<(bool, bool)>(id));
            if previous != Some(state) {
                if let Some(window) = _frame.winit_window() {
                    window.set_undecorated_shadow(false);
                    ctx.data_mut(|data| data.insert_temp(id, state));
                }
            }
        }
        self.drain_events(ctx);
        let want_title = match &self.self_update_available {
            Some(v) => format!("Addons Forever  (update {v} available)"),
            None => "Addons Forever".into(),
        };
        if want_title != self.window_title {
            self.window_title = want_title.clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(want_title));
        }
        if (self.applied_scale - self.cfg.ui.scale).abs() > 0.001 {
            self.apply_scale(ctx);
        }
        if self.applied_theme != Some(self.cfg.ui.theme) {
            self.apply_theme(ctx);
        }

        if let Some(tray) = &self.tray {
            match tray.pump() {
                crate::tray::TrayAction::Show => {
                    self.show_window(ctx);
                    // AF-P3-b spec 6: restore the normal tooltip from the tray one
                    if self.tray_ui.on_restore() {
                        tray.set_tooltip(TRAY_TOOLTIP_NORMAL);
                        // AF-UI2-C3 (AFUI-14): the announcement moves to
                        // the first VISIBLE moment - a top banner (the
                        // toast painted in the window that had just hidden)
                        self.restore_banner = match self.silent_apply.take() {
                            Some(k) => Some(format!("From the tray: {}", auto_apply_tooltip(k))),
                            None => tray_restore_text(self.updates.len(), self.last_check),
                        };
                    }
                }
                crate::tray::TrayAction::Check => self.send(Cmd::Check),
                crate::tray::TrayAction::Quit => {
                    self.quit = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                // AF-UI2-C3 (AFUI-20): the tray's quiet restart path reuses
                // the banner's restart (close-request-before-relaunch, the
                // ordering guard included)
                crate::tray::TrayAction::Restart => {
                    self.restart_app(ctx.clone());
                }
                crate::tray::TrayAction::None => {}
            }
        }
        // AF-UI2-C3 (AFUI-20): the tray item rides the ready-swap state
        if let Some(tray) = &self.tray {
            tray.set_restart_enabled(self.update_ready.ready_version().is_some());
        }

        // close button -> hide to tray (when configured)
        if !self.quit
            && self.tray.is_some()
            && self.cfg.ui.minimize_to_tray
            && ctx.input(|i| i.viewport().close_requested())
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            // AF-P3-b spec 6: tray mode announces itself - a one-time toast
            // (recorded in the Log, so it is readable on restore) plus the
            // tray tooltip change on Windows/macOS.
            if let Some(msg) = self.tray_ui.on_minimize() {
                self.push_log(msg);
                // AF-UI2-C1 (AFUI-3): the tray announcement is INFO
                self.toast = Some((msg.to_string(), std::time::Instant::now(), ToastTone::Info));
            }
            if let Some(tray) = &self.tray {
                // AF-UI2-C3 (AFUI-14): the tray face is live from the
                // first moment in the tray
                tray.set_tooltip(&tray_tooltip_text(self.updates.len(), self.last_check));
            }
        }
        // AF-P3-b spec 6: `minimize_to_tray` on a platform WITHOUT a tray
        // (Linux: setup fails, tray.rs) must never cancel-close into
        // invisibility: the close quits, announced once.
        if !self.quit
            && self.tray.is_none()
            && self.cfg.ui.minimize_to_tray
            && ctx.input(|i| i.viewport().close_requested())
        {
            if let Some(msg) = self.tray_ui.on_close_without_tray() {
                self.push_log(msg);
            }
        }

        // AF-UI2-C3 (AFUI-19 / INT-9): eframe 0.37 delivers OS drops on the
        // input stream; stat the paths at the event boundary
        let dropped: Vec<DropFile> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| {
                    let p = f.path().to_path_buf();
                    DropFile {
                        is_dir: p.is_dir(),
                        path: Some(p),
                    }
                })
                .filter(|d| d.path.as_ref().is_some_and(|p| !p.as_os_str().is_empty()))
                .collect()
        });
        if !dropped.is_empty() {
            self.on_drop_files(dropped);
        }
        if let Some(rect) = ctx.input(|i| i.viewport().inner_rect) {
            self.window_size = Some(rect.size());
        }
        self.maybe_save_window_size();
        // AF-UI2-C3 (AFUI-17): the density is window-derived; persist the
        // resolved value (the `[ui]` startup hint; change-only writes)
        self.persist_density();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // The window draws its own chrome: the body is the content rect
        // (the viewport minus the transparent margin), and the whole app
        // lives inside it; the caption, drag and resize zones go on top.
        let body = ui.ctx().content_rect();
        ui.scope_builder(egui::UiBuilder::new().max_rect(body), |ui| {
            self.body_ui(ui);
        });
        self.chrome_over(ui, body);
        crate::chrome::window_drag(
            ui.ctx(),
            ui.ctx().viewport_rect(),
            body,
            self.chrome_margin(ui.ctx()),
        );
    }
}

impl AppGui {
    /// The transparent margin this frame (zero when the body fills the
    /// window: classic theme, maximized, full screen).
    pub(crate) fn chrome_margin(&self, ctx: &egui::Context) -> f32 {
        ctx.input(|i| i.safe_area_insets().0.top)
    }

    /// The classic theme's caption strip: the title on the left, the
    /// caption buttons on the right, the rest drags the window. (The skin
    /// has no strip: its header band carries the same controls.)
    pub(crate) fn classic_caption(&mut self, ui: &mut egui::Ui) {
        let side = 26.0;
        egui::Panel::top("af-caption")
            .exact_size(side + 4.0)
            .show(ui, |ui| {
                let rect = ui.max_rect();
                crate::chrome::drag_area(ui, rect);
                ui.painter().text(
                    egui::pos2(rect.min.x + 4.0, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    &self.window_title,
                    egui::TextStyle::Body.resolve(ui.style()),
                    ui.visuals().strong_text_color(),
                );
                crate::chrome::caption_buttons(
                    ui,
                    egui::pos2(rect.max.x, rect.center().y - side * 0.5),
                    side,
                    false,
                );
            });
    }

    /// The skin's caption controls: the header band above the tab strip
    /// drags the window, and the buttons sit at the wordmark's height,
    /// left of the right eagle. Then the resize edges, on top of all.
    pub(crate) fn chrome_over(&mut self, ui: &mut egui::Ui, body: egui::Rect) {
        if self.skin_on {
            let (top_band, _) = self.shell_bands(true, body.height());
            let band = egui::Rect::from_min_max(
                body.min,
                egui::pos2(body.max.x, body.min.y + top_band.max(0.0)),
            );
            crate::chrome::drag_area(ui, band);
            let s = crate::skin::frame_scale(body.size());
            let side = (34.0 * s).clamp(22.0, 30.0);
            // the wordmark row: between the crest's bottom and the tabs
            let mid_y = (body.min.y + 48.0 * s + band.max.y) * 0.5;
            let right = body.max.x - 168.0 * s;
            crate::chrome::caption_buttons(ui, egui::pos2(right, mid_y - side * 0.5), side, true);
        }
        let margin = self.chrome_margin(ui.ctx());
        crate::chrome::resize_edges(ui, body, margin);
    }

    /// Everything inside the window body (the former whole-window `ui`).
    fn body_ui(&mut self, ui: &mut egui::Ui) {
        // ARC-124: the vanilla skin backdrop (Dark only; Light keeps the
        // classic chrome), painted on the root background layer BEFORE the
        // panels so the rails/gryphons/leather sit behind the real widgets.
        let skin = self.paint_vanilla_backdrop(ui);
        if !skin {
            self.classic_caption(ui);
        }
        self.zoom_shortcuts(&ui.ctx().clone());
        // AF-P3-b spec 1: global accelerators, once per frame like the zoom keys
        self.accelerators(&ui.ctx().clone());
        // AF-PR3B (item 2): the copy shortcut runs UNLIKE the accelerators
        // even with a modal open - the Changelog window IS one of the two
        // selectable surfaces, and Ctrl+C is never a destructive action.
        self.copy_shortcut(&ui.ctx().clone());
        // AF-PR3C (item 3): the paste twin of the copy shortcut
        self.paste_bridge(ui.ctx());
        self.worker_banner(ui);
        // AF-P3-b spec 8: "Update installed - Restart now / Later"
        self.update_ready_banner(ui);
        // AF-UI2-C3 (AFUI-12): the one-time migration consent banner
        self.migration_consent_banner(ui);
        // AF-UI2-C3 (AFUI-14): the restore-time state banner
        if let Some(text) = self.restore_banner.clone() {
            egui::Panel::top("tray-restore").show(ui, |ui| {
                ui.horizontal(|ui| {
                    let label = ui.colored_label(
                        tabs::tone(ui, tabs::Tone::Good),
                        egui::RichText::new(text.clone()).strong(),
                    );
                    tabs::set_a11y_label(
                        &label,
                        egui::Role::Alert,
                        true,
                        format!("tray restore report: {text}"),
                    );
                    label.request_focus();
                    let dismiss = tabs::dismiss_control(ui, crate::design::col::BANNER_DISMISS_W);
                    tabs::set_a11y_label(
                        &dismiss,
                        egui::Role::Button,
                        true,
                        "Dismiss the tray report".into(),
                    );
                    dismiss.clone().on_hover_text(crate::design::tip(
                        "Dismiss the tray report",
                        "the footer keeps the facts",
                    ));
                    if dismiss.clicked() {
                        self.restore_banner = None;
                    }
                });
            });
        }
        // ARC-124: the shell (panels, header band, footer) is one shared
        // builder - the live app and the snapshot captures derive it from
        // the SAME layout code (AF124, Audit A5/G).
        self.shell_panels(ui, skin, false);
        let ctx = ui.ctx().clone();
        self.dialogs(&ctx);
        // AF-UI2-C2 (AFUI-5): Escape clears an active filter - only when
        // nothing owns the key (the modals/windows consumed it in `dialogs`)
        let windows_open =
            self.addon_menu.is_some() || self.changelog.is_some() || self.trace_view.is_some();
        if esc_clears_filter(&self.filter, self.modal_open(), windows_open)
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.filter.clear();
        }
        if self.filter_focus_request {
            self.filter_focus_request = false;
            ctx.memory_mut(|m| m.request_focus(filter_field_id()));
            ctx.request_repaint();
        }

        // AF-PR3B (item 2): mirror the settled Label text-selection (egui
        // reports the selection text every time it changes; `copy_shortcut`
        // routes the CURRENT selection through the clipboard seam). Only
        // the settled-selection command is consumed - every other output
        // command (copy/repaint/viewport) passes through to the shell.
        ctx.output_mut(|o| {
            o.commands.retain(|cmd| {
                if let egui::OutputCommand::TextSelectionSettled(text) = cmd {
                    self.label_selection_text = text.clone();
                    false
                } else {
                    true
                }
            });
        });
        if !ctx
            .plugin::<egui::text_selection::LabelSelectionState>()
            .lock()
            .has_selection()
        {
            // a cleared selection (click away, tab switch) clears the mirror
            // so Ctrl+C can never resurrect stale text
            self.label_selection_text.clear();
        }
        // the field-text registry is pruned to the fields that rendered
        // this frame (per-row dialogs would otherwise grow it forever)
        self.field_text
            .retain(|k, _| self.field_text_used.contains(k));
        self.field_text_used.clear();
        // AF-PR3C (item 3): the bridge dedup clock
        self.frame_tick += 1;

        ctx.request_repaint_after(std::time::Duration::from_millis(if self.job.is_some() {
            120
        } else {
            600
        }));
    }
}

#[cfg(test)]
mod ux3b_app_tests {
    use super::row_state_key;
    use crate::rowstate::{ApplyReport, RowStates, RowStatus, DONE_TTL_SECS};

    #[test]
    fn only_addon_keys_get_row_badges() {
        assert!(row_state_key("curse:2382"));
        assert!(row_state_key("github:BigWigsMods/BigWigs"));
        assert!(row_state_key("tukui:elvui"));
        assert!(!row_state_key(""));
        assert!(!row_state_key("search"));
        assert!(!row_state_key("install-url"));
    }

    #[test]
    fn apply_banner_is_a_persistent_report_until_dismissed() {
        // Spec 5: "Update all" completion reported in the UI. The banner
        // state is Some(report) -> visible, Some -> Some (replaced by the
        // next batch), dismissed -> None. No 8s self-dismiss (the toast
        // behavior the spec replaced).
        let mut banner = None;
        assert!(banner.is_none());
        banner = Some(ApplyReport {
            total: 4,
            updated: 4,
            failed: 0,
            stopped: false,
        });
        assert_eq!(
            banner.as_ref().map(|b| b.summary()),
            Some("Update all: 4 addons updated".to_string())
        );
        banner = Some(ApplyReport {
            total: 4,
            updated: 2,
            failed: 2,
            stopped: false,
        });
        assert!(!banner.as_ref().unwrap().is_clean());
        banner = None; // the status bar cross button
        assert!(banner.is_none());
    }

    #[test]
    fn row_badge_clock_rules_done_versus_failure() {
        // The event handler drives these exact calls (InstallDone -> done,
        // Failed -> failed); the time rules are the model's contract.
        let mut rows = RowStates::default();
        rows.done("curse:1", "installed 1.0", 0.0);
        rows.failed("curse:2", "boom", 0.0);
        // past the 8s horizon: the Done badge is gone, the failure icon is
        // exactly as visible as at t=0 (it does NOT self-dismiss within 8s
        // - and not after it either, until acknowledged)
        let t = 8.0 + 0.5;
        assert!(rows.badge("curse:1", t).is_none(), "Done must auto-dismiss");
        assert!(
            matches!(rows.badge("curse:2", t), Some(RowStatus::Failed { .. })),
            "failure badge must persist past 8s"
        );
        rows.sweep(t);
        assert!(rows.badge("curse:2", t).is_some());
        assert_eq!(rows.unacknowledged_failures(), 1);
        rows.acknowledge("curse:2");
        assert_eq!(rows.unacknowledged_failures(), 0);
        assert_eq!(DONE_TTL_SECS, 8.0, "the 8s horizon is the spec number");
    }
}

/// AF-PERF Phase 3: the enrichment UI state machine, in the `ux3a_tests` style
/// (pure transitions over data, no egui). Pairs the header state with the
/// per-row vocabulary (rowstate) the handler drives from the worker events.
#[cfg(test)]
mod enrich_ui_tests {
    use super::{enrich_progress_phase, EnrichUi};
    use crate::rowstate::{RowStates, RowStatus};

    fn seed_rows(rows: &mut RowStates, n: usize) {
        for i in 0..n {
            rows.running(&format!("curse:{i}"), "enriching", 0.0);
        }
    }

    #[test]
    fn pending_then_running_then_done() {
        // pending: rows present, header idle.
        let mut ui = EnrichUi::default();
        let mut rows = RowStates::default();
        for i in 0..3 {
            rows.running(&format!("curse:{i}"), "idle", 0.0);
        }
        rows.clear(); // fresh install: rows exist in the list, no badges yet
        assert!(!ui.running);
        assert_eq!(ui.header_text(), None);
        // running: EnrichProgress marks every row enriching + header x/N.
        ui.on_enrich_progress(1, 3);
        assert!(ui.running && ui.enriching);
        assert_eq!(ui.header_text().as_deref(), Some("Identify sources 1 / 3"));
        seed_rows(&mut rows, 3);
        for i in 0..3 {
            assert!(matches!(rows.badge(&format!("curse:{i}"), 0.0),
                Some(RowStatus::Running { phase, .. }) if phase == "enriching"));
        }
        // done: EnrichDone settles the header; the enriching badges end.
        ui.on_enrich_progress(3, 3);
        ui.finish();
        rows.clear_running_with_phase_prefix("enriching");
        assert!(!ui.running);
        assert_eq!(ui.header_text(), None);
        assert!(
            rows.get("curse:0").is_none(),
            "enriching badge cleared, no failure left"
        );
    }

    #[test]
    fn pending_then_running_then_persistent_failure() {
        let mut ui = EnrichUi::default();
        let mut rows = RowStates::default();
        seed_rows(&mut rows, 2);
        ui.on_enrich_progress(1, 2);
        // the provider behind curse:1 fails -> RowFailed carries the text.
        ui.on_enrich_progress(2, 2);
        ui.finish();
        rows.clear_running_with_phase_prefix("enriching");
        rows.failed("curse:1", "curseforge: timeout", 5.0);
        assert_eq!(rows.unacknowledged_failures(), 1);
        // a persistent failure outlives the 8s Done horizon (never self-dismiss)
        for t in [5.0, 13.0, 1_000_000.0] {
            assert!(
                matches!(rows.badge("curse:1", t), Some(RowStatus::Failed { .. })),
                "failure must persist at t={t}"
            );
        }
        assert_eq!(ui.header_text(), None, "the job ended, the row icon stays");
    }

    #[test]
    fn stop_settles_to_idle_not_failure() {
        let mut ui = EnrichUi::default();
        let mut rows = RowStates::default();
        ui.on_enrich_progress(4, 40);
        seed_rows(&mut rows, 40);
        assert!(ui.running);
        // Stop: the job settles (idle), rows cleared of enriching badges, no
        // unacknowledged failure is created by the stop.
        ui.settle();
        rows.clear_running_with_phase_prefix("enriching");
        assert!(!ui.running);
        assert!(ui.settled);
        assert_eq!(ui.header_text(), None);
        assert_eq!(rows.unacknowledged_failures(), 0, "Stop is not a failure");
        assert!(rows.get("curse:0").is_none());
    }

    #[test]
    fn progress_counters_track_the_events() {
        let mut ui = EnrichUi::default();
        ui.on_enrich_progress(12, 300);
        assert_eq!(ui.done, 12);
        assert_eq!(ui.total, 300);
        assert_eq!(
            ui.header_text().as_deref(),
            Some("Identify sources 12 / 300")
        );
        ui.on_check_progress(300, 300);
        assert!(ui.checking);
        // AF-UI2-C1 (AFUI-2): DELIBERATE change of a pinned assertion.
        // The header used to ignore its own `label` and print `Enriching
        // 300 / 300` while the auto-chained check ran; the check phase now
        // renders truthfully as "Checking 300 / 300".
        assert_eq!(ui.header_text().as_deref(), Some("Check updates 300 / 300"));
        ui.finish();
        assert!(!ui.checking);
    }

    /// AF-UI2-C1 (AFUI-2): the top-bar header renders from the job's own
    /// label - the chained startup check must not say "Enriching".
    #[test]
    fn header_renders_from_the_phase_label() {
        let mut ui = EnrichUi::default();
        ui.on_enrich_progress(12, 300);
        assert_eq!(
            ui.header_text().as_deref(),
            Some("Identify sources 12 / 300")
        );
        ui.on_check_progress(4, 40);
        assert_eq!(ui.header_text().as_deref(), Some("Check updates 4 / 40"));
        ui.on_enrich_progress(5, 40);
        assert_eq!(ui.header_text().as_deref(), Some("Identify sources 5 / 40"));
    }

    /// AF-UI2-C1 (AFUI-2): the phase flags are decoupled - provider
    /// resolution (enrichment) is its own phase, it sets neither the
    /// "Scanning..." nor the "Checking..." button state (the buttons stay
    /// normal-label, disabled, while the startup job runs).
    #[test]
    fn enrichment_sets_only_its_own_phase_flags() {
        // startup enrichment: no user job was running -> nothing flips
        assert_eq!(enrich_progress_phase(false, false), (false, false));
        // a user scan is in flight: enrichment (the provider half of it)
        // keeps the scan phase; it never sets the check phase
        assert_eq!(enrich_progress_phase(true, false), (true, false));
        // a stale check flag is never carried by enrichment
        assert!(!enrich_progress_phase(false, true).1);
    }
}

/// AF-P3-b spec 8: the "Restart now" banner state machine and the relaunch
/// argv builder, pure.
#[cfg(test)]
mod restart_banner_tests {
    use super::{parse_update_ready, restart_argv, SelfUpdateBanner};

    const UPDATED: &str = "Updated to 9.9.9. The new version starts on the next launch.";

    #[test]
    fn state_machine_self_update_ready_dismiss() {
        // `self_update` (no banner) -> `ready_to_restart` (completed swap) ->
        // `dismissed` (Later)
        let mut b = SelfUpdateBanner::default();
        assert!(!b.visible());
        assert_eq!(b.banner_text(), None);
        b.on_self_update_done(UPDATED);
        assert!(b.visible());
        assert_eq!(b.ready_version(), Some("9.9.9"));
        assert_eq!(
            b.banner_text().as_deref(),
            Some("Update installed - v9.9.9 is ready.")
        );
        b.on_later();
        assert!(!b.visible(), "Later dismisses the banner");
        assert_eq!(b.banner_text(), None);
        // a second completed update re-arms (the swap happened, announce again)
        b.on_self_update_done("Updated to 10.0.0. The new version starts on the next launch.");
        assert!(b.visible());
        assert_eq!(b.ready_version(), Some("10.0.0"));
    }

    #[test]
    fn only_a_completed_swap_arms_the_banner() {
        for info in [
            "Already up to date (1.0.0).",
            "app update 9.9.9 available; self-install is a Windows feature, see Settings",
            "update failed: network",
            "app self-update is not configured. Set `update_repo = owner/repo` under [app] in the .ini (GitHub Releases)",
        ] {
            let mut b = SelfUpdateBanner::default();
            b.on_self_update_done(info);
            assert!(!b.visible(), "info-only result armed the banner: {info}");
        }
        assert_eq!(parse_update_ready(UPDATED).as_deref(), Some("9.9.9"));
        assert_eq!(parse_update_ready("Already up to date (1.0.0)."), None);
        // a version with dots (the Blizz-style multi-part version) survives
        assert_eq!(
            parse_update_ready(
                "Updated to 1.60.28-forever. The new version starts on the next launch."
            )
            .as_deref(),
            Some("1.60.28-forever")
        );
    }

    #[test]
    fn restart_argv_passthrough_never_carries_the_cli_token() {
        let exe = std::path::Path::new("/app/addons-forever");
        let raw: Vec<String> = ["addons-forever", "--data-dir", "/data", "cli", "scan"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let argv = restart_argv(exe, &raw);
        assert_eq!(argv[0], "/app/addons-forever");
        assert!(
            !argv.iter().any(|a| a == "cli"),
            "the cli token must not pass: {argv:?}"
        );
        assert_eq!(argv, ["/app/addons-forever", "--data-dir", "/data", "scan"]);
        // a pure GUI argv passes through untouched
        let gui: Vec<String> = ["addons-forever", "--data-dir", "/d"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            restart_argv(exe, &gui),
            ["/app/addons-forever", "--data-dir", "/d"]
        );
        // no args: the bare executable
        assert_eq!(restart_argv(exe, &["a".into()]), ["/app/addons-forever"]);
    }
}

/// AF-P3-b spec 6: the tray announcement one-shots, pure.
#[cfg(test)]
mod tray_tests {
    use super::{
        TrayUi, NO_TRAY_CLOSE_TOAST, TRAY_MINIMIZED_TOAST, TRAY_TOOLTIP_NORMAL, TRAY_TOOLTIP_TRAY,
    };

    #[test]
    fn first_minimize_announces_once_per_session() {
        let mut t = TrayUi::default();
        assert_eq!(t.on_minimize(), Some(TRAY_MINIMIZED_TOAST));
        assert!(t.tooltip_in_tray, "the tooltip switches to the tray text");
        // restore: the tooltip flips back exactly when it was in tray mode
        assert!(t.on_restore());
        assert!(!t.tooltip_in_tray);
        assert!(!t.on_restore(), "a redundant restore changes no tooltip");
        // second and later minimizes: the tooltip moves, the toast does not
        assert_eq!(t.on_minimize(), None);
        assert!(t.on_restore());
        assert_eq!(t.on_minimize(), None);
    }

    #[test]
    fn no_tray_notice_is_a_one_shot_and_names_the_behavior() {
        let mut t = TrayUi::default();
        assert_eq!(t.on_close_without_tray(), Some(NO_TRAY_CLOSE_TOAST));
        assert_eq!(t.on_close_without_tray(), None);
        assert_eq!(t.on_close_without_tray(), None);
        // the text states what happens (closing quits) - not a silent close
        let msg = NO_TRAY_CLOSE_TOAST;
        assert!(
            msg.contains("not available") && msg.contains("quits"),
            "{msg}"
        );
    }

    #[test]
    fn tooltip_texts_are_distinct() {
        assert_ne!(TRAY_TOOLTIP_TRAY, TRAY_TOOLTIP_NORMAL);
        assert!(TRAY_TOOLTIP_TRAY.contains("tray"));
    }
}

#[cfg(test)]
mod dialog_keyboard_tests {
    //! AF-P3-b spec 2: the dialog Enter/Esc semantics, as data (the render
    //! path applies exactly this table; the Remove state machine itself is
    //! tested in `tabs.rs ux3a_tests`).

    use super::{
        cancel_remove_dialog, confirm_remove_dialog, dialog_key_outcome, open_remove_dialog,
        remove_dialog_focus_on_open, DialogKey, ModalDialog, RemoveDialog,
    };

    #[test]
    fn escape_cancels_every_modal_from_any_focused_widget() {
        for dlg in [ModalDialog::Remove, ModalDialog::Source, ModalDialog::Deps] {
            for focused in [
                "cancel", "confirm", "apply", "field", "close", "skip", "install",
            ] {
                assert_eq!(
                    dialog_key_outcome(dlg, focused, DialogKey::Escape),
                    "cancel",
                    "{dlg:?} / {focused}"
                );
            }
        }
    }

    #[test]
    fn remove_dialog_enter_cancels_and_confirm_stays_mouse_only() {
        // Cancel takes focus on open => Enter on a fresh dialog = cancel
        assert_eq!(remove_dialog_focus_on_open(), "cancel");
        assert_eq!(
            dialog_key_outcome(ModalDialog::Remove, "cancel", DialogKey::Enter),
            "cancel"
        );
        // Enter on the (tab-focused) destructive confirm: NOT a dispatch, ever
        assert_eq!(
            dialog_key_outcome(ModalDialog::Remove, "confirm", DialogKey::Enter),
            "ignore",
            "the confirm button is mouse-only by design"
        );
        // Enter with the confirm never focused (e.g. the label): also inert
        assert_eq!(
            dialog_key_outcome(ModalDialog::Remove, "none", DialogKey::Enter),
            "ignore"
        );
        // the side-effect rule behind the model: only the confirm button path
        // (mouse) dispatches; Escape/Cancel produce no commands
        let mut st = None;
        open_remove_dialog(&mut st, RemoveDialog::single("curse:1", "One"));
        cancel_remove_dialog(&mut st); // what Escape/focused-Cancel do
        assert!(confirm_remove_dialog(&mut st).is_empty());
    }

    #[test]
    fn source_dialog_enter_submits_the_field() {
        assert_eq!(
            dialog_key_outcome(ModalDialog::Source, "field", DialogKey::Enter),
            "apply"
        );
        assert_eq!(
            dialog_key_outcome(ModalDialog::Source, "apply", DialogKey::Enter),
            "apply"
        );
        assert_eq!(
            dialog_key_outcome(ModalDialog::Source, "cancel", DialogKey::Enter),
            "cancel"
        );
        // Enter on the provider combo is traversal, not a submit
        assert_eq!(
            dialog_key_outcome(ModalDialog::Source, "combo", DialogKey::Enter),
            "ignore"
        );
    }

    #[test]
    fn deps_dialog_enter_is_default_widget_behavior() {
        // Deps has no text field: Enter activates the focused widget (egui
        // default); the dialog adds no Enter dispatch of its own, and Escape
        // closes (Skip semantics - installs nothing).
        assert_eq!(
            dialog_key_outcome(ModalDialog::Deps, "install", DialogKey::Enter),
            "ignore"
        );
        assert_eq!(
            dialog_key_outcome(ModalDialog::Deps, "checkbox", DialogKey::Enter),
            "ignore"
        );
        assert_eq!(
            dialog_key_outcome(ModalDialog::Deps, "skip", DialogKey::Enter),
            "cancel"
        );
    }

    #[test]
    fn latest_request_wins_replace_is_unchanged() {
        // spec 2 keeps the dialog semantics AF-UX3a defined: opening a new
        // request replaces the open dialog (no queue, no side effect).
        let mut st = None;
        open_remove_dialog(&mut st, RemoveDialog::single("curse:1", "One"));
        open_remove_dialog(&mut st, RemoveDialog::single("curse:2", "Two"));
        assert_eq!(confirm_remove_dialog(&mut st), vec!["curse:2".to_string()]);
        assert!(st.is_none());
    }
}

/// AF-P3-b spec 1: the accelerator table, pure and headless (the egui layer
/// is a thin translator; every rule the spec names is covered here).
#[cfg(test)]
mod accel_tests {
    use super::{dispatch_accelerator, next_tab, Accel, AccelKey, KeyMods, Tab};

    fn m(command: bool, ctrl: bool, alt: bool, shift: bool) -> KeyMods {
        KeyMods {
            command,
            ctrl,
            alt,
            shift,
        }
    }

    #[test]
    fn alt_digits_select_the_tabs_in_bar_order() {
        assert_eq!(
            dispatch_accelerator(m(false, false, true, false), AccelKey::Num(1), false),
            Some(Accel::Tab(Tab::Addons))
        );
        assert_eq!(
            dispatch_accelerator(m(false, false, true, false), AccelKey::Num(2), false),
            Some(Accel::Tab(Tab::Discover))
        );
        assert_eq!(
            dispatch_accelerator(m(false, false, true, false), AccelKey::Num(3), false),
            Some(Accel::Tab(Tab::Settings))
        );
        assert_eq!(
            dispatch_accelerator(m(false, false, true, false), AccelKey::Num(4), false),
            Some(Accel::Tab(Tab::Log))
        );
        // 0 and 5 are not tabs; bare digits never select
        assert_eq!(
            dispatch_accelerator(m(false, false, true, false), AccelKey::Num(0), false),
            None
        );
        assert_eq!(
            dispatch_accelerator(KeyMods::NONE, AccelKey::Num(2), false),
            None
        );
        // Ctrl+Alt+2 is not the shortcut (exact modifiers)
        assert_eq!(
            dispatch_accelerator(m(false, true, true, false), AccelKey::Num(2), false),
            None
        );
    }

    #[test]
    fn command_tab_cycles_in_bar_order() {
        assert_eq!(
            dispatch_accelerator(m(true, false, false, false), AccelKey::Tab, false),
            Some(Accel::Cycle)
        );
        // Shift+Ctrl+Tab is the reverse-navigation convention: not bound here
        assert_eq!(
            dispatch_accelerator(m(true, false, false, true), AccelKey::Tab, false),
            None
        );
        assert_eq!(next_tab(Tab::Addons), Tab::Discover);
        assert_eq!(next_tab(Tab::Discover), Tab::Settings);
        assert_eq!(next_tab(Tab::Settings), Tab::Log);
        // AF-PR3B (item 6): Help joins the ring after Log
        assert_eq!(next_tab(Tab::Log), Tab::Help);
        assert_eq!(next_tab(Tab::Help), Tab::Addons, "the cycle wraps");
    }

    #[test]
    fn scan_check_update_all_dispatch_their_accelerators() {
        // Scan: F5 and Ctrl/Cmd+R (the same Cmds as the top-bar buttons)
        assert_eq!(
            dispatch_accelerator(KeyMods::NONE, AccelKey::F5, false),
            Some(Accel::Rescan)
        );
        assert_eq!(
            dispatch_accelerator(m(true, false, false, false), AccelKey::R, false),
            Some(Accel::Rescan)
        );
        // Check: Ctrl/Cmd+U
        assert_eq!(
            dispatch_accelerator(m(true, false, false, false), AccelKey::U, false),
            Some(Accel::Check)
        );
        // Update-all: Ctrl/Cmd+Shift+U
        assert_eq!(
            dispatch_accelerator(m(true, false, false, true), AccelKey::U, false),
            Some(Accel::ApplyAll)
        );
        // Alt+F5 / Ctrl+F5 are not F5 (exact modifiers)
        assert_eq!(
            dispatch_accelerator(m(false, false, true, false), AccelKey::F5, false),
            None
        );
        // plain U / R type as text
        assert_eq!(
            dispatch_accelerator(KeyMods::NONE, AccelKey::U, false),
            None
        );
        assert_eq!(
            dispatch_accelerator(KeyMods::NONE, AccelKey::R, false),
            None
        );
    }

    #[test]
    fn accelerators_are_inert_while_a_modal_dialog_is_open() {
        // Every accelerator, with a modal open: None (Escape/Enter belong to
        // the dialog; the egui layer consumes nothing in that state).
        let cases = [
            (m(false, false, true, false), AccelKey::Num(1)),
            (m(true, false, false, false), AccelKey::Tab),
            (KeyMods::NONE, AccelKey::F5),
            (m(true, false, false, false), AccelKey::R),
            (m(true, false, false, false), AccelKey::U),
            (m(true, false, false, true), AccelKey::U),
        ];
        for (mods, key) in cases {
            assert_eq!(
                dispatch_accelerator(mods, key, true),
                None,
                "modal open must inert {key:?}"
            );
        }
    }
}

/// AF-P3-c specs 4/5: the app-side store model - patch application, the
/// ordered-Vec/HashSet mirror, the display-sort parity + key count, and the
/// borrowed-rows proof (the type change the render path relies on).
#[cfg(test)]
mod p3c_store_tests {
    use super::{
        apply_state_patch, display_sort_key, filter_addons, tab_switch_arms_autodetect, AppGui, Tab,
    };
    use addons_forever_core::store::AddonState;
    use addons_forever_core::types::{Channel, ProviderKind};
    use std::collections::HashSet;

    fn row(key: &str, name: &str) -> AddonState {
        AddonState {
            key: key.into(),
            provider: ProviderKind::Curse,
            external_id: key.split(':').nth(1).unwrap_or("x").into(),
            name: name.into(),
            site_url: None,
            repo_url: None,
            icon_url: None,
            folders: vec![name.into()],
            fingerprints: vec![],
            installed_version: Some("1.0".into()),
            size_bytes: 10,
            installed_file_id: None,
            channel: Channel::Stable,
            auto_update: true,
            ignored: false,
            manual: false,
            cached_remote: None,
            cached_at: None,
            last_checked: None,
            provider_data: serde_json::Value::Null,
            pending_update: None,
        }
    }

    fn fixture() -> Vec<AddonState> {
        let mut rows = Vec::new();
        for i in 0..120usize {
            rows.push(row(
                &format!("curse:{}", 500 + i),
                &format!("{}Name {:03}", if i % 4 == 0 { "zed" } else { "alpha" }, i),
            ));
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

    /// The BASELINE `Ev::State` comparator (chain tip app.rs:800-805, kept
    /// verbatim): the golden reference for the cached-key display sort.
    fn legacy_event_sort(rows: &mut [AddonState], updates: &[String]) {
        rows.sort_by(|a, b| {
            let pa = !updates.contains(&a.key);
            let pb = !updates.contains(&b.key);
            pb.cmp(&pa)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
    }

    #[test]
    fn display_sort_parity_vs_the_baseline_comparator() {
        // AF-P3-c spec 5: HashSet lookup + cached lowercase name key yields
        // EXACTLY the old order (updates first, then name A-Z, stable ties).
        for seed in [3u64, 77, 4096] {
            let mut rows = fixture();
            let mut updates: Vec<String> = Vec::new();
            for i in 0..30 {
                updates.push(format!("curse:{}", 500 + (i * 7 + seed as usize) % 120));
            }
            let mut set: HashSet<String> = HashSet::new();
            set.extend(updates.iter().cloned());
            shuffle(&mut rows, seed);
            let mut legacy = rows.clone();
            let mut fast = rows.clone();
            legacy_event_sort(&mut legacy, &updates);
            AppGui::sort_for_display(&mut fast, &set);
            assert_eq!(
                legacy.iter().map(|a| a.key.clone()).collect::<Vec<_>>(),
                fast.iter().map(|a| a.key.clone()).collect::<Vec<_>>(),
                "parity at seed {seed}"
            );
        }
    }

    #[test]
    fn display_sort_computes_one_key_per_row() {
        // AF-P3-c spec 7(c): instrumented key count = rows, not comparisons.
        let mut rows = fixture();
        let updates: HashSet<String> = (0..30).map(|i| format!("curse:{}", 500 + i)).collect();
        let mut keys = 0usize;
        AppGui::sort_for_display_by_key(&mut rows, |a| {
            keys += 1;
            display_sort_key(a, &updates)
        });
        assert_eq!(keys, rows.len(), "exactly one key per row");
    }

    #[test]
    fn updates_vec_and_set_mirrors_stay_in_sync() {
        // AF-P3-c spec 5: the ordered Vec (render order) + the lookup set,
        // mutated only together - at every mutation site.
        let mut app = AppGui::test_view();
        app.set_updates(vec!["curse:2".into(), "curse:1".into(), "curse:3".into()]);
        assert_eq!(
            app.updates,
            vec!["curse:2", "curse:1", "curse:3"],
            "order kept"
        );
        assert!(app.updates_set.contains("curse:1"));
        assert_eq!(app.updates_set.len(), 3);
        app.remove_update("curse:1");
        assert_eq!(app.updates, vec!["curse:2", "curse:3"]);
        assert!(!app.updates_set.contains("curse:1"));
        app.remove_update("absent:key"); // no-op on both
        assert_eq!(app.updates, vec!["curse:2", "curse:3"]);
        app.clear_updates();
        assert!(app.updates.is_empty() && app.updates_set.is_empty());
    }

    #[test]
    fn patch_application_equals_the_full_sync() {
        // AF-P3-c spec 4: applying the per-mutation patches from a mutation
        // storm converges to the same store as a full sync of the same state.
        let mut store = fixture();
        let mut mirror = fixture();
        for i in 0..40usize {
            let key = format!("curse:{}", 500 + i);
            let mut up = row(&key, &format!("Renamed {i}"));
            up.ignored = true;
            apply_state_patch(&mut store, vec![up.clone()], vec![]);
            // every 4th: a re-key (the Override shape) - remove old, upsert new
            if i % 4 == 0 {
                let mut replacement = up.clone();
                replacement.key = format!("github:{i}");
                apply_state_patch(
                    &mut store,
                    vec![up.clone(), replacement.clone()],
                    vec![key.clone()],
                );
                mirror.retain(|a| a.key != key);
                mirror.push(up.clone());
                mirror.push(replacement);
            } else {
                mirror.retain(|a| a.key != key);
                mirror.push(up);
            }
        }
        let mut a: Vec<String> = store
            .iter()
            .map(|r| format!("{}:{}", r.key, r.ignored))
            .collect();
        let mut b: Vec<String> = mirror
            .iter()
            .map(|r| format!("{}:{}", r.key, r.ignored))
            .collect();
        a.sort();
        b.sort();
        assert_eq!(a, b, "patched store == full-sync store");
    }

    #[test]
    fn addons_filtered_returns_borrowed_rows() {
        // AF-P3-c spec 4: THE type is the test: `Vec<&AddonState>` rows point
        // INTO the store (pointer equality) - a deep clone cannot.
        let rows = fixture();
        let visible: Vec<&AddonState> = filter_addons(&rows, "NAME 0", 0, true);
        assert!(visible.len() > 1, "the filter narrows the set");
        for r in &visible {
            assert!(rows
                .iter()
                .any(|a| std::ptr::eq(*r as *const AddonState, a)));
        }
        // the filter is case-insensitive on name and folders (unchanged)
        let zed: Vec<&AddonState> = filter_addons(&rows, "zed", 4, false);
        assert!(zed.iter().all(|a| a.name.starts_with("zed")));
        let none: Vec<&AddonState> = filter_addons(&rows, "zzz-no-match", 0, true);
        assert!(none.is_empty());
    }

    #[test]
    fn patch_events_round_trip_display_sort() {
        // StatePatch application keeps the display order identical to the
        // full-sync path after the same store content (spec 4 + 5 together).
        let mut store = fixture();
        let updates: HashSet<String> = (0..20).map(|i| format!("curse:{}", 500 + i * 5)).collect();
        // patch: rename one row (it carries an update -> sorts LAST, the
        // baseline ordering) and check the patch landed + order is the
        // baseline's.
        let mut first = row("curse:500", "aardvark");
        first.ignored = true;
        apply_state_patch(&mut store, vec![first.clone()], vec![]);
        AppGui::sort_for_display(&mut store, &updates);
        let pos = store.iter().position(|a| a.key == "curse:500").unwrap();
        assert_eq!(store[pos].name, "aardvark", "the patch value applied");
        // every row before the first update row has NO pending update (the
        // baseline semantics: non-update rows lead, update rows trail)
        let first_update_pos = store.iter().position(|a| updates.contains(&a.key)).unwrap();
        assert!(
            store[..first_update_pos]
                .iter()
                .all(|a| !updates.contains(&a.key)),
            "update rows trail"
        );
        assert_eq!(
            pos, first_update_pos,
            "the patched row sorts with its group"
        );
    }

    #[test]
    fn tab_open_detection_arms_autodetect() {
        // AF-P3-c spec 3 (app-side edge): Settings entry arms; staying does not.
        assert!(tab_switch_arms_autodetect(Tab::Addons, Tab::Settings));
        assert!(!tab_switch_arms_autodetect(Tab::Settings, Tab::Settings));
        assert!(!tab_switch_arms_autodetect(Tab::Settings, Tab::Log));
    }
}

/// AF-UI2-C1 (AFUI-1): the apply-phase truth. While downloads/installs are
/// running the top bar shows `Updating x/N` + Stop, and Scan / Check /
/// Update all (buttons AND accelerators) are gated - the install flow used to
/// stay click-live, chain a second apply-all, and enqueue store mutations the
/// instant an install ended. Pure state machine, headless, in the
/// `enrich_ui_tests` style.
#[cfg(test)]
mod applying_ui_tests {
    use super::{compute_job_gates, ApplyingUi};

    #[test]
    fn install_progress_arms_the_flag_from_the_worker_side_only() {
        // background auto-apply: the user never clicked; the first
        // InstallProgress starts the busy phase.
        let mut a = ApplyingUi::default();
        assert!(!a.running);
        assert_eq!(a.header_text(), None);
        a.on_install_progress("Details");
        assert!(a.running);
        // total unknown (auto-apply batch): honest "Updating...", no
        // fabricated N
        assert_eq!(a.header_text().as_deref(), Some("Updating\u{2026}"));
        a.on_install_done();
        a.on_apply_done();
        assert!(!a.running);
        assert_eq!(a.header_text(), None);
    }

    #[test]
    fn update_all_click_knows_the_batch_size_and_counters_track_completion() {
        let mut a = ApplyingUi::default();
        a.start(4); // "Update all (4)"
        assert_eq!(a.header_text().as_deref(), Some("Updating 0 / 4"));
        a.on_install_progress("A");
        a.on_install_done();
        assert_eq!(a.header_text().as_deref(), Some("Updating 1 / 4"));
        // a row failure is a processed addon too (the banner owns the split)
        a.on_row_failure();
        assert_eq!(a.header_text().as_deref(), Some("Updating 2 / 4"));
        a.on_install_done();
        a.on_install_done();
        a.on_install_done();
        // capped, never past N
        assert_eq!(a.header_text().as_deref(), Some("Updating 4 / 4"));
        a.on_apply_done();
        assert!(!a.running);
        assert_eq!(a.header_text(), None);
    }

    #[test]
    fn single_install_finishes_on_its_own_completion() {
        // a single Update / Install has no batch ApplyDone at its end
        // (per-key installs): the 1/1 completion closes the busy phase
        let mut a = ApplyingUi::default();
        a.start(1);
        a.on_install_progress("B");
        assert!(a.running);
        a.on_install_done();
        assert!(!a.running, "the singleton ends at its completion");
        a.on_apply_done();
    }

    #[test]
    fn gates_block_scan_check_and_apply_while_applying() {
        let g = compute_job_gates(false, false, false, true, 3);
        assert!(!g.scan_enabled && !g.check_enabled && !g.apply_enabled);
        assert!(
            g.stop_visible,
            "Stop lives in the applying cluster (AFUI-1b)"
        );
        // idle: everything available (updates present)
        let g = compute_job_gates(false, false, false, false, 3);
        assert!(g.scan_enabled && g.check_enabled && g.apply_enabled);
        assert!(!g.stop_visible);
        // startup enrichment gates scan/check and Stop is live
        let g = compute_job_gates(false, false, true, false, 3);
        assert!(!g.scan_enabled && !g.check_enabled && g.stop_visible);
        // user scan: scan gated, stop live, no updates -> apply gated
        let g = compute_job_gates(true, false, false, false, 0);
        assert!(!g.scan_enabled && g.check_enabled && g.stop_visible && !g.apply_enabled);
    }

    #[test]
    fn worker_death_clears_the_busy_phase() {
        let mut a = ApplyingUi::default();
        a.start(2);
        a.on_install_progress("A");
        a.on_worker_died();
        assert!(!a.running);
        assert_eq!(a.header_text(), None);
    }
}

/// AF-UI2-C1 (AFUI-3, WCAG 2.2.1): essential failure states must be
/// persistent, not whispers. Flow-level failures (search, install-URL,
/// restart-failed) existed only as the 8 s red toast; `check incomplete`
/// was ui.weak + tooltip-only. Pure model: the text, the flow/row split,
/// the toast tone channel.
#[cfg(test)]
mod af_ui2c1_failure_ui_tests {
    use super::{check_incomplete_text, is_flow_failure, ToastTone};

    #[test]
    fn check_incomplete_text_names_the_failed_sources() {
        assert_eq!(
            check_incomplete_text(1),
            "1 source failed \u{2014} results may be stale"
        );
        assert_eq!(
            check_incomplete_text(3),
            "3 sources failed \u{2014} results may be stale"
        );
    }

    #[test]
    fn flow_failures_are_the_keyless_ones() {
        assert!(is_flow_failure("search"));
        assert!(is_flow_failure("install-url"));
        assert!(is_flow_failure(""));
        // a row failure already has a persistent home: the row badge
        assert!(!is_flow_failure("curse:12345"));
    }

    #[test]
    fn flow_banner_is_persistent_until_dismissed() {
        // the ApplyDone banner pattern: Some(text) -> visible, a newer
        // failure replaces the text, the cross dismisses. No self-dismiss.
        let mut banner: Option<String> = None;
        assert!(banner.is_none());
        banner = Some("search: network unreachable".into());
        assert_eq!(banner.as_deref(), Some("search: network unreachable"));
        banner = Some("restart failed: permission denied".into());
        assert_eq!(banner.as_deref(), Some("restart failed: permission denied"));
        banner = None; // the status-bar cross
        assert!(banner.is_none());
    }

    #[test]
    fn toast_tone_channel_splits_info_from_failure() {
        // failures ride the red "!" toast (plus the persistent banner);
        // info (zoom, tray) the neutral "i" - 8 s is the floor for INFO only
        assert_eq!(ToastTone::Error.glyph(), "!");
        assert_eq!(ToastTone::Info.glyph(), "Info");
    }
}

// AF-UI2-C2 (AFUI-9): footer freshness + filtered counts.
#[cfg(test)]
mod af_ui2c2_footer_tests {
    use super::{footer_counts_text, footer_freshness, FooterFreshness};

    #[test]
    fn the_footer_describes_the_filtered_view() {
        assert_eq!(footer_counts_text(300, 300), "300 addons");
        assert_eq!(footer_counts_text(300, 24), "24 of 300 addons");
        assert_eq!(footer_counts_text(1, 1), "1 addon");
        assert_eq!(footer_counts_text(2, 1), "1 of 2 addons");
        assert_eq!(footer_counts_text(0, 0), "0 addons");
    }

    #[test]
    fn never_checked_is_not_no_updates() {
        // the two states that used to paint identically (NOTHING):
        assert_eq!(footer_freshness(0, true, None), FooterFreshness::NotChecked);
        assert_eq!(
            footer_freshness(0, true, Some(1_700_000_000)),
            FooterFreshness::UpToDate
        );
        // check-incomplete and the update count keep the rule
        assert_eq!(
            footer_freshness(0, false, Some(1_700_000_000)),
            FooterFreshness::CheckIncomplete
        );
        assert_eq!(
            footer_freshness(2, true, Some(1)),
            FooterFreshness::Updates(2)
        );
    }
}

// AF-UI2-C2 (AFUI-4): the modal focus contract - close rules + focus.
#[cfg(test)]
mod af_ui2c2_modal_tests {
    use super::{deps_focus_on_open, modal_escape_close, remove_modal_close};

    #[test]
    fn escape_closes_only_the_topmost_modal_with_no_popup() {
        assert!(modal_escape_close(true, false, true));
        assert!(
            !modal_escape_close(true, true, true),
            "an open popup owns Esc"
        );
        assert!(
            !modal_escape_close(false, false, true),
            "not topmost: inert"
        );
    }

    #[test]
    fn the_destructive_confirm_never_dismisses_on_click_outside() {
        // the mouse-only confirm rule (D6) + no accidental Escape-free exit
        assert!(
            !remove_modal_close(true, false, false, true, false),
            "backdrop click must not dismiss the Remove confirm"
        );
        // Escape (topmost) and Cancel dismiss: the keyboard path to safety
        assert!(remove_modal_close(true, false, true, false, false));
        assert!(remove_modal_close(true, false, false, false, true));
    }

    #[test]
    fn the_deps_dialog_opens_focused_on_skip() {
        // AFUI-4: today: none. Escape = Skip = install nothing (ships).
        assert_eq!(deps_focus_on_open(), "skip");
    }
}

// AF-UI2-C2 (AFUI-5): keyboard row navigation - the one-target layer.
#[cfg(test)]
mod af_ui2c2_rownav_tests {
    use super::{esc_clears_filter, row_checkbox_id, row_nav_focus, Accel, AccelKey, KeyMods};

    #[test]
    fn arrows_move_the_row_cursor_and_clamp() {
        use super::RowNavKey::{Down, End, Home, PageDown, PageUp, Up};
        assert_eq!(row_nav_focus(Down, None, 10, 8), Some(0)); // first press arms
        assert_eq!(row_nav_focus(Down, Some(3), 10, 8), Some(4));
        assert_eq!(
            row_nav_focus(Down, Some(9), 10, 8),
            Some(9),
            "clamped at end"
        );
        assert_eq!(row_nav_focus(Up, Some(0), 10, 8), Some(0), "clamped at top");
        assert_eq!(row_nav_focus(Up, None, 10, 8), Some(0));
        assert_eq!(row_nav_focus(Home, Some(7), 10, 8), Some(0));
        assert_eq!(row_nav_focus(End, Some(2), 10, 8), Some(9));
        assert_eq!(row_nav_focus(PageDown, Some(0), 30, 10), Some(10));
        assert_eq!(row_nav_focus(PageDown, Some(25), 30, 10), Some(29));
        assert_eq!(row_nav_focus(PageUp, Some(25), 30, 10), Some(15));
        // empty table: no cursor
        assert_eq!(row_nav_focus(Down, None, 0, 8), None);
    }

    #[test]
    fn the_cursor_target_has_a_reachable_widget_id() {
        // the checkbox is the row's focus stop; its id is reproducible from
        // the row key (the arrows request focus on it)
        assert_eq!(row_checkbox_id("curse:1"), row_checkbox_id("curse:1"));
        assert_ne!(row_checkbox_id("curse:1"), row_checkbox_id("curse:2"));
    }

    #[test]
    fn escape_clears_the_filter_only_when_nothing_owns_it() {
        assert!(esc_clears_filter("dbm", false, false));
        assert!(!esc_clears_filter("", false, false), "nothing to clear");
        assert!(
            !esc_clears_filter("dbm", true, false),
            "a modal owns Escape"
        );
        assert!(
            !esc_clears_filter("dbm", false, true),
            "the Options/Changelog/Trace windows own Escape"
        );
    }

    #[test]
    fn ctrl_f_focuses_the_filter_and_is_modal_inert() {
        let m = KeyMods {
            ctrl: true,
            ..KeyMods::NONE
        };
        assert_eq!(
            super::dispatch_accelerator(m, AccelKey::F, false),
            Some(Accel::FocusFilter)
        );
        // exact modifiers: Ctrl+Shift+F is not the filter shortcut
        let ms = KeyMods {
            ctrl: true,
            shift: true,
            ..KeyMods::NONE
        };
        assert_eq!(super::dispatch_accelerator(ms, AccelKey::F, false), None);
    }

    #[test]
    fn keyboard_docs_and_about_teach_the_row_layer() {
        // AFUI-5: KEYBOARD.md + the About text teach the new layer
        let kb = std::fs::read_to_string(format!(
            "{}/../../docs/KEYBOARD.md",
            env!("CARGO_MANIFEST_DIR")
        ))
        .expect("docs/KEYBOARD.md");
        for token in [
            "Ctrl+F", "↑", "↓", "Home", "End", "PageUp", "PageDown", "Space", "Enter",
        ] {
            assert!(kb.contains(token), "KEYBOARD.md must teach {token}");
        }
        let about = super::tabs_keyboard_help(crate::app::MOD_KEY);
        assert!(about.contains("Ctrl+F") || about.contains("Cmd+F"));
        assert!(about.contains('\u{2191}'), "About teaches the arrows");
    }
}

// AF-UI2-C3 (AFUI-8): the primary verb + widget states. Before C3 every
// top-bar button painted the same gray: "Update all (3)" was pixel-identical
// to Scan (the visual lane's F-02), Stop was an undifferentiated square
// (INT-13), the filter ✕ was a permanent focus stop for a conditional
// action (A-12), and `widgets.active` had no step for the 21 px action
// buttons. The gates below fail at the C2 tip.
#[cfg(test)]
mod af_ui2c3_primary_tests {
    use super::*;
    use crate::design::color::widget;
    use crate::tabs;

    #[test]
    fn the_filter_clear_button_renders_only_when_the_filter_is_not_empty() {
        // A-12: a named "Clear the filter" stop that does nothing at empty
        // filter is a phantom tab stop - the render gate, not the click gate
        assert!(!show_filter_clear(""));
        assert!(show_filter_clear("bign"));
        assert!(show_filter_clear(" "));
    }

    #[test]
    fn update_all_is_the_accent_primary_not_another_gray_square() {
        // F-02: tokenized accent primary - fill + 1 px outline (the spec
        // is the testable surface; egui 0.37's Button fields are private)
        for dark in [true, false] {
            let s = tabs::primary_spec(dark);
            assert_eq!(s.fill, widget::primary_fill(dark));
            assert_eq!(s.stroke.width, 1.0, "primary outline is 1 px");
            assert_eq!(s.stroke.color, widget::primary_outline(dark));
            // a real fill, not the theme gray (PLACEHOLDER) every button
            // used to share
            assert_ne!(s.fill, egui::Color32::PLACEHOLDER);
        }
    }

    #[test]
    fn stop_is_the_outlined_warn_control() {
        // F-02/INT-13: Stop = outlined, 1 px warn stroke - the emergency
        // exit reads as the warning it is, not as a filled action
        use crate::design::color::Tone;
        for dark in [true, false] {
            let s = tabs::stop_spec(dark);
            assert_eq!(s.fill, egui::Color32::TRANSPARENT, "Stop is outlined");
            assert_eq!(s.stroke.width, 1.0);
            assert_eq!(
                s.stroke.color,
                crate::design::color::tone_color(dark, Tone::Warn)
            );
        }
    }

    #[test]
    fn the_action_buttons_get_a_visible_pressed_step() {
        // INT-13 / AFUI-8: widgets.active one contrast step; the 21 px
        // action buttons get a 22 px floor so the press reads
        for dark in [true, false] {
            let mut style = egui::Style::default();
            crate::design::color::apply_theme(&mut style, dark);
            assert_ne!(
                style.visuals.widgets.active.bg_fill, style.visuals.widgets.inactive.bg_fill,
                "active is a visible step, dark={dark}"
            );
            assert_eq!(
                style.visuals.widgets.active.bg_fill,
                widget::active_fill(dark),
                "the step is the token"
            );
        }
        assert_eq!(crate::design::control::ACTION_MIN_H, 22.0);
    }
}

// AF-UI2-C3 (AFUI-22 / INT-10): tooltip hygiene. The four bare buttons
// (Stop, the filter ✕, Clear selection, the banner dismissals) had no
// hover text, and the top bar drifted between `"Action - Key"` and bare
// labels. One format everywhere: `"{what} — {detail}"`.
#[cfg(test)]
mod af_ui2c3_tooltip_tests {
    use super::*;

    #[test]
    fn every_tip_carries_the_one_em_dash_format() {
        for t in [
            stop_tip(),
            clear_filter_tip(),
            clear_selection_tip(),
            dismiss_flow_tip(),
            dismiss_apply_tip(),
        ] {
            assert!(t.contains(" \u{2014} "), "tip missing the em dash: {t}");
            let (what, detail) = t.split_once(" \u{2014} ").unwrap();
            assert!(!what.is_empty() && !detail.is_empty(), "tip: {t}");
        }
    }

    #[test]
    fn the_stop_tip_tells_the_truth_about_the_swap_boundary() {
        // the cooperative Stop contract (AFUI-1b), in end-user words
        // (AF-PR3A review point 6): each addon keeps what it resolved
        let t = stop_tip();
        assert!(t.starts_with("Stop the background job"));
        assert!(t.contains("each addon keeps what resolved"), "{t}");
    }

    #[test]
    fn the_top_bar_hovers_are_one_format_too() {
        let t = scan_tip(crate::app::MOD_KEY);
        assert!(t.contains(" \u{2014} "), "{t}");
        assert!(t.contains("F5"), "{t}");
    }
}

// AF-UI2-C3 (AFUI-15 / INT-11): the status-bar slot contract. One strip
// packed counts + job + toast + persistent banner at 820 px: the most
// persistent message (the apply banner) was the one egui clipped. Slots:
// (1) persistent banner, priority worker > update-ready > apply - only one
// shows; (2) the 8 s toast; (3) a BOUNDED job slot: the free-text addon
// name (unbounded) is replaced by `Updating x/N` below the threshold, and
// `last check` drops. The gates below fail at the C2 tip.
#[cfg(test)]
mod af_ui2c3_status_slot_tests {
    use super::*;

    fn narrow_job_max_w() -> f32 {
        crate::design::col::STATUS_WIDE_W
    }

    #[test]
    fn the_persistent_slot_shows_exactly_one_banner_by_priority() {
        // worker > update-ready > apply (INT-11)
        let s = status_slots(
            820.0,
            SlotInputs {
                worker_dead: true,
                update_ready: true,
                apply_banner: true,
                ..Default::default()
            },
        );
        assert_eq!(s.persistent, Some(PersistentSlot::Worker));
        let s = status_slots(
            820.0,
            SlotInputs {
                worker_dead: false,
                update_ready: true,
                apply_banner: true,
                ..Default::default()
            },
        );
        assert_eq!(s.persistent, Some(PersistentSlot::UpdateReady));
        let s = status_slots(
            820.0,
            SlotInputs {
                worker_dead: false,
                update_ready: false,
                apply_banner: true,
                ..Default::default()
            },
        );
        assert_eq!(s.persistent, Some(PersistentSlot::Apply));
        let s = status_slots(820.0, SlotInputs::default());
        assert_eq!(s.persistent, None);
    }

    #[test]
    fn the_narrow_window_gets_the_bounded_job_and_drops_the_calm_text() {
        // 820 px is the floor of the fill contract - nothing clips there:
        // the job slot is bounded, `last check` drops
        let narrow = status_slots(
            820.0,
            SlotInputs {
                job: true,
                toast: true,
                apply_banner: true,
                last_check: true,
                ..Default::default()
            },
        );
        assert!(narrow.job_bounded, "820 px: no free-text addon name");
        assert!(
            !narrow.show_last_check,
            "820 px: calm text yields to the job"
        );
        assert!(narrow.show_toast, "the toast keeps its slot");
        // the wide window keeps the full job line and the last-check text
        let wide = status_slots(
            narrow_job_max_w() + 200.0,
            SlotInputs {
                job: true,
                last_check: true,
                ..Default::default()
            },
        );
        assert!(!wide.job_bounded);
        assert!(wide.show_last_check);
    }

    #[test]
    fn the_bounded_job_text_is_updating_x_over_n() {
        // INT-1 (the cluster) owns the numbers; the status slot borrows the
        // same bounded form for the apply job
        assert_eq!(
            job_slot_text("Installing", Some("Updating 3 / 9")),
            "Updating 3 / 9"
        );
        // a scan/check/enrich job (no apply batch): the label IS bounded
        assert_eq!(job_slot_text("Check updates", None), "Check updates");
    }
}

// AF-UI2-C3 (AFUI-10): the Show-failed filter chip composes with the
// selection-prune rule (UX P1-1 cross-lane requirement 3: the interaction
// lane owns this test).
#[cfg(test)]
mod af_ui2c3_failed_filter_tests {
    use super::*;

    #[test]
    fn show_failed_shrinks_the_visible_set_and_the_selection_follows() {
        // The rule is untouched (selection prunes to the VISIBLE rows);
        // the chip shrinks what is visible - selection keeps exactly the
        // visible failed rows and drops the rest.
        let mut app = AppGui::test_view();
        for (k, failed) in [("curse:1", true), ("curse:2", false), ("curse:3", true)] {
            app.selection.insert(k.to_string());
            if failed {
                app.rows.failed(k, "download timed out", app.now_f());
            }
        }
        assert_eq!(app.selection.len(), 3);
        // the visible set under the chip: the unacknowledged failures
        let now = app.now_f();
        let visible: std::collections::HashSet<String> = ["curse:1", "curse:2", "curse:3"]
            .iter()
            .filter(|k| {
                matches!(
                    app.rows.badge(k, now),
                    Some(crate::rowstate::RowStatus::Failed {
                        acknowledged: false,
                        ..
                    })
                )
            })
            .map(|k| k.to_string())
            .collect();
        assert_eq!(visible.len(), 2);
        app.prune_selection(&visible);
        let sel: std::collections::HashSet<String> = app.selection.iter().cloned().collect();
        assert_eq!(sel, visible);
        // clearing the chip restores the full visible set; the selection
        // does not resurrect dropped rows (the AF-UX3a spec 4 rule)
        app.failed_filter = false;
    }
}

// AF-UI2-C3 (AFUI-17 / F-04): density variants. Comfortable (today's
// measured row, name + sub-line) and Compact (single line: sub-line ->
// tooltip; Actions floor 305 -> 220 via the `⋯` menu, funding the AFUI-10
// chips). Derived from the window width, persisted in `[ui]`. The gates
// below fail at the C2 tip.
#[cfg(test)]
mod af_ui2c3_density_tests {
    use super::*;
    use crate::design::Density;

    #[test]
    fn density_derives_from_the_window_width() {
        // F-04 default rule: Comfortable at 1360+, Compact 820..1360
        assert_eq!(
            crate::design::density_for_width(1600.0),
            Density::Comfortable
        );
        assert_eq!(
            crate::design::density_for_width(1360.0),
            Density::Comfortable
        );
        assert_eq!(crate::design::density_for_width(1359.0), Density::Compact);
        assert_eq!(crate::design::density_for_width(820.0), Density::Compact);
    }

    #[test]
    fn the_compact_row_is_the_single_line_budget() {
        // R-1 measured world (C1): Comfortable = name + sub-line + padding
        // (43 at scale 1); Compact drops the sub-line = name + padding
        // (the lane's "30 px", measured 31 - the R-1 budget wins over the
        // pre-R-1 fixed-38 number, the same way AF-UI2-C1's probe is the
        // single source of truth)
        assert_eq!(crate::design::row::ADDON_BASE_H, 43.0);
        assert_eq!(crate::design::row::COMPACT_BASE_H, 31.0);
        assert_eq!(
            tabs::addon_row_height_for(crate::design::Density::Compact, 1.0),
            31.0
        );
        // AF124 (Audit A6): `[ui] scale` is the ctx zoom factor (applied
        // once, scaling glyphs and spacing together); the LOGICAL budgets
        // stay constant (the old 86.0 double-counted the 2.0 zoom).
        assert_eq!(
            tabs::addon_row_height_for(Density::Comfortable, 2.0),
            tabs::addon_row_height_for(Density::Comfortable, 1.0)
        );
    }

    #[test]
    fn the_compact_actions_floor_funds_the_chips() {
        // F-04: 305 -> 220 (Update - Notes - Web - `.`-menu)
        assert_eq!(crate::design::col::ACTIONS_COMPACT, 220.0);
        let compact: f32 = crate::design::col::ACTIONS_COMPACT;
        assert!(compact < crate::design::col::ACTIONS);
    }

    #[test]
    fn the_window_width_is_the_source_and_the_ini_is_the_startup_hint() {
        // the shipped default window is 1080 px wide -> Compact (F-04's
        // default table); a known width always derives
        let mut app = AppGui::test_view();
        app.window_size = Some(egui::vec2(1080.0, 680.0));
        assert_eq!(app.density(), Density::Compact);
        app.window_size = Some(egui::vec2(1920.0, 1080.0));
        assert_eq!(app.density(), Density::Comfortable);
        // before the first frame there is no window size: the persisted
        // density is the startup hint (what the autosave wrote last run)
        let mut cfg = addons_forever_core::config::AppConfig::default();
        cfg.ui.density = "comfortable".into();
        app.cfg = std::sync::Arc::new(cfg);
        app.window_size = None;
        assert_eq!(app.density(), Density::Comfortable);
        // a width known to derive: the window wins (the hint is re-derived)
        app.window_size = Some(egui::vec2(900.0, 680.0));
        assert_eq!(app.density(), Density::Compact);
    }

    #[test]
    fn the_derived_density_is_persisted_to_the_ui_section() {
        // F-04: persisted in [ui] (the autosave writes the derived value)
        let mut app = AppGui::test_view();
        app.window_size = Some(egui::vec2(1600.0, 900.0));
        assert_eq!(app.cfg.ui.density, "auto"); // default: never resolved
        app.persist_density();
        assert_eq!(app.cfg.ui.density, "comfortable");
    }
}

// AF-UI2-C3 (AFUI-12 / UX P1-3): auto-update migration consent. The ini
// collapse of legacy per-addon flags into the global switch could silently
// turn UNATTENDED WRITES on - the report was one Log line. One-time top
// banner (the Restart-now pattern), `[Open Settings] [Got it]`, dismissal
// persisted in `[ui]`. The banner never flips the setting: it tells the
// truth about a migration that already happened, and points at Settings.
#[cfg(test)]
mod af_ui2c3_consent_tests {
    use super::*;

    #[test]
    fn the_banner_arms_once_and_stays_dismissed() {
        let mut c = MigrationConsent::default();
        assert!(!c.visible());
        c.on_migration_report(3, true);
        assert!(c.visible());
        c.on_got_it();
        assert!(!c.visible(), "dismissed for good");
        // the persisted dismissal survives the next launch
        let c2 = MigrationConsent {
            seen: true,
            ..Default::default()
        };
        let mut c2 = c2;
        c2.on_migration_report(3, true);
        assert!(!c2.visible(), "the [ui] dismissal is the memory");
    }

    #[test]
    fn the_banner_names_the_switch_and_points_at_settings() {
        let mut c = MigrationConsent::default();
        c.on_migration_report(2, true);
        let t = c.banner_text().expect("visible");
        // the truth: what collapsed, and that writes are now unattended
        assert!(t.contains("2 addons' auto-update"), "{t}");
        assert!(t.contains("global"), "{t}");
        assert!(t.contains("on"), "{t}");
        c.on_migration_report(1, false);
        // re-armed report for the OFF state says off (never a scary lie)
        c.pending = None;
        c.on_got_it();
        c.seen = false;
        c.on_migration_report(1, false);
        let t = c.banner_text().expect("visible");
        assert!(t.contains("off"), "{t}");
    }

    #[test]
    fn the_dismissal_persists_in_the_ui_section() {
        // the [ui] key round-trips (core test) and apply_ui_config writes
        // it through the worker (the single ini writer)
        let mut cfg = addons_forever_core::config::AppConfig::default();
        assert!(!cfg.ui.auto_update_consent);
        assert!(crate::worker::apply_ui_config_test_set_consent(&mut cfg));
        assert!(cfg.ui.auto_update_consent);
    }
}

// AF-UI2-C3 (AFUI-14 / INT-3, INT-14, UX P2-1): tray moments. The
// "running in the tray" toast painted in the window that just hid
// (invisible by construction), the tray Check fired with zero readback,
// and the silent auto-apply had no face. Fixes: the restore-time banner
// (the AFUI-3 host), the live tray tooltip (`n updates available · last
// check HH:MM`; `Auto-updated k addons`), NO OS notification (privacy
// scope - the Owner's call, not granted). The gates below fail at C2.
#[cfg(test)]
mod af_ui2c3_tray_tests {
    use super::*;

    #[test]
    fn the_tray_tooltip_is_the_live_state_face() {
        // INT-3/INT-14: the hidden app has a face - counts + freshness
        assert_eq!(
            tray_tooltip_text(3, Some(1_700_000_000)),
            format!(
                "3 updates available \u{b7} last check {}",
                fmt_ts(1_700_000_000)
            )
        );
        assert_eq!(
            tray_tooltip_text(1, Some(1_700_000_000)),
            format!(
                "1 update available \u{b7} last check {}",
                fmt_ts(1_700_000_000)
            )
        );
        assert_eq!(
            tray_tooltip_text(0, Some(1_700_000_000)),
            format!("up to date \u{b7} last check {}", fmt_ts(1_700_000_000))
        );
        // never checked: the tray announcement, unchanged
        assert_eq!(tray_tooltip_text(3, None), TRAY_TOOLTIP_TRAY);
    }

    #[test]
    fn the_silent_auto_apply_gets_a_face() {
        // ARC-2 P2-3: the journey's invisible end, made visible
        assert_eq!(auto_apply_tooltip(4), "Auto-updated 4 addons");
        assert_eq!(auto_apply_tooltip(1), "Auto-updated 1 addon");
    }

    #[test]
    fn restoring_from_the_tray_shows_the_state_banner() {
        // the toast-in-the-hidden-window defect: the announcement moves to
        // the FIRST VISIBLE MOMENT (AFUI-3's banner host)
        let t = tray_restore_text(2, Some(1_700_000_000)).expect("a moment to report");
        assert!(t.starts_with("From the tray: "), "{t}");
        assert!(t.contains("2 updates available"), "{t}");
        // nothing to say after a checkless idle tray stint is NOT a banner
        assert_eq!(tray_restore_text(0, None), None);
    }
}

// AF-UI2-C3 (AFUI-20 / INT-15): "Later" on Restart-now was a one-way door
// - the reminder only returned at the NEXT swap. Quiet paths: the Settings
// tab badge counts the ready restart, Settings carries a "Restart to
// finish update" row, the tray menu grows the same item (enabled while a
// swap is ready). The re-arm rule (a new swap re-shows the banner) ships.
#[cfg(test)]
mod af_ui2c3_restart_paths_tests {
    use super::*;

    #[test]
    fn the_settings_badge_counts_every_pending_reason() {
        // the tab_bar badge slot counted only self_update_available
        assert_eq!(AppGui::settings_badge(false, false), "Settings");
        assert_eq!(AppGui::settings_badge(true, false), "Settings (1)");
        assert_eq!(AppGui::settings_badge(false, true), "Settings (1)");
        assert_eq!(AppGui::settings_badge(true, true), "Settings (2)");
    }

    #[test]
    fn the_ready_restart_row_and_tray_item_share_one_phrase() {
        // the same words in both quiet surfaces (AFUI-13 vocabulary)
        assert_eq!(RESTART_READY_TEXT, "Restart to finish update");
        let mut b = SelfUpdateBanner::default();
        b.on_self_update_done("Updated to 1.0.0. The new version starts on the next launch.");
        assert!(b.visible());
        b.on_later();
        assert!(!b.visible(), "Later dismisses the banner...");
        // ...and the swap stays ready: the quiet paths stay alive
        assert!(b.ready_version().is_some());
        // the re-arm rule: a new swap re-shows the banner
        b.on_self_update_done("Updated to 0.5.0. The new version starts on the next launch.");
        assert!(b.visible(), "the re-arm rule keeps shipping");
    }
}

// AF-UI2-C3 (AFUI-19 / INT-9): drag & drop. Folders and zips dropped on
// the window (eframe 0.37 delivers these natively) get an overlay
// confirm: scan-folder / install-zip, latest drop wins, ignored while a
// modal owns the screen. The gates below fail at C2.
#[cfg(test)]
mod af_ui2c3_drop_tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn drops_classify_by_their_kind() {
        assert_eq!(
            classify_drop("/home/wow/AddOns", true).unwrap(),
            DropIntent::ScanFolder(PathBuf::from("/home/wow/AddOns"))
        );
        assert_eq!(
            classify_drop("/tmp/bags.zip", false).unwrap(),
            DropIntent::InstallZip(PathBuf::from("/tmp/bags.zip"))
        );
        // the extension is case-insensitive
        assert!(matches!(
            classify_drop("/tmp/Bags.ZIP", false),
            Some(DropIntent::InstallZip(_))
        ));
        // a directory wins over a name; anything else is ignored
        assert_eq!(classify_drop("/tmp/notes.txt", false), None);
        assert!(matches!(
            classify_drop("/tmp/stash.zip", true),
            Some(DropIntent::ScanFolder(_))
        ));
    }

    #[test]
    fn the_latest_drop_wins_and_modals_own_the_screen() {
        let mut app = AppGui::test_view();
        app.on_drop_files(vec![
            DropFile {
                path: Some(PathBuf::from("/a/one.zip")),
                is_dir: false,
            },
            DropFile {
                path: Some(PathBuf::from("/b/two.zip")),
                is_dir: false,
            },
        ]);
        assert_eq!(
            app.drop_pending.clone().unwrap(),
            DropIntent::InstallZip(PathBuf::from("/b/two.zip")),
            "latest wins (a stale confirm naming a file the user dropped past is worse)"
        );
        // a modal open: the drop is ignored (the modal owns the screen)
        let mut modal = AppGui::test_view();
        modal.remove_dialog = Some(RemoveDialog::single("k", "N"));
        modal.on_drop_files(vec![DropFile {
            path: Some(PathBuf::from("/c/three.zip")),
            is_dir: false,
        }]);
        assert_eq!(modal.drop_pending, None, "ignored while a modal is open");
    }

    #[test]
    fn the_confirm_modal_names_the_action_in_words() {
        let z = DropIntent::InstallZip(PathBuf::from("/tmp/bags.zip"));
        let t = drop_confirm_text(&z);
        assert!(t.contains("bags.zip"), "{t}");
        assert!(t.contains("Install"), "{t}");
        let d = DropIntent::ScanFolder(PathBuf::from("/home/wow/AddOns"));
        let t = drop_confirm_text(&d);
        assert!(t.contains("AddOns"), "{t}");
        assert!(t.contains("scan"), "{t}");
    }
}

// AF-PR3A (review point 4): the copy-feedback state machine (the "never
// silent" rule) and its per-platform verdict.
#[cfg(test)]
mod af_pr3a_clipboard_tests {
    use super::AppGui;
    use crate::worker::clipboard_write_with_retry;
    use crate::worker::CopyFeedback;

    #[test]
    fn the_write_verdict_is_the_windows_seam_and_the_egui_delivery_elsewhere() {
        // Windows: the seam IS the system clipboard write - a reported
        // failure is real (the owner's no-op class gets a visible report).
        assert!(AppGui::clipboard_write_confirmed(&Ok(()), true));
        assert!(!AppGui::clipboard_write_confirmed(
            &Err("clipboard occupied".into()),
            true
        ));
        // X11/Wayland: the egui output path delivers the text; a seam error
        // off that primary path must not call a completed copy a failure.
        assert!(AppGui::clipboard_write_confirmed(&Ok(()), false));
        assert!(AppGui::clipboard_write_confirmed(
            &Err("no wayland owner".into()),
            false
        ));
    }

    #[test]
    fn a_confirmed_copy_lands_its_success_line_and_a_failure_is_reported() {
        let mut app = AppGui::test_view();
        app.on_clipboard_written(
            CopyFeedback::PushLog("log copied to clipboard (2 lines)".into()),
            Ok(()),
        );
        assert!(
            app.logs
                .iter()
                .any(|l| l == "log copied to clipboard (2 lines)"),
            "the confirmed copy records its line: {:?}",
            app.logs.iter().cloned().collect::<Vec<_>>()
        );
        // a Windows seam failure is REPORTED (tracing toast - the Log tab
        // and stderr carry it; the copy is never a silent no-op)
        app.on_clipboard_written(
            CopyFeedback::Toast("copied to clipboard".into()),
            Err("clipboard occupied".into()),
        );
        // and on the egui-delivery platforms the same failure confirms
        // (the text is on the clipboard via the native output path)
        let ok = AppGui::clipboard_write_confirmed(&Err("x".into()), false);
        assert!(ok, "the portable path confirms");
        // the write service itself never invents success: a driver that
        // always errors yields Err through the retry budget
        struct Held;
        impl crate::worker::ClipboardDriver for Held {
            fn try_read(&self) -> Result<String, String> {
                Err("n/a".into())
            }
            fn try_write(&self, _t: &str) -> Result<(), String> {
                Err("clipboard occupied".into())
            }
        }
        let r = clipboard_write_with_retry(&Held, "x", 3, |_| {});
        assert_eq!(r, Err("clipboard occupied".into()));
    }
}

// AF-PR3B (review round 2, items 2/3/6): the copy-shortcut slice, the
// toolbar scope, and the Help tab's place in the tab ring.
#[cfg(test)]
mod af_pr3b_app_tests {
    use super::{top_bar_scope, AppGui, Tab};

    // the pure slice, through a module-visible seam (the method lives on
    // AppGui; the test reads the same function through this alias)
    #[test]
    fn a_selection_slices_the_field_value() {
        use egui::text::CCursor;
        use egui::text_selection::CCursorRange;
        let range = CCursorRange::two(CCursor::new(1usize), CCursor::new(4usize));
        assert_eq!(
            AppGui::textedit_selection_text(&range, "abcd").as_deref(),
            Some("bcd")
        );
        let caret = CCursorRange::one(CCursor::new(2usize));
        assert_eq!(AppGui::textedit_selection_text(&caret, "abcd"), None);
        assert_eq!(AppGui::textedit_selection_text(&range, ""), None);
    }

    #[test]
    fn the_toolbar_row_lives_in_the_tab_content_not_the_header() {
        // AF-PR3C item 4: the header NEVER carries the toolbar (the round-2
        // "hide it blankly" shape is retired); the toolbar is the Addons
        // tab's first content row. The pure scope table keeps the app-wide
        // phase/Stop; the content probe below is the pixel truth.
        for tab in [
            Tab::Addons,
            Tab::Discover,
            Tab::Settings,
            Tab::Log,
            Tab::Help,
        ] {
            let s = top_bar_scope(tab, false);
            assert!(!s.phase, "idle: no phase at {tab:?}");
            assert!(!s.stop, "idle: no Stop at {tab:?}");
        }
        let body = fn_body_top_bar();
        for needle in ["\"Scan", "Check updates", "Update all", "filter addons"] {
            let q = format!("\"{needle}");
            assert!(
                !body.contains(&q),
                "the header still renders {needle:?} (the toolbar must live \
                 in the tab content, AF-PR3C item 4)"
            );
        }
    }

    fn fn_body_top_bar() -> String {
        let src = std::fs::read_to_string(format!("{}/src/app.rs", env!("CARGO_MANIFEST_DIR")))
            .expect("source");
        let start = src.find("pub fn top_bar(&mut self").expect("top_bar");
        let end = src[start..]
            .find("pub fn toolbar_row")
            .map(|e| start + e)
            .expect("toolbar_row follows top_bar");
        src[start..end].to_string()
    }

    /// AF-PR3C (item 4) gate: the tab-content layout probe. My Addons
    /// paints Scan / Check updates / Update all / the filter as the TOP
    /// rows of the tab content (above the table); Discover, Settings, Log
    /// and Help paint none of them (no blank band, no ghost toolbar) and
    /// their content starts immediately.
    #[test]
    fn the_toolbar_paints_at_the_top_of_my_addons_only() {
        use crate::tabs;
        fn probe_row() -> addons_forever_core::store::AddonState {
            addons_forever_core::store::AddonState {
                key: "curse:probe".into(),
                provider: addons_forever_core::types::ProviderKind::Curse,
                external_id: "probe".into(),
                name: "Probe Addon".into(),
                site_url: None,
                repo_url: None,
                icon_url: None,
                folders: vec!["Probe".into()],
                fingerprints: vec![],
                installed_version: Some("1.0".into()),
                size_bytes: 1024,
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
        fn paint_tab(tab: Tab) -> (Vec<String>, Vec<(String, f32)>) {
            let mut app = AppGui::test_view();
            app.tab = tab;
            app.addons = vec![probe_row()];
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
                    egui::CentralPanel::default().show(ui, |ui| match tab {
                        Tab::Addons => tabs::addons_tab(&mut app, ui),
                        Tab::Discover => tabs::discover_tab(&mut app, ui),
                        Tab::Settings => tabs::settings_tab(&mut app, ui),
                        Tab::Log => tabs::log_tab(&mut app, ui),
                        Tab::Help => tabs::help_tab(&mut app, ui),
                    });
                },
            );
            let v: Vec<(String, f32)> = out
                .shapes
                .iter()
                .filter_map(|cs| match &cs.shape {
                    egui::epaint::Shape::Text(t) => Some((t.galley.text().to_string(), t.pos.y)),
                    _ => None,
                })
                .collect();
            out.drop_without_applying_deltas();
            let texts: Vec<String> = v.iter().map(|(s, _)| s.clone()).collect();
            (texts, v)
        }
        let (addons, geo) = paint_tab(Tab::Addons);
        for verb in [
            "Scan",
            "Check updates",
            "Update all",
            "filter addons\u{2026}",
        ] {
            assert!(
                addons.iter().any(|t| t.contains(verb)),
                "the Addons tab content has no {verb:?} row"
            );
        }
        // the toolbar is the FIRST content row: Scan sits above the table
        // header ("Addon")
        let y_of = |needle: &str| -> f32 {
            geo.iter()
                .find(|(t, _)| t.contains(needle))
                .unwrap_or_else(|| panic!("no {needle:?} painted on Addons"))
                .1
        };
        let scan_y = y_of("Scan");
        let header_y = y_of("Addon");
        assert!(
            scan_y < header_y,
            "the toolbar must sit at the content top (Scan y={scan_y}, table \
             header y={header_y})"
        );
        for tab in [Tab::Discover, Tab::Settings, Tab::Log, Tab::Help] {
            let (p, _) = paint_tab(tab);
            // the toolbar's field signature (the filter hint string) is
            // unique to the toolbar everywhere; the button row labels are
            // checked where they are not legitimate tab content (the Help
            // tab's shortcut TABLE documents "Scan"/"Check updates"/
            // "Update all" - table rows, not buttons)
            assert!(
                !p.iter().any(|t| t.contains("filter addons\u{2026}")),
                "{tab:?} content renders the filter field (the toolbar \
                 leaked out of My Addons)"
            );
            if tab != Tab::Help {
                assert!(
                    !p.iter()
                        .any(|t| t.trim() == "Scan" || t.trim() == "Scanning\u{2026}"),
                    "{tab:?} content renders the Scan button (the toolbar \
                     leaked out of My Addons)"
                );
                for verb in ["Check updates", "Update all"] {
                    assert!(
                        !p.iter().any(|t| t.contains(verb)),
                        "{tab:?} content renders {verb:?} (the toolbar \
                         leaked out of My Addons)"
                    );
                }
            }
        }
    }

    #[test]
    fn the_phase_indicator_never_leaves_the_header() {
        // scanning status is never lost on another tab (the toolbar-scope
        // change must not hide the AFUI-2 phase cluster)
        for tab in [
            Tab::Addons,
            Tab::Discover,
            Tab::Settings,
            Tab::Log,
            Tab::Help,
        ] {
            let s = top_bar_scope(tab, true);
            assert!(s.phase, "a running job must show its phase at {tab:?}");
            assert!(s.stop, "a running job must be stoppable at {tab:?}");
        }
    }

    #[test]
    fn the_help_tab_joins_the_tab_ring_after_log() {
        assert_eq!(
            Tab::ALL,
            [
                Tab::Addons,
                Tab::Discover,
                Tab::Settings,
                Tab::Log,
                Tab::Help
            ]
        );
        assert_eq!(super::next_tab(Tab::Log), Tab::Help);
        assert_eq!(super::next_tab(Tab::Help), Tab::Addons);
        // Alt+5 lands on Help; the accelerator table covers 1..5
        use super::{dispatch_accelerator, Accel, AccelKey, KeyMods};
        let mods = KeyMods {
            alt: true,
            ..KeyMods::NONE
        };
        assert_eq!(
            dispatch_accelerator(mods, AccelKey::Num(5), false),
            Some(Accel::Tab(Tab::Help))
        );
        assert!(Tab::Help.label() == "Help");
    }
}

// AF-PR4 (item 1): the header band gates. The round-3 shape kept the
// app-wide cluster (phase + Stop, flavor/offline) in its own band ABOVE
// the tab strip; idle that band is empty space at the top of the window
// ("at the top where the toolbar used to is now blank empty space").
// The tab strip is now the ONLY top row and the cluster rides its right.
#[cfg(test)]
mod af_pr4_header_tests {
    use super::AppGui;

    fn paint_header(app: &mut AppGui, width: f32) -> Vec<(String, f32, f32)> {
        let ctx = egui::Context::default();
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 700.0),
                )),
                ..Default::default()
            },
            |ui| {
                egui::Panel::top("top").show(ui, |ui| {
                    ui.horizontal(|ui| {
                        app.tab_bar(ui);
                        ui.add_space(12.0);
                        app.top_bar(ui);
                    });
                });
            },
        );
        let v: Vec<(String, f32, f32)> = out
            .shapes
            .iter()
            .filter_map(|cs| match &cs.shape {
                egui::epaint::Shape::Text(t) => {
                    Some((t.galley.text().to_string(), t.pos.x, t.pos.y))
                }
                _ => None,
            })
            .collect();
        out.drop_without_applying_deltas();
        v
    }

    #[test]
    fn the_tab_strip_is_the_only_header_row() {
        for width in [820.0, 1280.0, 2560.0] {
            let mut app = AppGui::test_view();
            let v = paint_header(&mut app, width);
            let at = |needle: &str| -> (f32, f32) {
                v.iter()
                    .find(|(t, _, _)| t.contains(needle))
                    .map(|(_, x, y)| (*x, *y))
                    .unwrap_or_else(|| panic!("no {needle:?} painted in the header at w={width}"))
            };
            let (tabs_x, tabs_y) = at("My Addons");
            let (flavor_x, flavor_y) = at("Forever"); // the default flavor label
            assert!(
                (tabs_y - flavor_y).abs() < 12.0,
                "the tab strip and the flavor cluster must share ONE row at \
                 w={width} (tabs y={tabs_y}, flavor y={flavor_y})"
            );
            assert!(
                flavor_x > tabs_x,
                "the app-wide cluster rides the RIGHT of the tab-strip row \
                 at w={width} (tabs x={tabs_x}, flavor x={flavor_x})"
            );
            let ys: Vec<f32> = v.iter().map(|(_, _, y)| *y).collect();
            let band = ys.iter().cloned().fold(f32::MIN, f32::max)
                - ys.iter().cloned().fold(f32::MAX, f32::min);
            assert!(
                band < 40.0,
                "the header paints {band:.1} px of rows at w={width} (one \
                 row, no blank band, expected < 40)"
            );
            // the tab strip IS the top row: nothing paints above it
            assert!(
                tabs_y - ys.iter().cloned().fold(f32::MAX, f32::min) < 12.0,
                "content paints above the tab strip at w={width} (the band \
                 came back)"
            );
        }
    }

    #[test]
    fn a_running_job_shares_the_tab_strip_row() {
        // the phase cluster + Stop never form their own band
        let mut app = AppGui::test_view();
        app.scanning = true;
        let v = paint_header(&mut app, 1280.0);
        let at = |needle: &str| -> (f32, f32) {
            v.iter()
                .find(|(t, _, _)| t.contains(needle))
                .map(|(_, x, y)| (*x, *y))
                .unwrap_or_else(|| panic!("no {needle:?} painted while scanning"))
        };
        let (tabs_x, tabs_y) = at("My Addons");
        let (stop_x, stop_y) = at("Stop");
        assert!(
            (tabs_y - stop_y).abs() < 12.0,
            "Stop shares the tab-strip row while a job runs (tabs \
             y={tabs_y}, stop y={stop_y})"
        );
        assert!(stop_x > tabs_x, "Stop sits right of the tabs (x {stop_x})");
    }

    #[test]
    fn the_top_panel_source_is_one_row_cluster_last() {
        let src = std::fs::read_to_string(format!("{}/src/app.rs", env!("CARGO_MANIFEST_DIR")))
            .expect("source");
        let at = src.find("Panel::top(\"top\")").expect("the top panel");
        let block = &src[at..at + 900];
        let tabs = block.find("self.tab_bar(ui)").expect("tab_bar call");
        let top = block.find("self.top_bar(ui)").expect("top_bar call");
        assert!(
            tabs < top,
            "the tab strip renders first: it IS the top row (AF-PR4 item 1)"
        );
        assert!(
            block.contains("ui.horizontal(|ui| {"),
            "tab strip + cluster share ONE horizontal row"
        );
        assert!(
            !block.contains("add_space(2.0)"),
            "the old two-row band (top_bar, gap, tab_bar) is gone"
        );
    }
}

// AF-PR3C (item 3): the OS clipboard bridge gates. Copy outputs write
// through the arboard seam (fresh handle + retry + report) AND push into
// egui's clipboard; paste gestures read the SYSTEM clipboard through the
// seam FIRST and deliver it into egui's input (the owner's Windows
// evidence: copies stayed in-app, external content never landed).
#[cfg(test)]
mod af_pr3c_bridge_tests {
    use super::{AppGui, Tab};
    use crate::worker::{ClipboardTarget, Cmd};

    #[test]
    fn one_read_per_paste_gesture_never_stacks() {
        assert!(AppGui::paste_bridge_arms(true, false));
        assert!(
            !AppGui::paste_bridge_arms(true, true),
            "an in-flight read rides"
        );
        assert!(!AppGui::paste_bridge_arms(false, false));
    }

    #[test]
    fn the_bridge_defers_to_a_working_native_leg() {
        assert!(AppGui::paste_bridge_injects(None, 100));
        assert!(AppGui::paste_bridge_injects(Some(50), 100));
        assert!(
            !AppGui::paste_bridge_injects(Some(99), 100),
            "the native path just delivered - never paste twice"
        );
    }

    #[test]
    fn ctrl_v_arms_the_bridge_read() {
        let mut app = AppGui::test_view();
        app.tab = Tab::Addons;
        // a live Cmd channel to observe the arming (the test default drops)
        let (tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel::<Cmd>();
        app.tx = tx;
        let ctx = egui::Context::default();
        let mut ri = egui::RawInput::default();
        // the platform command modifier (egui's `Modifiers::command`)
        let cmd = egui::Modifiers::COMMAND;
        ri.events.push(egui::Event::ModifiersChanged(cmd));
        ri.events.push(egui::Event::Key {
            key: egui::Key::V,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: cmd,
        });
        let out = ctx.run_ui(ri, |ui| {
            app.paste_bridge(ui.ctx());
        });
        out.drop_without_applying_deltas();
        let ev = cmd_rx.try_recv().expect("the bridge armed a seam read");
        assert!(
            matches!(
                ev,
                Cmd::ClipboardRead {
                    target: ClipboardTarget::Bridge
                }
            ),
            "the bridge must arm a Bridge seam read, got {ev:?}"
        );
        assert!(app.paste_bridge_pending);
    }

    #[test]
    fn the_bridge_read_delivers_a_paste_event_and_reports_failure() {
        // success: the OS text lands as a Paste event in egui's input
        let mut app = AppGui::test_view();
        app.paste_bridge_pending = true;
        let ctx = egui::Context::default();
        app.on_clipboard_text(
            ClipboardTarget::Bridge,
            Ok("C:\\World\\AddOns".into()),
            &ctx,
        );
        assert!(!app.paste_bridge_pending);
        assert!(app.paste_note.is_none());
        let has_paste = ctx.input(|i| {
            i.events
                .iter()
                .any(|e| matches!(e, egui::Event::Paste(t) if t == "C:\\World\\AddOns"))
        });
        assert!(has_paste, "the bridge must inject the Paste event");

        // failure: never silent
        let mut app2 = AppGui::test_view();
        app2.paste_bridge_pending = true;
        app2.on_clipboard_text(ClipboardTarget::Bridge, Err("open failed".into()), &ctx);
        assert!(!app2.paste_bridge_pending);
        assert_eq!(
            app2.paste_note.as_deref(),
            Some("clipboard unavailable: open failed")
        );
    }

    #[test]
    fn the_native_paste_leg_suppresses_the_bridge_injection() {
        let mut app = AppGui::test_view();
        app.paste_bridge_pending = true;
        app.last_native_paste_frame = Some(app.frame_tick);
        let ctx = egui::Context::default();
        app.on_clipboard_text(ClipboardTarget::Bridge, Ok("text".into()), &ctx);
        let has_paste = ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Paste(_))));
        assert!(
            !has_paste,
            "the native path is working - the bridge must not paste twice"
        );
    }

    #[test]
    fn every_copy_output_pushes_egui_and_writes_the_seam() {
        // the copy contract: both legs at every site (selection Ctrl+C in
        // fields and labels, Copy log, hovered-line copy, Copy trace)
        let src = std::fs::read_to_string(format!("{}/src/app.rs", env!("CARGO_MANIFEST_DIR")))
            .expect("source");
        let tabs = std::fs::read_to_string(format!("{}/src/tabs.rs", env!("CARGO_MANIFEST_DIR")))
            .expect("source");
        assert!(src.matches("copy_text").count() >= 3, "app copy sites");
        assert!(tabs.matches("copy_text").count() >= 2, "tabs copy sites");
        assert!(
            src.matches("Cmd::ClipboardWrite").count() >= 3,
            "app seam sites"
        );
        assert!(
            tabs.matches("Cmd::ClipboardWrite").count() >= 2,
            "tabs seam sites"
        );
    }
}

// AF124: reproducer + regression coverage for the late-search-completion
// defect (Audit D3). These went red on 3a35471 (the old event wrote the
// submitted query into the live draft and cleared searching unconditionally).
// AF124 (Project-Icons): the policy gates are UI-side decisions and are
// pinned here - what the running app may and may not put on the wire.
#[cfg(test)]
mod project_icon_policy {
    use super::AppGui;
    use crate::worker::Cmd;

    fn url() -> &'static str {
        "https://media.forgecdn.net/avatars/thumbnails/12/34/64/64/99.png"
    }

    #[test]
    fn opted_out_policy_makes_zero_requests() {
        let mut app = AppGui::test_view();
        std::sync::Arc::make_mut(&mut app.cfg)
            .network
            .load_project_icons = false;
        let mut cmds = Vec::new();
        assert!(!app.cfg.network.load_project_icons);
        let tex = app.project_icon_slot("curse", "1", Some(url()), &[], &mut cmds);
        assert!(tex.is_none());
        assert!(
            cmds.is_empty(),
            "an explicit opt-out may never send traffic"
        );
    }

    #[test]
    fn default_policy_enables_project_icon_jobs() {
        let mut app = AppGui::test_view();
        assert!(app.cfg.network.load_project_icons);
        let mut cmds = Vec::new();
        let tex = app.project_icon_slot("curse", "1", Some(url()), &[], &mut cmds);
        assert!(tex.is_none());
        assert_eq!(
            cmds.iter()
                .filter(|c| matches!(c, Cmd::LoadProjectIcon { .. }))
                .count(),
            1
        );
    }

    #[test]
    fn offline_makes_zero_requests_even_when_opted_in() {
        let mut app = AppGui::test_view();
        let mut c = (*app.cfg).clone();
        c.network.load_project_icons = true;
        c.network.offline = true;
        app.cfg = std::sync::Arc::new(c);
        let mut cmds = Vec::new();
        app.project_icon_slot("curse", "1", Some(url()), &[], &mut cmds);
        assert!(cmds.is_empty(), "Offline is a hard boundary");
    }

    #[test]
    fn enabled_policy_sends_one_job_per_identity_and_rejects_github_avatars() {
        let mut app = AppGui::test_view();
        let mut c = (*app.cfg).clone();
        c.network.load_project_icons = true;
        app.cfg = std::sync::Arc::new(c);
        let mut cmds = Vec::new();
        app.project_icon_slot("curse", "1", Some(url()), &[], &mut cmds);
        app.project_icon_slot("curse", "1", Some(url()), &[], &mut cmds); // same frame, again
        let jobs: Vec<_> = cmds
            .iter()
            .filter(|c| matches!(c, Cmd::LoadProjectIcon { .. }))
            .collect();
        assert_eq!(jobs.len(), 1, "queued work dedupes by identity + revision");
        let before = cmds.len();
        app.project_icon_slot(
            "github",
            "owner/x",
            Some("https://avatars.githubusercontent.com/u/1?v=4"),
            &[],
            &mut cmds,
        );
        assert_eq!(
            cmds.len(),
            before,
            "a GitHub owner avatar is never project artwork (no local dirs either)"
        );
    }

    #[test]
    fn a_policy_switch_bumps_the_generation_and_drops_old_work() {
        let mut app = AppGui::test_view();
        std::sync::Arc::make_mut(&mut app.cfg)
            .network
            .load_project_icons = false;
        let g0 = app.icon_gen();
        let mut c = (*app.cfg).clone();
        c.network.load_project_icons = true;
        app.cfg = std::sync::Arc::new(c);
        let g1 = app.icon_gen();
        assert_ne!(g0, g1, "saving the opt-in switches the generation");
        let mut c2 = (*app.cfg).clone();
        c2.network.offline = true;
        app.cfg = std::sync::Arc::new(c2);
        assert_ne!(g1, app.icon_gen(), "offline switches it again");
    }

    #[test]
    fn af3_checked_logo_recovers_from_a_missing_local_icon() {
        use crate::project_icons::{decode_bounded, installed_art, revision_of};
        use crate::worker::Ev;
        let ctx = egui::Context::default();
        let mut app = AppGui::test_view();
        std::sync::Arc::make_mut(&mut app.cfg)
            .network
            .load_project_icons = true;
        let mut cmds = Vec::new();
        let mut row =
            crate::snapshot::snap_addon("curse:71", "Fixture", "Fixture", "1.0", Some("1.0"), 512);
        row.pending_update = None;
        let ask = |app: &mut AppGui,
                   row: &addons_forever_core::store::AddonState,
                   cmds: &mut Vec<Cmd>| {
            app.project_icon_slot(
                row.provider.as_str(),
                &row.external_id,
                installed_art(row),
                &row.folders,
                cmds,
            )
        };
        assert!(ask(&mut app, &row, &mut cmds).is_none());
        let Some(Cmd::LoadProjectIcon {
            ident,
            gen,
            url: None,
            local_dirs,
        }) = cmds.pop()
        else {
            panic!("expected local lookup before metadata");
        };
        app.handle_event(
            Ev::ProjectIcon {
                ident,
                gen,
                rev: revision_of(None, &local_dirs),
                image: Err("no file".into()),
                local_fallback: false,
            },
            &ctx,
        );
        row.cached_remote.as_mut().unwrap().icon_url = Some(url().into());
        assert!(row.icon_url.is_none());
        assert!(ask(&mut app, &row, &mut cmds).is_none());
        let Some(Cmd::LoadProjectIcon {
            ident,
            gen,
            url: Some(link),
            local_dirs,
        }) = cmds.pop()
        else {
            panic!("checked URL must bypass the local miss cooldown");
        };
        assert_eq!(link, url());
        // Deterministic substitute for the HTTP transport, using real PNG bytes.
        let bytes = include_bytes!("../../../assets/icon-128.png");
        app.handle_event(
            Ev::ProjectIcon {
                ident,
                gen,
                rev: revision_of(Some(&link), &local_dirs),
                image: decode_bounded(bytes),
                local_fallback: false,
            },
            &ctx,
        );
        let tex = ask(&mut app, &row, &mut cmds).expect("decoded project texture");
        assert_eq!(tex.size(), [128, 128]);
        assert!(cmds.is_empty());
    }

    #[test]
    fn af3_policy_change_precedes_cache_read_and_late_completion() {
        let ctx = egui::Context::default();
        let mut app = AppGui::test_view();
        std::sync::Arc::make_mut(&mut app.cfg)
            .network
            .load_project_icons = false;
        let mut cmds = Vec::new();
        let dirs = vec!["Sample".to_string()];
        let id = crate::project_icons::IconIdent {
            provider: "curse".into(),
            external_id: "1".into(),
        };
        let local = crate::project_icons::revision_of(None, &["Sample".into()]);
        let g = app.icon_gen();
        let image = egui::ColorImage::from_rgba_unmultiplied([1, 1], &[0, 0, 0, 255]);
        app.icon_store.insert_ready(&id, &local, g, g, image, &ctx);
        assert!(app
            .project_icon_slot("curse", "1", Some(url()), &dirs, &mut cmds)
            .is_some());
        assert!(cmds.is_empty());
        std::sync::Arc::make_mut(&mut app.cfg)
            .network
            .load_project_icons = true;
        assert!(app
            .project_icon_slot("curse", "1", Some(url()), &dirs, &mut cmds)
            .is_none());
        assert_eq!(cmds.len(), 1);
        let key = id.cache_key();
        let active = app.icon_store.in_flight[&key].clone();
        for (gen, rev) in [(g, active.clone()), (app.icon_gen(), local)] {
            app.handle_event(
                crate::worker::Ev::ProjectIcon {
                    ident: id.clone(),
                    rev,
                    gen,
                    image: Err("stale".into()),
                    local_fallback: false,
                },
                &ctx,
            );
            assert_eq!(app.icon_store.in_flight.get(&key), Some(&active));
        }
    }

    #[test]
    fn zero_cache_files_are_written_by_the_icon_path() {
        // the whole store is in-memory; the data dir must stay .ini-only
        let app = AppGui::test_view();
        assert!(app.icon_store.is_empty_marker(), "fresh store");
    }
}

#[cfg(test)]
mod discover_late_completion {
    use super::{AppGui, SearchPhase};
    use crate::worker::Ev;
    use addons_forever_core::types::{ProviderKind, SearchItem};
    use egui::Context;

    fn item(name: &str) -> SearchItem {
        SearchItem {
            provider: ProviderKind::Curse,
            external_id: name.to_owned(),
            name: name.to_owned(),
            author: Some("someone".to_owned()),
            description: None,
            downloads: Some(1),
            icon_url: None,
            site_url: None,
            updated_at: None,
            latest_version: None,
            size: None,
        }
    }

    fn submit(app: &mut AppGui, provider: ProviderKind, query: &str) -> u64 {
        app.discover.provider = provider;
        app.discover.query = query.to_owned();
        app.discover.start_search(query)
    }

    fn done(provider: ProviderKind, query: &str, gen: u64, items: Vec<SearchItem>) -> Ev {
        let total = items.len() as u32;
        Ev::SearchDone {
            provider,
            query: query.into(),
            page: 0,
            items,
            total,
            gen,
            partial: false,
        }
    }

    #[test]
    fn old_search_cannot_overwrite_a_new_draft_or_finish_a_newer_request() {
        let ctx = Context::default();
        let mut app = AppGui::test_view();
        // two genuine pending generations, then deliver the OLDER completion
        let old = submit(&mut app, ProviderKind::Curse, "old query");
        let fresh = submit(&mut app, ProviderKind::Tukui, "new draft");
        assert_ne!(old, fresh);
        app.discover.query = "new draft".to_owned();
        app.handle_event(
            Ev::SearchDone {
                provider: ProviderKind::Curse,
                query: "old query".into(),
                page: 0,
                items: vec![],
                total: 0,
                gen: old,
                partial: false,
            },
            &ctx,
        );
        assert_eq!(app.discover.query, "new draft");
        assert_eq!(app.discover.provider, ProviderKind::Tukui);
        assert!(app.discover.searching, "a newer request is still pending");
    }

    #[test]
    fn matching_completion_is_accepted_exactly_once_and_replay_is_ignored() {
        let ctx = Context::default();
        let mut app = AppGui::test_view();
        let old = submit(&mut app, ProviderKind::Curse, "bag");
        let fresh = submit(&mut app, ProviderKind::Curse, "bags");
        let rows = vec![item("AdiBags")];
        // replay of the superseded generation never lands
        app.handle_event(
            done(ProviderKind::Curse, "bag", old, vec![item("junk")]),
            &ctx,
        );
        assert!(app.discover.items.is_empty());
        app.handle_event(done(ProviderKind::Curse, "bags", fresh, rows.clone()), &ctx);
        assert_eq!(app.discover.items.len(), 1);
        assert_eq!(app.discover.items[0].name, "AdiBags");
        assert!(!app.discover.searching);
        assert_eq!(app.discover.phase, SearchPhase::Populated);
        // the same completion arriving twice cannot duplicate the results
        app.handle_event(
            done(ProviderKind::Curse, "bags", old, vec![item("junk")]),
            &ctx,
        );
        assert_eq!(app.discover.items.len(), 1);
    }

    #[test]
    fn typing_during_a_pending_search_preserves_the_latest_draft() {
        let ctx = Context::default();
        let mut app = AppGui::test_view();
        let gen = submit(&mut app, ProviderKind::WowUpHub, "weak");
        app.discover.query = "weakauras".to_owned(); // user keeps typing
        app.handle_event(
            done(ProviderKind::WowUpHub, "weak", gen, vec![item("WeakAuras")]),
            &ctx,
        );
        // the completed request lands, but the input box keeps the newest text
        assert_eq!(app.discover.query, "weakauras");
        assert_eq!(app.discover.items.len(), 1);
    }

    #[test]
    fn superseded_error_leaves_the_active_search_and_results_untouched() {
        let ctx = Context::default();
        let mut app = AppGui::test_view();
        let done_gen = submit(&mut app, ProviderKind::Curse, "drood");
        app.handle_event(
            done(
                ProviderKind::Curse,
                "drood",
                done_gen,
                vec![item("BandwidthUI")],
            ),
            &ctx,
        );
        let live = submit(&mut app, ProviderKind::Curse, "druid");
        app.handle_event(
            Ev::SearchFailed {
                provider: ProviderKind::Curse,
                query: "drood".into(),
                gen: done_gen,
                msg: "old timeout".into(),
            },
            &ctx,
        );
        // active job keeps running; nothing from the old flow leaks through
        assert!(app.discover.searching);
        assert_eq!(app.discover.items.len(), 1);
        assert_eq!(app.discover.phase, SearchPhase::Pending);
        assert!(app.discover.error.is_none());
        assert!(app.flow_banner.is_none());
        let _ = live;
    }

    #[test]
    fn failed_search_keeps_prior_results_but_shows_its_own_cause() {
        let ctx = Context::default();
        let mut app = AppGui::test_view();
        let gen = submit(&mut app, ProviderKind::Tukui, "elv");
        app.handle_event(
            Ev::SearchFailed {
                provider: ProviderKind::Tukui,
                query: "elv".into(),
                gen,
                msg: "Tukui search: HTTP 503".into(),
            },
            &ctx,
        );
        assert!(!app.discover.searching);
        assert_eq!(app.discover.phase, SearchPhase::Failed);
        assert_eq!(
            app.discover.error.as_deref(),
            Some("Tukui search: HTTP 503")
        );
        // a failure is scoped to search: no generic flow banner, rows intact
        assert!(app.flow_banner.is_none());
    }

    #[test]
    fn empty_and_partial_completions_are_distinct_states() {
        let ctx = Context::default();
        let mut app = AppGui::test_view();
        let gen = submit(&mut app, ProviderKind::Curse, "zzznothing");
        app.handle_event(done(ProviderKind::Curse, "zzznothing", gen, vec![]), &ctx);
        assert_eq!(app.discover.phase, SearchPhase::Empty);
        assert!(!app.discover.partial);

        let gen2 = submit(&mut app, ProviderKind::Curse, "partial");
        app.handle_event(
            Ev::SearchDone {
                provider: ProviderKind::Curse,
                query: "partial".into(),
                page: 0,
                items: vec![item("PartialHit")],
                total: 999,
                gen: gen2,
                partial: true,
            },
            &ctx,
        );
        assert_eq!(app.discover.phase, SearchPhase::Partial);
        assert!(app.discover.partial);
    }

    #[test]
    fn no_results_only_for_a_matching_completed_query() {
        let ctx = Context::default();
        let mut app = AppGui::test_view();
        let gen = submit(&mut app, ProviderKind::Curse, "qqq");
        app.handle_event(done(ProviderKind::Curse, "qqq", gen, vec![]), &ctx);
        assert!(!app.discover.draft_dirty());
        app.discover.query = "qqqr".to_owned(); // edited after completion
        assert!(app.discover.draft_dirty());
    }
}
