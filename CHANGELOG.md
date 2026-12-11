# Changelog

All notable changes to Addons Forever are documented in this file.

The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project
adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

The AF chain since v0.3.11 (AF-IMP-1, AF-IMP-2, AF-UX3, AF-PERF, AF-P3-a),
built and verified locally; the offline suite is 240 tests (156 core + 84 GUI)
with 12 ignored live/profiling tests.

### Added

- Headless CLI machine surface (`cli.rs`): `--json` on scan, list, check,
  update, install, uninstall, search, changelog, flags, export (manifest to
  stdout) and selfupdate check; stable exit codes (0 ok, 1 fatal, 2 offline-gate
  refusal with zero requests, 3 not found, 4 ambiguous name, 5 partial failure,
  6 usage); top-level `--version`/`-V`, `--help`/`-h`, `--data-dir <dir>` (the
  flag wins over `ADDONS_FOREVER_DATA_DIR`); new `search`, `changelog` and
  `flags` commands; `selfupdate check` / `selfupdate apply`; `--yes` for
  non-interactive uninstall (confirmation now prompts only on a TTY).
- Global auto-update setting with one-time ini migration (AF-UX3a spec 3).
- Modal Remove confirmation dialog (AF-UX3a spec 1).
- Bulk toolbar above the addons table (AF-UX3a spec 4).
- Per-row state vocabulary: Running/Done/Failed badges, persistent failure
  icon, per-row trace, Update-all completion shown in the UI (AF-UX3b spec 5).
- Background provider-scan/check jobs: generation-guarded, cancellable (Stop),
  visible Enriching x/N progress with per-row resolving/checking/failed state
  and settled counts (AF-PERF p2/p3).
- `[hint ...]` ini cache: per-folder provider source hints bound locally, so
  repeat startups make zero Hub name-search requests (AF-PERF p2).
- `check_ttl_minutes` config: the freshness window that lets background checks
  reuse cached metadata (explicit checks always refetch) (AF-PERF p2).
- Startup profiling rig: synthetic AddOns fixture, provider request-pattern
  model, worker startup-timeline harness, measured modelled tables
  (AF-PERF p0/c).
- CLI test module: scripted command-matrix harness (exit codes, `--json`
  shapes, uninstall matching, flags round-trip); GUI state tests for the
  enrichment header lifecycle (AF-PERF p3, AF-P3-a).

### Changed

- Scan split into a local walk plus deferred enrichment: the addon list is
  committed and rendered before providers are contacted (AF-PERF p1).
- Provider network loops collapsed: lazy CurseForge download-URL resolution
  (zero URL requests on scan/check), bounded concurrent per-id metadata,
  bounded concurrent provider walk with priority merge and error isolation.
  Cold startup at 300 addons goes from the measured 3 602-request model to
  under 56; warm startup is O(providers) (AF-PERF p2/c).
- Multi-select: row checkboxes select, the header checkbox is select-all
  (AF-UX3a spec 2).
- Middle-ellipsis for long version strings, folder/ID sub-line dedupe, visible
  sorting indicators (AF-UX3b spec 6); table fill contract, wrapping bulk
  toolbar, adaptive filter, busy-label truncation (AF-UX3b spec 7).
- Bare `addons-forever cli selfupdate` is deprecated: it warns and runs
  `selfupdate check`.

### Fixed

- AF-IMP-1: offline mode is a hard boundary for update installs and the
  self-update payload (SHA256 asset-digest verification, fail-closed);
  never-panic TOC fixes; a single ini writer (no torn autosave); worker
  liveness banner.
- AF-IMP-2: scan claim consistency (one folder, one owner), update
  bookkeeping, staged-download/temp hygiene, interrupted-download sweeps.
- AF-21: partial update/import batches no longer exit 0 (now exit code 5).

## [0.3.11] - 2026-11-26

### Fixed

- Drop quote characters from CurseForge search queries.

## [0.3.10] - 2026-11-25

### Fixed

- Stop ordering text segments in version comparison (0.3.9 regression):
  published display names ending in file names ("16001-45" vs
  "Attune-Forever-v16001-45.zip") no longer fabricate same-version updates;
  letter suffixes inside numeric segments keep ordering (1.0.0d > 1.0.0c) and
  client flavor suffixes stay identity, both covered by tests.

## [0.3.9] - 2026-11-23

### Fixed

- Compare product-prefixed and paren-tagged versions positionally (OpenMap's
  "v0.8.10" vs "OpenMap v0.8.13 (WoW Forever)" no longer reads as newer).

## [0.3.8] - 2026-11-19

### Added

- Big download progress, dependency names resolved across providers, GitHub
  release-stream assets, URL paste support, table fixes, install state
  persisted in the ini.

### Changed

- Release workflow: macOS targets on dedicated runner pools; the arm64 macOS
  target cross-built on the Intel pool.

## [0.3.7] - 2026-11-10

### Fixed

- Never install foreign-flavor files (Questie/QuestieDB incident).
- Rank dependency matches over all search pages; hub/github tag on raw
  metadata; the settings form says when changes are not applied.

## [0.3.6] - 2026-11-10

### Added

- Persisted manual source pins and installed file identity.

### Changed

- PRIVACY.md rewritten to match the implementation.
- Enforced offline mode, `scan_on_start`, and installation-target changes;
  worker keeps config intent, cancels scans, retires legacy state safely.
- Check results, CLI, scheduler, and version decisions made truthful.

### Fixed

- Platform safety and the scope of network authorization; install transaction
  hardened (ownership, streaming caps, safe swaps).

## [0.3.5] - 2026-11-09

### Added

- Theme setting; light mode matches dark mode.

### Fixed

- Windows `addons_dir` losing backslashes when the ini is loaded.

## [0.3.4] - 2026-11-09

### Added

- Flavor switch: clears the list, rescans, restores from cache.

### Changed

- Content-aware proportional columns (slack shrinks before content); compact,
  aligned top bar (uniform 30px controls); tighter Auto column.

## [0.3.3] - 2026-11-09

### Added

- App update notification: announces, installs manually, opt-in auto-install.

### Changed

- Proportional table columns fill the window width.

## [0.3.2] - 2026-11-08

### Added

- Recognize addon dependencies the way addons declare them
  (`OptionalDeps`/`RequiredDeps` keys, embedded-library satisfaction); unified
  release artifact naming.

## [0.3.1] - 2026-11-08

### Added

- Detect addon dependencies and offer to install them.

### Fixed

- Letter-suffix version comparison (`1.0.0d > 1.0.0c`).

## [0.3.0] - 2026-11-07

First public release: portable single-binary addon manager for World of
Warcraft: Forever — provider support (CurseForge, GitHub, Tukui, WoWInterface,
WowUp Hub, direct zips), fingerprint/TOC-based detection of hand-installed
addons, updates with channels, scan/check/install/uninstall/export/import CLI,
and portable ini-only persistence.
