#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]
//! addons-forever — portable WoW: Forever addon manager (egui GUI).

mod app;
mod chrome;
mod cli;
mod design;
mod help;
mod icon;
mod project_icons;
mod rail;
mod rowstate;
mod selfupdate;
mod single;
mod skin;
#[cfg(test)]
mod snapshot;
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

    let opts = startup_options(&cfg);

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

/// AF-UI2-C2 (R-2): the window contract, in POINTS (scale-aware). The
/// sizes are logical points; egui/eframe read the OS scale factor
/// (`pixels_per_point` - Windows 125/150/200%) and convert - the app never
/// hardcodes a scale, so text renders crisp at
/// every factor and the min window keeps the 820x540 layout floor (the
/// resize-matrix contract) at 1.0 and 2.0 alike. The [ui] scale slider rides
/// ON TOP of the OS factor via `ctx.set_zoom_factor` (see `AppGui::apply_scale`).
///
/// The window draws its own chrome (`chrome`): no OS title bar or border,
/// and a transparent surface so the skin's ornaments can hang past the app
/// body. The minimum is the 820 x 540 body floor plus that margin. Both the
/// OS shadow and a rectangular replacement are disabled: the transparent
/// surface and the ornament artwork provide the visible surround.
pub fn startup_options(cfg: &addons_forever_core::config::AppConfig) -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Addons Forever")
            .with_inner_size([cfg.ui.window_w, cfg.ui.window_h])
            .with_min_inner_size(chrome::MIN_OUTER)
            .with_decorations(false)
            .with_transparent(true)
            .with_has_shadow(false)
            .with_icon(icon::window_icon()),
        // no persistence file: window size lives in the ini, zoom too
        persistence_path: None,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    }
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

/// WCAG 2.x relative-luminance contrast ratio of two opaque colors
/// (1.0 = identical, 21.0 = black on white). The AFUI-6 contrast gate
/// measures the shipped chrome against this definition.
pub fn contrast_ratio(a: egui::Color32, b: egui::Color32) -> f32 {
    let lum = |c: egui::Color32| {
        let lin = |v: u8| {
            let s = v as f32 / 255.0;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
    };
    let (l1, l2) = (lum(a), lum(b));
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

/// AF-UI2-C2 (AFUI-6): the theme block of `setup_style`, extracted as one
/// pure function so the contrast gates are unit-testable (measured fails at
/// the spec: dark unchecked checkbox 1.58:1, filter field/dialog frame
/// 1.0-1.6:1, light weak text 2.89:1, light hyperlink 2.3-2.8:1, progress
/// fill 2.68/1.77:1 — the light theme had NO overrides at all, the old
/// block was Dark-only).
pub mod theme {
    /// AF-UI2-C2 (AFUI-7): the palette moved to `design::color` (the token
    /// module); this stays the setup_style seam. Gates: af_ui2c2_contrast_tests.
    pub fn apply(style: &mut egui::Style, dark: bool) {
        crate::design::color::apply_theme(style, dark);
    }
}

fn setup_style(ctx: &egui::Context) {
    let os_fonts = ui_font_data();
    {
        // ARC-124: the vanilla skin fonts (the guide's families) install
        // first; the OS faces stay behind them as the fallback chain for
        // missing glyphs.
        let mut defs = egui::FontDefinitions::default();
        skin::font::install(&mut defs);
        for (i, f) in os_fonts.into_iter().enumerate() {
            defs.font_data
                .insert(format!("os-ui-{i}"), std::sync::Arc::new(f));
            if let Some(fam) = defs.families.get_mut(&egui::FontFamily::Proportional) {
                fam.insert(1, format!("os-ui-{i}"));
            }
            if let Some(fam) = defs.families.get_mut(&egui::FontFamily::Monospace) {
                fam.insert(1, format!("os-ui-{i}"));
            }
        }
        ctx.set_fonts(defs);
    }
    // Sizes and spacing for both themes: egui follows the OS appearance, and
    // light mode otherwise keeps egui's defaults (9 pt Small next to 13 pt Body).
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = egui::vec2(design::space::ITEM_X, design::space::ITEM_Y);
        // AF-PR3B (review round 2, item 2): the text-selection scope. The
        // owner's model: ONLY the Log tab, the Changelog window, and the
        // input fields carry selectable text - everywhere else a drag must
        // not highlight a label (rows, Discover, Settings, Help, toasts,
        // banners: labels are information, not content to copy). The
        // surfaces that ARE selectable opt IN with
        // `Label::selectable(true)` (grep-enforced: log_tab, the Changelog
        // window, the trace dialog); links stay clickable (Buttons, not
        // Labels). Inputs (TextEdit) are unaffected by this flag.
        style.interaction.selectable_labels = false;
        style.text_styles.insert(
            egui::TextStyle::Body,
            egui::FontId::proportional(design::r#type::BODY_PT),
        );
        style.text_styles.insert(
            egui::TextStyle::Button,
            egui::FontId::proportional(design::r#type::BUTTON_PT),
        );
        style.text_styles.insert(
            egui::TextStyle::Heading,
            egui::FontId::proportional(design::r#type::HEADING_PT),
        );
        style.text_styles.insert(
            egui::TextStyle::Small,
            egui::FontId::proportional(design::r#type::SMALL_PT),
        );
    });
    ctx.style_mut_of(egui::Theme::Dark, |style| {
        theme::apply(style, true);
    });
    ctx.style_mut_of(egui::Theme::Light, |style| {
        theme::apply(style, false);
    });
}

// AF-PR3B (review round 2, item 2): the text-selection scope. The owner's
// model: ONLY the Log tab, the Changelog window, and input fields carry
// selectable text; everywhere else a drag must not highlight a label. The
// global style default is the gate; the selectable surfaces opt in with
// `Label::selectable(true)` (the string-scan tests in tabs.rs pin them).
#[cfg(test)]
mod af_pr3b_selection_scope_tests {
    use super::setup_style;

    #[test]
    fn labels_are_not_selectable_by_default_in_either_theme() {
        let ctx = egui::Context::default();
        setup_style(&ctx);
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            ctx.set_theme(theme);
            let sel = ctx.global_style().interaction.selectable_labels;
            assert!(
                !sel,
                "the {theme:?} theme must not make labels selectable by default"
            );
        }
    }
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

// AF-UI2-C2 (AFUI-6): the contrast & chrome block - one function, two
// themes. Every gate below was a measured fail at the spec's tip (dark
// unchecked checkbox 1.58:1, filter field/dialog 1.0-1.6:1, light weak text
// 2.89:1, light hyperlink 2.3-2.8:1, progress fill 2.68/1.77:1).
#[cfg(test)]
mod af_ui2c2_contrast_tests {
    use super::contrast_ratio;
    use super::theme;

    fn style(dark: bool) -> egui::Style {
        let mut st = egui::Style::default();
        theme::apply(&mut st, dark);
        st
    }

    #[test]
    fn contrast_ratio_matches_wcag_reference_pairs() {
        let r = |c: u8| egui::Color32::from_gray(c);
        assert!((contrast_ratio(egui::Color32::BLACK, egui::Color32::WHITE) - 21.0).abs() < 0.01);
        assert!((contrast_ratio(r(150), egui::Color32::WHITE) - 2.98).abs() < 0.05);
        assert!(
            (contrast_ratio(r(0), r(0)) - 1.0).abs() < 0.01,
            "identical colors are 1:1"
        );
    }

    #[test]
    fn dark_unchecked_checkbox_frame_passes_3_to_1() {
        // frame is the affordance: measured 1.58:1 on egui defaults
        for dark in [true, false] {
            let st = style(dark);
            let panel = st.visuals.panel_fill;
            let stroke = st.visuals.widgets.inactive.bg_stroke;
            assert_eq!(stroke.width, 1.0, "checkbox frame is 1 px (dark={dark})");
            assert!(
                contrast_ratio(stroke.color, panel) >= 3.0,
                "dark={dark}: checkbox frame {:?} on panel {:?}",
                stroke.color,
                panel
            );
        }
    }

    #[test]
    fn filter_field_and_dialog_frames_pass_3_to_1() {
        // fields ride the inactive stroke; windows/dialogs the window stroke
        for dark in [true, false] {
            let st = style(dark);
            let panel = st.visuals.panel_fill;
            assert!(
                contrast_ratio(st.visuals.widgets.inactive.bg_stroke.color, panel) >= 3.0,
                "field frame, dark={dark}"
            );
            assert!(
                contrast_ratio(st.visuals.window_stroke.color, panel) >= 3.0,
                "window frame, dark={dark}"
            );
        }
    }

    #[test]
    fn light_weak_text_passes_4_5() {
        // the workhorse ink: sub-lines, "up to date", all microcopy
        let st = style(false);
        let weak = st.visuals.weak_text_color.expect("light weak text set");
        let panel = st.visuals.panel_fill;
        assert!(
            contrast_ratio(weak, panel) >= 4.5,
            "light weak text {weak:?} on {panel:?}: {}",
            contrast_ratio(weak, panel)
        );
    }

    #[test]
    fn light_hyperlink_passes_4_5_and_dark_keeps_its_passing_ink() {
        let st = style(false);
        let panel = st.visuals.panel_fill;
        assert!(
            contrast_ratio(st.visuals.hyperlink_color, panel) >= 4.5,
            "light hyperlink: {}",
            contrast_ratio(st.visuals.hyperlink_color, panel)
        );
        // dark's (90,170,255) already passes on the dark panel - keep
        let d = style(true);
        assert!(contrast_ratio(d.visuals.hyperlink_color, d.visuals.panel_fill) >= 4.5);
    }

    #[test]
    fn progress_fill_clears_track_and_panel_in_both_themes() {
        // measured 2.68/1.77:1 before the block; the fill is
        // `selection.bg_fill`, the track `extreme_bg_color` (egui 0.37)
        for dark in [true, false] {
            let st = style(dark);
            let fill = st.visuals.selection.bg_fill;
            assert!(
                contrast_ratio(fill, st.visuals.extreme_bg_color) >= 3.0,
                "fill vs track, dark={dark}: {}",
                contrast_ratio(fill, st.visuals.extreme_bg_color)
            );
            assert!(
                contrast_ratio(fill, st.visuals.panel_fill) >= 4.5,
                "fill vs panel, dark={dark}: {}",
                contrast_ratio(fill, st.visuals.panel_fill)
            );
        }
    }

    #[test]
    fn tone_inks_pass_in_both_themes_bless_afui3() {
        // AFUI-3's check-incomplete/banner colors (the Warn ink rides the
        // footer text): every status tone clears the text bar on its theme.
        for dark in [true, false] {
            let st = style(dark);
            let panel = st.visuals.panel_fill;
            for tone in [
                crate::tabs::Tone::Good,
                crate::tabs::Tone::Warn,
                crate::tabs::Tone::Bad,
            ] {
                let ink = crate::design::color::tone_color(dark, tone);
                assert!(
                    contrast_ratio(ink, panel) >= 4.5,
                    "tone {tone:?} {ink:?} on {panel:?} (dark={dark}): {}",
                    contrast_ratio(ink, panel)
                );
            }
        }
    }

    #[test]
    fn job_progress_meter_gets_a_named_widget_info() {
        // AFUI-6: the meter is a named WidgetInfo (a bare bar is glyph-only)
        let label = crate::app::job_progress_a11y_label(0.42);
        assert_eq!(label, "job progress 42%");
        assert_eq!(
            crate::app::job_progress_a11y_label(1.7),
            "job progress 100%"
        );
    }
}

// AF-UI2-C2 (AFUI-7): the design token module. The tokens NAME the exact
// fill-contract numbers - if one moves a pixel the resize-matrix tests in
// tabs.rs break; this test pins the values so a rename can't drift silently.
#[cfg(test)]
mod af_ui2c2_tokens_tests {
    use super::setup_style;
    use crate::design::{col, control, row, space, window};

    #[test]
    fn tokens_match_the_measured_contract_numbers() {
        assert_eq!(control::HEIGHT, 30.0);
        assert_eq!(col::ACTIONS, 305.0);
        // AF-PR3B (item 1): the checkbox column is the checkbox's own
        // width; the checkmark-to-name gap is exactly the L spacing token
        assert_eq!(col::AUTO, 22.0);
        assert_eq!(col::CHECK_W, 21.0);
        assert_eq!(
            col::AUTO + space::ITEM_X - col::CHECK_W,
            space::L,
            "the checkbox and the name must read as one unit"
        );
        assert_eq!(col::BADGE, 18.0);
        assert_eq!(col::MIN, [120.0, 64.0, 64.0, 48.0, 56.0, 305.0]);
        assert_eq!(col::BASE, [260.0, 78.0, 84.0, 64.0, 70.0, 305.0]);
        assert_eq!(col::ENRICH_CLUSTER_W, 210.0);
        assert_eq!(row::TOOLBAR_H, 34.0);
        assert_eq!(row::ADDON_BASE_H, 43.0);
        assert_eq!(row::HEADER_BASE_H, 22.0);
        assert_eq!(row::DISCOVER_BASE_H, 44.0);
        assert_eq!(window::MIN, [820.0, 540.0]);
        assert_eq!(space::ITEM_X, 7.0);
        assert_eq!(space::ITEM_Y, 5.0);
    }

    #[test]
    fn type_scale_has_no_button_body_drift() {
        // the AFUI-7 audit: Button 15 pt vs Body 15.5 pt
        assert_eq!(
            crate::design::r#type::BUTTON_PT,
            crate::design::r#type::BODY_PT
        );
        assert_eq!(crate::design::r#type::BODY_PT, 15.5);
        assert_eq!(crate::design::r#type::SMALL_PT, 13.0);
        assert_eq!(crate::design::r#type::HEADING_PT, 19.0);
    }

    #[test]
    fn setup_style_applies_the_type_scale_to_both_themes() {
        let ctx = egui::Context::default();
        setup_style(&ctx);
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            let mut got = None;
            ctx.style_mut_of(theme, |st| {
                got = Some((
                    st.text_styles[&egui::TextStyle::Button].size,
                    st.text_styles[&egui::TextStyle::Body].size,
                    st.spacing.item_spacing,
                ));
            });
            let (button, body, spacing) = got.unwrap();
            assert_eq!(button, body, "Button/Body drift under {theme:?}");
            assert_eq!(button, 15.5, "button pt, {theme:?}");
            assert_eq!(spacing, egui::vec2(7.0, 5.0), "item spacing, {theme:?}");
        }
    }

    #[test]
    fn tabs_tone_is_the_design_token() {
        // one source of truth: the GUI-side name and the token are the same fn
        let d = crate::design::color::tone_color(false, crate::design::color::Tone::Warn);
        // the GUI-side Tone is the same type (re-exported by tabs)
        let t = crate::design::color::tone_color(false, crate::tabs::Tone::Warn);
        assert_eq!(d, t);
    }
}

// AF-UI2-C2 (R-2): high-DPI startup contract.
#[cfg(test)]
mod af_ui2c2_dpi_tests {
    use super::startup_options;

    fn cfg() -> addons_forever_core::config::AppConfig {
        addons_forever_core::config::AppConfig::default()
    }

    #[test]
    fn the_window_floor_is_expressed_in_points() {
        // 820x540 POINTS (the fill-contract floor at scale 1): the OS DPI
        // factor converts, so 125/150/200% scaling can never shrink the app
        // below the size the resize-matrix measures. The window adds the
        // chrome margin on every side; the body keeps the floor.
        let opts = startup_options(&cfg());
        let room = 2.0 * crate::chrome::MIN_MARGIN_ROOM;
        assert_eq!(
            opts.viewport.min_inner_size,
            Some(egui::vec2(820.0 + room, 540.0 + room)),
            "min window in points"
        );
        assert_eq!(
            opts.viewport.inner_size,
            Some(egui::vec2(cfg().ui.window_w, cfg().ui.window_h))
        );
    }

    #[test]
    fn pixels_per_point_comes_from_the_os_never_hardcoded() {
        // the app never overrides the OS scale factor (Windows 125/150/200
        // %): eframe/egui_winit read it, the [ui] scale slider rides on top
        // via ctx.set_zoom_factor. Pinned: no pixels_per_point forcing in
        // the GUI sources.
        for f in ["main.rs", "app.rs", "tabs.rs"] {
            let src = std::fs::read_to_string(format!("{}/src/{f}", env!("CARGO_MANIFEST_DIR")))
                .expect("source");
            // built at runtime: the scanner must not match its own literal
            let pattern = ["set_pixels_per", "_point"].concat();
            assert!(
                !src.contains(&pattern),
                "{f} must not force the OS scale factor"
            );
        }
    }

    #[test]
    fn the_readme_documents_the_dpi_behavior() {
        let md = std::fs::read_to_string(format!("{}/../../README.md", env!("CARGO_MANIFEST_DIR")))
            .expect("README.md");
        assert!(
            md.to_lowercase().contains("high-dpi") || md.contains("Display scaling"),
            "README documents the DPI behavior"
        );
    }
}

// AF-UI2-C3 (AFUI-8 + F-08): the widget-state and stripe tokens pass the
// same AFUI-6 contrast machinery as the C2 block (one measured standard).
#[cfg(test)]
mod af_ui2c3_widget_tests {
    use super::contrast_ratio;
    use super::theme;
    use crate::design::color::widget;

    fn style(dark: bool) -> egui::Style {
        let mut st = egui::Style::default();
        theme::apply(&mut st, dark);
        st
    }

    #[test]
    fn the_primary_verb_clears_the_contrast_bars_in_both_themes() {
        // F-02 weight ladder: label-on-fill 4.5 (text), fill-on-panel 3.0
        // (component boundary), outline-on-panel 3.0 (the border IS the
        // affordance - AFUI-6's prerequisite)
        for dark in [true, false] {
            let st = style(dark);
            let panel = st.visuals.panel_fill;
            assert!(
                contrast_ratio(widget::PRIMARY_LABEL, widget::primary_fill(dark)) >= 4.5,
                "primary label on fill, dark={dark}: {}",
                contrast_ratio(widget::PRIMARY_LABEL, widget::primary_fill(dark))
            );
            // the fill is NOT the boundary (the lane measured #2C5F96 on
            // the dark panel at 2.6:1 - "FAIL as-is -> pair with the 1 px
            // outline"): the OUTLINE carries the 3.0 component boundary
            assert!(
                contrast_ratio(widget::primary_outline(dark), panel) >= 3.0,
                "primary outline on panel, dark={dark}: {}",
                contrast_ratio(widget::primary_outline(dark), panel)
            );
            // on the light panel the accent fill itself clears 3:1
            if !dark {
                assert!(
                    contrast_ratio(widget::primary_fill(dark), panel) >= 3.0,
                    "light primary fill on panel: {}",
                    contrast_ratio(widget::primary_fill(dark), panel)
                );
            }
            // the hover/press steps keep the label readable
            for f in [
                widget::primary_fill_hover(dark),
                widget::primary_fill_press(dark),
            ] {
                assert!(
                    contrast_ratio(widget::PRIMARY_LABEL, f) >= 4.5,
                    "primary label on state fill {f:?}, dark={dark}"
                );
            }
        }
    }

    #[test]
    fn the_active_press_step_is_visible_and_keeps_the_text_ink() {
        // INT-13: widgets.active one contrast step - visible against the
        // panel and against the inactive fill, with the theme fg readable
        for dark in [true, false] {
            let st = style(dark);
            let active = widget::active_fill(dark);
            assert_ne!(active, st.visuals.widgets.inactive.bg_fill);
            let ink = st.visuals.widgets.active.fg_stroke.color;
            assert!(
                contrast_ratio(ink, active) >= 4.5,
                "fg on active fill, dark={dark}: {}",
                contrast_ratio(ink, active)
            );
        }
    }

    #[test]
    fn the_stripe_is_visible_calm_and_keeps_the_text_ink() {
        // F-08: the dark stripe was ~1.1:1 (dead). Token: visible against
        // the panel (calm, > 1.05), body text over the stripe clears 4.5
        for dark in [true, false] {
            let st = style(dark);
            let stripe = st.visuals.faint_bg_color;
            let ratio = contrast_ratio(stripe, st.visuals.panel_fill);
            assert!(
                ratio > 1.05,
                "stripe visible on panel, dark={dark}: {ratio}"
            );
            assert!(ratio < 1.6, "stripe stays calm, dark={dark}: {ratio}");
            let ink = st.visuals.widgets.noninteractive.fg_stroke.color;
            assert!(
                contrast_ratio(ink, stripe) >= 4.5,
                "text on stripe, dark={dark}: {}",
                contrast_ratio(ink, stripe)
            );
        }
    }

    #[test]
    fn the_tooltip_format_is_the_one_em_dash_pattern() {
        // AFUI-22 (INT-10): `"{what} — {detail}"`, one format
        assert_eq!(
            crate::design::tip("Stop the background job", "each addon keeps what resolved"),
            "Stop the background job \u{2014} each addon keeps what resolved"
        );
    }
}
