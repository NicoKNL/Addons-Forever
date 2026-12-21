//! Configuration: a plain `.ini` file living next to the executable.
//! Everything the app needs to run is here; no registry, no app-data dirs.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ini::Ini;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::flavor::Flavor;
use crate::types::Channel;
use crate::types::ProviderKind;

/// Public, community-shared CurseForge API key (the one shipped in open-source
/// managers). Fully overridable in `[network] curse_api_key` — the app never
/// requires any key to run.
pub const DEFAULT_CURSE_API_KEY: &str =
    "$2a$10$bL4bIL5pUWqfcO7KQtnMReakwtfHbNKh6v1uTpKlzhwoueEJQnPnm";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[derive(Default)]
pub struct AppConfig {
    pub app: AppSection,
    pub updates: UpdatesSection,
    pub network: NetworkSection,
    pub ui: UiSection,
    /// Per-addon overrides, keyed `provider:external_id`.
    pub addons: BTreeMap<String, AddonOverride>,
    /// AF-PERF Phase 2: remembered per-folder source bindings (Hub name-search
    /// results). Bounded by [`AppConfig::MAX_HINTS`]; keyed by folder name.
    pub hints: BTreeMap<String, FolderHint>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSection {
    /// Explicit AddOns directory (wins over auto-detection).
    pub addons_dir: Option<String>,
    /// Auto-detect the WoW install (Windows: registry-less well-known paths).
    pub auto_detect: bool,
    pub flavor: Flavor,
    /// Client version, e.g. "1.60.1". None = derive from the game's .toc data / default.
    pub game_version: Option<String>,
    /// GitHub `owner/repo` that hosts app releases (self-update), None = default.
    pub update_repo: Option<String>,
    /// Install app updates automatically when a check finds one.
    /// Off by default: updates are announced, and installed on user action.
    pub self_update: bool,
}

/// Default app-release repository (where the GitHub releases live).
pub const DEFAULT_UPDATE_REPO: &str = "Yoremto/Addons-Forever";

impl Default for AppSection {
    fn default() -> Self {
        AppSection {
            addons_dir: None,
            auto_detect: true,
            flavor: Flavor::default(),
            game_version: None,
            update_repo: Some(DEFAULT_UPDATE_REPO.to_string()),
            self_update: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdatesSection {
    /// Automatic updates enabled globally. Off by default — updates are checked
    /// and *announced* on a timer; installing them is opt-in per addon (`Auto`).
    pub auto_update: bool,
    /// Check for updates on app start.
    pub check_on_startup: bool,
    /// Recheck interval for the auto-update loop, minutes.
    pub interval_minutes: u32,
    /// Global default channel.
    pub channel: Channel,
    /// Keep one `.bak` copy of replaced addon folders.
    pub keep_backups: bool,
    /// AF-PERF Phase 2: freshness window for a background (startup / periodic)
    /// update check. An addon whose `last_checked` is inside this window is not
    /// re-fetched: a repeated startup on an unchanged install approaches
    /// `O(providers)` requests, not `O(addons)`. An explicit user Check /
    /// CheckKeys always bypasses it. Default 720 minutes (12 hours).
    pub check_ttl_minutes: u32,
}

/// Documented default for `[updates] check_ttl_minutes`.
pub const DEFAULT_CHECK_TTL_MINUTES: u32 = 720;

impl Default for UpdatesSection {
    fn default() -> Self {
        UpdatesSection {
            auto_update: false,
            check_on_startup: true,
            interval_minutes: 360,
            channel: Channel::Stable,
            keep_backups: true,
            check_ttl_minutes: DEFAULT_CHECK_TTL_MINUTES,
        }
    }
}

/// AF-PERF Phase 2: a remembered provider binding for one AddOns folder, so
/// a Hub per-folder name search resolves once and repeats nothing on the next
/// startup. Portable-ini-only (`[hint <folder>]` sections), round-trip tested,
/// and bounded (`AppConfig::MAX_HINTS`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderHint {
    pub provider: ProviderKind,
    pub external_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkSection {
    pub curse_api_key: String,
    /// Optional GitHub token: raises API limits, sent only to api.github.com.
    pub github_token: String,
    /// Reserved Wago key. There is no Wago provider module yet, so nothing
    /// is sent anywhere with it; if a provider lands, it goes only to
    /// addons.wago.io (allowlisted).
    pub wago_api_key: String,
    /// Never touch the network (browse cached state only).
    pub offline: bool,
    /// AF124 (Project-Icons): fetch real provider project artwork over the
    /// image-only network path (media.forgecdn.net / storage.tukui.org /
    /// hub.wowup.io/img). ON by default; an explicit false opts out, and
    /// Offline mode always wins. Local declared artwork always works without it.
    pub load_project_icons: bool,
}

impl Default for NetworkSection {
    fn default() -> Self {
        NetworkSection {
            curse_api_key: DEFAULT_CURSE_API_KEY.to_string(),
            github_token: String::new(),
            wago_api_key: String::new(),
            offline: false,
            load_project_icons: true,
        }
    }
}

/// Color theme: follow the OS appearance, or force one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    System,
    Dark,
    Light,
}

impl Theme {
    pub const ALL: [Theme; 3] = [Theme::System, Theme::Dark, Theme::Light];

    pub fn as_str(self) -> &'static str {
        match self {
            Theme::System => "system",
            Theme::Dark => "dark",
            Theme::Light => "light",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Theme::System => "Follow system",
            Theme::Dark => "Dark",
            Theme::Light => "Light",
        }
    }

    pub fn parse(s: &str) -> Option<Theme> {
        match s.trim().to_ascii_lowercase().as_str() {
            "system" | "auto" => Some(Theme::System),
            "dark" => Some(Theme::Dark),
            "light" => Some(Theme::Light),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiSection {
    pub theme: Theme,
    /// UI scale multiplier applied on top of the OS DPI scaling (0.5 .. 2.5).
    pub scale: f32,
    pub minimize_to_tray: bool,
    pub scan_on_start: bool,
    pub window_w: f32,
    pub window_h: f32,
    /// AF-P3-b spec 7: the addons table sort (column index 0..=4, direction;
    /// true = ascending). Persisted so the sort survives a restart.
    pub sort_col: usize,
    pub sort_dir: bool,
    /// AF-P3-b spec 7: the Discover table sort, its own keys, same semantics.
    pub discover_sort_col: usize,
    pub discover_sort_dir: bool,
    /// AF-UI2-C3 (AFUI-12 / UX P1-3): the one-time auto-update migration
    /// consent banner was dismissed ("Got it"). The banner never flips the
    /// setting; this key only remembers that the user SAW the migration.
    pub auto_update_consent: bool,
    /// AF-UI2-C3 (AFUI-17 / F-04): the table density. "auto" (never
    /// resolved), "comfortable", "compact" - the GUI derives it from the
    /// window width and the autosave writes the resolved value (the
    /// startup hint before the first frame).
    pub density: String,
}

/// AF-P3-b spec 7: the addons table has 5 sortable columns (the Auto and
/// Actions columns are not sortable); Discover has 5 as well.
pub const UI_SORT_COL_MAX: usize = 4;

impl Default for UiSection {
    fn default() -> Self {
        UiSection {
            theme: Theme::System,
            scale: 1.0,
            minimize_to_tray: false,
            scan_on_start: true,
            window_w: 1080.0,
            window_h: 680.0,
            // the table defaults the GUI ships with: name A-Z ascending
            sort_col: 0,
            sort_dir: true,
            // Discover defaults: most downloads first
            discover_sort_col: 3,
            discover_sort_dir: false,
            density: "auto".to_string(),
            auto_update_consent: false,
        }
    }
}

/// AF-UX3a: result of collapsing legacy per-addon `auto_update` flags into the
/// global `[updates] auto_update` setting on ini load. The flags are read (user
/// data is not lost: it decides the global value) and cleared in memory, so the
/// next save writes no per-addon auto flags at all.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AutoUpdateMigration {
    /// Count of `[addon ...]` sections that carried an `auto_update` flag.
    pub flags_found: usize,
    /// The global setting after the collapse (`true` iff any flag was on).
    pub global_on: bool,
    /// AF-IMP4 I-4: every section name that appears MORE THAN ONCE in the ini
    /// (sorted, deduped), e.g. `"network"`, `"addon curse:2382"`, `"hint Bag"`.
    /// Empty when the file has no duplicate section. The loader makes a later
    /// block of the same name win key-by-key, so the setting the user appended
    /// is honoured; the name is reported so the caller can say so out loud
    /// (a duplicated section is almost always an accident worth fixing).
    pub duplicate_sections: Vec<String>,
}

impl AutoUpdateMigration {
    /// AF-IMP4 I-4: the report carries two independent facts (the legacy
    /// flag collapse and duplicate sections), so the loader reports it when
    /// EITHER is present.
    pub fn is_noop(&self) -> bool {
        self.flags_found == 0 && self.duplicate_sections.is_empty()
    }
}

/// `[addon <provider>:<external_id>]` sections — user-defined source pinning.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AddonOverride {
    pub provider: Option<ProviderKind>,
    pub external_id: Option<String>,
    pub name: Option<String>,
    pub folders: Vec<String>,
    pub channel: Option<Channel>,
    /// AF-UX3a: per-addon auto-update is retired. The field is kept to READ
    /// legacy ini files (the value collapses into `[updates] auto_update`);
    /// `to_ini_text` never writes it and the loader clears it on read.
    pub auto_update: Option<bool>,
    pub ignored: Option<bool>,
    /// AF-12: the user explicitly chose this source (source override, zip
    /// URL). Pins re-attach by folder on every scan, survive restarts, and
    /// outrank automatic provider detection.
    pub pinned: bool,
    /// AF-12: identity (file id) of what is installed, so "same file" is
    /// known across restarts.
    pub installed_file_id: Option<String>,
    /// Version string of the last installed file. Persisted so the app shows
    /// its installed addons (with versions) before any scan runs.
    #[serde(default)]
    pub installed_version: Option<String>,
}

impl AddonOverride {
    /// AF-PR2A-1: a `zip:local:<folder>` section is the persisted form of a
    /// local pseudo-addon (a folder no provider has claimed), NOT a user pin.
    /// The AF-PERF local stage commits every folder as a pseudo-addon before
    /// enrichment, so these sections exist transiently on every fresh startup;
    /// treating one as a pin rebinds the provider claim back onto the
    /// source-less row and the install is never adopted.
    pub fn is_local_pseudo(&self) -> bool {
        self.provider == Some(ProviderKind::Zip)
            && self
                .external_id
                .as_deref()
                .is_some_and(|e| e.starts_with("local:"))
    }
}

impl AppConfig {
    pub fn config_path(dir: &Path) -> PathBuf {
        dir.join("addons-forever.ini")
    }

    /// AF-PERF Phase 2: upper bound on `[hint <folder>]` sections kept in the
    /// ini, so the cache stays small and portable. Beyond it the oldest
    /// (alphabetically last, since the map is a BTreeMap) are dropped on save.
    pub const MAX_HINTS: usize = 4000;

    /// Load, creating a default file on first run. Missing sections fall back to
    /// defaults; a corrupt file is an error (so the user notices).
    pub fn load(path: &Path) -> Result<Self> {
        Ok(Self::load_with_report(path)?.0)
    }

    /// AF-UX3a: load, and report the per-addon `auto_update` -> global
    /// migration when the file carried legacy flags. A file with no flags
    /// leaves `[updates] auto_update` untouched and reports `None`.
    ///
    /// AF-IMP4 I-4: a section name written twice is a real thing users do
    /// (append a `[network] offline = true` block to the end of the file), and
    /// rust-ini's `Ini::section()` reads only the FIRST instance, so the
    /// appended setting used to be silently ignored. `[app]`, `[updates]`,
    /// `[network]` and `[ui]` are now read through a last-section-wins,
    /// key-level merge, every duplicated name is logged with `tracing::warn!`,
    /// and the names ride along in
    /// `AutoUpdateMigration::duplicate_sections` for the GUI log tab. A
    /// duplicate key inside ONE section instance keeps rust-ini's
    /// first-occurrence-wins; duplicated `[addon]`/`[hint]` sections keep
    /// last-wins REPLACING (each is a whole record).
    pub fn load_with_report(path: &Path) -> Result<(Self, Option<AutoUpdateMigration>)> {
        if !path.exists() {
            let cfg = AppConfig::default();
            cfg.save(path)?;
            return Ok((cfg, None));
        }
        // Parse with `\` kept raw. With escape processing (the rust-ini
        // default) a Windows value like `C:\World of Warcraft\Interface\AddOns`
        // collapses to `C:World of WarcraftInterfaceAddOns`, silently losing
        // the configured path. load_from_file_* also strips a UTF-8 BOM.
        let ini = Ini::load_from_file_noescape(path)
            .map_err(|e| Error::Config(format!("{}: {e}", path.display())))?;
        cfg_from_ini_with_report(&ini)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let text = self.to_ini_text();
        crate::util::write_atomic(path, text.as_bytes())
    }

    pub fn to_ini_text(&self) -> String {
        let mut s = String::new();
        s.push_str("# addons-forever settings — portable, plain text. Safe to edit.\n\n");
        s.push_str("[app]\n");
        kv(&mut s, "flavor", self.app.flavor.as_str());
        kv_opt(&mut s, "addons_dir", self.app.addons_dir.as_deref());
        kv_bool(&mut s, "auto_detect", self.app.auto_detect);
        kv_opt(&mut s, "game_version", self.app.game_version.as_deref());
        kv_opt(&mut s, "update_repo", self.app.update_repo.as_deref());
        kv_bool(&mut s, "self_update", self.app.self_update);
        s.push('\n');
        s.push_str("[updates]\n");
        kv_bool(&mut s, "auto_update", self.updates.auto_update);
        kv_bool(&mut s, "check_on_startup", self.updates.check_on_startup);
        kv(
            &mut s,
            "interval_minutes",
            &self.updates.interval_minutes.to_string(),
        );
        kv(
            &mut s,
            "check_ttl_minutes",
            &self.updates.check_ttl_minutes.to_string(),
        );
        kv(&mut s, "channel", self.updates.channel.as_str());
        kv_bool(&mut s, "keep_backups", self.updates.keep_backups);
        s.push('\n');
        s.push_str("[network]\n");
        kv(&mut s, "curse_api_key", &self.network.curse_api_key);
        kv(&mut s, "github_token", &self.network.github_token);
        kv(&mut s, "wago_api_key", &self.network.wago_api_key);
        kv_bool(&mut s, "offline", self.network.offline);
        kv_bool(
            &mut s,
            "load_project_icons",
            self.network.load_project_icons,
        );
        s.push('\n');
        s.push_str("[ui]\n");
        kv(&mut s, "theme", self.ui.theme.as_str());
        kv(&mut s, "scale", &self.ui.scale.to_string());
        kv_bool(&mut s, "minimize_to_tray", self.ui.minimize_to_tray);
        kv_bool(&mut s, "scan_on_start", self.ui.scan_on_start);
        kv(&mut s, "window_w", &self.ui.window_w.to_string());
        kv(&mut s, "window_h", &self.ui.window_h.to_string());
        // AF-P3-b spec 7: table sort persistence (the GUI writes on header click).
        kv(&mut s, "sort_col", &self.ui.sort_col.to_string());
        kv_bool(&mut s, "sort_dir", self.ui.sort_dir);
        // AF-UI2-C3 (AFUI-17): the resolved table density
        kv(&mut s, "density", &self.ui.density);
        // AF-UI2-C3 (AFUI-12): the migration-consent dismissal
        kv_bool(&mut s, "auto_update_consent", self.ui.auto_update_consent);
        kv(
            &mut s,
            "discover_sort_col",
            &self.ui.discover_sort_col.to_string(),
        );
        kv_bool(&mut s, "discover_sort_dir", self.ui.discover_sort_dir);
        s.push('\n');
        for (key, o) in &self.addons {
            s.push_str(&format!("[addon {key}]\n"));
            if let Some(p) = o.provider {
                kv(&mut s, "provider", p.as_str());
            }
            kv_opt(&mut s, "external_id", o.external_id.as_deref());
            kv_opt(&mut s, "name", o.name.as_deref());
            if !o.folders.is_empty() {
                kv(&mut s, "folders", &o.folders.join(";"));
            }
            kv_opt(&mut s, "channel", o.channel.map(|c| c.as_str()));
            // AF-UX3a: per-addon auto flags are no longer written; the global
            // `[updates] auto_update` is the single switch.
            kv_bool_opt(&mut s, "ignored", o.ignored);
            if o.pinned {
                kv(&mut s, "pinned", "true");
            }
            kv_opt(&mut s, "installed_file_id", o.installed_file_id.as_deref());
            kv_opt(&mut s, "installed_version", o.installed_version.as_deref());
            s.push('\n');
        }
        // AF-PERF Phase 2: bounded per-folder source hints (Hub name-search
        // results). Written after `[addon]`; a section name with no space in
        // the `hint` prefix is a folder name (may contain spaces / colons).
        for (folder, h) in self.hints.iter().take(Self::MAX_HINTS) {
            s.push_str(&format!("[hint {folder}]\n"));
            kv(&mut s, "provider", h.provider.as_str());
            kv(&mut s, "external_id", &h.external_id);
            s.push('\n');
        }
        s
    }

    /// Effective AddOns directory. An explicit path wins outright: the app
    /// never silently substitutes an auto-detected installation for a
    /// configured one (a stale row must not end up mutating a different
    /// AddOns folder). Auto-detection runs only when no path is set.
    pub fn addons_dir(&self) -> Option<PathBuf> {
        if let Some(p) = self
            .app
            .addons_dir
            .as_deref()
            .filter(|p| !p.trim().is_empty())
        {
            return Some(PathBuf::from(p));
        }
        if self.app.auto_detect {
            return autodetect_addons_dir(self.app.flavor);
        }
        None
    }

    pub fn curse_key_header(&self) -> (String, String) {
        ("x-api-key".into(), self.network.curse_api_key.clone())
    }

    pub fn user_agent(&self, app_version: &str) -> String {
        format!("addons-forever/{app_version}")
    }
}

fn kv(s: &mut String, k: &str, v: &str) {
    s.push_str(&format!("{k} = {v}\n"));
}
fn kv_opt(s: &mut String, k: &str, v: Option<&str>) {
    if let Some(v) = v {
        kv(s, k, v);
    }
}
fn kv_bool(s: &mut String, k: &str, v: bool) {
    kv(s, k, if v { "true" } else { "false" });
}
fn kv_bool_opt(s: &mut String, k: &str, v: Option<bool>) {
    if let Some(v) = v {
        kv_bool(s, k, v);
    }
}

/// AF-IMP4 I-4: one section name's merged key view (see [`merged_sections`]).
/// Mirrors the `rust_ini::Properties::get` shape the section readers use.
#[derive(Debug, Default)]
struct MergedSection(BTreeMap<String, String>);

impl MergedSection {
    fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).map(String::as_str)
    }
}

/// AF-IMP4 I-4 (AF-QA2): the LAST-section-wins, key-level-merged view of a
/// parsed ini, plus the sorted list of section names that appear more than
/// once.
///
/// Why: rust-ini stores duplicate `[section]` blocks as SEPARATE instances of
/// the same key in a `ListOrderedMultimap`, and `Ini::section(Some(name))`
/// returns only the FIRST instance. A user who appends
///
/// ```ini
/// [network]
/// offline = true
/// ```
///
/// to the end of the file (the natural hand-edit: you add, you do not go
/// hunting for the existing block) was silently ignored — a privacy setting
/// that does not take effect. So the fixed sections are read through this
/// merged view:
///
/// * **Last section wins per key**: instances are merged in document order,
///   so a key set by a later block of the same name overrides the earlier one.
/// * **Key-level merge, not replacement**: a key ONLY an earlier block carries
///   is preserved. Nothing the user wrote is dropped.
/// * **Duplicate key inside ONE section instance**: the FIRST occurrence wins,
///   exactly rust-ini's own `get()` behavior — unchanged, and why the merge
///   takes each instance's own first-wins map.
///
/// Dynamic `[addon <id>]` / `[hint <folder>]` sections are NOT read through
/// the merged view: each carries a whole record, so the existing
/// last-wins-REPLACING loop over `ini.iter()` is kept. Their names are still
/// reported as duplicates. The unnamed (general) section is skipped: no
/// reader consumes it.
fn merged_sections(ini: &Ini) -> (BTreeMap<String, MergedSection>, Vec<String>) {
    let mut merged: BTreeMap<String, MergedSection> = BTreeMap::new();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for (name, props) in ini.iter() {
        let Some(name) = name else { continue };
        *counts.entry(name.to_string()).or_insert(0) += 1;
        // one instance on its own: first occurrence of a key wins (rust-ini get())
        let mut instance: BTreeMap<String, String> = BTreeMap::new();
        for (k, v) in props.iter() {
            instance
                .entry(k.to_string())
                .or_insert_with(|| v.to_string());
        }
        // merge into the accumulator: the later instance overwrites per key
        let acc = merged.entry(name.to_string()).or_default();
        for (k, v) in instance {
            acc.0.insert(k, v);
        }
    }
    let duplicates = counts
        .into_iter()
        .filter(|(_, n)| *n > 1)
        .map(|(name, _)| name)
        .collect();
    (merged, duplicates)
}

#[cfg(test)]
fn cfg_from_ini(ini: &Ini) -> Result<AppConfig> {
    Ok(cfg_from_ini_with_report(ini)?.0)
}

/// AF-UX3a: parse, then collapse any legacy per-addon `auto_update` flags into
/// the global `[updates] auto_update`: the global ends up ON iff any flag was
/// ON (all flags off => global off; the flags own the semantic on read). The
/// per-addon values are cleared from the in-memory config, so the next save
/// strips them from the file; every other key is untouched. An ini with no
/// per-addon flags leaves the global as written and reports `None`.
///
/// AF-IMP4 I-4: `[app]`, `[updates]`, `[network]` and `[ui]` are read through
/// the last-section-wins, key-level merged view ([`merged_sections`]), and
/// every duplicated section name (fixed, `[addon <id>]` and `[hint <folder>]`
/// alike) is logged with `tracing::warn!` and named in
/// `AutoUpdateMigration::duplicate_sections`. The report is `Some` when there
/// is a legacy flag collapse OR at least one duplicated section.
///
/// Duplicate `[addon <id>]` / `[hint <folder>]` sections keep last-wins
/// REPLACING (each carries a whole record), and a duplicate key inside ONE
/// section instance keeps rust-ini's first-occurrence-wins.
fn cfg_from_ini_with_report(ini: &Ini) -> Result<(AppConfig, Option<AutoUpdateMigration>)> {
    let mut cfg = AppConfig::default();
    // AF-IMP4 I-4: the fixed sections are read through the merged view, so a
    // second `[app]`/`[updates]`/`[network]`/`[ui]` block overrides the first
    // key by key instead of being ignored (see `merged_sections`).
    let (merged, duplicate_sections) = merged_sections(ini);
    for name in &duplicate_sections {
        tracing::warn!(
            section = %name,
            "config: duplicated [section] block: the LAST block of the name wins key-by-key; \
             merge your ini so each section appears once"
        );
    }
    if let Some(s) = merged.get("app") {
        if let Some(v) = s.get("flavor").and_then(Flavor::parse) {
            cfg.app.flavor = v;
        }
        cfg.app.addons_dir = s.get("addons_dir").map(str::to_string);
        if let Some(v) = s.get("auto_detect") {
            cfg.app.auto_detect = parse_bool(v, cfg.app.auto_detect);
        }
        cfg.app.game_version = s.get("game_version").map(str::to_string);
        cfg.app.update_repo = s.get("update_repo").map(str::to_string);
        cfg.app.self_update = s
            .get("self_update")
            .map(|v| parse_bool(v, false))
            .unwrap_or(cfg.app.self_update);
    }
    if let Some(s) = merged.get("updates") {
        cfg.updates.auto_update = s
            .get("auto_update")
            .map(|v| parse_bool(v, true))
            .unwrap_or(cfg.updates.auto_update);
        cfg.updates.check_on_startup = s
            .get("check_on_startup")
            .map(|v| parse_bool(v, true))
            .unwrap_or(cfg.updates.check_on_startup);
        if let Some(v) = s
            .get("interval_minutes")
            .and_then(|v| v.trim().parse::<u32>().ok())
        {
            cfg.updates.interval_minutes = v.clamp(5, 7 * 24 * 60);
        }
        if let Some(v) = s
            .get("check_ttl_minutes")
            .and_then(|v| v.trim().parse::<u32>().ok())
        {
            // 0 disables the freshness window (every background check refetches)
            cfg.updates.check_ttl_minutes = v.min(60 * 24 * 30);
        }
        if let Some(v) = s.get("channel").and_then(Channel::parse) {
            cfg.updates.channel = v;
        }
        cfg.updates.keep_backups = s
            .get("keep_backups")
            .map(|v| parse_bool(v, true))
            .unwrap_or(cfg.updates.keep_backups);
    }
    if let Some(s) = merged.get("network") {
        if let Some(v) = s.get("curse_api_key").filter(|v| !v.trim().is_empty()) {
            cfg.network.curse_api_key = v.to_string();
        }
        cfg.network.github_token = s.get("github_token").unwrap_or("").to_string();
        cfg.network.wago_api_key = s.get("wago_api_key").unwrap_or("").to_string();
        cfg.network.offline = s
            .get("offline")
            .map(|v| parse_bool(v, false))
            .unwrap_or(false);
        cfg.network.load_project_icons = s
            .get("load_project_icons")
            .map(|v| parse_bool(v, cfg.network.load_project_icons))
            .unwrap_or(cfg.network.load_project_icons);
    }
    if let Some(s) = merged.get("ui") {
        if let Some(v) = s.get("theme").and_then(Theme::parse) {
            cfg.ui.theme = v;
        }
        if let Some(v) = s.get("scale").and_then(|v| v.trim().parse::<f32>().ok()) {
            cfg.ui.scale = v.clamp(0.5, 2.5);
        }
        cfg.ui.minimize_to_tray = s
            .get("minimize_to_tray")
            .map(|v| parse_bool(v, false))
            .unwrap_or(false);
        cfg.ui.scan_on_start = s
            .get("scan_on_start")
            .map(|v| parse_bool(v, true))
            .unwrap_or(true);
        if let Some(v) = s.get("window_w").and_then(|v| v.trim().parse::<f32>().ok()) {
            cfg.ui.window_w = v.clamp(600.0, 8000.0);
        }
        if let Some(v) = s.get("window_h").and_then(|v| v.trim().parse::<f32>().ok()) {
            cfg.ui.window_h = v.clamp(400.0, 8000.0);
        }
        // AF-P3-b spec 7: persisted table sort. Absent keys leave the shipped
        // defaults untouched; out-of-range columns clamp to a sortable column.
        if let Some(v) = s
            .get("sort_col")
            .and_then(|v| v.trim().parse::<usize>().ok())
        {
            cfg.ui.sort_col = v.min(UI_SORT_COL_MAX);
        }
        cfg.ui.sort_dir = s
            .get("sort_dir")
            .map(|v| parse_bool(v, true))
            .unwrap_or(true);
        if let Some(v) = s
            .get("discover_sort_col")
            .and_then(|v| v.trim().parse::<usize>().ok())
        {
            cfg.ui.discover_sort_col = v.min(UI_SORT_COL_MAX);
        }
        cfg.ui.discover_sort_dir = s
            .get("discover_sort_dir")
            .map(|v| parse_bool(v, false))
            .unwrap_or(false);
        // AF-UI2-C3 (AFUI-12): the persisted consent dismissal
        cfg.ui.auto_update_consent = s
            .get("auto_update_consent")
            .map(|v| parse_bool(v, false))
            .unwrap_or(false);
        // AF-UI2-C3 (AFUI-17): the persisted density (validated; any
        // other value is the shipped default, like the sort clamps)
        if let Some(v) = s.get("density").map(|v| v.trim().to_lowercase()) {
            if matches!(v.as_str(), "auto" | "comfortable" | "compact") {
                cfg.ui.density = v;
            }
        }
    }
    for (name, s) in ini.iter() {
        // AF-PERF Phase 2: [hint <folder>] = a remembered per-folder source.
        if let Some(folder) = name
            .filter(|n| n.starts_with("hint "))
            .map(|n| &n["hint ".len()..])
        {
            let folder = folder.to_string();
            if folder.trim().is_empty() {
                continue;
            }
            let Some(provider) = s.get("provider").and_then(ProviderKind::parse) else {
                continue;
            };
            let Some(external_id) = s
                .get("external_id")
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
            else {
                continue;
            };
            cfg.hints.insert(
                folder,
                FolderHint {
                    provider,
                    external_id,
                },
            );
            continue;
        }
        let Some(rest) = name.filter(|n| n.starts_with("addon ")) else {
            continue;
        };
        let key = rest["addon ".len()..].to_string();
        let (provider, external_id) = match key.split_once(':') {
            Some((p, id)) => (ProviderKind::parse(p), id.to_string()),
            None => (None, key.clone()),
        };
        let mut o = AddonOverride {
            provider,
            external_id: Some(external_id),
            ..Default::default()
        };
        if let Some(v) = s.get("provider").and_then(ProviderKind::parse) {
            o.provider = Some(v);
        }
        if let Some(v) = s.get("external_id") {
            o.external_id = Some(v.to_string());
        }
        o.name = s.get("name").map(str::to_string);
        if let Some(v) = s.get("folders") {
            o.folders = v
                .split(';')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
        }
        o.channel = s.get("channel").and_then(Channel::parse);
        o.auto_update = s.get("auto_update").map(|v| parse_bool(v, true));
        o.ignored = s.get("ignored").map(|v| parse_bool(v, false));
        o.pinned = s
            .get("pinned")
            .map(|v| parse_bool(v, false))
            .unwrap_or(false);
        o.installed_file_id = s
            .get("installed_file_id")
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        o.installed_version = s
            .get("installed_version")
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        cfg.addons.insert(key, o);
    }
    let mut migration = collapse_per_addon_auto_flags(&mut cfg);
    if !duplicate_sections.is_empty() {
        // The report carries the duplicate names even when no legacy flag
        // collapse happened, so the GUI can log them (worker.rs).
        let rep = migration.get_or_insert_with(|| AutoUpdateMigration {
            global_on: cfg.updates.auto_update,
            ..Default::default()
        });
        rep.duplicate_sections = duplicate_sections;
    }
    Ok((cfg, migration.filter(|r| !r.is_noop())))
}

fn collapse_per_addon_auto_flags(cfg: &mut AppConfig) -> Option<AutoUpdateMigration> {
    let flags: Vec<bool> = cfg.addons.values().filter_map(|o| o.auto_update).collect();
    if flags.is_empty() {
        return None;
    }
    let global = flags.iter().any(|v| *v);
    cfg.updates.auto_update = global;
    for o in cfg.addons.values_mut() {
        o.auto_update = None;
    }
    Some(AutoUpdateMigration {
        flags_found: flags.len(),
        global_on: global,
        ..Default::default()
    })
}

fn parse_bool(v: &str, default: bool) -> bool {
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => true,
        "0" | "false" | "no" | "off" => false,
        _ => default,
    }
}

/// Example AddOns path shown as placeholder text, per OS.
pub fn addons_dir_example() -> &'static str {
    if cfg!(windows) {
        r"C:\Program Files (x86)\World of Warcraft\_forever_\Interface\AddOns"
    } else if cfg!(target_os = "macos") {
        "~/Library/Application Support/World of Warcraft/_forever_/Interface/AddOns"
    } else {
        "~/.wine/drive_c/Program Files (x86)/World of Warcraft/_forever_/Interface/AddOns"
    }
}

/// Scan the standard installation locations for the flavor's AddOns dir.
pub fn autodetect_addons_dir(flavor: Flavor) -> Option<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    #[cfg(windows)]
    {
        let program_files = std::env::var("ProgramFiles(x86)")
            .or_else(|_| std::env::var("ProgramFiles"))
            .map(PathBuf::from)
            .ok();
        if let Some(pf) = program_files {
            roots.push(pf.join("World of Warcraft"));
        }
        if let Some(drive) = std::env::var("SystemDrive").ok() {
            roots.push(PathBuf::from(format!(
                "{drive}\\Program Files (x86)\\World of Warcraft"
            )));
            roots.push(PathBuf::from(format!("{drive}\\Games\\World of Warcraft")));
        }
    }
    #[cfg(not(windows))]
    {
        let home = dirs::home_dir();
        let mut bases: Vec<PathBuf> = Vec::new();
        // macOS: the Battle.net-managed client keeps its game data under
        // Application Support; classic installs sit in /Applications.
        if let Some(h) = &home {
            bases.push(h.join("Library/Application Support/World of Warcraft"));
        }
        bases.push(PathBuf::from(
            "/Library/Application Support/World of Warcraft",
        ));
        bases.push(PathBuf::from("/Applications/World of Warcraft"));
        bases.push(PathBuf::from("/Applications/WoW"));
        if let Some(h) = &home {
            bases.push(h.join("World of Warcraft"));
            bases.push(h.join("Applications/World of Warcraft"));
            bases.push(h.join("games"));
            bases.push(h.join("Games"));
            bases.push(h.join(".wine/drive_c/Program Files (x86)"));
            bases.push(h.join(".wine/drive_c/Program Files"));
            // CrossOver / Code Weavers Cask containers (common on macOS).
            bases.push(
                h.join("Library/Application Support/com.codeweavers.CrossOver/containers")
                    .join("cx_root/drive_c/Program Files (x86)"),
            );
            bases.push(
                h.join("Library/Application Support/com.codeweavers.CrossOver/containers")
                    .join("WoW/drive_c/Program Files (x86)"),
            );
            bases.push(h.join("Applications/CrossOver/World of Warcraft"));
        }
        for base in bases {
            let joined = base.join("World of Warcraft");
            // entries ending in "World of Warcraft" are already the root
            if base
                .file_name()
                .map(|n| n == "World of Warcraft")
                .unwrap_or(false)
            {
                roots.push(base);
            } else {
                roots.push(joined);
            }
        }
    }
    for root in roots {
        let addons = match flavor.edition_dir() {
            Some(ed) => root.join(ed).join("Interface").join("AddOns"),
            None => root.join("_retail_").join("Interface").join("AddOns"),
        };
        if addons.is_dir() {
            return Some(addons);
        }
        // flat layout (some installs): root/Interface/AddOns
        let flat = root.join("Interface").join("AddOns");
        if flat.is_dir() && flavor.edition_dir().is_none() {
            return Some(flat);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_roundtrip_and_fallback() {
        for t in Theme::ALL {
            let mut cfg = AppConfig::default();
            cfg.ui.theme = t;
            let ini = Ini::load_from_str(&cfg.to_ini_text()).unwrap();
            assert_eq!(cfg_from_ini(&ini).unwrap().ui.theme, t);
        }
        let ini = Ini::load_from_str("[ui]\ntheme = purple\n").unwrap();
        assert_eq!(cfg_from_ini(&ini).unwrap().ui.theme, Theme::System);
        let ini = Ini::load_from_str("[ui]\ntheme = Light\n").unwrap();
        assert_eq!(cfg_from_ini(&ini).unwrap().ui.theme, Theme::Light);
    }

    #[test]
    fn ini_roundtrip() {
        let mut cfg = AppConfig::default();
        cfg.app.addons_dir = Some("C:/Games/WoW/_forever_/Interface/AddOns".into());
        cfg.updates.channel = Channel::Beta;
        cfg.network.github_token = "ghp_x".into();
        cfg.addons.insert(
            "github:BigWigsMods/BigWigs".into(),
            AddonOverride {
                provider: Some(ProviderKind::GitHub),
                external_id: Some("BigWigsMods/BigWigs".into()),
                folders: vec!["BigWigs".into(), "BigWigs_Core".into()],
                // AF-UX3a: per-addon auto flags are read-only legacy data;
                // a config to save never carries one (the loader collapses it)
                auto_update: None,
                pinned: true,
                installed_file_id: Some("release-42".into()),
                ..Default::default()
            },
        );
        let text = cfg.to_ini_text();
        let ini = Ini::load_from_str_noescape(&text).unwrap();
        let back = cfg_from_ini(&ini).unwrap();
        assert_eq!(cfg, back);

        // update repo ships a default; auto-install is off by default
        assert_eq!(
            AppConfig::default().app.update_repo.as_deref(),
            Some(DEFAULT_UPDATE_REPO)
        );
        assert!(!AppConfig::default().app.self_update);
        let mut cfg2 = AppConfig::default();
        cfg2.app.self_update = true;
        let ini2 = Ini::load_from_str_noescape(&cfg2.to_ini_text()).unwrap();
        assert!(cfg_from_ini(&ini2).unwrap().app.self_update);
    }

    #[test]
    fn load_project_icons_defaults_on_and_round_trips() {
        // Missing and invalid values use the default-on policy. An explicit
        // false remains an opt-out, and the last section value wins.
        let ini = Ini::load_from_str("[network]\ncurse_api_key = k\n").unwrap();
        assert!(cfg_from_ini(&ini).unwrap().network.load_project_icons);
        let ini = Ini::load_from_str("[network]\nload_project_icons = invalid\n").unwrap();
        assert!(cfg_from_ini(&ini).unwrap().network.load_project_icons);
        let mut cfg = AppConfig::default();
        assert!(cfg.network.load_project_icons);
        cfg.network.load_project_icons = false;
        let text = cfg.to_ini_text();
        assert!(text.contains("load_project_icons = false"), "{text}");
        let back = cfg_from_ini(&Ini::load_from_str_noescape(&text).unwrap()).unwrap();
        assert!(!back.network.load_project_icons);
        cfg.network.load_project_icons = true;
        let text = cfg.to_ini_text();
        assert!(text.contains("load_project_icons = true"), "{text}");
        let back = cfg_from_ini(&Ini::load_from_str_noescape(&text).unwrap()).unwrap();
        assert!(back.network.load_project_icons);
        let ini = Ini::load_from_str(
            "[network]\nload_project_icons = false\n[network]\nload_project_icons = true\n",
        )
        .unwrap();
        assert!(cfg_from_ini(&ini).unwrap().network.load_project_icons);
        let ini = Ini::load_from_str(
            "[network]\nload_project_icons = true\n[network]\nload_project_icons = false\n",
        )
        .unwrap();
        assert!(!cfg_from_ini(&ini).unwrap().network.load_project_icons);
    }

    /// AF-PERF Phase 2: the new `[updates] check_ttl_minutes` key round-trips,
    /// has the documented default, and clamps an out-of-range value.
    #[test]
    fn check_ttl_minutes_roundtrip_and_default() {
        assert_eq!(
            AppConfig::default().updates.check_ttl_minutes,
            DEFAULT_CHECK_TTL_MINUTES
        );
        let mut cfg = AppConfig::default();
        cfg.updates.check_ttl_minutes = 90;
        let ini = Ini::load_from_str_noescape(&cfg.to_ini_text()).unwrap();
        assert_eq!(cfg_from_ini(&ini).unwrap().updates.check_ttl_minutes, 90);
        // a custom value round-trips through the file, not just in memory
        let dir = std::env::temp_dir().join(format!("fa-cfg-ttl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = AppConfig::config_path(&dir);
        cfg.save(&p).unwrap();
        assert_eq!(AppConfig::load(&p).unwrap().updates.check_ttl_minutes, 90);
        // an explicit 0 disables the window and survives
        let ini0 = Ini::load_from_str("[updates]\ncheck_ttl_minutes = 0\n").unwrap();
        assert_eq!(cfg_from_ini(&ini0).unwrap().updates.check_ttl_minutes, 0);
        // a huge value clamps to the 30-day ceiling
        let ini_big = Ini::load_from_str("[updates]\ncheck_ttl_minutes = 99999999\n").unwrap();
        assert_eq!(
            cfg_from_ini(&ini_big).unwrap().updates.check_ttl_minutes,
            60 * 24 * 30
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// AF-P3-b spec 7: the `[ui]` table-sort keys round-trip (save -> reload ->
    /// same values), an old ini without the keys loads unchanged (shipped
    /// defaults), and out-of-range columns clamp to a sortable column.
    #[test]
    fn ui_sort_keys_roundtrip_with_defaults_when_absent() {
        // defaults: addons table name-ascending, Discover downloads-descending
        let d = AppConfig::default().ui;
        assert_eq!((d.sort_col, d.sort_dir), (0, true));
        assert_eq!((d.discover_sort_col, d.discover_sort_dir), (3, false));

        let mut cfg = AppConfig::default();
        cfg.ui.sort_col = 4;
        cfg.ui.sort_dir = false;
        cfg.ui.discover_sort_col = 1;
        cfg.ui.discover_sort_dir = true;
        let ini = Ini::load_from_str_noescape(&cfg.to_ini_text()).unwrap();
        let back = cfg_from_ini(&ini).unwrap();
        assert_eq!(back.ui, cfg.ui, "sort round-trips through the ini text");

        // file round-trip
        let dir = std::env::temp_dir().join(format!("fa-cfg-sort-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = AppConfig::config_path(&dir);
        cfg.save(&p).unwrap();
        assert_eq!(AppConfig::load(&p).unwrap().ui, cfg.ui);
        std::fs::remove_dir_all(&dir).unwrap();

        // an ini WITHOUT the keys (every file written before this feature)
        // loads the shipped defaults
        let ini = Ini::load_from_str("[ui]\ntheme = dark\nscale = 1.25\n").unwrap();
        let old = cfg_from_ini(&ini).unwrap();
        assert_eq!(old.ui.theme, Theme::Dark, "the unchanged keys still parse");
        assert_eq!(old.ui.sort_col, d.sort_col);
        assert_eq!(old.ui.sort_dir, d.sort_dir);
        assert_eq!(old.ui.discover_sort_col, d.discover_sort_col);
        assert_eq!(old.ui.discover_sort_dir, d.discover_sort_dir);

        // out-of-range columns clamp to the last sortable column
        let ini = Ini::load_from_str("[ui]\nsort_col = 42\ndiscover_sort_col = 9\n").unwrap();
        let c = cfg_from_ini(&ini).unwrap();
        assert_eq!(c.ui.sort_col, UI_SORT_COL_MAX);
        assert_eq!(c.ui.discover_sort_col, UI_SORT_COL_MAX);
        // a garbage value is ignored (the shipped default stands), never panics
        let ini = Ini::load_from_str("[ui]\nsort_col = abc\nsort_dir = yes\n").unwrap();
        let c = cfg_from_ini(&ini).unwrap();
        assert_eq!(c.ui.sort_col, d.sort_col);
        assert!(c.ui.sort_dir);
    }

    /// AF-PERF Phase 2: bounded `[hint <folder>]` sections round-trip, keep a
    /// folder name with spaces and a colon, and stay ini-only (no extra file).
    #[test]
    fn hint_sections_roundtrip_and_are_bounded() {
        let mut cfg = AppConfig::default();
        cfg.hints.insert(
            "Details".into(),
            FolderHint {
                provider: ProviderKind::WowUpHub,
                external_id: "42".into(),
            },
        );
        cfg.hints.insert(
            "Foo Bar:Baz".into(),
            FolderHint {
                provider: ProviderKind::Curse,
                external_id: "2382".into(),
            },
        );
        let ini = Ini::load_from_str_noescape(&cfg.to_ini_text()).unwrap();
        let back = cfg_from_ini(&ini).unwrap();
        assert_eq!(cfg.hints, back.hints, "hints round-trip exactly");
        assert_eq!(back.hints["Details"].external_id, "42");
        assert_eq!(back.hints["Foo Bar:Baz"].provider, ProviderKind::Curse);

        // bounded: a save never writes more than MAX_HINTS sections
        let mut big = AppConfig::default();
        for i in 0..(AppConfig::MAX_HINTS + 500) {
            big.hints.insert(
                format!("F{i:05}"),
                FolderHint {
                    provider: ProviderKind::WowUpHub,
                    external_id: i.to_string(),
                },
            );
        }
        let text = big.to_ini_text();
        let n = text.matches("\n[hint ").count() + usize::from(text.starts_with("[hint "));
        assert_eq!(n, AppConfig::MAX_HINTS, "hints are capped on save");
    }

    #[test]
    fn load_creates_default_file() {
        let dir = std::env::temp_dir().join(format!("fa-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = AppConfig::config_path(&dir);
        let _ = std::fs::remove_file(&p);
        let cfg = AppConfig::load(&p).unwrap();
        assert!(p.exists());
        assert_eq!(cfg.app.flavor, Flavor::Forever);
        assert!(cfg.network.load_project_icons);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    const LEGACY_INI: &str = "\
[app]
flavor = forever
addons_dir = C:/Games/WoW/_forever_/Interface/AddOns
auto_detect = false

[updates]
auto_update = false
check_on_startup = true
interval_minutes = 360
channel = stable
keep_backups = true

[network]
curse_api_key = k
github_token = ghp_x
wago_api_key =
offline = false

[ui]
theme = dark
scale = 1
minimize_to_tray = false
scan_on_start = true
window_w = 1080
window_h = 680

[addon curse:2382]
provider = curse
external_id = 2382
name = BigWigs
folders = BigWigs;BigWigs_Core
channel = beta
auto_update = true
ignored = false
installed_file_id = 9299959
installed_version = 427.8

[addon github:BigWigsMods/BigWigs]
provider = github
external_id = BigWigsMods/BigWigs
name = BigWigs GitHub
auto_update = false
pinned = true
";

    fn dir_with_legacy_ini(tag: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("fa-cfg-mig-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = AppConfig::config_path(&dir);
        std::fs::write(&p, LEGACY_INI).unwrap();
        (dir, p)
    }

    #[test]
    fn legacy_config_without_icon_preference_defaults_on() {
        let ini = Ini::load_from_str(LEGACY_INI).unwrap();
        assert!(cfg_from_ini(&ini).unwrap().network.load_project_icons);
    }

    /// AF-UX3a spec 3: a legacy ini with per-addon auto flags loads, the
    /// global collapses to ON iff any flag was ON, and the flags are cleared.
    #[test]
    fn migration_collapses_flags_to_global_on() {
        let (dir, p) = dir_with_legacy_ini("on");
        let (cfg, mig) = AppConfig::load_with_report(&p).unwrap();
        let mig = mig.expect("legacy flags reported");
        assert_eq!(mig.flags_found, 2);
        assert!(mig.global_on);
        assert!(cfg.updates.auto_update, "any flag ON => global ON");
        assert_eq!(cfg.addons["curse:2382"].auto_update, None);
        assert_eq!(
            cfg.addons["github:BigWigsMods/BigWigs"].auto_update, None,
            "flags cleared on read, so the next save strips them"
        );
        // user data around the flags survives: no corruption
        assert_eq!(
            cfg.addons["curse:2382"].folders,
            vec!["BigWigs", "BigWigs_Core"]
        );
        assert_eq!(cfg.addons["curse:2382"].channel, Some(Channel::Beta));
        assert_eq!(
            cfg.addons["curse:2382"].installed_file_id.as_deref(),
            Some("9299959")
        );
        assert_eq!(cfg.network.github_token, "ghp_x");
        assert!(cfg.addons["github:BigWigsMods/BigWigs"].pinned);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn migration_collapses_flags_to_global_off() {
        let (dir, p) = dir_with_legacy_ini("off");
        std::fs::write(
            &p,
            LEGACY_INI.replace("auto_update = true", "auto_update = false"),
        )
        .unwrap();
        let (cfg, mig) = AppConfig::load_with_report(&p).unwrap();
        let mig = mig.expect("flags present");
        assert_eq!(mig.flags_found, 2);
        assert!(!mig.global_on);
        assert!(
            !cfg.updates.auto_update,
            "all flags OFF => global OFF (the flags own the value on read)"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// An ini without per-addon flags leaves the global setting untouched.
    #[test]
    fn migration_no_flags_leaves_global_untouched() {
        for (key, want) in [("none-on", true), ("none-off", false)] {
            let (dir, p) = dir_with_legacy_ini(key);
            std::fs::write(
                &p,
                format!(
                    "[updates]\nauto_update = {want}\n\n[addon curse:2382]\nprovider = curse\nexternal_id = 2382\nname = BigWigs\n"
                ),
            )
            .unwrap();
            let (cfg, mig) = AppConfig::load_with_report(&p).unwrap();
            assert!(mig.is_none(), "no flags => no migration report");
            assert_eq!(cfg.updates.auto_update, want);
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    /// A saved (migrated) file contains NO per-addon auto flags and every
    /// other key round-trips unchanged.
    #[test]
    fn migration_saved_file_strips_flags_and_roundtrips() {
        let (dir, p) = dir_with_legacy_ini("rt");
        let (cfg, mig) = AppConfig::load_with_report(&p).unwrap();
        assert!(mig.is_some());
        cfg.save(&p).unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        for section in text.split("[addon ").skip(1) {
            let body = section.split_once(']').map(|(_, b)| b).unwrap_or(section);
            assert!(
                !body.contains("auto_update"),
                "per-addon auto flag survived a save: {text}"
            );
        }
        // global persisted with the collapsed value
        assert!(
            text.contains("auto_update = true\n"),
            "global collapsed value not saved: {text}"
        );
        // roundtrip: second load is stable, and reports no migration
        let back = AppConfig::load_with_report(&p).unwrap();
        assert!(
            back.1.is_none(),
            "migration must be one-time (flags are gone)"
        );
        assert_eq!(cfg, back.0);
        // byte-stability modulo the removed per-addon auto lines: compare the
        // saved text against a re-render (save is the canonical serializer)
        assert_eq!(text, back.0.to_ini_text());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Regression: a Windows `addons_dir` must survive the ini roundtrip.
    /// rust-ini's default escape processing collapsed
    /// `C:\World of Warcraft\Interface\AddOns` to
    /// `C:World of WarcraftInterfaceAddOns`, so scans after a restart reported
    /// "no AddOns directory configured" (0.3.4 Windows bug report).
    #[test]
    fn load_windows_addons_dir_backslashes_and_bom() {
        let dir = std::env::temp_dir().join(format!("fa-cfg-win-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = AppConfig::config_path(&dir);
        let win_path = r"C:\World of Warcraft\Interface\AddOns";
        // UTF-8 BOM first: Notepad's "UTF-8" files carry one; load must cope.
        std::fs::write(
            &p,
            format!(
                "\u{feff}[app]\nflavor = forever\naddons_dir = {win_path}\nauto_detect = false\n"
            ),
        )
        .unwrap();
        let cfg = AppConfig::load(&p).unwrap();
        assert_eq!(cfg.app.addons_dir.as_deref(), Some(win_path));
        // fail-closed: the configured path is the effective dir even where
        // that path is not a directory (no silent auto-detect fallback)
        assert_eq!(cfg.addons_dir(), Some(std::path::PathBuf::from(win_path)));

        // full production roundtrip: save writes the path raw, load reads it back
        let mut cfg2 = AppConfig::default();
        cfg2.app.addons_dir = Some(win_path.into());
        cfg2.save(&p).unwrap();
        let cfg3 = AppConfig::load(&p).unwrap();
        assert_eq!(cfg3.app.addons_dir.as_deref(), Some(win_path));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// AF-IMP4 I-4 (AF-QA2): rust-ini keeps duplicate `[section]` blocks as
    /// separate instances and `Ini::section()` returns only the FIRST, so a
    /// privacy setting appended at the end of the ini (`[network] offline =
    /// true` under a second `[network]` heading) was silently ignored. The
    /// LAST block must win, key by key.
    #[test]
    fn duplicate_network_sections_last_wins() {
        let ini = Ini::load_from_str_noescape(
            "[network]\ncurse_api_key = first\noffline = false\n[network]\noffline = true\n",
        )
        .unwrap();
        let cfg = cfg_from_ini(&ini).unwrap();
        assert!(
            cfg.network.offline,
            "the appended [network] block sets offline = true; the load must honour it"
        );
        // key-level merge, not whole-section replacement: a key ONLY the first
        // block carries is preserved (nothing the user wrote is dropped).
        assert_eq!(cfg.network.curse_api_key, "first");
    }

    /// AF-IMP4 I-4: a duplicated section merges KEY BY KEY (keys present only
    /// in an earlier instance survive) and is NAMED by the load report, so the
    /// GUI can log it. Dynamic `[addon]` / `[hint]` duplicates keep
    /// last-wins-REPLACING and are named too.
    #[test]
    fn duplicate_sections_merge_keywise_and_warn() {
        let ini = Ini::load_from_str_noescape(
            "[ui]\nsort_col = 3\n[ui]\nsort_dir = false\n\
             [addon curse:1]\nname = First\n[addon curse:1]\nname = Second\n\
             [hint Bag]\nprovider = curse\nexternal_id = 9\n\
             [hint Bag]\nprovider = curse\nexternal_id = 9\n",
        )
        .unwrap();
        let (cfg, report) = cfg_from_ini_with_report(&ini).unwrap();
        assert_eq!(
            cfg.ui.sort_col, 3,
            "a key only the FIRST [ui] block carries survives the merge"
        );
        assert!(
            !cfg.ui.sort_dir,
            "the LATER [ui] block wins on the key it sets"
        );
        assert_eq!(
            cfg.addons
                .get("curse:1")
                .and_then(|o| o.name.as_deref())
                .map(str::to_string),
            Some("Second".to_string()),
            "dynamic [addon] sections keep last-wins REPLACING (unchanged behavior)"
        );
        assert_eq!(cfg.hints.len(), 1, "a duplicated [hint] is one hint");
        let rep = report.expect("a duplicated section is reported");
        assert_eq!(
            rep.duplicate_sections,
            vec![
                "addon curse:1".to_string(),
                "hint Bag".to_string(),
                "ui".to_string(),
            ],
            "every duplicated section name is named, sorted and deduped"
        );
        // a clean ini names nothing
        let clean = Ini::load_from_str_noescape("[ui]\nsort_col = 3\n").unwrap();
        let (_, rep) = cfg_from_ini_with_report(&clean).unwrap();
        assert!(
            rep.map(|r| r.duplicate_sections)
                .unwrap_or_default()
                .is_empty(),
            "no duplicates, no warning"
        );
    }

    /// A quoted path (common Windows ini habit) parses to the bare path when
    /// quote handling stays enabled and escapes stay off.
    #[test]
    fn load_quoted_addons_dir() {
        let dir = std::env::temp_dir().join(format!("fa-cfg-q-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = AppConfig::config_path(&dir);
        std::fs::write(
            &p,
            "[app]\naddons_dir = \"C:\\World of Warcraft\\Interface\\AddOns\"\nauto_detect = false\n",
        )
        .unwrap();
        let cfg = AppConfig::load(&p).unwrap();
        assert_eq!(
            cfg.app.addons_dir.as_deref(),
            Some(r"C:\World of Warcraft\Interface\AddOns")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

// AF-UI2-C3 (AFUI-17): the `[ui] density` key round-trips (save -> reload)
// and validates like the other `[ui]` keys.
#[cfg(test)]
mod af_ui2c3_density_config_tests {
    use super::*;

    #[test]
    fn density_round_trips_and_validates() {
        let mut cfg = AppConfig::default();
        assert_eq!(cfg.ui.density, "auto");
        cfg.ui.density = "compact".into();
        let text = cfg.to_ini_text();
        assert!(text.contains("density = compact"), "{text}");
        let ini = Ini::load_from_str(&text).unwrap();
        assert_eq!(cfg_from_ini(&ini).unwrap().ui.density, "compact");
        // an invalid value is the shipped default (never a crash, never a
        // silently-accepted typo)
        let ini = Ini::load_from_str("[ui]\ndensity = squished\n").unwrap();
        let cfg = cfg_from_ini(&ini).unwrap();
        assert_eq!(cfg.ui.density, "auto");
    }

    #[test]
    fn consent_round_trips() {
        // AF-UI2-C3 (AFUI-12): the dismissal persists in [ui]
        let mut cfg = AppConfig::default();
        assert!(!cfg.ui.auto_update_consent);
        cfg.ui.auto_update_consent = true;
        let text = cfg.to_ini_text();
        assert!(text.contains("auto_update_consent = true"), "{text}");
        let ini = Ini::load_from_str(&text).unwrap();
        assert!(cfg_from_ini(&ini).unwrap().ui.auto_update_consent);
    }
}
