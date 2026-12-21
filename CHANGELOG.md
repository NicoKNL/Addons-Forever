# Changelog

All notable changes to Addons Forever are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [1.0.0] - 2026-12-21

This release adds the Vanilla skin, custom window chrome, project artwork, and a round of layout and reliability fixes. Verified by an offline suite of 579 tests (200 core + 364 GUI + 15 md2html).

### Added

- A Vanilla skin with embedded artwork and fonts, including skinned tabs, tables, dialogs, settings, Discover, Log, and Help screens.
- Project artwork from approved provider sources or local addon files, with safe caching, offline fallbacks, and retries after transient failures.
- Custom window chrome with minimize, maximize, close, resize controls, and ornament overhang. The ornament sprites are derived from the existing frame artwork.
- Window dragging from decorative areas throughout the app, without interfering with buttons, inputs, sliders, scrollbars, or selectable text.

### Changed

- Windows CI and release packaging now use the MSVC target.
- Project artwork is loaded online by default; an explicit opt-out and Offline mode remain supported.
- Row, footer, settings, Help, Log, and Discover layouts have been refined for different window sizes, display scales, and zoom levels.
- Missing check and close symbols now use the bundled artwork instead of relying on font glyphs.

### Fixed

- Addon titles and descriptions are centered vertically with their icons, including the My Addons row stack.
- The skinned window surround is transparent, with native and rectangular shadows and panel separator strokes removed.
- Menu hover uses a subtle center-out glow, and sortable headers remain clickable without triggering window drags.
- Header checkboxes, filter icons, and footer marks are vertically centered; Help text scrolls over the lower book artwork.
- Footer status labels use consistent capitalization and styling.
- Window dragging preserves native resize gestures and uses the press-time origin when controls change during a drag.
- Settings content no longer clips above the fixed save bar, and scrolling remains inside the intended frames.
- Help and Log layouts no longer collide or clip at extreme widths and zoom levels.
- Modal focus is restored correctly after Trace and other dialogs close.
- Update and log summaries use the correct status colors, and row actions remain readable without overflow.
- Project icon fallbacks can be retried after a transient remote failure.

## [0.4.0] - 2026-12-12

The largest release since launch: a full round of correctness, performance and usability work. Verified by an offline suite of 520 tests (191 core + 314 GUI + 15 md2html), plus live smoke runs.

### Added

- Much faster startup. The addon list is read from disk and rendered before any provider is contacted; provider enrichment runs in the background, shows progress, and can be stopped. For a 300-addon installation, startup drops from thousands of network requests to a few hundred on a cold start and to almost none once sources are known.
- A per-folder source cache: once an addon's source is identified, repeat startups find it locally with zero search requests.
- A configurable freshness window (`check_ttl_minutes`): background checks reuse recent metadata; an explicit Check always refetches.
- Offline mode is now a hard boundary: installs, downloads and the app's self-update refuse with zero network requests when offline, and every release asset is verified against a published SHA256 digest.
- A Help tab (after Log, `Alt+5`): a getting-started guide, how scan/check/update/remove work, the full keyboard-shortcut table, the project page, and the running version.
- Keyboard accelerators: `Alt+1..5` switch tabs, `Ctrl/Cmd+Tab` cycles, `F5`/`Ctrl+R` scans, `Ctrl+U` checks, `Ctrl+Shift+U` updates all.
- Real modal dialogs and keyboard navigation: Escape/Enter semantics on every dialog, arrow-key row navigation in the addons table, `Ctrl+F` focuses the filter, and correct rendering at Windows display scales of 125/150/200%.
- Screen-reader labels: rows, status badges and icon-only controls carry accessible names.
- Copy and paste cross the application boundary: copies (selection, log, trace) write to the OS clipboard, and paste reads from it.
- Update detection understands community version strings: trailing letter suffixes (`1.0.7 c` is older than `1.0.7 d`), prerelease precedence (a genuine `12.0.0-beta1` update is offered and marked with a `beta` chip), and product-prefixed names (`forever-0.8.2`, `auxForever 0.10.1`).
- A machine-readable CLI: `--json` on every command, stable documented exit codes, new `search`, `changelog` and `flags` commands, `selfupdate check` / `selfupdate apply`, `--yes` for scripted uninstalls, top-level `--version`, `--help` and `--data-dir`.
- A global auto-update setting (one-time migration of the old per-addon flag, with a consent banner), a modal Remove confirmation, a bulk toolbar, per-row Running/Done/Failed badges and a per-row trace.
- A "Restart now" banner after a completed app self-update; minimize to tray now announces itself (toast + tray tooltip).
- Drag and drop onto the window: a folder is scanned, a zip installs.
- Comfortable and Compact row densities, skeleton loading rows while the first scan runs, and honest "Showing N of M" results on capped Discover searches.
- Release archives extract in one step straight to the app: the executable with `README.html` and `PRIVACY.html` (dark-mode pages) at the archive root.

### Changed

- One header row: the tab strip is the top row, with the job status and the flavor/offline cluster riding its right side; the Scan / Check updates / Update all / filter toolbar now belongs to the My Addons tab.
- The official Windows download is the MSVC build; the GNU build stays published so existing installs keep self-updating.
- Large lists stay responsive during background work: a single changed row transfers one row (not the whole list), sorts compute their keys once, and no per-frame deep copies remain on the render path.
- Row checkboxes select; the header checkbox selects all; the Installed and Available columns order versions exactly like the update checker does.
- Table sorts persist across sessions.
- Unmanaged addons read "Unmanaged (local folder)" in the Source column.
- The Settings folder auto-detect scan runs only when the tab opens (never per frame); file dialogs and clipboard work run off the UI thread.
- Partial update/import batches now report a distinct exit code (5) instead of reporting success.

### Fixed

- Updates are picked by version, with the publish date only as a tiebreak: a hotfix published later on an old line can no longer outrank the newest release and offer a downgrade as an "update" (all providers).
- Prerelease and build-string versions (`1.0.0-rc1`, git-describe suffixes) no longer surface as stable updates, and an installed prerelease no longer masks its stable replacement; a digit run too long for a 64-bit number is clamped instead of dropped, so positional order survives.
- Scanning after a manual on-disk update clears the stale "Update" badge.
- An offline check no longer marks rows as freshly checked, so the first online check after reconnecting always refetches; a cached-source scan no longer overwrites the stored release information, so a detected update survives until it is installed.
- The first-ever startup adopts an existing addon set again: every detected folder is bound to its source, as before the startup rewrite.
- A section written twice in the settings file is now merged last-block wins, key by key: appending a `[network] offline = true` block at the end of the file takes effect (it used to be silently ignored, including by the CLI), and every duplicated section is reported in the Log tab.
- A labelled game version in the settings file (`1.60.1-forever`, `1.60.1 (WoW Forever)`) resolves to its game capability instead of being dropped.
- WowUp Hub addons show their tag-style version (`1.4.9`) instead of a raw interface number (`11502`), which fabricated a one-shot bogus "update" and disagreed with the same release on GitHub.
- The addons table: the Size column shows the measured size (was: blank on every row), addon names are left-aligned with their sub-line, the two-line row text no longer clips on tall UI fonts, the Available column uses the full column width, columns resize predictably and stay where you left them, and filtering to zero matches no longer empties the list.
- Clipboard copies go through a fresh-handle retry path and report failures instead of silently doing nothing (a locked Windows clipboard used to poison every later copy).
- Interrupted downloads are swept up, temp files are cleaned, and the settings file has a single writer (no torn autosaves).

## [0.3.11] - 2026-11-26

### Fixed

- Drop quote characters from CurseForge search queries.

## [0.3.10] - 2026-11-25

### Fixed

- Stop ordering text segments in version comparison (0.3.9 regression): published display names ending in file names ("16001-45" vs "Attune-Forever-v16001-45.zip") no longer fabricate same-version updates; letter suffixes inside numeric segments keep ordering (1.0.0d > 1.0.0c) and client flavor suffixes stay identity, both covered by tests.

## [0.3.9] - 2026-11-23

### Fixed

- Compare product-prefixed and paren-tagged versions positionally (OpenMap's "v0.8.10" vs "OpenMap v0.8.13 (WoW Forever)" no longer reads as newer).

## [0.3.8] - 2026-11-19

### Added

- Big download progress, dependency names resolved across providers, GitHub release-stream assets, URL paste support, table fixes, install state persisted in the ini.

### Changed

- Release workflow: macOS targets on dedicated runner pools; the arm64 macOS target cross-built on the Intel pool.

## [0.3.7] - 2026-11-10

### Fixed

- Never install foreign-flavor files (Questie/QuestieDB incident).
- Rank dependency matches over all search pages; hub/github tag on raw metadata; the settings form says when changes are not applied.

## [0.3.6] - 2026-11-10

### Added

- Persisted manual source pins and installed file identity.

### Changed

- PRIVACY.md rewritten to match the implementation.
- Enforced offline mode, `scan_on_start`, and installation-target changes; worker keeps config intent, cancels scans, retires legacy state safely.
- Check results, CLI, scheduler, and version decisions made truthful.

### Fixed

- Platform safety and the scope of network authorization; install transaction hardened (ownership, streaming caps, safe swaps).

## [0.3.5] - 2026-11-09

### Added

- Theme setting; light mode matches dark mode.

### Fixed

- Windows `addons_dir` losing backslashes when the ini is loaded.

## [0.3.4] - 2026-11-09

### Added

- Flavor switch: clears the list, rescans, restores from cache.

### Changed

- Content-aware proportional columns (slack shrinks before content); compact, aligned top bar (uniform 30px controls); tighter Auto column.

## [0.3.3] - 2026-11-09

### Added

- App update notification: announces, installs manually, opt-in auto-install.

### Changed

- Proportional table columns fill the window width.

## [0.3.2] - 2026-11-08

### Added

- Recognize addon dependencies the way addons declare them (`OptionalDeps`/`RequiredDeps` keys, embedded-library satisfaction); unified release artifact naming.

## [0.3.1] - 2026-11-08

### Added

- Detect addon dependencies and offer to install them.

### Fixed

- Letter-suffix version comparison (`1.0.0d > 1.0.0c`).

## [0.3.0] - 2026-11-07

First public release: a portable single-binary addon manager for World of Warcraft: Forever. Provider support includes CurseForge, GitHub, Tukui, WoWInterface, WowUp Hub, and direct zips, with fingerprint/TOC-based detection of hand-installed addons, updates with channels, scan/check/install/uninstall/export/import CLI, and portable ini-only persistence.
