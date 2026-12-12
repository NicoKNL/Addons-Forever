//! AF-UI2-C2 (AFUI-7): the design token module.
//!
//! One named home for the numbers the GUI used to sprinkle as ~40 magic
//! literals. The module NAMES constants; it never changes layout math: every
//! value here is the exact number the fill/resize contract measures against
//! (the resize-matrix tests in `tabs.rs` are the net - a token rename that
//! moves a pixel breaks them).
//!
//! Layout math stays where it is measured (`row_height_at`, `fit_widths`,
//! the content-floor loop): tokens feed it, never replace it.

/// Vertical rhythm. The 4-px scale is the design grid; the odd values (2, 3,
/// 5, 7) are the DENSITY of the shipped chrome - named, not rounded (rounding
/// them is a layout change, which is out of scope for a token sweep).
pub mod space {
    /// the micro gap (the 2 px between the toolbar and the table)
    pub const XS: f32 = 2.0;
    /// grid step 1
    pub const S: f32 = 4.0;
    /// the app's default inner gap (top bar clusters, empty-state stack)
    pub const M: f32 = 6.0;
    /// grid step 2
    pub const L: f32 = 8.0;
    /// section gap
    pub const XL: f32 = 24.0;
    /// the empty-state / section top breathing room
    pub const SECTION_TOP: f32 = 28.0;
    /// the empty-state art top margin
    pub const EMPTY_TOP: f32 = 40.0;
    /// the global item spacing (style.spacing.item_spacing)
    pub const ITEM_X: f32 = 7.0;
    pub const ITEM_Y: f32 = 5.0;
    /// the Actions cell: tight button spacing / padding
    pub const CELL_X: f32 = 3.0;
    pub const CELL_Y: f32 = 3.0;
    pub const BTN_PAD_X: f32 = 5.0;
    pub const BTN_PAD_Y: f32 = 2.0;
    /// the filter field's text margin
    pub const FIELD_PAD: f32 = 8.0;
}

/// Control sizing (points at scale 1; carry the font scale via
/// `tabs::row_height_at` at every paint site).
pub mod control {
    /// the uniform control height of the toolbars (top bar, Discover bar)
    pub const HEIGHT: f32 = 30.0;
    /// the status-bar job progress meter
    pub const PROGRESS_W: f32 = 140.0;
    /// AF-UI2-C3 (INT-13): the small action buttons' press floor (the
    /// 21 px button read inert: pressed feedback was a few px)
    pub const ACTION_MIN_H: f32 = 22.0;
    /// AF-UI2-P1 (P1-1/P1-3/P1-4): the floor of the PRIMARY verbs - the
    /// filter-empty `Clear filter`, the destructive confirm verb, the pinned
    /// Settings `Save settings` (the lane's 28 pt dialog-action height)
    pub const PRIMARY_MIN_H: f32 = 28.0;
}

/// Row heights: the measured text budgets (AF-UI2-C1 R-1 is the single
/// source of truth for the math; these are its named parts).
pub mod row {
    /// the strong name line
    pub const LINE_H: f32 = 17.0;
    /// the folder sub-line
    pub const SUB_LINE_H: f32 = 12.0;
    /// the cell vertical padding budget
    pub const VPAD: f32 = 14.0;
    /// an Add-ons table row: name + sub-line + padding
    pub const ADDON_BASE_H: f32 = LINE_H + SUB_LINE_H + VPAD;
    /// AF-UI2-C3 (AFUI-17 / F-04): the Compact row - the single line
    /// (name + padding; the sub-line rides the hover). The lane's "30 px"
    /// in the R-1 measured budget: 17 + 14 = 31 (the C1 probe is the
    /// single source of truth for row math)
    pub const COMPACT_BASE_H: f32 = LINE_H + VPAD;
    /// the table header row
    pub const HEADER_BASE_H: f32 = 22.0;
    /// AF-PR3A (review point 5): the standard top gap the FIRST addon row
    /// gets below the column-header bar (the screenshot: the first row's
    /// name painted directly against the header strip). It rides the row's
    /// height budget (no per-row special casing of the striped rhythm).
    pub const HEADER_GAP: f32 = 6.0;
    /// the Discover row (name + description + padding)
    pub const DISCOVER_BASE_H: f32 = 44.0;
    /// the reserved bulk-toolbar band (the anti-jump contract)
    pub const TOOLBAR_H: f32 = 34.0;
}

/// Column constants: the Add-ons table's fill contract, in exact numbers
/// (AF-UX3b spec 7 + the R-1 measurement pass - resize-matrix-pinned).
pub mod col {
    /// AF-PR3B (review round 2, item 1): the fixed checkbox column - a tight
    /// slot for the row checkbox (`CHECK_W`, the icon+spacing widget width).
    /// The old 58 left a 44 px dead strip after the checkmark, and with the
    /// chip reservation in front of the name the checkbox-to-name gap read
    /// as a tab (117 px). The column is now the checkbox's own width, and
    /// the gap to the name is exactly `space::L` (probed at every width).
    pub const AUTO: f32 = 22.0;
    /// the row/header checkbox widget's laid-out width: the icon (14 =
    /// `spacing.icon_width`) + the item spacing that separates it from the
    /// label (an empty label is zero-width). The gap token arithmetic
    /// (the checkbox-to-name probe, the C2 token test) reads it.
    #[allow(dead_code)] // the gap-contract token (the probes pin it)
    pub const CHECK_W: f32 = 21.0;
    /// the Actions column floor (six small buttons)
    pub const ACTIONS: f32 = 305.0;
    /// the row status badge slot (legacy glyph width, pinned by the C2
    /// token test; AF-UI2-C3/AFUI-10 render sites use `BADGE_CHIP`)
    #[allow(dead_code)] // the C2 fill-contract token, test-pinned
    pub const BADGE: f32 = 18.0;
    /// hard column floors; below these, labels truncate
    pub const MIN: [f32; 6] = [120.0, 64.0, 64.0, 48.0, 56.0, ACTIONS];
    /// the initial proportional column widths
    pub const BASE: [f32; 6] = [260.0, 78.0, 84.0, 64.0, 70.0, ACTIONS];
    /// the per-column content floors start point (label-measured)
    pub const CONTENT_START: [f32; 6] = [120.0, 64.0, 64.0, 48.0, 56.0, ACTIONS];
    /// cell padding inside a column (name/version/size labels)
    pub const CELL_PAD: f32 = 14.0;
    /// the top bar's progress cluster reservation (label + Stop)
    pub const ENRICH_CLUSTER_W: f32 = 210.0;
    /// the Stop-button share of the cluster (cluster - label width)
    pub const CLUSTER_STOP_W: f32 = 60.0;
    /// the right-aligned cluster the adaptive filter must not overlap
    /// (AF-PR3C item 4: the filter moved into the tab content, so the
    /// header row no longer consumes the reserve - the token stays as the
    /// documented right-cluster width)
    #[allow(dead_code)]
    pub const TOP_BAR_RIGHT_RESERVE: f32 = 100.0;
    /// the filter field's bounded share of the remaining bar
    pub const FILTER_CLEAR_RESERVE: f32 = 40.0;
    pub const FILTER_SHARE: f32 = 0.6;
    pub const FILTER_MIN: f32 = 120.0;
    pub const FILTER_MAX: f32 = 240.0;
    pub const FILTER_HARD_MIN: f32 = 80.0;
    /// AF-UI2-C3 (AFUI-10 / A-8, lead call D1): the row state chip slot -
    /// the persistent badges become icon+word chips (`\u{27f3} phase` /
    /// `\u{2713} Done` / `\u{26a0} Failed`); 18 -> 62 px behind this token
    /// (the lane's measured chip budget; the reservation pattern is
    /// unchanged, the resize-matrix tests measure the result)
    pub const BADGE_CHIP: f32 = 62.0;
    /// AF-PR3B (review round 2, item 4): the Discover toolbar's shared
    /// label column - the provider combo and the "Install from URL" label
    /// both occupy it, so the search field and the URL field share one
    /// left x (the probe found them 64 pt apart).
    pub const DISCOVER_LABEL_W: f32 = 160.0;
    /// AF-PR3B (item 4): the Discover toolbar's shared action width -
    /// Search and Install are one button column (left AND right edges
    /// aligned; the old 84/74 pair was a jagged column)
    pub const DISCOVER_ACTION_W: f32 = 84.0;
    /// AF-UI2-C3 (AFUI-18 / F-06): the 3 px progress rail in the existing
    /// enrichment cluster (no new reserved width: ENRICH_CLUSTER_W stays)
    pub const RAIL_H: f32 = 3.0;
    /// AF-UI2-P1 (P1-2): the persistent flow-banner dismiss target - the
    /// full 24x24 press target that must stay inside the panel at the 820
    /// fill-contract floor (the unbounded banner label used to push it out)
    pub const BANNER_DISMISS_W: f32 = 24.0;
    /// AF-UI2-C3 (AFUI-17): the Compact density's Actions floor - the
    /// `\u{22ef}` menu funds the chip widening (F-04: 305 -> 220)
    pub const ACTIONS_COMPACT: f32 = 220.0;
    /// AF-UI2-C3 (AFUI-15): the status bar switches from the bounded job
    /// slot (no free-text addon name, `last check` drops) to the full line
    /// above this window width (points, scale 1)
    pub const STATUS_WIDE_W: f32 = 940.0;
    /// the middle-ellipsis budget of a version cell
    /// AF-UI2-P1 (P2-3): the window width at/above which the six-verb row
    /// keeps the inline `Remove` (below it the verb collapses into the
    /// `.`-menu so it never clips at the panel edge - the 1360-1600 pt band
    /// finding). AF-PR3A (review point 2): retired as the hide rule - the
    /// verb now hides only on true cell overflow (see
    /// `tabs::remove_fits_inline`); the token stays pinned for the fill
    /// contract's history.
    #[allow(dead_code)]
    pub const REMOVE_INLINE_MIN_W: f32 = 1700.0;
    /// AF-UI2-P1 (P2-4): the Discover Web button renders the `Web` word down
    /// to this window width; below it the icon-only globe variant takes over
    /// (the word clipped to `W…` in the <= 1200 pt band)
    pub const WEB_ICON_MAX_W: f32 = 1200.0;
    /// the middle-ellipsis budget of a version cell
    pub const VERSION_MAX_CHARS: usize = 22;
    /// headless text-width model (the layout probe): mean char advance of
    /// the table's Small font at scale 1, and the ellipsis glyph width
    pub const CHAR_W_SMALL: f32 = 6.4;
    /// AF-PR3A (review point 2): the mean char advance of the BUTTON face
    /// (15.5 pt: the Small model scaled by the face ratio) - the headless
    /// width of the row-verb buttons in the Remove affordance probe
    #[cfg_attr(not(test), allow(dead_code))] // read by the af_pr3a Remove sweep
    pub const CHAR_W_BODY: f32 = 7.6;
    pub const ELLIPSIS_GLYPH_W: f32 = 10.0;
}

/// The type scale. The Button/Body drift (15 pt vs 15.5 pt, the AFUI-7
/// audit) is closed: one body size, one heading, one small.
pub mod r#type {
    pub const SMALL_PT: f32 = 13.0;
    pub const BODY_PT: f32 = 15.5;
    /// AFUI-7: was 15.0 - a silent second body size; now the body value
    pub const BUTTON_PT: f32 = BODY_PT;
    pub const HEADING_PT: f32 = 19.0;
}

/// AF-UI2-C3 (AFUI-17 / F-04): the row density. Comfortable is the
/// measured two-line row (name + folder sub-line); Compact is the single
/// line (the sub-line rides the name's hover, the Actions column folds to
/// the `.`-menu, funding the AFUI-10 chip widening).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Density {
    Comfortable,
    Compact,
}

impl Density {
    pub fn label(self) -> &'static str {
        match self {
            Density::Comfortable => "comfortable",
            Density::Compact => "compact",
        }
    }
    pub fn parse(v: &str) -> Option<Self> {
        match v {
            "comfortable" => Some(Density::Comfortable),
            "compact" => Some(Density::Compact),
            _ => None,
        }
    }
}

/// AF-UI2-C3 (AFUI-17 / F-04): density derives from the window width -
/// Comfortable at 1360 px and wider, Compact in the 820..1360 band (the
/// lane's default table; the minimum window is the 820 fill-contract
/// floor).
pub fn density_for_width(w: f32) -> Density {
    if w >= 1360.0 {
        Density::Comfortable
    } else {
        Density::Compact
    }
}

/// AF-UI2-C3 (F-11): the settings form widths (the 430/360/320/120
/// pixel literals, named). Values unchanged: tokenization, not a layout
/// change (the AFUI-7 rule).
pub mod form {
    /// path fields (AddOns folder, data dir)
    pub const FIELD_W: f32 = 430.0;
    /// the narrow path fields (export/import, update repo)
    pub const FIELD_W_NARROW: f32 = 360.0;
    /// ids and slugs (the Set-source field lives in the dialog layer: the
    /// C2 token `window::SOURCE_FIELD_W` is its 320, not a form literal)
    /// the mini numeric fields (API key row, sliders' companions)
    pub const FIELD_W_MINI: f32 = 120.0;
}

/// AF-UI2-C3 (AFUI-22 / INT-10): the ONE tooltip format - em-dash pattern
/// the top bar already shipped ("Re-scan the AddOns folder - F5"). One
/// format, applied: `"{what} — {detail}"`.
pub fn tip(what: &str, detail: &str) -> String {
    format!("{what} \u{2014} {detail}")
}

/// AF-UI2-C2 (AFUI-13): the real-plural grammar of the UX §3 map — the
/// app ships "1 update" / "2 updates", never "(s)".
pub fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{n} {word}s")
    }
}

/// Window chrome: the scale-aware (POINTS) min window and the standard
/// window sizes. Points, so the OS DPI factor (R-2) never shrinks the app
/// below the size the resize-matrix measures.
pub mod window {
    /// the min window, in points (the 820 px floor of the fill contract is
    /// measured at scale 1; eframe multiplies it by pixels_per_point)
    pub const MIN: [f32; 2] = [820.0, 540.0];
    pub const CHANGELOG_DEFAULT: [f32; 2] = [640.0, 420.0];
    /// AF-UI2-P1 (P2-9): the Trace window's FLOOR (480x200) - the height
    /// rides the content (`tabs::trace_body_h`), the fixed 560x320 default
    /// left a box mostly empty for a short trace
    pub const TRACE_DEFAULT: [f32; 2] = [480.0, 200.0];
    /// the measured monospace log row (the Small face + the row pitch)
    pub const TRACE_LINE_H: f32 = 16.0;
    /// the window chrome above/below the body (title row, the line-count +
    /// Copy row, the Close row, the frame margins)
    pub const TRACE_CHROME_H: f32 = 120.0;
    /// the Dependencies scroll list cap
    pub const DEPS_LIST_MAX_H: f32 = 240.0;
    /// the bulk Remove target list cap
    pub const REMOVE_LIST_MAX_H: f32 = 160.0;
    /// the Set-source id field
    pub const SOURCE_FIELD_W: f32 = 320.0;
}

/// AF-UI2-C2: color tokens. `tone` is the status text ink (AFUI-3/6);
/// `surface` is the chrome (frames, panels, the progress fill) - AFUI-6's
/// measured contrast block, one function, two themes.
pub mod color {
    /// Status text colors, readable on the active theme's background (egui
    /// follows the OS appearance, so light mode needs darker tones than
    /// dark mode). Blessed by the AFUI-6 contrast gates.
    #[derive(Debug, Clone, Copy)]
    pub enum Tone {
        Good,
        Warn,
        Bad,
    }

    pub fn tone(ui: &egui::Ui, tone: Tone) -> egui::Color32 {
        tone_color(ui.visuals().dark_mode, tone)
    }

    /// The tone inks as a pure function of the theme (testable).
    pub fn tone_color(dark: bool, tone: Tone) -> egui::Color32 {
        match tone {
            Tone::Good if dark => egui::Color32::from_rgb(140, 230, 140),
            Tone::Good => egui::Color32::from_rgb(30, 125, 50),
            Tone::Warn if dark => egui::Color32::GOLD,
            Tone::Warn => egui::Color32::from_rgb(160, 100, 0),
            Tone::Bad if dark => egui::Color32::from_rgb(255, 130, 130),
            Tone::Bad => egui::Color32::from_rgb(185, 30, 30),
        }
    }

    /// AF-UI2-P1 (P1-3): the modal scrim (the ARC-63 lane's measured dim -
    /// dark `from_black_alpha(110)`, light `from_black_alpha(60)`; the light
    /// panel is already bright so a heavy dim would bury it). One function,
    /// two themes, applied to the four confirms' `backdrop_color`.
    pub fn scrim(dark: bool) -> egui::Color32 {
        if dark {
            egui::Color32::from_black_alpha(110)
        } else {
            egui::Color32::from_black_alpha(60)
        }
    }

    /// The AFUI-6 surface palette (the contrast-measured chrome colors).
    pub mod surface {
        pub const DARK_PANEL: egui::Color32 = egui::Color32::from_rgb(24, 26, 31);
        pub const DARK_NONINTERACTIVE_FILL: egui::Color32 = egui::Color32::from_rgb(30, 33, 39);
        pub const DARK_FG: egui::Color32 = egui::Color32::from_gray(236);
        pub const DARK_INACTIVE_FG: egui::Color32 = egui::Color32::from_gray(226);
        pub const DARK_WEAK: egui::Color32 = egui::Color32::from_gray(188);
        pub const LIGHT_WEAK: egui::Color32 = egui::Color32::from_gray(110); // 4.80:1 class
        /// lead call D5: the hyperlink value, one per theme
        pub const LIGHT_HYPERLINK: egui::Color32 = egui::Color32::from_rgb(0, 102, 180);
        pub const FRAME_DARK: egui::Color32 = egui::Color32::from_gray(150);
        pub const FRAME_DARK_HOVER: egui::Color32 = egui::Color32::from_gray(180);
        pub const FRAME_DARK_ACTIVE: egui::Color32 = egui::Color32::from_gray(205);
        pub const FRAME_LIGHT: egui::Color32 = egui::Color32::from_gray(120);
        pub const FRAME_LIGHT_HOVER: egui::Color32 = egui::Color32::from_gray(90);
        pub const FRAME_LIGHT_ACTIVE: egui::Color32 = egui::Color32::from_gray(60);
        /// the progress fill (egui 0.37: selection.bg_fill paints the bar)
        pub const FILL_PROGRESS_DARK: egui::Color32 = egui::Color32::from_rgb(90, 170, 255);
        pub const FILL_PROGRESS_LIGHT: egui::Color32 = LIGHT_HYPERLINK;
        /// AF-UI2-C3 (F-08): the striped-row fill. `TableBuilder::striped(true)`
        /// paints `extreme_bg_color`-adjacent row frames from `selection`-adjacent
        /// chrome; on the dark panel egui's default stripe is ~1.1:1 (a dead
        /// affordance - the visual lane's F-08). One token per theme, measured
        /// visible-and-calm against the panel, with body text clearing 4.5:1.
        pub const STRIPE_DARK: egui::Color32 = egui::Color32::from_rgb(0x21, 0x24, 0x2B);
        pub const STRIPE_LIGHT: egui::Color32 = egui::Color32::from_rgb(0xEE, 0xF1, 0xF5);
        /// AF-UI2-C3 (F-05 layer contract): the L3 bulk-toolbar band -
        /// the selection-verbs layer rides on its own calm surface
        pub const L3_BAND_DARK: egui::Color32 = egui::Color32::from_rgb(0x1E, 0x21, 0x27);
        pub const L3_BAND_LIGHT: egui::Color32 = egui::Color32::from_rgb(0xE9, 0xED, 0xF2);
    }

    /// AF-UI2-C3 (AFUI-8 / visual lane F-02, interaction lane INT-13): the
    /// primary verb and the widget-state steps. Before this, EVERY top-bar
    /// button shared one gray fill: the app's primary verb ("Update all (3)")
    /// was pixel-identical to Scan, Stop was an undifferentiated gray square,
    /// and `widgets.active` (the pressed state of the 21 px action buttons)
    /// was a few px of egui default. One module, two themes, blessed by the
    /// AFUI-6 contrast gates (`af_ui2c3_primary_tests`).
    pub mod widget {
        /// the accent primary fill (visual lane token: #2C5F96)
        pub const PRIMARY_FILL_DARK: egui::Color32 = egui::Color32::from_rgb(0x2C, 0x5F, 0x96);
        #[cfg_attr(not(test), allow(dead_code))] // state ladder gated by the contrast tests; per-state paint needs egui's class API
        pub const PRIMARY_FILL_HOVER_DARK: egui::Color32 =
            egui::Color32::from_rgb(0x35, 0x67, 0x9F);
        #[cfg_attr(not(test), allow(dead_code))] // state ladder gated by the contrast tests; per-state paint needs egui's class API
        pub const PRIMARY_FILL_PRESS_DARK: egui::Color32 =
            egui::Color32::from_rgb(0x23, 0x4A, 0x74);
        /// the 1 px outline that carries the primary's boundary (7.8:1 on the
        /// dark panel; AFUI-6 made visible borders the prerequisite for tone)
        pub const PRIMARY_OUTLINE_DARK: egui::Color32 = egui::Color32::from_rgb(0x7F, 0xB2, 0xE5);
        /// the primary's label ink (#F0F0F0 on #2C5F96 = 5.8:1, the lane's
        /// measured weight ladder rung)
        pub const PRIMARY_LABEL: egui::Color32 = egui::Color32::from_rgb(0xF0, 0xF0, 0xF0);
        /// the same accent on the light panel: the fill must clear 3:1 as a
        /// component boundary AND keep the fixed label ink at 4.5:1
        pub const PRIMARY_FILL_LIGHT: egui::Color32 = egui::Color32::from_rgb(0x2C, 0x5F, 0x96);
        #[cfg_attr(not(test), allow(dead_code))] // state ladder gated by the contrast tests; per-state paint needs egui's class API
        pub const PRIMARY_FILL_HOVER_LIGHT: egui::Color32 =
            egui::Color32::from_rgb(0x23, 0x4A, 0x74);
        #[cfg_attr(not(test), allow(dead_code))] // state ladder gated by the contrast tests; per-state paint needs egui's class API
        pub const PRIMARY_FILL_PRESS_LIGHT: egui::Color32 =
            egui::Color32::from_rgb(0x1A, 0x3A, 0x5C);
        /// the light outline: #7FB2E5 is 1.9:1 on white (invisible boundary),
        /// so the light theme rides a darker step of the same accent
        pub const PRIMARY_OUTLINE_LIGHT: egui::Color32 = egui::Color32::from_rgb(0x1F, 0x43, 0x68);
        /// `widgets.active` one contrast step (INT-13: the pressed state of the
        /// small action buttons; dark fill gray 70, light a gray wash)
        pub const ACTIVE_FILL_DARK: egui::Color32 = egui::Color32::from_gray(70);
        pub const ACTIVE_FILL_LIGHT: egui::Color32 = egui::Color32::from_gray(200);

        pub fn primary_fill(dark: bool) -> egui::Color32 {
            if dark {
                PRIMARY_FILL_DARK
            } else {
                PRIMARY_FILL_LIGHT
            }
        }
        #[cfg_attr(not(test), allow(dead_code))] // see PRIMARY_FILL_HOVER_*
        pub fn primary_fill_hover(dark: bool) -> egui::Color32 {
            if dark {
                PRIMARY_FILL_HOVER_DARK
            } else {
                PRIMARY_FILL_HOVER_LIGHT
            }
        }
        #[cfg_attr(not(test), allow(dead_code))] // see PRIMARY_FILL_PRESS_*
        pub fn primary_fill_press(dark: bool) -> egui::Color32 {
            if dark {
                PRIMARY_FILL_PRESS_DARK
            } else {
                PRIMARY_FILL_PRESS_LIGHT
            }
        }
        pub fn primary_outline(dark: bool) -> egui::Color32 {
            if dark {
                PRIMARY_OUTLINE_DARK
            } else {
                PRIMARY_OUTLINE_LIGHT
            }
        }
        pub fn active_fill(dark: bool) -> egui::Color32 {
            if dark {
                ACTIVE_FILL_DARK
            } else {
                ACTIVE_FILL_LIGHT
            }
        }

        /// AF-UI2-P1 (P1-3): the DESTRUCTIVE verb (the Remove confirm). The
        /// ARC-63 finding: `Remove all` painted pixel-identically to
        /// `Cancel`, a destructive verb with no hierarchy on the app's one
        /// irreversible action. The AFUI-8 primary recipe re-inked to the
        /// Bad tone: fill = the tone ink (dark `#FF8282`, light `#B91E1E`),
        /// the 1 px outline TWO STEPS DARKER (the recipe's boundary rule
        /// re-inked: on the dark panel the outline rides above the fill, on
        /// the light panel below it), and the label ink that clears AA
        /// (4.5:1) on the fill in BOTH themes (the lane's blessed values).
        pub const DANGER_LABEL_DARK: egui::Color32 = egui::Color32::BLACK;
        pub const DANGER_LABEL_LIGHT: egui::Color32 = egui::Color32::from_rgb(0xFF, 0xFF, 0xFF);
        pub const DANGER_OUTLINE_DARK: egui::Color32 = egui::Color32::from_rgb(0x8A, 0x1E, 0x1E);
        pub const DANGER_OUTLINE_LIGHT: egui::Color32 = egui::Color32::from_rgb(0x6E, 0x12, 0x12);

        pub fn danger_fill(dark: bool) -> egui::Color32 {
            super::tone_color(dark, super::Tone::Bad)
        }
        pub fn danger_outline(dark: bool) -> egui::Color32 {
            if dark {
                DANGER_OUTLINE_DARK
            } else {
                DANGER_OUTLINE_LIGHT
            }
        }
        pub fn danger_label(dark: bool) -> egui::Color32 {
            if dark {
                DANGER_LABEL_DARK
            } else {
                DANGER_LABEL_LIGHT
            }
        }
    }

    /// Apply the app's theme visuals for one theme to a style: the
    /// AFUI-6 contrast & chrome block (measured fails it closes: dark
    /// unchecked checkbox 1.58:1, filter field/dialog frame 1.0-1.6:1,
    /// light weak text 2.89:1, light hyperlink 2.3-2.8:1, progress fill
    /// 2.68/1.77:1 - the pre-C2 block was Dark-only).
    pub fn apply_theme(style: &mut egui::Style, dark: bool) {
        if dark {
            style.visuals = egui::Visuals::dark();
            style.visuals.panel_fill = surface::DARK_PANEL;
            style.visuals.widgets.noninteractive.bg_fill = surface::DARK_NONINTERACTIVE_FILL;
            // contrast: readable body/strong/weak text on the dark background
            style.visuals.widgets.noninteractive.fg_stroke.color = surface::DARK_FG;
            style.visuals.widgets.inactive.fg_stroke.color = surface::DARK_INACTIVE_FG;
            style.visuals.widgets.hovered.fg_stroke.color = egui::Color32::WHITE;
            style.visuals.widgets.active.fg_stroke.color = egui::Color32::WHITE;
            style.visuals.weak_text_color = Some(surface::DARK_WEAK);
        } else {
            // AFUI-6: the light theme is no longer "egui defaults" - the
            // measured text inks are set explicitly and pass in both themes.
            style.visuals = egui::Visuals::light();
            style.visuals.weak_text_color = Some(surface::LIGHT_WEAK);
            style.visuals.hyperlink_color = surface::LIGHT_HYPERLINK;
        }
        // AFUI-6 chrome frames: the checkbox box, the filter field and the
        // dialog/window borders are 1 px visible strokes (the frame IS the
        // affordance - measured 1.0-1.6:1 on the old egui defaults).
        let (frame, frame_hover, frame_active) = if dark {
            (
                surface::FRAME_DARK,
                surface::FRAME_DARK_HOVER,
                surface::FRAME_DARK_ACTIVE,
            )
        } else {
            (
                surface::FRAME_LIGHT,
                surface::FRAME_LIGHT_HOVER,
                surface::FRAME_LIGHT_ACTIVE,
            )
        };
        style.visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, frame);
        style.visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, frame_hover);
        style.visuals.widgets.active.bg_stroke = egui::Stroke::new(1.0, frame_active);
        // AF-UI2-C3 (INT-13 / AFUI-8): `widgets.active` one contrast step -
        // egui painted the pressed state from the theme default (a few px
        // of drift on the 21 px action buttons; the press read inert)
        style.visuals.widgets.active.bg_fill = widget::active_fill(dark);
        // AF-UI2-C3 (F-08): the striped-row fill - egui_extras paints odd
        // row frames from `faint_bg_color`; the dark default was ~1.1:1
        // (the stripe was a dead affordance on the panel)
        style.visuals.faint_bg_color = if dark {
            surface::STRIPE_DARK
        } else {
            surface::STRIPE_LIGHT
        };
        style.visuals.window_stroke = egui::Stroke::new(1.0, frame);
        // AFUI-6 progress fill: egui 0.37 paints the bar fill from
        // `selection.bg_fill` (and the checked checkbox from the same
        // color) over the `extreme_bg_color` track - a value that clears
        // both the track AND the panel in both themes.
        style.visuals.selection.bg_fill = if dark {
            surface::FILL_PROGRESS_DARK
        } else {
            surface::FILL_PROGRESS_LIGHT
        };
    }
}
