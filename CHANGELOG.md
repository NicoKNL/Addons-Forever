# Changelog

All notable changes to Addons Forever are documented in this file.

The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project
adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

The AF chain since v0.3.11 (AF-IMP-1, AF-IMP-2, AF-UX3, AF-PERF, AF-P3-a,
AF-P3-b, AF-P3-c, AF-FIX, AF-IMP4, AF-PR2A, AF-PR3A, AF-PR3B, AF-PR3C), built and
verified locally; the offline suite is 510 tests (191 core + 310 GUI
+ 9 md2html) with 12 ignored live/profiling tests.

### Added

- AF-PR3C (review round 3): update detection on community version
  strings. The version comparator grew two ordering classes the real
  releases need: the WoW-style trailing ` letter` suffix (`1.0.7 c` reads
  as `1.0.7c`, so `1.0.7 d` is an update over `1.0.7 c`) and semver
  prerelease precedence (alpha < beta < rc, numerically padded; a
  prerelease orders BELOW the release of the same core). A prerelease
  file that is a genuine update is never dropped: the check escalates to
  the beta/alpha channel when that target is strictly newer than the
  channel pick and a real update over the installed version (AuctionMaster
  11.9.3 -> 12.0.0-beta1 IS an available update for this audience), and
  the Available cell marks it with a `beta` chip. Product-word-prefixed
  versions (`forever-0.8.2` -> `auxForever 0.10.1`) parse past the prefix.
  The three owner-cited cases are named fixtures through the comparator,
  the update rule and the live check loop.
- AF-PR3C (review round 3): the OS clipboard bridge, bidirectional.
  Every copy output (selection Ctrl+C in fields and selectable labels,
  Copy log, hovered-line copy, Copy trace) writes through the
  fresh-handle arboard seam (retry budget, confirmed/failed report) AND
  pushes into egui's clipboard; every paste gesture (Ctrl/Cmd+V on any
  paste target) first reads the SYSTEM clipboard through the seam and
  delivers it as a Paste event (deduped against a working native path),
  so content crosses the application boundary in both directions on
  Windows, unchanged on macOS/Linux.
- AF-PR3C (review round 3): the release documents are exactly the two
  the owner named - README and PRIVACY, rendered to DARK MODE HTML and
  shipped in the payload INSTEAD of the markdown variants (the round-2
  8-page html/ tree is retired; CHANGELOG, HELP, KEYBOARD and the specs
  stay markdown in the repo). The `check` gate asserts the scope, the
  heading fidelity and the dark stylesheet.
- AF-PR3B: a Help tab (after Log, `Alt+5`) - app documentation written for
  the player: a getting-started list, how scan/check/update/remove work,
  the full keyboard-shortcut table (the accelerators' authoritative in-app
  copy, retired from Settings), the GitHub project page (opens in the
  browser) and a live version line. The content ships as `docs/HELP.md`,
  embedded at build time and rendered by a structured parser (`help.rs`),
  so the docs file and the tab cannot drift.
- AF-PR3B: `crates/md2html` - a deterministic, offline Markdown -> HTML
  renderer (a workspace crate, no dependencies). The release pipeline
  renders every shipped markdown file (README, CHANGELOG, PRIVACY,
  THIRD-PARTY-NOTICES, HELP, KEYBOARD, the specs) to HTML as part of the
  build; the HTML ships in the artifacts, and a `check` mode is the CI
  gate (each HTML exists; its heading sequence matches its source).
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
- AF-UI2-C1 state truth (AFUI-1/2/3): installs run behind a busy guard -
  the top bar shows `Updating x/N` + Stop during downloads/installs and
  Scan / Check / Update-all (buttons AND accelerators) are gated, with a
  cooperative Stop that ends the batch between addons (never mid-swap) and
  reports "Update stopped: x of N installed"; the header renders its own
  phase (the chained check says "Checking", not "Enriching"); flow-level
  failures (search, install-URL, restart) get a persistent dismissible
  banner with focus-on-fire, `check incomplete` became a
  "k sources failed - results may be stale" warning opening a per-source
  popover, and toasts gained an info/error tone channel (WCAG 2.2.1).
- AF-UI2-C1 R-1 row layout: measured, font-scaled row heights (the fixed
  38 px row clipped the two-line addon row at every zoom); the toolbar,
  header, top bar and Discover budgets carry the font scale; the ellipsized
  version is a content floor and no column drops below the ellipsis budget.
- AF-UI2-C2 foundations (AFUI-6/7/13/9/11): the contrast & chrome block -
  one function, two themes: light-theme overrides (weak text 4.8:1 class,
  hyperlink rgb(0,102,180) 5.6:1), 1 px visible checkbox/field/dialog frames
  (was 1.0-1.6:1), a progress fill that clears track and panel in both themes,
  the progress meter gains a named widget, all blessed by WCAG-ratio tests;
  design tokens (`design.rs`: spacing, control/row/column constants, type
  scale - the Button 15 pt vs Body 15.5 pt drift closed, color tones and the
  theme block; zero layout-math changes, the fill contract keeps its numbers);
  the vocabulary sweep - `phase_label()` is the ONLY phase vocabulary
  (List addons / Identify sources / Check updates; the swap phase is
  `swapping`), `Notes` replaces the row `Log`, Remove/Uninstall/Delete is one
  word, "Sel" -> "All", "-" -> "unknown", "(s)" -> real plurals, `...` -> `…`;
  the footer gained the never-checked state, counts describe the filtered
  view ("24 of 300 addons"); selected rows are tinted (the native selection
  wash, not only the 16 px checkbox).
- AF-UI2-C2 keyboard & focus (AFUI-4/5) and high-DPI (R-2): Remove,
  Set-source and Dependencies are real modals (Tab cannot walk out; Escape
  via the topmost rule; the destructive confirm never dismisses on a click
  outside; focus returns to the trigger; Skip is focused when Dependencies
  opens; Options/Changelog/Trace close on Escape); the addons table gained
  the arrow-navigated row layer - one focus target per row, visible ring,
  PageUp/PageDown/Home/End, Space selects, Enter opens Options, scroll
  follows, Ctrl+F focuses the filter and Escape clears it (docs/KEYBOARD.md
  and About teach it); the OS DPI scale factor is read (never hardcoded -
  Windows 125/150/200%), pixel art renders at native resolution with
  nearest sampling, and the min window is expressed in points (README
  documents the behavior).

- AF-UI2-C3 P1-P2 sweep (AFUI-8/10/12/14/15/16/17/18/19/20/21/22): the
  primary verb is the tokenized accent (fill + 1 px outline; "Update all (3)"
  is no longer pixel-identical to Scan), Stop is the outlined warn control,
  `widgets.active` gained the pressed step for the action buttons (22 px
  floor) and the filter `✕` renders only when the filter is not empty;
  verify-after-update: the batch banner is an action row
  `[Update all: 38 updated, 2 failed] [Show 2 failed] [Dismiss]` feeding a
  Failed-only filter chip (composes with the text filter and the
  selection-prune rule), persistent badges became icon+word chips
  (`⟳ phase` / `✓ Done` / `⚠ Failed`, 18 -> 62 px behind the AFUI-7 token,
  resize-matrix measured), failed rows carry the reason as a sub-line
  (`⚠ download timed out — open Trace`, keyboard/touch reachable) and the
  row accessible name gained the Available version; the auto-update ini
  migration gets a one-time consent banner (`[Open Settings] [Got it]`,
  dismissal persisted in `[ui]` - it never flips the switch); tray moments:
  the restore-time top banner + the live tray tooltip (`n updates
  available · last check HH:MM`; `Auto-updated k addons` after a silent
  apply - NO OS notification, the Owner's privacy line); the status bar
  got the slot contract (pure `status_slots(w)`: one persistent banner by
  priority worker > update-ready > apply, the 8 s toast slot, and a bounded
  `Updating x/N` job slot at the 820 px floor); the bulk toolbar explains
  its reserved band (inert zero-selection caption, shortened verbs - the
  strip fits one row from a 430 px window, the reserve caps at 68 px - the
  reserve mechanism is untouched - on the tinted L3 band); row density
  variants (Comfortable 43 px measured + Compact 31 px: sub-line -> hover,
  Actions 305 -> 220 via the `⋯` menu, funding the chips; window-derived,
  persisted in `[ui]`); skeleton rows replace the pixel art during the
  first local scan, unenriched cells show a dim `—`, and a 3 px progress
  rail rides the enrichment cluster (no new reserved width); folders/zips
  dropped on the window get the confirm overlay (scan-folder / install-zip,
  latest-wins, ignored while a modal is open - local zips install through
  the offline pipeline); "Later" on Restart-now is no longer one-way
  (Settings (2) badge counts the ready swap, Settings row + tray item
  "Restart to finish update", the re-arm rule intact); checkbox a11y: the
  header tri-state is encoded in the name (none/some/all), the row name
  states the selection; tooltip hygiene: one `"{what} — {detail}"` format,
  hover text on Stop/✕/Clear/dismiss.
- AF-UI2-C3 P3 sweep: striped rows on the visible token stripe (the dark
  default was a 1.1:1 dead affordance), delimiter-aware middle-ellipsis
  (`BlizzThreatPlates…1.4.9`, the budget rule falls back to the old cut
  where there is no boundary), version DISPLAY normalization closing ARC-6
  V7 (leading `v` stripped for display; tooltips and a11y keep raw),
  tokenized settings form widths, the startup logs speak the §3 sentences
  ("Listed N addons from disk" / "Identified sources: ..." / "Check
  updates: ..."), every spinner is named, Discover's Install/Web buttons
  name their target, the two "Dismiss" controls got distinct names, and
  KEYBOARD.md documents the table's tab-cost depth (egui 0.37 limit; the
  row-name mitigation ships).
- AF-UI2-P1 polish series (ARC-63 visual review, P1-1..P1-4 + the full P2
  tier, P2-3..P2-9), one commit per item on `af-ui-v1`:
  - P1-1 (the series' most serious): the addon store is RAII-guarded through
    the render - the filter-to-zero path used to strand the moved-out store,
    showing `No addons tracked yet` + `0 addons` from frame 2 on until the
    next Scan; every early return (skeleton, store-empty, filter-empty) now
    restores, gate-tested by driving real headless frames. The filter-empty
    state quotes the active filter (`No addons match “{filter}”.`, the
    40-char ellipsis) and rides a primary `Clear filter` button.
  - P1-2: the flow banner budgets its label (panel − clusters − dismiss −
    2x space::M, the R-1 delimiter ellipsis, full text in the AFUI-22
    tooltip); the mid-glyph clip at 1080 and the unreachable dismiss cross
    at 820 are gone, the X keeps its full 24x24 target.
  - P1-3: the four confirms get the scrim (dark alpha-110 / light-60, one
    token) and the ONE title language (Heading -12 % + small X - the window
    bars' grammar, dismissal-only); the destructive verb carries the AFUI-8
    recipe re-inked to the Bad tone (`Remove`, the count in the title, AA
    label in both themes); Cancel stays the outline verb.
  - P1-4: the Settings Save row is a pinned bar (Panel::bottom inside the
    tab, above the global status bar) - `[ Save settings ]` primary +
    `[ Revert ]` outline, the dirty state weak on the left (`3 unsaved
    changes` / `saved`); the row that said "press Save settings below" is
    never below the fold again.
  - P2 sweep: `Remove` collapses into the row `.`-menu below 1700 pt (the
    1360-1600 clip band); Discover `Web` goes icon-only (globe, named a11y)
    at <= 1200 pt; the global filter dims to 55 % alpha off the Add-ons tab
    and names its target; the zero-selection L3 band drops its frame stroke;
    the Comfortable row sub-line grows Small +0.5 pt; the Discover empty
    state offers Try "WeakAuras"; the Trace window sizes to its content
    (360 pt cap, 480x200 floor).

### Changed

- AF-PR3B (review round 2): the checkbox-to-name gap - the Addon row's
  checkbox column is the checkbox's own width (58 -> 22 pt) and the status
  chip moved behind the name (right-aligned in the Addon cell), so the
  checkmark and the addon name read as one unit: the gap is exactly the
  `space::L` token (the pre-fix chain left 117 pt of dead space in front
  of every name and sub-line). The ARC-92 shared-left-x contract is kept:
  title and sub-line both paint at the cell's left edge.
- AF-PR3B: the text-selection scope - only the Log tab, the Changelog
  window (and the trace it explains) and text fields carry selectable
  text; labels everywhere else are not selectable (links stay clickable).
  `Ctrl+C`/`Cmd+C` copies the active selection (text fields and the
  selectable surfaces) through the worker's clipboard seam - the fresh-
  handle + retry path - so the copy is confirmed on success and reports
  `clipboard unavailable` on failure. Never silent, never a no-op.
- AF-PR3B: the toolbar scope - the Scan / Check updates / Update all /
  filter row renders only on the My Addons tab (it filtered that tab's
  list from the start; the P2-5 "inert dim" field is retired with it).
  The progress phase indicator (spinner, `Checking x / y`, `Updating x/N`,
  Stop) stays app-wide, so a running scan/check/update is never lost on
  another tab. `Ctrl+F` goes to My Addons and focuses the filter.
- AF-PR3B: Discover alignment (pixel-probed) - the provider combo and the
  "Install from URL" label share one 160 pt label column, Search and
  Install share one 84 pt action column, header labels paint at their
  column's text edge (they were inset 8 pt by the framed button), and the
  Size/Downloads columns are right-aligned, header and cells. The sort
  caret mirrors to a right-aligned column's left edge and reserves a
  caret gutter in every sortable header, so the caret never paints over
  the header word - in the default Downloads-sorted state and at every
  resize floor.
- AF-PR3B: the Discover Paste button is gone - pasting the URL is native
  (`Ctrl+V`, the field's right-click Paste).
- AF-PR3B: column resizing - a drag is a 1:1 pixel follow (the base widths
  are the display widths after the first measured layout), donors cascade
  to the right from the boundary (nearest first, not "widest first"), no
  resized column re-snaps to a content floor on release, the resize cursor
  stays while dragging and the guide line brightens.
- AF-PR3B: release artifacts are zipped once - the CI artifact is the
  payload directory (download = one extraction to the executable + files
  at the root), and the tag-publish job creates the per-platform archives
  from the same payload (same names the self-update flow consumes).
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

- AF-PR3C (review round 3): the addon names rendered center-justified -
  the full-width name slot created by the checkbox column laid its child
  out centered, so the name galley centered itself in the Addon cell.
  The name now allocates a left-aligned slot; the gate probe asserts the
  name text and the sub-line both start AT the Addon column's content
  edge (the header's text x) at three window widths in both densities
  (the ARC-92 shared-left-x contract, restored).
- AF-PR3C (review round 3): the toolbar placement. The Scan / Check
  updates / Update all / filter row is the My Addons tab's content now,
  rendered directly under the tab strip (it was in the global header and
  hid blank on the other tabs). The header keeps the app-wide layer -
  the job phase indicator and Stop, and the flavor/offline cluster - so
  scan status is never lost on another tab; `Ctrl+F` lands on My Addons
  and focuses the filter.
- AF-PR3C (review round 3): the two helper texts are retired at the
  owner's ask: the zero-selection bulk-actions caption ("Select addons
  for bulk actions ...") and the Settings pointer line ("Keyboard
  shortcuts, guides, and the project page: the Help tab.").
- AF-PR3B: the Size column never populated - the local walk measured every
  addon folder, but the scan merge kept the pre-scan (seeded, unknown) size
  on surviving rows and an unknown size painted as blank. The merge now
  carries the freshly measured size onto every row it keeps, a report that
  did not measure keeps the last known size (never a false 0), and an
  unknown size paints as a dim dash (the AFUI-18 token) while loading.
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
- AF-PR2A-3 Fix A (ARC-63 polish): the addon row's title and the folder
  sub-line below it share ONE left x. The title rides behind the reserved
  status-chip slot; the sub-line painted at the cell edge, so the pair read
  as two columns. The sub-line mirrors the title's horizontal (the same
  chip-slot spacer), the name-never-shifts reservation is unchanged, and
  Compact keeps the sub-line on the name's hover (AFUI-17). Gate-tested:
  the shared left x per density variant.
- AF-PR2A-3 Fix B (ARC-63 polish): the Available column's width policy -
  the version text grows to the column's full width and the middle ellipsis
  appears only on true overflow. The budget is derived from the cell width
  (the R-1 headless width model, the P1-2 banner rule) instead of the fixed
  22-char cap, which truncated update names in wide columns that had room
  for the full text. Gate-tested at narrow/default/wide column widths.
- AF-PR3A (the af-ui-v1 review round): the addons table's row budget is
  measured from the LIVE font (the two-line name + folder sub-line stack
  no longer clips on the taller Windows UI font - the sub-line keeps its
  full descenders inside the row), the first row carries the standard top
  gap below the column headers, and the inline `Remove` verb hides only on
  true Actions-cell overflow (measured with the live font) instead of a
  fixed window-width threshold. The row `Notes` button is `Changelog` (it
  names the window it opens), the user-facing copy of the selection bar,
  select-all and the bulk hints counts addons (not "rows"), and the
  Copy-log / Copy-trace / Ctrl+C copy paths now write through the worker's
  clipboard seam (fresh OS handle per attempt + retry budget, failures
  reported - on Windows a locked clipboard no longer poisons every later
  copy into a silent no-op). Gate-tested: the row-fit probe at the 820/
  1280/2560 widths and the sub-line token contrast, the Remove affordance
  width sweep, the copy service retry/report loop, the copy-log smoke, and
  the copy-wording string gates.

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
