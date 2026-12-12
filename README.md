# Addons Forever

An addon manager for World of Warcraft: Forever. One portable binary, written in Rust
with [egui](https://github.com/emilk/egui). Release history: [CHANGELOG.md](CHANGELOG.md).

![My Addons](docs/screenshots/addons.png)

## Goals

- **Fast.** Startup, scan and update checks finish in about a second.
- **Clean.** Native widgets, keyboard friendly, no webview.
- **Easy.** Point the app at your AddOns folder, press Scan, done.
- **Private.** No telemetry, no analytics, no accounts. The app contacts addon
  providers (CurseForge, GitHub, Tukui, WoWInterface, WowUp Hub) when it fetches addons
  for you, and checks GitHub Releases once at startup for a newer app version
  (it only reports it to you; nothing downloads until you say so). Their servers
  log those requests the same way any web download is logged, and that is all
  they ever see. Details in [PRIVACY.md](PRIVACY.md).

## Features

- **Sources:** CurseForge (unofficial API), GitHub Releases (BigWigs packager
  conventions: `release.json` and `-forever.zip` assets), Tukui.org,
  WoWInterface, the WowUp Hub index, and direct `.zip` URLs.
- **Detects addons you installed by hand.** A scan of the AddOns folder identifies
  each addon by CurseForge fingerprint (MurmurHash2 over the TOC include closure),
  by TOC project ids (`X-Curse-Project-ID`, `X-WoWI-ID`, `X-Tukui-ProjectID`), by
  repo links in the TOC, or by name. Bundle folders such as `BigWigs_Core` group
  under their parent addon. Every detected source can be overridden by hand.
- **Updates.** Manual check and update, per-addon channels (stable/beta/alpha) and a
  per-addon auto-update flag (off by default, with a timer). Installs verify the
  published hash, unpack with path sanitizing, and keep a backup of the replaced
  folders.
- **Forever-first file selection.** Search filters to addons with a Forever file
  (game version 88568, interface 16001, client 1.60.1), and installs pick the newest
  compatible file. The engine is flavor-aware, so retail and classic clients work
  through the same code.
- **CLI in the same binary:** `addons-forever cli help` for scan, list, check,
  update, install, uninstall, search, changelog, flags, export and import —
  machine-readable `--json`, stable exit codes, scriptable and usable over SSH.
- **Portable.** All settings and your per-addon choices live in `addons-forever.ini`
  next to the executable. Copy the folder to move machines.

## Get and run

Download the archive for your platform from the [Releases](../../releases) page,
unzip, and run:

- **Windows:** `addons-forever.exe`.
- **Linux:** `chmod +x addons-forever` and run it. The Linux build is provided as-is;
  it compiles and is smoke-tested in development, but has no verified user installs,
  so treat it as untested.
- **macOS:** run `Launch.command` once; it finishes the setup Gatekeeper asks for.

First start: set the AddOns folder (the app auto-detects the usual locations,
`C:\Program Files (x86)\World of Warcraft\_forever_\Interface\AddOns` on Windows)
and press Scan. After that the app scans the folder on every startup, so the list
always reflects what is installed. Turn it off in Settings
("Scan AddOns folder on startup").

Building from source: `cargo build --release` builds for your machine.
`./scripts/build-release.sh <targets...>` produces portable archives for
Windows, Linux and macOS; only the macOS app bundles are signed, and only
ad-hoc (no Developer ID certificate, see the header of the script for
cross-compilation requirements).

## Settings file

Everything is in `addons-forever.ini`, next to the executable, in plain text:
`[app]` (AddOns folder, flavor, `game_version`), `[updates]` (`auto_update`,
`check_on_startup`, `interval_minutes`, `check_ttl_minutes`, `channel`,
`keep_backups`), `[network]` (`offline`, keys and tokens) and `[ui]` (theme,
scale, window size, table sorts), plus one `[addon <provider>:<id>]` section per
tracked addon and one `[hint <folder>]` section per remembered source binding.

Hand-editing rules:

- **A section name may appear more than once: the LAST block wins, key by key.**
  Keys the earlier block carried and the later one does not mention are kept, so
  appending

      [network]
      offline = true

  at the end of the file is enough — you do not have to find the existing
  `[network]` block. Every duplicated section name is reported at load (one
  line in the GUI log tab) because a repeated section is worth merging.
- **A key repeated inside ONE section block: the FIRST occurrence wins**
  (standard ini behavior); write a key once per block.
- **`[addon ...]` and `[hint ...]` blocks with the same name: the LAST one
  replaces the earlier one** — each is a whole record, not a set of keys.
- A `game_version` may carry the client label (`1.60.1-forever`,
  `1.60.1_wotlk`, `1.60.1 (WoW Forever)`): the label is stripped before the
  interface number is derived, exactly as in version comparison.
- A value the parser cannot use (`check_ttl_minutes = abc`) falls back to the
  documented default rather than failing the load; a corrupt file is an error,
  so you notice.

## Display scaling (high-DPI)

addons-forever uses the OS scale factor (Windows 125% / 150% / 200%):
eframe/egui read `pixels_per_point` from the OS and the app never hardcodes
one, so text is crisp at every factor. The Settings UI scale slider zooms
*on top of* the OS factor. Pixel art (the empty states, the update badge)
renders at native resolution - whole physical pixels, nearest-neighbor
sampling, no resampling blur at any scaling. The minimum window size is
expressed in logical points (820x540 at 100%): the OS converts it, so the
tested layout floor holds at 125/150/200% too.

## Keyboard

The GUI is operable from the keyboard: `Alt+1..5` switch tabs, `Ctrl+Tab`
cycles, `F5` / `Ctrl+R` scan, `Ctrl+U` check updates, `Ctrl+Shift+U` update
all, `Ctrl +/-` zoom, `Escape` closes dialogs (the Remove dialog's confirm
button is deliberately mouse-only). `Ctrl` is `Cmd` on macOS. The full
table ships in-app on the Help tab and in [docs/KEYBOARD.md](docs/KEYBOARD.md);
the Help tab is the player-facing guide (flows, shortcuts, the project page).

## CLI

Headless mode lives in the same binary. Every invocation below is copy-paste
runnable; `addons-forever cli help` (or `addons-forever --help`) prints the
full usage, the exit-code table and the `--json` shapes.

```
addons-forever cli scan                        # detect installed addons
addons-forever cli list
addons-forever cli check                       # print available updates
addons-forever cli update [name-filter]
addons-forever cli install <owner/repo | curseforge page | id | slug | zip-url>
addons-forever cli uninstall <name>            # exact name; --yes for scripts
addons-forever cli search <query> [provider]   # catalog search (curse|github|tukui|mmoui|hub)
addons-forever cli changelog <name>
addons-forever cli flags [name]                # persisted per-addon intent (pins, ignored, ...)
addons-forever cli export <file.json>          # addon list for another setup
addons-forever cli import <file.json>
addons-forever cli set-path <AddOns dir>
addons-forever cli set-flavor <forever|retail|...>
addons-forever cli set-version <x.y.z>
addons-forever cli offline on|off
addons-forever cli selfupdate check            # report app versions (no download)
addons-forever cli selfupdate apply            # download + verify + swap
```

Flags: `--json` on scan, list, check, update, install, uninstall, search,
changelog, flags, export (manifest to stdout) and selfupdate check; `--yes`
skips the interactive uninstall confirmation (piped/CI runs never prompt).
Top-level: `addons-forever --version`, `--help`, and `--data-dir <dir>`
(overrides `ADDONS_FOREVER_DATA_DIR`; the .ini lives in that directory).
Exit codes: 0 ok, 1 fatal error, 2 offline-gate refusal (zero requests),
3 not found, 4 ambiguous name, 5 partial failure, 6 usage error.

## Tests

`cargo test --workspace` runs the offline suite: 510 tests (191 core + 310 GUI
+ 9 md2html)
as of v0.3.11+; no test opens a socket (the `[network] offline` gate is enforced
in the engine, and the perf rig's request counters assert zero on refusals).
`FA_LIVE=1 cargo test --workspace -- --include-ignored` adds live smoke tests
against CurseForge, Tukui, GitHub, MMOUI and the Hub.

## Trademarks

Addons Forever is an independent project. It is not affiliated with, endorsed by, or
sponsored by Blizzard Entertainment. World of Warcraft is a trademark of Blizzard
Entertainment.

## License

MIT, see [LICENSE](LICENSE). Privacy policy: [PRIVACY.md](PRIVACY.md). Third-party
notices: [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
