# Help

Manage your World of Warcraft addons from one window. You can scan an
existing installation without creating an account.

## Getting started

- Press **Scan** to list installed addons. Source matching continues
  in the background.
- Press **Check updates** to find newer compatible files.
- Choose **Update** for one addon or **Update all** for every available
  update. Each row shows the result.
- Choose **Remove** on the row or in its **More actions** menu.
  Review the folders before you confirm.

For WoW: Forever, look under the game folder for
`_forever_/Interface/AddOns`. If the app cannot find the folder,
choose it in **Settings**, save, then scan.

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

Open **Log** to see scans, installs and updates. Choose **Trace** on
the row or in its **More actions** menu to see entries for one addon.

## Keyboard shortcuts

Use `Cmd` in place of `Ctrl` on macOS. While a dialog is open, Enter and
Escape apply to that dialog.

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
initials, the app has no usable image for that row yet. Provider images in My
Addons and Discover use **Load project icons online** under Providers & network,
which is enabled by default. If you disabled it, turn it on and save. Check for
updates to refresh addon details. Some projects have no supported image.

Online images are on by default. Offline mode blocks them. The app requests
images for visible projects from supported providers without sending API keys or
tokens. The image host sees the request and your IP address. Images stay in
memory.

## Project page

Addons Forever is open source. The project page has the source code, the
issue tracker, and every release:
<https://github.com/Yoremto/Addons-Forever>
