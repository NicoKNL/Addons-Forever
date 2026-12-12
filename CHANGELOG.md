# Changelog

All notable changes to Addons Forever are documented in this file.

The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project
adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

The AF chain since v0.3.11 (AF-IMP-1, AF-IMP-2, AF-UX3, AF-PERF, AF-P3-a,
AF-P3-b, AF-P3-c, AF-FIX, AF-IMP4, AF-PR2A-1), built and verified locally; the
offline suite is 312 tests (181 core + 131 GUI) with 12 ignored live/profiling
tests.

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
- Keyboard accelerators (AF-P3-b spec 1): `Alt+1..4` tabs, `Ctrl+Tab` cycle,
  `F5`/`Ctrl+R` scan, `Ctrl+U` check, `Ctrl+Shift+U` update all - same
  commands and busy guards as the buttons, inert while a modal is open;
  keys shown in tooltips, Settings > About and `docs/KEYBOARD.md`.
- Dialog keyboard model (AF-P3-b spec 2): Escape closes the Set-source and
  Dependencies dialogs (was: Remove only); the Remove dialog focuses Cancel
  on open, Enter = cancel, and the destructive confirm is mouse-only by
  design; the Set-source dialog focuses its field on open, Enter submits.
- Screen-reader labels via AccessKit (AF-P3-b spec 3): per-row accessible
  text (name, source, version, state), status badges mirrored as text,
  named icon-only controls, labeled tab/action buttons.
- Tray mode announces itself (AF-P3-b spec 6): one-time toast + tray
  tooltip on the first minimize-to-tray; closing quits (with a one-time
  notice) when `minimize_to_tray` is on and the platform has no tray.
- "Restart now" after a completed app self-update (AF-P3-b spec 8): a
  persistent banner ("Update installed - vX is ready") with Restart now /
  Later; the relaunch spawns the GUI detached after the close is
  requested, so the single-instance lock transfers cleanly.
- Frame-budget rig (AF-P3-c spec 7): headless, offline event-storm measurement
  on the 300-addon fixture (50 mutations + 300 frames) through the real
  worker -> app event path with the baseline path modelled as the before
  column; prints the measured table (rows per mutation, key work per sort,
  frame wall time).
- Async file dialogs and clipboard paste (AF-P3-c specs 1/2/6): the four
  native pickers (Browse, Export, Import, Save log) and the log-file write
  run on a blocking thread behind a `DialogDriver` seam; the Paste buttons
  (Discover, Settings) fill their field from an event, the 12x10 ms retry
  budget runs off the UI thread.
- Discover reports a capped search honestly (AF-P3-b spec 4): "Showing N of
  M - refine your query" with the provider total, "Showing first N results"
  when the count is unknown.
- Unmanaged addons read "Unmanaged (local folder)" in the Source column and
  tooltip (AF-P3-b spec 5) - "Zip URL" was never true for them.

### Changed

- The official Windows release artifact is now `x86_64-pc-windows-msvc`
  (ARC-60/ARC-67); `x86_64-pc-windows-gnu` is retained as a CI compile
  check and published self-update compat asset, so existing GNU installs
  keep self-updating. Self-update asset selection is unchanged: the runtime
  target triple picks its own asset.
- Change-set state updates (AF-P3-c spec 4): per-mutation worker emissions are
  `Ev::StatePatch { upsert, remove }` (dirty-key tracked at every mutation
  site) - one edited row transfers one row, not a 300-row deep clone;
  connect/reload/flavor-switch stay full syncs (`Ev::StateFull`), the flavor
  cache stores whole stores (moved, not cloned), and the render path borrows
  the rows - no per-frame deep clone of the visible set.
- Sorts are O(n log n) with cached keys (AF-P3-c spec 5): the pending-updates
  list keeps its render order in a `Vec` mirrored by a `HashSet` for lookup;
  the event comparator and the table `sort_addons` compute each row's key
  once (the old comparators re-parsed versions and re-lowercased per
  comparison); ordering semantics are parity-tested against the baseline.
- The Settings auto-detected-folder preview runs its disk scan at most on tab
  open, flavor change, or an explicit Rescan press - cached in tab state,
  never per frame (AF-P3-c spec 3).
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
- The addons and Discover table sorts persist across sessions in the
  `[ui]` ini section (`sort_col`, `sort_dir`, `discover_sort_col`,
  `discover_sort_dir`, with defaults for old ini files) (AF-P3-b spec 7);
  saved through the existing worker autosave path on header click.

### Fixed

- AF-IMP-1: offline mode is a hard boundary for update installs and the
  self-update payload (SHA256 asset-digest verification, fail-closed);
  never-panic TOC fixes; a single ini writer (no torn autosave); worker
  liveness banner.
- AF-IMP-2: scan claim consistency (one folder, one owner), update
  bookkeeping, staged-download/temp hygiene, interrupted-download sweeps.
- AF-21: partial update/import batches no longer exit 0 (now exit code 5).
- AF-FIX V-1: the version comparator no longer orders digit-bearing qualifier
  suffixes (`1.0.0-rc1`, `1.0.0-beta2`, git-describe `1.60.28-2-g6eb1eac`)
  above the bare stable release: only the leading dotted numeric core carries
  ordering, and everything after the first non-`.` separator collapses to the
  neutral placeholder (the documented rule: text after a number carries no
  ordering). Prereleases/git-describe strings stop surfacing as stable-channel
  updates, and an installed prerelease no longer masks its stable supersede.
- AF-FIX V-2: `[hint]` sections persist from the first-ever binding (the
  bootstrap insert no longer leaves the config marked unchanged), earning the
  AF-PERF warm-start claim: the two-run rig measures cold 311 -> warm 11
  requests with zero Hub name-search requests on the 300-addon fixture.
- AF-FIX V-3: a hint-bound scan row (a meta shell, `files: []`) no longer
  clobbers a previously-full `cached_remote`; a detected update survives the
  freshness window instead of being re-picked from the shell and reported
  "all addons are up to date".
- AF-FIX V-4: an offline check no longer advances `last_checked` - offline
  runs do not consume freshness, so the first online check after connectivity
  is unconditional and cannot answer "up to date" from a stale cache.
- AF-IMP4 I-4: a section name written TWICE in `addons-forever.ini` no longer
  ignores everything after the first block. `[app]`, `[updates]`, `[network]`
  and `[ui]` are read as a LAST-BLOCK-WINS merge, key by key: a key set by a
  later block overrides the earlier one, a key only an earlier block carries is
  kept, so appending

      [network]
      offline = true

  to the end of the file (the natural hand-edit) takes effect - the privacy
  setting used to be silently dropped and `cli check` kept running online.
  Every duplicated section name (including `[addon <id>]` and `[hint <folder>]`)
  is logged at load, `tracing::warn!` in the core and as one line per name in
  the GUI Log tab, because a repeated section is worth merging. Duplicated
  `[addon]`/`[hint]` sections keep last-wins REPLACING (each carries a whole
  record), and a duplicate key INSIDE one section instance keeps the first
  occurrence (rust-ini's rule).
- AF-IMP4 O-2: `util::version_key` saturates a digit run too long for `u64`
  (`u64::MAX`) instead of dropping it, so positional order survives:
  `1.<21 digits>.2` used to key as `[1, 2]`, colliding with plain `1.2` in
  `pick_generic`, `file_rank` and the GUI sort keys.
- AF-IMP4 I-1: the addons table's Installed and Available columns order
  versions exactly like the comparator now does. The sort key kept digits only
  and broke ties on the raw lowercase string, which INVERTED version-shaped
  strings: `1.0.0c` sorted BELOW `v1.0.0` while `version_cmp` ranks it above.
  The key is `util::version_sort_key` - the letter tag as ordering data, the
  lowercased string left as the final tiebreak - and the sort parity rig's
  golden (with letter-tagged fixtures added) pins the fixed order.
- AF-IMP4 I-2: `version_to_interface` strips the client label first
  (`util::strip_flavor_suffix`), so a `game_version` of `1.60.1-forever`,
  `1.60.1_wotlk` or `1.60.1 (WoW Forever)` resolves to `16001` instead of
  `None`; `FileSelect::from_cfg_channel` was silently falling back to
  `unwrap_or(0)` and losing the game capability for that install. The
  AF-IMP-1 overflow guard is untouched.
- AF-IMP4 I-5: a Scan re-evaluates the `pending_update` badge it carries, so a
  manual on-disk update (the user drops version 1.1.0 into the folder and
  presses Scan, not Check) no longer leaves the row offering "Update" to the
  version it now has. The badge is kept iff it is still an update by the same
  rule the check used (`update::is_update`, factored out of `update_needed` so
  the two cannot drift); a row the scan read no version for keeps its badge.
- AF-IMP4 O-1: the file pick ranks by VERSION first, publish date only as the
  tiebreak (`pick_generic`, and the GitHub `file_rank` after the flavor-compat
  score). A hotfix published later on an OLD line (1.1.1, date 300) used to
  outrank the newest release (1.2.0, date 200), so the app offered a DOWNGRADE
  of an installed 1.1.0 as an "update". Regression-pinned through every
  provider's real parse path: core, CurseForge, Tukui, WoWInterface, GitHub and
  WowUp Hub.
- AF-IMP4 I-3: the WowUp Hub provider takes the TAG-STYLE version
  (`X.Y`/`X.Y.Z`, optional `v`) for `RemoteFile::version` — `tag_name` first,
  then a tag-style `toc_version`, then the raw values as documented fallbacks
  (spec §5). The hub publishes raw interface numbers (`11502`) as
  `toc_version` on GitHub-sourced addons; as a version they compare far above
  the dotted TOC version (`11502 > 1.4.9`), fabricating a bogus one-shot
  "update" for Hub-bound addons and displaying a different version than the
  GitHub binding of the same release. Interface numbers are now parsed into
  `HubGameVersion::interface` for capability use and never surface as the
  version when a tag-style one exists; `file_id` stays `tag_name`-based.
- AF-PR2A-1: a fresh (no-config) startup ADOPTS the existing addon set - every
  detected folder binds to a provider (fingerprint/TOC-id first, the per-folder
  name search as the fallback, default CurseForge), as it did before the AF-PERF
  scan split. The split commits every folder as a `zip:local` pseudo-addon
  before enrichment, and `write_overrides` persisted that row's `manual` flag
  as `pinned = true` in the `[addon zip:local:<folder>]` section; the AF-12 pin
  rule (a pin outranks provider detection) then rebound every enrichment claim
  back onto the source-less row, so a first run listed the addons and bound
  none of them - and the persisted pseudo-pin kept rebounding them on every
  later scan. A local pseudo section is not a pin: it is no longer written as
  one, and one already in the ini is ignored when rebinding. The `[hint]` cache
  and its zero-request warm start are unchanged - the adoption binding IS the
  hint the first scan persists, the warm walk receives no folders, and a folder
  matching nothing stays a source-less `zip:local` row.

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
