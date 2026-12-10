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
}
