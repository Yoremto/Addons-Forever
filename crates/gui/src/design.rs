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
    /// the table header row
    pub const HEADER_BASE_H: f32 = 22.0;
    /// the Discover row (name + description + padding)
    pub const DISCOVER_BASE_H: f32 = 44.0;
    /// the reserved bulk-toolbar band (the anti-jump contract)
    pub const TOOLBAR_H: f32 = 34.0;
}

/// Column constants: the Add-ons table's fill contract, in exact numbers
/// (AF-UX3b spec 7 + the R-1 measurement pass - resize-matrix-pinned).
pub mod col {
    /// the fixed checkbox column
    pub const AUTO: f32 = 58.0;
    /// the Actions column floor (six small buttons)
    pub const ACTIONS: f32 = 305.0;
    /// the row status badge slot (never widened: the state text belongs in
    /// the Actions column - INT-8)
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
    pub const TOP_BAR_RIGHT_RESERVE: f32 = 100.0;
    /// the filter field's bounded share of the remaining bar
    pub const FILTER_CLEAR_RESERVE: f32 = 40.0;
    pub const FILTER_SHARE: f32 = 0.6;
    pub const FILTER_MIN: f32 = 120.0;
    pub const FILTER_MAX: f32 = 240.0;
    pub const FILTER_HARD_MIN: f32 = 80.0;
    /// the middle-ellipsis budget of a version cell
    pub const VERSION_MAX_CHARS: usize = 22;
    /// headless text-width model (the layout probe): mean char advance of
    /// the table's Small font at scale 1, and the ellipsis glyph width
    pub const CHAR_W_SMALL: f32 = 6.4;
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
    pub const TRACE_DEFAULT: [f32; 2] = [560.0, 320.0];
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
