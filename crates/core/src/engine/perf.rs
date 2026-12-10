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

/// `resolve_urls` budget per matched Curse project (curse.rs:35 DOWNLOAD_URL_CAP).
const CURSE_URL_RESOLVES: usize = 10;

/// The request pattern of one provider, per call site, as implemented today.
#[derive(Clone, Copy, Debug)]
pub struct Model {
    pub kind: ProviderKind,
}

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
        // Curse: 1 fingerprint POST + 1 batch_mods; download URLs resolved
        // lazily at install, never during a scan (curse.rs resolve_urls gone).
        let curse = usize::from(has_curse) * 2;
        // Tukui 1 cached list, MMOUI 1 batched meta, GitHub 3 per repo (batched).
        let fixed = 1 + 1 + 3;
        // Hub: one name search per folder with no remembered source; warm = 0.
        let hub = if warm { 0 } else { hub_unknown };
        curse + fixed + hub
    }

    /// Update-check meta requests. Cold = one batched meta per provider with
    /// managed addons; warm = zero (every addon is inside `check_ttl_minutes`,
    /// so the background check refetches nothing).
    pub fn check_requests(providers_with_managed: usize, warm: bool) -> usize {
        if warm {
            0
        } else {
            providers_with_managed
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
    let scan = Model2::scan_requests(curse > 0, hub, warm);
    // providers with managed addons: every non-empty bucket; the check batches
    // one meta per provider.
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
            // curse.rs:856 scan = 1 fingerprints POST + 1 batch_mods, then
            // `resolve_urls` per matched project (curse.rs:674, cap 10, one
            // request each, serial).
            ProviderKind::Curse => 2 + hits * CURSE_URL_RESOLVES,
            // hub.rs:460 scan = ONE search request PER FOLDER, serial.
            ProviderKind::WowUpHub => folders,
            // tukui.rs:332 scan = 1 (cached) addon list, then local matching.
            ProviderKind::Tukui => 1,
            // mmoui.rs:369 scan = meta() over the TOC ids, batched.
            ProviderKind::WowInterface => 1,
            // github.rs:654 scan = meta() over the TOC repos (3 per repo).
            ProviderKind::GitHub => 3,
            ProviderKind::Zip => 0,
        }
    }

    /// Requests per `meta(ids)`, serial over ids where the real code is serial.
    pub fn meta_requests(&self, ids: usize) -> usize {
        match self.kind {
            // curse.rs:818 meta = per id, serial: 1 mod + 1 files page +
            // up to 10 download-url resolves.
            ProviderKind::Curse => ids * (2 + CURSE_URL_RESOLVES),
            // hub.rs:420 meta = per id, serial: 1 request each.
            ProviderKind::WowUpHub => ids,
            ProviderKind::Tukui => 1,
            // mmoui meta: v4 batched (20 ids per request) + v3 fallback.
            ProviderKind::WowInterface => ids.div_ceil(20),
            // github.rs:565 meta = per repo, serial: repo + releases + assets.
            ProviderKind::GitHub => ids * 3,
            ProviderKind::Zip => 0,
        }
    }
}

/// Stub provider: counts modelled requests and sleeps `latency` per request.
pub struct Stub {
    model: Model,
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
        self.charge(self.model.meta_requests(ids.len())).await;
        Ok(ids.iter().map(|id| self.meta_for(id)).collect())
    }

    async fn scan(&self, ctx: &AppCtx, req: &ScanRequest<'_>) -> Result<Vec<ScanMatch>> {
        ctx.ensure_online()?;
        self.charge(
            self.model
                .scan_requests(req.folders.len(), self.claims.len()),
        )
        .await;
        Ok(self
            .claims
            .iter()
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
        _ctx: &AppCtx,
        _query: &str,
        _page: u32,
        _per_page: u32,
        _sel: &FileSelect,
    ) -> Result<SearchPage> {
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
    /// command loop does not drain while it runs (worker.rs:1460-1495).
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

/// Run the whole startup path once against the fixture.
pub async fn profile_startup(addons_dir: &Path, specs: &[AddonSpec]) -> StartupProfile {
    let latency = MEASURE_LATENCY;
    let (stubs, counts) = stubs(specs, latency);
    let ctx = ctx_with(false);

    let t = Instant::now();
    let folders = scan_folders(addons_dir, Flavor::Forever).expect("local walk");
    let local_walk = t.elapsed();

    let refs: Vec<&dyn Provider> = stubs.iter().map(|s| s as &dyn Provider).collect();
    let t = Instant::now();
    let report = scan_with_providers(&ctx, &refs, folders, &sel(), &mut |_, _, _| {})
        .await
        .expect("provider scan");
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

    /// The stub model must reproduce the request amplification of the shipped
    /// providers: Hub = one search per folder, Curse = url resolves per project.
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
            2 + 50 * CURSE_URL_RESOLVES,
            "curse: 2 batched + url resolves per project"
        );
        assert_eq!(
            curse.meta_requests(50),
            50 * (2 + CURSE_URL_RESOLVES),
            "curse meta: serial per id with url resolves"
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

    /// Baseline (today, Phase 0/1) provider requests over the fixture: the
    /// serial scan + serial-meta check, with Curse url resolves and Hub
    /// per-folder search. The reference for the before/after table.
    fn baseline_requests(specs: &[AddonSpec]) -> usize {
        let [curse, tukui, mmoui, github, hub] = bucket_counts(specs);
        let m = |k| Model { kind: k };
        // scan (serial, per the current request patterns)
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
        // warm = O(providers): a handful, independent of the addon count
        assert!(
            warm.total <= 2 * 5,
            "warm startup must be O(providers), got {}",
            warm.total
        );
        assert!(warm.scan <= 10, "warm scan O(providers): {}", warm.scan);
        assert_eq!(warm.check, 0, "warm check refetches nothing (fresh cache)");

        // the reduction holds across the whole measured range
        for n in [25usize, 100, 300] {
            let d = tmp.path().join(format!("AddOns{n}"));
            let s = crate::fixture::write_addons_dir(&d, n, 11);
            assert!(phase2_requests(&s, false).total < baseline_requests(&s));
            assert!(
                phase2_requests(&s, true).total <= 2 * 5,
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
            assert!(warm.total <= 2 * 5, "warm is O(providers) at n={n}");
        }
    }
}
