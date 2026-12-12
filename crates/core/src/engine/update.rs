//! Update checking + auto-update queue: batch metadata fetch per provider,
//! file picking, update-needed logic, sequential apply, backup pruning.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures::future::BoxFuture;

use crate::error::Result;
use crate::providers::Registry;
use crate::store::{AddonState, PendingUpdate, StateStore};
use crate::types::{AppCtx, Channel, FileSelect, ProviderKind, RemoteFile, RemoteMeta};
use crate::util::{version_cmp, version_is_newer, version_key};

use super::install::{self, InstallProgress};

/// An addon with a newer remote file available.
#[derive(Clone, Debug)]
pub struct UpdateInfo {
    /// Store key (`provider:external_id`).
    pub key: String,
    pub name: String,
    pub current: Option<String>,
    /// The file to install.
    pub target: RemoteFile,
    /// Version of `target`.
    pub version: String,
}

/// Result of an `apply_updates` run.
#[derive(Clone, Debug, Default)]
pub struct ApplySummary {
    pub updated: usize,
    /// `(key, new version)` per successfully updated addon.
    pub updated_keys: Vec<(String, Option<String>)>,
    /// `(key, error message)` per failed addon.
    pub failed: Vec<(String, String)>,
    /// AF-UI2-C1 (AFUI-1b): the batch ended at a cooperative Stop boundary
    /// (a GUI Stop during an apply): the remaining addons were not fetched.
    /// The swap of the in-flight addon completed - Stop never lands mid-swap.
    pub cancelled: bool,
}

fn now_unix() -> i64 {
    chrono::Utc::now().timestamp()
}

/// Minimal meta for the install pipeline (name/provider/id; files not needed).
pub(crate) fn meta_stub_for(state: &AddonState) -> RemoteMeta {
    RemoteMeta {
        provider: state.provider,
        external_id: state.external_id.clone(),
        name: state.name.clone(),
        author: None,
        site_url: state.site_url.clone(),
        repo_url: state.repo_url.clone(),
        description: None,
        icon_url: state.icon_url.clone(),
        downloads: None,
        updated_at: None,
        files: vec![],
    }
}

/// Is `target` an update for this state?
///
/// - never installed by us (no `installed_file_id`) → yes
/// - same file id → no
/// - different file id: newer version → yes; incomparable versions → newer date
/// - different file id, not newer (and comparable) → no
pub(crate) fn update_needed(state: &AddonState, target: &RemoteFile) -> bool {
    is_update(
        state.installed_file_id.as_deref(),
        state.installed_version.as_deref(),
        &target.file_id,
        &target.version,
        target.date,
    )
}

/// THE update rule (AF-IMP4 I-5: factored out of [`update_needed`] so the
/// scan's stale-badge re-evaluation runs the SAME semantics, not a copy):
///
/// - never installed by us (no `installed_file_id`) → yes iff the target is
///   strictly newer than the TOC version (identity counts as up to date:
///   "1.60.28" matches published "1.60.28-forever", while "1.0.0c" vs "1.0.0d"
///   is a real update; AF-16: a provider lagging behind the user's 2.0 install
///   must not offer 1.0)
/// - same file id → no
/// - different file id: newer version → yes; incomparable versions → newer date
/// - different file id, not newer (and comparable) → no
pub(crate) fn is_update(
    installed_file_id: Option<&str>,
    installed_version: Option<&str>,
    target_file_id: &str,
    target_version: &str,
    target_date: Option<i64>,
) -> bool {
    let Some(installed) = installed_file_id else {
        // Never installed by us (freshly ingested addon): we only know the TOC
        // version. Only offer files that are strictly NEWER: an equal version
        // is up to date, and an older published version is a downgrade, not
        // an update (AF-16: a provider lagging behind the user's 2.0 install
        // must not offer 1.0).
        return installed_version
            // Identity counts as up to date: "1.60.28" matches published
            // "1.60.28-forever" (client suffix carries no ordering info), while
            // "1.0.0c" vs "1.0.0d" (letter suffixes) is a real update.
            .map(|v| version_cmp(v.trim(), target_version.trim()) == std::cmp::Ordering::Less)
            .unwrap_or(true);
    };
    if installed == target_file_id {
        return false;
    }
    let Some(current) = installed_version else {
        return true;
    };
    if version_key(target_version).is_empty() || version_key(current).is_empty() {
        // versions incomparable: trust the publish date
        target_date.unwrap_or(0) > 0
    } else {
        version_is_newer(target_version, current)
    }
}

/// AF-PR3C: the update target, allowing a PRERELEASE that is a genuine
/// update. The community ships the next release as a GitHub prerelease /
/// beta-channel file (the owner's AuctionMaster 11.9.3 -> 12.0.0-beta1):
/// for this audience a beta IS an available update — do not drop it. The
/// channel pick (`provider.pick` at the user's channel) is the baseline;
/// the all-channel pick is escalated to ONLY when it is strictly newer than
/// the channel pick AND is a real update by [`is_update`] (so a prerelease
/// of the user's exact release — `12.0.0-beta1` vs installed `12.0.0` —
/// stays identity, and stable wins ties). The escalated file keeps its
/// `channel` so the UI can mark the prerelease (the Available cell "beta"
/// chip).
fn pick_with_prerelease(
    provider: &dyn crate::types::Provider,
    meta: &RemoteMeta,
    sel: &FileSelect,
    state: &AddonState,
    picked: Option<RemoteFile>,
) -> Option<RemoteFile> {
    if sel.channel >= Channel::Alpha {
        return picked; // the channel already allows every prerelease tier
    }
    let all = FileSelect {
        channel: Channel::Alpha,
        ..sel.clone()
    };
    let Some(pre) = provider.pick(meta, &all) else {
        return picked;
    };
    if picked.as_ref().is_some_and(|p| p.file_id == pre.file_id) {
        return picked; // the channel pick already IS the newest file
    }
    let beats_channel_pick = match &picked {
        None => true,
        Some(p) => version_cmp(pre.version.trim(), p.version.trim()) == std::cmp::Ordering::Greater,
    };
    if beats_channel_pick
        && is_update(
            state.installed_file_id.as_deref(),
            state.installed_version.as_deref(),
            &pre.file_id,
            &pre.version,
            pre.date,
        )
    {
        Some(pre)
    } else {
        picked
    }
}

/// Result of a check: the updates found plus which provider sources failed,
/// so the caller never presents cached/failing data as a fresh complete check
/// (AF-18).
#[derive(Clone, Debug, Default)]
pub struct CheckOutcome {
    pub updates: Vec<UpdateInfo>,
    /// (provider label, error message) for sources that could not be reached
    pub failed: Vec<(String, String)>,
    /// AF-PERF Phase 3: `(addon key, error message)` for addons whose provider
    /// fetch failed - drives the persistent per-row Failed badge with the
    /// provider's text. Populated only for online fetch failures (an offline
    /// cache read is not a per-row failure).
    pub failed_keys: Vec<(String, String)>,
    /// true when the check ran in offline mode (cache only, never "up to date")
    pub offline: bool,
}

impl CheckOutcome {
    pub fn is_clean(&self) -> bool {
        !self.offline && self.failed.is_empty()
    }
}

/// Check for updates with the provider map injected (testable core of
/// [`check_updates`]).
///
/// `fresh_within` (AF-PERF Phase 2): when `Some(seconds)` and online, an addon
/// whose `last_checked` is inside that window is NOT re-fetched: its cached
/// metadata is reused and its timestamps left untouched, so a repeated startup
/// on an unchanged install issues `O(providers)` requests, not `O(addons)`.
/// `None` (an explicit user Check / CheckKeys) always re-fetches everything.
pub(crate) async fn check_updates_inner(
    ctx: &AppCtx,
    store: &mut StateStore,
    providers: &BTreeMap<ProviderKind, &dyn crate::types::Provider>,
    sel: &FileSelect,
    scope: Option<&std::collections::BTreeSet<String>>,
    fresh_within: Option<i64>,
    on_progress: &mut (dyn FnMut(&str, usize, usize) + Send),
) -> Result<CheckOutcome> {
    static CANCEL_NEVER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    check_updates_inner_cancelled(
        ctx,
        store,
        providers,
        sel,
        scope,
        fresh_within,
        on_progress,
        &CANCEL_NEVER,
    )
    .await
}

/// AF-PERF Phase 2: the check loop with a cooperative Stop flag. Cancellation
/// is checked at each provider boundary; on Stop the addons already checked
/// keep their results (a partial, honest check - never a hard failure).
#[allow(clippy::too_many_arguments)]
pub async fn check_updates_inner_cancelled(
    ctx: &AppCtx,
    store: &mut StateStore,
    providers: &BTreeMap<ProviderKind, &dyn crate::types::Provider>,
    sel: &FileSelect,
    scope: Option<&std::collections::BTreeSet<String>>,
    fresh_within: Option<i64>,
    on_progress: &mut (dyn FnMut(&str, usize, usize) + Send),
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<CheckOutcome> {
    use std::sync::atomic::Ordering;
    let now = now_unix();
    let offline = ctx.cfg.network.offline;
    let mut failed: Vec<(String, String)> = Vec::new();
    let mut failed_keys: Vec<(String, String)> = Vec::new();

    // group managed addons by provider
    let mut groups: BTreeMap<ProviderKind, Vec<String>> = BTreeMap::new();
    for st in store.addons.values() {
        if st.provider == ProviderKind::Zip && st.external_id.starts_with("local:") {
            continue; // local pseudo-addons have no remote
        }
        if st.ignored {
            continue;
        }
        if scope.is_some_and(|s| !s.contains(&st.key)) {
            continue; // AF-UX3a: check only the requested selection
        }
        groups.entry(st.provider).or_default().push(st.key.clone());
    }
    let total: usize = groups.values().map(|v| v.len()).sum();
    let mut done = 0usize;
    let mut updates = Vec::new();

    for (kind, keys) in groups {
        // AF-PERF Phase 2: cooperative Stop - keep the addons already checked.
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        let Some(provider) = providers.get(&kind).copied() else {
            done += keys.len();
            continue;
        };
        // AF-PERF Phase 2: split the group into addons that need a fetch and
        // addons already fresh (a background check on an unchanged install
        // reaches zero requests per provider it has nothing to refresh).
        let is_fresh = |k: &str| -> bool {
            !offline
                && fresh_within.is_some_and(|w| {
                    store
                        .addons
                        .get(k)
                        .and_then(|s| s.last_checked)
                        .is_some_and(|t| now - t <= w)
                })
        };
        let need: Vec<String> = keys.iter().filter(|k| !is_fresh(k)).cloned().collect();
        let skip: std::collections::HashSet<String> =
            keys.iter().filter(|k| is_fresh(k)).cloned().collect();

        // one batched meta() per provider, only over the addons that need it;
        // offline (or nothing to fetch) → cache only
        let mut fresh = !need.is_empty(); // metas below came from the network?
        let metas: Vec<RemoteMeta> = if need.is_empty() {
            Vec::new()
        } else if offline {
            fresh = false;
            need.iter()
                .filter_map(|k| store.addons.get(k)?.cached_remote.clone())
                .collect()
        } else {
            let ids: Vec<String> = need
                .iter()
                .filter_map(|k| store.addons.get(k).map(|s| s.external_id.clone()))
                .collect();
            match provider.meta(ctx, &ids).await {
                Ok(m) => m,
                Err(e) => {
                    tracing::warn!(provider = kind.as_str(), "update check meta failed: {e}");
                    failed.push((kind.label().to_string(), e.to_string()));
                    for k in &need {
                        // AF-PERF Phase 3: the addons in this provider group
                        // failed to refresh - surface a persistent per-row badge.
                        failed_keys.push((k.clone(), e.to_string()));
                    }
                    fresh = false;
                    need.iter()
                        .filter_map(|k| store.addons.get(k)?.cached_remote.clone())
                        .collect()
                }
            }
        };
        let mut by_id: BTreeMap<String, RemoteMeta> = metas
            .into_iter()
            .map(|m| (m.external_id.clone(), m))
            .collect();

        for key in keys {
            let label = store
                .addons
                .get(&key)
                .map(|s| s.name.clone())
                .unwrap_or_else(|| key.clone());
            done += 1;
            on_progress(&label, done, total);
            let Some(state) = store.addons.get_mut(&key) else {
                continue;
            };
            let Some(meta) = by_id
                .remove(&state.external_id)
                .or_else(|| state.cached_remote.clone())
            else {
                continue; // provider doesn't know it and we have no cache
            };
            let key_fresh = skip.contains(&key);
            state.cached_remote = Some(meta.clone());
            // AF-18: cache-sourced metadata keeps its original fetch time;
            // only a fresh remote answer stamps cached_at. A cache-reuse
            // (fresh-window) hit keeps both cached_at and last_checked as-is.
            if fresh {
                state.cached_at = Some(now);
            }
            // AF-FIX V-4: stamp freshness only on a GENUINE network answer.
            // Offline runs (and provider failures) decide from the cache and
            // must not consume the freshness window - the first online check
            // after connectivity has to be unconditional. AF-18 unchanged:
            // cache reads keep `cached_at` (above).
            if !key_fresh && fresh {
                state.last_checked = Some(now);
            }

            let sel = FileSelect {
                channel: state.channel,
                ..sel.clone()
            };
            let target = provider.pick(&meta, &sel);
            // AF-PR3C: a beta-channel prerelease that is a genuine update is
            // an update (do not drop it) — see `pick_with_prerelease`.
            let target = pick_with_prerelease(provider, &meta, &sel, state, target);
            let Some(target) = target else {
                state.pending_update = None;
                continue;
            };
            if update_needed(state, &target) {
                state.pending_update = Some(PendingUpdate {
                    file_id: target.file_id.clone(),
                    version: target.version.clone(),
                    prerelease: target.channel > Channel::Stable,
                });
                updates.push(UpdateInfo {
                    key: key.clone(),
                    name: state.name.clone(),
                    current: state.installed_version.clone(),
                    version: target.version.clone(),
                    target,
                });
            } else {
                state.pending_update = None;
            }
        }
    }

    store.last_check = Some(now);
    Ok(CheckOutcome {
        updates,
        failed,
        failed_keys,
        offline,
    })
}

/// Check every managed addon (batched `meta()` per provider, respecting
/// `network.offline`), cache the metadata, flag `pending_update`, and return
/// the list of available updates.
pub async fn check_updates(
    ctx: &AppCtx,
    store: &mut StateStore,
    reg: &Registry,
    sel: &FileSelect,
    on_progress: &mut (dyn FnMut(&str, usize, usize) + Send),
) -> Result<CheckOutcome> {
    check_updates_scoped(ctx, store, reg, sel, None, on_progress).await
}

/// AF-UX3a spec 4: check only the addons named in `scope` (the selection).
/// `None` scope = every managed addon.
pub async fn check_updates_scoped(
    ctx: &AppCtx,
    store: &mut StateStore,
    reg: &Registry,
    sel: &FileSelect,
    scope: Option<&std::collections::BTreeSet<String>>,
    on_progress: &mut (dyn FnMut(&str, usize, usize) + Send),
) -> Result<CheckOutcome> {
    check_updates_fresh(ctx, store, reg, sel, scope, None, on_progress).await
}

/// AF-PERF Phase 2: like [`check_updates_scoped`] with a freshness window (see
/// [`check_updates_inner`]). `fresh_within = Some(seconds)` is used by the
/// background (startup / periodic) check; explicit user checks use
/// [`check_updates_scoped`] (which passes `None`).
pub async fn check_updates_fresh(
    ctx: &AppCtx,
    store: &mut StateStore,
    reg: &Registry,
    sel: &FileSelect,
    scope: Option<&std::collections::BTreeSet<String>>,
    fresh_within: Option<i64>,
    on_progress: &mut (dyn FnMut(&str, usize, usize) + Send),
) -> Result<CheckOutcome> {
    let providers: BTreeMap<ProviderKind, &dyn crate::types::Provider> = [
        ProviderKind::Curse,
        ProviderKind::GitHub,
        ProviderKind::Tukui,
        ProviderKind::WowInterface,
        ProviderKind::WowUpHub,
        ProviderKind::Zip,
    ]
    .into_iter()
    .map(|k| (k, reg.get(k)))
    .collect();
    check_updates_inner(
        ctx,
        store,
        &providers,
        sel,
        scope,
        fresh_within,
        on_progress,
    )
    .await
}

/// Apply updates sequentially (concurrency 1: no zip storms). `fetch` stages
/// the archive for an addon on disk (network in production, a temp file in
/// tests) and returns its path; on success the store state is updated, on
/// failure the addon is recorded and the run continues.
#[allow(clippy::type_complexity)]
// the progress sink needs the inline dyn type:
// a type alias with a named lifetime erases the higher-ranked FnMut(InstallProgress).
#[allow(clippy::too_many_arguments)] // the apply pipeline's sinks: progress,
                                     // fetch, cancel, between-addon hook (AFUI-1b)
pub(crate) async fn apply_updates_with(
    ctx: &AppCtx,
    store: &mut StateStore,
    infos: &[UpdateInfo],
    addons_dir: &Path,
    on_progress: &mut (dyn FnMut(&str, &InstallProgress) + Send),
    fetch: &mut dyn FnMut(
        &AddonState,
        &UpdateInfo,
        Box<dyn FnMut(InstallProgress) + Send>,
    ) -> BoxFuture<'static, Result<std::path::PathBuf>>,
    cancel: &AtomicBool,
    on_between: &mut dyn FnMut(),
) -> Result<ApplySummary> {
    let mut summary = ApplySummary::default();
    for info in infos {
        // AF-UI2-C1 (AFUI-1b): cooperative Stop, BETWEEN addons only. The
        // hook runs on the caller's side (the command loop forwards a queued
        // `Cmd::Stop` into the cancel flag here); the per-addon swap is
        // atomic, so the flag is checked at the boundary, never mid-swap.
        on_between();
        if cancel.load(Ordering::SeqCst) {
            summary.cancelled = true;
            break;
        }
        // AF-IMP-2 ownership snapshot for AF-06/AF-08, taken per item: a
        // batch snapshot let a later item in the same run overwrite a folder
        // the previous item had just (re)registered for a different addon.
        let owned = store.folder_owners();
        let Some(state) = store.addons.get(&info.key) else {
            summary
                .failed
                .push((info.key.clone(), "not found in store".into()));
            continue;
        };
        let meta = meta_stub_for(state);
        let key = info.key.clone();
        let staged = {
            // progress events flow through a channel; the fetch future is polled
            // with a short timeout so events can be forwarded while downloading.
            let (tx, rx) = std::sync::mpsc::channel::<InstallProgress>();
            let fut = fetch(
                state,
                info,
                Box::new(move |p| {
                    let _ = tx.send(p);
                }),
            );
            tokio::pin!(fut);
            let result = loop {
                match tokio::time::timeout(std::time::Duration::from_millis(100), &mut fut).await {
                    Ok(r) => break r,
                    Err(_elapsed) => {
                        while let Ok(p) = rx.try_recv() {
                            on_progress(&key, &p);
                        }
                    }
                }
            };
            while let Ok(p) = rx.try_recv() {
                on_progress(&key, &p);
            }
            match result {
                Ok(b) => b,
                Err(e) => {
                    summary
                        .failed
                        .push((info.key.clone(), format!("download: {e}")));
                    continue;
                }
            }
        };
        let mut progress = |p: InstallProgress| on_progress(&info.key, &p);
        let outcome = install::install_from_zip_file(
            ctx,
            addons_dir,
            &meta,
            &info.target,
            &staged,
            &owned,
            &info.key,
            &mut progress,
        )
        .await;
        let _ = std::fs::remove_file(&staged);
        match outcome {
            Ok(outcome) => {
                let old_folders = store
                    .addons
                    .get(&info.key)
                    .map(|s| s.folders.clone())
                    .unwrap_or_default();
                if let Some(state) = store.addons.get_mut(&info.key) {
                    state.installed_file_id = Some(info.target.file_id.clone());
                    // AF-IMP-2: a TOC without `## Version:` must not leave the
                    // state version-less: the applied published version is the
                    // installed version, or every later check sees a fresh
                    // incomparable file as an update forever.
                    state.installed_version = outcome
                        .version
                        .clone()
                        .or_else(|| Some(info.version.clone()));
                    state.folders = outcome.folders.clone();
                    state.size_bytes = outcome.size_bytes; // mirror the install path
                    state.pending_update = None;
                }
                // AF-08: folders the update dropped are removed (ownership map
                // is the pre-update one, so foreign folders are left alone)
                for r in install::cleanup_dropped_roots(
                    addons_dir,
                    &old_folders,
                    &outcome.folders,
                    &owned,
                    &info.key,
                ) {
                    tracing::info!("removed folder {r}, dropped by the update of {}", info.key);
                }
                summary.updated += 1;
                summary
                    .updated_keys
                    .push((info.key.clone(), outcome.version.clone()));
            }
            Err(e) => summary.failed.push((info.key.clone(), e.to_string())),
        }
    }
    Ok(summary)
}

/// Download + install every listed update.
///
/// AF-UI2-C1 (AFUI-1b): `cancel` + `on_between` implement the cooperative
/// Stop: the hook runs between addons (never mid-swap) and the flag ends the
/// batch at the next boundary. Headless callers (the CLI) pass a flag that
/// stays `false` and a no-op hook.
#[allow(clippy::too_many_arguments)] // mirrors `apply_updates_with`'s seams (AFUI-1b)
pub async fn apply_updates(
    ctx: &AppCtx,
    store: &mut StateStore,
    _reg: &Registry,
    _sel: &FileSelect,
    infos: &[UpdateInfo],
    addons_dir: &Path,
    on_progress: &mut (dyn FnMut(&str, &InstallProgress) + Send),
    cancel: &AtomicBool,
    on_between: &mut dyn FnMut(),
) -> Result<ApplySummary> {
    // AF-IMP-1: this is the download path (`download_zip` below), so the
    // offline checkbox must gate it here, exactly as `install::install` does.
    // Without it, worker ApplyAll/auto-update and `cli update` reached the
    // network with `network.offline` on.
    ctx.ensure_online()?;
    let mut fetch = |state: &AddonState,
                     info: &UpdateInfo,
                     mut prog: Box<dyn FnMut(InstallProgress) + Send>|
     -> BoxFuture<'static, Result<std::path::PathBuf>> {
        let ctx = ctx.clone();
        let meta = meta_stub_for(state);
        let file = info.target.clone();
        let dir = addons_dir.to_path_buf();
        // route download progress through the caller's per-addon callback
        Box::pin(async move {
            install::download_zip(&ctx, &dir, &meta, &file, &mut move |b, t| {
                prog(InstallProgress::Downloading { bytes: b, total: t });
            })
            .await
        })
    };
    apply_updates_with(
        ctx,
        store,
        infos,
        addons_dir,
        on_progress,
        &mut fetch,
        cancel,
        on_between,
    )
    .await
}

/// The subset of available updates the user allowed to auto-update.
pub fn auto_update_targets(store: &StateStore, updates: &[UpdateInfo]) -> Vec<UpdateInfo> {
    updates
        .iter()
        .filter(|u| {
            store
                .addons
                .get(&u.key)
                .is_some_and(|s| s.auto_update && !s.ignored)
        })
        .cloned()
        .collect()
}

/// Scheduler helper: how long until the next auto-check is due.
/// `None` last-check → due immediately.
pub fn seconds_until_next_check(last: Option<i64>, interval_min: u32) -> Duration {
    let now = now_unix();
    let due = match last {
        None => return Duration::ZERO,
        // clock skew (last-check in the future): check now
        Some(l) if l > now => return Duration::ZERO,
        Some(l) => l.saturating_add(i64::from(interval_min) * 60),
    };
    if due <= now {
        Duration::ZERO
    } else {
        Duration::from_secs((due - now) as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::error::Error;
    use crate::types::{Channel, Provider, ScanMatch, ScanRequest, SearchPage};
    use async_trait::async_trait;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn ctx() -> AppCtx {
        AppCtx {
            http: crate::net::build_client("test/0"),
            cfg: std::sync::Arc::new(AppConfig::default()),
            app_version: "test",
        }
    }

    fn sel() -> FileSelect {
        FileSelect {
            flavor: crate::flavor::Flavor::Forever,
            interface: 16001,
            version: "1.60.1".into(),
            channel: Channel::Stable,
        }
    }

    fn state(provider: ProviderKind, id: &str, folders: &[&str]) -> AddonState {
        AddonState {
            key: AddonState::key(provider, id),
            provider,
            external_id: id.into(),
            name: format!("addon {id}"),
            site_url: None,
            repo_url: None,
            icon_url: None,
            folders: folders.iter().map(|f| f.to_string()).collect(),
            fingerprints: vec![],
            installed_version: Some("1.0.0".into()),
            installed_file_id: Some("old-file".into()),
            size_bytes: 0,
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

    fn file(id: &str, version: &str, date: i64) -> RemoteFile {
        RemoteFile {
            file_id: id.into(),
            version: version.into(),
            channel: Channel::Stable,
            file_name: format!("x-{id}.zip"),
            url: format!("https://example.invalid/{id}.zip"),
            headers: Default::default(),
            flavors: vec![],
            flavor_meta: false,
            date: Some(date),
            size: None,
            md5: None,
            sha1: None,
            changelog_url: None,
        }
    }

    fn meta_with(provider: ProviderKind, id: &str, files: Vec<RemoteFile>) -> RemoteMeta {
        RemoteMeta {
            provider,
            external_id: id.into(),
            name: format!("meta {id}"),
            author: None,
            site_url: None,
            repo_url: None,
            description: None,
            icon_url: None,
            downloads: None,
            updated_at: None,
            files,
        }
    }

    /// Mock provider serving fixed metas, counting meta() calls.
    struct MetaProvider {
        kind: ProviderKind,
        metas: Vec<RemoteMeta>,
        calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Provider for MetaProvider {
        fn kind(&self) -> ProviderKind {
            self.kind
        }
        async fn meta(&self, _c: &AppCtx, _ids: &[String]) -> Result<Vec<RemoteMeta>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.metas.clone())
        }
        async fn scan(&self, _c: &AppCtx, _r: &ScanRequest<'_>) -> Result<Vec<ScanMatch>> {
            Ok(vec![])
        }
        async fn search(
            &self,
            _c: &AppCtx,
            _q: &str,
            _p: u32,
            _n: u32,
            _s: &FileSelect,
        ) -> Result<SearchPage> {
            Err(Error::Unsupported("n/a".into()))
        }
    }

    #[tokio::test]
    async fn apply_updates_forwards_download_progress() {
        use std::io::Write as _;
        use zip::write::SimpleFileOptions;
        use zip::ZipWriter;

        fn build_zip(name: &str, version: &str) -> Vec<u8> {
            let mut z = ZipWriter::new(std::io::Cursor::new(Vec::new()));
            let opts = SimpleFileOptions::default();
            z.start_file(format!("{name}/{name}.toc"), opts).unwrap();
            z.write_all(
                format!("## Title: {name}\n## Version: {version}\n## Interface: 16001\n")
                    .as_bytes(),
            )
            .unwrap();
            z.finish().unwrap().into_inner()
        }

        let tmp = tempfile::tempdir().unwrap();
        let addons = tmp.path().join("AddOns");
        std::fs::create_dir_all(&addons).unwrap();

        let mut store = StateStore::default();
        store.upsert(state(ProviderKind::Curse, "1", &["Test"]));
        let infos = vec![UpdateInfo {
            key: "curse:1".into(),
            name: "Test".into(),
            current: Some("1.0.0".into()),
            target: file("f2", "1.2.0", 100),
            version: "1.2.0".into(),
        }];

        let zip_bytes = build_zip("Test", "1.2.0");
        // fetch stages the archive on disk (as `download_zip` does), forwards
        // two download-progress events, then returns the staged path
        let zip_path = tmp.path().join("f2.zip");
        std::fs::write(&zip_path, &zip_bytes).unwrap();
        let mut fetch = move |_: &AddonState,
                              _: &UpdateInfo,
                              mut prog: Box<dyn FnMut(InstallProgress) + Send>|
              -> BoxFuture<'static, Result<std::path::PathBuf>> {
            let path = zip_path.clone();
            Box::pin(async move {
                prog(InstallProgress::Downloading {
                    bytes: 0,
                    total: Some(100),
                });
                tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                prog(InstallProgress::Downloading {
                    bytes: 100,
                    total: Some(100),
                });
                Ok(path)
            })
        };

        let seen = Arc::new(std::sync::Mutex::new(Vec::<u64>::new()));
        let seen2 = seen.clone();
        let mut on_progress = move |key: &str, p: &InstallProgress| {
            if let InstallProgress::Downloading { bytes, .. } = p {
                assert_eq!(key, "curse:1");
                seen2.lock().unwrap().push(*bytes);
            }
        };

        let ctx = ctx();
        let summary = apply_updates_with(
            &ctx,
            &mut store,
            &infos,
            &addons,
            &mut on_progress,
            &mut fetch,
            &std::sync::atomic::AtomicBool::new(false),
            &mut || {},
        )
        .await
        .unwrap();
        assert_eq!(summary.updated, 1);
        let seen = seen.lock().unwrap();
        assert!(seen.contains(&0), "start event forwarded: {seen:?}");
        assert!(seen.contains(&100), "final event forwarded: {seen:?}");
    }

    /// AF-UI2-C1 (AFUI-1b): cooperative Stop BETWEEN addons. The GUI's Stop
    /// reaches the command loop while `do_apply` is in flight; it flips the
    /// per-job cancel flag between installs - never mid-swap (swaps are
    /// atomic, AF-06). The batch ends at the next addon boundary.
    #[tokio::test]
    async fn cancel_between_addons_stops_the_batch_at_the_boundary() {
        use std::io::Write as _;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use zip::write::SimpleFileOptions;
        use zip::ZipWriter;

        fn build_zip(name: &str, version: &str) -> Vec<u8> {
            let mut z = ZipWriter::new(std::io::Cursor::new(Vec::new()));
            let opts = SimpleFileOptions::default();
            z.start_file(format!("{name}/{name}.toc"), opts).unwrap();
            z.write_all(
                format!("## Title: {name}\n## Version: {version}\n## Interface: 16001\n")
                    .as_bytes(),
            )
            .unwrap();
            z.finish().unwrap().into_inner()
        }

        let tmp = tempfile::tempdir().unwrap();
        let addons = tmp.path().join("AddOns");
        std::fs::create_dir_all(&addons).unwrap();

        let mut store = StateStore::default();
        store.upsert(state(ProviderKind::Curse, "1", &["First"]));
        store.upsert(state(ProviderKind::Curse, "2", &["Second"]));
        let infos = vec![
            UpdateInfo {
                key: "curse:1".into(),
                name: "First".into(),
                current: Some("1.0.0".into()),
                target: file("fa", "1.2.0", 100),
                version: "1.2.0".into(),
            },
            UpdateInfo {
                key: "curse:2".into(),
                name: "Second".into(),
                current: Some("1.0.0".into()),
                target: file("fb", "1.3.0", 100),
                version: "1.3.0".into(),
            },
        ];
        let zip_path = tmp.path().join("f.zip");
        std::fs::write(&zip_path, build_zip("First", "1.2.0")).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let calls2 = calls.clone();
        let mut fetch = move |_: &AddonState,
                              _: &UpdateInfo,
                              prog: Box<dyn FnMut(InstallProgress) + Send>|
              -> BoxFuture<'static, Result<std::path::PathBuf>> {
            let _ = prog;
            calls2.fetch_add(1, Ordering::SeqCst);
            let path = zip_path.clone();
            Box::pin(async move { Ok(path) })
        };
        let cancel = Arc::new(AtomicBool::new(false));
        // the Stop lands WHILE the first addon installs: the flag flips
        // during item 1, so the loop must stop before fetching item 2
        let cancel_in = cancel.clone();
        let mut on_progress = move |_: &str, p: &InstallProgress| {
            if matches!(p, InstallProgress::Done) {
                cancel_in.store(true, Ordering::SeqCst);
            }
        };
        let summary = apply_updates_with(
            &ctx(),
            &mut store,
            &infos,
            &addons,
            &mut on_progress,
            &mut fetch,
            &cancel,
            &mut || {},
        )
        .await
        .unwrap();
        assert_eq!(summary.updated, 1, "the in-flight addon finishes");
        assert!(summary.cancelled, "the batch reports the stop");
        assert_eq!(calls.load(Ordering::SeqCst), 1, "no fetch after the stop");
        assert!(summary.failed.is_empty());
    }

    #[test]
    fn update_needed_ignores_flavor_suffix_versions() {
        let mut st = state(ProviderKind::Curse, "7", &["Leatrix_Maps"]);
        st.installed_version = Some("1.60.28".into());
        // freshly ingested: no installed_file_id
        let mut f = file("f7", "1.60.28-forever", 10);
        assert!(
            !update_needed(&st, &f),
            "1.60.28 vs 1.60.28-forever is the same version"
        );
        f.version = "1.60.29-forever".into();
        assert!(
            update_needed(&st, &f),
            "1.60.29-forever is newer than 1.60.28"
        );
        // letter-suffix versions are real updates
        st.installed_version = Some("1.0.0c".into());
        f.version = "1.0.0d".into();
        assert!(update_needed(&st, &f), "1.0.0d is newer than 1.0.0c");
        f.version = "1.0.0c".into();
        assert!(!update_needed(&st, &f), "1.0.0c is the same as 1.0.0c");
    }

    #[test]
    fn update_needed_matrix() {
        let mut st = state(ProviderKind::Curse, "1", &["A"]);
        // never installed by us → update
        st.installed_file_id = None;
        assert!(
            update_needed(&st, &file("f2", "1.0.1", 5)),
            "no install proof → update"
        );
        assert!(
            !update_needed(&st, &file("f2", "1.0.0", 5)),
            "ingested addon, same version → up to date"
        );
        // AF-16: provider lagging behind the user's install is not an update
        assert!(
            !update_needed(&st, &file("f0", "0.9.0", 5)),
            "older version → no update (no install proof)"
        );
        st.installed_file_id = Some("old-file".into());
        // same file id → no update
        assert!(
            !update_needed(&st, &file("old-file", "9.9.9", 9)),
            "same file id → up to date"
        );
        // different id, newer version → update
        assert!(
            update_needed(&st, &file("f2", "1.0.1", 5)),
            "newer version → update"
        );
        // different id, older/equal version → no update
        assert!(
            !update_needed(&st, &file("f2", "1.0.0", 5)),
            "equal version → no update"
        );
        assert!(
            !update_needed(&st, &file("f0", "0.9.0", 5)),
            "older version → no update"
        );
        // incomparable versions: fall back to date
        assert!(
            update_needed(&st, &file("f2", "nightly", 100)),
            "incomparable + dated → update"
        );
        assert!(
            !update_needed(&st, &file("f2", "nightly", 0)),
            "incomparable + undated → no update"
        );
        st.installed_version = None;
        assert!(
            update_needed(&st, &file("f2", "1.0.0", 5)),
            "version unknown + new file → update"
        );
        st.installed_version = Some("1.0.0".into());
        assert!(update_needed(&st, &file("f2", "1.1", 5)));
        assert!(
            !update_needed(&st, &file("old-file", "1.1", 5)),
            "id match wins over version"
        );
    }

    fn file_ch(id: &str, version: &str, channel: Channel, date: i64) -> RemoteFile {
        RemoteFile {
            channel,
            ..file(id, version, date)
        }
    }

    /// AF-PR3C: the update rule (the exact `is_update` comparison path) over
    /// the owner's three round-3 cases — every one must read as an update,
    /// and the prerelease rule must stay symmetric (the beta is NOT an update
    /// over the release of the same core).
    #[test]
    fn owner_round3_update_rule() {
        let mut st = state(ProviderKind::GitHub, "a/b", &["AuctionMaster"]);
        // AuctionMaster: 11.9.3 installed, 12.0.0-beta1 published
        st.installed_version = Some("11.9.3".into());
        st.installed_file_id = Some("f-1193".into());
        assert!(
            is_update(
                Some("f-1193"),
                Some("11.9.3"),
                "f-beta",
                "12.0.0-beta1",
                Some(9)
            ),
            "12.0.0-beta1 is an update over 11.9.3 (a beta is an available update)"
        );
        // the prerelease of the user's exact release is NOT an update
        st.installed_version = Some("12.0.0".into());
        assert!(
            !is_update(
                Some("f-1200"),
                Some("12.0.0"),
                "f-beta",
                "12.0.0-beta1",
                Some(9)
            ),
            "prerelease < release of the same core"
        );
        // auxForever: version token embedded in a prefixed string
        assert!(is_update(
            Some("f-old"),
            Some("forever-0.8.2"),
            "f-new",
            "auxForever 0.10.1",
            Some(9)
        ));
        assert!(!is_update(
            Some("f-new"),
            Some("auxForever 0.10.1"),
            "f-old",
            "forever-0.8.2",
            Some(9)
        ));
        // Dialogue UI: WoW-style trailing ` letter` suffix
        assert!(is_update(
            Some("f-c"),
            Some("1.0.7 c"),
            "f-d",
            "1.0.7 d",
            Some(9)
        ));
        assert!(!is_update(
            Some("f-d"),
            Some("1.0.7 d"),
            "f-c",
            "1.0.7 c",
            Some(9)
        ));
        assert!(is_update(None, Some("1.0.7 c"), "f-d", "1.0.7 d", Some(9)),);
        assert!(
            !is_update(None, Some("1.0.7 c"), "f-c", "1.0.7 c", Some(9)),
            "equal (spaced letter) → up to date"
        );
    }

    /// AF-PR3C live behavior: the full check loop over the owner's exact
    /// cases must surface all three as updates, the beta with its prerelease
    /// flag, the stable-channel pick unchanged everywhere else.
    #[tokio::test]
    async fn owner_round3_check_finds_all_three_updates() {
        let mut store = StateStore::default();
        let mut am = state(
            ProviderKind::GitHub,
            "auctionmaster/auctionmaster",
            &["AuctionMaster"],
        );
        am.installed_version = Some("11.9.3".into());
        am.installed_file_id = Some("f-1193".into());
        store.upsert(am);
        let mut aux = state(
            ProviderKind::GitHub,
            "warcraftforever/auxforever",
            &["auxForever"],
        );
        aux.installed_version = Some("forever-0.8.2".into());
        aux.installed_file_id = Some("f-82".into());
        store.upsert(aux);
        let mut dlg = state(
            ProviderKind::GitHub,
            "dialogueui/dialogue-ui",
            &["DialogueUI"],
        );
        dlg.installed_version = Some("1.0.7 c".into());
        dlg.installed_file_id = Some("f-c".into());
        store.upsert(dlg);

        let calls = Arc::new(AtomicUsize::new(0));
        let gh = MetaProvider {
            kind: ProviderKind::GitHub,
            metas: vec![
                meta_with(
                    ProviderKind::GitHub,
                    "auctionmaster/auctionmaster",
                    // stable channel pick is the installed 11.9.3; the
                    // 12.0.0-beta1 is a prerelease (Beta channel) file
                    vec![
                        file_ch("f-beta", "12.0.0-beta1", Channel::Beta, 300),
                        file_ch("f-1193", "11.9.3", Channel::Stable, 200),
                    ],
                ),
                meta_with(
                    ProviderKind::GitHub,
                    "warcraftforever/auxforever",
                    vec![
                        file_ch("f-new", "auxForever 0.10.1", Channel::Stable, 300),
                        file_ch("f-82", "forever-0.8.2", Channel::Stable, 200),
                    ],
                ),
                meta_with(
                    ProviderKind::GitHub,
                    "dialogueui/dialogue-ui",
                    vec![
                        file_ch("f-d", "1.0.7 d", Channel::Stable, 300),
                        file_ch("f-c", "1.0.7 c", Channel::Stable, 200),
                    ],
                ),
            ],
            calls,
        };
        let providers: BTreeMap<ProviderKind, &dyn Provider> =
            [(ProviderKind::GitHub, &gh as &dyn Provider)]
                .into_iter()
                .collect();

        let app = ctx();
        let outcome = check_updates_inner(
            &app,
            &mut store,
            &providers,
            &sel(),
            None,
            None,
            &mut |_, _, _| {},
        )
        .await
        .unwrap();
        assert!(outcome.is_clean());
        let mut found: Vec<(String, String, bool)> = outcome
            .updates
            .iter()
            .map(|u| {
                (
                    u.key.clone(),
                    u.version.clone(),
                    u.target.channel > Channel::Stable,
                )
            })
            .collect();
        found.sort();
        assert_eq!(
            found,
            vec![
                (
                    "github:auctionmaster/auctionmaster".to_string(),
                    "12.0.0-beta1".to_string(),
                    true
                ),
                (
                    "github:dialogueui/dialogue-ui".to_string(),
                    "1.0.7 d".to_string(),
                    false
                ),
                (
                    "github:warcraftforever/auxforever".to_string(),
                    "auxForever 0.10.1".to_string(),
                    false
                ),
            ],
            "all three owner cases must show as updates"
        );
        let am = store
            .get(ProviderKind::GitHub, "auctionmaster/auctionmaster")
            .unwrap();
        let p = am.pending_update.as_ref().unwrap();
        assert!(p.prerelease, "the beta badge carries the prerelease flag");
        assert_eq!(p.file_id, "f-beta");
    }

    /// AF-PR3C escalation guard: the prerelease pick is offered ONLY when it
    /// is a real update; the stable release of the same core never loses to
    /// its own prerelease (and an installed release stays up to date against
    /// its beta).
    #[tokio::test]
    async fn prerelease_escalation_never_supersedes_its_release() {
        let mut store = StateStore::default();
        let mut st = state(ProviderKind::GitHub, "x/y", &["Y"]);
        st.installed_version = Some("12.0.0".into());
        st.installed_file_id = Some("f-1200".into());
        store.upsert(st);
        let calls = Arc::new(AtomicUsize::new(0));
        let gh = MetaProvider {
            kind: ProviderKind::GitHub,
            metas: vec![meta_with(
                ProviderKind::GitHub,
                "x/y",
                // newest-first as providers publish; the beta key [12,0,0,1]
                // ranks above the release key [12,0,0] on digits alone
                vec![
                    file_ch("f-beta", "12.0.0-beta1", Channel::Beta, 300),
                    file_ch("f-1200", "12.0.0", Channel::Stable, 200),
                ],
            )],
            calls,
        };
        let providers: BTreeMap<ProviderKind, &dyn Provider> =
            [(ProviderKind::GitHub, &gh as &dyn Provider)]
                .into_iter()
                .collect();
        let app = ctx();
        let outcome = check_updates_inner(
            &app,
            &mut store,
            &providers,
            &sel(),
            None,
            None,
            &mut |_, _, _| {},
        )
        .await
        .unwrap();
        assert!(
            outcome.updates.is_empty(),
            "12.0.0-beta1 is not an update over an installed 12.0.0: {:?}",
            outcome.updates
        );
        assert!(store
            .get(ProviderKind::GitHub, "x/y")
            .unwrap()
            .pending_update
            .is_none());
    }

    fn offline_cfg() -> std::sync::Arc<AppConfig> {
        let mut cfg = AppConfig::default();
        cfg.network.offline = true;
        Arc::new(cfg)
    }

    #[tokio::test]
    async fn check_updates_flow_with_mock_provider() {
        let mut store = StateStore::default();
        // curse addon: newer file available
        store.upsert(state(ProviderKind::Curse, "2382", &["BigWigs"]));
        // github addon: installed file is the picked one
        let mut gh = state(ProviderKind::GitHub, "o/r", &["Lib"]);
        gh.installed_file_id = Some("new".into());
        gh.installed_version = Some("2.0".into());
        store.upsert(gh);
        // ignored addon → never checked
        let mut ign = state(ProviderKind::Tukui, "aura", &["Aura"]);
        ign.ignored = true;
        store.upsert(ign);
        // local zip pseudo-addon → skipped
        let mut local = state(ProviderKind::Zip, "local:Junk", &["Junk"]);
        local.installed_file_id = None;
        store.upsert(local);

        let calls = Arc::new(AtomicUsize::new(0));
        let curse = MetaProvider {
            kind: ProviderKind::Curse,
            metas: vec![meta_with(
                ProviderKind::Curse,
                "2382",
                vec![file("new", "1.2.0", 100), file("old-file", "1.0.0", 50)],
            )],
            calls: calls.clone(),
        };
        let gh = MetaProvider {
            kind: ProviderKind::GitHub,
            metas: vec![meta_with(
                ProviderKind::GitHub,
                "o/r",
                vec![file("new", "2.0", 10)],
            )],
            calls: calls.clone(),
        };
        let providers: BTreeMap<ProviderKind, &dyn Provider> = [
            (ProviderKind::Curse, &curse as &dyn Provider),
            (ProviderKind::GitHub, &gh as &dyn Provider),
        ]
        .into_iter()
        .collect();

        let app = ctx();
        let mut progress = Vec::new();
        let updates = check_updates_inner(
            &app,
            &mut store,
            &providers,
            &sel(),
            None,
            None,
            &mut |n, d, t| progress.push((n.to_string(), d, t)),
        )
        .await
        .unwrap();
        assert!(updates.is_clean() && updates.failed.is_empty());
        let updates = updates.updates;

        assert_eq!(updates.len(), 1, "only the outdated addon: {updates:?}");
        let u = &updates[0];
        assert_eq!(u.key, "curse:2382");
        assert_eq!(u.version, "1.2.0");
        assert_eq!(u.current.as_deref(), Some("1.0.0"));
        assert_eq!(u.target.file_id, "new");
        let s = store.get(ProviderKind::Curse, "2382").unwrap();
        assert_eq!(s.pending_update.as_ref().unwrap().file_id, "new");
        assert!(s.cached_remote.is_some(), "meta cached");
        assert!(s.cached_at.is_some() && s.last_checked.is_some());
        assert!(store
            .get(ProviderKind::GitHub, "o/r")
            .unwrap()
            .pending_update
            .is_none());
        assert!(
            store
                .get(ProviderKind::Zip, "local:Junk")
                .unwrap()
                .last_checked
                .is_none(),
            "local skipped"
        );
        assert!(
            store
                .get(ProviderKind::Tukui, "aura")
                .unwrap()
                .last_checked
                .is_none(),
            "ignored skipped"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "one meta() per provider with work"
        );
        assert!(store.last_check.is_some());
        assert_eq!(progress.len(), 2);
        assert_eq!(progress[1].2, 2, "total counts checked addons only");

        // offline: cached metas drive the result, zero meta() calls
        let mut app_off = ctx();
        app_off.cfg = offline_cfg();
        let calls2 = Arc::new(AtomicUsize::new(0));
        let curse2 = MetaProvider {
            kind: ProviderKind::Curse,
            metas: vec![],
            calls: calls2.clone(),
        };
        let gh2 = MetaProvider {
            kind: ProviderKind::GitHub,
            metas: vec![],
            calls: calls2.clone(),
        };
        let providers2: BTreeMap<ProviderKind, &dyn Provider> = [
            (ProviderKind::Curse, &curse2 as &dyn Provider),
            (ProviderKind::GitHub, &gh2 as &dyn Provider),
        ]
        .into_iter()
        .collect();
        // simulate: reset the curse state to outdated so the cache flags it again
        store
            .get_mut(ProviderKind::Curse, "2382")
            .unwrap()
            .installed_file_id = Some("old-file".into());
        let outcome_off = check_updates_inner(
            &app_off,
            &mut store,
            &providers2,
            &sel(),
            None,
            None,
            &mut |_, _, _| {},
        )
        .await
        .unwrap();
        assert!(
            outcome_off.offline && !outcome_off.is_clean(),
            "offline is never a clean check"
        );
        assert_eq!(outcome_off.updates.len(), 1);
        assert_eq!(
            outcome_off.updates[0].target.file_id, "new",
            "offline uses cached_remote"
        );
        assert_eq!(
            calls2.load(Ordering::SeqCst),
            0,
            "offline makes no network meta calls"
        );
    }

    /// AF-PERF Phase 2: a background check with a freshness window skips
    /// re-fetching addons checked inside it (zero provider requests on an
    /// unchanged install); an explicit check (None window) refetches.
    #[tokio::test]
    async fn fresh_window_skips_refetch_background_refetches_explicit() {
        let mut store = StateStore::default();
        // ONE clock read for the whole test: the store stamp and the
        // "untouched" assertion must name the same instant (two now_unix()
        // calls straddling a second boundary made this flake on CI)
        let t0 = now_unix();
        // one curse addon, freshly checked, cache holds a newer file
        let mut st = state(ProviderKind::Curse, "2382", &["BigWigs"]);
        st.installed_file_id = Some("old-file".into());
        st.cached_remote = Some(meta_with(
            ProviderKind::Curse,
            "2382",
            vec![file("new", "1.2.0", 100), file("old-file", "1.0.0", 50)],
        ));
        st.cached_at = Some(t0);
        st.last_checked = Some(t0);
        store.upsert(st);

        // background (window = 600 s): the addon is fresh → zero meta() calls
        let calls_bg = Arc::new(AtomicUsize::new(0));
        let bg = MetaProvider {
            kind: ProviderKind::Curse,
            metas: vec![meta_with(
                ProviderKind::Curse,
                "2382",
                vec![file("new", "1.2.0", 100), file("old-file", "1.0.0", 50)],
            )],
            calls: calls_bg.clone(),
        };
        let providers_bg: BTreeMap<ProviderKind, &dyn Provider> =
            [(ProviderKind::Curse, &bg as &dyn Provider)]
                .into_iter()
                .collect();
        let out_bg = check_updates_inner(
            &ctx(),
            &mut store,
            &providers_bg,
            &sel(),
            None,
            Some(600),
            &mut |_, _, _| {},
        )
        .await
        .unwrap();
        assert_eq!(
            calls_bg.load(Ordering::SeqCst),
            0,
            "a fresh addon is not re-fetched on a background check"
        );
        assert_eq!(out_bg.updates.len(), 1, "the cached update is reported");
        assert_eq!(out_bg.updates[0].target.file_id, "new");
        // and last_checked is untouched (it is not "just checked" by a skip)
        assert_eq!(
            store.get(ProviderKind::Curse, "2382").unwrap().cached_at,
            Some(t0)
        );

        // explicit user check (None window): refetch, one meta() call
        let calls_x = Arc::new(AtomicUsize::new(0));
        let x = MetaProvider {
            kind: ProviderKind::Curse,
            metas: vec![meta_with(
                ProviderKind::Curse,
                "2382",
                vec![file("new2", "1.3.0", 200), file("old-file", "1.0.0", 50)],
            )],
            calls: calls_x.clone(),
        };
        let providers_x: BTreeMap<ProviderKind, &dyn Provider> =
            [(ProviderKind::Curse, &x as &dyn Provider)]
                .into_iter()
                .collect();
        let out_x = check_updates_inner(
            &ctx(),
            &mut store,
            &providers_x,
            &sel(),
            None,
            None,
            &mut |_, _, _| {},
        )
        .await
        .unwrap();
        assert_eq!(
            calls_x.load(Ordering::SeqCst),
            1,
            "an explicit check refetches"
        );
        assert_eq!(out_x.updates[0].target.file_id, "new2");
    }

    /// AF-FIX V-3 regression: a scan report that re-binds a row from a
    /// `[hint]` ships a meta SHELL (`files: []`). `apply_scan_report` must not
    /// clobber a previously-full `cached_remote` with that shell: the row is
    /// fresh (AF-PERF-c stamp), so the next background check decides from the
    /// cache - and with the shell cached, `pick` yields nothing, the detected
    /// update is cleared, and the app reports "all up to date" (red on the
    /// base tree). The update must SURVIVE the shell scan.
    #[tokio::test]
    async fn hint_shell_scan_preserves_the_full_cached_meta() {
        use crate::engine::scan::{apply_scan_report, ScanReport};
        let mut store = StateStore::default();
        let mut st = state(ProviderKind::Curse, "2382", &["BigWigs"]);
        st.installed_file_id = Some("old-file".into());
        st.cached_remote = Some(meta_with(
            ProviderKind::Curse,
            "2382",
            vec![file("new", "1.2.0", 100), file("old-file", "1.0.0", 50)],
        ));
        st.cached_at = Some(now_unix());
        st.last_checked = Some(now_unix());
        store.upsert(st);

        // the warm-start enrichment report: same binding, files-less meta.
        let report = ScanReport {
            matched: vec![ScanMatch {
                provider: ProviderKind::Curse,
                external_id: "2382".into(),
                folders: vec!["BigWigs".into()],
                meta: meta_with(ProviderKind::Curse, "2382", vec![]),
                installed_version: Some("1.0.0".into()),
            }],
            unmatched: vec![],
            scanned_at: now_unix(),
            folder_sizes: Default::default(),
        };
        apply_scan_report(&mut store, &report, &AppConfig::default());

        // the freshness-window background check decides from the cache.
        let calls = Arc::new(AtomicUsize::new(0));
        let bg = MetaProvider {
            kind: ProviderKind::Curse,
            metas: vec![meta_with(
                ProviderKind::Curse,
                "2382",
                vec![file("new", "1.2.0", 100), file("old-file", "1.0.0", 50)],
            )],
            calls: calls.clone(),
        };
        let providers: BTreeMap<ProviderKind, &dyn Provider> =
            [(ProviderKind::Curse, &bg as &dyn Provider)]
                .into_iter()
                .collect();
        let out = check_updates_inner(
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
            calls.load(Ordering::SeqCst),
            0,
            "the fresh window must not refetch (AF-PERF-c)"
        );
        assert!(
            !out.offline && out.failed.is_empty(),
            "an online, unfailing check"
        );
        assert_eq!(
            out.updates.len(),
            1,
            "AF-FIX V-3: a hint-bound shell scan must not clear the detected update"
        );
        assert_eq!(out.updates[0].target.file_id, "new");
        assert_eq!(
            store
                .get(ProviderKind::Curse, "2382")
                .unwrap()
                .pending_update
                .as_ref()
                .unwrap()
                .file_id,
            "new",
            "the row keeps its pending update"
        );
    }

    /// AF-FIX V-4 regression: an offline check decides from the cache, it
    /// never earned a network answer - so it must NOT stamp `last_checked`
    /// (base tree does: `if !key_fresh` stamps on the cache branch too). A
    /// stamped offline run makes the next ONLINE periodic check see a "fresh"
    /// row, skip the refetch, and report clean off data that was never
    /// verified online (the AF-18 honesty gap). The first online check after
    /// connectivity must be unconditional.
    #[tokio::test]
    async fn offline_check_does_not_consume_freshness() {
        let mut store = StateStore::default();
        let mut st = state(ProviderKind::Curse, "2382", &["BigWigs"]);
        st.installed_file_id = Some("old-file".into());
        // cache says: up to date (installed == cached latest)
        st.cached_remote = Some(meta_with(
            ProviderKind::Curse,
            "2382",
            vec![file("old-file", "1.0.0", 50)],
        ));
        st.last_checked = Some(now_unix() - 86_400); // 24 h ago, outside 12 h TTL
        store.upsert(st);

        // offline periodic check (freshness window on): cache branch, zero
        // requests, and NO freshness stamp.
        let mut off_cfg = AppConfig::default();
        off_cfg.network.offline = true;
        let offline = AppCtx {
            http: crate::net::build_client("test/0"),
            cfg: std::sync::Arc::new(off_cfg),
            app_version: "test",
        };
        let calls_off = Arc::new(AtomicUsize::new(0));
        let p_off = MetaProvider {
            kind: ProviderKind::Curse,
            metas: vec![],
            calls: calls_off.clone(),
        };
        let providers_off: BTreeMap<ProviderKind, &dyn Provider> =
            [(ProviderKind::Curse, &p_off as &dyn Provider)]
                .into_iter()
                .collect();
        let out_off = check_updates_inner(
            &offline,
            &mut store,
            &providers_off,
            &sel(),
            None,
            Some(720 * 60),
            &mut |_, _, _| {},
        )
        .await
        .unwrap();
        assert!(out_off.offline, "the offline outcome stays honest");
        assert_eq!(
            calls_off.load(Ordering::SeqCst),
            0,
            "offline makes no network calls"
        );
        assert_eq!(
            store.get(ProviderKind::Curse, "2382").unwrap().last_checked,
            Some(now_unix() - 86_400),
            "AF-FIX V-4: an offline check must not advance last_checked"
        );

        // the first ONLINE periodic check after connectivity: the stamp is
        // old, so the row is not fresh - it refetches, and the real update
        // surfaces (a stale-cache "clean" would be a lie).
        let calls_on = Arc::new(AtomicUsize::new(0));
        let p_on = MetaProvider {
            kind: ProviderKind::Curse,
            metas: vec![meta_with(
                ProviderKind::Curse,
                "2382",
                vec![file("new", "1.2.0", 100), file("old-file", "1.0.0", 50)],
            )],
            calls: calls_on.clone(),
        };
        let providers_on: BTreeMap<ProviderKind, &dyn Provider> =
            [(ProviderKind::Curse, &p_on as &dyn Provider)]
                .into_iter()
                .collect();
        let out_on = check_updates_inner(
            &ctx(),
            &mut store,
            &providers_on,
            &sel(),
            None,
            Some(720 * 60),
            &mut |_, _, _| {},
        )
        .await
        .unwrap();
        assert_eq!(
            calls_on.load(Ordering::SeqCst),
            1,
            "the first online check inside the TTL window refetches"
        );
        assert_eq!(
            out_on.updates.len(),
            1,
            "no false clean from data never verified online"
        );
        assert_eq!(out_on.updates[0].target.file_id, "new");
        // the genuine network answer DOES stamp the row
        assert_eq!(
            store.get(ProviderKind::Curse, "2382").unwrap().last_checked,
            Some(now_unix()),
            "a fresh network answer earns the stamp"
        );
    }

    #[test]
    fn auto_update_targets_filters() {
        let mut store = StateStore::default();
        let on = state(ProviderKind::Curse, "on", &["A"]);
        let off = {
            let mut s = state(ProviderKind::Curse, "off", &["B"]);
            s.auto_update = false;
            s
        };
        let ign = {
            let mut s = state(ProviderKind::Curse, "ign", &["C"]);
            s.ignored = true;
            s.auto_update = true;
            s
        };
        for s in [on, off, ign] {
            store.upsert(s);
        }
        let upd = |key: &str| UpdateInfo {
            key: key.into(),
            name: "n".into(),
            current: None,
            target: file("f", "1.1", 1),
            version: "1.1".into(),
        };
        let all = vec![
            upd("curse:on"),
            upd("curse:off"),
            upd("curse:ign"),
            upd("curse:missing"),
        ];
        let targets = auto_update_targets(&store, &all);
        assert_eq!(
            targets.iter().map(|u| u.key.as_str()).collect::<Vec<_>>(),
            ["curse:on"]
        );
    }

    #[test]
    fn seconds_until_next_check_math() {
        assert_eq!(
            seconds_until_next_check(None, 360),
            Duration::ZERO,
            "never checked → now"
        );
        let now = chrono::Utc::now().timestamp();
        assert_eq!(
            seconds_until_next_check(Some(now - 10_000), 60),
            Duration::ZERO,
            "overdue"
        );
        let d = seconds_until_next_check(Some(now), 60);
        assert!(
            d > Duration::from_secs(3540) && d <= Duration::from_secs(3600),
            "{d:?}"
        );
        assert_eq!(
            seconds_until_next_check(Some(now + 1000), 1),
            Duration::ZERO,
            "clock skew → now"
        );
    }

    /// AF-IMP-1: `apply_updates` reaches the network through `download_zip`,
    /// so it must respect the same `[network] offline` gate as `install`.
    /// Offline: the offline error surfaces, no archive is fetched, no state
    /// changes.
    #[tokio::test]
    async fn apply_updates_offline_gate_returns_offline_error_without_downloads() {
        use crate::providers::Registry;

        let tmp = tempfile::tempdir().unwrap();
        let addons = tmp.path().join("AddOns");
        std::fs::create_dir_all(&addons).unwrap();
        std::fs::create_dir_all(addons.join("Test")).unwrap();
        std::fs::write(addons.join("Test").join("Test.toc"), b"## Version: 1.0.0\n").unwrap();

        let mut store = StateStore::default();
        store.upsert(state(ProviderKind::Curse, "1", &["Test"]));
        let infos = vec![UpdateInfo {
            key: "curse:1".into(),
            name: "Test".into(),
            current: Some("1.0.0".into()),
            target: file("f2", "1.2.0", 100),
            version: "1.2.0".into(),
        }];

        let mut app = ctx();
        app.cfg = offline_cfg();
        let reg = Registry::new(&app);
        let res = apply_updates(
            &app,
            &mut store,
            &reg,
            &sel(),
            &infos,
            &addons,
            &mut |_, _| {},
            &std::sync::atomic::AtomicBool::new(false),
            &mut || {},
        )
        .await;
        let err = res.expect_err("offline apply must be rejected");
        assert!(
            matches!(&err, Error::Provider { provider, .. } if provider == "offline"),
            "{err}"
        );
        assert_eq!(
            store
                .get(ProviderKind::Curse, "1")
                .unwrap()
                .installed_file_id
                .as_deref(),
            Some("old-file"),
            "offline apply must not touch install state"
        );
        let toc = std::fs::read_to_string(addons.join("Test").join("Test.toc")).unwrap();
        assert!(toc.contains("1.0.0"), "nothing installed: {toc}");
        // the download staging dir was never created (no fetch was attempted)
        assert!(
            !install::fa_tmp_dir(&addons).join("downloads").exists(),
            "offline apply must not stage a download"
        );
    }

    #[tokio::test]
    async fn apply_updates_injects_downloads_and_updates_state() {
        use std::io::Write as _;
        use zip::write::SimpleFileOptions;
        use zip::ZipWriter;

        fn build_zip(name: &str, version: &str) -> Vec<u8> {
            let mut z = ZipWriter::new(std::io::Cursor::new(Vec::new()));
            let opts = SimpleFileOptions::default();
            z.start_file(format!("{name}/{name}.toc"), opts).unwrap();
            z.write_all(
                format!("## Title: {name}\n## Version: {version}\n## Interface: 16001\n")
                    .as_bytes(),
            )
            .unwrap();
            z.finish().unwrap().into_inner()
        }

        let tmp = tempfile::tempdir().unwrap();
        let addons = tmp.path().join("AddOns");
        std::fs::create_dir_all(&addons).unwrap();
        std::fs::create_dir_all(addons.join("Test")).unwrap();
        std::fs::write(addons.join("Test").join("Test.toc"), b"## Version: 1.0.0\n").unwrap();

        let mut store = StateStore::default();
        store.upsert(state(ProviderKind::Curse, "1", &["Test"]));

        let infos = vec![
            UpdateInfo {
                key: "curse:1".into(),
                name: "Test".into(),
                current: Some("1.0.0".into()),
                target: file("f2", "1.2.0", 100),
                version: "1.2.0".into(),
            },
            UpdateInfo {
                key: "github:missing".into(),
                name: "ghost".into(),
                current: None,
                target: file("fx", "9", 1),
                version: "9".into(),
            },
        ];

        let zip_bytes = build_zip("Test", "1.2.0");
        let zip_path = tmp.path().join("up.zip");
        std::fs::write(&zip_path, &zip_bytes).unwrap();
        let mut fetch = |_: &AddonState,
                         _: &UpdateInfo,
                         _: Box<dyn FnMut(InstallProgress) + Send>|
         -> BoxFuture<'static, Result<std::path::PathBuf>> {
            let path = zip_path.clone();
            Box::pin(async move { Ok(path) })
        };
        let ctx = ctx();
        let summary = apply_updates_with(
            &ctx,
            &mut store,
            &infos,
            &addons,
            &mut |_, _| {},
            &mut fetch,
            &std::sync::atomic::AtomicBool::new(false),
            &mut || {},
        )
        .await
        .unwrap();

        assert_eq!(summary.updated, 1);
        assert_eq!(summary.failed.len(), 1, "the ghost key failed");
        assert_eq!(summary.failed[0].0, "github:missing");
        let toc = std::fs::read_to_string(addons.join("Test").join("Test.toc")).unwrap();
        assert!(toc.contains("1.2.0"), "new version installed: {toc}");
        let st = store.get(ProviderKind::Curse, "1").unwrap();
        assert_eq!(st.installed_file_id.as_deref(), Some("f2"));
        assert_eq!(st.installed_version.as_deref(), Some("1.2.0"));
        assert_eq!(st.folders, vec!["Test".to_string()]);
        assert!(st.pending_update.is_none());
        // backups pruned to keep=3 (default keep_backups=true): at most 3 snapshots
        let backup_root = install::fa_tmp_dir(&addons).join("backup");
        if backup_root.is_dir() {
            assert!(std::fs::read_dir(&backup_root).unwrap().count() <= 3);
        }
    }

    fn stage(tmp: &std::path::Path, name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let p = tmp.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    /// AF-IMP-2: `folder_owners` is recomputed per item, so a folder a
    /// previous item of the same batch registered is protected from the
    /// next item (with one batch-wide snapshot they clobbered each other).
    #[tokio::test]
    async fn apply_updates_rechecks_folder_ownership_per_item() {
        use std::io::Write as _;
        use zip::write::SimpleFileOptions;
        use zip::ZipWriter;

        fn build_zip(name: &str, version: &str) -> Vec<u8> {
            let mut z = ZipWriter::new(std::io::Cursor::new(Vec::new()));
            let opts = SimpleFileOptions::default();
            z.start_file(format!("{name}/{name}.toc"), opts).unwrap();
            z.write_all(
                format!("## Title: {name}\n## Version: {version}\n## Interface: 16001\n")
                    .as_bytes(),
            )
            .unwrap();
            z.finish().unwrap().into_inner()
        }

        let tmp = tempfile::tempdir().unwrap();
        let addons = tmp.path().join("AddOns");
        std::fs::create_dir_all(&addons).unwrap();

        let mut store = StateStore::default();
        store.upsert(state(ProviderKind::Curse, "1", &["One"]));
        store.upsert(state(ProviderKind::Curse, "2", &["Two"]));
        let infos = vec![
            UpdateInfo {
                key: "curse:1".into(),
                name: "One".into(),
                current: Some("1.0.0".into()),
                target: file("f1", "1.1.0", 10),
                version: "1.1.0".into(),
            },
            UpdateInfo {
                key: "curse:2".into(),
                name: "Two".into(),
                current: Some("1.0.0".into()),
                target: file("f2", "1.1.0", 11),
                version: "1.1.0".into(),
            },
        ];
        // curse:1's new release ships a folder "Shared"; curse:2's does too
        let p1 = stage(tmp.path(), "a.zip", &build_zip("Shared", "1.1.0"));
        let p2 = stage(tmp.path(), "b.zip", &build_zip("Shared", "9.9.9"));
        let paths = std::collections::VecDeque::from(vec![p1, p2]);
        let mut queue = paths;
        let mut fetch = move |_: &AddonState,
                              _: &UpdateInfo,
                              _: Box<dyn FnMut(InstallProgress) + Send>|
              -> BoxFuture<'static, Result<std::path::PathBuf>> {
            let path = queue.pop_front().unwrap();
            Box::pin(async move { Ok(path) })
        };
        let ctx = ctx();
        let summary = apply_updates_with(
            &ctx,
            &mut store,
            &infos,
            &addons,
            &mut |_, _| {},
            &mut fetch,
            &std::sync::atomic::AtomicBool::new(false),
            &mut || {},
        )
        .await
        .unwrap();
        assert_eq!(summary.updated, 1, "{:?}", summary.updated_keys);
        assert_eq!(summary.failed.len(), 1, "{:?}", summary.failed);
        assert_eq!(summary.failed[0].0, "curse:2");
        assert!(
            summary.failed[0].1.contains("owned by curse:1"),
            "second item refused: {}",
            summary.failed[0].1
        );
        assert_eq!(
            store.get(ProviderKind::Curse, "1").unwrap().folders,
            vec!["Shared".to_string()]
        );
        // the folder on disk is the first addon's build, not a clobber
        let toc = std::fs::read_to_string(addons.join("Shared").join("Shared.toc")).unwrap();
        assert!(toc.contains("1.1.0"), "{toc}");
        assert!(
            !toc.contains("9.9.9"),
            "second item must not have installed: {toc}"
        );
    }

    /// AF-IMP-2: a successful update records the installed size (the install
    /// paths do; the update success path left it at the pre-update value).
    /// AF-IMP-2: a TOC without `## Version:` falls back to the published
    /// version, so the addon is never version-less in the store (a
    /// version-less state re-flags every newly published file as an update:
    /// the perpetual phantom update).
    #[tokio::test]
    async fn apply_updates_versionless_toc_sets_published_version_and_size() {
        use std::io::Write as _;
        use zip::write::SimpleFileOptions;
        use zip::ZipWriter;

        // TOC deliberately has no `## Version:` line
        let mut z = ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts = SimpleFileOptions::default();
        z.start_file("Test/Test.toc", opts).unwrap();
        z.write_all(b"## Title: Test\n## Interface: 16001\nTest.lua\n")
            .unwrap();
        z.start_file("Test/Test.lua", opts).unwrap();
        z.write_all(b"-- content bytes\n").unwrap();
        let zip_bytes = z.finish().unwrap().into_inner();

        let tmp = tempfile::tempdir().unwrap();
        let addons = tmp.path().join("AddOns");
        std::fs::create_dir_all(&addons).unwrap();
        std::fs::create_dir_all(addons.join("Test")).unwrap();
        std::fs::write(addons.join("Test").join("Test.toc"), b"## Version: 1.0.0\n").unwrap();

        let mut store = StateStore::default();
        store.upsert(state(ProviderKind::Curse, "1", &["Test"]));
        let infos = vec![UpdateInfo {
            key: "curse:1".into(),
            name: "Test".into(),
            current: Some("1.0.0".into()),
            target: file("f2", "1.2.0", 100),
            version: "1.2.0".into(),
        }];
        let zip_path = stage(tmp.path(), "nov.zip", &zip_bytes);
        let mut fetch = move |_: &AddonState,
                              _: &UpdateInfo,
                              _: Box<dyn FnMut(InstallProgress) + Send>|
              -> BoxFuture<'static, Result<std::path::PathBuf>> {
            let path = zip_path.clone();
            Box::pin(async move { Ok(path) })
        };
        let ctx = ctx();
        let summary = apply_updates_with(
            &ctx,
            &mut store,
            &infos,
            &addons,
            &mut |_, _| {},
            &mut fetch,
            &std::sync::atomic::AtomicBool::new(false),
            &mut || {},
        )
        .await
        .unwrap();
        assert_eq!(summary.updated, 1, "{:?}", summary.failed);
        let st = store.get(ProviderKind::Curse, "1").unwrap();
        assert_eq!(
            st.installed_version.as_deref(),
            Some("1.2.0"),
            "published version recorded when the TOC carries none"
        );
        assert!(
            st.size_bytes > 0,
            "installed size recorded: {}",
            st.size_bytes
        );
        // and no perpetual phantom update: a freshly published file with the
        // same version is not an update for the recorded state
        assert!(
            !update_needed(st, &file("f3", "1.2.0", 200)),
            "same version, new file id → up to date"
        );
        assert!(
            update_needed(st, &file("f4", "1.3.0", 200)),
            "a genuinely newer file is still an update"
        );
    }
}
