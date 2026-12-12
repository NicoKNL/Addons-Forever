# Keyboard shortcuts

`Ctrl` means `Cmd` on macOS. Accelerators are global while the main window is
active and inert while a modal dialog is open (the dialog owns Escape and
Enter). The rules live in `dispatch_accelerator` (`crates/gui/src/app.rs`),
unit-tested headless.

## Navigation

| Keys | Action |
| --- | --- |
| `Alt+1` .. `Alt+5` | My Addons / Discover / Settings / Log / Help |
| `Ctrl+Tab` | cycle to the next tab (wraps) |
| `Ctrl+F` | go to My Addons and focus the filter field |
| `Esc` | clear an active filter; close the open dialog/window (Remove, Set source, Dependencies, Options, Changelog, Trace - topmost first) |

## Actions

| Keys | Action |
| --- | --- |
| `F5` | Scan (same command and busy guard as the Scan button) |
| `Ctrl+R` | Scan |
| `Ctrl+U` | Check updates |
| `Ctrl+Shift+U` | Update all (enabled exactly when the button is) |
| `Ctrl++` / `Ctrl+-` | zoom (the pre-existing zoom keys) |
| `Ctrl+C` | copy the selected text (Log tab, Changelog window, text fields); on the Log tab, the hovered line when nothing is selected |

The accelerators respect the button enable/busy guards: Scan and Check do
nothing while a scan/check/enrichment job runs, Update-all does nothing with
no known updates.

## Addons-table row navigation (AF-UI2-C2)

One navigable target per row (its select checkbox). Click a row's checkbox
(or press `Ctrl+F` out of the filter with `Tab`) to focus it, then:

| Keys | Action |
| --- | --- |
| `↓` / `↑` | move the row cursor one row (clamps at the ends) |
| `PageDown` / `PageUp` | move the row cursor by a visible page |
| `Home` / `End` | jump to the first / last visible row |
| `Space` | toggle the row's selection (native checkbox) |
| `Enter` | open the row's Options |

The cursor row carries a visible focus ring; the list scrolls to follow the
cursor. The arrows are the table's, not the text field's: while the filter
field has focus the arrow keys edit the text; `Esc` clears the filter and
returns you. Sorting is `Tab` to a header cell + `Enter` (the header cells
stay ordinary widgets).

## Dialog keyboard model

The Remove, Set-source and Dependencies dialogs are real modals (AF-UI2-C2):
keyboard focus is locked inside the dialog, and closing returns focus to the
button that opened it.

- The Remove confirmation focuses **Cancel** when it opens; Enter activates the
  focused control, so Enter on Cancel = cancel. The destructive confirm button
  is **mouse-only by design** and never bound to Enter. Clicking OUTSIDE the
  Remove dialog does NOT dismiss it - the dialog ends only by Cancel, the
  confirm, or Escape.
- The Set-addon-source dialog: Enter submits the text field (Apply), Escape
  cancels (a click outside cancels too - no side effects).
- The Dependencies dialog: Escape closes (Skip semantics - installs nothing);
  **Skip** has the focus when it opens.
- The Options, Changelog and Trace windows: Escape closes them (topmost first,
  after the modals have had their key).

## Accessibility

Screen-reader labels cover navigation, actions, and addon rows; the table's
visual state badges are mirrored as text for accessibility
(`row_a11y_text`, `crates/gui/src/tabs.rs`). Every interactive widget carries
a non-empty text label; icon-only controls keep a hover/accessible text
sibling.

Limits (deliberate, AF-P3-b scope): this is the sensible-minimum label pass,
not a full assistive-technology UX audit. The addons table is exposed as
labeled rows, not as a structured grid with per-cell row/column headers;
focus traversal uses egui's tab order (a modal dialog locks it inside the
dialog; the addons table adds the arrow-navigated row layer above).

Table depth (AF-UI2-C3, A-13): each row registers ~7 tab stops (its select
checkbox + 5-6 action buttons), so a visible page of 50 rows is roughly 350
Tab stops before the arrow layer. This is egui 0.37's structural limit - the
toolkit emits per-widget names to AccessKit and has no grid / roving-focus
semantics; a true table grid needs egui 0.38+ with AccessKit table support.
The mitigations that DO exist at this API level ship: the row's FIRST
focus stop reads the whole row (name, source, installed, available
version, state, selection), the header checkbox names the tri-state
(none/some/all), and every spinner/badge is named. Tabbing the raw button
run is the documented cost, not a shortcut skipped.
