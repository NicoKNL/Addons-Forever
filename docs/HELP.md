# Help

Addons Forever keeps your World of Warcraft addons up to date, from one
small window. No website to visit, no account, nothing to install first.

## Getting started

- Press **Scan** to list the addons you have. The list fills in right away;
  the app identifies the source of each addon in the background, so update
  badges appear a moment later.
- Press **Check updates** to look for newer files. Addons that have one get
  an update badge with the new version.
- Press **Update** on one addon, or **Update all** to apply every badge.
  Progress shows in the header, and every row reports its own result.
- Press **Remove** on a row (and confirm) to uninstall that addon.

Your AddOns folder lives next to World of Warcraft, in the edition folder
for the client you picked; for WoW: Forever that is
`.../World of Warcraft/_forever_/Interface/AddOns` (other editions use their
own folder, for example `_classic_`). If WoW is installed in
its usual place, the app finds the folder on its own; on the Settings tab
you can point it somewhere else.

## How the core flows work

### Scan

The app reads the folder, lists every addon it finds, and recognises
which site each addon came from (the folders carry the fingerprint). It
touches nothing: a scan never downloads, changes, or deletes an addon.

### Check updates

The app asks the addon's source (CurseForge, WoWInterface, Tukui, GitHub,
...) for the latest file and compares it with the version you have. It
reports what is newer; it does not install anything yet.

### Update

The download replaces the addon's folder with the new file. Addons that
belong together (a core plus its modules, a library) update as one
bundle, so a partial install is not possible. If a dependency is missing,
the app shows it and offers to install it.

### Remove

The addon's folders are deleted (its saved variables in `WTF` stay, so a
reinstall picks up where it left off). The confirmation dialog lists
exactly which folders will be deleted.

### The log

Every action is written to the Log tab, in plain text. Filter the list on
the My Addons tab to find one addon; open the trace of a failed row from
its row.

## Keyboard shortcuts

`Ctrl` means `Cmd` on macOS. The shortcuts work while the main window is
active; they are quiet while a dialog is open (Escape and Enter belong to
the dialog).

| Keys | Action |
| --- | --- |
| `Alt+1` .. `Alt+5` | Switch to My Addons / Discover / Settings / Log / Help |
| `Ctrl+Tab` | Cycle to the next tab |
| `F5` / `Ctrl+R` | Scan the AddOns folder |
| `Ctrl+U` | Check for updates |
| `Ctrl+Shift+U` | Update all addons that have an update |
| `Ctrl+F` | Go to My Addons and focus the filter field |
| `Ctrl+=` / `Ctrl+-` | Zoom the interface in / out |
| `↑` / `↓` / `Home` / `End` / `PageUp` / `PageDown` | Move the row cursor |
| `Space` | Select (or deselect) the row under the cursor |
| `Enter` | Open the row's Options menu |
| `Esc` | Clear an active filter; close the open dialog or window (topmost first) |
| `Ctrl+C` | Copy the selected text (Log tab, Changelog window, text fields) |
| `Ctrl+V` | Paste into a text field (also right-click > Paste) |

## Your data

The app is portable: your settings live in one `.ini` file next to the
program. There is no telemetry - network traffic goes only to the addon
sites you use, and the Log tab shows what happened. The Privacy notes
ship next to the program (PRIVACY.md).

Installed addons can use artwork declared in their own files. If you see
initials, the app has no usable image for that row yet. For provider images
in My Addons and Discover, open Settings, turn on **Load project icons
online** under Providers & network, and save. Check for updates to refresh
addon details. Some projects have no supported image.

Online images are off by default. Offline mode blocks them. The app
requests images for visible projects from supported providers without
sending API keys or tokens. Images stay in memory.

## Project page

Addons Forever is open source. The project page has the source code, the
issue tracker, and every release:
<https://github.com/Yoremto/Addons-Forever>
