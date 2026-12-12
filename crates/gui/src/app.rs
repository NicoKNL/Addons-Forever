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
}

/// AF-P3-b spec 1: the accelerator modifier key named for the platform
/// (tooltips + About text): Cmd on macOS, Ctrl on Windows/Linux.
pub const MOD_KEY: &str = if cfg!(target_os = "macos") {
    "Cmd"
} else {
    "Ctrl"
};

impl Tab {
    /// AF-P3-b spec 1: the tab order, for the Ctrl/Cmd+Tab cycle and `Alt+1..4`.
    pub const ALL: [Tab; 4] = [Tab::Addons, Tab::Discover, Tab::Settings, Tab::Log];

    pub fn label(self) -> &'static str {
        match self {
            Tab::Addons => "My Addons",
            Tab::Discover => "Discover",
            Tab::Settings => "Settings",
            Tab::Log => "Log",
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
    /// the top-row digit 1..=4 (`Alt+1..4` = the tab bar)
    Num(u8),
    Tab,
    F5,
    R,
    U,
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
            if m.alt && !m.command && !m.ctrl && !m.shift && (1..=4).contains(&n) =>
        {
            Some(Accel::Tab(Tab::ALL[n as usize - 1]))
        }
        (AccelKey::Tab, m) if m.command && !m.alt && !m.ctrl && !m.shift => Some(Accel::Cycle),
        (AccelKey::F5, m) if !m.command && !m.alt && !m.ctrl && !m.shift => Some(Accel::Rescan),
        (AccelKey::R, m) if m.command && !m.alt && !m.ctrl && !m.shift => Some(Accel::Rescan),
        (AccelKey::U, m) if m.command && m.shift && !m.alt && !m.ctrl => Some(Accel::ApplyAll),
        (AccelKey::U, m) if m.command && !m.alt && !m.ctrl && !m.shift => Some(Accel::Check),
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
    /// rows are in the `resolving` phase (provider scan)
    pub resolving: bool,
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
    /// Provider-enrichment progress: the header shows `Enriching addons... x/N`
    /// and the rows enter `Running{resolving}`. A Stop (settled) resets to idle.
    pub fn on_enrich_progress(&mut self, done: usize, total: usize) {
        if !self.running {
            self.settled = false;
        }
        self.running = true;
        self.resolving = true;
        self.checking = false;
        self.done = done;
        self.total = total;
        self.label = "Enriching addons";
    }

    /// The check pass (per addon): `Running{checking}`, the same `x/N` counters.
    pub fn on_check_progress(&mut self, done: usize, total: usize) {
        self.running = true;
        self.resolving = false;
        self.checking = true;
        self.done = done;
        self.total = total;
        self.label = "Checking for updates";
    }

    /// The job finished cleanly. The rows settle: `resolving`/`checking`
    /// badges end; a row that resolved shows a self-dismissing Done (driven by
    /// the worker's state emit). Not a Stop, so `settled` stays false.
    pub fn finish(&mut self) {
        self.running = false;
        self.resolving = false;
        self.checking = false;
    }

    /// AF-PERF Phase 2: Stop (or a clean settle) - the job is over and the
    /// rows settle to idle, not a failure.
    pub fn settle(&mut self) {
        self.finish();
        self.settled = true;
    }

    pub fn header_text(&self) -> Option<String> {
        self.running
            .then(|| crate::tabs::enrich_progress_text(self.done, self.total))
    }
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
    pub toast: Option<(String, std::time::Instant)>,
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
    pub self_update_info: Option<String>,
    /// Latest app version known to be available (drives title + Settings badge).
    pub self_update_available: Option<String>,
    /// AF-P3-b spec 8: the "Restart now" banner after a completed swap.
    pub update_ready: SelfUpdateBanner,
    pub last_check: Option<i64>,
    /// AF-18: true when the last check reached every source online (drives the
    /// status bar's "up to date"; failures and offline runs never set it)
    pub check_clean: bool,
    pub quit: bool,
    pub addon_menu: Option<String>,
    /// key -> (phase, fraction 0..1) for addons currently downloading/installing.
    pub busy: std::collections::BTreeMap<String, (String, f32)>,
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
            discover: DiscoverState::default(),
            changelog: None,
            dep_dialog: None,
            paste_note: None,
            dialog_open: None,
            clipboard_busy: None,
            settings_autodetect: None,
            autodetect_dirty: true,
            prev_tab: Tab::Addons,
            remove_dialog: None,
            dialog_focus_request: false,
            source_editor: None,
            settings_form: None,
            settings_msg: None,
            self_update_info: None,
            self_update_available: None,
            update_ready: SelfUpdateBanner::default(),
            last_check: None,
            check_clean: false,
            quit: false,
            addon_menu: None,
            busy: Default::default(),
            applied_scale: -1.0,
            applied_theme: None,
            scanning: false,
            checking: false,
            enriching: false,
            enrich_done: 0,
            enrich_total: 0,
            enrich_frac: None,
            enrich: EnrichUi::default(),
            check_scope: None,
            window_size: None,
            last_size_save: None,
            addons_cols: Vec::new(),
            discover_cols: Vec::new(),
            window_title: "Addons Forever".into(),
            tray: None,
            tray_ui: TrayUi::default(),
            worker_alive: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            worker_dead: None,
            rows: Default::default(),
            clock: std::time::Instant::now(),
            trace_view: None,
            apply_banner: None,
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
            settings_autodetect: None,
            autodetect_dirty: true,
            prev_tab: Tab::Addons,
            remove_dialog: None,
            dialog_focus_request: false,
            source_editor: None,
            settings_form: None,
            settings_msg: None,
            self_update_info: None,
            self_update_available: None,
            update_ready: SelfUpdateBanner::default(),
            window_title: "Addons Forever".into(),
            last_check: None,
            check_clean: false,
            quit: false,
            addon_menu: None,
            busy: Default::default(),
            applied_scale: -1.0,
            applied_theme: None,
            scanning: false,
            checking: false,
            enriching: false,
            enrich_done: 0,
            enrich_total: 0,
            enrich_frac: None,
            enrich: EnrichUi::default(),
            check_scope: None,
            window_size: None,
            last_size_save: None,
            addons_cols: Vec::new(),
            discover_cols: Vec::new(),
            tray: None,
            tray_ui: TrayUi::default(),
            worker_alive: worker.alive,
            worker_dead: None,
            rows: Default::default(),
            clock: std::time::Instant::now(),
            trace_view: None,
            apply_banner: None,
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
    fn on_clipboard_text(
        &mut self,
        target: crate::worker::ClipboardTarget,
        result: Result<String, String>,
    ) {
        self.clipboard_busy = None;
        use crate::worker::ClipboardTarget as T;
        match (target, result) {
            (T::DiscoverUrl, Ok(text)) => {
                let text = text.trim().to_string();
                if text.is_empty() {
                    self.paste_note = Some("clipboard is empty".into());
                } else {
                    self.discover.url.push_str(&text);
                    self.paste_note = None;
                }
            }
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
            (_, Err(e)) => self.paste_note = Some(format!("clipboard unavailable: {e}")),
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
            self.handle_event(ev);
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

    fn handle_event(&mut self, ev: Ev) {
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
                self.on_clipboard_text(target, result);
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
                self.push_log(format!(
                    "Scan: {matched} matched, {unmatched} unmanaged folders"
                ));
            }
            Ev::EnrichProgress { phase, done, total } => {
                // AF-PERF Phase 3: the provider pass is a visible, cancellable
                // background job - header `Enriching addons... done/total` +
                // spinner + Stop, rows Running{resolving}.
                let frac = done as f32 / total.max(1) as f32;
                self.enriching = true;
                self.enrich_done = done;
                self.enrich_total = total;
                self.enrich_frac = Some(frac);
                self.enrich.on_enrich_progress(done, total);
                self.scanning = true;
                self.checking = true;
                self.job = Some(Job {
                    label: "Enriching addons".into(),
                    phase,
                    addon: String::new(),
                    frac: Some(frac),
                });
                self.mark_rows_running("resolving", frac);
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
                self.rows.clear_running_with_phase_prefix("resolving");
                self.push_log(format!(
                    "Sources: {resolved} resolved, {unresolved} unmanaged"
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
                    label: "Checking for updates".into(),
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
                if offline {
                    self.push_log("Check: offline mode, results are cache-only");
                } else if !failed.is_empty() {
                    let labels = failed
                        .iter()
                        .map(|(p, _)| p.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    self.push_log(format!(
                        "Check: {} source(s) failed ({labels}); showing cached data",
                        failed.len()
                    ));
                } else if scoped.is_some() {
                    self.push_log(format!(
                        "Check (selection): {} update(s) available",
                        updates.len()
                    ));
                } else if updates.is_empty() {
                    self.push_log("Check: all addons are up to date");
                } else {
                    self.push_log(format!("Updates available: {}", updates.len()));
                }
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
            } => {
                // AF-UX3b spec 5: "Update all" (and every apply batch)
                // completion is reported in the UI: a persistent status bar
                // banner, dismissed by the user, not only a log line.
                self.apply_banner = Some(crate::rowstate::ApplyReport {
                    total,
                    updated,
                    failed,
                });
            }
            Ev::Failed { key, msg } => {
                self.scanning = false;
                self.checking = false;
                self.check_scope = None; // AF-UX3a: a failed check ends the scope
                self.job = None;
                if !key.is_empty() {
                    self.busy.remove(&key);
                    // AF-UX3b spec 5: per-row Failed badge. Apply failures
                    // carry an addon key; flow-level failures ("search",
                    // "install-url") have no row.
                    if row_state_key(&key) {
                        self.rows.failed(&key, msg.clone(), self.now_f());
                    }
                }
                if key == "search" {
                    // AF-26: a failed search must end the operation
                    self.discover.searching = false;
                }
                self.toast = Some((msg.clone(), std::time::Instant::now()));
                self.push_log(format!("FAILED {key}: {msg}"));
            }
            Ev::SearchDone {
                provider: _,
                query,
                page,
                items,
                total,
            } => {
                self.discover.searching = false;
                self.discover.query = query;
                self.discover.page = page;
                self.discover.items = items;
                self.discover.total = total;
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
                self.logs.push_back(line);
                if self.logs.len() >= 800 {
                    self.logs.pop_front();
                }
            }
            Ev::SelfUpdateDone { info } => {
                self.self_update_info = Some(info.clone());
                self.self_update_available = None;
                self.push_log(format!("self-update: {info}"));
                // AF-P3-b spec 8: a completed swap arms the Restart-now banner
                self.update_ready.on_self_update_done(&info);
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
        if !self.update_ready.visible() {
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

    /// AF-P3-b spec 8: relaunch the (swapped) executable detached and quit.
    /// ORDERING GUARD for the single-instance lock (single.rs): the close is
    /// requested FIRST, the spawn happens AFTER - the new process takes the
    /// lock from the exiting one (Windows: the kernel mutex is released at
    /// process exit; unix: the lock file's PID dies, the liveness probe in
    /// LockFile::acquire clears it), never while this process still owns it.
    /// Spawning before the close request would hit "already running" and the
    /// restart would silently no-op.
    fn restart_app(&mut self, ctx: egui::Context) {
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
            ));
        }
    }

    pub fn top_bar(&mut self, ui: &mut egui::Ui) {
        let mut cmds: Vec<Cmd> = Vec::new();
        // Uniform control height across the bar (matches the discover toolbar),
        // so buttons, the filter field and the flavor combo share a centerline.
        ui.style_mut().spacing.interact_size.y = 30.0;

        ui.horizontal(|ui| {
            let scanning = self.scanning;
            let scan_lbl = if scanning { "Scanning\u{2026}" } else { "Scan" };
            if ui
                .add_enabled(
                    !scanning,
                    egui::Button::new(scan_lbl).min_size(egui::vec2(0.0, 30.0)),
                )
                .on_hover_text(format!("Re-scan the AddOns folder  -  F5 or {MOD_KEY}+R"))
                .clicked()
            {
                self.scanning = true;
                cmds.push(Cmd::Rescan);
            }
            let checking = self.checking;
            let chk_lbl = if checking {
                "Checking\u{2026}"
            } else {
                "Check updates"
            };
            if ui
                .add_enabled(
                    !checking,
                    egui::Button::new(chk_lbl).min_size(egui::vec2(0.0, 30.0)),
                )
                .on_hover_text(format!("Check for addon updates  -  {MOD_KEY}+U"))
                .clicked()
            {
                self.checking = true;
                cmds.push(Cmd::Check);
            }
            if scanning || checking {
                ui.spinner();
            }
            // AF-PERF Phase 3: the background enrichment is visible and
            // cancellable. Stop leaves the local list intact and settles rows.
            let enriching = self.enrich.running;
            if enriching {
                let txt = self.enrich.header_text().unwrap_or_default();
                // Reserve the cluster's fixed share of the bar (AF-UX3b spec 7):
                // the Stop button beside it never leaves the panel.
                ui.add_sized(
                    [tabs::ENRICH_CLUSTER_W - 60.0, 30.0],
                    egui::Label::new(egui::RichText::new(txt).strong()),
                );
            }
            if (enriching || scanning || checking) && ui.button("Stop").clicked() {
                cmds.push(Cmd::Stop);
            }
            let n = self.updates.len();
            let label = if n > 0 {
                format!("Update all ({n})")
            } else {
                "Update all".into()
            };
            if ui
                .add_enabled(
                    n > 0,
                    egui::Button::new(label).min_size(egui::vec2(0.0, 30.0)),
                )
                .on_hover_text(format!(
                    "Install all available updates  -  {MOD_KEY}+Shift+U"
                ))
                .clicked()
            {
                cmds.push(Cmd::ApplyAll);
            }

            ui.add_space(6.0);
            // AF-UX3b spec 7: adaptive filter width (fixed 240 clipped at
            // narrow window sizes)
            let fw = tabs::filter_field_w(ui.available_width() - 100.0);
            ui.add_sized(
                [fw, 30.0],
                egui::TextEdit::singleline(&mut self.filter)
                    .hint_text("filter addons...")
                    .margin(egui::Margin::symmetric(8, 8)),
            );
            let clear = ui.button("✕");
            // AF-P3-b spec 3: glyph-only button -> explicit a11y name
            tabs::set_a11y_label(&clear, egui::Role::Button, true, "Clear the filter".into());
            if !self.filter.is_empty() && clear.clicked() {
                self.filter.clear();
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.cfg.network.offline {
                    ui.colored_label(tabs::tone(ui, tabs::Tone::Warn), "[offline]");
                }
                let flavor_txt = self.cfg.app.flavor.label().to_string();
                egui::ComboBox::from_id_salt("flavor")
                    .selected_text(flavor_txt)
                    .show_ui(ui, |ui| {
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
                    });
            });
        });

        for c in cmds {
            self.send(c);
        }
    }

    pub fn status_bar(&mut self, ui: &mut egui::Ui) {
        let job = self.job.clone();
        let addons_n = self.addons.len();
        let upd_n = self.updates.len();
        let last = self.last_check;
        ui.horizontal(|ui| {
            ui.label(format!("{} addon{}", addons_n, if addons_n == 1 { "" } else { "s" }));
            if upd_n > 0 {
                ui.add(crate::tabs::art(crate::tabs::ART_BADGE_UPDATE, "bytes://badge-update.png", 16.0, 16.0));
                ui.strong(format!("{upd_n} update(s)"));
            } else if self.check_clean && last.is_some() {
                ui.weak("up to date");
            } else if last.is_some() {
                ui.weak("check incomplete")
                    .on_hover_text("the last update check did not reach every source (or ran offline); see the Log tab");
            }
            ui.separator();
            if let Some(j) = job {
                if !j.addon.is_empty() {
                    ui.strong(j.addon);
                }
                ui.label(j.label);
                ui.label(egui::RichText::new(&j.phase).weak().small());
                match j.frac {
                    Some(f) => {
                        ui.add(egui::ProgressBar::new(f).desired_width(140.0));
                    }
                    None => {
                        ui.spinner();
                    }
                }
            } else if self.cfg.network.offline {
                ui.weak("offline mode, cached data only");
            } else if let Some(ts) = last {
                ui.weak(format!("last check {}", fmt_ts(ts)));
            }
            if let Some((msg, at)) = self.toast.clone() {
                if at.elapsed().as_secs() < 8 {
                    ui.colored_label(tabs::tone(ui, tabs::Tone::Bad), format!("! {msg}"));
                } else {
                    self.toast = None;
                }
            }
            // AF-UX3b spec 5: "Update all" completion banner. Persistent
            // until dismissed (✕) - the log line alone was the old behavior.
            if let Some(rep) = self.apply_banner.clone() {
                let color = if rep.is_clean() {
                    tabs::tone(ui, tabs::Tone::Good)
                } else {
                    tabs::tone(ui, tabs::Tone::Bad)
                };
                ui.colored_label(color, egui::RichText::new(rep.summary()).strong());
                if rep.failed > 0 {
                    let n = self.rows.unacknowledged_failures();
                    if n > 0 {
                        ui.weak(format!("{n} row failure(s) - see the row icons"));
                    }
                }
                let dismiss = ui.small_button("✕");
                // AF-P3-b spec 3: glyph-only button -> explicit a11y name
                tabs::set_a11y_label(
                    &dismiss,
                    egui::Role::Button,
                    true,
                    "Dismiss the update-all report".into(),
                );
                if dismiss.clicked() {
                    self.apply_banner = None;
                }
            }
        });
        // AF-UX3b spec 5: Done badges age out on this clock; failures never
        // do (the sweep drops only expired Done rows).
        let now = self.now_f();
        self.rows.sweep(now);
    }

    pub fn tab_bar(&mut self, ui: &mut egui::Ui) {
        let badge = if self.self_update_available.is_some() {
            "Settings (1)"
        } else {
            "Settings"
        };
        // AF-P3-b spec 1 + 3: every tab button names its accelerator (tooltip)
        // and its text label is the accessible name egui emits to the platform
        // screen-reader layer (a SENSIBLE MINIMUM: labeled widgets, not a full
        // AT UX audit; limits documented in tabs.rs row_a11y_text + docs).
        let tip = |label: &str, n: u8| format!("{label}  -  Alt+{n} ({MOD_KEY}+Tab cycles tabs)");
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.tab, Tab::Addons, Tab::Addons.label())
                .on_hover_text(tip(Tab::Addons.label(), 1));
            ui.selectable_value(&mut self.tab, Tab::Discover, Tab::Discover.label())
                .on_hover_text(tip(Tab::Discover.label(), 2));
            ui.selectable_value(&mut self.tab, Tab::Settings, badge)
                .on_hover_text(tip(Tab::Settings.label(), 3));
            ui.selectable_value(&mut self.tab, Tab::Log, Tab::Log.label())
                .on_hover_text(tip(Tab::Log.label(), 4));
        });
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
        }
    }

    pub fn dialogs(&mut self, ctx: &egui::Context) {
        // dependency prompt: a fresh install declared addons that are not installed
        if let Some(dlg) = self.dep_dialog.clone() {
            let mut entries = dlg.entries;
            let mut cmds: Vec<Cmd> = Vec::new();
            let mut close = false;
            egui::Window::new("Dependencies")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(format!(
                        "“{}” declares addons it depends on that are not installed:",
                        dlg.addon
                    ));
                    ui.separator();
                    egui::ScrollArea::vertical()
                        .max_height(240.0)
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
                    ui.separator();
                    ui.horizontal(|ui| {
                        let any = entries.iter().any(|e| e.checked && e.source.is_some());
                        if ui
                            .add_enabled(any, egui::Button::new("Install selected"))
                            .clicked()
                        {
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
                        if ui.button("Skip").clicked() {
                            close = true;
                        }
                    });
                });
            for c in cmds {
                self.send(c);
            }
            if close {
                self.dep_dialog = None;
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
        let esc_pressed = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if esc_pressed && dialog_key_outcome(ModalDialog::Remove, "", DialogKey::Escape) == "cancel"
        {
            cancel_remove_dialog(&mut self.remove_dialog);
        }
        if esc_pressed && dialog_key_outcome(ModalDialog::Source, "", DialogKey::Escape) == "cancel"
        {
            self.source_editor = None;
        }
        if esc_pressed && dialog_key_outcome(ModalDialog::Deps, "", DialogKey::Escape) == "cancel" {
            self.dep_dialog = None;
        }
        if let Some(dlg) = self.remove_dialog.clone() {
            let title = if dlg.targets.len() == 1 {
                "Remove addon?".to_string()
            } else {
                format!("Remove {} addons?", dlg.targets.len())
            };
            let mut cmds: Vec<Cmd> = Vec::new();
            let mut open = true;
            let mut dismissed = false;
            // AF-P3-b spec 2: the safe default gets keyboard focus on open
            // (Cancel, [`remove_dialog_focus_on_open`]) - Enter on a freshly
            // opened dialog cancels; Tab/arrow traversal is egui's.
            let focus_open = std::mem::take(&mut self.dialog_focus_request);
            egui::Window::new(title)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .open(&mut open)
                .show(ctx, |ui| {
                    if dlg.targets.len() == 1 {
                        ui.label(format!(
                            "Delete the folders of “{}” from the AddOns directory?",
                            dlg.targets[0].1
                        ));
                    } else {
                        ui.label("Delete the folders of these addons from the AddOns directory?");
                        egui::ScrollArea::vertical()
                            .max_height(160.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                for (_, name) in &dlg.targets {
                                    ui.label(egui::RichText::new(name).strong());
                                }
                            });
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        // MOUSE-ONLY BY DESIGN (spec 2): the destructive
                        // confirm is never bound to a key - Enter/Space on a
                        // focused confirm are suppressed here. The keyboard
                        // path to dismissal is Cancel (focused on open) or
                        // Escape.
                        let confirm = ui.button(if dlg.targets.len() == 1 {
                            "Remove"
                        } else {
                            "Remove all"
                        });
                        // mouse click fires; keyboard activation fires only if
                        // the table binds the key (it returns "ignore" for
                        // the confirm: MOUSE-ONLY BY DESIGN)
                        let confirm_enter =
                            dialog_key_outcome(ModalDialog::Remove, "confirm", DialogKey::Enter);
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
                    });
                });
            // confirm, Cancel, Escape and the close button all dismiss; the
            // confirm has already queued exactly the named addons above
            if dismissed || !open {
                cancel_remove_dialog(&mut self.remove_dialog);
            }
            for c in cmds {
                self.send(c);
            }
        }

        if let Some(ed) = self.source_editor.clone() {
            // AF-P3-b spec 2: the text field (the point of this dialog) takes
            // focus on open; Enter submits it (Apply). Escape = Cancel.
            let focus_open = std::mem::take(&mut self.dialog_focus_request);
            egui::Window::new("Set addon source")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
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
                            .desired_width(320.0)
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
                        }
                    });
                    // store edited id back
                    if let Some(e) = self.source_editor.as_mut() {
                        e.external_id = id;
                        e.provider = provider;
                    }
                });
        }

        if let Some(cl) = &mut self.changelog {
            let mut open = cl.open;
            egui::Window::new(format!("Changelog: {}", cl.title))
                .open(&mut open)
                .default_size([640.0, 420.0])
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.label(egui::RichText::new(&cl.text).small());
                    });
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
            egui::Window::new(format!("Trace: {name}"))
                .collapsible(false)
                .resizable(true)
                .default_size([560.0, 320.0])
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    if let Some((text, acknowledged)) = &failure {
                        ui.colored_label(
                            tabs::tone(ui, tabs::Tone::Bad),
                            egui::RichText::new(format!("Last failure: {text}")).strong(),
                        );
                        if !*acknowledged {
                            if ui.button("Acknowledge").clicked() {
                                ack = true;
                            }
                        } else {
                            ui.weak("acknowledged");
                        }
                        ui.separator();
                    }
                    ui.horizontal(|ui| {
                        ui.weak(format!("{} log line(s)", lines.len()));
                        if ui.button("Copy trace").clicked() {
                            ui.ctx().copy_text(lines.join("\n"));
                        }
                    });
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if lines.is_empty() {
                                ui.weak("Nothing logged for this addon yet.");
                            }
                            for line in &lines {
                                ui.label(egui::RichText::new(line.clone()).monospace().small());
                            }
                        });
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                });
            if ack {
                self.rows.acknowledge(&key);
            }
            if close {
                self.trace_view = None;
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

    /// AF-P3-b spec 1/2: a modal window is open, so it owns the keyboard
    /// (accelerators are inert, Escape/Enter belong to the dialog).
    pub fn modal_open(&self) -> bool {
        self.remove_dialog.is_some()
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
        let patterns: [(egui::Modifiers, egui::Key, KeyMods, AccelKey); 9] = [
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
            (
                cmd,
                egui::Key::Tab,
                KeyMods {
                    command: true,
                    ..KeyMods::NONE
                },
                AccelKey::Tab,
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
        match accel {
            Accel::Tab(t) => self.tab = t,
            Accel::Cycle => self.tab = next_tab(self.tab),
            Accel::Rescan => {
                if !self.scanning {
                    self.scanning = true;
                    self.send(Cmd::Rescan);
                }
            }
            Accel::Check => {
                if !self.checking {
                    self.checking = true;
                    self.send(Cmd::Check);
                }
            }
            Accel::ApplyAll => {
                if !self.updates.is_empty() {
                    self.send(Cmd::ApplyAll);
                }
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
        ));
        // AF-IMP-1: no direct ini write here. The UI's config snapshot can be
        // stale on `[addon ...]` sections; the worker merges + persists.
        self.send(Cmd::SaveUiConfig {
            scale: Some(c.ui.scale),
            window_w: None,
            window_h: None,
            sort: None,
            discover_sort: None,
        });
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
        self.send(Cmd::SaveUiConfig {
            scale: None,
            window_w: Some(wv),
            window_h: Some(hv),
            sort: None,
            discover_sort: None,
        });
    }
}

impl eframe::App for AppGui {
    /// Runs before every UI pass, and also while the window is hidden (tray).
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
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
                    }
                }
                crate::tray::TrayAction::Check => self.send(Cmd::Check),
                crate::tray::TrayAction::Quit => {
                    self.quit = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                crate::tray::TrayAction::None => {}
            }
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
                self.toast = Some((msg.to_string(), std::time::Instant::now()));
            }
            if let Some(tray) = &self.tray {
                tray.set_tooltip(TRAY_TOOLTIP_TRAY);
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

        if let Some(rect) = ctx.input(|i| i.viewport().inner_rect) {
            self.window_size = Some(rect.size());
        }
        self.maybe_save_window_size();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.zoom_shortcuts(&ui.ctx().clone());
        // AF-P3-b spec 1: global accelerators, once per frame like the zoom keys
        self.accelerators(&ui.ctx().clone());
        self.worker_banner(ui);
        // AF-P3-b spec 8: "Update installed - Restart now / Later"
        self.update_ready_banner(ui);
        egui::Panel::top("top").show(ui, |ui| {
            self.top_bar(ui);
            ui.add_space(2.0);
            self.tab_bar(ui);
        });
        egui::Panel::bottom("status").show(ui, |ui| {
            self.status_bar(ui);
        });
        egui::CentralPanel::default().show(ui, |ui| {
            self.render_tab(ui);
        });
        let ctx = ui.ctx().clone();
        self.dialogs(&ctx);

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
        });
        assert_eq!(
            banner.as_ref().map(|b| b.summary()),
            Some("Update all: 4 addon(s) updated".to_string())
        );
        banner = Some(ApplyReport {
            total: 4,
            updated: 2,
            failed: 2,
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
    use super::EnrichUi;
    use crate::rowstate::{RowStates, RowStatus};

    fn seed_rows(rows: &mut RowStates, n: usize) {
        for i in 0..n {
            rows.running(&format!("curse:{i}"), "resolving", 0.0);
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
        // running: EnrichProgress marks every row resolving + header x/N.
        ui.on_enrich_progress(1, 3);
        assert!(ui.running && ui.resolving);
        assert_eq!(ui.header_text().as_deref(), Some("Enriching 1 / 3"));
        seed_rows(&mut rows, 3);
        for i in 0..3 {
            assert!(matches!(rows.badge(&format!("curse:{i}"), 0.0),
                Some(RowStatus::Running { phase, .. }) if phase == "resolving"));
        }
        // done: EnrichDone settles the header; the resolving badges end.
        ui.on_enrich_progress(3, 3);
        ui.finish();
        rows.clear_running_with_phase_prefix("resolving");
        assert!(!ui.running);
        assert_eq!(ui.header_text(), None);
        assert!(
            rows.get("curse:0").is_none(),
            "resolving badge cleared, no failure left"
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
        rows.clear_running_with_phase_prefix("resolving");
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
        // Stop: the job settles (idle), rows cleared of resolving badges, no
        // unacknowledged failure is created by the stop.
        ui.settle();
        rows.clear_running_with_phase_prefix("resolving");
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
        assert_eq!(ui.header_text().as_deref(), Some("Enriching 12 / 300"));
        ui.on_check_progress(300, 300);
        assert!(ui.checking);
        assert_eq!(ui.header_text().as_deref(), Some("Enriching 300 / 300"));
        ui.finish();
        assert!(!ui.checking);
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
            "Already up to date (0.3.11).",
            "app update 9.9.9 available; self-install is a Windows feature, see Settings",
            "update failed: network",
            "app self-update is not configured. Set `update_repo = owner/repo` under [app] in the .ini (GitHub Releases)",
        ] {
            let mut b = SelfUpdateBanner::default();
            b.on_self_update_done(info);
            assert!(!b.visible(), "info-only result armed the banner: {info}");
        }
        assert_eq!(parse_update_ready(UPDATED).as_deref(), Some("9.9.9"));
        assert_eq!(parse_update_ready("Already up to date (0.3.11)."), None);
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
        assert_eq!(next_tab(Tab::Log), Tab::Addons, "the cycle wraps");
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
