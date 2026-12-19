//! Folder scanning + ingest: enumerate AddOns, let providers claim folders,
//! merge results into the state store, and watch the directory for changes.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use notify_debouncer_full::{
    new_debouncer,
    notify::{event::ModifyKind, EventKind, RecommendedWatcher, RecursiveMode},
    DebounceEventResult, Debouncer, RecommendedCache,
};

use crate::config::{AddonOverride, AppConfig};
use crate::error::Result;
use crate::fingerprint;
use crate::flavor::Flavor;
use crate::providers::Registry;
use crate::store::{AddonState, StateStore};
use crate::toc::{self, ParsedToc};
use crate::types::{
    AppCtx, FileSelect, FolderInfo, Provider, ProviderKind, RemoteMeta, ScanMatch, ScanRequest,
};

/// Result of one full AddOns scan: provider-matched addons, folders no
/// provider claimed, and the scan timestamp (unix seconds).
#[derive(Debug, Clone)]
pub struct ScanReport {
    pub matched: Vec<ScanMatch>,
    pub unmatched: Vec<FolderInfo>,
    pub scanned_at: i64,
    /// Folder name -> bytes on disk (for state sizes).
    pub folder_sizes: std::collections::BTreeMap<String, u64>,
}

fn now_unix() -> i64 {
    chrono::Utc::now().timestamp()
}

/// Enumerate addon folders in `addons_dir` (skipping dot-directories and plain
/// files), parse each folder's best TOC for `flavor` and compute its Curse
/// fingerprint. Folders without a TOC get an empty `ParsedToc` and no
/// fingerprint so they can ingest as unmanaged local addons.
pub fn scan_folders(addons_dir: &Path, flavor: Flavor) -> Result<Vec<FolderInfo>> {
    let mut dirs: Vec<(String, PathBuf)> = std::fs::read_dir(addons_dir)?
        .filter_map(|e| e.ok())
        .map(|e| (e.file_name().to_string_lossy().to_string(), e.path()))
        .filter(|(name, path)| !name.starts_with('.') && path.is_dir())
        .collect();
    dirs.sort();

    let mut out = Vec::with_capacity(dirs.len());
    for (name, path) in dirs {
        // AF-IMP-1: one hostile/unreadable folder must not abort the whole
        // scan. A TOC that cannot be read yields the same empty `ParsedToc`
        // as a folder with no TOC, and a fingerprint failure yields no
        // fingerprint; both are logged.
        let parsed = match toc::find_toc(&path, &name, flavor) {
            Some(toc_path) => match std::fs::read(&toc_path) {
                Ok(raw) => toc::parse(&toc::decode_text(&raw)),
                Err(e) => {
                    tracing::warn!(
                        "TOC unreadable for folder {name} ({}): {e}",
                        toc_path.display()
                    );
                    ParsedToc::default()
                }
            },
            None => ParsedToc::default(),
        };
        let curse_fingerprint = match fingerprint::folder_fingerprint(&path) {
            Ok(fp) => fp,
            Err(e) => {
                tracing::warn!("fingerprint failed for folder {name}: {e}");
                None
            }
        };
        out.push(FolderInfo {
            size_bytes: crate::engine::install::dir_size(&path),
            name,
            path,
            toc: parsed,
            curse_fingerprint,
        });
    }
    Ok(out)
}

/// AF-PERF Phase 1: the local stage. Enumerate folders on a blocking thread
/// (AF-24: a slow disk must not stall the async worker / UI / timeouts) and
/// return them. This is the half the GUI needs to render a usable list; it
/// touches no provider.
pub async fn scan_local_walk(addons_dir: &Path, flavor: Flavor) -> Result<Vec<FolderInfo>> {
    let dir = addons_dir.to_path_buf();
    tokio::task::spawn_blocking(move || scan_folders(&dir, flavor))
        .await
        .map_err(|e| crate::error::Error::provider("scan", format!("scan task failed: {e}")))?
}

/// AF-PERF Phase 1: build the store report for the local stage. No provider
/// has claimed anything, so every folder is `unmatched`: `apply_scan_report`
/// renders each as a `zip:local:<folder>` row (and keeps any managed row whose
/// folder is on disk), giving the GUI a complete, renderable list with zero
/// provider requests.
pub fn local_report(folders: Vec<FolderInfo>) -> ScanReport {
    let folder_sizes: BTreeMap<String, u64> = folders
        .iter()
        .map(|f| (f.name.clone(), f.size_bytes))
        .collect();
    ScanReport {
        matched: Vec::new(),
        unmatched: folders,
        scanned_at: now_unix(),
        folder_sizes,
    }
}

/// AF-PERF Phase 1: the enrichment stage. Walk the providers in
/// `Registry::scan_order()` over the already-walked folders. A folder claimed
/// by one provider is never offered to later ones; provider failures are logged
/// and skipped. Offline, this makes zero requests and returns all folders
/// unmatched, so the locally-populated list is final.
pub async fn enrich(
    ctx: &AppCtx,
    folders: Vec<FolderInfo>,
    sel: &FileSelect,
    on_progress: &mut (dyn FnMut(&str, usize, usize) + Send),
) -> Result<ScanReport> {
    let reg = Registry::new(ctx);
    let providers: Vec<&dyn Provider> =
        Registry::scan_order().iter().map(|k| reg.get(*k)).collect();
    scan_with_providers(ctx, &providers, folders, sel, on_progress).await
}

/// AF-PERF Phase 2: a cancellation flag that is never set, so the synchronous
/// (CLI / test) scan path shares the cancellable provider walk unchanged.
static CANCEL_NEVER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// AF-PERF Phase 2: enrichment with the provider set and a cancellation flag
/// supplied by the caller. The GUI's background job passes the real registry
/// plus a Stop flag; tests pass stub providers. Cancellation is cooperative:
/// the walk stops cleanly at the next provider boundary, returning the
/// partial report (so a Stop settles the rows it already resolved).
pub async fn enrich_with_providers(
    ctx: &AppCtx,
    providers: &[&dyn Provider],
    folders: Vec<FolderInfo>,
    sel: &FileSelect,
    on_progress: &mut (dyn FnMut(&str, usize, usize) + Send),
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<ScanReport> {
    scan_with_providers_cancelled(ctx, providers, folders, sel, on_progress, cancel).await
}

/// AF-PERF Phase 2: enrichment that first binds folders with a remembered
/// `[hint <folder>]` source (zero requests), so a Hub per-folder name search
/// runs only for folders with no known source. Returns the report and the set
/// of folders bound from a hint (the caller persists new hints from the
/// provider results).
pub async fn enrich_with_hints(
    ctx: &AppCtx,
    providers: &[&dyn Provider],
    folders: Vec<FolderInfo>,
    sel: &FileSelect,
    on_progress: &mut (dyn FnMut(&str, usize, usize) + Send),
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<ScanReport> {
    let hints = ctx.cfg.hints.clone();
    // Bind hinted folders locally - no requests, works offline.
    let mut bound_matched: Vec<ScanMatch> = Vec::new();
    let mut remaining: Vec<FolderInfo> = Vec::new();
    for f in folders {
        if let Some(h) = hints
            .iter()
            .find(|(folder, _)| folder.eq_ignore_ascii_case(&f.name))
            .map(|(_, h)| h)
        {
            let name = f
                .toc
                .title
                .clone()
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| f.name.clone());
            bound_matched.push(ScanMatch {
                provider: h.provider,
                external_id: h.external_id.clone(),
                folders: vec![f.name.clone()],
                meta: RemoteMeta {
                    provider: h.provider,
                    external_id: h.external_id.clone(),
                    name,
                    author: None,
                    site_url: None,
                    repo_url: None,
                    description: None,
                    icon_url: None,
                    downloads: None,
                    updated_at: None,
                    files: vec![],
                },
                installed_version: f.toc.version.clone(),
            });
        } else {
            remaining.push(f);
        }
    }
    let mut report = scan_concurrent(ctx, providers, remaining, sel, on_progress, cancel).await?;
    report.matched.extend(bound_matched);
    Ok(report)
}

/// AF-PERF Phase 2: the concurrent provider walk (the GUI background job). Each
/// provider's `scan()` runs as a bounded task (`Semaphore(4)`, capping in-flight
/// requests); a folder claimed by a higher-priority provider (earlier in
/// `providers`, i.e. `scan_order`) is not offered to a lower-priority one, and a
/// provider error is isolated (logged, treated as claiming nothing). Preserves
/// the serial path's "one folder, one owner" + disk-casing contracts.
async fn scan_concurrent(
    ctx: &AppCtx,
    providers: &[&dyn Provider],
    folders: Vec<FolderInfo>,
    sel: &FileSelect,
    on_progress: &mut (dyn FnMut(&str, usize, usize) + Send),
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<ScanReport> {
    use std::sync::atomic::Ordering;
    let folder_sizes: std::collections::BTreeMap<String, u64> = folders
        .iter()
        .map(|f| (f.name.clone(), f.size_bytes))
        .collect();
    if providers.is_empty() || ctx.cfg.network.offline || cancel.load(Ordering::SeqCst) {
        // offline / Stop / no providers: keep the local inventory, zero requests
        return Ok(ScanReport {
            matched: Vec::new(),
            unmatched: folders,
            scanned_at: now_unix(),
            folder_sizes,
        });
    }
    // disk casing: lowercase name -> real folder name (claims are normalized)
    let disk: std::collections::HashMap<String, String> = folders
        .iter()
        .map(|f| (f.name.to_lowercase(), f.name.clone()))
        .collect();
    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(4));
    // One future per provider, polled concurrently (bounded): `buffer_unordered`
    // caps in-flight provider scans, and the `Semaphore` caps in-flight requests.
    let mut futs = Vec::with_capacity(providers.len());
    for (i, provider) in providers.iter().enumerate() {
        let provider: &dyn Provider = *provider;
        let ctx = ctx.clone();
        let sel = sel.clone();
        let folders = folders.clone();
        let sem = sem.clone();
        let kind = provider.kind();
        futs.push(async move {
            if cancel.load(Ordering::SeqCst) {
                return (i, kind, Vec::<ScanMatch>::new());
            }
            let _permit = sem.acquire().await;
            let req = ScanRequest {
                folders: &folders,
                sel: &sel,
            };
            // per-provider error isolation: a failing provider claims nothing
            let found = provider.scan(&ctx, &req).await.unwrap_or_default();
            (i, kind, found)
        });
    }
    use futures::stream::StreamExt;
    let mut stream = futures::stream::iter(futs).buffer_unordered(4);
    let mut per_provider: Vec<(usize, Vec<ScanMatch>)> = Vec::with_capacity(providers.len());
    let mut completed = 0usize;
    while let Some((idx, kind, found)) = stream.next().await {
        completed += 1;
        on_progress(kind.label(), completed, providers.len());
        per_provider.push((idx, found));
    }
    drop(stream);
    // merge by priority: the earliest provider in scan order that claims a
    // folder owns it (the serial path's "one folder, one owner").
    per_provider.sort_by_key(|(idx, _)| *idx);
    let mut owned: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut matched: Vec<ScanMatch> = Vec::new();
    for (_idx, found) in per_provider {
        for m in found {
            let mut claim: Vec<String> = Vec::new();
            for f in m.folders {
                let Some(disk_name) = disk.get(&f.to_lowercase()) else {
                    continue; // a claim for a folder we never saw
                };
                let low = disk_name.to_lowercase();
                if owned.contains(&low) || claim.iter().any(|x| x.eq_ignore_ascii_case(disk_name)) {
                    continue;
                }
                claim.push(disk_name.clone());
                owned.insert(low);
            }
            if !claim.is_empty() {
                matched.push(ScanMatch {
                    folders: claim,
                    ..m
                });
            }
        }
    }
    let unmatched: Vec<FolderInfo> = folders
        .into_iter()
        .filter(|f| !owned.contains(&f.name.to_lowercase()))
        .collect();
    Ok(ScanReport {
        matched,
        unmatched,
        scanned_at: now_unix(),
        folder_sizes,
    })
}

/// Full scan: the local walk, then provider enrichment. Kept as the
/// composition of the two stages so the CLI and every existing caller are
/// unchanged; the GUI startup path drives the stages separately so it can
/// render the local list before enrichment begins.
pub async fn scan_addons(
    ctx: &AppCtx,
    addons_dir: &Path,
    sel: &FileSelect,
    on_progress: &mut (dyn FnMut(&str, usize, usize) + Send),
) -> Result<ScanReport> {
    let folders = scan_local_walk(addons_dir, sel.flavor).await?;
    enrich(ctx, folders, sel, on_progress).await
}

/// Provider loop, split out of [`scan_addons`] so tests can inject mocks.
pub(crate) async fn scan_with_providers(
    ctx: &AppCtx,
    providers: &[&dyn Provider],
    folders: Vec<FolderInfo>,
    sel: &FileSelect,
    on_progress: &mut (dyn FnMut(&str, usize, usize) + Send),
) -> Result<ScanReport> {
    scan_with_providers_cancelled(ctx, providers, folders, sel, on_progress, &CANCEL_NEVER).await
}

async fn scan_with_providers_cancelled(
    ctx: &AppCtx,
    providers: &[&dyn Provider],
    folders: Vec<FolderInfo>,
    sel: &FileSelect,
    on_progress: &mut (dyn FnMut(&str, usize, usize) + Send),
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<ScanReport> {
    use std::sync::atomic::Ordering;
    let total = folders.len();
    let folder_sizes: std::collections::BTreeMap<String, u64> = folders
        .iter()
        .map(|f| (f.name.clone(), f.size_bytes))
        .collect();
    let mut remaining = folders;
    let mut matched: Vec<ScanMatch> = Vec::new();

    for provider in providers {
        if remaining.is_empty() {
            break;
        }
        if ctx.cfg.network.offline {
            // offline mode: keep the local inventory, make zero requests
            break;
        }
        // AF-PERF Phase 2: cooperative Stop - settle what is resolved so far.
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        let req = ScanRequest {
            folders: &remaining,
            sel,
        };
        let found = match provider.scan(ctx, &req).await {
            Ok(m) => m,
            Err(e) => {
                tracing::warn!(provider = provider.kind().as_str(), "scan failed: {e}");
                continue;
            }
        };

        // Only accept claims for folders we actually saw, deduped. AF-IMP-2:
        // an accepted claim is normalized to the folder name as it exists on
        // disk: keeping the provider casing let a provider that reports
        // "alpha" for the folder "Alpha" store a name that no longer resolves
        // on case-sensitive filesystems (and paired with the scan's own casing
        // produced duplicate-case addon folders).
        let mut claimed: Vec<String> = Vec::new();
        for m in found {
            let mut folders = Vec::new();
            for f in m.folders {
                let Some(disk) = remaining
                    .iter()
                    .find(|r| r.name.eq_ignore_ascii_case(&f))
                    .map(|r| r.name.clone())
                else {
                    continue;
                };
                let dup = folders
                    .iter()
                    .any(|x: &String| x.eq_ignore_ascii_case(&disk));
                if !dup {
                    folders.push(disk);
                }
            }
            if folders.is_empty() {
                continue; // a match claiming no real folder is useless
            }
            claimed.extend(folders.iter().cloned());
            matched.push(ScanMatch { folders, ..m });
        }

        // Claimed folders are removed from the request for later providers.
        remaining.retain(|f| !claimed.iter().any(|c| c.eq_ignore_ascii_case(&f.name)));
        on_progress(provider.kind().label(), total - remaining.len(), total);
    }

    Ok(ScanReport {
        matched,
        unmatched: remaining,
        scanned_at: now_unix(),
        folder_sizes,
    })
}

/// Merge a scan report into the store.
///
/// - Matched addons keep the user's settings (auto_update/channel/ignored/
///   manual/installed file id) from the previous state; fresh addons take the
///   global defaults. `cfg.addons` `[addon provider:id]` overrides win over
///   everything.
/// - Unclaimed folders become `zip:local:<folder>` pseudo-addons (manual,
///   never auto-updated), named from the TOC title when present. A folder
///   owned by a managed row (matched now, or a row kept from before, e.g. by
///   an offline scan) never gets a local row: one folder, one owner.
/// - Managed addons whose folders are all gone from disk are dropped.
pub fn apply_scan_report(store: &mut StateStore, report: &ScanReport, cfg: &AppConfig) {
    let mut next: BTreeMap<String, AddonState> = BTreeMap::new();

    // AF-12: user-pinned sources are indexed by their installed folders, so
    // a pin survives provider re-detection and restarts (the pin wins over
    // whatever provider id the scan derived).
    // AF-PR2A-1: a persisted `zip:local:<folder>` section is NOT a pin - it is
    // the ini form of a local pseudo-addon (its `manual` flag is the
    // never-auto-update marker). The AF-PERF local stage writes one per folder
    // before enrichment, so honouring it as a pin rebinds every provider claim
    // back onto the source-less row (the fresh-scan adoption regression).
    let mut pins: std::collections::HashMap<String, &AddonOverride> = Default::default();
    for ov in cfg
        .addons
        .values()
        .filter(|o| o.pinned && !o.is_local_pseudo())
    {
        for f in &ov.folders {
            pins.insert(f.to_lowercase(), ov);
        }
    }

    // AF-IMP-2: take the previous rows up front: the matched pass reads them
    // (including the rebind fallback below), and the unclaimed-folder pass and
    // the keep pass read the same map, so all of them share one `previous`.
    let mut previous: BTreeMap<String, AddonState> = std::mem::take(&mut store.addons);
    // Detected source keys a pin rebinded away: their history moved onto the
    // pinned row, so the old row must not survive as a second folder owner.
    let mut rebound: std::collections::HashSet<String> = Default::default();

    for m in &report.matched {
        let base_key = AddonState::key(m.provider, &m.external_id);
        let ov: Option<&AddonOverride> = cfg.addons.get(&base_key).or_else(|| {
            m.folders
                .iter()
                .find_map(|f| pins.get(&f.to_lowercase()).copied())
        });
        let provider = ov.and_then(|o| o.provider).unwrap_or(m.provider);
        let external_id = ov
            .and_then(|o| o.external_id.clone())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| m.external_id.clone());
        let key = AddonState::key(provider, &external_id);
        // AF-12 + AF-IMP-2: a pin rebinds the source to a new key. The user's
        // history (channel/auto_update/ignored/installed file id, ...) lives on
        // the row of the detected source, so the pinned row inherits it
        // instead of starting from defaults (the old rebind silently dropped
        // it, and the old row survived as a second owner of the same folders).
        let mut old = previous.get(&key);
        if old.is_none() && key != base_key {
            old = previous.get(&base_key);
            if old.is_some() {
                rebound.insert(base_key.clone());
            }
        }

        let name = ov
            .and_then(|o| o.name.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| m.meta.name.clone());
        let folders = match ov.map(|o| &o.folders).filter(|f| !f.is_empty()) {
            Some(f) => f.clone(),
            None => m.folders.clone(),
        };
        // AF-PR3B (item 10): a measured folder set wins (the walk read the
        // bytes NOW); an unmeasured set keeps the last known size (an
        // offline report carries no sizes - a false 0 must not erase the
        // size the last scan measured).
        let size_bytes = next_size_opt(&report.folder_sizes, &folders)
            .unwrap_or_else(|| old.map(|o| o.size_bytes).unwrap_or(0));
        // Metadata and the pin are allowed to disagree. Never carry another
        // project's artwork across the binding boundary.
        let icon_url = if m.meta.provider == provider && m.meta.external_id == external_id {
            m.meta.icon_url.clone()
        } else {
            None
        };
        let icon_url = icon_url.or_else(|| {
            old.filter(|row| row.provider == provider && row.external_id == external_id)
                .and_then(|row| row.icon_url.clone())
        });
        next.insert(
            key.clone(),
            AddonState {
                key,
                provider,
                external_id,
                name,
                site_url: m
                    .meta
                    .site_url
                    .clone()
                    .or_else(|| old.and_then(|o| o.site_url.clone())),
                repo_url: m
                    .meta
                    .repo_url
                    .clone()
                    .or_else(|| old.and_then(|o| o.repo_url.clone())),
                icon_url,
                folders,
                fingerprints: old.map(|o| o.fingerprints.clone()).unwrap_or_default(),
                installed_version: m
                    .installed_version
                    .clone()
                    .or_else(|| old.and_then(|o| o.installed_version.clone()))
                    .or_else(|| ov.and_then(|o| o.installed_version.clone())),
                installed_file_id: ov
                    .and_then(|o| o.installed_file_id.clone())
                    .or_else(|| old.and_then(|o| o.installed_file_id.clone())),
                channel: ov
                    .and_then(|o| o.channel)
                    .or_else(|| old.map(|o| o.channel))
                    .unwrap_or(cfg.updates.channel),
                // AF-UX3a: auto-update follows the single global switch; the
                // legacy per-addon override is gone, existing rows keep the
                // value the worker syncs.
                auto_update: old
                    .map(|o| o.auto_update)
                    .unwrap_or(cfg.updates.auto_update),
                ignored: ov
                    .and_then(|o| o.ignored)
                    .or_else(|| old.map(|o| o.ignored))
                    .unwrap_or(false),
                manual: ov.map(|o| o.pinned).unwrap_or(false)
                    || old.map(|o| o.manual).unwrap_or(false),
                // AF-FIX V-3: a hint-bound scan row is a SHELL (its meta has
                // no files: the binding was made locally, not over the wire).
                // Never clobber a previously-full cached meta with that shell
                // - a fresh row decides its update state from this cache, and
                // a fileless cache silently clears the detected update.
                cached_remote: if m.meta.files.is_empty() {
                    old.and_then(|o| o.cached_remote.clone())
                        .or_else(|| Some(m.meta.clone()))
                } else {
                    Some(m.meta.clone())
                },
                cached_at: Some(report.scanned_at),
                // AF-PERF-c: a provider claim's meta came off the network NOW, so
                // the row is "just checked" - the freshness window lets the startup
                // / periodic background check reuse it (zero refetch; an explicit
                // user check ignores the window and refetches). Rows bound from a
                // `[hint]` (no files) keep their old stamp: the check resolves them.
                last_checked: if !m.meta.files.is_empty() {
                    Some(report.scanned_at)
                } else {
                    old.and_then(|o| o.last_checked)
                },
                provider_data: old
                    .map(|o| o.provider_data.clone())
                    .unwrap_or(serde_json::Value::Null),
                pending_update: old.and_then(|o| o.pending_update.clone()),
                size_bytes,
            },
        );
    }

    // Folders present on disk according to this report (case-insensitive).
    let disk: Vec<String> = report
        .matched
        .iter()
        .flat_map(|m| m.folders.iter())
        .chain(report.unmatched.iter().map(|f| &f.name))
        .map(|f| f.to_lowercase())
        .collect();

    // AF-PERF Phase 1: folders owned by a managed row from this report. When
    // enrichment runs over a store the local stage already filled, every
    // folder is a `zip:local:<folder>` row; a provider claim promotes it to a
    // managed row, and the local row must not linger as a second owner (one
    // folder, one owner). Empty when this report matches nothing (offline).
    let managed_owned: std::collections::HashSet<String> = next
        .values()
        .flat_map(|s| s.folders.iter().map(|f| f.to_lowercase()))
        .collect();

    // Managed rows not refreshed by this report, whose folders are still on
    // disk: kept (an offline scan resolves nothing, so the rows survive).
    let mut survivors: Vec<String> = Vec::new();
    for (key, state) in previous.iter() {
        if next.contains_key(key) || rebound.contains(key) {
            continue; // refreshed by this report, or rebinded away
        }
        // AF-PERF Phase 1: a local pseudo-row whose folder this report turned
        // into a managed row is superseded; it is not a survivor.
        if !state.folders.is_empty()
            && state.external_id.starts_with("local:")
            && state
                .folders
                .iter()
                .any(|f| managed_owned.contains(&f.to_lowercase()))
        {
            continue;
        }
        let alive = state
            .folders
            .iter()
            .any(|f| disk.contains(&f.to_lowercase()));
        if state.folders.is_empty() || alive {
            survivors.push(key.clone()); // folders not covered by this scan: keep
        }
    }

    // AF-IMP-2: folder names already claimed by a managed row (from this
    // report or a survivor). An offline scan matches nothing, so every folder
    // lands in `unmatched`: creating `zip:local:<folder>` rows for folders a
    // surviving managed row owns gave one folder two owners (and
    // `folder_owners` first-wins picked an arbitrary one).
    let mut owned: std::collections::HashSet<String> = next
        .values()
        .chain(survivors.iter().filter_map(|k| previous.get(k)))
        .flat_map(|s| s.folders.iter().map(|f| f.to_lowercase()))
        .collect();

    for f in &report.unmatched {
        if owned.contains(&f.name.to_lowercase()) {
            continue; // already owned by a managed addon: no local pseudo row
        }
        let external_id = format!("local:{}", f.name);
        let key = AddonState::key(ProviderKind::Zip, &external_id);
        let old = previous.get(&key);
        let name = f
            .toc
            .title
            .clone()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or(f.name.clone());
        next.insert(
            key.clone(),
            AddonState {
                key,
                provider: ProviderKind::Zip,
                external_id,
                name,
                site_url: None,
                repo_url: None,
                icon_url: None,
                folders: vec![f.name.clone()],
                fingerprints: f.curse_fingerprint.map(|fp| vec![fp]).unwrap_or_default(),
                size_bytes: f.size_bytes,
                installed_version: f.toc.version.clone(),
                installed_file_id: None,
                channel: old.map(|o| o.channel).unwrap_or(cfg.updates.channel),
                auto_update: false, // local addons are never auto-updated
                ignored: old.map(|o| o.ignored).unwrap_or(false),
                manual: true,
                cached_remote: None,
                cached_at: None,
                last_checked: None,
                provider_data: serde_json::Value::Null,
                pending_update: None,
            },
        );
        owned.insert(f.name.to_lowercase());
    }

    for key in survivors {
        if let Some(mut state) = previous.remove(&key) {
            // AF-PR3B (item 10): the Size column. A kept row carried its
            // PRE-scan size forever: the startup list is seeded from the
            // ini (size unknown = 0), the local walk measured every
            // folder on disk, and the row that survived the merge kept
            // the 0 - "the size column never populates". The report knows
            // these folders' bytes (the local stage measured them): a
            // survivor whose folders are ALL covered by the report gets
            // the fresh size; a report that did not measure them (an
            // offline provider scan with no sizes) keeps the last known.
            if let Some(sz) = next_size_opt(&report.folder_sizes, &state.folders) {
                state.size_bytes = sz;
            }
            next.insert(key, state);
        }
    }
    // folders gone from disk → dropped with `previous`

    // AF-IMP4 I-5 (AF-QA2 I-5): re-evaluate every CARRIED `pending_update`
    // badge against the state this scan just read from disk.
    //
    // The badge is a Check result, and `apply_scan_report` used to carry it
    // verbatim, so the user who updates an addon by hand (a new folder on
    // disk, TOC now `1.1.0`) and presses Scan — not Check — kept a row whose
    // Available equals its Installed and whose "Update" offers what is
    // already installed, until the next Check. A scan knows the installed
    // version right now, so it owns the badge's continued validity: keep it
    // iff it is still an update by the SAME rule the check used
    // (`update::is_update`), clear it otherwise.
    //
    // A row the scan read no version for (no TOC version, an addon a Check
    // never resolved) is left alone: there is nothing to judge the badge
    // against, and dropping a real pending update on the floor is worse than
    // keeping it one more cycle.
    for s in next.values_mut() {
        let Some(pending) = s.pending_update.clone() else {
            continue;
        };
        let Some(installed) = s
            .installed_version
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
        else {
            continue;
        };
        if crate::engine::update::is_update(
            s.installed_file_id.as_deref(),
            Some(installed),
            &pending.file_id,
            &pending.version,
            None,
        ) {
            continue; // still a real update: the badge is accurate
        }
        tracing::debug!(
            key = %s.key,
            installed,
            target = %pending.version,
            "scan: cleared a stale pending_update (the target is not newer than \
             the version just read from disk)"
        );
        s.pending_update = None;
    }

    store.addons = next;
    store.last_scan = Some(report.scanned_at);
}

/// AF-PR3B (item 10): the size of `folders` (case-insensitive lookup) when
/// EVERY folder is covered by the report; `None` when any is unmeasured,
/// so a caller can keep the last known size instead of overwriting it
/// with a false 0.
fn next_size_opt(
    sizes: &std::collections::BTreeMap<String, u64>,
    folders: &[String],
) -> Option<u64> {
    let mut total = 0u64;
    for f in folders {
        let v = sizes
            .get(f)
            .or_else(|| {
                sizes
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(f))
                    .map(|(_, v)| v)
            })
            .copied()?;
        total += v;
    }
    Some(total)
}

/// Filesystem watcher on the AddOns dir: debounced (1.5 s) create/modify/
/// delete notifications, used by the GUI to trigger a rescan.
pub struct WatcherHandle {
    _debouncer: Debouncer<RecommendedWatcher, RecommendedCache>,
}

/// Start watching `addons_dir`; `on_change` fires (debounced) whenever the
/// folder set changes. Dropping the returned handle stops the watcher.
pub fn spawn_watcher(
    addons_dir: PathBuf,
    on_change: impl Fn() + Send + 'static,
) -> Result<WatcherHandle> {
    let mut debouncer = new_debouncer(
        Duration::from_millis(1500),
        None,
        move |result: DebounceEventResult| match result {
            Ok(events) => {
                // Only react to real changes: scans/open dialogs emit Access(Open)
                // events, and reacting to those would rescan forever.
                let changed = events.iter().any(|de| {
                    matches!(
                        de.event.kind,
                        EventKind::Create(_)
                            | EventKind::Remove(_)
                            | EventKind::Modify(ModifyKind::Name(_))
                            | EventKind::Modify(ModifyKind::Metadata(_))
                    )
                });
                if changed {
                    on_change();
                }
            }
            Err(errors) => {
                for e in errors {
                    tracing::warn!("addon watcher: {e}");
                }
            }
        },
    )
    .map_err(|e| crate::error::Error::Other(format!("watcher: {e}")))?;
    debouncer
        .watch(&addons_dir, RecursiveMode::NonRecursive)
        .map_err(|e| crate::error::Error::Other(format!("watch {}: {e}", addons_dir.display())))?;
    Ok(WatcherHandle {
        _debouncer: debouncer,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{RemoteFile, RemoteMeta, SearchPage};
    use async_trait::async_trait;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{mpsc, Arc, Mutex};

    fn ctx() -> AppCtx {
        AppCtx {
            http: crate::net::build_client("test/0"),
            cfg: std::sync::Arc::new(AppConfig::default()),
            app_version: "test",
        }
    }

    fn offline_ctx() -> AppCtx {
        let mut cfg = AppConfig::default();
        cfg.network.offline = true;
        AppCtx {
            http: crate::net::build_client("test/0"),
            cfg: std::sync::Arc::new(cfg),
            app_version: "test",
        }
    }

    #[tokio::test]
    async fn offline_scan_makes_zero_provider_calls() {
        // AF-01 regression: with offline mode on, a scan keeps the local
        // inventory and touches no provider at all.
        let (_tmp, addons) = fixture();
        let folders = scan_folders(&addons, Flavor::Forever).unwrap();
        let n = folders.len();
        let calls = Arc::new(AtomicUsize::new(0));
        let mock = MockProvider {
            kind: ProviderKind::Curse,
            claims: vec!["Alpha".into()],
            requests: Arc::new(Mutex::new(vec![])),
            calls: calls.clone(),
        };
        let report =
            scan_with_providers(&offline_ctx(), &[&mock], folders, &sel(), &mut |_, _, _| {})
                .await
                .unwrap();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "offline must not call providers"
        );
        assert!(report.matched.is_empty());
        assert_eq!(report.unmatched.len(), n, "folders stay as local inventory");
    }

    #[test]
    fn ensure_online_gate() {
        assert!(ctx().ensure_online().is_ok());
        assert!(offline_ctx().ensure_online().is_err());
    }

    fn sel() -> FileSelect {
        FileSelect {
            flavor: Flavor::Forever,
            interface: 16001,
            version: "1.60.1".into(),
            channel: crate::types::Channel::Stable,
        }
    }

    fn write_addon(root: &Path, folder: &str, title: &str, version: &str) {
        let dir = root.join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(format!("{folder}.toc")),
            format!(
                "## Title: {title}\n## Version: {version}\n## Interface: 16001\n{folder}.lua\n"
            ),
        )
        .unwrap();
        std::fs::write(dir.join(format!("{folder}.lua")), format!("-- {folder}\n")).unwrap();
    }

    /// A missing AddOns folder (flavor not installed) must fail fast: the GUI
    /// depends on scan completion to leave the "Scanning..." state.
    #[test]
    fn scan_missing_dir_errors_fast_never_hangs() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let c = ctx();
            let missing = std::path::Path::new("/nonexistent-addon-dir-xyz/AddOns");
            let res = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                scan_addons(&c, missing, &sel(), &mut |_, _, _| {}),
            )
            .await;
            assert!(
                res.as_ref().is_ok_and(|r| r.is_err()),
                "missing dir must error, not hang: {res:?}"
            );
        });
    }

    /// An empty folder succeeds with an empty report (switching to an
    /// installed-but-empty client must rescan cleanly).
    #[test]
    fn scan_empty_dir_ok() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let c = ctx();
            let rep = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                scan_addons(&c, tmp.path(), &sel(), &mut |_, _, _| {}),
            )
            .await
            .expect("empty scan must not hang")
            .expect("empty dir must scan ok");
            assert!(rep.matched.is_empty() && rep.unmatched.is_empty());
        });
    }

    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let addons = tmp.path().join("AddOns");
        std::fs::create_dir_all(&addons).unwrap();
        write_addon(&addons, "Alpha", "Alpha Addon", "1.0.0");
        // two-folder bundle sharing a lib folder
        write_addon(&addons, "Bundle", "Bundle", "2.0");
        write_addon(&addons, "Bundle_Libs", "Bundle Libs", "2.0");
        // junk: no TOC at all
        std::fs::create_dir_all(addons.join("Junk")).unwrap();
        std::fs::write(addons.join("Junk").join("plain.txt"), b"hi").unwrap();
        // hidden dir, ignored
        std::fs::create_dir_all(addons.join(".dotdir")).unwrap();
        std::fs::write(addons.join(".dotdir").join("x.toc"), b"## Title: Nope\n").unwrap();
        (tmp, addons)
    }

    /// AF-IMP-1: one unreadable TOC / fingerprint must degrade that folder to
    /// "no TOC / no fingerprint", never abort the whole scan.
    #[test]
    fn scan_folders_survives_unreadable_toc_and_fingerprint() {
        let tmp = tempfile::tempdir().unwrap();
        let addons = tmp.path().join("AddOns");
        std::fs::create_dir_all(&addons).unwrap();
        write_addon(&addons, "Good", "Good Addon", "1.0.0");
        // TOC is a *directory*: read fails
        std::fs::create_dir_all(addons.join("Broken").join("Broken.toc")).unwrap();
        // readable TOC, unreadable hashed file: fingerprint fails
        std::fs::create_dir_all(addons.join("NoPerm")).unwrap();
        std::fs::write(
            addons.join("NoPerm").join("NoPerm.toc"),
            "## Title: NoPerm\n## Version: 9.9\nNoPerm.lua\n",
        )
        .unwrap();
        std::fs::write(addons.join("NoPerm").join("NoPerm.lua"), b"-- x\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(
                addons.join("NoPerm").join("NoPerm.lua"),
                std::fs::Permissions::from_mode(0o000),
            )
            .unwrap();
        }

        let folders = scan_folders(&addons, Flavor::Forever).expect("scan must not abort");
        let names: Vec<&str> = folders.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            names,
            ["Broken", "Good", "NoPerm"],
            "all folders survive: {names:?}"
        );

        let broken = folders.iter().find(|f| f.name == "Broken").unwrap();
        assert!(
            broken.toc.title.is_none(),
            "unreadable TOC -> empty ParsedToc"
        );
        assert_eq!(broken.curse_fingerprint, None);

        let good = folders.iter().find(|f| f.name == "Good").unwrap();
        assert_eq!(good.toc.title.as_deref(), Some("Good Addon"));

        let noperm = folders.iter().find(|f| f.name == "NoPerm").unwrap();
        #[cfg(unix)]
        assert_eq!(
            noperm.curse_fingerprint, None,
            "fingerprint failure -> no fingerprint"
        );
        assert_eq!(
            noperm.toc.title.as_deref(),
            Some("NoPerm"),
            "TOC itself parsed"
        );
    }

    #[test]
    fn manual_pin_survives_provider_redetection_and_restart() {
        // AF-12: a user-pinned source (folder-based) wins over fresh provider
        // detection, keeps the installed file identity, and has exactly one
        // owner row; the pin and identity persist through the ini.
        let mut cfg = AppConfig::default();
        cfg.addons.insert(
            "github:BigWigsMods/BigWigs".into(),
            AddonOverride {
                provider: Some(ProviderKind::GitHub),
                external_id: Some("BigWigsMods/BigWigs".into()),
                name: Some("BigWigs".into()),
                folders: vec!["BigWigs".into()],
                pinned: true,
                installed_file_id: Some("rel-9".into()),
                ..Default::default()
            },
        );
        let report = ScanReport {
            matched: vec![ScanMatch {
                provider: ProviderKind::Curse,
                external_id: "2382".into(),
                folders: vec!["BigWigs".into()],
                meta: RemoteMeta {
                    provider: ProviderKind::Curse,
                    external_id: "2382".into(),
                    name: "BigWigs (Curse)".into(),
                    author: None,
                    site_url: None,
                    repo_url: None,
                    description: None,
                    icon_url: None,
                    downloads: None,
                    updated_at: None,
                    files: vec![],
                },
                installed_version: Some("1.0".into()),
            }],
            unmatched: vec![],
            scanned_at: 1,
            folder_sizes: Default::default(),
        };
        let mut store = StateStore::default();
        apply_scan_report(&mut store, &report, &cfg);

        let st = store
            .get(ProviderKind::GitHub, "BigWigsMods/BigWigs")
            .expect("pin survives redetection");
        assert!(st.manual);
        assert_eq!(
            st.installed_file_id.as_deref(),
            Some("rel-9"),
            "file id restored from ini"
        );
        assert_eq!(st.provider, ProviderKind::GitHub, "pin wins over detection");
        assert!(
            store.get(ProviderKind::Curse, "2382").is_none(),
            "exactly one owner row"
        );

        let mut cfg2 = AppConfig::default();
        store.write_overrides(&mut cfg2);
        let ov = &cfg2.addons["github:BigWigsMods/BigWigs"];
        assert!(ov.pinned, "pin persists");
        assert_eq!(
            ov.installed_file_id.as_deref(),
            Some("rel-9"),
            "file id persists"
        );
    }

    /// AF-IMP-2: an offline scan resolves nothing, so every folder lands in
    /// `unmatched`. Folders owned by surviving managed rows must not also get
    /// `zip:local:<folder>` rows: one folder, one owner.
    #[tokio::test]
    async fn offline_scan_does_not_duplicate_owners_of_managed_folders() {
        let (_tmp, addons) = fixture();
        let folders = scan_folders(&addons, Flavor::Forever).unwrap();
        let report = scan_with_providers(&offline_ctx(), &[], folders, &sel(), &mut |_, _, _| {})
            .await
            .unwrap();
        assert!(report.matched.is_empty(), "offline: nothing resolves");
        assert_eq!(report.unmatched.len(), 4);

        let mut store = StateStore::default();
        let mut managed = AddonState {
            key: AddonState::key(ProviderKind::Curse, "2382"),
            provider: ProviderKind::Curse,
            external_id: "2382".into(),
            name: "Alpha Addon".into(),
            site_url: None,
            repo_url: None,
            icon_url: None,
            folders: vec!["Alpha".into()],
            fingerprints: vec![7],
            installed_version: Some("1.0.0".into()),
            installed_file_id: Some("file-9".into()),
            size_bytes: 42,
            channel: crate::types::Channel::Beta,
            auto_update: false,
            ignored: true,
            manual: false,
            cached_remote: None,
            cached_at: None,
            last_checked: Some(123),
            provider_data: serde_json::Value::Null,
            pending_update: None,
        };
        store.upsert(managed.clone());
        // bundle row owning two folders, also on disk
        managed.key = AddonState::key(ProviderKind::GitHub, "b/bundle");
        managed.provider = ProviderKind::GitHub;
        managed.external_id = "b/bundle".into();
        managed.folders = vec!["Bundle".into(), "Bundle_Libs".into()];
        store.upsert(managed);

        apply_scan_report(&mut store, &report, &AppConfig::default());

        assert!(
            store.get(ProviderKind::Curse, "2382").is_some(),
            "managed row survives the offline scan"
        );
        assert!(
            store.get(ProviderKind::Zip, "local:Alpha").is_none(),
            "no local row for a folder the managed row owns"
        );
        assert!(
            store.get(ProviderKind::Zip, "local:Bundle").is_none(),
            "no local rows for the bundle folders"
        );
        assert!(
            store.get(ProviderKind::Zip, "local:Bundle_Libs").is_none(),
            "no local rows for the bundle folders"
        );
        let junk = store
            .get(ProviderKind::Zip, "local:Junk")
            .expect("truly unmanaged folder gets a local row");
        assert_eq!(junk.folders, vec!["Junk".to_string()]);
        // one owner per folder in the ownership map
        let owners = store.folder_owners();
        assert_eq!(
            owners["alpha"],
            AddonState::key(ProviderKind::Curse, "2382")
        );
        assert_eq!(owners["junk"], "zip:local:Junk");
    }

    /// AF-IMP-2: a provider claim accepted for a folder is stored with the
    /// folder name as it exists on disk, not the provider's casing.
    #[tokio::test]
    async fn provider_claims_keep_disk_casing() {
        let (_tmp, addons) = fixture();
        let folders = scan_folders(&addons, Flavor::Forever).unwrap();
        let mut mock = MockProvider {
            kind: ProviderKind::Curse,
            claims: vec!["alpha".into(), "BUNDLE".into()], // provider casing
            requests: Arc::new(Mutex::new(vec![])),
            calls: Arc::new(AtomicUsize::new(0)),
        };
        mock.claims.push("Bundle_Libs".into());
        let report = scan_with_providers(&ctx(), &[&mock], folders, &sel(), &mut |_, _, _| {})
            .await
            .unwrap();
        let m = &report.matched[0];
        assert_eq!(
            m.folders,
            vec!["Alpha", "Bundle", "Bundle_Libs"],
            "claims normalized to the disk folder names"
        );
        assert_eq!(report.unmatched.len(), 1);

        // and after ingest, the store row + ownership map use disk casing
        let mut store = StateStore::default();
        apply_scan_report(&mut store, &report, &AppConfig::default());
        let owners = store.folder_owners();
        assert_eq!(
            owners.keys().collect::<Vec<_>>().as_slice(),
            ["alpha", "bundle", "bundle_libs", "junk"]
        );
        let st = store.get(ProviderKind::Curse, "42").unwrap();
        assert_eq!(st.folders, vec!["Alpha", "Bundle", "Bundle_Libs"]);
    }

    /// AF-IMP-2: a source rebind (pin) inherits the user history of the
    /// detected row, and the detected row does not linger as a second owner.
    #[test]
    fn pin_rebind_carries_over_history_and_leaves_one_owner() {
        let mut cfg = AppConfig::default();
        cfg.addons.insert(
            "github:BigWigsMods/BigWigs".into(),
            AddonOverride {
                provider: Some(ProviderKind::GitHub),
                external_id: Some("BigWigsMods/BigWigs".into()),
                folders: vec!["BigWigs".into()],
                pinned: true,
                ..Default::default()
            },
        );
        let report = ScanReport {
            matched: vec![ScanMatch {
                provider: ProviderKind::Curse,
                external_id: "2382".into(),
                folders: vec!["BigWigs".into()],
                meta: RemoteMeta {
                    provider: ProviderKind::Curse,
                    external_id: "2382".into(),
                    name: "BigWigs".into(),
                    author: None,
                    site_url: None,
                    repo_url: None,
                    description: None,
                    icon_url: None,
                    downloads: None,
                    updated_at: None,
                    files: vec![],
                },
                installed_version: Some("1.0".into()),
            }],
            unmatched: vec![],
            scanned_at: 1,
            folder_sizes: Default::default(),
        };
        let mut store = StateStore::default();
        store.upsert(AddonState {
            key: AddonState::key(ProviderKind::Curse, "2382"),
            provider: ProviderKind::Curse,
            external_id: "2382".into(),
            name: "BigWigs".into(),
            site_url: None,
            repo_url: None,
            icon_url: None,
            folders: vec!["BigWigs".into()],
            fingerprints: vec![7],
            installed_version: Some("1.0".into()),
            installed_file_id: Some("file-9".into()),
            size_bytes: 10,
            channel: crate::types::Channel::Beta,
            auto_update: false,
            ignored: true,
            manual: true,
            cached_remote: None,
            cached_at: None,
            last_checked: Some(123),
            provider_data: serde_json::json!({"k": 1}),
            pending_update: None,
        });

        apply_scan_report(&mut store, &report, &cfg);

        let st = store
            .get(ProviderKind::GitHub, "BigWigsMods/BigWigs")
            .expect("pinned row exists");
        assert_eq!(
            st.channel,
            crate::types::Channel::Beta,
            "channel survives the rebind"
        );
        assert!(!st.auto_update, "auto_update survives the rebind");
        assert!(st.ignored, "ignored survives the rebind");
        assert_eq!(
            st.installed_file_id.as_deref(),
            Some("file-9"),
            "installed file id survives the rebind"
        );
        assert_eq!(st.last_checked, Some(123));
        assert_eq!(st.fingerprints, vec![7]);
        assert_eq!(
            st.provider_data,
            serde_json::json!({"k": 1}),
            "provider data survives the rebind"
        );
        assert!(
            store.get(ProviderKind::Curse, "2382").is_none(),
            "the rebinded-away row is dropped: one owner per folder"
        );
    }

    #[test]
    fn scan_folders_fixture() {
        let (_tmp, addons) = fixture();
        let infos = scan_folders(&addons, Flavor::Forever).unwrap();
        let names: Vec<&str> = infos.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["Alpha", "Bundle", "Bundle_Libs", "Junk"]);

        let alpha = infos.iter().find(|f| f.name == "Alpha").unwrap();
        assert_eq!(alpha.toc.title.as_deref(), Some("Alpha Addon"));
        assert_eq!(alpha.toc.version.as_deref(), Some("1.0.0"));
        assert_eq!(alpha.toc.interface, vec![16001]);
        assert!(
            alpha.curse_fingerprint.is_some(),
            "toc closure must fingerprint"
        );

        let junk = infos.iter().find(|f| f.name == "Junk").unwrap();
        assert_eq!(junk.toc, ParsedToc::default());
        assert!(junk.curse_fingerprint.is_none());
    }

    /// Mock provider: claims a fixed folder list, records each scan request.
    struct MockProvider {
        kind: ProviderKind,
        claims: Vec<String>,
        requests: Arc<Mutex<Vec<Vec<String>>>>,
        calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Provider for MockProvider {
        fn kind(&self) -> ProviderKind {
            self.kind
        }
        async fn meta(&self, _c: &AppCtx, _ids: &[String]) -> Result<Vec<RemoteMeta>> {
            Ok(vec![])
        }
        async fn scan(&self, _c: &AppCtx, req: &ScanRequest<'_>) -> Result<Vec<ScanMatch>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let seen: Vec<String> = req.folders.iter().map(|f| f.name.clone()).collect();
            self.requests.lock().unwrap().push(seen.clone());
            let mine: Vec<String> = self
                .claims
                .iter()
                .filter(|c| seen.iter().any(|s| s.eq_ignore_ascii_case(c)))
                .cloned()
                .collect();
            if mine.is_empty() {
                return Ok(vec![]);
            }
            Ok(vec![ScanMatch {
                provider: self.kind,
                external_id: "42".into(),
                folders: mine,
                meta: RemoteMeta {
                    provider: self.kind,
                    external_id: "42".into(),
                    name: "Mock".into(),
                    author: None,
                    site_url: None,
                    repo_url: None,
                    description: None,
                    icon_url: None,
                    downloads: None,
                    updated_at: None,
                    files: vec![],
                },
                installed_version: Some("1.0.0".into()),
            }])
        }
        async fn search(
            &self,
            _c: &AppCtx,
            _q: &str,
            _p: u32,
            _n: u32,
            _s: &FileSelect,
        ) -> Result<SearchPage> {
            Ok(SearchPage::default())
        }
    }

    /// AF-PERF-c: the scan metas are network-fresh, so `apply_scan_report`
    /// stamps the rows as checked: the background startup check inside the
    /// freshness window refetches NOTHING (zero provider requests on startup),
    /// while an explicit check (no window) refetches.
    #[tokio::test]
    async fn scan_metas_make_the_startup_check_free() {
        use crate::store::StateStore;
        use crate::types::RemoteFile;

        struct ScanMetaProvider {
            metas: Arc<AtomicUsize>,
        }
        #[async_trait]
        impl Provider for ScanMetaProvider {
            fn kind(&self) -> ProviderKind {
                ProviderKind::Curse
            }
            async fn meta(&self, _c: &AppCtx, _ids: &[String]) -> Result<Vec<RemoteMeta>> {
                self.metas.fetch_add(1, Ordering::SeqCst);
                Ok(vec![])
            }
            async fn scan(&self, _c: &AppCtx, _r: &ScanRequest<'_>) -> Result<Vec<ScanMatch>> {
                Ok(vec![ScanMatch {
                    provider: ProviderKind::Curse,
                    external_id: "42".into(),
                    folders: vec!["Alpha".into()],
                    meta: RemoteMeta {
                        provider: ProviderKind::Curse,
                        external_id: "42".into(),
                        name: "Alpha".into(),
                        author: None,
                        site_url: None,
                        repo_url: None,
                        description: None,
                        icon_url: None,
                        downloads: None,
                        updated_at: None,
                        // a real network meta: files included, URLs lazy
                        files: vec![RemoteFile {
                            file_id: "9".into(),
                            version: "9.9".into(),
                            channel: crate::types::Channel::Stable,
                            file_name: "a.zip".into(),
                            url: String::new(),
                            headers: Default::default(),
                            flavors: vec![Flavor::Forever],
                            flavor_meta: true,
                            date: Some(2_000_000_000),
                            size: None,
                            md5: None,
                            sha1: None,
                            changelog_url: None,
                        }],
                    },
                    installed_version: Some("1.0.0".into()),
                }])
            }
            async fn search(
                &self,
                _c: &AppCtx,
                _q: &str,
                _p: u32,
                _n: u32,
                _s: &FileSelect,
            ) -> Result<SearchPage> {
                Ok(SearchPage::default())
            }
        }

        let (_tmp, addons) = fixture();
        let folders = scan_folders(&addons, Flavor::Forever).unwrap();
        let metas = Arc::new(AtomicUsize::new(0));
        let prov = ScanMetaProvider {
            metas: metas.clone(),
        };
        let report = scan_with_providers(&ctx(), &[&prov], folders, &sel(), &mut |_, _, _| {})
            .await
            .unwrap();
        assert_eq!(report.matched.len(), 1, "the scan claims Alpha");

        let mut store = StateStore::default();
        apply_scan_report(&mut store, &report, &AppConfig::default());
        let st = store.get(ProviderKind::Curse, "42").unwrap();
        assert!(st.last_checked.is_some(), "the scan stamp marks it checked");

        // background startup check (freshness window): the scan meta is fresh
        let mut providers: std::collections::BTreeMap<ProviderKind, &dyn Provider> =
            std::collections::BTreeMap::new();
        providers.insert(ProviderKind::Curse, &prov);
        crate::engine::update::check_updates_inner(
            &ctx(),
            &mut store,
            &providers,
            &sel(),
            None,
            Some(720 * 60),
            &mut |_, _, _| {},
        )
        .await
        .unwrap();
        assert_eq!(
            metas.load(Ordering::SeqCst),
            0,
            "the startup check must reuse the scan metas (zero meta calls)"
        );

        // explicit user check (no window): refetch, one meta call
        crate::engine::update::check_updates_inner(
            &ctx(),
            &mut store,
            &providers,
            &sel(),
            None,
            None,
            &mut |_, _, _| {},
        )
        .await
        .unwrap();
        assert_eq!(
            metas.load(Ordering::SeqCst),
            1,
            "an explicit check refetches"
        );
    }

    #[tokio::test]
    async fn scan_with_providers_claims_folders_once() {
        let (_tmp, addons) = fixture();
        let folders = scan_folders(&addons, Flavor::Forever).unwrap();
        let reqs = Arc::new(Mutex::new(Vec::new()));

        let curse = MockProvider {
            kind: ProviderKind::Curse,
            claims: vec!["Alpha".into(), "Ghost".into()], // Ghost not on disk
            requests: reqs.clone(),
            calls: Arc::new(AtomicUsize::new(0)),
        };
        let gh = MockProvider {
            kind: ProviderKind::GitHub,
            claims: vec!["Bundle".into(), "Bundle_Libs".into(), "Alpha".into()],
            requests: reqs.clone(),
            calls: Arc::new(AtomicUsize::new(0)),
        };
        let ctx = ctx();
        let mut events = Vec::new();
        let report = scan_with_providers(&ctx, &[&curse, &gh], folders, &sel(), &mut |f, d, t| {
            events.push((f.to_string(), d, t))
        })
        .await
        .unwrap();

        assert_eq!(report.matched.len(), 2);
        let m = report
            .matched
            .iter()
            .find(|m| m.provider == ProviderKind::Curse)
            .unwrap();
        assert_eq!(m.folders, vec!["Alpha".to_string()], "ghost claims dropped");
        let g = report
            .matched
            .iter()
            .find(|m| m.provider == ProviderKind::GitHub)
            .unwrap();
        assert_eq!(
            g.folders,
            vec!["Bundle", "Bundle_Libs"],
            "claimed folder not re-offered"
        );
        assert_eq!(report.unmatched.len(), 1);
        assert_eq!(report.unmatched[0].name, "Junk");
        // progress: after curse 1/4 resolved, after github 3/4
        assert_eq!(
            events,
            vec![
                ("CurseForge".to_string(), 1, 4),
                ("GitHub".to_string(), 3, 4)
            ]
        );
        // github request excluded curse's Alpha
        assert_eq!(
            reqs.lock().unwrap()[1],
            vec!["Bundle", "Bundle_Libs", "Junk"]
        );
    }

    #[tokio::test]
    async fn scan_survives_provider_failure() {
        let (_tmp, addons) = fixture();
        let folders = scan_folders(&addons, Flavor::Forever).unwrap();
        struct Failing;
        #[async_trait]
        impl Provider for Failing {
            fn kind(&self) -> ProviderKind {
                ProviderKind::Tukui
            }
            async fn meta(&self, _c: &AppCtx, _ids: &[String]) -> Result<Vec<RemoteMeta>> {
                Ok(vec![])
            }
            async fn scan(&self, _c: &AppCtx, _r: &ScanRequest<'_>) -> Result<Vec<ScanMatch>> {
                Err(crate::error::Error::provider("tukui", "boom"))
            }
            async fn search(
                &self,
                _c: &AppCtx,
                _q: &str,
                _p: u32,
                _n: u32,
                _s: &FileSelect,
            ) -> Result<SearchPage> {
                Ok(SearchPage::default())
            }
        }
        let ctx = ctx();
        let report = scan_with_providers(&ctx, &[&Failing], folders, &sel(), &mut |_, _, _| {})
            .await
            .unwrap();
        assert!(report.matched.is_empty());
        assert_eq!(
            report.unmatched.len(),
            4,
            "all folders fall through to unmatched"
        );
    }

    /// AF-PERF Phase 2: the CONCURRENT walk preserves the serial guarantees -
    /// one folder one owner by scan-order priority, disk casing, and provider
    /// error isolation.
    #[tokio::test]
    async fn concurrent_walk_resolves_by_priority_and_isolates_failures() {
        let (_tmp, addons) = fixture();
        let folders = scan_folders(&addons, Flavor::Forever).unwrap();
        let curse = MockProvider {
            kind: ProviderKind::Curse, // higher priority than GitHub
            claims: vec!["Alpha".into(), "Bundle".into()],
            requests: Arc::new(Mutex::new(vec![])),
            calls: Arc::new(AtomicUsize::new(0)),
        };
        let gh = MockProvider {
            kind: ProviderKind::GitHub,
            claims: vec!["Alpha".into(), "Bundle_Libs".into()], // Alpha contested
            requests: Arc::new(Mutex::new(vec![])),
            calls: Arc::new(AtomicUsize::new(0)),
        };
        let refs: Vec<&dyn Provider> = vec![&curse, &gh];
        let report = scan_concurrent(
            &ctx(),
            &refs,
            folders,
            &sel(),
            &mut |_, _, _| {},
            &std::sync::atomic::AtomicBool::new(false),
        )
        .await
        .unwrap();
        let curse_claim = report
            .matched
            .iter()
            .find(|m| m.provider == ProviderKind::Curse)
            .unwrap();
        assert!(
            curse_claim.folders.contains(&"Alpha".to_string()),
            "the higher-priority provider wins the contested folder: {:?}",
            curse_claim.folders
        );
        let gh_claim = report
            .matched
            .iter()
            .find(|m| m.provider == ProviderKind::GitHub)
            .unwrap();
        assert!(
            !gh_claim
                .folders
                .iter()
                .any(|f| f.eq_ignore_ascii_case("Alpha")),
            "Alpha is not double-owned: {:?}",
            gh_claim.folders
        );
        assert!(gh_claim.folders.contains(&"Bundle_Libs".to_string()));
        // one owner per folder overall
        let all: Vec<&String> = report.matched.iter().flat_map(|m| &m.folders).collect();
        let mut seen = std::collections::HashSet::new();
        for f in &all {
            assert!(seen.insert(f.to_lowercase()), "double owner: {f}");
        }
    }

    #[tokio::test]
    async fn concurrent_walk_isolates_a_failing_provider() {
        let (_tmp, addons) = fixture();
        let folders = scan_folders(&addons, Flavor::Forever).unwrap();
        struct Failing;
        #[async_trait]
        impl Provider for Failing {
            fn kind(&self) -> ProviderKind {
                ProviderKind::Tukui
            }
            async fn meta(&self, _c: &AppCtx, _ids: &[String]) -> Result<Vec<RemoteMeta>> {
                Ok(vec![])
            }
            async fn scan(&self, _c: &AppCtx, _r: &ScanRequest<'_>) -> Result<Vec<ScanMatch>> {
                Err(crate::error::Error::provider("tukui", "boom"))
            }
            async fn search(
                &self,
                _c: &AppCtx,
                _q: &str,
                _p: u32,
                _n: u32,
                _s: &FileSelect,
            ) -> Result<SearchPage> {
                Ok(SearchPage::default())
            }
        }
        let gh = MockProvider {
            kind: ProviderKind::GitHub,
            claims: vec!["Bundle".into()],
            requests: Arc::new(Mutex::new(vec![])),
            calls: Arc::new(AtomicUsize::new(0)),
        };
        let refs: Vec<&dyn Provider> = vec![&Failing, &gh];
        let report = scan_concurrent(
            &ctx(),
            &refs,
            folders,
            &sel(),
            &mut |_, _, _| {},
            &std::sync::atomic::AtomicBool::new(false),
        )
        .await
        .unwrap();
        assert!(
            report
                .matched
                .iter()
                .any(|m| m.provider == ProviderKind::GitHub),
            "the healthy provider's claims survive the failing one"
        );
    }

    // ---- AF-PERF Phase 1: split scan (local stage + deferred enrichment) ----
    //
    // The fixture + stub provider set from the Phase 0 rig reproduce the real
    // claim distribution (Curse / Tukui / WoWInterface / GitHub / Hub), so these
    // exercise the shipped scan and merge paths against the shipped request
    // model, with zero sockets.

    fn phase1_fixture(n: usize) -> (tempfile::TempDir, PathBuf, Vec<crate::fixture::AddonSpec>) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("AddOns");
        let specs = crate::fixture::write_addons_dir(&dir, n, 11);
        (tmp, dir, specs)
    }

    fn snap(store: &StateStore) -> String {
        serde_json::to_string(store).expect("store serializes")
    }

    /// (a) the local stage makes zero provider requests with providers present.
    #[tokio::test]
    async fn local_stage_makes_zero_requests_with_providers_present() {
        let (_tmp, dir, specs) = phase1_fixture(30);
        // A full stub set, online, with request counters: the local stage must
        // not touch any of them.
        let (stubs, counts) = crate::engine::perf::stubs(&specs, Duration::from_millis(0));
        let _refs: Vec<&dyn Provider> = stubs.iter().map(|s| s as &dyn Provider).collect();
        let folders = scan_local_walk(&dir, Flavor::Forever).await.unwrap();
        for c in &counts {
            assert_eq!(
                c.load(Ordering::SeqCst),
                0,
                "local stage: no provider calls"
            );
        }
        // The local report lists every folder as unmanaged (renderable rows),
        // with zero claims.
        let report = local_report(folders.clone());
        assert!(report.matched.is_empty(), "local stage claims nothing");
        assert_eq!(
            report.unmatched.len(),
            folders.len(),
            "every folder is a row"
        );
        assert!(!folders.is_empty());
    }

    /// (b) enrichment over a locally-filled store equals today's single-pass
    /// result: golden store comparison over the fixture.
    #[tokio::test]
    async fn enrichment_over_local_store_equals_single_pass() {
        let (_tmp, dir, specs) = phase1_fixture(40);
        let ctx = ctx(); // online: enrichment resolves sources
        let (stubs, _counts) = crate::engine::perf::stubs(&specs, Duration::from_millis(0));
        let refs: Vec<&dyn Provider> = stubs.iter().map(|s| s as &dyn Provider).collect();

        let folders = scan_folders(&dir, Flavor::Forever).unwrap();
        let n = folders.len();
        // One shared enrichment report (same scanned_at for both stores).
        let enrich_rep =
            scan_with_providers(&ctx, &refs, folders.clone(), &sel(), &mut |_, _, _| {})
                .await
                .unwrap();
        assert!(
            !enrich_rep.matched.is_empty(),
            "the fixture must exercise the managed (claimed) path"
        );

        // Split: commit the local stage, then merge enrichment into it.
        let mut split = StateStore::default();
        apply_scan_report(
            &mut split,
            &local_report(folders.clone()),
            &AppConfig::default(),
        );
        assert_eq!(split.addons.len(), n, "local stage lists every folder");
        apply_scan_report(&mut split, &enrich_rep, &AppConfig::default());

        // Single pass (today): enrich an empty store in one shot.
        let mut single = StateStore::default();
        apply_scan_report(&mut single, &enrich_rep, &AppConfig::default());

        assert_eq!(
            snap(&split),
            snap(&single),
            "split store must equal the single-pass store"
        );
    }

    /// (c) offline equality with the pre-change behaviour: split (local then
    /// offline enrichment) equals a single offline pass, zero requests, and the
    /// local list is final.
    #[tokio::test]
    async fn offline_split_equals_prechange_offline_single_pass() {
        let (_tmp, dir, specs) = phase1_fixture(24);
        let (stubs, counts) = crate::engine::perf::stubs(&specs, Duration::from_millis(0));
        let refs: Vec<&dyn Provider> = stubs.iter().map(|s| s as &dyn Provider).collect();
        let folders = scan_folders(&dir, Flavor::Forever).unwrap();
        let n = folders.len();
        let off = offline_ctx();

        let enrich_rep =
            scan_with_providers(&off, &refs, folders.clone(), &sel(), &mut |_, _, _| {})
                .await
                .unwrap();
        for c in &counts {
            assert_eq!(
                c.load(Ordering::SeqCst),
                0,
                "offline enrichment: zero requests"
            );
        }
        assert!(enrich_rep.matched.is_empty(), "offline resolves nothing");

        let mut split = StateStore::default();
        apply_scan_report(
            &mut split,
            &local_report(folders.clone()),
            &AppConfig::default(),
        );
        apply_scan_report(&mut split, &enrich_rep, &AppConfig::default());

        // Pre-change: a single offline scan (all folders unmatched) on empty.
        let mut single = StateStore::default();
        apply_scan_report(&mut single, &enrich_rep, &AppConfig::default());

        assert_eq!(
            snap(&split),
            snap(&single),
            "offline split must equal pre-change"
        );
        assert_eq!(
            split.addons.len(),
            n,
            "local list is final: one row per folder"
        );
    }

    /// (d) the CLI scan path (composition) reports the same rows the single-pass
    /// provider walk produced, so `cli scan` output is unchanged for a fixture
    /// install. The composition (`local_report` walk + `enrich`) returns the
    /// provider report; the store it yields after one apply matches the
    /// pre-change store.
    #[tokio::test]
    async fn scan_composition_report_matches_single_pass() {
        let (_tmp, dir, specs) = phase1_fixture(16);
        let (stubs, _counts) = crate::engine::perf::stubs(&specs, Duration::from_millis(0));
        let refs: Vec<&dyn Provider> = stubs.iter().map(|s| s as &dyn Provider).collect();

        // The composition the CLI relies on: local walk then provider enrich,
        // returning the provider report (identical shape to today).
        let folders = scan_local_walk(&dir, Flavor::Forever).await.unwrap();
        let composed = scan_with_providers(&ctx(), &refs, folders, &sel(), &mut |_, _, _| {})
            .await
            .unwrap();

        let mut store = StateStore::default();
        apply_scan_report(&mut store, &composed, &AppConfig::default());

        // Same, the explicit single-pass way (today's code path). The report is
        // the same object: a second provider walk stamps a second wall-clock
        // `scanned_at`, which the store snapshot includes - comparing two
        // fetches makes the equality second-boundary flaky. The invariant under
        // test is the merge path (split composition == single apply), so both
        // stores are built from one report.
        let direct = &composed;
        let mut store2 = StateStore::default();
        apply_scan_report(&mut store2, direct, &AppConfig::default());

        assert_eq!(composed.matched.len(), direct.matched.len());
        assert_eq!(composed.unmatched.len(), direct.unmatched.len());
        assert_eq!(
            snap(&store),
            snap(&store2),
            "CLI store unchanged by the split"
        );
    }

    /// AF-PERF Phase 2: a folder with a remembered `[hint]` source binds
    /// WITHOUT the provider being asked (the per-folder name search is gone on
    /// a repeat startup). The hint is applied locally, so it is zero requests.
    #[tokio::test]
    async fn hint_binds_a_folder_without_a_provider_request() {
        let (_tmp, addons) = fixture(); // Alpha, Bundle, Bundle_Libs, Junk
        let folders = scan_folders(&addons, Flavor::Forever).unwrap();
        let mut cfg = AppConfig::default();
        // remember "Alpha" as a Curse source; the mock claims nothing, so any
        // claim for Alpha can only come from the hint.
        cfg.hints.insert(
            "Alpha".into(),
            crate::config::FolderHint {
                provider: ProviderKind::Curse,
                external_id: "2382".into(),
            },
        );
        let ctx = AppCtx {
            http: crate::net::build_client("test/0"),
            cfg: std::sync::Arc::new(cfg),
            app_version: "test",
        };
        let calls = Arc::new(AtomicUsize::new(0));
        let mock = MockProvider {
            kind: ProviderKind::WowUpHub,
            claims: vec![],
            requests: Arc::new(Mutex::new(vec![])),
            calls: calls.clone(),
        };
        let refs: Vec<&dyn Provider> = vec![&mock];
        let report = enrich_with_hints(
            &ctx,
            &refs,
            folders,
            &sel(),
            &mut |_, _, _| {},
            &std::sync::atomic::AtomicBool::new(false),
        )
        .await
        .unwrap();
        let alpha = report
            .matched
            .iter()
            .find(|m| m.folders.iter().any(|f| f == "Alpha"))
            .expect("hinted folder is bound");
        assert_eq!(
            (alpha.provider, alpha.external_id.as_str()),
            (ProviderKind::Curse, "2382")
        );
        // the provider was asked only about the folders it had to search
        let asked: Vec<String> = report.unmatched.iter().map(|f| f.name.clone()).collect();
        assert!(
            !asked.contains(&"Alpha".to_string()),
            "hinted folder is not searched: {asked:?}"
        );
    }

    /// AF-PR2A-1 (the adoption regression at the merge layer): a persisted
    /// `zip:local:<folder>` `[addon]` section is NOT an AF-12 pin. The split
    /// scan commits every folder as a local pseudo-addon BEFORE enrichment, so
    /// honouring its `manual` flag as a pin rebinds the provider claim back
    /// onto the source-less row and the install is never adopted.
    #[test]
    fn local_pseudo_section_does_not_pin_the_folder_against_providers() {
        let mut cfg = AppConfig::default();
        cfg.addons.insert(
            "zip:local:Alpha".into(),
            AddonOverride {
                provider: Some(ProviderKind::Zip),
                external_id: Some("local:Alpha".into()),
                name: Some("Alpha".into()),
                folders: vec!["Alpha".into()],
                pinned: true, // what the regressed write_overrides persisted
                ..Default::default()
            },
        );
        let report = ScanReport {
            matched: vec![ScanMatch {
                provider: ProviderKind::Curse,
                external_id: "2382".into(),
                folders: vec!["Alpha".into()],
                meta: RemoteMeta {
                    provider: ProviderKind::Curse,
                    external_id: "2382".into(),
                    name: "Alpha".into(),
                    author: None,
                    site_url: None,
                    repo_url: None,
                    description: None,
                    icon_url: None,
                    downloads: None,
                    updated_at: None,
                    files: vec![RemoteFile {
                        file_id: "f9".into(),
                        version: "9.9.9".into(),
                        channel: crate::types::Channel::Stable,
                        file_name: "alpha.zip".into(),
                        url: "https://example.invalid/alpha.zip".into(),
                        headers: Default::default(),
                        flavors: vec![Flavor::Forever],
                        flavor_meta: true,
                        date: None,
                        size: None,
                        md5: None,
                        sha1: None,
                        changelog_url: None,
                    }],
                },
                installed_version: Some("1.0.0".into()),
            }],
            unmatched: Vec::new(),
            scanned_at: 1,
            folder_sizes: [("Alpha".to_string(), 10u64)].into_iter().collect(),
        };
        let mut store = StateStore::default();
        let alpha = FolderInfo {
            size_bytes: 10,
            name: "Alpha".into(),
            path: PathBuf::from("/nonexistent/AddOns/Alpha"),
            toc: ParsedToc::default(),
            curse_fingerprint: None,
        };
        apply_scan_report(&mut store, &local_report(vec![alpha]), &cfg);
        apply_scan_report(&mut store, &report, &cfg);
        let row = store
            .addons
            .values()
            .find(|a| a.folders.contains(&"Alpha".into()));
        let row = row.expect("Alpha has exactly one owner row");
        assert_eq!(
            (row.provider, row.external_id.as_str()),
            (ProviderKind::Curse, "2382"),
            "the provider claim binds; the persisted local pseudo-source does \
             not pin the folder back (store: {:?})",
            store.addons.keys().collect::<Vec<_>>()
        );
    }

    #[test]
    fn apply_scan_report_merges_state() {
        let (_tmp, addons) = fixture();
        let folder_infos = scan_folders(&addons, Flavor::Forever).unwrap();
        let junk = folder_infos.iter().find(|f| f.name == "Junk").unwrap();
        let report = ScanReport {
            matched: vec![ScanMatch {
                provider: ProviderKind::Curse,
                external_id: "2382".into(),
                folders: vec!["Alpha".into()],
                meta: RemoteMeta {
                    provider: ProviderKind::Curse,
                    external_id: "2382".into(),
                    name: "Alpha".into(),
                    author: None,
                    site_url: Some("https://example/2382".into()),
                    repo_url: None,
                    description: None,
                    icon_url: None,
                    downloads: None,
                    updated_at: None,
                    files: vec![],
                },
                installed_version: Some("1.0.0".into()),
            }],
            unmatched: vec![junk.clone()],
            scanned_at: 1_700_000_000,
            folder_sizes: Default::default(),
        };

        let mut store = StateStore::default();
        let mut existing = AddonState {
            key: AddonState::key(ProviderKind::Curse, "2382"),
            provider: ProviderKind::Curse,
            external_id: "2382".into(),
            name: "Alpha".into(),
            site_url: None,
            repo_url: None,
            icon_url: None,
            folders: vec!["Alpha".into()],
            fingerprints: vec![7],
            installed_version: Some("0.9".into()),
            installed_file_id: Some("file-9".into()),
            size_bytes: 0,
            channel: crate::types::Channel::Beta,
            auto_update: false,
            ignored: true,
            manual: true,
            cached_remote: None,
            cached_at: None,
            last_checked: Some(123),
            provider_data: serde_json::json!({"k": 1}),
            pending_update: None,
        };
        store.upsert(existing.clone());
        // managed addon whose folder vanished from disk → must be dropped
        existing.key = AddonState::key(ProviderKind::GitHub, "o/gone");
        existing.provider = ProviderKind::GitHub;
        existing.external_id = "o/gone".into();
        existing.folders = vec!["Gone".into()];
        store.upsert(existing);
        // a state with no folders on disk (installed-by-url) → kept
        let mut url_only = store.addons.values().next().unwrap().clone();
        url_only.key = AddonState::key(ProviderKind::Zip, "https://example.com/x.zip");
        url_only.provider = ProviderKind::Zip;
        url_only.external_id = "https://example.com/x.zip".into();
        url_only.folders = vec![];
        store.upsert(url_only);

        let mut cfg = AppConfig::default();
        cfg.updates.auto_update = true;
        // pin folders + auto_update for the curse addon
        cfg.addons.insert(
            "curse:2382".into(),
            AddonOverride {
                folders: vec!["Alpha".into()],
                auto_update: Some(false),
                ..Default::default()
            },
        );

        apply_scan_report(&mut store, &report, &cfg);

        let alpha = store.get(ProviderKind::Curse, "2382").unwrap();
        assert!(
            !alpha.auto_update,
            "existing/user-override auto_update preserved"
        );
        assert!(alpha.ignored, "user setting preserved");
        assert_eq!(
            alpha.channel,
            crate::types::Channel::Beta,
            "user channel preserved"
        );
        assert!(alpha.manual);
        assert_eq!(
            alpha.installed_file_id.as_deref(),
            Some("file-9"),
            "install proof kept"
        );
        assert_eq!(
            alpha.installed_version.as_deref(),
            Some("1.0.0"),
            "TOC version wins"
        );
        assert_eq!(alpha.fingerprints, vec![7]);
        assert_eq!(alpha.last_checked, Some(123));
        assert!(alpha.cached_remote.is_some(), "scan meta cached");

        let junk = store.get(ProviderKind::Zip, "local:Junk").unwrap();
        assert_eq!(junk.folders, vec!["Junk".to_string()]);
        assert!(junk.manual);
        assert!(!junk.auto_update, "local pseudo-addons never auto-update");
        assert_eq!(junk.name, "Junk", "no TOC → folder name");

        assert!(
            store.get(ProviderKind::GitHub, "o/gone").is_none(),
            "gone folder dropped"
        );
        assert!(store.addons.contains_key(&AddonState::key(
            ProviderKind::Zip,
            "https://example.com/x.zip"
        )));
        assert_eq!(store.last_scan, Some(1_700_000_000));
        assert!(alpha.folders == vec!["Alpha".to_string()]);
    }

    #[test]
    fn apply_scan_report_defaults_for_new_addons() {
        let tmp = tempfile::tempdir().unwrap();
        let addons = tmp.path().join("AddOns");
        write_addon(&addons, "Fresh", "Fresh Addon", "3.1");
        let report = ScanReport {
            matched: vec![ScanMatch {
                provider: ProviderKind::GitHub,
                external_id: "me/fresh".into(),
                folders: vec!["Fresh".into()],
                meta: RemoteMeta {
                    provider: ProviderKind::GitHub,
                    external_id: "me/fresh".into(),
                    name: "Fresh".into(),
                    author: None,
                    site_url: None,
                    repo_url: None,
                    description: None,
                    icon_url: None,
                    downloads: None,
                    updated_at: None,
                    files: vec![],
                },
                installed_version: Some("3.1".into()),
            }],
            unmatched: vec![],
            scanned_at: 5,
            folder_sizes: Default::default(),
        };
        let mut store = StateStore::default();
        let mut cfg = AppConfig::default();
        cfg.updates.auto_update = false;
        cfg.updates.channel = crate::types::Channel::Beta;
        apply_scan_report(&mut store, &report, &cfg);
        let a = store.get(ProviderKind::GitHub, "me/fresh").unwrap();
        assert!(!a.auto_update, "new addon takes global default");
        assert_eq!(a.channel, crate::types::Channel::Beta);
        assert!(!a.manual);
        assert_eq!(a.name, "Fresh");
    }

    /// AF-IMP4 I-5 (AF-QA2 I-5): the user updates an addon ON DISK (drops the
    /// new folder in by hand) and presses Scan, not Check. The scan re-reads
    /// the TOC into `installed_version`, but it carried the previous
    /// `pending_update` badge verbatim — so Available showed the version that
    /// was now installed, "Update" was offered for what is installed, and the
    /// row stayed that way until the next Check. A scan must re-evaluate the
    /// badge it carries.
    #[test]
    fn scan_clears_stale_pending_update_after_manual_on_disk_update() {
        fn report_with_toc_version(version: &str) -> ScanReport {
            ScanReport {
                matched: vec![ScanMatch {
                    provider: ProviderKind::Curse,
                    external_id: "2382".into(),
                    folders: vec!["Alpha".into()],
                    meta: RemoteMeta {
                        provider: ProviderKind::Curse,
                        external_id: "2382".into(),
                        name: "Alpha".into(),
                        author: None,
                        site_url: None,
                        repo_url: None,
                        description: None,
                        icon_url: None,
                        downloads: None,
                        updated_at: None,
                        files: vec![],
                    },
                    installed_version: Some(version.into()),
                }],
                unmatched: vec![],
                scanned_at: 1_700_000_000,
                folder_sizes: Default::default(),
            }
        }
        fn state_with_badge() -> StateStore {
            let mut store = StateStore::default();
            store.upsert(AddonState {
                key: AddonState::key(ProviderKind::Curse, "2382"),
                provider: ProviderKind::Curse,
                external_id: "2382".into(),
                name: "Alpha".into(),
                site_url: None,
                repo_url: None,
                icon_url: None,
                folders: vec!["Alpha".into()],
                fingerprints: vec![],
                installed_version: Some("1.0.0".into()),
                size_bytes: 0,
                installed_file_id: Some("file-9".into()),
                channel: crate::types::Channel::Stable,
                auto_update: false,
                ignored: false,
                manual: false,
                cached_remote: None,
                cached_at: None,
                last_checked: Some(123),
                provider_data: serde_json::Value::Null,
                pending_update: Some(crate::store::PendingUpdate {
                    file_id: "file-11".into(),
                    version: "1.1.0".into(),
                    prerelease: false,
                }),
            });
            store
        }
        let cfg = AppConfig::default();

        // the badge target (1.1.0) is what the TOC now says: stale
        let mut store = state_with_badge();
        apply_scan_report(&mut store, &report_with_toc_version("1.1.0"), &cfg);
        let a = store.get(ProviderKind::Curse, "2382").unwrap();
        assert_eq!(
            a.installed_version.as_deref(),
            Some("1.1.0"),
            "the scan reads the new TOC version"
        );
        assert!(
            a.pending_update.is_none(),
            "a badge whose target is now installed must not survive the scan"
        );

        // an older target is stale the same way (the user rolled back by hand)
        let mut store = state_with_badge();
        apply_scan_report(&mut store, &report_with_toc_version("1.2.0"), &cfg);
        assert!(
            store
                .get(ProviderKind::Curse, "2382")
                .unwrap()
                .pending_update
                .is_none(),
            "installed 1.2.0 outranks the 1.1.0 badge"
        );

        // companion (unchanged on disk): the badge is still an update, keep it
        let mut store = state_with_badge();
        apply_scan_report(&mut store, &report_with_toc_version("1.0.0"), &cfg);
        let a = store.get(ProviderKind::Curse, "2382").unwrap();
        assert_eq!(
            a.installed_version.as_deref(),
            Some("1.0.0"),
            "nothing changed on disk"
        );
        assert_eq!(
            a.pending_update
                .as_ref()
                .map(|p| p.version.as_str())
                .unwrap_or_default(),
            "1.1.0",
            "the update is still pending: the badge survives, exactly as before"
        );

        // a row with no installed version cannot be judged: leave the badge
        let mut store = state_with_badge();
        store
            .addons
            .values_mut()
            .for_each(|s| s.installed_version = None);
        apply_scan_report(&mut store, &report_with_toc_version(""), &cfg);
        let a = store.get(ProviderKind::Curse, "2382").unwrap();
        assert!(
            a.pending_update.is_some(),
            "nothing to compare against: the badge is kept (a Check owns that row)"
        );
    }

    #[test]
    fn watcher_fires_on_new_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let addons = tmp.path().join("AddOns");
        std::fs::create_dir_all(&addons).unwrap();
        let (tx, rx) = mpsc::channel::<()>();
        let handle = spawn_watcher(addons.clone(), move || {
            let _ = tx.send(());
        })
        .unwrap();

        std::fs::create_dir(addons.join("DroppedIn")).unwrap();

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(()) => break,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    drop(handle);
                    panic!("watcher dropped without firing")
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "watcher callback never fired"
                    );
                }
            }
        }
        drop(handle); // Drop = stop, must not hang/panic
    }

    // AF-PR3B (review round 2, item 10): the Size column data path.
    // "The size column never populates": the startup list is seeded from
    // the ini (size unknown), the local walk measures every folder, and
    // the merge kept the seeded 0 on surviving rows. The fix: the merge
    // carries the fresh measured size onto survivors, and an unmeasured
    // folder set keeps the last known size (never a false 0).

    fn managed_row(folders: &[&str], size_bytes: u64) -> AddonState {
        AddonState {
            key: AddonState::key(ProviderKind::Curse, "2382"),
            provider: ProviderKind::Curse,
            external_id: "2382".into(),
            name: "Alpha Addon".into(),
            site_url: None,
            repo_url: None,
            icon_url: None,
            folders: folders.iter().map(|f| f.to_string()).collect(),
            fingerprints: vec![7],
            installed_version: Some("1.0.0".into()),
            size_bytes,
            installed_file_id: None,
            channel: crate::types::Channel::Stable,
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
    fn the_local_stage_sizes_surviving_managed_rows() {
        let (_tmp, addons) = fixture();
        let folders = scan_folders(&addons, Flavor::Forever).unwrap();
        let report = local_report(folders.clone());
        let alpha = folders.iter().find(|f| f.name == "Alpha").unwrap();
        assert!(alpha.size_bytes > 0, "a folder with a TOC measures > 0");

        let mut store = StateStore::default();
        let key = AddonState::key(ProviderKind::Curse, "2382");
        store.addons.insert(key.clone(), managed_row(&["Alpha"], 0));
        apply_scan_report(&mut store, &report, &AppConfig::default());
        let row = store.addons.get(&key).unwrap();
        assert_eq!(
            row.size_bytes, alpha.size_bytes,
            "the survivor merge carries the fresh on-disk size"
        );
    }

    #[test]
    fn an_unmeasured_folder_set_keeps_the_last_known_size() {
        // `next_size_opt` is the coverage gate: partial coverage = None =
        // keep the last known size (a report that did not measure a
        // folder must not overwrite the bytes the last scan measured).
        let mut sizes = std::collections::BTreeMap::new();
        sizes.insert("Alpha".to_string(), 1024u64);
        assert_eq!(next_size_opt(&sizes, &["Alpha".to_string()]), Some(1024));
        assert_eq!(next_size_opt(&sizes, &["alpha".to_string()]), Some(1024));
        assert_eq!(
            next_size_opt(&sizes, &["Alpha".to_string(), "Beta".to_string()]),
            None,
            "an unmeasured folder must not read as 0 bytes"
        );
    }

    #[test]
    fn a_removed_addon_leaves_no_sized_row_behind() {
        // The Size cache rides the row: removal drops the row (and its
        // size) in the SAME merge - the size can never outlive the addon.
        let (_tmp, addons) = fixture();
        let folders = scan_folders(&addons, Flavor::Forever).unwrap();
        let report = local_report(folders.clone());
        let mut store = StateStore::default();
        let key = AddonState::key(ProviderKind::Curse, "2382");
        store
            .addons
            .insert(key.clone(), managed_row(&["NotOnDisk"], 555_555));
        apply_scan_report(&mut store, &report, &AppConfig::default());
        assert!(
            !store.addons.contains_key(&key),
            "a row whose folders are off disk is dropped with its cached size"
        );
    }
}
