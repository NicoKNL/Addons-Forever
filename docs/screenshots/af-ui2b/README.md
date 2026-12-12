# AF-PR3B visual-review frames (PR #3 review round 2)

Real pixels: the gates are real-egui-frame probes (`ctx.run_ui` headless,
painted galleys measured from the frame output), at window widths
820 / 1280 / 2560 and pixel classes ppp 1.0 / 1.5 / 2.0. The SVGs are
computed from those probe measurements (the AF-PR3A `pr3a-row-geometry.svg`
convention): the diagrams are the geometry contract; the probe tests are
the executable gate.

- `pr3b-row-geometry.svg` — item 1: checkbox-to-name gap 117 pt -> 8 pt
  (= `space::L`), chip slot moved behind the name, ARC-92 shared-left-x
  kept. Gates: `af_pr3b_checkbox_gap_tests` (gap <= L at all probe widths,
  both densities; the old 117 pt "tab" assertion), `af_pr2a3_align_tests`
  (title/sub-line share the left x, now at the cell edge), main.rs token
  pins (AUTO 22 / CHECK_W 21 / gap == L).
- `pr3b-discover-align.svg` — item 4: the Discover grid audit. Measured
  before (at 820 px): toolbar fields start 64 pt apart (184 vs 119.7),
  every header label sits 8 pt right of its column's body cells, the
  Install header is centered in its wide cell (inset 50 pt), numeric
  columns end ragged. After: one label column (combo = label = 160 pt,
  the `DISCOVER_LABEL_W` token), one action column (Search = Install =
  84 pt, `DISCOVER_ACTION_W`), header labels painted at the cell's text
  edge (frameless hand-painted label; the sort click target, caret,
  underline and a11y names unchanged), Size/Downloads right-aligned
  header + cells. Gate: `af_pr3b_discover_alignment_tests` (3 widths x
  3 ppp classes, painted-galley assertions).
- `pr3b-caret-fix.svg` — item 4, the design-lane verdict fix: the default
  Downloads-sorted state painted the sort caret at the cell's right edge,
  inside the right-aligned header label's glyphs. Now the caret mirrors to
  the left edge for right-aligned headers, and every sortable header floors
  at label + 16 pt caret gutter (`HEADER_CARET_GUTTER`; the active header
  label yields the same gutter to its wrap width, closing the narrow-column
  case at the resize floors). Gate:
  `the_sort_caret_never_paints_on_the_right_aligned_header_label` (caret
  polygon x-range asserted disjoint from the active header galley, 3 widths
  x 3 ppp classes).
- `pr3b-toolbar-scope.svg` — item 3: the Scan / Check updates / Update
  all / filter row renders ONLY on My Addons; the AFUI-2 phase indicator
  + Stop stay app-wide; the flavor/offline cluster is window-level.
  Gates: `the_toolbar_row_lives_only_on_my_addons`,
  `the_phase_indicator_never_leaves_the_header` (all five tabs, idle and
  running).

The lane's final pixel verdict rides the Windows test drive (the
owner's machine, the true DPI faces): the headless gates cover the
geometry contract; the owner's re-test confirms it on the reported
platform.
