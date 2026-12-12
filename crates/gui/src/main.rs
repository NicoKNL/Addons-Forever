#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]
//! addons-forever — portable WoW: Forever addon manager (egui GUI).

mod app;
mod cli;
mod icon;
mod rowstate;
mod selfupdate;
mod single;
mod tabs;
mod tray;
mod worker;

use std::sync::Arc;

use app::AppGui;

/// Top-level argument frame (AF-P3-a, P3-11): the `--version`/`-V`,
/// `--help`/`-h` and `--data-dir <dir>` flags are accepted before/around the
/// `cli` token; the `cli` token switches the binary to headless mode. Unknown
/// leading tokens are ignored (GUI startup behavior is unchanged).
struct TopFlags {
    help: bool,
    version: bool,
    data_dir: Option<std::path::PathBuf>,
    is_cli: bool,
    /// the `cli` subcommand + its args (global `--json`/`--yes` included; the
    /// CLI strips them itself)
    cli_args: Vec<String>,
}

fn parse_top_flags(args: &[String]) -> Result<TopFlags, String> {
    let mut t = TopFlags {
        help: false,
        version: false,
        data_dir: None,
        is_cli: false,
        cli_args: Vec::new(),
    };
    let mut it = args.iter().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--data-dir" => {
                let d = it.next().ok_or("--data-dir requires a directory")?;
                t.data_dir = Some(std::path::PathBuf::from(d));
            }
            // `--help` after `cli` is the CLI's own help subcommand
            "--help" | "-h" if !t.is_cli => t.help = true,
            "--version" | "-V" => t.version = true,
            "cli" if !t.is_cli => t.is_cli = true,
            _ => t.cli_args.push(a.clone()),
        }
    }
    Ok(t)
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    // AF-P3-a (P3-11): top-level flags, accepted before/around the `cli`
    // token. They never change GUI startup behavior when absent.
    let top = match parse_top_flags(&args) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(cli::exit::USAGE);
        }
    };
    if top.version {
        println!("addons-forever {}", env!("CARGO_PKG_VERSION"));
        std::process::exit(0);
    }
    if top.help {
        println!("{}", cli::usage_text());
        std::process::exit(0);
    }
    let is_cli = top.is_cli;
    let cli_args = top.cli_args;
    // `--data-dir` (flag) wins over ADDONS_FOREVER_DATA_DIR (env) (P3-11)
    let data_dir = addons_forever_core::util::data_dir_with_override(top.data_dir.as_deref())
        .expect("cannot determine app data directory");

    // config first: the instance lock is keyed to the AddOns installation
    let config_path = addons_forever_core::config::AppConfig::config_path(&data_dir);
    // AF-UX3a spec 3: the loader collapses legacy per-addon auto_update flags
    // into the global setting and reports the migration (recorded once).
    let mut cfg;
    let auto_update_migration;
    match addons_forever_core::config::AppConfig::load_with_report(&config_path) {
        Ok((c, mig)) => {
            cfg = c;
            auto_update_migration = mig;
        }
        Err(e) => {
            let msg = format!("Could not read {}:\n{e}", config_path.display());
            if is_cli {
                eprintln!("{msg}");
                std::process::exit(1);
            }
            fatal(&msg);
            return Ok(());
        }
    };
    addons_forever_core::store::StateStore::migrate_into_cfg(&data_dir, &mut cfg);
    let cfg = Arc::new(cfg);

    // AF-22: the lock covers CLI and GUI alike, keyed to the installation
    // being mutated, so no two writers race the same AddOns folder
    let _single = match single::SingleInstanceGuard::acquire(
        &data_dir,
        cfg.app.addons_dir.as_deref(),
    ) {
        Some(g) => g,
        None => {
            if is_cli {
                eprintln!("addons-forever is already running for this installation; close it (or the GUI) first");
                std::process::exit(1);
            }
            #[cfg(windows)]
            unsafe {
                use std::ffi::c_void;
                use windows_sys::Win32::UI::WindowsAndMessaging::{
                    MessageBoxW, MB_ICONINFORMATION, MB_OK,
                };
                let msg: Vec<u16> = "addons-forever is already running (check the system tray).\0"
                    .encode_utf16()
                    .collect();
                let title: Vec<u16> = "addons-forever\0".encode_utf16().collect();
                MessageBoxW(
                    std::ptr::null_mut() as *mut c_void,
                    msg.as_ptr(),
                    title.as_ptr(),
                    MB_OK | MB_ICONINFORMATION,
                );
            }
            #[cfg(not(windows))]
            eprintln!("addons-forever is already running");
            return Ok(());
        }
    };

    if is_cli {
        std::process::exit(cli::run(&cli_args, data_dir, cfg));
    }

    init_logging();
    tracing::info!(
        "addons-forever {} starting; data dir {}",
        env!("CARGO_PKG_VERSION"),
        data_dir.display()
    );

    let version: &'static str = env!("CARGO_PKG_VERSION");
    let handle = worker::spawn(
        cfg.clone(),
        data_dir.clone(),
        version,
        auto_update_migration,
    );

    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Addons Forever")
            .with_inner_size([cfg.ui.window_w, cfg.ui.window_h])
            .with_min_inner_size([820.0, 540.0])
            .with_icon(icon::window_icon()),
        // no persistence file: window size lives in the ini, zoom too
        persistence_path: None,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };

    eframe::run_native(
        "addons-forever",
        opts,
        Box::new(move |cc| {
            egui_extras::install_image_loaders(&cc.egui_ctx);
            setup_style(&cc.egui_ctx);
            Ok(Box::new(AppGui::new(cc, cfg, data_dir, handle, version)))
        }),
    )
}

/// Load the OS UI font (Segoe UI / SF / system sans) so text looks native and
/// glyph coverage is complete; falls back to egui's bundled fonts.
fn ui_font_data() -> Vec<egui::FontData> {
    let paths: &[&str] = if cfg!(windows) {
        &[
            "C:\\Windows\\Fonts\\segoeui.ttf",
            "C:\\Windows\\Fonts\\tahoma.ttf",
            "C:\\Windows\\Fonts\\arial.ttf",
        ]
    } else if cfg!(target_os = "macos") {
        &[
            "/System/Library/Fonts/SFNS.ttf",
            "/System/Library/Fonts/SanFrancisco.ttc",
            "/System/Library/Fonts/Helvetica.ttc",
            "/Library/Fonts/Arial.ttf",
        ]
    } else {
        &[
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
            "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/truetype/cantarell/Cantarell-VF.otf",
        ]
    };
    paths
        .iter()
        .filter_map(|p| std::fs::read(p).ok())
        .map(egui::FontData::from_owned)
        .collect()
}

fn setup_style(ctx: &egui::Context) {
    let os_fonts = ui_font_data();
    if !os_fonts.is_empty() {
        let mut defs = egui::FontDefinitions::default();
        for (i, f) in os_fonts.into_iter().enumerate() {
            defs.font_data
                .insert(format!("os-ui-{i}"), std::sync::Arc::new(f));
            if let Some(fam) = defs.families.get_mut(&egui::FontFamily::Proportional) {
                fam.insert(0, format!("os-ui-{i}"));
            }
            if let Some(fam) = defs.families.get_mut(&egui::FontFamily::Monospace) {
                fam.push(format!("os-ui-{i}"));
            }
        }
        ctx.set_fonts(defs);
    }
    // Sizes and spacing for both themes: egui follows the OS appearance, and
    // light mode otherwise keeps egui's defaults (9 pt Small next to 13 pt Body).
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = egui::vec2(7.0, 5.0);
        style
            .text_styles
            .insert(egui::TextStyle::Body, egui::FontId::proportional(15.5));
        style
            .text_styles
            .insert(egui::TextStyle::Button, egui::FontId::proportional(15.0));
        style
            .text_styles
            .insert(egui::TextStyle::Heading, egui::FontId::proportional(19.0));
        style
            .text_styles
            .insert(egui::TextStyle::Small, egui::FontId::proportional(13.0));
    });
    ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.visuals = egui::Visuals::dark();
        style.visuals.panel_fill = egui::Color32::from_rgb(24, 26, 31);
        style.visuals.widgets.noninteractive.bg_fill = egui::Color32::from_rgb(30, 33, 39);
        // contrast: readable body/strong/weak text on the dark background
        style.visuals.widgets.noninteractive.fg_stroke.color = egui::Color32::from_gray(236);
        style.visuals.widgets.inactive.fg_stroke.color = egui::Color32::from_gray(226);
        style.visuals.widgets.hovered.fg_stroke.color = egui::Color32::WHITE;
        style.visuals.widgets.active.fg_stroke.color = egui::Color32::WHITE;
        style.visuals.weak_text_color = Some(egui::Color32::from_gray(188));
    });
}

/// Stderr-only logging: the app keeps no log files (the Log tab can export on
/// demand). RUST_LOG overrides the default filter.
fn init_logging() {
    use tracing_subscriber::prelude::*;
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "info,addons_forever=debug,addons_forever_core=debug,reqwest=warn,hyper=warn,notify=warn".into());
    tracing_subscriber::registry()
        .with(filter)
        .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
        .init();
}

fn fatal(msg: &str) {
    tracing::error!("{msg}");
    #[cfg(windows)]
    unsafe {
        use std::ffi::c_void;
        use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
        // AF-23: MessageBoxW needs a null-terminated wide string
        let w: Vec<u16> = msg.encode_utf16().chain(std::iter::once(0)).collect();
        let t: Vec<u16> = "Addons Forever\0".encode_utf16().collect();
        MessageBoxW(
            std::ptr::null_mut() as *mut c_void,
            w.as_ptr(),
            t.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
    #[cfg(not(windows))]
    eprintln!("{msg}");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(args: &[&str]) -> Vec<String> {
        std::iter::once("addons-forever".to_string())
            .chain(args.iter().map(|s| s.to_string()))
            .collect()
    }

    #[test]
    fn top_level_flags_are_parsed_before_around_and_after_cli() {
        // before `cli`
        let t = parse_top_flags(&argv(&["--data-dir", "/tmp/af-x", "cli", "scan"])).unwrap();
        assert_eq!(
            t.data_dir.as_deref(),
            Some(std::path::Path::new("/tmp/af-x"))
        );
        assert!(t.is_cli);
        assert_eq!(t.cli_args, ["scan"]);
        // around: accepted immediately after the `cli` token
        let t = parse_top_flags(&argv(&["cli", "--data-dir", "/tmp/af-y", "scan"])).unwrap();
        assert_eq!(
            t.data_dir.as_deref(),
            Some(std::path::Path::new("/tmp/af-y"))
        );
        assert_eq!(t.cli_args, ["scan"]);
        // version/help
        assert!(parse_top_flags(&argv(&["-V"])).unwrap().version);
        assert!(parse_top_flags(&argv(&["--version"])).unwrap().version);
        assert!(parse_top_flags(&argv(&["-h"])).unwrap().help);
        assert!(parse_top_flags(&argv(&["--help"])).unwrap().help);
        // `--help` after `cli` is the CLI's help subcommand, not the frame's
        let t = parse_top_flags(&argv(&["cli", "--help"])).unwrap();
        assert!(!t.help);
        assert_eq!(t.cli_args, ["--help"]);
    }

    #[test]
    fn gui_startup_path_is_unchanged_without_flags() {
        // the bare GUI invocation: no flags, no cli token, no data-dir override
        let t = parse_top_flags(&argv(&[])).unwrap();
        assert!(!t.is_cli);
        assert!(!t.help);
        assert!(!t.version);
        assert_eq!(t.data_dir, None);
        assert!(t.cli_args.is_empty());
    }

    #[test]
    fn global_cli_flags_reach_the_cli_frame() {
        // --json/--yes are CLI-global: the frame passes them through, the CLI
        // strips them (tested in cli.rs)
        let t = parse_top_flags(&argv(&["cli", "uninstall", "X", "--json", "--yes"])).unwrap();
        assert_eq!(t.cli_args, ["uninstall", "X", "--json", "--yes"]);
    }

    #[test]
    fn data_dir_flag_wins_over_env() {
        // the resolution itself is core (`util::data_dir_with_override`,
        // tested in core's util); here: main wires the parsed flag in, and
        // the precedence flag > env > exe dir is documented in `usage_text`.
        let t = parse_top_flags(&argv(&["--data-dir", "/tmp/af-flag", "cli", "list"])).unwrap();
        assert_eq!(
            t.data_dir.as_deref(),
            Some(std::path::Path::new("/tmp/af-flag"))
        );
        assert!(cli::usage_text().contains("wins over the"));
    }
}
