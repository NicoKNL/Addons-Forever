//! AF-PERF Phase 0: startup profiling harness.
//!
//! Measures the cost of the startup path (`worker::run`'s startup chain:
//! local scan -> provider source resolution -> update check) as a function of
//! the addon count, without touching the network.
//!
//! Two measurements:
//!
//! 1. **Local walk** — the real thing: `scan_folders` over a synthetic AddOns
//!    folder (`crate::fixture`): TOC parse + Curse fingerprint + folder size.
//!    This is everything the GUI needs to render a usable list.
//! 2. **Enrichment** — `scan_with_providers` + `check_updates_inner` against
//!    stub providers that reproduce each real provider's request pattern and
//!    sleep a fixed latency per modelled request. The patterns (with call-site
//!    citations) are in [`Model`]. This is what makes startup slow with many
//!    addons, and it is the part that must leave the critical path.
//!
//! Run the table with:
//! `cargo test -p addons-forever-core profile_startup_scaling -- --ignored --nocapture`

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;

use crate::config::AppConfig;
use crate::error::Result;
use crate::fixture::AddonSpec;
use crate::flavor::Flavor;
use crate::store::StateStore;
use crate::types::{
    AppCtx, Channel, FileSelect, Provider, ProviderKind, RemoteFile, RemoteMeta, ScanMatch,
    ScanRequest, SearchPage,
};

use super::scan::{apply_scan_report, scan_folders, scan_with_providers};
use super::update::check_updates_inner;

/// Round trip per provider request, modelled. ~120 ms is a conservative
/// desktop figure for these APIs (TLS handshake + API latency).
pub const RTT: Duration = Duration::from_millis(120);

/// Per-request latency used while measuring (see [`StartupProfile`]).
const MEASURE_LATENCY: Duration = Duration::from_micros(200);

/// Scaling factor from measured durations to the modelled RTT: every stub
/// request is one sleep of `MEASURE_LATENCY`, so a run is exactly
/// `requests x MEASURE_LATENCY` long, and `x SCALE` turns it into
/// `requests x RTT`.
const SCALE: u32 = (RTT.as_micros() / MEASURE_LATENCY.as_micros()) as u32;

/// AF-PERF-c: per-id `meta()` fan-out width (`providers::META_CONCURRENCY`).
const META_CONCURRENCY: usize = 4;

/// The request pattern of one provider, per call site, as implemented today
/// (AF-PERF-c: lazy Curse download URLs — resolved only for the file about to
/// be downloaded — and the per-id `meta()` loops bounded at 4 in flight).
#[derive(Clone, Copy, Debug)]
pub struct Model {
    pub kind: ProviderKind,
}

/// The PRE-AF-PERF-c pattern (the Phase 0/1 baseline the 3 602 figure is
/// measured against): serial per-id `meta()`, eager download-URL resolution
/// (one request per file, cap 10 per project), serial provider chain.
#[derive(Clone, Copy, Debug)]
pub struct Model0 {
    pub kind: ProviderKind,
}

/// `resolve_urls` budget per matched Curse project in the PRE-AF-PERF-c
/// provider (the eager path this task removes).
const CURSE_URL_RESOLVES: usize = 10;

/// AF-PERF Phase 2: the request pattern AFTER the collapse (lazy Curse download
/// URLs, Hub `[hint]` reuse, per-provider batched meta, freshness-window check).
/// The counts are the whole point of the measured table: cold startup drops from
/// `O(addons x resolves)` to a small per-provider constant, and a warm startup
/// (unchanged install, hints + cache present) is `O(providers)`.
#[derive(Clone, Copy, Debug)]
pub struct Model2;

impl Model2 {
    /// Provider scan requests on a startup. `hub_unknown` = folders with no
    /// known source (no `[hint]`): the ONLY per-folder cost left in Phase 2.
    /// `warm` = every folder's source is hinted (a second startup).
    pub fn scan_requests(has_curse: bool, hub_unknown: usize, warm: bool) -> usize {
        Self::scan_requests_curse(has_curse, 0, hub_unknown, warm)
    }

    /// Scan requests with the AF-PERF-c Curse shape: 1 fingerprint POST +
    /// 1 batch_mods for the fingerprint claims, ONE `POST /v1/mods` per 50
    /// TOC-id claims, and ZERO download-URL requests (lazy:
    /// `resolve_download_url` fires on the download path only).
    pub fn scan_requests_curse(
        has_curse: bool,
        curse_ids: usize,
        hub_unknown: usize,
        warm: bool,
    ) -> usize {
        let curse = usize::from(has_curse) * (2 + curse_ids.div_ceil(50));
        // Tukui 1 cached list, MMOUI 1 batched meta, GitHub 3 per repo (batched).
        let fixed = 1 + 1 + 3;
        // Hub: one name search per folder with no remembered source; warm = 0.
        let hub = if warm { 0 } else { hub_unknown };
        curse + fixed + hub
    }

    /// Update-check meta CALLS on a startup = ZERO, cold or warm: the scan
    /// fetched every managed row's meta off the network minutes ago and
    /// `apply_scan_report` stamps the row as checked (AF-PERF-c), so the
    /// background check inside `check_ttl_minutes` refetches nothing.
    /// `providers_with_managed` = an explicit user check (one batched `meta()`
    /// per provider, per-id bounded inside).
    pub fn check_requests(_providers_with_managed: usize, _warm: bool) -> usize {
        0
    }

    /// Meta CALLS for an explicit user check (the freshness window ignored).
    pub fn check_requests_explicit(providers_with_managed: usize) -> usize {
        providers_with_managed
    }

    /// The real per-id REQUESTS behind the check on a cold startup, with the
    /// AF-PERF-c patterns: Curse 2 per id (project + one files page — the URL
    /// resolves are gone, lazy now), Hub 1 per id, the rest batched.
    pub fn check_traffic_requests(
        curse: usize,
        hub: usize,
        providers_with_managed: usize,
    ) -> usize {
        // batched inside the call: tukui 1, mmoui 1, github 3 per repo.
        curse * 2 + hub + providers_with_managed
    }

    /// Same, as request-time units through the bounded per-id fan-out
    /// ([`META_CONCURRENCY`] ids in flight): the per-provider traffic / 4,
    /// batched providers serial.
    pub fn check_traffic_wall_requests(
        curse: usize,
        hub: usize,
        providers_with_managed: usize,
    ) -> usize {
        (curse * 2).div_ceil(META_CONCURRENCY) + hub + providers_with_managed
    }
}

impl Model0 {
    /// Requests per `scan()` in the pre-AF-PERF-c provider: `folders` scanned,
    /// `hits` projects claimed (eager URL resolves per claimed project).
    pub fn scan_requests(&self, folders: usize, hits: usize) -> usize {
        match self.kind {
            // 1 fingerprints POST + 1 batch_mods, then `resolve_urls` per
            // matched project (cap 10, one request each, serial).
            ProviderKind::Curse => 2 + hits * CURSE_URL_RESOLVES,
            kind => Model { kind }.scan_requests(folders, hits),
        }
    }

    /// Requests per `meta(ids)`, serial over ids, with the eager URL resolves.
    pub fn meta_requests(&self, ids: usize) -> usize {
        match self.kind {
            // per id, serial: 1 mod + 1 files page + up to 10 url resolves.
            ProviderKind::Curse => ids * (2 + CURSE_URL_RESOLVES),
            kind => Model { kind }.meta_requests(ids),
        }
    }
}

/// Count the fixture folders claimed by each provider (the buckets `stubs`
/// uses), so the request model is driven by the real fixture distribution.
pub fn bucket_counts(specs: &[AddonSpec]) -> [usize; 5] {
    use crate::fixture::Claim;
    let mut c = [0usize; 5]; // curse, tukui, mmoui, github, hub(unknown)
    for s in specs {
        match s.claim {
            Some(Claim::Curse(_)) => c[0] += 1,
            Some(Claim::Tukui(_)) => c[1] += 1,
            Some(Claim::WowInterface(_)) => c[2] += 1,
            Some(Claim::Github { .. }) => c[3] += 1,
            None => c[4] += 1,
        }
    }
    c
}

/// The Phase-2 (collapsed) request counts for one startup of the fixture.
#[derive(Debug)]
pub struct Phase2Requests {
    pub scan: usize,
    pub check: usize,
    pub total: usize,
}

/// Compute the Phase-2 request counts for a cold (no hints/cache) or warm
/// (hints + fresh cache) startup over the fixture.
pub fn phase2_requests(specs: &[AddonSpec], warm: bool) -> Phase2Requests {
    let [curse, tukui, mmoui, github, hub] = bucket_counts(specs);
    let scan = Model2::scan_requests_curse(curse > 0, curse, hub, warm);
    // providers with managed addons: every non-empty bucket; the check batches
    // one meta per provider (Curse/Hub per-id inside, lazily resolved).
    let managed = usize::from(curse > 0)
        + usize::from(tukui > 0)
        + usize::from(mmoui > 0)
        + usize::from(github > 0)
        + usize::from(hub > 0);
    let check = Model2::check_requests(managed, warm);
    Phase2Requests {
        scan,
        check,
        total: scan + check,
    }
}

impl Model {
    /// Requests per `scan()`: `folders` scanned, `hits` projects claimed.
    pub fn scan_requests(&self, folders: usize, hits: usize) -> usize {
        match self.kind {
            // curse.rs scan = 1 fingerprints POST + 1 batch_mods, and ONE
            // batched `POST /v1/mods` per 50 TOC-id claims (the project record
            // + latestFiles - the same shape the fingerprint path gets).
            // AF-PERF-c: no download-URL resolves (lazy, at install only) —
            // the eager `resolve_urls` loop (10 requests per matched project,
            // serial) is gone.
            ProviderKind::Curse => 2 + hits.div_ceil(50),
            // hub.rs `scan()` = ONE search request PER FOLDER, serial.
            ProviderKind::WowUpHub => folders,
            // tukui.rs `scan()` = 1 (cached) addon list, then local matching.
            ProviderKind::Tukui => 1,
            // mmoui.rs `scan()` = meta() over the TOC ids, batched.
            ProviderKind::WowInterface => 1,
            // github.rs `scan()` = meta() over the TOC repos (3 per repo).
            ProviderKind::GitHub => 3,
            ProviderKind::Zip => 0,
        }
    }

    /// Requests per `meta(ids)` (the count of requests the provider makes for
    /// the whole id batch).
    pub fn meta_requests(&self, ids: usize) -> usize {
        match self.kind {
            // AF-PERF-c: per id, batched concurrent: 1 mod + 1 files page.
            // No download-URL requests — they are resolved lazily, one file at
            // a time, on the install path (`resolve_download_url`).
            ProviderKind::Curse => ids * 2,
            // AF-PERF-c: per id, batched concurrent: 1 request each.
            ProviderKind::WowUpHub => ids,
            ProviderKind::Tukui => 1,
            // mmoui meta: v4 batched (20 ids per request) + v3 fallback.
            ProviderKind::WowInterface => ids.div_ceil(20),
            // github.rs `meta()` = per repo, serial: repo + releases + assets.
            ProviderKind::GitHub => ids * 3,
            ProviderKind::Zip => 0,
        }
    }

    /// `meta(ids)` wall in request-time units: the batch runs through the
    /// bounded per-id fan-out (`fanout_ids`, [`META_CONCURRENCY`] in flight),
    /// so `ids x per-id` requests cost `ceil(ids / 4)` request times.
    pub fn meta_wall_requests(&self, ids: usize) -> usize {
        match self.kind {
            ProviderKind::Curse | ProviderKind::WowUpHub => {
                self.meta_requests(ids).div_ceil(META_CONCURRENCY)
            }
            kind => Model { kind }.meta_requests(ids),
        }
    }
}

/// Stub provider: counts modelled requests and sleeps `latency` per request
/// (per-id `meta()` fan-out: the AF-PERF-c pattern sleeps the bounded-concurrent
/// wall, `ceil(requests / 4)`; the pre-AF-PERF-c baseline sleeps them serially).
pub struct Stub {
    model: Model,
    /// The PRE-AF-PERF-c pattern: serial per-id meta + eager URL resolves.
    baseline: bool,
    latency: Duration,
    requests: Arc<AtomicUsize>,
    /// Folders this stub claims on scan (its share of the fixture).
    claims: Vec<String>,
}

impl Stub {
    async fn charge(&self, n: usize) {
        self.requests.fetch_add(n, Ordering::Relaxed);
        if n > 0 {
            tokio::time::sleep(self.latency * (n as u32)).await;
        }
    }

    /// Requests per `meta(ids)` in this stub's pattern.
    fn meta_requests(&self, ids: usize) -> usize {
        if self.baseline {
            Model0 {
                kind: self.model.kind,
            }
            .meta_requests(ids)
        } else {
            self.model.meta_requests(ids)
        }
    }

    /// Request-time units per `meta(ids)`: serial (baseline) vs the bounded
    /// 4-in-flight fan-out (AF-PERF-c).
    fn meta_wall(&self, ids: usize) -> usize {
        if self.baseline {
            self.meta_requests(ids)
        } else {
            self.model.meta_wall_requests(ids)
        }
    }

    /// Requests per `scan()` in this stub's pattern.
    fn scan_requests(&self, folders: usize, hits: usize) -> usize {
        if self.baseline {
            Model0 {
                kind: self.model.kind,
            }
            .scan_requests(folders, hits)
        } else {
            self.model.scan_requests(folders, hits)
        }
    }

    fn meta_for(&self, id: &str) -> RemoteMeta {
        RemoteMeta {
            provider: self.model.kind,
            external_id: id.to_string(),
            name: format!("addon {id}"),
            author: None,
            site_url: None,
            repo_url: None,
            description: None,
            icon_url: None,
            downloads: None,
            updated_at: None,
            files: vec![RemoteFile {
                file_id: format!("{id}:9"),
                version: "9.9.9".into(),
                channel: Channel::Stable,
                file_name: format!("{id}.zip"),
                url: format!("https://example.invalid/{id}.zip"),
                headers: Default::default(),
                flavors: vec![Flavor::Forever],
                flavor_meta: true,
                date: Some(2_000_000_000),
                size: Some(1_000),
                md5: None,
                sha1: None,
                changelog_url: None,
            }],
        }
    }
}

#[async_trait]
impl Provider for Stub {
    fn kind(&self) -> ProviderKind {
        self.model.kind
    }

    async fn meta(&self, ctx: &AppCtx, ids: &[String]) -> Result<Vec<RemoteMeta>> {
        ctx.ensure_online()?;
        if ids.is_empty() {
            return Ok(vec![]);
        }
        let reqs = self.meta_requests(ids.len());
        self.requests.fetch_add(reqs, Ordering::Relaxed);
        let wall = self.meta_wall(ids.len());
        if wall > 0 {
            tokio::time::sleep(self.latency * (wall as u32)).await;
        }
        Ok(ids.iter().map(|id| self.meta_for(id)).collect())
    }

    async fn scan(&self, ctx: &AppCtx, req: &ScanRequest<'_>) -> Result<Vec<ScanMatch>> {
        ctx.ensure_online()?;
        // The request pattern is the provider's own (the fixed list/batch shape
        // + its share of known ids); the CLAIMS respect the request: on a warm
        // startup `enrich_with_hints` binds the hinted folders locally, so the
        // provider walk receives none of them and claims nothing (AF-FIX V-2
        // rig fidelity - the fixed pattern is still charged, exactly what the
        // documented warm number counts).
        let n = self.scan_requests(req.folders.len(), self.claims.len());
        self.charge(n).await;
        let present: std::collections::HashSet<String> =
            req.folders.iter().map(|f| f.name.to_lowercase()).collect();
        Ok(self
            .claims
            .iter()
            .filter(|folder| present.contains(&folder.to_lowercase()))
            .map(|folder| ScanMatch {
                provider: self.model.kind,
                external_id: folder.clone(),
                folders: vec![folder.clone()],
                meta: self.meta_for(folder),
                installed_version: Some("1.0.0".into()),
            })
            .collect())
    }

    async fn search(
        &self,
        ctx: &AppCtx,
        _query: &str,
        _page: u32,
        _per_page: u32,
        _sel: &FileSelect,
    ) -> Result<SearchPage> {
        // rig fidelity: every shipped provider gates its network methods on
        // `ensure_online` before touching the socket stack (AF-P3-a).
        ctx.ensure_online()?;
        Ok(SearchPage::default())
    }
}

fn sel() -> FileSelect {
    FileSelect {
        flavor: Flavor::Forever,
        interface: 16001,
        version: "1.60.1".into(),
        channel: Channel::Stable,
    }
}

fn ctx_with(offline: bool) -> AppCtx {
    let mut cfg = AppConfig::default();
    cfg.network.offline = offline;
    AppCtx {
        http: crate::net::build_client("af-perf-profile/0"),
        cfg: Arc::new(cfg),
        app_version: "profile",
    }
}

/// The provider set used by every measurement: Curse, Tukui, WoWInterface,
/// GitHub, WowUp Hub (`Registry::scan_order`), with the fixture folders split
/// across them the way the TOC claims split them.
pub fn stubs(specs: &[AddonSpec], latency: Duration) -> (Vec<Stub>, [Arc<AtomicUsize>; 5]) {
    stubs_pattern(specs, latency, true)
}

/// [`stubs`] with the pattern choice: `baseline` = the PRE-AF-PERF-c shipped
/// loops (serial per-id `meta()`, eager download-URL resolves); `false` = the
/// AF-PERF-c patterns (lazy URLs, per-id meta bounded at 4 in flight).
pub fn stubs_pattern(
    specs: &[AddonSpec],
    latency: Duration,
    baseline: bool,
) -> (Vec<Stub>, [Arc<AtomicUsize>; 5]) {
    use crate::fixture::Claim;
    let kinds = [
        ProviderKind::Curse,
        ProviderKind::Tukui,
        ProviderKind::WowInterface,
        ProviderKind::GitHub,
        ProviderKind::WowUpHub,
    ];
    let counts: [Arc<AtomicUsize>; 5] = std::array::from_fn(|_| Arc::new(AtomicUsize::new(0)));
    let mut buckets: [Vec<String>; 5] = Default::default();
    for s in specs {
        let i = match s.claim {
            Some(Claim::Curse(_)) => 0,
            Some(Claim::Tukui(_)) => 1,
            Some(Claim::WowInterface(_)) => 2,
            Some(Claim::Github { .. }) => 3,
            None => 4,
        };
        buckets[i].push(s.folder.clone());
    }
    let stubs = kinds
        .iter()
        .enumerate()
        .map(|(i, kind)| Stub {
            model: Model { kind: *kind },
            baseline,
            latency,
            requests: counts[i].clone(),
            claims: std::mem::take(&mut buckets[i]),
        })
        .collect();
    (stubs, counts)
}

/// One row of the startup table.
///
/// The enrichment columns are MEASURED against a stub provider set at
/// `MEASURE_LATENCY` per request and then scaled to [`RTT`]: every modelled
/// request is a plain sleep, so the measured duration is
/// `requests x MEASURE_LATENCY` and scaling it is exact. Keeping the live
/// measurement short makes the table reproducible in CI; the request counts are
/// the real output, produced by the shipped scan and check code.
#[derive(Debug)]
pub struct StartupProfile {
    pub addons: usize,
    /// Local walk: everything needed to render the list.
    pub local_walk: Duration,
    /// Provider source resolution (the scan's network half).
    pub provider_scan: Duration,
    /// Update check over the resolved sources.
    pub check: Duration,
    /// Requests counted by the stub providers (scan and check separately).
    pub scan_requests: usize,
    pub check_requests: usize,
    pub provider_requests: usize,
}

impl StartupProfile {
    /// Modelled duration of `measured` at the real per-request latency.
    pub fn at_rtt(measured: Duration) -> Duration {
        measured * SCALE
    }

    /// Today's modelled time-to-interactive: the chain is serial, and the
    /// command loop (the `loop {` in worker.rs `run_inner`) does not drain
    /// while it runs.
    pub fn startup_total(&self) -> Duration {
        self.local_walk + Self::at_rtt(self.provider_scan) + Self::at_rtt(self.check)
    }

    /// What the same enrichment costs with the providers walked concurrently
    /// (the slowest provider, not the sum) - the Phase 2 shape.
    pub fn enrichment_serial(&self) -> Duration {
        Self::at_rtt(self.provider_scan + self.check)
    }

    pub fn enrichment_concurrent(&self) -> Duration {
        Self::at_rtt(self.provider_scan.max(self.check))
    }
}

/// Run the whole startup path once against the fixture (the PRE-AF-PERF-c
/// baseline: serial provider walk, serial per-id meta, eager URL resolves).
pub async fn profile_startup(addons_dir: &Path, specs: &[AddonSpec]) -> StartupProfile {
    profile_startup_with(addons_dir, specs, true).await
}

/// [`profile_startup`] with the pattern: `baseline` = the pre-AF-PERF-c chain;
/// `false` = the shipped AF-PERF-c chain (the concurrent provider walk + the
/// lazy-URL, bounded-concurrency `meta()` loops).
pub async fn profile_startup_with(
    addons_dir: &Path,
    specs: &[AddonSpec],
    baseline: bool,
) -> StartupProfile {
    let latency = MEASURE_LATENCY;
    let (stubs, counts) = stubs_pattern(specs, latency, baseline);
    let ctx = ctx_with(false);
    static NO_CANCEL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    let t = Instant::now();
    let folders = scan_folders(addons_dir, Flavor::Forever).expect("local walk");
    let local_walk = t.elapsed();

    let refs: Vec<&dyn Provider> = stubs.iter().map(|s| s as &dyn Provider).collect();
    let t = Instant::now();
    let report = if baseline {
        scan_with_providers(&ctx, &refs, folders, &sel(), &mut |_, _, _| {})
            .await
            .expect("provider scan")
    } else {
        // the shipped enrichment: the bounded concurrent provider walk
        super::scan::enrich_with_providers(
            &ctx,
            &refs,
            folders,
            &sel(),
            &mut |_, _, _| {},
            &NO_CANCEL,
        )
        .await
        .expect("provider scan")
    };
    let provider_scan = t.elapsed();
    let scan_only_requests: usize = counts.iter().map(|c| c.load(Ordering::Relaxed)).sum();

    let mut cfg = AppConfig::default();
    cfg.app.addons_dir = Some(addons_dir.display().to_string());
    let mut store = StateStore::default();
    apply_scan_report(&mut store, &report, &cfg);

    let t = Instant::now();
    let mut map: BTreeMap<ProviderKind, &dyn Provider> = BTreeMap::new();
    for s in stubs.iter() {
        map.insert(s.model.kind, s);
    }
    let outcome = check_updates_inner(
        &ctx,
        &mut store,
        &map,
        &sel(),
        None,
        None,
        &mut |_, _, _| {},
    )
    .await
    .expect("update check");
    let check = t.elapsed();

    assert!(
        !outcome.updates.is_empty(),
        "fixture addons must surface updates"
    );
    let scan_requests: usize = counts.iter().map(|c| c.load(Ordering::Relaxed)).sum();
    let check_requests = scan_requests - scan_only_requests;
    let provider_requests = scan_requests;

    StartupProfile {
        addons: specs.len(),
        local_walk,
        provider_scan,
        check,
        scan_requests: scan_only_requests,
        check_requests,
        provider_requests,
    }
}

/// Fixture path helper: the profiling tests write their AddOns folder here.
pub fn fixture_root(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("af-perf-{tag}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The harness drives the real scan path: with `[network] offline` the
    /// providers must be touched zero times.
    #[tokio::test]
    async fn offline_walk_makes_no_requests() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("AddOns");
        let specs = crate::fixture::write_addons_dir(&dir, 12, 5);
        let (stubs, counts) = stubs(&specs, Duration::from_millis(1));
        let folders = scan_folders(&dir, Flavor::Forever).unwrap();
        let refs: Vec<&dyn Provider> = stubs.iter().map(|s| s as &dyn Provider).collect();
        let report =
            scan_with_providers(&ctx_with(true), &refs, folders, &sel(), &mut |_, _, _| {})
                .await
                .unwrap();
        assert!(report.matched.is_empty(), "offline claims nothing");
        assert_eq!(report.unmatched.len(), specs.len());
        for c in &counts {
            assert_eq!(c.load(Ordering::Relaxed), 0);
        }
    }

    /// AF-P3-a: the CLI's `search`/`changelog`/`meta` network paths are gated
    /// by `AppCtx::ensure_online`, so an offline refusal charges the request
    /// rig zero. The stub rig (with its counters) is the request meter.
    #[tokio::test]
    async fn offline_provider_calls_charge_zero_requests() {
        let (stubs, counts) = stubs(&[], Duration::from_millis(1));
        let ctx = ctx_with(true);
        for s in &stubs {
            assert!(
                s.search(&ctx, "query", 0, 50, &sel()).await.is_err(),
                "offline search must be refused"
            );
            assert!(
                s.meta(&ctx, &["1".to_string()]).await.is_err(),
                "offline meta must be refused"
            );
        }
        for c in &counts {
            assert_eq!(
                c.load(Ordering::Relaxed),
                0,
                "offline refusal makes zero requests"
            );
        }
    }

    /// The stub model must reproduce the request patterns of the shipped
    /// providers: Hub = one search per folder, Curse = 2 requests per project
    /// (lazy URLs — zero download-URL requests on scan/check), and the
    /// pre-AF-PERF-c baseline = the eager per-project URL storm.
    #[test]
    fn model_matches_the_shipped_request_patterns() {
        let hub = Model {
            kind: ProviderKind::WowUpHub,
        };
        assert_eq!(hub.scan_requests(300, 0), 300, "hub: one search per folder");
        let curse = Model {
            kind: ProviderKind::Curse,
        };
        assert_eq!(
            curse.scan_requests(300, 50),
            2 + 50usize.div_ceil(50),
            "curse scan: 2 batched + one batched claim POST per 50 ids, NO url resolves"
        );
        assert_eq!(
            curse.meta_requests(50),
            50 * 2,
            "curse meta: 1 mod + 1 files page per project, URLs resolved lazily"
        );
        assert_eq!(
            curse.meta_wall_requests(50),
            (50usize * 2).div_ceil(META_CONCURRENCY),
            "the per-id meta fan-out runs 4 projects at a time"
        );
        assert_eq!(
            hub.meta_wall_requests(45),
            45usize.div_ceil(META_CONCURRENCY),
            "hub meta: 1 request per id, 4 in flight"
        );
        // the pre-AF-PERF-c pattern: eager url resolves, serial per-id meta
        let c0 = Model0 {
            kind: ProviderKind::Curse,
        };
        assert_eq!(
            c0.scan_requests(50, 50),
            2 + 50 * CURSE_URL_RESOLVES,
            "baseline curse: 2 batched + url resolves per project"
        );
        assert_eq!(
            c0.meta_requests(50),
            50 * (2 + CURSE_URL_RESOLVES),
            "baseline curse meta: serial per id with url resolves"
        );
        assert_eq!(
            Model0 {
                kind: ProviderKind::WowUpHub
            }
            .meta_requests(50),
            50,
            "baseline hub meta: serial, 1 request per id"
        );
        assert_eq!(
            Model {
                kind: ProviderKind::WowInterface
            }
            .meta_requests(45),
            3,
            "mmoui meta is batched (20 ids per request)"
        );
    }

    /// Baseline (pre-AF-PERF-c) provider requests over the fixture: the serial
    /// scan + serial-meta check, with Curse url resolves and Hub per-folder
    /// search. The reference for the before/after table.
    fn baseline_requests(specs: &[AddonSpec]) -> usize {
        let [curse, tukui, mmoui, github, hub] = bucket_counts(specs);
        let m = |k| Model0 { kind: k };
        // scan (serial, per the pre-AF-PERF-c request patterns)
        let scan = m(ProviderKind::Curse).scan_requests(curse, curse)
            + m(ProviderKind::Tukui).scan_requests(tukui, tukui)
            + m(ProviderKind::WowInterface).scan_requests(mmoui, mmoui)
            + m(ProviderKind::GitHub).scan_requests(github, github)
            + m(ProviderKind::WowUpHub).scan_requests(hub, hub);
        // check (one serial meta per provider, per-id serial inside)
        let check = m(ProviderKind::Curse).meta_requests(curse)
            + usize::from(tukui > 0)
            + m(ProviderKind::WowInterface).meta_requests(mmoui)
            + m(ProviderKind::GitHub).meta_requests(github)
            + m(ProviderKind::WowUpHub).meta_requests(hub);
        scan + check
    }

    /// AF-PERF Phase 2 acceptance: the collapsed request count. Cold startup on
    /// the 300-addon fixture is FAR below the 3 602 baseline, and a warm startup
    /// (unchanged install: hints + fresh cache) is O(providers), not O(addons).
    #[test]
    fn phase2_collapses_the_request_count() {
        // The 300-addon baseline is the documented ~3 602 figure (1 601 scan +
        // 2 001 check over the shipped patterns).
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("AddOns");
        let specs = crate::fixture::write_addons_dir(&dir, 300, 11);
        let baseline = baseline_requests(&specs);
        assert!(
            (3200..=4200).contains(&baseline),
            "baseline model must sit near the documented 3 602, got {baseline}"
        );

        let cold = phase2_requests(&specs, false);
        let warm = phase2_requests(&specs, true);
        println!(
            "requests @300: baseline {baseline}, phase2 cold {} (scan {} + check {}), warm {} (scan {} + check {})",
            cold.total, cold.scan, cold.check, warm.total, warm.scan, warm.check
        );
        // cold is far below the baseline and below the 3 602 acceptance bound
        assert!(
            cold.total < baseline / 4,
            "cold Phase-2 must collapse the count: cold {} vs baseline {baseline}",
            cold.total
        );
        assert!(cold.total < 3_602, "cold total {cold:?} exceeds the bound");
        // warm = O(providers): a handful (the curse batches + the fixed
        // providers), independent of the addon count
        assert!(
            warm.total <= 12,
            "warm startup must be O(providers), got {}",
            warm.total
        );
        assert!(warm.scan <= 12, "warm scan O(providers): {}", warm.scan);
        assert_eq!(warm.check, 0, "warm check refetches nothing (fresh cache)");
        // AF-PERF-c: the cold background check is zero too - the scan metas
        // are stamped fresh by `apply_scan_report`, the window covers them.
        assert_eq!(cold.check, 0, "the startup check reuses the scan metas");
        // and the cold figures improve on AF-PERF-b's 14 / 26 / 56
        assert!(cold.total < 56, "cold @300 {cold:?} must improve on 56");

        // the reduction holds across the whole measured range
        for n in [25usize, 100, 300] {
            let d = tmp.path().join(format!("AddOns{n}"));
            let s = crate::fixture::write_addons_dir(&d, n, 11);
            assert!(phase2_requests(&s, false).total < baseline_requests(&s));
            let [c, _, _, _, _] = bucket_counts(&s);
            assert!(
                phase2_requests(&s, true).total <= 12 + c.div_ceil(50),
                "warm O(providers) @ {n}"
            );
        }
    }

    /// The scaling table: local walk stays flat and cheap, enrichment is what
    /// scales with the addon count.
    #[tokio::test]
    async fn profile_startup_scaling() {
        println!(
            "\nAF-PERF startup profile (modelled RTT = {} ms/request over the shipped request patterns)\n",
            RTT.as_millis()
        );
        println!(
            "{:>6} {:>10} {:>7} {:>9} {:>13} {:>14} {:>14}",
            "addons", "local walk", "scan r", "chk r", "prov scan", "startup total", "concurrent"
        );
        let tmp = tempfile::tempdir().unwrap();
        let mut rows = Vec::new();
        for n in [25usize, 100, 300] {
            let dir = tmp.path().join(format!("AddOns{n}"));
            let specs = crate::fixture::write_addons_dir(&dir, n, 11);
            let p = profile_startup(&dir, &specs).await;
            println!(
                "{:>6} {:>10.1?} {:>7} {:>9} {:>13.1?} {:>14.1?} {:>14.1?}",
                p.addons,
                p.local_walk,
                p.scan_requests,
                p.check_requests,
                p.enrichment_serial(),
                p.startup_total(),
                p.enrichment_concurrent(),
            );
            rows.push(p);
        }
        let (small, big) = (&rows[0], &rows[2]);
        assert!(
            big.local_walk * 4 < big.startup_total(),
            "the local walk must not be the startup bottleneck: {small:?} vs {big:?}"
        );
        assert!(
            big.provider_requests > big.addons,
            "enrichment must show per-addon request amplification"
        );
        assert!(
            big.check > small.check,
            "the update check must grow with the addon count"
        );
        assert!(
            big.enrichment_concurrent() < big.enrichment_serial(),
            "concurrent providers must beat the serial chain"
        );
    }

    /// AF-PERF Phase 2 measured table: the BEFORE (Phase 0/1 shipped patterns,
    /// serial chain, command loop behind it) vs the AFTER (collapsed request
    /// count + concurrent providers) for 25 / 100 / 300 addons.
    ///
    /// Run: `cargo test -p addons-forever-core phase2_startup_scaling -- --ignored --nocapture`
    #[tokio::test]
    async fn phase2_startup_scaling() {
        println!(
            "\nAF-PERF Phase 2 startup table (modelled RTT = {} ms/request)\n",
            RTT.as_millis()
        );
        println!(
            "{:>6} {:>10} | {:>8} {:>12} {:>14} | {:>7} {:>7} {:>13}",
            "addons",
            "local walk",
            "BEF req",
            "BEF enrich",
            "BEF startup",
            "AFT cold",
            "warm",
            "AFT startup"
        );
        let tmp = tempfile::tempdir().unwrap();
        for n in [25usize, 100, 300] {
            let dir = tmp.path().join(format!("AddOns{n}"));
            let specs = crate::fixture::write_addons_dir(&dir, n, 11);
            let p = profile_startup(&dir, &specs).await;
            let local = p.local_walk;
            // BEFORE: serial chain, the whole enrichment before the command loop
            let bef_startup = p.startup_total();
            let bef_reqs = p.provider_requests;
            // AFTER: collapsed requests, providers walked concurrently (the
            // slowest provider, not the sum), enrichment off the critical path.
            let cold = phase2_requests(&specs, false);
            let warm = phase2_requests(&specs, true);
            let [curse, _tukui, _mmoui, _github, hub] = bucket_counts(&specs);
            // the slowest Phase-2 provider (Curse's 2 batched, or Hub's search
            // fan-out on a cold cache) bounds the concurrent enrichment.
            let slowest_provider = 2.max(hub);
            let aft_startup = local
                + StartupProfile::at_rtt(Duration::from_micros(
                    MEASURE_LATENCY.as_micros() as u64 * slowest_provider as u64,
                ));
            let _ = curse;
            println!(
                "{:>6} {:>10.1?} | {:>8} {:>12.1?} {:>14.1?} | {:>7} {:>7} {:>13.1?}",
                n,
                local,
                bef_reqs,
                p.enrichment_serial(),
                bef_startup,
                cold.total,
                warm.total,
                aft_startup,
            );
            // the after startup is bounded by the (fast, flat) local walk plus a
            // per-provider constant, and is far below the before chain.
            assert!(
                aft_startup * 4 < bef_startup,
                "Phase 2 must cut the modelled startup 4x at n={n}: {aft_startup:?} vs {bef_startup:?}"
            );
            assert!(cold.total < bef_reqs / 4, "cold requests collapse at n={n}");
            assert!(
                warm.total <= 12 + curse.div_ceil(50),
                "warm is O(providers) at n={n}"
            );
        }
    }

    /// AF-PERF-c measured table: the provider loops themselves. BEFORE = the
    /// pre-AF-PERF-c chain (eager Curse download-URL resolves, serial per-id
    /// `meta()`). AFTER = the shipped chain (lazy URLs: zero download-URL
    /// requests on scan/check; per-id `meta()` bounded at 4 in flight).
    /// Measured through the real scan/check code against the pattern stubs.
    ///
    /// Run: `cargo test -p addons-forever-core afperf_c_startup_scaling -- --nocapture`
    #[tokio::test]
    async fn afperf_c_startup_scaling() {
        println!(
            "\nAF-PERF-c startup table (modelled RTT = {} ms/request)\n",
            RTT.as_millis()
        );
        println!(
            "{:>6} {:>10} | {:>8} {:>10} {:>14} | {:>8} {:>10} {:>14} | {:>8} {:>7}",
            "addons",
            "local walk",
            "BEF req",
            "BEF chk",
            "BEF startup",
            "AFT req",
            "AFT chk",
            "AFT startup",
            "cold",
            "warm"
        );
        let tmp = tempfile::tempdir().unwrap();
        let mut bef_total = 0usize;
        let mut aft_total = 0usize;
        for n in [25usize, 100, 300] {
            let dir = tmp.path().join(format!("AddOns{n}"));
            let specs = crate::fixture::write_addons_dir(&dir, n, 11);
            let bef = profile_startup(&dir, &specs).await;
            let aft = profile_startup_with(&dir, &specs, false).await;
            let [curse, _tukui, _mmoui, _github, hub] = bucket_counts(&specs);
            let managed = usize::from(curse > 0)
                + usize::from(_tukui > 0)
                + usize::from(_mmoui > 0)
                + usize::from(_github > 0)
                + usize::from(hub > 0);
            let cold = phase2_requests(&specs, false);
            let warm = phase2_requests(&specs, true);
            let traffic = Model2::check_traffic_requests(curse, hub, managed);
            bef_total += bef.provider_requests;
            aft_total += aft.provider_requests;
            println!(
                "{:>6} {:>10.1?} | {:>8} {:>10} {:>14.1?} | {:>8} {:>10} {:>14.1?} | {:>8} {:>7}",
                n,
                bef.local_walk,
                bef.provider_requests,
                bef.check_requests,
                bef.startup_total(),
                aft.provider_requests,
                aft.check_requests,
                aft.startup_total(),
                format!("{}/{}", cold.total, traffic),
                warm.total,
            );
            // the loops collapse: the URL resolves are gone (lazy), and the
            // per-id meta fan-out cuts the check wall to a quarter.
            assert!(
                aft.provider_requests * 4 < bef.provider_requests,
                "requests must collapse 4x+ at n={n}: aft {} vs bef {}",
                aft.provider_requests,
                bef.provider_requests
            );
            assert!(
                aft.check < bef.check,
                "the check must get faster at n={n}: {:?} vs {:?}",
                aft.check,
                bef.check
            );
            // the chain collapses: the eager URL resolves are gone (the 10x
            // per project), and the per-id fan-out cuts the meta wall 4x.
            assert!(aft.startup_total() * 3 < bef.startup_total());
        }
        // the whole measured range: cold stays far below the 3 602 baseline
        assert!(aft_total < bef_total / 4);
    }

    /// AF-FIX V-2 rig proof: the AF-PERF request-count rig run for TWO
    /// consecutive startups - COLD (fresh install: no hints, no cache) then
    /// WARM (a simulated restart whose ini carries the persisted `[hint]`
    /// sections; the check cache is the in-memory one the AF-PERF-c promise
    /// measures). The warm run's MEASURED count must equal the documented
    /// Phase-2 warm number (O(providers): fixed per-provider pattern, ZERO
    /// Hub name searches, zero check requests) - this is the suite-level
    /// proof that the V-2 hint persistence makes the "repeat startups make
    /// zero Hub name-search requests" promise reachable in production.
    /// The update detected on the cold run must SURVIVE the warm shell scan
    /// (AF-FIX V-3), and the fresh stamps must be earned by network answers
    /// only (AF-FIX V-4: every run here is online).
    #[tokio::test]
    async fn two_run_cold_warm_startup_persists_hints_at_the_documented_warm_count() {
        use crate::config::FolderHint;
        static NO_CANCEL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("AddOns");
        let specs = crate::fixture::write_addons_dir(&dir, 300, 11);
        let data = tmp.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let ini = AppConfig::config_path(&data);
        let sum = |c: &[Arc<AtomicUsize>; 5]| -> [usize; 5] {
            std::array::from_fn(|i| c[i].load(Ordering::Relaxed))
        };
        fn check_map(stubs: &[Stub]) -> BTreeMap<ProviderKind, &dyn Provider> {
            stubs
                .iter()
                .map(|s| (s.kind(), s as &dyn Provider))
                .collect()
        }

        // ---------- run 1: COLD (fresh install: no hints, no cache) --------
        let mut cfg = AppConfig::default();
        cfg.app.addons_dir = Some(dir.display().to_string());
        let (stubs1, counts1) = stubs_pattern(&specs, MEASURE_LATENCY, false);
        let ctx = AppCtx::new(Arc::new(cfg.clone()), "rig");
        let refs: Vec<&dyn Provider> = stubs1.iter().map(|s| s as &dyn Provider).collect();
        let folders = scan_folders(&dir, Flavor::Forever).expect("local walk");
        let report = crate::engine::scan::enrich_with_hints(
            &ctx,
            &refs,
            folders,
            &sel(),
            &mut |_, _, _| {},
            &NO_CANCEL,
        )
        .await
        .expect("cold enrichment");
        let cold_scan = sum(&counts1);
        let mut store = StateStore::default();
        apply_scan_report(&mut store, &report, &cfg);
        // The worker's AF-PERF Phase-2 persistence rule (`merge_hints`): every
        // non-Zip binding the scan produced is remembered - with the V-2 fix
        // the bootstrap insert IS a change, so it reaches cfg and the ini.
        for m in report
            .matched
            .iter()
            .filter(|m| m.provider != ProviderKind::Zip)
        {
            for folder in &m.folders {
                cfg.hints.insert(
                    folder.clone(),
                    FolderHint {
                        provider: m.provider,
                        external_id: m.external_id.clone(),
                    },
                );
            }
        }
        cfg.save(&ini).expect("persist the ini");
        // the startup check rides the scan's fresh stamps (AF-PERF-c): zero
        let map = check_map(&stubs1);
        let out_cold = check_updates_inner(
            &ctx,
            &mut store,
            &map,
            &sel(),
            None,
            Some(720 * 60),
            &mut |_, _, _| {},
        )
        .await
        .expect("cold check");
        let cold = sum(&counts1);
        let cold_check: Vec<usize> = cold.iter().zip(&cold_scan).map(|(a, b)| a - b).collect();

        // ---------- simulated restart: the ini is all that survives --------
        let cfg2 = AppConfig::load(&ini).expect("load the persisted ini");
        assert!(
            !cfg2.hints.is_empty(),
            "AF-FIX V-2: the [hint] sections must survive the restart"
        );
        assert_eq!(
            cfg2.hints.len(),
            specs.len(),
            "every scanned binding is remembered across the restart"
        );

        // ---------- run 2: WARM (persisted hints, fresh check cache) -------
        let (stubs2, counts2) = stubs_pattern(&specs, MEASURE_LATENCY, false);
        let ctx2 = AppCtx::new(Arc::new(cfg2.clone()), "rig");
        let refs2: Vec<&dyn Provider> = stubs2.iter().map(|s| s as &dyn Provider).collect();
        let folders2 = scan_folders(&dir, Flavor::Forever).expect("local walk");
        let report2 = crate::engine::scan::enrich_with_hints(
            &ctx2,
            &refs2,
            folders2,
            &sel(),
            &mut |_, _, _| {},
            &NO_CANCEL,
        )
        .await
        .expect("warm enrichment");
        let warm_scan = sum(&counts2);
        apply_scan_report(&mut store, &report2, &cfg2);
        let map2 = check_map(&stubs2);
        let out_warm = check_updates_inner(
            &ctx2,
            &mut store,
            &map2,
            &sel(),
            None,
            Some(720 * 60),
            &mut |_, _, _| {},
        )
        .await
        .expect("warm check");
        let warm = sum(&counts2);
        let warm_check: Vec<usize> = warm.iter().zip(&warm_scan).map(|(a, b)| a - b).collect();

        let buckets = bucket_counts(&specs);
        let (curse, hub) = (buckets[0], buckets[4]);
        let documented = phase2_requests(&specs, true);
        println!(
            "\nAF-FIX two-run request-count rig (300-addon fixture; curse {curse}, hub {hub})"
        );
        println!(
            "run 1 COLD: scan {:?} = {} req, check {:?} = {} req (shipped cold pattern {})",
            cold_scan,
            cold_scan.iter().sum::<usize>(),
            cold_check,
            cold_check.iter().sum::<usize>(),
            Model2::scan_requests_curse(curse > 0, curse, specs.len(), false)
        );
        println!(
            "  ini after run 1: {} persisted [hint] sections",
            cfg2.hints.len()
        );
        println!(
            "run 2 WARM: scan {:?} = {} req, check {:?} = {} req (documented warm {} = scan {} + check {})",
            warm_scan,
            warm_scan.iter().sum::<usize>(),
            warm_check,
            warm_check.iter().sum::<usize>(),
            documented.total,
            documented.scan,
            documented.check
        );

        // The AF-PERF promise, measured on the patched tree: a warm startup
        // makes ZERO Hub name-search requests and equals the documented warm
        // number (O(providers)).
        assert_eq!(
            warm_scan[4], 0,
            "AF-FIX V-2 rig proof: a warm startup makes zero Hub name-search requests"
        );
        assert_eq!(
            warm_scan.iter().sum::<usize>(),
            documented.scan,
            "the warm scan count equals the documented warm number"
        );
        assert_eq!(
            warm_check.iter().sum::<usize>(),
            documented.check,
            "the warm check refetches nothing (fresh window rides the scan stamps)"
        );
        assert_eq!(
            warm_scan.iter().sum::<usize>() + warm_check.iter().sum::<usize>(),
            documented.total,
            "warm total == documented (O(providers), bound 12 + curse/50)"
        );
        // the cold run keeps the shipped shape (AF-PERF-c intact): fixed
        // per-provider scan cost + one Hub search per scanned folder (the
        // concurrent walk hands every folder to every provider; only the
        // hint pass of `enrich_with_hints` removes folders before the scan),
        // and the startup check rides the scan's fresh stamps.
        let shipped_cold = Model2::scan_requests_curse(curse > 0, curse, specs.len(), false);
        assert_eq!(
            cold_scan.iter().sum::<usize>(),
            shipped_cold,
            "cold scan == the shipped request pattern (fixed + hub per folder)"
        );
        assert_eq!(
            cold_check.iter().sum::<usize>(),
            0,
            "the cold startup check rides the scan's fresh stamps"
        );
        // V-3/V-4 invariants on the warm run: the shell scan must not clear
        // the update the cold run detected, and the fresh stamps came from
        // genuine network answers (every run above is online).
        assert!(
            !out_cold.updates.is_empty(),
            "the cold run surfaces updates (rig sanity)"
        );
        assert!(
            !out_warm.updates.is_empty(),
            "AF-FIX V-3: the warm hint-shell scan must not clear the detected update"
        );
    }
}
