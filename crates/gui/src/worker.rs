//! GUI ↔ worker bridge: commands, events, and the tokio runtime loop.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::sync::mpsc;

use crate::project_icons::{self, IconIdent};
use addons_forever_core::config::{AppConfig, AutoUpdateMigration};
use addons_forever_core::engine::deps::{self, DepStatus};
use addons_forever_core::engine::install::{self, InstallProgress};
use addons_forever_core::engine::scan;
use addons_forever_core::engine::update::{self, UpdateInfo};
use addons_forever_core::providers::Registry;
use addons_forever_core::store::{AddonState, StateStore};
use addons_forever_core::types::{AppCtx, Channel, FileSelect, ProviderKind, SearchItem};

/// AF-P3-b spec 4: the cap on search results the worker fetches (all pages,
/// up to this many). The Discover tab's "showing N of M" line is built from
/// this constant, so it lives here, next to the fetch loop that enforces it.
pub const SEARCH_CAP: usize = 500;

/// Self-update source: a GitHub `owner/repo` (optional, set via `[app] update_repo`).
#[derive(Debug, Clone)]
pub enum Cmd {
    Rescan,
    /// Switch client flavor: drop the running scan, restore that flavor's
    /// list from the session cache (or clear), and rescan its folder.
    SetFlavor(addons_forever_core::flavor::Flavor),
    Check,
    /// AF-UX3a spec 4: check updates for the selected addons only (bulk
    /// toolbar). The scoped result is reported through the normal CheckDone
    /// event; the UI merges it into the global update list.
    CheckKeys(Vec<String>),
    ApplyAll,
    /// Install updates for a single addon.
    ApplyKey(String),
    /// Re-install/update a known addon.
    InstallExisting(String),
    /// Fresh install of a searched addon.
    InstallNew {
        provider: ProviderKind,
        external_id: String,
        name: String,
        channel: Option<Channel>,
    },
    Uninstall(String),
    Search {
        provider: ProviderKind,
        query: String,
        page: u32,
        /// AF124 (Audit D3): request generation stamped at submit; every
        /// completion carries it so superseded results can be ignored.
        gen: u64,
    },
    Changelog {
        key: String,
    },
    SetFlags {
        key: String,
        auto: Option<bool>,
        ignored: Option<bool>,
        channel: Option<Channel>,
    },
    /// Write a portable JSON manifest of the tracked addons.
    ExportAddons(std::path::PathBuf),
    /// Install every addon listed in a portable JSON manifest.
    ImportAddons(std::path::PathBuf),
    /// Manual provider binding ("set source").
    Override {
        key: String,
        provider: ProviderKind,
        external_id: String,
    },
    /// Install by pasting a URL (github repo, curse slug page, mmoui file, zip URL).
    InstallUrl(String),
    /// AF-UI2-C3 (AFUI-19): install a LOCAL zip dropped onto the window -
    /// the offline half of the pipeline (no download, no hash source).
    InstallLocalZip(std::path::PathBuf),
    /// ARC-127 v3: the settings form save. `id` is the GUI's save identity,
    /// echoed back in `Ev::ConfigSaved` so the UI applies the draft only
    /// after the worker confirms the write (and never for a stale save).
    SaveConfig {
        id: u64,
        cfg: Box<AppConfig>,
    },
    /// AF-IMP-1: the UI's autosaves (window autosize, zoom shortcut) go
    /// through the command channel: the worker is the only ini writer, so a
    /// stale UI snapshot can never clobber `[addon ...]` sections the worker
    /// just persisted. `None` fields stay unchanged. AF-UI2-C3: the patch is
    /// a struct (the growing key list wanted a home, not a positional pile).
    SaveUiConfig(Box<UiPatch>),
    /// Query the app release feed (no install).
    CheckAppUpdate,
    /// Install the app update (swap + restart-on-next-launch).
    SelfUpdate,
    /// Result of a background scan; dropped when a newer scan has started.
    ScanFinished {
        gen: u64,
        report: Box<scan::ScanReport>,
    },
    /// AF-PERF Phase 2: result of a background provider enrichment. `gen`
    /// gates it: a newer user command supersedes the result, which is dropped.
    EnrichFinished {
        gen: u64,
        report: Box<scan::ScanReport>,
        /// The local-walk folder list, kept so the check job can be chained and
        /// a Stop can settle every row (one folder, one owner is re-applied).
        folders: Vec<addons_forever_core::types::FolderInfo>,
    },
    /// AF-PERF Phase 2: result of a background update check. `gen` gates it;
    /// `store` carries the checked state (cached metadata + pending updates) to
    /// merge back when no user command superseded the job.
    CheckFinished {
        gen: u64,
        outcome: Box<update::CheckOutcome>,
        store: Box<StateStore>,
    },
    /// AF-PERF Phase 2: a Stop control - cancel in-flight enrichment/check,
    /// leave the local list intact, and settle the rows to idle (not a failure).
    Stop,
    /// AF-P3-c specs 1/6: run a native file dialog on a blocking thread. The
    /// egui `ui()` path only sends this command; the modal dialog (and the
    /// log-file write that follows it) run off the UI loop. The result comes
    /// back as `Ev::DialogResult`.
    Dialog {
        purpose: DialogPurpose,
    },
    /// AF-P3-c spec 2: read the clipboard (with a retry budget) on a blocking
    /// thread. The Paste button becomes async: the result arrives as
    /// `Ev::ClipboardText` and fills the field that requested it.
    ClipboardRead {
        target: ClipboardTarget,
    },
    /// AF124 (Project-Icons): resolve one addon's project art (approved
    /// provider thumbnail, else the addon's OWN declared local raster).
    /// Runs detached with a bounded concurrency; the completion carries the
    /// request generation so a stale policy switch drops it.
    LoadProjectIcon {
        ident: IconIdent,
        gen: u64,
        url: Option<String>,
        local_dirs: Vec<PathBuf>,
    },
    /// AF-PR3A (review point 4): write text to the system clipboard on a
    /// blocking thread with the same retry budget as reads. The egui
    /// `copy_text` output path initializes `arboard` ONCE at window creation;
    /// a Windows clipboard that is momentarily locked at startup leaves it
    /// permanently disabled, and every later Copy is a silent no-op (the
    /// owner's Windows test-drive: "copying to clipboard ... doesn't work").
    /// This command opens the clipboard FRESH on every attempt, and the
    /// result surfaces through `Ev::ClipboardWritten` - a failed copy is
    /// reported, never swallowed.
    ClipboardWrite {
        text: String,
        feedback: CopyFeedback,
    },
}

/// AF-PR3A (review point 4): what the UI does with a clipboard-write result
/// (the "never silent" rule: success confirms, failure reports).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CopyFeedback {
    /// Copy log: on success record this Log-tab line.
    PushLog(String),
    /// Copy line / Copy trace: on success show this toast.
    Toast(String),
}

/// AF-P3-c spec 1/6: which native dialog to open, and what to do with the
/// chosen path. Carried into the blocking task by `Cmd::Dialog`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DialogPurpose {
    /// Settings "Browse...": pick the AddOns folder.
    BrowseAddonsDir,
    /// Settings "Export addon list...": choose the JSON manifest target.
    ExportAddons,
    /// Settings "Import addon list...": choose the manifest to read.
    ImportAddons,
    /// Log tab "Save log...": choose the text file, then write `text` to it
    /// (spec 6: the write runs on the SAME blocking task as the dialog).
    SaveLog { text: String },
}

/// AF-P3-c spec 1/6: the dialog outcome, returned by `Ev::DialogResult`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DialogOutcome {
    /// The user cancelled the dialog.
    Cancelled,
    /// A path was chosen (export/import/browse).
    Picked(std::path::PathBuf),
    /// SaveLog: the file was written.
    Wrote(std::path::PathBuf),
    /// SaveLog: the write failed.
    WriteFailed(String),
}

/// AF-P3-c spec 2: which text field an async clipboard read fills.
/// AF-PR3B (review round 2, item 5): the Discover paste target retired
/// with its button (URL pastes are native: Ctrl+V / right-click Paste).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardTarget {
    /// The Settings "AddOns folder" form field.
    SettingsDir,
    /// AF-PR3C (item 3): the OS-clipboard PASTE BRIDGE. Every paste
    /// gesture (Ctrl/Cmd+V, the text field's right-click Paste, any paste
    /// target) reads the SYSTEM clipboard through the fresh-handle seam
    /// FIRST; the result is pushed into egui's input clipboard and
    /// delivered as a Paste event, so external content lands in the app
    /// even when the window server's clipboard bridge (winit's cached
    /// handle) is not reaching the OS (the owner's Windows report: copies
    /// paste in-app, never out, and external content never in).
    Bridge,
}

/// AF-UI2-C3: one autosave patch of the `[ui]` section. Fields are
/// `None` = leave the key untouched; the worker merges + persists (the
/// single ini writer, AF-IMP-1).
#[derive(Clone, Debug, Default)]
pub struct UiPatch {
    pub scale: Option<f32>,
    pub window_w: Option<f32>,
    pub window_h: Option<f32>,
    /// AF-P3-b spec 7: the addons table sort `(column, ascending)`, saved
    /// on header click; the same command path as every other `[ui]` key.
    pub sort: Option<(usize, bool)>,
    /// AF-P3-b spec 7: the Discover table sort, its own ini keys.
    pub discover_sort: Option<(usize, bool)>,
    /// AF-UI2-C3 (AFUI-17): the resolved table density (the window-derived
    /// startup hint the autosave persists).
    pub density: Option<String>,
    /// AF-UI2-C3 (AFUI-12): the migration-consent dismissal ("Got it").
    pub consent_seen: Option<bool>,
}

/// AF-P3-c spec 1/6: the dialog seam. The worker runs this on a blocking
/// task (`tokio::task::spawn_blocking`), never on the UI thread. Production
/// uses [`RfdDialogs`] (the real `rfd::FileDialog`, see its impl); tests
/// inject a fake picker returning a canned path.
pub trait DialogDriver: Send + Sync + 'static {
    /// Opens the native dialog for `purpose` and returns the chosen path, or
    /// `None` on cancel. Blocks the CALLING (non-UI) thread while the modal
    /// native dialog is open.
    fn pick(&self, purpose: &DialogPurpose) -> Option<std::path::PathBuf>;
}

/// AF-P3-c spec 1/6: the production dialog driver - the native `rfd` file
/// dialogs. This is the ONLY place `rfd` is called: the four call sites the
/// AF-P3-c brief measured in `tabs.rs` (Browse `tabs.rs:1684`, Export
/// `:1923`, Import `:1931`, Save log `:2005` on the baseline tip) now send
/// `Cmd::Dialog` and receive `Ev::DialogResult`, so the modal dialog and the
/// save-log write run here, on a blocking thread.
pub struct RfdDialogs;

impl DialogDriver for RfdDialogs {
    fn pick(&self, purpose: &DialogPurpose) -> Option<std::path::PathBuf> {
        match purpose {
            DialogPurpose::BrowseAddonsDir => rfd::FileDialog::new().pick_folder(),
            DialogPurpose::ExportAddons => rfd::FileDialog::new()
                .set_file_name("addons-forever-export.json")
                .save_file(),
            DialogPurpose::ImportAddons => rfd::FileDialog::new()
                .add_filter("Addons Forever export", &["json"])
                .pick_file(),
            DialogPurpose::SaveLog { .. } => rfd::FileDialog::new()
                .set_file_name("addons-forever-log.txt")
                .save_file(),
        }
    }
}

/// AF-P3-c spec 2: the clipboard seam. Production reads via `arboard`;
/// tests inject a fake. Kept behind a trait so the retry loop
/// ([`clipboard_read_with_retry`]) is a clock-free pure function.
pub trait ClipboardDriver: Send + Sync + 'static {
    /// One read attempt: `Ok(text)` (possibly empty), `Err(msg)` when the
    /// clipboard is held by another process.
    fn try_read(&self) -> Result<String, String>;
    /// AF-PR3A (review point 4): one write attempt: `Ok(())` on success,
    /// `Err(msg)` when the clipboard is held (the Windows "momentarily
    /// occupied" case the retry budget exists for).
    fn try_write(&self, text: &str) -> Result<(), String>;
}

/// AF-P3-c spec 2: the production clipboard driver (`arboard`). The
/// per-attempt open+read is the OS clipboard handshake; failures are the
/// "momentarily held" case the retry budget (12 tries) exists for.
pub struct ArboardClipboard;

impl ClipboardDriver for ArboardClipboard {
    fn try_read(&self) -> Result<String, String> {
        arboard::Clipboard::new()
            .and_then(|mut cb| cb.get_text())
            .map_err(|e| e.to_string())
    }

    /// AF-PR3A (review point 4): the per-attempt open+write handshake. A
    /// fresh `Clipboard::new()` per attempt (not a cached handle) is the
    /// point - it recovers from a transiently locked clipboard, which the
    /// egui-internal one-shot `arboard` init cannot.
    fn try_write(&self, text: &str) -> Result<(), String> {
        arboard::Clipboard::new()
            .and_then(|mut cb| cb.set_text(text.to_owned()))
            .map_err(|e| e.to_string())
    }
}

/// AF-P3-c spec 2: the clipboard retry budget (was `tabs.rs:1085-1095` on
/// the baseline tip: 12 tries x (arboard open+read + 10 ms sleep) run on the
/// UI thread). The retry loop is pure: `attempts` reads, `pause` between
/// them. The production loop runs on a blocking task with a real sleep; the
/// tests drive it with a counting fake driver and a recording clock, so the
/// "no sleep on the UI thread" claim is asserted, not assumed.
pub const CLIPBOARD_ATTEMPTS: usize = 12;
pub const CLIPBOARD_RETRY_MS: u64 = 10;

pub fn clipboard_read_with_retry(
    driver: &dyn ClipboardDriver,
    attempts: usize,
    mut pause: impl FnMut(std::time::Duration),
) -> Result<String, String> {
    let mut last = String::from("no clipboard access");
    for i in 0..attempts.max(1) {
        match driver.try_read() {
            Ok(text) => return Ok(text),
            Err(e) => last = e,
        }
        if i + 1 < attempts {
            pause(std::time::Duration::from_millis(CLIPBOARD_RETRY_MS));
        }
    }
    Err(last)
}

/// AF-PR3A (review point 4): the write sibling of
/// [`clipboard_read_with_retry`] - a clock-free pure function. The copy
/// buttons on Windows were silent no-ops because the egui output path opens
/// the clipboard once at window creation; a transient lock there poisons every
/// later copy. This opens the clipboard per attempt with the same retry budget,
/// so a momentary lock recovers and a real failure returns the last error to
/// be surfaced (never swallowed).
pub fn clipboard_write_with_retry(
    driver: &dyn ClipboardDriver,
    text: &str,
    attempts: usize,
    mut pause: impl FnMut(std::time::Duration),
) -> Result<(), String> {
    let mut last = String::from("no clipboard access");
    for i in 0..attempts.max(1) {
        match driver.try_write(text) {
            Ok(()) => return Ok(()),
            Err(e) => last = e,
        }
        if i + 1 < attempts {
            pause(std::time::Duration::from_millis(CLIPBOARD_RETRY_MS));
        }
    }
    Err(last)
}

#[derive(Debug, Clone)]
pub enum Ev {
    /// AF-P3-c spec 4: FULL SYNC point - connect/reload/flavor-switch/
    /// directory-change (the GUI replaces its store). Per-mutation emissions
    /// use `Ev::StatePatch`; the GUI merges the patch into its store.
    StateFull {
        addons: Vec<AddonState>,
    },
    /// AF-P3-c spec 4: change-set delta. `upsert` carries exactly the rows
    /// the worker touched since the last emit (dirty set), `remove` the keys
    /// whose rows left the store. The full store is NOT cloned per mutation.
    StatePatch {
        upsert: Vec<AddonState>,
        remove: Vec<String>,
    },
    /// ARC-127 v3: acknowledgment of one `Cmd::SaveConfig`. The `id` echoes
    /// the command's save identity; `result` is the actual write outcome.
    /// The GUI keeps the draft dirty until the matching `Ok` and shows the
    /// error (keeping the previous active policy) on `Err`.
    ConfigSaved {
        id: u64,
        result: Result<(), String>,
    },
    /// AF-UI2-C3 (AFUI-12 / UX P1-3): the loader collapsed legacy
    /// per-addon auto-update flags into the global switch. The GUI shows
    /// the one-time consent banner (the Log line alone was the whisper).
    AutoUpdateMigration {
        flags_found: usize,
        global_on: bool,
    },
    /// AF-P3-c specs 1/6: result of a native file dialog run on a blocking
    /// thread (`Cmd::Dialog`). The egui loop never blocks on `rfd`.
    DialogResult {
        purpose: DialogPurpose,
        outcome: DialogOutcome,
    },
    /// AF-P3-c spec 2: result of an off-thread clipboard read
    /// (`Cmd::ClipboardRead`), routed back to the field that requested it.
    /// AF124 (Project-Icons): the outcome of one LoadProjectIcon job. The
    /// provider key + external id ride back unchanged so the UI matches the
    /// CURRENT identity + revision; a mismatch is dropped. An icon failure is
    /// NOT Ev::Failed (it resets nothing).
    ProjectIcon {
        ident: IconIdent,
        gen: u64,
        rev: String,
        image: Result<egui::ColorImage, String>,
        /// ARC-127 v3: the image is a LOCAL fallback shown because the
        /// remote fetch failed transiently; the GUI keeps a cooldown so a
        /// later retry can upgrade to the real project artwork.
        local_fallback: bool,
    },
    ClipboardText {
        target: ClipboardTarget,
        result: Result<String, String>,
    },
    /// AF-PR3A (review point 4): result of an off-thread clipboard write
    /// (`Cmd::ClipboardWrite`). `Ok` = the text is on the system clipboard;
    /// `Err` = every attempt hit the OS clipboard handshake failure (the UI
    /// reports it, the copy is never a silent no-op).
    ClipboardWritten {
        feedback: CopyFeedback,
        result: Result<(), String>,
    },
    ScanProgress {
        folder: String,
        done: usize,
        total: usize,
    },
    ScanDone {
        matched: usize,
        unmatched: usize,
    },
    /// AF-PERF Phase 3: provider enrichment progress (the network half of the
    /// scan). Carries the provider label and resolved/total folders so the
    /// header shows `Enriching addons... 12/300` and rows settle to
    /// Running{resolving}. Distinct from `ScanProgress` (the local walk) so the
    /// user-initiated Scan flow is unchanged.
    EnrichProgress {
        phase: String,
        done: usize,
        total: usize,
    },
    /// AF-PERF Phase 3: enrichment settled (or cancelled). `resolved` is the
    /// number of folders a provider claimed, `unresolved` the unmanaged rows
    /// that remain; the header reports the final counts.
    EnrichDone {
        resolved: usize,
        unresolved: usize,
    },
    /// AF-PERF Phase 3: one addon's enrichment/check ended in a provider
    /// failure. Persistent per-row `Failed` carrying the provider's error text
    /// (visible in the row trace); never a self-dismissing indicator.
    RowFailed {
        key: String,
        msg: String,
    },
    CheckProgress {
        name: String,
        done: usize,
        total: usize,
    },
    CheckDone {
        updates: Vec<UpdateInfo>,
        failed: Vec<(String, String)>,
        offline: bool,
    },
    InstallProgress {
        key: String,
        name: String,
        phase: String,
        bytes: u64,
        total: Option<u64>,
    },
    InstallDone {
        key: String,
        name: String,
        version: Option<String>,
    },
    /// AF-UX3b spec 5: an apply batch ("Update all", "Update for selection",
    /// single Update) finished. The UI surfaces this as a persistent status
    /// bar banner, not only a log line.
    ApplyDone {
        total: usize,
        updated: usize,
        failed: usize,
        /// AF-UI2-C1 (AFUI-1b): the batch ended at a cooperative Stop
        /// boundary (per-addon); the rest was not attempted.
        stopped: bool,
    },
    Failed {
        key: String,
        msg: String,
    },
    SearchDone {
        provider: ProviderKind,
        query: String,
        page: u32,
        items: Vec<SearchItem>,
        total: u32,
        /// AF124 (Audit D3): generation of the Cmd::Search this answers;
        /// anything other than the current request is dropped by the UI.
        gen: u64,
        /// A page failed after earlier pages succeeded: the list is real
        /// but incomplete. Distinct from the normal result cap.
        partial: bool,
    },
    /// AF124 (Audit D3): a search failed outright. Carries the same request
    /// identity as SearchDone so an outdated failure cannot touch the
    /// spinner, results, or any unrelated job state.
    SearchFailed {
        provider: ProviderKind,
        query: String,
        gen: u64,
        msg: String,
    },
    ChangelogDone {
        key: String,
        title: String,
        text: String,
    },
    /// A newer app release exists (the update flows live in Settings).
    SelfUpdateAvailable {
        version: String,
    },
    /// A just-installed addon declares dependencies that are missing from the
    /// AddOns folder; the GUI offers to install them.
    DepsFound {
        addon: String,
        deps: Vec<DepStatus>,
    },
    Log {
        line: String,
    },
    SelfUpdateDone {
        info: String,
    },
    /// AF-IMP-1: the worker thread ended (panic, runtime failure, spawn
    /// failure). The UI turns this into a visible banner: a dead worker must
    /// never present as silent buttons.
    WorkerDied {
        msg: String,
    },
}

pub struct WorkerHandle {
    pub tx: mpsc::UnboundedSender<Cmd>,
    pub rx: mpsc::UnboundedReceiver<Ev>,
    /// AF-IMP-1: false once the worker thread has exited for any reason.
    /// Independent of the event channel, so it also detects a thread that
    /// died before/without sending anything.
    pub alive: Arc<std::sync::atomic::AtomicBool>,
}

/// Spawn the worker thread with its own tokio runtime; it owns the StateStore.
pub const EXPORT_FORMAT: &str = "addons-forever-export";

#[derive(serde::Serialize, serde::Deserialize)]
pub struct ExportEntry {
    pub provider: String,
    pub external_id: String,
    pub name: String,
    pub auto_update: bool,
    pub channel: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct ExportManifest {
    pub format: String,
    pub version: u32,
    pub exported_at: String,
    pub addons: Vec<ExportEntry>,
}

pub fn spawn(
    cfg: Arc<AppConfig>,
    data_dir: PathBuf,
    app_version: &'static str,
    migration: Option<AutoUpdateMigration>,
) -> WorkerHandle {
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<Cmd>();
    let handle_tx = cmd_tx.clone();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel::<Ev>();
    // AF-IMP-1: liveness. The flag flips to false when the worker thread
    // leaves `worker_main` for any reason (normal end, panic, runtime build
    // failure), so the GUI can show a banner instead of dead buttons.
    let alive = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let thread_alive = alive.clone();
    let spawn_alive = alive.clone();
    let spawn_ev = ev_tx.clone();

    let spawn_res = std::thread::Builder::new()
        .name("fa-worker".into())
        .spawn(move || {
            struct AliveGuard(Arc<std::sync::atomic::AtomicBool>);
            impl Drop for AliveGuard {
                fn drop(&mut self) {
                    self.0.store(false, std::sync::atomic::Ordering::SeqCst);
                }
            }
            let _alive = AliveGuard(thread_alive);
            worker_main(
                cmd_tx,
                &mut cmd_rx,
                &ev_tx,
                cfg,
                data_dir,
                app_version,
                migration,
            );
        });

    if let Err(e) = spawn_res {
        spawn_alive.store(false, std::sync::atomic::Ordering::SeqCst);
        let _ = spawn_ev.send(Ev::WorkerDied {
            msg: format!("could not start the background worker: {e}"),
        });
    }

    WorkerHandle {
        tx: handle_tx,
        rx: ev_rx,
        alive,
    }
}

/// Worker thread body: builds the runtime and runs the command loop. A tokio
/// runtime build failure and a panic inside the loop are reported on the event
/// channel (AF-IMP-1) rather than reaching the thread's default panic hook,
/// where the GUI would see nothing at all.
fn worker_main(
    cmd_tx: mpsc::UnboundedSender<Cmd>,
    cmd_rx: &mut mpsc::UnboundedReceiver<Cmd>,
    ev: &mpsc::UnboundedSender<Ev>,
    cfg: Arc<AppConfig>,
    data_dir: PathBuf,
    app_version: &'static str,
    migration: Option<AutoUpdateMigration>,
) {
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = ev.send(Ev::WorkerDied {
                msg: format!("the background worker could not start (no async runtime): {e}"),
            });
            return;
        }
    };
    let body = std::panic::AssertUnwindSafe(|| {
        rt.block_on(async {
            run(cmd_tx, cmd_rx, ev, cfg, data_dir, app_version, migration).await;
        })
    });
    if let Err(p) = std::panic::catch_unwind(body) {
        let msg = panic_message(&p);
        let _ = ev.send(Ev::WorkerDied {
            msg: format!("the background worker crashed: {msg}"),
        });
    }
}

/// AF-UI2-C1 (AFUI-1b): drain the command queue while an apply batch runs
/// between addons. `do_apply` executes ON the command loop, so a `Cmd::Stop`
/// that arrives mid-batch is stranded in the queue until the whole batch ends
/// (the owner-reported "Stop does nothing during Update all"). This hook runs
/// at every per-addon boundary: Stop is reported, everything else is pushed
/// back into the queue (order preserved) for the loop.
fn drain_apply_stop(
    rx: &mut mpsc::UnboundedReceiver<Cmd>,
    fwd: &mpsc::UnboundedSender<Cmd>,
) -> bool {
    let mut stop = false;
    while let Ok(cmd) = rx.try_recv() {
        match cmd {
            Cmd::Stop => stop = true,
            other => {
                let _ = fwd.send(other);
            }
        }
    }
    stop
}

/// Panic payload to text, for the crash banner.
fn panic_message(payload: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".to_string()
    }
}

struct Worker {
    // Separate from the scan counter. Invalidate queued icon work on
    // policy changes, even when jobs are waiting on a semaphore permit.
    icon_epoch: Arc<std::sync::atomic::AtomicU64>,
    ev: mpsc::UnboundedSender<Ev>,
    /// Sends ScanFinished back into the command loop (spawned scans).
    cmd_tx: mpsc::UnboundedSender<Cmd>,
    cfg: Arc<AppConfig>,
    ctx: AppCtx,
    data_dir: PathBuf,
    store: StateStore,
    /// Bumped on every scan start / flavor switch: running scans carry the
    /// generation they started with and are dropped when it goes stale.
    /// AF-PERF Phase 2: every user command that supersedes background work
    /// bumps it, so enrichment and check jobs are dropped on newer intent.
    gen: u64,
    /// AF-PERF Phase 2: cooperative Stop. `Cmd::Stop` flips the current flag;
    /// the running enrichment/check polls it at provider boundaries. Each new
    /// job installs a fresh flag so a Stop cannot cancel a later job.
    cancel: Arc<std::sync::atomic::AtomicBool>,
    /// AF-PERF Phase 2: the running background job counter (enrichment and
    /// check), so the command loop knows when to launch a chained job.
    jobs_running: usize,
    /// AF-PERF Phase 2: folders the local walk listed, kept for the check job
    /// (per-folder name hints) and to settle rows on a Stop.
    pending_folders: Vec<addons_forever_core::types::FolderInfo>,
    /// AF-PERF Phase 2: a startup check was scheduled; launch it once the
    /// provider-enrichment job finishes (so the check sees resolved sources).
    startup_check_armed: bool,
    /// AF-PERF Phase 2: the next `CheckFinished` (a startup/periodic background
    /// check) should auto-apply the updates it finds, honouring the global
    /// switch. Consumed exactly once.
    pending_check_auto_apply: bool,
    /// AF-PERF Phase 2: the next `CheckFinished` was triggered by "Update all":
    /// apply every update (not only the auto-update-allowed subset).
    apply_all_pending: Option<()>,
    /// AF-PERF Phase 2 (test seam): stub providers injected by the startup
    /// harness so the acceptance test can drive a SLOW enrichment headlessly.
    /// Empty in production, where the real `Registry` is used.
    #[cfg(test)]
    test_providers: Vec<Arc<dyn addons_forever_core::types::Provider>>,
    /// Scanned lists per flavor for this session: switching flavors shows the
    /// known state instantly, then the rescan refreshes it. AF-P3-c spec 4:
    /// the WHOLE store moves in and out (no per-switch deep clone of every
    /// row - the switch emits one `Ev::StateFull`).
    flavor_cache: std::collections::BTreeMap<addons_forever_core::flavor::Flavor, StateStore>,
    /// AF-P3-c spec 4: keys touched by a store mutation since the last emit
    /// (every mutation site adds its key). `emit_state` drains it into an
    /// `Ev::StatePatch` carrying only those rows - per-mutation events
    /// transfer O(touched) rows, not O(store).
    dirty: std::collections::BTreeSet<String>,
    /// AF-P3-c spec 4: keys whose rows left the store since the last emit
    /// (uninstall, re-keying override). Carried in the patch's `remove`.
    removed: std::collections::BTreeSet<String>,
    /// AF-P3-c spec 1/6: the native-dialog seam (production: `RfdDialogs`).
    dialogs: Arc<dyn DialogDriver>,
    /// AF-P3-c spec 2: the clipboard seam (production: `ArboardClipboard`).
    clipboard: Arc<dyn ClipboardDriver>,
    _watcher: Option<scan::WatcherHandle>,
    watcher_tx: mpsc::UnboundedSender<()>,
    watcher_rx: mpsc::UnboundedReceiver<()>,
}

impl Worker {
    fn log(&self, line: impl AsRef<str>) {
        let ts = chrono_now();
        let _ = self.ev.send(Ev::Log {
            line: format!("[{ts}] {}", line.as_ref()),
        });
    }

    fn addons_dir(&self) -> Option<PathBuf> {
        self.cfg.addons_dir()
    }

    fn sel(&self, channel: Channel) -> FileSelect {
        FileSelect::from_cfg_channel(&self.cfg, channel)
    }

    /// Store is in-memory; user intent (auto/channel/ignored pins) goes to the
    /// ini's `[addon ...]` sections. Nothing else is written to disk.
    /// AF-P3-c spec 4: persistence unchanged; the state emission is now a
    /// change-set patch (`emit_state`), not a full deep clone per mutation.
    fn save_state(&mut self) {
        self.persist_cfg();
        self.emit_state();
    }

    /// AF-P3-c spec 4: persist + FULL SYNC. For reload points: the local-walk
    /// commit and the scan/enrich/check results replace the store wholesale
    /// (apply points where a row diff needs the whole store - documented in
    /// the AF-P3-c frame-budget rig).
    fn save_state_full(&mut self) {
        self.persist_cfg();
        self.emit_state_full();
    }

    fn persist_cfg(&mut self) {
        let mut c = (*self.cfg).clone();
        if self.store.write_overrides(&mut c) {
            let path = addons_forever_core::config::AppConfig::config_path(&self.data_dir);
            if let Err(e) = c.save(&path) {
                self.log(format!("config save failed: {e}"));
            } else {
                self.cfg = Arc::new(c);
            }
        }
    }

    /// AF-P3-c spec 4: emit the change set (dirty rows + removed keys) and
    /// clear it. A mutation touching one row transfers ONE row, not 300.
    fn emit_state(&mut self) {
        if self.dirty.is_empty() && self.removed.is_empty() {
            return;
        }
        let upsert: Vec<AddonState> = self
            .dirty
            .iter()
            .filter_map(|k| self.store.addons.get(k))
            .cloned()
            .collect();
        let remove: Vec<String> = std::mem::take(&mut self.removed).into_iter().collect();
        self.dirty.clear();
        let _ = self.ev.send(Ev::StatePatch { upsert, remove });
    }

    /// AF-P3-c spec 4: full store sync (startup seed, reload, flavor switch,
    /// directory change). Clears any pending change set.
    fn emit_state_full(&mut self) {
        self.dirty.clear();
        self.removed.clear();
        let addons: Vec<AddonState> = self.store.addons.values().cloned().collect();
        let _ = self.ev.send(Ev::StateFull { addons });
    }

    /// AF-P3-c spec 4: record that the row for `key` changed.
    fn touch(&mut self, key: &str) {
        self.removed.remove(key);
        self.dirty.insert(key.to_string());
    }

    /// AF-P3-c spec 4: record that the row for `key` left the store.
    fn touch_removed(&mut self, key: &str) {
        self.dirty.remove(key);
        self.removed.insert(key.to_string());
    }

    fn setup_watcher(&mut self) {
        self._watcher = None;
        let Some(dir) = self.addons_dir() else { return };
        match scan::spawn_watcher(dir.clone(), {
            let tx = self.watcher_tx.clone();
            move || {
                let _ = tx.send(());
            }
        }) {
            Ok(h) => {
                self._watcher = Some(h);
                self.log(format!("watching {}", dir.display()));
            }
            Err(e) => self.log(format!("watcher unavailable: {e}")),
        }
    }

    /// Background scan with a hard timeout, so an unreachable folder
    /// (flavor not installed, network share asleep) can never hang.
    /// The result is delivered as Cmd::ScanFinished and dropped if a newer
    /// scan (or a flavor switch) superseded it.
    fn start_scan(&mut self) {
        let Some(dir) = self.addons_dir() else {
            self.log("scan: no AddOns directory configured");
            let _ = self.ev.send(Ev::ScanDone {
                matched: 0,
                unmatched: 0,
            });
            return;
        };
        self.gen += 1;
        let gen = self.gen;
        let ctx = self.ctx.clone();
        let sel = self.sel(self.cfg.updates.channel);
        let ev = self.ev.clone();
        let tx = self.cmd_tx.clone();
        tokio::spawn(async move {
            let mut progress = |folder: &str, done: usize, total: usize| {
                let _ = ev.send(Ev::ScanProgress {
                    folder: folder.to_string(),
                    done,
                    total,
                });
            };
            let fut = scan::scan_addons(&ctx, &dir, &sel, &mut progress);
            match tokio::time::timeout(std::time::Duration::from_secs(120), fut).await {
                Ok(Ok(report)) => {
                    let _ = tx.send(Cmd::ScanFinished {
                        gen,
                        report: Box::new(report),
                    });
                }
                Ok(Err(e)) => {
                    let _ = ev.send(Ev::Failed {
                        key: String::new(),
                        msg: format!("Scan: {e}"),
                    });
                }
                Err(_) => {
                    let _ = ev.send(Ev::Failed {
                        key: String::new(),
                        msg:
                            "Scan timed out after 120s (folder unreadable or provider unreachable)"
                                .into(),
                    });
                }
            }
        });
    }

    /// Remember the live store under `flavor` for instant switching back.
    /// AF-P3-c spec 4: the store MOVES into the cache (no row clones); the
    /// live store is then rebuilt from the target flavor's cached store.
    fn cache_flavor_store(&mut self, flavor: addons_forever_core::flavor::Flavor) {
        let cur = std::mem::take(&mut self.store);
        self.flavor_cache.insert(flavor, cur);
    }

    /// Swap the live store to `flavor`'s cached list, or clear it when the
    /// flavor was not scanned this session. AF-P3-c spec 4: move, not clone.
    fn restore_flavor_store(&mut self, flavor: addons_forever_core::flavor::Flavor) {
        self.store = self.flavor_cache.remove(&flavor).unwrap_or_default();
    }

    /// Switch the client flavor: cancel any running scan, swap to that
    /// flavor's cached list (or clear the view), persist, and rescan.
    async fn do_set_flavor(&mut self, flavor: addons_forever_core::flavor::Flavor) {
        if self.cfg.app.flavor == flavor {
            return;
        }
        let old = self.cfg.app.flavor;
        self.cache_flavor_store(old);
        self.gen += 1; // supersede running scans
        let mut c = (*self.cfg).clone();
        c.app.flavor = flavor;
        self.icon_epoch
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.cfg = Arc::new(c);
        self.ctx = AppCtx::new(self.cfg.clone(), self.ctx.app_version);
        let path = addons_forever_core::config::AppConfig::config_path(&self.data_dir);
        if let Err(e) = self.cfg.save(&path) {
            self.log(format!("config save failed: {e}"));
        }
        self.restore_flavor_store(flavor);
        self.setup_watcher();
        self.log(format!("switched to {}; rescanning", flavor.label()));
        // AF-P3-c spec 4: a flavor switch is a full sync (the store swapped).
        self.emit_state_full();
        self.start_scan();
    }

    async fn do_scan(&mut self) {
        // AF-PERF Phase 1: render the list from local data first, then enrich.
        // AF-PERF Phase 2: enrichment is a background job, so the command loop
        // keeps running (user commands are never queued behind the chain).
        let Some(folders) = self.local_scan().await else {
            return;
        };
        self.spawn_enrichment(folders);
    }

    /// AF-PERF Phase 1: the local walk - enumerate folders, commit them as
    /// renderable rows, and persist. Synchronous (it is the fast, disk-only
    /// half). Returns the folders for the enrichment job, or `None` when there
    /// is no AddOns directory (a terminal `ScanDone` is emitted).
    async fn local_scan(&mut self) -> Option<Vec<addons_forever_core::types::FolderInfo>> {
        // AF-24: a direct scan is its own generation: results that race a
        // later config/flavor change are dropped, not committed.
        self.gen += 1;
        let Some(dir) = self.addons_dir() else {
            let set = self
                .cfg
                .app
                .addons_dir
                .as_deref()
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty());
            match set {
                Some(p) => self.log(format!(
                    "scan: configured AddOns directory not found: {p} (check [app] addons_dir in the ini; auto-detection is {})",
                    if self.cfg.app.auto_detect { "on (found nothing)" } else { "off" }
                )),
                None => self.log("scan: no AddOns directory configured (set the AddOns folder in Settings and press Save settings)"),
            }
            let _ = self.ev.send(Ev::ScanDone {
                matched: 0,
                unmatched: 0,
            });
            return None;
        };
        self.log(format!("scanning {}", dir.display()));
        let walk = scan::scan_local_walk(&dir, self.cfg.app.flavor);
        let folders = match tokio::time::timeout(std::time::Duration::from_secs(120), walk).await {
            Ok(Ok(f)) => f,
            Ok(Err(e)) => {
                self.log(format!("scan failed: {e}"));
                let _ = self.ev.send(Ev::Failed {
                    key: String::new(),
                    msg: format!("Scan: {e}"),
                });
                return None;
            }
            Err(_) => {
                self.log("scan timed out");
                let _ = self.ev.send(Ev::Failed {
                    key: String::new(),
                    msg: "Scan timed out after 120s (folder unreadable)".into(),
                });
                return None;
            }
        };
        let local_count = folders.len();
        scan::apply_scan_report(
            &mut self.store,
            &scan::local_report(folders.clone()),
            &self.cfg,
        );
        // AF-P3-c spec 4: the local-walk commit REPLACES the view (the scan
        // ground truth: rows join, re-key, and leave together) - a full sync
        // point, exactly once per scan.
        self.save_state_full();
        self.log(format!(
            "Read {} from disk. Identifying sources in the background.",
            crate::design::plural(local_count, "addon folder")
        ));
        Some(folders)
    }

    /// AF-PERF Phase 2: launch provider enrichment as a generation-guarded,
    /// cancellable background job. Bumps `gen` (supersedes prior jobs), installs
    /// a fresh Stop flag, and emits `EnrichProgress` per provider.
    fn spawn_enrichment(&mut self, folders: Vec<addons_forever_core::types::FolderInfo>) {
        self.gen += 1;
        let gen = self.gen;
        self.cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancel = self.cancel.clone();
        let ctx = self.ctx.clone();
        let sel = self.sel(self.cfg.updates.channel);
        let ev = self.ev.clone();
        let tx = self.cmd_tx.clone();
        self.jobs_running += 1;
        self.pending_folders = folders.clone();
        #[cfg(test)]
        let providers_in = (!self.test_providers.is_empty()).then(|| self.test_providers.clone());
        #[cfg(not(test))]
        let providers_in: Option<Vec<Arc<dyn addons_forever_core::types::Provider>>> = None;
        tokio::spawn(run_enrich(
            ctx,
            folders,
            sel,
            ev,
            tx,
            gen,
            cancel,
            providers_in,
        ));
    }

    /// AF-PERF Phase 2: launch an update check as a generation-guarded,
    /// cancellable background job. `fresh = Some(seconds)` reuses cached
    /// metadata inside the window (a background check); `None` refetches
    /// (an explicit user Check / CheckKeys).
    fn spawn_check(
        &mut self,
        scope: Option<std::collections::BTreeSet<String>>,
        fresh: Option<i64>,
    ) {
        self.gen += 1;
        let gen = self.gen;
        self.cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancel = self.cancel.clone();
        let ctx = self.ctx.clone();
        let store = self.store.clone();
        let sel = self.sel(self.cfg.updates.channel);
        let ev = self.ev.clone();
        let tx = self.cmd_tx.clone();
        self.jobs_running += 1;
        #[cfg(test)]
        let providers_in = (!self.test_providers.is_empty()).then(|| self.test_providers.clone());
        #[cfg(not(test))]
        let providers_in: Option<Vec<Arc<dyn addons_forever_core::types::Provider>>> = None;
        tokio::spawn(run_check(
            ctx,
            store,
            sel,
            scope,
            fresh,
            ev,
            tx,
            gen,
            cancel,
            providers_in,
        ));
    }

    /// AF-PERF Phase 2: remember the per-folder source bindings produced by a
    /// scan in the ini's `[hint <folder>]` sections, so the next startup binds
    /// them locally (zero Hub name searches). Portable-ini-only, bounded.
    fn merge_hints(&mut self, report: &scan::ScanReport) {
        use addons_forever_core::config::FolderHint;
        use addons_forever_core::types::ProviderKind;
        let mut c = (*self.cfg).clone();
        let mut changed = false;
        for m in &report.matched {
            if m.provider == ProviderKind::Zip {
                continue; // local pseudo-addons are not a remote source to hint
            }
            for folder in &m.folders {
                // AF-FIX V-2: the FIRST-EVER binding for a folder (the bootstrap
                // insert) is a cfg change too - without `changed = true` here the
                // worker keeps the hintless cfg and `persist_cfg` drops the whole
                // `[hint]` cache every session (warm start never gets to reuse it).
                let fresh = !c.hints.contains_key(folder);
                let entry = c.hints.entry(folder.clone()).or_insert(FolderHint {
                    provider: m.provider,
                    external_id: m.external_id.clone(),
                });
                if entry.provider != m.provider || entry.external_id != m.external_id {
                    *entry = FolderHint {
                        provider: m.provider,
                        external_id: m.external_id.clone(),
                    };
                    changed = true;
                } else if fresh {
                    changed = true;
                }
            }
        }
        if changed {
            self.cfg = Arc::new(c);
        }
    }

    /// AF-PERF Phase 2: cancel the running enrichment/check. The command loop
    /// stays responsive; the in-flight job sees the flag at its next provider
    /// boundary and its (partial) result is dropped by the generation guard.
    /// Rows settle to idle - a Stop is not a failure - and the local list is
    /// left exactly as the user sees it.
    fn stop_background_jobs(&mut self) {
        use std::sync::atomic::Ordering;
        self.cancel.store(true, Ordering::SeqCst);
        self.gen += 1; // any result the jobs send back is now stale
        self.jobs_running = 0;
        self.startup_check_armed = false;
        self.pending_check_auto_apply = false;
        self.apply_all_pending = None;
        self.log("stopped: sources resolve where they stopped; list unchanged");
        let resolved = self
            .store
            .addons
            .values()
            .filter(|a| {
                !(a.provider == addons_forever_core::types::ProviderKind::Zip
                    && a.external_id.starts_with("local:"))
            })
            .count();
        let _ = self.ev.send(Ev::EnrichDone {
            resolved,
            unresolved: self.store.addons.len().saturating_sub(resolved),
        });
        self.emit_state();
    }

    async fn do_apply(
        &mut self,
        infos: Vec<UpdateInfo>,
        cmd_rx: &mut mpsc::UnboundedReceiver<Cmd>,
    ) {
        if infos.is_empty() {
            self.log("nothing to update");
            return;
        }
        let Some(dir) = self.addons_dir() else {
            self.log("apply: no AddOns directory configured");
            return;
        };
        let reg = Registry::new(&self.ctx);
        let sel = self.sel(self.cfg.updates.channel);
        let ev = self.ev.clone();
        let names: std::collections::HashMap<String, String> = self
            .store
            .addons
            .iter()
            .map(|(k, a)| (k.clone(), a.name.clone()))
            .collect();
        self.log(format!("updating {} addon(s)", infos.len()));
        // AF-UI2-C1 (AFUI-1b): the command loop is INSIDE this batch, so a
        // `Cmd::Stop` queued during apply is drained at every per-addon
        // boundary and flips the per-job cancel flag (the same generation/
        // cancel discipline the enrichment/check jobs use - no second
        // channel). Non-Stop commands are pushed back, order preserved.
        let fwd = self.cmd_tx.clone();
        let mut stop_seen = false;
        let mut on_between = || {
            if drain_apply_stop(cmd_rx, &fwd) {
                stop_seen = true;
                self.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        };
        let summary = update::apply_updates(
            &self.ctx,
            &mut self.store,
            &reg,
            &sel,
            &infos,
            &dir,
            &mut |key, prog| {
                let name = names.get(key).cloned().unwrap_or_default();
                let (phase, bytes, total) = match prog {
                    InstallProgress::Downloading { bytes, total } => ("download", *bytes, *total),
                    other => (phase_str(other), 0, None),
                };
                let _ = ev.send(Ev::InstallProgress {
                    key: key.to_string(),
                    name,
                    phase: phase.into(),
                    bytes,
                    total,
                });
            },
            &self.cancel,
            &mut on_between,
        )
        .await;
        match summary {
            Ok(s) => {
                for (key, version) in &s.updated_keys {
                    // AF-P3-c spec 4: the applied rows are the change set.
                    self.touch(key);
                    let name = names.get(key).cloned().unwrap_or_default();
                    let _ = ev.send(Ev::InstallDone {
                        key: key.clone(),
                        name,
                        version: version.clone(),
                    });
                }
                for (key, msg) in &s.failed {
                    // AF-P3-c spec 4: a failed apply may have left partial row
                    // state (backup/swap stages touch the store) - patch it too.
                    self.touch(key);
                    let _ = ev.send(Ev::Failed {
                        key: key.clone(),
                        msg: msg.clone(),
                    });
                }
                self.save_state();
                self.log(format!(
                    "apply done: {} updated, {} failed",
                    s.updated,
                    s.failed.len()
                ));
                if s.cancelled {
                    let skipped = infos.len().saturating_sub(s.updated + s.failed.len());
                    self.log(format!(
                        "apply stopped by user: {skipped} addon(s) not started"
                    ));
                }
                // AF-UX3b spec 5: completion surfaces in the UI (banner),
                // not only the log. AF-UI2-C1 (AFUI-1b): a cooperative Stop
                // is reported in the same persistent banner, honestly.
                let _ = ev.send(Ev::ApplyDone {
                    total: infos.len(),
                    updated: s.updated,
                    failed: s.failed.len(),
                    stopped: s.cancelled,
                });
            }
            Err(e) => {
                self.log(format!("apply failed: {e}"));
                let _ = ev.send(Ev::ApplyDone {
                    total: infos.len(),
                    updated: 0,
                    failed: infos.len(),
                    stopped: false,
                });
                let _ = ev.send(Ev::Failed {
                    key: String::new(),
                    msg: format!("Apply: {e}"),
                });
            }
        }
        if stop_seen {
            // AF-UI2-C1 (AFUI-1b): complete the cooperative Stop with the
            // established discipline (same as the enrichment/check jobs):
            // supersede queued results, clear the chains, settle rows. The
            // apply batch itself already finished the in-flight addon.
            self.stop_background_jobs();
        }
    }

    /// After a successful install: parse the installed folders' TOC dependency
    /// headers, resolve the missing ones against the providers, and ask the
    /// GUI to offer them. Never fails the install: resolution errors are logs.
    async fn check_install_deps(&self, folders: &[String], addon_name: &str) {
        let Some(dir) = self.addons_dir() else { return };
        let declared = deps::declared_dependencies(&dir, folders);
        if declared.is_empty() {
            return;
        }
        // Embedded libraries and bundle siblings satisfy deps at load time.
        let present = deps::embedded_names(&dir, folders);
        let mut unmet = deps::unmet_dependencies(&dir, &declared, &present);
        if unmet.is_empty() {
            return;
        }
        let reg = Registry::new(&self.ctx);
        let sel = self.sel(self.cfg.updates.channel);
        for dep in &mut unmet {
            dep.source = deps::resolve_source(&self.ctx, &reg, &sel, &dep.name).await;
            match &dep.source {
                Some((provider, id)) => self.log(format!(
                    "dependency of {addon_name}: {} ({}, resolved to {}#{id})",
                    dep.name,
                    "found",
                    provider.label()
                )),
                None => self.log(format!(
                    "dependency of {addon_name}: {} (not found in providers)",
                    dep.name
                )),
            }
        }
        let _ = self.ev.send(Ev::DepsFound {
            addon: addon_name.to_string(),
            deps: unmet,
        });
    }

    async fn do_install_existing(&mut self, key: String) {
        let Some(st) = self.store.addons.get(&key).cloned() else {
            return;
        };
        let reg = Registry::new(&self.ctx);
        let Some(dir) = self.addons_dir() else { return };
        let ev = self.ev.clone();
        let name = st.name.clone();
        let sel = self.sel(st.channel);
        let provider = reg.get(st.provider);
        let owned = self.store.folder_owners();
        let old_folders = st.folders.clone();
        let res: Result<(), String> = async {
            let metas = provider
                .meta(&self.ctx, std::slice::from_ref(&st.external_id))
                .await
                .map_err(|e| e.to_string())?;
            let meta = metas
                .into_iter()
                .next()
                .ok_or("provider returned no data")?;
            let file = provider
                .pick(&meta, &sel)
                .ok_or("no compatible file for this client/channel")?;
            let mut prog = {
                let ev = ev.clone();
                let key = key.clone();
                let name = name.clone();
                move |p: InstallProgress| {
                    let (phase, bytes, total) = match p {
                        InstallProgress::Downloading { bytes, total } => ("download", bytes, total),
                        other => (phase_str(&other), 0, None),
                    };
                    let _ = ev.send(Ev::InstallProgress {
                        key: key.clone(),
                        name: name.clone(),
                        phase: phase.into(),
                        bytes,
                        total,
                    });
                }
            };
            let outcome = install::install(&self.ctx, &dir, &meta, &file, &owned, &key, &mut prog)
                .await
                .map_err(|e| e.to_string())?;
            if let Some(st) = self.store.addons.get_mut(&key) {
                st.installed_file_id = Some(file.file_id.clone());
                // AF-IMP-2: a TOC without `## Version:` must not leave the
                // state version-less: the published version is the fallback.
                st.installed_version = outcome
                    .version
                    .clone()
                    .or_else(|| Some(file.version.clone()));
                st.folders = outcome.folders.clone();
                st.size_bytes = outcome.size_bytes;
                st.pending_update = None;
                st.cached_remote = Some(meta.clone());
                // AF-P3-c spec 4: this row is in the change set.
                self.touch(&key);
            }
            for r in
                install::cleanup_dropped_roots(&dir, &old_folders, &outcome.folders, &owned, &key)
            {
                self.log(format!(
                    "removed folder {r}, dropped by the update of {name}"
                ));
            }
            let _ = ev.send(Ev::InstallDone {
                key: key.clone(),
                name: name.clone(),
                version: outcome.version,
            });
            self.check_install_deps(&outcome.folders, &name).await;
            Ok(())
        }
        .await;
        if let Err(msg) = res {
            self.log(format!("install {name} failed: {msg}"));
            let _ = ev.send(Ev::Failed { key, msg });
        }
        self.save_state();
    }

    async fn do_install_new(
        &mut self,
        provider: ProviderKind,
        external_id: String,
        name: String,
        channel: Option<Channel>,
    ) {
        let reg = Registry::new(&self.ctx);
        let Some(dir) = self.addons_dir() else {
            self.log("install: no AddOns directory configured (set it in Settings and press Save settings)");
            return;
        };
        let ev = self.ev.clone();
        let key = AddonState::key(provider, &external_id);
        // AF-20: pick the artifact under the requested channel (imported
        // entries carry one), not always the global default
        let channel = channel.unwrap_or(self.cfg.updates.channel);
        let sel = self.sel(channel);
        let prov = reg.get(provider);
        let owned = self.store.folder_owners();
        let res: Result<(), String> = async {
            let metas = prov
                .meta(&self.ctx, std::slice::from_ref(&external_id))
                .await
                .map_err(|e| e.to_string())?;
            let meta = metas
                .into_iter()
                .next()
                .ok_or("provider returned no data")?;
            // Provider records get renamed and recycled (observed on CurseForge:
            // an addon id found by exact-name search resolving to an unrelated
            // project). Say so in the log instead of silently installing it.
            let want = name.trim();
            let have = meta.name.trim();
            if !want.is_empty() && !have.is_empty() && !want.eq_ignore_ascii_case(have) {
                self.log(format!(
                    "note: {}:{external_id} is published as \"{have}\" (searched as \"{want}\")",
                    provider.label()
                ));
            }
            let file = prov
                .pick(&meta, &sel)
                .ok_or("no compatible file for this client/channel")?;
            let mut prog = {
                let ev = ev.clone();
                let key = key.clone();
                let name = name.clone();
                move |p: InstallProgress| {
                    let (phase, bytes, total) = match p {
                        InstallProgress::Downloading { bytes, total } => ("download", bytes, total),
                        other => (phase_str(&other), 0, None),
                    };
                    let _ = ev.send(Ev::InstallProgress {
                        key: key.clone(),
                        name: name.clone(),
                        phase: phase.into(),
                        bytes,
                        total,
                    });
                }
            };
            let outcome = install::install(&self.ctx, &dir, &meta, &file, &owned, &key, &mut prog)
                .await
                .map_err(|e| e.to_string())?;
            let mut st = AddonState {
                key: key.clone(),
                provider,
                external_id: external_id.clone(),
                name: meta.name.clone(),
                site_url: meta.site_url.clone(),
                repo_url: meta.repo_url.clone(),
                icon_url: meta.icon_url.clone(),
                folders: outcome.folders.clone(),
                fingerprints: vec![],
                installed_version: outcome.version.clone(),
                installed_file_id: Some(file.file_id.clone()),
                size_bytes: outcome.size_bytes,
                channel,
                auto_update: self.cfg.updates.auto_update,
                ignored: false,
                // zip + explicit GitHub URLs are user-chosen sources: pin them
                // so a scan cannot rebind the folders to a detected id
                manual: provider == ProviderKind::Zip || provider == ProviderKind::GitHub,
                cached_remote: Some(meta.clone()),
                cached_at: Some(now_unix()),
                last_checked: Some(now_unix()),
                provider_data: serde_json::Value::Null,
                pending_update: None,
            };
            if st.name.is_empty() {
                st.name = name.clone();
            }
            self.store.upsert(st);
            // AF-P3-c spec 4: the new row is in the change set.
            self.touch(&key);
            let _ = ev.send(Ev::InstallDone {
                key: key.clone(),
                name: name.clone(),
                version: outcome.version,
            });
            self.check_install_deps(&outcome.folders, &name).await;
            Ok(())
        }
        .await;
        if let Err(msg) = res {
            self.log(format!("install {name} failed: {msg}"));
            let _ = ev.send(Ev::Failed { key, msg });
        }
        self.save_state();
    }

    /// AF-UI2-C3 (AFUI-19): install a zip the user dropped on the window.
    /// The row lands in the `local:` family (the same contract as an
    /// unmanaged folder: checks skip it, it is updated by dropping a newer
    /// archive - there is no remote to fetch).
    async fn do_install_local_zip(&mut self, path: std::path::PathBuf) {
        let Some(dir) = self.addons_dir() else {
            self.log("install: no AddOns directory configured (set it in Settings and press Save settings)");
            return;
        };
        let name = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "dropped-addon".to_string());
        let file_name = path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "addon.zip".to_string());
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let external_id = format!("local:{name}");
        let key = AddonState::key(ProviderKind::Zip, &external_id);
        let meta = addons_forever_core::types::RemoteMeta {
            provider: ProviderKind::Zip,
            external_id: external_id.clone(),
            name: name.clone(),
            author: None,
            site_url: None,
            repo_url: None,
            description: None,
            icon_url: None,
            downloads: None,
            updated_at: None,
            files: vec![local_zip_file(&file_name, &name, &path, size)],
        };
        let file = meta.files[0].clone();
        let ev = self.ev.clone();
        let ev_prog = ev.clone();
        let key_c = key.clone();
        let name_c = name.clone();
        let mut prog = move |p: InstallProgress| {
            let (phase, bytes, total) = match p {
                InstallProgress::Downloading { bytes, total } => ("download", bytes, total),
                other => (phase_str(&other), 0, None),
            };
            let _ = ev_prog.send(Ev::InstallProgress {
                key: key_c.clone(),
                name: name_c.clone(),
                phase: phase.into(),
                bytes,
                total,
            });
        };
        let owned = self.store.folder_owners();
        let res = addons_forever_core::engine::install::install_from_zip_file(
            &self.ctx, &dir, &meta, &file, &path, &owned, &key, &mut prog,
        )
        .await;
        match res {
            Ok(outcome) => {
                let st = AddonState {
                    key: key.clone(),
                    provider: ProviderKind::Zip,
                    external_id: external_id.clone(),
                    name: name.clone(),
                    site_url: None,
                    repo_url: None,
                    icon_url: None,
                    folders: outcome.folders.clone(),
                    fingerprints: vec![],
                    installed_version: outcome.version.clone(),
                    installed_file_id: Some(file.file_id.clone()),
                    size_bytes: outcome.size_bytes,
                    channel: self.cfg.updates.channel,
                    auto_update: false,
                    ignored: false,
                    // the local family: pinned, never rebound by a scan
                    manual: true,
                    cached_remote: None,
                    cached_at: None,
                    last_checked: None,
                    provider_data: serde_json::Value::Null,
                    pending_update: None,
                };
                self.store.upsert(st);
                self.touch(&key);
                self.log(format!("{}: installed from dropped archive", name));
                let _ = ev.send(Ev::InstallDone {
                    key: key.clone(),
                    name: name.clone(),
                    version: outcome.version.clone(),
                });
                self.check_install_deps(&outcome.folders, &name).await;
            }
            Err(e) => {
                let msg = e.to_string();
                self.log(format!("install {name} failed: {msg}"));
                let _ = ev.send(Ev::Failed { key, msg });
            }
        }
        self.save_state();
    }

    async fn do_uninstall(&mut self, key: String) {
        let Some(st) = self.store.addons.get(&key).cloned() else {
            return;
        };
        let Some(dir) = self.addons_dir() else { return };
        match install::uninstall(&self.ctx, &dir, &st).await {
            Ok(()) => {
                self.log(format!("removed {}", st.name));
                self.store.addons.remove(&key);
                // AF-P3-c spec 4: the row left the store - a remove-only patch.
                self.touch_removed(&key);
                self.save_state();
            }
            Err(e) => {
                let _ = self.ev.send(Ev::Failed {
                    key,
                    msg: format!("Uninstall: {e}"),
                });
            }
        }
    }

    fn do_export(&mut self, path: std::path::PathBuf) {
        let mut addons: Vec<ExportEntry> = self
            .store
            .addons
            .values()
            .map(|a| ExportEntry {
                provider: a.provider.as_str().to_string(),
                external_id: a.external_id.clone(),
                name: a.name.clone(),
                auto_update: a.auto_update,
                channel: a.channel.as_str().to_string(),
            })
            .collect();
        addons.sort_by_key(|a| a.name.to_lowercase());
        let manifest = ExportManifest {
            format: EXPORT_FORMAT.to_string(),
            version: 1,
            exported_at: chrono::Local::now().to_rfc3339(),
            addons,
        };
        match serde_json::to_string_pretty(&manifest) {
            Ok(json) => {
                let n = manifest.addons.len();
                match std::fs::write(&path, json) {
                    Ok(()) => self.log(format!("exported {n} addon(s) to {}", path.display())),
                    Err(e) => self.log(format!("export failed: {e}")),
                }
            }
            Err(e) => self.log(format!("export failed: {e}")),
        }
    }

    async fn do_import(&mut self, path: std::path::PathBuf) {
        let raw = match std::fs::read_to_string(&path) {
            Ok(r) => r,
            Err(e) => {
                self.log(format!("import failed: {e}"));
                return;
            }
        };
        let manifest: ExportManifest = match serde_json::from_str::<ExportManifest>(&raw) {
            Ok(m) if m.format == EXPORT_FORMAT => m,
            Ok(_) => {
                self.log("import failed: not an addons-forever export file");
                return;
            }
            Err(e) => {
                self.log(format!("import failed: {e}"));
                return;
            }
        };
        if manifest.version > 1 {
            self.log(format!(
                "import failed: unsupported manifest version {}",
                manifest.version
            ));
            let _ = self.ev.send(Ev::Failed {
                key: "import".into(),
                msg: format!(
                    "unsupported manifest version {} (this build reads version 1)",
                    manifest.version
                ),
            });
            return;
        }
        let n = manifest.addons.len();
        self.log(format!("importing {n} addon(s) from {}", path.display()));
        let mut ok = 0usize;
        for e in manifest.addons {
            let Some(provider) = ProviderKind::from_key(&e.provider) else {
                self.log(format!(
                    "import skip `{}`: unknown provider `{}`",
                    e.name, e.provider
                ));
                continue;
            };
            let entry_channel = Channel::from_key(&e.channel);
            self.do_install_new(
                provider,
                e.external_id.clone(),
                e.name.clone(),
                entry_channel,
            )
            .await;
            let key = addons_forever_core::store::AddonState::key(provider, &e.external_id);
            if let Some(st) = self.store.addons.get_mut(&key) {
                // AF-UX3a spec 3: the manifest's per-addon auto flag is not
                // applied; imported addons follow the current global switch.
                if let Some(ch) = entry_channel {
                    st.channel = ch;
                }
                // AF-P3-c spec 4: every imported row is in the change set.
                self.touch(&key);
                ok += 1;
            }
        }
        self.save_state();
        self.log(format!("import done: {ok}/{n} addon(s) in your set"));
    }

    /// Search fetches ALL result pages (bounded) so the UI can sort the complete
    /// result list, not just one server page.
    /// AF124 (Project-Icons): detached icon fetch - three concurrent jobs
    /// shared process-wide, unique queue enforced on the UI side. Never
    /// awaited inside the command loop.
    fn spawn_icon_job(
        &self,
        ident: IconIdent,
        gen: u64,
        url: Option<String>,
        local_dirs: Vec<PathBuf>,
    ) {
        let rev = project_icons::revision_of(url.as_deref(), &local_dirs);
        let ev = self.ev.clone();
        let cfg = self.cfg.clone();
        let epoch = self.icon_epoch.clone();
        let issued = epoch.load(std::sync::atomic::Ordering::SeqCst);
        let ua = self.cfg.user_agent(env!("CARGO_PKG_VERSION"));
        tokio::spawn(async move {
            use std::sync::OnceLock;
            static SEM: OnceLock<std::sync::Arc<tokio::sync::Semaphore>> = OnceLock::new();
            let sem = SEM.get_or_init(|| std::sync::Arc::new(tokio::sync::Semaphore::new(3)));
            let permit = match sem.clone().acquire_owned().await {
                Ok(p) => p,
                Err(_) => return,
            };
            let current = || epoch.load(std::sync::atomic::Ordering::SeqCst) == issued;
            // ARC-127 v3: distinguish a transient REMOTE failure (worth a
            // later retry after the local fallback) from a remote that was
            // never attempted (offline / no URL / host not allowed).
            let mut remote_transient_failure = false;
            let remote = if let Some(u) = url.as_deref().filter(|u| {
                current()
                    && cfg.network.load_project_icons
                    && !cfg.network.offline
                    && addons_forever_core::icons::provider_image_allowed(&ident.provider, u)
            }) {
                let client = addons_forever_core::net::build_image_client(&ua);
                match addons_forever_core::net::get_image(&client, &ident.provider, u).await {
                    Ok(bytes) => Some(bytes),
                    Err(_) => {
                        remote_transient_failure = true;
                        None
                    }
                }
            } else {
                None
            };
            let image = if current() {
                tokio::task::spawn_blocking(move || {
                    if let Some(img) = remote
                        .as_deref()
                        .and_then(|bytes| project_icons::decode_bounded(bytes).ok())
                    {
                        return Ok((img, false));
                    }
                    // Remote absent (not attempted or failed) or undecodable:
                    // fall back to the addon's own local file. The fallback is
                    // retry-worthy only when the remote transport failed.
                    project_icons::load_declared_local_icon(&cfg, &local_dirs)
                        .map(|img| (img, remote_transient_failure))
                })
                .await
                .map_err(|_| "icon reader failed".to_string())
                .and_then(|r| r)
            } else {
                Err("superseded".to_string())
            };
            drop(permit);
            let (image, local_fallback) = match image {
                Ok((img, fb)) => (Ok(img), fb),
                Err(e) => (Err(e), false),
            };
            let _ = ev.send(Ev::ProjectIcon {
                ident,
                gen,
                rev,
                image,
                local_fallback,
            });
        });
    }

    async fn do_search(&mut self, provider: ProviderKind, query: String, gen: u64, _page: u32) {
        const PER: usize = 50;
        // AF-P3-b spec 4: the cap constant is module-level (the UI's
        // "showing N of M" line reads the same number the fetch enforces).
        const CAP: usize = SEARCH_CAP;
        let reg = Registry::new(&self.ctx);
        let sel = self.sel(self.cfg.updates.channel);
        let mut all: Vec<SearchItem> = Vec::new();
        let mut total = 0usize;
        let mut page = 0u32;
        let mut err = None;
        loop {
            match reg
                .get(provider)
                .search(&self.ctx, &query, page, PER as u32, &sel)
                .await
            {
                Ok(p) => {
                    total = p.total as usize;
                    if p.items.is_empty() {
                        break;
                    }
                    let n = p.items.len();
                    all.extend(p.items);
                    if all.len() >= total.min(CAP) || n < PER {
                        break;
                    }
                    page += 1;
                }
                Err(e) => {
                    err = Some(e.to_string());
                    break;
                }
            }
        }
        let partial = err.is_some();
        if let Some(e) = err {
            if all.is_empty() {
                // AF124 (Audit D3): a failed search is search-scoped, never
                // the generic Failed event (which resets unrelated jobs).
                let _ = self.ev.send(Ev::SearchFailed {
                    provider,
                    query,
                    gen,
                    msg: format!("{} search: {e}", provider.label()),
                });
                return;
            }
        }
        // The search API ignores `order=desc` for popularity sorts and returns
        // ascending, i.e. zero-download renames and spam first. We fetched all
        // pages; show the popular projects first.
        all.sort_by(|a, b| {
            b.downloads
                .unwrap_or(0)
                .cmp(&a.downloads.unwrap_or(0))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        let _ = self.ev.send(Ev::SearchDone {
            provider,
            query,
            page: 0,
            items: all,
            total: total as u32,
            gen,
            partial,
        });
    }

    async fn do_changelog(&mut self, key: String) {
        let Some(st) = self.store.addons.get(&key).cloned() else {
            return;
        };
        let reg = Registry::new(&self.ctx);
        let prov = reg.get(st.provider);
        let meta = match st.cached_remote.clone() {
            Some(m) => m,
            None => {
                let ev = self.ev.clone();
                let _ = ev.send(Ev::ChangelogDone {
                    key,
                    title: st.name,
                    text: "No cached metadata. Update first.".into(),
                });
                return;
            }
        };
        let sel = self.sel(st.channel);
        let title = st.name.clone();
        let file = prov
            .pick(&meta, &sel)
            .or_else(|| meta.files.first().cloned());
        let text = match file {
            Some(f) => match prov.changelog(&self.ctx, &meta, &f).await {
                Ok(Some(t)) => t,
                Ok(None) => "No changelog provided by the source.".into(),
                Err(e) => format!("Failed: {e}"),
            },
            None => "No file available.".into(),
        };
        let _ = self.ev.send(Ev::ChangelogDone { key, title, text });
    }

    /// AF-IMP-1: `[ui]` autosaves (window size, zoom) land on the worker's
    /// *current* config, so they can never drop `[addon ...]` sections the
    /// worker wrote after the UI snapshot was taken.
    fn do_save_ui(&mut self, patch: UiPatch) {
        let mut c = (*self.cfg).clone();
        if apply_ui_config(&mut c, patch) {
            self.cfg = Arc::new(c.clone());
        }
        let path = addons_forever_core::config::AppConfig::config_path(&self.data_dir);
        if let Err(e) = c.save(&path) {
            self.log(format!("autosave failed: {e}"));
        }
    }

    fn do_save_config(&mut self, id: u64, mut new_cfg: AppConfig, path: &Path) {
        // AF-13: the settings form carries a GUI-side snapshot; the worker's
        // [addon ...] intent (auto-update, channel, ignored, pins written
        // since the form opened) is newer and must survive the whole-config
        // replacement.
        for (k, v) in self.cfg.addons.clone() {
            new_cfg.addons.insert(k, v);
        }
        if let Err(e) = new_cfg.save(path) {
            // a read-only location (Program Files without elevation) is the
            // classic reason settings never take effect. ARC-127 v3: the
            // failure goes back as the save acknowledgment so the settings
            // form can show it and keep the previous active policy; the
            // worker config is left untouched (the early return).
            let _ = self.ev.send(Ev::ConfigSaved {
                id,
                result: Err(format!(
                    "Save: {e} - the settings file {} is not writable; move the app folder somewhere writable (e.g. your user profile) or run it once as administrator",
                    path.display()
                )),
            });
            return;
        }
        let old_flavor = self.cfg.app.flavor;
        let old_dir = (
            self.cfg.app.addons_dir.clone().unwrap_or_default(),
            self.cfg.app.auto_detect,
        );
        if new_cfg.network.load_project_icons != self.cfg.network.load_project_icons
            || new_cfg.network.offline != self.cfg.network.offline
            || new_cfg.app.addons_dir != self.cfg.app.addons_dir
            || new_cfg.app.auto_detect != self.cfg.app.auto_detect
            || new_cfg.app.flavor != self.cfg.app.flavor
        {
            self.icon_epoch
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        self.cfg = Arc::new(new_cfg);
        self.ctx = AppCtx::new(self.cfg.clone(), self.ctx.app_version);
        // AF-UX3a spec 3: the global switch owns auto-update - every managed
        // row follows it (local pseudo-addons never auto-update and stay off).
        // AF-P3-c spec 4: the synced rows are the change set of this save.
        for key in sync_rows_to_global(&mut self.store, self.cfg.updates.auto_update) {
            self.touch(&key);
        }
        self.setup_watcher();
        self.log("settings saved");
        self.emit_state();
        // flavor changed via the settings form: cache swap + rescan like the
        // top-bar switch
        if self.cfg.app.flavor != old_flavor {
            self.cache_flavor_store(old_flavor);
            self.gen += 1;
            let f = self.cfg.app.flavor;
            self.restore_flavor_store(f);
            self.log(format!("switched to {}; rescanning", f.label()));
            // AF-P3-c spec 4: flavor swap = store swap = full sync.
            self.emit_state_full();
            self.start_scan();
        } else {
            // same flavor: a changed AddOns target is a different installation.
            // Drop the old rows so an operation can never act on the previous
            // folder set, then rescan the new one.
            let new_dir = (
                self.cfg.app.addons_dir.clone().unwrap_or_default(),
                self.cfg.app.auto_detect,
            );
            if new_dir != old_dir {
                self.gen += 1; // supersede in-flight scans of the old directory
                self.store = StateStore::default();
                self.log("AddOns directory changed; inventory cleared, rescanning");
                // AF-P3-c spec 4: the store was cleared = full sync.
                self.emit_state_full();
                self.start_scan();
            }
        }
        // ARC-127 v3: acknowledge the save only after the write and the
        // internal apply succeeded, so the GUI can lift the draft's dirty
        // state for exactly this save identity.
        let _ = self.ev.send(Ev::ConfigSaved { id, result: Ok(()) });
    }

    /// Query the app release feed. On startup (`manual == false`) a found
    /// update only announces; with `[app] self_update = true` it installs.
    async fn do_check_app_update(&mut self, manual: bool) {
        let Some(repo) = self.update_repo() else {
            if manual {
                let _ = self.ev.send(Ev::SelfUpdateDone {
                    info: "app self-update is not configured. Set `update_repo = owner/repo` under [app] in the .ini (GitHub Releases)".into(),
                });
            }
            return;
        };
        if self.cfg.network.offline {
            if manual {
                let _ = self.ev.send(Ev::SelfUpdateDone {
                    info: "offline mode: no update check performed".into(),
                });
            }
            return;
        }
        let ctx = self.ctx.clone();
        let ev = self.ev.clone();
        let auto = self.cfg.app.self_update;
        match crate::selfupdate::check(&ctx, &repo).await {
            Ok(Some(version)) => {
                self.log(format!("app update available: {}", version));
                let _ = ev.send(Ev::SelfUpdateAvailable {
                    version: version.clone(),
                });
                if auto {
                    if cfg!(windows) {
                        let r = repo.clone();
                        let out =
                            tokio::task::spawn_blocking(move || crate::selfupdate::run(&r)).await;
                        let info = match out {
                            Ok(Ok(msg)) => msg,
                            Ok(Err(e)) => format!("app update failed: {e}"),
                            Err(e) => format!("app update job panicked: {e}"),
                        };
                        self.log(info.clone());
                        let _ = ev.send(Ev::SelfUpdateDone { info });
                    } else {
                        let info = format!("app update {version} available; self-install is a Windows feature, see Settings");
                        self.log(info.clone());
                        let _ = ev.send(Ev::SelfUpdateDone { info });
                    }
                }
            }
            Ok(None) => {
                if manual {
                    let _ = ev.send(Ev::SelfUpdateDone {
                        info: format!("App is up to date ({}).", env!("CARGO_PKG_VERSION")),
                    });
                }
            }
            Err(e) => {
                self.log(format!("app update check failed: {e}"));
                if manual {
                    let _ = ev.send(Ev::SelfUpdateDone {
                        info: format!("app update check failed: {e}"),
                    });
                }
            }
        }
    }

    fn update_repo(&self) -> Option<String> {
        self.cfg
            .app
            .update_repo
            .clone()
            .map(|r| r.trim().to_string())
            .filter(|r| !r.is_empty())
    }

    fn do_self_update(&mut self) {
        if self.cfg.network.offline {
            let _ = self.ev.send(Ev::SelfUpdateDone {
                info: "offline mode: the app will not download anything, including its own update"
                    .into(),
            });
            return;
        }
        let ev = self.ev.clone();
        let Some(repo) = self
            .cfg
            .app
            .update_repo
            .clone()
            .map(|r| r.trim().to_string())
            .filter(|r| !r.is_empty())
        else {
            let _ = ev.send(Ev::SelfUpdateDone {
                info: "app self-update is not configured. Set `update_repo = owner/repo` under [app] in the .ini (GitHub Releases)".into(),
            });
            return;
        };
        tokio::spawn(async move {
            let out = tokio::task::spawn_blocking(move || crate::selfupdate::run(&repo)).await;
            let info = match out {
                Ok(Ok(msg)) => msg,
                Ok(Err(e)) => format!("update failed: {e}"),
                Err(e) => format!("update job panicked: {e}"),
            };
            let _ = ev.send(Ev::SelfUpdateDone { info });
        });
    }
}

/// AF-PERF Phase 2: the enrichment background job. Provider source resolution
/// over the local-walk folders, generation-guarded and cancellable. Emits
/// `EnrichProgress` per provider (the header `x/N`); the result returns through
/// `Cmd::EnrichFinished` and is dropped by the command loop when superseded.
#[allow(clippy::too_many_arguments)]
async fn run_enrich(
    ctx: AppCtx,
    folders: Vec<addons_forever_core::types::FolderInfo>,
    sel: FileSelect,
    ev: mpsc::UnboundedSender<Ev>,
    tx: mpsc::UnboundedSender<Cmd>,
    gen: u64,
    cancel: Arc<std::sync::atomic::AtomicBool>,
    providers_in: Option<Vec<Arc<dyn addons_forever_core::types::Provider>>>,
) {
    use addons_forever_core::types::Provider;
    let total = folders.len();
    let folders_for_payload = folders.clone();
    let mut progress = {
        let ev = ev.clone();
        move |label: &str, done: usize, total: usize| {
            let _ = ev.send(Ev::EnrichProgress {
                phase: label.to_string(),
                done,
                total,
            });
        }
    };
    let fut = async {
        // AF-PR2A-1: the test seam drives the PRODUCTION enrichment path
        // (`enrich_with_hints` -> the concurrent provider walk), so a startup
        // test exercises the same sequence the shipped binary runs.
        if let Some(provs) = providers_in.as_ref() {
            let refs: Vec<&dyn Provider> = provs.iter().map(|p| p.as_ref()).collect();
            scan::enrich_with_hints(&ctx, &refs, folders, &sel, &mut progress, &cancel).await
        } else {
            let reg = Registry::new(&ctx);
            let refs: Vec<&dyn Provider> =
                Registry::scan_order().iter().map(|k| reg.get(*k)).collect();
            // AF-PERF Phase 2: bind hinted folders first (zero requests), so a
            // Hub name search runs only for folders with no known source.
            scan::enrich_with_hints(&ctx, &refs, folders, &sel, &mut progress, &cancel).await
        }
    };
    match tokio::time::timeout(std::time::Duration::from_secs(180), fut).await {
        Ok(Ok(report)) => {
            let _ = tx.send(Cmd::EnrichFinished {
                gen,
                report: Box::new(report),
                folders: folders_for_payload,
            });
        }
        Ok(Err(e)) => {
            let _ = ev.send(Ev::Failed {
                key: String::new(),
                msg: format!("Scan: {e}"),
            });
        }
        Err(_) => {
            let _ = ev.send(Ev::EnrichProgress {
                phase: "timed out".into(),
                done: total,
                total,
            });
        }
    }
}

/// AF-PERF Phase 2: the update-check background job. Runs the (freshness-aware,
/// cancellable) check against a cloned store and returns the checked state via
/// `Cmd::CheckFinished`; the command loop merges it when no user command
/// superseded the job.
#[allow(clippy::too_many_arguments)]
async fn run_check(
    ctx: AppCtx,
    mut store: StateStore,
    sel: FileSelect,
    scope: Option<std::collections::BTreeSet<String>>,
    fresh: Option<i64>,
    ev: mpsc::UnboundedSender<Ev>,
    tx: mpsc::UnboundedSender<Cmd>,
    gen: u64,
    cancel: Arc<std::sync::atomic::AtomicBool>,
    providers_in: Option<Vec<Arc<dyn addons_forever_core::types::Provider>>>,
) {
    use addons_forever_core::types::{Provider, ProviderKind};
    let mut progress = {
        let ev = ev.clone();
        move |name: &str, done: usize, total: usize| {
            let _ = ev.send(Ev::CheckProgress {
                name: name.to_string(),
                done,
                total,
            });
        }
    };
    let fut = async {
        let reg;
        let providers: std::collections::BTreeMap<ProviderKind, &dyn Provider> =
            if let Some(provs) = providers_in.as_ref() {
                provs.iter().map(|p| (p.kind(), p.as_ref())).collect()
            } else {
                reg = Registry::new(&ctx);
                [
                    ProviderKind::Curse,
                    ProviderKind::GitHub,
                    ProviderKind::Tukui,
                    ProviderKind::WowInterface,
                    ProviderKind::WowUpHub,
                    ProviderKind::Zip,
                ]
                .into_iter()
                .map(|k| (k, reg.get(k)))
                .collect()
            };
        update::check_updates_inner_cancelled(
            &ctx,
            &mut store,
            &providers,
            &sel,
            scope.as_ref(),
            fresh,
            &mut progress,
            &cancel,
        )
        .await
    };
    match tokio::time::timeout(std::time::Duration::from_secs(300), fut).await {
        Ok(Ok(outcome)) => {
            // AF-PERF Phase 3: persistent per-row failures carrying the
            // provider's error text (visible in the row trace).
            for (key, msg) in &outcome.failed_keys {
                let _ = ev.send(Ev::RowFailed {
                    key: key.clone(),
                    msg: msg.clone(),
                });
            }
            let _ = tx.send(Cmd::CheckFinished {
                gen,
                outcome: Box::new(outcome),
                store: Box::new(store),
            });
        }
        Ok(Err(e)) => {
            let _ = ev.send(Ev::Failed {
                key: String::new(),
                msg: format!("Check: {e}"),
            });
        }
        Err(_) => {
            let _ = ev.send(Ev::Failed {
                key: String::new(),
                msg: "Check timed out after 300s".into(),
            });
        }
    }
}

/// AF-UX3a spec 3: the one-time log line recorded when a legacy ini carries
/// per-addon auto-update flags and they collapse into the global setting.
fn auto_update_migration_log_line(m: &AutoUpdateMigration) -> String {
    format!(
        "auto-update: migrated {} per-addon setting(s) to the global switch (now {})",
        m.flags_found,
        if m.global_on { "on" } else { "off" }
    )
}

/// AF-IMP4 I-4: one line per section name the ini writes more than once. The
/// loader honours the LAST block key-by-key (so an appended `[network]
/// offline = true` takes effect); the duplicate is still worth naming in the
/// Log tab, because a hand-edited ini with two blocks of one name is almost
/// always an accident waiting to bite on the next edit.
fn duplicate_section_log_line(name: &str) -> String {
    format!(
        "config: the ini repeats the section [{name}]; the LAST block wins key-by-key \
         (keys only in the earlier block are kept) - merge them into one block"
    )
}

/// AF-UX3a spec 3: sync managed store rows to the global auto-update
/// setting. Local pseudo-addons are never auto-updated and keep their flag
/// at false. AF-P3-c spec 4: returns the keys of the rows it changed (the
/// change set for `Cmd::SaveConfig`); the old `usize` count is just the len.
fn sync_rows_to_global(
    store: &mut addons_forever_core::store::StateStore,
    global: bool,
) -> Vec<String> {
    let mut changed: Vec<String> = Vec::new();
    for a in store.addons.values_mut() {
        if a.provider == addons_forever_core::types::ProviderKind::Zip
            && a.external_id.starts_with("local:")
        {
            continue;
        }
        if a.auto_update != global {
            a.auto_update = global;
            changed.push(a.key.clone());
        }
    }
    changed
}

/// Apply a UI autosave delta to `cfg` (values clamped exactly like the ini
/// parser). Returns true when anything changed.
fn apply_ui_config(cfg: &mut AppConfig, patch: UiPatch) -> bool {
    let mut changed = false;
    if let Some(s) = patch.scale {
        let s = s.clamp(0.5, 2.5);
        if (cfg.ui.scale - s).abs() > f32::EPSILON {
            cfg.ui.scale = s;
            changed = true;
        }
    }
    if let Some(w) = patch.window_w {
        let w = w.clamp(600.0, 8000.0);
        if (cfg.ui.window_w - w).abs() > f32::EPSILON {
            cfg.ui.window_w = w;
            changed = true;
        }
    }
    if let Some(h) = patch.window_h {
        let h = h.clamp(400.0, 8000.0);
        if (cfg.ui.window_h - h).abs() > f32::EPSILON {
            cfg.ui.window_h = h;
            changed = true;
        }
    }
    // AF-P3-b spec 7: persisted table sorts (clamped like the ini parser).
    if let Some((col, dir)) = patch.sort {
        let col = col.min(addons_forever_core::config::UI_SORT_COL_MAX);
        if cfg.ui.sort_col != col || cfg.ui.sort_dir != dir {
            cfg.ui.sort_col = col;
            cfg.ui.sort_dir = dir;
            changed = true;
        }
    }
    if let Some((col, dir)) = patch.discover_sort {
        let col = col.min(addons_forever_core::config::UI_SORT_COL_MAX);
        if cfg.ui.discover_sort_col != col || cfg.ui.discover_sort_dir != dir {
            cfg.ui.discover_sort_col = col;
            cfg.ui.discover_sort_dir = dir;
            changed = true;
        }
    }
    // AF-UI2-C3 (AFUI-17): the window-derived density (validated: an
    // unknown value never reaches the ini)
    if let Some(d) = patch.density.as_deref() {
        if matches!(d, "auto" | "comfortable" | "compact") && cfg.ui.density != d {
            cfg.ui.density = d.to_string();
            changed = true;
        }
    }
    // AF-UI2-C3 (AFUI-12): the migration-consent dismissal is persisted
    // on "Got it" (a re-migration re-banners: the worker re-emits, the
    // GUI re-arms only while the flag is not set)
    if let Some(seen) = patch.consent_seen {
        if cfg.ui.auto_update_consent != seen {
            cfg.ui.auto_update_consent = seen;
            changed = true;
        }
    }
    changed
}

/// AF-UI2-C3 (AFUI-19): the RemoteFile for a dropped local archive -
/// size from the disk stat, no published hashes (a local file verifies
/// against nothing; the pipeline's hash step passes on None, by design).
pub(crate) fn local_zip_file(
    file_name: &str,
    stem: &str,
    path: &std::path::Path,
    size: u64,
) -> addons_forever_core::types::RemoteFile {
    addons_forever_core::types::RemoteFile {
        file_id: stem.to_string(),
        version: stem.to_string(),
        channel: addons_forever_core::types::Channel::Stable,
        file_name: file_name.to_string(),
        url: format!("file://{}", path.display()),
        headers: Default::default(),
        flavors: vec![],
        flavor_meta: false,
        date: None,
        size: Some(size),
        md5: None,
        sha1: None,
        changelog_url: None,
    }
}

/// AF-UI2-C3 (AFUI-12): the test seam for the consent write path
#[cfg(test)]
pub(crate) fn apply_ui_config_test_set_consent(cfg: &mut AppConfig) -> bool {
    apply_ui_config(
        cfg,
        UiPatch {
            consent_seen: Some(true),
            ..Default::default()
        },
    )
}

fn phase_str(p: &InstallProgress) -> &'static str {
    match p {
        InstallProgress::Extracting => "extract",
        InstallProgress::BackingUp => "backup",
        InstallProgress::Swapping => "swapping",
        InstallProgress::Done => "done",
        InstallProgress::Downloading { .. } => "download",
    }
}

async fn run(
    cmd_tx: mpsc::UnboundedSender<Cmd>,
    cmd_rx: &mut mpsc::UnboundedReceiver<Cmd>,
    ev: &mpsc::UnboundedSender<Ev>,
    cfg: Arc<AppConfig>,
    data_dir: PathBuf,
    app_version: &'static str,
    migration: Option<AutoUpdateMigration>,
) {
    #[cfg(test)]
    run_inner(
        cmd_tx,
        cmd_rx,
        ev,
        cfg,
        data_dir,
        app_version,
        migration,
        Vec::new(),
        None,
        None,
    )
    .await;
    #[cfg(not(test))]
    run_inner(cmd_tx, cmd_rx, ev, cfg, data_dir, app_version, migration).await;
}

/// AF-PERF Phase 2 (test seam): `providers` injects stub providers into the
/// Worker's background jobs so the startup harness can drive a SLOW enrichment
/// headlessly. Production passes an empty vec and builds the real registry.
#[allow(clippy::too_many_arguments)]
async fn run_inner(
    cmd_tx: mpsc::UnboundedSender<Cmd>,
    cmd_rx: &mut mpsc::UnboundedReceiver<Cmd>,
    ev: &mpsc::UnboundedSender<Ev>,
    cfg: Arc<AppConfig>,
    data_dir: PathBuf,
    app_version: &'static str,
    migration: Option<AutoUpdateMigration>,
    #[cfg(test)] providers: Vec<Arc<dyn addons_forever_core::types::Provider>>,
    #[cfg(test)] dialogs: Option<Arc<dyn DialogDriver>>,
    #[cfg(test)] clipboards: Option<Arc<dyn ClipboardDriver>>,
) {
    // Fold legacy state.json/egui-ui.toml/logs into the ini, then delete them.
    let mut cfg = (*cfg).clone();
    if StateStore::migrate_into_cfg(&data_dir, &mut cfg) {
        let _ = cfg.save(&addons_forever_core::config::AppConfig::config_path(
            &data_dir,
        ));
    }
    let cfg = Arc::new(cfg);
    // Installed addons and their sources persist in the ini: start with the
    // recorded list, then let the scan confirm it against the disk.
    let store = StateStore::seed_from_cfg(&cfg);
    let (watcher_tx, watcher_rx) = mpsc::unbounded_channel();
    // AF-P3-c specs 1/2/6: the dialog/clipboard seams. Production binds the
    // real `rfd` / `arboard` drivers; tests inject fakes (dialog-seam and
    // clock-free clipboard tests below).
    #[cfg(test)]
    let (dialogs_seam, clipboard_seam): (Arc<dyn DialogDriver>, Arc<dyn ClipboardDriver>) = (
        dialogs.unwrap_or_else(|| Arc::new(RfdDialogs)),
        clipboards.unwrap_or_else(|| Arc::new(ArboardClipboard)),
    );
    #[cfg(not(test))]
    let (dialogs_seam, clipboard_seam): (Arc<dyn DialogDriver>, Arc<dyn ClipboardDriver>) =
        (Arc::new(RfdDialogs), Arc::new(ArboardClipboard));
    let mut w = Worker {
        icon_epoch: Arc::default(),
        ev: ev.clone(),
        cmd_tx,
        cfg: cfg.clone(),
        ctx: AppCtx::new(cfg.clone(), app_version),
        data_dir: data_dir.clone(),
        store,
        gen: 0,
        cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        jobs_running: 0,
        pending_folders: Vec::new(),
        startup_check_armed: false,
        pending_check_auto_apply: false,
        apply_all_pending: None,
        #[cfg(test)]
        test_providers: providers,
        flavor_cache: std::collections::BTreeMap::new(),
        dirty: std::collections::BTreeSet::new(),
        removed: std::collections::BTreeSet::new(),
        dialogs: dialogs_seam,
        clipboard: clipboard_seam,
        _watcher: None,
        watcher_tx,
        watcher_rx,
    };
    w.setup_watcher();
    // AF-IMP-2: an interrupted download (crash, kill) left its staged archive
    // in `.fa-tmp/downloads/` forever; sweep it before any new install work.
    if let Some(dir) = w.addons_dir() {
        let n = install::sweep_stale_downloads(&dir);
        if n > 0 {
            w.log(format!(
                "removed {n} stale download file(s) from the scratch dir"
            ));
        }
    }
    // AF-UX3a spec 3: the loader collapsed legacy per-addon auto flags into
    // the global setting. Record ONE log line (user-visible, Log tab) and
    // persist the collapsed config immediately, so the ini stops carrying the
    // flags on the very first save from this process - the migration is
    // one-time and the worker stays the single ini writer (AF-IMP-1).
    if let Some(m) = migration {
        // AF-IMP4 I-4: a section name the ini repeats. The loader resolved it
        // (last block wins, key by key); say so once per name, so the user can
        // see the merge in the Log tab.
        for name in &m.duplicate_sections {
            w.log(duplicate_section_log_line(name));
        }
        if m.flags_found > 0 {
            w.log(auto_update_migration_log_line(&m));
            // AF-UI2-C3 (AFUI-12): the one-time consent banner (the GUI
            // gates it on the persisted `[ui]` dismissal)
            let _ = w.ev.send(Ev::AutoUpdateMigration {
                flags_found: m.flags_found,
                global_on: m.global_on,
            });
            let path = addons_forever_core::config::AppConfig::config_path(&data_dir);
            if let Err(e) = w.cfg.save(&path) {
                w.log(format!("auto-update migration save failed: {e}"));
            }
        }
    }
    // AF-P3-c spec 4: the startup seed (ini rows) is the connect full sync.
    w.emit_state_full();

    // AF-PERF Phase 2: the command loop starts immediately. The provider scan
    // and update check are background jobs, launched here, that the loop
    // interleaves with user commands. `drain_startup` and its special cases are
    // gone - user commands always dispatch at once.
    let mut last_check: i64 = 0;
    let cfg0 = w.cfg.clone();
    let ttl = freshness_window_secs(&cfg0);
    if cfg0.app.addons_dir.is_some() || cfg0.app.auto_detect {
        if cfg0.ui.scan_on_start {
            // Fast, local list render, then the slow provider pass in the
            // background. The startup check is armed to launch when enrichment
            // settles, so it sees resolved sources.
            if let Some(folders) = w.local_scan().await {
                w.startup_check_armed = cfg0.updates.check_on_startup;
                w.spawn_enrichment(folders);
            }
        } else {
            w.log("startup scan disabled ([ui] scan_on_start = false)");
            if cfg0.updates.check_on_startup {
                w.spawn_check(None, ttl);
                last_check = now_unix();
            }
        }
    } else {
        w.log("AddOns folder not configured. Open Settings.");
    }
    // App-update check: one request, fast-failing; it announces (and optionally
    // installs on Windows) without blocking the loop for the addon enrichment.
    w.do_check_app_update(false).await;

    // AF-11: arm the periodic cycle from the startup check so auto-update
    // schedules without needing a manual Check.
    if w.startup_check_armed && last_check == 0 {
        last_check = now_unix();
    }
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(60));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else { break };
                let d = dispatch(&mut w, cmd, &mut *cmd_rx, &mut last_check).await;
                if d.stop {
                    break;
                }
            }
            _ = w.watcher_rx.recv() => {
                // debounce bursts (the debouncer already does 1.5s)
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                while w.watcher_rx.try_recv().is_ok() {}
                w.log("AddOns folder changed, rescanning");
                w.do_scan().await;
            }
            _ = tick.tick() => {
                let c = w.cfg.clone();
                if c.updates.auto_update
                    && !c.network.offline
                    && last_check > 0
                    && now_unix() - last_check >= (c.updates.interval_minutes as i64) * 60
                {
                    w.log("scheduled update check");
                    // AF-PERF Phase 2: the periodic check reuses the same
                    // job machinery (spawned, generation-guarded, cancellable).
                    w.pending_check_auto_apply = true;
                    w.spawn_check(None, freshness_window_secs(&c));
                    last_check = now_unix();
                }
            }
        }
    }
}

/// AF-PERF Phase 2: the `[updates] check_ttl_minutes` window in seconds for a
/// background check; 0 disables freshness reuse (an explicit refetch).
fn freshness_window_secs(cfg: &AppConfig) -> Option<i64> {
    let s = cfg.updates.check_ttl_minutes as i64 * 60;
    (s > 0).then_some(s)
}

/// Outcome of one dispatched command.
#[derive(Default)]
struct Dispatch {
    stop: bool,
}

/// One command, one effect, run on the command loop. AF-PERF Phase 2: the
/// enrichment and check commands are spawned background jobs, so a user command
/// always dispatches at once; the generation guard (not a startup drain) is what
/// drops a superseded background result.
async fn dispatch(
    w: &mut Worker,
    cmd: Cmd,
    cmd_rx: &mut mpsc::UnboundedReceiver<Cmd>,
    last_check: &mut i64,
) -> Dispatch {
    let d = Dispatch::default();
    match cmd {
        Cmd::Rescan => {
            w.do_scan().await;
        }
        Cmd::SetFlavor(f) => {
            w.do_set_flavor(f).await;
        }
        Cmd::ScanFinished { gen, report } => {
            if gen != w.gen {
                w.log("scan superseded, result discarded");
            } else {
                let matched = report.matched.len();
                let unmatched = report.unmatched.len();
                scan::apply_scan_report(&mut w.store, &report, &w.cfg);
                // AF-P3-c spec 4: a provider-scan report re-keys/commits the
                // whole view -> full sync (measured in the frame-budget rig).
                w.save_state_full();
                let _ = w.ev.send(Ev::ScanDone { matched, unmatched });
            }
        }
        Cmd::EnrichFinished {
            gen,
            report,
            folders,
        } => {
            w.jobs_running = w.jobs_running.saturating_sub(1);
            if gen != w.gen {
                w.log("enrichment superseded, result discarded");
                // A user command took priority: settle the header/rows now (the
                // superseded result is dropped, not applied).
                let _ = w.ev.send(Ev::EnrichDone {
                    resolved: 0,
                    unresolved: 0,
                });
            } else {
                w.pending_folders = folders.clone();
                scan::apply_scan_report(&mut w.store, &report, &w.cfg);
                w.merge_hints(&report);
                // AF-P3-c spec 4: enrichment settles the whole view -> full.
                w.save_state_full();
                let resolved = report.matched.len();
                let unresolved = report.unmatched.len();
                // EnrichDone emits the single summary in the GUI.
                let _ = w.ev.send(Ev::EnrichDone {
                    resolved,
                    unresolved,
                });
                // AF-PERF Phase 2: chain the startup check now that sources are
                // resolved, so the check reflects the enriched store.
                if w.startup_check_armed {
                    w.startup_check_armed = false;
                    let auto = w.cfg.updates.auto_update;
                    w.spawn_check(None, freshness_window_secs(&w.cfg));
                    *last_check = now_unix();
                    w.pending_check_auto_apply = auto;
                }
                // keep the folders alive for a Stop that arrives later
                let _ = folders;
            }
        }
        Cmd::CheckFinished {
            gen,
            outcome,
            store,
        } => {
            w.jobs_running = w.jobs_running.saturating_sub(1);
            let apply_all = w.apply_all_pending.take().is_some();
            let auto_apply = std::mem::take(&mut w.pending_check_auto_apply);
            if gen != w.gen {
                w.log("check superseded, result discarded");
            } else {
                // No user command bumped gen, so the store is unchanged since
                // the job cloned it: the checked state (cached metadata,
                // pending updates, last_check) merges back wholesale.
                w.store = *store;
                // AF-P3-c spec 4: the checked store merges back wholesale
                // (every row's cached metadata/last_check moved) -> full.
                w.save_state_full();
                // On clean checks CheckDone owns the summary, including
                // scoped checks. A partial/offline summary still needs a count.
                if (outcome.offline || !outcome.failed.is_empty()) && !outcome.updates.is_empty() {
                    w.log(format!(
                        "{} available",
                        crate::design::plural(outcome.updates.len(), "update")
                    ));
                }
                for (label, msg) in &outcome.failed {
                    w.log(format!("check: {label} failed: {msg} (cached data used)"));
                }
                let _ = w.ev.send(Ev::CheckDone {
                    updates: outcome.updates.clone(),
                    failed: outcome.failed.clone(),
                    offline: outcome.offline,
                });
                // AF-PERF Phase 2: auto-update (startup/periodic) and "Update
                // all" apply on arrival, so no check path blocks the loop.
                let targets = if apply_all {
                    outcome.updates.clone()
                } else if auto_apply {
                    update::auto_update_targets(&w.store, &outcome.updates)
                } else {
                    Vec::new()
                };
                if !targets.is_empty() {
                    if auto_apply && !apply_all {
                        w.log(format!("auto-update: {} addon(s)", targets.len()));
                    }
                    w.do_apply(targets, cmd_rx).await;
                }
                *last_check = now_unix();
            }
        }
        Cmd::Check => {
            w.spawn_check(None, None); // explicit: refetch, ignore the window
            *last_check = now_unix();
        }
        Cmd::CheckKeys(keys) => {
            let scope = keys.into_iter().collect::<std::collections::BTreeSet<_>>();
            w.spawn_check(Some(scope), None);
            *last_check = now_unix();
        }
        Cmd::ApplyAll => {
            w.apply_all_pending = Some(());
            w.spawn_check(None, None);
            *last_check = now_unix();
        }
        Cmd::ApplyKey(key) => {
            let info = w.store.addons.get(&key).and_then(|st| {
                let p = st.pending_update.clone()?;
                let target = st
                    .cached_remote
                    .as_ref()?
                    .files
                    .iter()
                    .find(|f| f.file_id == p.file_id)?
                    .clone();
                Some(UpdateInfo {
                    key: key.clone(),
                    name: st.name.clone(),
                    current: st.installed_version.clone(),
                    target,
                    version: p.version,
                })
            });
            match info {
                Some(i) => w.do_apply(vec![i], cmd_rx).await,
                None => w.do_install_existing(key).await,
            }
        }
        Cmd::InstallExisting(key) => w.do_install_existing(key).await,
        Cmd::InstallNew {
            provider,
            external_id,
            name,
            channel,
        } => w.do_install_new(provider, external_id, name, channel).await,
        Cmd::InstallLocalZip(path) => w.do_install_local_zip(path).await,
        Cmd::InstallUrl(url) => match parse_install_url(&w.ctx, &url).await {
            Ok((provider, external_id, name)) => {
                w.do_install_new(provider, external_id, name, None).await
            }
            Err(msg) => {
                let _ = w.ev.send(Ev::Failed {
                    key: "install-url".into(),
                    msg: msg.clone(),
                });
                w.log(format!("bad install URL {url}: {msg}"));
            }
        },
        Cmd::Uninstall(key) => w.do_uninstall(key).await,
        Cmd::Search {
            provider,
            query,
            page,
            gen,
        } => w.do_search(provider, query, gen, page).await,
        Cmd::LoadProjectIcon {
            ident,
            gen,
            url,
            local_dirs,
        } => w.spawn_icon_job(ident, gen, url, local_dirs),
        Cmd::Changelog { key } => w.do_changelog(key).await,
        Cmd::ExportAddons(p) => w.do_export(p),
        Cmd::ImportAddons(p) => w.do_import(p).await,
        Cmd::SetFlags {
            key,
            auto,
            ignored,
            channel,
        } => {
            if let Some(st) = w.store.addons.get_mut(&key) {
                if let Some(a) = auto {
                    st.auto_update = a;
                }
                if let Some(i) = ignored {
                    st.ignored = i;
                }
                if let Some(c) = channel {
                    st.channel = c;
                }
            }
            // AF-P3-c spec 4: one flag change = one row transferred.
            w.touch(&key);
            w.save_state();
        }
        Cmd::Override {
            key,
            provider,
            external_id,
        } => {
            if let Some(mut st) = w.store.addons.remove(&key) {
                if st.provider != provider || st.external_id != external_id {
                    st.icon_url = None;
                }
                st.provider = provider;
                st.external_id = external_id.clone();
                st.key = AddonState::key(provider, &external_id);
                st.manual = true;
                st.cached_remote = None;
                let new_key = st.key.clone();
                w.store.upsert(st);
                // AF-P3-c spec 4: re-keying = remove the old key, upsert the
                // new one - a 1+1 patch, not a full snapshot.
                w.touch_removed(&key);
                w.touch(&new_key);
                w.save_state();
                w.log(format!(
                    "source set to {}/{}",
                    provider.label(),
                    external_id
                ));
            }
        }
        Cmd::SaveConfig { id, cfg } => {
            let path = AppConfig::config_path(&w.data_dir);
            w.do_save_config(id, *cfg, &path);
        }
        Cmd::SaveUiConfig(patch) => {
            w.do_save_ui(*patch);
        }
        Cmd::CheckAppUpdate => w.do_check_app_update(true).await,
        Cmd::SelfUpdate => w.do_self_update(),
        Cmd::Stop => {
            // AF-PERF Phase 2: cancel the running enrichment/check, leave the
            // local list intact, and settle every row to idle - a Stop is a
            // user choice, not a failure.
            w.stop_background_jobs();
        }
        Cmd::Dialog { purpose } => {
            // AF-P3-c specs 1/6: the native modal dialog (rfd) runs on a
            // blocking thread, so it can never freeze an egui frame; the
            // save-log write runs on the SAME task, right after the dialog.
            let driver = w.dialogs.clone();
            let ev = w.ev.clone();
            tokio::task::spawn_blocking(move || {
                let outcome = match driver.pick(&purpose) {
                    None => DialogOutcome::Cancelled,
                    Some(path) => match &purpose {
                        DialogPurpose::SaveLog { text } => match std::fs::write(&path, text) {
                            Ok(()) => DialogOutcome::Wrote(path),
                            Err(e) => DialogOutcome::WriteFailed(format!("{e}")),
                        },
                        _ => DialogOutcome::Picked(path),
                    },
                };
                let _ = ev.send(Ev::DialogResult { purpose, outcome });
            });
        }
        Cmd::ClipboardRead { target } => {
            // AF-P3-c spec 2: the retry budget (12 x 10 ms) runs on a
            // blocking task - the UI thread never sleeps on the clipboard.
            let driver = w.clipboard.clone();
            let ev = w.ev.clone();
            tokio::task::spawn_blocking(move || {
                let result = clipboard_read_with_retry(
                    driver.as_ref(),
                    CLIPBOARD_ATTEMPTS,
                    std::thread::sleep,
                );
                let _ = ev.send(Ev::ClipboardText { target, result });
            });
        }
        Cmd::ClipboardWrite { text, feedback } => {
            // AF-PR3A (review point 4): the copy half of the clipboard seam,
            // same blocking-task discipline as the read (the UI thread never
            // touches arboard). Every attempt opens the clipboard fresh -
            // the recovery the one-shot egui output path never gets.
            let driver = w.clipboard.clone();
            let ev = w.ev.clone();
            tokio::task::spawn_blocking(move || {
                let result = clipboard_write_with_retry(
                    driver.as_ref(),
                    &text,
                    CLIPBOARD_ATTEMPTS,
                    std::thread::sleep,
                );
                if result.is_err() {
                    tracing::warn!("clipboard write failed: {result:?}");
                }
                let _ = ev.send(Ev::ClipboardWritten { feedback, result });
            });
        }
    }
    d
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn stream_from_query(query: &str) -> Option<String> {
    for pair in query.split('&') {
        let mut kv = pair.splitn(2, '=');
        let (k, v) = (kv.next()?, kv.next().unwrap_or(""));
        if k.eq_ignore_ascii_case("q") && !v.trim().is_empty() {
            let v = urlencoding(v);
            if v.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            {
                return Some(v);
            }
        }
    }
    None
}

/// Minimal percent decode: stream ids are ASCII tokens, only %20/%3D-style
/// escapes matter for a pasted search URL.
fn urlencoding(v: &str) -> String {
    let b = v.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (
                (b[i + 1] as char).to_digit(16),
                (b[i + 2] as char).to_digit(16),
            ) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).trim().to_string()
}

/// Parse a user-pasted install target into (provider, external_id, name).
pub(crate) async fn parse_install_url(
    ctx: &AppCtx,
    raw: &str,
) -> Result<(ProviderKind, String, String), String> {
    let s = raw
        .trim()
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .trim_start_matches("www.");

    // github.com/owner/repo[/...]
    // stream forms bind to one release series of a multi-release repo:
    //   .../releases?q=<stream>   (the releases page search link)
    //   .../releases/tag/<stream>/vX.Y.Z   (a stream-tagged release link)
    if let Some(rest) = s.strip_prefix("github.com/") {
        let (path, query) = match rest.split_once('?') {
            Some((p, q)) => (p, q),
            None => (rest, ""),
        };
        let segs: Vec<&str> = path.split('/').collect();
        if segs.len() >= 2 && !segs[0].is_empty() && !segs[1].is_empty() {
            let owner = segs[0].trim_end_matches(".git");
            let repo = segs[1];
            let mut id = format!("{owner}/{repo}");
            let mut name = repo.to_string();
            let stream = stream_from_query(query).or_else(|| {
                segs.iter()
                    .position(|x| *x == "tag")
                    .and_then(|i| segs.get(i + 1))
                    .and_then(|tag| tag.split_once('/').map(|(s, _)| s.to_string()))
            });
            if let Some(st) = stream {
                id.push('~');
                id.push_str(&st);
                name = format!("{repo} ({st})");
            }
            return Ok((ProviderKind::GitHub, id, name));
        }
        return Err("expected github.com/owner/repo".into());
    }

    // curseforge.com/wow/addons/<slug>
    if let Some(rest) = s
        .strip_prefix("curseforge.com/wow/addons/")
        .or(s.strip_prefix("www.curseforge.com/wow/addons/"))
    {
        let slug = rest.split(['/', '?', '#']).next().unwrap_or("");
        if slug.is_empty() {
            return Err("no addon slug in CurseForge URL".into());
        }
        let id = addons_forever_core::providers::curse::resolve_slug(ctx, slug)
            .await
            .map_err(|e| e.to_string())?
            .ok_or("mod slug not found on CurseForge")?;
        return Ok((ProviderKind::Curse, id, slug.to_string()));
    }

    // wowinterface.com/downloads/info<id>-Name.html
    if let Some(pos) = s.find("/downloads/info") {
        let digits: String = s[pos + "/downloads/info".len()..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if !digits.is_empty() {
            return Ok((ProviderKind::WowInterface, digits.clone(), digits));
        }
    }

    // plain https zip URL
    let lower = raw.to_ascii_lowercase();
    if (raw.starts_with("https://") || raw.starts_with("http://"))
        && lower.split('?').next().unwrap_or("").ends_with(".zip")
    {
        let file = raw.split('?').next().unwrap_or("addon.zip");
        let name = file
            .rsplit('/')
            .next()
            .unwrap_or("addon")
            .trim_end_matches(".zip")
            .to_string();
        return Ok((ProviderKind::Zip, raw.trim().to_string(), name));
    }

    // bare owner/repo
    if let Some((o, r)) = s.split_once('/') {
        let ok = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
        if !o.is_empty() && !r.is_empty() && o.chars().all(ok) && r.chars().all(ok) {
            return Ok((ProviderKind::GitHub, format!("{o}/{r}"), r.to_string()));
        }
    }

    // bare numeric CurseForge mod id
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()) {
        return Ok((ProviderKind::Curse, s.to_string(), s.to_string()));
    }

    // bare Tukui slug (elvui, tukui, ...)
    if s.len() >= 3
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Ok((ProviderKind::Tukui, s.to_string(), s.to_string()));
    }

    Err("paste a github.com/owner/repo, CurseForge addon page, WoWInterface file URL, Tukui slug, numeric CurseForge id, or a direct .zip URL".into())
}

fn chrono_now() -> String {
    chrono::Local::now().format("%H:%M:%S").to_string()
}

/// CLI entry point into the GUI's URL parser.
pub async fn parse_install_url_pub(
    ctx: &AppCtx,
    raw: &str,
) -> Result<(ProviderKind, String, String), String> {
    parse_install_url(ctx, raw).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn parses_install_targets_offline() {
        // github repo URLs & bare owner/repo
        let ctx = test_ctx();
        let (p, id, _) = parse_install_url(&ctx, "https://github.com/BigWigsMods/BigWigs/releases")
            .await
            .unwrap();
        assert_eq!(
            (p, id.as_str()),
            (ProviderKind::GitHub, "BigWigsMods/BigWigs")
        );
        let (p, id, _) = parse_install_url(&ctx, "johnnystarr/some-addon")
            .await
            .unwrap();
        assert_eq!(
            (p, id.as_str()),
            (ProviderKind::GitHub, "johnnystarr/some-addon")
        );
        // direct zip
        let (p, id, _) =
            parse_install_url(&ctx, "https://cdn.example.org/files/my-addon-1.2.3.zip?v=2")
                .await
                .unwrap();
        assert_eq!(
            (p, id.as_str()),
            (
                ProviderKind::Zip,
                "https://cdn.example.org/files/my-addon-1.2.3.zip?v=2"
            )
        );
        // numeric curse id, bare tukui slug, wowinterface URL
        let (p, id, _) = parse_install_url(&ctx, "2382").await.unwrap();
        assert_eq!((p, id.as_str()), (ProviderKind::Curse, "2382"));
        let (p, id, _) = parse_install_url(&ctx, "elvui").await.unwrap();
        assert_eq!((p, id.as_str()), (ProviderKind::Tukui, "elvui"));
        let (p, id, _) = parse_install_url(
            &ctx,
            "https://www.wowinterface.com/downloads/info19508-Foo.html",
        )
        .await
        .unwrap();
        assert_eq!((p, id.as_str()), (ProviderKind::WowInterface, "19508"));
        // nonsense rejected
        assert!(parse_install_url(&ctx, "?!??").await.is_err());
    }

    fn test_ctx() -> AppCtx {
        AppCtx::new(std::sync::Arc::new(AppConfig::default()), "test")
    }

    /// AF-FIX V-2 regression: the FIRST-EVER hint binding for a folder (the
    /// bootstrap insert in `merge_hints`) must replace `cfg` so the next
    /// `persist_cfg` writes the `[hint]` sections. Red on the base tree: only
    /// the existing-entry-differs branch sets `changed`, so a warm-start hint
    /// cache is written-then-lost every session.
    #[test]
    fn merge_hints_persists_first_ever_bindings() {
        use addons_forever_core::types::{RemoteMeta, ScanMatch};
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel::<Cmd>();
        let (ev, _ev_rx) = mpsc::unbounded_channel::<Ev>();
        let (watcher_tx, watcher_rx) = mpsc::unbounded_channel::<()>();
        let shell = |provider: ProviderKind, id: &str| RemoteMeta {
            provider,
            external_id: id.into(),
            name: id.into(),
            author: None,
            site_url: None,
            repo_url: None,
            description: None,
            icon_url: None,
            downloads: None,
            updated_at: None,
            files: vec![],
        };
        let cfg = Arc::new(AppConfig::default()); // no [hint] sections
        let mut w = Worker {
            icon_epoch: Arc::default(),
            ev,
            cmd_tx,
            ctx: AppCtx::new(cfg.clone(), "test"),
            cfg,
            data_dir: std::env::temp_dir(),
            store: StateStore::default(),
            gen: 0,
            cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            jobs_running: 0,
            pending_folders: Vec::new(),
            startup_check_armed: false,
            pending_check_auto_apply: false,
            apply_all_pending: None,
            test_providers: Vec::new(),
            flavor_cache: Default::default(),
            dirty: Default::default(),
            removed: Default::default(),
            dialogs: Arc::new(RfdDialogs),
            clipboard: Arc::new(ArboardClipboard),
            _watcher: None,
            watcher_tx,
            watcher_rx,
        };
        let report = scan::ScanReport {
            matched: vec![
                ScanMatch {
                    provider: ProviderKind::Curse,
                    external_id: "2382".into(),
                    folders: vec!["Details".into()],
                    meta: shell(ProviderKind::Curse, "2382"),
                    installed_version: Some("1.0.0".into()),
                },
                // the Zip pseudo-addon must never become a hint (unchanged rule)
                ScanMatch {
                    provider: ProviderKind::Zip,
                    external_id: "local:Junk".into(),
                    folders: vec!["Junk".into()],
                    meta: shell(ProviderKind::Zip, "local:Junk"),
                    installed_version: None,
                },
            ],
            unmatched: vec![],
            scanned_at: 1_700_000_000,
            folder_sizes: Default::default(),
        };
        w.merge_hints(&report);
        assert_eq!(
            w.cfg.hints.len(),
            1,
            "AF-FIX V-2: a bootstrap hint binding must land in cfg (and be persisted)"
        );
        let h = &w.cfg.hints["Details"];
        assert_eq!(
            (h.provider, h.external_id.as_str()),
            (ProviderKind::Curse, "2382")
        );
        assert!(
            !w.cfg.hints.contains_key("Junk"),
            "Zip pseudo-addons are not a remote source to hint"
        );
    }

    #[test]
    fn apply_ui_config_updates_only_the_ui_section() {
        let mut cfg = AppConfig::default();
        let before = cfg.clone();
        assert!(
            !apply_ui_config(
                &mut cfg,
                UiPatch {
                    ..Default::default()
                }
            ),
            "empty delta = no change"
        );
        assert_eq!(cfg, before);
        assert!(apply_ui_config(
            &mut cfg,
            UiPatch {
                scale: Some(1.25),
                window_w: Some(900.0),
                window_h: Some(600.0),
                ..Default::default()
            }
        ));
        assert_eq!(cfg.ui.scale, 1.25);
        assert_eq!((cfg.ui.window_w, cfg.ui.window_h), (900.0, 600.0));
        assert_eq!(cfg.app, before.app);
        // clamped exactly like the ini parser
        assert!(apply_ui_config(
            &mut cfg,
            UiPatch {
                scale: Some(9.0),
                window_w: Some(-5.0),
                window_h: Some(99000.0),
                ..Default::default()
            }
        ));
        assert_eq!(cfg.ui.scale, 2.5);
        assert_eq!((cfg.ui.window_w, cfg.ui.window_h), (600.0, 8000.0));
        assert!(
            !apply_ui_config(
                &mut cfg,
                UiPatch {
                    scale: Some(2.5),
                    window_w: Some(600.0),
                    window_h: Some(8000.0),
                    ..Default::default()
                }
            ),
            "same values = no write"
        );
    }

    /// AF-P3-b spec 7: the sort deltas land in `[ui]`, clamp out-of-range
    /// columns, and round-trip through the ini (save -> reload -> same).
    #[test]
    fn apply_ui_config_persists_the_table_sorts() {
        use addons_forever_core::config::UI_SORT_COL_MAX;
        let mut cfg = AppConfig::default();
        assert!(apply_ui_config(
            &mut cfg,
            UiPatch {
                sort: Some((2, false)),
                discover_sort: Some((1, true)),
                ..Default::default()
            }
        ));
        assert_eq!((cfg.ui.sort_col, cfg.ui.sort_dir), (2, false));
        assert_eq!(
            (cfg.ui.discover_sort_col, cfg.ui.discover_sort_dir),
            (1, true)
        );
        assert!(
            !apply_ui_config(
                &mut cfg,
                UiPatch {
                    sort: Some((2, false)),
                    discover_sort: Some((1, true)),
                    ..Default::default()
                }
            ),
            "same sort = no write"
        );
        // out-of-range column clamps to the last sortable column
        assert!(apply_ui_config(
            &mut cfg,
            UiPatch {
                sort: Some((99, true)),
                discover_sort: Some((99, false)),
                ..Default::default()
            }
        ));
        assert_eq!(cfg.ui.sort_col, UI_SORT_COL_MAX);
        assert_eq!(cfg.ui.discover_sort_col, UI_SORT_COL_MAX);
        // round-trip: the saved ini reloads to the same values
        let dir = std::env::temp_dir().join(format!("fa-uisort-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = AppConfig::config_path(&dir);
        cfg.save(&p).unwrap();
        let back = AppConfig::load(&p).unwrap();
        assert_eq!(back.ui, cfg.ui, "sort survives the ini round-trip");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// ARC-127 v3: the settings save is acknowledged by the worker with the
    /// save identity. A successful write reports `Ok` and applies the new
    /// policy; a failing writer reports `Err` and leaves the active policy
    /// untouched so the GUI can keep the draft and retry.
    #[test]
    fn save_config_is_acknowledged_with_its_identity() {
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel::<Cmd>();
        let (ev, mut ev_rx) = mpsc::unbounded_channel::<Ev>();
        let (watcher_tx, watcher_rx) = mpsc::unbounded_channel::<()>();
        let cfg = Arc::new(AppConfig::default());
        let dir = std::env::temp_dir().join(format!("fa-save-ack-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut w = Worker {
            icon_epoch: Arc::default(),
            ev,
            cmd_tx,
            ctx: AppCtx::new(cfg.clone(), "test"),
            cfg: cfg.clone(),
            data_dir: dir.clone(),
            store: StateStore::default(),
            gen: 0,
            cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            jobs_running: 0,
            pending_folders: Vec::new(),
            startup_check_armed: false,
            pending_check_auto_apply: false,
            apply_all_pending: None,
            test_providers: Vec::new(),
            flavor_cache: Default::default(),
            dirty: Default::default(),
            removed: Default::default(),
            dialogs: Arc::new(RfdDialogs),
            clipboard: Arc::new(ArboardClipboard),
            _watcher: None,
            watcher_tx,
            watcher_rx,
        };
        let ack = |rx: &mut mpsc::UnboundedReceiver<Ev>, want: u64| -> Result<(), String> {
            while let Ok(e) = rx.try_recv() {
                if let Ev::ConfigSaved { id, result } = e {
                    assert_eq!(id, want, "the ack echoes the save identity");
                    return result;
                }
            }
            panic!("no ConfigSaved acknowledgment for save {want}");
        };
        // successful write -> Ok ack, active policy updated
        let mut draft = AppConfig::default();
        draft.ui.scale = 1.25;
        w.do_save_config(7, draft, &AppConfig::config_path(&dir));
        assert!(ack(&mut ev_rx, 7).is_ok());
        assert_eq!(w.cfg.ui.scale, 1.25, "active policy updated on success");
        // failing writer (the config path's parent is a file) -> Err ack and
        // the previous active policy is kept
        let blocker = dir.join("blocker");
        std::fs::write(&blocker, b"x").unwrap();
        let before = w.cfg.clone();
        w.do_save_config(8, AppConfig::default(), &blocker.join("addons-forever.ini"));
        assert!(ack(&mut ev_rx, 8).is_err(), "the unwritable path must fail");
        assert_eq!(w.cfg, before, "a failed write keeps the active policy");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn row(key: &str, provider: &str, auto: bool) -> addons_forever_core::store::AddonState {
        use addons_forever_core::store::AddonState;
        use addons_forever_core::types::{Channel, ProviderKind};
        let (p, id) = key.split_once(':').unwrap();
        let provider = ProviderKind::parse(provider).unwrap();
        AddonState {
            key: AddonState::key(provider, id),
            provider,
            external_id: provider_str_id(p, id),
            name: key.into(),
            site_url: None,
            repo_url: None,
            icon_url: None,
            folders: vec![key.into()],
            fingerprints: vec![],
            installed_version: None,
            size_bytes: 0,
            installed_file_id: None,
            channel: Channel::Stable,
            auto_update: auto,
            ignored: false,
            manual: false,
            cached_remote: None,
            cached_at: None,
            last_checked: None,
            provider_data: serde_json::Value::Null,
            pending_update: None,
        }
    }

    fn provider_str_id(p: &str, id: &str) -> String {
        let _ = p;
        id.into()
    }

    /// AF-IMP4 I-4: the log tab gets ONE line per duplicated section name, and
    /// the loader is what feeds it (the report is `Some` for duplicates alone,
    /// so a file with no legacy flags is not silently skipped).
    #[test]
    fn duplicate_sections_log_one_line_per_section() {
        let line = duplicate_section_log_line("network");
        assert!(line.contains("[network]"), "names the section: {line}");
        assert!(
            line.contains("LAST block wins"),
            "says what happens: {line}"
        );

        let tmp = tempfile::tempdir().unwrap();
        let path = AppConfig::config_path(tmp.path());
        std::fs::write(
            &path,
            "[network]\noffline = false\n[network]\noffline = true\n[ui]\nscale = 1.0\n[ui]\ntheme = dark\n",
        )
        .unwrap();
        let (cfg, rep) = AppConfig::load_with_report(&path).unwrap();
        let rep = rep.expect("duplicated sections are reported");
        assert_eq!(
            rep.duplicate_sections,
            vec!["network".to_string(), "ui".to_string()]
        );
        assert_eq!(rep.flags_found, 0, "no legacy flags here");
        assert!(cfg.network.offline, "the last block wins");
        assert_eq!(cfg.ui.theme, addons_forever_core::config::Theme::Dark);
        // exactly one line per name, the way `run_inner` emits them
        let lines: Vec<String> = rep
            .duplicate_sections
            .iter()
            .map(|n| duplicate_section_log_line(n))
            .collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("[network]") && lines[1].contains("[ui]"));

        // a clean ini reports nothing, so the worker logs nothing
        std::fs::write(&path, "[network]\noffline = true\n").unwrap();
        let (_, rep) = AppConfig::load_with_report(&path).unwrap();
        assert!(rep.is_none(), "no duplicates, no report, no log line");
    }

    /// AF-UX3a spec 3: the startup migration log line - the worker records
    /// exactly ONE line per migrated ini (a single call at startup; the
    /// collapsed flags are gone, so later loads report no migration).
    #[test]
    fn auto_update_migration_records_exactly_one_log_line() {
        let m = AutoUpdateMigration {
            flags_found: 3,
            global_on: true,
            ..Default::default()
        };
        let line = auto_update_migration_log_line(&m);
        assert!(line.contains("3"), "counts the flags: {line}");
        assert!(line.contains("on"), "names the collapsed state: {line}");
        let off = AutoUpdateMigration {
            flags_found: 1,
            global_on: false,
            ..Default::default()
        };
        let off = auto_update_migration_log_line(&off);
        assert!(off.contains("off"));
        // core guarantees the one-time part: no flags on reload => no report
        let mut cfg = AppConfig::default();
        cfg.addons.insert(
            "curse:2382".into(),
            addons_forever_core::config::AddonOverride {
                auto_update: Some(true),
                ..Default::default()
            },
        );
        let tmp = tempfile::tempdir().unwrap();
        let path = AppConfig::config_path(tmp.path());
        cfg.save(&path).unwrap(); // write_overrides/to_ini_text strip the flag
        let (again, mig) = AppConfig::load_with_report(&path).unwrap();
        assert!(mig.is_none());
        assert!(!again.updates.auto_update); // global untouched by the strip
    }

    /// AF-UX3a spec 3: the worker's target selection (rows' auto flags)
    /// follows the global setting; local pseudo-addons stay off.
    #[test]
    fn sync_rows_to_global_follows_the_setting() {
        use addons_forever_core::store::StateStore;
        let mut store = StateStore::default();
        let mut managed_on = row("curse:1", "curse", true);
        managed_on.external_id = "1".into();
        let mut managed_off = row("curse:2", "curse", false);
        managed_off.external_id = "2".into();
        let mut local = row("zip:local:Foo", "zip", false);
        local.external_id = "local:Foo".into();
        local.manual = true;
        for st in [managed_on, managed_off, local] {
            store.upsert(st);
        }
        assert_eq!(
            sync_rows_to_global(&mut store, true),
            vec!["curse:2".to_string()]
        );
        assert!(store.addons["curse:1"].auto_update);
        assert!(store.addons["curse:2"].auto_update);
        assert!(!store.addons["zip:local:Foo"].auto_update);
        assert!(
            sync_rows_to_global(&mut store, true).is_empty(),
            "idempotent"
        );
        assert_eq!(sync_rows_to_global(&mut store, false).len(), 2);
        assert!(!store.addons["curse:1"].auto_update);
        assert!(!store.addons["zip:local:Foo"].auto_update);
    }

    #[test]
    fn write_overrides_survive_window_autosave_roundtrip() {
        // AF-IMP-1 race: the worker records addon intent, then the UI
        // autosaves [ui]. The autosave must not clobber the addon sections:
        // the worker applies the delta to ITS OWN current config (the UI no
        // longer writes the ini at all).
        // AF-UX3a: the section keeps every intent EXCEPT the per-addon auto
        // flag - write_overrides no longer writes one (auto-update is global).
        let mut worker_cfg = AppConfig::default();
        worker_cfg.addons.insert(
            "curse:2382".into(),
            addons_forever_core::config::AddonOverride {
                auto_update: Some(true), // legacy in-memory state
                folders: vec!["BigWigs".into()],
                ..Default::default()
            },
        );
        let mut store = addons_forever_core::store::StateStore::default();
        let mut row = addons_forever_core::store::AddonState {
            key: "curse:2382".into(),
            provider: addons_forever_core::types::ProviderKind::Curse,
            external_id: "2382".into(),
            name: "BigWigs".into(),
            site_url: None,
            repo_url: None,
            icon_url: None,
            folders: vec!["BigWigs".into()],
            fingerprints: vec![],
            installed_version: None,
            size_bytes: 0,
            installed_file_id: None,
            channel: addons_forever_core::types::Channel::Stable,
            auto_update: true,
            ignored: false,
            manual: false,
            cached_remote: None,
            cached_at: None,
            last_checked: None,
            provider_data: serde_json::Value::Null,
            pending_update: None,
        };
        row.fingerprints.push(1);
        store.upsert(row);
        store.write_overrides(&mut worker_cfg);
        assert!(apply_ui_config(
            &mut worker_cfg,
            UiPatch {
                window_w: Some(1200.0),
                window_h: Some(700.0),
                ..Default::default()
            }
        ));
        let tmp = tempfile::tempdir().unwrap();
        let path = addons_forever_core::config::AppConfig::config_path(tmp.path());
        worker_cfg.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            !text.contains("[addon curse:2382]\nauto_update"),
            "per-addon auto flag written: {text}"
        );
        let (reloaded, mig) =
            addons_forever_core::config::AppConfig::load_with_report(&path).unwrap();
        assert!(
            mig.is_none(),
            "a saved file carries no legacy flags => one-time migration"
        );
        let saved = reloaded
            .addons
            .get("curse:2382")
            .expect("[addon ...] section survives the autosave");
        assert_eq!(saved.folders, vec!["BigWigs".to_string()]);
        assert_eq!(saved.auto_update, None);
        assert_eq!(reloaded.ui.window_w, 1200.0);
    }
}

/// AF-PERF Phase 0: end-to-end startup timeline through the REAL worker.
///
/// `run()` is the production startup path (the `async fn run` in worker.rs):
/// seeded store -> scan -> check -> the command loop. This harness drives it
/// against a synthetic AddOns folder with the offline gate on (zero network,
/// so the measurement is the local half of the chain) and timestamps the
/// events the GUI renders from. Two things matter for the owner complaint:
///
/// * when the addon list becomes renderable (the GUI has rows to act on), and
/// * when a user command sent during startup is actually processed.
///
/// The local walk is made heavy (`file_bytes`) so event ORDER is observable
/// rather than a race: with ~100 folders of a few hundred KB the inline scan
/// takes long enough that "queued behind the chain" and "processed
/// concurrently" are far apart in time.
#[cfg(test)]
mod startup_profile {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use tokio::sync::mpsc;

    use addons_forever_core::config::AppConfig;
    use addons_forever_core::fixture;
    use addons_forever_core::flavor::Flavor;
    use addons_forever_core::types::ProviderKind;

    use super::{run_inner, Cmd, Ev};

    struct Harness {
        cmd_tx: mpsc::UnboundedSender<Cmd>,
        ev_rx: mpsc::UnboundedReceiver<Ev>,
        /// The worker's data dir: where the ini lives (`AppConfig::config_path`).
        data_dir: PathBuf,
        /// AF-PR2A-1: guards the fixture dirs; a multi-session test keeps the
        /// dirs alive by booting session 1 with `None` and passing the dir's
        /// own tempdir to the last session.
        _tmp: Option<tempfile::TempDir>,
    }

    /// Boot the real worker against a synthetic installation.
    async fn boot(
        addons: usize,
        files: usize,
        file_bytes: usize,
        check_on_startup: bool,
    ) -> Harness {
        boot_with(addons, files, file_bytes, check_on_startup, true).await
    }

    /// `offline` selects the AF-IMP-1 gate. Online, the enrichment stage walks
    /// the real providers (unreachable in the sandbox, so they fail fast): the
    /// list is committed by the local walk before that walk runs.
    async fn boot_with(
        addons: usize,
        files: usize,
        file_bytes: usize,
        check_on_startup: bool,
        offline: bool,
    ) -> Harness {
        boot_with_providers(
            addons,
            files,
            file_bytes,
            check_on_startup,
            offline,
            Vec::new(),
        )
        .await
    }

    /// AF-PERF Phase 2: boot with STUB providers injected (slow, modelled
    /// requests, zero sockets) so the enrichment job is genuinely in flight
    /// while a user command arrives. The acceptance test's test seam.
    async fn boot_stubs(
        addons: usize,
        files: usize,
        file_bytes: usize,
        latency: Duration,
    ) -> (Harness, [Arc<std::sync::atomic::AtomicUsize>; 5]) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let data_dir = tmp.path().join("data");
        let addons_dir = tmp.path().join("AddOns");
        std::fs::create_dir_all(&data_dir).expect("data dir");
        let specs = fixture::write_addons_dir_opts(&addons_dir, addons, 11, files, file_bytes);
        let (stubs, counts) = addons_forever_core::engine::perf::stubs(&specs, latency);
        let providers: Vec<Arc<dyn addons_forever_core::types::Provider>> = stubs
            .into_iter()
            .map(|s| Arc::new(s) as Arc<dyn addons_forever_core::types::Provider>)
            .collect();
        let h = boot_with_providers(addons, files, file_bytes, false, false, providers).await;
        // `_tmp` for boot_stubs is owned by the harness we built inside; the
        // specs are materialised twice (once here, once inside), so return the
        // harness (its own tmpdir) and the request counters.
        (h, counts)
    }

    #[allow(clippy::too_many_arguments)]
    async fn boot_with_providers(
        addons: usize,
        files: usize,
        file_bytes: usize,
        check_on_startup: bool,
        offline: bool,
        providers: Vec<Arc<dyn addons_forever_core::types::Provider>>,
    ) -> Harness {
        let tmp = tempfile::tempdir().expect("tempdir");
        let data_dir = tmp.path().join("data");
        let addons_dir = tmp.path().join("AddOns");
        std::fs::create_dir_all(&data_dir).expect("data dir");
        fixture::write_addons_dir_opts(&addons_dir, addons, 11, files, file_bytes);

        let mut cfg = AppConfig::default();
        cfg.app.addons_dir = Some(addons_dir.display().to_string());
        cfg.app.auto_detect = false;
        cfg.app.flavor = Flavor::Forever;
        cfg.network.offline = offline; // AF-IMP-1 gate: zero requests
        cfg.ui.scan_on_start = true;
        cfg.updates.check_on_startup = check_on_startup;
        cfg.updates.auto_update = false;
        let path = AppConfig::config_path(&data_dir);
        cfg.save(&path).expect("save ini");

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<Cmd>();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel::<Ev>();
        let addons_dir_parent = data_dir.clone();
        // Same shape as `worker_main`: the worker owns a runtime on its own
        // thread (the startup future is not `Send`, exactly like production).
        let worker_tx = cmd_tx.clone();
        std::thread::Builder::new()
            .name("profile-worker".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .expect("profile runtime");
                rt.block_on(run_inner(
                    worker_tx,
                    &mut cmd_rx,
                    &ev_tx,
                    Arc::new(cfg),
                    addons_dir_parent,
                    "profile",
                    None,
                    providers,
                    None,
                    None,
                ));
            })
            .expect("spawn profile worker");
        Harness {
            cmd_tx,
            ev_rx,
            data_dir,
            _tmp: Some(tmp),
        }
    }

    /// Timestamped event stream until the startup chain settles.
    #[derive(Debug, Default)]
    struct Timeline {
        /// First `Ev::StateFull` carrying rows the GUI can render
        /// (AF-P3-c: the startup seed is the full sync; mutations patch).
        t_list: Option<Duration>,
        t_scan_done: Option<Duration>,
        t_check_done: Option<Duration>,
        t_user_cmd: Option<Duration>,
        rows_at_list: usize,
        logs: Vec<String>,
    }

    impl Timeline {
        fn total(&self) -> Duration {
            self.t_check_done
                .or(self.t_scan_done)
                .unwrap_or(Duration::ZERO)
        }
    }

    /// Drive one startup, optionally sending a user command the moment the
    /// list is renderable, and timestamp the events.
    async fn timeline(h: &mut Harness, user_cmd: Option<Cmd>, budget: Duration) -> Timeline {
        let t0 = Instant::now();
        let mut out = Timeline::default();
        let mut sent_at: Option<Duration> = None;
        let deadline = tokio::time::sleep_until(tokio::time::Instant::from_std(t0 + budget));
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                _ = &mut deadline => break,
                ev = h.ev_rx.recv() => {
                    let Some(ev) = ev else { break };
                    let at = t0.elapsed();
                    match ev {
                        Ev::StateFull { addons } => {
                            if out.t_list.is_none() && !addons.is_empty() {
                                out.t_list = Some(at);
                                out.rows_at_list = addons.len();
                                // the moment the GUI has rows, a user acts
                                if let Some(cmd) = user_cmd.clone() {
                                    h.cmd_tx.send(cmd).expect("send user cmd");
                                    sent_at = Some(at);
                                }
                            }
                        }
                        Ev::ScanDone { .. } => {
                            out.t_scan_done = Some(at);
                        }
                        // AF-PERF Phase 2: the provider pass is now a background
                        // job; EnrichDone is the scan-settled signal (ScanDone
                        // remains the flavor-switch / rescan path signal).
                        Ev::EnrichDone { .. } => {
                            if out.t_scan_done.is_none() {
                                out.t_scan_done = Some(at);
                            }
                        }
                        Ev::CheckDone { .. } => {
                            out.t_check_done = Some(at);
                        }
                        Ev::Log { line } => out.logs.push(line),
                        _ => {}
                    }
                }
            }
            // a user command is answered by the next CheckDone after it is sent
            if sent_at.is_some() && out.t_user_cmd.is_none() && out.t_check_done > sent_at {
                out.t_user_cmd = out.t_check_done;
            }
            let chain_settled =
                out.t_scan_done.is_some() && out.t_check_done.is_some() && out.t_list.is_some();
            if chain_settled && (user_cmd.is_none() || out.t_user_cmd.is_some()) {
                break;
            }
        }
        out
    }

    /// A user action issued the moment the list is visible gets answered, and
    /// the offline startup chain settles: the invariant both today's code and
    /// the AF-PERF redesign must satisfy.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn offline_startup_settles_and_answers_a_user_action() {
        let mut h = boot(12, 3, 4_000, true).await;
        let probe = Cmd::CheckKeys(vec!["zip:local:AdvancedLocks".into()]);
        let t = tokio::time::timeout(
            Duration::from_secs(60),
            timeline(&mut h, Some(probe), Duration::from_secs(55)),
        )
        .await
        .expect("startup chain settles");
        assert!(t.t_list.is_some(), "the GUI gets rows: {:?}", t.logs);
        assert!(t.t_scan_done.is_some(), "the scan finishes");
        assert!(
            t.t_user_cmd.is_some(),
            "the user's check is answered, got {:?}",
            t.logs
        );
        assert_eq!(t.rows_at_list, 12, "every fixture folder is a row");
    }

    /// Phase 1: the list renders off local data, before the provider
    /// enrichment settles. CI test (AF-PERF Phase 1 acceptance).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn list_renders_before_the_scan_enrichment_settles() {
        let mut h = boot(60, 20, 16_000, false).await;
        let t = timeline(&mut h, None, Duration::from_secs(120)).await;
        let list = t.t_list.expect("rows arrive");
        let done = t.t_scan_done.expect("scan settles");
        assert!(
            list < done,
            "rows must be renderable before the chain ends: list {list:?} vs done {done:?}"
        );
    }

    /// AF-PERF Phase 2 acceptance: a user command sent the moment the list is
    /// visible is answered PROMPTLY, while a SLOW background enrichment is still
    /// in flight. The command loop runs before enrichment, so the command is not
    /// queued behind the chain. (AF-PERF Phase 2 target, test seam: stub
    /// providers injected via `boot_stubs`, zero sockets.)
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn user_action_is_not_queued_behind_the_startup_chain() {
        // 60 addons, enrichment ~1-2 s (latency per modelled request), so the
        // provider pass is genuinely running when the user acts.
        let (mut h, _counts) = boot_stubs(40, 20, 16_000, Duration::from_millis(30)).await;
        let probe = Cmd::CheckKeys(vec!["zip:local:AdvancedLocks".into()]);
        let t = tokio::time::timeout(
            Duration::from_secs(60),
            timeline(&mut h, Some(probe), Duration::from_secs(55)),
        )
        .await
        .expect("startup settles");
        let list = t.t_list.expect("rows arrive");
        let ack = t.t_user_cmd.expect("user command answered");
        let done = t.t_scan_done.expect("enrichment settles");
        assert!(
            ack < done,
            "the user action must not wait for the startup chain: ack {ack:?} vs chain end {done:?}"
        );
        assert!(
            ack.as_secs_f64() < list.as_secs_f64() + 5.0,
            "the user action is answered promptly after it is sent: ack {ack:?}, list {list:?}"
        );
    }

    /// AF-PERF Phase 2 acceptance: cancellation. Stop mid-enrichment -> no
    /// further provider requests, and the store settles (the local list is
    /// intact, the header reports a settled state, not a failure).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stop_cancels_enrichment_and_leaves_the_list_intact() {
        use std::sync::atomic::Ordering;
        let (mut h, counts) = boot_stubs(40, 20, 16_000, Duration::from_millis(30)).await;
        // let enrichment get going, then Stop.
        let t0 = Instant::now();
        let mut settled = false;
        let mut saw_stop = false;
        while t0.elapsed() < Duration::from_secs(30) {
            tokio::select! {
                ev = h.ev_rx.recv() => {
                    let Some(ev) = ev else { break };
                    match ev {
                        Ev::EnrichProgress { .. } if !saw_stop => {
                            h.cmd_tx.send(Cmd::Stop).unwrap();
                            saw_stop = true;
                        }
                        Ev::EnrichDone { .. } if saw_stop => settled = true,
                        _ => {}
                    }
                }
            }
            if settled {
                break;
            }
        }
        assert!(saw_stop, "enrichment produced visible progress to stop");
        assert!(settled, "Stop settles the enrichment (EnrichDone)");
        // after Stop, no further requests are made
        tokio::time::sleep(Duration::from_millis(300)).await;
        let after: Vec<usize> = counts.iter().map(|c| c.load(Ordering::SeqCst)).collect();
        tokio::time::sleep(Duration::from_millis(400)).await;
        let later: Vec<usize> = counts.iter().map(|c| c.load(Ordering::SeqCst)).collect();
        assert_eq!(
            after, later,
            "no requests after Stop: {after:?} vs {later:?}"
        );
    }

    /// AF-FIX V-2 regression: enrichment of a first install (no hints yet)
    /// must PERSIST the `[hint]` sections it produces: `merge_hints` replaces
    /// cfg on the bootstrap insert, `save_state_full` -> `persist_cfg` writes
    /// the ini, and the next startup loads the bindings back. Red on the base
    /// tree: the bootstrap insert is never marked `changed`, cfg is not
    /// replaced, and the warm-start hint cache is written-then-lost.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn enrichment_persists_first_ever_hint_bindings() {
        let (mut h, _counts) = boot_stubs(8, 3, 4_096, Duration::from_millis(1)).await;
        let t0 = Instant::now();
        let mut enriched = false;
        while t0.elapsed() < Duration::from_secs(60) && !enriched {
            tokio::select! {
                ev = h.ev_rx.recv() => {
                    let Some(ev) = ev else { break };
                    if matches!(ev, Ev::EnrichDone { resolved: r, .. } if r > 0) {
                        enriched = true;
                    }
                }
            }
        }
        assert!(enriched, "enrichment settles with provider matches");
        // `EnrichDone` is sent AFTER `merge_hints` + `save_state_full`, so the
        // ini on disk already reflects what this session decided to remember.
        let path = AppConfig::config_path(&h.data_dir);
        let cfg = AppConfig::load(&path).expect("reload the ini the worker just saved");
        assert!(
            !cfg.hints.is_empty(),
            "AF-FIX V-2: first-ever hint bindings must persist to the ini \
             (bootstrap insert sets `changed`, cfg is replaced, `persist_cfg` writes)"
        );
        // The fixture's 8 folders are all claimed by the stub set (the
        // buckets follow `fixture::Claim`), so every folder is remembered -
        // bound to the provider that claimed it, with the scanned id.
        assert_eq!(
            cfg.hints.len(),
            8,
            "one `[hint <folder>]` section per scanned binding"
        );
        for (folder, hint) in &cfg.hints {
            assert_ne!(
                hint.provider,
                ProviderKind::Zip,
                "Zip pseudo-addons are not a remote source to hint"
            );
            assert_eq!(
                hint.external_id, *folder,
                "the saved binding is exactly what the scan produced (stub binds folder ids)"
            );
        }
    }

    /// AF-PR2A-1: boot the real worker against an EXISTING data dir (the ini
    /// on disk is the config: fresh, or warm from a previous run) and an
    /// EXISTING AddOns fixture, with the given provider set and online gate.
    /// `tmp` guards the fixture dirs (a multi-session test releases it).
    async fn boot_at(
        tmp: Option<tempfile::TempDir>,
        data_dir: std::path::PathBuf,
        addons_dir: std::path::PathBuf,
        offline: bool,
        providers: Vec<Arc<dyn addons_forever_core::types::Provider>>,
    ) -> Harness {
        // the ini on disk IS the session's config: a warm start loads the
        // `[hint]` cache and `[addon]` sections the previous session saved
        let mut cfg = AppConfig::load(&AppConfig::config_path(&data_dir)).expect("load ini");
        cfg.app.addons_dir = Some(addons_dir.display().to_string());
        cfg.app.auto_detect = false;
        cfg.app.flavor = Flavor::Forever;
        cfg.network.offline = offline;
        cfg.ui.scan_on_start = true;
        cfg.updates.check_on_startup = false;
        cfg.updates.auto_update = false;
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<Cmd>();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel::<Ev>();
        let worker_tx = cmd_tx.clone();
        let worker_data_dir = data_dir.clone();
        std::thread::Builder::new()
            .name("adoption-worker".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .expect("adoption runtime");
                rt.block_on(run_inner(
                    worker_tx,
                    &mut cmd_rx,
                    &ev_tx,
                    Arc::new(cfg),
                    worker_data_dir,
                    "adoption",
                    None,
                    providers,
                    None,
                    None,
                ));
            })
            .expect("spawn adoption worker");
        Harness {
            cmd_tx,
            ev_rx,
            data_dir,
            _tmp: tmp,
        }
    }

    /// AF-PR2A-1: the adoption boot - a FRESH config (no `[hint]` cache), an
    /// online gate, and a stub provider set whose claims model the real
    /// fallback (`perf::stubs`: TOC/fingerprint ids bind Curse/Tukui/WoWInterface/
    /// GitHub; name-only folders bind through the Hub per-folder search). The
    /// fixture is materialised once, so the harness sees exactly the folders
    /// the stubs claim.
    async fn boot_adoption(
        addons: usize,
        latency: Duration,
        offline: bool,
    ) -> (Harness, [Arc<std::sync::atomic::AtomicUsize>; 5]) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let data_dir = tmp.path().join("data");
        let addons_dir = tmp.path().join("AddOns");
        std::fs::create_dir_all(&data_dir).expect("data dir");
        let specs = fixture::write_addons_dir_opts(&addons_dir, addons, 11, 3, 4096);
        let (stubs, counts) = addons_forever_core::engine::perf::stubs(&specs, latency);
        let providers: Vec<Arc<dyn addons_forever_core::types::Provider>> = stubs
            .into_iter()
            .map(|s| Arc::new(s) as Arc<dyn addons_forever_core::types::Provider>)
            .collect();
        (
            boot_at(Some(tmp), data_dir, addons_dir, offline, providers).await,
            counts,
        )
    }

    /// Drive a booted worker to the settled enrichment and return
    /// (resolved, unresolved, the final rows).
    async fn settle_adoption(
        h: &mut Harness,
    ) -> (usize, usize, Vec<addons_forever_core::store::AddonState>) {
        let t0 = Instant::now();
        let mut resolved = 0usize;
        let mut unresolved = usize::MAX;
        let mut rows: Vec<addons_forever_core::store::AddonState> = Vec::new();
        let mut done = false;
        while t0.elapsed() < Duration::from_secs(60) && !done {
            tokio::select! {
                ev = h.ev_rx.recv() => {
                    let Some(ev) = ev else { break };
                    match ev {
                        Ev::StateFull { addons } => rows = addons,
                        Ev::StatePatch { .. } => {}
                        Ev::EnrichDone { resolved: r, unresolved: u } => {
                            resolved = r;
                            unresolved = u;
                            done = true;
                        }
                        _ => {}
                    }
                }
            }
        }
        assert!(done, "startup enrichment settles");
        // let the settle's ini save land
        tokio::time::sleep(Duration::from_millis(100)).await;
        (resolved, unresolved, rows)
    }

    /// AF-PR2A-1 (owner regression, red on base): a FRESH startup must ADOPT
    /// the existing addon set - every detected folder ends up with a source
    /// (fingerprint/TOC-id match, or the name-search fallback), exactly as
    /// before the AF-PERF scan split. A startup that lists rows and resolves
    /// none is the bug the owner reported.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fresh_startup_adopts_the_existing_addon_set() {
        let (mut h, _counts) = boot_adoption(25, Duration::from_millis(1), false).await;
        let (resolved, unresolved, rows) = settle_adoption(&mut h).await;
        let state = AppConfig::load(&AppConfig::config_path(&h.data_dir)).expect("reload ini");
        let managed = rows.iter().filter(|a| !a.is_local_pseudo()).count();
        assert_eq!(
            resolved,
            25,
            "fresh startup binds every folder (resolved {resolved}, unresolved \
             {unresolved}, rows {}, hints {:?})",
            rows.len(),
            state.hints.keys().collect::<Vec<_>>()
        );
        assert_eq!(managed, 25, "every row carries a source after adoption");
        assert_eq!(
            rows.len(),
            25,
            "one row per folder (the local pseudo row is superseded, not kept \
             beside the managed row)"
        );
        assert_eq!(
            state.hints.len(),
            25,
            "the adoption result is the hint cache (warm start reuses it)"
        );
    }

    /// AF-PR2A-1: the offline gate is unchanged - an offline fresh startup
    /// makes ZERO provider requests and every folder stays a source-less
    /// `zip:local` row.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn offline_startup_refuses_to_bind() {
        use std::sync::atomic::Ordering;
        let (mut h, counts) = boot_adoption(25, Duration::from_millis(1), true).await;
        let (resolved, _unresolved, rows) = settle_adoption(&mut h).await;
        let state = AppConfig::load(&AppConfig::config_path(&h.data_dir)).expect("reload ini");
        assert_eq!(resolved, 0, "offline binds nothing");
        assert_eq!(rows.len(), 25, "the local list is final");
        assert!(
            rows.iter().all(|a| a.is_local_pseudo()),
            "offline: every row stays a source-less local pseudo-addon"
        );
        assert!(state.hints.is_empty(), "offline writes no hint bindings");
        let total: usize = counts.iter().map(|c| c.load(Ordering::SeqCst)).sum();
        assert_eq!(total, 0, "offline makes zero provider requests");
    }

    /// AF-PR2A-1: the perf property of the `[hint]` cache - a warm startup
    /// (the adoption of the first run persisted the bindings) resolves every
    /// folder locally: the provider walk receives NO folders, so the per-folder
    /// name searches stay at ZERO (the Hub search pattern is `1 request per
    /// folder`; the shipped AF-PERF-c patterns charge each provider's fixed
    /// scan call, 8 requests total at an empty walk, none of them a search).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn warm_startup_reuses_the_hint_cache_with_zero_requests() {
        use std::sync::atomic::Ordering;
        let tmp = tempfile::tempdir().expect("tempdir");
        let data_dir = tmp.path().join("data");
        let addons_dir = tmp.path().join("AddOns");
        std::fs::create_dir_all(&data_dir).expect("data dir");
        let specs = fixture::write_addons_dir_opts(&addons_dir, 25, 11, 3, 4096);
        // session 1: the fresh adoption (the binding result persists as hints)
        let (stubs, _counts1) = addons_forever_core::engine::perf::stubs_pattern(
            &specs,
            Duration::from_millis(1),
            false,
        );
        let providers: Vec<Arc<dyn addons_forever_core::types::Provider>> = stubs
            .into_iter()
            .map(|s| Arc::new(s) as Arc<dyn addons_forever_core::types::Provider>)
            .collect();
        let mut h = boot_at(None, data_dir.clone(), addons_dir.clone(), false, providers).await;
        let (resolved1, _, _) = settle_adoption(&mut h).await;
        assert_eq!(resolved1, 25, "session 1 adopts the set");
        // session 2: the same ini (hints + rows loaded), a fresh stub set
        let (stubs, counts2) = addons_forever_core::engine::perf::stubs_pattern(
            &specs,
            Duration::from_millis(1),
            false,
        );
        let providers: Vec<Arc<dyn addons_forever_core::types::Provider>> = stubs
            .into_iter()
            .map(|s| Arc::new(s) as Arc<dyn addons_forever_core::types::Provider>)
            .collect();
        let mut h2 = boot_at(Some(tmp), data_dir, addons_dir, false, providers).await;
        let (resolved2, _, rows2) = settle_adoption(&mut h2).await;
        let per: Vec<usize> = counts2.iter().map(|c| c.load(Ordering::SeqCst)).collect();
        let total: usize = per.iter().sum();
        assert_eq!(resolved2, 25, "warm startup binds every folder from hints");
        assert!(
            rows2.iter().all(|a| !a.is_local_pseudo()),
            "warm rows keep their sources"
        );
        // the walk receives no folders (every binding is a local hint): the
        // per-folder Hub search is exactly zero, and each provider pays only
        // its fixed empty-walk pattern (curse 2+1, tukui 1, mmoui 1, github 3).
        assert_eq!(per[4], 0, "warm startup: zero Hub name searches");
        assert_eq!(
            total, 8,
            "warm walk = the fixed provider-call pattern: {per:?}"
        );
    }

    /// AF-PR2A-1: no false bindings - a folder no provider claims (and no
    /// `[hint]` remembers) stays a source-less `zip:local` row; the folders the
    /// providers do claim are bound.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unmatched_folder_stays_unmanaged() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let data_dir = tmp.path().join("data");
        let addons_dir = tmp.path().join("AddOns");
        std::fs::create_dir_all(&data_dir).expect("data dir");
        let specs = fixture::write_addons_dir_opts(&addons_dir, 25, 11, 3, 4096);
        // the stub set claims only the first 20 fixture folders
        let (stubs, _counts) =
            addons_forever_core::engine::perf::stubs(&specs[..20], Duration::from_millis(1));
        let providers: Vec<Arc<dyn addons_forever_core::types::Provider>> = stubs
            .into_iter()
            .map(|s| Arc::new(s) as Arc<dyn addons_forever_core::types::Provider>)
            .collect();
        let mut h = boot_at(Some(tmp), data_dir, addons_dir, false, providers).await;
        let (resolved, _unresolved, rows) = settle_adoption(&mut h).await;
        let state = AppConfig::load(&AppConfig::config_path(&h.data_dir)).expect("reload ini");
        assert_eq!(resolved, 20, "the claimed folders bind");
        let local: Vec<&String> = rows
            .iter()
            .filter(|a| a.is_local_pseudo())
            .map(|a| &a.external_id)
            .collect();
        assert_eq!(local.len(), 5, "the 5 unclaimed folders stay local");
        let names: Vec<&str> = specs[20..].iter().map(|s| s.folder.as_str()).collect();
        for name in names {
            assert!(
                local
                    .iter()
                    .any(|id| id.as_str() == format!("local:{name}")),
                "{name} stays a source-less zip:local row"
            );
        }
        assert_eq!(state.hints.len(), 20, "no hint is written for a local row");
    }

    /// The startup timeline table (offline). Baseline for AF-PERF.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "AF-PERF profiling measurement: --ignored --nocapture"]
    async fn profile_worker_startup_timeline() {
        println!("\nAF-PERF worker startup timeline (offline, zero requests)\n");
        println!(
            "{:>7} {:>10} {:>12} {:>12}",
            "addons", "rows @", "first rows", "chain done"
        );
        for (n, files, bytes) in [
            (25usize, 6usize, 8_000usize),
            (100, 20, 16_000),
            (300, 20, 16_000),
        ] {
            let mut h = boot(n, files, bytes, true).await;
            let t = timeline(&mut h, None, Duration::from_secs(180)).await;
            println!(
                "{:>7} {:>10} {:>12.1?} {:>12.1?}",
                n,
                t.rows_at_list,
                t.t_list.unwrap_or_default(),
                t.total()
            );
            assert!(t.t_list.is_some(), "fixture {n}: no rows");
        }
    }

    /// The startup timeline with enrichment enabled (online). Providers are
    /// unreachable in the sandbox, so the enrichment stage fails fast; the point
    /// is the ORDER: the local walk commits the list, then enrichment runs.
    /// This is the shape that turns a 466 s online chain (241 ms local walk +
    /// provider scan + check, modelled by `perf::profile_startup`) into a list
    /// at the local-walk time.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "AF-PERF profiling measurement (online enrichment): --ignored --nocapture"]
    async fn profile_worker_startup_timeline_online() {
        println!("\nAF-PERF worker startup timeline (online enrichment, unreachable providers)\n");
        println!(
            "{:>7} {:>10} {:>12} {:>12}  rows are local",
            "addons", "rows @", "first rows", "scan done"
        );
        for (n, files, bytes) in [(25usize, 6usize, 8_000usize), (100, 20, 16_000)] {
            let mut h = boot_with(n, files, bytes, true, false).await;
            let t = timeline(&mut h, None, Duration::from_secs(60)).await;
            let list = t.t_list.expect("rows arrive");
            let done = t.t_scan_done.expect("scan settles");
            println!(
                "{:>7} {:>10} {:>12.1?} {:>12.1?}  {} (list before enrichment: {list:?} < {done:?})",
                n,
                t.rows_at_list,
                list,
                done,
                t.rows_at_list == n,
            );
            assert!(
                list < done,
                "list renders before enrichment settles: {list:?} vs {done:?}"
            );
        }
    }
}

/// AF-P3-c spec 7: the frame-budget rig (AF-PERF style: headless, offline,
/// deterministic, CI-runnable; prints the measured table like `perf.rs`).
///
/// Drives the REAL worker -> app event path on the 300-addon AF-PERF fixture
/// and measures the event storm (N mutations + M frames):
///
/// * rows transferred per mutation (the change-set model vs the full-snapshot
///   model it replaced - the legacy model is reproduced verbatim as the
///   measurement baseline, the same rig style as the AF-PERF before/after),
/// * key computations per sort (counting key fn - the `perf.rs` request-count
///   model applied to the sort),
/// * frame-path wall time (the exact app-side functions the render calls:
///   `apply_state_patch` + `filter_addons` + cached-key display sort, vs the
///   baseline clone-everything path).
#[cfg(test)]
mod p3c_frame_budget {
    use std::collections::HashSet;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use tokio::sync::mpsc;

    use addons_forever_core::config::AppConfig;
    use addons_forever_core::fixture;
    use addons_forever_core::flavor::Flavor;
    use addons_forever_core::store::AddonState;

    use super::{
        clipboard_read_with_retry, clipboard_write_with_retry, run_inner, ClipboardDriver, Cmd,
        DialogDriver, DialogOutcome, DialogPurpose, Ev, CLIPBOARD_ATTEMPTS, CLIPBOARD_RETRY_MS,
    };
    use crate::app::{apply_state_patch, filter_addons, AppGui};

    const N_ADDONS: usize = 300;
    const N_MUTATIONS: usize = 50;
    const N_FRAMES: usize = 300;

    struct Rig {
        cmd_tx: mpsc::UnboundedSender<Cmd>,
        ev_rx: mpsc::UnboundedReceiver<Ev>,
        _tmp: tempfile::TempDir,
    }

    /// Boot the real worker on the fixture, offline gate ON (zero sockets).
    async fn boot_with(
        addons: usize,
        dialogs: Option<Arc<dyn DialogDriver>>,
        clipboards: Option<Arc<dyn ClipboardDriver>>,
    ) -> Rig {
        let tmp = tempfile::tempdir().expect("tempdir");
        let data_dir = tmp.path().join("data");
        let addons_dir = tmp.path().join("AddOns");
        std::fs::create_dir_all(&data_dir).expect("data dir");
        fixture::write_addons_dir_opts(&addons_dir, addons, 11, 3, 4_000);
        let mut cfg = AppConfig::default();
        cfg.app.addons_dir = Some(addons_dir.display().to_string());
        cfg.app.auto_detect = false;
        cfg.app.flavor = Flavor::Forever;
        cfg.network.offline = true;
        cfg.ui.scan_on_start = true;
        cfg.updates.check_on_startup = false;
        cfg.updates.auto_update = false;
        cfg.save(&AppConfig::config_path(&data_dir))
            .expect("save ini");
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<Cmd>();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel::<Ev>();
        let parent = data_dir.clone();
        let worker_tx = cmd_tx.clone();
        std::thread::Builder::new()
            .name("p3c-rig".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .expect("rig runtime");
                rt.block_on(run_inner(
                    worker_tx,
                    &mut cmd_rx,
                    &ev_tx,
                    Arc::new(cfg),
                    parent,
                    "p3c",
                    None,
                    Vec::new(),
                    dialogs,
                    clipboards,
                ));
            })
            .expect("spawn rig worker");
        Rig {
            cmd_tx,
            ev_rx,
            _tmp: tmp,
        }
    }

    /// Drain until the startup chain settles (offline: local-walk full sync,
    /// then the settled EnrichDone). Returns the first full sync carrying the
    /// fixture rows (the "connect" snapshot the GUI renders from).
    async fn settle(rig: &mut Rig) -> Vec<AddonState> {
        let mut full = Vec::new();
        let deadline = tokio::time::sleep(Duration::from_secs(60));
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                _ = &mut deadline => panic!("startup chain did not settle in 60s"),
                ev = rig.ev_rx.recv() => {
                    match ev.expect("worker alive") {
                        Ev::StateFull { addons } => full = addons,
                        Ev::EnrichDone { .. } => return full,
                        _ => {}
                    }
                }
            }
        }
    }

    /// The next STATE event (patch or full), skipping progress/log noise.
    async fn next_state(rig: &mut Rig, at_most: Duration) -> Ev {
        let deadline = tokio::time::sleep(Duration::from_secs(30));
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                _ = &mut deadline => panic!("no state event within {at_most:?} (and the stream stayed non-state)"),
                ev = rig.ev_rx.recv() => {
                    if let ev @ (Ev::StatePatch { .. } | Ev::StateFull { .. }) =
                        ev.expect("worker alive")
                    {
                        return ev;
                    }
                }
            }
        }
    }

    /// The next `Ev::DialogResult`, skipping the startup stream.
    async fn next_dialog(rig: &mut Rig) -> (DialogPurpose, DialogOutcome) {
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                if let Ev::DialogResult { purpose, outcome } =
                    rig.ev_rx.recv().await.expect("worker alive")
                {
                    return (purpose, outcome);
                }
            }
        })
        .await
        .expect("dialog result")
    }

    /// The next `Ev::ClipboardText`, skipping the startup stream.
    async fn next_clip(rig: &mut Rig) -> (super::ClipboardTarget, Result<String, String>) {
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                if let Ev::ClipboardText { target, result } =
                    rig.ev_rx.recv().await.expect("worker alive")
                {
                    return (target, result);
                }
            }
        })
        .await
        .expect("clipboard result")
    }

    /// A realistic ENRICHED row payload: the AF-PERF fixture store after the
    /// provider pass carries per-addon remote metadata (the `perf.rs` stubs
    /// serve ~20 files per addon). This is the payload the baseline deep
    /// clones on EVERY event and EVERY frame - the measurement object of
    /// the brief ("full Vec<AddonState> deep-clone per event AND per frame").
    fn warmen(rows: &mut [AddonState]) {
        use addons_forever_core::types::{Channel, ProviderKind, RemoteFile, RemoteMeta};
        for (i, a) in rows.iter_mut().enumerate() {
            let files = (0..12)
                .map(|f| RemoteFile {
                    file_id: format!("{i}-{f}"),
                    version: format!("1.{}.{f}", i % 9),
                    channel: Channel::Stable,
                    file_name: format!("{}-{}.zip", a.name, f),
                    url: format!("https://example.invalid/{i}/{f}/download"),
                    headers: Default::default(),
                    flavors: vec![],
                    flavor_meta: true,
                    date: Some(1_700_000_000 + f as i64),
                    size: Some(100_000 + f as u64),
                    md5: Some(format!("{:032x}", i * 31 + f)),
                    sha1: Some(format!("{:040x}", i * 37 + f)),
                    changelog_url: Some(format!("https://example.invalid/{i}/changelog/{f}")),
                })
                .collect();
            a.cached_remote = Some(RemoteMeta {
                provider: ProviderKind::Curse,
                external_id: a.external_id.clone(),
                name: a.name.clone(),
                author: Some("author".into()),
                site_url: Some(format!("https://example.invalid/{i}")),
                repo_url: None,
                description: Some("x".repeat(120)),
                icon_url: None,
                downloads: Some(10_000 + i as i64),
                updated_at: Some(1_700_000_000),
                files,
            });
        }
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

    fn set_flags(key: &str, ignored: bool) -> Cmd {
        Cmd::SetFlags {
            key: key.to_string(),
            auto: None,
            ignored: Some(ignored),
            channel: None,
        }
    }

    /// AF-P3-c spec 7(a): ONE mutation = a patch of len 1, not a snapshot of
    /// 300. Also: the startup seed/reload IS the full sync, uninstall is a
    /// remove-only patch.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn one_mutation_emits_a_one_row_patch_not_a_300_row_snapshot() {
        let mut rig = boot_with(N_ADDONS, None, None).await;
        let full = settle(&mut rig).await;
        assert_eq!(full.len(), N_ADDONS, "the connect sync carries the store");
        let key = "zip:local:AdvancedLocks".to_string();
        rig.cmd_tx.send(set_flags(&key, true)).expect("send");
        match next_state(&mut rig, Duration::from_secs(15)).await {
            Ev::StatePatch { upsert, remove } => {
                assert_eq!(upsert.len(), 1, "one row touched, not {N_ADDONS}");
                assert!(remove.is_empty());
                assert_eq!(upsert[0].key, key);
                assert!(upsert[0].ignored, "the patch carries the new value");
            }
            other => panic!("expected a one-row patch, got {other:?}"),
        }
        // Uninstall: a remove-only patch (upsert is empty).
        rig.cmd_tx.send(Cmd::Uninstall(key.clone())).expect("send");
        match next_state(&mut rig, Duration::from_secs(15)).await {
            Ev::StatePatch { upsert, remove } => {
                assert!(upsert.is_empty());
                assert_eq!(remove, vec![key], "exactly the removed key");
            }
            other => panic!("expected a remove patch, got {other:?}"),
        }
    }

    /// AF-P3-c spec 1/6: the dialog seam end-to-end through the real command
    /// loop. The fake picker returns a canned path (the real code calls
    /// `rfd` - `RfdDialogs::pick`, worker.rs); the UI thread is never
    /// involved. SaveLog writes the file on the SAME blocking task (spec 6).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dialog_seam_returns_the_picked_path_off_the_ui_thread() {
        struct FakeDialogs {
            path: Option<PathBuf>,
            seen: Mutex<Vec<DialogPurpose>>,
        }
        impl DialogDriver for FakeDialogs {
            fn pick(&self, purpose: &DialogPurpose) -> Option<PathBuf> {
                self.seen.lock().unwrap().push(purpose.clone());
                self.path.clone()
            }
        }
        let picked = PathBuf::from("/picked/AddOns");
        let mut rig = boot_with(
            1,
            Some(Arc::new(FakeDialogs {
                path: Some(picked.clone()),
                seen: Mutex::new(Vec::new()),
            })),
            None,
        )
        .await;
        rig.cmd_tx
            .send(Cmd::Dialog {
                purpose: DialogPurpose::BrowseAddonsDir,
            })
            .expect("send");
        let (purpose, outcome) = next_dialog(&mut rig).await;
        assert_eq!(purpose, DialogPurpose::BrowseAddonsDir);
        assert_eq!(
            outcome,
            DialogOutcome::Picked(picked),
            "the canned path, off-thread"
        );

        // Spec 6: the save-log write runs on the dialog's blocking task.
        let dir = tempfile::tempdir().expect("log dir");
        let target = dir.path().join("addons-forever-log.txt");
        std::fs::create_dir_all(&target).ok();
        let target = dir.path().join("logs").join("log.txt");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        let mut rig = boot_with(
            1,
            Some(Arc::new(FakeDialogs {
                path: Some(target.clone()),
                seen: Mutex::new(Vec::new()),
            })),
            None,
        )
        .await;
        rig.cmd_tx
            .send(Cmd::Dialog {
                purpose: DialogPurpose::SaveLog {
                    text: "line one\nline two".into(),
                },
            })
            .expect("send");
        let (purpose, outcome) = next_dialog(&mut rig).await;
        assert!(matches!(purpose, DialogPurpose::SaveLog { .. }));
        assert_eq!(outcome, DialogOutcome::Wrote(target.clone()));
        assert_eq!(
            std::fs::read_to_string(&target).expect("written"),
            "line one\nline two"
        );

        // Cancel -> DialogResult::Cancelled (the button simply re-arms).
        let mut rig = boot_with(
            1,
            Some(Arc::new(FakeDialogs {
                path: None,
                seen: Mutex::new(Vec::new()),
            })),
            None,
        )
        .await;
        rig.cmd_tx
            .send(Cmd::Dialog {
                purpose: DialogPurpose::ExportAddons,
            })
            .expect("send");
        let (_purpose, outcome) = next_dialog(&mut rig).await;
        assert_eq!(outcome, DialogOutcome::Cancelled);
    }

    /// AF-P3-c spec 2: the retry budget as a clock-free pure function: the
    /// test drives a counting fake driver + a recording pause - it asserts
    /// the RETRY SHAPE (attempts, pauses) without any real clock. The
    /// production loop calls this with a real sleep on a BLOCKING TASK
    /// (worker.rs `Cmd::ClipboardRead`), so no sleep ever runs on the UI
    /// thread - the baseline `clipboard_text()` (tabs.rs, chain tip) did.
    #[test]
    fn clipboard_retry_budget_is_pure_and_clock_free() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct Flaky {
            fails: usize,
            reads: AtomicUsize,
        }
        impl ClipboardDriver for Flaky {
            fn try_read(&self) -> Result<String, String> {
                let n = self.reads.fetch_add(1, Ordering::SeqCst);
                if n < self.fails {
                    Err(format!("held #{n}"))
                } else {
                    Ok("text".into())
                }
            }
            fn try_write(&self, _text: &str) -> Result<(), String> {
                Ok(())
            }
        }
        // fails 3x, succeeds on the 4th try
        let d = Flaky {
            fails: 3,
            reads: AtomicUsize::new(0),
        };
        let mut pauses: Vec<Duration> = Vec::new();
        let r = clipboard_read_with_retry(&d, CLIPBOARD_ATTEMPTS, |p| pauses.push(p));
        assert_eq!(r.as_deref(), Ok("text"));
        assert_eq!(d.reads.load(Ordering::SeqCst), 4, "3 retries + the success");
        assert_eq!(pauses.len(), 3, "a pause between the failed attempts");
        assert!(pauses
            .iter()
            .all(|p| *p == Duration::from_millis(CLIPBOARD_RETRY_MS)));
        // exhausted budget: the LAST error is reported (the old behavior)
        let d = Flaky {
            fails: 99,
            reads: AtomicUsize::new(0),
        };
        let mut pauses: Vec<Duration> = Vec::new();
        let r = clipboard_read_with_retry(&d, CLIPBOARD_ATTEMPTS, |p| pauses.push(p));
        assert_eq!(r, Err("held #11".into()));
        assert_eq!(
            d.reads.load(Ordering::SeqCst),
            CLIPBOARD_ATTEMPTS,
            "the 12-try budget"
        );
        assert_eq!(
            pauses.len(),
            CLIPBOARD_ATTEMPTS - 1,
            "no sleep after the last try"
        );
    }

    /// AF-P3-c spec 2: the async clipboard round-trip through the real
    /// command loop (fake driver, zero sleeps in the test path).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn clipboard_read_round_trips_through_the_command_loop() {
        use super::ClipboardTarget;
        struct FakeClipboard;
        impl ClipboardDriver for FakeClipboard {
            fn try_read(&self) -> Result<String, String> {
                Ok("  https://github.com/a/b  ".into())
            }
            fn try_write(&self, _text: &str) -> Result<(), String> {
                Ok(())
            }
        }
        let mut rig = boot_with(1, None, Some(Arc::new(FakeClipboard))).await;
        rig.cmd_tx
            .send(Cmd::ClipboardRead {
                target: ClipboardTarget::SettingsDir,
            })
            .expect("send");
        let (target, result) = next_clip(&mut rig).await;
        assert_eq!(target, ClipboardTarget::SettingsDir);
        assert_eq!(result.as_deref(), Ok("  https://github.com/a/b  "));
    }

    /// AF-PR3C (item 3): the PASTE BRIDGE target rides the same fresh-handle
    /// seam read (retry budget, the ARC-99 driver) - the paste gesture is
    /// answered by the OS clipboard FIRST, on the worker, off the UI thread.
    #[tokio::test]
    async fn the_paste_bridge_reads_the_os_through_the_seam() {
        use super::ClipboardTarget;
        use std::sync::atomic::AtomicUsize;
        use std::sync::atomic::Ordering::SeqCst;
        struct Counted {
            reads: AtomicUsize,
        }
        impl ClipboardDriver for Counted {
            fn try_read(&self) -> Result<String, String> {
                self.reads.fetch_add(1, SeqCst);
                Ok("external text".into())
            }
            fn try_write(&self, _text: &str) -> Result<(), String> {
                Ok(())
            }
        }
        let clip = Arc::new(Counted {
            reads: AtomicUsize::new(0),
        });
        let mut rig = boot_with(1, None, Some(clip.clone())).await;
        rig.cmd_tx
            .send(Cmd::ClipboardRead {
                target: ClipboardTarget::Bridge,
            })
            .expect("send");
        let (target, result) = next_clip(&mut rig).await;
        assert_eq!(target, ClipboardTarget::Bridge);
        assert_eq!(result.as_deref(), Ok("external text"));
        assert!(clip.reads.load(SeqCst) >= 1, "the OS read ran");
    }

    /// AF-PR3A (review point 4): the write retry budget, clock-free (the read
    /// gate's sibling): a transiently locked clipboard recovers within the
    /// budget; an exhausted budget reports the LAST error (never swallowed).
    #[test]
    fn clipboard_write_retry_budget_recovers_and_reports() {
        use std::sync::atomic::AtomicUsize;
        use std::sync::atomic::Ordering::SeqCst;
        struct FlakyWrite {
            fails: usize,
            writes: AtomicUsize,
            seen: std::sync::Mutex<Vec<String>>,
        }
        impl ClipboardDriver for FlakyWrite {
            fn try_read(&self) -> Result<String, String> {
                Err("not used".into())
            }
            fn try_write(&self, text: &str) -> Result<(), String> {
                let n = self.writes.fetch_add(1, SeqCst);
                self.seen.lock().unwrap().push(text.to_string());
                if n < self.fails {
                    Err(format!("held #{n}"))
                } else {
                    Ok(())
                }
            }
        }
        // fails 3x, succeeds on the 4th try (the Windows "momentarily
        // occupied" recovery - the silent-no-op class)
        let d = FlakyWrite {
            fails: 3,
            writes: AtomicUsize::new(0),
            seen: std::sync::Mutex::new(Vec::new()),
        };
        let mut pauses: Vec<Duration> = Vec::new();
        let r = clipboard_write_with_retry(&d, "log lines", CLIPBOARD_ATTEMPTS, |p| pauses.push(p));
        assert_eq!(r, Ok(()));
        assert_eq!(d.writes.load(SeqCst), 4, "3 retries + the success");
        assert_eq!(pauses.len(), 3, "a pause between the failed attempts");
        assert!(pauses
            .iter()
            .all(|p| *p == Duration::from_millis(CLIPBOARD_RETRY_MS)));
        assert_eq!(
            *d.seen.lock().unwrap(),
            vec!["log lines"; 4],
            "every attempt carries the full text"
        );
        // exhausted budget: the LAST error is returned for the UI to surface
        let d = FlakyWrite {
            fails: 99,
            writes: AtomicUsize::new(0),
            seen: std::sync::Mutex::new(Vec::new()),
        };
        let mut pauses: Vec<Duration> = Vec::new();
        let r = clipboard_write_with_retry(&d, "x", CLIPBOARD_ATTEMPTS, |p| pauses.push(p));
        assert_eq!(r, Err("held #11".into()));
        assert_eq!(d.writes.load(SeqCst), CLIPBOARD_ATTEMPTS);
        assert_eq!(
            pauses.len(),
            CLIPBOARD_ATTEMPTS - 1,
            "no sleep after the last try"
        );
    }

    /// AF-PR3A (review point 4): the copy-log smoke - a `Cmd::ClipboardWrite`
    /// round-trips through the REAL command loop (fake driver): the text
    /// reaches the clipboard seam and the feedback rides the result back to
    /// the UI. On Windows this is the path that replaces the silent no-op.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn copy_log_smoke_writes_through_the_command_loop() {
        use super::CopyFeedback;
        use std::sync::atomic::AtomicUsize;
        use std::sync::atomic::Ordering::SeqCst;
        struct RecordingClipboard {
            writes: AtomicUsize,
            last: std::sync::Mutex<String>,
        }
        impl ClipboardDriver for RecordingClipboard {
            fn try_read(&self) -> Result<String, String> {
                Err("not used".into())
            }
            fn try_write(&self, text: &str) -> Result<(), String> {
                self.writes.fetch_add(1, SeqCst);
                *self.last.lock().unwrap() = text.to_string();
                Ok(())
            }
        }
        let clip = Arc::new(RecordingClipboard {
            writes: AtomicUsize::new(0),
            last: std::sync::Mutex::new(String::new()),
        });
        let mut rig = boot_with(1, None, Some(clip.clone())).await;
        let text = "scan done (1 addons)\nlog copied test line".to_string();
        rig.cmd_tx
            .send(Cmd::ClipboardWrite {
                text: text.clone(),
                feedback: CopyFeedback::PushLog("log copied to clipboard (2 lines)".into()),
            })
            .expect("send");
        let (feedback, result) = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                if let Ev::ClipboardWritten { feedback, result } =
                    rig.ev_rx.recv().await.expect("worker alive")
                {
                    return (feedback, result);
                }
            }
        })
        .await
        .expect("clipboard write result");
        assert_eq!(result, Ok(()), "the copy must not be a silent no-op");
        assert_eq!(
            feedback,
            CopyFeedback::PushLog("log copied to clipboard (2 lines)".into())
        );
        assert_eq!(clip.writes.load(SeqCst), 1);
        assert_eq!(*clip.last.lock().unwrap(), text, "the full text arrives");
        // and a failing clipboard reports (never swallows) through the loop
        struct Held;
        impl ClipboardDriver for Held {
            fn try_read(&self) -> Result<String, String> {
                Err("n/a".into())
            }
            fn try_write(&self, _text: &str) -> Result<(), String> {
                Err("clipboard occupied".into())
            }
        }
        let mut rig2 = boot_with(1, None, Some(Arc::new(Held))).await;
        rig2.cmd_tx
            .send(Cmd::ClipboardWrite {
                text: "trace".into(),
                feedback: CopyFeedback::Toast("copied to clipboard".into()),
            })
            .expect("send");
        let (feedback, result) = tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                if let Ev::ClipboardWritten { feedback, result } =
                    rig2.ev_rx.recv().await.expect("worker alive")
                {
                    return (feedback, result);
                }
            }
        })
        .await
        .expect("clipboard write result");
        assert_eq!(
            result,
            Err("clipboard occupied".into()),
            "surfaced, not swallowed"
        );
        assert_eq!(feedback, CopyFeedback::Toast("copied to clipboard".into()));
    }

    /// The BASELINE event emission (chain tip worker.rs:425-431): the FULL
    /// `Vec<AddonState>` deep clone per mutation - the rig's "before" model.
    fn legacy_event_snapshot(rows: &[AddonState]) -> Vec<AddonState> {
        rows.to_vec()
    }

    /// The BASELINE frame path, end to end, exactly as the brief measured
    /// it on the chain tip: (1) `addons_filtered` (app.rs:1377-1391)
    /// DEEP-CLONES every VISIBLE row (`collect` + `.cloned()`), (2) the sort
    /// comparator (`sort_addons`, tabs.rs:55-88) re-lowercases BOTH names
    /// per comparison (the `versionish()` parse for the version columns),
    /// (3) the table row loop (tabs.rs:355/366 `rows[row.index()].clone()`)
    /// deep-clones EVERY VISIBLE ROW AGAIN per frame. `ops` counts the
    /// per-comparison key work (the request-count model).
    fn legacy_filtered_sorted(rows: &[AddonState], ops: &mut usize) -> Vec<AddonState> {
        let mut rows: Vec<AddonState> = rows.to_vec();
        rows.sort_by(|a, b| {
            *ops += 2;
            a.name.to_lowercase().cmp(&b.name.to_lowercase())
        });
        // the per-visible-row clone in the row loop (the brief's third clone)
        let mut painted = Vec::with_capacity(rows.len());
        for r in &rows {
            painted.push(r.clone());
        }
        painted
    }

    /// The BASELINE per-event handler (chain tip app.rs:798-805): replace the
    /// vec with the snapshot, then `sort_by` with the LINEAR
    /// `updates.contains` scan + `to_lowercase` per side per COMPARISON -
    /// the O(n^2 log n) the brief names. `ops` counts the scans.
    fn legacy_event_apply(
        store: &mut Vec<AddonState>,
        snapshot: Vec<AddonState>,
        updates: &[String],
        ops: &mut usize,
    ) {
        let mut rows = snapshot;
        rows.sort_by(|a, b| {
            *ops += 2;
            let pa = !updates.contains(&a.key);
            let pb = !updates.contains(&b.key);
            pb.cmp(&pa)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        *store = rows;
    }

    /// AF-P3-c spec 7: the measured event-storm table + the count invariants.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn frame_budget_event_storm() {
        let mut rig = boot_with(N_ADDONS, None, None).await;
        let mut rows = settle(&mut rig).await;
        assert_eq!(rows.len(), N_ADDONS, "300-addon fixture");
        warmen(&mut rows); // the enriched store shape the brief measured

        // Deterministic update set (the badge set rendered by the sort).
        let updates: HashSet<String> = (0..60)
            .map(|i| format!("zip:local:{}", fixture::addon_name(i * 3)))
            .collect();
        let updates_ordered: Vec<String> = updates.iter().cloned().collect();

        // ---- count model: key work per full sort of the store (shuffled
        // input - the n log n case) ----
        // NEW: sort_by_cached_key computes the key EXACTLY once per row.
        let mut new_keys = 0usize;
        {
            let mut store = rows.clone();
            shuffle(&mut store, 20261211);
            AppGui::sort_for_display_by_key(&mut store, |a| {
                new_keys += 1;
                crate::app::display_sort_key(a, &updates)
            });
        }
        // LEGACY: the per-comparison model (the `ops` the old code paid).
        let mut legacy_ops = 0usize;
        {
            let mut store = rows.clone();
            shuffle(&mut store, 20261211);
            legacy_filtered_sorted(&store, &mut legacy_ops);
        }
        assert!(
            legacy_ops > 4 * N_ADDONS,
            "the old sort pays versionish() per COMPARISON (n log n): {legacy_ops}"
        );

        // ---- the storm: N mutations + M frames, same data, both models ----
        // NEW: the real worker -> patch stream -> app store -> borrowed frame.
        let t_new = Instant::now();
        let mut store = rows.clone();
        let mut new_rows_transferred = 0usize;
        let mut patches_seen = 0usize;
        for i in 0..N_MUTATIONS {
            let key = format!("zip:local:{}", fixture::addon_name(i));
            rig.cmd_tx.send(set_flags(&key, i % 2 == 0)).expect("send");
        }
        while patches_seen < N_MUTATIONS {
            match tokio::time::timeout(Duration::from_secs(30), rig.ev_rx.recv())
                .await
                .expect("patch stream")
                .expect("worker alive")
            {
                Ev::StatePatch { upsert, remove } => {
                    new_rows_transferred += upsert.len() + remove.len();
                    apply_state_patch(&mut store, upsert, remove);
                    patches_seen += 1;
                }
                Ev::StateFull { addons } => store = addons,
                _ => {}
            }
        }
        let mutations_new = t_new.elapsed();
        let mut new_frame_wall = Duration::ZERO;
        let mut new_sink = 0usize;
        for f in 0..N_FRAMES {
            store.rotate_left(f % 7 + 1); // deterministic non-run input
            let t = Instant::now();
            let visible = filter_addons(&store, "", 2, true); // borrowed + cached key
            new_sink += visible.len();
            AppGui::sort_for_display(&mut store, &updates);
            new_frame_wall += t.elapsed();
        }
        let new_total = mutations_new + new_frame_wall;

        // LEGACY: full snapshot + O(n^2 log n) event sort per mutation,
        // clone-and-reparse per frame (the measured "before").
        let mut legacy_rows_transferred = 0usize;
        let t_legacy = Instant::now();
        let mut legacy_event_ops = 0usize;
        {
            let mut legacy_store = rows.clone();
            for i in 0..N_MUTATIONS {
                // the old `Ev::State` cycle: worker clones the store, the UI
                // replaces + sorts on the UI thread (the modelled round trip
                // is the AF-PERF rig style: worker wall is the real one).
                let snap = legacy_event_snapshot(&legacy_store);
                legacy_rows_transferred += snap.len();
                legacy_event_apply(
                    &mut legacy_store,
                    snap,
                    &updates_ordered,
                    &mut legacy_event_ops,
                );
                let _ = i;
            }
        }
        let mutations_legacy = t_legacy.elapsed();
        let mut legacy_frame_wall = Duration::ZERO;
        let mut legacy_sink = 0usize;
        {
            let mut ls = rows;
            let mut frame_ops = 0usize;
            for f in 0..N_FRAMES {
                ls.rotate_left(f % 7 + 1);
                let t = Instant::now();
                let rendered = legacy_filtered_sorted(&ls, &mut frame_ops);
                legacy_sink += rendered.len();
                ls = rendered;
                legacy_frame_wall += t.elapsed();
            }
            assert!(frame_ops >= legacy_ops, "the frames did the counted work");
        }

        let rows_per_mutation_new = new_rows_transferred / N_MUTATIONS.max(1);
        let rows_per_mutation_legacy = legacy_rows_transferred / N_MUTATIONS;

        println!("\nAF-P3-c frame budget ({N_ADDONS} addons, {N_MUTATIONS} mutations, {N_FRAMES} frames, offline, zero sockets, debug profile)\n");
        println!(
            "{:<46} {:>20} {:>14}",
            "metric", "legacy (chain tip)", "AF-P3-c"
        );
        println!(
            "{:<46} {:>20} {:>14}",
            "rows transferred per mutation event", rows_per_mutation_legacy, rows_per_mutation_new
        );
        println!(
            "{:<46} {:>20} {:>14}",
            "versionish key computations per full sort", legacy_ops, new_keys
        );
        println!(
            "{:<46} {:>20} {:>14}",
            "rows deep-cloned per frame (2 x visible)",
            2 * N_ADDONS,
            0usize
        );
        println!(
            "{:<46} {:>19.1?} {:>14.1?}",
            format!("{N_MUTATIONS} mutation events, UI-side wall"),
            mutations_legacy,
            mutations_new
        );
        println!(
            "{:<46} {:>20} {:>14}",
            "scan+parse ops per mutation sort", legacy_event_ops, "0 (cached)"
        );
        println!(
            "{:<46} {:>19.1?} {:>14.1?}",
            format!("{N_FRAMES} frame-path renders wall"),
            legacy_frame_wall,
            new_frame_wall
        );
        println!(
            "{:<46} {:>19.1?} {:>14.1?}",
            "storm total (mutations + frames)",
            mutations_legacy + legacy_frame_wall,
            new_total
        );

        // (a) one mutation transfers ONE row, not the 300-row store.
        assert_eq!(patches_seen, N_MUTATIONS, "every mutation answered");
        assert_eq!(rows_per_mutation_new, 1, "one patch row per mutation");
        assert_eq!(
            rows_per_mutation_legacy, N_ADDONS,
            "legacy transfers the store"
        );
        // (c) cached key = n computations; the old path paid per comparison.
        assert_eq!(new_keys, N_ADDONS, "exactly one key per row");
        // The frame path is structurally cheaper (no per-frame row clones,
        // no per-comparison parses); the ratio bound is generous for CI.
        assert!(
            legacy_frame_wall > new_frame_wall * 2,
            "frame path: legacy {legacy_frame_wall:?} vs AF-P3-c {new_frame_wall:?}"
        );
        // The per-mutation UI-side work: the old linear-scan event sort vs
        // the patch apply.
        assert!(
            legacy_event_ops > N_ADDONS,
            "the old comparator paid per comparison: {legacy_event_ops} scans"
        );
        // The storm data arrived and applied (not a measurement of nothing).
        assert_eq!(
            new_sink,
            N_FRAMES * N_ADDONS,
            "every new frame rendered the rows"
        );
        assert_eq!(
            legacy_sink,
            N_FRAMES * N_ADDONS,
            "every legacy frame rendered the rows"
        );
        let k0 = format!("zip:local:{}", fixture::addon_name(0));
        assert!(
            store.iter().any(|a| a.key == k0 && a.ignored),
            "the mutated rows are in the applied store"
        );
    }
}

/// AF-UI2-C1 (AFUI-1b): the apply-loop Stop drain, pure.
#[cfg(test)]
mod af_ui2c1_apply_stop_tests {
    use super::{drain_apply_stop, Cmd};
    use tokio::sync::mpsc;

    #[test]
    fn stop_is_reported_and_the_rest_of_the_queue_is_forwarded_in_order() {
        let (tx, mut rx) = mpsc::unbounded_channel::<Cmd>();
        let (fwd_tx, mut fwd_rx) = mpsc::unbounded_channel::<Cmd>();
        tx.send(Cmd::Check).unwrap();
        tx.send(Cmd::Stop).unwrap();
        tx.send(Cmd::Rescan).unwrap();
        assert!(drain_apply_stop(&mut rx, &fwd_tx), "the Stop is seen");
        assert!(
            !drain_apply_stop(&mut rx, &fwd_tx),
            "one Stop per drain is enough"
        );
        assert!(
            matches!(fwd_rx.try_recv(), Ok(Cmd::Check)),
            "Check forwarded first"
        );
        assert!(
            matches!(fwd_rx.try_recv(), Ok(Cmd::Rescan)),
            "Rescan forwarded after"
        );
        assert!(fwd_rx.try_recv().is_err(), "nothing else is forwarded");
    }

    #[test]
    fn an_empty_queue_is_not_a_stop() {
        let (_tx, mut rx) = mpsc::unbounded_channel::<Cmd>();
        let (fwd_tx, _fwd_rx) = mpsc::unbounded_channel::<Cmd>();
        assert!(!drain_apply_stop(&mut rx, &fwd_tx));
    }
}

// AF-UI2-C3 (AFUI-19): the dropped-local-zip store row lands in the
// `local:` family (checks skip it; the source is the archive, not a feed).
#[cfg(test)]
mod af_ui2c3_local_zip_tests {
    use super::*;

    #[test]
    fn the_local_zip_row_joins_the_local_family() {
        let ext = "local:bags";
        let key = AddonState::key(ProviderKind::Zip, ext);
        assert_eq!(key, "zip:local:bags");
        // the local family: unmanaged label + checks skip it (update.rs)
        assert!(ext.starts_with("local:"));
    }

    #[test]
    fn the_dropped_archive_file_carries_the_stem_as_version_and_no_hashes() {
        let f = local_zip_file(
            "bags.zip",
            "bags",
            std::path::Path::new("/tmp/bags.zip"),
            1234,
        );
        assert_eq!(f.version, "bags");
        assert_eq!(f.file_name, "bags.zip");
        assert_eq!(f.url, "file:///tmp/bags.zip");
        assert_eq!(f.size, Some(1234));
        assert!(
            f.md5.is_none() && f.sha1.is_none(),
            "a local file has no published hashes"
        );
    }
}
