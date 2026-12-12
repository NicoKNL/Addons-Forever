# Keyboard shortcuts

`Ctrl` means `Cmd` on macOS. Accelerators are global while the main window is
active and inert while a modal dialog is open (the dialog owns Escape and
Enter). The rules live in `dispatch_accelerator` (`crates/gui/src/app.rs`),
unit-tested headless.

## Navigation

| Keys | Action |
| --- | --- |
| `Alt+1` .. `Alt+4` | My Addons / Discover / Settings / Log |
| `Ctrl+Tab` | cycle to the next tab (wraps) |
| `Esc` | close the open dialog (Remove, Set source, Dependencies) |

## Actions

| Keys | Action |
| --- | --- |
| `F5` | Scan (same command and busy guard as the Scan button) |
| `Ctrl+R` | Scan |
| `Ctrl+U` | Check updates |
| `Ctrl+Shift+U` | Update all (enabled exactly when the button is) |
| `Ctrl++` / `Ctrl+-` | zoom (the pre-existing zoom keys) |
| `Ctrl+C` | copy the hovered log line (Log tab) |

The accelerators respect the button enable/busy guards: Scan and Check do
nothing while a scan/check/enrichment job runs, Update-all does nothing with
no known updates.

## Dialog keyboard model

- The Remove confirmation focuses **Cancel** when it opens; Enter activates the
  focused control, so Enter on Cancel = cancel. The destructive confirm button
  is **mouse-only by design** and never bound to Enter.
- The Set-addon-source dialog: Enter submits the text field (Apply), Escape
  cancels.
- The Dependencies dialog: Escape closes (Skip semantics - installs nothing).

## Accessibility

Screen-reader labels cover navigation, actions, and addon rows; the table's
visual state badges are mirrored as text for accessibility
(`row_a11y_text`, `crates/gui/src/tabs.rs`). Every interactive widget carries
a non-empty text label; icon-only controls keep a hover/accessible text
sibling.

Limits (deliberate, AF-P3-b scope): this is the sensible-minimum label pass,
not a full assistive-technology UX audit. The addons table is exposed as
labeled rows, not as a structured grid with per-cell row/column headers;
focus traversal uses egui's default tab order.
