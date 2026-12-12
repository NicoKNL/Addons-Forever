//! Headless CLI: `addons-forever cli <command>`.
//!
//! Same engine as the GUI — used for automation, testing, and SSH sessions.
//! Run `addons-forever cli help` (or `addons-forever --help`) for the command
//! list, the exit-code table, and the `--json` output shapes.
//!
//! AF-P3-a (P3-11): machine-readable surface. Design rules:
//! * manual `match cmd` dispatch (no clap; keep it),
//! * every network command refuses with exit code 2 while `[network] offline`
//!   is on, before any provider is touched (zero requests),
//! * `--json` is machine-stable: snake_case keys, no ANSI, on stdout;
//!   human text to stdout when absent; `error:` lines on stderr in both modes,
//!   plus an `{"ok":false,...}` object on stdout with `--json`.

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use addons_forever_core::config::AppConfig;
use addons_forever_core::providers::Registry;
use addons_forever_core::store::{AddonState, StateStore};
use addons_forever_core::types::{AppCtx, Channel, FileSelect, ProviderKind, SearchItem};
use serde_json::{json, Value};

/// Stable exit codes (AF-P3-a, documented in `help`).
pub mod exit {
    /// Command succeeded.
    pub const OK: i32 = 0;
    /// Generic/fatal error.
    pub const ERROR: i32 = 1;
    /// Offline gate refusal: the command needs the network and
    /// `[network] offline` is on. Zero requests were made.
    pub const OFFLINE: i32 = 2;
    /// No addon matches that name.
    pub const NOT_FOUND: i32 = 3;
    /// Multiple addons match; the candidates are listed.
    pub const AMBIGUOUS: i32 = 4;
    /// Partial failure: the command ran, some per-item operations failed.
    pub const PARTIAL: i32 = 5;
    /// Usage error: unknown command/flag, missing argument, bad value.
    pub const USAGE: i32 = 6;
}

/// CLI failure carrying its stable exit code.
pub struct CliError {
    pub code: i32,
    pub msg: String,
}

impl CliError {
    fn new(code: i32, msg: impl Into<String>) -> Self {
        CliError {
            code,
            msg: msg.into(),
        }
    }
}

impl From<String> for CliError {
    fn from(msg: String) -> Self {
        CliError::new(exit::ERROR, msg)
    }
}

impl From<&str> for CliError {
    fn from(msg: &str) -> Self {
        CliError::new(exit::ERROR, msg)
    }
}

/// Print the shared usage text (`--help`, `cli help`, docs source of truth).
pub fn usage_text() -> String {
    r#"addons-forever - portable WoW: Forever addon manager

USAGE
  addons-forever [top-level flags]                    start the GUI
  addons-forever [top-level flags] cli <command> [args] [flags]
                                                      headless mode

TOP-LEVEL FLAGS (accepted before/around the `cli` token)
  -V, --version            print version and exit 0
  -h, --help               print this text and exit 0
  --data-dir <dir>         store the .ini in <dir> (wins over the
                           ADDONS_FOREVER_DATA_DIR env var, which wins
                           over the executable's directory)

CLI FLAGS (after the command)
  --json                   machine-readable JSON on stdout (where the
                           command supports it: scan, list, check, update,
                           install, uninstall, search, changelog, flags,
                           export, selfupdate check). snake_case keys, no
                           ANSI; errors print an {"ok":false,"code":N,
                           "error":...} object on stdout AND an `error:`
                           line on stderr. Successful payloads carry
                           "ok":true and "command":"<name>".
  --yes, -y                skip the interactive uninstall confirmation
                           (scripts run without a TTY never prompt)

COMMANDS
  scan                       scan the AddOns dir, match fingerprints
                             JSON: matched[{name,provider,external_id,
                               folders,installed_version}], unmatched[],
                               addon_count
  list                       tracked addons
                             JSON: addons[{key,name,provider,external_id,
                               installed_version,size_bytes,auto_update,
                               channel,folders,ignored,pinned}]
  check                      check for updates (offline: cache only)
                             JSON: updates[{name,current,available}],
                               update_count, offline,
                               failed[{source,message}]
  update [name-filter]       install updates (substring filter; exit 3
                             when the filter matches nothing). Requires
                             network when updates are pending (exit 2
                             offline).
                             JSON: updated, updated_keys[{key,version}],
                               failed[{key,message}]
  install <target>           github owner/repo | curseforge slug/id |
                             wowinterface url | tukui slug | .zip URL
                             (requires network: exit 2 offline)
                             JSON: name, version, folders
  uninstall <name>           remove an addon; EXACT name/key match
                             (case-insensitive). 0 matches: exit 3 with a
                             "did you mean" list; >1: exit 4 listing the
                             candidates' keys and folders. Prompts on an
                             interactive terminal unless --yes.
                             JSON: name, key, folders
  search <query> [provider]  provider catalog search, bounded pages
                             (requires network: exit 2 offline).
                             provider = curse (default) | github | tukui |
                             mmoui | hub; zip has no catalog.
                             JSON: provider, query, total,
                               items[{name,external_id,provider,author,
                                     downloads,site_url,latest_version}]
  changelog <name>           release notes for a tracked addon (exact
                             name; requires network: exit 2 offline)
                             JSON: name, key, text
  flags [name]               persisted per-addon intent rows from the ini
                             `[addon ...]` sections (pins, ignored,
                             channel, folders, installed version); no
                             name = all. No network.
                             JSON: flags[{key,provider,external_id,name,
                               folders,channel,ignored,pinned,
                               installed_version,installed_file_id}]
  export [file.json]         write the addon manifest to <file>; with
                             --json the manifest also goes to stdout
                             (then <file> is optional)
                             JSON: count + the manifest fields
  import <file.json>         install from an export manifest
  set-path <dir>             AddOns folder
  set-flavor <flavor>        forever (default), retail, ...
  set-version <x.y.z>        client version for compatibility
  offline on|off             privacy: no network at all
  selfupdate check           report current + latest app version (exit 0
                             with the info; requires network: exit 2)
                             JSON: current, latest, update_available
  selfupdate apply           download + verify (SHA256) + swap (Windows
                             builds; requires network: exit 2 offline)
  help                       this text

EXIT CODES
  0  ok
  1  generic/fatal error
  2  offline gate: the command needs the network and offline mode is on
     (zero requests were made)
  3  not found (no addon matches that name)
  4  ambiguity (several addons match exactly; the list is printed)
  5  partial failure (the command ran; some per-item operations failed)
  6  usage error (unknown command/flag, missing argument, bad value)

Data dir: `--data-dir <dir>` (flag) > `ADDONS_FOREVER_DATA_DIR` (env) >
next to the executable. All settings and per-addon intent live in
`addons-forever.ini` in that directory."#
        .to_string()
}

/// Write the store's user-intent flags into the ini's `[addon ...]` sections.
fn persist_flags(data_dir: &Path, store: &StateStore) -> Result<(), CliError> {
    let path = AppConfig::config_path(data_dir);
    let mut cfg = AppConfig::load(&path).map_err(|e| e.to_string())?;
    if store.write_overrides(&mut cfg) {
        cfg.save(&path).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn run(args: &[String], data_dir: PathBuf, cfg: Arc<AppConfig>) -> i32 {
    // Stdout/Stderr themselves are Send (internally locked), so they can be
    // handed to the runtime-spawned progress closures.
    run_with_io(
        args,
        data_dir,
        cfg,
        &mut std::io::stdout(),
        &mut std::io::stderr(),
    )
}

/// Test seam: the full CLI against injected stdout/stderr sinks. Returns the
/// process exit code.
pub fn run_with_io(
    args: &[String],
    data_dir: PathBuf,
    cfg: Arc<AppConfig>,
    out: &mut (dyn Write + Send),
    err: &mut (dyn Write + Send),
) -> i32 {
    attach_console();
    // global CLI flags: stripped from anywhere in the command line
    let mut json = false;
    let mut yes = false;
    let mut rest: Vec<&String> = Vec::new();
    for a in args {
        match a.as_str() {
            "--json" => json = true,
            "--yes" | "-y" => yes = true,
            _ => rest.push(a),
        }
    }
    let rest: Vec<String> = rest.into_iter().cloned().collect();

    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            return fail(
                out,
                err,
                json,
                "runtime",
                CliError::from(format!("runtime: {e}")),
            )
        }
    };
    let mut cli = Cli {
        data_dir: &data_dir,
        config_path: &AppConfig::config_path(&data_dir),
        cfg,
        json,
        yes,
        out,
        err,
    };
    let res = rt.block_on(cli.dispatch(&rest));
    match res {
        Ok(()) => exit::OK,
        Err(e) => fail(cli.out, cli.err, cli.json, &cmd_tag(&rest), e),
    }
}

fn cmd_tag(args: &[String]) -> String {
    args.first().cloned().unwrap_or_else(|| "help".into())
}

/// Emit the error: `error: msg` on stderr in both modes; with `--json` also an
/// error object on stdout. Returns the exit code.
fn fail(
    out: &mut (dyn Write + Send),
    err: &mut (dyn Write + Send),
    json: bool,
    cmd: &str,
    e: CliError,
) -> i32 {
    if json {
        let _ = writeln!(
            out,
            "{}",
            json!({"ok": false, "command": cmd, "code": e.code, "error": e.msg})
        );
    }
    let _ = writeln!(err, "error: {}", e.msg);
    e.code
}

struct Cli<'a> {
    data_dir: &'a Path,
    config_path: &'a Path,
    cfg: Arc<AppConfig>,
    json: bool,
    yes: bool,
    out: &'a mut (dyn Write + Send),
    err: &'a mut (dyn Write + Send),
}

impl<'a> Cli<'a> {
    fn line(&mut self, msg: &str) {
        let _ = writeln!(self.out, "{msg}");
    }
    fn warn(&mut self, msg: &str) {
        let _ = writeln!(self.err, "{msg}");
    }

    /// Machine output: `--json` prints the payload (merged with ok/command),
    /// human mode prints the pre-rendered lines.
    fn emit(&mut self, cmd: &str, payload: Value, human: &[String]) -> Result<(), CliError> {
        if self.json {
            let mut v = payload;
            let obj = v.as_object_mut().ok_or_else(|| {
                CliError::new(
                    exit::ERROR,
                    format!("internal: {cmd} payload is not an object"),
                )
            })?;
            obj.insert("ok".into(), json!(true));
            obj.insert("command".into(), json!(cmd));
            let _ = writeln!(self.out, "{v}");
        } else {
            for l in human {
                self.line(l);
            }
        }
        Ok(())
    }

    /// The offline gate (AF-IMP-1): refuse BEFORE any provider is touched, so
    /// a refusal is provably zero requests.
    fn ensure_online(&self, what: &str) -> Result<(), CliError> {
        if self.cfg.network.offline {
            return Err(CliError::new(
                exit::OFFLINE,
                format!("offline mode is on; `{what}` needs the network (zero requests made)"),
            ));
        }
        Ok(())
    }

    async fn dispatch(&mut self, args: &[String]) -> Result<(), CliError> {
        let cmd = args.first().map(|s| s.as_str()).unwrap_or("help");
        let ctx = AppCtx::new(self.cfg.clone(), env!("CARGO_PKG_VERSION"));
        let reg = Registry::new(&ctx);
        let sel = FileSelect::from_cfg(&self.cfg);
        // AF-P3-a: seed from the ini's `[addon ...]` intent rows, exactly as
        // the GUI worker does, so persisted addons list/resolve before the
        // scan reports the folders on disk.
        let mut store = StateStore::seed_from_cfg(&self.cfg);
        let needs_dir = matches!(
            cmd,
            "scan"
                | "check"
                | "update"
                | "install"
                | "uninstall"
                | "fp"
                | "import"
                | "list"
                | "export"
                | "changelog"
        );
        let addons_dir = if needs_dir {
            self.cfg.addons_dir().ok_or_else(|| {
                CliError::new(
                    exit::USAGE,
                    "AddOns folder not configured. Run `addons-forever cli set-path <dir>`",
                )
            })?
        } else {
            PathBuf::new()
        };

        // AF-IMP-2: an interrupted download (crash, kill) leaves staged archives in
        // `.fa-tmp/downloads/`; sweep them at startup like the GUI worker does.
        if needs_dir {
            addons_forever_core::engine::install::sweep_stale_downloads(&addons_dir);
        }

        // AF-10: every inventory-driven command scans first: a new process starts
        // with an empty store, so list/check/update/uninstall/export used to run
        // against nothing and report empty success.
        if matches!(
            cmd,
            "check" | "update" | "uninstall" | "list" | "export" | "changelog"
        ) {
            let report = addons_forever_core::engine::scan::scan_addons(
                &ctx,
                &addons_dir,
                &sel,
                &mut |_, _, _| {},
            )
            .await
            .map_err(|e| e.to_string())?;
            addons_forever_core::engine::scan::apply_scan_report(&mut store, &report, &self.cfg);
        }

        match cmd {
            "scan" => self.cmd_scan(&ctx, &addons_dir, &sel, &mut store).await,
            "list" => self.cmd_list(&store),
            "check" => self.cmd_check(&ctx, &reg, &sel, &mut store).await,
            "update" => {
                self.cmd_update(&ctx, &reg, &sel, &addons_dir, &mut store, args)
                    .await
            }
            "install" => {
                self.cmd_install(&ctx, &reg, &sel, &addons_dir, &mut store, args)
                    .await
            }
            "uninstall" => self.cmd_uninstall(&addons_dir, &mut store, args).await,
            "search" => self.cmd_search(&ctx, &reg, &sel, args).await,
            "changelog" => self.cmd_changelog(&ctx, &reg, &sel, &mut store, args).await,
            "flags" => self.cmd_flags(args),
            "set-path" => {
                let dir = args
                    .get(1)
                    .ok_or_else(|| usage("usage: cli set-path <AddOns dir>"))?;
                let mut c = (*self.cfg).clone();
                c.app.addons_dir = Some(dir.clone());
                c.save(self.config_path).map_err(|e| e.to_string())?;
                self.line(&format!("AddOns folder = {dir}"));
                Ok(())
            }
            "set-flavor" => {
                let f = args
                    .get(1)
                    .and_then(|s| addons_forever_core::flavor::Flavor::parse(s))
                    .ok_or_else(|| usage("unknown flavor (forever|retail|classic|...)"))?;
                let mut c = (*self.cfg).clone();
                c.app.flavor = f;
                c.save(self.config_path).map_err(|e| e.to_string())?;
                self.line(&format!("flavor = {}", f.label()));
                Ok(())
            }
            "set-version" => {
                let mut c = (*self.cfg).clone();
                c.app.game_version = args.get(1).cloned();
                c.save(self.config_path).map_err(|e| e.to_string())?;
                self.line(&format!(
                    "client version = {}",
                    c.app.game_version.unwrap_or_default()
                ));
                Ok(())
            }
            "fp" => {
                for e in std::fs::read_dir(&addons_dir).map_err(|e| e.to_string())? {
                    let path = e.map_err(|e| e.to_string())?.path();
                    if !path.is_dir() {
                        continue;
                    }
                    let name = path.file_name().unwrap().to_string_lossy().to_string();
                    match addons_forever_core::fingerprint::folder_fingerprint(&path) {
                        Ok(Some(fp)) => self.line(&format!("{name}\t{fp}")),
                        Ok(None) => self.line(&format!("{name}\t-")),
                        Err(e) => self.line(&format!("{name}\terror: {e}")),
                    }
                }
                Ok(())
            }
            "offline" => {
                let mut c = (*self.cfg).clone();
                c.network.offline = args
                    .get(1)
                    .map(|s| s != "off")
                    .ok_or_else(|| usage("usage: cli offline on|off"))?;
                c.save(self.config_path).map_err(|e| e.to_string())?;
                self.line(&format!("offline = {}", c.network.offline));
                Ok(())
            }
            "selfupdate" => self.cmd_selfupdate(&ctx, args).await,
            "help" | "--help" | "-h" => {
                self.line(&usage_text());
                Ok(())
            }
            "export" => self.cmd_export(&store, args),
            "import" => {
                self.cmd_import(&ctx, &reg, &sel, &addons_dir, &mut store, args)
                    .await
            }
            other => Err(CliError::new(
                exit::USAGE,
                format!("unknown command `{other}`, try `addons-forever cli help`"),
            )),
        }
    }

    async fn cmd_scan(
        &mut self,
        ctx: &AppCtx,
        addons_dir: &Path,
        sel: &FileSelect,
        store: &mut StateStore,
    ) -> Result<(), CliError> {
        let report =
            addons_forever_core::engine::scan::scan_addons(ctx, addons_dir, sel, &mut |f, d, t| {
                if d % 25 == 0 || d == t {
                    self.warn(&format!("scanning {d}/{t} ({f})"));
                }
            })
            .await
            .map_err(|e| e.to_string())?;
        addons_forever_core::engine::scan::apply_scan_report(store, &report, &self.cfg);
        persist_flags(self.data_dir, store)?;
        let matched: Vec<Value> = report
            .matched
            .iter()
            .map(|m| {
                json!({
                    "name": m.meta.name,
                    "provider": m.provider.as_str(),
                    "external_id": m.external_id,
                    "folders": m.folders,
                    "installed_version": m.installed_version,
                })
            })
            .collect();
        let unmatched: Vec<Value> = report.unmatched.iter().map(|f| json!(f.name)).collect();
        let mut human: Vec<String> = Vec::new();
        for m in &report.matched {
            human.push(format!(
                "MATCH  {:<28} {:<10} {:<14} {}",
                m.meta.name,
                m.provider.label(),
                m.external_id,
                m.folders.join(", ")
            ));
        }
        for f in &report.unmatched {
            human.push(format!("LOCAL  {:<28} (no known source)", f.name));
        }
        human.push(format!("{} tracked addons", store.addons.len()));
        self.emit(
            "scan",
            json!({
                "matched": matched,
                "unmatched": unmatched,
                "addon_count": store.addons.len(),
            }),
            &human,
        )
    }

    fn cmd_list(&mut self, store: &StateStore) -> Result<(), CliError> {
        let addons: Vec<Value> = store
            .addons
            .values()
            .map(|a| {
                json!({
                    "key": a.key,
                    "name": a.name,
                    "provider": a.provider.as_str(),
                    "external_id": a.external_id,
                    "installed_version": a.installed_version,
                    "size_bytes": a.size_bytes,
                    "auto_update": a.auto_update,
                    "channel": a.channel.as_str(),
                    "folders": a.folders,
                    "ignored": a.ignored,
                    "pinned": a.manual,
                })
            })
            .collect();
        let human: Vec<String> = store
            .addons
            .values()
            .map(|a| {
                format!(
                    "{:<28} {:<10} {:<14} v{:<10} {:>8} auto:{} chan:{}",
                    truncate(&a.name, 28),
                    a.provider.label(),
                    a.external_id,
                    a.installed_version.clone().unwrap_or_else(|| "?".into()),
                    crate::tabs::fmt_size(a.size_bytes),
                    a.auto_update,
                    a.channel.as_str()
                )
            })
            .collect();
        self.emit("list", json!({"addons": addons}), &human)
    }

    async fn cmd_check(
        &mut self,
        ctx: &AppCtx,
        reg: &Registry,
        sel: &FileSelect,
        store: &mut StateStore,
    ) -> Result<(), CliError> {
        let outcome = addons_forever_core::engine::update::check_updates(
            ctx,
            store,
            reg,
            sel,
            &mut |_, _, _| {},
        )
        .await
        .map_err(|e| e.to_string())?;
        persist_flags(self.data_dir, store)?;
        let mut human: Vec<String> = Vec::new();
        for u in &outcome.updates {
            human.push(format!(
                "UPDATE {:<28} {} -> {}",
                truncate(&u.name, 28),
                u.current.clone().unwrap_or_else(|| "-".into()),
                u.version
            ));
        }
        human.push(format!("{} update(s)", outcome.updates.len()));
        if outcome.offline {
            human.push("offline: results come from cache only".into());
        }
        for (label, msg) in &outcome.failed {
            human.push(format!("CHECK-FAILED {label}: {msg}"));
        }
        self.emit(
            "check",
            json!({
                "updates": outcome.updates.iter().map(|u| json!({
                    "name": u.name,
                    "current": u.current,
                    "available": u.version,
                })).collect::<Vec<_>>(),
                "update_count": outcome.updates.len(),
                "offline": outcome.offline,
                "failed": outcome.failed.iter().map(|(s, m)| json!({"source": s, "message": m})).collect::<Vec<_>>(),
            }),
            &human,
        )?;
        // AF-P3-a: per-source failures are a partial failure, not a generic 1
        if !outcome.failed.is_empty() {
            return Err(CliError::new(
                exit::PARTIAL,
                format!("{} update source(s) failed", outcome.failed.len()),
            ));
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn cmd_update(
        &mut self,
        ctx: &AppCtx,
        reg: &Registry,
        sel: &FileSelect,
        addons_dir: &Path,
        store: &mut StateStore,
        args: &[String],
    ) -> Result<(), CliError> {
        let mut outcome = addons_forever_core::engine::update::check_updates(
            ctx,
            store,
            reg,
            sel,
            &mut |_, _, _| {},
        )
        .await
        .map_err(|e| e.to_string())?;
        for (label, msg) in &outcome.failed {
            self.line(&format!("CHECK-FAILED {label}: {msg}"));
        }
        let mut updates = std::mem::take(&mut outcome.updates);
        let filter = args.get(1).map(|s| s.to_lowercase());
        if let Some(f) = &filter {
            updates
                .retain(|u| u.name.to_lowercase().contains(f) || u.key.to_lowercase().contains(f));
            if updates.is_empty() {
                return Err(CliError::new(
                    exit::NOT_FOUND,
                    format!("no update matches `{f}`"),
                ));
            }
        }
        if updates.is_empty() {
            self.line("all addons up to date");
            if outcome.offline {
                self.warn("offline: update state comes from cache; nothing was verified online");
            }
            if !outcome.is_clean() && !outcome.offline {
                return Err(CliError::new(
                    exit::PARTIAL,
                    "update check did not reach every source",
                ));
            }
            return Ok(());
        }
        // AF-P3-a: applying updates is a network path - refuse offline (2).
        self.ensure_online("cli update")?;
        let summary = {
            let err = &mut *self.err;
            addons_forever_core::engine::update::apply_updates(
                ctx,
                store,
                reg,
                sel,
                &updates,
                addons_dir,
                &mut |key, prog| {
                    if let addons_forever_core::engine::install::InstallProgress::Downloading {
                        bytes,
                        total,
                    } = prog
                    {
                        let _ = write!(
                            err,
                            "\rdownloading {key}: {bytes}/{}    ",
                            total.map(|t| t.to_string()).unwrap_or("?".into())
                        );
                    }
                },
                // AF-UI2-C1 (AFUI-1b): the CLI has no Stop - the cooperative
                // cancel flag stays disarmed (headless parity with the GUI's
                // apply pipeline, which now shares these seams).
                &std::sync::atomic::AtomicBool::new(false),
                &mut || {},
            )
            .await
            .map_err(|e| e.to_string())?
        };
        let _ = writeln!(self.err);
        persist_flags(self.data_dir, store)?;
        let updated = summary.updated;
        let failed: Vec<Value> = summary
            .failed
            .iter()
            .map(|(k, m)| json!({"key": k, "message": m}))
            .collect();
        let failed_human: Vec<String> = summary
            .failed
            .iter()
            .map(|(k, msg)| format!("FAILED {k}: {msg}"))
            .collect();
        let human = std::iter::once(format!("updated {updated}"))
            .chain(failed_human)
            .collect::<Vec<_>>();
        self.emit(
            "update",
            json!({
                "updated": updated,
                "updated_keys": summary.updated_keys.iter().map(|(k, v)| json!({"key": k, "version": v})).collect::<Vec<_>>(),
                "failed": failed,
            }),
            &human,
        )?;
        // AF-21 + AF-P3-a: a partially failed batch exits 5 (was 1)
        if !summary.failed.is_empty() {
            return Err(CliError::new(
                exit::PARTIAL,
                format!("{} addon(s) failed to update", summary.failed.len()),
            ));
        }
        Ok(())
    }

    async fn cmd_install(
        &mut self,
        ctx: &AppCtx,
        reg: &Registry,
        sel: &FileSelect,
        addons_dir: &Path,
        store: &mut StateStore,
        args: &[String],
    ) -> Result<(), CliError> {
        let url = args
            .get(1)
            .ok_or_else(|| usage("usage: cli install <url|owner/repo|id|slug>"))?;
        self.ensure_online("cli install")?;
        let (provider, external_id, name) = match parse_target(ctx, url).await {
            Ok(v) => v,
            Err(e) => return Err(CliError::new(exit::USAGE, e)),
        };
        let prov = reg.get(provider);
        let metas = prov
            .meta(ctx, std::slice::from_ref(&external_id))
            .await
            .map_err(|e| e.to_string())?;
        let meta = metas.into_iter().next().ok_or("source returned no data")?;
        let file = prov.pick(&meta, sel).ok_or("no compatible file")?;
        let owned = store.folder_owners();
        let my_key = AddonState::key(provider, &external_id);
        let outcome = addons_forever_core::engine::install::install(
            ctx,
            addons_dir,
            &meta,
            &file,
            &owned,
            &my_key,
            &mut |p| {
                if let addons_forever_core::engine::install::InstallProgress::Downloading {
                    bytes,
                    total,
                } = p
                {
                    let _ = write!(self.err, "\r{bytes}/{} bytes", total.unwrap_or(0));
                }
            },
        )
        .await
        .map_err(|e| e.to_string())?;
        let _ = writeln!(self.err);
        let key = AddonState::key(provider, &external_id);
        let mut st = store.addons.remove(&key).unwrap_or_else(|| AddonState {
            key: key.clone(),
            provider,
            external_id: external_id.clone(),
            name: meta.name.clone(),
            site_url: meta.site_url.clone(),
            repo_url: meta.repo_url.clone(),
            icon_url: meta.icon_url.clone(),
            folders: vec![],
            fingerprints: vec![],
            installed_version: None,
            installed_file_id: None,
            size_bytes: 0,
            channel: self.cfg.updates.channel,
            auto_update: self.cfg.updates.auto_update,
            ignored: false,
            manual: provider == ProviderKind::Zip,
            cached_remote: None,
            cached_at: None,
            last_checked: None,
            provider_data: serde_json::Value::Null,
            pending_update: None,
        });
        st.installed_version = outcome.version.clone();
        st.installed_file_id = Some(file.file_id);
        st.folders = outcome.folders.clone();
        st.size_bytes = outcome.size_bytes;
        st.cached_remote = Some(meta);
        store.upsert(st);
        persist_flags(self.data_dir, store)?;
        let declared =
            addons_forever_core::engine::deps::declared_dependencies(addons_dir, &outcome.folders);
        let present =
            addons_forever_core::engine::deps::embedded_names(addons_dir, &outcome.folders);
        let mut deps_json: Vec<Value> = Vec::new();
        let mut dep_lines: Vec<String> = Vec::new();
        for dep in
            addons_forever_core::engine::deps::unmet_dependencies(addons_dir, &declared, &present)
        {
            let kind = if dep.required { "required" } else { "optional" };
            match addons_forever_core::engine::deps::resolve_source(ctx, reg, sel, &dep.name).await
            {
                Some((provider, id)) => {
                    // render a target this CLI's parser accepts (see parse_install_url)
                    let target = match provider {
                        ProviderKind::WowInterface => {
                            format!("https://www.wowinterface.com/downloads/info{id}")
                        }
                        ProviderKind::WowUpHub => String::new(),
                        _ => id.clone(),
                    };
                    deps_json.push(json!({"name": dep.name, "required": dep.required, "provider": provider.as_str(), "external_id": id, "target": target}));
                    if target.is_empty() {
                        dep_lines.push(format!(
                            "dependency {} ({}) - on {} (id {id}), install it from Discover in the GUI",
                            dep.name, kind, provider.label()
                        ));
                    } else {
                        dep_lines.push(format!(
                            "dependency {} ({}) - install with: cli install {target}",
                            dep.name, kind
                        ));
                    }
                }
                None => {
                    deps_json.push(json!({"name": dep.name, "required": dep.required, "provider": Value::Null, "external_id": Value::Null, "target": Value::Null}));
                    dep_lines.push(format!(
                        "dependency {} ({}) - not found in providers",
                        dep.name, kind
                    ));
                }
            }
        }
        let human = std::iter::once(format!(
            "installed {} v{} [{}]",
            name,
            outcome.version.clone().unwrap_or_default(),
            outcome.folders.join(", ")
        ))
        .chain(dep_lines)
        .collect::<Vec<_>>();
        self.emit(
            "install",
            json!({
                "name": name,
                "version": outcome.version,
                "folders": outcome.folders,
                "dependencies": deps_json,
            }),
            &human,
        )
    }

    /// Exact-match resolution (AF-P3-a): case-insensitive equality on the addon
    /// name, then on the store key. Returns every matching key.
    fn resolve_exact(&self, store: &StateStore, needle: &str) -> Vec<String> {
        let needle = needle.to_lowercase();
        store
            .addons
            .iter()
            .filter(|(k, a)| a.name.to_lowercase() == needle || k.to_lowercase() == needle)
            .map(|(k, _)| k.clone())
            .collect()
    }

    fn did_you_mean(&self, store: &StateStore, needle: &str) -> Vec<String> {
        let n = needle.to_lowercase();
        let mut near: Vec<String> = store
            .addons
            .values()
            .filter(|a| {
                let name = a.name.to_lowercase();
                name.contains(&n) || n.contains(&name) || starts_similar(&name, &n)
            })
            .map(|a| a.name.clone())
            .collect();
        if near.is_empty() {
            near = store
                .addons
                .values()
                .take(10)
                .map(|a| a.name.clone())
                .collect();
        }
        near.sort_by_key(|s| s.to_lowercase());
        near.truncate(10);
        near
    }

    async fn cmd_uninstall(
        &mut self,
        addons_dir: &Path,
        store: &mut StateStore,
        args: &[String],
    ) -> Result<(), CliError> {
        let needle = args
            .get(1)
            .ok_or_else(|| usage("usage: cli uninstall <name>"))?
            .clone();
        let matches = self.resolve_exact(store, &needle);
        if matches.is_empty() {
            let near = self.did_you_mean(store, &needle);
            let mut human = vec![format!("addon not found: `{needle}`")];
            if !near.is_empty() {
                human.push("did you mean:".into());
                human.extend(near.iter().map(|n| format!("  {n}")));
            }
            self.emit(
                "uninstall",
                json!({"requested": needle, "candidates": near}),
                &human,
            )?;
            return Err(CliError::new(
                exit::NOT_FOUND,
                format!("no addon is named `{needle}`"),
            ));
        }
        if matches.len() > 1 {
            let rows: Vec<Value> = matches
                .iter()
                .map(|k| {
                    let a = &store.addons[k];
                    json!({"key": a.key, "name": a.name, "folders": a.folders})
                })
                .collect();
            let mut human = vec![format!(
                "`{needle}` matches {} addons - disambiguate by key:",
                matches.len()
            )];
            human.extend(rows.iter().map(|r| {
                format!(
                    "  {} ({}) {}",
                    r["key"].as_str().unwrap_or_default(),
                    r["name"].as_str().unwrap_or_default(),
                    r["folders"]
                        .as_array()
                        .map(|f| f
                            .iter()
                            .map(|x| x.as_str().unwrap_or_default())
                            .collect::<Vec<_>>()
                            .join(", "))
                        .unwrap_or_default(),
                )
            }));
            self.emit("uninstall", json!({"matches": rows}), &human)?;
            return Err(CliError::new(
                exit::AMBIGUOUS,
                format!(
                    "`{needle}` matches {} addons; the list is printed",
                    matches.len()
                ),
            ));
        }
        let key = matches.into_iter().next().unwrap();
        let st = store.addons.get(&key).cloned().unwrap();
        // AF-P3-a: confirmation only applies interactively - the CLI is the
        // script path, so a piped stdin (no TTY) runs the removal unasked.
        if !self.yes && std::io::stdin().is_terminal() {
            let _ = write!(
                self.err,
                "remove `{}` ({})? type `yes`: ",
                st.name,
                st.folders.join(", ")
            );
            let _ = self.err.flush();
            let mut answer = String::new();
            let _ = std::io::stdin().read_line(&mut answer);
            if !matches!(answer.trim().to_lowercase().as_str(), "y" | "yes") {
                return Err(CliError::new(
                    exit::ERROR,
                    format!("declined: `{}` was not removed", st.name),
                ));
            }
        }
        addons_forever_core::engine::install::uninstall(
            &AppCtx::new(self.cfg.clone(), env!("CARGO_PKG_VERSION")),
            addons_dir,
            &st,
        )
        .await
        .map_err(|e| e.to_string())?;
        store.addons.remove(&key);
        persist_flags(self.data_dir, store)?;
        self.emit(
            "uninstall",
            json!({"name": st.name, "key": key, "folders": st.folders}),
            &[format!("removed {}", st.name)],
        )
    }

    async fn cmd_search(
        &mut self,
        ctx: &AppCtx,
        reg: &Registry,
        sel: &FileSelect,
        args: &[String],
    ) -> Result<(), CliError> {
        let query = args
            .get(1)
            .ok_or_else(|| usage("usage: cli search <query> [provider]"))?
            .clone();
        let provider = match args.get(2).map(|s| s.to_lowercase()).as_deref() {
            None | Some("curse") => ProviderKind::Curse,
            Some("github") => ProviderKind::GitHub,
            Some("tukui") => ProviderKind::Tukui,
            Some("mmoui") | Some("wowinterface") => ProviderKind::WowInterface,
            Some("hub") | Some("wowup") | Some("wowuphub") => ProviderKind::WowUpHub,
            Some(other) => {
                return Err(usage(format!(
                    "unknown provider `{other}` (curse|github|tukui|mmoui|hub)"
                )))
            }
        };
        self.ensure_online("cli search")?;
        // AF-P3-a: the bounded page walk from the GUI's do_search: fetch all
        // result pages (capped), then present the popular projects first.
        const PER: usize = 50;
        const CAP: usize = 500;
        let mut all: Vec<SearchItem> = Vec::new();
        let mut total = 0usize;
        let mut page = 0u32;
        loop {
            match reg
                .get(provider)
                .search(ctx, &query, page, PER as u32, sel)
                .await
            {
                Ok(p) => {
                    total = p.total as usize;
                    if p.items.is_empty() {
                        break;
                    }
                    let n = p.items.len();
                    all.extend(p.items);
                    if all.len() >= total.min(CAP) || n < PER {
                        break;
                    }
                    page += 1;
                }
                Err(e) => {
                    if all.is_empty() {
                        return Err(CliError::from(format!("{} search: {e}", provider.label())));
                    }
                    self.warn(&format!(
                        "{} search: {e} (partial results)",
                        provider.label()
                    ));
                    break;
                }
            }
        }
        all.sort_by(|a, b| {
            b.downloads
                .unwrap_or(0)
                .cmp(&a.downloads.unwrap_or(0))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        let items: Vec<Value> = all
            .iter()
            .map(|it| {
                json!({
                    "name": it.name,
                    "external_id": it.external_id,
                    "provider": it.provider.as_str(),
                    "author": it.author,
                    "downloads": it.downloads,
                    "site_url": it.site_url,
                    "latest_version": it.latest_version,
                })
            })
            .collect();
        let human: Vec<String> = all
            .iter()
            .map(|it| {
                format!(
                    "{:<28} {:<10} {:<14} {:>10} {}",
                    truncate(&it.name, 28),
                    it.provider.label(),
                    it.external_id,
                    it.downloads.unwrap_or(0),
                    it.latest_version.clone().unwrap_or_default(),
                )
            })
            .collect();
        let human = human
            .into_iter()
            .chain(std::iter::once(format!(
                "{} result(s) of {total}",
                all.len()
            )))
            .collect::<Vec<_>>();
        self.emit(
            "search",
            json!({"provider": provider.as_str(), "query": query, "total": total, "items": items}),
            &human,
        )
    }

    async fn cmd_changelog(
        &mut self,
        ctx: &AppCtx,
        reg: &Registry,
        sel: &FileSelect,
        store: &mut StateStore,
        args: &[String],
    ) -> Result<(), CliError> {
        let needle = args
            .get(1)
            .ok_or_else(|| usage("usage: cli changelog <name>"))?
            .clone();
        let matches = self.resolve_exact(store, &needle);
        if matches.is_empty() {
            let near = self.did_you_mean(store, &needle);
            let mut human = vec![format!("addon not found: `{needle}`")];
            if !near.is_empty() {
                human.push("did you mean:".into());
                human.extend(near.iter().map(|n| format!("  {n}")));
            }
            self.emit(
                "changelog",
                json!({"requested": needle, "candidates": near}),
                &human,
            )?;
            return Err(CliError::new(
                exit::NOT_FOUND,
                format!("no addon is named `{needle}`"),
            ));
        }
        if matches.len() > 1 {
            return Err(CliError::new(
                exit::AMBIGUOUS,
                format!(
                    "`{needle}` matches {} addons: {}",
                    matches.len(),
                    matches.join(", ")
                ),
            ));
        }
        self.ensure_online("cli changelog")?;
        let key = matches.into_iter().next().unwrap();
        let st = store.addons.get(&key).cloned().unwrap();
        let prov = reg.get(st.provider);
        let meta = st.cached_remote.clone().ok_or_else(|| {
            CliError::new(
                exit::ERROR,
                format!(
                    "`{}` has no cached metadata; run `cli check` online first",
                    st.name
                ),
            )
        })?;
        let sel = FileSelect {
            channel: st.channel,
            ..sel.clone()
        };
        let file = prov
            .pick(&meta, &sel)
            .or_else(|| meta.files.first().cloned());
        let text = match file {
            Some(f) => match prov.changelog(ctx, &meta, &f).await {
                Ok(Some(t)) => t,
                Ok(None) => "No changelog provided by the source.".into(),
                Err(e) => return Err(CliError::from(format!("changelog: {e}"))),
            },
            None => "No file available.".into(),
        };
        self.emit(
            "changelog",
            json!({"name": st.name, "key": key, "text": text}),
            &[text],
        )
    }

    fn cmd_flags(&mut self, args: &[String]) -> Result<(), CliError> {
        let filter = args.get(1).map(|s| s.to_lowercase());
        let rows: Vec<(&String, &addons_forever_core::config::AddonOverride)> = self
            .cfg
            .addons
            .iter()
            .filter(|(k, o)| {
                filter.as_ref().is_none_or(|f| {
                    k.to_lowercase().contains(f)
                        || o.name
                            .as_deref()
                            .unwrap_or_default()
                            .to_lowercase()
                            .contains(f)
                })
            })
            .collect();
        let rows_json: Vec<Value> = rows
            .iter()
            .map(|(k, o)| {
                json!({
                    "key": k,
                    "provider": o.provider.map(|p| p.as_str()),
                    "external_id": o.external_id,
                    "name": o.name,
                    "folders": o.folders,
                    "channel": o.channel.map(|c| c.as_str()),
                    "ignored": o.ignored.unwrap_or(false),
                    "pinned": o.pinned,
                    "installed_version": o.installed_version,
                    "installed_file_id": o.installed_file_id,
                })
            })
            .collect();
        let human: Vec<String> = rows
            .iter()
            .map(|(k, o)| {
                format!(
                    "{:<22} name:{:<24} pinned:{} ignored:{} chan:{} installed:{} folders:{}",
                    truncate(k, 22),
                    truncate(o.name.as_deref().unwrap_or("-"), 24),
                    o.pinned,
                    o.ignored.unwrap_or(false),
                    o.channel.map(|c| c.as_str()).unwrap_or("-"),
                    o.installed_version.as_deref().unwrap_or("-"),
                    o.folders.join(","),
                )
            })
            .collect();
        let human = if human.is_empty() {
            vec!["no persisted addon intent".into()]
        } else {
            human
        };
        self.emit("flags", json!({"flags": rows_json}), &human)
    }

    fn cmd_export(&mut self, store: &StateStore, args: &[String]) -> Result<(), CliError> {
        let path = args.get(1);
        if path.is_none() && !self.json {
            return Err(usage(
                "usage: cli export <file.json> (or `export --json` for stdout)",
            ));
        }
        let mut addons: Vec<crate::worker::ExportEntry> = store
            .addons
            .values()
            .map(|a| crate::worker::ExportEntry {
                provider: a.provider.as_str().to_string(),
                external_id: a.external_id.clone(),
                name: a.name.clone(),
                auto_update: a.auto_update,
                channel: a.channel.as_str().to_string(),
            })
            .collect();
        addons.sort_by_key(|a| a.name.to_lowercase());
        let manifest = crate::worker::ExportManifest {
            format: crate::worker::EXPORT_FORMAT.to_string(),
            version: 1,
            exported_at: chrono::Local::now().to_rfc3339(),
            addons,
        };
        let n = manifest.addons.len();
        if let Some(path) = path {
            std::fs::write(
                path,
                serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
        }
        if self.json {
            // manifest on stdout (machine-readable export)
            let mut v = serde_json::to_value(&manifest).map_err(|e| e.to_string())?;
            let obj = v
                .as_object_mut()
                .ok_or_else(|| CliError::from("manifest is not an object"))?;
            obj.insert("ok".into(), json!(true));
            obj.insert("command".into(), json!("export"));
            obj.insert("count".into(), json!(n));
            obj.insert("path".into(), path.map(|p| json!(p)).unwrap_or(Value::Null));
            let _ = writeln!(self.out, "{v}");
            return Ok(());
        }
        self.line(&format!("exported {n} addon(s) to {}", path.unwrap()));
        Ok(())
    }

    async fn cmd_import(
        &mut self,
        ctx: &AppCtx,
        reg: &Registry,
        sel: &FileSelect,
        addons_dir: &Path,
        store: &mut StateStore,
        args: &[String],
    ) -> Result<(), CliError> {
        let path = args
            .get(1)
            .ok_or_else(|| usage("usage: cli import <file.json>"))?;
        self.ensure_online("cli import")?;
        let raw = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        let manifest: crate::worker::ExportManifest =
            serde_json::from_str(&raw).map_err(|e| e.to_string())?;
        if manifest.format != crate::worker::EXPORT_FORMAT {
            return Err(usage("not an addons-forever export file"));
        }
        if manifest.version > 1 {
            return Err(usage(format!(
                "unsupported manifest version {} (this build reads version 1)",
                manifest.version
            )));
        }
        let n = manifest.addons.len();
        let mut ok = 0usize;
        for e in manifest.addons {
            let Some(provider) = ProviderKind::from_key(&e.provider) else {
                self.warn(&format!(
                    "skip `{}`: unknown provider `{}`",
                    e.name, e.provider
                ));
                continue;
            };
            let key = AddonState::key(provider, &e.external_id);
            let r: Result<(), String> = async {
                let prov = reg.get(provider);
                let metas = prov
                    .meta(ctx, std::slice::from_ref(&e.external_id))
                    .await
                    .map_err(|e| e.to_string())?;
                let meta = metas
                    .into_iter()
                    .next()
                    .ok_or("provider returned no data")?;
                // AF-20: pick the artifact under the imported entry's channel
                let sel_e = match Channel::from_key(&e.channel) {
                    Some(ch) => FileSelect {
                        channel: ch,
                        ..sel.clone()
                    },
                    None => sel.clone(),
                };
                let file = prov
                    .pick(&meta, &sel_e)
                    .ok_or("no compatible file for this client/channel")?;
                let owned = store.folder_owners();
                let outcome = addons_forever_core::engine::install::install(
                    ctx,
                    addons_dir,
                    &meta,
                    &file,
                    &owned,
                    &key,
                    &mut |_| {},
                )
                .await
                .map_err(|e| e.to_string())?;
                let mut st = store
                    .addons
                    .get(&key)
                    .cloned()
                    .unwrap_or_else(|| AddonState {
                        key: key.clone(),
                        provider,
                        external_id: e.external_id.clone(),
                        name: meta.name.clone(),
                        site_url: meta.site_url.clone(),
                        repo_url: meta.repo_url.clone(),
                        icon_url: meta.icon_url.clone(),
                        folders: vec![],
                        fingerprints: vec![],
                        installed_version: None,
                        installed_file_id: None,
                        size_bytes: 0,
                        channel: self.cfg.updates.channel,
                        auto_update: false,
                        ignored: false,
                        manual: provider == ProviderKind::Zip,
                        cached_remote: None,
                        cached_at: None,
                        last_checked: None,
                        provider_data: serde_json::Value::Null,
                        pending_update: None,
                    });
                st.installed_file_id = Some(file.file_id.clone());
                st.installed_version = outcome.version;
                st.folders = outcome.folders;
                st.size_bytes = outcome.size_bytes;
                st.cached_remote = Some(meta);
                // AF-UX3a spec 3: imported addons follow the global
                // auto-update switch, not the manifest's per-addon flag.
                st.auto_update = self.cfg.updates.auto_update;
                if let Some(ch) = Channel::from_key(&e.channel) {
                    st.channel = ch;
                }
                store.upsert(st);
                Ok(())
            }
            .await;
            match r {
                Ok(()) => {
                    ok += 1;
                    self.line(&format!("installed {} (from {})", e.name, e.provider));
                }
                Err(msg) => self.warn(&format!("import `{}` failed: {msg}", e.name)),
            }
        }
        persist_flags(self.data_dir, store)?;
        self.line(&format!("import done: {ok}/{n} addon(s) installed"));
        // AF-21 + AF-P3-a: partial import failure exits 5 (was 1)
        if ok < n {
            return Err(CliError::new(
                exit::PARTIAL,
                format!("{} of {n} entries failed", n - ok),
            ));
        }
        Ok(())
    }

    fn selfupdate_repo(&self) -> Result<String, CliError> {
        self.cfg
            .app
            .update_repo
            .clone()
            .map(|r| r.trim().to_string())
            .filter(|r| !r.is_empty())
            .ok_or_else(|| {
                CliError::new(
                    exit::USAGE,
                    "set `update_repo = owner/repo` under [app] in addons-forever.ini (GitHub Releases)",
                )
            })
    }

    async fn cmd_selfupdate(&mut self, ctx: &AppCtx, args: &[String]) -> Result<(), CliError> {
        // AF-P3-a: the bare command is deprecated in favor of check/apply.
        let sub = args.get(1).map(|s| s.as_str()).unwrap_or("check");
        if args.get(1).is_none() {
            self.warn("warning: bare `selfupdate` is deprecated; use `selfupdate check` (report) or `selfupdate apply` (swap)");
        }
        match sub {
            "check" => {
                self.ensure_online("cli selfupdate check")?;
                let repo = self.selfupdate_repo()?;
                let info = crate::selfupdate::release_info(ctx, &repo)
                    .await
                    .map_err(|e| e.to_string())?;
                let current = env!("CARGO_PKG_VERSION");
                let update_available =
                    addons_forever_core::util::version_is_newer(&info.version, current);
                let latest = if update_available {
                    info.version.clone()
                } else {
                    current.to_string()
                };
                let human = if update_available {
                    vec![
                        format!("current {current}; latest {}", info.version),
                        "an update is available: run `cli selfupdate apply`".into(),
                    ]
                } else {
                    vec![format!("current {current}; latest {current} (up to date)")]
                };
                self.emit(
                    "selfupdate check",
                    json!({"current": current, "latest": latest, "update_available": update_available}),
                    &human,
                )
            }
            "apply" => {
                self.ensure_online("cli selfupdate apply")?;
                let repo = self.selfupdate_repo()?;
                // AF-IMP-1: run() keeps the SHA256 asset-digest verification.
                let msg = crate::selfupdate::run(&repo).map_err(|e| e.to_string())?;
                self.emit("selfupdate apply", json!({"message": msg}), &[msg])
            }
            other => Err(usage(format!(
                "unknown selfupdate subcommand `{other}` (check|apply)"
            ))),
        }
    }
}

fn usage(msg: impl Into<String>) -> CliError {
    CliError::new(exit::USAGE, msg)
}

/// Cheap similarity for "did you mean": same first 3 chars.
fn starts_similar(a: &str, b: &str) -> bool {
    a.chars().take(3).eq(b.chars().take(3)) && a.len() >= 3 && b.len() >= 3
}

/// Parse a CLI install target (shares URL shapes with the GUI box).
pub async fn parse_target(
    ctx: &AppCtx,
    raw: &str,
) -> Result<(ProviderKind, String, String), String> {
    crate::worker::parse_install_url_pub(ctx, raw).await
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let cut: String = s.chars().take(n - 1).collect();
        format!("{cut}…")
    }
}

/// Windows release builds are built with the windows subsystem (no console);
/// attach the parent console so CLI output is visible.
fn attach_console() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
        unsafe {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

// -------------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    struct Env {
        dir: tempfile::TempDir,
        data: PathBuf,
        addons: PathBuf,
    }

    /// Fresh data dir + AddOns dir; caller builds the config.
    fn env() -> Env {
        let dir = tempfile::tempdir().expect("tempdir");
        let data = dir.path().join("data");
        let addons = dir.path().join("AddOns");
        std::fs::create_dir_all(&data).expect("data dir");
        std::fs::create_dir_all(&addons).expect("addons dir");
        Env { dir, data, addons }
    }

    fn cfg(e: &Env) -> Arc<AppConfig> {
        let mut c = AppConfig::default();
        c.app.addons_dir = Some(e.addons.display().to_string());
        c.network.offline = true; // the offline gate: zero requests, no socket
        Arc::new(c)
    }

    /// Run the CLI with captured stdout/stderr; returns (exit, out, err).
    fn cli(e: &Env, cfg: Arc<AppConfig>, args: &[&str]) -> (i32, String, String) {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let code = run_with_io(&owned, e.data.clone(), cfg, &mut out, &mut err);
        (
            code,
            String::from_utf8(out).expect("utf8 stdout"),
            String::from_utf8(err).expect("utf8 stderr"),
        )
    }

    /// Two folders with the same addon name => the ambiguity fixture.
    fn write_addon_folder(addons: &Path, folder: &str) {
        let f = addons.join(folder);
        std::fs::create_dir_all(&f).expect("addon folder");
        std::fs::write(f.join(format!("{folder}.toc")), b"## Interface: 16001\n").expect("toc");
    }

    fn seed_sections(cfg: &mut AppConfig, rows: &[(&str, &str)]) {
        for (key, name) in rows {
            let (prov, id) = key.split_once(':').expect("provider:id");
            let provider = ProviderKind::from_key(prov).expect("provider key");
            let o = addons_forever_core::config::AddonOverride {
                provider: Some(provider),
                external_id: Some(id.to_string()),
                name: Some(name.to_string()),
                folders: vec![format!("Folder-{name}")],
                ..Default::default()
            };
            cfg.addons.insert((*key).to_string(), o);
        }
    }

    fn json_of(out: &str) -> Value {
        serde_json::from_str(out.trim().lines().last().expect("one json line"))
            .expect("stdout is machine JSON")
    }

    #[test]
    fn scan_offline_lists_folders_and_json_has_documented_keys() {
        let e = env();
        write_addon_folder(&e.addons, "Bartender");
        write_addon_folder(&e.addons, "BuffFrame");
        let (code, out, _) = cli(&e, cfg(&e), &["scan"]);
        assert_eq!(code, exit::OK, "offline scan succeeds: {out}");
        assert!(out.contains("Bartender"), "human list: {out}");
        let (code, out, _) = cli(&e, cfg(&e), &["scan", "--json"]);
        assert_eq!(code, exit::OK);
        let v = json_of(&out);
        assert_eq!(v["ok"], json!(true));
        assert_eq!(v["command"], json!("scan"));
        for key in ["matched", "unmatched", "addon_count"] {
            assert!(v.get(key).is_some(), "scan json key `{key}`: {v}");
        }
        assert_eq!(v["addon_count"], json!(2));
        assert!(v["unmatched"].as_array().unwrap().len() == 2);
    }

    #[test]
    fn list_json_rows_have_documented_keys() {
        let e = env();
        write_addon_folder(&e.addons, "Bartender");
        let (code, out, _) = cli(&e, cfg(&e), &["list", "--json"]);
        assert_eq!(code, exit::OK);
        let v = json_of(&out);
        let rows = v["addons"].as_array().expect("addons array");
        assert_eq!(rows.len(), 1);
        for key in [
            "key",
            "name",
            "provider",
            "external_id",
            "installed_version",
            "size_bytes",
            "auto_update",
            "channel",
            "folders",
            "ignored",
            "pinned",
        ] {
            assert!(
                rows[0].get(key).is_some(),
                "list json key `{key}`: {rows:?}"
            );
        }
    }

    #[test]
    fn uninstall_requires_exact_match() {
        let e = env();
        write_addon_folder(&e.addons, "Bartender");
        let mut c = AppConfig::default();
        c.app.addons_dir = Some(e.addons.display().to_string());
        c.network.offline = true;
        seed_sections(&mut c, &[("curse:1", "Bartender")]);
        c.addons.get_mut("curse:1").expect("seeded").folders = vec!["Bartender".into()];
        // no substring/prefix matching: `Bart` is not a match (P3-11)
        let (code, out, _) = cli(&e, Arc::new(c.clone()), &["uninstall", "Bart", "--yes"]);
        assert_eq!(code, exit::NOT_FOUND, "prefix must not match: {out}");
        assert!(out.contains("did you mean"), "near names listed: {out}");
        // the exact (case-insensitive) name removes
        let (code, out, _) = cli(&e, Arc::new(c), &["uninstall", "bartender", "--yes"]);
        assert_eq!(code, exit::OK, "case-insensitive exact match: {out}");
    }

    #[test]
    fn uninstall_not_found_exits_3_with_suggestions() {
        let e = env();
        write_addon_folder(&e.addons, "Bartender");
        let (code, out, err) = cli(&e, cfg(&e), &["uninstall", "Bartenders"]);
        assert_eq!(code, exit::NOT_FOUND, "no exact match -> 3");
        assert!(out.contains("Bartender"), "did-you-mean list: {out}");
        assert!(err.contains("error:"), "stderr carries the error: {err}");
        // --json: the error object on stdout, the candidates before it
        let (code, out, _) = cli(&e, cfg(&e), &["uninstall", "Bartenders", "--json"]);
        assert_eq!(code, exit::NOT_FOUND);
        let lines: Vec<&str> = out.trim().lines().collect();
        let payload: Value = serde_json::from_str(lines[0]).expect("candidates object");
        assert!(payload["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c == "Bartender"));
        let err_obj: Value = serde_json::from_str(lines[1]).expect("error object");
        assert_eq!(err_obj["ok"], json!(false));
        assert_eq!(err_obj["code"], json!(3));
    }

    #[test]
    fn uninstall_ambiguity_exits_4_and_lists_matches() {
        let e = env();
        let mut c = AppConfig::default();
        c.app.addons_dir = Some(e.addons.display().to_string());
        c.network.offline = true;
        seed_sections(&mut c, &[("curse:10", "Dup Name"), ("hub:20", "Dup Name")]);
        c.addons.get_mut("curse:10").expect("seed").folders = vec!["DupA".into()];
        c.addons.get_mut("hub:20").expect("seed").folders = vec!["DupB".into()];
        std::fs::create_dir_all(e.addons.join("DupA")).unwrap();
        std::fs::create_dir_all(e.addons.join("DupB")).unwrap();
        let cfg = Arc::new(c);
        let (code, out, _) = cli(&e, cfg.clone(), &["uninstall", "Dup Name"]);
        assert_eq!(code, exit::AMBIGUOUS, ">1 exact matches -> 4");
        assert!(out.contains("curse:10"), "keys listed: {out}");
        assert!(out.contains("hub:20"), "keys listed: {out}");
        // --json lists the folders so a script can disambiguate
        let (code, out, _) = cli(&e, cfg, &["uninstall", "Dup Name", "--json"]);
        assert_eq!(code, exit::AMBIGUOUS);
        let v: Value = serde_json::from_str(out.trim().lines().next().expect("payload line"))
            .expect("payload json");
        let rows = v["matches"].as_array().expect("matches array");
        assert_eq!(rows.len(), 2);
        for r in rows {
            assert!(
                r.get("key").is_some() && r.get("folders").is_some(),
                "{r:?}"
            );
        }
    }

    #[test]
    fn uninstall_exact_removes_the_folder_and_persists() {
        let e = env();
        write_addon_folder(&e.addons, "RealAddon");
        let mut c = AppConfig::default();
        c.app.addons_dir = Some(e.addons.display().to_string());
        c.network.offline = true;
        seed_sections(&mut c, &[("curse:7", "RealAddon")]);
        // point the seeded row's folders at the folder on disk
        c.addons.get_mut("curse:7").expect("seeded").folders = vec!["RealAddon".into()];
        let (code, out, _) = cli(&e, Arc::new(c), &["uninstall", "RealAddon", "--yes"]);
        assert_eq!(code, exit::OK, "exact removal: {out}");
        assert!(
            !e.addons.join("RealAddon").exists(),
            "folder removed from disk"
        );
        // the ini intent row is gone (persist_flags rewrote it)
        let reloaded = AppConfig::load(&AppConfig::config_path(&e.data)).expect("reload");
        assert!(
            !reloaded.addons.contains_key("curse:7"),
            "section pruned: {:?}",
            reloaded.addons.keys().collect::<Vec<_>>()
        );
    }

    #[test]
    fn flags_shows_persisted_intent_rows() {
        let e = env();
        write_addon_folder(&e.addons, "Bartender");
        // scan persists the [addon ...] intent rows to the ini
        let (code, _, _) = cli(&e, cfg(&e), &["scan"]);
        assert_eq!(code, exit::OK);
        let ini = std::fs::read_to_string(AppConfig::config_path(&e.data)).expect("ini");
        assert!(
            ini.contains("[addon"),
            "scan persisted intent sections: {ini}"
        );
        // a fresh process reads them back: `flags` reflects the ini, round-tripped
        let stored = AppConfig::load(&AppConfig::config_path(&e.data)).expect("load");
        let (code, out, _) = cli(&e, Arc::new(stored.clone()), &["flags"]);
        assert_eq!(code, exit::OK);
        assert!(
            out.contains("Bartender"),
            "flags shows the persisted row: {out}"
        );
        // --json rows carry the documented keys
        let (code, out, _) = cli(&e, Arc::new(stored), &["flags", "--json"]);
        assert_eq!(code, exit::OK);
        let v = json_of(&out);
        let rows = v["flags"].as_array().expect("flags array");
        assert!(!rows.is_empty());
        for key in [
            "key",
            "provider",
            "name",
            "folders",
            "channel",
            "ignored",
            "pinned",
            "installed_version",
        ] {
            assert!(rows[0].get(key).is_some(), "flags json key `{key}`");
        }
    }

    #[test]
    fn network_commands_refuse_offline_with_code_2_zero_requests() {
        let e = env();
        write_addon_folder(&e.addons, "Bartender");
        // every network path refuses BEFORE touching a provider: exit 2,
        // and the refusal message states the zero-request guarantee.
        let cases: &[&[&str]] = &[
            &["search", "bags"],
            &["changelog", "Bartender"],
            &["selfupdate", "check"],
            &["selfupdate", "apply"],
        ];
        for args in cases {
            let (code, _, err) = cli(&e, cfg(&e), args);
            assert_eq!(code, exit::OFFLINE, "`{args:?}` must exit 2 offline: {err}");
            assert!(err.contains("offline"), "`{args:?}` names the gate: {err}");
            assert!(
                err.contains("zero requests"),
                "`{args:?}` asserts the zero-request boundary: {err}"
            );
        }
        // install and update (with pending work) gate the same way;
        // `install` gates before parsing the target:
        let (code, _, err) = cli(&e, cfg(&e), &["install", "owner/repo"]);
        assert_eq!(code, exit::OFFLINE, "install is a network path: {err}");
        // search --json: the error object carries the code
        let (code, out, _) = cli(&e, cfg(&e), &["search", "bags", "--json"]);
        assert_eq!(code, exit::OFFLINE);
        assert_eq!(json_of(&out)["code"], json!(2));
    }

    /// AF-IMP4 I-4 (AF-QA2 I-4) audit repro, end to end: a user appends a
    /// second `[network]` block with `offline = true` to the end of the ini
    /// (the natural hand-edit: you add, you do not go hunting). rust-ini keeps
    /// both `[network]` instances and `Ini::section()` returns the FIRST, so the
    /// appended privacy setting was silently dropped and `cli check` stayed
    /// ONLINE. The load must honour the last block, so every network command
    /// must hit the documented offline gate (exit 2, zero requests).
    #[test]
    fn appended_duplicate_network_section_enforces_the_offline_gate() {
        let e = env();
        write_addon_folder(&e.addons, "Bartender");
        let path = AppConfig::config_path(&e.data);
        std::fs::write(
            &path,
            format!(
                "[app]\naddons_dir = {}\nauto_detect = false\n\n[network]\noffline = false\n\n[network]\noffline = true\n",
                e.addons.display()
            ),
        )
        .expect("ini");
        // the config the real entry point would get from this file
        let cfg = Arc::new(AppConfig::load(&path).expect("load the duplicated ini"));
        assert!(
            cfg.network.offline,
            "the appended [network] block must win (privacy setting silently dropped)"
        );
        let (code, _, err) = cli(&e, cfg.clone(), &["search", "bags"]);
        assert_eq!(
            code,
            exit::OFFLINE,
            "the loaded config is offline, so `search` must refuse with 2: {err}"
        );
        assert!(err.contains("offline"), "names the gate: {err}");
        assert!(
            err.contains("zero requests"),
            "asserts the zero-request boundary: {err}"
        );
        let (code, out, _) = cli(&e, cfg, &["check", "--json"]);
        assert_eq!(code, exit::OK, "cache-only check works offline: {out}");
        assert_eq!(json_of(&out)["offline"], json!(true), "the json says so");
    }

    #[test]
    fn check_offline_is_cache_only_and_exit_zero() {
        let e = env();
        write_addon_folder(&e.addons, "Bartender");
        let (code, out, _) = cli(&e, cfg(&e), &["check"]);
        assert_eq!(
            code,
            exit::OK,
            "the cache-only check path stays working: {out}"
        );
        assert!(out.contains("offline"), "human text says cache-only: {out}");
        let (code, out, _) = cli(&e, cfg(&e), &["check", "--json"]);
        assert_eq!(code, exit::OK);
        let v = json_of(&out);
        assert_eq!(v["offline"], json!(true));
        for key in ["updates", "update_count", "failed"] {
            assert!(v.get(key).is_some(), "check json key `{key}`");
        }
    }

    #[test]
    fn update_filter_not_found_exits_3() {
        let e = env();
        write_addon_folder(&e.addons, "Bartender");
        let (code, out, _) = cli(&e, cfg(&e), &["update", "zzbogu"]);
        assert_eq!(code, exit::NOT_FOUND, "filter matches nothing -> 3: {out}");
    }

    #[test]
    fn update_no_updates_offline_exits_zero_with_notice() {
        let e = env();
        write_addon_folder(&e.addons, "Bartender");
        let (code, out, err) = cli(&e, cfg(&e), &["update"]);
        assert_eq!(code, exit::OK, "nothing pending: {out}");
        assert!(out.contains("up to date"));
        assert!(err.contains("offline"), "cache-only notice: {err}");
    }

    #[test]
    fn export_writes_file_and_json_manifest_to_stdout() {
        let e = env();
        write_addon_folder(&e.addons, "Bartender");
        let out_file = e.dir.path().join("export.json");
        let (code, out, _) = cli(&e, cfg(&e), &["export", &out_file.display().to_string()]);
        assert_eq!(code, exit::OK, "export to file: {out}");
        let raw = std::fs::read_to_string(&out_file).expect("export file");
        let manifest: Value = serde_json::from_str(&raw).expect("manifest json");
        assert_eq!(manifest["format"], json!(crate::worker::EXPORT_FORMAT));
        // --json: the manifest itself on stdout, file write optional
        let (code, out, _) = cli(&e, cfg(&e), &["export", "--json"]);
        assert_eq!(code, exit::OK, "json export to stdout needs no file");
        let v = json_of(&out);
        assert_eq!(v["ok"], json!(true));
        assert_eq!(v["command"], json!("export"));
        assert_eq!(v["count"], json!(1));
        assert!(v["addons"].as_array().unwrap()[0]
            .get("external_id")
            .is_some());
    }

    #[test]
    fn usage_errors_exit_6() {
        let e = env();
        for args in [
            &["bogus-command"][..],
            &["set-path"][..],
            &["set-flavor", "bogus"][..],
            &["offline"][..],
            &["import"][..],
            &["export"][..],
            &["selfupdate", "bogus"][..],
            &["search"][..],
            &["uninstall"][..],
            &["changelog"][..],
        ] {
            let (code, _, _) = cli(&e, cfg(&e), args);
            assert_eq!(code, exit::USAGE, "`{args:?}` is a usage error");
        }
    }

    #[test]
    fn help_lists_every_command_flag_and_exit_code() {
        let e = env();
        let (code, out, _) = cli(&e, cfg(&e), &["help"]);
        assert_eq!(code, exit::OK);
        for needle in [
            "scan",
            "list",
            "check",
            "update",
            "install",
            "uninstall",
            "search",
            "changelog",
            "flags",
            "export",
            "import",
            "set-path",
            "set-flavor",
            "set-version",
            "offline",
            "selfupdate check",
            "selfupdate apply",
            "--json",
            "--yes",
            "--data-dir",
            "--version",
            "--help",
        ] {
            assert!(out.contains(needle), "help mentions `{needle}`");
        }
        for line in [
            "0  ok",
            "2  offline gate",
            "3  not found",
            "4  ambiguity",
            "5  partial failure",
            "6  usage error",
        ] {
            assert!(
                out.contains(line),
                "help carries the exit-code table (`{line}`)"
            );
        }
    }

    #[test]
    fn bare_selfupdate_is_deprecated_alias_for_check() {
        let e = env();
        let (code, _, err) = cli(&e, cfg(&e), &["selfupdate"]);
        assert_eq!(code, exit::OFFLINE, "bare selfupdate gates like check");
        assert!(
            err.contains("deprecated") && err.contains("selfupdate check"),
            "deprecation warning on stderr: {err}"
        );
    }

    #[test]
    fn selfupdate_check_without_repo_exits_6_after_the_gate() {
        let e = env();
        let mut c = AppConfig::default();
        c.app.addons_dir = Some(e.addons.display().to_string());
        c.app.update_repo = None;
        c.network.offline = false; // online config, repo not set
        let (code, _, err) = cli(&e, Arc::new(c), &["selfupdate", "check"]);
        assert_eq!(
            code,
            exit::USAGE,
            "a missing repo is a setup/usage error: {err}"
        );
        assert!(err.contains("update_repo"));
    }

    #[test]
    fn json_error_object_shape() {
        let e = env();
        let (code, out, err) = cli(&e, cfg(&e), &["bogus-cmd", "--json"]);
        assert_eq!(code, exit::USAGE);
        let v = json_of(&out);
        assert_eq!(v["ok"], json!(false));
        assert_eq!(v["code"], json!(6));
        assert_eq!(v["command"], json!("bogus-cmd"));
        assert!(v["error"].is_string());
        assert!(
            err.starts_with("error:"),
            "human error line on stderr: {err}"
        );
    }

    #[test]
    fn scan_json_is_ansi_free_snake_case_machine_stable() {
        let e = env();
        write_addon_folder(&e.addons, "Bartender");
        let (_, out, _) = cli(&e, cfg(&e), &["scan", "--json"]);
        assert!(!out.contains('\x1b'), "no ANSI in machine output");
        let v = json_of(&out);
        // snake_case key convention (P3-11)
        assert!(v.get("addon_count").is_some());
        // two runs produce byte-identical JSON (stable)
        let (_, out2, _) = cli(&e, cfg(&e), &["scan", "--json"]);
        assert_eq!(out, out2, "machine output is stable across runs");
    }

    #[test]
    fn set_commands_and_data_dir_wiring() {
        let e = env();
        // set-path persists into the ini used by later commands
        let dir = e.addons.display().to_string();
        let (code, out, _) = cli(&e, cfg(&e), &["set-path", &dir]);
        assert_eq!(code, exit::OK, "{out}");
        let reloaded = AppConfig::load(&AppConfig::config_path(&e.data)).expect("reload");
        assert_eq!(reloaded.app.addons_dir.as_deref(), Some(dir.as_str()));
        // offline toggle
        let (code, _, _) = cli(&e, cfg(&e), &["offline", "off"]);
        assert_eq!(code, exit::OK);
        // --data-dir flag handling lives in the binary frame (main.rs): a
        // `--data-dir` value after `cli` reaches the data-dir resolution.
        assert!(usage_text().contains("--data-dir <dir>"));
    }
}
