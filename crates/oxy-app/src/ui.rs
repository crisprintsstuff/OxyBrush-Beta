//! egui panels, dialogs, theme and brush cursor.

use crate::editor::{Drag, Editor, Pending, StrokeMode};
use crate::keymap::{self, CommandId};
use crate::menu_dock::{self, DockMenu};
use crate::pose::{GizmoMode, Handle};
use crate::settings::{
    AccentPreset, Choice, CornerStyle, PanelSide, QuickBar, ShelfPosition, SliderSize, ThemePreset, UiLayout,
};
use crate::tips::{self, Cmd, plain};
use crate::widgets::{self, Icon};
use egui::{Color32, RichText, Stroke as EStroke, Ui};
use glam::{Vec2, Vec3};
use oxy_mesh::Mesh;
use oxy_render::{BackgroundStyle, FOCAL_MM_MAX, FOCAL_MM_MIN, FOCAL_PRESETS_MM, MatcapPreset};
use oxy_sculpt::{Axis, BrushKind, Falloff, KelvinGrabMode};

#[path = "workspace_ui.rs"]
mod workspaces;

/// Actions that need the platform layer (file dialogs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiAction {
    Open,
    Import,
    Save,
    SaveAs,
    Export,
    ExportMorph,
    ExportScreenshot(crate::snapshot::Options),
    ExportCameraViewport,
    ExportPaintTexture {
        material: bool,
    },
    LoadStencil,
    LoadVertexPaintImage,
    LoadGnm(crate::gnm_ui::Request),
    LoadSvg,
    LoadTextGeometry(crate::text_geometry_ui::FileKind),
    SaveShot(crate::shot_preview::RenderOutput),
    LoadRenderTexture(crate::shot_preview::TextureRequest),
    /// Save, then perform the pending action (from the unsaved-changes prompt).
    SaveThenContinue,
    /// Load a grayscale image as a brush alpha.
    LoadAlpha,
    LoadVdmExr,
    BakeVdmExr,
    LoadSurfaceNoiseAlpha,
    LoadReference,
    LoadSplatReference,
    ExportSplatReference,
    /// Save the selected alpha as a PNG.
    ExportAlpha,
    /// Load a PNG/JPEG image as a custom matcap.
    LoadMatcap,
    /// Import a brush preset file.
    ImportBrush,
    /// Export `Editor::request_export_preset` to a file.
    ExportBrush,
    ExportSculptPatch,
    ExportSculptFollowup([u8; 32]),
    ReviewSculptPatch,
    /// Import a keymap file.
    ImportKeymap,
    /// Export the current keymap.
    ExportKeymap,
    ImportWorkspaceLayout,
    ExportWorkspaceLayout,
    /// Pick and run a Python script file.
    RunScript,
    InstallAddon,
    ContinueCharacter,
}

/// Sizes that differ between the interface layouts.
#[derive(Debug, Clone, Copy)]
pub struct Metrics {
    pub item_spacing: egui::Vec2,
    pub button_padding: egui::Vec2,
    pub interact_height: f32,
    pub slider_width: f32,
    pub body: f32,
    pub small: f32,
    pub heading: f32,
    pub shelf_width: f32,
    pub inspector_width: f32,
    pub strip_width: f32,
}

pub fn metrics(layout: UiLayout) -> Metrics {
    match layout {
        UiLayout::Standard => Metrics {
            item_spacing: egui::vec2(8.0, 6.0),
            button_padding: egui::vec2(8.0, 4.0),
            interact_height: 24.0,
            slider_width: 130.0,
            body: 13.5,
            small: 11.0,
            heading: 15.0,
            shelf_width: 206.0,
            inspector_width: 290.0,
            strip_width: 46.0,
        },
        UiLayout::Compact | UiLayout::Workspaces => Metrics {
            item_spacing: egui::vec2(5.0, 3.0),
            button_padding: egui::vec2(5.0, 2.0),
            interact_height: 20.0,
            slider_width: 110.0,
            body: 12.5,
            small: 10.5,
            heading: 14.0,
            shelf_width: 176.0,
            inspector_width: 250.0,
            strip_width: 38.0,
        },
        UiLayout::Touch => Metrics {
            item_spacing: egui::vec2(10.0, 10.0),
            button_padding: egui::vec2(14.0, 9.0),
            interact_height: 40.0,
            slider_width: 150.0,
            body: 16.0,
            small: 13.0,
            heading: 18.0,
            shelf_width: 240.0,
            inspector_width: 330.0,
            strip_width: 64.0,
        },
        UiLayout::Workstation => Metrics {
            item_spacing: egui::vec2(4.0, 3.0),
            button_padding: egui::vec2(4.0, 2.0),
            interact_height: 22.0,
            slider_width: 120.0,
            body: 12.0,
            small: 10.0,
            heading: 14.5,
            shelf_width: 88.0,
            inspector_width: 275.0,
            strip_width: 40.0,
        },
        UiLayout::Focus => Metrics {
            item_spacing: egui::vec2(6.0, 4.0),
            button_padding: egui::vec2(6.0, 3.0),
            interact_height: 22.0,
            slider_width: 120.0,
            body: 13.0,
            small: 10.5,
            heading: 14.0,
            shelf_width: 168.0,
            inspector_width: 260.0,
            strip_width: 42.0,
        },
    }
}

/// The colours of a theme's chrome (what `apply_theme` uses, and what the
/// Theme window's preview cards show).
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub bg: Color32,
    pub panel: Color32,
    pub window: Color32,
    pub faint: Color32,
    pub text: Color32,
    pub inactive_weak: Color32,
    pub inactive_fill: Color32,
    pub hovered_weak: Color32,
    pub hovered_fill: Color32,
    pub stroke: Color32,
    pub window_stroke: Color32,
}

/// Convert a hue in degrees `0.0..=360.0` to full-saturation, full-value RGB `[u8; 3]`.
pub fn hue_to_rgb(hue_deg: f32) -> [u8; 3] {
    let h = (hue_deg % 360.0 + 360.0) % 360.0;
    let c = 1.0;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let (r, g, b) = match (h / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [(r * 255.0).round() as u8, (g * 255.0).round() as u8, (b * 255.0).round() as u8]
}

/// Convert an RGB color `[u8; 3]` to its dominant hue in degrees `0.0..=360.0`.
pub fn rgb_to_hue(rgb: [u8; 3]) -> f32 {
    let r = rgb[0] as f32 / 255.0;
    let g = rgb[1] as f32 / 255.0;
    let b = rgb[2] as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    if delta < 1e-4 {
        return 0.0;
    }
    let h = if (max - r).abs() < 1e-4 {
        ((g - b) / delta) % 6.0
    } else if (max - g).abs() < 1e-4 {
        (b - r) / delta + 2.0
    } else {
        (r - g) / delta + 4.0
    };
    (h * 60.0 + 360.0) % 360.0
}

impl Palette {
    /// Adjust the palette's chrome colors with an optional tint color, tint intensity (0..=1),
    /// and overall brightness offset (-1..=1).
    pub fn adjusted(mut self, tint: Option<[u8; 3]>, tint_amount: f32, brightness: f32) -> Self {
        let tint_amount = tint_amount.clamp(0.0, 1.0);
        let brightness = brightness.clamp(-1.0, 1.0);
        if tint.is_none() && tint_amount < 1e-4 && brightness.abs() < 1e-4 {
            return self;
        }

        let adjust_color = |c: Color32, is_text: bool| -> Color32 {
            let mut r = c.r() as f32;
            let mut g = c.g() as f32;
            let mut b = c.b() as f32;

            if brightness.abs() > 1e-4 {
                if is_text {
                    if brightness > 0.0 {
                        r = (r - brightness * 30.0).max(10.0);
                        g = (g - brightness * 30.0).max(10.0);
                        b = (b - brightness * 30.0).max(10.0);
                    } else {
                        r = (r - brightness * 20.0).min(255.0);
                        g = (g - brightness * 20.0).min(255.0);
                        b = (b - brightness * 20.0).min(255.0);
                    }
                } else if brightness > 0.0 {
                    r += (255.0 - r) * (brightness * 0.45);
                    g += (255.0 - g) * (brightness * 0.45);
                    b += (255.0 - b) * (brightness * 0.45);
                } else {
                    let factor = 1.0 + brightness * 0.75;
                    r *= factor;
                    g *= factor;
                    b *= factor;
                }
            }

            if let Some(t) = tint
                && tint_amount > 1e-4
            {
                let max_t = (t[0].max(t[1]).max(t[2]) as f32).max(1.0);
                let t_unit = [t[0] as f32 / max_t, t[1] as f32 / max_t, t[2] as f32 / max_t];
                let lum = 0.299 * r + 0.587 * g + 0.114 * b;
                let factor = if is_text { tint_amount * 0.2 } else { tint_amount * 0.65 };

                let t_r = lum * t_unit[0];
                let t_g = lum * t_unit[1];
                let t_b = lum * t_unit[2];

                r = r * (1.0 - factor) + t_r * factor;
                g = g * (1.0 - factor) + t_g * factor;
                b = b * (1.0 - factor) + t_b * factor;
            }

            Color32::from_rgba_premultiplied(
                r.clamp(0.0, 255.0).round() as u8,
                g.clamp(0.0, 255.0).round() as u8,
                b.clamp(0.0, 255.0).round() as u8,
                c.a(),
            )
        };

        self.bg = adjust_color(self.bg, false);
        self.panel = adjust_color(self.panel, false);
        self.window = adjust_color(self.window, false);
        self.faint = adjust_color(self.faint, false);
        self.inactive_weak = adjust_color(self.inactive_weak, false);
        self.inactive_fill = adjust_color(self.inactive_fill, false);
        self.hovered_weak = adjust_color(self.hovered_weak, false);
        self.hovered_fill = adjust_color(self.hovered_fill, false);
        self.stroke = adjust_color(self.stroke, false);
        self.window_stroke = adjust_color(self.window_stroke, false);
        self.text = adjust_color(self.text, true);

        self
    }
}

/// The chrome colours of `theme` (high contrast overrides it).
pub fn theme_palette(theme: ThemePreset, is_high_contrast: bool) -> Palette {
    if is_high_contrast {
        Palette {
            bg: Color32::BLACK,
            panel: Color32::from_gray(10),
            window: Color32::from_gray(10),
            faint: Color32::from_gray(16),
            text: Color32::WHITE,
            inactive_weak: Color32::from_gray(20),
            inactive_fill: Color32::from_gray(30),
            hovered_weak: Color32::from_gray(40),
            hovered_fill: Color32::from_gray(50),
            stroke: Color32::WHITE,
            window_stroke: Color32::WHITE,
        }
    } else {
        match theme {
            ThemePreset::Graphite | ThemePreset::HighContrast => Palette {
                bg: Color32::from_gray(24),
                panel: Color32::from_gray(34),
                window: Color32::from_gray(39),
                faint: Color32::from_gray(40),
                text: Color32::from_gray(208),
                inactive_weak: Color32::from_gray(47),
                inactive_fill: Color32::from_gray(56),
                hovered_weak: Color32::from_gray(59),
                hovered_fill: Color32::from_gray(68),
                stroke: Color32::from_gray(48),
                window_stroke: Color32::from_gray(60),
            },
            // Matte: dark panels, but buttons and frames clearly lighter than
            // the panel so they read as clickable.
            ThemePreset::Matte => Palette {
                bg: Color32::from_gray(16),
                panel: Color32::from_gray(28),
                window: Color32::from_gray(34),
                faint: Color32::from_gray(36),
                text: Color32::from_gray(210),
                inactive_weak: Color32::from_gray(50),
                inactive_fill: Color32::from_gray(62),
                hovered_weak: Color32::from_gray(70),
                hovered_fill: Color32::from_gray(82),
                stroke: Color32::from_gray(58),
                window_stroke: Color32::from_gray(70),
            },
            ThemePreset::Charcoal => Palette {
                bg: Color32::from_gray(12),
                panel: Color32::from_gray(18),
                window: Color32::from_gray(24),
                faint: Color32::from_gray(26),
                text: Color32::from_gray(214),
                inactive_weak: Color32::from_gray(30),
                inactive_fill: Color32::from_gray(38),
                hovered_weak: Color32::from_gray(44),
                hovered_fill: Color32::from_gray(54),
                stroke: Color32::from_gray(36),
                window_stroke: Color32::from_gray(48),
            },
            ThemePreset::Slate => Palette {
                bg: Color32::from_rgb(22, 26, 32),
                panel: Color32::from_rgb(30, 35, 44),
                window: Color32::from_rgb(36, 42, 53),
                faint: Color32::from_rgb(42, 49, 61),
                text: Color32::from_rgb(204, 210, 220),
                inactive_weak: Color32::from_rgb(45, 52, 64),
                inactive_fill: Color32::from_rgb(51, 60, 75),
                hovered_weak: Color32::from_rgb(60, 71, 88),
                hovered_fill: Color32::from_rgb(71, 84, 103),
                stroke: Color32::from_rgb(52, 62, 77),
                window_stroke: Color32::from_rgb(64, 76, 95),
            },
            ThemePreset::WarmUmber => Palette {
                bg: Color32::from_rgb(28, 24, 22),
                panel: Color32::from_rgb(38, 33, 30),
                window: Color32::from_rgb(46, 40, 36),
                faint: Color32::from_rgb(52, 45, 41),
                text: Color32::from_rgb(218, 210, 204),
                inactive_weak: Color32::from_rgb(54, 47, 43),
                inactive_fill: Color32::from_rgb(64, 56, 51),
                hovered_weak: Color32::from_rgb(76, 67, 61),
                hovered_fill: Color32::from_rgb(88, 77, 70),
                stroke: Color32::from_rgb(62, 54, 49),
                window_stroke: Color32::from_rgb(78, 68, 62),
            },
            // Midnight: deep navy with slightly lighter blue "glass" cards and
            // thin blue-teal outlines, so panels read as layered translucent
            // surfaces over a dark backdrop.
            ThemePreset::Midnight => Palette {
                bg: Color32::from_rgb(7, 11, 22),
                panel: Color32::from_rgb(12, 20, 37),
                window: Color32::from_rgb(16, 28, 50),
                faint: Color32::from_rgb(19, 32, 56),
                text: Color32::from_rgb(208, 216, 228),
                inactive_weak: Color32::from_rgb(22, 37, 64),
                inactive_fill: Color32::from_rgb(30, 50, 84),
                hovered_weak: Color32::from_rgb(33, 54, 90),
                hovered_fill: Color32::from_rgb(42, 67, 108),
                stroke: Color32::from_rgb(31, 52, 78),
                window_stroke: Color32::from_rgb(44, 72, 104),
            },
            // Studio: flat neutral greys, close together, with crisp 1 px
            // edges doing the separating instead of big steps in brightness.
            ThemePreset::Studio => Palette {
                bg: Color32::from_gray(21),
                panel: Color32::from_gray(29),
                window: Color32::from_gray(33),
                faint: Color32::from_gray(35),
                text: Color32::from_gray(204),
                inactive_weak: Color32::from_gray(41),
                inactive_fill: Color32::from_gray(44),
                hovered_weak: Color32::from_gray(52),
                hovered_fill: Color32::from_gray(60),
                stroke: Color32::from_gray(42),
                window_stroke: Color32::from_gray(50),
            },
            // Sculptor: dark charcoal slate panels, concentric clay sliders,
            // card-based brush tiles, and sculpted silver-clay icons.
            ThemePreset::Sculptor => Palette {
                bg: Color32::from_rgb(18, 19, 23),
                panel: Color32::from_rgb(26, 28, 33),
                window: Color32::from_rgb(32, 34, 40),
                faint: Color32::from_rgb(36, 38, 45),
                text: Color32::from_rgb(215, 218, 226),
                inactive_weak: Color32::from_rgb(38, 40, 48),
                inactive_fill: Color32::from_rgb(32, 33, 37),
                hovered_weak: Color32::from_rgb(46, 49, 58),
                hovered_fill: Color32::from_rgb(52, 56, 66),
                stroke: Color32::from_rgb(60, 63, 72),
                window_stroke: Color32::from_rgb(60, 63, 72),
            },
            ThemePreset::StudioLight => Palette {
                bg: Color32::from_gray(245),
                panel: Color32::from_gray(236),
                window: Color32::from_gray(228),
                faint: Color32::from_gray(220),
                text: Color32::from_gray(25),
                inactive_weak: Color32::from_gray(216),
                inactive_fill: Color32::from_gray(205),
                hovered_weak: Color32::from_gray(195),
                hovered_fill: Color32::from_gray(185),
                stroke: Color32::from_gray(190),
                window_stroke: Color32::from_gray(175),
            },
        }
    }
}

/// The font family name for headings: Inter SemiBold.
pub const HEADING_FONT: &str = "Inter SemiBold";

/// Use Inter (SIL Open Font License, `assets/fonts/OFL.txt`) for the
/// interface: Regular for text, SemiBold for headings. egui's own fonts stay
/// behind it for symbols and emoji Inter doesn't have. Done once per context.
pub fn install_fonts(ctx: &egui::Context) {
    let id = egui::Id::unique("oxy_fonts_installed");
    if ctx.data(|d| d.get_temp::<bool>(id)).unwrap_or(false) {
        return;
    }
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "Inter".into(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!("../assets/fonts/Inter-Regular.ttf"))),
    );
    fonts.font_data.insert(
        HEADING_FONT.into(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!("../assets/fonts/Inter-SemiBold.ttf"))),
    );
    let fallback = fonts.families.get(&egui::FontFamily::Proportional).cloned().unwrap_or_default();
    fonts.families.entry(egui::FontFamily::Proportional).or_default().insert(0, "Inter".into());
    let mut heading = vec![HEADING_FONT.to_string(), "Inter".to_string()];
    heading.extend(fallback);
    fonts.families.insert(egui::FontFamily::Name(HEADING_FONT.into()), heading);
    ctx.set_fonts(fonts);
    ctx.data_mut(|d| d.insert_temp(id, true));
}

#[allow(clippy::too_many_arguments)]
pub fn apply_theme(
    ctx: &egui::Context,
    theme: ThemePreset,
    mix: crate::settings::ThemeMix,
    accent: AccentPreset,
    custom_accent: [u8; 3],
    corner_style: CornerStyle,
    slider_size: SliderSize,
    button_color: Option<[u8; 3]>,
    high_contrast: bool,
    ui_scale: f32,
    layout: UiLayout,
    ui_tint_color: Option<[u8; 3]>,
    ui_tint_intensity: f32,
    ui_brightness: f32,
) {
    use crate::settings::{ControlStyle, ShadowStyle};
    let m = metrics(layout);
    // Each part of the look can come from another theme (Theme > Mix).
    let controls = mix.controls(theme);
    let shadows = mix.shadows(theme);
    let theme = mix.colors(theme);
    let is_high_contrast = high_contrast || theme == ThemePreset::HighContrast;
    let accent_rgb = accent.rgb(custom_accent);
    let accent_color = Color32::from_rgb(accent_rgb[0], accent_rgb[1], accent_rgb[2]);

    let mut v = if theme == ThemePreset::StudioLight && !is_high_contrast {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };

    let mut p = theme_palette(theme, is_high_contrast);
    if !is_high_contrast {
        p = p.adjusted(ui_tint_color, ui_tint_intensity, ui_brightness);
    }

    v.panel_fill = p.panel;
    v.window_fill = p.window;
    v.extreme_bg_color = p.bg;
    v.faint_bg_color = p.faint;
    v.override_text_color = Some(p.text);
    v.selection.bg_fill = accent_color.linear_multiply(0.55);
    v.selection.stroke = EStroke::new(1.0, accent_color);
    v.hyperlink_color = accent_color;
    v.text_cursor.stroke.color = p.text;
    v.ime_composition.active_underline_stroke.color = p.text;
    v.ime_composition.inactive_underline_stroke.color = p.text.linear_multiply(0.5);

    // Studio is a little squarer than the other themes at the same corner
    // style (see `widgets::STUDIO_ROUNDING`).
    let studio = controls == ControlStyle::StudioBars && !is_high_contrast;
    let corner = |r: f32| {
        let r = if studio { (r * crate::widgets::STUDIO_ROUNDING).round() } else { r };
        egui::CornerRadius::same(r.min(255.0) as u8)
    };
    let radius = corner(corner_style.radius_pt());
    v.window_corner_radius = corner(corner_style.window_radius_pt());
    v.menu_corner_radius = corner(corner_style.menu_radius_pt());
    v.window_stroke = EStroke::new(1.0, p.window_stroke);

    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = radius;
    }

    if is_high_contrast {
        v.widgets.noninteractive.bg_stroke = EStroke::new(1.0, Color32::WHITE);
        v.widgets.inactive.bg_stroke = EStroke::new(1.0, Color32::from_gray(200));
        v.widgets.hovered.bg_stroke = EStroke::new(1.0, Color32::WHITE);
        v.widgets.active.bg_fill = Color32::WHITE;
        v.widgets.active.weak_bg_fill = Color32::from_gray(200);
    } else {
        v.widgets.noninteractive.bg_stroke = EStroke::new(1.0, p.stroke);
        v.widgets.inactive.weak_bg_fill = p.inactive_weak;
        v.widgets.inactive.bg_fill = p.inactive_fill;
        v.widgets.hovered.weak_bg_fill = p.hovered_weak;
        v.widgets.hovered.bg_fill = p.hovered_fill;
        v.widgets.hovered.bg_stroke = EStroke::new(1.0, accent_color.linear_multiply(0.7));
        v.widgets.active.weak_bg_fill = accent_color.linear_multiply(0.6);
        v.widgets.active.bg_fill = accent_color;
        if controls == ControlStyle::StudioBars {
            // Bar sliders: a dark bar, a quiet fill up to the value and a thin
            // handle that turns to the accent while hovered or dragged. The
            // accent otherwise marks only what is selected or active.
            v.slider_trailing_fill = true;
            v.handle_shape = egui::style::HandleShape::Rect { aspect_ratio: 0.3 };
            v.selection.bg_fill = Color32::from_gray(72);
            v.selection.stroke = EStroke::new(1.0, accent_color);
            v.widgets.inactive.bg_fill = Color32::from_gray(38);
            v.widgets.inactive.bg_stroke = EStroke::new(1.0, Color32::from_gray(46));
            v.widgets.hovered.bg_fill = accent_color.linear_multiply(0.85);
        }
        if theme == ThemePreset::Studio {
            v.widgets.open.bg_stroke = EStroke::new(1.0, Color32::from_gray(64));
            v.weak_text_color = Some(Color32::from_gray(140));
        }
        if theme == ThemePreset::Midnight {
            // Glass look: every control has a thin light-blue rim.
            v.widgets.inactive.bg_stroke = EStroke::new(1.0, Color32::from_rgb(46, 74, 110));
            v.widgets.open.bg_stroke = EStroke::new(1.0, Color32::from_rgb(58, 92, 134));
            v.weak_text_color = Some(Color32::from_rgb(143, 160, 184));
        }
        match shadows {
            // A tight, faint shadow: windows and menus sit just off the
            // panels rather than floating above them.
            ShadowStyle::Studio => {
                let shadow = egui::Shadow { offset: [0, 2], blur: 6, spread: 0, color: Color32::from_black_alpha(70) };
                v.window_shadow = shadow;
                v.popup_shadow = egui::Shadow { offset: [0, 1], blur: 4, ..shadow };
            }
            // Windows and menus float on a soft, wide shadow.
            ShadowStyle::Midnight => {
                let shadow =
                    egui::Shadow { offset: [0, 10], blur: 28, spread: 0, color: Color32::from_black_alpha(150) };
                v.window_shadow = shadow;
                v.popup_shadow = egui::Shadow { offset: [0, 6], blur: 18, ..shadow };
            }
            ShadowStyle::Standard => {}
        }
    }
    // A custom button color replaces the theme's fill for buttons and other
    // controls, a little lighter on hover; high contrast keeps its own. The
    // "open" fill is left alone: egui also paints window title bars with it.
    if let Some([r, g, b]) = button_color.filter(|_| !is_high_contrast) {
        let fill = Color32::from_rgb(r, g, b);
        let hover = Color32::from_rgb(
            r.saturating_add(((255 - r) as f32 * 0.15) as u8),
            g.saturating_add(((255 - g) as f32 * 0.15) as u8),
            b.saturating_add(((255 - b) as f32 * 0.15) as u8),
        );
        v.widgets.inactive.weak_bg_fill = fill;
        v.widgets.hovered.weak_bg_fill = hover;
    }
    // Bold and highlighted text (egui's "strong" text, hovered and pressed
    // controls) is white in egui's dark style; on these dark panels that is
    // harsh, so it's the theme's text color brightened a little instead.
    if !is_high_contrast && theme != ThemePreset::StudioLight {
        let strong = p.text.lerp_to_gamma(Color32::WHITE, 0.4);
        v.widgets.active.fg_stroke.color = strong;
        v.widgets.hovered.fg_stroke.color = strong;
        v.widgets.open.fg_stroke.color = strong;
    }
    install_fonts(ctx);
    ctx.set_visuals(v);
    crate::widgets::set_studio_style(controls == ControlStyle::StudioBars && !is_high_contrast);
    crate::widgets::set_sculptor_style(controls == ControlStyle::SculptorClay && !is_high_contrast);
    ctx.all_styles_mut(|s| {
        s.interaction.show_tooltips_only_when_still = false;
        s.interaction.tooltip_delay = 0.2;
        s.interaction.tooltip_grace_time = 0.2;
        s.spacing.item_spacing = m.item_spacing;
        s.spacing.button_padding = m.button_padding;
        s.spacing.interact_size.y = m.interact_height;
        s.spacing.slider_width = m.slider_width;
        let normal_rail = normal_rail_height(layout, controls != ControlStyle::Standard && !is_high_contrast);
        if layout == UiLayout::Touch {
            // Fatter scroll bars are easier to hit with a finger.
            s.spacing.scroll.bar_width = 14.0;
            s.spacing.icon_width = 22.0;
            s.spacing.icon_width_inner = 14.0;
        }
        s.spacing.slider_rail_height = slider_size.rail_height(normal_rail, m.interact_height);
        // egui pads a window's title bar with this same margin above and
        // below the title, so it is kept modest; a finger-sized title bar
        // still comes from the larger Touch heading.
        s.spacing.window_margin = egui::Margin::same(if layout == UiLayout::Touch { 11 } else { 9 });
        s.spacing.menu_margin = egui::Margin::same(8);
        s.spacing.indent = 14.0;
        use egui::{FontFamily, FontFamily::Proportional, FontId, TextStyle};
        s.text_styles.insert(TextStyle::Heading, FontId::new(m.heading, FontFamily::Name(HEADING_FONT.into())));
        s.text_styles.insert(TextStyle::Body, FontId::new(m.body, Proportional));
        s.text_styles.insert(TextStyle::Button, FontId::new(m.body, Proportional));
        s.text_styles.insert(TextStyle::Small, FontId::new(m.small, Proportional));
    });
    ctx.set_zoom_factor(ui_scale);
}

/// A right-click command on a piece row in the Pieces list (#414).
#[derive(Clone, Copy, PartialEq)]
enum TreeAction {
    Select,
    Join,
    Merge,
    JoinPicked,
    MergePicked,
    SplitLoose,
    SplitGroups,
}

fn busy_job(ed: &mut Editor) -> bool {
    if ed.job.is_some() {
        ed.status = "Wait for the running operation to finish first".into();
        return true;
    }
    false
}

/// Draw all panels. Returns a UI action and the remaining canvas rect (points).
pub fn draw(ui: &mut Ui, ed: &mut Editor) -> (Option<UiAction>, egui::Rect) {
    if !ed.shot_navigation_active() && !ui.input(|input| input.pointer.primary_down()) {
        ed.finish_shot_edit();
    }
    let mut action = None;
    let busy = ed.job.is_some();
    ed.preview_matcap = None;
    ed.matcap_color_preview = None;
    ed.preview_piece_material = None;
    // With pen panel gestures on (RFC 0015) a pen drag over a label scrolls
    // the panel, so labels don't start a text selection then.
    let selectable = !ed.pen_panels_active();
    widgets::set_brush_clay(ed.brush_icon_rgb());
    if ui.ctx().global_style().interaction.selectable_labels != selectable {
        ui.ctx().all_styles_mut(|s| s.interaction.selectable_labels = selectable);
    }

    let own_bar = ed.own_title_bar;
    let workspace_layout = ed.layout == UiLayout::Workspaces;
    let mut command_in_menu = false;
    // On macOS the menus are in the menu bar at the top of the screen.
    if !ed.native_menu_bar {
        egui::Panel::top("menu").show(ui, |ui| {
            // With OxyBrush's own title bar (RFC 0028) the bar's empty part
            // moves the window: an area under the menus, which take their
            // clicks first.
            let bar_sense = if own_bar { egui::Sense::click_and_drag() } else { egui::Sense::hover() };
            let bar = ui
                .scope_builder(egui::UiBuilder::new().sense(bar_sense), |ui| {
                    egui::MenuBar::new().ui(ui, |ui| {
                        if own_bar {
                            let mark = widgets::cached_texture(ui.ctx(), "beta-menu-mark", || {
                                let png = include_bytes!("../../../packaging/icons/oxybrush-menu.png");
                                crate::matcaps::decode_png(png).map_or_else(
                                    |_| egui::ColorImage::filled([1, 1], Color32::TRANSPARENT),
                                    |(w, h, rgba)| {
                                        egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba)
                                    },
                                )
                            });
                            ui.add(egui::Image::new((mark.id(), egui::vec2(16.0, 16.0))).alt_text("OxyBrush Beta"));
                        }
                        tips::menu(ui, "File", plain::FILE, |ui| {
                            tips::menu(ui, "New", plain::NEW, |ui| {
                                for (label, which, cmd) in [
                                    ("Sphere", "sphere", Cmd::NewSphere),
                                    ("Cube", "cube", Cmd::NewCube),
                                    ("Plane", "plane", Cmd::NewPlane),
                                    ("Human (female)", "human_female", Cmd::NewHumanFemale),
                                    ("Human (male)", "human_male", Cmd::NewHumanMale),
                                    ("Empty scene", "empty", Cmd::NewEmpty),
                                ] {
                                    if tips::button(ui, label, cmd).clicked() {
                                        ed.request(Pending::New(which));
                                    }
                                }
                            });
                            if tips::button_km(ui, &ed.keymap, "New project", Cmd::NewTab).clicked() {
                                ed.request_new_tab();
                            }
                            if tips::button_km(ui, &ed.keymap, "Open…", Cmd::Open).clicked() {
                                action = Some(UiAction::Open);
                            }
                            ui.add_enabled_ui(!ed.recent_files.is_empty(), |ui| {
                                tips::menu(ui, "Open recent", plain::OPEN_RECENT, |ui| recent_menu(ui, ed));
                            });
                            if tips::button_km(ui, &ed.keymap, "Import mesh as piece…", Cmd::Import).clicked() {
                                action = Some(UiAction::Import);
                            }
                            ui.separator();
                            if tips::button_km(ui, &ed.keymap, "Save", Cmd::Save).clicked() {
                                action = Some(UiAction::Save);
                            }
                            if tips::button_km(ui, &ed.keymap, "Save as…", Cmd::SaveAs).clicked() {
                                action = Some(UiAction::SaveAs);
                            }
                            if tips::button_on(ui, ed.can_revert(), "Revert", Cmd::Revert).clicked() {
                                ed.revert();
                            }
                            if tips::button_km(ui, &ed.keymap, "Close this project", Cmd::CloseTab).clicked() {
                                ed.request_close_tab(ed.active_document);
                            }
                            if ed.send_back_available()
                                && tips::button(ui, "Send back to OxyCharacter", Cmd::SendBack).clicked()
                            {
                                ed.send_back();
                            }
                            if let Some(app) = ed.bridge.as_ref().map(|b| b.app().to_owned()) {
                                if ui.button(format!("Send back to {app}")).on_hover_text(plain::LINK_SEND).clicked() {
                                    ed.send_back_link(false);
                                }
                                if ui
                                    .button(format!("Send back to {app} and close"))
                                    .on_hover_text(plain::LINK_SEND_CLOSE)
                                    .clicked()
                                {
                                    ed.send_back_link(true);
                                }
                            }
                            if tips::button_on_km(
                                ui,
                                &ed.keymap,
                                ed.scene.pieces.iter().any(|p| p.visible),
                                "Export visible…",
                                Cmd::Export,
                            )
                            .clicked()
                            {
                                action = Some(UiAction::Export);
                            }
                            ui.menu_button(format!("Export type: .{}", ed.export_format.extension()), |ui| {
                                for f in crate::editor::ExportFormat::ALL {
                                    ui.radio_value(&mut ed.export_format, f, f.label());
                                }
                                if ed.export_format == crate::editor::ExportFormat::Threemf {
                                    ui.separator();
                                    ui.label(format!(
                                        "3MF uses {} mm per unit (Preferences > Units / 3D print).",
                                        ed.print_scale_mm_per_unit
                                    ));
                                }
                            })
                            .response
                            .on_hover_text(
                                "The file type Export proposes. A different extension typed in the dialog wins.",
                            );
                            ui.menu_button(format!("glTF compression: {}", ed.gltf_compression.key()), |ui| {
                                gltf_compression_choice(ui, ed);
                            })
                            .response
                            .on_hover_text("How .glb and .gltf exports are compressed. Also in Preferences > General.");
                            if ui.button("Export screenshot…").clicked() {
                                ed.open_screenshot_export();
                            }
                            ui.separator();
                            if tips::button(ui, "Run Python script…", Cmd::RunScript).clicked() {
                                ed.request_run_script = true;
                            }
                            ui.separator();
                            if tips::button(ui, "Quit", Cmd::Quit).clicked() {
                                ed.request(Pending::Quit);
                            }
                        });
                        tips::menu(ui, "Edit", plain::EDIT, |ui| {
                            if tips::button_on_km(ui, &ed.keymap, ed.can_undo(), "Undo", Cmd::Undo).clicked() {
                                ed.undo();
                            }
                            if tips::button_on_km(ui, &ed.keymap, ed.can_redo(), "Redo", Cmd::Redo).clicked() {
                                ed.redo();
                            }
                            ui.separator();
                            if tips::button_on_km(
                                ui,
                                &ed.keymap,
                                !ed.scene.pieces.is_empty(),
                                "Copy piece",
                                Cmd::CopyPiece,
                            )
                            .clicked()
                            {
                                ed.copy_pieces();
                            }
                            if tips::button_on_km(
                                ui,
                                &ed.keymap,
                                !ed.piece_clipboard.is_empty(),
                                "Paste piece",
                                Cmd::PastePiece,
                            )
                            .clicked()
                            {
                                ed.paste_pieces();
                            }
                            let reopen = ed.can_reopen_last_stroke();
                            let replay = ed.can_replay_last_stroke();
                            tips::menu(ui, "Last stroke", plain::LAST_STROKE, |ui| {
                                use crate::editor::LastStrokeAs as As;
                                if tips::button_on_km(ui, &ed.keymap, replay, "Replay", Cmd::ReplayLastStroke).clicked()
                                {
                                    ed.replay_last_stroke();
                                }
                                if tips::button_on_km(ui, &ed.keymap, reopen, "Edit as curve", Cmd::LastStrokeAsCurve)
                                    .clicked()
                                {
                                    ed.reopen_last_stroke(As::Curve);
                                }
                                if tips::button_on(ui, reopen, "Use as Curve Move curve", Cmd::LastStrokeAsCurveMove)
                                    .clicked()
                                {
                                    ed.reopen_last_stroke(As::CurveMove);
                                }
                                if tips::button_on(ui, reopen, "Use as tube path", Cmd::LastStrokeAsTube).clicked() {
                                    ed.reopen_last_stroke(As::Tube);
                                }
                            });
                            if ed.undo_per_piece {
                                // Ctrl+Z works on the active piece; the whole-scene undo stays reachable here.
                                if ui
                                    .add_enabled(ed.history.can_undo(), egui::Button::new("Undo in whole scene"))
                                    .clicked()
                                {
                                    ed.undo_scene();
                                }
                                if ui
                                    .add_enabled(ed.history.can_redo(), egui::Button::new("Redo in whole scene"))
                                    .clicked()
                                {
                                    ed.redo_scene();
                                }
                            } else {
                                if tips::button_on_km(
                                    ui,
                                    &ed.keymap,
                                    ed.history.can_undo(),
                                    "Undo on this piece",
                                    Cmd::UndoPiece,
                                )
                                .clicked()
                                {
                                    ed.undo_piece();
                                }
                                if tips::button_on_km(
                                    ui,
                                    &ed.keymap,
                                    ed.history.can_redo(),
                                    "Redo on this piece",
                                    Cmd::RedoPiece,
                                )
                                .clicked()
                                {
                                    ed.redo_piece();
                                }
                            }
                            ui.separator();
                            if tips::button_km(ui, &ed.keymap, "Command palette…", Cmd::Palette).clicked() {
                                ed.palette =
                                    Some(crate::palette::Palette::new(crate::palette::PaletteMode::Everything));
                            }
                            if tips::button_km(ui, &ed.keymap, "Find brush…", Cmd::FindBrush).clicked() {
                                ed.palette = Some(crate::palette::Palette::new(crate::palette::PaletteMode::Brushes));
                            }
                            ui.separator();
                            if tips::button_km(ui, &ed.keymap, "Preferences…", Cmd::Preferences).clicked() {
                                ed.open_settings(crate::editor::SettingsTab::General);
                            }
                        });
                        for (menu, tip) in [
                            (DockMenu::Pieces, plain::PIECES),
                            (DockMenu::Mesh, plain::MESH),
                            (DockMenu::Tools, plain::TOOLS),
                            (DockMenu::Groups, plain::GROUPS),
                            (DockMenu::Mask, plain::MASK),
                            (DockMenu::View, plain::VIEW),
                        ] {
                            tips::menu(ui, menu.label(), tip, |ui| {
                                dock_header(ui, ed, menu);
                                dock_menu_contents(ui, ed, menu, busy);
                            });
                        }
                        tips::menu(ui, "Plugins", plain::PLUGINS_MENU, |ui| crate::wasm_plugins::plugins_menu(ui, ed));
                        ui.menu_button("Custom", |ui| {
                            for item in crate::menu_model::custom_menu(ed) {
                                draw_menu_node(ui, ed, item, &mut action);
                            }
                        });
                        tips::menu(ui, "Help", plain::HELP, |ui| help_menu(ui, ed));
                        if own_bar {
                            // The project name over empty bar that moves the window,
                            // then the window buttons (RFC 0028).
                            let title = ed.title();
                            crate::title_bar::title_and_buttons(ui, ed, &title, |ui, ed| {
                                if workspace_layout {
                                    command_in_menu = workspaces::find_command(ui, ed, crate::title_bar::MIN_DRAG);
                                }
                            });
                        } else if workspace_layout {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                command_in_menu = workspaces::find_command(ui, ed, 0.0);
                            });
                        }
                    });
                })
                .response;
            if own_bar {
                crate::title_bar::bar_background(&bar, ed);
            }
        });
    }
    if own_bar {
        crate::title_bar::resize_edges(ui, ed);
    }

    apply_arrangement(ui.ctx(), ed);
    let workspace_layout = ed.layout == UiLayout::Workspaces;
    let inline_scene = if workspace_layout {
        let inline_scene = workspaces::toolbar(ui, ed, !command_in_menu);
        crate::custom_menus::toolbar(ui, ed, &mut action);
        inline_scene
    } else {
        tab_bar(ui, ed);
        toolbar(ui, ed);
        false
    };
    status_bar(ui, ed);

    if ed.show_panels && workspace_layout {
        dock_trays(ui, ed, busy);
        workspaces::docks(ui, ed, busy, inline_scene);
    } else if ed.show_panels {
        let m = metrics(ed.layout);
        // Panel ids include the layout and position so each arrangement
        // starts at its own default size.
        let key = format!("{:?}_{:?}_{:?}_{}", ed.layout, ed.shelf, ed.panels, ed.narrow_shelf);
        // Outer panels first: the shelf sits at the window edge, the settings
        // panel and view strip inside it when they share a side.
        match ed.shelf {
            ShelfPosition::Bottom => {
                let height = if ed.layout == UiLayout::Touch { 160.0 } else { 104.0 };
                egui::Panel::bottom(format!("shelf_{key}")).resizable(false).exact_size(height).show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        current_tiles(ui, ed, false);
                        if ed.poly_edit.is_some() {
                            ui.vertical(|ui| poly_mode_buttons(ui, ed, false));
                        }
                        selection_picker(ui, ed);
                        if ed.layout == UiLayout::Touch {
                            ui.vertical(|ui| touch_modifier_buttons(ui, ed, 92.0));
                        }
                        ui.separator();
                        egui::ScrollArea::horizontal().show(ui, |ui| brush_shelf(ui, ed, true));
                    });
                });
            }
            side => {
                let panel = if side == ShelfPosition::Left {
                    egui::Panel::left(format!("shelf_{key}"))
                } else {
                    egui::Panel::right(format!("shelf_{key}"))
                };
                // One narrow column: just wider than a tile, plus a scroll bar.
                let panel = if ed.narrow_shelf {
                    panel.exact_size(narrow_shelf_width(ed.layout))
                } else {
                    panel.default_size(m.shelf_width)
                };
                panel.resizable(false).show(ui, |ui| {
                    ui.add_space(6.0);
                    current_tiles(ui, ed, ed.narrow_shelf);
                    poly_mode_buttons(ui, ed, ed.narrow_shelf);
                    selection_picker(ui, ed);
                    ui.add_space(4.0);
                    if ed.layout == UiLayout::Touch {
                        // Always visible: there are no modifier keys on a tablet.
                        if ed.narrow_shelf {
                            let w = ui.available_width();
                            ui.vertical(|ui| touch_modifier_buttons(ui, ed, w));
                        } else {
                            let w = (ui.available_width() - 12.0) / 3.0;
                            ui.horizontal(|ui| touch_modifier_buttons(ui, ed, w));
                        }
                    }
                    ui.separator();
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| brush_shelf(ui, ed, false));
                });
            }
        }

        let inspector_panel = match ed.panels {
            PanelSide::Right => egui::Panel::right(format!("inspector_{key}")),
            PanelSide::Left => egui::Panel::left(format!("inspector_{key}")),
        };
        if ed.show_inspector {
            let mut max_w = (ui.ctx().input(|i| i.viewport_rect()).width() * 0.45).clamp(m.inspector_width, 500.0);
            let opposite_tray = ed.menu_docks.iter().flatten().any(|side| *side != ed.panels);
            if opposite_tray {
                max_w = max_w.min((ui.available_width() - m.strip_width - 270.0).max(180.0));
            }
            let remembered = ed.inspector_width;
            let preferred = if remembered >= 180.0 && (remembered <= max_w || opposite_tray) {
                remembered
            } else {
                m.inspector_width
            };
            let default_w = preferred.min(max_w);
            let panel_r = inspector_panel.resizable(true).min_size(180.0).max_size(max_w).default_size(default_w).show(
                ui,
                |ui| {
                    // Fill the panel's width whatever is open: a scroll area that
                    // shrinks to its content made the panel grow and shrink as
                    // sections opened and closed (#80). Dragging its edge still
                    // resizes it; the width is remembered in settings.
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| inspector(ui, ed, busy));
                },
            );
            let w = panel_r.response.rect.width();
            let limited = opposite_tray && remembered > max_w && w >= max_w - 0.5;
            if !limited && (180.0..=500.0).contains(&w) && (w - remembered).abs() > 0.5 {
                ed.inspector_width = w;
            }
        }
        dock_trays(ui, ed, busy);
        view_strip(ui, ed);
    }
    let gnm_docked = workspace_layout && crate::gnm_ui::dock(ui, ed);
    menu_dock::drop_targets(ui.ctx(), ed);

    if std::mem::take(&mut ed.request_load_alpha) {
        action = Some(UiAction::LoadAlpha);
    }
    if std::mem::take(&mut ed.request_load_vdm) {
        action = Some(UiAction::LoadVdmExr);
    }
    if std::mem::take(&mut ed.request_bake_vdm) {
        action = Some(UiAction::BakeVdmExr);
    }
    if std::mem::take(&mut ed.request_export_alpha) {
        action = Some(UiAction::ExportAlpha);
    }
    if std::mem::take(&mut ed.request_load_matcap) {
        action = Some(UiAction::LoadMatcap);
    }
    if std::mem::take(&mut ed.request_import_preset) {
        action = Some(UiAction::ImportBrush);
    }
    if ed.request_export_preset.is_some() {
        action = Some(UiAction::ExportBrush);
    }
    if std::mem::take(&mut ed.request_import_keymap) {
        action = Some(UiAction::ImportKeymap);
    }
    if std::mem::take(&mut ed.request_export_keymap) {
        action = Some(UiAction::ExportKeymap);
    }
    if std::mem::take(&mut ed.request_import_layout) {
        action = Some(UiAction::ImportWorkspaceLayout);
    }
    if std::mem::take(&mut ed.request_export_layout) {
        action = Some(UiAction::ExportWorkspaceLayout);
    }
    if std::mem::take(&mut ed.request_run_script) {
        action = Some(UiAction::RunScript);
    }
    if std::mem::take(&mut ed.request_install_addon) {
        action = Some(UiAction::InstallAddon);
    }
    dialogs(ui, ed, &mut action);
    workspaces::profile_dialog(ui.ctx(), ed);
    crate::deform_ui::deform_window(ui.ctx(), ed);
    crate::decimate_ui::window(ui.ctx(), ed);
    crate::live_boolean_ui::window(ui.ctx(), ed);
    crate::oxyremesh_ui::window(ui.ctx(), ed);
    crate::subdivide_project_ui::window(ui.ctx(), ed);
    crate::sdf_ui::window(ui.ctx(), ed);
    crate::measure_ui::window(ui.ctx(), ed);
    crate::brush_shelves::window(ui.ctx(), ed);
    crate::custom_menus::window(ui.ctx(), ed);
    crate::custom_menus::shortcut_popup(ui, ed, &mut action);
    crate::cloth_ui::window(ui.ctx(), ed);
    if crate::surface_noise_ui::surface_noise_window(ui.ctx(), ed) {
        action = Some(UiAction::LoadSurfaceNoiseAlpha);
    }
    crate::oxymorph::window(ui.ctx(), ed, &mut action);
    crate::scale_cover_ui::scale_cover_window(ui.ctx(), ed);
    crate::color_filter_ui::color_filter_window(ui.ctx(), ed);
    crate::living_ui::window(ui.ctx(), ed);
    if let Some(patch) = crate::living::patches::window(ui.ctx(), ed) {
        action = Some(patch);
    }
    wireframe_window(ui.ctx(), ed);
    crate::lights_ui::window(ui.ctx(), ed);
    crate::wasm_plugins::panels(ui.ctx(), ed);
    crate::tube_ui::window(ui.ctx(), ed);
    crate::oxyspheres_ui::window(ui.ctx(), ed);
    crate::rig_pose::window(ui.ctx(), ed);
    if workspace_layout && workspaces::retopo_is_docked(ed) {
        crate::retopo_ui::finish_on_escape(ui.ctx(), ed);
    } else {
        crate::retopo_ui::window(ui.ctx(), ed);
    }
    crate::polyedit_ui::window(ui.ctx(), ed);
    crate::primitive_ui::window(ui.ctx(), ed);
    if !gnm_docked {
        crate::gnm_ui::window(ui.ctx(), ed);
    }
    if let Some(file) = crate::svg_ui::window(ui.ctx(), ed) {
        action = Some(UiAction::LoadTextGeometry(file));
    }
    settings_window(ui.ctx(), ed);
    print_tools_dialog(ui.ctx(), ed);
    mesh_diagnostics_dialog(ui.ctx(), ed);
    import_inspection_dialog(ui.ctx(), ed);
    crate::guide::window(ui.ctx(), ed);
    focal_length_window(ui.ctx(), ed);
    shading_window(ui.ctx(), ed);
    symmetry_window(ui.ctx(), ed);
    if crate::references::window(ui.ctx(), ed, &mut action) {
        action = Some(UiAction::LoadReference);
    }
    keymap::window(ui.ctx(), ed);
    if let Some(a) = crate::palette::window(ui.ctx(), ed) {
        action = Some(a);
    }

    let canvas = ed.uv_view_canvas(ui, ui.available_rect_before_wrap());
    crate::viewport_image::paint(ui, ed, canvas);
    if ed.patch_comparing() {
        oxymorph_panes(
            ui,
            canvas,
            crate::oxymorph::ComparePane::Mix,
            ed.pixels_per_point,
            ["Mine", "Merged", "Theirs"],
        );
    } else if let Some((pane, _)) = ed.oxymorph_comparison() {
        oxymorph_panes(ui, canvas, pane, ed.pixels_per_point, ["A", "Mix", "B"]);
    } else {
        split_view_overlay(ui, ed, canvas);
    }
    crate::shot_preview::tick(ui.ctx(), ed);
    let viewing_shot = ed.viewing_shot().is_some();
    // Overlays: keep them out of the way of the welcome window.
    if !ed.show_welcome && !viewing_shot {
        if ed.show_panels {
            orientation_gizmo(ui.ctx(), ed, canvas);
        }
        if ed.quick_bar != QuickBar::Toolbar && !matches!(ed.layout, UiLayout::Workstation | UiLayout::Workspaces) {
            floating_quick_bar(ui.ctx(), ed, canvas);
        }
        crate::parts_ui::show_parts_bin_drawer(ui.ctx(), ed, canvas);
    }
    crate::parts_ui::show_placement_choice_dialog(ui.ctx(), ed);
    crate::parts_ui::show_move_window(ui.ctx(), ed);
    crate::living_ui::save_back_confirm(ui.ctx(), ed);
    quick_menu(ui.ctx(), ed);
    brush_key_prompt(ui.ctx(), ed, canvas);
    pointer_slider(ui.ctx(), ed);
    let measuring = crate::measure_ui::active(ed);
    let guiding_remesh = crate::oxyremesh_ui::viewport_active(ed);
    if !ed.show_welcome && !viewing_shot && ed.current_patch_preview().is_none() && !measuring && !guiding_remesh {
        transform_gizmo(ui.ctx(), ed, canvas);
        crate::gnm_ui::viewport::overlay(ui, ed, canvas);
    }
    crate::references::alignment_overlay(ui, ed, canvas);
    crate::texture_stencil::overlay(ui, ed, canvas);
    crate::texture_bake::tick(ed, ui.ctx());
    draw_curve(ui, ed, canvas);
    if viewing_shot {
        crate::shot_camera::overlay(ui, ed, canvas);
    } else {
        draw_symmetry_planes(ui, ed, canvas);
        if !measuring && !guiding_remesh && !crate::sdf_ui::viewport_active(ed) {
            draw_brush_cursor(ui, ed, canvas);
        }
    }
    draw_select_curve(ui, ed, canvas);
    crate::lights_ui::markers(ui, ed, canvas);
    ed.update_plugin_overlays();
    ed.update_plugin_previews();
    crate::wasm_plugins::draft_navigation_dialog(ui.ctx(), ed);
    crate::wasm_plugins::overlays(ui, ed, canvas);
    crate::tube_ui::overlay(ui, ed, canvas);
    crate::oxyspheres_ui::overlay(ui, ed, canvas);
    crate::retopo_ui::overlay(ui, ed, canvas);
    if !viewing_shot {
        crate::fur::overlay(ui, ed, canvas);
        crate::rig_pose::overlay(ui, ed, canvas);
        crate::cloth_ui::overlay(ui, ed, canvas);
        crate::sdf_ui::overlay(ui, ed, canvas);
    }
    crate::polyedit_ui::overlay(ui, ed, canvas);
    draw_poly_area_outline(ui, ed, canvas);
    crate::measure_ui::overlay(ui, ed, canvas);
    crate::oxyremesh_ui::overlay(ui, ed, canvas);
    remesh_density_overlay(ui, ed, canvas);
    tips::show_pinned(ui.ctx());
    if let Some(options) = screenshot_dialog(ui.ctx(), ed) {
        action = Some(UiAction::ExportScreenshot(options));
    }
    if let Some(output) = ed.shot_preview.save_requested.take()
        && action.is_none()
    {
        action = Some(UiAction::SaveShot(output));
    }
    if std::mem::take(&mut ed.shot_preview.export_viewport_requested) && action.is_none() {
        action = Some(UiAction::ExportCameraViewport);
    }
    if let Some(request) = ed.shot_preview.texture_requested.take()
        && action.is_none()
    {
        action = Some(UiAction::LoadRenderTexture(request));
    }
    if action.is_none() && std::mem::take(&mut ed.load_vertex_paint_image) {
        action = Some(UiAction::LoadVertexPaintImage);
    }
    if action.is_none() && std::mem::take(&mut ed.texture_stencil.load_requested) {
        action = Some(UiAction::LoadStencil);
    }
    if action.is_none()
        && let Some(material) = ed.export_paint_texture.take()
    {
        action = Some(UiAction::ExportPaintTexture { material });
    }
    if action.is_none() && ed.character_handoff.is_some() {
        action = Some(UiAction::ContinueCharacter);
    }
    (action, canvas)
}

fn screenshot_dialog(ctx: &egui::Context, ed: &mut Editor) -> Option<crate::snapshot::Options> {
    use crate::snapshot::{Area, Format};
    let options = ed.screenshot_options.as_mut()?;
    let mut save = false;
    let mut cancel = false;
    let modal = egui::Modal::new(egui::Id::unique("export_screenshot")).show(ctx, |ui| {
        ui.heading("Export screenshot");
        ui.horizontal(|ui| {
            ui.label("Capture");
            ui.selectable_value(&mut options.area, Area::Viewport, "Viewport");
            ui.selectable_value(&mut options.area, Area::Window, "Full window");
        });
        ui.horizontal(|ui| {
            ui.label("Format");
            for format in [Format::Png, Format::Jpeg, Format::WebP] {
                ui.selectable_value(&mut options.format, format, format.label());
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            save = ui.button("Save image…").clicked();
            cancel = ui.button("Cancel").clicked();
        });
    });
    if save {
        ed.screenshot_options.take()
    } else {
        if cancel || modal.should_close() {
            ed.screenshot_options = None;
        }
        None
    }
}

/// Accent rim on the active pane and a drag strip on the divider.
fn oxymorph_panes(ui: &Ui, canvas: egui::Rect, active: crate::oxymorph::ComparePane, ppp: f32, labels: [&str; 3]) {
    use crate::oxymorph::ComparePane;

    let full = [canvas.min.x * ppp, canvas.min.y * ppp, canvas.width() * ppp, canvas.height() * ppp];
    for (pane, name) in ComparePane::ALL.into_iter().zip(labels) {
        let [x, y, w, h] = pane.rect(full);
        let rect = egui::Rect::from_min_size(egui::pos2(x, y) / ppp, egui::vec2(w, h) / ppp);
        let painter = ui.painter_at(rect);
        if pane == active {
            painter.rect_stroke(
                rect.shrink(1.0),
                0.0,
                EStroke::new(2.0, ui.visuals().selection.bg_fill),
                egui::StrokeKind::Inside,
            );
        }
        let label = painter.layout_no_wrap(name.into(), egui::FontId::proportional(14.0), Color32::WHITE);
        let pos = rect.left_bottom() + egui::vec2(12.0, -12.0 - label.size().y);
        painter.rect_filled(
            egui::Rect::from_min_size(pos, label.size()).expand2(egui::vec2(6.0, 3.0)),
            4.0,
            Color32::from_black_alpha(165),
        );
        painter.galley(pos, label, Color32::WHITE);
    }
}

fn split_view_overlay(ui: &Ui, ed: &Editor, canvas: egui::Rect) {
    if !ed.split.is_split() {
        return;
    }
    let ppp = ed.pixels_per_point.max(1e-3);
    let full = [canvas.min.x * ppp, canvas.min.y * ppp, canvas.width() * ppp, canvas.height() * ppp];
    let panes = crate::split_view::pane_rects(ed.split, full, ed.split_ratio);
    let active = panes[ed.active_pane as usize];
    let to_points =
        |r: [f32; 4]| egui::Rect::from_min_size(egui::pos2(r[0] / ppp, r[1] / ppp), egui::vec2(r[2] / ppp, r[3] / ppp));
    let accent = ui.visuals().selection.bg_fill;
    ui.painter().rect_stroke(
        to_points(active).shrink(1.0),
        0.0,
        egui::Stroke::new(2.0, accent),
        egui::StrokeKind::Inside,
    );
    // Divider line.
    let a = to_points(panes[0]);
    let b = to_points(panes[1]);
    let (p0, p1) = match ed.split {
        crate::split_view::SplitLayout::LeftRight => {
            let x = (a.max.x + b.min.x) * 0.5;
            (egui::pos2(x, a.min.y), egui::pos2(x, a.max.y))
        }
        crate::split_view::SplitLayout::TopBottom => {
            let y = (a.max.y + b.min.y) * 0.5;
            (egui::pos2(a.min.x, y), egui::pos2(a.max.x, y))
        }
        crate::split_view::SplitLayout::Off => return,
    };
    ui.painter().line_segment([p0, p1], egui::Stroke::new(1.0, accent.gamma_multiply(0.6)));
}

fn settings_window(ctx: &egui::Context, ed: &mut Editor) {
    if !ed.show_settings {
        return;
    }
    let mut open = true;
    let window_id = egui::Id::unique("oxy_preferences");
    let mut window = egui::Window::new("Preferences").id(window_id);
    // After the interface scale changed, keep the window where it was on
    // the screen: its position is stored in points, which just changed size.
    if let Some(from) = ed.ui_scale_from.take()
        && let Some(rect) = ctx.memory(|m| m.area_rect(window_id))
        && ed.ui_scale > 0.0
    {
        window = window.current_pos(rect.min * (from / ed.ui_scale));
    }
    window
        .open(&mut open)
        .resizable(true)
        .collapsible(false)
        .default_size(egui::vec2(780.0, 520.0))
        .min_size(egui::vec2(600.0, 400.0))
        .show(ctx, |ui| {
            ui.horizontal_top(|ui| {
                // Left category navigation
                ui.vertical(|ui| {
                    ui.set_width(140.0);
                    ui.add_space(4.0);
                    for tab in crate::editor::SettingsTab::ALL {
                        let selected = ed.settings_tab == tab;
                        let text = tab.label();
                        let tip = match tab {
                            crate::editor::SettingsTab::General => plain::SETTINGS,
                            crate::editor::SettingsTab::Pen => plain::PEN_SETTINGS,
                            crate::editor::SettingsTab::Interface => {
                                "Theme, colors, layout presets, UI scaling and shelf options"
                            }
                            crate::editor::SettingsTab::Plugins => plain::PLUGINS,
                            crate::editor::SettingsTab::Keymap => plain::KEYMAP_SETTINGS,
                            crate::editor::SettingsTab::Agent => plain::AGENT_ENABLED,
                            crate::editor::SettingsTab::Updates => plain::UPDATES,
                        };
                        let btn = ui
                            .add_sized([130.0, 28.0], egui::Button::selectable(selected, RichText::new(text).strong()));
                        if tips::hover(btn, tip).clicked() {
                            ed.settings_tab = tab;
                        }
                    }
                });
                ui.separator();
                // Right content panel - explicitly vertical
                ui.vertical(|ui| {
                    egui::ScrollArea::vertical().id_salt("preferences_tab_content").auto_shrink([false, false]).show(
                        ui,
                        |ui| {
                            ui.set_min_width(520.0);
                            ui.add_space(4.0);
                            match ed.settings_tab {
                                crate::editor::SettingsTab::General => settings_general_tab(ui, ed),
                                crate::editor::SettingsTab::Pen => settings_pen_tab(ui, ed),
                                crate::editor::SettingsTab::Interface => settings_interface_tab(ui, ed),
                                crate::editor::SettingsTab::Plugins => settings_plugins_tab(ui, ed),
                                crate::editor::SettingsTab::Keymap => settings_keymap_tab(ui, ed),
                                crate::editor::SettingsTab::Agent => settings_agent_tab(ui, ed),
                                crate::editor::SettingsTab::Updates => settings_updates_tab(ui, ed),
                            }
                        },
                    );
                });
            });
        });
    ed.show_settings = open;
    ed.show_theme = open && ed.settings_tab == crate::editor::SettingsTab::Interface;
}

fn print_tools_dialog(ctx: &egui::Context, ed: &mut Editor) {
    if !ed.show_print_dialog {
        return;
    }
    let mut open = ed.show_print_dialog;
    egui::Window::new("3D print").open(&mut open).default_width(360.0).resizable(true).show(ctx, |ui| {
        let (good, warn) = (good_color(ui), ui.visuals().warn_fg_color);
        let busy = ed.job.is_some();
        ui.label(RichText::new("Size").strong());
        egui::Grid::new("print_size").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label("Scale");
            if tips::hover(
                ui.add(crate::widgets::Bar(
                    egui::Slider::new(&mut ed.print_scale_mm_per_unit, 0.1..=100.0).suffix(" mm per unit"),
                )),
                plain::PRINT_SCALE,
            )
            .changed()
            {
                ed.update_print_dimensions();
            }
            ui.end_row();
        });
        if ed.print_dimensions_cache.is_none() {
            ed.update_print_dimensions();
        }
        if let Some(dims) = &ed.print_dimensions_cache {
            ui.label(format!("{:.1} × {:.1} × {:.1} mm", dims.size_mm.x, dims.size_mm.y, dims.size_mm.z));
            ui.label(
                RichText::new(format!(
                    "Volume {:.2} cm³ · surface {:.1} cm² · about {:.1} g of resin or {:.1} g of PLA",
                    dims.volume_cm3, dims.surface_area_cm2, dims.resin_weight_grams, dims.pla_weight_grams
                ))
                .weak()
                .small(),
            );
            if dims.is_watertight {
                ui.colored_label(good, "Closed surface: ready to print");
            } else {
                ui.colored_label(warn, "Open edges or non-manifold edges: close holes before printing");
            }
        }
        if tips::hover(ui.small_button("Measure again"), plain::PRINT_MEASURE).clicked() {
            ed.update_print_dimensions();
        }

        ui.separator();
        ui.label(RichText::new("Wall thickness check").strong());
        egui::Grid::new("print_walls").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label("Thinnest wall");
            tips::hover(
                ui.add(crate::widgets::Bar(
                    egui::Slider::new(&mut ed.print_wall_thickness_mm, 0.5..=10.0).suffix(" mm"),
                )),
                plain::PRINT_MIN_WALL,
            );
            ui.end_row();
        });
        if tips::hover(ui.add_enabled(!busy, egui::Button::new("Check walls")), plain::PRINT_CHECK_WALLS).clicked() {
            ed.analyze_print_wall_thickness();
        }
        if let Some(rep) = &ed.wall_thickness_report {
            if rep.thin_ratio > 0.0 {
                ui.colored_label(
                    warn,
                    format!(
                        "{:.1}% of the surface is thinner than {:.1} mm (thinnest {:.2} mm)",
                        rep.thin_ratio * 100.0,
                        ed.print_wall_thickness_mm,
                        rep.min_thickness_mm
                    ),
                );
            } else {
                ui.colored_label(good, format!("Every wall is at least {:.1} mm", ed.print_wall_thickness_mm));
            }
        }

        ui.separator();
        ui.label(RichText::new("Hollow").strong());
        egui::Grid::new("print_hollow").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label("Wall");
            tips::hover(
                ui.add(crate::widgets::Bar(
                    egui::Slider::new(&mut ed.print_hollow_thickness_mm, 1.0..=8.0).suffix(" mm"),
                )),
                plain::PRINT_HOLLOW_WALL,
            );
            ui.end_row();
            ui.label("Drain holes");
            tips::hover(
                ui.add(crate::widgets::Bar(egui::Slider::new(&mut ed.print_drain_hole_count, 0..=4))),
                plain::PRINT_DRAIN_COUNT,
            );
            ui.end_row();
            ui.label("Hole radius");
            tips::hover(
                ui.add(crate::widgets::Bar(
                    egui::Slider::new(&mut ed.print_drain_hole_radius_mm, 1.0..=10.0).suffix(" mm"),
                )),
                plain::PRINT_DRAIN_RADIUS,
            );
            ui.end_row();
        });
        if tips::hover(ui.add_enabled(!busy, egui::Button::new("Hollow")), plain::PRINT_HOLLOW).clicked() {
            ed.hollow_active_piece();
        }

        ui.separator();
        ui.label(RichText::new("Split with alignment pins").strong());
        let Some(bounds) = ed.scene.try_active().map(|p| p.mesh.bounds()) else {
            ui.label(RichText::new(Editor::NEED_PIECE).weak().small());
            return;
        };
        let (min_val, max_val) = match ed.print_split_axis {
            oxy_topo::SplitAxis::X => (bounds.min.x, bounds.max.x),
            oxy_topo::SplitAxis::Y => (bounds.min.y, bounds.max.y),
            oxy_topo::SplitAxis::Z => (bounds.min.z, bounds.max.z),
        };
        egui::Grid::new("print_split").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label("Cut across");
            ui.horizontal(|ui| {
                ui.selectable_value(&mut ed.print_split_axis, oxy_topo::SplitAxis::X, "X");
                ui.selectable_value(&mut ed.print_split_axis, oxy_topo::SplitAxis::Y, "Y");
                ui.selectable_value(&mut ed.print_split_axis, oxy_topo::SplitAxis::Z, "Z");
            });
            ui.end_row();
            ui.label("Cut at");
            tips::hover(
                ui.add(crate::widgets::Bar(
                    egui::Slider::new(&mut ed.print_split_offset, min_val..=max_val).max_decimals(2),
                )),
                plain::PRINT_CUT_AT,
            );
            ui.end_row();
            ui.label("Pin radius");
            ui.add(crate::widgets::Bar(egui::Slider::new(&mut ed.print_pin_radius_mm, 1.0..=10.0).suffix(" mm")));
            ui.end_row();
            ui.label("Pin height");
            ui.add(crate::widgets::Bar(egui::Slider::new(&mut ed.print_pin_height_mm, 2.0..=20.0).suffix(" mm")));
            ui.end_row();
            ui.label("Clearance");
            tips::hover(
                ui.add(crate::widgets::Bar(egui::Slider::new(&mut ed.print_clearance_mm, 0.05..=1.0).suffix(" mm"))),
                plain::PRINT_CLEARANCE,
            );
            ui.end_row();
        });
        if tips::hover(ui.add_enabled(!busy, egui::Button::new("Split")), plain::PRINT_SPLIT).clicked() {
            ed.split_active_piece_with_keys();
        }
    });
    ed.show_print_dialog = open;
}

/// View > Inactive pieces: how pieces other than the active one are
/// shown, so the active one stands out, or as they are.
fn inactive_pieces_menu(ui: &mut Ui, ed: &mut Editor) {
    use oxy_render::InactiveLook;
    for look in InactiveLook::ALL {
        let cmd = match look {
            InactiveLook::GreyOut => Cmd::InactiveGrey,
            InactiveLook::Darken => Cmd::InactiveDarken,
            InactiveLook::Tint => Cmd::InactiveTint,
            InactiveLook::Off => Cmd::InactiveOff,
        };
        if tips::hover(ui.radio(ed.view.inactive_look == look, look.label()), cmd.tip_in(&ed.keymap)).clicked() {
            ed.view.inactive_look = look;
        }
    }
    ui.add_enabled_ui(ed.view.inactive_look != InactiveLook::Off, |ui| {
        ui.separator();
        tips::hover(
            ui.add(crate::widgets::Bar(
                egui::Slider::new(&mut ed.view.inactive_strength, 0.0..=1.0).max_decimals(2).text("Strength"),
            )),
            plain::INACTIVE_STRENGTH,
        );
        if ed.view.inactive_look == InactiveLook::Tint {
            ui.horizontal(|ui| {
                ui.label("Color");
                tips::hover(ui.color_edit_button_rgb(&mut ed.view.inactive_color), plain::INACTIVE_COLOR);
            });
        }
    });
}

/// The color for "all good" messages, readable in light and dark themes.
fn good_color(ui: &Ui) -> Color32 {
    if ui.visuals().dark_mode { Color32::from_rgb(110, 200, 120) } else { Color32::from_rgb(30, 130, 50) }
}

fn mesh_diagnostics_dialog(ctx: &egui::Context, ed: &mut Editor) {
    if !ed.show_diagnostics {
        return;
    }
    let mut open = ed.show_diagnostics;
    let report = ed.manifold_report();
    egui::Window::new("Topology diagnostics").open(&mut open).default_width(340.0).resizable(false).show(ctx, |ui| {
        let (good, warn) = (good_color(ui), ui.visuals().warn_fg_color);
        let Some(active) = ed.scene.try_active() else {
            ui.label(RichText::new(Editor::NEED_PIECE).weak());
            return;
        };
        ui.label(RichText::new(&active.name).strong());
        ui.label(
            RichText::new(format!("{} points, {} triangles", active.mesh.vertex_count(), active.mesh.triangle_count()))
                .weak()
                .small(),
        );
        ui.add_space(4.0);
        if report.is_manifold {
            ui.colored_label(good, "Closed surface: no open or non-manifold edges");
        } else {
            ui.colored_label(warn, "Open or non-manifold edges");
        }
        egui::Grid::new("diagnostics").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
            ui.label("Open edges");
            ui.label(report.boundary_edge_count.to_string());
            ui.end_row();
            ui.label("Non-manifold edges");
            ui.label(report.non_manifold_edge_count.to_string());
            ui.end_row();
            ui.label("Degenerate triangles");
            ui.label(report.degenerate_triangle_count.to_string());
            ui.end_row();
        });
        ui.add_space(6.0);
        let can_clean = report.degenerate_triangle_count > 0;
        if tips::hover(
            ui.add_enabled(can_clean, egui::Button::new("Remove degenerate triangles")),
            plain::CLEAN_DEGENERATE,
        )
        .clicked()
        {
            ed.clean_mesh();
        }
    });
    ed.show_diagnostics = open;
}

fn import_inspection_dialog(ctx: &egui::Context, ed: &mut Editor) {
    if !ed.show_import_inspection {
        return;
    }
    let mut open = true;
    let mut selected = None;
    let mut repair = None;
    let busy = ed.documents.iter().any(|doc| doc.job.is_some());
    egui::Window::new("Import inspection").open(&mut open).default_width(400.0).show(ctx, |ui| {
        ui.label("Findings from the latest import or repair. Open edges can be intentional on a sheet.");
        let mut findings = ed.imported_topology_findings().peekable();
        if findings.peek().is_none() {
            ui.weak("No imported pieces with findings in this scene.");
            return;
        }
        egui::ScrollArea::vertical().max_height(375.0).show(ui, |ui| {
            for (index, piece, report) in findings {
                ui.separator();
                ui.horizontal(|ui| {
                    ui.strong(&piece.name);
                    if ui.small_button("Frame piece").on_hover_text("Select and frame this piece").clicked() {
                        selected = Some(index);
                    }
                });
                let rows = [
                    ("Open edges", report.topology.boundary_edge_count),
                    ("Non-manifold edges", report.topology.non_manifold_edge_count),
                    ("Edges with inconsistent winding", report.inconsistent_winding_edges),
                    ("Duplicate triangles", report.duplicate_triangles),
                    ("Degenerate triangles", report.topology.degenerate_triangle_count + report.zero_area_triangles),
                ];
                if !report.has_findings() {
                    ui.label("No remaining edge or face findings.");
                    continue;
                }
                for (label, count) in rows.into_iter().filter(|(_, count)| *count > 0) {
                    ui.label(format!("{label}  {count}"));
                }
                let face_findings = report.inconsistent_winding_edges > 0
                    || report.duplicate_triangles > 0
                    || report.zero_area_triangles > 0
                    || report.topology.degenerate_triangle_count > 0;
                let can_edit = !busy && piece.multires.is_none();
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(can_edit && face_findings, egui::Button::new("Repair faces"))
                        .on_hover_text("Remove duplicate and zero-area faces and make winding consistent")
                        .clicked()
                    {
                        repair = Some((piece.id, oxy_mesh::topo::ImportRepairAction::Faces));
                    }
                    if ui
                        .add_enabled(
                            can_edit
                                && report.topology.boundary_edge_count > 0
                                && !face_findings
                                && report.topology.non_manifold_edge_count == 0,
                            egui::Button::new("Close holes"),
                        )
                        .on_hover_text("Fill open boundaries. Intentional openings will also be filled.")
                        .clicked()
                    {
                        repair = Some((piece.id, oxy_mesh::topo::ImportRepairAction::CloseHoles));
                    }
                });
                if piece.multires.is_some() {
                    ui.weak("Import repairs are available on pieces without subdivision levels.");
                } else if report.topology.non_manifold_edge_count > 0 {
                    ui.weak("Remaining non-manifold joins need manual repair.");
                }
            }
        });
    });
    ed.show_import_inspection = open;
    if let Some(index) = selected {
        ed.scene.set_active(index);
        ed.frame_active();
    }
    if let Some((piece, action)) = repair {
        ed.repair_import_piece(piece, action);
    }
}

/// Preferences > General: the material a new tab starts with.
fn new_tab_material_row(ui: &mut Ui, ed: &mut Editor) {
    use crate::settings::NewTabMaterial;
    ui.horizontal(|ui| {
        ui.label("New projects start with").on_hover_text(
            "The material (matcap) a new project starts with: the one of the project you were in, the default material, or one you pick here.",
        );
        egui::ComboBox::from_id_salt("new_tab_material")
            .selected_text(ed.new_tab_material.label())
            .show_ui(ui, |ui| {
                for m in NewTabMaterial::ALL {
                    ui.selectable_value(&mut ed.new_tab_material, m, m.label());
                }
            });
    });
    if ed.new_tab_material != NewTabMaterial::Chosen {
        return;
    }
    let current = if ed.new_tab_custom_matcap.is_empty() {
        ed.new_tab_matcap.label().to_string()
    } else {
        ed.new_tab_custom_matcap.clone()
    };
    ui.horizontal(|ui| {
        ui.label("   Material");
        egui::ComboBox::from_id_salt("new_tab_matcap").selected_text(current).show_ui(ui, |ui| {
            for m in MatcapPreset::ALL {
                let on = ed.new_tab_custom_matcap.is_empty() && ed.new_tab_matcap == m;
                if ui.selectable_label(on, m.label()).clicked() {
                    ed.new_tab_matcap = m;
                    ed.new_tab_custom_matcap.clear();
                }
            }
            let names: Vec<String> = ed.custom_matcaps.iter().map(|m| m.name.clone()).collect();
            if !names.is_empty() {
                ui.separator();
            }
            for name in names {
                if ui.selectable_label(ed.new_tab_custom_matcap == name, &name).clicked() {
                    ed.new_tab_custom_matcap = name;
                }
            }
        });
    });
}

fn settings_general_tab(ui: &mut Ui, ed: &mut Editor) {
    ui.heading("General");
    ui.label(RichText::new("Startup, tools, and default sculpting behavior.").weak().small());
    ui.add_space(6.0);

    ui.label(RichText::new("Startup & Sculpting").strong());
    tips::check_plain(ui, &mut ed.welcome_at_startup, "Show welcome window at startup", plain::WELCOME_STARTUP);
    tips::check_plain(ui, &mut ed.restore_session, "Reopen last session's projects at startup", plain::RESTORE_SESSION);
    tips::check_plain(
        ui,
        &mut ed.bridge_listen,
        "Listen for Blender sends",
        "Receive models in this window through the local bridge inbox. Turn off to stop checking for sends. You can still open link files manually.",
    );
    tips::check_plain(
        ui,
        &mut ed.discord_presence,
        "Discord Rich Presence",
        "Share “Sculpting in OxyBrush Beta” through the Discord desktop client when it is running.",
    );
    new_tab_material_row(ui, ed);
    if cfg!(not(target_os = "macos")) {
        tips::check_plain(
            ui,
            &mut ed.system_title_bar,
            "Use system title bar",
            "On: the window uses your system's title bar, with the menus in a row under it. Off: the menus, the project name and the window buttons share one bar at the top. Takes effect the next time OxyBrush starts.",
        );
    }
    tips::check_plain(
        ui,
        &mut ed.remember_brushes,
        "Remember brush settings between sessions",
        "On: the brush you were using, with its size, falloff, stroke and alpha, and every brush's strength (and, with Settings per brush, every brush's settings), come back the next time OxyBrush starts. Off: every session starts with the default brushes. Saved brush presets are kept either way.",
    );
    tips::check_plain(
        ui,
        &mut ed.settings_per_brush,
        "Settings per brush",
        "On: each brush keeps its own falloff, focal shift, spacing, stroke, stabilizer, auto smooth, spray, pressure switches and alpha, and gets them back when you pick it again. Off: those settings are shared by every brush. Strength and gravity are always per brush; the pen's pressure curves are shared.",
    );
    ui.add_enabled_ui(ed.settings_per_brush, |ui| {
        tips::check_plain(
            ui,
            &mut ed.size_per_brush,
            "Size per brush",
            "On: each brush also keeps its own size. Off: one size for every brush, as most sculptors prefer.",
        );
    });
    tips::check_plain(
        ui,
        &mut ed.lighter_inactive,
        "Lighter inactive pieces",
        "On: while you sculpt or edit a piece, the other pieces with subdivision levels are drawn at their lowest level, so the view stays quick; when you stop, they are drawn in full again. Only what's drawn changes: every piece keeps its levels, and saving, export and undo always use them in full.",
    );
    tips::check_plain(
        ui,
        &mut ed.progressive_viewport,
        "Progressive preview for dense sculpts",
        "Show a coarse preview of the active piece with subdivision levels while moving the camera and loading detail. The viewport returns to full detail for editing and capture.",
    );
    tips::check_plain(
        ui,
        &mut ed.undo_per_piece,
        "Undo works on the active piece",
        "On: Undo and Redo (Ctrl+Z) take back changes to the active piece only, even if you changed other pieces since; Edit > Undo in whole scene does the usual undo. Off: Undo takes back the last change anywhere, and Ctrl+Alt+Z undoes on the active piece.",
    );
    let mut living = ed.living.enabled;
    tips::check_plain(
        ui,
        &mut living,
        "Living strokes: keep strokes editable",
        "On: every stroke you make is kept in the Strokes list (right panel, Layers > Strokes…), where you can fade, delete, group or solo it later without undoing what came after. Uses memory (see the budget below); a remesh or subdivision level change bakes the list. Off: strokes are final, as usual, and turning it off bakes the list.",
    );
    if living != ed.living.enabled {
        ed.set_living_strokes(living);
    }
    if ed.living.enabled {
        ui.horizontal(|ui| {
            ui.label("Living strokes memory");
            ui.add(egui::DragValue::new(&mut ed.living.budget_mb).range(16..=8192).suffix(" MB"))
                .on_hover_text("When the recorded strokes use more than this, the oldest are baked into the surface.");
        });
        tips::check_plain(
            ui,
            &mut ed.living.save,
            "Save strokes with the project",
            "On: the strokes stay editable after you save, close and open the project again (they make the file bigger, about 16 bytes per point each stroke moved). Off: projects are saved with the strokes fixed in place.",
        );
    }
    ui.label("glTF/GLB export compression");
    ui.indent("gltf_compression", |ui| gltf_compression_choice(ui, ed));
    tips::check_plain(
        ui,
        &mut ed.gizmo_done_reverts,
        "Closing the gizmo puts back changes not applied",
        "On: Done (or closing the transform gizmo any other way) puts back what you moved, turned or scaled since the gizmo opened or since the last Apply, like Cancel; Redo brings it back. Off: closing the gizmo keeps everything, and Cancel puts changes back.",
    );
    let mut follows = ed.gizmo_pivot_follows;
    tips::check_plain(
        ui,
        &mut follows,
        "Gizmo pivot follows the mask",
        "On: after each change the transform gizmo's pivot moves to the edge of the mask, or the centre of what moves. Off: it's placed there once and then stays put while you mask and unmask, until you move it (Alt+drag, Ctrl+click) or pick a pivot in the Pivot menu. Also in the gizmo bar's Pivot menu.",
    );
    if follows != ed.gizmo_pivot_follows {
        ed.set_gizmo_pivot_follows(follows);
    }
    tips::check(ui, &mut ed.stroke_from_empty, "Strokes can start on empty space", Cmd::StrokeFromEmpty);
    ui.horizontal(|ui| {
        ui.label("Orbit around");
        egui::ComboBox::from_id_salt("orbit_around")
            .selected_text(ed.orbit_around.label())
            .show_ui(ui, |ui| {
                for o in crate::settings::OrbitAround::ALL {
                    ui.selectable_value(&mut ed.orbit_around, o, o.label());
                }
            })
            .response
            .on_hover_text(plain::ORBIT_AROUND);
    });
    ui.horizontal(|ui| {
        tips::hover(ui.label("Units"), plain::UNITS);
        egui::ComboBox::from_id_salt("units")
            .selected_text(ed.units.label())
            .show_ui(ui, |ui| {
                for u in crate::settings::Units::ALL {
                    ui.selectable_value(&mut ed.units, u, u.label());
                }
            })
            .response
            .on_hover_text(plain::UNITS);
        tips::hover(ui.label("1 scene unit ="), plain::SCENE_UNIT);
        let r = ui.add(
            egui::DragValue::new(&mut ed.print_scale_mm_per_unit).speed(0.1).range(0.001..=100_000.0).suffix(" mm"),
        );
        if tips::hover(r, plain::SCENE_UNIT).changed() {
            ed.print_dimensions_cache = None;
        }
    });
    surface_cursor_checkbox(ui, ed);
    tips::check_plain(
        ui,
        &mut ed.hide_cursor_during_stroke,
        "Hide brush circle during stroke",
        "Hides the circular brush radius outline while actively sculpting so the mesh deformation is clearly visible.",
    );
    ui.add_space(4.0);

    ui.separator();
    ui.label(RichText::new("Autosave").strong());
    let mut mins = if ed.autosaver.enabled { (ed.autosaver.interval.as_secs_f32() / 60.0).round() } else { 0.0 };
    let slider = crate::widgets::Bar(
        egui::Slider::new(&mut mins, 0.0..=30.0)
            .step_by(1.0)
            .custom_formatter(|v, _| if v <= 0.0 { "Off".to_string() } else { format!("{v:.0} min") }),
    );
    if tips::hover(ui.add(slider), plain::AUTOSAVE).changed() {
        if mins <= 0.0 {
            ed.autosaver.enabled = false;
        } else {
            ed.autosaver.enabled = true;
            ed.autosaver.interval = std::time::Duration::from_secs_f32(mins * 60.0);
        }
    }
    ui.add_space(4.0);

    ui.separator();
    subdivision_limit_menu(ui, ed);
}

/// Hard edge angle. While it is dragged only the number moves; the view
/// (and the GPU mesh) updates when it is released, so a large mesh is
/// rebuilt once rather than on every frame of the drag.
fn hard_edge_angle_slider(ui: &mut Ui, angle: &mut f32) {
    let id = ui.scope_id().with("hard_edge_angle_draft");
    let mut value = ui.data(|d| d.get_temp::<f32>(id)).unwrap_or(*angle);
    let slider = egui::Slider::new(&mut value, 0.0..=180.0)
        .step_by(1.0)
        .text("Hard edge angle")
        .custom_formatter(|v, _| if v >= 179.5 { "Off".to_string() } else { format!("{v:.0}°") })
        .custom_parser(|s| {
            let t = s.trim().trim_end_matches(['°', 'º']).trim();
            if t.eq_ignore_ascii_case("off") { Some(180.0) } else { t.parse().ok() }
        });
    let r = tips::hover(ui.add(crate::widgets::Bar(slider)), plain::HARD_EDGE);
    // Commit when the drag ends or the number is typed. A plain redraw of
    // the menu must not round the saved angle (a hand-edited 55.5 stays).
    if r.dragged() {
        ui.data_mut(|d| d.insert_temp(id, value));
    } else if r.drag_stopped() || r.changed() {
        ui.data_mut(|d| d.remove::<f32>(id));
        let next = value.round().clamp(0.0, 180.0);
        if (next - *angle).abs() > 1e-3 {
            *angle = next;
        }
    } else {
        ui.data_mut(|d| d.remove::<f32>(id));
    }
}

/// The interface scale slider. While it is dragged only the number moves;
/// `scale` changes when it is released (or set from the keyboard). Applying
/// it during the drag (as before, issue #116) rescaled the slider under the
/// pointer, so the same pointer position meant a larger value every frame
/// and the scale ran away to 300%.
pub(crate) fn scale_slider(ui: &mut Ui, scale: &mut f32) -> egui::Response {
    let id = ui.scope_id().with("ui_scale_draft");
    let mut value = ui.data(|d| d.get_temp::<f32>(id)).unwrap_or(*scale);
    let r = ui.add(crate::widgets::Bar(
        egui::Slider::new(&mut value, 0.75..=3.0)
            .step_by(0.05)
            .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
            .custom_parser(|s| s.trim().trim_end_matches('%').trim().parse::<f64>().ok().map(|v| v / 100.0)),
    ));
    if r.dragged() || r.is_pointer_button_down_on() {
        ui.data_mut(|d| d.insert_temp(id, value));
    } else {
        ui.data_mut(|d| d.remove::<f32>(id));
        if r.changed() || r.drag_stopped() || (value - *scale).abs() > 1e-4 {
            *scale = (value / 0.05).round() * 0.05;
        }
    }
    r
}

fn settings_interface_tab(ui: &mut Ui, ed: &mut Editor) {
    ui.heading("Appearance");
    ui.label(
        RichText::new("Theme, accent and tint colors, layout presets, scaling and interface shape.").weak().small(),
    );
    ui.add_space(6.0);

    ui.horizontal(|ui| {
        for tab in crate::editor::ThemeTab::ALL {
            ui.selectable_value(&mut ed.theme_tab, tab, tab.label());
        }
    });
    ui.separator();
    match ed.theme_tab {
        crate::editor::ThemeTab::Themes => theme_tab_themes(ui, ed),
        crate::editor::ThemeTab::Colors => theme_tab_colors(ui, ed),
        crate::editor::ThemeTab::LayoutScale => theme_tab_layout_scale(ui, ed),
    }
    ui.add_space(8.0);
    ui.separator();
    ui.horizontal(|ui| {
        ui.label(RichText::new("Changes apply at once and are remembered.").weak().small());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .button("Reset appearance")
                .on_hover_text("Back to the default look: Graphite, the terracotta accent, rounded corners, 100% scale and the default viewport background")
                .clicked()
            {
                ed.reset_theme();
            }
        });
    });
}

fn settings_plugins_tab(ui: &mut Ui, ed: &mut Editor) {
    let mut remove = None;
    ui.heading("Plugins");
    ui.label(RichText::new("Extend OxyBrush with custom Python scripts and add-ons.").weak().small());
    ui.add_space(6.0);

    if let Some(dir) = crate::plugins::plugins_dir() {
        ui.label(RichText::new(format!("Plugins folder: {}", dir.display())).small().weak());
    }

    ui.horizontal(|ui| {
        if tips::hover(ui.button("Run Python script…"), plain::RUN_SCRIPT).clicked() {
            ed.request_run_script = true;
        }
        if tips::hover(ui.button("Open plugins folder…"), plain::OPEN_PLUGINS_DIR).clicked() {
            ed.request_open_plugins_dir = true;
        }
        if tips::hover(ui.button("Reload plugins"), plain::RELOAD_PLUGINS).clicked() {
            ed.request_reload_plugins = true;
        }
        if ui
            .button("Install add-on…")
            .on_hover_text("Install an .oxyaddon file: an in-app (WebAssembly) or Python plugin in one file.")
            .clicked()
        {
            ed.request_install_addon = true;
        }
    });
    ui.add_space(8.0);

    ui.separator();
    ui.label(RichText::new("Installed plugins").strong());
    if ed.plugins.is_empty() {
        ui.label("No plugins found in the plugins directory.");
        ui.label(
            RichText::new("Save .py scripts with a manifest or docstring into the plugins folder to see them here.")
                .weak()
                .small(),
        );
    } else {
        for plugin in &ed.plugins.clone() {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&plugin.name).strong());
                        if !plugin.description.is_empty() {
                            ui.label(RichText::new(&plugin.description).weak().small());
                        }
                        ui.label(RichText::new(plugin.path.display().to_string()).weak().small().monospace());
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        crate::wasm_plugins::remove_button(
                            ui,
                            &mut ed.confirm_remove_plugin,
                            &mut remove,
                            &plugin.path,
                            false,
                        );
                        if ui.button("Run").clicked() {
                            ed.request_run_plugin = Some(plugin.path.clone());
                        }
                    });
                });
            });
            ui.add_space(4.0);
        }
    }
    if let Some(path) = remove {
        ed.remove_plugin(&path);
    }
    ui.add_space(8.0);
    ui.separator();
    crate::wasm_plugins::settings_section(ui, ed);
}

fn settings_keymap_tab(ui: &mut Ui, ed: &mut Editor) {
    ui.heading("Keymap");
    ui.label(RichText::new("Configure mouse orbit, pan, zoom, and keyboard shortcuts.").weak().small());
    ui.add_space(6.0);

    ui.label(RichText::new("Keyboard shortcuts preset").strong());
    ui.horizontal(|ui| {
        for s in crate::keymap::ShortcutsPreset::ALL {
            let is_sel = ed.keymap.shortcuts == s;
            if ui.radio(is_sel, s.label()).on_hover_text(s.description()).clicked() && !is_sel {
                ed.keymap.apply_shortcuts_preset(s);
            }
        }
    });
    ui.label(RichText::new(ed.keymap.shortcuts.description()).weak().small());
    ui.add_space(6.0);

    ui.label(RichText::new("Navigation preset").strong());
    for preset in crate::keymap::Preset::ALL {
        if ui.radio(ed.keymap.preset == preset, preset.label()).on_hover_text(preset.description()).clicked()
            && ed.keymap.preset != preset
        {
            ed.keymap.apply_navigation_preset(preset);
        }
    }
    ui.label(RichText::new(ed.keymap.preset.description()).weak().small());
    keymap::quick_menu_preference(ui, &mut ed.keymap);
    ui.add_space(6.0);

    ui.separator();
    ui.horizontal(|ui| {
        if ui.button("Reset all keys to preset default").clicked() {
            ed.keymap.reset_all();
            ed.keymap_capture = None;
        }
        if ui.button("Export keymap…").clicked() {
            ed.request_export_keymap = true;
        }
        if ui.button("Import keymap…").clicked() {
            ed.request_import_keymap = true;
        }
    });
    ui.add_space(6.0);

    ui.separator();
    if tips::hover(ui.button("Open full keymap editor window…"), plain::KEYMAP_SETTINGS).clicked() {
        ed.show_keymap = true;
    }
}

fn settings_agent_tab(ui: &mut Ui, ed: &mut Editor) {
    ui.heading("AI agent");
    ui.label(
        RichText::new("Connect external AI coding and agent tools via local MCP server (127.0.0.1).").weak().small(),
    );
    ui.add_space(6.0);

    tips::check_plain(ui, &mut ed.agent_enabled, "Enable local AI agent listener", plain::AGENT_ENABLED);
    if ed.agent_enabled {
        ui.add_space(4.0);
        if ed.agent_endpoint.is_empty() {
            ui.label("Starting the local listener…");
        } else {
            ui.label(RichText::new(format!("Endpoint: {}", ed.agent_endpoint)).monospace().small());
            ui.horizontal(|ui| {
                if tips::hover(ui.button("Copy connection info"), plain::AGENT_COPY).clicked() {
                    ui.ctx().copy_text(crate::agent::connection_text(&ed.agent_endpoint, &ed.agent_token));
                    ed.status = "Copied the agent address and token to clipboard".into();
                }
                if tips::hover(ui.button("Generate new token"), plain::AGENT_DISCONNECT).clicked() {
                    ed.agent_disconnect = true;
                }
            });
        }
    }
    ui.add_space(6.0);
    ui.label(
        RichText::new(
            "The local listener binds exclusively to localhost (127.0.0.1) and enforces token authentication.",
        )
        .weak()
        .small(),
    );
}

fn settings_updates_tab(ui: &mut Ui, ed: &mut Editor) {
    ui.heading("Updates");
    ui.label(RichText::new(format!("Installed version: OxyBrush {}", env!("CARGO_PKG_VERSION"))).weak().small());
    ui.add_space(6.0);

    update_menu(ui, ed);
}

/// A "look": a theme with the accent, corners and viewport background that
/// suit it, applied in one click from the Theme window. Looks only change
/// how OxyBrush looks; shortcuts and navigation are set in the Keymap.
struct Look {
    name: &'static str,
    note: &'static str,
    theme: ThemePreset,
    accent: AccentPreset,
    corners: CornerStyle,
    background: (oxy_render::BackgroundStyle, [f64; 3], [f64; 3]),
}

const LOOKS: [Look; 4] = [
    Look {
        name: "Classic",
        note: "Neutral graphite, the clay accent and rounded corners: OxyBrush's default look.",
        theme: ThemePreset::Graphite,
        accent: AccentPreset::Terracotta,
        corners: CornerStyle::Rounded,
        // The default viewport background (`ViewSettings::default`).
        background: (oxy_render::BackgroundStyle::Gradient, [0.011, 0.011, 0.011], [0.064, 0.064, 0.064]),
    },
    Look {
        name: "Sculptor",
        note: "Dark charcoal slate panels, concentric clay sliders, card brush tiles and silver-clay icons.",
        theme: ThemePreset::Sculptor,
        accent: AccentPreset::Terracotta,
        corners: CornerStyle::Rounded,
        background: (oxy_render::BackgroundStyle::Gradient, [0.012, 0.013, 0.015], [0.040, 0.042, 0.046]),
    },
    Look {
        name: "Workstation",
        note: "Matte dark panels, a tangerine accent and sharp corners.",
        theme: ThemePreset::Matte,
        accent: AccentPreset::Tangerine,
        corners: CornerStyle::Sharp,
        background: (oxy_render::BackgroundStyle::Gradient, [0.08, 0.08, 0.08], [0.02, 0.02, 0.02]),
    },
    Look {
        name: "Midnight",
        note: "Deep navy glass panels, pill-shaped controls, an emerald accent and a navy viewport.",
        theme: ThemePreset::Midnight,
        accent: AccentPreset::Emerald,
        corners: CornerStyle::Pill,
        background: (oxy_render::BackgroundStyle::Gradient, [0.012, 0.024, 0.062], [0.003, 0.005, 0.014]),
    },
];

fn apply_look(ed: &mut Editor, look: &Look) {
    ed.theme = look.theme;
    ed.theme_mix = Default::default();
    ed.high_contrast = false;
    ed.accent = look.accent;
    ed.corner_style = look.corners;
    let (style, edge, center) = look.background;
    ed.view.background_style = style;
    ed.view.background = edge;
    ed.view.background_center = center;
    ed.status = format!("Applied the {} look", look.name);
}

/// A theme's name without the note in brackets ("Graphite (Neutral Dark)" → "Graphite").
fn theme_name(t: ThemePreset) -> &'static str {
    t.label().split(" (").next().unwrap_or(t.label())
}

/// A label without its note in brackets ("Terracotta (Clay)" → "Terracotta").
fn short_label(label: &'static str) -> &'static str {
    label.split(" (").next().unwrap_or(label)
}

/// The note in brackets of a theme's label, if any.
fn theme_note(t: ThemePreset) -> &'static str {
    t.label().split_once(" (").map_or("", |(_, n)| n.trim_end_matches(')'))
}

/// One theme as a small picture of its panels, a window with text and a
/// button, and an accent dot, with its name under it.
fn theme_card(ui: &mut Ui, ed: &Editor, theme: ThemePreset, selected: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(116.0, 92.0), egui::Sense::click());
    let mut p = theme_palette(theme, theme == ThemePreset::HighContrast);
    if !ed.high_contrast && theme != ThemePreset::HighContrast {
        p = p.adjusted(ed.ui_tint_color, ed.ui_tint_intensity, ed.ui_brightness);
    }
    let accent = {
        let [r, g, b] = ed.accent.rgb(ed.custom_accent);
        Color32::from_rgb(r, g, b)
    };
    let painter = ui.painter_at(rect);
    let pic = egui::Rect::from_min_size(rect.min, egui::vec2(rect.width(), 62.0));
    painter.rect_filled(pic, widgets::rounding(5.0), p.bg);
    let panel = egui::Rect::from_min_size(pic.min, egui::vec2(30.0, pic.height()));
    painter.rect_filled(panel, widgets::rounding(5.0), p.panel);
    let win = egui::Rect::from_min_max(pic.min + egui::vec2(38.0, 10.0), pic.max - egui::vec2(8.0, 8.0));
    painter.rect(win, widgets::rounding(3.0), p.window, EStroke::new(1.0, p.window_stroke), egui::StrokeKind::Inside);
    for (k, w) in [(0.0, 0.7), (1.0, 0.5)] {
        let y = win.top() + 9.0 + k * 8.0;
        painter.line_segment(
            [egui::pos2(win.left() + 7.0, y), egui::pos2(win.left() + 7.0 + (win.width() - 14.0) * w, y)],
            EStroke::new(2.0, p.text),
        );
    }
    let button = egui::Rect::from_min_size(egui::pos2(win.left() + 7.0, win.bottom() - 15.0), egui::vec2(30.0, 9.0));
    painter.rect_filled(button, widgets::rounding(2.0), p.inactive_fill);
    painter.circle_filled(egui::pos2(win.right() - 11.0, win.bottom() - 10.5), 4.5, accent);
    let outline = if selected {
        EStroke::new(2.0, accent)
    } else if response.hovered() {
        EStroke::new(1.0, ui.visuals().widgets.hovered.bg_stroke.color)
    } else {
        EStroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color)
    };
    painter.rect_stroke(pic, widgets::rounding(5.0), outline, egui::StrokeKind::Inside);
    let text = if selected { RichText::new(theme_name(theme)).strong() } else { RichText::new(theme_name(theme)) };
    let galley = egui::WidgetText::from(text).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        rect.width(),
        egui::TextStyle::Body,
    );
    painter.galley(egui::pos2(rect.left() + 2.0, pic.bottom() + 5.0), galley, ui.visuals().text_color());
    let note = theme_note(theme);
    if !note.is_empty() { response.on_hover_text(format!("{} ({note})", theme_name(theme))) } else { response }
}

fn theme_tab_themes(ui: &mut Ui, ed: &mut Editor) {
    ui.label(RichText::new("Theme").strong());
    egui::Grid::new("theme_cards").spacing([8.0, 8.0]).show(ui, |ui| {
        for (k, t) in ThemePreset::ALL.into_iter().enumerate() {
            let selected = if ed.high_contrast { t == ThemePreset::HighContrast } else { ed.theme == t };
            if theme_card(ui, ed, t, selected).clicked() {
                ed.theme = t;
                ed.theme_mix = Default::default();
                ed.high_contrast = t == ThemePreset::HighContrast;
                ed.status = format!("Theme: {}", theme_name(t));
            }
            if k % 4 == 3 {
                ui.end_row();
            }
        }
    });
    ui.add_space(8.0);
    theme_mix_controls(ui, ed);
    ui.add_space(8.0);
    ui.label(RichText::new("Looks").strong());
    ui.label(
        RichText::new("A theme with the accent, corners and viewport background that suit it, in one click.")
            .weak()
            .small(),
    );
    ui.horizontal(|ui| {
        for look in &LOOKS {
            if ui.button(look.name).on_hover_text(look.note).clicked() {
                apply_look(ed, look);
            }
        }
    });
}

/// Theme > Mix: take the colors, the controls or the shadows from another
/// theme than the one chosen above.
fn theme_mix_controls(ui: &mut Ui, ed: &mut Editor) {
    use crate::settings::{ControlStyle, ShadowStyle};
    ui.label(RichText::new("Mix").strong());
    ui.label(
        RichText::new("Take each part of the look from any theme. Choosing a theme above starts again from it.")
            .weak()
            .small(),
    );
    let same = format!("Same as theme ({})", theme_name(ed.theme));
    egui::Grid::new("theme_mix").num_columns(2).spacing([10.0, 4.0]).show(ui, |ui| {
        ui.label("Colors").on_hover_text("Panels, windows, text and buttons.");
        let shown = ed.theme_mix.colors.map_or(same.clone(), |t| theme_name(t).to_owned());
        egui::ComboBox::from_id_salt("mix_colors").selected_text(shown).width(180.0).show_ui(ui, |ui| {
            ui.selectable_value(&mut ed.theme_mix.colors, None, &same);
            for t in ThemePreset::ALL {
                ui.selectable_value(&mut ed.theme_mix.colors, Some(t), theme_name(t));
            }
        });
        ui.end_row();

        ui.label("Controls")
            .on_hover_text("How sliders, buttons and brush tiles are drawn: Studio's bars, or Sculptor's clay sliders, card tiles and silver icons.");
        let shown = ed.theme_mix.controls.map_or(same.clone(), |c| c.label().to_owned());
        egui::ComboBox::from_id_salt("mix_controls").selected_text(shown).width(180.0).show_ui(ui, |ui| {
            ui.selectable_value(&mut ed.theme_mix.controls, None, &same);
            for c in ControlStyle::ALL {
                ui.selectable_value(&mut ed.theme_mix.controls, Some(c), c.label());
            }
        });
        ui.end_row();

        ui.label("Shadows").on_hover_text("The shadow under windows and menus.");
        let shown = ed.theme_mix.shadows.map_or(same.clone(), |c| c.label().to_owned());
        egui::ComboBox::from_id_salt("mix_shadows").selected_text(shown).width(180.0).show_ui(ui, |ui| {
            ui.selectable_value(&mut ed.theme_mix.shadows, None, &same);
            for c in ShadowStyle::ALL {
                ui.selectable_value(&mut ed.theme_mix.shadows, Some(c), c.label());
            }
        });
        ui.end_row();
    });
    if ui.add_enabled(ed.theme_mix.is_mixed(), egui::Button::new("Clear mix")).clicked() {
        ed.theme_mix = Default::default();
    }
}

fn theme_tab_colors(ui: &mut Ui, ed: &mut Editor) {
    ui.label(RichText::new("Accent color").strong());
    ui.label(RichText::new("Highlights what is selected or active.").weak().small());
    egui::Grid::new("accent_swatches").spacing([10.0, 4.0]).show(ui, |ui| {
        for (k, a) in AccentPreset::ALL.into_iter().enumerate() {
            let [r, g, b] = a.rgb(ed.custom_accent);
            ui.horizontal(|ui| {
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::click());
                ui.painter().rect_filled(rect, widgets::rounding(3.0), Color32::from_rgb(r, g, b));
                let label = ui.selectable_label(ed.accent == a, short_label(a.label())).on_hover_text(a.label());
                if resp.clicked() || label.clicked() {
                    ed.accent = a;
                }
            });
            if k % 4 == 3 {
                ui.end_row();
            }
        }
    });
    if ed.accent == AccentPreset::Custom {
        ui.horizontal(|ui| {
            ui.label("Custom color:");
            let mut rgb = ed.custom_accent.map(|c| c as f32 / 255.0);
            if ui.color_edit_button_rgb(&mut rgb).changed() {
                ed.custom_accent = rgb.map(|c| (c * 255.0).round() as u8);
            }
        });
    }
    ui.add_space(8.0);
    ui.label(RichText::new("UI color & intensity").strong());
    ui.label(RichText::new("Color tint and brightness intensity for panels, windows and chrome.").weak().small());

    // Hue slider
    ui.horizontal(|ui| {
        ui.label("Color hue:");
        let mut hue = ed.ui_tint_hue;
        let slider = egui::Slider::new(&mut hue, 0.0..=360.0).suffix("°").show_value(true);
        if ui.add(crate::widgets::Bar(slider)).changed() {
            ed.ui_tint_hue = hue;
            let rgb = hue_to_rgb(hue);
            ed.ui_tint_color = Some(rgb);
            if ed.ui_tint_intensity < 0.1 {
                ed.ui_tint_intensity = 0.45;
            }
        }
        let swatch_rgb = ed.ui_tint_color.unwrap_or_else(|| hue_to_rgb(ed.ui_tint_hue));
        let (rect, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
        ui.painter().rect_filled(
            rect,
            widgets::rounding(3.0),
            Color32::from_rgb(swatch_rgb[0], swatch_rgb[1], swatch_rgb[2]),
        );
    });

    // Color intensity slider
    ui.horizontal(|ui| {
        ui.label("Color intensity:");
        let mut intensity_pct = (ed.ui_tint_intensity * 100.0).round();
        let slider = egui::Slider::new(&mut intensity_pct, 0.0..=100.0).suffix("%").show_value(true);
        if ui.add(crate::widgets::Bar(slider)).changed() {
            ed.ui_tint_intensity = (intensity_pct / 100.0).clamp(0.0, 1.0);
            if ed.ui_tint_color.is_none() && ed.ui_tint_intensity > 0.0 {
                ed.ui_tint_color = Some(hue_to_rgb(ed.ui_tint_hue));
            }
        }
    });

    // UI brightness intensity slider
    ui.horizontal(|ui| {
        ui.label("UI brightness:");
        let mut brightness_pct = (ed.ui_brightness * 100.0).round();
        let slider = egui::Slider::new(&mut brightness_pct, -50.0..=50.0).suffix("%").show_value(true);
        if ui.add(crate::widgets::Bar(slider)).changed() {
            ed.ui_brightness = (brightness_pct / 100.0).clamp(-0.5, 0.5);
        }
    });

    // Quick swatches and custom color picker + Reset button
    ui.horizontal(|ui| {
        for (name, maybe_rgb) in [
            ("Neutral", None),
            ("Slate", Some([80, 120, 180])),
            ("Ocean", Some([30, 130, 220])),
            ("Forest", Some([40, 160, 100])),
            ("Amber", Some([230, 140, 30])),
            ("Crimson", Some([220, 60, 60])),
            ("Purple", Some([160, 80, 220])),
        ] {
            let is_selected = match (ed.ui_tint_color, maybe_rgb) {
                (None, None) => ed.ui_tint_intensity < 0.05,
                (Some(c), Some(t)) => ed.ui_tint_intensity >= 0.05 && c == t,
                _ => false,
            };
            if ui.selectable_label(is_selected, name).clicked() {
                if let Some(rgb) = maybe_rgb {
                    ed.ui_tint_color = Some(rgb);
                    ed.ui_tint_hue = rgb_to_hue(rgb);
                    if ed.ui_tint_intensity < 0.1 {
                        ed.ui_tint_intensity = 0.45;
                    }
                } else {
                    ed.ui_tint_color = None;
                    ed.ui_tint_intensity = 0.0;
                }
            }
        }

        let mut custom_rgb = ed.ui_tint_color.unwrap_or_else(|| hue_to_rgb(ed.ui_tint_hue)).map(|c| c as f32 / 255.0);
        if ui.color_edit_button_rgb(&mut custom_rgb).changed() {
            let rgb = custom_rgb.map(|c| (c * 255.0).round() as u8);
            ed.ui_tint_color = Some(rgb);
            ed.ui_tint_hue = rgb_to_hue(rgb);
            if ed.ui_tint_intensity < 0.1 {
                ed.ui_tint_intensity = 0.45;
            }
        }

        let has_custom = ed.ui_tint_intensity > 0.0 || ed.ui_brightness.abs() > 0.01;
        if ui.add_enabled(has_custom, egui::Button::new("Reset")).clicked() {
            ed.ui_tint_color = None;
            ed.ui_tint_intensity = 0.0;
            ed.ui_brightness = 0.0;
        }
    });
    ui.add_space(8.0);
    ui.label(RichText::new("Buttons").strong());
    ui.horizontal(|ui| {
        let mut custom = ed.button_color.is_some();
        if tips::hover(ui.checkbox(&mut custom, "Custom button color"), plain::BUTTON_COLOR).changed() {
            // Start from the theme's own button fill.
            ed.button_color = custom.then(|| {
                let c = ui.visuals().widgets.inactive.weak_bg_fill;
                [c.r(), c.g(), c.b()]
            });
        }
        if let Some(rgb) = &mut ed.button_color {
            let mut f = rgb.map(|c| c as f32 / 255.0);
            if ui.color_edit_button_rgb(&mut f).changed() {
                *rgb = f.map(|c| (c * 255.0).round() as u8);
            }
        }
    });
    if let Some(rgb) = ed.button_color
        && contrast_ratio(rgb, ui.visuals().text_color()) < 3.0
    {
        ui.label(RichText::new("Button text may be hard to read on this color.").weak().small());
    }
    ui.add_space(8.0);
    ui.label(RichText::new("Brush icons").strong());
    ui.horizontal(|ui| {
        for c in crate::settings::BrushIconColor::ALL {
            if tips::hover(ui.selectable_label(ed.brush_icon_color == c, c.label()), plain::BRUSH_ICON_COLOR).clicked()
            {
                ed.brush_icon_color = c;
            }
        }
        if ed.brush_icon_color == crate::settings::BrushIconColor::Custom {
            let mut f = ed.brush_icon_custom.map(|c| c as f32 / 255.0);
            if ui.color_edit_button_rgb(&mut f).changed() {
                ed.brush_icon_custom = f.map(|c| (c * 255.0).round() as u8);
            }
        }
    });
    // A row of icons in the chosen color.
    ui.horizontal(|ui| {
        let ctx = ui.ctx().clone();
        widgets::set_brush_clay(ed.brush_icon_rgb());
        for k in [BrushKind::Draw, BrushKind::Clay, BrushKind::Inflate, BrushKind::Grab, BrushKind::Crease] {
            let t = widgets::brush_texture(&ctx, k);
            ui.add(egui::Image::new((t.id(), egui::vec2(32.0, 32.0))));
        }
    });
    ui.add_space(8.0);
    ui.label(RichText::new("Viewport background").strong());
    background_controls(ui, ed);
}

/// WCAG contrast ratio between an sRGB color and a text color (1 to 21).
fn contrast_ratio(rgb: [u8; 3], text: Color32) -> f32 {
    let lum = |c: [u8; 3]| {
        let l = c.map(|v| {
            let s = v as f32 / 255.0;
            if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
        });
        0.2126 * l[0] + 0.7152 * l[1] + 0.0722 * l[2]
    };
    let (a, b) = (lum(rgb), lum([text.r(), text.g(), text.b()]));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

fn theme_tab_layout_scale(ui: &mut Ui, ed: &mut Editor) {
    ui.label(RichText::new("Interface scale").strong());
    ui.horizontal(|ui| {
        let before = ed.ui_scale;
        tips::hover(scale_slider(ui, &mut ed.ui_scale), plain::UI_SCALE);
        if ui.button("Reset (100%)").clicked() {
            ed.ui_scale = 1.0;
        }
        if ed.ui_scale != before {
            ed.ui_scale_from = Some(before);
        }
    });
    ui.add_space(8.0);

    ui.label(RichText::new("Layout preset").strong());
    for l in UiLayout::ALL {
        tips::hover(ui.radio_value(&mut ed.layout, l, l.label()), l.description());
    }
    ui.add_space(8.0);

    tips::hover(ui.label(RichText::new("Panel arrangement").strong()), plain::ARRANGE);
    arrange_menu(ui, ed_layout_snapshot(ed));
    ui.add_space(8.0);

    ui.label(RichText::new("Brush shelf").strong());
    tips::check_plain(
        ui,
        &mut ed.show_brush_names,
        "Show brush names in the brush shelf",
        "Off shows the brushes as icons only, so more fit in the shelf; hover one to see its name. Works with every theme and layout.",
    );
    tips::check_plain(
        ui,
        &mut ed.narrow_shelf,
        "Narrow brush shelf (one column)",
        "A side shelf as one narrow column, leaving more room for the model: the current brush, alpha and material stacked on top, then one brush per row with its name underneath (or icons only, with names off). Not used when the shelf is at the bottom.",
    );
    ui.add_space(8.0);

    ui.label(RichText::new("Corners").strong());
    ui.horizontal(|ui| {
        for c in CornerStyle::ALL {
            let selected = ed.corner_style == c;
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(84.0, 56.0), egui::Sense::click());
            let painter = ui.painter_at(rect);
            let sample = egui::Rect::from_center_size(rect.center() - egui::vec2(0.0, 8.0), egui::vec2(56.0, 22.0));
            let r = c.radius_pt().min(11.0);
            let accent = ui.visuals().selection.stroke.color;
            painter.rect(
                sample,
                r,
                ui.visuals().widgets.inactive.bg_fill,
                EStroke::new(
                    if selected { 2.0 } else { 1.0 },
                    if selected { accent } else { ui.visuals().widgets.noninteractive.bg_stroke.color },
                ),
                egui::StrokeKind::Inside,
            );
            painter.text(
                egui::pos2(rect.center().x, rect.bottom() - 8.0),
                egui::Align2::CENTER_CENTER,
                short_label(c.label()),
                egui::FontId::proportional(12.0),
                ui.visuals().text_color(),
            );
            if resp.on_hover_text(c.label()).clicked() {
                ed.corner_style = c;
            }
        }
    });
    ui.add_space(8.0);

    ui.label(RichText::new("Slider thickness").strong());
    ui.horizontal(|ui| {
        for size in SliderSize::ALL {
            let selected = ed.slider_size == size;
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(84.0, 56.0), egui::Sense::click());
            let painter = ui.painter_at(rect);
            let accent = ui.visuals().selection.stroke.color;
            // A sample bar at the thickness this choice gives in the current
            // theme and layout, half filled, with a frame round the choice.
            let bar_style =
                ed.theme_mix.controls(ed.theme) != crate::settings::ControlStyle::Standard && !ed.high_contrast;
            let h = size
                .rail_height(normal_rail_height(ed.layout, bar_style), metrics(ed.layout).interact_height)
                .min(20.0);
            let bar = egui::Rect::from_center_size(rect.center() - egui::vec2(0.0, 8.0), egui::vec2(60.0, h));
            let r = (h / 2.0).min(ui.visuals().widgets.inactive.corner_radius.nw as f32);
            painter.rect_filled(bar, r, ui.visuals().widgets.inactive.bg_fill);
            painter.rect_filled(
                egui::Rect::from_min_max(bar.min, egui::pos2(bar.center().x, bar.max.y)),
                r,
                ui.visuals().selection.bg_fill,
            );
            if selected {
                painter.rect_stroke(rect.shrink(2.0), 6.0, EStroke::new(2.0, accent), egui::StrokeKind::Inside);
            }
            painter.text(
                egui::pos2(rect.center().x, rect.bottom() - 8.0),
                egui::Align2::CENTER_CENTER,
                size.label(),
                egui::FontId::proportional(12.0),
                ui.visuals().text_color(),
            );
            if tips::hover(resp, plain::SLIDER_SIZE).clicked() {
                ed.slider_size = size;
            }
        }
    });
}

/// Start with the layout's unmodified rail height on every theme update.
fn normal_rail_height(layout: UiLayout, bar_style: bool) -> f32 {
    let mut h = if bar_style {
        (metrics(layout).interact_height - 6.0).max(12.0)
    } else {
        egui::style::Spacing::default().slider_rail_height
    };
    if layout == UiLayout::Touch {
        h = h.max(10.0);
    }
    h
}

fn wireframe_window(ctx: &egui::Context, ed: &mut Editor) {
    if !ed.show_wireframe {
        return;
    }
    let mut open = true;
    egui::Window::new("Wireframe settings")
        .open(&mut open)
        .resizable(false)
        .collapsible(false)
        .default_pos(egui::pos2(280.0, 110.0))
        .show(ctx, |ui| {
            wireframe_controls(ui, ed);
        });
    ed.show_wireframe = open;
}

fn wireframe_controls(ui: &mut Ui, ed: &mut Editor) {
    tips::check_km(
        ui,
        &ed.keymap,
        &mut ed.documents[ed.active_document].view.wireframe,
        "Wireframe enabled",
        Cmd::Wireframe,
    );
    if ed.view.wireframe
        && ed.scene.try_active().is_some_and(|p| p.mesh.triangle_count() > oxy_render::MAX_WIREFRAME_TRIANGLES)
    {
        ui.label(
            RichText::new(format!(
                "Wireframe skips the active piece above {} triangles.",
                fmt_count(oxy_render::MAX_WIREFRAME_TRIANGLES)
            ))
            .weak()
            .small(),
        );
    }
    ui.add_space(4.0);
    tips::hover(
        ui.add(crate::widgets::Bar(
            egui::Slider::new(&mut ed.view.wireframe_opacity, 0.05..=1.0)
                .text("Line opacity")
                .custom_formatter(|value, _| format!("{:.0}%", value * 100.0))
                .custom_parser(|text| text.trim().trim_end_matches('%').trim().parse::<f64>().ok().map(|v| v / 100.0)),
        )),
        "Wireframe line opacity",
    );
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.label("Line color");
        edit_linear_color(ui, &mut ed.view.wireframe_color).on_hover_text("Color of the wireframe lines");
        if ui.button("Reset").on_hover_text("Reset wireframe color to default").clicked() {
            ed.view.wireframe_color = oxy_render::ViewSettings::default().wireframe_color;
        }
    });
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.label("Presets");
        let presets: [(&str, [f64; 3]); 6] = [
            ("Dark Slate", [0.10, 0.12, 0.16]),
            ("Light Gray", [0.85, 0.88, 0.92]),
            ("Terracotta", [0.88, 0.48, 0.31]),
            ("Electric Cyan", [0.22, 0.74, 0.97]),
            ("Emerald Mint", [0.20, 0.78, 0.55]),
            ("Golden Amber", [0.95, 0.72, 0.20]),
        ];
        let current = ed.view.wireframe_color.map(linear_to_srgb_byte);
        for (name, col) in presets {
            let [r, g, b] = col.map(linear_to_srgb_byte);
            let selected = current == [r, g, b];
            let (rect, response) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::click());
            response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, name));
            let rounding = widgets::rounding(4.0);
            ui.painter().rect_filled(rect.shrink(3.0), rounding, Color32::from_rgb(r, g, b));
            if selected || response.hovered() || response.has_focus() {
                ui.painter().rect_stroke(rect, rounding, ui.visuals().selection.stroke, egui::StrokeKind::Inside);
            }
            if response.on_hover_text(name).clicked() {
                ed.view.wireframe_color = col;
            }
        }
    });
}

fn subdivision_limit_menu(ui: &mut Ui, ed: &mut Editor) {
    ui.label(RichText::new("Subdivision triangle safety ceiling").strong());
    for (label, limit) in [
        ("24M (Default - balanced)", 24_000_000),
        ("48M (High RAM)", 48_000_000),
        ("96M (Extreme)", 96_000_000),
        ("Unlimited (No safety cap)", 0),
    ] {
        if ui.selectable_label(ed.max_triangles == limit, label).clicked() {
            ed.max_triangles = limit;
        }
    }
    ui.separator();
    if ed.max_triangles > 0 {
        ui.label(
            RichText::new(format!(
                "Current limit: {:.1}M triangles\n(Override with OXYBRUSH_MAX_TRIANGLES)",
                ed.max_triangles as f64 / 1e6
            ))
            .weak()
            .small(),
        );
    } else {
        ui.label(RichText::new("Limit disabled: Mesh can subdivide until system memory is exhausted.").weak().small());
    }
}

/// Style and reset in the View menu and in Settings. Color pickers open in
/// a window: a menu closes on the click that would open the picker.
/// Viewport backdrop: gradient (center and edge) or one flat color, plus a reset.
fn background_controls(ui: &mut Ui, ed: &mut Editor) {
    let before = ed.view.background_style;
    for style in BackgroundStyle::ALL {
        let tip = match style {
            BackgroundStyle::Gradient => {
                "Soft radial gradient, lighter toward the middle. Remembered between sessions."
            }
            BackgroundStyle::Flat => "One solid color. Remembered between sessions.",
        };
        ui.radio_value(&mut ed.view.background_style, style, style.label()).on_hover_text(tip);
    }
    if ed.view.background_style != before {
        ed.status = format!("Viewport background: {}", ed.view.background_style.label().to_lowercase());
    }
    match ed.view.background_style {
        BackgroundStyle::Gradient => {
            ui.horizontal(|ui| {
                ui.label("Center");
                edit_linear_color(ui, &mut ed.view.background_center)
                    .on_hover_text("Color at the middle of the viewport");
                ui.label("Edge");
                edit_linear_color(ui, &mut ed.view.background).on_hover_text("Color toward the edges of the viewport");
            });
        }
        BackgroundStyle::Flat => {
            ui.horizontal(|ui| {
                ui.label("Color");
                edit_linear_color(ui, &mut ed.view.background).on_hover_text("Solid viewport color");
            });
        }
    }
    if ui.button("Reset to default").on_hover_text(plain::BACKGROUND_RESET).clicked() {
        ed.reset_background();
    }
}

/// sRGB byte to linear light, the space `ViewSettings` background colors use.
fn srgb_byte_to_linear(b: u8) -> f64 {
    let s = b as f64 / 255.0;
    if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
}

fn linear_to_srgb_byte(x: f64) -> u8 {
    let x = x.clamp(0.0, 1.0);
    let s = if x <= 0.0031308 { x * 12.92 } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Color button for a linear RGB color. The stored value changes only when
/// the picked sRGB bytes change, so opening the button doesn't quantize a
/// default that wasn't edited.
fn edit_linear_color(ui: &mut Ui, color: &mut [f64; 3]) -> egui::Response {
    let mut bytes = color.map(linear_to_srgb_byte);
    let response = ui.color_edit_button_srgb(&mut bytes);
    if response.changed() {
        *color = bytes.map(srgb_byte_to_linear);
    }
    response
}

/// Tab bar showing open project documents across the top of the viewport.
fn tab_bar(ui: &mut Ui, ed: &mut Editor) {
    let compact = ed.layout == UiLayout::Workspaces;
    let fill = if compact { ui.visuals().faint_bg_color } else { ui.visuals().window_fill };
    let frame = egui::Frame::new().fill(fill).inner_margin(egui::Margin {
        left: 8,
        right: 8,
        top: 2,
        bottom: if compact { 2 } else { 0 },
    });

    egui::Panel::top("tab_bar").frame(frame).show(ui, |ui| {
        ui.horizontal(|ui| {
            let reserved = if compact { 108.0 } else { 68.0 };
            let width = (ui.available_width() - reserved).max(80.0);
            tab_strip(ui, ed, width, compact);
        });
    });
}

/// Project tabs carry a document ID so a drag over another toolbar cannot reorder its items.
#[derive(Clone, Copy)]
struct ProjectTabDrag(u64);

/// The tabs, the list of open tabs and the new-tab button, laid out left
/// to right in `ui`. The tabs scroll sideways past `scroll_max_w` points.
fn tab_strip(ui: &mut Ui, ed: &mut Editor, scroll_max_w: f32, compact: bool) {
    ui.spacing_mut().item_spacing = egui::vec2(2.0, 0.0);

    let doc_count = ed.documents.len();
    let reveal_active = compact
        && ui.data_mut(|data| {
            let key = ui.scope_id().with("active_project_tab");
            let current = (ed.documents[ed.active_document].id, scroll_max_w.round());
            let previous = data.get_temp::<(u64, f32)>(key);
            data.insert_temp(key, current);
            previous.is_none_or(|(id, width)| id != current.0 || width > current.1)
        });
    let mut switch_to = None;
    let mut close_tab = None;
    let mut moved_tab = None;
    #[cfg(test)]
    let mut test_tabs: Vec<(egui::Rect, egui::Rect)> = Vec::with_capacity(doc_count);

    // Collect file names for disambiguation
    let titles: Vec<String> = (0..doc_count)
        .map(|i| {
            let doc = &ed.documents[i];
            let base = doc.title();
            let is_dup = ed.documents.iter().enumerate().any(|(j, d)| j != i && d.title() == base);
            if let (true, Some(p)) = (is_dup, &doc.path) {
                let parent = p
                    .parent()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if !parent.is_empty() {
                    return format!("{parent}/{base}");
                }
            }
            base
        })
        .collect();

    let scroll_source =
        egui::scroll_area::ScrollSource { drag: egui::scroll_area::DragScroll::Never, ..Default::default() };
    let mut scroll = egui::ScrollArea::horizontal().scroll_source(scroll_source).max_width(scroll_max_w);
    if compact {
        // Keep the floating bar from covering drag targets in the project row.
        // The Projects menu and horizontal scrolling still reach hidden tabs.
        scroll = scroll.scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
    }
    scroll.show(ui, |ui| {
        ui.horizontal(|ui| {
            for (i, title_text) in titles.iter().enumerate().take(doc_count) {
                let doc_id = ed.documents[i].id;
                let doc = &ed.documents[i];
                let is_active = i == ed.active_document;
                let is_dirty = doc.is_dirty();
                let has_job = doc.job.is_some() || ed.plugin_running_doc == Some(doc.id);
                let is_linked = doc.link.is_some() || doc.bridge.is_some();
                let job_label = doc.job.as_ref().map(|j| j.label.clone());

                let dot = if is_dirty { "• " } else { "" };
                let link_mark = if is_linked { "⇄ " } else { "" };
                let job_mark = if has_job { " ⏳" } else { "" };
                let label_display = format!("{dot}{link_mark}{title_text}{job_mark}");

                let mut tooltip = match &doc.path {
                    Some(p) => p.display().to_string(),
                    None => match &doc.bridge {
                        Some(b) => format!("Linked to {}", b.app()),
                        None => "Untitled project".to_string(),
                    },
                };
                if doc.link.is_some() {
                    tooltip.push_str("\nLinked to OxyCharacter");
                } else if doc.path.is_some()
                    && let Some(b) = &doc.bridge
                {
                    tooltip.push_str(&format!("\nLinked to {}", b.app()));
                }
                if ed.plugin_running_doc == Some(doc.id)
                    && let Some(pname) = &ed.plugin_running
                {
                    tooltip.push_str(&format!("\nPlugin: {pname}…"));
                }
                if let Some(jl) = &job_label {
                    tooltip.push_str(&format!("\n{jl}…"));
                }

                let visuals = ui.visuals();
                let bg = match (compact, is_active) {
                    (true, true) => visuals.window_fill,
                    (true, false) => Color32::TRANSPARENT,
                    (false, true) => visuals.widgets.active.bg_fill,
                    (false, false) => visuals.widgets.inactive.bg_fill,
                };

                ui.push_id(doc_id, |ui| {
                    let frame_resp = egui::Frame::new()
                        .fill(bg)
                        .corner_radius(egui::CornerRadius {
                            nw: 4,
                            ne: 4,
                            sw: if compact { 4 } else { 0 },
                            se: if compact { 4 } else { 0 },
                        })
                        .inner_margin(egui::Margin {
                            left: 8,
                            right: 4,
                            top: if compact { 2 } else { 4 },
                            bottom: if compact { 2 } else { 4 },
                        })
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing = egui::vec2(4.0, 0.0);
                                let text_color = if is_active {
                                    ui.visuals().strong_text_color()
                                } else {
                                    ui.visuals().text_color()
                                };
                                let mut rt = RichText::new(label_display).color(text_color);
                                if is_active {
                                    rt = rt.strong();
                                }
                                if compact {
                                    ui.scope(|ui| {
                                        ui.set_max_width(156.0);
                                        ui.add(egui::Label::new(rt).truncate().selectable(false));
                                    });
                                } else {
                                    ui.add(egui::Label::new(rt));
                                }

                                let close_resp = ui.small_button("×").on_hover_text("Close this project");
                                if compact {
                                    close_resp.widget_info(|| {
                                        egui::WidgetInfo::labeled(
                                            egui::Role::Button,
                                            true,
                                            format!("Close {title_text}"),
                                        )
                                    });
                                }
                                if close_resp.clicked() || close_resp.middle_clicked() {
                                    close_tab = Some(i);
                                }
                                close_resp.rect
                            })
                            .inner
                        });

                    let tab_rect = frame_resp.response.rect;
                    let close_rect = frame_resp.inner;
                    let body_max_x = (close_rect.left() - 2.0).max(tab_rect.min.x);
                    let body_rect = egui::Rect::from_min_max(tab_rect.min, egui::pos2(body_max_x, tab_rect.max.y));

                    let tab_interact = ui
                        .interact(body_rect, ui.make_persistent_id(("tab_body", doc_id)), egui::Sense::click_and_drag())
                        .on_hover_text(tooltip);

                    if compact {
                        tab_interact.widget_info(|| {
                            egui::WidgetInfo::selected(egui::Role::Button, true, is_active, title_text.as_str())
                        });
                        if is_active {
                            let stroke = EStroke::new(2.0, ui.visuals().selection.stroke.color);
                            ui.painter().vline(tab_rect.left() + 1.0, tab_rect.shrink(3.0).y_range(), stroke);
                            if reveal_active {
                                frame_resp.response.scroll_to_me_animation(None, egui::style::ScrollAnimation::none());
                            }
                        }
                    }

                    if tab_interact.dragged() {
                        tab_interact.dnd_set_drag_payload(ProjectTabDrag(doc_id));
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                    }

                    if let Some(drag) = egui::DragAndDrop::payload::<ProjectTabDrag>(ui.ctx())
                        && drag.0 != doc_id
                        && ui.rect_contains_pointer(tab_rect)
                        && let Some(from) = ed.documents.iter().position(|doc| doc.id == drag.0)
                    {
                        let pointer = ui.ctx().pointer_interact_pos();
                        let after = pointer.is_some_and(|p| p.x > tab_rect.center().x);
                        let x = if after { tab_rect.right() + 1.0 } else { tab_rect.left() - 1.0 };
                        let stroke = EStroke::new(2.5, ui.visuals().selection.stroke.color);
                        ui.painter().vline(x, tab_rect.y_range(), stroke);
                        if ui.ctx().input(|inp| inp.pointer.any_released()) {
                            let mut to = if after { i + 1 } else { i };
                            if from < to {
                                to -= 1;
                            }
                            if from != to {
                                moved_tab = Some((from, to));
                            }
                        }
                    }

                    if tab_interact.clicked() {
                        switch_to = Some(i);
                    }
                    if tab_interact.middle_clicked() {
                        close_tab = Some(i);
                    }

                    #[cfg(test)]
                    test_tabs.push((body_rect, close_rect));
                });
            }
        });
    });

    // Tab overflow menu when multiple tabs exist, pinned to the right of the scroll area
    if doc_count > 1 {
        ui.menu_button(if compact { "Projects" } else { "»" }, |ui| {
            egui::ScrollArea::vertical().max_height(ui.ctx().viewport_rect().height() * 0.5).show(ui, |ui| {
                for (idx, title) in titles.iter().enumerate() {
                    let doc = &ed.documents[idx];
                    let is_active = idx == ed.active_document;
                    let dot = if doc.is_dirty() { "• " } else { "" };
                    let text = format!("{dot}{title}");
                    let label = if is_active { RichText::new(text).strong() } else { RichText::new(text) };
                    let label = egui::Button::selectable(is_active, label).truncate();
                    let response = ui.add(label);
                    let response = match &doc.path {
                        Some(path) => response.on_hover_text_at_pointer(path.display().to_string()),
                        None => response.on_hover_text_at_pointer(title),
                    };
                    if response.clicked() {
                        switch_to = Some(idx);
                        ui.close();
                    }
                }
            });
        })
        .response
        .on_hover_text("Open projects list");
    }

    // "+" New Tab button, pinned outside the scroll area
    let add_btn = tips::hover(ui.button("+"), Cmd::NewTab.tip_in(&ed.keymap));
    add_btn.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "New project"));
    if add_btn.clicked() {
        ed.request_new_tab();
    }

    #[cfg(test)]
    ui.ctx().data_mut(|d| {
        d.insert_temp(egui::Id::unique("tab_bar_test_tabs"), test_tabs);
        d.insert_temp(egui::Id::unique("tab_bar_test_plus"), add_btn.rect);
    });

    if let Some((from, to)) = moved_tab {
        ed.reorder_tab(from, to);
    }

    if let Some(idx) = switch_to {
        ed.jump_to_tab(idx);
    }
    if let Some(idx) = close_tab {
        ed.request_close_tab(idx);
    }
}

/// Quick-access bar under the menus: undo, brush size, symmetry, levels, view.
fn toolbar(ui: &mut Ui, ed: &mut Editor) {
    egui::Panel::top("toolbar").show(ui, |ui| {
        ui.add_space(3.0);
        ui.horizontal(|ui| {
            history_controls(ui, ed);
            ui.separator();

            if ed.quick_bar == QuickBar::Toolbar || ed.layout == UiLayout::Workstation {
                ui.spacing_mut().slider_width = 110.0;
                quick_controls(ui, ed, false);
                ui.separator();
            }

            scene_controls(ui, ed);
            ui.separator();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| scene_status(ui, ed));
        });
        ui.add_space(1.0);
    });
}

fn history_controls(ui: &mut Ui, ed: &mut Editor) {
    if widgets::icon_button(ui, Icon::Undo, false, ed.can_undo(), &Cmd::Undo.tip_in(&ed.keymap)).clicked() {
        ed.undo();
    }
    if widgets::icon_button(ui, Icon::Redo, false, ed.can_redo(), &Cmd::Redo.tip_in(&ed.keymap)).clicked() {
        ed.redo();
    }
}

fn scene_controls(ui: &mut Ui, ed: &mut Editor) {
    mirror_controls(ui, ed);
    ui.separator();
    level_controls(ui, ed);
}

fn mirror_controls(ui: &mut Ui, ed: &mut Editor) {
    ui.label(RichText::new("Mirror").weak());
    let tip_x = Cmd::SymX.tip_in(&ed.keymap);
    let tip_y = Cmd::SymY.tip_in(&ed.keymap);
    let tip_z = Cmd::SymZ.tip_in(&ed.keymap);
    let mut symmetry = ed.symmetry();
    widgets::chip(ui, &mut symmetry.x, "X", &tip_x);
    widgets::chip(ui, &mut symmetry.y, "Y", &tip_y);
    widgets::chip(ui, &mut symmetry.z, "Z", &tip_z);
    ed.set_symmetry(symmetry, "Change symmetry");
}

fn level_status_text(levels: Option<(usize, usize)>) -> String {
    match levels {
        Some((active, count)) => format!("Level {} / {count}", active + 1),
        None => "No levels".into(),
    }
}

fn level_controls(ui: &mut Ui, ed: &mut Editor) {
    let levels = ed.multires_level();
    tips::hover(ui.label(RichText::new(level_status_text(levels)).weak()), plain::LEVELS);
    if widgets::icon_button(
        ui,
        Icon::Down,
        false,
        levels.is_some_and(|(a, _)| a > 0),
        &Cmd::LevelDown.tip_in(&ed.keymap),
    )
    .clicked()
    {
        ed.step_level(-1);
    }
    if widgets::icon_button(
        ui,
        Icon::Up,
        false,
        levels.is_some_and(|(a, c)| a + 1 < c),
        &Cmd::LevelUp.tip_in(&ed.keymap),
    )
    .clicked()
    {
        ed.step_level(1);
    }
    if widgets::icon_button(ui, Icon::Plus, false, ed.job.is_none(), &Cmd::AddLevel.tip_in(&ed.keymap)).clicked() {
        ed.add_level();
    }
}

fn scene_status(ui: &mut Ui, ed: &mut Editor) {
    if widgets::icon_button(ui, Icon::Help, ed.show_shortcuts, true, &Cmd::Shortcuts.tip_in(&ed.keymap)).clicked() {
        ed.show_shortcuts = !ed.show_shortcuts;
    }
    ui.separator();
    if let Some(app) = ed.bridge.as_ref().map(|b| b.app().to_owned()) {
        let badge = egui::Button::new(RichText::new(format!("Linked to {app}")).small())
            .fill(ui.visuals().selection.bg_fill.linear_multiply(0.35));
        if tips::hover(ui.add(badge), plain::LINK_SEND).clicked() {
            ed.send_back_link(false);
        }
        ui.separator();
    }
    if ed.send_back_available() {
        let badge = egui::Button::new(RichText::new("Linked to OxyCharacter").small())
            .fill(ui.visuals().selection.bg_fill.linear_multiply(0.35));
        if tips::hover(ui.add(badge), plain::LINK_BADGE).clicked() {
            ed.send_back();
        }
        ui.separator();
    }
    let active = ed.scene.try_active().map(|p| p.mesh.triangle_count()).unwrap_or(0);
    let total = ed.scene.triangle_count();
    let limit_tip = if ed.max_triangles > 0 {
        format!(
            "{}\nSubdivision limit: {:.1}M (Settings > Subdivision limit)",
            plain::TRIANGLES,
            ed.max_triangles as f64 / 1e6
        )
    } else {
        format!("{}\nSubdivision limit: Unlimited (Settings > Subdivision limit)", plain::TRIANGLES)
    };
    tips::hover(
        ui.label(RichText::new(format!("{} / {} tris", fmt_count(active), fmt_count(total))).monospace().small()),
        &limit_tip,
    );
}

/// Size of a brush icon in the shelf when names are hidden.
const NAMELESS_BRUSH: f32 = 46.0;

/// The brush list, in the form that suits the layout.
fn brush_shelf(ui: &mut Ui, ed: &mut Editor, horizontal: bool) {
    let ctx = ui.ctx().clone();
    if !ed.brush_shelves.items.is_empty() {
        crate::brush_shelves::controls(ui, ed);
    }
    let named = ed.brush_shelves.active().cloned();
    if let Some(shelf) = &named {
        crate::brush_shelves::preset_tiles(ui, ed, &shelf.presets);
    }
    let favorites = if named.is_some() { Vec::new() } else { ed.favorite_brushes.clone() };
    let order = named.as_ref().map_or_else(|| ed.brush_order.clone(), |shelf| shelf.brushes.clone());
    let mut picked = None;
    let mut manage_shelves = false;
    let mut moved = None;
    let mut fav_toggle: Option<BrushKind> = None;
    // (brush, true to remove its key) from the right-click menu (#259).
    let mut hotkey: Option<(BrushKind, bool)> = None;
    let mut item = |ui: &mut Ui, i: Option<usize>, k: BrushKind, ed: &Editor, favoritable: bool| {
        let selected = ed.living.layer_brush.is_none() && ed.brush_kind == k;
        let key_owned = ed.number_key(k);
        let key = key_owned.as_deref();
        let r = match (ed.layout, horizontal) {
            // The narrow shelf: one tile per row, the name underneath.
            (layout, false) if ed.narrow_shelf => {
                let size = if layout == UiLayout::Touch { 66.0 } else { CURRENT_TILE };
                if ed.show_brush_names {
                    let t = widgets::brush_texture(&ctx, k);
                    let tip = tips::brush_tip(k, key);
                    widgets::thumb_sized(ui, Some(&t), k.label(), selected, size, &tip)
                } else {
                    widgets::brush_icon_button(ui, k, selected, size, key)
                }
            }
            // Names off: icons only, the name on hover.
            (UiLayout::Standard | UiLayout::Touch, _) if !ed.show_brush_names => {
                let size = if ed.layout == UiLayout::Touch { 66.0 } else { NAMELESS_BRUSH };
                widgets::brush_icon_button(ui, k, selected, size, key)
            }
            (UiLayout::Standard, false) => widgets::brush_row(ui, k, selected, key),
            (UiLayout::Compact, _) => widgets::brush_icon_button(ui, k, selected, 38.0, key),
            (UiLayout::Workspaces, false) if ed.show_brush_names => widgets::brush_row(ui, k, selected, key),
            (UiLayout::Workspaces, _) => widgets::brush_icon_button(ui, k, selected, 38.0, key),
            (UiLayout::Workstation, _) => widgets::brush_icon_button(ui, k, selected, 36.0, key),
            (layout, _) => {
                // The same size as the current-brush tile beside the shelf.
                let size = if layout == UiLayout::Touch { 66.0 } else { CURRENT_TILE };
                let t = widgets::brush_texture(&ctx, k);
                let tip = tips::brush_tip(k, key);
                widgets::thumb_sized(ui, Some(&t), k.label(), selected, size, &tip)
            }
        };
        if r.clicked() {
            picked = Some(k);
        }
        if let Some(i) = i
            && let Some(m) = reorder(ui, &r, i, horizontal)
        {
            moved = Some(m);
        }
        r.context_menu(|ui| {
            ui.label(RichText::new(format!("{} brush", k.label())).strong());
            if favoritable {
                let starred = ed.is_favorite_brush(k);
                let label = if starred { "Remove from Favorites" } else { "Add to Favorites" };
                if tips::hover(ui.button(label), plain::FAVORITE_BRUSH).clicked() {
                    fav_toggle = Some(k);
                    ui.close();
                }
            }
            let own = ed.keymap.brush_key(k);
            let set = match own {
                Some(c) => format!("Change hotkey ({})…", c.label()),
                None => "Set hotkey…".to_string(),
            };
            if tips::hover(ui.button(set), plain::BRUSH_HOTKEY).clicked() {
                hotkey = Some((k, false));
                ui.close();
            }
            if own.is_some() && ui.button("Remove hotkey").clicked() {
                hotkey = Some((k, true));
                ui.close();
            }
            ui.separator();
            if ui.button("Manage brush shelves…").clicked() {
                ui.close();
                manage_shelves = true;
            }
            arrange_menu(ui, ed_layout_snapshot(ed));
        });
    };
    if !favorites.is_empty() {
        ui.label(RichText::new("Favorites").strong().small());
        if horizontal {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for k in &favorites {
                    item(ui, None, *k, ed, true);
                }
            });
        } else {
            ui.horizontal_wrapped(|ui| {
                for k in &favorites {
                    item(ui, None, *k, ed, true);
                }
            });
        }
        ui.add_space(4.0);
        ui.separator();
        ui.label(RichText::new("All brushes").strong().small());
    }
    if horizontal {
        // Top-aligned, so the thumbnails line up with the tiles beside them.
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for (i, k) in order.iter().enumerate() {
                item(ui, named.is_none().then_some(i), *k, ed, true);
            }
            if named.is_none() {
                ui.add_space(8.0);
                ui.label(RichText::new("Drag to rearrange.\nRight-click for placement.").weak().small());
            }
        });
    } else {
        match ed.layout {
            _ if ed.narrow_shelf => {
                ui.vertical_centered(|ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    for (i, k) in order.iter().enumerate() {
                        item(ui, named.is_none().then_some(i), *k, ed, true);
                    }
                });
            }
            UiLayout::Standard | UiLayout::Workspaces if ed.show_brush_names => {
                ui.spacing_mut().item_spacing.y = 2.0;
                for (i, k) in order.iter().enumerate() {
                    item(ui, named.is_none().then_some(i), *k, ed, true);
                }
            }
            layout => {
                let (cols, gap) = match layout {
                    UiLayout::Compact | UiLayout::Workspaces => (4, 3.0),
                    UiLayout::Workstation => (2, 3.0),
                    // Names off: as many icons across as fit.
                    UiLayout::Standard => {
                        let gap = 4.0;
                        (((ui.available_width() + gap) / (NAMELESS_BRUSH + gap)).floor().max(1.0) as usize, gap)
                    }
                    _ => (3, 8.0),
                };
                egui::Grid::new("brush_grid").spacing([gap, gap]).show(ui, |ui| {
                    for (i, k) in order.iter().enumerate() {
                        item(ui, named.is_none().then_some(i), *k, ed, true);
                        if i % cols == cols - 1 {
                            ui.end_row();
                        }
                    }
                });
            }
        }
    }
    if manage_shelves {
        ed.show_brush_shelves = true;
    }
    if let Some(k) = picked {
        ed.living.layer_brush = None;
        ed.brush_kind = k;
    }
    if let Some(k) = fav_toggle {
        ed.toggle_favorite_brush(k);
    }
    match hotkey {
        Some((k, false)) => {
            ed.brush_key_capture = Some(k);
            ed.keymap_capture = None;
            ed.status = format!("Press a key for the {} brush (Esc cancels)", k.label());
            ui.memory_mut(|m| m.stop_text_input());
        }
        Some((k, true)) => {
            ed.keymap.remove_brush_key(k);
            ed.status = format!("{} brush: hotkey removed", k.label());
        }
        None => {}
    }
    if let Some((from, to)) = moved {
        ed.move_brush(from, to);
        ed.status = format!("Moved {} in the shelf", ed.brush_order[to].label());
    }
    if ed.brush_kind == BrushKind::InsertPrimitive {
        ui.add_space(6.0);
        ui.label(RichText::new("Insert shape").strong().small());
        ui.horizontal_wrapped(|ui| {
            for shape in oxy_sculpt::InsertShape::ALL {
                if ui.selectable_label(ed.insert_shape == shape, shape.label()).clicked() {
                    ed.insert_shape = shape;
                    ed.status = format!("Insert Primitive shape: {}", shape.label());
                }
            }
        });
    }
    if !horizontal {
        ui.add_space(6.0);
        if named.is_none() {
            ui.label(RichText::new("Drag brushes to rearrange. Right-click for placement.").weak().small());
        }
        if ed.layout != UiLayout::Touch {
            ui.add_space(6.0);
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.label(RichText::new("Hold while sculpting").weak().small());
            for (key, what) in [
                (ed.keymap.smooth.label(), "Smooth"),
                (ed.keymap.mask.label(), "Mask"),
                (ed.keymap.invert.label(), "Invert"),
                ("both", "Pick group"),
            ] {
                let key = if key == "both" {
                    format!("{}+{}", ed.keymap.mask.label(), ed.keymap.smooth.label())
                } else {
                    key.to_string()
                };
                ui.horizontal(|ui| {
                    widgets::keycap(ui, &key);
                    ui.label(RichText::new(what).small());
                });
            }
        }
    }
}

/// Drag-and-drop reordering for shelf item `i`. Returns (from, to) when a
/// dragged brush is dropped on this item.
pub(crate) fn reorder(ui: &Ui, r: &egui::Response, i: usize, horizontal: bool) -> Option<(usize, usize)> {
    if r.dragged() {
        r.dnd_set_drag_payload(i);
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    }
    let pointer = ui.ctx().pointer_interact_pos()?;
    // Drop before this item in its first half, after it in the second.
    let after = if horizontal { pointer.x > r.rect.center().x } else { pointer.y > r.rect.center().y };
    if r.dnd_hover_payload::<usize>().is_some_and(|from| *from != i) {
        let stroke = EStroke::new(2.5, ui.visuals().selection.stroke.color);
        let p = ui.painter();
        if horizontal {
            let x = if after { r.rect.right() + 2.0 } else { r.rect.left() - 2.0 };
            p.vline(x, r.rect.y_range(), stroke);
        } else {
            let y = if after { r.rect.bottom() + 1.0 } else { r.rect.top() - 1.0 };
            p.hline(r.rect.x_range(), y, stroke);
        }
    }
    let from = *r.dnd_release_payload::<usize>()?;
    let mut to = if after { i + 1 } else { i };
    if from < to {
        to -= 1; // the item is removed before it's re-inserted
    }
    (from != to).then_some((from, to))
}

/// Snapshot of the arrangement for menus built inside borrowed closures.
#[derive(Clone, Copy)]
struct Arrangement {
    shelf: ShelfPosition,
    panels: PanelSide,
    quick_bar: QuickBar,
    workspace_layout: bool,
}

fn ed_layout_snapshot(ed: &Editor) -> Arrangement {
    Arrangement {
        shelf: ed.shelf,
        panels: ed.panels,
        quick_bar: ed.quick_bar,
        workspace_layout: ed.layout == UiLayout::Workspaces,
    }
}

/// Arrangement choices; the chosen values are stored for the next frame
/// (`ARRANGE_ID`) because menus can be opened from places that only borrow
/// the editor.
/// "Press a key for …" while a brush waits for its hotkey (#259), with a
/// Cancel button for those without a keyboard at hand.
fn brush_key_prompt(ctx: &egui::Context, ed: &mut Editor, canvas: egui::Rect) {
    let Some(k) = ed.brush_key_capture else { return };
    egui::Area::new(egui::Id::unique("brush_key_prompt"))
        .order(egui::Order::Foreground)
        .pivot(egui::Align2::CENTER_TOP)
        .fixed_pos(egui::pos2(canvas.center().x, canvas.top() + 70.0))
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("Press a key for the {} brush", k.label())).strong());
                    ui.label(RichText::new("Esc cancels").weak());
                    if ui.button("Cancel").clicked() {
                        ed.brush_key_capture = None;
                        ed.status = "Key unchanged".into();
                    }
                });
            });
        });
}

fn arrange_menu(ui: &mut Ui, current: Arrangement) {
    let mut a = current;
    if current.workspace_layout {
        ui.label("Drag panel headings to arrange this workspace.");
    } else {
        ui.label(RichText::new("Brush shelf").strong());
        for c in ShelfPosition::ALL {
            tips::hover(ui.radio_value(&mut a.shelf, *c, c.label()), tips::shelf_tip(*c));
        }
        ui.label(RichText::new("Settings panel").strong());
        for c in PanelSide::ALL {
            tips::hover(ui.radio_value(&mut a.panels, *c, c.label()), tips::panel_tip(*c));
        }
        ui.label(RichText::new("Size & strength").strong());
        for c in QuickBar::ALL {
            tips::hover(ui.radio_value(&mut a.quick_bar, *c, c.label()), tips::quick_bar_tip(*c));
        }
    }
    let reset = tips::hover(ui.button("Reset brush order"), plain::RESET_ORDER).clicked();
    if ui
        .button("Sort brushes A–Z")
        .on_hover_text("List the brushes alphabetically (number keys follow the new order)")
        .clicked()
    {
        ui.ctx().data_mut(|d| d.insert_temp(sort_id(), true));
    }
    if a.shelf != current.shelf || a.panels != current.panels || a.quick_bar != current.quick_bar || reset {
        ui.ctx().data_mut(|d| d.insert_temp(arrange_id(), (a.shelf, a.panels, a.quick_bar, reset)));
    }
}

fn sort_id() -> egui::Id {
    egui::Id::unique("oxy_sort_brushes_request")
}

fn arrange_id() -> egui::Id {
    egui::Id::unique("oxy_arrange_request")
}

/// Apply a choice made in `arrange_menu` (called once per frame).
fn apply_arrangement(ctx: &egui::Context, ed: &mut Editor) {
    if ctx.data_mut(|d| d.remove_temp::<bool>(sort_id())).unwrap_or(false) {
        ed.sort_brushes_alphabetically();
    }
    let req = ctx.data_mut(|d| d.remove_temp::<(ShelfPosition, PanelSide, QuickBar, bool)>(arrange_id()));
    if let Some((shelf, panels, quick_bar, reset)) = req {
        ed.shelf = shelf;
        ed.panels = panels;
        ed.quick_bar = quick_bar;
        if reset {
            ed.brush_order = BrushKind::ALL.to_vec();
            ed.status = "Brush order reset".into();
        }
    }
}

/// Raise / Carve, size, strength and focal shift: the controls used most while sculpting.
fn quick_controls(ui: &mut Ui, ed: &mut Editor, compact: bool) {
    quick_carve_controls(ui, ed, compact);
    for panel in crate::workspace::Panel::BRUSH_CONTROLS {
        let label = brush_slider_label(ed, panel, compact);
        reserve_brush_slider_room(ui, label);
        ui.label(RichText::new(label).weak());
        brush_slider_track(ui, ed, panel);
    }
}

fn quick_carve_controls(ui: &mut Ui, ed: &mut Editor, compact: bool) {
    let button_size = egui::vec2(if compact { 46.0 } else { 58.0 }, 26.0);
    let raise = egui::Button::selectable(!ed.carve, RichText::new("Raise").strong()).min_size(button_size);
    if tips::hover(ui.add(raise), Cmd::Raise.tip()).clicked() {
        ed.carve = false;
    }
    let carve = egui::Button::selectable(ed.carve, RichText::new("Carve").strong()).min_size(button_size);
    if tips::hover(ui.add(carve), Cmd::Carve.tip()).clicked() {
        ed.carve = true;
    }
    ui.separator();
}

fn brush_slider_label(ed: &Editor, panel: crate::workspace::Panel, compact: bool) -> &'static str {
    use crate::workspace::Panel;
    match panel {
        Panel::BrushSize => "Size",
        Panel::BrushStrength if ed.brush_roles().shift => {
            if compact {
                "Smooth"
            } else {
                "Smooth Strength"
            }
        }
        Panel::BrushStrength => "Strength",
        Panel::FocalShift => "Focal shift",
        _ => unreachable!("brush control panel"),
    }
}

fn brush_slider_track(ui: &mut Ui, ed: &mut Editor, panel: crate::workspace::Panel) -> egui::Response {
    use crate::workspace::Panel;
    let (slider, tip) = match panel {
        Panel::BrushSize => (size_slider(ed), Cmd::Radius.tip()),
        Panel::BrushStrength => {
            let smooth = ed.brush_roles().shift;
            let kind = if smooth { BrushKind::Smooth } else { ed.brush_kind };
            let tip = if smooth { "Smoothing intensity when holding Shift".into() } else { Cmd::Strength.tip() };
            (strength_slider(ed, kind), tip)
        }
        Panel::FocalShift => {
            (egui::Slider::new(&mut ed.focal_shift, -1.0..=1.0).max_decimals(2), plain::FOCAL_SHIFT.into())
        }
        _ => unreachable!("brush control panel"),
    };
    tips::hover(ui.add(crate::widgets::Bar(slider.trailing_fill(true))), tip)
}

/// Leave room for the label, track, and value so they wrap together.
fn reserve_brush_slider_room(ui: &mut Ui, label: &str) {
    if ui.layout().main_wrap() {
        let font = egui::TextStyle::Body.resolve(ui.style());
        let label_width = ui.fonts_mut(|fonts| fonts.layout_no_wrap(label.to_owned(), font, Color32::WHITE).size().x);
        let spacing = ui.spacing();
        let width =
            label_width + spacing.slider_width + spacing.interact_size.x.max(42.0) + 3.0 * spacing.item_spacing.x;
        if ui.available_size_before_wrap().x < width {
            ui.end_row();
        }
    }
}

/// Size/strength menu at the cursor (right click on the viewport, or hold Q).
fn quick_menu(ctx: &egui::Context, ed: &mut Editor) {
    let Some(q) = ed.quick_menu else {
        ed.quick_menu_ring = false;
        return;
    };
    let mut ring = false;
    let pos = egui::pos2(q.pos.x, q.pos.y) / ed.pixels_per_point;
    let r = egui::Area::new(egui::Id::unique("cursor_quick_menu"))
        .order(egui::Order::Foreground)
        .pivot(egui::Align2::CENTER_CENTER)
        .fixed_pos(pos)
        .constrain(true)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style())
                .corner_radius(widgets::rounding(10.0))
                .inner_margin(egui::Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.set_width(175.0);
                    ui.vertical(|ui| {
                        let shift_smooth = ed.brush_roles().shift;
                        let k = if shift_smooth { BrushKind::Smooth } else { ed.brush_kind };
                        let brush_header =
                            if shift_smooth { "Smooth brush".to_string() } else { format!("{} brush", k.label()) };
                        ui.label(RichText::new(brush_header).strong());
                        ui.add_space(4.0);

                        ui.columns(2, |cols| {
                            let raise = egui::Button::selectable(!ed.carve, RichText::new("Raise").strong())
                                .min_size(egui::vec2(cols[0].available_width(), 24.0));
                            if tips::hover(cols[0].add(raise), Cmd::Raise.tip()).clicked() {
                                ed.carve = false;
                            }
                            let carve = egui::Button::selectable(ed.carve, RichText::new("Carve").strong())
                                .min_size(egui::vec2(cols[1].available_width(), 24.0));
                            if tips::hover(cols[1].add(carve), Cmd::Carve.tip()).clicked() {
                                ed.carve = true;
                            }
                        });

                        ui.add_space(4.0);
                        ui.separator();
                        ui.add_space(2.0);

                        ui.spacing_mut().slider_width = 165.0;

                        ui.label(RichText::new("Size").weak().small());
                        let size = tips::hover(
                            ui.add(crate::widgets::Bar(size_slider(ed).trailing_fill(true))),
                            Cmd::Radius.tip(),
                        );
                        ring |= size.hovered() || size.dragged();

                        ui.add_space(2.0);
                        let strength_label = if shift_smooth { "Smooth Strength" } else { "Strength" };
                        ui.label(RichText::new(strength_label).weak().small());
                        tips::hover(
                            ui.add(crate::widgets::Bar(strength_slider(ed, k).trailing_fill(true))),
                            if shift_smooth {
                                "Smoothing intensity when holding Shift".to_string()
                            } else {
                                Cmd::Strength.tip()
                            },
                        );

                        ui.add_space(2.0);
                        ui.label(RichText::new("Focal shift").weak().small());
                        let focal = tips::hover(
                            ui.add(crate::widgets::Bar(
                                egui::Slider::new(&mut ed.focal_shift, -1.0..=1.0).max_decimals(2).trailing_fill(true),
                            )),
                            plain::FOCAL_SHIFT,
                        );
                        ring |= focal.hovered() || focal.dragged();

                        if matches!(ed.brush_kind, BrushKind::Crease | BrushKind::SharpCrease) {
                            ui.add_space(2.0);
                            ui.label(RichText::new("Pinch").weak().small());
                            tips::hover(
                                ui.add(crate::widgets::Bar(
                                    egui::Slider::new(&mut ed.crease_pinch, 0.0..=1.0)
                                        .max_decimals(2)
                                        .trailing_fill(true),
                                )),
                                plain::CREASE_PINCH,
                            );
                        }

                        if ed.brush_kind == BrushKind::InsertPrimitive {
                            ui.add_space(2.0);
                            ui.label(RichText::new("Shape").weak().small());
                            egui::ComboBox::from_id_salt("quick_menu_insert_shape")
                                .selected_text(ed.insert_shape.label())
                                .show_ui(ui, |ui| {
                                    for s in oxy_sculpt::InsertShape::ALL {
                                        ui.selectable_value(&mut ed.insert_shape, s, s.label());
                                    }
                                });
                        }

                        ui.add_space(4.0);
                        let hint = if q.held {
                            format!("Release {} to close", Cmd::QuickMenu.shortcut())
                        } else {
                            "Esc or click outside to close".into()
                        };
                        ui.label(RichText::new(hint).weak().small());
                    });
                });
        })
        .response;
    ed.quick_menu_ring = ring;
    if !q.held {
        let (esc, clicked_outside) = ctx.input(|i| {
            let outside = i.pointer.interact_pos().is_some_and(|p| !r.rect.contains(p));
            (i.key_pressed(egui::Key::Escape), i.pointer.any_pressed() && outside)
        });
        if esc || clicked_outside {
            ed.quick_menu = None;
        }
    }
}

/// The one-setting slider opened by S, U, I or O, centred under the
/// pointer so a small sideways drag changes the value.
fn pointer_slider(ctx: &egui::Context, ed: &mut Editor) {
    use crate::editor::SliderKind;
    let Some(ps) = ed.pointer_slider else { return };
    let pos = egui::pos2(ps.pos.x, ps.pos.y) / ed.pixels_per_point;
    let key = ed.keymap.chords(ps.kind.command()).first().map(|c| c.label());
    let r = egui::Area::new(egui::Id::unique("pointer_slider"))
        .order(egui::Order::Foreground)
        .pivot(egui::Align2::CENTER_CENTER)
        .fixed_pos(pos)
        .constrain(true)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style())
                .corner_radius(widgets::rounding(10.0))
                .inner_margin(egui::Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.spacing_mut().slider_width = 180.0;
                    let k = ed.brush_kind;
                    let (title, tip) = match ps.kind {
                        SliderKind::Size => (format!("{} size", k.label()), Cmd::Radius.tip()),
                        SliderKind::Strength => (format!("{} strength", k.label()), Cmd::Strength.tip()),
                        SliderKind::PaintStrength => {
                            ("Paint strength".to_string(), "How strongly the Paint brush lays down color.".into())
                        }
                        SliderKind::FocalShift => ("Focal shift".to_string(), plain::FOCAL_SHIFT.to_string()),
                    };
                    ui.label(RichText::new(title).strong());
                    let slider = match ps.kind {
                        SliderKind::Size => size_slider(ed),
                        SliderKind::Strength => strength_slider(ed, k),
                        SliderKind::PaintStrength => {
                            egui::Slider::new(ed.strength_mut(BrushKind::Paint), 0.01..=1.0).max_decimals(2)
                        }
                        SliderKind::FocalShift => egui::Slider::new(&mut ed.focal_shift, -1.0..=1.0).max_decimals(2),
                    };
                    tips::hover(ui.add(crate::widgets::Bar(slider.trailing_fill(true))), tip);
                    let hint = match key {
                        Some(key) => format!("{key}, Esc or click outside to close"),
                        None => "Esc or click outside to close".into(),
                    };
                    ui.label(RichText::new(hint).weak().small());
                });
        })
        .response;
    let (esc, clicked_outside) = ctx.input(|i| {
        let outside = i.pointer.interact_pos().is_some_and(|p| !r.rect.contains(p));
        (i.key_pressed(egui::Key::Escape), i.pointer.any_pressed() && outside)
    });
    if esc || clicked_outside {
        ed.pointer_slider = None;
    }
}

/// The quick controls floating over the center of the viewport, close to
/// where you sculpt.
fn floating_quick_bar(ctx: &egui::Context, ed: &mut Editor, canvas: egui::Rect) {
    // At the top, keep clear of the axis gizmo in the top-right corner
    // (84 points and its margin, see `orientation_gizmo`); on a narrow
    // viewport (the Touch layout's large controls) the bar wraps onto a
    // second row instead of running under the gizmo and the view strip.
    let top = ed.quick_bar != QuickBar::ViewportBottom;
    let room = if top { canvas.with_max_x(canvas.max.x - 104.0) } else { canvas };
    let (pivot, pos) = if top {
        (egui::Align2::CENTER_TOP, room.center_top() + egui::vec2(0.0, 10.0))
    } else {
        (egui::Align2::CENTER_BOTTOM, room.center_bottom() - egui::vec2(0.0, 12.0))
    };
    let max_width = (room.width() - 40.0).max(140.0);
    let slider_width = if ed.layout == UiLayout::Touch { 180.0f32 } else { 140.0 };
    // The numeric fields sit alongside each slider. Leave room for them
    // when the dock trays make the viewport narrow.
    let slider_width = slider_width.min((max_width * 0.24).max(38.0));
    egui::Area::new(egui::Id::unique("quick_bar")).pivot(pivot).fixed_pos(pos).constrain_to(room).show(ctx, |ui| {
        egui::Frame::popup(ui.style())
            .corner_radius(widgets::rounding(10.0))
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.set_max_width(max_width);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().slider_width = slider_width;
                    quick_controls(ui, ed, false);
                });
            })
            .response
            .context_menu(|ui| arrange_menu(ui, ed_layout_snapshot(ed)));
    });
}

/// On-screen stand-ins for the Shift / Ctrl / Alt keys: tap to turn on,
/// tap again to turn off. They stay on until turned off, so they work with
/// one finger or a pen.
fn touch_modifier_buttons(ui: &mut Ui, ed: &mut Editor, w: f32) {
    let smooth = format!("Tap to smooth every stroke (like holding {}); tap again to stop", ed.keymap.smooth.label());
    let mask = format!("Tap to paint the mask (like holding {}); tap again to stop", ed.keymap.mask.label());
    let invert = format!(
        "Tap to make every stroke work the other way (like holding {}); tap again to stop",
        ed.keymap.invert.label()
    );
    let t = &mut ed.touch_modifiers;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
        for (on, label, tip) in [
            (&mut t.shift, "Smooth", smooth.as_str()),
            (&mut t.ctrl, "Mask", mask.as_str()),
            (&mut t.alt, "Invert", invert.as_str()),
        ] {
            let b = egui::Button::selectable(*on, RichText::new(label).strong()).min_size(egui::vec2(w, 44.0));
            if tips::hover(ui.add(b), tip).clicked() {
                *on = !*on;
            }
        }
    });
}

/// Brush, alpha and material previews at the top of the left panel; each
/// opens a picker with thumbnails.
/// Size of the current brush / alpha / material tiles.
const CURRENT_TILE: f32 = 58.0;

/// Width of the narrow (one-column) side shelf.
fn narrow_shelf_width(layout: UiLayout) -> f32 {
    let tile = if layout == UiLayout::Touch { 66.0 } else { CURRENT_TILE };
    tile + 26.0
}

/// While Poly Edit is open: buttons for what it works on, under the
/// current tiles at the top of the shelf (#275). The same as keys 1-4.
fn poly_mode_buttons(ui: &mut Ui, ed: &mut Editor, stacked: bool) {
    use crate::polyedit::ElementMode;
    let Some(mode) = ed.poly_edit.as_ref().map(|pe| pe.mode) else { return };
    let mut buttons = |ui: &mut Ui| {
        for m in ElementMode::ALL {
            let icon = match m {
                ElementMode::Faces => Icon::ModeFaces,
                ElementMode::Edges => Icon::ModeEdges,
                ElementMode::Points => Icon::ModePoints,
                ElementMode::Auto => Icon::ModeAuto,
            };
            let tip = format!("{} ({}): {}", m.label(), m.key(), m.help());
            if widgets::icon_button(ui, icon, mode == m, true, &tip).clicked() {
                ed.set_poly_mode(m);
            }
        }
    };
    ui.add_space(4.0);
    if stacked {
        ui.vertical_centered(|ui| buttons(ui));
    } else {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Poly Edit").weak().small());
            buttons(ui);
        });
    }
}

fn selection_shapes() -> [(crate::editor::SelectShape, &'static str); 5] {
    use crate::editor::SelectShape;
    [
        (SelectShape::Rectangle, plain::SELECTION_RECT),
        (SelectShape::Lasso, plain::SELECTION_LASSO),
        (SelectShape::Circle, plain::SELECTION_CIRCLE),
        (SelectShape::Ellipse, plain::SELECTION_ELLIPSE),
        (SelectShape::Curve, plain::SELECTION_CURVE),
    ]
}

fn selection_picker(ui: &mut Ui, ed: &mut Editor) {
    if ed.narrow_shelf && ed.shelf != ShelfPosition::Bottom {
        ui.vertical_centered(|ui| selection_tile(ui, ed));
    } else {
        selection_tile(ui, ed);
    }
}

const SELECTION_PICKER_TIP: &str = "Selection shape for masking, visibility, Paint Groups, or a cutter";

fn selection_tile(ui: &mut Ui, ed: &mut Editor) {
    selection_control(ui, ed, false);
}

fn selection_picker_choice(ed: &Editor) -> Option<crate::editor::CutterShape> {
    use crate::editor::CutterShape;
    // Modifier keys choose the gesture without changing the shelf layout.
    if ed.brush_kind.is_curve_cut() {
        Some(ed.cut_shape)
    } else if ed.brush_kind == BrushKind::PaintGroups {
        ed.group_paint_shape.map(CutterShape::Shape)
    } else {
        Some(CutterShape::Shape(ed.selection_shape))
    }
}

fn selection_picker_display(choice: Option<crate::editor::CutterShape>) -> (Icon, &'static str) {
    use crate::editor::CutterShape;
    match choice {
        None => (Icon::Groups, "Freehand"),
        Some(CutterShape::Line) => (Icon::CutLine, "Line"),
        Some(CutterShape::Shape(shape)) => (Icon::Selection(shape), shape.label()),
    }
}

fn selection_control(ui: &mut Ui, ed: &mut Editor, compact: bool) {
    use crate::editor::{CutterShape, SelectShape};
    let cutter = ed.brush_kind.is_curve_cut();
    let group_paint = ed.brush_kind == BrushKind::PaintGroups;
    let active = selection_picker_choice(ed);
    let (icon, label) = selection_picker_display(active);
    let tile = picker_button(ui, widgets::TilePreview::Icon(icon), label, SELECTION_PICKER_TIP, compact);
    egui::Popup::from_toggle_button_response(&tile).show(|ui| {
        let heading = if cutter {
            "Cutter shape"
        } else if group_paint {
            "Paint Groups shape"
        } else {
            "Selection"
        };
        ui.label(RichText::new(heading).strong());
        if cutter && matches!(ed.cut_shape, CutterShape::Line | CutterShape::Shape(SelectShape::Curve)) {
            ui.checkbox(&mut ed.cut_limit_segment, "Limit to Segment")
                .on_hover_text("Stop Line or Curve cuts at the drawn endpoints");
        }
        let mut picked = None;
        let mut option = |ui: &mut Ui, shape: Option<CutterShape>, icon, label, tip: &str| {
            // A labeled row presents the icon and text as one click target.
            let (rect, response) =
                ui.allocate_exact_size(egui::vec2(136.0, ui.spacing().interact_size.y), egui::Sense::click());
            let selected = active == shape;
            response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, label));
            let visuals = ui.style().interact_selectable(&response, selected);
            ui.painter().rect_filled(rect, visuals.corner_radius, visuals.weak_bg_fill);
            let icon_rect =
                egui::Rect::from_center_size(rect.left_center() + egui::vec2(15.0, 0.0), egui::Vec2::splat(16.0));
            widgets::paint_icon(ui.painter(), icon_rect, icon, visuals.fg_stroke.color);
            ui.painter().text(
                rect.left_center() + egui::vec2(29.0, 0.0),
                egui::Align2::LEFT_CENTER,
                label,
                egui::TextStyle::Button.resolve(ui.style()),
                visuals.fg_stroke.color,
            );
            let response = tips::hover(response, tip);
            if response.clicked() {
                picked = Some(shape);
            }
        };
        if cutter {
            option(
                ui,
                Some(CutterShape::Line),
                Icon::CutLine,
                "Line",
                "Drag a straight cut. Hold Alt to flip the side.",
            );
        }
        if group_paint {
            option(ui, None, Icon::Groups, "Freehand", "Paint face groups with the brush.");
        }
        for (shape, tip) in selection_shapes() {
            option(ui, Some(CutterShape::Shape(shape)), Icon::Selection(shape), shape.label(), tip);
        }
        if let Some(shape) = picked {
            if cutter && let Some(shape) = shape {
                ed.cut_shape = shape;
            } else if group_paint {
                ed.group_paint_shape = match shape {
                    Some(CutterShape::Shape(shape)) => Some(shape),
                    _ => None,
                };
            } else if let Some(CutterShape::Shape(selection)) = shape {
                ed.selection_shape = selection;
            }
            ed.select_curve = None;
            ui.close();
        }
    });
}

const COMPACT_PICKER_WIDTH: f32 = 120.0;

fn picker_button(
    ui: &mut Ui,
    preview: widgets::TilePreview<'_>,
    label: &str,
    tip: &str,
    compact: bool,
) -> egui::Response {
    if !compact {
        return widgets::tile(ui, preview, label, tip, CURRENT_TILE);
    }
    let response = ui
        .scope(|ui| {
            ui.set_max_width(COMPACT_PICKER_WIDTH);
            ui.add(egui::Button::new(label).truncate())
        })
        .inner;
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
    tips::hover(response, format!("{label} — {tip}"))
}

fn current_tiles(ui: &mut Ui, ed: &mut Editor, stacked: bool) {
    current_pickers(ui, ed, stacked, false);
}

fn current_pickers(ui: &mut Ui, ed: &mut Editor, stacked: bool, compact: bool) {
    let ctx = ui.ctx().clone();
    // Side by side, or stacked in the narrow shelf.
    let layout = if stacked {
        egui::Layout::top_down(egui::Align::Center)
    } else {
        egui::Layout::left_to_right(egui::Align::Min)
    };
    ui.with_layout(layout, |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if stacked {
            ui.spacing_mut().item_spacing.y = 6.0;
        }
        let brush_tex = widgets::brush_texture(&ctx, ed.brush_kind);
        let r = picker_button(
            ui,
            widgets::TilePreview::Texture(&brush_tex),
            ed.living.layer_brush.map_or(ed.brush_kind.label(), |tool| tool.label()),
            plain::BRUSH_TILE,
            compact,
        );
        brush_picker(&r, ui.style(), ed);

        if compact {
            for index in 0..ed.favorite_brushes.len() {
                let brush = ed.favorite_brushes[index];
                if widgets::brush_icon_button(
                    ui,
                    brush,
                    ed.living.layer_brush.is_none() && ed.brush_kind == brush,
                    22.0,
                    None,
                )
                .clicked()
                {
                    ed.living.layer_brush = None;
                    ed.brush_kind = brush;
                }
            }
        }

        let alpha = ed.alpha.and_then(|i| ed.alphas.get(i)).cloned();
        let alpha_tex = alpha.as_ref().map(|a| alpha_preview_texture(&ctx, a, ed.alpha_invert));
        let caption = alpha.as_ref().map_or("No alpha".to_string(), |a| a.name.clone());
        let r = picker_button(
            ui,
            alpha_tex.as_ref().map_or(widgets::TilePreview::Empty, |t| {
                widgets::TilePreview::RotatedTexture(t, ed.alpha_rotation_deg)
            }),
            &caption,
            plain::ALPHA_TILE,
            compact,
        );
        egui::Popup::from_toggle_button_response(&r).show(|ui| {
            ui.label(RichText::new("Alphas").strong());
            let height = (ui.ctx().content_rect().height() * 0.5).max(100.0);
            egui::ScrollArea::vertical().max_height(height).show(ui, |ui| {
                egui::Grid::new("alpha_picker").spacing([6.0, 6.0]).show(ui, |ui| {
                    let none = tips::alpha_tip("None");
                    if widgets::thumb(ui, None, "None", ed.alpha.is_none(), &none).clicked() {
                        ed.alpha = None;
                    }
                    let alphas = ed.alphas.clone();
                    for (i, a) in alphas.iter().enumerate() {
                        let t = alpha_texture(&ctx, a);
                        let tip = tips::alpha_tip(&a.name);
                        if widgets::thumb(ui, Some(&t), &a.name, ed.alpha == Some(i), &tip).clicked() {
                            ed.alpha = Some(i);
                        }
                        if i % 4 == 2 {
                            ui.end_row();
                        }
                    }
                });
            });
            if tips::hover(ui.button("Load image…"), plain::LOAD_IMAGE).clicked() {
                ed.request_load_alpha = true;
            }
            capture_controls(ui, ed);
        });

        let custom_lit = ed.view.lighting.enabled && !ed.view.lighting.light_matcap;
        let mat_tex;
        let (preview, label) = if custom_lit {
            let [r, g, b] = ed.view.lighting.surface;
            let color = egui::Rgba::from_rgb(r, g, b).into();
            (widgets::TilePreview::Color(color), "Custom".into())
        } else {
            mat_tex = match ed.custom_matcap.and_then(|i| ed.custom_matcaps.get(i)) {
                Some(m) => custom_matcap_texture(&ctx, m),
                None => widgets::material_texture(&ctx, ed.matcap),
            };
            (widgets::TilePreview::Texture(&mat_tex), ed.material_label())
        };
        let r = picker_button(ui, preview, &label, plain::MATERIAL_TILE, compact);
        egui::Popup::from_toggle_button_response(&r)
            // Keep the picker open while comparing materials.
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.horizontal(|ui| {
                    menu_dock::drag_handle(ui, DockMenu::Materials, "Materials");
                    menu_dock::place_buttons(ui, ed, DockMenu::Materials);
                    if ui.small_button("Close").clicked() {
                        ui.close();
                    }
                });
                quick_material_target(ui, ed);
                lit_material_controls(ui, ed);
                crate::matcap_color_ui::show(ui, ed);
                matcap_swatches(ui, ed, false);
                if ui.button("Open Materials panel…").clicked() {
                    show_materials_panel(ui.ctx(), ed);
                    ui.close();
                }
            });
    });
}

fn view_actions(ui: &mut Ui, ed: &mut Editor) {
    if tips::button_km(ui, &ed.keymap, "Frame", Cmd::Frame).clicked() && !ed.frame_uv_selection() {
        ed.frame();
    }
    if tips::button_km(ui, &ed.keymap, "Zoom in", Cmd::ZoomIn).clicked() {
        ed.zoom_view(1.0);
    }
    if tips::button_km(ui, &ed.keymap, "Zoom out", Cmd::ZoomOut).clicked() {
        ed.zoom_view(-1.0);
    }
    tips::menu(ui, "Split view", "Show two viewports with their own cameras (RFC 0054)", |ui| {
        for layout in crate::split_view::SplitLayout::ALL {
            if ui.selectable_label(ed.split == layout, layout.label()).clicked() {
                ed.set_split(layout);
                ui.close();
            }
        }
    });
    // Long groups live in submenus so the menu fits on small screens.
    tips::menu(ui, "Camera", "Snap to a side view, orthographic view and focal length", |ui| {
        if tips::button_km(ui, &ed.keymap, "Front", Cmd::Front).clicked() {
            ed.camera.snap(0.0, 0.0);
        }
        if tips::button_km(ui, &ed.keymap, "Back", Cmd::Back).clicked() {
            ed.camera.snap(std::f32::consts::PI, 0.0);
        }
        if tips::button_km(ui, &ed.keymap, "Left", Cmd::Left).clicked() {
            ed.camera.snap(-std::f32::consts::FRAC_PI_2, 0.0);
        }
        if tips::button_km(ui, &ed.keymap, "Right", Cmd::Right).clicked() {
            ed.camera.snap(std::f32::consts::FRAC_PI_2, 0.0);
        }
        if tips::button_km(ui, &ed.keymap, "Top", Cmd::Top).clicked() {
            ed.camera.snap(0.0, 1.55);
        }
        if tips::button_km(ui, &ed.keymap, "Bottom", Cmd::Bottom).clicked() {
            ed.camera.snap(0.0, -1.55);
        }
        ui.separator();
        tips::check_km(
            ui,
            &ed.keymap,
            &mut ed.documents[ed.active_document].camera.orthographic,
            "Orthographic",
            Cmd::Ortho,
        );
        tips::menu(ui, "Focal length", plain::FOCAL_LENGTH_MENU, |ui| {
            ui.set_min_width(280.0);
            focal_length_controls(ui, ed);
        });
    });
    tips::menu(ui, "X-ray", "Fade meshes to see geometry behind them", |ui| {
        ui.set_min_width(320.0);
        xray_controls(ui, ed);
    });
    if ui.button("References…").clicked() {
        ed.show_references = true;
        ui.close();
    }
    if ui.button("Shading…").on_hover_text("Open viewport shading settings").clicked() {
        ed.show_shading = true;
        ui.close();
    }
    tips::menu(ui, "Inactive pieces", plain::INACTIVE_PIECES, |ui| inactive_pieces_menu(ui, ed));
    tips::menu(ui, "Brush cursor", "How the brush circle is drawn over the model", |ui| {
        surface_cursor_checkbox(ui, ed);
        ui.checkbox(&mut ed.hide_cursor_during_stroke, "Hide circle during stroke")
            .on_hover_text("Hides the circular brush radius outline while actively sculpting so the mesh deformation is clearly visible.");
    });
    if ui.button("Materials panel…").clicked() {
        show_materials_panel(ui.ctx(), ed);
        ui.close();
    }
    view_material_menu(ui, ed);
    ui.separator();
    if tips::button(ui, "Theme…", Cmd::ThemeWindow).clicked() {
        ed.open_theme(crate::editor::ThemeTab::Themes);
    }
    tips::check_km(ui, &ed.keymap, &mut ed.show_panels, "Show panels", Cmd::Panels);
    let mut inspector = ed.show_panels && ed.show_inspector;
    if tips::check_km(ui, &ed.keymap, &mut inspector, "Show settings panel", Cmd::SettingsPanel).changed() {
        ed.toggle_settings_panel();
    }
    ui.checkbox(&mut ed.show_parts_bin, "Recipe Box")
        .on_hover_text("Show the Recipe Box window (movable; close with ×). Drag a recipe onto the model to place it.");
}

fn dock_header(ui: &mut Ui, ed: &mut Editor, menu: DockMenu) {
    ui.horizontal(|ui| {
        menu_dock::drag_handle(ui, menu, menu.label());
        menu_dock::place_buttons(ui, ed, menu);
    });
    ui.separator();
}

/// Render the shared task groups in an in-window or docked menu.
fn draw_task_menu(ui: &mut Ui, ed: &mut Editor, node: crate::menu_model::Node) {
    let mut action = None;
    draw_menu_node(ui, ed, node, &mut action);
    debug_assert!(action.is_none(), "task menus contain editor commands");
}

pub(crate) fn draw_menu_node(
    ui: &mut Ui,
    ed: &mut Editor,
    node: crate::menu_model::Node,
    action: &mut Option<UiAction>,
) {
    use crate::menu_model::Node;
    match node {
        Node::Sub { label, enabled, items } => {
            ui.add_enabled_ui(enabled, |ui| {
                ui.menu_button(label, |ui| {
                    for item in items {
                        draw_menu_node(ui, ed, item, action);
                    }
                });
            });
        }
        Node::Item(item) => {
            let label = match item.checked {
                Some(true) => format!("✓ {}", item.label),
                _ => item.label,
            };
            let response = if let Some(command) = item.shortcut {
                tips::button_on_km(ui, &ed.keymap, item.enabled, &label, command)
            } else {
                ui.add_enabled(item.enabled, egui::Button::new(&label))
            };
            if response.clicked() {
                if let Some(next) = crate::menu_model::activate(ed, ui.ctx(), item.id) {
                    *action = Some(next);
                }
                ui.close();
            }
        }
        Node::Separator => {
            ui.separator();
        }
    }
}

fn dock_menu_contents(ui: &mut Ui, ed: &mut Editor, menu: DockMenu, busy: bool) {
    match menu {
        DockMenu::Materials => materials_contents(ui, ed, busy || modeling_mode(ed), None),
        DockMenu::Pieces => piece_actions(ui, ed, busy),
        DockMenu::Mesh => mesh_actions(ui, ed, busy),
        DockMenu::Tools => tool_actions(ui, ed, busy),
        DockMenu::Groups => group_actions(ui, ed),
        DockMenu::Mask => mask_actions(ui, ed),
        DockMenu::View => view_actions(ui, ed),
    }
}

fn dock_trays(ui: &mut Ui, ed: &mut Editor, busy: bool) {
    for &side in PanelSide::ALL {
        let inside_inspector = ed.layout != UiLayout::Workspaces && ed.show_inspector && ed.panels == side;
        if inside_inspector || !ed.menu_docks.contains(&Some(side)) {
            continue;
        }
        let panel = match side {
            PanelSide::Left => egui::Panel::left("left_dock_tray"),
            PanelSide::Right => egui::Panel::right("right_dock_tray"),
        };
        let max_w = (ui.available_width() - metrics(ed.layout).strip_width - 120.0).clamp(40.0, 350.0);
        panel.resizable(true).min_size(175.0f32.min(max_w)).max_size(max_w).default_size(228.0f32.min(max_w)).show(
            ui,
            |ui| {
                let narrow = max_w < 175.0;
                egui::ScrollArea::new([narrow, true]).auto_shrink([false, false]).show(ui, |ui| {
                    if narrow {
                        ui.set_min_width(175.0);
                    }
                    docked_menus(ui, ed, side, busy);
                });
            },
        );
    }
}

fn docked_menus(ui: &mut Ui, ed: &mut Editor, side: PanelSide, busy: bool) {
    for menu in DockMenu::ALL {
        if ed.menu_docks[menu as usize] != Some(side) {
            continue;
        }
        let material_tab = if menu == DockMenu::Materials { take_materials_reveal(ui) } else { None };
        let reveal = menu_dock::take_reveal(ui, menu) || material_tab.is_some();
        if reveal {
            ui.scroll_to_cursor(Some(egui::Align::TOP));
        }
        let id = format!("dock_{}", menu.label());
        widgets::section_with_id(ui, &id, menu.label(), "Docked menu", true, reveal.then_some(true), |ui| {
            ui.horizontal(|ui| {
                menu_dock::drag_handle(ui, menu, "Drag");
                let (other, label) = match side {
                    PanelSide::Left => (PanelSide::Right, "Move right"),
                    PanelSide::Right => (PanelSide::Left, "Move left"),
                };
                if ui.small_button(label).clicked() {
                    menu_dock::place(ui.ctx(), ed, menu, other);
                }
                if ui.small_button("Undock").clicked() {
                    ed.menu_docks[menu as usize] = None;
                }
            });
            // Commands can close their original menu without closing the tray.
            ui.scope_builder(egui::UiBuilder::new().closable(), |ui| {
                if menu == DockMenu::Materials {
                    materials_contents(ui, ed, busy || modeling_mode(ed), material_tab.flatten());
                } else {
                    dock_menu_contents(ui, ed, menu, busy);
                }
            });
        });
    }
}

fn view_material_menu(ui: &mut Ui, ed: &mut Editor) {
    let height = (ui.ctx().content_rect().height() - 48.0).max(160.0);
    let config = egui::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    let (response, _) = egui::menu::SubMenuButton::new("Material").config(config).ui(ui, |ui| {
        egui::ScrollArea::vertical().max_height(height).show(ui, |ui| {
            dock_header(ui, ed, DockMenu::Materials);
            quick_material_target(ui, ed);
            lit_material_controls(ui, ed);
            crate::matcap_color_ui::show(ui, ed);
            for m in MatcapPreset::ALL {
                let resp = tips::hover(ui.radio(ed.is_chosen_matcap(m), m.label()), tips::matcap_tip(m));
                if resp.hovered() {
                    ed.preview_choice(m);
                }
                if resp.clicked() {
                    ed.choose_matcap(m);
                }
            }
            for i in 0..ed.custom_matcaps.len() {
                let name = ed.custom_matcaps[i].name.clone();
                let tip = format!("{name}. A material you loaded.");
                let resp = tips::hover(ui.radio(ed.is_chosen_custom_matcap(i), name), tip);
                if resp.hovered() {
                    ed.preview_custom_choice(i);
                }
                if resp.clicked() {
                    ed.choose_custom_matcap(i);
                }
            }
            if tips::button(ui, "Load matcap…", Cmd::LoadMatcap).clicked() {
                ed.request_load_matcap = true;
                ui.close();
            }
        });
    });
    tips::hover(response, "Matcaps and transmissive viewport materials");
}

fn matcap_swatches(ui: &mut Ui, ed: &mut Editor, wrap: bool) {
    let ctx = ui.ctx().clone();
    let draw_presets = |ui: &mut Ui| {
        for m in MatcapPreset::ALL {
            let t = widgets::material_texture(&ctx, m);
            let resp = widgets::thumb(ui, Some(&t), m.label(), ed.is_chosen_matcap(m), tips::matcap_tip(m));
            if resp.hovered() {
                ed.preview_choice(m);
            }
            if resp.clicked() {
                ed.choose_matcap(m);
            }
        }
    };
    if wrap {
        ui.horizontal_wrapped(draw_presets);
    } else {
        ui.horizontal(draw_presets);
    }
    if !ed.custom_matcaps.is_empty() {
        ui.label(RichText::new("Yours (right-click to remove)").weak().small());
        let mut remove = None;
        ui.horizontal_wrapped(|ui| {
            for i in 0..ed.custom_matcaps.len() {
                let m = &ed.custom_matcaps[i];
                let t = custom_matcap_texture(&ctx, m);
                let tip = format!("{}. A material you loaded. Right-click to remove it.", m.name);
                let r = widgets::thumb(ui, Some(&t), &m.name, ed.is_chosen_custom_matcap(i), &tip);
                if r.hovered() {
                    ed.preview_custom_choice(i);
                }
                if r.clicked() {
                    ed.choose_custom_matcap(i);
                }
                r.context_menu(|ui| {
                    if tips::hover(ui.button("Remove"), plain::REMOVE_MATCAP).clicked() {
                        remove = Some(i);
                    }
                });
            }
        });
        if let Some(i) = remove {
            ed.remove_custom_matcap(i);
        }
    }
    if tips::button(ui, "Load matcap…", Cmd::LoadMatcap).clicked() {
        ed.request_load_matcap = true;
    }
}

const MATERIALS_ID: &str = "materials_inspector";
const REVEAL_MATERIALS: &str = "reveal_materials_inspector";

pub(crate) fn show_materials_panel(ctx: &egui::Context, ed: &mut Editor) {
    reveal_materials(ctx, ed, None);
}

fn reveal_materials(ctx: &egui::Context, ed: &mut Editor, tab: Option<MaterialsTab>) {
    ed.show_panels = true;
    if ed.menu_docks[DockMenu::Materials as usize].is_none() {
        ed.show_inspector = true;
    }
    ctx.data_mut(|data| data.insert_temp(egui::Id::unique(REVEAL_MATERIALS), tab));
    ctx.request_repaint();
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MaterialsTab {
    Matcaps,
    Glass,
    Fur,
    Render,
}

fn take_materials_reveal(ui: &Ui) -> Option<Option<MaterialsTab>> {
    ui.data_mut(|data| data.remove_temp::<Option<MaterialsTab>>(egui::Id::unique(REVEAL_MATERIALS)))
}

fn materials_panel(ui: &mut Ui, ed: &mut Editor, busy: bool) {
    let reveal = take_materials_reveal(ui);
    if reveal.is_some() {
        ui.scroll_to_cursor(Some(egui::Align::Center));
    }
    let has_fur = ed.scene.try_active().is_some_and(|piece| piece.fur.is_some());
    widgets::section_with_id(
        ui,
        MATERIALS_ID,
        "Materials",
        "Matcaps, viewport glass, fur coats and render materials.",
        has_fur,
        reveal.map(|_| true),
        |ui| materials_contents(ui, ed, busy, reveal.flatten()),
    );
}

fn materials_contents(ui: &mut Ui, ed: &mut Editor, busy: bool, tab: Option<MaterialsTab>) {
    let has_fur = ed.scene.try_active().is_some_and(|piece| piece.fur.is_some());
    let id = egui::Id::unique("materials_tab");
    let default_tab = if has_fur {
        MaterialsTab::Fur
    } else if ed
        .scene
        .try_active()
        .and_then(|p| p.material.as_deref())
        .and_then(oxy_render::GlassMaterial::from_key)
        .is_some()
    {
        MaterialsTab::Glass
    } else {
        MaterialsTab::Matcaps
    };
    let mut tab = tab.or_else(|| ui.data(|data| data.get_temp::<MaterialsTab>(id))).unwrap_or(default_tab);
    ui.horizontal_wrapped(|ui| {
        ui.selectable_value(&mut tab, MaterialsTab::Matcaps, "Matcaps");
        ui.selectable_value(&mut tab, MaterialsTab::Glass, "Glass");
        ui.selectable_value(&mut tab, MaterialsTab::Fur, "Fur");
        ui.selectable_value(&mut tab, MaterialsTab::Render, "Render");
    });
    ui.data_mut(|data| data.insert_temp(id, tab));
    match tab {
        MaterialsTab::Matcaps => {
            material_target(ui, ed);
            lit_material_controls(ui, ed);
            crate::matcap_color_ui::show(ui, ed);
            matcap_swatches(ui, ed, true);
        }
        MaterialsTab::Render => crate::shot_preview::material_controls(ui, ed),
        MaterialsTab::Glass | MaterialsTab::Fur => {
            let Some(piece) = ed.scene.try_active() else {
                ui.label("Select a piece.");
                return;
            };
            ui.label(egui::RichText::new(&piece.name).small().strong());
            if tab == MaterialsTab::Glass {
                use_scene_material(ui, ed);
                glass_presets(ui, ed);
                glass_controls(ui, ed);
            } else {
                crate::fur::section(ui, ed, busy);
            }
        }
    }
}

fn brush_picker(button: &egui::Response, style: &egui::Style, ed: &mut Editor) {
    let screen = button.ctx.content_rect();
    let above = button.rect.top() - screen.top();
    let below = screen.bottom() - button.rect.bottom();
    let (align, alternate) = if above > below {
        (egui::RectAlign::TOP_START, egui::RectAlign::TOP_END)
    } else {
        (egui::RectAlign::BOTTOM_START, egui::RectAlign::BOTTOM_END)
    };
    const GAP: f32 = 3.0;
    let frame = egui::Frame::popup(style);
    let content_height = above.max(below) - GAP - frame.total_margin().sum().y;
    egui::Popup::from_toggle_button_response(button)
        .align(align)
        .align_alternatives(&[alternate])
        .gap(GAP)
        .frame(frame)
        .show(|ui| {
            // Give the popup a real layout budget before the scroll area measures it.
            ui.set_max_height(content_height.max(0.0));
            ui.label(RichText::new("Brushes").strong());
            crate::brush_shelves::controls(ui, ed);
            let named = ed.brush_shelves.active().cloned();
            if let Some(shelf) = &named
                && crate::brush_shelves::preset_tiles(ui, ed, &shelf.presets)
            {
                ui.close();
            }
            let brushes = named.as_ref().map_or(BrushKind::ALL.as_slice(), |shelf| shelf.brushes.as_slice());
            egui::ScrollArea::vertical().show(ui, |ui| {
                egui::Grid::new("brush_picker").spacing([6.0, 6.0]).show(ui, |ui| {
                    for (i, k) in brushes.iter().copied().enumerate() {
                        let t = widgets::brush_texture(ui.ctx(), k);
                        let tip = tips::brush_tip(k, ed.number_key(k).as_deref());
                        if widgets::thumb(
                            ui,
                            Some(&t),
                            k.label(),
                            ed.living.layer_brush.is_none() && ed.brush_kind == k,
                            &tip,
                        )
                        .clicked()
                        {
                            ed.living.layer_brush = None;
                            ed.brush_kind = k;
                            ui.close();
                        }
                        if i % 4 == 3 {
                            ui.end_row();
                        }
                    }
                });
            });
        });
}

/// Scene-wide surface settings used by viewport lighting, regardless of the
/// target chosen for assigning individual matcaps.
fn lit_material_controls(ui: &mut Ui, ed: &mut Editor) {
    let lighting = &mut ed.view.lighting;
    if !lighting.enabled {
        return;
    }
    ui.horizontal(|ui| {
        ui.label("Lit surface");
        ui.selectable_value(&mut lighting.light_matcap, true, "Matcap");
        ui.selectable_value(&mut lighting.light_matcap, false, "Custom");
    });
    let mut color_picker = None;
    egui::Grid::new("lit_material").num_columns(2).show(ui, |ui| {
        if !lighting.light_matcap {
            ui.label("Color");
            let color = egui::Color32::from(egui::Rgba::from_rgb(
                lighting.surface[0],
                lighting.surface[1],
                lighting.surface[2],
            ));
            let id = ui.make_persistent_id("surface_color_picker");
            let mut picker = ui.data(|data| data.get_temp::<([f32; 3], egui::ecolor::Hsva)>(id));
            let label = if picker.is_some() { "Close surface color picker" } else { "Edit surface color" };
            let swatch = ui.add(egui::Button::new("").fill(color).min_size(egui::vec2(28.0, 0.0)));
            swatch.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
            // A separate color menu would replace the Materials popup.
            if swatch.on_hover_text(label).clicked() {
                if picker.take().is_none() {
                    picker = Some((lighting.surface, egui::ecolor::Hsva::from_rgb(lighting.surface)));
                } else {
                    ui.data_mut(|data| data.remove::<([f32; 3], egui::ecolor::Hsva)>(id));
                }
            }
            if let Some((rgb, hsva)) = picker {
                let hsva = if rgb == lighting.surface { hsva } else { egui::ecolor::Hsva::from_rgb(lighting.surface) };
                color_picker = Some((id, hsva));
            }
            ui.end_row();
        }
        ui.label("Roughness");
        ui.add(widgets::Bar(egui::Slider::new(&mut lighting.roughness, 0.05..=1.0)));
        ui.end_row();
        ui.label("Specular");
        ui.add(widgets::Bar(egui::Slider::new(&mut lighting.specular, 0.0..=1.0)));
        ui.end_row();
    });
    if let Some((id, mut hsva)) = color_picker {
        ui.scope(|ui| {
            ui.spacing_mut().slider_width = 210.0;
            egui::widgets::color_picker::color_picker_hsva_2d(
                ui,
                &mut hsva,
                egui::widgets::color_picker::Alpha::Opaque,
            );
            let edited = hsva.to_rgb();
            // The picker's HSV conversion has small rounding differences even without an edit.
            if edited.iter().zip(lighting.surface).any(|(new, old)| (new - old).abs() > 1e-6) {
                lighting.surface = edited;
            }
        });
        ui.data_mut(|data| data.insert_temp(id, (lighting.surface, hsva)));
    }
    ui.separator();
}

/// Whether the material pickers set the whole scene's material or just the
/// active piece's, and a way back to the scene's for the piece.
fn material_target(ui: &mut Ui, ed: &mut Editor) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("For").small().weak());
        if ui
            .selectable_label(!ed.material_for_piece, "Whole scene")
            .on_hover_text("Pick the material every piece shows, unless it has its own.")
            .clicked()
        {
            ed.material_for_piece = false;
        }
        let Some(name) = ed.scene.try_active().map(|p| p.name.clone()) else {
            return;
        };
        if ui
            .selectable_label(ed.material_for_piece, format!("{name} only"))
            .on_hover_text("Pick a material for the active piece alone. It's saved with the project.")
            .clicked()
        {
            ed.material_for_piece = true;
        }
    });
    if ed.material_for_piece {
        use_scene_material(ui, ed);
    }
}

fn quick_material_target(ui: &mut Ui, ed: &mut Editor) {
    material_target(ui, ed);
    if ed.material_for_piece && ed.scene.try_active().is_some() {
        glass_presets(ui, ed);
        if ui.button("Glass settings…").clicked() {
            reveal_materials(ui.ctx(), ed, Some(MaterialsTab::Glass));
            ui.close();
        }
        ui.separator();
    }
}

fn use_scene_material(ui: &mut Ui, ed: &mut Editor) {
    if ed.scene.try_active().is_some_and(|p| p.material.is_some() || p.matcap_color.is_some())
        && ui
            .small_button("Use the scene's material")
            .on_hover_text("The active piece goes back to showing the scene's material.")
            .clicked()
    {
        ed.set_piece_material(None);
    }
}

fn glass_presets(ui: &mut Ui, ed: &mut Editor) {
    use oxy_render::GlassMaterial;

    let stored = ed.scene.try_active().and_then(|piece| piece.material.as_deref()).and_then(GlassMaterial::from_key);
    ui.horizontal(|ui| {
        for preset in [GlassMaterial::CLEAR, GlassMaterial::FROSTED] {
            if ui
                .selectable_label(stored.is_some_and(|glass| glass.label() == preset.label()), preset.label())
                .clicked()
            {
                ed.set_piece_material(Some(preset.key()));
            }
        }
    });
}

fn glass_controls(ui: &mut Ui, ed: &mut Editor) {
    use oxy_render::GlassMaterial;

    let Some(piece) = ed.scene.try_active() else { return };
    let piece_id = piece.id;
    let stored = piece.material.as_deref().and_then(GlassMaterial::from_key);
    let Some(stored) = stored else { return };
    let id = egui::Id::unique(("glass_draft", ed.id, piece_id));
    let mut draft = ui
        .data_mut(|d| d.get_temp::<(GlassMaterial, GlassMaterial)>(id))
        .filter(|(original, _)| *original == stored)
        .map_or(stored, |(_, current)| current);
    ui.add(widgets::Bar(egui::Slider::new(&mut draft.roughness, 0.0..=1.0).text("Roughness")));
    ui.add(widgets::Bar(egui::Slider::new(&mut draft.ior, 1.0..=2.5).text("Refraction (IOR)")))
        .on_hover_text("Controls how far the glass bends what you see behind it.");
    ui.checkbox(&mut draft.exit_refraction, "Exit refraction")
        .on_hover_text("Bend light again where it leaves a closed piece. Uses an extra viewport pass.");
    ui.add(widgets::Bar(egui::Slider::new(&mut draft.absorption, 0.0..=4.0).text("Absorption")))
        .on_hover_text("Deepens a colored tint through thicker glass. At zero, tint is uniform.");
    ui.collapsing("Tint", |ui| {
        let [r, g, b] = draft.tint;
        let mut hsv = egui::ecolor::Hsva::from(Color32::from_rgb(r, g, b));
        if egui::widgets::color_picker::color_picker_hsva_2d(ui, &mut hsv, egui::widgets::color_picker::Alpha::Opaque) {
            let [r, g, b, _] = Color32::from(hsv).to_array();
            draft.tint = [r, g, b];
        }
    });
    if let Some(seed) = &mut draft.frost_seed
        && ui.button("Reseed frost").on_hover_text("Generate a different procedural frost pattern.").clicked()
    {
        *seed = seed.wrapping_add(1);
    }
    if draft != stored {
        ui.horizontal(|ui| {
            if ui.button("Apply glass settings").clicked() {
                ed.set_piece_material(Some(draft.key()));
            } else if ui.button("Reset changes").clicked() {
                draft = stored;
            } else {
                ed.preview_piece_material = Some(draft.key());
            }
        });
    }
    ui.data_mut(|d| d.insert_temp(id, (stored, draft)));
    ui.separator();
}

/// Preview of a custom matcap as a round image (cached per name).
fn custom_matcap_texture(ctx: &egui::Context, m: &crate::matcaps::CustomMatcap) -> egui::TextureHandle {
    // Keyed by the pixel buffer too, so a re-imported matcap with the same name refreshes.
    widgets::cached_texture(ctx, ("custom_matcap", m.name.clone(), std::sync::Arc::as_ptr(&m.pixels) as usize), || {
        let n = oxy_render::MATCAP_SIZE as usize;
        let px = m
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let (x, y) = ((i % n) as f32 + 0.5, (i / n) as f32 + 0.5);
                let r = ((x / n as f32 * 2.0 - 1.0).powi(2) + (y / n as f32 * 2.0 - 1.0).powi(2)).sqrt();
                let a = ((0.96 - r) * n as f32 * 0.5).clamp(0.0, 1.0);
                Color32::from_rgba_unmultiplied(c[0], c[1], c[2], (a * 255.0) as u8)
            })
            .collect();
        egui::ColorImage::new([n, n], px)
    })
}

/// Cache the preview for this alpha. A project and the library can have
/// different images with the same name and size.
fn alpha_texture(ctx: &egui::Context, a: &oxy_sculpt::Alpha) -> egui::TextureHandle {
    alpha_preview_texture(ctx, a, false)
}

fn alpha_preview_texture(ctx: &egui::Context, a: &oxy_sculpt::Alpha, invert: bool) -> egui::TextureHandle {
    widgets::cached_texture(ctx, ("alpha", a as *const oxy_sculpt::Alpha, a.name.as_str(), a.size, invert), || {
        let (n, mut pixels) = a.to_preview_luma8(128);
        if invert {
            pixels.iter_mut().for_each(|p| *p = 255 - *p);
        }
        egui::ColorImage::from_gray([n as usize, n as usize], &pixels)
    })
}

fn focal_preset_name(mm: f32) -> &'static str {
    match mm.round() as i32 {
        18 => "wide",
        35 => "moderate wide",
        50 => "natural",
        85 => "short telephoto",
        135 => "telephoto",
        _ => "lens",
    }
}

/// Slider, typed millimeters, field of view, presets and reset.
fn focal_length_controls(ui: &mut Ui, ed: &mut Editor) {
    ui.label(RichText::new("35mm equivalent").weak().small());
    let mut mm = ed.focal_mm();
    ui.spacing_mut().slider_width = 160.0;
    let slider = ui
        .add(crate::widgets::Bar(
            egui::Slider::new(&mut mm, FOCAL_MM_MIN..=FOCAL_MM_MAX)
                .logarithmic(true)
                .suffix(" mm")
                .max_decimals(2)
                .min_decimals(2),
        ))
        .on_hover_text(plain::FOCAL_SLIDER);
    let typed = ui
        .horizontal(|ui| {
            let r = ui
                .add(
                    egui::DragValue::new(&mut mm)
                        .range(FOCAL_MM_MIN..=FOCAL_MM_MAX)
                        .speed(0.05)
                        .max_decimals(2)
                        .min_decimals(2)
                        .suffix(" mm"),
                )
                .on_hover_text("Type a focal length from 15 to 200 mm");
            let aspect = ed.canvas[2] / ed.canvas[3].max(1.0);
            let (horizontal, vertical) = ed.camera.fov_degrees(aspect);
            ui.label(format!("{vertical:.1}° vertical")).on_hover_text(format!(
                "Field of view: {vertical:.1}° vertical, {horizontal:.1}° horizontal at this window's shape"
            ));
            r
        })
        .inner;
    if slider.changed() || typed.changed() {
        ed.set_focal_mm(mm);
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for preset in FOCAL_PRESETS_MM {
            let on = (ed.focal_mm() - preset).abs() < 0.05;
            let label = format!("{preset:.0}");
            if ui
                .selectable_label(on, label)
                .on_hover_text(format!("{preset:.0} mm, {}", focal_preset_name(preset)))
                .clicked()
            {
                ed.set_focal_mm(preset);
            }
        }
        let at_default = (ed.focal_mm() - oxy_render::default_focal_mm()).abs() < 1e-3;
        if ui.add_enabled(!at_default, egui::Button::new("Reset")).on_hover_text(plain::FOCAL_RESET).clicked() {
            ed.reset_focal_length();
        }
    });
    let note = if ed.camera.orthographic {
        "Orthographic view ignores the lens. It applies again in perspective."
    } else {
        "Zoom is separate: the wheel still moves you closer or further."
    };
    ui.label(RichText::new(note).weak().small());
}

/// View > Shading: ambient occlusion, cavity, hard edges and the viewport
/// toggles.
pub(crate) fn xray_controls(ui: &mut Ui, ed: &mut Editor) {
    ui.checkbox(&mut ed.view.xray, "X-ray")
        .on_hover_text("Fade meshes in the viewport while preserving normal tool picking");
    if ed.view.xray {
        use oxy_render::XrayScope;
        ui.horizontal_wrapped(|ui| {
            for scope in XrayScope::ALL {
                ui.selectable_value(&mut ed.view.xray_scope, scope, scope.label());
            }
        });
        ui.add(widgets::Bar(
            egui::Slider::new(&mut ed.view.xray_opacity, 0.0..=1.0)
                .text("Mesh opacity")
                .custom_formatter(|value, _| format!("{:.0}%", value * 100.0))
                .custom_parser(|text| text.trim_end_matches('%').parse::<f64>().ok().map(|value| value / 100.0)),
        ));
        ui.separator();
    }
}

fn shading_controls(ui: &mut Ui, ed: &mut Editor) {
    tips::hover(
        ui.checkbox(&mut ed.view.anti_aliasing, "Anti-aliasing"),
        "Smooth jagged edges on the model and wireframe. Adds one viewport pass.",
    );
    tips::hover(
        ui.add(crate::widgets::Bar(
            egui::Slider::new(&mut ed.view.ambient_occlusion, 0.0..=1.0).text("Ambient occlusion"),
        )),
        plain::AO,
    );
    tips::hover(
        ui.add(crate::widgets::Bar(egui::Slider::new(&mut ed.view.cavity, 0.0..=1.0).text("Cavity"))),
        plain::CAVITY,
    );
    hard_edge_angle_slider(ui, &mut ed.view.hard_edge_angle);
    tips::check(ui, &mut ed.view.flat_shading, "Flat shading", Cmd::FlatShading);
    tips::hover(
        ui.checkbox(&mut ed.view.backface_culling, "Backface culling"),
        "Hide mesh faces that point away from the camera. Glass and surface instances use their own shading.",
    );
    tips::check(ui, &mut ed.view.show_vertex_color, "Show vertex color", Cmd::ShowVertexColor);
    tips::check(ui, &mut ed.view.lighting.enabled, "Light the viewport", Cmd::LightViewport);
    if tips::button(ui, "Lights…", Cmd::LightsWindow).clicked() {
        ed.show_lights = true;
    }
    tips::check(ui, &mut ed.floor_grid, "Floor grid", Cmd::FloorGrid);
    tips::check_km(ui, &ed.keymap, &mut ed.documents[ed.active_document].view.wireframe, "Wireframe", Cmd::Wireframe);
    if tips::button(ui, "Wireframe settings…", Cmd::WireframeWindow).clicked() {
        ed.show_wireframe = true;
    }
    tips::check_km(
        ui,
        &ed.keymap,
        &mut ed.documents[ed.active_document].view.show_groups,
        "Face group colors",
        Cmd::GroupColors,
    );
}

const SHADING_WINDOW_ID: &str = "viewport-shading";

/// The shared viewport shading panel, opened from either View menu.
fn shading_window(ctx: &egui::Context, ed: &mut Editor) {
    if !ed.show_shading {
        return;
    }
    let mut open = true;
    let screen = ctx.content_rect();
    egui::Window::new("Shading")
        .id(egui::Id::unique(SHADING_WINDOW_ID))
        .open(&mut open)
        .resizable(false)
        .collapsible(false)
        .default_width(300.0)
        .pivot(egui::Align2::RIGHT_TOP)
        .default_pos(screen.right_top() + egui::vec2(-64.0, 48.0))
        .show(ctx, |ui| shading_controls(ui, ed));
    ed.show_shading = open;
}

/// Floating copy of the lens controls, for the view strip and command palette.
fn focal_length_window(ctx: &egui::Context, ed: &mut Editor) {
    if !ed.show_focal_length {
        return;
    }
    let mut open = true;
    egui::Window::new("Focal length")
        .open(&mut open)
        .resizable(false)
        .collapsible(false)
        .default_width(300.0)
        .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-64.0, 48.0))
        .show(ctx, |ui| focal_length_controls(ui, ed));
    ed.show_focal_length = open;
}

/// Vertical strip beside the viewport: navigation you can drag (useful with
/// a pen or touch screen) and view toggles.
fn view_strip(ui: &mut Ui, ed: &mut Editor) {
    let m = metrics(ed.layout);
    // The strip sits on the same side as the settings panel, next to the viewport.
    let panel = match ed.panels {
        PanelSide::Right => egui::Panel::right("view_strip_right"),
        PanelSide::Left => egui::Panel::left("view_strip_left"),
    };
    panel.resizable(false).exact_size(m.strip_width).show(ui, |ui| {
        ui.add_space(6.0);
        ui.vertical_centered(|ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            view_buttons(ui, ed);
        });
    });
}

fn view_buttons(ui: &mut Ui, ed: &mut Editor) {
    // Hide or show the settings panel beside the strip (#260). It's at
    // the top so it stays in the same place either way.
    let icon = if ed.panels == PanelSide::Right { Icon::PanelRight } else { Icon::PanelLeft };
    let tip = Cmd::SettingsPanel.tip_in(&ed.keymap);
    if widgets::icon_button(ui, icon, ed.show_inspector, true, &tip).clicked() {
        ed.toggle_settings_panel();
    }
    ui.separator();
    if ed.layout == UiLayout::Touch {
        // Undo/redo within thumb reach (no keyboard on a tablet).
        if widgets::icon_button(ui, Icon::Undo, false, ed.can_undo(), &Cmd::Undo.tip()).clicked() {
            ed.undo();
        }
        if widgets::icon_button(ui, Icon::Redo, false, ed.can_redo(), &Cmd::Redo.tip()).clicked() {
            ed.redo();
        }
        ui.separator();
    }
    if widgets::icon_button(ui, Icon::Frame, false, true, &Cmd::Frame.tip_in(&ed.keymap)).clicked()
        && !ed.frame_uv_selection()
    {
        ed.frame();
    }
    let ppp = ed.pixels_per_point;
    let r = widgets::drag_button(ui, Icon::Orbit, plain::ORBIT);
    if r.dragged() {
        let d = r.drag_delta() * ppp;
        ed.orbit_by(Vec2::new(d.x, d.y));
    }
    let r = widgets::drag_button(ui, Icon::Pan, plain::PAN);
    if r.dragged() {
        let d = r.drag_delta() * ppp;
        let h = ed.canvas[3];
        ed.camera.pan(Vec2::new(d.x, d.y), h);
    }
    let r = widgets::drag_button(ui, Icon::Zoom, plain::ZOOM);
    if r.dragged() {
        ed.zoom_camera(-r.drag_delta().y * 0.05);
    }
    ui.separator();
    let ortho = ed.camera.orthographic;
    if widgets::icon_button(ui, Icon::Ortho, ortho, true, &Cmd::Ortho.tip_in(&ed.keymap)).clicked() {
        ed.camera.orthographic = !ortho;
    }
    if widgets::icon_button(ui, Icon::Lens, ed.show_focal_length, true, plain::LENS_STRIP).clicked() {
        ed.show_focal_length = !ed.show_focal_length;
    }
    let mask = ed.view.show_mask;
    if widgets::icon_button(ui, Icon::Mask, mask, true, &Cmd::ShowMask.tip_in(&ed.keymap)).clicked() {
        ed.view.show_mask = !mask;
    }
    let groups = ed.view.show_groups;
    if widgets::icon_button(ui, Icon::Groups, groups, true, &Cmd::GroupColors.tip_in(&ed.keymap)).clicked() {
        ed.view.show_groups = !groups;
    }
    let shading = ed.shading_on();
    if widgets::icon_button(ui, Icon::Shading, shading, true, &Cmd::Shading.tip()).clicked() {
        ed.toggle_shading();
    }
    let xray = widgets::icon_button(
        ui,
        Icon::Xray,
        ed.view.xray,
        true,
        "X-ray · Fade meshes to see geometry behind them
    Right-click for X-ray settings",
    );
    if xray.clicked() {
        ed.view.xray = !ed.view.xray;
    }
    xray.context_menu(|ui| {
        ui.set_min_width(320.0);
        xray_controls(ui, ed);
    });
    let wireframe = ed.view.wireframe;
    let tip = format!("{}\nRight-click for wireframe settings", Cmd::Wireframe.tip_in(&ed.keymap));
    let btn = widgets::icon_button(ui, Icon::Wireframe, wireframe, true, &tip);
    btn.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, wireframe, "Wireframe"));
    if btn.clicked() {
        ed.view.wireframe = !wireframe;
    }
    egui::Popup::context_menu(&btn).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        ui.set_width(270.0);
        wireframe_controls(ui, ed);
    });
    let floor = ed.floor_grid;
    if widgets::icon_button(ui, Icon::Floor, floor, true, &Cmd::FloorGrid.tip_in(&ed.keymap)).clicked() {
        ed.floor_grid = !floor;
    }
    let on = ed.gizmo.is_some();
    if widgets::icon_button(ui, Icon::Transform, on, true, &Cmd::GizmoMove.tip_in(&ed.keymap)).clicked() {
        if on {
            ed.gizmo = None;
        } else {
            ed.toggle_gizmo(GizmoMode::Move);
        }
    }
    let solo = ed.scene.is_solo();
    if widgets::icon_button(ui, Icon::Solo, solo, ed.scene.pieces.len() > 1, &Cmd::Solo.tip_in(&ed.keymap)).clicked() {
        ed.solo_active();
    }
}

const AXIS_COLORS: [Color32; 3] =
    [Color32::from_rgb(230, 80, 80), Color32::from_rgb(110, 200, 90), Color32::from_rgb(80, 140, 240)];

/// Transform gizmo over the model, plus its mode bar at the bottom of the viewport.
fn transform_gizmo(ctx: &egui::Context, ed: &mut Editor, canvas: egui::Rect) {
    if ed.gnm.is_some() {
        if let Some(layout) = crate::gnm_ui::viewport::layout(ed) {
            let [x, y, w, h] = ed.canvas;
            let ppp = ed.pixels_per_point;
            let pane = egui::Rect::from_min_size(egui::pos2(x, y) / ppp, egui::vec2(w, h) / ppp);
            paint_transform_gizmo(ctx, ed, canvas.intersect(pane), GizmoMode::Rotate, layout);
        }
        return;
    }
    if crate::sdf_ui::viewport_active(ed) {
        if let Some((mode, layout)) = crate::sdf_ui::gizmo_layout(ed) {
            let [x, y, w, h] = ed.canvas;
            let ppp = ed.pixels_per_point;
            let pane = egui::Rect::from_min_size(egui::pos2(x, y) / ppp, egui::vec2(w, h) / ppp);
            paint_transform_gizmo(ctx, ed, canvas.intersect(pane), mode, layout);
        }
        return;
    }
    if ed.svg_draft.is_some() {
        if let Some(layout) = crate::svg_ui::gizmo_layout(ed) {
            paint_transform_gizmo(ctx, ed, canvas, GizmoMode::Combined, layout);
        }
        return;
    }
    if ed.scene.pieces.is_empty() {
        return;
    }
    let joint = ed.rig_joint_name().map(str::to_owned);
    let Some(mode) = joint.as_ref().map(|_| GizmoMode::Rotate).or(ed.gizmo) else { return };
    egui::Area::new(egui::Id::unique("gizmo_bar"))
        .pivot(egui::Align2::CENTER_BOTTOM)
        .fixed_pos(
            canvas.center_bottom()
                - egui::vec2(0.0, if ed.quick_bar == QuickBar::ViewportBottom { 64.0 } else { 12.0 }),
        )
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style())
                .corner_radius(widgets::rounding(10.0))
                .inner_margin(egui::Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    if let Some(name) = &joint {
                        ui.horizontal(|ui| {
                            let target = if ed.pose_bone_rotation {
                                format!("Rotate bone to {name}")
                            } else {
                                format!("Rotate {name}")
                            };
                            ui.label(RichText::new(target).strong());
                            ui.selectable_value(&mut ed.pose_world_axes, false, "Local")
                                .on_hover_text("Align the rotation rings with the selected bone or root joint");
                            ui.selectable_value(&mut ed.pose_world_axes, true, "World")
                                .on_hover_text("Align the rotation rings with the scene axes");
                            tips::hover(ui.toggle_value(&mut ed.gizmo_snap, "Snap"), plain::GIZMO_SNAP);
                            if ui.button("Done").clicked() {
                                ed.pose_joint = None;
                                ed.pose_bone_rotation = false;
                            }
                        });
                        return;
                    }
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Transform").strong());
                        for m in GizmoMode::ALL {
                            let label = if m == GizmoMode::Combined {
                                tips::menu_text_km(&ed.keymap, m.label(), Cmd::GizmoAll)
                            } else {
                                m.label().to_owned()
                            };
                            if tips::hover(ui.selectable_label(mode == m, label), tips::gizmo_mode_tip(m)).clicked() {
                                ed.gizmo = Some(m);
                            }
                        }
                        ui.separator();
                        // In Poly Edit the gizmo works on what's picked:
                        // the piece's pivot, operators and totals don't apply.
                        let poly = ed.poly_edit.is_some();
                        if poly {
                            ui.label(RichText::new("On what's picked · Shift+drag extrudes").weak().small());
                            ui.separator();
                            tips::hover(ui.toggle_value(&mut ed.gizmo_snap, "Snap"), plain::GIZMO_SNAP);
                            poly_gizmo_axes_menu(ui, ed);
                            if ed.poly_gizmo_customized() && ui.button("Reset pivot").clicked() {
                                ed.poly_reset_gizmo();
                            }
                            if tips::hover(ui.button("Done"), plain::GIZMO_DONE).clicked() {
                                ed.gizmo = None;
                            }
                            return;
                        }
                        // Several pieces picked with Ctrl/Cmd+click: they move together, about
                        // their middle; the one-piece pivot and totals don't apply.
                        let pieces = ed.gizmo_pieces().len();
                        if pieces > 1 && !ed.piece_pick.is_empty() {
                            tips::hover(
                                ui.label(RichText::new(format!("{pieces} pieces together")).weak().small()),
                                plain::GIZMO_PIECES,
                            );
                            ui.separator();
                            tips::hover(ui.toggle_value(&mut ed.gizmo_snap, "Snap"), plain::GIZMO_SNAP);
                            if tips::hover(ui.button("One piece"), plain::GIZMO_ONE_PIECE).clicked() {
                                ed.piece_pick.clear();
                            }
                            if tips::hover(ui.button("Done"), plain::GIZMO_DONE).clicked() {
                                ed.gizmo = None;
                            }
                            return;
                        }
                        if pieces > 1 {
                            ui.label(RichText::new(format!("{pieces} pieces (with children)")).weak().small());
                        } else {
                            tips::hover(
                                ui.label(RichText::new("Masked parts stay put").weak().small()),
                                plain::GIZMO_MASKED,
                            );
                        }
                        ui.separator();
                        tips::hover(ui.toggle_value(&mut ed.gizmo_snap, "Snap"), plain::GIZMO_SNAP);
                        gizmo_pivot_menu(ui, ed);
                        gizmo_ops_menu(ui, ed);
                        if (ed.custom_gizmo_pivot.is_some() || ed.custom_gizmo_rotation.is_some())
                            && tips::hover(
                                ui.button("Reset pivot"),
                                "Reset the gizmo pivot and orientation back to the unmasked center",
                            )
                            .clicked()
                        {
                            ed.reset_gizmo_pivot();
                        }
                        if tips::hover(ui.button("Done"), plain::GIZMO_DONE).clicked() {
                            ed.gizmo = None;
                        }
                    });
                    if ed.poly_edit.is_none() && ed.gizmo_pieces().len() < 2 {
                        gizmo_numeric_row(ui, ed, mode);
                        gizmo_absolute_row(ui, ed);
                    }
                });
        });
    let Some(layout) = ed.gizmo_layout() else { return };
    paint_transform_gizmo(ctx, ed, canvas, mode, layout);
}

fn paint_transform_gizmo(
    ctx: &egui::Context,
    ed: &Editor,
    canvas: egui::Rect,
    mode: GizmoMode,
    layout: crate::pose::Layout,
) {
    let ppp = ed.pixels_per_point;
    let origin = Vec2::new(ed.canvas[0], ed.canvas[1]);
    let to_pt = |v: Vec2| egui::pos2((v.x + origin.x) / ppp, (v.y + origin.y) / ppp);
    let hover = ed
        .pointer
        .and_then(|p| layout.pick(p - origin, crate::pose::PICK_PT * ppp))
        .filter(|_| matches!(ed.drag, Drag::None) && !crate::sdf_ui::dragging(ed));
    let painter = ctx
        .layer_painter(egui::LayerId::new(egui::Order::Background, egui::Id::unique("transform_gizmo")))
        .with_clip_rect(canvas);
    let c = to_pt(layout.center);
    let combined = mode == GizmoMode::Combined;
    // Which handle lights up: the combined gizmo has its own for rings and
    // scale, the single ones reuse Axis and Center.
    let ring_handle = |a: usize| if combined { Handle::Ring(a) } else { Handle::Axis(a) };
    let view_handle = if combined { Handle::ViewRing } else { Handle::Center };
    if let Some(r) = &layout.rings {
        // The outer view ring, then each axis ring: the near half solid,
        // the far half faint. Drawn first, so the arrows sit on top.
        let hot = hover == Some(view_handle);
        let view = if hot { Color32::WHITE } else { Color32::from_gray(215) };
        painter.circle_stroke(c, r.view_radius / ppp, EStroke::new(if hot { 3.0 } else { 2.0 }, view));
        for (a, pts) in r.points.iter().enumerate() {
            let hot = hover == Some(ring_handle(a));
            let col = if hot { Color32::WHITE } else { AXIS_COLORS[a] };
            for i in 0..pts.len() {
                let (p0, f0) = pts[i];
                let (p1, f1) = pts[(i + 1) % pts.len()];
                let stroke = if f0 && f1 {
                    EStroke::new(if hot { 3.5 } else { if combined { 2.0 } else { 2.5 } }, col)
                } else {
                    EStroke::new(1.2, col.gamma_multiply(0.3))
                };
                painter.line_segment([to_pt(p0), to_pt(p1)], stroke);
            }
        }
    }
    for (i, end) in layout.axes.iter().enumerate() {
        let Some(end) = end else { continue };
        let e = to_pt(*end);
        let hot = hover == Some(Handle::Axis(i));
        let col = if hot { Color32::WHITE } else { AXIS_COLORS[i] };
        let w = if hot { 3.5 } else { 2.5 };
        painter.line_segment([c, e], EStroke::new(w, col));
        match mode {
            GizmoMode::Move | GizmoMode::Combined => {
                let d = (e - c).normalized();
                let n = egui::vec2(-d.y, d.x);
                painter.add(egui::Shape::convex_polygon(
                    vec![e + d * 10.0, e + n * 6.0, e - n * 6.0],
                    col,
                    EStroke::NONE,
                ));
            }
            GizmoMode::Rotate => {
                painter.circle_stroke(e, 8.0, EStroke::new(w, col));
            }
            GizmoMode::Scale => {
                painter.rect_filled(egui::Rect::from_center_size(e, egui::vec2(11.0, 11.0)), 1.0, col);
            }
        }
    }
    // The combined gizmo's scale cubes, partway along each axis.
    for (i, at) in layout.cubes.iter().enumerate() {
        let Some(at) = at else { continue };
        let hot = hover == Some(Handle::ScaleAxis(i));
        let col = if hot { Color32::WHITE } else { AXIS_COLORS[i] };
        let rect = egui::Rect::from_center_size(to_pt(*at), egui::vec2(10.0, 10.0));
        painter.rect_filled(rect, 1.0, col);
        painter.rect_stroke(rect, 1.0, EStroke::new(1.0, Color32::from_black_alpha(150)), egui::StrokeKind::Outside);
    }
    // Plane squares: the colour of the axis they are at right angles to.
    for (i, at) in layout.planes.iter().enumerate() {
        let Some(at) = at else { continue };
        let hot = hover == Some(Handle::Plane(i));
        let [r, g, b, _] = AXIS_COLORS[i].to_array();
        let fill = if hot { Color32::WHITE } else { Color32::from_rgba_unmultiplied(r, g, b, 150) };
        let rect = egui::Rect::from_center_size(to_pt(*at), egui::vec2(12.0, 12.0));
        painter.rect_filled(rect, widgets::rounding(1.5), fill);
        painter.rect_stroke(rect, 1.5, EStroke::new(1.0, AXIS_COLORS[i]), egui::StrokeKind::Inside);
    }
    if mode == GizmoMode::Rotate {
        painter.circle_filled(c, 3.0, Color32::from_gray(230));
    } else {
        // The even-scale circle round the centre (combined), then the dot.
        if let Some(radius) = layout.scale_ring {
            let hot = hover == Some(Handle::ScaleAll);
            let col = if hot { Color32::WHITE } else { Color32::from_gray(200) };
            painter.circle_stroke(c, radius / ppp, EStroke::new(if hot { 3.0 } else { 1.8 }, col));
        }
        let hot = hover == Some(Handle::Center);
        painter.circle_filled(
            c,
            if hot { 8.0 } else { 6.5 },
            if hot { Color32::WHITE } else { Color32::from_gray(225) },
        );
        painter.circle_stroke(c, 9.0, EStroke::new(1.5, Color32::from_black_alpha(140)));
    }
    // Handles are drawn, not widgets. The same sentence shows while the pointer
    // rests on one (a finger held still on a touch screen, or a mouse hover).
    if let Some(handle) = hover {
        let under = ed.pointer.map(|p| to_pt(p - origin)).unwrap_or(c);
        let at = match handle {
            Handle::Center | Handle::ScaleAll => c,
            Handle::Axis(i) => layout.axes[i].map(to_pt).unwrap_or(under),
            Handle::Plane(i) => layout.planes[i].map(to_pt).unwrap_or(c),
            Handle::ScaleAxis(i) => layout.cubes[i].map(to_pt).unwrap_or(c),
            Handle::Ring(_) | Handle::ViewRing => under,
        };
        let tip = if crate::sdf_ui::viewport_active(ed) {
            match (mode, handle) {
                (GizmoMode::Move, Handle::Center) => "Drag in the view plane. Shift snaps.",
                (GizmoMode::Scale, Handle::Center) => "Drag to scale the shape evenly. Shift snaps.",
                (GizmoMode::Move, _) => "Drag to move along the highlighted axes. Shift snaps.",
                (GizmoMode::Scale, _) => "Drag to scale along the highlighted local axes. Shift snaps.",
                _ => tips::gizmo_handle_tip(mode, handle),
            }
        } else {
            tips::gizmo_handle_tip(mode, handle)
        };
        tips::show_at(ctx, at, tip);
    }
}

/// Pivot and axes for the Poly Edit gizmo.
fn poly_gizmo_axes_menu(ui: &mut Ui, ed: &mut Editor) {
    use crate::gizmo_ops::Orientation;
    ui.menu_button("Pivot & axes", |ui| {
        ui.label(RichText::new("Axes").strong());
        for (label, o) in [
            ("World", Orientation::World),
            ("Align to view", Orientation::View),
            ("Along the picked normal", Orientation::Normal),
        ] {
            if ui.button(label).clicked() {
                ed.set_gizmo_orientation(o);
                ui.close();
            }
        }
        ui.separator();
        ui.label(RichText::new("Alt+click a point, edge or face: pivot snaps to it").weak().small());
        ui.label(RichText::new("Alt+drag a handle: move or turn the gizmo only").weak().small());
    });
}

/// Pivot and orientation choices for the transform gizmo.
fn gizmo_pivot_menu(ui: &mut Ui, ed: &mut Editor) {
    use crate::gizmo_ops::{Orientation, PivotChoice};
    ui.menu_button("Pivot", |ui| {
        ui.label(RichText::new("Pivot").strong());
        for c in PivotChoice::ALL {
            if ui.button(c.label()).clicked() {
                ed.set_gizmo_pivot(c);
                ui.close();
            }
        }
        let mut follows = ed.gizmo_pivot_follows;
        if ui
            .checkbox(&mut follows, "Follow the mask")
            .on_hover_text("On: after each change the pivot moves to the edge of the mask (or the centre of what moves). Off: it stays where it is until you move it or pick a pivot here.")
            .changed()
        {
            ed.set_gizmo_pivot_follows(follows);
        }
        ui.label(RichText::new("Ctrl+click the model: pivot on the surface, axes along its normal").weak().small());
        ui.label(RichText::new("Alt+drag a handle: move the pivot only").weak().small());
        ui.separator();
        ui.label(RichText::new("Axes").strong());
        if ui.button("World").clicked() {
            ed.set_gizmo_orientation(Orientation::World);
            ui.close();
        }
        if ui.button("Align to view").clicked() {
            ed.set_gizmo_orientation(Orientation::View);
            ui.close();
        }
        ui.separator();
        ui.label(RichText::new("Snap steps (Snap on, or hold Shift while dragging)").strong());
        egui::Grid::new("gizmo_snap_steps").num_columns(2).show(ui, |ui| {
            let s = &mut ed.gizmo_snap_steps;
            ui.label("Move");
            ui.add(egui::DragValue::new(&mut s.step).speed(0.01).range(0.001..=100.0).suffix(" units"));
            ui.end_row();
            ui.label("Rotate");
            let mut deg = s.angle.to_degrees();
            if ui.add(egui::DragValue::new(&mut deg).speed(0.5).range(0.5..=180.0).suffix("°")).changed() {
                s.angle = deg.to_radians();
            }
            ui.end_row();
            ui.label("Scale");
            let mut pct = s.scale * 100.0;
            if ui.add(egui::DragValue::new(&mut pct).speed(0.5).range(1.0..=100.0).suffix(" %")).changed() {
                s.scale = pct / 100.0;
            }
            ui.end_row();
        });
    });
}

/// One-click transform operators.
fn gizmo_ops_menu(ui: &mut Ui, ed: &mut Editor) {
    ui.menu_button("Operators", |ui| {
        for (axis, cmd) in [(0, Cmd::GizmoMirrorX), (1, Cmd::GizmoMirrorY), (2, Cmd::GizmoMirrorZ)] {
            if tips::hover(ui.button(cmd.label()), cmd.what()).clicked() {
                ed.mirror_gizmo(axis);
                ui.close();
            }
        }
        ui.separator();
        if tips::hover(ui.button(Cmd::GizmoGround.label()), Cmd::GizmoGround.what()).clicked() {
            ed.put_on_ground();
            ui.close();
        }
        if tips::hover(ui.button(Cmd::GizmoCenter.label()), Cmd::GizmoCenter.what()).clicked() {
            ed.center_at_origin();
            ui.close();
        }
        ui.separator();
        ui.label(RichText::new("Ctrl+drag a handle: duplicate what moves, then transform the copy").weak().small());
    });
}

/// The current gizmo mode's totals since the gizmo opened (or the last
/// Apply), updated live while dragging. Type a value and press Enter to make
/// the total exactly that; Apply keeps the changes, Cancel puts them back.
fn gizmo_numeric_row(ui: &mut Ui, ed: &mut Editor, mode: GizmoMode) {
    // Show the live totals unless a field is being edited.
    let editing_id = ui.scope_id().with("gizmo_numeric_editing");
    let editing = ui.data(|d| d.get_temp::<bool>(editing_id)).unwrap_or(false);
    if !editing {
        ed.sync_gizmo_numeric();
    }
    let mut set = false;
    let mut apply = false;
    let mut cancel = false;
    let mut any_editing = false;
    // The combined gizmo shows all three totals, one row each.
    let rows: &[GizmoMode] = match mode {
        GizmoMode::Combined => &[GizmoMode::Move, GizmoMode::Rotate, GizmoMode::Scale],
        GizmoMode::Move => &[GizmoMode::Move],
        GizmoMode::Rotate => &[GizmoMode::Rotate],
        GizmoMode::Scale => &[GizmoMode::Scale],
    };
    let changes = ed.gizmo_has_changes();
    for (k, &row) in rows.iter().enumerate() {
        ui.horizontal(|ui| {
            let n = &mut ed.gizmo_numeric;
            let mut field = |ui: &mut Ui, v: &mut f32, speed: f64, suffix: &str, label: &str, color: Color32| {
                ui.label(RichText::new(label).color(color).strong());
                let r = ui.add(egui::DragValue::new(v).speed(speed).max_decimals(3).suffix(suffix));
                any_editing |= r.has_focus() || r.dragged();
                if (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) || r.drag_stopped() {
                    set = true;
                }
                r.changed()
            };
            let names = ["X", "Y", "Z"];
            // Line the fields up when there are several rows.
            let title = |ui: &mut Ui, t: &str| {
                ui.add_sized([52.0, 18.0], egui::Label::new(RichText::new(t).weak()));
            };
            match row {
                GizmoMode::Rotate => {
                    title(ui, "Turned");
                    for a in 0..3 {
                        field(ui, &mut n.degrees[a], 0.5, "°", names[a], AXIS_COLORS[a]);
                    }
                }
                GizmoMode::Scale => {
                    title(ui, "Scaled");
                    if n.uniform {
                        let mut v = n.scale.x;
                        if field(ui, &mut v, 0.01, "×", "XYZ", Color32::from_gray(220)) {
                            n.scale = glam::Vec3::splat(v);
                        }
                    } else {
                        for a in 0..3 {
                            field(ui, &mut n.scale[a], 0.01, "×", names[a], AXIS_COLORS[a]);
                        }
                    }
                    if ui.checkbox(&mut n.uniform, "Even").changed() && n.uniform {
                        n.scale = glam::Vec3::splat(n.scale.x);
                    }
                }
                _ => {
                    title(ui, "Moved");
                    for a in 0..3 {
                        field(ui, &mut n.offset[a], 0.01, "", names[a], AXIS_COLORS[a]);
                    }
                }
            }
            if k + 1 == rows.len() {
                if tips::hover(ui.button("Apply"), plain::GIZMO_APPLY).clicked() {
                    apply = true;
                }
                if tips::hover(ui.add_enabled(changes, egui::Button::new("Cancel")), plain::GIZMO_CANCEL).clicked() {
                    cancel = true;
                }
            }
        });
    }
    ui.data_mut(|d| d.insert_temp(editing_id, any_editing && !set));
    if apply {
        ed.apply_gizmo_numeric();
    } else if cancel {
        ed.cancel_gizmo_changes();
    } else if set {
        ed.set_gizmo_numeric();
        ed.sync_gizmo_numeric();
    }
}

fn strength_slider(ed: &mut Editor, kind: BrushKind) -> egui::Slider<'_> {
    egui::Slider::new(ed.strength_mut(kind), 0.01..=kind.max_strength()).max_decimals(2)
}

/// The brush Size slider: points on screen, or world units on the model
/// when the size is on the model (Brush > Size).
fn size_slider(ed: &mut Editor) -> egui::Slider<'_> {
    if ed.radius_on_model {
        let range = ed.world_radius_range();
        egui::Slider::new(&mut ed.brush_radius_world, range).logarithmic(true).max_decimals(3)
    } else {
        egui::Slider::new(&mut ed.brush_radius_pt, 2.0..=400.0).logarithmic(true).max_decimals(0)
    }
}

/// The gizmo bar's absolute row: the size and the centre of what the gizmo
/// moves, along the world axes, live while dragging. Type a value and press
/// Enter to make it exactly that (Even keeps the proportions for Size).
fn gizmo_absolute_row(ui: &mut Ui, ed: &mut Editor) {
    let Some(b) = ed.gizmo_absolute_bounds() else { return };
    // Rounding noise would show as -0.000.
    let clean = |v: glam::Vec3| v.map(|x| if x.abs() < 5e-5 { 0.0 } else { x });
    let (now_size, now_centre) = (clean(b.max - b.min), clean((b.min + b.max) * 0.5));
    let id = ui.scope_id().with("gizmo_absolute");
    // While a field is being edited its typed value is kept; otherwise the
    // fields follow the model.
    let (mut size, mut centre, _) = ui
        .data(|d| d.get_temp::<(glam::Vec3, glam::Vec3, bool)>(id))
        .filter(|e| e.2)
        .unwrap_or((now_size, now_centre, false));
    let mut set_size = false;
    let mut set_centre = false;
    let mut any_editing = false;
    let uniform = ed.gizmo_numeric.uniform;
    let partial = ed.scene.active().mesh.mask.iter().any(|&m| m > 0.0);
    ui.horizontal(|ui| {
        let mut field = |ui: &mut Ui, v: &mut f32, name: &str, color: Color32, done: &mut bool, enabled: bool| {
            ui.label(RichText::new(name).color(color).strong());
            let r = ui.add_enabled(enabled, egui::DragValue::new(v).speed(0.01).max_decimals(3).range(0.0..=f32::MAX));
            any_editing |= r.has_focus() || r.dragged();
            if (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) || r.drag_stopped() {
                *done = true;
            }
            r.changed()
        };
        let names = ["X", "Y", "Z"];
        tips::hover(ui.label(RichText::new("Size").weak()), plain::GIZMO_SIZE);
        let before = size;
        for a in 0..3 {
            if field(ui, &mut size[a], names[a], AXIS_COLORS[a], &mut set_size, now_size[a] > 1e-6) && uniform {
                // Even: the other sides follow in proportion.
                let k = size[a] / before[a].max(1e-6);
                for o in 0..3 {
                    if o != a {
                        size[o] = before[o] * k;
                    }
                }
            }
        }
        ui.separator();
        tips::hover(ui.label(RichText::new("Centre").weak()), plain::GIZMO_CENTRE);
        for a in 0..3 {
            ui.label(RichText::new(names[a]).color(AXIS_COLORS[a]).strong());
            let r = ui.add(egui::DragValue::new(&mut centre[a]).speed(0.01).max_decimals(3));
            any_editing |= r.has_focus() || r.dragged();
            if (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) || r.drag_stopped() {
                set_centre = true;
            }
        }
        if partial {
            ui.label(RichText::new("(unmasked part)").weak().small());
        }
    });
    let still = any_editing && !set_size && !set_centre;
    ui.data_mut(|d| d.insert_temp(id, (size, centre, still)));
    if set_size {
        ed.set_gizmo_size(size);
    } else if set_centre {
        ed.set_gizmo_centre(centre);
    }
}

/// Axis gizmo in the viewport corner: shows the orientation; click an axis
/// end to view the model from that side, or drag anywhere on it to orbit
/// freely (as dragging empty space does).
fn orientation_gizmo(ctx: &egui::Context, ed: &mut Editor, canvas: egui::Rect) {
    let size = 84.0;
    let pos = canvas.right_top() + egui::vec2(-size - 10.0, 10.0);
    egui::Area::new(egui::Id::unique("orientation_gizmo")).fixed_pos(pos).show(ctx, |ui| {
        let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(size), egui::Sense::click_and_drag());
        if response.dragged() {
            let d = response.drag_delta() * ed.pixels_per_point.max(0.1);
            ed.orbit_by(glam::Vec2::new(d.x, d.y));
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        } else if response.drag_stopped() {
            ed.snap_orbit = None;
        }
        let c = rect.center();
        let len = size * 0.36;
        let view = ed.camera.view();
        let axes = [
            (glam::Vec3::X, "X", Color32::from_rgb(0xE0, 0x5A, 0x50)),
            (glam::Vec3::Y, "Y", Color32::from_rgb(0x7C, 0xC0, 0x5A)),
            (glam::Vec3::Z, "Z", Color32::from_rgb(0x5A, 0x8C, 0xE6)),
        ];
        // (depth, screen position, axis, label, color, positive end)
        let mut ends = Vec::new();
        for (a, label, col) in axes {
            for sign in [1.0f32, -1.0] {
                let v = view.transform_vector3(a * sign);
                ends.push((v.z, c + egui::vec2(v.x, -v.y) * len, a * sign, label, col, sign > 0.0));
            }
        }
        ends.sort_by(|a, b| a.0.total_cmp(&b.0));
        let hover = response.hover_pos();
        let nearest = hover.and_then(|h| {
            ends.iter().filter(|e| e.1.distance(h) < 11.0).max_by(|a, b| a.0.total_cmp(&b.0)).map(|e| e.2)
        });
        let p = ui.painter();
        if response.hovered() {
            p.circle_filled(c, size * 0.5, Color32::from_white_alpha(10));
        }
        for (_, at, dir, label, col, positive) in &ends {
            let hot = nearest == Some(*dir);
            if *positive {
                p.line_segment([c, *at], EStroke::new(2.0, *col));
                p.circle_filled(*at, if hot { 10.0 } else { 8.5 }, *col);
                p.text(*at, egui::Align2::CENTER_CENTER, *label, egui::FontId::proportional(11.0), Color32::BLACK);
            } else {
                p.circle_filled(*at, if hot { 8.0 } else { 6.0 }, col.linear_multiply(0.35));
                p.circle_stroke(*at, if hot { 8.0 } else { 6.0 }, EStroke::new(1.0, *col));
            }
        }
        if response.clicked()
            && let Some(dir) = nearest
        {
            ed.view_from_axis(dir);
        }
        let tip = nearest.map(tips::axis_view_tip).unwrap_or(plain::AXIS_GIZMO);
        tips::hover(response, tip);
    });
}

/// What the modifier keys currently do, shown at the right of the status bar.
pub fn context_hint(ed: &Editor) -> String {
    if crate::measure_ui::active(ed) {
        return "Measure · click the surface to pick a point · drag empty space to orbit · Esc to close".into();
    }
    if ed.patch_comparing() {
        return "Brush overlap in Merged · drag the side panes to orbit".into();
    }
    if ed.current_patch_preview().is_some() {
        return "Review sculpt patch · drag to orbit".into();
    }
    if ed.oxymorph_mix_focused() {
        if let Some((brush, _, _)) = ed.oxymorph_brush() {
            return match brush {
                oxy_mesh::morph::MixBrush::KeepA => "OxyMorph · drag to keep A · drag off the mesh to orbit",
                oxy_mesh::morph::MixBrush::KeepB => "OxyMorph · drag to keep B · drag off the mesh to orbit",
                oxy_mesh::morph::MixBrush::Erase => "OxyMorph · drag to erase pins · drag off the mesh to orbit",
            }
            .into();
        }
        return "OxyMorph preview · drag to orbit · wheel to zoom".into();
    }
    if let Some((pane, _)) = ed.oxymorph_comparison() {
        return format!("OxyMorph · sculpt {} · paint pins in Mix", pane.label());
    }
    if let Some(pe) = ed.poly_edit.as_ref() {
        return format!(
            "Poly Edit: faces {} · edges {} · points {} · drag empty space: orbit · Esc: done",
            pe.action.label().to_lowercase(),
            pe.edge_action.label().to_lowercase(),
            pe.point_action.label().to_lowercase()
        );
    }
    if let Some(retopo) = &ed.retopo {
        use crate::retopo::DrawMode;
        let m = ed.active_modifiers();
        return match (m.ctrl, m.shift) {
            (true, true) => "Retopology: click a point or face to delete it",
            (true, false) => "Retopology: click an edge to insert an edge loop",
            (false, true) => "Retopology: click to make the quad shown · drag to relax",
            _ if ed.tab_held => "Retopology: drag a border edge to pull out a quad",
            _ if retopo.mode == DrawMode::Contour => "Retopology: drag across a limb to cut a contour",
            _ if retopo.mode == DrawMode::Strip => "Retopology: drag on the surface to preview a row of quads",
            _ if retopo.mode == DrawMode::Strokes => "Retopology: draw successive boundaries to bridge quads",
            _ if retopo.mode == DrawMode::Slide => "Retopology: drag across a cage edge to slide it along the surface",
            _ => "Retopology: click to place a point · drag to move · drag empty space: orbit",
        }
        .into();
    }
    if ed.uv_draft_active() {
        if ed.previewing_island_seams() {
            return "Seam preview · Cyan adds marks · Orange keeps marks · Apply seams or Cancel".into();
        }
        return "UV preview · Apply UV layout or Cancel · drag to orbit".into();
    }
    if ed.scene.try_active().is_some_and(oxy_doc::Piece::is_armature) {
        return "Drag a joint to pose · drag a ring to rotate · drag empty space to orbit".into();
    }
    if let Some(hint) = crate::texture_bake::hint(ed)
        .or_else(|| ed.uv_seam_hint())
        .or_else(|| ed.texture_mask_hint())
        .or_else(|| crate::texture_retouch::hint(ed))
    {
        return hint.into();
    }
    let m = ed.brush_roles();
    if !m.ctrl
        && let Some(tool) = ed.living.layer_brush
    {
        return match ed.living_target_name() {
            Some(name) => format!("{} detail on {name} · Esc cancels the drag", tool.label()),
            None => "Choose a layer in Layers → Sculpt into".into(),
        };
    }
    let clear = ed.keymap.mask_empty == keymap::MaskEmpty::Clear;
    match (m.ctrl, m.shift, m.alt) {
        (true, true, true) => "Click a face group to hide it · drag on empty space: hide the selection".into(),
        (true, true, false) => "Click a face group to isolate it · drag on empty space: show only the selection".into(),
        (true, false, invert) if !clear && ed.selection_shape != crate::editor::SelectShape::Rectangle => {
            let shape = ed.selection_shape.label();
            let (drag, click) = if invert { ("unmask", "sharpen") } else { ("mask", "blur") };
            format!("{shape}: drag to {drag} · click model: {click} mask · click empty space: invert")
        }
        (true, false, true) => {
            if clear {
                "Paint to erase the mask".into()
            } else {
                "Paint to unmask · drag on empty space: unmask a selection".into()
            }
        }
        (true, false, false) => {
            if clear {
                "Paint to mask · click empty space: invert the mask · drag empty space: clear the mask".into()
            } else {
                "Click model: blur mask · click empty space: invert · drag to mask".into()
            }
        }
        (false, true, _) => {
            if ed.snap_modifier_held() {
                "Smoothing · drag empty space: orbit in 45° steps".into()
            } else {
                "Smoothing".into()
            }
        }
        (false, false, true) => format!("{}, inverted", ed.brush_kind.label()),
        _ if ed.stroke_from_empty => idle_hint(ed, true),
        _ if ed.layout == UiLayout::Touch => "Drag model: sculpt · drag empty space: orbit · strip: pan, zoom".into(),
        _ => idle_hint(ed, false),
    }
}

fn idle_hint(ed: &Editor, from_empty: bool) -> String {
    let sculpt = if from_empty { "Drag (also from empty space): sculpt" } else { "Drag model: sculpt" };
    if ed.keymap.preset == keymap::Preset::MmbOrbit && ed.keymap.navigation_is_builtin() {
        format!("{sculpt} · middle-drag: orbit · Ctrl+middle: zoom · Shift+middle: pan")
    } else {
        let nav = if from_empty {
            "middle-drag: orbit · right-drag: pan · wheel: zoom"
        } else {
            "drag empty space: orbit · right-drag: pan · wheel: zoom"
        };
        format!("{sculpt} · {nav}")
    }
}

fn status_bar(ui: &mut Ui, ed: &mut Editor) {
    egui::Panel::bottom("status").show(ui, |ui| {
        ui.horizontal(|ui| {
            let Some(active) = ed.scene.try_active() else {
                ui.label(RichText::new("Empty scene").strong());
                ui.label(RichText::new("no pieces").weak());
                ui.separator();
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(context_hint(ed)).weak());
                    if ed.job.is_none() {
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            tips::hover(ui.add(egui::Label::new(&ed.status).truncate()), ed.status.clone());
                        });
                    }
                });
                return;
            };
            let m = &active.mesh;
            ui.label(RichText::new(&active.name).strong());
            let (quads, tris) = m.quad_and_triangle_counts();
            let count_label = if quads > 0 && tris == 0 {
                format!("{} quads", fmt_count(quads))
            } else if quads > 0 {
                format!("{} quads, {} tris", fmt_count(quads), fmt_count(tris))
            } else {
                format!("{} triangles", fmt_count(m.triangle_count()))
            };
            tips::hover(
                ui.label(count_label),
                format!(
                    "{} vertices\n{} quads, {} triangles in active piece\n{} triangles in the scene\nUndo memory {:.1} MB\nFrame time {:.1} ms",
                    fmt_count(m.vertex_count()),
                    fmt_count(quads),
                    fmt_count(m.triangle_count()),
                    fmt_count(ed.scene.triangle_count()),
                    ed.history.used_bytes() as f64 / 1e6,
                    ed.frame_ms
                ),
            );
            ui.separator();
            if let Some(job) = &ed.job {
                ui.spinner();
                ui.label(format!("{}… {:.0} s", job.label, job.started.elapsed().as_secs_f32()));
            }
            if let Some(e) = &ed.autosaver.last_error {
                ui.colored_label(ui.visuals().error_fg_color, format!("Autosave failed: {e}"));
            }
            let accent = ed.accent_color();
            if let Some(name) = &ed.plugin_running {
                ui.spinner();
                tips::hover(
                    ui.label(format!("Plugin '{name}' running")),
                    "A Python plugin is working on the scene through its own local connection (this computer only). Its changes are undo steps named after it.",
                );
            }
            if ed.agent_connected {
                let label = RichText::new("Agent connected — Disconnect").color(Color32::WHITE);
                let button = egui::Button::new(label).fill(accent);
                if tips::hover(ui.add(button), plain::AGENT_CONNECTED_DISCONNECT).clicked() {
                    ed.agent_disconnect = true;
                }
            }
            if let Some(u) = ed.updater.offered() {
                let text = match &ed.updater.phase {
                    crate::updates::Phase::Ready { .. } => format!("Update {} ready to install", u.release.version),
                    crate::updates::Phase::Downloading { .. } => ed.updater.summary(),
                    _ => format!("Update {} available", u.release.version),
                };
                let b = egui::Button::new(RichText::new(text).color(Color32::WHITE)).fill(accent.linear_multiply(0.8));
                if tips::hover(ui.add(b), plain::UPDATE_BUTTON).clicked() {
                    ed.updater.show_window = true;
                }
            }
            if ed.imported_topology_findings().next().is_some()
                && ui.button(RichText::new("Inspect import").color(ui.visuals().warn_fg_color)).clicked()
            {
                ed.show_import_inspection = true;
            }
            // Hint on the right; the status message gets the space left over
            // and is shortened with "…" rather than running into the hint.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(context_hint(ed)).weak());
                if ed.job.is_none() {
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        tips::hover(ui.add(egui::Label::new(&ed.status).truncate()), ed.status.clone());
                    });
                }
            });
        });
    });
}

fn recent_menu(ui: &mut Ui, ed: &mut Editor) {
    let mut chosen = None;
    for p in &ed.recent_files {
        let name = p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned());
        if tips::hover(ui.button(name), tips::recent_tip(p)).clicked() {
            chosen = Some(p.clone());
        }
    }
    ui.separator();
    if tips::hover(ui.button("Clear list"), plain::CLEAR_RECENT).clicked() {
        ed.recent_files.clear();
    }
    if let Some(p) = chosen {
        ed.open_recent(&p);
    }
}

fn help_menu(ui: &mut Ui, ed: &mut Editor) {
    use crate::support::REPO_URL;
    let open = |ui: &Ui, url: String| ui.ctx().open_url(egui::OpenUrl::new_tab(url));
    if tips::button_km(ui, &ed.keymap, "Guide", Cmd::Guide).clicked() {
        ed.guide.open = true;
    }
    if tips::button_km(ui, &ed.keymap, "Command palette", Cmd::Palette).clicked() {
        ed.palette = Some(crate::palette::Palette::new(crate::palette::PaletteMode::Everything));
    }
    if tips::button(ui, "Welcome screen", Cmd::Welcome).clicked() {
        ed.show_welcome = true;
    }
    if tips::button_km(ui, &ed.keymap, "Shortcuts", Cmd::Shortcuts).clicked() {
        ed.show_shortcuts = true;
    }
    ui.separator();
    if tips::hover(ui.button("Report a bug…"), plain::REPORT_BUG).clicked() {
        open(ui, ed.system_info.bug_report_url());
    }
    if tips::hover(ui.button("Send feedback…"), plain::FEEDBACK).clicked() {
        open(ui, ed.system_info.feedback_url());
    }
    if tips::hover(ui.button("Copy system info"), plain::COPY_INFO).clicked() {
        ui.ctx().copy_text(ed.system_info.text());
        ed.status = "System info copied to the clipboard".into();
    }
    if tips::button(ui, "Copy performance report", Cmd::CopyPerformanceReport).clicked() {
        ed.copy_performance_report = true;
    }
    let log_dir = ed.system_info.log_path.as_ref().and_then(|p| p.parent()).map(|p| p.to_path_buf());
    if tips::hover(ui.add_enabled(log_dir.is_some(), egui::Button::new("Open log folder")), plain::OPEN_LOG).clicked()
        && let Some(dir) = log_dir
    {
        crate::support::open_folder(&dir);
    }
    ui.separator();
    if tips::button(ui, "Check for updates…", Cmd::CheckUpdates).clicked() {
        ed.updater.show_window = true;
        if !ed.updater.managed_by_flatpak() {
            ed.updater.check(crate::updates::now_secs());
        }
    }
    if tips::hover(ui.button("Testing guide (online)"), plain::TESTING_GUIDE).clicked() {
        open(ui, format!("{REPO_URL}/blob/main/docs/TESTING_GUIDE.md"));
    }
    if tips::hover(ui.button("Changelog"), plain::CHANGELOG).clicked() {
        open(ui, format!("{REPO_URL}/blob/main/CHANGELOG.md"));
    }
    if tips::hover(ui.button("About OxyBrush"), plain::ABOUT).clicked() {
        ed.show_about = true;
    }
}

fn mirror_duplicate_menu(ui: &mut Ui, ed: &mut Editor, title: &str, axes: [(&str, Cmd); 3]) {
    ui.menu_button(title, |ui| {
        for (label, cmd) in axes {
            if tips::button(ui, label, cmd).clicked() {
                crate::palette::run_cmd(ed, cmd);
                ui.close();
            }
        }
    });
}

fn add_gnm_button(ui: &mut Ui, ed: &mut Editor) {
    if tips::button(ui, "OxyForm shape…", Cmd::AddGnm).clicked() {
        ed.request_gnm = Some(crate::gnm_ui::Request::Add);
    }
}

fn edit_gnm_button(ui: &mut Ui, ed: &mut Editor) {
    if tips::button_on(ui, crate::gnm_ui::editable(ed).is_some(), "Edit OxyForm shape…", Cmd::EditGnm).clicked() {
        ed.request_gnm = Some(crate::gnm_ui::Request::Edit);
    }
}

fn piece_actions(ui: &mut Ui, ed: &mut Editor, busy: bool) {
    tips::menu(ui, "Add", plain::ADD, |ui| {
        for (label, which, cmd) in [
            ("Sphere", "sphere", Cmd::AddSphere),
            ("Cube", "cube", Cmd::AddCube),
            ("Plane", "plane", Cmd::AddPlane),
            ("Cylinder", "cylinder", Cmd::AddCylinder),
            ("Cone", "cone", Cmd::AddCone),
            ("Torus", "torus", Cmd::AddTorus),
            ("Disc", "disc", Cmd::AddDisc),
        ] {
            if tips::button(ui, label, cmd).clicked() {
                ed.open_primitive(which);
            }
        }
        if tips::button(ui, "Tube (draw)…", Cmd::AddTube).clicked() {
            ed.start_tube();
        }
        if tips::button(ui, "OxySpheres…", Cmd::AddSpheres).clicked() {
            ed.start_spheres();
        }
        if tips::button(ui, "Text…", Cmd::AddText).clicked() {
            crate::svg_ui::start_text(ed);
        }
        add_gnm_button(ui, ed);
        if tips::button(ui, "SVG…", Cmd::AddSvg).clicked() {
            ed.request_import_svg = true;
        }
        if tips::button(ui, "SDF model…", Cmd::NewSdfModel).clicked() {
            crate::sdf_ui::open_new(ed);
        }
        ui.separator();
        for (label, which, cmd) in
            [("Human (female)", "human_female", Cmd::AddHumanFemale), ("Human (male)", "human_male", Cmd::AddHumanMale)]
        {
            if tips::button(ui, label, cmd).clicked() {
                ed.add_primitive(which);
            }
        }
    });
    edit_gnm_button(ui, ed);
    if tips::button_on(ui, ed.can_edit_tube(), "Edit tube…", Cmd::EditTube).clicked() {
        ed.edit_tube();
    }
    if tips::button_on(ui, ed.can_edit_spheres(), "Edit OxySpheres…", Cmd::EditSpheres).clicked() {
        ed.edit_spheres();
    }
    if tips::button_on_km(ui, &ed.keymap, !ed.scene.pieces.is_empty(), "Copy piece", Cmd::CopyPiece).clicked() {
        ed.copy_pieces();
    }
    if tips::button_on_km(ui, &ed.keymap, !ed.piece_clipboard.is_empty(), "Paste piece", Cmd::PastePiece).clicked() {
        ed.paste_pieces();
    }
    if tips::button(ui, "Duplicate", Cmd::Duplicate).clicked() {
        ed.duplicate_active(None);
    }
    mirror_duplicate_menu(ui, ed, crate::menu_model::MIRROR_DUPLICATE, crate::menu_model::MIRROR_DUPLICATE_AXES);
    if tips::button(ui, "Duplicate linked", Cmd::DuplicateLinked).clicked() {
        ed.duplicate_linked(None);
    }
    mirror_duplicate_menu(
        ui,
        ed,
        crate::menu_model::MIRROR_DUPLICATE_LINKED,
        crate::menu_model::MIRROR_DUPLICATE_LINKED_AXES,
    );
    if let Some(original) = ed.active_link_source() {
        ui.label(RichText::new(format!("Linked copy of {original}")).weak().small());
        if tips::button(ui, "Unlink copy", Cmd::Unlink).clicked() {
            ed.unlink_active();
        }
    }
    if tips::button_on(ui, ed.scene.pieces.len() > 1, "Delete", Cmd::DeletePiece).clicked() {
        ed.delete_active();
    }
    if tips::button_km(ui, &ed.keymap, "Solo / show all", Cmd::Solo).clicked() {
        ed.solo_active();
    }
    ui.separator();
    draw_task_menu(ui, ed, crate::menu_model::split_menu());
    let join = crate::menu_model::join_menu(ed, busy);
    draw_task_menu(ui, ed, join);
    if tips::button_on(ui, !busy, "Make LOD chain", Cmd::Lod).clicked() {
        ed.make_lod_chain(3);
    }
}

fn mesh_actions(ui: &mut Ui, ed: &mut Editor, busy: bool) {
    ui.label(RichText::new("Subdivision levels").weak());
    if tips::button_km(ui, &ed.keymap, "Add level", Cmd::AddLevel).clicked() {
        ed.add_level();
    }
    let levels = ed.multires_level();
    if tips::button_on_km(ui, &ed.keymap, levels.is_some_and(|(a, c)| a + 1 < c), "Level up", Cmd::LevelUp).clicked() {
        ed.step_level(1);
    }
    if tips::button_on_km(ui, &ed.keymap, levels.is_some_and(|(a, _)| a > 0), "Level down", Cmd::LevelDown).clicked() {
        ed.step_level(-1);
    }
    ui.menu_button("Subdivision", |ui| {
        if tips::button_on(ui, levels.is_some_and(|(a, c)| a + 1 < c), "Delete higher levels", Cmd::DeleteHigher)
            .clicked()
        {
            ed.delete_higher_levels();
        }
        if tips::button_on(ui, levels.is_some_and(|(a, _)| a > 0), "Delete lower levels", Cmd::DeleteLower).clicked() {
            ed.delete_lower_levels();
        }
        if tips::button_on(ui, levels.is_some(), "Keep this level only", Cmd::KeepLevel).clicked() {
            ed.keep_level_only();
        }
        if tips::button_on(ui, ed.can_rebuild_lower_level(), "Rebuild lower level", Cmd::RebuildLowerLevel).clicked() {
            ed.rebuild_lower_level();
        }
        ui.separator();
        if tips::button(ui, "Subdivide masked", Cmd::SubdivideMasked).clicked() {
            ed.subdivide_masked();
        }
        edge_loop_menu(ui, ed);
        if tips::button(ui, "Subdivide (single mesh)", Cmd::SubdivideOnce).clicked() {
            ed.subdivide(ed.subdivision_smooth);
        }
        subdivision_kind(ui, ed);
    });
    ui.separator();
    for tool in crate::menu_model::modeling_items() {
        draw_task_menu(ui, ed, tool);
    }
    ui.separator();
    if tips::button_on_km(ui, &ed.keymap, !busy, "Voxel remesh", Cmd::Remesh).clicked() {
        ed.remesh_active();
    }
    if tips::button_on(ui, !busy, "OxyRemesh", Cmd::OxyRemesh).clicked() {
        ed.oxyremesh_active();
    }
    if tips::button_on(ui, !busy, "OxyRemesh flow guides…", Cmd::OxyRemeshGuides).clicked() {
        crate::oxyremesh_ui::open(ed);
    }
    if tips::button_on(ui, !busy, "Decimate…", Cmd::Decimate).clicked() {
        crate::decimate_ui::open(ed);
    }
    if tips::button_on(ui, !busy, "Project detail", Cmd::ProjectDetail).clicked() {
        ed.project_detail();
    }
    if tips::button_on(ui, !busy && ed.scene.pieces.len() > 1, "Subdivide and project…", Cmd::SubdivideProject)
        .clicked()
    {
        crate::subdivide_project_ui::open(ed);
    }
    tips::menu(ui, "Project onto…", plain::PROJECT_ONTO, |ui| {
        let Some(active_id) = ed.scene.try_active().map(|p| p.id) else {
            ui.label(RichText::new("Needs a piece").weak());
            return;
        };
        let other_pieces: Vec<(u64, String)> =
            ed.scene.pieces.iter().filter(|p| p.id != active_id).map(|p| (p.id, p.name.clone())).collect();
        if other_pieces.is_empty() {
            ui.label(RichText::new("Needs a second piece").weak());
        } else {
            for (id, name) in other_pieces {
                if tips::hover(ui.add_enabled(!busy, egui::Button::new(&name)), plain::PROJECT_ONTO).clicked() {
                    ed.project_detail_onto(Some(id));
                    ui.close();
                }
            }
        }
    });
    tips::hover(
        ui.add_enabled(!busy, egui::Checkbox::new(&mut ed.project_detail_color, "Transfer vertex color")),
        plain::PROJECT_COLOR,
    );
    if tips::button_on(ui, !busy, "Live Boolean…", Cmd::LiveBoolean).clicked() {
        crate::live_boolean_ui::open(ed);
        ui.close();
    }
    tips::menu(ui, "Boolean", plain::BOOLEAN_MENU, |ui| {
        let Some(active_id) = ed.scene.try_active().map(|p| p.id) else {
            ui.label(RichText::new("Needs a piece").weak());
            return;
        };
        let other_pieces: Vec<(u64, String)> =
            ed.scene.pieces.iter().filter(|p| p.id != active_id).map(|p| (p.id, p.name.clone())).collect();
        if other_pieces.is_empty() {
            ui.label(RichText::new("Needs a second piece").weak());
        } else {
            for (id, name) in other_pieces {
                let label = format!("With {name}");
                tips::menu(ui, &label, plain::BOOLEAN_WITH, |ui| {
                    if tips::hover(ui.button("Subtract it"), plain::BOOLEAN_SUBTRACT).clicked() {
                        ed.boolean_operation(id, oxy_topo::BooleanOp::Difference);
                        ui.close();
                    }
                    if tips::hover(ui.button("Add it (union)"), plain::BOOLEAN_UNION).clicked() {
                        ed.boolean_operation(id, oxy_topo::BooleanOp::Union);
                        ui.close();
                    }
                    if tips::hover(ui.button("Keep only the overlap"), plain::BOOLEAN_INTERSECT).clicked() {
                        ed.boolean_operation(id, oxy_topo::BooleanOp::Intersection);
                        ui.close();
                    }
                });
            }
        }
    });
    draw_task_menu(ui, ed, crate::menu_model::repair_menu());
    if tips::button(ui, "3D print…", Cmd::PrintTools).clicked() {
        ed.show_print_dialog = true;
        ed.update_print_dimensions();
    }
}

/// The Tools menu: the tools that shape a piece, or a part of it, as a
/// whole (the Mesh menu has resolution, topology and repair).
fn tool_actions(ui: &mut Ui, ed: &mut Editor, busy: bool) {
    if tips::button(ui, "Measure…", Cmd::Measure).clicked() {
        crate::measure_ui::open(ed);
    }
    if tips::button(ui, "Voxel Sculpt…", Cmd::VoxelSculpt).clicked() {
        crate::sdf_ui::open_voxel(ed);
    }
    if tips::button(ui, "Deform…", Cmd::DeformWindow).clicked() {
        ed.show_deform = true;
    }
    if tips::button(ui, "SDF modeling…", Cmd::SdfModeling).clicked() {
        crate::sdf_ui::open(ed);
    }
    if tips::hover(
        ui.add_enabled(!busy, egui::Button::new("Convert mesh to SDF…")),
        Cmd::ConvertMeshToSdf.tip_in(&ed.keymap),
    )
    .clicked()
    {
        crate::sdf_ui::open_mesh(ed);
    }
    if tips::button(ui, "Cloth Filter…", Cmd::ClothFilter).clicked() {
        ed.cloth_open();
    }
    if tips::hover(ui.selectable_label(ed.cloth_brush, "Cloth Brush"), Cmd::ClothBrush.tip_in(&ed.keymap)).clicked() {
        ed.cloth_toggle_brush();
    }
    if tips::hover(ui.selectable_label(ed.cloth_dense, "Allow dense cloth meshes"), Cmd::DenseCloth.tip_in(&ed.keymap))
        .clicked()
    {
        ed.cloth_toggle_dense();
    }
    draw_task_menu(ui, ed, crate::menu_model::surface_detail_menu());
    ui.separator();
    if tips::button(ui, "OxyPose (Beta)…", Cmd::PoseRig).clicked() {
        ed.open_pose_rig();
    }
    draw_task_menu(ui, ed, crate::menu_model::sculpt_versions_menu());
    ui.separator();
    tips::menu(ui, "Transform", plain::TRANSFORM_MENU, |ui| {
        for m in GizmoMode::ALL {
            let cmd = match m {
                GizmoMode::Combined => Cmd::GizmoAll,
                GizmoMode::Move => Cmd::GizmoMove,
                GizmoMode::Rotate => Cmd::GizmoRotate,
                GizmoMode::Scale => Cmd::GizmoScale,
            };
            if tips::hover(
                ui.selectable_label(ed.gizmo == Some(m), tips::menu_text_km(&ed.keymap, m.label(), cmd)),
                cmd.tip_in(&ed.keymap),
            )
            .clicked()
            {
                ed.toggle_gizmo(m);
            }
        }
    });
    if tips::button(ui, "Radial symmetry…", Cmd::RadialSymmetry).clicked() {
        ed.show_symmetry = true;
    }
    tips::menu(ui, "Symmetrize", plain::SYMMETRIZE, |ui| {
        if tips::button_on(ui, !busy, "+X onto −X", Cmd::SymmetrizePosX).clicked() {
            ed.symmetrize(0, true);
        }
        if tips::button_on(ui, !busy, "−X onto +X", Cmd::SymmetrizeNegX).clicked() {
            ed.symmetrize(0, false);
        }
        ui.separator();
        for (axis, name) in [(1, "Y"), (2, "Z")] {
            for keep_positive in [true, false] {
                let (from, to) = if keep_positive { ("+", "−") } else { ("−", "+") };
                let b = ui.add_enabled(!busy, egui::Button::new(format!("{from}{name} onto {to}{name}")));
                if tips::hover(b, plain::SYMMETRIZE_AXIS).clicked() {
                    ed.symmetrize(axis, keep_positive);
                }
            }
        }
    });
    ui.separator();
    tips::menu(ui, "Vertex color", plain::VERTEX_COLOR, |ui| {
        if tips::button(ui, "Paint brush", Cmd::PaintBrush).clicked() {
            ed.brush_kind = BrushKind::Paint;
        }
        if tips::button(ui, "Color Filter…", Cmd::ColorFilterWindow).clicked() {
            ed.show_color_filter = true;
        }
        tips::check(ui, &mut ed.view.show_vertex_color, "Show vertex color", Cmd::ShowVertexColor);
        color_actions(ui, ed);
    });
}

fn group_actions(ui: &mut Ui, ed: &mut Editor) {
    face_group_actions(ui, ed);
    ui.separator();
    visibility_actions(ui, ed);
}

fn face_group_actions(ui: &mut Ui, ed: &mut Editor) {
    if tips::button_km(ui, &ed.keymap, "Group visible", Cmd::GroupVisible).clicked() {
        ed.edit_faces("Group visible", Mesh::group_visible);
    }
    if tips::button_km(ui, &ed.keymap, "Group from mask", Cmd::GroupFromMask).clicked() {
        ed.edit_faces("Group from mask", Mesh::group_from_mask);
    }
    if tips::button(ui, "Group by islands", Cmd::GroupIslands).clicked() {
        ed.edit_faces("Group by islands", Mesh::groups_from_islands);
    }
    if tips::button(ui, "Clear groups", Cmd::ClearGroups).clicked() {
        ed.edit_faces("Clear groups", |m| m.set_groups(vec![0; m.triangle_count()]));
    }
}

fn visibility_actions(ui: &mut Ui, ed: &mut Editor) {
    let show_all_label = format!("Show all  ({}+{}+click empty)", ed.keymap.mask.label(), ed.keymap.smooth.label());
    if tips::hover(ui.button(show_all_label), Cmd::ShowAll.tip_in(&ed.keymap)).clicked() {
        ed.edit_faces("Show all", Mesh::show_all);
    }
    if tips::button(ui, "Hide masked", Cmd::HideMasked).clicked() {
        ed.edit_faces("Hide masked", Mesh::hide_masked);
    }
    if tips::button(ui, "Invert visibility", Cmd::InvertVisibility).clicked() {
        ed.edit_faces("Invert visibility", Mesh::invert_visibility);
    }
    if tips::button_km(ui, &ed.keymap, "Grow visible", Cmd::GrowVisible).clicked() {
        ed.edit_faces("Grow visible", |m| m.grow_visible(true));
    }
    if tips::button_km(ui, &ed.keymap, "Grow all visibility", Cmd::GrowAllVisible).clicked() {
        ed.edit_faces("Grow all visibility", Mesh::grow_all_visible);
    }
    if tips::button_km(ui, &ed.keymap, "Shrink visible", Cmd::ShrinkVisible).clicked() {
        ed.edit_faces("Shrink visible", |m| m.grow_visible(false));
    }
    ui.separator();
    ui.label(
        RichText::new("Ctrl+Shift+drag: show only the selection\nCtrl+Shift+Alt+drag: hide the selection\nCtrl+Shift+click a group: show only it (Alt too: hide it)\nOn empty space: invert visibility\nHold Space: move the box or lasso")
            .weak()
            .small(),
    );
}

/// Plot the response against pressure, with an optional live reading.
fn pressure_curve_plot(ui: &mut Ui, size: egui::Vec2, curve: impl Fn(f32) -> f32, live: Option<f32>) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
    let p = ui.painter();
    let faint = ui.visuals().widgets.noninteractive.bg_stroke.color;
    p.rect_stroke(rect, 2.0, EStroke::new(1.0, Color32::from_gray(80)), egui::StrokeKind::Inside);
    let to_screen = |x: f32, y: f32| egui::pos2(rect.left() + x * rect.width(), rect.bottom() - y * rect.height());
    if size.x >= 100.0 {
        for t in [0.25, 0.5, 0.75] {
            p.line_segment([to_screen(t, 0.0), to_screen(t, 1.0)], EStroke::new(1.0, faint));
            p.line_segment([to_screen(0.0, t), to_screen(1.0, t)], EStroke::new(1.0, faint));
        }
        p.line_segment([to_screen(0.0, 0.0), to_screen(1.0, 1.0)], EStroke::new(1.0, faint.linear_multiply(1.6)));
    }
    let n = if size.x >= 100.0 { 64 } else { 16 };
    let pts: Vec<egui::Pos2> = (0..=n).map(|i| i as f32 / n as f32).map(|x| to_screen(x, curve(x))).collect();
    let accent = ui.visuals().selection.stroke.color;
    p.add(egui::Shape::line(pts, EStroke::new(1.5, accent)));
    if let Some(x) = live {
        p.circle_filled(to_screen(x, curve(x)), 4.0, accent);
    }
    response
}

/// The two draggable points that shape the pressure curve, drawn on the
/// large plot (like the two-point curves of tablet drivers). Drag a point;
/// double-click the plot to straighten it.
fn pressure_shape_handles(ui: &mut Ui, plot: &egui::Response, s: &mut [f32; 4]) {
    let rect = plot.rect;
    let resp = ui.interact(rect, plot.id.with("shape"), egui::Sense::click_and_drag());
    let to_screen = |x: f32, y: f32| egui::pos2(rect.left() + x * rect.width(), rect.bottom() - y * rect.height());
    let to_unit = |p: egui::Pos2| {
        (((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0), ((rect.bottom() - p.y) / rect.height()).clamp(0.0, 1.0))
    };
    let held_id = plot.id.with("held");
    if resp.drag_started()
        && let Some(p) = resp.interact_pointer_pos()
    {
        let d = |i: usize| to_screen(s[i * 2], s[i * 2 + 1]).distance(p);
        let nearest = if d(0) <= d(1) { 0usize } else { 1 };
        ui.ctx().data_mut(|m| m.insert_temp(held_id, nearest));
    }
    if resp.dragged()
        && let (Some(p), Some(i)) = (resp.interact_pointer_pos(), ui.ctx().data(|m| m.get_temp::<usize>(held_id)))
    {
        let (x, y) = to_unit(p);
        s[i * 2] = x;
        s[i * 2 + 1] = y;
    }
    if resp.double_clicked() {
        *s = crate::editor::LINEAR_PRESSURE_SHAPE;
    }
    let p = ui.painter();
    let guide = EStroke::new(1.0, ui.visuals().weak_text_color());
    let (a, b) = (to_screen(s[0], s[1]), to_screen(s[2], s[3]));
    p.line_segment([to_screen(0.0, 0.0), a], guide);
    p.line_segment([b, to_screen(1.0, 1.0)], guide);
    for q in [a, b] {
        p.circle_filled(q, 5.0, ui.visuals().text_color());
        p.circle_stroke(q, 5.0, EStroke::new(1.0, Color32::from_black_alpha(160)));
    }
}

fn settings_pen_tab(ui: &mut Ui, ed: &mut Editor) {
    ui.heading("Pen & tablet");
    ui.label(RichText::new(plain::PEN_SETTINGS).weak().small());
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        let (gamma, min, full) = (ed.pressure_gamma, ed.pressure_min, ed.pressure_full);
        let live = ed.pen_active().then(|| ed.pressure.clamp(0.0, 1.0));
        for (label, shape, tip) in [
            ("Strength", &mut ed.pressure_shape, plain::PRESSURE_PLOT),
            ("Size", &mut ed.pressure_shape_size, plain::PRESSURE_PLOT_SIZE),
        ] {
            ui.vertical(|ui| {
                ui.label(RichText::new(label).strong());
                let response = |x| crate::editor::map_pressure_shaped(x, gamma, *shape, min, full);
                let plot = pressure_curve_plot(ui, egui::vec2(160.0, 160.0), response, live);
                pressure_shape_handles(ui, &plot, shape);
                tips::hover(plot, tip);
            });
        }
        ui.vertical(|ui| {
            ui.label(RichText::new("Presets").strong());
            use crate::editor::LINEAR_PRESSURE_SHAPE as STRAIGHT;
            for (name, tip, gamma, min, full, shape) in [
                ("Soft", plain::PRESSURE_SOFT, 0.6, 0.05, 0.85, STRAIGHT),
                ("Linear", plain::PRESSURE_LINEAR, 1.0, 0.0, 1.0, STRAIGHT),
                ("Firm", plain::PRESSURE_FIRM, 1.8, 0.0, 1.0, STRAIGHT),
                ("S-curve", plain::PRESSURE_S, 1.0, 0.0, 1.0, [0.45, 0.05, 0.55, 0.95]),
            ] {
                let current = (ed.pressure_gamma - gamma).abs() < 1e-3
                    && (ed.pressure_min - min).abs() < 1e-3
                    && (ed.pressure_full - full).abs() < 1e-3
                    && ed.pressure_shape.iter().zip(shape).all(|(a, b)| (a - b).abs() < 1e-3);
                if tips::hover(ui.selectable_label(current, name), tip).clicked() {
                    (ed.pressure_gamma, ed.pressure_min, ed.pressure_full) = (gamma, min, full);
                    ed.pressure_shape = shape;
                }
            }
            ui.add_space(8.0);
            ui.label(RichText::new("Try it").strong());
            if ed.pen_active() {
                ui.label(format!("Pen {:.2} → brush {:.2}", ed.pressure.clamp(0.0, 1.0), ed.pressure()));
                ui.ctx().request_repaint();
            } else {
                ui.label(RichText::new(plain::PRESSURE_TRY).weak().small());
            }
        });
    });
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if let Some((min, max)) = ed.pressure_range {
            ui.label(format!("Pressure detected   {min:.3} – {max:.3}"));
            if ui.small_button("Reset range").clicked() {
                ed.pressure_range = None;
            }
        } else {
            ui.label("No pressure detected yet");
        }
    });
    ui.weak("Press lightly, then firmly over this text to test without drawing.");
    #[cfg(target_os = "windows")]
    ui.weak("If the range stays flat, enable Windows Ink in your tablet driver.");
    #[cfg(target_os = "linux")]
    ui.weak("If pressure stays flat, try --backend wayland or --x11 on restart.");
    ui.add_space(8.0);
    egui::Grid::new("pen_pressure_grid").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
        ui.label("Curve");
        tips::hover(
            ui.add(crate::widgets::Bar(egui::Slider::new(&mut ed.pressure_gamma, 0.3..=3.0).logarithmic(true))),
            plain::PRESSURE_CURVE,
        );
        ui.end_row();
        ui.label("Lightest touch");
        tips::hover(
            ui.add(crate::widgets::Bar(
                egui::Slider::new(&mut ed.pressure_min, 0.0..=0.5)
                    .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
            )),
            plain::PRESSURE_MIN,
        );
        ui.end_row();
        ui.label("Full pressure at");
        tips::hover(
            ui.add(crate::widgets::Bar(
                egui::Slider::new(&mut ed.pressure_full, 0.3..=1.0)
                    .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
            )),
            plain::PRESSURE_FULL,
        );
        ui.end_row();
    });
    ui.add_space(6.0);
    ui.label(RichText::new(plain::PRESSURE_DRIVER).weak().small());

    ui.separator();
    ui.label(RichText::new("Pen in panels").strong());
    ui.horizontal(|ui| {
        ui.label("Drag empty space to scroll");
        egui::ComboBox::from_id_salt("panel_drag_scroll").selected_text(ed.panel_drag_scroll.label()).show_ui(
            ui,
            |ui| {
                for m in crate::settings::PanelDragScroll::ALL {
                    ui.selectable_value(&mut ed.panel_drag_scroll, m, m.label());
                }
            },
        );
    })
    .response
    .on_hover_text(plain::PANEL_DRAG_SCROLL);
    ui.label(
        RichText::new(
            "With a pen: drag in a panel or list to scroll it (or drag with a side button held). \
             Hold the pen still on a control for a moment to open its menu, like a right-click, and read its tip.",
        )
        .weak()
        .small(),
    );
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new("Side buttons in the viewport:").weak().small());
        if ui.button("Use the Pen navigation preset").on_hover_text(crate::keymap::Preset::Pen.description()).clicked()
        {
            ed.keymap.apply_navigation_preset(crate::keymap::Preset::Pen);
            ed.status = "Navigation: Pen side buttons".into();
        }
    });
}

/// Selected alpha preview. Reuse the image as rotation changes.
fn alpha_thumbnail(ui: &mut Ui, alpha: &oxy_sculpt::Alpha, invert: bool, rotation_deg: f32) {
    let tex = alpha_preview_texture(ui.ctx(), alpha, invert);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(64.0, 64.0), egui::Sense::hover());
    widgets::paint_rotated_texture(ui, &tex, rect, rotation_deg);
    tips::hover(response, tips::alpha_tip(&alpha.name));
}

/// A short message over the bottom of the viewport that fades out.
fn toast(ctx: &egui::Context, ed: &mut Editor) {
    let Some(t) = &ed.toast else { return };
    let age = t.since.elapsed();
    let total = t.duration();
    if age >= total {
        ed.toast = None;
        return;
    }
    let fade = (1.0 - (age.as_secs_f32() - (total.as_secs_f32() - 0.6)).max(0.0) / 0.6).clamp(0.0, 1.0);
    let canvas = egui::Rect::from_min_size(
        egui::pos2(ed.canvas[0], ed.canvas[1]) / ed.pixels_per_point,
        egui::vec2(ed.canvas[2], ed.canvas[3]) / ed.pixels_per_point,
    );
    let text = t.text.clone();
    egui::Area::new(egui::Id::unique("toast"))
        .order(egui::Order::Tooltip)
        .interactable(false)
        .pivot(egui::Align2::CENTER_BOTTOM)
        .fixed_pos(egui::pos2(canvas.center().x, canvas.bottom() - 24.0))
        .show(ctx, |ui| {
            ui.set_opacity(fade);
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_max_width(420.0);
                ui.label(text);
            });
        });
    ctx.request_repaint_after(std::time::Duration::from_millis(50));
}

/// Thickness and smoothing for the mask extract being previewed, with
/// Accept (adds the piece) and Cancel. Enter accepts and Esc cancels.
fn extract_window(ctx: &egui::Context, ed: &mut Editor) {
    let (accept_key, cancel_key) = ctx.input(|i| (i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Escape)));
    let mut accept = accept_key && !ctx.egui_wants_keyboard_input();
    let mut cancel = cancel_key;
    egui::Window::new("Extract mask")
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -48.0))
        .show(ctx, |ui| {
            ui.label(RichText::new(plain::EXTRACT_PREVIEW).weak().small());
            ui.add_space(4.0);
            egui::Grid::new("extract_grid").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                ui.label("Thickness");
                tips::hover(
                    ui.add(crate::widgets::Bar(
                        egui::Slider::new(&mut ed.extract_thickness, 0.0..=0.5).logarithmic(true),
                    )),
                    plain::EXTRACT_THICKNESS,
                );
                ui.end_row();
                ui.label("Smooth edge");
                tips::hover(
                    ui.add(crate::widgets::Bar(egui::Slider::new(&mut ed.extract_smooth, 0..=10))),
                    plain::EXTRACT_SMOOTH,
                );
                ui.end_row();
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                accept |= tips::hover(ui.button("Accept"), plain::EXTRACT_ACCEPT).clicked();
                cancel |= tips::hover(ui.button("Cancel"), plain::EXTRACT_CANCEL).clicked();
            });
        });
    if cancel {
        ed.cancel_extract();
    } else if accept {
        ed.accept_extract();
    }
}

fn mask_actions(ui: &mut Ui, ed: &mut Editor) {
    if tips::button_km(ui, &ed.keymap, "Invert", Cmd::InvertMask).clicked() {
        ed.invert_mask();
    }
    if tips::button_km(ui, &ed.keymap, "Fill", Cmd::FillMask).clicked() {
        ed.fill_mask();
    }
    if tips::button_km(ui, &ed.keymap, "Clear", Cmd::ClearMask).clicked() {
        ed.clear_mask();
    }
    if tips::button(ui, "Extract mask…", Cmd::ExtractMask).clicked() {
        ed.begin_extract();
    }
    if tips::button(ui, "Split masked", Cmd::SplitMasked).clicked() {
        ed.split_masked();
    }
    if tips::button(ui, "Subdivide masked", Cmd::SubdivideMasked).clicked() {
        ed.subdivide_masked();
    }
    edge_loop_menu(ui, ed);
    ui.separator();
    if tips::hover(ui.button("Blur"), Cmd::BlurMask.tip_in(&ed.keymap)).clicked() {
        ed.edit_mesh_mask("Blur mask", |m| m.blur_mask(1));
    }
    if tips::button(ui, "Sharpen", Cmd::SharpenMask).clicked() {
        ed.edit_mesh_mask("Sharpen mask", Mesh::sharpen_mask);
    }
    if tips::button(ui, "Grow", Cmd::GrowMask).clicked() {
        ed.edit_mesh_mask("Grow mask", |m| m.grow_mask(true));
    }
    if tips::button_km(ui, &ed.keymap, "Grow all", Cmd::GrowAllMask).clicked() {
        ed.edit_mesh_mask("Grow all mask", Mesh::grow_all_mask);
    }
    if tips::button(ui, "Shrink", Cmd::ShrinkMask).clicked() {
        ed.edit_mesh_mask("Shrink mask", |m| m.grow_mask(false));
    }
    ui.separator();
    if tips::button(ui, "Mask cavities", Cmd::MaskCavities).clicked() {
        ed.edit_mesh_mask("Mask cavities", |m| m.mask_by_curvature(true));
    }
    if tips::button(ui, "Mask peaks", Cmd::MaskPeaks).clicked() {
        ed.edit_mesh_mask("Mask peaks", |m| m.mask_by_curvature(false));
    }
    if tips::button(ui, "Mask border", Cmd::MaskBorder).clicked() {
        ed.mask_border();
    }
    if tips::button(ui, "Mask group borders", Cmd::MaskGroupBorders).clicked() {
        ed.mask_group_borders();
    }
    tips::hover(
        ui.add(
            egui::Label::new(
                RichText::new(format!(
                    "Mask a face group: point at it and press {}",
                    ed.keymap.primary(CommandId::MaskGroup)
                ))
                .weak()
                .small(),
            )
            .sense(egui::Sense::click()),
        ),
        Cmd::MaskGroup.tip_in(&ed.keymap),
    );
    ui.separator();
    tips::check_km(ui, &ed.keymap, &mut ed.documents[ed.active_document].view.show_mask, "Show mask", Cmd::ShowMask);
    let empty = if ed.keymap.mask_empty == keymap::MaskEmpty::Clear {
        format!(
            "{}+click on empty space: invert the mask\n{}+drag on empty space: clear the mask",
            ed.keymap.mask.label(),
            ed.keymap.mask.label()
        )
    } else {
        format!(
            "{}+drag on empty space: mask selection\n{}+{}+drag: unmask selection",
            ed.keymap.mask.label(),
            ed.keymap.mask.label(),
            ed.keymap.invert.label()
        )
    };
    ui.label(RichText::new(empty).weak().small());
}

/// Active cage / armature tools that own their own windows.
fn modeling_mode(ed: &Editor) -> bool {
    ed.poly_edit.is_some() || ed.retopo.is_some() || ed.spheres.is_some() || ed.tube.is_some()
}

fn inspector(ui: &mut Ui, ed: &mut Editor, busy: bool) {
    ui.add_space(4.0);
    let focus = ed.layout == UiLayout::Focus;
    let modeling = modeling_mode(ed);
    // Mode-aware defaults: keep the panel short while sculpting; hide brush
    // stacks during Poly Edit / Retopo / OxySpheres / Tube.
    docked_menus(ui, ed, ed.panels, busy);
    widgets::section(ui, "Pieces", plain::SECTION_PIECES, true, |ui| pieces_section(ui, ed, busy));
    if ed.menu_docks[DockMenu::Materials as usize].is_none() {
        materials_panel(ui, ed, busy || modeling);
    }
    if !focus {
        let layers_open = ed.living.enabled;
        widgets::section(ui, "Layers", plain::SECTION_LAYERS, layers_open, |ui| {
            crate::living_ui::layers_section(ui, ed)
        });
        let has_copies = ed.scene.try_active().is_some_and(|p| !p.instancers.is_empty()) || ed.editing_source.is_some();
        widgets::section(ui, "Instances", plain::SECTION_INSTANCES, has_copies, |ui| {
            crate::instances_ui::section(ui, ed, busy)
        });
    }
    if !modeling {
        let brush_title = format!("{} brush", ed.brush_kind.label());
        widgets::section(ui, &brush_title, plain::SECTION_BRUSH, true, |ui| brush_section(ui, ed));
        if !focus {
            widgets::section(ui, "Stroke", plain::SECTION_STROKE, false, |ui| stroke_section(ui, ed));
            let alpha_title = match ed.alpha.and_then(|i| ed.alphas.get(i)) {
                Some(a) => format!("Alpha: {}", a.name),
                None => "Alpha".into(),
            };
            widgets::section_with_id(ui, "Alpha", &alpha_title, plain::SECTION_ALPHA, false, None, |ui| {
                alpha_section(ui, ed)
            });
        }
        widgets::section(ui, "Symmetry", plain::SECTION_SYMMETRY, false, |ui| symmetry_section(ui, ed));
    } else {
        ui.label(RichText::new("Brush, Stroke and Alpha return when you leave this tool.").weak().small());
        ui.add_space(4.0);
    }
    if !focus {
        // Topology starts collapsed while sculpting so the panel stays short;
        // open by default in modeling modes only when Smooth / rebuild are useful.
        let topo_open = modeling && ed.poly_edit.is_none();
        widgets::section(ui, "Topology", plain::SECTION_TOPOLOGY, topo_open, |ui| topology_section(ui, ed, busy));
        widgets::section(ui, "Groups & mask", plain::SECTION_GROUPS, modeling, |ui| groups_section(ui, ed));
        widgets::section(ui, "History", plain::SECTION_HISTORY, false, |ui| history_section(ui, ed));
    } else {
        ui.label(
            RichText::new("Focus layout: Topology, Stroke, Alpha and more stay in the menus and Ctrl+K.")
                .weak()
                .small(),
        );
    }
}

/// Capture from view with its size, and Export alpha… for the selected one.
fn capture_controls(ui: &mut Ui, ed: &mut Editor) {
    ui.horizontal_wrapped(|ui| {
        let busy = ed.job.is_some();
        if ui.add_enabled_ui(!busy, |ui| tips::button(ui, "Capture from view", Cmd::CaptureAlpha)).inner.clicked() {
            ed.capture_alpha();
        }
        let r = egui::ComboBox::from_id_salt("capture_size")
            .width(78.0)
            .selected_text(format!("{} px", ed.capture_alpha_size))
            .show_ui(ui, |ui| {
                for n in crate::editor::CAPTURE_SIZES {
                    ui.selectable_value(&mut ed.capture_alpha_size, n, format!("{n} px"));
                }
            })
            .response;
        tips::hover(r, plain::CAPTURE_SIZE);
        if ui
            .add_enabled_ui(ed.alpha.is_some(), |ui| tips::button(ui, "Export alpha…", Cmd::ExportAlpha))
            .inner
            .clicked()
        {
            ed.request_export_alpha = true;
        }
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PieceDrag(usize);

enum PieceDropAction {
    Parent { child_ids: Vec<u64>, parent_id: u64 },
    Insert { piece_id: u64, new_parent: Option<u64>, target_id: u64, is_after: bool },
}

struct TreeRow {
    index: usize,
    depth: usize,
    has_children: bool,
    is_folded: bool,
    child_count: usize,
    ancestor_continues: Vec<bool>,
    is_last_child: bool,
}

fn build_tree_rows(scene: &oxy_doc::Scene, folded: &std::collections::HashSet<u64>, filter: &str) -> Vec<TreeRow> {
    let mut rows = Vec::new();
    let mut visited = std::collections::HashSet::new();

    let filter_clean = filter.trim().to_lowercase();
    let is_filtering = !filter_clean.is_empty();

    let matching_ids: std::collections::HashSet<u64> = if is_filtering {
        let mut set = std::collections::HashSet::new();
        for p in &scene.pieces {
            if p.name.to_lowercase().contains(&filter_clean) {
                set.insert(p.id);
                for anc in scene.ancestors_of(p.id) {
                    set.insert(anc);
                }
            }
        }
        set
    } else {
        std::collections::HashSet::new()
    };

    struct TreeVisitCtx<'a> {
        scene: &'a oxy_doc::Scene,
        folded: &'a std::collections::HashSet<u64>,
        visited: &'a mut std::collections::HashSet<u64>,
        rows: &'a mut Vec<TreeRow>,
        is_filtering: bool,
        matching_ids: &'a std::collections::HashSet<u64>,
    }

    fn visit(id: u64, depth: usize, ancestor_continues: Vec<bool>, is_last_child: bool, ctx: &mut TreeVisitCtx<'_>) {
        if ctx.is_filtering && !ctx.matching_ids.contains(&id) {
            return;
        }
        if !ctx.visited.insert(id) {
            return;
        }
        let Some(index) = ctx.scene.index_of(id) else { return };
        let all_children = ctx.scene.children_of(id);
        let children: Vec<u64> = if ctx.is_filtering {
            all_children.into_iter().filter(|cid| ctx.matching_ids.contains(cid)).collect()
        } else {
            all_children
        };
        let has_children = !children.is_empty();
        let is_folded = if ctx.is_filtering { false } else { ctx.folded.contains(&id) };
        ctx.rows.push(TreeRow {
            index,
            depth,
            has_children,
            is_folded,
            child_count: children.len(),
            ancestor_continues: ancestor_continues.clone(),
            is_last_child,
        });
        if !is_folded {
            let n = children.len();
            for (idx, child_id) in children.into_iter().enumerate() {
                let child_is_last = idx + 1 == n;
                let mut child_ancestors = ancestor_continues.clone();
                child_ancestors.push(!child_is_last);
                visit(child_id, depth + 1, child_ancestors, child_is_last, ctx);
            }
        }
    }

    let mut ctx = TreeVisitCtx {
        scene,
        folded,
        visited: &mut visited,
        rows: &mut rows,
        is_filtering,
        matching_ids: &matching_ids,
    };

    // First visit root pieces in scene order
    let roots: Vec<u64> = scene
        .pieces
        .iter()
        .filter(|p| p.parent.is_none() || p.parent.is_some_and(|pid| scene.index_of(pid).is_none()))
        .map(|p| p.id)
        .collect();
    let root_count = roots.len();
    for (idx, root_id) in roots.into_iter().enumerate() {
        if !ctx.visited.contains(&root_id) {
            let is_last = idx + 1 == root_count;
            visit(root_id, 0, Vec::new(), is_last, &mut ctx);
        }
    }
    // Any remaining pieces not visited and not hidden under a folded ancestor
    for p in &scene.pieces {
        let hidden_by_fold =
            if is_filtering { false } else { scene.ancestors_of(p.id).iter().any(|anc| folded.contains(anc)) };
        if !ctx.visited.contains(&p.id) && !hidden_by_fold {
            visit(p.id, 0, Vec::new(), true, &mut ctx);
        }
    }
    rows
}

/// Drag-and-drop parenting or reordering on piece row with target index `target_idx`.
fn handle_piece_drop(
    ui: &Ui,
    r: &egui::Response,
    target_idx: usize,
    scene: &oxy_doc::Scene,
    selected_ids: &[u64],
) -> Option<PieceDropAction> {
    if !r.contains_pointer() {
        return None;
    }
    let pointer = ui.ctx().pointer_interact_pos()?;
    let payload = r.dnd_hover_payload::<PieceDrag>()?;
    let from = payload.0;
    if from == target_idx || from >= scene.pieces.len() || target_idx >= scene.pieces.len() {
        return None;
    }
    let child_id = scene.pieces[from].id;
    let target_id = scene.pieces[target_idx].id;

    let dragged_ids: Vec<u64> = if selected_ids.contains(&child_id) { selected_ids.to_vec() } else { vec![child_id] };

    let can_parent = dragged_ids.iter().any(|&cid| cid != target_id && scene.can_parent(cid, target_id));
    let h = r.rect.height();
    let y_rel = pointer.y - r.rect.top();
    let is_parent_zone = can_parent && y_rel >= h * 0.25 && y_rel <= h * 0.75;
    let is_after = y_rel > h * 0.5;

    // Visual feedback while hovering
    let p = ui.painter();
    let stroke_color = ui.visuals().selection.stroke.color;
    if is_parent_zone {
        let stroke = EStroke::new(2.0, stroke_color);
        p.rect_stroke(r.rect.expand(1.0), widgets::rounding(4.0), stroke, egui::StrokeKind::Inside);
    } else {
        let stroke = EStroke::new(2.5, stroke_color);
        let y = if is_after { r.rect.bottom() + 1.0 } else { r.rect.top() - 1.0 };
        p.hline(r.rect.x_range(), y, stroke);
    }

    // Drop released
    if ui.input(|i| i.pointer.any_released()) {
        let _ = r.dnd_release_payload::<PieceDrag>();
        if is_parent_zone {
            let valid_children: Vec<u64> =
                dragged_ids.into_iter().filter(|&cid| cid != target_id && scene.can_parent(cid, target_id)).collect();
            return Some(PieceDropAction::Parent { child_ids: valid_children, parent_id: target_id });
        }
        let target_parent = scene.pieces[target_idx].parent;
        return Some(PieceDropAction::Insert { piece_id: child_id, new_parent: target_parent, target_id, is_after });
    }

    None
}

fn pieces_section(ui: &mut Ui, ed: &mut Editor, busy: bool) {
    let active = ed.scene.active_index();
    let mut select = None;
    let mut pick = None;
    let mut range_select = None;
    let mut isolate = None;
    let mut drop_action = None;
    let mut toggle_fold = None;
    let mut action_rename = None;
    let mut action_focus = None;
    let mut action_toggle_vis = None;
    let mut action_isolate = None;
    let mut action_hide_others = None;
    let mut action_show_all = false;
    let mut action_unparent: Option<Vec<u64>> = None;
    let mut action_parent_to: Option<(Vec<u64>, u64)> = None;
    let mut action_joint_attachment = None;
    let mut action_toggle_fold = None;
    let mut action_duplicate = None;
    let mut action_delete = None;
    // Hierarchy and split commands from the right-click menu (#414).
    let mut action_tree: Option<(usize, TreeAction)> = None;
    let command = ui.input(|i| i.modifiers.command || i.modifiers.ctrl || i.modifiers.mac_cmd)
        || ed.modifiers.ctrl
        || ed.touch_modifiers.ctrl;
    let alt = ui.input(|i| i.modifiers.alt) || ed.modifiers.alt || ed.touch_modifiers.alt;
    let shift = ui.input(|i| i.modifiers.shift) || ed.modifiers.shift || ed.touch_modifiers.shift;
    let selected_ids = ed.selected_piece_ids();
    let total_pieces = ed.scene.pieces.len();
    let sources: Vec<u64> = ed.scene.pieces.iter().flat_map(|p| p.instancers.iter().map(|i| i.source)).collect();
    let picked: Vec<bool> = (0..total_pieces).map(|i| ed.piece_picked(i)).collect();

    // Outliner header: Search filter, expand/collapse all, and show/hide all
    ui.horizontal(|ui| {
        let spacing = ui.spacing().item_spacing.x;
        let btn_w = 22.0;
        let num_buttons = if ed.piece_filter.is_empty() { 3.0 } else { 4.0 };
        let buttons_total_w = num_buttons * btn_w + num_buttons * spacing;
        let search_w = (ui.available_width() - buttons_total_w - 6.0).clamp(40.0, 140.0);
        let resp = ui
            .add(egui::TextEdit::singleline(&mut ed.piece_filter).hint_text("Filter pieces…").desired_width(search_w));
        tips::hover(resp, "Filter pieces by name");
        if !ed.piece_filter.is_empty() && tips::hover(ui.small_button("✕"), "Clear filter").clicked() {
            ed.piece_filter.clear();
        }
        if widgets::small_icon_button(ui, Icon::ExpandAll, "Expand all").clicked() {
            ed.folded_pieces.clear();
        }
        if widgets::small_icon_button(ui, Icon::CollapseAll, "Collapse all").clicked() {
            ed.folded_pieces.clear();
            let to_fold: Vec<u64> =
                ed.scene.pieces.iter().filter(|p| !ed.scene.children_of(p.id).is_empty()).map(|p| p.id).collect();
            ed.folded_pieces.extend(to_fold);
        }
        let all_vis = !ed.scene.pieces.is_empty() && ed.scene.pieces.iter().all(|p| p.visible);
        let vis_icon = if all_vis { Icon::Eye } else { Icon::EyeOff };
        let vis_tip = if all_vis { "Hide all pieces" } else { "Show all pieces" };
        if widgets::small_icon_button(ui, vis_icon, vis_tip).clicked() {
            let target_vis = !all_vis;
            ed.scene.end_solo();
            for p in &mut ed.scene.pieces {
                p.visible = target_vis;
            }
        }
    });

    let tree_rows = build_tree_rows(&ed.scene, &ed.folded_pieces, &ed.piece_filter);
    let nav_id = ui.scope_id().with(("piece row focus", ed.documents[ed.active_document].id));
    let focus = ui.data(|data| data.get_temp::<egui::Id>(nav_id));
    let keyboard_select = if let Some(id) = focus
        && ui.memory(|m| m.has_focus(id))
    {
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(id, egui::EventFilter { vertical_arrows: true, ..Default::default() })
        });
        let step = ui.input_mut(|input| {
            if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                -1
            } else if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                1
            } else {
                0
            }
        });
        tree_rows
            .iter()
            .position(|row| row.index == active)
            .and_then(|at| at.checked_add_signed(step))
            .filter(|_| step != 0)
            .and_then(|at| tree_rows.get(at))
            .map(|row| row.index)
    } else {
        None
    };
    select = select.or(keyboard_select);

    let total_triangles: usize = ed.scene.pieces.iter().map(|p| p.mesh.triangle_count()).sum();
    let filter_active = !ed.piece_filter.trim().is_empty();
    let count_text = if filter_active {
        format!("{}/{} pieces · {} tris", tree_rows.len(), total_pieces, fmt_count(total_triangles))
    } else {
        format!("{} pieces · {} tris", total_pieces, fmt_count(total_triangles))
    };
    ui.label(RichText::new(count_text).weak().small());
    ui.add_space(2.0);

    // Frame container for the scrollable pieces outliner
    let outliner_frame = egui::Frame::new()
        .fill(ui.visuals().extreme_bg_color.linear_multiply(0.35))
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(widgets::rounding(4.0))
        .inner_margin(egui::Margin::symmetric(2, 2));

    outliner_frame.show(ui, |ui| {
        egui::ScrollArea::vertical().max_height(ed.pieces_box_height).auto_shrink([false, true]).show(ui, |ui| {
            for row in &tree_rows {
                let i = row.index;
                let is_active = i == active;
                let is_picked = picked[i];
                let is_selected = is_active || is_picked;
                let (fill, stroke) = if is_active {
                    widgets::selected_look(ui.visuals(), 0.18)
                } else if is_picked {
                    // Picked with Ctrl/Cmd+click or Shift-click: clearly selected.
                    let accent = ui.visuals().selection.stroke.color;
                    (accent.linear_multiply(0.12), EStroke::new(1.0, accent.linear_multiply(0.8)))
                } else {
                    (Color32::TRANSPARENT, EStroke::NONE)
                };
                let stroke = if widgets::studio_style() || is_selected { stroke } else { EStroke::NONE };
                let mut row_dragged = false;
                let mut toggle_vis = false;
                let mut commit_rename = None;
                let doc = &mut ed.documents[ed.active_document];
                let p = &doc.scene.pieces[i];
                let piece_id = p.id;
                let piece_name = p.name.clone();
                let can_attach = p.can_attach_to_joint();
                let joint_label = p.parent_joint.and_then(|_| doc.scene.joint_parent_of(p.id)).and_then(|(parent, joint)| {
                    Some((parent.name.as_str(), parent.rig.as_ref()?.names().nth(joint)?))
                });
                let piece_triangles = p.mesh.triangle_count();
                let is_visible = p.visible;
                // Shown lighter (Lighter inactive pieces): a lower level for now.
                let light = doc.light.contains_key(&piece_id);

                // The row's own click (select, and the right-click menu) is
                // registered *under* the widgets in it, so the eye button,
                // the name (double-click to rename) and Alt+click get their
                // clicks. Sensing the frame after drawing it put the row on
                // top of them, and it swallowed every left click.
                let frame_resp = ui
                    .scope_builder(egui::UiBuilder::new().sense(egui::Sense::click()), |ui| {
                        egui::Frame::new()
                            .fill(fill)
                            .stroke(stroke)
                            .corner_radius(widgets::rounding(6.0))
                            .inner_margin(egui::Margin::symmetric(2, 1))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    // Vector hierarchy guide lines for indented rows
                                    if row.depth > 0 {
                                        let indent_step = 16.0;
                                        let indent_w = row.depth as f32 * indent_step;
                                        let (indent_rect, _) =
                                            ui.allocate_exact_size(egui::vec2(indent_w, 20.0), egui::Sense::hover());
                                        let painter = ui.painter();
                                        let line_color = ui.visuals().text_color().linear_multiply(0.22);
                                        let line_stroke = EStroke::new(1.0, line_color);

                                        for d in 0..row.depth {
                                            let x = (indent_rect.left() + d as f32 * indent_step + indent_step * 0.5)
                                                .round();
                                            let top_y = indent_rect.top() - 1.0;
                                            let bot_y = indent_rect.bottom() + 1.0;
                                            let mid_y = indent_rect.center().y.round();

                                            if d < row.depth - 1 {
                                                if row.ancestor_continues.get(d).copied().unwrap_or(false) {
                                                    painter.line_segment(
                                                        [egui::pos2(x, top_y), egui::pos2(x, bot_y)],
                                                        line_stroke,
                                                    );
                                                }
                                            } else {
                                                if row.is_last_child {
                                                    painter.line_segment(
                                                        [egui::pos2(x, top_y), egui::pos2(x, mid_y)],
                                                        line_stroke,
                                                    );
                                                } else {
                                                    painter.line_segment(
                                                        [egui::pos2(x, top_y), egui::pos2(x, bot_y)],
                                                        line_stroke,
                                                    );
                                                }
                                                painter.line_segment(
                                                    [egui::pos2(x, mid_y), egui::pos2(indent_rect.right(), mid_y)],
                                                    line_stroke,
                                                );
                                            }
                                        }
                                    }

                                    // Drag grip
                                    let grip = widgets::drag_handle(ui, plain::PIECE_DRAG);
                                    if grip.dragged() {
                                        grip.dnd_set_drag_payload(PieceDrag(i));
                                        row_dragged = true;
                                    }

                                    // Fold chevron
                                    if row.has_children {
                                        let tip = if row.is_folded { plain::PIECE_UNFOLD } else { plain::PIECE_FOLD };
                                        if widgets::fold_chevron(ui, !row.is_folded, tip).clicked() {
                                            toggle_fold = Some(piece_id);
                                        }
                                    } else {
                                        ui.allocate_space(egui::vec2(14.0, 18.0));
                                    }

                                    // Visibility toggle
                                    let (icon, tip) = if is_visible {
                                        (Icon::Eye, plain::PIECE_HIDE)
                                    } else {
                                        (Icon::EyeOff, plain::PIECE_SHOW)
                                    };
                                    if widgets::icon_button(ui, icon, false, true, tip).clicked() {
                                        if alt {
                                            isolate = Some(i);
                                        } else {
                                            toggle_vis = true;
                                        }
                                    }

                                    // Piece type icon
                                    let (piece_icon, icon_tip) = if p.is_armature() {
                                        (Icon::Transform, "Armature: select it, then pick joints in the viewport")
                                    } else if p.is_spheres() {
                                        (Icon::Sphere, "OxySpheres: click it, or Edit OxySpheres, to change the spheres or make a mesh")
                                    } else if !p.tubes.is_empty() {
                                        (Icon::Wireframe, "Tube piece")
                                    } else if p.cage.is_some() {
                                        (Icon::Wireframe, "Retopology cage")
                                    } else {
                                        (Icon::Cube, "Mesh piece")
                                    };
                                    let (icon_rect, icon_resp) =
                                        ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                                    let icon_color = if is_visible {
                                        ui.visuals().text_color().linear_multiply(0.65)
                                    } else {
                                        ui.visuals().text_color().linear_multiply(0.25)
                                    };
                                    widgets::paint_icon(ui.painter(), icon_rect, piece_icon, icon_color);
                                    tips::hover(icon_resp, icon_tip);

                                    // Name label / inline rename
                                    let is_renaming = doc.renaming_piece == Some(piece_id);
                                    if is_renaming {
                                        let edit_id = ui.make_persistent_id(("piece_rename", piece_id));
                                        let text_w = (ui.available_width() - 80.0).clamp(60.0, 160.0);
                                        let text_resp = tips::hover(
                                            ui.add(
                                                egui::TextEdit::singleline(&mut doc.rename_text)
                                                    .id(edit_id)
                                                    .desired_width(text_w),
                                            ),
                                            plain::PIECE_RENAME,
                                        );
                                        // Take focus once, with the whole name selected so
                                        // typing replaces it (#413). Asking again every frame
                                        // the name was unchanged kept the field focused
                                        // after a click elsewhere.
                                        let started = ui.make_persistent_id(("piece_rename_started", piece_id));
                                        if !ui.data(|d| d.get_temp::<bool>(started).unwrap_or(false)) {
                                            ui.data_mut(|d| d.insert_temp(started, true));
                                            text_resp.request_focus();
                                            let mut state =
                                                egui::TextEdit::load_state(ui.ctx(), edit_id).unwrap_or_default();
                                            state.cursor.set_char_range(Some(
                                                egui::text::CCursorRange::select_all_str(&doc.rename_text),
                                            ));
                                            state.store(ui.ctx(), edit_id);
                                        }
                                        if text_resp.lost_focus() || ui.input(|i_in| i_in.key_pressed(egui::Key::Enter))
                                        {
                                            let trimmed = doc.rename_text.trim();
                                            if !trimmed.is_empty() && trimmed != piece_name {
                                                commit_rename = Some(trimmed.to_string());
                                            }
                                            doc.renaming_piece = None;
                                            ui.data_mut(|d| d.remove::<bool>(started));
                                        } else if ui.input(|i_in| i_in.key_pressed(egui::Key::Escape)) {
                                            doc.renaming_piece = None;
                                            ui.data_mut(|d| d.remove::<bool>(started));
                                        }
                                    } else {
                                        let text_color = if is_active {
                                            ui.visuals().selection.stroke.color
                                        } else if is_picked {
                                            ui.visuals().selection.stroke.color.linear_multiply(0.9)
                                        } else if !is_visible {
                                            ui.visuals().text_color().linear_multiply(0.4)
                                        } else {
                                            ui.visuals().text_color()
                                        };
                                        let btn_w = (ui.available_width() - 65.0).max(60.0);
                                        let btn = ui.add_sized(
                                            egui::vec2(btn_w, 18.0),
                                            egui::Button::selectable(
                                                is_selected,
                                                RichText::new(match joint_label {
                                                    Some((_, joint)) => format!("{} · {joint}", p.name),
                                                    None => p.name.clone(),
                                                }).color(text_color),
                                            )
                                            .frame(false)
                                            .sense(egui::Sense::click_and_drag())
                                            .truncate(),
                                        );
                                        let btn = if let Some((armature, joint)) = joint_label {
                                            btn.on_hover_text(format!("{} → {armature} / {joint}", p.name))
                                        } else {
                                            tips::hover(btn, plain::PIECE_ACTIVATE)
                                        };
                                        if keyboard_select == Some(i) {
                                            btn.request_focus();
                                            btn.scroll_to_me(None);
                                            ui.data_mut(|data| data.insert_temp(nav_id, btn.id));
                                        } else if btn.clicked() && !shift && !command {
                                            btn.request_focus();
                                            ui.data_mut(|data| data.insert_temp(nav_id, btn.id));
                                        }

                                        if btn.dragged() && !shift && !command {
                                            btn.dnd_set_drag_payload(PieceDrag(i));
                                            row_dragged = true;
                                        } else if btn.double_clicked() {
                                            action_rename = Some((piece_id, p.name.clone()));
                                        } else if btn.clicked() {
                                            if shift {
                                                range_select = Some((i, command));
                                            } else if command {
                                                pick = Some(i);
                                            } else {
                                                select = Some(i);
                                            }
                                        }
                                    }

                                    // Multires level badge
                                    if let Some(mr) = p.multires.as_ref().filter(|m| m.level_count() > 1) {
                                        let text = format!("L{}", mr.active() + 1);
                                        let tip = format!("Multires level {} of {}", mr.active() + 1, mr.level_count());
                                        let badge = ui.label(
                                            RichText::new(text)
                                                .small()
                                                .strong()
                                                .color(ui.visuals().selection.stroke.color),
                                        );
                                        tips::hover(badge, &tip);
                                    }

                                    // Active mask dot indicator
                                    if p.mesh.mask.iter().any(|&w| w > 0.01) {
                                        let dot =
                                            ui.label(RichText::new("●").small().color(Color32::from_rgb(230, 160, 50)));
                                        tips::hover(dot, "Has active mask");
                                    }

                                    // Copied instancer badge
                                    if sources.contains(&piece_id) {
                                        tips::hover(
                                            ui.label(RichText::new("copied").weak().small()),
                                            plain::PIECE_COPIED,
                                        );
                                    }

                                    // Picked badge
                                    if is_picked {
                                        tips::hover(
                                            ui.label(
                                                RichText::new("picked")
                                                    .weak()
                                                    .small()
                                                    .color(ui.visuals().selection.stroke.color),
                                            ),
                                            plain::GIZMO_PIECES,
                                        );
                                    }

                                    // Right-aligned triangle count and child counter
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        let shown = if light {
                                            format!("~{}", fmt_count(piece_triangles))
                                        } else {
                                            fmt_count(piece_triangles)
                                        };
                                        let tri_lbl = ui.label(RichText::new(shown).monospace().weak().small());
                                        let vert_count = fmt_count(p.mesh.vertex_count());
                                        let tri_count = fmt_count(piece_triangles);
                                        let note = if light {
                                            "\nShown lighter while you work on another piece; pick it to see its full level."
                                        } else {
                                            ""
                                        };
                                        tri_lbl.on_hover_text(format!("{tri_count} triangles\n{vert_count} vertices{note}"));

                                        if row.is_folded && row.child_count > 0 {
                                            ui.label(RichText::new(format!("+{}", row.child_count)).weak().small());
                                        }
                                    });
                                });
                            });
                    })
                    .response;

                if toggle_vis {
                    let visible = !ed.scene.pieces[i].visible;
                    ed.scene.end_solo();
                    ed.scene.pieces[i].visible = visible;
                }
                if let Some(new_name) = commit_rename {
                    ed.scene.pieces[i].name = new_name;
                }

                if frame_resp.clicked() && pick.is_none() && select.is_none() && range_select.is_none() {
                    if shift {
                        range_select = Some((i, command));
                    } else if command {
                        pick = Some(i);
                    } else {
                        select = Some(i);
                        frame_resp.request_focus();
                        ui.data_mut(|data| data.insert_temp(nav_id, frame_resp.id));
                    }
                }

                // Active row leading accent stripe
                if is_active {
                    let accent_color = ui.visuals().selection.stroke.color;
                    let stripe_rect = egui::Rect::from_min_max(
                        egui::pos2(frame_resp.rect.left(), frame_resp.rect.top() + 1.0),
                        egui::pos2(frame_resp.rect.left() + 3.0, frame_resp.rect.bottom() - 1.0),
                    );
                    ui.painter().rect_filled(stripe_rect, widgets::rounding(1.5), accent_color);
                }

                // Right-click context menu
                let has_children = row.has_children;
                let is_folded = row.is_folded;
                frame_resp.container_context_menu(|ui| {
                    ui.set_min_width(150.0);
                    if ui.button("Rename").clicked() {
                        action_rename = Some((piece_id, piece_name.clone()));
                        ui.close();
                    }
                    if ui.button("Focus (F)").clicked() {
                        action_focus = Some(i);
                        ui.close();
                    }
                    ui.separator();
                    let vis_label = if is_visible { "Hide" } else { "Show" };
                    if ui.button(vis_label).clicked() {
                        action_toggle_vis = Some(i);
                        ui.close();
                    }
                    if ui.button("Solo (Isolate)").clicked() {
                        action_isolate = Some(i);
                        ui.close();
                    }
                    if ui.button("Hide other pieces").clicked() {
                        action_hide_others = Some(i);
                        ui.close();
                    }
                    if ui.button("Show all pieces").clicked() {
                        action_show_all = true;
                        ui.close();
                    }
                    ui.separator();
                    let context_ids =
                        if is_selected && selected_ids.len() > 1 { selected_ids.clone() } else { vec![piece_id] };
                    let parented_count = context_ids.iter().filter(|&id| ed.scene.parent_of(*id).is_some()).count();
                    if parented_count > 0 {
                        let unparent_lbl = if context_ids.len() > 1 {
                            format!("Unparent ({parented_count})")
                        } else {
                            "Unparent".to_string()
                        };
                        if ui.button(unparent_lbl).clicked() {
                            action_unparent = Some(context_ids.clone());
                            ui.close();
                        }
                    }
                    if context_ids.len() == 1
                        && can_attach
                        && ed.scene.pieces.iter().any(|p| p.is_armature() && ed.scene.can_parent(piece_id, p.id))
                        && ui.button("Joint attachment…").clicked()
                    {
                        action_joint_attachment = Some(i);
                        ui.close();
                    }
                    let can_have_parent = ed.scene.pieces.iter().any(|other| {
                        !context_ids.contains(&other.id)
                            && context_ids.iter().any(|&cid| ed.scene.can_parent(cid, other.id))
                    });
                    if can_have_parent {
                        let menu_lbl = if context_ids.len() > 1 {
                            format!("Parent {} pieces to…", context_ids.len())
                        } else {
                            "Parent to…".to_string()
                        };
                        ui.menu_button(menu_lbl, |ui| {
                            for other in &ed.scene.pieces {
                                if !context_ids.contains(&other.id)
                                    && context_ids.iter().any(|&cid| ed.scene.can_parent(cid, other.id))
                                {
                                    let is_current =
                                        context_ids.iter().all(|&cid| ed.scene.parent_of(cid) == Some(other.id));
                                    if ui.selectable_label(is_current, &other.name).clicked() {
                                        action_parent_to = Some((context_ids.clone(), other.id));
                                        ui.close();
                                    }
                                }
                            }
                        });
                    }
                    if has_children {
                        let fold_text = if is_folded { "Unfold children" } else { "Fold children" };
                        if ui.button(fold_text).clicked() {
                            action_toggle_fold = Some(piece_id);
                            ui.close();
                        }
                    }
                    // Hierarchy and multi-piece commands (#414).
                    ui.separator();
                    let several = is_selected && selected_ids.len() > 1;
                    let mut tree_item = |ui: &mut Ui, label: &str, tip: &str, act: TreeAction| {
                        if ui.button(label).on_hover_text(tip).clicked() {
                            action_tree = Some((i, act));
                            ui.close();
                        }
                    };
                    if has_children {
                        tree_item(ui, "Select hierarchy", plain::SELECT_HIERARCHY, TreeAction::Select);
                        tree_item(ui, "Join hierarchy", plain::JOIN_HIERARCHY, TreeAction::Join);
                        tree_item(ui, "Merge + remesh hierarchy", plain::MERGE_HIERARCHY, TreeAction::Merge);
                    }
                    if several {
                        tree_item(ui, "Join picked", plain::JOIN_PICKED_MENU, TreeAction::JoinPicked);
                        tree_item(ui, "Merge + remesh picked", plain::MERGE_PICKED, TreeAction::MergePicked);
                    }
                    tree_item(ui, "Split into loose parts", plain::SPLIT_LOOSE_MENU, TreeAction::SplitLoose);
                    tree_item(ui, "Split by face groups", plain::SPLIT_GROUPS_MENU, TreeAction::SplitGroups);
                    ui.separator();
                    if ui.button("Copy").clicked() {
                        if !ed.is_piece_selected(piece_id) {
                            ed.scene.set_active(i);
                            ed.piece_pick.clear();
                        }
                        ed.copy_pieces();
                        ui.close();
                    }
                    if ui.add_enabled(!ed.piece_clipboard.is_empty(), egui::Button::new("Paste")).clicked() {
                        ed.paste_pieces();
                        ui.close();
                    }
                    if ui.button("Duplicate").clicked() {
                        action_duplicate = Some(i);
                        ui.close();
                    }
                    if total_pieces > 1 && ui.button("Delete").clicked() {
                        action_delete = Some(i);
                        ui.close();
                    }
                });

                if row_dragged {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                }
                if let Some(act) = handle_piece_drop(ui, &frame_resp, i, &ed.scene, &selected_ids) {
                    drop_action = Some(act);
                }
            }

            if tree_rows.is_empty() && total_pieces > 0 {
                ui.label(RichText::new("No matching pieces found.").weak().small());
            }

            // Drop zone at bottom to unparent and place at end
            if !ed.scene.pieces.is_empty() {
                let (bottom_rect, bottom_resp) =
                    ui.allocate_exact_size(egui::vec2(ui.available_width(), 16.0), egui::Sense::hover());
                if bottom_resp.contains_pointer() && bottom_resp.dnd_hover_payload::<PieceDrag>().is_some() {
                    let p = ui.painter();
                    let stroke = EStroke::new(2.5, ui.visuals().selection.stroke.color);
                    p.hline(bottom_rect.x_range(), bottom_rect.center().y, stroke);
                }
                if bottom_resp.contains_pointer()
                    && ui.input(|i| i.pointer.any_released())
                    && let Some(from) = bottom_resp.dnd_release_payload::<PieceDrag>()
                {
                    let from = from.0;
                    if from < ed.scene.pieces.len() {
                        let child_id = ed.scene.pieces[from].id;
                        let ids_to_unparent =
                            if selected_ids.contains(&child_id) { selected_ids.clone() } else { vec![child_id] };
                        ed.unparent_pieces(&ids_to_unparent);
                    }
                }
            }
        });
    });

    // Draggable separator line at bottom to adjust visible height of the pieces box
    let sep_height = 8.0;
    let (sep_rect, sep_resp) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), sep_height), egui::Sense::click_and_drag());
    let is_sep_active = sep_resp.hovered() || sep_resp.dragged();
    if is_sep_active {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    if sep_resp.dragged() {
        ed.pieces_box_height = (ed.pieces_box_height + sep_resp.drag_delta().y).clamp(100.0, 700.0);
    }
    if sep_resp.double_clicked() {
        ed.pieces_box_height = 240.0;
    }
    tips::hover(sep_resp, "Drag to resize pieces list · Double-click to reset");

    let p = ui.painter();
    let line_y = sep_rect.center().y.round();
    let line_color = if is_sep_active {
        ui.visuals().selection.stroke.color
    } else {
        ui.visuals().widgets.noninteractive.bg_stroke.color
    };
    p.hline(sep_rect.x_range(), line_y, EStroke::new(1.0, line_color));

    let grip_rect = egui::Rect::from_center_size(sep_rect.center(), egui::vec2(26.0, 3.5));
    let grip_color = if is_sep_active {
        ui.visuals().selection.stroke.color
    } else {
        ui.visuals().text_color().linear_multiply(0.25)
    };
    p.rect_filled(grip_rect, widgets::rounding(1.5), grip_color);

    if let Some(act) = drop_action {
        match act {
            PieceDropAction::Parent { child_ids, parent_id } => {
                ed.place_pieces_as_children(&child_ids, parent_id);
            }
            PieceDropAction::Insert { piece_id, new_parent, target_id, is_after } => {
                ed.place_piece_relative(piece_id, new_parent, target_id, is_after);
            }
        }
    }
    if let Some((id, name)) = action_rename {
        ed.renaming_piece = Some(id);
        ed.rename_text = name;
    }
    if let Some(i) = action_focus {
        ed.scene.set_active(i);
        ed.frame_active();
    }
    if let Some((i, act)) = action_tree.filter(|_| !busy_job(ed)) {
        match act {
            TreeAction::Select => ed.select_hierarchy(i),
            TreeAction::Join => ed.join_hierarchy(i),
            TreeAction::Merge => ed.merge_hierarchy(i),
            TreeAction::JoinPicked => ed.join_picked(),
            TreeAction::MergePicked => ed.merge_picked(),
            TreeAction::SplitLoose | TreeAction::SplitGroups => {
                ed.scene.set_active(i);
                ed.piece_pick.clear();
                ed.split_active(act == TreeAction::SplitLoose);
            }
        }
    }
    if let Some(i) = action_toggle_vis {
        let visible = !ed.scene.pieces[i].visible;
        ed.scene.end_solo();
        ed.scene.pieces[i].visible = visible;
    }
    if let Some(i) = action_isolate.or(isolate) {
        ed.isolate_piece(i);
    }
    if let Some(i) = action_hide_others {
        ed.scene.end_solo();
        for (idx, p) in ed.scene.pieces.iter_mut().enumerate() {
            p.visible = idx == i;
        }
    }
    if action_show_all {
        ed.scene.end_solo();
        for p in &mut ed.scene.pieces {
            p.visible = true;
        }
    }
    if let Some(ids) = action_unparent {
        ed.unparent_pieces(&ids);
    }
    if let Some(i) = action_joint_attachment {
        ed.scene.set_active(i);
        ed.open_pose_rig();
    }
    if let Some((child_ids, parent_id)) = action_parent_to {
        ed.place_pieces_as_children(&child_ids, parent_id);
    }
    if let Some(id) = action_toggle_fold.or(toggle_fold) {
        if ed.folded_pieces.contains(&id) {
            ed.folded_pieces.remove(&id);
        } else {
            ed.folded_pieces.insert(id);
        }
    }
    if let Some(i) = action_duplicate {
        ed.scene.set_active(i);
        ed.duplicate_active(None);
    }
    if let Some(i) = action_delete {
        ed.scene.set_active(i);
        ed.delete_active();
    }
    if let Some(i) = pick {
        ed.toggle_piece_pick(i);
        if let Some(p) = ed.scene.pieces.get(i) {
            ed.piece_select_anchor = Some(p.id);
        }
    }
    if let Some(i) = select {
        ed.scene.set_active(i);
        ed.piece_pick.clear();
        let active_id = ed.scene.pieces[i].id;
        ed.piece_select_anchor = Some(active_id);
        for anc in ed.scene.ancestors_of(active_id) {
            ed.folded_pieces.remove(&anc);
        }
    }
    if let Some((target_idx, extend)) = range_select {
        let visible_order: Vec<usize> = tree_rows.iter().map(|r| r.index).collect();
        ed.select_piece_range(target_idx, &visible_order, extend);
    }
    if ed.scene.pieces.is_empty() {
        ui.label(RichText::new("No pieces yet. + Add, Insert Primitive or Import starts one.").weak().small());
    }
    ui.horizontal_wrapped(|ui| {
        tips::menu(ui, "+ Add", plain::ADD, |ui| {
            for (label, which, cmd) in [
                ("Sphere", "sphere", Cmd::AddSphere),
                ("Cube", "cube", Cmd::AddCube),
                ("Plane", "plane", Cmd::AddPlane),
                ("Cylinder", "cylinder", Cmd::AddCylinder),
                ("Cone", "cone", Cmd::AddCone),
                ("Torus", "torus", Cmd::AddTorus),
                ("Disc", "disc", Cmd::AddDisc),
            ] {
                if tips::button(ui, label, cmd).clicked() {
                    ed.open_primitive(which);
                }
            }
            for (label, which, cmd) in [
                ("Human (female)", "human_female", Cmd::AddHumanFemale),
                ("Human (male)", "human_male", Cmd::AddHumanMale),
            ] {
                if tips::button(ui, label, cmd).clicked() {
                    ed.add_primitive(which);
                }
            }
            if tips::button(ui, "Tube (draw)…", Cmd::AddTube).clicked() {
                ed.start_tube();
            }
            if tips::button(ui, "OxySpheres…", Cmd::AddSpheres).clicked() {
                ed.start_spheres();
            }
            if tips::button(ui, "Text…", Cmd::AddText).clicked() {
                crate::svg_ui::start_text(ed);
            }
            add_gnm_button(ui, ed);
            if tips::button(ui, "SVG…", Cmd::AddSvg).clicked() {
                ed.request_import_svg = true;
            }
            if tips::button(ui, "SDF model…", Cmd::NewSdfModel).clicked() {
                crate::sdf_ui::open_new(ed);
            }
        });
        edit_gnm_button(ui, ed);
        if tips::button_on(ui, ed.can_edit_tube(), "Edit tube…", Cmd::EditTube).clicked() {
            ed.edit_tube();
        }
        if tips::button_on(ui, ed.can_edit_spheres(), "Edit OxySpheres…", Cmd::EditSpheres).clicked() {
            ed.edit_spheres();
        }
        if tips::button_on(ui, !ed.scene.pieces.is_empty(), "Duplicate", Cmd::Duplicate).clicked() {
            ed.duplicate_active(None);
        }
        if tips::button_on(ui, ed.scene.pieces.len() > 1, "Delete", Cmd::DeletePiece).clicked() {
            ed.delete_active();
        }
        let any_parented = ed.scene.try_active().and_then(|p| p.parent).is_some()
            || ed.piece_pick.iter().any(|&id| ed.scene.parent_of(id).is_some());
        if tips::button_on(ui, any_parented, "Unparent", Cmd::Unparent).clicked() {
            ed.unparent_active();
        }
        let has_pick = !ed.piece_pick.is_empty();
        if has_pick {
            let n = ed.gizmo_pieces().len();
            let label = format!("Join picked ({n})");
            if tips::button_on(ui, !busy, &label, Cmd::JoinPicked).clicked() {
                ed.join_picked();
            }
        } else if tips::button_on(ui, !busy && ed.scene.pieces.len() > 1, "Join", Cmd::Join).clicked() {
            ed.join_visible();
        }
        let below = active + 1 < ed.scene.pieces.len();
        if tips::button_on(ui, !busy && below, "Merge down", Cmd::MergeDown).clicked() {
            ed.merge_down();
        }
        if tips::button_on(ui, !busy && ed.scene.pieces.len() > 1, "Merge + remesh", Cmd::Merge).clicked() {
            ed.merge_visible();
        }
    });
    boolean_row(ui, ed, busy);
}

/// Booleans in the Pieces panel: the piece to combine with, and what to
/// do with it. The active piece is the one that changes.
fn boolean_row(ui: &mut Ui, ed: &mut Editor, busy: bool) {
    let Some(active) = ed.scene.try_active().map(|p| p.id) else { return };
    let others: Vec<(u64, String)> =
        ed.scene.pieces.iter().filter(|p| p.id != active).map(|p| (p.id, p.name.clone())).collect();
    if others.is_empty() {
        return;
    }
    // The piece picked last, while it's still there; otherwise the first other one.
    let with = ed.boolean_with.filter(|id| others.iter().any(|(o, _)| o == id)).unwrap_or(others[0].0);
    ed.boolean_with = Some(with);
    let name = others.iter().find(|(id, _)| *id == with).map_or(String::new(), |(_, n)| n.clone());
    ui.horizontal_wrapped(|ui| {
        tips::hover(ui.label("Boolean"), plain::BOOLEAN_MENU);
        egui::ComboBox::from_id_salt("boolean_with")
            .selected_text(format!("with {name}"))
            .show_ui(ui, |ui| {
                for (id, n) in &others {
                    if ui.selectable_label(*id == with, n).clicked() {
                        ed.boolean_with = Some(*id);
                    }
                }
            })
            .response
            .on_hover_text(plain::BOOLEAN_PICK);
        for (label, tip, op) in [
            ("Subtract", plain::BOOLEAN_SUBTRACT, oxy_topo::BooleanOp::Difference),
            ("Add", plain::BOOLEAN_UNION, oxy_topo::BooleanOp::Union),
            ("Overlap", plain::BOOLEAN_INTERSECT, oxy_topo::BooleanOp::Intersection),
        ] {
            if tips::hover(ui.add_enabled(!busy, egui::Button::new(label)), tip).clicked() {
                ed.boolean_operation(with, op);
            }
        }
    });
    ui.horizontal(|ui| {
        tips::hover(ui.label("Seam blend"), plain::BOOLEAN_BLEND);
        tips::hover(
            ui.add(crate::widgets::Bar(
                egui::Slider::new(&mut ed.boolean_blend, 0.0..=crate::settings::MAX_BOOLEAN_BLEND)
                    .step_by(0.25)
                    .suffix(" voxels"),
            )),
            plain::BOOLEAN_BLEND,
        );
    });
}

/// Brush presets: starter presets and the user's library; save, share, import.
fn presets_popup(ui: &mut Ui, ed: &mut Editor) {
    let ctx = ui.ctx().clone();
    let starters = oxy_sculpt::preset::starter_presets();
    let mut apply = None;
    let mut delete = None;
    let mut copy = None;
    let mut fav_toggle = None;
    let mut rename: Option<(String, String)> = None;
    let mut duplicate: Option<(String, String)> = None;
    let rename_id = egui::Id::unique("preset_rename_field");
    let dup_id = egui::Id::unique("preset_dup_field");
    let mut rename_buf: String = ui.data_mut(|d| d.get_temp(rename_id)).unwrap_or_default();
    let mut dup_buf: String = ui.data_mut(|d| d.get_temp(dup_id)).unwrap_or_default();
    let actions_id = egui::Id::unique("preset_actions");
    let mut actions: Option<(bool, String)> = ui.data(|d| d.get_temp(actions_id).unwrap_or_default());
    let row = |ui: &mut Ui,
               p: &oxy_sculpt::BrushPreset,
               user: bool,
               apply: &mut Option<oxy_sculpt::BrushPreset>,
               delete: &mut Option<String>,
               copy: &mut Option<String>,
               fav_toggle: &mut Option<String>,
               rename: &mut Option<(String, String)>,
               duplicate: &mut Option<(String, String)>,
               rename_buf: &mut String,
               dup_buf: &mut String,
               actions: &mut Option<(bool, String)>,
               ed: &mut Editor| {
        let key = (user, p.name.clone());
        let shown = actions.as_ref() == Some(&key);
        let starred = ed.is_favorite_preset(&p.name);
        ui.horizontal(|ui| {
            let t = widgets::brush_texture(&ctx, p.kind);
            ui.add(egui::Image::new((t.id(), egui::vec2(24.0, 24.0))));
            let label = if starred { format!("★ {}", p.name) } else { p.name.clone() };
            let tip = tips::preset_tip(p.kind.label(), p.radius_pt, p.strength, p.alpha.as_deref());
            let tip = if p.vdm.is_some() { format!("{tip}\nIncludes VDM map") } else { tip };
            let r = tips::hover(ui.add(egui::Button::selectable(false, label)), tip);
            if r.clicked() {
                *apply = Some(p.clone());
                *actions = None;
            }
            let more = ui.button("…").on_hover_text(format!("Actions for {}", p.name));
            if r.secondary_clicked() || more.clicked() {
                *actions = (!shown).then_some(key.clone());
            }
        });
        // An independent context popup replaces the library popup in
        // egui's popup memory. Keep the row's actions within the library.
        if actions.as_ref() == Some(&key) {
            ui.indent(("preset_actions", user, &p.name), |ui| {
                let star = if starred { "Remove from Favorites" } else { "Add to Favorites" };
                if tips::hover(ui.button(star), plain::FAVORITE_PRESET).clicked() {
                    *fav_toggle = Some(p.name.clone());
                    *actions = None;
                }
                if p.vdm.is_none() && tips::hover(ui.button("Copy brush code"), plain::PRESET_COPY).clicked() {
                    *copy = Some(p.to_code());
                    *actions = None;
                }
                if tips::hover(ui.button("Export to a file…"), plain::PRESET_EXPORT).clicked() {
                    ed.request_export_preset = Some(p.clone());
                    *actions = None;
                }
                if user {
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(rename_buf).hint_text("New name").desired_width(120.0));
                        if tips::hover(
                            ui.add_enabled(!rename_buf.trim().is_empty(), egui::Button::new("Rename")),
                            plain::PRESET_RENAME,
                        )
                        .clicked()
                        {
                            *rename = Some((p.name.clone(), rename_buf.clone()));
                            *actions = None;
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(dup_buf).hint_text("Copy as…").desired_width(120.0));
                        if tips::hover(
                            ui.add_enabled(!dup_buf.trim().is_empty(), egui::Button::new("Duplicate")),
                            plain::PRESET_DUPLICATE,
                        )
                        .clicked()
                        {
                            *duplicate = Some((p.name.clone(), dup_buf.clone()));
                            *actions = None;
                        }
                    });
                    if tips::hover(ui.button("Delete"), plain::PRESET_DELETE).clicked() {
                        *delete = Some(p.name.clone());
                        *actions = None;
                    }
                }
            });
        }
    };
    ui.label(RichText::new("Starter presets").strong());
    for p in &starters {
        row(
            ui,
            p,
            false,
            &mut apply,
            &mut delete,
            &mut copy,
            &mut fav_toggle,
            &mut rename,
            &mut duplicate,
            &mut rename_buf,
            &mut dup_buf,
            &mut actions,
            ed,
        );
    }
    ui.separator();
    ui.label(RichText::new("My presets").strong());
    if ed.presets.is_empty() {
        ui.label(RichText::new("None yet: save the current brush below.").weak().small());
    }
    let mut mine = ed.presets.clone();
    mine.sort_by(|a, b| {
        let af = ed.is_favorite_preset(&a.name);
        let bf = ed.is_favorite_preset(&b.name);
        bf.cmp(&af).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
        for p in &mine {
            row(
                ui,
                p,
                true,
                &mut apply,
                &mut delete,
                &mut copy,
                &mut fav_toggle,
                &mut rename,
                &mut duplicate,
                &mut rename_buf,
                &mut dup_buf,
                &mut actions,
                ed,
            );
        }
    });
    ui.label(
        RichText::new("Click to use. Right-click to favorite, rename, duplicate, copy, export or delete.")
            .weak()
            .small(),
    );
    ui.separator();
    let name_id = egui::Id::unique("preset_name_field");
    let code_id = egui::Id::unique("preset_code_field");
    let mut name: String = ui.data_mut(|d| d.get_temp(name_id)).unwrap_or_default();
    let mut code: String = ui.data_mut(|d| d.get_temp(code_id)).unwrap_or_default();
    ui.horizontal(|ui| {
        tips::hover(
            ui.add(egui::TextEdit::singleline(&mut name).hint_text("Preset name").desired_width(150.0)),
            plain::PRESET_NAME,
        );
        if tips::hover(
            ui.add_enabled(!name.trim().is_empty(), egui::Button::new("Save current brush")),
            plain::PRESET_SAVE,
        )
        .clicked()
        {
            ed.save_preset(&name);
            name.clear();
        }
    });
    ui.horizontal(|ui| {
        tips::hover(
            ui.add(
                egui::TextEdit::singleline(&mut code).hint_text("Paste a brush code (oxyb1:…)").desired_width(150.0),
            ),
            plain::PRESET_CODE,
        );
        if tips::hover(ui.add_enabled(!code.trim().is_empty(), egui::Button::new("Add")), plain::PRESET_ADD).clicked()
            && ed.paste_preset_code(&code)
        {
            code.clear();
        }
    });
    ui.horizontal(|ui| {
        if tips::hover(ui.button("Import file…"), plain::PRESET_IMPORT).clicked() {
            ed.request_import_preset = true;
        }
        if tips::hover(ui.button("Copy current as code"), plain::PRESET_COPY).clicked() {
            copy = Some(ed.capture_preset(ed.brush_kind.label()).to_code());
        }
    });
    ui.data_mut(|d| {
        d.insert_temp(name_id, name);
        d.insert_temp(code_id, code);
        d.insert_temp(rename_id, rename_buf);
        d.insert_temp(dup_id, dup_buf);
        d.insert_temp(actions_id, actions);
    });
    if let Some(p) = apply {
        ed.apply_preset(&p);
    }
    if let Some(n) = delete {
        ed.delete_preset(&n);
    }
    if let Some(n) = fav_toggle {
        ed.toggle_favorite_preset(&n);
    }
    if let Some((old, new)) = rename {
        ed.rename_preset(&old, &new);
    }
    if let Some((src, new)) = duplicate {
        ed.duplicate_preset(&src, &new);
    }
    if let Some(c) = copy {
        ctx.copy_text(c);
        ed.status = "Brush code copied: paste it anywhere to share this brush".into();
    }
}

fn brush_section(ui: &mut Ui, ed: &mut Editor) {
    ui.horizontal_wrapped(|ui| {
        let r = tips::hover(ui.button("Presets…"), plain::PRESETS);
        if egui::Popup::from_toggle_button_response(&r)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| presets_popup(ui, ed))
            .is_none()
        {
            ui.data_mut(|d| d.remove::<Option<(bool, String)>>(egui::Id::unique("preset_actions")));
        }
        ui.menu_button("Reset", |ui| {
            if tips::button(ui, Cmd::ResetCurrentBrush.label(), Cmd::ResetCurrentBrush).clicked() {
                ed.reset_current_brush();
                ui.close();
            }
            if tips::button(ui, Cmd::ResetAllBrushes.label(), Cmd::ResetAllBrushes).clicked() {
                ed.confirm_reset_brushes = true;
                ui.close();
            }
        });
    });
    ui.label(RichText::new(widgets::brush_description(ed.brush_kind)).weak().small());
    ui.add_space(2.0);
    // Always-on essentials; the rest sits under Brush options.
    egui::Grid::new("brush").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
        ui.label("Radius");
        let suffix = if ed.radius_on_model { " u" } else { " pt" };
        tips::hover(ui.add(crate::widgets::Bar(size_slider(ed).suffix(suffix))), Cmd::Radius.tip());
        ui.end_row();
        ui.label("Size");
        ui.horizontal_wrapped(|ui| {
            let mut on_model = ed.radius_on_model;
            tips::hover(ui.selectable_value(&mut on_model, false, "On screen"), plain::SIZE_ON_SCREEN);
            tips::hover(ui.selectable_value(&mut on_model, true, "On the model"), plain::SIZE_ON_MODEL);
            if on_model != ed.radius_on_model {
                ed.set_radius_on_model(on_model);
            }
        });
        ui.end_row();
        // Paint Groups paints whole faces: strength and the dab settings don't apply.
        if ed.brush_kind != BrushKind::PaintGroups {
            let shift_smooth = ed.brush_roles().shift;
            let k = if shift_smooth { BrushKind::Smooth } else { ed.brush_kind };
            let strength_label = if shift_smooth { "Shift smooth" } else { "Strength" };
            ui.label(strength_label);
            tips::hover(
                ui.add(crate::widgets::Bar(strength_slider(ed, k))),
                if shift_smooth { "Smoothing intensity when holding Shift".to_string() } else { Cmd::Strength.tip() },
            );
            ui.end_row();
            ui.label("Falloff");
            tips::hover(
                egui::ComboBox::from_id_salt("falloff")
                    .selected_text(ed.falloff.label())
                    .show_ui(ui, |ui| {
                        for f in Falloff::ALL {
                            tips::hover(ui.selectable_value(&mut ed.falloff, f, f.label()), tips::falloff_tip(f));
                        }
                    })
                    .response,
                plain::FALLOFF,
            );
            ui.end_row();
        }
        if ed.brush_kind.uses_gravity() {
            ui.label("Gravity");
            let k = ed.brush_kind;
            tips::hover(
                ui.add(crate::widgets::Bar(egui::Slider::new(ed.gravity_mut(k), 0.0..=1.0).max_decimals(2))),
                plain::GRAVITY,
            );
            ui.end_row();
        }
        if ed.brush_kind == BrushKind::Smooth {
            use oxy_sculpt::SmoothMode;

            ui.label("Smooth mode");
            let current = ed.smooth_mode(BrushKind::Smooth);
            let mut selected = current;
            egui::ComboBox::from_id_salt("smooth_mode").selected_text(current.label()).show_ui(ui, |ui| {
                for mode in SmoothMode::ALL {
                    let help = match mode {
                        SmoothMode::Standard => "Average nearby vertices. Strength above 1 adds smoothing passes.",
                        SmoothMode::Surface => "Reduce surface bumps with less shrinkage of larger forms.",
                    };
                    tips::hover(ui.selectable_value(&mut selected, mode, mode.label()), help);
                }
            });
            if selected != current {
                ed.set_smooth_mode(selected);
            }
            ui.end_row();
        }
        if ed.brush_kind == BrushKind::KelvinGrab {
            ui.label("Grab mode");
            let current = ed.kelvin_grab_mode(BrushKind::KelvinGrab);
            let mut selected = current;
            egui::ComboBox::from_id_salt("kelvin_grab_mode").selected_text(current.label()).show_ui(ui, |ui| {
                for mode in KelvinGrabMode::ALL {
                    let help = match mode {
                        KelvinGrabMode::Adaptive => {
                            "Localizes short pulls and broadens the response as the drag grows."
                        }
                        KelvinGrabMode::SingleScale => "Moves the broadest area around the contact.",
                        KelvinGrabMode::BiScale => "Keeps more of the surrounding surface in place.",
                        KelvinGrabMode::TriScale => "Concentrates the pull closest to the contact.",
                    };
                    tips::hover(ui.selectable_value(&mut selected, mode, mode.label()), help);
                }
            });
            if selected != current {
                ed.set_kelvin_grab_mode(selected);
            }
            ui.end_row();
        }
        if ed.brush_kind == BrushKind::Grab {
            ui.label("Grab through");
            tips::check_plain(ui, &mut ed.grab_through, "Whole depth", plain::GRAB_THROUGH);
            ui.end_row();
        }
        if ed.brush_kind == BrushKind::CurveMove {
            ui.label("Curve");
            tips::check_plain(ui, &mut ed.curve_move_centred, "Through the middle", plain::MOVE_CENTRED);
            ui.end_row();
        }
        if ed.brush_kind == BrushKind::Noise {
            ui.label("Noise scale");
            tips::hover(ui.add(crate::widgets::Bar(egui::Slider::new(&mut ed.noise_scale, 0.5..=12.0))), plain::NOISE);
            ui.end_row();
        }
        if matches!(ed.brush_kind, BrushKind::Crease | BrushKind::SharpCrease) {
            ui.label("Pinch");
            tips::hover(
                ui.add(crate::widgets::Bar(egui::Slider::new(&mut ed.crease_pinch, 0.0..=1.0).max_decimals(2))),
                plain::CREASE_PINCH,
            );
            ui.end_row();
        }
        if ed.brush_kind == BrushKind::InsertPrimitive {
            ui.label("Primitive");
            egui::ComboBox::from_id_salt("properties_insert_shape").selected_text(ed.insert_shape.label()).show_ui(
                ui,
                |ui| {
                    for s in oxy_sculpt::InsertShape::ALL {
                        ui.selectable_value(&mut ed.insert_shape, s, s.label());
                    }
                },
            );
            ui.end_row();
            crate::widgets::preview_tint_checkbox(ui, &mut ed.modeling_preview_tint);
            ui.end_row();
        }
    });
    // Stay closed by default — Accumulate is on for clay brushes, so tying
    // open-state to that would leave Advanced expanded every session.
    egui::CollapsingHeader::new("Brush options").id_salt("brush_options").default_open(false).show(ui, |ui| {
            if ed.brush_kind != BrushKind::PaintGroups {
                egui::Grid::new("brush_advanced").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                    ui.label("Focal shift");
                    tips::hover(
                        ui.add(crate::widgets::Bar(egui::Slider::new(&mut ed.focal_shift, -1.0..=1.0).max_decimals(2))),
                        plain::FOCAL_SHIFT,
                    );
                    ui.end_row();
                    ui.label("Spacing");
                    tips::hover(
                        ui.add(crate::widgets::Bar(egui::Slider::new(&mut ed.spacing, 0.02..=1.0).max_decimals(2))),
                        plain::SPACING,
                    );
                    ui.end_row();
                    ui.label("Auto smooth");
                    tips::hover(
                        ui.add(crate::widgets::Bar(egui::Slider::new(&mut ed.auto_smooth, 0.0..=1.0).max_decimals(2))),
                        plain::AUTO_SMOOTH,
                    );
                    ui.end_row();
                });
            }
            if ed.brush_kind.supports_accumulate() {
                let mut accumulate = ed.brush_accumulates(ed.brush_kind);
                if ui
                    .checkbox(&mut accumulate, "Accumulate")
                    .on_hover_text(
                        "Let overlapping dabs build on each other. Turn off to limit each point to the strongest dab in this stroke.",
                    )
                    .changed()
                {
                    ed.set_brush_accumulate(accumulate);
                }
            }
            if ed.brush_kind.supports_also_paint() {
                let mut also = ed.brush_also_paints(ed.brush_kind);
                if ui
                    .checkbox(&mut also, "Also paint")
                    .on_hover_text(
                        "Lay the Paint color under each dab while you sculpt. Same falloff as the brush; Alt still carves (use the Paint brush to erase color). Color shows in the viewport automatically.",
                    )
                    .changed()
                {
                    ed.set_brush_also_paint(also);
                }
                if also {
                    let mut rgb = ed.brush_rgb_strength(ed.brush_kind);
                    ui.horizontal(|ui| {
                        ui.label("RGB Strength");
                        if ui
                            .add(crate::widgets::Bar(egui::Slider::new(&mut rgb, 0.0..=1.0).max_decimals(2)))
                            .on_hover_text("Set how opaque Also paint is, independently of how strongly the brush sculpts.")
                            .changed()
                        {
                            ed.set_brush_rgb_strength(rgb);
                        }
                    });
                }
            }
            if ed.brush_kind != BrushKind::PaintGroups {
                tips::check_plain(ui, &mut ed.pressure_strength, "Pen pressure sets strength", plain::PRESSURE_STRENGTH);
            }
            tips::check_plain(ui, &mut ed.pressure_radius, "Pen pressure sets radius", plain::PRESSURE_RADIUS);
            tips::check_plain(ui, &mut ed.front_faces_only, "Front faces only", plain::FRONT_FACES);
        });
    if ed.brush_kind == BrushKind::Paint || ed.brush_also_paints(ed.brush_kind) {
        ui.separator();
        paint_controls(ui, ed);
    }
}

/// Original swatches (not taken from any other product): skin, clay, bone,
/// moss, sea, plum, soot, white.
const SWATCHES: [[f32; 3]; 8] = [
    [0.86, 0.60, 0.48],
    [0.75, 0.22, 0.18],
    [0.90, 0.85, 0.70],
    [0.35, 0.55, 0.25],
    [0.20, 0.45, 0.65],
    [0.45, 0.25, 0.50],
    [0.12, 0.11, 0.10],
    [1.0, 1.0, 1.0],
];

pub(crate) fn vertex_paint_image_controls(ui: &mut Ui, ed: &mut Editor) {
    let Some(image) = &ed.vertex_paint_image else {
        if ui.button("Load paint image…").on_hover_text("Stamp PNG or JPEG colors onto the mesh").clicked() {
            ed.load_vertex_paint_image = true;
        }
        return;
    };
    let active = ed.brush_kind == BrushKind::Paint && ed.stroke_mode == StrokeMode::Stamp;
    let name = image.placement.name.clone();
    ui.menu_button(if active { "Image stamp ▾" } else { "Paint image ▾" }, |ui| {
        ui.label(name);
        if active {
            ui.weak("Drag to size and rotate the stamp.");
        } else if ui.button("Use image stamp").clicked() {
            ed.use_vertex_paint_stamp();
            ui.close();
        }
        if ui.button("Replace image…").clicked() {
            ed.load_vertex_paint_image = true;
            ui.close();
        }
        if ui.button("Clear image").clicked() {
            ed.vertex_paint_image = None;
            ui.close();
        }
    });
}

fn paint_controls(ui: &mut Ui, ed: &mut Editor) {
    if ed.brush_kind == BrushKind::Paint && ed.layout != UiLayout::Workspaces {
        vertex_paint_image_controls(ui, ed);
    }
    if ed.brush_kind == BrushKind::Paint && ed.stroke_mode == StrokeMode::Stamp && ed.vertex_paint_image.is_some() {
        color_actions(ui, ed);
        return;
    }
    ui.horizontal(|ui| {
        ui.label("Color");
        let p = ed.paint_color;
        let mut c = [p.x, p.y, p.z].map(|x| (x.clamp(0.0, 1.0) * 255.0).round() as u8);
        if tips::hover(ui.color_edit_button_srgb(&mut c), plain::PAINT_COLOR).changed() {
            ed.paint_color = Vec3::new(c[0] as f32, c[1] as f32, c[2] as f32) / 255.0;
        }
        for (i, s) in SWATCHES.iter().enumerate() {
            let col = Color32::from_rgb((s[0] * 255.0) as u8, (s[1] * 255.0) as u8, (s[2] * 255.0) as u8);
            let (rect, r) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::click());
            ui.painter().rect_filled(rect, widgets::rounding(3.0), col);
            if ed.paint_color.to_array() == *s {
                ui.painter().rect_stroke(
                    rect.expand(1.5),
                    3.0,
                    EStroke::new(1.5, ui.visuals().selection.stroke.color),
                    egui::StrokeKind::Outside,
                );
            }
            if tips::hover(r, tips::swatch_tip(tips::SWATCH_NAMES[i])).clicked() {
                ed.paint_color = (*s).into();
            }
        }
    });
    if ed.brush_kind == BrushKind::Paint {
        ui.label(
            RichText::new("Alt erases paint. Use the Pearl or Grey Clay material to see true colors.").weak().small(),
        );
    } else {
        ui.label(
            RichText::new(
                "Also paint uses this color with the sculpt stroke. Use Pearl or Grey Clay to see true colors.",
            )
            .weak()
            .small(),
        );
    }
    egui::CollapsingHeader::new("Color Jitter").show(ui, |ui| {
        let mut jitter = ed.paint_jitter(BrushKind::Paint);
        let before = jitter;
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut jitter.per_dab, false, "Per Stroke");
            ui.selectable_value(&mut jitter.per_dab, true, "Per Dab");
        });
        ui.add(widgets::Bar(egui::Slider::new(&mut jitter.hue, 0.0..=180.0).text("Hue").suffix("°")));
        ui.add(widgets::Bar(egui::Slider::new(&mut jitter.saturation, 0.0..=100.0).text("Saturation").suffix(" pp")));
        ui.add(widgets::Bar(egui::Slider::new(&mut jitter.value, 0.0..=100.0).text("Value").suffix(" pp")));
        if jitter != before {
            ed.set_paint_jitter(jitter);
        }
    });
    color_actions(ui, ed);
}

/// Fill operations; all respect the mask (masked areas keep their color).
fn color_actions(ui: &mut Ui, ed: &mut Editor) {
    let c = ed.paint_color;
    ui.horizontal_wrapped(|ui| {
        if tips::button(ui, "Fill", Cmd::FillColor).clicked() {
            ed.edit_color("Fill color", |m| m.fill_color(c, 1.0));
        }
        if tips::button(ui, "Fill cavities", Cmd::FillCavities).clicked() {
            ed.edit_color("Fill cavities", |m| m.fill_color_by_curvature(c, 1.0, true));
        }
        if tips::button(ui, "Fill peaks", Cmd::FillPeaks).clicked() {
            ed.edit_color("Fill peaks", |m| m.fill_color_by_curvature(c, 1.0, false));
        }
        if tips::button(ui, "Clear color", Cmd::ClearColor).clicked() {
            ed.edit_color("Clear color", Mesh::clear_color);
        }
    });
}

fn stroke_section(ui: &mut Ui, ed: &mut Editor) {
    egui::Grid::new("stroke").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
        ui.label("Mode");
        tips::hover(
            egui::ComboBox::from_id_salt("stroke_mode")
                .selected_text(ed.stroke_mode.label())
                .show_ui(ui, |ui| {
                    for m in StrokeMode::ALL {
                        if m != StrokeMode::VdmStamp || ed.brush_kind == BrushKind::Draw {
                            tips::hover(ui.selectable_value(&mut ed.stroke_mode, m, m.label()), tips::stroke_tip(m));
                        }
                    }
                })
                .response,
            plain::STROKE_MODE,
        );
        ui.end_row();
        ui.label("VDM");
        ui.horizontal_wrapped(|ui| {
            if ui.button("Load VDM EXR…").on_hover_text("Load a signed RGB vector displacement map for Draw.").clicked()
            {
                ed.request_load_vdm = true;
            }
            if let Some(vdm) = &ed.vdm_stamp {
                ui.label(&vdm.name);
            }
        });
        ui.end_row();
        ui.label("Stabilizer");
        tips::hover(
            ui.add(crate::widgets::Bar(egui::Slider::new(&mut ed.stabilizer_pt, 0.0..=120.0).suffix(" pt"))),
            plain::STABILIZER,
        );
        ui.end_row();
        ui.label("Hold to adjust");
        tips::hover(
            ui.checkbox(&mut ed.hold_to_curve, "Hold still to turn a stroke into a curve"),
            plain::HOLD_TO_CURVE,
        );
        ui.end_row();
        ui.label("");
        tips::hover(
            ui.add_enabled(ed.hold_to_curve, egui::Checkbox::new(&mut ed.hold_to_curve_ask, "Ask first")),
            plain::HOLD_TO_CURVE_ASK,
        );
        ui.end_row();
        ui.label("Spray");
        tips::hover(ui.add(crate::widgets::Bar(egui::Slider::new(&mut ed.spray, 0.0..=1.0))), plain::SPRAY);
        ui.end_row();
    });
    egui::CollapsingHeader::new("Bake VDM").show(ui, |ui| {
        if ui.button("Capture flat base").on_hover_text("Capture the selected plane before sculpting.").clicked() {
            crate::vdm_bake::capture(ed);
        }
        if let Some(base) = &ed.vdm_base {
            ui.label(&base.name);
            ui.horizontal(|ui| {
                ui.label("Longest side");
                egui::ComboBox::from_id_salt("vdm_bake_resolution")
                    .selected_text(format!("{} px", ed.vdm_bake_resolution))
                    .show_ui(ui, |ui| {
                        for size in crate::vdm_bake::RESOLUTIONS {
                            ui.selectable_value(&mut ed.vdm_bake_resolution, size, format!("{size} px"));
                        }
                    });
            });
        }
        if ui
            .add_enabled(crate::vdm_bake::ready(ed), egui::Button::new("Bake EXR…"))
            .on_disabled_hover_text("Select the captured plane at its original topology and UV layout.")
            .clicked()
        {
            ed.request_bake_vdm = true;
        }
    });
    ui.add_space(6.0);
    brush_pressure_curves(ui, ed);
}

fn brush_pressure_curves(ui: &mut Ui, ed: &mut Editor) {
    let kind = ed.brush_kind;
    let defaults = ed.global_pressure_curves();
    let overrides = ed.brush_pressure_overrides(kind);
    let curves = ed.pressure_curves(kind);
    let live = ed.pen_active().then(|| ed.stroke_pressure());
    let edge = (ui.available_width() - 8.0).clamp(48.0, 104.0);
    ui.horizontal_wrapped(|ui| {
        for (i, label) in ["Strength pressure", "Size pressure"].into_iter().enumerate() {
            ui.push_id(i, |ui| {
                ui.vertical(|ui| {
                    ui.label(label);
                    let mut shape = curves[i];
                    let plot = pressure_curve_plot(
                        ui,
                        egui::vec2(edge, edge * 0.70),
                        |x| crate::editor::shape_pressure(x, shape),
                        live,
                    );
                    let custom = ed.settings_per_brush && overrides[i].is_some();
                    if custom {
                        pressure_shape_handles(ui, &plot, &mut shape);
                        if shape != curves[i] {
                            ed.set_brush_pressure_curve(i, Some(shape));
                        }
                    }
                    tips::hover(plot, plain::BRUSH_PRESSURE_PLOT);
                    let (action, tip) = if !ed.settings_per_brush {
                        ("Uses global", plain::BRUSH_PRESSURE_DISABLED)
                    } else if custom {
                        ("Use global", plain::BRUSH_PRESSURE_GLOBAL)
                    } else {
                        ("Customize", plain::BRUSH_PRESSURE_CUSTOMIZE)
                    };
                    let button = ui.add_enabled(ed.settings_per_brush, egui::Button::new(action).small());
                    if tips::hover(button, tip).clicked() {
                        ed.set_brush_pressure_curve(i, (!custom).then_some(defaults[i]));
                    }
                });
            });
        }
    });
    if ui.small_button("Pen & tablet defaults…").clicked() {
        ed.open_settings(crate::editor::SettingsTab::Pen);
    }
}

fn alpha_section(ui: &mut Ui, ed: &mut Editor) {
    let current = ed.alpha.and_then(|i| ed.alphas.get(i)).map_or("None".to_string(), |a| a.name.clone());
    ui.horizontal_wrapped(|ui| {
        tips::hover(
            egui::ComboBox::from_id_salt("alpha")
                .selected_text(current)
                .show_ui(ui, |ui| {
                    let doc = &mut ed.documents[ed.active_document];
                    tips::hover(ui.selectable_value(&mut doc.alpha, None, "None"), tips::alpha_tip("None"));
                    for (i, a) in doc.alphas.iter().enumerate() {
                        let tip = tips::alpha_tip(&a.name);
                        tips::hover(ui.selectable_value(&mut doc.alpha, Some(i), a.name.as_str()), tip);
                    }
                })
                .response,
            plain::ALPHA_MENU,
        );
        if tips::hover(ui.button("Load image…"), plain::LOAD_IMAGE).clicked() {
            ed.request_load_alpha = true;
        }
    });
    capture_controls(ui, ed);
    match ed.alpha.and_then(|i| ed.alphas.get(i)).cloned() {
        Some(a) => {
            ui.horizontal(|ui| {
                alpha_thumbnail(ui, &a, ed.alpha_invert, ed.alpha_rotation_deg);
                ui.vertical(|ui| {
                    tips::hover(
                        ui.add(crate::widgets::Bar(
                            egui::Slider::new(&mut ed.alpha_rotation_deg, -180.0..=180.0).suffix("°").text("rotation"),
                        )),
                        plain::ALPHA_ROTATION,
                    );
                    tips::check_plain(ui, &mut ed.alpha_follow_stroke, "Follow stroke direction", plain::ALPHA_FOLLOW);
                    tips::check_plain(ui, &mut ed.alpha_invert, "Invert alpha", plain::ALPHA_INVERT);
                    let alpha_opts_open = ed.alpha_tile || ed.alpha_roll || ed.alpha_rotate_jitter_deg > 0.0;
                    egui::CollapsingHeader::new("Alpha options")
                        .id_salt("alpha_options")
                        .default_open(alpha_opts_open)
                        .show(ui, |ui| {
                            tips::check_plain(ui, &mut ed.alpha_tile, "Tile", plain::ALPHA_TILE_WRAP);
                            if ed.alpha_tile {
                                tips::hover(
                                    ui.add(crate::widgets::Bar(
                                        egui::Slider::new(&mut ed.alpha_tile_repeats, 0.5..=8.0).text("repeats"),
                                    )),
                                    plain::ALPHA_TILE_REPEATS,
                                );
                            }
                            tips::check_plain(ui, &mut ed.alpha_roll, "Roll", plain::ALPHA_ROLL);
                            if ed.alpha_roll {
                                tips::hover(
                                    ui.add(crate::widgets::Bar(
                                        egui::Slider::new(&mut ed.alpha_roll_distance, 0.25..=8.0)
                                            .update_while_editing(false)
                                            .text("roll distance"),
                                    )),
                                    plain::ALPHA_ROLL_DISTANCE,
                                );
                            }
                            tips::hover(
                                ui.add(crate::widgets::Bar(
                                    egui::Slider::new(&mut ed.alpha_rotate_jitter_deg, 0.0..=180.0)
                                        .suffix("°")
                                        .text("rotate jitter"),
                                )),
                                plain::ALPHA_ROTATE_JITTER,
                            );
                            if ed.alpha_rotate_jitter_deg > 0.0 {
                                tips::check_plain(
                                    ui,
                                    &mut ed.alpha_rotate_jitter_per_dab,
                                    "Jitter per dab",
                                    plain::ALPHA_ROTATE_JITTER_PER_DAB,
                                );
                            }
                            ui.label(
                                RichText::new("Tip: Stamp mode + Constant falloff; Roll + Scale strip for limbs")
                                    .weak()
                                    .small(),
                            );
                        });
                });
            });
            tips::hover(
                ui.add(crate::widgets::Bar(
                    egui::Slider::new(&mut ed.alpha_mid_value, 0.0..=1.0).max_decimals(4).text("Mid Value"),
                )),
                plain::ALPHA_MID_VALUE,
            );
        }
        None => {
            ui.label(
                RichText::new("An alpha is a grayscale image that shapes each dab (scales, pores, cracks…).")
                    .weak()
                    .small(),
            );
        }
    }
}

fn symmetry_window(ctx: &egui::Context, ed: &mut Editor) {
    if !ed.show_symmetry {
        return;
    }
    let mut open = true;
    egui::Window::new("Radial symmetry")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(224.0)
        .show(ctx, |ui| symmetry_section(ui, ed));
    ed.show_symmetry = open;
}

fn symmetry_section(ui: &mut Ui, ed: &mut Editor) {
    ui.horizontal_wrapped(|ui| {
        ui.label("Mirror");
        let tip_x = Cmd::SymX.tip_in(&ed.keymap);
        let tip_y = Cmd::SymY.tip_in(&ed.keymap);
        let tip_z = Cmd::SymZ.tip_in(&ed.keymap);
        let mut symmetry = ed.symmetry();
        widgets::chip(ui, &mut symmetry.x, "X", &tip_x);
        widgets::chip(ui, &mut symmetry.y, "Y", &tip_y);
        widgets::chip(ui, &mut symmetry.z, "Z", &tip_z);
        ed.set_symmetry(symmetry, "Change symmetry");
    });
    let mut symmetry = ed.symmetry();
    ui.horizontal_wrapped(|ui| {
        ui.label("Radial");
        tips::hover(ui.add(egui::DragValue::new(&mut symmetry.radial).range(0..=64).speed(0.1)), plain::RADIAL);
        tips::hover(
            egui::ComboBox::from_id_salt("radial_axis")
                .selected_text(format!("{:?} axis", symmetry.radial_axis))
                .show_ui(ui, |ui| {
                    for a in [Axis::X, Axis::Y, Axis::Z] {
                        tips::hover(
                            ui.selectable_value(&mut symmetry.radial_axis, a, format!("{a:?} axis")),
                            plain::RADIAL_AXIS,
                        );
                    }
                })
                .response,
            plain::RADIAL_AXIS,
        );
    });
    ed.set_symmetry(symmetry, "Change symmetry");
    ui.horizontal_wrapped(|ui| {
        ui.label("Centre");
        if tips::hover(ui.small_button("Recentre"), plain::SYM_RECENTER).clicked() {
            ed.recenter_symmetry(false);
        }
        if tips::hover(ui.small_button("World origin"), plain::SYM_WORLD).clicked() {
            ed.recenter_symmetry(true);
        }
    });
}

fn topology_section(ui: &mut Ui, ed: &mut Editor, busy: bool) {
    // Sectioned layout (#575): Voxel remesh and OxyRemesh each have a header.
    // Project detail / Decimate live under Mesh (and the palette) to keep this short.
    ui.label(RichText::new("Dynamic detail").small().weak());
    let tip = Cmd::DynDetail.tip_in(&ed.keymap);
    ui.horizontal(|ui| {
        tips::check_plain(ui, &mut ed.dyntopo, "Add detail as you sculpt", &tip);
    });
    if ed.dyntopo {
        let levels = ed.scene.try_active().is_some_and(|p| p.multires.as_ref().is_some_and(|m| m.is_bound_to(&p.mesh)));
        ui.add_enabled_ui(!levels, |ui| {
            ui.horizontal(|ui| {
                ui.label("Detail");
                let pct = |v: f64, _: std::ops::RangeInclusive<usize>| format!("{:.0}%", v * 100.0);
                tips::hover(
                    ui.add(crate::widgets::Bar(
                        egui::Slider::new(&mut ed.dyntopo_detail, 0.0..=1.0).custom_formatter(pct),
                    )),
                    plain::DYN_DETAIL,
                );
            });
        });
        if levels {
            ui.label(RichText::new(plain::DYN_LEVELS).color(ui.visuals().warn_fg_color).small());
            if tips::hover(ui.small_button("Keep this level only"), plain::KEEP_LEVEL).clicked() {
                ed.keep_level_only();
            }
        }
    }
    ui.separator();
    // Live Catmull–Clark preview of the low-poly cage (RFC 0048 / #447).
    // While Poly Edit is open, its Smooth > Preview owns the same display.
    ui.label(RichText::new("Smooth preview").small().weak());
    ui.add_enabled_ui(ed.poly_edit.is_none() && !busy, |ui| {
        ui.horizontal(|ui| {
            ui.label("Preview");
            for (n, label) in [(0u32, "Off"), (1, "1"), (2, "2"), (3, "3")] {
                if ui
                    .selectable_value(&mut ed.dyn_smooth_preview, n, label)
                    .on_hover_text(if n == 0 {
                        "Show the model as it is"
                    } else {
                        "Show the surface smooth subdivision would make, this many levels, while you keep editing the low-polygon cage"
                    })
                    .changed()
                    && n > 0
                {
                    let _ = ed.ensure_dyn_smooth_cage();
                }
            }
        });
        if ed.dyn_smooth_preview > 0 && ed.dyn_smooth_shown != ed.dyn_smooth_preview && ed.dyn_smooth.is_some() {
            ui.label(
                RichText::new(format!(
                    "Showing {} level(s): more would be slow on this many faces",
                    ed.dyn_smooth_shown
                ))
                .weak()
                .small(),
            );
        }
        ui.horizontal(|ui| {
            ui.label("Levels");
            ui.add(egui::DragValue::new(&mut ed.dyn_smooth_apply_levels).range(1..=4));
            let apply_levels = ed.dyn_smooth_apply_levels;
            if ui
                .button("Subdivide (smooth)")
                .on_hover_text(
                    "Replace the low-polygon cage with its smooth subdivision (each face becomes quads; creases stay sharp)",
                )
                .clicked()
            {
                ed.dyn_smooth_apply(apply_levels);
            }
        });
    });
    if ed.poly_edit.is_some() {
        ui.label(RichText::new("Use Smooth in the Poly Edit window while modeling.").weak().small());
    }
    ui.separator();
    ui.label(RichText::new("Subdivision levels").small().weak());
    ui.horizontal_wrapped(|ui| {
        match ed.multires_level() {
            Some((a, c)) => {
                tips::hover(ui.label(format!("Level {} of {c}", a + 1)), plain::LEVELS);
                if widgets::icon_button(ui, Icon::Down, false, a > 0, &Cmd::LevelDown.tip_in(&ed.keymap)).clicked() {
                    ed.step_level(-1);
                }
                if widgets::icon_button(ui, Icon::Up, false, a + 1 < c, &Cmd::LevelUp.tip_in(&ed.keymap)).clicked() {
                    ed.step_level(1);
                }
            }
            None => {
                ui.label(RichText::new("None yet").weak());
            }
        }
        if tips::button_km(ui, &ed.keymap, "+ Level", Cmd::AddLevel).clicked() {
            ed.add_level();
        }
    });
    if tips::button_on(ui, ed.can_rebuild_lower_level(), "Rebuild lower level", Cmd::RebuildLowerLevel).clicked() {
        ed.rebuild_lower_level();
    }
    subdivision_kind(ui, ed);
    ui.separator();
    ui.label(RichText::new("Voxel remesh").small().weak());
    ui.horizontal(|ui| {
        ui.label("Resolution");
        let max_res = ed.remesh_engine.max_resolution();
        if tips::hover(
            ui.add(crate::widgets::Bar(egui::Slider::new(&mut ed.remesh_resolution, 32..=max_res))),
            plain::REMESH_RES,
        )
        .changed()
        {
            ed.remesh_density_uses_oxyremesh = false;
        }
    });
    if let Some(h) = ed.voxel_size() {
        let extent = ed.scene.active().mesh.bounds().extent().max_element();
        ui.horizontal_wrapped(|ui| {
            ui.weak(format!("Voxel size {h:.6} · {:.0} across", extent / h));
            if ui
                .small_button("Fit to piece")
                .on_hover_text("Use this piece’s current size as the new reference for Resolution.")
                .clicked()
            {
                ed.fit_voxel_grid();
                ed.remesh_density_uses_oxyremesh = false;
            }
        });
    }
    tips::check_plain(
        ui,
        &mut ed.show_remesh_density,
        "Show remesh density",
        "Compare rebuild densities on the active piece. The grid draws fewer lines than the mesh will have cells.",
    );
    if ed.show_remesh_density {
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut ed.remesh_density_uses_oxyremesh, false, "Voxel");
            ui.selectable_value(&mut ed.remesh_density_uses_oxyremesh, true, "OxyRemesh");
        });
    }
    let estimate = ed.remesh_estimate();
    let text = format!("Makes about {} triangles", fmt_count(estimate));
    let text = if estimate > 8_000_000 {
        RichText::new(format!("{text}: slow, and heavy to sculpt")).small().color(ui.visuals().warn_fg_color)
    } else {
        RichText::new(text).small().weak()
    };
    ui.label(text);
    if ed.remesh_engine == oxy_topo::RemeshEngine::Vdb {
        ui.horizontal(|ui| {
            ui.label("Adaptivity");
            tips::hover(
                ui.add(crate::widgets::Bar(egui::Slider::new(&mut ed.remesh_adaptivity, 0.0..=1.0).max_decimals(2))),
                "Simplifies flat planar areas while keeping high-curvature areas dense",
            );
        });
    }
    ui.horizontal(|ui| {
        tips::hover(
            ui.add_enabled(!ed.remesh_shell, egui::Checkbox::new(&mut ed.remesh_preserve_volume, "Preserve volume")),
            "Keep the model's volume and silhouette from shrinking when remeshing",
        );
    });
    egui::CollapsingHeader::new("Voxel options")
        .id_salt("topo_voxel_options")
        .default_open(ed.remesh_shell)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                tips::hover(
                    ui.checkbox(&mut ed.remesh_shell, "Shell"),
                    "Make a wall of the thickness below around the surface instead of filling it: an open sheet gets a thickness, a closed model comes out hollow. Off: closed models are filled, and holes are patched first.",
                );
                if ed.remesh_shell {
                    tips::hover(
                        ui.add(
                            egui::DragValue::new(&mut ed.remesh_shell_thickness)
                                .range(0.0005..=10.0)
                                .speed(0.002)
                                .max_decimals(4)
                                .prefix("Thickness "),
                        ),
                        "Wall thickness, in scene units (the pieces' coordinates; a standard size piece is 2 across). Thinner than a voxel or two needs a higher resolution.",
                    );
                }
            });
            if ed.remesh_shell {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Wall");
                    for side in oxy_topo::ShellSide::ALL {
                        tips::hover(
                            ui.selectable_value(&mut ed.remesh_shell_side, side, side.label()),
                            match side {
                                oxy_topo::ShellSide::Outward => {
                                    "The wall goes out from the surface, which stays its inner side"
                                }
                                oxy_topo::ShellSide::Both => "Half the wall on each side of the surface",
                                oxy_topo::ShellSide::Inward => {
                                    "The wall goes in from the surface, which stays its outer side (a hollowed model)"
                                }
                            },
                        );
                    }
                });
                let h = ed.voxel_size();
                if h.is_some_and(|h| ed.remesh_shell_thickness < 1.5 * h) {
                    ui.label(
                        RichText::new("Thinner than about two voxels: raise the resolution for a clean wall")
                            .small()
                            .color(ui.visuals().warn_fg_color),
                    );
                }
            }
            ui.horizontal_wrapped(|ui| {
                ui.label("Engine");
                egui::ComboBox::from_id_salt("remesh_engine")
                    .selected_text(match ed.remesh_engine {
                        oxy_topo::RemeshEngine::Vdb => "Sparse voxels (VDB)",
                        oxy_topo::RemeshEngine::RegularGrid => "Regular Grid",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut ed.remesh_engine, oxy_topo::RemeshEngine::Vdb, "Sparse voxels (VDB)");
                        ui.selectable_value(
                            &mut ed.remesh_engine,
                            oxy_topo::RemeshEngine::RegularGrid,
                            "Regular Grid",
                        );
                    });
            });
        });
    let spacing_error = ed.voxel_size().and_then(|h| {
        ed.remesh_options().check_voxel_size(ed.scene.active().mesh.bounds().extent().max_element(), h).err()
    });
    if let Some(error) = &spacing_error {
        ui.colored_label(ui.visuals().warn_fg_color, error.to_string());
    }
    ui.horizontal_wrapped(|ui| {
        if tips::button_on_km(ui, &ed.keymap, !busy && spacing_error.is_none(), "Remesh", Cmd::Remesh).clicked() {
            ed.remesh_active();
        }
        if tips::button(ui, "Subdivide once", Cmd::SubdivideOnce).clicked() {
            ed.subdivide(ed.subdivision_smooth);
        }
    });
    ui.separator();
    ui.label(RichText::new("OxyRemesh").small().weak());
    ui.horizontal(|ui| {
        ui.label("Faces");
        if tips::hover(
            ui.add(crate::widgets::Bar(egui::Slider::new(&mut ed.oxyremesh_target_faces, 256..=100_000))),
            "Target face count for OxyRemesh (field-aligned quads).",
        )
        .changed()
        {
            ed.remesh_density_uses_oxyremesh = true;
        }
    });
    egui::CollapsingHeader::new("OxyRemesh options")
        .id_salt("topo_oxyremesh_options")
        .default_open(
            ed.oxyremesh_adaptivity > 0.0
                || ed.oxyremesh_mask_density
                || ed.oxyremesh_anisotropy > 0.0
                || ed.oxyremesh_guide_last_stroke
                || ed.oxyremesh_attract_mask,
        )
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("Adaptivity");
                tips::hover(
                    ui.add(crate::widgets::Bar(egui::Slider::new(&mut ed.oxyremesh_adaptivity, 0.0..=1.0))),
                    "Give tight bends and thin parts more of the face budget.",
                );
            });
            tips::check_plain(
                ui,
                &mut ed.oxyremesh_mask_density,
                "Use mask for density",
                "Paint a sculpt mask where you want smaller quads.",
            );
            ui.horizontal(|ui| {
                ui.label("Anisotropy");
                tips::hover(
                    ui.add(crate::widgets::Bar(egui::Slider::new(&mut ed.oxyremesh_anisotropy, 0.0..=1.0))),
                    "Stretch cells along the orientation field (0 = square).",
                );
            });
            tips::check_plain(
                ui,
                &mut ed.oxyremesh_guide_last_stroke,
                "Guide from last stroke",
                "Use the last freehand stroke as an edge-flow guide for OxyRemesh.",
            );
            tips::check_plain(
                ui,
                &mut ed.oxyremesh_attract_mask,
                "Attract poles to mask",
                "Pull field singularities toward the centroid of the masked region.",
            );
        });
    if tips::button_on(ui, !busy, "OxyRemesh", Cmd::OxyRemesh).clicked() {
        ed.oxyremesh_active();
    }
    if tips::button_on(ui, !busy, "Flow guides…", Cmd::OxyRemeshGuides).clicked() {
        crate::oxyremesh_ui::open(ed);
    }
    ui.label(RichText::new("Project detail and Decimate stay under Mesh and the command palette.").weak().small());
}

fn groups_section(ui: &mut Ui, ed: &mut Editor) {
    tips::check_km(
        ui,
        &ed.keymap,
        &mut ed.documents[ed.active_document].view.show_groups,
        "Show face group colors",
        Cmd::GroupColors,
    );
    tips::check_km(ui, &ed.keymap, &mut ed.documents[ed.active_document].view.show_mask, "Show mask", Cmd::ShowMask);
    ui.horizontal_wrapped(|ui| {
        ui.label("Selection");
        for (shape, tip) in selection_shapes() {
            if tips::hover(ui.selectable_label(ed.selection_shape == shape, shape.label()), tip).clicked() {
                ed.selection_shape = shape;
                ed.select_curve = None;
            }
        }
        widgets::keycap(ui, Cmd::Lasso.shortcut());
    });
    ui.horizontal_wrapped(|ui| {
        if tips::button(ui, "Group visible", Cmd::GroupVisible).clicked() {
            ed.edit_faces("Group visible", Mesh::group_visible);
        }
        if tips::button(ui, "Show all", Cmd::ShowAll).clicked() {
            ed.edit_faces("Show all", Mesh::show_all);
        }
        if tips::button(ui, "Invert mask", Cmd::InvertMask).clicked() {
            ed.invert_mask();
        }
        if tips::button(ui, "Fill mask", Cmd::FillMask).clicked() {
            ed.fill_mask();
        }
        if tips::button(ui, "Clear mask", Cmd::ClearMask).clicked() {
            ed.clear_mask();
        }
    });
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        if tips::button(ui, "Extract mask…", Cmd::ExtractMask).clicked() {
            ed.begin_extract();
        }
        if tips::button(ui, "Split masked", Cmd::SplitMasked).clicked() {
            ed.split_masked();
        }
    });
    ui.label(RichText::new("More in the Groups and Mask menus.").weak().small());
}

fn history_section(ui: &mut Ui, ed: &mut Editor) {
    let Some(active) = ed.scene.try_active() else {
        ui.label(RichText::new("No piece yet").weak());
        let undo: Vec<String> = ed.history.undo_labels().map(str::to_owned).collect();
        let redo: Vec<String> = ed.history.redo_labels().map(str::to_owned).collect();
        if undo.is_empty() && redo.is_empty() {
            ui.label(RichText::new("No history yet").weak());
        }
        for l in history_rows(&undo, &redo) {
            match l {
                HistoryRow::Undone(l) => ui.label(RichText::new(l).weak().italics()),
                HistoryRow::Done(l) => ui.label(l),
            };
        }
        return;
    };
    let id = active.id;
    let piece_only = ui.ctx().data(|d| d.get_temp::<bool>(egui::Id::unique("history_piece_only"))).unwrap_or(false);
    let mut only = piece_only;
    tips::hover(
        ui.checkbox(&mut only, format!("Only {}", active.name)),
        "Show only the changes to the active piece. Ctrl+Alt+Z undoes those one by one.",
    );
    if only != piece_only {
        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("history_piece_only"), only));
    }
    let undo: Vec<String> = if only {
        ed.history.undo_labels_for(id).into_iter().filter(|(_, t)| *t).map(|(l, _)| l.to_owned()).collect()
    } else {
        ed.history.undo_labels().map(str::to_owned).collect()
    };
    let redo: Vec<String> = ed.history.redo_labels().map(str::to_owned).collect();
    if undo.is_empty() && redo.is_empty() {
        ui.label(RichText::new("No history yet").weak());
    }
    for l in history_rows(&undo, &redo) {
        match l {
            HistoryRow::Undone(l) => ui.label(RichText::new(l).weak().italics()),
            HistoryRow::Done(l) => ui.label(l),
        };
    }
}

/// One line of the history list.
#[derive(Debug, PartialEq)]
enum HistoryRow<'a> {
    /// A step that can be redone (it was undone).
    Undone(&'a str),
    Done(&'a str),
}

/// The history list, newest first: undone steps (the most recent ones,
/// greyed, the next redo just above the current state), then the done
/// steps from newest to oldest.
fn history_rows<'a>(undo: &'a [String], redo: &'a [String]) -> Vec<HistoryRow<'a>> {
    let mut rows: Vec<HistoryRow> = redo.iter().take(6).rev().map(|l| HistoryRow::Undone(l)).collect();
    rows.extend(undo.iter().rev().take(12).map(|l| HistoryRow::Done(l)));
    rows
}

fn dialogs(ui: &mut Ui, ed: &mut Editor, action: &mut Option<UiAction>) {
    let ctx = ui.ctx().clone();
    let shortcut_rows = if ed.show_shortcuts { ed.keymap.shortcut_rows() } else { Vec::new() };
    let mut shortcuts_open = ed.show_shortcuts;
    egui::Window::new("Shortcuts").open(&mut shortcuts_open).resizable(false).show(&ctx, |ui| {
        egui::ScrollArea::vertical().max_height(520.0).show(ui, |ui| {
            ui.label(RichText::new("Customize key bindings in Settings > Keymap.").weak().small());
            egui::Grid::new("shortcuts").striped(true).show(ui, |ui| {
                for (k, v) in &shortcut_rows {
                    ui.label(RichText::new(k).monospace());
                    ui.label(v);
                    ui.end_row();
                }
            });
        });
    });
    ed.show_shortcuts = shortcuts_open;

    let info = ed.system_info.clone();
    let mut copied = false;
    egui::Window::new("About OxyBrush").open(&mut ed.show_about).resizable(false).show(&ctx, |ui| {
        ui.heading(format!("OxyBrush {}", env!("CARGO_PKG_VERSION")));
        ui.label("An open-source digital sculpting application written in Rust.");
        ui.label("Licensed under MIT OR Apache-2.0.");
        ui.label(
            RichText::new("Interface font: Inter, by The Inter Project Authors, under the SIL Open Font License 1.1.")
                .weak()
                .small(),
        );
        ui.label(
            RichText::new("Human base meshes: from Blender's Human Base Meshes bundle (blender.org), CC0 1.0.")
                .weak()
                .small(),
        );
        tips::hover(ui.hyperlink(crate::support::REPO_URL), plain::REPO);
        ui.add_space(6.0);
        ui.label(
            RichText::new("This is a beta. Thank you for testing! Please report anything odd via Help > Report a bug.")
                .weak(),
        );
        ui.add_space(6.0);
        egui::Grid::new("about_info").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
            ui.label("OS");
            ui.label(crate::support::SystemInfo::os());
            ui.end_row();
            ui.label("GPU");
            ui.label(info.gpu_summary());
            ui.end_row();
            if let Some(p) = &info.log_path {
                ui.label("Log file");
                ui.label(p.display().to_string());
                ui.end_row();
            }
        });
        if tips::hover(ui.button("Copy system info"), plain::COPY_INFO).clicked() {
            ui.ctx().copy_text(info.text());
            copied = true;
        }
        ui.add_space(6.0);
        ui.label(
            RichText::new(
                "OxyBrush is an independent project, not affiliated with any commercial sculpting software vendor.",
            )
            .small()
            .weak(),
        );
    });
    if copied {
        ed.status = "System info copied to the clipboard".into();
    }

    if ed.updater.show_window {
        updates_window(&ctx, ed);
    }
    if ed.extract_preview.is_some() {
        extract_window(&ctx, ed);
    }
    if ed.curve.is_some() {
        curve_window(&ctx, ed);
    }
    if ed.hold_offer.is_some() {
        hold_offer_window(&ctx, ed);
    }
    toast(&ctx, ed);
    if ed.show_welcome
        && ed.pending.is_none()
        && ed.recoverable.is_empty()
        && ed.svg_draft.is_none()
        && ed.gnm.is_none()
    {
        welcome(&ctx, ed, action);
    }

    if ed.confirm_reset_brushes {
        let dialog = egui::Modal::new(egui::Id::unique("reset_all_brushes")).show(&ctx, |ui| {
            ui.set_max_width(340.0);
            ui.heading("Reset all brushes?");
            ui.label("Restore brush defaults in all open projects and clear remembered brush adjustments. Saved presets and shelves are kept.");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Reset All Brushes").clicked() {
                    ed.reset_all_brushes();
                    ed.confirm_reset_brushes = false;
                }
                if ui.button("Cancel").clicked() {
                    ed.confirm_reset_brushes = false;
                }
            });
        });
        if dialog.should_close() {
            ed.confirm_reset_brushes = false;
        }
    }
    if let Some(message) = ed.save_error.clone() {
        egui::Modal::new(egui::Id::unique("save_error")).show(&ctx, |ui| {
            ui.set_max_width(460.0);
            ui.heading("Couldn't save");
            ui.label(message);
            ui.add_space(4.0);
            ui.label(
                RichText::new(
                    "Your work is still open. Try Save As… to save it somewhere else, such as a local folder.",
                )
                .weak(),
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Save as…").clicked() {
                    ed.save_error = None;
                    *action = Some(UiAction::SaveAs);
                }
                if ui.button("OK").clicked() {
                    ed.save_error = None;
                }
            });
        });
    } else if matches!(ed.pending, Some(Pending::Revert)) {
        // Revert asks its own question: saving first would defeat it.
        let name = ed
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .map_or_else(|| "the project".to_string(), |n| n.to_string_lossy().into_owned());
        egui::Modal::new(egui::Id::unique("revert")).show(&ctx, |ui| {
            ui.set_max_width(420.0);
            ui.heading("Revert to the saved version?");
            ui.label(format!(
                "{name} will be reloaded as you last saved it. The changes since then are lost, and can't be undone."
            ));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if tips::hover(ui.button("Revert"), plain::REVERT_CONFIRM).clicked() {
                    ed.perform(Pending::Revert);
                }
                if tips::hover(ui.button("Cancel"), plain::CANCEL).clicked() {
                    ed.pending = None;
                }
            });
        });
    } else if let Some(Pending::Quit) = &ed.pending
        && ed.documents.iter().filter(|d| d.is_dirty()).count() > 1
    {
        let dirty_indices: Vec<usize> =
            ed.documents.iter().enumerate().filter(|(_, d)| d.is_dirty()).map(|(i, _)| i).collect();
        egui::Modal::new(egui::Id::unique("unsaved_quit_multi")).show(&ctx, |ui| {
            ui.set_max_width(450.0);
            ui.heading("Unsaved projects");
            ui.label(format!(
                "There are {} open projects with unsaved changes. Save before quitting?",
                dirty_indices.len()
            ));
            ui.add_space(8.0);
            egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                for &idx in &dirty_indices {
                    let doc = &ed.documents[idx];
                    let title = doc.title();
                    let path_str =
                        doc.path.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "Untitled".into());
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("• {title}")).strong());
                        ui.label(RichText::new(path_str).weak().small());
                    });
                }
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if tips::hover(ui.button("Save all"), "Save all projects and quit").clicked() {
                    let mut any_failed = false;
                    for &idx in &dirty_indices {
                        if let Some(p) = ed.documents[idx].path.clone() {
                            if !ed.save_doc(idx, &p) {
                                any_failed = true;
                            }
                        } else {
                            any_failed = true;
                        }
                    }
                    if !any_failed {
                        ed.perform(Pending::Quit);
                    } else if let Some(&first_unsaved) = dirty_indices.iter().find(|&&i| ed.documents[i].is_dirty()) {
                        ed.switch_tab(first_unsaved);
                        *action = Some(UiAction::SaveThenContinue);
                    }
                }
                if tips::hover(ui.button("Don't save"), plain::UNSAVED_DISCARD).clicked() {
                    ed.perform(Pending::Quit);
                }
                if tips::hover(ui.button("Cancel"), plain::CANCEL).clicked() {
                    ed.pending = None;
                }
            });
        });
    } else if let Some(Pending::OpenLink(path)) = ed.pending.clone() {
        let dirty = ed.is_modified();
        egui::Modal::new(egui::Id::unique("bridge_open_tab")).show(&ctx, |ui| {
            ui.heading("Open incoming bridge link");
            if dirty {
                ui.label("The active project has unsaved changes.");
                if ui.button("Save and open in this project").clicked() {
                    *action = Some(UiAction::SaveThenContinue);
                }
            } else {
                ui.label("Choose where to open the incoming model.");
            }
            ui.horizontal_wrapped(|ui| {
                if ui.button("Open in new project").clicked() {
                    ed.pending = None;
                    ed.open_link(&path);
                }
                if ui.button(if dirty { "Replace without saving" } else { "Open in this project" }).clicked() {
                    ed.perform(Pending::OpenLink(path.clone()));
                }
                if ui.button("Cancel").clicked() {
                    ed.pending = None;
                }
            });
        });
    } else if let Some(pending) = ed.pending.clone() {
        let what = match &pending {
            Pending::Quit => "quitting".to_string(),
            Pending::New(_) => "starting a new document".to_string(),
            Pending::Close => "closing the project".to_string(),
            Pending::CloseTab(idx) => {
                let name = ed.documents.get(*idx).map(|d| d.title()).unwrap_or_else(|| "project".into());
                format!("closing {name}")
            }
            Pending::OpenProject(_) | Pending::OpenLink(_) => "opening another project".to_string(),
            Pending::Revert => "reverting".to_string(),
        };
        egui::Modal::new(egui::Id::unique("unsaved")).show(&ctx, |ui| {
            ui.heading("Unsaved changes");
            ui.label(format!("Save your changes before {what}?"));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if tips::hover(ui.button("Save"), plain::UNSAVED_SAVE).clicked() {
                    *action = Some(UiAction::SaveThenContinue);
                }
                if tips::hover(ui.button("Don't save"), plain::UNSAVED_DISCARD).clicked() {
                    ed.perform(pending.clone());
                }
                if tips::hover(ui.button("Cancel"), plain::CANCEL).clicked() {
                    ed.pending = None;
                }
            });
        });
    } else if ed.recoverable.len() == 1
        && let Some(r) = ed.recoverable.first().cloned()
    {
        egui::Modal::new(egui::Id::unique("recover")).show(&ctx, |ui| {
            ui.heading("Recover unsaved work?");
            let ago = r.modified.elapsed().map(|d| d.as_secs() / 60).unwrap_or(0);
            let label = r
                .source_path
                .as_ref()
                .and_then(|p| p.file_name())
                .map_or_else(|| "Untitled project".to_string(), |n| n.to_string_lossy().into_owned());
            ui.label(format!("OxyBrush found unsaved work for \"{label}\" from when it last closed ({ago} min ago)."));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if tips::hover(ui.button("Recover"), plain::RECOVER).clicked() {
                    ed.recover(&r);
                }
                if tips::hover(ui.button("Discard"), plain::DISCARD_RECOVERY).clicked() {
                    ed.discard_recoverable();
                }
                if tips::hover(ui.button("Later"), plain::LATER).clicked() {
                    ed.recoverable.clear();
                }
            });
        });
    } else if ed.recoverable.len() > 1 {
        let items = ed.recoverable.clone();
        egui::Modal::new(egui::Id::unique("recover_multi")).show(&ctx, |ui| {
            ui.set_max_width(480.0);
            ui.heading("Recover unsaved projects?");
            ui.label(format!("OxyBrush found {} unsaved projects from when it last closed:", items.len()));
            ui.add_space(6.0);
            let mut recover_one = None;
            let mut discard_one = None;
            egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                for r in &items {
                    let ago = r.modified.elapsed().map(|d| d.as_secs() / 60).unwrap_or(0);
                    let label = r
                        .source_path
                        .as_ref()
                        .and_then(|p| p.file_name())
                        .map_or_else(|| "Untitled".to_string(), |n| n.to_string_lossy().into_owned());
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("• {label}")).strong());
                        ui.label(RichText::new(format!("({ago} min ago)")).weak().small());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if tips::hover(ui.small_button("Discard"), plain::DISCARD_ONE_RECOVERY).clicked() {
                                discard_one = Some(r.path.clone());
                            }
                            if tips::hover(ui.small_button("Recover"), plain::RECOVER).clicked() {
                                recover_one = Some(r.clone());
                            }
                        });
                    });
                }
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if tips::hover(ui.button("Recover all"), plain::RECOVER_ALL).clicked() {
                    ed.recover_all();
                }
                if tips::hover(ui.button("Discard all"), plain::DISCARD_RECOVERY).clicked() {
                    ed.discard_recoverable();
                }
                if tips::hover(ui.button("Later"), plain::LATER).clicked() {
                    ed.recoverable.clear();
                }
            });
            if let Some(r) = recover_one {
                ed.recover(&r);
            }
            if let Some(p) = discard_one {
                ed.discard_one_recoverable(&p);
            }
        });
    }
}

fn update_channel_selector(ui: &mut Ui, ed: &mut Editor) {
    use oxy_update::ReleaseChannel;
    let mut channel = ed.updater.channel;
    ui.add_enabled_ui(!ed.updater.busy(), |ui| {
        ui.horizontal(|ui| {
            ui.label("Release channel");
            egui::ComboBox::from_id_salt("update_channel").selected_text(channel.label()).show_ui(ui, |ui| {
                ui.selectable_value(&mut channel, ReleaseChannel::Stable, "Stable");
                ui.selectable_value(&mut channel, ReleaseChannel::Beta, "Beta")
                    .on_hover_text("Get test builds from the OxyBrush-Beta repository.");
            });
        });
    })
    .response
    .on_disabled_hover_text("Wait for the current check or download to finish.");
    ed.updater.set_channel(channel);
}

/// Settings > Updates: the opt-in choice, and a manual check.
fn update_menu(ui: &mut Ui, ed: &mut Editor) {
    use crate::settings::UpdateMode;
    if ed.updater.managed_by_flatpak() {
        ui.label("This copy is updated by Flatpak:");
        ui.label(RichText::new("flatpak update").monospace());
        return;
    }
    if !crate::updates::AVAILABLE {
        ui.label("This build was made without the updater.");
        return;
    }
    update_channel_selector(ui, ed);
    for m in UpdateMode::ALL {
        tips::hover(ui.radio_value(&mut ed.updater.mode, *m, m.label()), tips::update_tip(*m));
    }
    ui.label(
        RichText::new("Checks ask GitHub about once a day; nothing about you or your work is sent.").weak().small(),
    );
    ui.separator();
    if tips::hover(ui.button("Check now"), plain::CHECK_NOW).clicked() {
        ed.updater.show_window = true;
        ed.updater.check(crate::updates::now_secs());
    }
}

/// Update details: state, notes link, download / install / skip.
fn updates_window(ctx: &egui::Context, ed: &mut Editor) {
    use crate::updates::{InstallStep, Phase, install_step};
    let mut open = true;
    let mut action: Option<&str> = None;
    egui::Window::new("Updates").open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
        ui.label(format!("You have OxyBrush {}.", env!("CARGO_PKG_VERSION")));
        if ed.updater.managed_by_flatpak() {
            ui.label("This copy is installed with Flatpak, which keeps it up to date. Run:");
            ui.label(RichText::new("flatpak update io.github.crisprintsstuff.OxyBrush").monospace());
            return;
        }
        if crate::updates::AVAILABLE {
            update_channel_selector(ui, ed);
        }
        ui.add_space(4.0);
        ui.label(RichText::new(ed.updater.summary()).strong());
        if let Phase::Downloading { received, total, .. } = &ed.updater.phase {
            let fraction = if *total > 0 { *received as f32 / *total as f32 } else { 0.0 };
            ui.add(egui::ProgressBar::new(fraction).show_percentage());
        }
        if ed.updater.busy() {
            ui.spinner();
        }
        ui.add_space(6.0);
        let phase = ed.updater.phase.clone();
        ui.horizontal_wrapped(|ui| {
            match &phase {
                Phase::Available(u) => {
                    tips::hover(ui.hyperlink_to("Release notes", &u.release.page_url), plain::RELEASE_NOTES);
                    if u.downloadable() {
                        if tips::hover(ui.button("Download"), tips::download_tip(&crate::updates::download_dir(ed.updater.channel))).clicked() {
                            action = Some("download");
                        }
                    } else {
                        tips::hover(ui.hyperlink_to("Download page", &u.release.page_url), plain::RELEASE_NOTES);
                    }
                    if tips::hover(ui.button("Skip this version"), plain::SKIP_VERSION).clicked() {
                        action = Some("skip");
                    }
                }
                Phase::Ready { update, path } => {
                    let step = install_step(ed.updater.kind, path.clone());
                    if let InstallStep::ShowFile { how, .. } = &step {
                        ui.label(RichText::new(*how).italics());
                    }
                    tips::hover(ui.hyperlink_to("Release notes", &update.release.page_url), plain::RELEASE_NOTES);
                    let (label, tip) = match &step {
                        InstallStep::RunInstaller(_) => ("Install and restart", plain::INSTALL),
                        InstallStep::ShowFile { .. } => ("Open download folder", plain::SHOW_FILE),
                    };
                    if tips::hover(ui.button(RichText::new(label).strong()), tip).clicked() {
                        action = Some("install");
                    }
                    if tips::hover(ui.button("Skip this version"), plain::SKIP_VERSION).clicked() {
                        action = Some("skip");
                    }
                }
                _ => {
                    if tips::hover(ui.add_enabled(!ed.updater.busy(), egui::Button::new("Check now")), plain::CHECK_NOW)
                        .clicked()
                    {
                        action = Some("check");
                    }
                }
            }
        });
        ui.add_space(6.0);
        ui.separator();
        ui.label("Automatic checks");
        for m in crate::settings::UpdateMode::ALL {
            tips::hover(ui.radio_value(&mut ed.updater.mode, *m, m.label()), tips::update_tip(*m));
        }
        ui.label(
            RichText::new(
                "OxyBrush only connects to GitHub when checks are on or you click Check now. Downloads are verified (SHA-256) before you can install them.",
            )
            .weak()
            .small(),
        );
    });
    match action {
        Some("check") => ed.updater.check(crate::updates::now_secs()),
        Some("download") => ed.updater.download(),
        Some("skip") => {
            ed.updater.skip_offered();
            ed.status = "This version will not be offered again".into();
        }
        Some("install") => {
            if let Phase::Ready { path, .. } = ed.updater.phase.clone() {
                match install_step(ed.updater.kind, path) {
                    InstallStep::RunInstaller(exe) => match std::process::Command::new(&exe).spawn() {
                        Ok(_) => {
                            ed.status = "Installer started; OxyBrush will close (you'll be asked to save first)".into();
                            ed.request(Pending::Quit);
                        }
                        Err(e) => ed.status = format!("Could not start the installer: {e}"),
                    },
                    InstallStep::ShowFile { folder, how } => {
                        crate::support::open_folder(&folder);
                        ed.status = how.into();
                    }
                }
            }
        }
        _ => {}
    }
    if !open {
        ed.updater.show_window = false;
    }
}

/// Startup window: starter shapes, open/import, and the basics.
fn welcome(ctx: &egui::Context, ed: &mut Editor, action: &mut Option<UiAction>) {
    let mut open = true;
    let mut close = false;
    egui::Window::new("Welcome to OxyBrush")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .show(ctx, |ui| {
            ui.label(RichText::new("Sculpt digital clay. Pick a starting shape, or open your work.").size(15.0));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                for (icon, title, sub, which, cmd) in [
                    (Icon::Sphere, "Sphere", "Heads, creatures", "sphere", Cmd::NewSphere),
                    (Icon::Cube, "Cube", "Hard surfaces", "cube", Cmd::NewCube),
                    (Icon::Plane, "Plane", "Reliefs, tiles", "plane", Cmd::NewPlane),
                    (Icon::Human, "Female", "Human base mesh", "human_female", Cmd::NewHumanFemale),
                    (Icon::Human, "Male", "Human base mesh", "human_male", Cmd::NewHumanMale),
                    (Icon::Empty, "Empty", "Start from nothing", "empty", Cmd::NewEmpty),
                ] {
                    if widgets::card(ui, icon, title, sub, &cmd.tip()).clicked() {
                        ed.request(Pending::New(which));
                        close = true;
                    }
                }
                if widgets::card(ui, Icon::Open, "Open…", "A .oxb project", &Cmd::Open.tip()).clicked() {
                    *action = Some(UiAction::Open);
                    close = true;
                }
                if widgets::card(ui, Icon::Import, "Import…", "OBJ or STL mesh", &Cmd::Import.tip()).clicked() {
                    *action = Some(UiAction::Import);
                    close = true;
                }
            });
            if !ed.recent_files.is_empty() {
                ui.add_space(10.0);
                ui.label(RichText::new("Recent").strong().size(14.0));
                let mut chosen = None;
                ui.horizontal_wrapped(|ui| {
                    for p in ed.recent_files.iter().take(5) {
                        let name =
                            p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned());
                        if tips::hover(ui.button(name), tips::recent_tip(p)).clicked() {
                            chosen = Some(p.clone());
                        }
                    }
                });
                if let Some(p) = chosen {
                    ed.open_recent(&p);
                    close = true;
                }
            }
            ui.add_space(12.0);
            ui.label(RichText::new("The basics").strong().size(14.0));
            ui.add_space(2.0);
            egui::Grid::new("welcome_basics").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
                for (keys, what) in [
                    (&["Drag on model"][..], "Sculpt with the current brush"),
                    (&["Drag empty space"][..], "Orbit around the model"),
                    (&["Right-drag", "Wheel"][..], "Pan and zoom"),
                    (&["Shift", "Ctrl", "Alt"][..], "Hold to smooth, mask or invert"),
                    (&["[", "]"][..], "Brush smaller / larger"),
                    (&["1", "…", "0"][..], "Pick a brush"),
                    (&["Ctrl+D"][..], "Add a subdivision level for more detail"),
                    (&["Ctrl+K"][..], "Find any command"),
                    (&["Hover or hold"][..], "Read what a control does"),
                    (&["F1", "F2"][..], "All shortcuts, the guide"),
                ] {
                    ui.horizontal(|ui| {
                        for k in keys {
                            widgets::keycap(ui, k);
                        }
                    });
                    ui.label(what);
                    ui.end_row();
                }
            });
            ui.add_space(10.0);
            ui.label(RichText::new("Layout").strong().size(14.0));
            ui.horizontal(|ui| {
                for l in UiLayout::ALL {
                    tips::hover(ui.selectable_value(&mut ed.layout, l, l.label()), l.description());
                }
            });
            ui.label(RichText::new(ed.layout.description()).weak().small());
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let start = egui::Button::new(RichText::new("Start sculpting").strong().color(Color32::WHITE))
                    .fill(ed.accent_color())
                    .min_size(egui::vec2(140.0, 30.0));
                if tips::hover(ui.add(start), plain::START).clicked() {
                    close = true;
                }
                tips::check_plain(ui, &mut ed.welcome_at_startup, "Show at startup", plain::SHOW_AT_STARTUP);
                ui.label(
                    RichText::new("Reopen from Help > Welcome screen; change the layout in Settings.").weak().small(),
                );
            });
        });
    if close || !open {
        ed.show_welcome = false;
    }
}

fn surface_cursor_checkbox(ui: &mut Ui, ed: &mut Editor) {
    let before = ed.surface_cursor;
    ui.checkbox(&mut ed.surface_cursor, "Align cursor to surface").on_hover_text(plain::SURFACE_CURSOR);
    if before && !ed.surface_cursor {
        ed.forget_cursor_plane();
    }
}

/// Orthonormal axes in the plane perpendicular to `normal`. `up_hint` keeps
/// them from spinning as the normal changes a little.
fn tangent_basis(normal: Vec3, up_hint: Vec3) -> (Vec3, Vec3) {
    let n = normal.normalize_or(Vec3::Z);
    let mut tangent = up_hint.cross(n);
    if tangent.length_squared() < 1e-8 {
        tangent = n.any_orthonormal_vector();
    }
    let tangent = tangent.normalize_or(Vec3::X);
    let bitangent = n.cross(tangent).normalize_or(Vec3::Y);
    (tangent, bitangent)
}

/// `segments` points of a circle of `radius` around `center`, in the plane
/// perpendicular to `normal`.
fn surface_circle(center: Vec3, normal: Vec3, radius: f32, up_hint: Vec3, segments: usize) -> Vec<Vec3> {
    let (t, b) = tangent_basis(normal, up_hint);
    let nseg = segments.max(3);
    (0..nseg)
        .map(|i| {
            let a = i as f32 / nseg as f32 * std::f32::consts::TAU;
            center + (t * a.cos() + b * a.sin()) * radius
        })
        .collect()
}

fn remesh_density_divisions(ed: &Editor, extent: Vec3) -> u32 {
    let (cells, reference) = if ed.remesh_density_uses_oxyremesh {
        let max_extent = extent.max_element().max(1e-6);
        // Approximate the OxyRemesh spacing from the bounds area and face budget.
        let area = (2.0 * (extent.x * extent.y + extent.y * extent.z + extent.z * extent.x)).max(1e-8);
        let face_budget = (ed.oxyremesh_target_faces as f32 / 4.0).max(4.0);
        (max_extent / (area / face_budget).sqrt().max(1e-6), 3.0)
    } else {
        (ed.remesh_resolution as f32, 32.0)
    };
    // A logarithmic display keeps all supported voxel resolutions distinguishable
    // without drawing hundreds of overlapping lines at ordinary zoom levels.
    (8.0 + 8.0 * (cells.max(1.0) / reference).log2()).round().clamp(2.0, 48.0) as u32
}

/// Show a fixed integer multiple of the real voxel pitch. Bound the
/// number of lines even if a scale drag exceeds the allowed job size.
fn voxel_preview_step(ed: &Editor, extent: Vec3) -> Option<f32> {
    let h = ed.voxel_size()?;
    let divisions = remesh_density_divisions(ed, extent);
    let stride = (ed.remesh_resolution as f32 / divisions as f32).ceil().max(1.0);
    let limit = (extent.max_element() / h / 128.0).ceil();
    let step = h * stride.max(limit);
    (step.is_finite() && step > 0.0).then_some(step)
}

/// Remesh / OxyRemesh density preview (#552): a wire grid of the current
/// voxel (or field-cell) size drawn on the active piece's bounds.
fn remesh_density_overlay(ui: &egui::Ui, ed: &mut Editor, canvas: egui::Rect) {
    if !ed.show_remesh_density || ed.show_welcome {
        return;
    }
    if !ed.remesh_density_uses_oxyremesh {
        ed.remember_remesh_extent(ed.scene.active_index());
    }
    let Some(piece) = ed.scene.try_active() else { return };
    if !piece.visible {
        return;
    }
    let bounds = piece.mesh.bounds();
    let extent = bounds.extent();
    let painter = ui.painter().with_clip_rect(canvas);
    let stroke = egui::Stroke::new(1.0, egui::Color32::from_rgba_unmultiplied(120, 200, 255, 90));
    let line = |a: Vec3, b: Vec3| {
        if let (Some(pa), Some(pb)) = (project_point(ed, a), project_point(ed, b)) {
            painter.line_segment([pa, pb], stroke);
        }
    };
    // Three face-aligned grids through the AABB (xy / xz / yz slices at mid).
    let mid = bounds.center();
    let divisions = remesh_density_divisions(ed, extent);
    let voxel_step = voxel_preview_step(ed, extent);
    for axis in 0..3 {
        let draw_slice = |value| {
            for along in [(axis + 1) % 3, (axis + 2) % 3] {
                let mut a = mid;
                a[axis] = value;
                a[along] = bounds.min[along];
                let mut b = a;
                b[along] = bounds.max[along];
                line(a, b);
            }
        };
        if ed.remesh_density_uses_oxyremesh {
            for i in 0..=divisions {
                draw_slice(bounds.min[axis] + extent[axis] * (i as f32 / divisions as f32));
            }
        } else if let Some(step) = voxel_step {
            let half = (0.5 * extent[axis] / step).floor() as i32;
            for i in -half..=half {
                draw_slice(mid[axis] + i as f32 * step);
            }
        }
    }
}

pub(crate) fn project_point(ed: &Editor, p: Vec3) -> Option<egui::Pos2> {
    let vp = Vec2::new(ed.canvas[2].max(1.0), ed.canvas[3].max(1.0));
    let s = ed.camera.project(p, vp)?;
    let w = s + Vec2::new(ed.canvas[0], ed.canvas[1]);
    let ppp = ed.pixels_per_point.max(0.1);
    let pos = egui::pos2(w.x / ppp, w.y / ppp);
    (pos.x.is_finite() && pos.y.is_finite()).then_some(pos)
}

fn project_points(ed: &Editor, world: &[Vec3]) -> Option<Vec<egui::Pos2>> {
    let mut out = Vec::with_capacity(world.len());
    for &p in world {
        out.push(project_point(ed, p)?);
    }
    // A ring that crosses the near plane projects to a streak across the view.
    if let Some(origin) = out.first()
        && out.iter().any(|p| p.distance(*origin) > 10_000.0)
    {
        return None;
    }
    Some(out)
}

/// Draw the brush mark in the surface tangent plane. False means the caller
/// should draw the ordinary screen-aligned mark: the option is off, the ray
/// misses the model, or the ring cannot be projected.
fn try_draw_surface_cursor(
    painter: &egui::Painter,
    ed: &mut Editor,
    center_px: Vec2,
    radius_pt: f32,
    color: Color32,
    inner: bool,
) -> bool {
    if !ed.surface_cursor {
        ed.forget_cursor_plane();
        return false;
    }
    let Some(plane) = ed.cursor_plane(center_px, radius_pt) else { return false };
    let up = ed.camera.up();
    let outer_world = surface_circle(plane.point, plane.normal, plane.radius, up, 48);
    let Some(outer) = project_points(ed, &outer_world) else { return false };
    painter.add(egui::Shape::closed_line(outer, EStroke::new(1.5, color)));
    if inner {
        let inner_world = surface_circle(plane.point, plane.normal, plane.radius * ed.focal_ring(), up, 48);
        if let Some(inner_pts) = project_points(ed, &inner_world) {
            painter.add(egui::Shape::closed_line(inner_pts, EStroke::new(1.0, color.linear_multiply(0.45))));
        }
    }
    if let Some(center) = project_point(ed, plane.point) {
        // A short tick along the normal. Skip it when the surface faces the
        // camera and the tick would be a dot on top of the centre.
        let tip = plane.point + plane.normal.normalize_or(Vec3::Z) * (plane.radius * 0.55);
        if let Some(end) = project_point(ed, tip)
            && center.distance(end) >= 6.0
        {
            painter.line_segment([center, end], EStroke::new(1.25, color.linear_multiply(0.85)));
        }
        painter.circle_filled(center, 1.5, color);
    }
    true
}

fn paint_screen_cursor(painter: &egui::Painter, pos: egui::Pos2, radius_pt: f32, ring: f32, color: Color32) {
    painter.circle_stroke(pos, radius_pt, EStroke::new(1.5, color));
    // Inner ring marks where the falloff reaches ~50% (moved by focal shift).
    painter.circle_stroke(pos, radius_pt * ring, EStroke::new(1.0, color.linear_multiply(0.45)));
    painter.circle_filled(pos, 1.5, color);
}

/// Outline each mirror plane across the active piece for a moment after it
/// is turned on or the centre moves, so it's clear where mirroring happens.
fn draw_symmetry_planes(ui: &Ui, ed: &mut Editor, canvas: egui::Rect) {
    let alpha = ed.symmetry_flash();
    if alpha <= 0.0 || ed.show_welcome {
        return;
    }
    ui.ctx().request_repaint();
    let c = ed.symmetry_center();
    let Some(b) = ed.scene.try_active().map(|p| p.mesh.bounds()) else { return };
    // Reach a little past the piece on every side, around the centre.
    let half = (b.max - c).max(c - b.min) * 1.1;
    let painter = ui.painter().with_clip_rect(canvas);
    let accent = ed.accent_color();
    for (on, axis) in [(ed.symmetry().x, 0usize), (ed.symmetry().y, 1), (ed.symmetry().z, 2)] {
        if !on {
            continue;
        }
        let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
        let corner = |su: f32, sv: f32| {
            let mut p = c;
            p[u] += su * half[u];
            p[v] += sv * half[v];
            p
        };
        let world = [corner(-1.0, -1.0), corner(1.0, -1.0), corner(1.0, 1.0), corner(-1.0, 1.0)];
        let Some(pts) = project_points(ed, &world) else { continue };
        painter.add(egui::Shape::convex_polygon(pts.clone(), accent.linear_multiply(0.08 * alpha), EStroke::NONE));
        painter.add(egui::Shape::closed_line(pts, EStroke::new(1.5, accent.linear_multiply(0.9 * alpha))));
    }
}

fn draw_symmetry_indicators(painter: &egui::Painter, ed: &Editor, canvas: egui::Rect, pointer_px: Vec2) {
    if !ed.symmetry().is_active() {
        return;
    }
    let Some(hit) = ed.surface_hit_at(pointer_px) else { return };
    let transforms = ed.symmetry().transforms();
    if transforms.len() <= 1 {
        return;
    }
    let accent = ed.accent_color();
    let center = ed.symmetry_center();
    for transform in &transforms[1..] {
        let sym_pos = center + *transform * (hit.point - center);
        if let Some(screen_pos) = project_point(ed, sym_pos)
            && canvas.contains(screen_pos)
        {
            let sym_norm = *transform * hit.normal;
            let view_dir = (sym_pos - ed.camera.eye()).normalize_or(Vec3::Z);
            let facing = sym_norm.dot(-view_dir) > -0.2;
            let alpha = if facing { 0.95 } else { 0.4 };
            let col = accent.linear_multiply(alpha);
            painter.circle_filled(screen_pos, 3.0, col);
            painter.circle_stroke(screen_pos, 3.5, EStroke::new(1.0, Color32::from_black_alpha(180)));
        }
    }
}

/// The curve stroke being drawn or adjusted: its line and control points.
fn draw_curve(ui: &Ui, ed: &Editor, canvas: egui::Rect) {
    let painter = ui.painter_at(canvas);
    let ppp = ed.pixels_per_point.max(0.1);
    let accent = ui.visuals().selection.stroke.color;
    let to_ui = |p: Vec2| egui::pos2(p.x, p.y) / ppp;
    if let Drag::CurveDraw { points, .. } = &ed.drag {
        let line: Vec<egui::Pos2> = points.iter().map(|&p| to_ui(p)).collect();
        painter.add(egui::Shape::line(line, EStroke::new(1.5, accent.linear_multiply(0.8))));
        return;
    }
    // Holding still during a freehand stroke: a ring fills up until the
    // stroke turns into a curve. Keep repainting so it can.
    if let Some(t) = ed.hold_progress(std::time::Instant::now()) {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(30));
        if let (Some(p), true) = (ed.pointer, t > 0.25) {
            let centre = to_ui(p);
            let r = 11.0;
            let frac = ((t - 0.25) / 0.75).clamp(0.0, 1.0);
            let n = (frac * 40.0).ceil().max(1.0) as usize;
            let arc: Vec<egui::Pos2> = (0..=n)
                .map(|i| {
                    let a = -std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * frac * i as f32 / n as f32;
                    centre + egui::vec2(a.cos(), a.sin()) * r
                })
                .collect();
            painter.add(egui::Shape::line(arc, EStroke::new(2.5, accent)));
        }
    }
    let Some(c) = &ed.curve else { return };
    let origin = Vec2::new(ed.canvas[0], ed.canvas[1]);
    let size = ed.canvas_size();
    let project = |q: Vec3| ed.camera.project(q, size).map(|s| to_ui(s + origin));
    let step = (ed.brush_radius_pt * 0.25).max(1.0) * ed.curve_world_per_pt();
    // Curve Move: where the curve was drawn, faintly, once it has moved.
    if c.kind == BrushKind::CurveMove && c.rest != c.points {
        let rest: Vec<egui::Pos2> = crate::editor::curve_points(&c.rest, c.closed, step)
            .into_iter()
            .filter_map(|(q, _, _, _)| project(q))
            .collect();
        painter.add(egui::Shape::dashed_line(&rest, EStroke::new(1.0, accent.linear_multiply(0.5)), 6.0, 4.0));
    }
    let line: Vec<egui::Pos2> = crate::editor::curve_points(&c.points, c.closed, step)
        .into_iter()
        .filter_map(|(q, _, _, _)| project(q))
        .collect();
    painter.add(egui::Shape::line(line.clone(), EStroke::new(3.0, Color32::from_black_alpha(110))));
    painter.add(egui::Shape::line(line, EStroke::new(1.5, accent)));
    let held = match ed.drag {
        Drag::CurveHandle { index } => Some(index),
        _ => None,
    };
    let last = c.points.len().saturating_sub(1);
    for (i, (q, _)) in c.points.iter().enumerate() {
        if let Some(p) = project(*q) {
            let selected = c.selected == Some(i);
            // The selected point shows the brush size there.
            if selected && let Some(r) = ed.curve_point_radius_px(i) {
                painter.circle_stroke(p, r / ppp, EStroke::new(1.5, accent));
            }
            let r = if held == Some(i) || selected { 6.5 } else { 5.0 };
            let end = !c.closed && (i == 0 || i == last);
            painter.circle_filled(p, r + 1.5, Color32::from_black_alpha(140));
            painter.circle_filled(p, r, if end { accent } else { Color32::WHITE });
            if selected {
                painter.circle_stroke(p, r + 3.0, EStroke::new(1.5, Color32::WHITE));
            }
        }
    }
}

/// "Edit this stroke as a curve?" (Hold to adjust, with Ask first on).
fn hold_offer_window(ctx: &egui::Context, ed: &mut Editor) {
    let (enter, esc) = ctx.input(|i| (i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Escape)));
    let mut answer = if enter && !ctx.egui_wants_keyboard_input() {
        Some(true)
    } else if esc {
        Some(false)
    } else {
        None
    };
    egui::Window::new("Curve stroke?")
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 72.0))
        .show(ctx, |ui| {
            ui.label("Edit this stroke as a curve?");
            ui.horizontal(|ui| {
                if tips::hover(ui.button("Yes"), plain::HOLD_YES).clicked() {
                    answer = Some(true);
                }
                if tips::hover(ui.button("No"), plain::HOLD_NO).clicked() {
                    answer = Some(false);
                }
            });
        });
    if let Some(yes) = answer {
        ed.answer_hold_offer(yes);
    }
}

/// Fades and Accept / Cancel for the curve stroke. Enter accepts, Esc cancels.
fn curve_window(ctx: &egui::Context, ed: &mut Editor) {
    let (enter, esc) = ctx.input(|i| (i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Escape)));
    let mut accept = enter && !ctx.egui_wants_keyboard_input();
    let mut cancel = esc;
    let moving = ed.curve.as_ref().is_some_and(|c| c.kind == BrushKind::CurveMove);
    egui::Window::new(if moving { "Curve Move" } else { "Curve stroke" })
        .collapsible(false)
        .resizable(false)
        .pivot(egui::Align2::CENTER_BOTTOM)
        .default_pos(ctx.content_rect().center_bottom() - egui::vec2(0.0, 48.0))
        .show(ctx, |ui| {
            ui.label(RichText::new(if moving { plain::MOVE_HELP } else { plain::CURVE_HELP }).weak().small());
            ui.add_space(4.0);
            let doc = &mut ed.documents[ed.active_document];
            let Some(c) = doc.curve.as_mut() else { return };
            let mut dragging = false;
            egui::Grid::new("curve_grid").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                let pct = |v: f64, _: std::ops::RangeInclusive<usize>| format!("{:.0}%", v * 100.0);
                ui.label("Closed");
                let can_close = c.points.len() >= 3;
                tips::hover(
                    ui.add_enabled(can_close, egui::Checkbox::new(&mut c.closed, "Join the ends")),
                    plain::CURVE_CLOSED,
                );
                ui.end_row();
                if !c.closed && !moving {
                    ui.label("Fade in");
                    let r =
                        ui.add(crate::widgets::Bar(egui::Slider::new(&mut c.fade_in, 0.0..=0.5).custom_formatter(pct)));
                    dragging |= r.dragged();
                    tips::hover(r, plain::CURVE_FADE);
                    ui.end_row();
                    ui.label("Fade out");
                    let r = ui
                        .add(crate::widgets::Bar(egui::Slider::new(&mut c.fade_out, 0.0..=0.5).custom_formatter(pct)));
                    dragging |= r.dragged();
                    tips::hover(r, plain::CURVE_FADE);
                    ui.end_row();
                }
                if let Some(i) = c.selected.filter(|&i| i < c.weights.len()) {
                    let w = &mut c.weights[i];
                    ui.label(if moving { "Point reach" } else { "Point size" });
                    let r = ui.add(crate::widgets::Bar(
                        egui::Slider::new(&mut w.0, 0.1..=3.0).logarithmic(true).custom_formatter(pct),
                    ));
                    dragging |= r.dragged();
                    tips::hover(r, if moving { plain::MOVE_POINT_REACH } else { plain::CURVE_POINT_SIZE });
                    ui.end_row();
                    ui.label("Point strength");
                    // The model can't follow more than all the way.
                    let top = if moving { 1.0 } else { 2.0 };
                    let r = ui.add(crate::widgets::Bar(egui::Slider::new(&mut w.1, 0.0..=top).custom_formatter(pct)));
                    dragging |= r.dragged();
                    tips::hover(r, if moving { plain::MOVE_POINT_STRENGTH } else { plain::CURVE_POINT_STRENGTH });
                    ui.end_row();
                }
            });
            c.ui_dragging = dragging;
            if c.selected.is_none() {
                ui.label(RichText::new(if moving { plain::MOVE_SELECT } else { plain::CURVE_SELECT }).weak().small());
            }
            if !moving {
                doc.curve_fade_in = c.fade_in;
                doc.curve_fade_out = c.fade_out;
            }
            ui.label(RichText::new(if moving { plain::MOVE_SIZE } else { plain::CURVE_SIZE }).weak().small());
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let tip = if moving { plain::MOVE_ACCEPT } else { plain::CURVE_ACCEPT };
                accept |= tips::hover(ui.button("Accept"), tip).clicked();
                if moving
                    && tips::hover(ui.add_enabled(c.points != c.rest, egui::Button::new("Reset")), plain::MOVE_RESET)
                        .clicked()
                {
                    c.points = c.rest.clone();
                }
                cancel |= tips::hover(ui.button("Cancel"), plain::CURVE_CANCEL).clicked();
            });
        });
    if cancel {
        ed.cancel_curve();
    } else if accept {
        ed.accept_curve();
    }
}

/// The colour a masking or visibility selection is drawn in.
fn select_color(action: crate::editor::SelectAction) -> Color32 {
    match action {
        crate::editor::SelectAction::Mask => Color32::from_rgb(110, 150, 255),
        crate::editor::SelectAction::Unmask => Color32::from_rgb(200, 200, 255),
        crate::editor::SelectAction::ShowOnly => Color32::from_rgb(230, 230, 120),
        crate::editor::SelectAction::Hide => Color32::from_rgb(240, 120, 100),
        crate::editor::SelectAction::PaintGroup { .. } => Color32::from_rgb(238, 158, 81),
    }
}

/// A curve selection being clicked out: its points, the line on to the
/// pointer, its ends carried on to the edge of the view, and ticks on the
/// side it will select (Alt shows the other side). Enter applies,
/// Backspace takes the last point back.
fn draw_select_curve(ui: &Ui, ed: &mut Editor, canvas: egui::Rect) {
    if ed.select_curve.is_none() {
        return;
    }
    if !ui.ctx().egui_wants_keyboard_input() {
        if ui.ctx().input(|i| i.key_pressed(egui::Key::Enter)) {
            let other = ed.modifiers.alt;
            ed.select_curve_apply(other);
            return;
        }
        if ui.ctx().input(|i| i.key_pressed(egui::Key::Backspace)) {
            ed.select_curve_back();
        }
    }
    let Some(curve) = ed.select_curve.clone() else { return };
    let ppp = ed.pixels_per_point.max(0.1);
    let to_pt = |v: glam::Vec2| egui::pos2(v.x / ppp, v.y / ppp);
    // The clicked points and the pointer as the next one, along the curve
    // (straight between corners, bending through smooth points).
    let (mut points, mut smooth) = (curve.points.clone(), curve.smooth.clone());
    if let Some(p) = ed.pointer.filter(|_| ed.pointer_in_canvas())
        && points.last().is_none_or(|l| l.distance(p) > 1.0)
    {
        points.push(p);
        smooth.push(false);
    }
    let pts = crate::select_shapes::curve_path(&points, &smooth);
    let painter = ui.painter().with_clip_rect(canvas);
    let c = match curve.target {
        crate::editor::CurveSelectionTarget::Selection(action) => select_color(action),
        crate::editor::CurveSelectionTarget::Cutter { .. } => Color32::from_rgb(255, 142, 96),
    };
    let stroke = EStroke::new(1.5, c);
    for pair in pts.windows(2) {
        painter.line_segment([to_pt(pair[0]), to_pt(pair[1])], stroke);
    }
    for (&p, &s) in curve.points.iter().zip(&curve.smooth) {
        if s {
            // A smooth point: round and hollow; a corner: a filled dot.
            painter.circle_stroke(to_pt(p), 4.0, EStroke::new(1.5, c));
        } else {
            painter.circle_filled(to_pt(p), 3.5, c);
        }
    }
    if pts.len() >= 2 {
        let faint = EStroke::new(1.0, c.linear_multiply(0.5));
        let far = 4000.0;
        let limited =
            ed.cut_limit_segment && matches!(curve.target, crate::editor::CurveSelectionTarget::Cutter { .. });
        if limited {
            if let Some(limit) = crate::select_shapes::SegmentLimit::new(&pts, ed.modifiers.alt) {
                for p in [pts[0], pts[pts.len() - 1]] {
                    painter.line_segment([to_pt(p), to_pt(p + limit.side * far)], faint);
                }
            }
        } else {
            let (a, b) = (pts[0], pts[1]);
            let d = (b - a).normalize_or_zero();
            painter.line_segment([to_pt(a), to_pt(a - d * far)], faint);
            let (y, z) = (pts[pts.len() - 2], pts[pts.len() - 1]);
            let d = (z - y).normalize_or_zero();
            painter.line_segment([to_pt(z), to_pt(z + d * far)], faint);
        }
        // Ticks toward the side it selects: the right as you draw (y down).
        let flip = if ed.modifiers.alt { -1.0 } else { 1.0 };
        // A tick every few samples along the curve.
        let step = (pts.len() / 8).max(1);
        for pair in pts.windows(2).step_by(step) {
            let d = (pair[1] - pair[0]).normalize_or_zero();
            let n = glam::Vec2::new(-d.y, d.x) * flip;
            let mid = (pair[0] + pair[1]) * 0.5;
            let tick = EStroke::new(2.5, c);
            painter.line_segment([to_pt(mid), to_pt(mid + n * 16.0 * ppp)], tick);
            painter.circle_filled(to_pt(mid + n * 16.0 * ppp), 2.5, c);
        }
    }
}

fn draw_poly_area_outline(ui: &Ui, ed: &Editor, canvas: egui::Rect) {
    let Drag::PolyAreaSelect { points, shape, .. } = &ed.drag else { return };
    if points.len() < 2 {
        return;
    }
    let outline = crate::select_shapes::select_outline(*shape, points);
    let ppp = ed.pixels_per_point;
    let [x, y, w, h] = ed.canvas;
    let pane = egui::Rect::from_min_size(egui::pos2(x, y) / ppp, egui::vec2(w, h) / ppp);
    ui.painter_at(canvas.intersect(pane)).add(egui::Shape::closed_line(
        outline.into_iter().map(|p| egui::pos2(p.x, p.y) / ppp).collect(),
        EStroke::new(1.5, Color32::from_rgb(80, 180, 255)),
    ));
}

fn draw_brush_cursor(ui: &Ui, ed: &mut Editor, canvas: egui::Rect) {
    if let Some(review) = ed.current_patch_preview() {
        if let Some(radius) = review.brush_radius()
            && let Some(p) = ed.pointer
            && crate::oxymorph::ComparePane::at(ed.canvas_full, p) == Some(crate::oxymorph::ComparePane::Mix)
        {
            ui.painter_at(canvas).circle_stroke(
                egui::pos2(p.x / ed.pixels_per_point, p.y / ed.pixels_per_point),
                radius,
                EStroke::new(1.5, ed.accent_color()),
            );
        }
        return;
    }
    if ed.retopo.is_some()
        || ed.poly_edit.is_some()
        || ed.select_curve.is_some()
        || ed.scene.try_active().is_some_and(oxy_doc::Piece::is_armature)
    {
        return;
    }
    if size_slider_ring(ui, ed, canvas) {
        return;
    }
    let Some(p) = ed.pointer else { return };
    let comparison = ed.oxymorph_comparison().map(|(pane, _)| pane);
    let mut hovered = None;
    let canvas = if let Some(active) = comparison {
        use crate::oxymorph::ComparePane;
        let hover = if matches!(ed.drag, Drag::None) {
            let Some(pane) = ComparePane::at(ed.canvas_full, p) else { return };
            pane
        } else {
            active
        };
        hovered = Some(hover);
        let ppp = ed.pixels_per_point;
        let [x, y, w, h] = hover.rect(ed.canvas_full);
        canvas.intersect(egui::Rect::from_min_size(egui::pos2(x, y) / ppp, egui::vec2(w, h) / ppp))
    } else if ed.pointer_in_canvas() {
        canvas
    } else {
        return;
    };
    let pos = egui::pos2(p.x, p.y) / ed.pixels_per_point;
    if !canvas.contains(pos) || ui.ctx().is_pointer_over_egui() {
        return;
    }
    if (ed.uv_picking() || ed.uv_draft_active() || ed.uv_seam_wire_piece().is_some()) && matches!(ed.drag, Drag::None) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        ed.uv_seam_hover(ui, canvas, p);
        return;
    }
    match ed.drag {
        Drag::Orbit => ui.ctx().set_cursor_icon(egui::CursorIcon::AllScroll),
        Drag::Pan => ui.ctx().set_cursor_icon(egui::CursorIcon::Move),
        Drag::Zoom => ui.ctx().set_cursor_icon(egui::CursorIcon::ZoomIn),
        _ => ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair),
    }
    if matches!(ed.drag, Drag::Orbit | Drag::Pan | Drag::Zoom) {
        return;
    }
    let painter = ui.painter().with_clip_rect(canvas);

    if hovered.map_or_else(|| ed.oxymorph_mix_focused(), |pane| pane == crate::oxymorph::ComparePane::Mix) {
        if let Some((_, radius, color)) = ed.oxymorph_brush() {
            painter.circle_stroke(pos, radius, EStroke::new(1.5, color));
        } else {
            ui.ctx().set_cursor_icon(egui::CursorIcon::AllScroll);
        }
        return;
    }
    if hovered != comparison {
        painter.circle_stroke(pos, ed.brush_radius_pt, EStroke::new(1.0, ed.accent_color()));
        return;
    }
    if ed.weight_gesture_active() {
        if let Drag::RigWeight(stroke) = &ed.drag
            && let Some(outline) = stroke.region_outline()
        {
            let points = outline.into_iter().map(|p| egui::pos2(p.x, p.y) / ed.pixels_per_point).collect();
            painter.add(egui::Shape::closed_line(points, EStroke::new(1.5, ed.accent_color())));
        }
        return;
    }

    if ed.texture_paint_active() && !ed.brush_roles().ctrl {
        if ed.texture_retouch.tool == crate::texture_retouch::Tool::Eyedropper {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
            return;
        }
        crate::texture_retouch::draw_source(&painter, ed, canvas);
        if !ed.hide_cursor_during_stroke || !matches!(ed.drag, Drag::TexturePaint(_) | Drag::ProjectionPaint) {
            painter.circle_stroke(pos, ed.brush_radius_pt, EStroke::new(1.0, ed.accent_color()));
        }
        return;
    }

    // Draw symmetry reflection indicators on the active sculpt surface
    draw_symmetry_indicators(&painter, ed, canvas, p);

    // Hide circular brush ring while actively performing a stroke to give an unobstructed view of the sculpt
    // (The Insert Primitive and cut previews are not "the circle": they must
    // stay visible, or the tools give no feedback until release.)
    if matches!(ed.drag, Drag::Stroke { .. }) && ed.hide_cursor_during_stroke {
        return;
    }
    let to_pt = |v: glam::Vec2| egui::pos2(v.x, v.y) / ed.pixels_per_point;
    // Copy what the drag needs before any `&mut ed` call. Matching on
    // `ed.drag` holds a borrow that the surface cursor cannot share.
    enum Mark {
        Select { points: Vec<Vec2>, shape: crate::editor::SelectShape, action: crate::editor::SelectAction },
        Deferred { mode: StrokeMode, kind: BrushKind, start: Vec2, peak_pressure: Option<f32> },
        MaskGesture { start: Vec2 },
        InsertPrimitive { start_pixel: Vec2 },
        CurveCut { kind: BrushKind, start: Vec2, current: Vec2, offset: Vec2 },
        ShapeCut { kind: BrushKind, points: Vec<Vec2>, shape: crate::editor::SelectShape },
        Lazy(Vec2),
        Brush { kind: BrushKind, invert: bool },
    }
    let (fallback_kind, fallback_invert) = ed.effective_brush();
    let mark = match &ed.drag {
        Drag::Select { points, shape, action, .. } => {
            Mark::Select { points: points.clone(), shape: *shape, action: *action }
        }
        Drag::Deferred { mode, kind, start, peak_pressure, .. } => {
            Mark::Deferred { mode: *mode, kind: *kind, start: *start, peak_pressure: *peak_pressure }
        }
        Drag::MaskGesture { start } => Mark::MaskGesture { start: *start },
        Drag::InsertPrimitive { start_pixel, .. } => Mark::InsertPrimitive { start_pixel: *start_pixel },
        Drag::CurveCut { kind, start, current, offset, .. } => {
            Mark::CurveCut { kind: *kind, start: *start, current: *current, offset: *offset }
        }
        Drag::ShapeCut { kind, shape, points, .. } => {
            Mark::ShapeCut { kind: *kind, points: points.clone(), shape: *shape }
        }
        Drag::Stroke { lazy: Some(b), .. } => Mark::Lazy(*b),
        Drag::Stroke { stroke, .. } => Mark::Brush { kind: stroke.settings().kind, invert: false },
        _ => Mark::Brush { kind: fallback_kind, invert: fallback_invert },
    };
    match mark {
        Mark::Select { points, shape, action } => {
            let c = select_color(action);
            let stroke = EStroke::new(1.5, c);
            if matches!(shape, crate::editor::SelectShape::Circle | crate::editor::SelectShape::Ellipse) {
                let ends = [points[0], glam::Vec2::new(pos.x, pos.y) * ed.pixels_per_point];
                let ring: Vec<egui::Pos2> =
                    crate::select_shapes::select_outline(shape, &ends).into_iter().map(to_pt).collect();
                painter.add(egui::Shape::convex_polygon(ring, c.linear_multiply(0.08), stroke));
            } else if shape == crate::editor::SelectShape::Lasso {
                let mut pts: Vec<egui::Pos2> = points.iter().map(|&v| to_pt(v)).collect();
                pts.push(pos);
                painter.add(egui::Shape::closed_line(pts, stroke));
            } else {
                let rect = egui::Rect::from_two_pos(to_pt(points[0]), pos);
                painter.rect(rect, 0.0, c.linear_multiply(0.08), stroke, egui::StrokeKind::Middle);
            }
        }
        Mark::MaskGesture { start } => {
            painter.line_segment([to_pt(start), pos], EStroke::new(1.5, Color32::from_rgb(110, 150, 255)));
        }
        Mark::InsertPrimitive { start_pixel } => {
            // The primitive itself is drawn solid by the renderer
            // (`Editor::insert_preview`); here only the drag line from the anchor.
            painter.line_segment([to_pt(start_pixel), pos], EStroke::new(1.5, ed.accent_color()));
        }
        Mark::ShapeCut { kind, points, shape } => {
            let line_color = match kind {
                BrushKind::PlaneClip => Color32::from_rgb(255, 170, 40),
                BrushKind::LineSplit => Color32::from_rgb(80, 220, 120),
                BrushKind::CutAway => Color32::from_rgb(255, 80, 80),
                _ => Color32::WHITE,
            };
            let stroke = EStroke::new(2.0, line_color);
            let fill = line_color.linear_multiply(0.12);
            if matches!(shape, crate::editor::SelectShape::Circle | crate::editor::SelectShape::Ellipse)
                && !points.is_empty()
            {
                let ends = [points[0], glam::Vec2::new(pos.x, pos.y) * ed.pixels_per_point];
                let ring: Vec<egui::Pos2> =
                    crate::select_shapes::select_outline(shape, &ends).into_iter().map(to_pt).collect();
                painter.add(egui::Shape::convex_polygon(ring, fill, stroke));
            } else if shape == crate::editor::SelectShape::Lasso {
                let mut pts: Vec<egui::Pos2> = points.iter().map(|&v| to_pt(v)).collect();
                pts.push(pos);
                painter.add(egui::Shape::closed_line(pts, stroke));
            } else if !points.is_empty() {
                let rect = egui::Rect::from_two_pos(to_pt(points[0]), pos);
                painter.rect(rect, 0.0, fill, stroke, egui::StrokeKind::Middle);
            }
        }
        Mark::CurveCut { kind, start, current, offset } => {
            let p0 = start + offset;
            let p1 = current + offset;
            let s0 = to_pt(p0);
            let s1 = to_pt(p1);
            let line_color = match kind {
                BrushKind::PlaneClip => Color32::from_rgb(255, 170, 40),
                BrushKind::LineSplit => Color32::from_rgb(80, 220, 120),
                BrushKind::CutAway => Color32::from_rgb(255, 80, 80),
                _ => Color32::WHITE,
            };

            let delta = s1 - s0;
            let len = delta.length();
            if len > 2.0 {
                let mut n = egui::vec2(delta.y, -delta.x) / len;
                if ed.modifiers.alt {
                    n = -n;
                }
                if ed.cut_limit_segment {
                    let stroke = EStroke::new(1.0, line_color.linear_multiply(0.5));
                    let reach = canvas.size().length();
                    for point in [s0, s1] {
                        painter.line_segment([point, point + n * reach], stroke);
                    }
                }
                // Shaded region on the cut side
                let band = 60.0;
                let q0 = s0;
                let q1 = s1;
                let q2 = s1 + n * band;
                let q3 = s0 + n * band;

                let mut mesh = egui::Mesh::default();
                let c_line = line_color.linear_multiply(0.28);
                let c_fade = line_color.linear_multiply(0.02);
                mesh.colored_vertex(q0, c_line);
                mesh.colored_vertex(q1, c_line);
                mesh.colored_vertex(q2, c_fade);
                mesh.colored_vertex(q3, c_fade);
                mesh.add_triangle(0, 1, 2);
                mesh.add_triangle(0, 2, 3);
                painter.add(egui::Shape::mesh(mesh));

                // Draw cut line and endpoints
                painter.line_segment([s0, s1], EStroke::new(2.5, line_color));
                painter.circle_filled(s0, 4.0, line_color);
                painter.circle_filled(s1, 4.0, line_color);

                // Small arrow in center of line pointing toward the cut side
                let mid = s0 + delta * 0.5;
                let arrow_tip = mid + n * 16.0;
                let perp = egui::vec2(-n.y, n.x);
                let arrow_left = arrow_tip - n * 6.0 + perp * 4.0;
                let arrow_right = arrow_tip - n * 6.0 - perp * 4.0;
                painter.line_segment([mid, arrow_tip], EStroke::new(1.5, line_color));
                painter.line_segment([arrow_left, arrow_tip], EStroke::new(1.5, line_color));
                painter.line_segment([arrow_right, arrow_tip], EStroke::new(1.5, line_color));
            } else {
                painter.circle_filled(s0, 5.0, line_color);
            }
        }
        Mark::Deferred { mode, kind, start, peak_pressure } => {
            let s = to_pt(start);
            let c = ed.accent_color();
            if mode.is_stamp() {
                let r = ed.stamp_cursor_radius(kind, s.distance(pos), peak_pressure);
                if !try_draw_surface_cursor(&painter, ed, start, r, c, false) {
                    painter.circle_stroke(s, r, EStroke::new(1.5, c));
                }
                painter.line_segment([s, pos], EStroke::new(1.0, c.linear_multiply(0.6)));
            } else {
                painter.line_segment([s, pos], EStroke::new(2.0, c));
                let ghost = c.linear_multiply(0.5);
                if !try_draw_surface_cursor(&painter, ed, p, ed.brush_radius_pt, ghost, false) {
                    painter.circle_stroke(pos, ed.brush_radius_pt, EStroke::new(1.0, ghost));
                }
            }
        }
        Mark::Lazy(b) => {
            // Stabilizer: the brush position and the string back to the pointer.
            let bp = to_pt(b);
            let accent = ed.accent_color();
            painter.line_segment([bp, pos], EStroke::new(1.0, Color32::from_gray(160)));
            if !try_draw_surface_cursor(&painter, ed, b, ed.brush_radius_pt, accent, false) {
                painter.circle_stroke(bp, ed.brush_radius_pt, EStroke::new(1.5, accent));
                painter.circle_filled(bp, 2.0, accent);
            }
        }
        Mark::Brush { kind, invert } => {
            let mods = ed.brush_roles();
            if mods.ctrl && mods.shift {
                // Group pick mode: crosshair instead of a brush ring.
                let c = Color32::from_rgb(230, 230, 120);
                painter.line_segment([pos - egui::vec2(8.0, 0.0), pos + egui::vec2(8.0, 0.0)], EStroke::new(1.5, c));
                painter.line_segment([pos - egui::vec2(0.0, 8.0), pos + egui::vec2(0.0, 8.0)], EStroke::new(1.5, c));
                return;
            }
            let color = match (kind, invert) {
                (BrushKind::Mask, _) => Color32::from_rgb(110, 150, 255),
                (BrushKind::Smooth, _) => Color32::from_rgb(160, 220, 160),
                (_, true) => Color32::from_rgb(120, 200, 255),
                _ => ed.accent_color(),
            };
            // Every brush, Clay Strips included, shows a round cursor.
            if !try_draw_surface_cursor(&painter, ed, p, ed.brush_radius_pt, color, true) {
                paint_screen_cursor(&painter, pos, ed.brush_radius_pt, ed.focal_ring(), color);
            }
        }
    }
}

/// While the S (size) or focal shift slider is open, or the quick menu's
/// Size or Focal shift slider is in use (#433), the brush ring at the place
/// it was opened from, over the slider, so you see the size you are
/// setting (#418). (The ring is otherwise hidden while the pointer is
/// over a panel, and the slider opens right under it.) RETURNS: whether
/// it drew it.
fn size_slider_ring(ui: &Ui, ed: &mut Editor, canvas: egui::Rect) -> bool {
    use crate::editor::SliderKind;
    let at = match ed.pointer_slider.filter(|s| matches!(s.kind, SliderKind::Size | SliderKind::FocalShift)) {
        Some(ps) => ps.pos,
        // The quick menu's Size or Focal shift slider (#433): at the place
        // the menu was opened from, under it.
        None => match ed.quick_menu.filter(|_| ed.quick_menu_ring) {
            Some(q) => q.pos,
            None => return false,
        },
    };
    let pos = egui::pos2(at.x, at.y) / ed.pixels_per_point;
    if !canvas.contains(pos) {
        return false;
    }
    let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("size_slider_ring"));
    let painter = ui.ctx().layer_painter(layer).with_clip_rect(canvas);
    let color = ed.accent_color();
    if !try_draw_surface_cursor(&painter, ed, at, ed.brush_radius_pt, color, true) {
        paint_screen_cursor(&painter, pos, ed.brush_radius_pt, ed.focal_ring(), color);
    }
    true
}

pub(crate) fn fmt_count(n: usize) -> String {
    if n >= 1_000_000 {
        format!("{:.2}M", n as f64 / 1e6)
    } else if n >= 10_000 {
        format!("{:.1}k", n as f64 / 1e3)
    } else {
        n.to_string()
    }
}

/// Quads or triangles for new subdivision levels and Subdivide. A piece that
/// already has levels keeps the kind they were made with, shown here.
fn subdivision_kind(ui: &mut egui::Ui, ed: &mut Editor) {
    use oxy_mesh::multires::Scheme;
    let has_levels = ed.multires_level().is_some();
    ui.horizontal(|ui| {
        ui.label(RichText::new("Makes").small().weak());
        if has_levels {
            let kind = match ed.level_scheme() {
                Scheme::CatmullClark => "quads (Catmull–Clark)",
                Scheme::Loop => "triangles (Loop)",
            };
            ui.label(RichText::new(kind).small())
                .on_hover_text("This piece's levels keep the kind they were made with. Delete them (or remesh) to change it.");
            return;
        }
        let quads = ui
            .selectable_label(ed.subdivision_scheme == Scheme::CatmullClark, "Quads")
            .on_hover_text("Catmull–Clark: every polygon becomes quads, so edge loops stay and every level is all quads (best for UVs, retopology and export). A triangle becomes three quads.");
        if quads.clicked() {
            ed.subdivision_scheme = Scheme::CatmullClark;
        }
        let tris = ui
            .selectable_label(ed.subdivision_scheme == Scheme::Loop, "Triangles")
            .on_hover_text("Loop: every triangle becomes four triangles. Can be smoother on meshes made only of triangles, such as a voxel remesh.");
        if tris.clicked() {
            ed.subdivision_scheme = Scheme::Loop;
        }
    });
    ui.horizontal(|ui| {
        tips::check_plain(
            ui,
            &mut ed.subdivision_smooth,
            "Smooth",
            "On: new levels and Subdivide round the surface off (Catmull–Clark or Loop). Off: faces are only split, with new points at the middle of edges and faces, so the shape stays exactly as it is: for hard-surface pieces, or to add resolution without softening. Each level keeps how it was made.",
        );
    });
}

/// The glTF/GLB export compression choices, each with what it means.
fn gltf_compression_choice(ui: &mut Ui, ed: &mut Editor) {
    use oxy_io::GltfCompression as C;
    for c in C::ALL {
        let tip = match c {
            C::None => "Full 32-bit precision, readable by every glTF reader.",
            C::Quantized => {
                "16-bit positions, 8-bit normals and colors (the glTF extension KHR_mesh_quantization): about half the size for pieces up to 65,535 points, about three quarters for bigger ones. The difference isn't visible. Blender, three.js and most engines read these; a few older importers don't."
            }
            C::Meshopt => {
                "Quantized, then compressed with meshopt (the glTF extension EXT_meshopt_compression): usually a fifth of the uncompressed size or less, with nothing further lost. Needs a reader with a meshopt decoder: three.js, Babylon.js, recent Blender and most engines have one."
            }
        };
        ui.radio_value(&mut ed.gltf_compression, c, c.label()).on_hover_text(tip);
    }
}

/// Edge loop at mask border, with its options (Mask and Mesh menus).
fn edge_loop_menu(ui: &mut Ui, ed: &mut Editor) {
    tips::menu(ui, "Edge loop at mask border", &Cmd::EdgeLoopMask.tip(), |ui| {
        if tips::button(ui, "Add edge loop", Cmd::EdgeLoopMask).clicked() {
            ed.edge_loop_masked();
            ui.close();
        }
        tips::check_plain(ui, &mut ed.edge_loop_both_sides, "Both sides", plain::EDGE_LOOP_BOTH);
        tips::check_plain(ui, &mut ed.edge_loop_group_masked, "Group the masked area", plain::EDGE_LOOP_GROUP);
        ui.horizontal(|ui| {
            tips::hover(ui.label("Width"), plain::EDGE_LOOP_WIDTH);
            tips::hover(
                ui.add(crate::widgets::Bar(egui::Slider::new(&mut ed.edge_loop_width, 0.05..=0.5).max_decimals(2))),
                plain::EDGE_LOOP_WIDTH,
            );
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widgets::ACCENT;

    fn test_apply_theme(ctx: &egui::Context, high_contrast: bool, ui_scale: f32, layout: UiLayout) {
        apply_theme(
            ctx,
            if high_contrast { ThemePreset::HighContrast } else { ThemePreset::Graphite },
            Default::default(),
            AccentPreset::Terracotta,
            [0xE0, 0x7A, 0x4F],
            CornerStyle::Rounded,
            SliderSize::Normal,
            None,
            high_contrast,
            ui_scale,
            layout,
            None,
            0.0,
            0.0,
        );
    }

    #[test]
    fn interface_scale_changes_on_release_not_while_dragging() {
        let ctx = egui::Context::default();
        let mut scale = 1.0f32;
        let mut track = (0.0f32, 0.0f32, 0.0f32);
        let frame = |events: Vec<egui::Event>, scale: &mut f32, track: &mut (f32, f32, f32)| {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                let width = ui.spacing().slider_width;
                let r = scale_slider(ui, scale);
                *track = (r.rect.min.x, width, r.rect.center().y);
            });
            out.textures_delta.clear();
        };
        frame(vec![], &mut scale, &mut track);
        let t = track;
        let at = |f: f32| egui::pos2(t.0 + t.1 * f, t.2);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        // Press near the left end and drag most of the way right.
        frame(vec![egui::Event::PointerMoved(at(0.05)), button(at(0.05), true)], &mut scale, &mut track);
        for f in [0.2, 0.4, 0.55, 0.6] {
            frame(vec![egui::Event::PointerMoved(at(f))], &mut scale, &mut track);
            assert_eq!(scale, 1.0, "nothing is applied while dragging");
        }
        frame(vec![button(at(0.6), false)], &mut scale, &mut track);
        frame(vec![], &mut scale, &mut track);
        // 60% along 75%..300% is about 210%, on a 5% step.
        assert!((scale - 2.1).abs() < 0.08, "applied on release: {scale}");
        assert!(((scale / 0.05).round() * 0.05 - scale).abs() < 1e-5, "{scale} is on a 5% step");
        // And it stays there.
        frame(vec![], &mut scale, &mut track);
        assert!((scale - 2.1).abs() < 0.08);
    }

    #[test]
    fn plugin_panels_draw_every_param_type_and_a_preview() {
        let dir = std::env::temp_dir().join(format!("oxy-ui-panels-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("all")).unwrap();
        crate::wasm_plugins::install_examples(&dir);
        std::fs::write(
            dir.join("all/plugin.json"),
            r#"{"name":"All widgets","api":3,"commands":[{"id":"go"}],"params":[
                {"id":"s","label":"Slider","min":0,"max":4,"step":1,"help":"a tip"},
                {"id":"t","label":"Toggle","type":"toggle","default":true},
                {"id":"c","label":"Choice","type":"choice","options":["A","B"]},
                {"id":"k","label":"Color","type":"color","default":[1,0,0]},
                {"id":"l","type":"label","text":"Some text"}]}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("all/plugin.wat"),
            r#"(module (memory (export "memory") 1) (func (export "run") (param i32)))"#,
        )
        .unwrap();
        let mut ed = Editor::default();
        ed.load_wasm_plugins_from(&dir);
        assert!(ed.wasm_plugin_errors.is_empty(), "{:?}", ed.wasm_plugin_errors);
        for p in &mut ed.wasm_plugins {
            p.show_panel = true;
        }
        // A live preview being shown (and updated) while the panels draw.
        let slot = ed.wasm_plugins.iter().position(|p| p.name == "Group by Height").unwrap();
        ed.run_wasm_plugin(slot, 0);
        run_frames(&mut ed, 3);
        for _ in 0..500 {
            if ed.job.is_none() {
                break;
            }
            ed.poll_job();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        run_frames(&mut ed, 3);
        assert!(ed.wasm_plugins[slot].preview.as_ref().is_some_and(|p| p.mesh.is_some()), "{}", ed.status);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn official_character_workspace_shows_starter_controls() {
        let root = std::env::temp_dir().join(format!("oxy-ui-character-starter-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let archive = include_bytes!("../../../examples/plugins/oxycharacter/OxyCharacter.oxyaddon");
        oxy_plugin::addon::install(archive, &root).unwrap();
        let mut ed = Editor::for_tests();
        ed.show_welcome = false;
        ed.load_wasm_plugins_from(&root);
        let slot = ed.wasm_plugins.iter().position(|plugin| plugin.key == "oxycharacter").unwrap();
        ed.open_addon_workspace(slot);
        let ctx = egui::Context::default();
        assert!(!widgets_labelled(&mut ed, &ctx, "Start character").is_empty());
        for label in ["Pose", "Wardrobe", "Applied rig"] {
            assert!(widgets_labelled(&mut ed, &ctx, label).is_empty(), "{label}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn character_pages_stay_editable_while_the_draft_updates() {
        let root = std::env::temp_dir().join(format!("oxy-ui-character-pages-{}", std::process::id()));
        let archive = include_bytes!("../../../examples/plugins/oxycharacter/OxyCharacter.oxyaddon");
        oxy_plugin::addon::install(archive, &root).unwrap();
        let key = "figure-workshop";
        std::fs::rename(root.join("oxycharacter"), root.join(key)).unwrap();
        let mut ed = Editor::for_tests();
        ed.show_welcome = false;
        ed.load_wasm_plugins_from(&root);
        assert!(ed.wasm_plugin_errors.is_empty(), "{:?}", ed.wasm_plugin_errors);
        let slot = ed.wasm_plugins.iter().position(|plugin| plugin.key == key).unwrap();
        ed.open_addon_workspace(slot);
        let ctx = egui::Context::default();
        let text = |ed: &mut Editor, label| {
            widgets_matching(ed, &ctx, |node| {
                node.role() == egui::accesskit::Role::Label && node.value() == Some(label)
            })
        };
        let create = widgets_labelled(&mut ed, &ctx, "Start character")[0];
        assert!(!text(&mut ed, "Torso width").is_empty());
        assert!(widgets_labelled(&mut ed, &ctx, "T-shirt").is_empty());

        let pose_tab = widgets_labelled(&mut ed, &ctx, "Pose")[0];
        click_at(&mut ed, &ctx, pose_tab.center());
        assert!(!text(&mut ed, "Rig pose").is_empty());
        assert!(text(&mut ed, "Torso width").is_empty());
        let plugin = ed.wasm_plugins[slot].plugin.as_mut().unwrap();
        let index = |id| plugin.manifest.params.iter().position(|p| p.id == id).unwrap();
        let pose = index("pose");
        let tee = index("tee");
        plugin.params[pose] = 3.0;

        let wardrobe_tab = widgets_labelled(&mut ed, &ctx, "Wardrobe")[0];
        click_at(&mut ed, &ctx, wardrobe_tab.center());
        assert_eq!(widgets_labelled(&mut ed, &ctx, "Start character"), [create]);
        assert!(text(&mut ed, "Rig pose").is_empty());
        let shirt = widgets_labelled(&mut ed, &ctx, "T-shirt")[0];
        click_at(&mut ed, &ctx, shirt.center());
        assert_eq!(ed.wasm_plugins[slot].plugin.as_ref().unwrap().params[tee], 1.0);

        let reset = widgets_labelled(&mut ed, &ctx, "Reset page")[0];
        click_at(&mut ed, &ctx, reset.center());
        let plugin = ed.wasm_plugins[slot].plugin.as_ref().unwrap();
        assert_eq!(plugin.params[tee], 0.0);
        assert_eq!(plugin.params[pose], 3.0);
        assert!(ed.job.is_none(), "changing pages does not start a draft");
        let pieces = ed.scene.pieces.len();
        click_at(&mut ed, &ctx, create.center());
        assert!(ed.job.is_some());
        assert!(ed.wasm_plugins[slot].plugin.is_none(), "the guest is on the worker");
        let sculpt = widgets_labelled(&mut ed, &ctx, "Sculpt")[0];
        click_at(&mut ed, &ctx, sculpt.center());
        assert!(ed.pending_draft_navigation.is_some());
        assert_eq!(ed.workspace.addon(), Some(key));
        let stay = widgets_labelled(&mut ed, &ctx, "Stay")[0];
        click_at(&mut ed, &ctx, stay.center());
        assert!(ed.pending_draft_navigation.is_none());
        assert_eq!(ed.workspace.addon(), Some(key));
        let shirt = widgets_labelled(&mut ed, &ctx, "T-shirt")[0];
        click_at(&mut ed, &ctx, shirt.center());
        assert_eq!(ed.plugin_params["figure-workshop/tee"], vec![1.0], "the page still takes input during the job");
        assert_eq!(ed.scene.pieces.len(), pieces);

        // Both add-on runs do real Wasm work on a background thread.
        // Give each run its own timeout so a slow runner can finish both.
        for phase in ["initial character preview", "queued wardrobe update"] {
            assert!(ed.job.is_some(), "{phase} did not start: {}", ed.status);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while !ed.poll_job() {
                assert!(std::time::Instant::now() < deadline, "{phase} timed out: {}", ed.status);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            ed.update_plugin_previews();
        }
        assert!(ed.job.is_none(), "preview should be current: {}", ed.status);
        assert_eq!(ed.plugin_draft().len(), 2, "the queued shirt is rendered on the next update");
        assert_eq!(ed.scene.pieces.len(), pieces);
        click_at(&mut ed, &ctx, sculpt.center());
        assert!(ed.pending_draft_navigation.is_some());
        let stay = widgets_labelled(&mut ed, &ctx, "Stay")[0];
        let apply = widgets_labelled(&mut ed, &ctx, "Apply")
            .into_iter()
            .find(|apply| (apply.center().y - stay.center().y).abs() < 2.0)
            .expect("Apply in the draft confirmation");
        click_at(&mut ed, &ctx, apply.center());
        assert_eq!(ed.workspace.addon(), None);
        assert_eq!(ed.workspace.selected, crate::workspace::Workspace::Sculpt);
        assert!(ed.plugin_draft().is_empty());
        assert_eq!(ed.scene.pieces.len(), pieces + 2);
        let plugin = ed.wasm_plugins[slot].plugin.as_ref().unwrap();
        assert_eq!(plugin.params[pose], 0.0, "a declared draft control resets on Apply");
        assert_eq!(plugin.params[tee], 1.0, "other controls retain their values");
        assert!(!ed.plugin_params.contains_key("figure-workshop/pose"));
        ed.open_addon_workspace(slot);
        assert_eq!(ed.workspace.addon(), Some(key));
        assert!(!widgets_labelled(&mut ed, &ctx, "Applied rig").is_empty(), "the declared panel works under any key");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Run a few headless frames of the whole interface.
    fn run_frames(ed: &mut Editor, frames: usize) {
        let ctx = egui::Context::default();
        test_apply_theme(&ctx, false, 1.0, ed.layout);
        for _ in 0..frames {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1440.0, 900.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                let (_, canvas) = draw(ui, ed);
                assert!(canvas.width() > 400.0, "panels should leave room for the viewport: {canvas:?}");
            });
            // No GPU here: discard texture uploads (fonts, alpha previews).
            out.textures_delta.clear();
        }
    }

    #[test]
    fn srgb_bytes_round_trip_through_linear() {
        for b in 0..=255 {
            assert_eq!(linear_to_srgb_byte(srgb_byte_to_linear(b)), b, "byte {b}");
        }
    }

    #[test]
    fn interface_draws_in_every_main_state() {
        let mut ed = Editor::default();
        assert!(ed.show_welcome, "new users see the welcome window");
        run_frames(&mut ed, 3);
        ed.show_welcome = false;
        ed.add_level();
        ed.brush_kind = BrushKind::Noise;
        ed.alpha = Some(0);
        run_frames(&mut ed, 2);
        ed.show_panels = false;
        ed.high_contrast = true;
        run_frames(&mut ed, 2);
        ed.quick_menu = Some(crate::editor::QuickMenu { pos: Vec2::new(500.0, 400.0), held: true });
        run_frames(&mut ed, 2);
        assert!(ed.quick_menu.is_some(), "a held menu stays until its key is released");
        ed.show_panels = true;
        ed.guide.open = true;
        ed.guide.query = "mask".into();
        ed.show_focal_length = true;
        ed.camera.orthographic = true;
        ed.palette = Some(crate::palette::Palette::new(crate::palette::PaletteMode::Everything));
        run_frames(&mut ed, 2);
        assert!(ed.palette.is_some(), "the palette stays open until something is chosen");
        ed.palette.as_mut().unwrap().query = "zzzz".into();
        run_frames(&mut ed, 1);
        ed.palette = Some(crate::palette::Palette::new(crate::palette::PaletteMode::Brushes));
        run_frames(&mut ed, 1);
    }

    #[test]
    fn the_theme_window_draws_every_tab_in_every_layout() {
        for layout in UiLayout::ALL {
            for tab in crate::editor::ThemeTab::ALL {
                let mut ed = Editor::default();
                ed.layout = layout;
                ed.show_welcome = false;
                ed.open_theme(tab);
                ed.accent = AccentPreset::Custom;
                run_frames(&mut ed, 2);
                assert!(ed.show_settings && ed.show_theme, "{layout:?} {tab:?} stays open");
            }
        }
    }

    #[test]
    fn looks_change_only_how_oxybrush_looks() {
        let mut ed = Editor::default();
        let keymap = ed.keymap.clone();
        let matcap = ed.matcap;
        for look in &LOOKS {
            apply_look(&mut ed, look);
            assert_eq!(
                (ed.theme, ed.accent, ed.corner_style),
                (look.theme, look.accent, look.corners),
                "{}",
                look.name
            );
            assert_eq!(ed.view.background, look.background.1);
            assert_eq!(ed.keymap, keymap, "{} leaves the keymap alone", look.name);
            assert_eq!(ed.matcap, matcap, "{} leaves the material alone", look.name);
        }
        // Classic is the default look, so Reset to default matches it.
        ed.theme = ThemePreset::Midnight;
        ed.high_contrast = true;
        ed.ui_scale = 1.4;
        ed.view.background = [0.5, 0.0, 0.0];
        ed.button_color = Some([1, 2, 3]);
        ed.brush_icon_color = crate::settings::BrushIconColor::Accent;
        assert_eq!(ed.brush_icon_rgb(), Some(ed.accent.rgb(ed.custom_accent)), "icons follow the accent");
        ed.reset_theme();
        assert_eq!((ed.button_color, ed.brush_icon_rgb()), (None, None), "theme buttons, clay icons");
        let classic = &LOOKS[0];
        assert_eq!((ed.theme, ed.accent, ed.corner_style), (classic.theme, classic.accent, classic.corners));
        assert!(!ed.high_contrast);
        assert_eq!(ed.ui_scale, 1.0);
        assert_eq!(ed.view.background, oxy_render::ViewSettings::default().background);
        assert_eq!(ed.view.background, classic.background.1, "Classic's background is the default one");
    }

    #[test]
    fn theme_names_and_notes_come_from_the_labels() {
        assert_eq!(theme_name(ThemePreset::Graphite), "Graphite");
        assert_eq!(theme_note(ThemePreset::Graphite), "Neutral Dark");
        assert_eq!(theme_name(ThemePreset::HighContrast), "High Contrast");
        assert_eq!(theme_note(ThemePreset::HighContrast), "");
        // Every theme has a distinct short name for its card.
        let mut names: Vec<&str> = ThemePreset::ALL.iter().map(|t| theme_name(*t)).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), ThemePreset::ALL.len());
    }

    #[test]
    fn labels_stop_selecting_text_while_pen_gestures_are_on() {
        // RFC 0015: a pen drag over a label scrolls the panel instead.
        let mut ed = Editor::default();
        ed.show_welcome = false;
        let ctx = egui::Context::default();
        test_apply_theme(&ctx, false, 1.0, ed.layout);
        let frame = |ed: &mut Editor| {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1440.0, 900.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                draw(ui, ed);
            });
            out.textures_delta.clear();
            ctx.global_style().interaction.selectable_labels
        };
        assert!(frame(&mut ed), "a mouse: labels select text as usual");
        ed.pen_seen = true;
        assert!(!frame(&mut ed), "a pen has been used");
        ed.panel_drag_scroll = crate::settings::PanelDragScroll::Off;
        assert!(frame(&mut ed), "pen gestures turned off");
    }

    #[test]
    fn every_layout_draws_and_leaves_room_for_the_viewport() {
        for layout in UiLayout::ALL {
            let mut ed = Editor::default();
            ed.layout = layout;
            run_frames(&mut ed, 2);
            ed.show_welcome = false;
            ed.touch_modifiers.ctrl = layout == UiLayout::Touch;
            run_frames(&mut ed, 2);
        }
    }

    /// Run frames with a click at `at` (points) in the second frame.
    fn click_at(ed: &mut Editor, ctx: &egui::Context, at: egui::Pos2) {
        click_in_screen(ed, ctx, at, egui::vec2(1440.0, 900.0));
    }

    fn click_in_screen(ed: &mut Editor, ctx: &egui::Context, at: egui::Pos2, size: egui::Vec2) -> Option<UiAction> {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        let frames = [
            vec![egui::Event::PointerMoved(at)],
            vec![egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            }],
            vec![egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            }],
            vec![],
        ];
        let mut action = None;
        for events in frames {
            let raw = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
            let mut out = ctx.run_ui(raw, |ui| {
                action = draw(ui, ed).0.or(action);
            });
            out.textures_delta.clear();
        }
        action
    }

    /// Lay the UI out with accessibility on and return the screen rects of
    /// the widgets whose accessible label is `label`, in drawing order.
    fn widgets_labelled(ed: &mut Editor, ctx: &egui::Context, label: &str) -> Vec<egui::Rect> {
        widgets_matching(ed, ctx, |node| node.label() == Some(label))
    }

    fn widgets_matching(
        ed: &mut Editor,
        ctx: &egui::Context,
        matches: impl Fn(&egui::accesskit::Node) -> bool,
    ) -> Vec<egui::Rect> {
        widgets_in_screen(ed, ctx, egui::vec2(1440.0, 900.0), matches)
    }

    fn widgets_in_screen(
        ed: &mut Editor,
        ctx: &egui::Context,
        size: egui::Vec2,
        matches: impl Fn(&egui::accesskit::Node) -> bool,
    ) -> Vec<egui::Rect> {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        ctx.enable_accesskit();
        // Panels size themselves over the first frames: measure once the
        // layout has settled.
        let mut out = egui::FullOutput::default();
        for _ in 0..6 {
            out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
                draw(ui, ed);
            });
            out.textures_delta.clear();
        }
        let update = out.platform_output.accesskit_update.expect("accessibility tree");
        update
            .nodes
            .iter()
            .filter(|(_, n)| matches(n))
            .filter_map(|(_, n)| n.bounds())
            .map(|b| {
                egui::Rect::from_min_max(egui::pos2(b.x0 as f32, b.y0 as f32), egui::pos2(b.x1 as f32, b.y1 as f32))
            })
            .collect()
    }

    #[test]
    fn selection_picker_and_brushes_stay_put_when_modifiers_change() {
        for shelf in [ShelfPosition::Left, ShelfPosition::Right, ShelfPosition::Bottom] {
            let mut ed = Editor::default();
            ed.show_welcome = false;
            ed.shelf = shelf;
            let ctx = egui::Context::default();
            let picker = widgets_labelled(&mut ed, &ctx, SELECTION_PICKER_TIP);
            let brushes = widgets_labelled(&mut ed, &ctx, "Clay");
            assert_eq!(picker.len(), 1);
            assert!(!brushes.is_empty());
            assert!(widgets_labelled(&mut ed, &ctx, "Lasso").is_empty());
            ed.modifiers.ctrl = true;
            for shift in [false, true] {
                ed.modifiers.shift = shift;
                assert_eq!(widgets_labelled(&mut ed, &ctx, SELECTION_PICKER_TIP), picker);
                assert_eq!(widgets_labelled(&mut ed, &ctx, "Clay"), brushes);
            }
        }
    }

    #[test]
    fn selection_picker_switches_shapes_without_modifiers_and_keeps_line_for_cutters() {
        use crate::editor::{CutterShape, SelectShape};
        let mut ed = Editor::default();
        ed.show_welcome = false;
        ed.shelf = ShelfPosition::Bottom;
        let ctx = egui::Context::default();
        let tile = widgets_labelled(&mut ed, &ctx, SELECTION_PICKER_TIP)[0].center();
        click_at(&mut ed, &ctx, tile);
        assert!(widgets_labelled(&mut ed, &ctx, "Line").is_empty());
        let lasso = widgets_labelled(&mut ed, &ctx, "Lasso")[0].center();
        click_at(&mut ed, &ctx, lasso);
        assert_eq!(ed.selection_shape, SelectShape::Lasso);
        assert!(widgets_labelled(&mut ed, &ctx, "Lasso").is_empty());

        ed.brush_kind = BrushKind::LineSplit;
        click_at(&mut ed, &ctx, tile);
        assert_eq!(widgets_labelled(&mut ed, &ctx, "Line").len(), 1);
        let ellipse = widgets_labelled(&mut ed, &ctx, "Ellipse")[0].center();
        click_at(&mut ed, &ctx, ellipse);
        assert_eq!(ed.cut_shape, CutterShape::Shape(SelectShape::Ellipse));
        assert_eq!(ed.selection_shape, SelectShape::Lasso);

        ed.brush_kind = BrushKind::PaintGroups;
        let tile = widgets_labelled(&mut ed, &ctx, SELECTION_PICKER_TIP)[0].center();
        click_at(&mut ed, &ctx, tile);
        assert_eq!(widgets_labelled(&mut ed, &ctx, "Freehand").len(), 1);
        assert!(widgets_labelled(&mut ed, &ctx, "Line").is_empty());
        let circle = widgets_labelled(&mut ed, &ctx, "Circle")[0].center();
        click_at(&mut ed, &ctx, circle);
        assert_eq!(ed.group_paint_shape, Some(SelectShape::Circle));
        assert_eq!(ed.selection_shape, SelectShape::Lasso);
        assert_eq!(ed.cut_shape, CutterShape::Shape(SelectShape::Ellipse));
        click_at(&mut ed, &ctx, tile);
        let freehand = widgets_labelled(&mut ed, &ctx, "Freehand")[0].center();
        click_at(&mut ed, &ctx, freehand);
        assert_eq!(ed.group_paint_shape, None);
    }

    #[test]
    fn view_material_menu_stays_open_for_multiple_choices() {
        let mut ed = Editor::default();
        ed.show_welcome = false;
        let ctx = egui::Context::default();
        let view = widgets_labelled(&mut ed, &ctx, "View")[0].center();
        click_at(&mut ed, &ctx, view);
        let material = widgets_labelled(&mut ed, &ctx, "Material")[0].center();
        frames_with(&mut ed, &ctx, vec![vec![egui::Event::PointerMoved(material)]]);
        let bronze = widgets_labelled(&mut ed, &ctx, MatcapPreset::Bronze.label())[0].center();
        click_at(&mut ed, &ctx, bronze);
        assert_eq!(ed.matcap, MatcapPreset::Bronze);
        let jade = widgets_labelled(&mut ed, &ctx, MatcapPreset::Jade.label())[0].center();
        click_at(&mut ed, &ctx, jade);
        assert_eq!(ed.matcap, MatcapPreset::Jade);
        click_at(&mut ed, &ctx, egui::pos2(800.0, 700.0));
        assert!(widgets_labelled(&mut ed, &ctx, MatcapPreset::Jade.label()).is_empty());
    }

    #[test]
    fn shelf_materials_switch_glass_and_open_the_docked_controls() {
        use oxy_render::GlassMaterial;

        let mut ed = Editor::default();
        ed.show_welcome = false;
        ed.show_inspector = false;
        ed.material_for_piece = true;
        let ctx = egui::Context::default();
        let tile = widgets_labelled(&mut ed, &ctx, plain::MATERIAL_TILE)[0].center();
        click_at(&mut ed, &ctx, tile);
        for preset in [GlassMaterial::CLEAR, GlassMaterial::FROSTED, GlassMaterial::CLEAR] {
            let swatch = widgets_labelled(&mut ed, &ctx, preset.label())[0].center();
            click_at(&mut ed, &ctx, swatch);
            assert_eq!(ed.scene.active().material.as_deref(), Some(preset.key().as_str()));
        }
        let settings = widgets_labelled(&mut ed, &ctx, "Glass settings…")[0].center();
        click_at(&mut ed, &ctx, settings);
        assert!(ed.show_inspector);
        assert!(widgets_labelled(&mut ed, &ctx, "Glass settings…").is_empty());
        let exit = widgets_labelled(&mut ed, &ctx, "Exit refraction")[0].center();
        click_at(&mut ed, &ctx, exit);
        let preview = ed.preview_piece_material.as_deref().and_then(GlassMaterial::from_key).unwrap();
        assert!(preview.exit_refraction);
        assert_eq!(ed.scene.active().material.as_deref(), Some(GlassMaterial::CLEAR.key().as_str()));
        let apply = widgets_labelled(&mut ed, &ctx, "Apply glass settings")[0].center();
        click_at(&mut ed, &ctx, apply);
        assert_eq!(ed.scene.active().material.as_deref(), Some(preview.key().as_str()));
    }

    #[test]
    fn materials_header_docks_on_drop_and_moves_or_undocks_from_the_tray() {
        let mut ed = Editor::default();
        ed.show_welcome = false;
        let ctx = egui::Context::default();
        let tile = widgets_labelled(&mut ed, &ctx, plain::MATERIAL_TILE)[0].center();
        click_at(&mut ed, &ctx, tile);
        let header = widgets_labelled(&mut ed, &ctx, "Drag Materials to dock")[0].center();
        drag(&mut ed, &ctx, header, egui::pos2(1360.0, 380.0));
        assert_eq!(ed.menu_docks[DockMenu::Materials as usize], Some(PanelSide::Right));
        assert_eq!(widgets_labelled(&mut ed, &ctx, "Glass").len(), 1);

        let move_left = widgets_labelled(&mut ed, &ctx, "Move left")[0].center();
        click_at(&mut ed, &ctx, move_left);
        assert_eq!(ed.menu_docks[DockMenu::Materials as usize], Some(PanelSide::Left));
        let glass = widgets_labelled(&mut ed, &ctx, "Glass")[0].center();
        assert!(glass.x < 500.0, "the palette is on the left");
        click_at(&mut ed, &ctx, glass);
        let clear = widgets_labelled(&mut ed, &ctx, "Clear Glass")[0].center();
        click_at(&mut ed, &ctx, clear);
        assert!(ed.scene.active().material.as_deref().and_then(oxy_render::GlassMaterial::from_key).is_some());
        let undock = widgets_labelled(&mut ed, &ctx, "Undock")[0].center();
        click_at(&mut ed, &ctx, undock);
        assert_eq!(ed.menu_docks[DockMenu::Materials as usize], None);
        assert!(widgets_labelled(&mut ed, &ctx, "Undock").is_empty());
    }

    #[test]
    fn workspace_material_menu_reveals_the_docked_controls_without_a_duplicate() {
        let mut ed = Editor::default();
        ed.show_welcome = false;
        ed.layout = UiLayout::Workspaces;
        ed.set_piece_material(Some(oxy_render::GlassMaterial::CLEAR.key()));
        let ctx = egui::Context::default();

        reveal_materials(&ctx, &mut ed, Some(MaterialsTab::Glass));
        assert_eq!(widgets_labelled(&mut ed, &ctx, "Exit refraction").len(), 1);
        menu_dock::place(&ctx, &mut ed, DockMenu::Materials, PanelSide::Left);
        reveal_materials(&ctx, &mut ed, Some(MaterialsTab::Glass));
        let glass = widgets_labelled(&mut ed, &ctx, "Exit refraction");
        assert_eq!(glass.len(), 1);
        assert!(glass[0].center().x < 350.0);

        let undock = widgets_labelled(&mut ed, &ctx, "Undock")[0].center();
        click_at(&mut ed, &ctx, undock);
        reveal_materials(&ctx, &mut ed, Some(MaterialsTab::Glass));
        let glass = widgets_labelled(&mut ed, &ctx, "Exit refraction");
        assert_eq!(glass.len(), 1);
        assert!(glass[0].center().x > 720.0);
    }

    #[test]
    fn desktop_sdf_menus_open_existing_or_new_models() {
        use oxy_mesh::sdf::{Operation, Primitive, Shape};

        for entry in ["Tools", "Pieces", "+ Add"] {
            let mut ed = Editor::for_tests();
            ed.layout = UiLayout::Standard;
            ed.show_welcome = false;
            let piece = ed.scene.active_mut();
            let id = piece.id;
            let shape = Primitive::new(Shape::Sphere { radius: 1.0 }, piece.mesh.bounds().center(), Operation::Add);
            piece.sdf_model = Some(Box::new(oxy_doc::sdf::SdfModel::new(vec![shape], 64, &piece.mesh)));

            let ctx = egui::Context::default();
            let menu = widgets_labelled(&mut ed, &ctx, entry)
                .into_iter()
                .find(|rect| entry == "+ Add" || rect.top() < 50.0)
                .expect("desktop entry");
            click_at(&mut ed, &ctx, menu.center());
            if entry == "Pieces" {
                let add = widgets_labelled(&mut ed, &ctx, "Add")[0].center();
                click_at(&mut ed, &ctx, add);
            }
            let label = if entry == "Tools" { "SDF modeling…" } else { "SDF model…" };
            let command = widgets_labelled(&mut ed, &ctx, label).into_iter().next().expect("SDF menu item").center();
            click_at(&mut ed, &ctx, command);
            let draft = ed.sdf_draft.as_ref().expect("menu opens an SDF draft");
            assert_eq!(draft.preview_target(), (entry == "Tools").then_some(id), "menu {entry}");
        }
    }

    #[test]
    fn a_command_does_not_close_the_docked_mask_menu() {
        let mut ed = Editor::default();
        ed.show_welcome = false;
        let ctx = egui::Context::default();
        let menu = widgets_labelled(&mut ed, &ctx, "Mask")[0].center();
        click_at(&mut ed, &ctx, menu);
        let dock_left = widgets_labelled(&mut ed, &ctx, "Dock left")[0].center();
        click_at(&mut ed, &ctx, dock_left);
        assert_eq!(ed.menu_docks[DockMenu::Mask as usize], Some(PanelSide::Left));
        let invert_label = tips::menu_text_km(&ed.keymap, "Invert", Cmd::InvertMask);
        let invert = widgets_labelled(&mut ed, &ctx, &invert_label)[0].center();
        click_at(&mut ed, &ctx, invert);
        assert!(ed.scene.active().mesh.mask.iter().all(|&weight| weight == 1.0));
        assert!(!widgets_labelled(&mut ed, &ctx, &invert_label).is_empty());
    }

    #[test]
    fn a_dock_tray_leaves_room_for_the_viewport_in_a_small_window() {
        let mut ed = Editor::default();
        ed.show_welcome = false;
        ed.inspector_width = 420.0;
        let ctx = egui::Context::default();
        menu_dock::place(&ctx, &mut ed, DockMenu::Materials, PanelSide::Left);
        let (width, height) = crate::settings::WindowGeometry::MIN;
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, height));
        let mut canvas = egui::Rect::NOTHING;
        for _ in 0..6 {
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
                canvas = draw(ui, &mut ed).1;
            });
            out.textures_delta.clear();
        }
        assert!(canvas.width() >= 100.0, "remaining viewport width: {}", canvas.width());
        assert_eq!(ed.inspector_width, 420.0);
    }

    #[test]
    fn viewport_wireframe_settings_open_at_the_control() {
        let mut ed = Editor::for_tests();
        ed.layout = UiLayout::Workspaces;
        ed.show_welcome = false;
        let ctx = egui::Context::default();
        test_apply_theme(&ctx, false, 1.0, ed.layout);
        let pos = widgets_labelled(&mut ed, &ctx, "Wireframe")[0].center();
        frames_with(
            &mut ed,
            &ctx,
            vec![
                vec![egui::Event::PointerMoved(pos)],
                [true, false]
                    .into_iter()
                    .map(|pressed| egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Secondary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    })
                    .collect(),
                vec![],
            ],
        );

        let enable = widgets_matching(&mut ed, &ctx, |node| {
            node.label().is_some_and(|label| label.starts_with("Wireframe enabled"))
        });
        assert_eq!(enable.len(), 1);
        assert!(!ed.show_wireframe);
        click_at(&mut ed, &ctx, enable[0].center());
        assert!(ed.view.wireframe);
        let cyan = widgets_labelled(&mut ed, &ctx, "Electric Cyan");
        assert_eq!(cyan.len(), 1, "the controls stay open after enabling the overlay");
        click_at(&mut ed, &ctx, cyan[0].center());
        assert_eq!(ed.view.wireframe_color, [0.22, 0.74, 0.97]);
    }

    #[test]
    fn brush_reset_menu_and_palette_use_the_same_defaults() {
        let mut ed = Editor::default();
        ed.show_welcome = false;
        let ctx = egui::Context::default();
        let reset = widgets_labelled(&mut ed, &ctx, "Reset")[0].center();
        ed.falloff = oxy_sculpt::Falloff::Constant;
        click_at(&mut ed, &ctx, reset);
        let current = widgets_labelled(&mut ed, &ctx, Cmd::ResetCurrentBrush.label())[0].center();
        click_at(&mut ed, &ctx, current);
        assert_eq!(ed.falloff, oxy_sculpt::Falloff::Smooth);

        let kind = ed.brush_kind;
        *ed.strength_mut(kind) = 0.17;
        assert!(crate::palette::run_cmd(&mut ed, Cmd::ResetAllBrushes).is_some());
        let cancel = widgets_labelled(&mut ed, &ctx, "Cancel")[0].center();
        click_at(&mut ed, &ctx, cancel);
        assert_eq!(ed.strength(kind), 0.17);
        assert!(!ed.confirm_reset_brushes);

        click_at(&mut ed, &ctx, reset);
        let all = widgets_labelled(&mut ed, &ctx, Cmd::ResetAllBrushes.label())[0].center();
        click_at(&mut ed, &ctx, all);
        assert_eq!(ed.strength(kind), 0.17, "settings are kept while asking");
        let confirm = widgets_labelled(&mut ed, &ctx, "Reset All Brushes")[0].center();
        click_at(&mut ed, &ctx, confirm);
        assert_eq!(ed.strength(kind), kind.default_strength());
        assert!(!ed.confirm_reset_brushes);
    }

    #[test]
    fn right_clicking_a_saved_preset_keeps_its_library_open() {
        let mut ed = Editor::default();
        ed.show_welcome = false;
        let name = "My saved brush";
        ed.presets.push(ed.capture_preset(name));
        let ctx = egui::Context::default();
        let library_button = widgets_labelled(&mut ed, &ctx, "Presets…")[0].center();
        click_at(&mut ed, &ctx, library_button);
        let row = widgets_labelled(&mut ed, &ctx, name)[0].center();
        frames_with(
            &mut ed,
            &ctx,
            vec![
                vec![egui::Event::PointerMoved(row)],
                [true, false]
                    .into_iter()
                    .map(|pressed| egui::Event::PointerButton {
                        pos: row,
                        button: egui::PointerButton::Secondary,
                        pressed,
                        modifiers: Default::default(),
                    })
                    .collect(),
                vec![],
            ],
        );
        assert!(!widgets_labelled(&mut ed, &ctx, name).is_empty(), "the preset library is still open");
        assert!(!widgets_labelled(&mut ed, &ctx, "Import file…").is_empty());
        let export = widgets_labelled(&mut ed, &ctx, "Export to a file…")[0].center();
        click_at(&mut ed, &ctx, export);
        assert_eq!(ed.request_export_preset.as_ref().map(|p| p.name.as_str()), Some(name));
        assert!(!widgets_labelled(&mut ed, &ctx, name).is_empty(), "the preset library is still open");
    }

    #[test]
    fn matcap_color_previews_in_materials_and_applies_with_undo() {
        use oxy_doc::viewport::MatcapColor;

        let mut ed = Editor::default();
        ed.show_welcome = false;
        let ctx = egui::Context::default();
        let matcap = ed.matcap;
        let tile = widgets_labelled(&mut ed, &ctx, plain::MATERIAL_TILE)[0].center();
        click_at(&mut ed, &ctx, tile);

        let slate = MatcapColor { tint: [103, 150, 207], brightness: 100 };
        let click = |ed: &mut Editor, label: &str| {
            let rect = widgets_labelled(ed, &ctx, label).into_iter().next().unwrap_or_else(|| panic!("no {label}"));
            click_at(ed, &ctx, rect.center());
        };
        click(&mut ed, "Matcap color…");
        click(&mut ed, "Slate");
        assert_eq!(ed.matcap_color_preview, Some((None, slate)));
        assert_eq!(ed.scene.matcap_color, MatcapColor::default());
        assert_eq!(ed.matcap, matcap);
        click(&mut ed, "Cancel");
        assert!(ed.matcap_color_preview.is_none());
        assert_eq!(ed.scene.matcap_color, MatcapColor::default());

        click(&mut ed, "Matcap color…");
        click(&mut ed, "Slate");
        click(&mut ed, "Apply");
        assert_eq!(ed.scene.matcap_color, slate);
        assert_eq!(ed.matcap, matcap);
        ed.undo();
        assert_eq!(ed.scene.matcap_color, MatcapColor::default());
    }

    #[test]
    fn custom_material_color_picker_opens_inside_the_materials_popup() {
        let mut ed = Editor::default();
        ed.show_welcome = false;
        ed.view.lighting.enabled = true;
        ed.view.lighting.light_matcap = true;
        let ctx = egui::Context::default();
        let tile = widgets_labelled(&mut ed, &ctx, plain::MATERIAL_TILE)[0].center();
        click_at(&mut ed, &ctx, tile);
        let custom = widgets_labelled(&mut ed, &ctx, "Custom")
            .into_iter()
            .find(|rect| rect.top() > 40.0)
            .expect("material color mode below the menu bar")
            .center();
        click_at(&mut ed, &ctx, custom);
        let swatch = widgets_labelled(&mut ed, &ctx, "Edit surface color")[0].center();
        let before = ed.view.lighting.surface;
        click_at(&mut ed, &ctx, swatch);
        let open_swatch = widgets_labelled(&mut ed, &ctx, "Close surface color picker")[0].center();
        assert_eq!(ed.view.lighting.surface, before);
        click_at(&mut ed, &ctx, open_swatch);
        assert!(!widgets_labelled(&mut ed, &ctx, "Edit surface color").is_empty());
    }

    /// Press and release at `at` with `modifiers`, `clicks` times in quick
    /// succession (2 for a double-click).
    fn click_with(ed: &mut Editor, ctx: &egui::Context, at: egui::Pos2, modifiers: egui::Modifiers, clicks: u32) {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1440.0, 900.0));
        let button =
            |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers };
        // Press and release in the same frame, as a real mouse click
        // usually arrives from the window (a test that spread them over two
        // frames didn't see the row taking the eye's clicks).
        let mut frames = vec![vec![egui::Event::PointerMoved(at)]];
        for _ in 0..clicks {
            frames.push(vec![button(true), button(false)]);
        }
        frames.push(vec![]);
        let start = ctx.input(|i| i.time) + 1.0;
        for (k, events) in frames.into_iter().enumerate() {
            let raw = egui::RawInput {
                screen_rect: Some(screen),
                events,
                time: Some(start + k as f64 * 0.05),
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                draw(ui, ed);
            });
            out.textures_delta.clear();
        }
    }

    /// Run one frame per entry of `frames`, each with those input events.
    fn frames_with(ed: &mut Editor, ctx: &egui::Context, frames: Vec<Vec<egui::Event>>) {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1440.0, 900.0));
        let start = ctx.input(|i| i.time) + 1.0;
        for (k, events) in frames.into_iter().enumerate() {
            let raw = egui::RawInput {
                screen_rect: Some(screen),
                events,
                time: Some(start + k as f64 * 0.05),
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                draw(ui, ed);
            });
            out.textures_delta.clear();
        }
    }

    fn primary(at: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn the_own_title_bar_moves_resizes_and_closes_the_window() {
        use crate::title_bar::{Edge, WindowRequest};
        let mut ed = Editor::default();
        ed.show_welcome = false;
        ed.own_title_bar = true;
        let ctx = egui::Context::default();
        test_apply_theme(&ctx, false, 1.0, ed.layout);
        let file = widgets_labelled(&mut ed, &ctx, "File");
        assert_eq!(file.len(), 1, "{file:?}");
        let mark = widgets_labelled(&mut ed, &ctx, "OxyBrush Beta");
        assert_eq!(mark.len(), 1);
        assert!(mark[0].right() <= file[0].left());
        assert!(mark[0].width() <= 16.0);
        let empty = egui::pos2(1000.0, file[0].center().y);
        // The tabs stay in their own row under the bar.
        let plus = widgets_labelled(&mut ed, &ctx, "New project");
        assert!(
            plus.iter().any(|r| r.top() >= file[0].bottom() && r.top() < file[0].bottom() + 40.0),
            "the tab row is right under the bar: {plus:?} vs {file:?}"
        );

        // Dragging the empty bar moves the window; a menu takes its own click.
        frames_with(
            &mut ed,
            &ctx,
            vec![
                vec![egui::Event::PointerMoved(empty)],
                vec![primary(empty, true)],
                vec![egui::Event::PointerMoved(empty + egui::vec2(30.0, 5.0))],
                vec![egui::Event::PointerMoved(empty + egui::vec2(60.0, 10.0))],
            ],
        );
        assert_eq!(ed.window_request.take(), Some(WindowRequest::Drag));
        frames_with(&mut ed, &ctx, vec![vec![primary(empty + egui::vec2(60.0, 10.0), false)], vec![]]);
        ed.window_request = None;
        click_with(&mut ed, &ctx, file[0].center(), egui::Modifiers::NONE, 1);
        assert_eq!(ed.window_request.take(), None, "a click on File opens the menu, not a window drag");
        click_with(&mut ed, &ctx, file[0].center(), egui::Modifiers::NONE, 1);

        // Double-click the empty bar: maximize.
        click_with(&mut ed, &ctx, empty, egui::Modifiers::NONE, 2);
        assert_eq!(ed.window_request.take(), Some(WindowRequest::ToggleMaximize));

        // The window buttons.
        for (label, want) in [
            ("Minimize", WindowRequest::Minimize),
            ("Maximize", WindowRequest::ToggleMaximize),
            ("Close", WindowRequest::Close),
        ] {
            let at = widgets_labelled(&mut ed, &ctx, label);
            assert_eq!(at.len(), 1, "{label}: {at:?}");
            assert!(at[0].right() > 1300.0, "{label} is at the right end of the bar: {at:?}");
            click_with(&mut ed, &ctx, at[0].center(), egui::Modifiers::NONE, 1);
            assert_eq!(ed.window_request.take(), Some(want), "{label}");
        }

        // A press on the bottom edge or a corner resizes, even over the model.
        for (at, edge) in [(egui::pos2(720.0, 898.0), Edge::South), (egui::pos2(1438.0, 898.0), Edge::SouthEast)] {
            frames_with(&mut ed, &ctx, vec![vec![egui::Event::PointerMoved(at)], vec![primary(at, true)]]);
            assert_eq!(ed.window_request.take(), Some(WindowRequest::Resize(edge)), "{at:?}");
            frames_with(&mut ed, &ctx, vec![vec![primary(at, false)], vec![]]);
        }

        // Maximized: the button restores, and the edges don't resize.
        ed.window_maximized = true;
        assert_eq!(widgets_labelled(&mut ed, &ctx, "Restore").len(), 1);
        let at = egui::pos2(720.0, 898.0);
        frames_with(&mut ed, &ctx, vec![vec![egui::Event::PointerMoved(at)], vec![primary(at, true)]]);
        assert_eq!(ed.window_request.take(), None);
        frames_with(&mut ed, &ctx, vec![vec![primary(at, false)], vec![]]);

        // With the system title bar the menu bar is only menus.
        ed.own_title_bar = false;
        assert!(widgets_labelled(&mut ed, &ctx, "Close").is_empty());
        assert!(widgets_labelled(&mut ed, &ctx, "OxyBrush Beta").is_empty());
        click_with(&mut ed, &ctx, empty, egui::Modifiers::NONE, 2);
        assert_eq!(ed.window_request.take(), None);
    }

    #[test]
    fn with_the_macos_menu_bar_the_tabs_come_first() {
        let mut ed = Editor::default();
        ed.show_welcome = false;
        let ctx = egui::Context::default();
        test_apply_theme(&ctx, false, 1.0, ed.layout);
        assert_eq!(widgets_labelled(&mut ed, &ctx, "File").len(), 1);
        let plus_below =
            widgets_labelled(&mut ed, &ctx, "New project").into_iter().map(|r| r.top()).fold(f32::MAX, f32::min);
        ed.native_menu_bar = true;
        assert!(widgets_labelled(&mut ed, &ctx, "File").is_empty(), "no menu row in the window");
        let plus_top =
            widgets_labelled(&mut ed, &ctx, "New project").into_iter().map(|r| r.top()).fold(f32::MAX, f32::min);
        assert!(plus_top < plus_below - 10.0, "the tab row moves up: {plus_top} vs {plus_below}");
    }

    #[test]
    fn piece_rows_take_left_clicks_on_their_own_buttons() {
        // The whole row senses clicks too (select, right-click menu). It
        // used to be registered on top of the row's widgets and swallowed
        // their left clicks: the eye did nothing, nor did double-click to
        // rename or Alt+click to isolate.
        let mut ed = Editor::default();
        ed.show_welcome = false;
        ed.duplicate_active(None);
        ed.scene.set_active(0);
        let ctx = egui::Context::default();
        test_apply_theme(&ctx, false, 1.0, ed.layout);
        let eyes = widgets_labelled(&mut ed, &ctx, plain::PIECE_HIDE);
        assert!(eyes.len() >= 2, "an eye button per piece: {eyes:?}");
        let n = ed.scene.pieces.len();

        // Click the eye of a piece that isn't the active one: it hides and
        // shows, and the active piece stays as it was (the row used to take
        // the click and select the piece instead).
        click_with(&mut ed, &ctx, eyes[1].center(), egui::Modifiers::NONE, 1);
        assert!(!ed.scene.pieces[1].visible, "the eye hides the piece");
        assert!(ed.scene.pieces[0].visible);
        assert_eq!(ed.scene.active_index(), 0, "the eye doesn't select the piece");
        click_with(&mut ed, &ctx, eyes[1].center(), egui::Modifiers::NONE, 1);
        assert!(ed.scene.pieces[1].visible, "and shows it again");
        // The active piece's eye works too.
        click_with(&mut ed, &ctx, eyes[0].center(), egui::Modifiers::NONE, 1);
        assert!(!ed.scene.pieces[0].visible);
        click_with(&mut ed, &ctx, eyes[0].center(), egui::Modifiers::NONE, 1);
        assert!(ed.scene.pieces[0].visible);

        // Alt+click the second piece's eye: only it stays shown. (Alt also
        // reaches the app through its own key state, as from the window.)
        ed.modifiers.alt = true;
        click_with(&mut ed, &ctx, eyes[1].center(), egui::Modifiers::ALT, 1);
        ed.modifiers.alt = false;
        let shown: Vec<bool> = ed.scene.pieces.iter().map(|p| p.visible).collect();
        assert_eq!(shown.iter().filter(|&&v| v).count(), 1, "Alt+click isolates: {shown:?}");
        assert!(shown[1]);
        for p in &mut ed.scene.pieces {
            p.visible = true;
        }

        // Click the second piece's name: it becomes the active piece.
        let name = ed.scene.pieces[1].name.clone();
        let names = widgets_labelled(&mut ed, &ctx, &name);
        let at = names.first().expect("the name button").center();
        click_with(&mut ed, &ctx, at, egui::Modifiers::NONE, 1);
        assert_eq!(ed.scene.active_index(), 1, "clicking the name selects the piece");
        let key = egui::Event::Key {
            key: egui::Key::ArrowUp,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        frames_with(&mut ed, &ctx, vec![vec![key]]);
        assert_eq!(ed.scene.active_index(), 0, "Up immediately after clicking selects the previous row");

        // Double-click it: rename starts.
        click_with(&mut ed, &ctx, at, egui::Modifiers::NONE, 2);
        let id = ed.scene.pieces[1].id;
        assert_eq!(ed.documents[ed.active_document].renaming_piece, Some(id), "double-click renames");
        assert_eq!(ed.scene.pieces.len(), n);
    }

    #[test]
    fn renaming_a_piece_selects_its_name_and_a_click_away_ends_it() {
        // #413: the name field stayed focused after a click elsewhere when
        // the name hadn't changed, and the old name had to be deleted by hand.
        let mut ed = Editor::default();
        ed.show_welcome = false;
        let ctx = egui::Context::default();
        test_apply_theme(&ctx, false, 1.0, ed.layout);
        let name = ed.scene.pieces[0].name.clone();
        let at = widgets_labelled(&mut ed, &ctx, &name).first().expect("the name").center();
        click_with(&mut ed, &ctx, at, egui::Modifiers::NONE, 2);
        let id = ed.scene.pieces[0].id;
        assert_eq!(ed.documents[ed.active_document].renaming_piece, Some(id));
        // A click on the model without typing: renaming ends, name unchanged.
        click_with(&mut ed, &ctx, egui::pos2(700.0, 450.0), egui::Modifiers::NONE, 1);
        frames_with(&mut ed, &ctx, vec![vec![], vec![]]);
        assert_eq!(ed.documents[ed.active_document].renaming_piece, None, "a click away ends renaming");
        assert_eq!(ed.scene.pieces[0].name, name);
        assert!(ctx.memory(|m| m.focused()).is_none(), "nothing keeps the keyboard");
        // Again, and type: the new name replaces the whole old one.
        click_with(&mut ed, &ctx, at, egui::Modifiers::NONE, 2);
        frames_with(&mut ed, &ctx, vec![vec![egui::Event::Text("Head".into())], vec![]]);
        frames_with(
            &mut ed,
            &ctx,
            vec![
                vec![egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Default::default(),
                }],
                vec![],
            ],
        );
        assert_eq!(ed.scene.pieces[0].name, "Head");
    }

    #[test]
    fn brush_tile_opens_the_picker() {
        let mut ed = Editor::default();
        ed.show_welcome = false;
        let ctx = egui::Context::default();
        test_apply_theme(&ctx, false, 1.0, ed.layout);
        // Lay out once with the pointer away from everything.
        click_at(&mut ed, &ctx, egui::pos2(700.0, 450.0));
        assert!(!egui::Popup::is_any_open(&ctx));
        // The brush tile is the first tile at the top of the left panel (under menu, tab bar and toolbar).
        click_at(&mut ed, &ctx, egui::pos2(37.0, 131.0));
        assert!(egui::Popup::is_any_open(&ctx), "clicking the brush tile opens the picker");
    }

    /// Press at `from`, move to `to` over several frames, release.
    fn drag(ed: &mut Editor, ctx: &egui::Context, from: egui::Pos2, to: egui::Pos2) {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1440.0, 900.0));
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let mut frames = vec![vec![egui::Event::PointerMoved(from)], vec![button(from, true)]];
        for i in 1..=10 {
            frames.push(vec![egui::Event::PointerMoved(from + (to - from) * (i as f32 / 10.0))]);
        }
        frames.push(vec![button(to, false)]);
        frames.push(vec![]);
        for events in frames {
            let raw = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
            let mut out = ctx.run_ui(raw, |ui| {
                draw(ui, ed);
            });
            out.textures_delta.clear();
        }
    }

    #[test]
    fn tools_opens_radial_controls_with_inspector_hidden() {
        let mut ed = Editor::default();
        ed.layout = UiLayout::Standard;
        ed.show_welcome = false;
        ed.show_inspector = false;
        let ctx = egui::Context::default();
        let tools = widgets_labelled(&mut ed, &ctx, "Tools");
        assert_eq!(tools.len(), 1);
        click_at(&mut ed, &ctx, tools[0].center());
        let radial = widgets_labelled(&mut ed, &ctx, "Radial symmetry…");
        assert_eq!(radial.len(), 1);
        click_at(&mut ed, &ctx, radial[0].center());
        assert!(ed.show_symmetry);
        assert_eq!(widgets_labelled(&mut ed, &ctx, "Recentre").len(), 1);
    }

    #[test]
    fn view_opens_a_draggable_shading_panel_with_backface_culling() {
        let mut ed = Editor::default();
        ed.layout = UiLayout::Standard;
        ed.show_welcome = false;
        let ctx = egui::Context::default();
        let view = widgets_labelled(&mut ed, &ctx, "View");
        assert_eq!(view.len(), 1);
        click_at(&mut ed, &ctx, view[0].center());
        let shading = widgets_labelled(&mut ed, &ctx, "Shading…");
        assert_eq!(shading.len(), 1);
        click_at(&mut ed, &ctx, shading[0].center());
        assert!(ed.show_shading);

        let culling = widgets_labelled(&mut ed, &ctx, "Backface culling");
        assert_eq!(culling.len(), 1);
        click_at(&mut ed, &ctx, culling[0].center());
        assert!(ed.view.backface_culling);

        let panel_corner = || egui::AreaState::load(&ctx, egui::Id::unique(SHADING_WINDOW_ID)).unwrap().left_top_pos();
        let before = panel_corner();
        let handle = before + egui::vec2(85.0, 12.0);
        let delta = egui::vec2(-170.0, 76.0);
        drag(&mut ed, &ctx, handle, handle + delta);
        let movement = panel_corner() - before;
        assert!(movement.x < -120.0 && movement.y > 50.0, "the Shading panel moved by {movement:?}");
    }

    #[test]
    fn dragging_the_axis_gizmo_orbits_and_clicking_an_end_still_snaps() {
        let mut ed = Editor::default();
        ed.show_welcome = false;
        let ctx = egui::Context::default();
        test_apply_theme(&ctx, false, 1.0, ed.layout);
        // Where the viewport is, so where the gizmo is (84 pt square, 10 pt from the top right).
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1440.0, 900.0));
        let mut canvas = egui::Rect::NOTHING;
        let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            canvas = draw(ui, &mut ed).1;
        });
        out.textures_delta.clear();
        let centre = canvas.right_top() + egui::vec2(-10.0 - 42.0, 10.0 + 42.0);
        let (yaw, pitch) = (ed.camera.yaw, ed.camera.pitch);
        // A drag that starts on the gizmo turns the view, both ways.
        drag(&mut ed, &ctx, centre + egui::vec2(-20.0, 30.0), centre + egui::vec2(60.0, 10.0));
        assert!((ed.camera.yaw - yaw).abs() > 0.1, "yaw {yaw} -> {}", ed.camera.yaw);
        assert!((ed.camera.pitch - pitch).abs() > 0.01, "pitch {pitch} -> {}", ed.camera.pitch);
        // A drag elsewhere in the viewport isn't the gizmo's (the app handles it).
        let (yaw, pitch) = (ed.camera.yaw, ed.camera.pitch);
        drag(&mut ed, &ctx, canvas.center(), canvas.center() + egui::vec2(80.0, 0.0));
        assert_eq!((ed.camera.yaw, ed.camera.pitch), (yaw, pitch));
    }

    #[test]
    fn dragging_a_brush_rearranges_the_shelf() {
        let mut ed = Editor::default();
        ed.show_welcome = false;
        let ctx = egui::Context::default();
        test_apply_theme(&ctx, false, 1.0, ed.layout);
        click_at(&mut ed, &ctx, egui::pos2(700.0, 450.0));
        let row = |ed: &Editor, k: BrushKind| ed.brush_order.iter().position(|b| *b == k).unwrap();
        assert_eq!(row(&ed, BrushKind::Draw), 0);
        // Drag Draw down onto the upper half of the fourth row (Smooth).
        let draw = widgets_labelled(&mut ed, &ctx, "Draw")[0].center();
        let smooth = widgets_labelled(&mut ed, &ctx, "Smooth")[0].center();
        drag(&mut ed, &ctx, draw, smooth - egui::vec2(0.0, 8.0));
        assert_eq!(row(&ed, BrushKind::Draw), 2, "order: {:?}", ed.brush_order);
        assert_eq!(ed.brush_order[0], BrushKind::Clay);
        assert_eq!(ed.number_key(BrushKind::Draw).as_deref(), Some("3"));
    }

    #[test]
    fn workspaces_narrow_brush_shelf_stacks_pickers_and_brushes() {
        let mut ed = Editor::default();
        ed.layout = UiLayout::Workspaces;
        ed.narrow_shelf = true;
        ed.show_welcome = false;
        let ctx = egui::Context::default();
        test_apply_theme(&ctx, false, 1.0, ed.layout);

        let toggle = widgets_labelled(&mut ed, &ctx, "Brushes")[0].center();
        click_at(&mut ed, &ctx, toggle);
        let title = widgets_labelled(&mut ed, &ctx, "Brush shelf")[0];
        let shelf_widget = |ed: &mut Editor, label| {
            widgets_labelled(ed, &ctx, label)
                .into_iter()
                .find(|rect| rect.top() > title.bottom())
                .unwrap_or_else(|| panic!("missing {label} in the shelf"))
        };
        let material = shelf_widget(&mut ed, plain::MATERIAL_TILE);
        let selection = shelf_widget(&mut ed, SELECTION_PICKER_TIP);
        let clay = shelf_widget(&mut ed, BrushKind::Clay.label());
        assert!(selection.top() - material.bottom() < 16.0, "{material:?} -> {selection:?}");
        assert!(clay.top() - selection.bottom() < 112.0, "{selection:?} -> {clay:?}");
        assert!((material.center().x - selection.center().x).abs() < 1.0);
        assert!((clay.center().x - selection.center().x).abs() < 1.0);
        assert!(title.right() < 100.0 && clay.right() < 100.0, "wide shelf: {title:?}, {clay:?}");

        click_at(&mut ed, &ctx, clay.center());
        assert_eq!(ed.brush_kind, BrushKind::Clay);
        click_at(&mut ed, &ctx, toggle);
        assert!(widgets_labelled(&mut ed, &ctx, "Brush shelf").is_empty());
    }

    #[test]
    fn a_workspace_brush_shelf_can_move_to_an_empty_bottom_dock() {
        use crate::workspace::{Dock, Panel, Workspace};
        let mut ed = Editor::default();
        ed.layout = UiLayout::Workspaces;
        ed.show_welcome = false;
        ed.favorite_brushes = vec![BrushKind::Inflate];
        let ctx = egui::Context::default();

        assert!(widgets_labelled(&mut ed, &ctx, "Brush shelf").is_empty());
        let toggle = widgets_labelled(&mut ed, &ctx, "Brushes")
            .into_iter()
            .find(|rect| rect.top() > 45.0 && rect.bottom() < 130.0)
            .expect("tool row has a shelf button");
        click_at(&mut ed, &ctx, toggle.center());
        let title = widgets_labelled(&mut ed, &ctx, "Brush shelf")[0].center();
        drag(&mut ed, &ctx, title, egui::pos2(700.0, 849.0));
        let brushes = |ed: &Editor| {
            ed.workspace.placements().into_iter().find(|entry| entry.panel == Panel::Brushes).unwrap().dock
        };
        assert_eq!(brushes(&ed), Dock::Bottom);
        let bottom_title = widgets_labelled(&mut ed, &ctx, "Brush shelf")[0].center();
        assert!(bottom_title.y > title.y);
        let bottom_brushes = widgets_labelled(&mut ed, &ctx, "Clay");
        assert!(bottom_brushes.iter().any(|rect| rect.top() > bottom_title.y && rect.bottom() < 875.0));
        assert_eq!(widgets_labelled(&mut ed, &ctx, SELECTION_PICKER_TIP).len(), 1);

        ed.workspace.selected = Workspace::Paint;
        assert_eq!(brushes(&ed), Dock::Left);
        ed.workspace.selected = Workspace::Sculpt;
        assert_eq!(brushes(&ed), Dock::Bottom);
    }

    #[test]
    fn keyboard_brush_finder_uses_the_available_window_height() {
        use crate::palette::{Palette, PaletteMode};
        let mut ed = Editor::for_tests();
        ed.layout = UiLayout::Workspaces;
        ed.show_welcome = false;
        ed.show_panels = false;
        let ctx = egui::Context::default();
        test_apply_theme(&ctx, false, 1.0, ed.layout);
        ed.palette = Some(Palette::new(PaletteMode::Brushes));
        let brush = BrushKind::ALL[21];
        let row = widgets_labelled(&mut ed, &ctx, brush.label())[0];
        click_at(&mut ed, &ctx, row.center());
        assert_eq!(ed.brush_kind, brush);
        assert!(ed.palette.is_none());
    }

    #[test]
    fn brush_picker_last_row_is_clickable_from_top_and_bottom_docks() {
        use crate::workspace::{Dock, Panel};
        for dock in [Dock::Top, Dock::Bottom] {
            let mut ed = Editor::for_tests();
            ed.layout = UiLayout::Workspaces;
            ed.show_welcome = false;
            ed.show_inspector = false;
            ed.workspace.place(Panel::StrokeControls, dock, None);
            let ctx = egui::Context::default();
            test_apply_theme(&ctx, false, 1.0, ed.layout);
            let picker = widgets_labelled(&mut ed, &ctx, plain::BRUSH_TILE)[0];
            click_at(&mut ed, &ctx, picker.center());
            let last = *BrushKind::ALL.last().unwrap();
            let thumb = widgets_labelled(&mut ed, &ctx, last.label())[0];
            match dock {
                Dock::Top => assert!(thumb.top() > picker.bottom()),
                Dock::Bottom => assert!(thumb.bottom() < picker.top()),
                _ => unreachable!(),
            }
            click_at(&mut ed, &ctx, thumb.center());
            assert_eq!(ed.brush_kind, last, "last row should be visible in {dock:?}");
        }
    }

    #[test]
    fn workspace_mirror_and_levels_are_visible_without_opening_scene() {
        let mut ed = Editor::for_tests();
        ed.layout = UiLayout::Workspaces;
        ed.show_welcome = false;
        ed.show_inspector = false;
        let ctx = egui::Context::default();
        test_apply_theme(&ctx, false, 1.0, ed.layout);
        for width in [1440.0, 610.0] {
            let size = egui::vec2(width, 800.0);
            let widgets = |ed: &mut Editor, label| {
                widgets_in_screen(ed, &ctx, size, |node| node.label().or_else(|| node.value()) == Some(label))
            };
            let mirror = widgets(&mut ed, "Mirror")[0];
            let levels = widgets(&mut ed, "No levels")[0];
            let scene = widgets(&mut ed, "Scene")[0];
            assert!(mirror.top() < 110.0 && levels.top() < 110.0);
            assert!(levels.right() <= size.x);
            assert!(mirror.bottom() <= levels.top(), "mirror belongs beside Undo");
            assert!((levels.center().y - scene.center().y).abs() < 8.0, "levels should stay beside Scene");
            let x = widgets(&mut ed, "X")
                .into_iter()
                .find(|r| r.left() >= mirror.right() && (r.center().y - mirror.center().y).abs() < 8.0)
                .expect("X axis in the toolbar");
            let on = ed.symmetry().x;
            click_in_screen(&mut ed, &ctx, x.center(), size);
            assert_ne!(ed.symmetry().x, on);
        }
    }

    #[test]
    fn gnm_workspace_edits_one_draft_across_docked_and_floating_controls() {
        use crate::gnm_ui as gnm;
        use crate::workspace::Workspace;

        let mut ed = Editor::for_tests();
        ed.layout = UiLayout::Workspaces;
        ed.show_welcome = false;
        ed.show_inspector = true;
        ed.show_panels = true;
        ed.workspace.selected = Workspace::Gnm;
        let ctx = egui::Context::default();
        assert!(!widgets_labelled(&mut ed, &ctx, "OxyForm").is_empty());
        let choose = widgets_labelled(&mut ed, &ctx, "Choose template…")[0].center();
        click_at(&mut ed, &ctx, choose);
        assert_eq!(ed.request_gnm.take(), Some(gnm::Request::Add));
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../oxy-io/tests/data/gnm_card.npz");
        gnm::start(&mut ed, path);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !gnm::ready(&ed) {
            assert!(std::time::Instant::now() < deadline);
            gnm::update(&mut ed).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let original = gnm::preview(&ed).unwrap().positions.clone();
        for workspace in [Workspace::Gnm, Workspace::Sculpt, Workspace::Gnm] {
            ed.workspace.selected = workspace;
            assert_eq!(widgets_labelled(&mut ed, &ctx, "Apply as piece").len(), 1);
            assert_eq!(gnm::preview(&ed).unwrap().positions, original);
        }
        let apply = widgets_labelled(&mut ed, &ctx, "Apply as piece")[0].center();
        click_at(&mut ed, &ctx, apply);
        assert!(ed.gnm.is_none());
        assert!(gnm::editable(&ed).is_some());
        let edit = widgets_labelled(&mut ed, &ctx, "Reopen controls…")[0].center();
        click_at(&mut ed, &ctx, edit);
        assert_eq!(ed.request_gnm.take(), Some(gnm::Request::Edit));
        let sculpt = widgets_labelled(&mut ed, &ctx, "Go to Sculpt")[0].center();
        click_at(&mut ed, &ctx, sculpt);
        assert_eq!(ed.workspace.selected, Workspace::Sculpt);
        assert!(widgets_labelled(&mut ed, &ctx, "Choose template…").is_empty());
    }

    #[test]
    fn desktop_workspaces_share_the_project_row_above_the_tool_controls() {
        let mut ed = Editor::for_tests();
        ed.layout = UiLayout::Workspaces;
        ed.show_welcome = false;
        ed.add_tab("sphere");
        ed.add_tab("cube");
        ed.favorite_brushes = vec![BrushKind::Draw, BrushKind::Clay];
        let ctx = egui::Context::default();
        test_apply_theme(&ctx, false, 1.0, ed.layout);
        let size = egui::vec2(1440.0, 800.0);
        let widgets = |ed: &mut Editor, label| {
            widgets_in_screen(ed, &ctx, size, |node| node.label().or_else(|| node.value()) == Some(label))
        };
        let workflow = widgets(&mut ed, "Retopology")
            .into_iter()
            .find(|rect| rect.top() < 70.0)
            .expect("Retopology tab in the header");
        let projects = widgets(&mut ed, "Projects")[0];
        let mirror = widgets(&mut ed, "Mirror")[0];
        let brushes = widgets(&mut ed, "Brushes")[0];
        let focal_shift = widgets(&mut ed, "Focal shift")[0];
        let levels = widgets(&mut ed, "No levels")[0];
        assert!((projects.center().y - workflow.center().y).abs() < 8.0, "{projects:?}, {workflow:?}");
        assert!(projects.right() < workflow.left());
        assert!((mirror.center().y - projects.center().y).abs() < 8.0);
        assert!(mirror.right() < projects.left() && levels.top() >= workflow.bottom());
        assert!((focal_shift.center().y - levels.center().y).abs() < 8.0, "{focal_shift:?}, {levels:?}");
        assert!(focal_shift.right() < levels.left() && levels.right() < brushes.left());

        let mut viewport = egui::Rect::NOTHING;
        let screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size));
        let _ = ctx.run_ui(egui::RawInput { screen_rect, ..Default::default() }, |ui| {
            viewport = draw(ui, &mut ed).1;
        });
        assert!(viewport.top() < 120.0, "the two rows leave room for the viewport: {viewport:?}");
    }

    #[test]
    fn workspace_stroke_sliders_keep_full_tracks_at_both_header_sizes() {
        let mut ed = Editor::for_tests();
        ed.layout = UiLayout::Workspaces;
        ed.show_welcome = false;
        ed.show_inspector = false;
        ed.add_tab("sphere");
        ed.add_tab("cube");
        ed.favorite_brushes = vec![BrushKind::Draw, BrushKind::Clay];
        let ctx = egui::Context::default();
        test_apply_theme(&ctx, false, 1.0, ed.layout);
        for width in [1440.0, 1024.0, 800.0, 610.0, 1440.0] {
            for control in ["No levels", "Scene", "Brushes", "Layout", "Projects"] {
                let buttons = widgets_in_screen(&mut ed, &ctx, egui::vec2(width, 800.0), |node| {
                    node.label().or_else(|| node.value()) == Some(control)
                });
                assert!(
                    buttons.iter().any(|r| r.right() <= width && r.top() < 200.0),
                    "width {width}, {control}: {buttons:?}"
                );
            }
            let sliders = widgets_in_screen(&mut ed, &ctx, egui::vec2(width, 800.0), |node| {
                node.role() == egui::accesskit::Role::Slider
            });
            let tracks: Vec<_> = sliders.iter().filter(|r| r.top() < 200.0).collect();
            assert_eq!(tracks.len(), 3, "width {width}: {sliders:?}");
            for track in tracks {
                assert!(
                    track.width() >= 100.0 && track.height() >= 20.0 && track.right() <= width,
                    "width {width}: {track:?}"
                );
            }
        }
    }

    #[test]
    fn compact_workspace_switcher_keeps_global_controls_in_view() {
        let mut ed = Editor::for_tests();
        ed.layout = UiLayout::Workspaces;
        ed.show_welcome = false;
        ed.show_inspector = false;
        let ctx = egui::Context::default();
        let size = egui::vec2(520.0, 800.0);
        let widgets = |ed: &mut Editor, label| widgets_in_screen(ed, &ctx, size, |node| node.label() == Some(label));

        let chooser = widgets(&mut ed, "Switch workspace")[0];
        let single_tab = ctx
            .data(|data| data.get_temp::<Vec<(egui::Rect, egui::Rect)>>(egui::Id::unique("tab_bar_test_tabs")))
            .unwrap();
        assert_eq!(single_tab.len(), 1);
        assert!(single_tab[0].0.is_positive() && single_tab[0].1.right() < chooser.left());
        for label in ["Scene", "Brushes", "Layout"] {
            assert!(
                widgets(&mut ed, label)
                    .iter()
                    .any(|rect| { rect.top() >= chooser.bottom() && rect.top() < 110.0 && rect.right() <= size.x }),
                "{label} should stay visible below the chooser"
            );
        }
        click_in_screen(&mut ed, &ctx, chooser.center(), size);
        let choices = widgets(&mut ed, "Presentation");
        let next = choices
            .iter()
            .find(|rect| rect.top() >= chooser.bottom() && rect.left() < chooser.right())
            .expect("the pop-up lists Presentation below its switcher");
        click_in_screen(&mut ed, &ctx, next.center(), size);
        assert_eq!(ed.workspace.selected, crate::workspace::Workspace::Presentation);
        assert!(!widgets(&mut ed, "Switch workspace").is_empty());
    }

    #[test]
    fn retopology_starts_and_finishes_from_its_workspace_strip() {
        use crate::workspace::Panel;
        let mut ed = Editor::default();
        ed.layout = UiLayout::Workspaces;
        ed.show_welcome = false;
        ed.show_inspector = false;
        let ctx = egui::Context::default();
        let tab = widgets_labelled(&mut ed, &ctx, "Retopology")
            .into_iter()
            .find(|rect| rect.top() > 25.0 && rect.top() < 55.0)
            .expect("Retopology workflow tab");
        click_at(&mut ed, &ctx, tab.center());

        let start = widgets_labelled(&mut ed, &ctx, "Draw quads")[0].center();
        click_at(&mut ed, &ctx, start);
        assert!(ed.retopo.is_some());
        assert!(ed.show_inspector && ed.workspace.is_open(Panel::Retopology));
        let contour = widgets_labelled(&mut ed, &ctx, "Contour")
            .into_iter()
            .find(|rect| rect.center().x < 900.0)
            .expect("contour action in the tool strip");
        click_at(&mut ed, &ctx, contour.center());
        assert!(ed.retopo.as_ref().unwrap().mode == crate::retopo::DrawMode::Contour);
        let strip = widgets_labelled(&mut ed, &ctx, "Draw strip")
            .into_iter()
            .find(|rect| rect.center().x < 900.0)
            .expect("strip mode in the tool strip");
        click_at(&mut ed, &ctx, strip.center());
        assert!(ed.retopo.as_ref().unwrap().mode == crate::retopo::DrawMode::Strip);
        assert!(!widgets_labelled(&mut ed, &ctx, "Apply strip").is_empty());
        let done = widgets_labelled(&mut ed, &ctx, "Done")
            .into_iter()
            .find(|rect| rect.center().x < 900.0)
            .expect("Done action in the tool strip");
        click_at(&mut ed, &ctx, done.center());
        assert!(ed.retopo.is_none());
    }

    #[test]
    fn workspace_strips_surface_modeling_and_vertex_color_tools() {
        use crate::workspace::Workspace;

        let mut ed = Editor::default();
        ed.layout = UiLayout::Workspaces;
        ed.show_welcome = false;
        ed.scene.active_mut().mesh = oxy_mesh::primitives::cube(2, 1.0);
        let ctx = egui::Context::default();

        ed.workspace.selected = Workspace::Retopology;
        let poly_edit = widgets_labelled(&mut ed, &ctx, "Poly Edit…")[0].center();
        click_at(&mut ed, &ctx, poly_edit);
        assert!(ed.poly_edit.is_some());
        let done = widgets_labelled(&mut ed, &ctx, "Done modeling")[0].center();
        click_at(&mut ed, &ctx, done);
        assert!(ed.poly_edit.is_none());
        assert!(!widgets_labelled(&mut ed, &ctx, "Draw quads").is_empty());

        ed.workspace.selected = Workspace::Paint;
        ed.texture_paint = false;
        let filter = widgets_labelled(&mut ed, &ctx, "Color Filter…")[0].center();
        click_at(&mut ed, &ctx, filter);
        assert!(ed.show_color_filter);
    }

    #[test]
    fn workspace_inspector_tabs_switch_content_and_remember_each_workflow() {
        use crate::workspace::{Panel, Workspace};
        let mut ed = Editor::default();
        ed.layout = UiLayout::Workspaces;
        ed.show_welcome = false;
        let ctx = egui::Context::default();
        let tab = |ed: &mut Editor, label| {
            widgets_labelled(ed, &ctx, label)
                .into_iter()
                .find(|rect| rect.center().x > 1000.0)
                .unwrap_or_else(|| panic!("missing inspector tab {label}"))
                .center()
        };

        assert!(widgets_labelled(&mut ed, &ctx, "Turn on Living strokes").is_empty());
        let layers = tab(&mut ed, "Layers");
        click_at(&mut ed, &ctx, layers);
        assert!(!ed.workspace.is_open(Panel::Pieces));
        assert!(!widgets_labelled(&mut ed, &ctx, "Turn on Living strokes").is_empty());

        let alpha = tab(&mut ed, "Alpha");
        click_at(&mut ed, &ctx, alpha);
        assert!(ed.workspace.is_open(Panel::Alpha));
        assert!(!ed.workspace.is_open(Panel::Brush));
        assert!(!widgets_labelled(&mut ed, &ctx, "Load image…").is_empty());

        ed.workspace.selected = Workspace::Paint;
        assert!(ed.workspace.is_open(Panel::Pieces));
        assert!(ed.workspace.is_open(Panel::Brush));
        assert!(widgets_labelled(&mut ed, &ctx, "Turn on Living strokes").is_empty());
        ed.workspace.selected = Workspace::Sculpt;
        assert!(ed.workspace.is_open(Panel::Layers));
        assert!(ed.workspace.is_open(Panel::Alpha));
    }

    #[test]
    fn custom_toolbar_runs_the_builtin_command_in_its_workspace() {
        let mut ed = Editor::default();
        ed.layout = UiLayout::Workspaces;
        let ctx = egui::Context::default();
        ed.workspace.place_toolbar_command("Undo", 0);
        ed.workspace.place_toolbar_command("SdfModeling", 1);
        let start = std::time::Instant::now();
        for _ in 0..1000 {
            std::hint::black_box(crate::menu_model::toolbar_items(std::hint::black_box(&ed)));
        }
        eprintln!("Two toolbar commands: {:.3} ms per lookup", start.elapsed().as_secs_f64());
        let items = crate::menu_model::toolbar_items(&ed);
        assert!(!items[0].enabled);
        assert!(items[1].enabled);
        let label = items[1].label.as_str();
        let buttons = widgets_labelled(&mut ed, &ctx, label);
        assert_eq!(buttons.len(), 1);
        assert!(ed.sdf_draft.is_none());
        click_at(&mut ed, &ctx, buttons[0].center());
        assert!(ed.sdf_draft.is_some());
        ed.workspace.selected = crate::workspace::Workspace::Paint;
        assert!(crate::menu_model::toolbar_items(&ed).is_empty());
    }

    #[test]
    fn custom_menu_shortcut_opens_nested_commands_without_overriding_the_keymap() {
        use crate::custom_menus::Entry;
        use crate::keymap::Chord;

        let mut ed = Editor::default();
        ed.show_welcome = false;
        let ctx = egui::Context::default();
        let chord = Chord::parse("ctrl+shift+k").unwrap();
        ed.workspace.custom_menus_mut().push(Entry::Menu {
            name: "Modeling".into(),
            items: vec![Entry::Menu {
                name: "Volume tools".into(),
                items: vec![Entry::Command("SdfModeling".into())],
                shortcut: Some(chord.token()),
            }],
            shortcut: Some("ctrl+s".into()),
        });
        crate::custom_menus::open_shortcut(&mut ed, Chord::parse("ctrl+s").unwrap(), &ctx);
        assert!(ed.open_custom_menu.is_none(), "Save has priority");
        crate::custom_menus::open_shortcut(&mut ed, chord, &ctx);
        assert!(ed.open_custom_menu.is_some());
        let button = widgets_labelled(&mut ed, &ctx, "SDF modeling…")[0].center();
        click_at(&mut ed, &ctx, button);
        assert!(ed.open_custom_menu.is_none());
        assert!(ed.sdf_draft.is_some());

        ed.workspace.selected = crate::workspace::Workspace::Paint;
        crate::custom_menus::open_shortcut(&mut ed, chord, &ctx);
        assert!(ed.open_custom_menu.is_none());
    }

    #[test]
    fn mesh_menu_opens_subdivide_and_project_for_the_selected_piece() {
        let mut ed = Editor::for_tests();
        ed.show_welcome = false;
        ed.layout = UiLayout::Standard;
        ed.scene.pieces.push(oxy_doc::Piece::new("Source sculpt", oxy_mesh::primitives::cube(1, 1.0)));
        let ctx = egui::Context::default();
        let menu = widgets_labelled(&mut ed, &ctx, "Mesh").into_iter().find(|r| r.top() < 50.0).unwrap();
        click_at(&mut ed, &ctx, menu.center());
        let item = widgets_labelled(&mut ed, &ctx, "Subdivide and project…")[0].center();
        click_at(&mut ed, &ctx, item);
        assert!(ed.subdivide_project.is_some());
        let button = widgets_labelled(&mut ed, &ctx, "Cancel")[0].center();
        click_at(&mut ed, &ctx, button);
        assert!(ed.subdivide_project.is_none());
        assert!(ed.job.is_none());
    }

    #[test]
    fn workspace_layout_menu_reopens_an_inspector_tab_in_its_dock() {
        use crate::workspace::{Dock, Panel};

        let mut ed = Editor::default();
        ed.layout = UiLayout::Workspaces;
        ed.show_welcome = false;
        ed.show_inspector = false;
        ed.workspace.place(Panel::Brush, Dock::Left, None);
        ed.workspace.place(Panel::Alpha, Dock::Left, None);
        let ctx = egui::Context::default();

        for label in ["Layout", "Open panel", "Alpha"] {
            let rects = widgets_labelled(&mut ed, &ctx, label);
            assert_eq!(rects.len(), 1, "expected one {label} control");
            click_at(&mut ed, &ctx, rects[0].center());
        }

        assert!(ed.show_inspector);
        assert_eq!(ed.workspace.active_tab(&[Panel::Brush, Panel::Alpha]), Some(Panel::Alpha));
        assert!(ed.workspace.placements().iter().any(|entry| entry.panel == Panel::Alpha && entry.dock == Dock::Left));
    }

    #[test]
    fn named_workspace_profiles_switch_from_layout_and_restore_working_commands() {
        use crate::custom_menus::Entry;
        use crate::workspace::{Dock, Panel, Workspace};

        let mut ed = Editor::default();
        ed.layout = UiLayout::Workspaces;
        ed.show_welcome = false;
        let ctx = egui::Context::default();
        let click = |ed: &mut Editor, label| {
            let buttons = widgets_labelled(ed, &ctx, label);
            assert_eq!(buttons.len(), 1, "expected one {label}");
            click_at(ed, &ctx, buttons[0].center());
        };
        let profiles = |ed: &mut Editor| {
            click(ed, "Layout");
            click(ed, "Workspace profiles");
        };

        profiles(&mut ed);
        click(&mut ed, "Save as new profile…");
        assert!(!widgets_labelled(&mut ed, &ctx, "Save profile").is_empty());
        frames_with(&mut ed, &ctx, vec![vec![egui::Event::Text("Volume sculpt".into())], vec![]]);
        click(&mut ed, "Save profile");
        assert_eq!(ed.workspace.profile_name(Workspace::Sculpt), Some("Volume sculpt"));
        ed.workspace.place(Panel::BrushSize, Dock::Left, None);
        ed.workspace.place_toolbar_command("SdfModeling", 0);
        let chord = crate::keymap::Chord::parse("ctrl+shift+k").unwrap();
        ed.workspace.custom_menus_mut().push(Entry::Menu {
            name: "Volumes".into(),
            items: vec![Entry::Command("SdfModeling".into())],
            shortcut: Some(chord.token()),
        });

        profiles(&mut ed);
        click(&mut ed, "Workspace layout");
        assert!(!ed.workspace.is_open(Panel::BrushSize));
        assert!(crate::menu_model::toolbar_items(&ed).is_empty());
        crate::custom_menus::open_shortcut(&mut ed, chord, &ctx);
        assert!(ed.open_custom_menu.is_none());
        profiles(&mut ed);
        click(&mut ed, "Volume sculpt");
        assert!(ed.workspace.is_open(Panel::BrushSize));
        assert_eq!(crate::menu_model::toolbar_items(&ed).len(), 1);
        crate::custom_menus::open_shortcut(&mut ed, chord, &ctx);
        assert!(ed.open_custom_menu.is_some());
    }

    #[test]
    fn workspace_layout_menu_requests_native_file_dialogs() {
        let mut ed = Editor::default();
        ed.layout = UiLayout::Workspaces;
        ed.show_welcome = false;
        let ctx = egui::Context::default();
        let size = egui::vec2(1440.0, 900.0);
        for (label, expected) in [
            ("Save workspace layout…", UiAction::ExportWorkspaceLayout),
            ("Load workspace layout…", UiAction::ImportWorkspaceLayout),
        ] {
            let layout = widgets_labelled(&mut ed, &ctx, "Layout")[0].center();
            click_at(&mut ed, &ctx, layout);
            let item = widgets_labelled(&mut ed, &ctx, label)[0].center();
            assert_eq!(click_in_screen(&mut ed, &ctx, item, size), Some(expected));
        }
    }

    #[test]
    fn workspace_inspector_tab_can_reorder_and_detach() {
        use crate::workspace::{Dock, Panel};
        let mut ed = Editor::default();
        ed.layout = UiLayout::Workspaces;
        ed.show_welcome = false;
        let ctx = egui::Context::default();
        let tab = |ed: &mut Editor, label| {
            widgets_labelled(ed, &ctx, label)
                .into_iter()
                .find(|rect| rect.center().x > 1000.0)
                .unwrap_or_else(|| panic!("missing inspector tab {label}"))
        };
        let layers = tab(&mut ed, "Layers");
        click_at(&mut ed, &ctx, layers.center());
        let instances = tab(&mut ed, "Instances");
        drag(&mut ed, &ctx, layers.center(), egui::pos2(instances.right() - 4.0, instances.center().y));
        assert!(
            ed.workspace
                .placements()
                .windows(2)
                .any(|entries| entries[0].panel == Panel::Instances && entries[1].panel == Panel::Layers)
        );

        let layers = tab(&mut ed, "Layers");
        drag(&mut ed, &ctx, layers.center(), egui::pos2(43.0, 450.0));
        assert!(ed.workspace.placements().iter().any(|entry| entry.panel == Panel::Layers && entry.dock == Dock::Left));
        assert!(
            widgets_labelled(&mut ed, &ctx, "Turn on Living strokes").iter().any(|rect| rect.center().x < 300.0),
            "the active panel keeps its controls in the new dock"
        );
    }

    #[test]
    fn movable_brush_controls_keep_independent_docks_after_layout_import() {
        use crate::workspace::{Dock, Panel, Workspace};

        let mut ed = Editor::for_tests();
        ed.layout = UiLayout::Workspaces;
        ed.show_welcome = false;
        ed.show_inspector = false;
        let ctx = egui::Context::default();
        test_apply_theme(&ctx, false, 1.0, ed.layout);
        let slider_labels = |ed: &mut Editor, label: &str| {
            widgets_matching(ed, &ctx, |node| {
                node.role() == egui::accesskit::Role::Label && node.label().or_else(|| node.value()) == Some(label)
            })
        };

        let controls = [
            (Panel::BrushSize, "Size", Dock::Left, egui::pos2(43.0, 450.0)),
            (Panel::BrushStrength, "Strength", Dock::Right, egui::pos2(1398.0, 450.0)),
            (Panel::FocalShift, "Focal shift", Dock::Bottom, egui::pos2(700.0, 849.0)),
        ];
        let mut expected = Vec::new();
        for (panel, label, dock, target) in controls {
            let labels = slider_labels(&mut ed, label);
            assert_eq!(labels.len(), 1, "{label} should be drawn once");
            drag(&mut ed, &ctx, labels[0].center(), target);
            assert!(ed.workspace.is_open(panel), "drag should open {label} in a dock");
            assert!(ed.workspace.placements().iter().any(|entry| entry.panel == panel && entry.dock == dock));
            expected.push((label, dock));
        }

        let text = ed.workspace.export_layout(Workspace::Sculpt);
        ed.workspace.reset();
        ed.workspace.import_layout(Workspace::Sculpt, &text).unwrap();
        assert_eq!(ed.workspace.export_layout(Workspace::Sculpt), text);
        for (label, dock) in expected {
            let labels = slider_labels(&mut ed, label);
            assert_eq!(labels.len(), 1, "{label} should stay in one place");
            let center = labels[0].center();
            assert!(
                match dock {
                    Dock::Left => center.x < 232.0,
                    Dock::Right => center.x > 1140.0,
                    Dock::Bottom => center.y > 810.0,
                    Dock::Top => false,
                },
                "{label} should be in {dock:?}, got {center:?}"
            );
        }

        let label = slider_labels(&mut ed, "Size")[0];
        let size = widgets_matching(&mut ed, &ctx, |node| node.role() == egui::accesskit::Role::Slider)
            .into_iter()
            .find(|rect| rect.left() < 232.0 && (0.0..20.0).contains(&(rect.top() - label.bottom())))
            .expect("the track directly below the moved Size label");
        let original = ed.brush_radius_pt;
        drag(&mut ed, &ctx, size.center(), egui::pos2(size.right() - 10.0, size.center().y));
        assert_ne!(ed.brush_radius_pt, original, "the detached slider adjusts the active brush");
        assert!(ed.workspace.is_open(Panel::BrushSize));
    }

    #[test]
    fn workspace_panel_drag_reorders_within_a_dock_and_cancels_in_the_canvas() {
        use crate::workspace::{Dock, Panel};
        let mut ed = Editor::default();
        ed.layout = UiLayout::Workspaces;
        ed.show_welcome = false;
        ed.workspace.set_open(Panel::Pieces, false);
        ed.workspace.set_open(Panel::Brush, false);
        let ctx = egui::Context::default();
        let from = widgets_labelled(&mut ed, &ctx, "Visibility")[0].center();
        let to = widgets_labelled(&mut ed, &ctx, "Pieces")
            .into_iter()
            .find(|rect| rect.center().x > 1000.0 && rect.top() > 50.0)
            .expect("the docked Pieces heading below the menu bar");
        drag(&mut ed, &ctx, from, egui::pos2(to.left() + 4.0, to.center().y));
        let order = ed.workspace.placements();
        let right_order: Vec<_> =
            order.iter().filter(|entry| entry.dock == Dock::Right).map(|entry| entry.panel).collect();
        assert!(
            right_order.windows(2).any(|pair| pair == [Panel::Visibility, Panel::Pieces]),
            "dragged from {from:?} onto {to:?}, dock order {right_order:?}"
        );
        let from = widgets_labelled(&mut ed, &ctx, "Visibility")[0].center();
        drag(&mut ed, &ctx, from, egui::pos2(701.0, 460.0));
        assert_eq!(ed.workspace.placements(), order);
    }

    #[test]
    fn arrange_menu_choice_is_applied() {
        let ctx = egui::Context::default();
        let mut ed = Editor::default();
        ed.move_brush(0, 5);
        ctx.data_mut(|d| {
            d.insert_temp(arrange_id(), (ShelfPosition::Bottom, PanelSide::Left, QuickBar::Toolbar, true))
        });
        apply_arrangement(&ctx, &mut ed);
        assert_eq!((ed.shelf, ed.panels, ed.quick_bar), (ShelfPosition::Bottom, PanelSide::Left, QuickBar::Toolbar));
        assert_eq!(ed.brush_order, BrushKind::ALL.to_vec(), "reset brush order");
        // Applied once only.
        ed.shelf = ShelfPosition::Left;
        apply_arrangement(&ctx, &mut ed);
        assert_eq!(ed.shelf, ShelfPosition::Left);
    }

    #[test]
    fn every_arrangement_draws() {
        for shelf in ShelfPosition::ALL {
            for panels in PanelSide::ALL {
                for quick_bar in QuickBar::ALL {
                    for layout in UiLayout::ALL {
                        let mut ed = Editor::default();
                        ed.show_welcome = false;
                        (ed.shelf, ed.panels, ed.quick_bar, ed.layout) = (*shelf, *panels, *quick_bar, layout);
                        run_frames(&mut ed, 1);
                    }
                }
            }
        }
    }

    #[test]
    fn agent_indicator_draws() {
        let mut ed = Editor::default();
        ed.show_welcome = false;
        ed.agent_enabled = true;
        ed.agent_endpoint = "http://127.0.0.1:9/mcp".into();
        ed.agent_token = "abc".into();
        ed.agent_connected = true;
        run_frames(&mut ed, 1);
        assert!(!ed.agent_disconnect, "drawing alone does not disconnect");
    }

    #[test]
    fn updates_window_draws_in_every_state() {
        use crate::updates::Phase;
        use oxy_update::release::{Asset, Release, Update};
        let asset = |n: &str| Asset { name: n.into(), url: format!("https://example.invalid/{n}"), size: 10 };
        let update = Box::new(Update {
            release: Release {
                version: oxy_update::Version::parse("9.9.9-alpha").unwrap(),
                tag: "v9.9.9-alpha".into(),
                page_url: "https://example.invalid/release".into(),
                prerelease: true,
                assets: Vec::new(),
            },
            file: Some(asset("OxyBrush-9.9.9-alpha-linux-x86_64.tar.gz")),
            checksums: Some(asset("SHA256SUMS.txt")),
            signature: None,
        });
        for phase in [
            Phase::Idle,
            Phase::NoReleases,
            Phase::UpToDate,
            Phase::Available(update.clone()),
            Phase::Downloading { update: update.clone(), received: 3, total: 10 },
            Phase::Ready { update: update.clone(), path: "/tmp/x.tar.gz".into() },
            Phase::Failed("offline".into()),
        ] {
            let mut ed = Editor::default();
            ed.show_welcome = false;
            ed.updater.show_window = true;
            ed.updater.phase = phase;
            run_frames(&mut ed, 2);
            assert!(ed.updater.show_window);
            assert!(!ed.updater.busy(), "drawing the window never starts a network request");
        }
    }

    #[test]
    fn status_hint_follows_modifier_keys() {
        let mut ed = Editor::default();
        assert!(context_hint(&ed).contains("orbit"));
        ed.modifiers.shift = true;
        assert!(context_hint(&ed).starts_with("Smoothing") && context_hint(&ed).contains("45°"));
        ed.modifiers = crate::editor::Modifiers { ctrl: true, ..Default::default() };
        assert!(context_hint(&ed).contains("mask"));
        ed.modifiers.alt = true;
        assert!(context_hint(&ed).contains("unmask"));
        ed.modifiers = crate::editor::Modifiers { alt: true, ..Default::default() };
        assert!(context_hint(&ed).contains("inverted"));
    }

    #[test]
    fn surface_circle_lies_in_its_plane_and_foreshortens() {
        let pts = super::surface_circle(glam::Vec3::ZERO, glam::Vec3::Y, 1.0, glam::Vec3::Z, 32);
        assert_eq!(pts.len(), 32);
        for p in &pts {
            assert!(p.dot(glam::Vec3::Y).abs() < 1e-4, "{p}");
            assert!((p.length() - 1.0).abs() < 1e-4, "{p}");
        }
        // Looking along -Z, a circle in the XZ plane (normal +Y) is edge-on.
        let cam = oxy_render::Camera::default();
        let vp = glam::Vec2::new(800.0, 600.0);
        let proj: Vec<_> = pts.iter().map(|p| cam.project(*p, vp).unwrap()).collect::<Vec<_>>();
        let (min, max) = proj_extent(&proj);
        let extent = max - min;
        assert!(extent.x > 50.0, "the circle still has width: {extent}");
        assert!(extent.y < extent.x * 0.05, "an edge-on circle collapses to a line: {extent}");

        let facing = super::surface_circle(glam::Vec3::ZERO, -cam.forward(), 1.0, cam.up(), 32);
        let proj = facing.iter().map(|p| cam.project(*p, vp).unwrap()).collect::<Vec<_>>();
        let (min, max) = proj_extent(&proj);
        let extent = max - min;
        let ratio = extent.x / extent.y.max(1e-3);
        assert!((0.85..=1.15).contains(&ratio), "a circle facing the camera stays round: {extent}");
    }

    fn proj_extent(pts: &[glam::Vec2]) -> (glam::Vec2, glam::Vec2) {
        let mut min = pts[0];
        let mut max = pts[0];
        for p in pts {
            min = min.min(*p);
            max = max.max(*p);
        }
        (min, max)
    }

    fn assert_neutral(name: &str, c: Color32) {
        assert_eq!(c.r(), c.g(), "{name} should be neutral gray, got {c:?}");
        assert_eq!(c.g(), c.b(), "{name} should be neutral gray, got {c:?}");
    }

    /// Panels and controls are gray. The clay accent stays on selection,
    /// the pressed control and links.
    #[test]
    fn theme_chrome_is_neutral_gray() {
        let ctx = egui::Context::default();
        test_apply_theme(&ctx, false, 1.0, UiLayout::Standard);
        let v = ctx.global_style().visuals.clone();
        for (name, c) in [
            ("panel", v.panel_fill),
            ("window", v.window_fill),
            ("extreme background", v.extreme_bg_color),
            ("faint background", v.faint_bg_color),
            ("inactive button", v.widgets.inactive.weak_bg_fill),
            ("inactive fill", v.widgets.inactive.bg_fill),
            ("hovered button", v.widgets.hovered.weak_bg_fill),
            ("hovered fill", v.widgets.hovered.bg_fill),
            ("separator", v.widgets.noninteractive.bg_stroke.color),
            ("text cursor", v.text_cursor.stroke.color),
            ("ime underline", v.ime_composition.active_underline_stroke.color),
        ] {
            assert_neutral(name, c);
        }
        assert_eq!(v.selection.stroke.color, ACCENT);
        assert_eq!(v.hyperlink_color, ACCENT);
        assert_eq!(v.widgets.active.bg_fill, ACCENT);
        assert_eq!(v.widgets.hovered.bg_stroke.color, ACCENT.linear_multiply(0.7));

        test_apply_theme(&ctx, true, 1.0, UiLayout::Standard);
        let v = ctx.global_style().visuals.clone();
        for (name, c) in [
            ("high-contrast panel", v.panel_fill),
            ("high-contrast window", v.window_fill),
            ("high-contrast faint", v.faint_bg_color),
            ("high-contrast cursor", v.text_cursor.stroke.color),
        ] {
            assert_neutral(name, c);
        }
    }

    #[test]
    fn midnight_theme_is_navy_glass_with_pill_controls() {
        let ctx = egui::Context::default();
        apply_theme(
            &ctx,
            ThemePreset::Midnight,
            Default::default(),
            AccentPreset::Emerald,
            [0, 0, 0],
            CornerStyle::Pill,
            SliderSize::Normal,
            None,
            false,
            1.0,
            UiLayout::Standard,
            None,
            0.0,
            0.0,
        );
        let v = ctx.global_style().visuals.clone();
        // Navy: blue clearly above red and green.
        let p = v.panel_fill;
        assert!(p.b() > p.r() + 15 && p.b() > p.g() + 10, "panel is navy: {p:?}");
        // Controls have a visible rim and fully round ends; windows don't.
        assert!(v.widgets.inactive.bg_stroke.width > 0.0);
        assert_eq!(v.widgets.inactive.corner_radius.nw, 255);
        assert_eq!(v.window_corner_radius.nw, 20);
        assert!(v.window_shadow.blur > 0);
        assert_eq!(v.selection.stroke.color, Color32::from_rgb(0x10, 0xB9, 0x81));
    }

    #[test]
    fn window_title_bars_are_compact() {
        // Testers found window title bars huge: egui sizes them from the
        // Heading font plus the window margin above and below the title.
        for (layout, max) in [
            (UiLayout::Standard, 40.0),
            (UiLayout::Compact, 38.0),
            (UiLayout::Workstation, 38.0),
            (UiLayout::Touch, 46.0),
        ] {
            let ctx = egui::Context::default();
            apply_theme(
                &ctx,
                ThemePreset::Graphite,
                Default::default(),
                AccentPreset::Emerald,
                [0, 0, 0],
                CornerStyle::Rounded,
                SliderSize::Normal,
                None,
                false,
                1.0,
                layout,
                None,
                0.0,
                0.0,
            );
            let mut rects = None;
            for _ in 0..3 {
                let mut out = ctx.run_ui(Default::default(), |ui| {
                    let r = egui::Window::new("Keymap").open(&mut true).show(ui.ctx(), |ui| ui.label("content").rect);
                    if let Some(r) = r {
                        rects = Some((r.response.rect, r.inner.unwrap_or(egui::Rect::NOTHING)));
                    }
                });
                out.textures_delta.clear();
            }
            let (window, label) = rects.expect("window shown");
            let margin = ctx.global_style().spacing.window_margin.top as f32;
            let title_bar = label.top() - margin - window.top();
            assert!(title_bar > 20.0 && title_bar <= max, "{layout:?}: title bar {title_bar} px");
        }
    }

    #[test]
    fn studio_is_squarer_with_a_tighter_shadow() {
        let look = |theme| {
            let ctx = egui::Context::default();
            apply_theme(
                &ctx,
                theme,
                Default::default(),
                AccentPreset::Emerald,
                [0, 0, 0],
                CornerStyle::Rounded,
                SliderSize::Normal,
                None,
                false,
                1.0,
                UiLayout::Standard,
                None,
                0.0,
                0.0,
            );
            ctx.global_style().visuals.clone()
        };
        let studio = look(ThemePreset::Studio);
        let graphite = look(ThemePreset::Graphite);
        // A little squarer than the other themes, but not sharp.
        for (s, g) in [
            (studio.widgets.inactive.corner_radius.nw, graphite.widgets.inactive.corner_radius.nw),
            (studio.window_corner_radius.nw, graphite.window_corner_radius.nw),
            (studio.menu_corner_radius.nw, graphite.menu_corner_radius.nw),
        ] {
            assert!(s > 0 && s < g, "studio {s} vs graphite {g}");
        }
        // A small, faint shadow behind windows and menus.
        assert!(studio.window_shadow.blur <= 6 && studio.window_shadow.offset[1] <= 2);
        assert!(studio.window_shadow.color.a() <= 70);
        assert!(studio.popup_shadow.blur < studio.window_shadow.blur);
    }

    #[test]
    fn a_theme_mix_takes_each_part_from_its_own_theme() {
        use crate::settings::{ControlStyle, ShadowStyle, ThemeMix};
        // The look a context gets. (The control style flags in `widgets`
        // are global and other tests set them too, so they aren't read.)
        let look = |theme, mix| {
            let ctx = egui::Context::default();
            apply_theme(
                &ctx,
                theme,
                mix,
                AccentPreset::Terracotta,
                [0; 3],
                CornerStyle::Rounded,
                SliderSize::Normal,
                None,
                false,
                1.0,
                UiLayout::Standard,
                None,
                0.0,
                0.0,
            );
            ctx.global_style()
        };
        let graphite = look(ThemePreset::Graphite, ThemeMix::default());
        let studio = look(ThemePreset::Studio, ThemeMix::default());
        let sculptor = look(ThemePreset::Sculptor, ThemeMix::default());
        // Sculptor's controls, Graphite's colors, Studio's shadows.
        let mix = ThemeMix { colors: Some(ThemePreset::Graphite), controls: None, shadows: Some(ShadowStyle::Studio) };
        assert_eq!(mix.controls(ThemePreset::Sculptor), ControlStyle::SculptorClay);
        let mixed = look(ThemePreset::Sculptor, mix);
        let (v, g) = (&mixed.visuals, &graphite.visuals);
        assert_eq!(v.panel_fill, g.panel_fill, "Graphite's panels");
        assert_ne!(v.panel_fill, sculptor.visuals.panel_fill);
        assert_eq!(v.window_fill, g.window_fill);
        assert_eq!(v.override_text_color, g.override_text_color);
        assert_eq!(v.window_shadow, studio.visuals.window_shadow, "Studio's tight shadow");
        assert_ne!(v.window_shadow, g.window_shadow);
        assert_eq!(v.popup_shadow, studio.visuals.popup_shadow);
        assert_eq!(
            mixed.spacing.slider_rail_height, sculptor.spacing.slider_rail_height,
            "Sculptor's tall slider bars"
        );
        assert_ne!(mixed.spacing.slider_rail_height, graphite.spacing.slider_rail_height);
        // Studio's colors don't bring its bar sliders along.
        let colors_only =
            look(ThemePreset::Graphite, ThemeMix { colors: Some(ThemePreset::Studio), ..Default::default() });
        assert_eq!(colors_only.visuals.panel_fill, studio.visuals.panel_fill);
        assert_eq!(colors_only.visuals.handle_shape, g.handle_shape);
        assert_ne!(studio.visuals.handle_shape, g.handle_shape);
    }

    #[test]
    fn a_custom_button_color_fills_buttons_but_not_in_high_contrast() {
        let fill = |button, theme| {
            let ctx = egui::Context::default();
            apply_theme(
                &ctx,
                theme,
                Default::default(),
                AccentPreset::Terracotta,
                [0; 3],
                CornerStyle::Rounded,
                SliderSize::Normal,
                button,
                false,
                1.0,
                UiLayout::Standard,
                None,
                0.0,
                0.0,
            );
            let w = ctx.global_style().visuals.widgets.clone();
            (w.inactive.weak_bg_fill, w.hovered.weak_bg_fill)
        };
        for theme in ThemePreset::ALL {
            let (themed, _) = fill(None, theme);
            let (custom, hover) = fill(Some([30, 90, 160]), theme);
            if theme == ThemePreset::HighContrast {
                assert_eq!(custom, themed, "high contrast keeps its own buttons");
            } else {
                assert_eq!(custom, Color32::from_rgb(30, 90, 160), "{theme:?}");
                assert!(hover.r() > 30 && hover.b() > 160, "{theme:?}: lighter on hover");
            }
        }
        assert!(contrast_ratio([255, 255, 255], Color32::BLACK) > 20.0);
        assert!(contrast_ratio([200, 200, 200], Color32::from_gray(210)) < 3.0);
    }

    #[test]
    fn voxel_preview_spacing_is_cubic_and_does_not_stretch_with_the_piece() {
        let mut ed = Editor::for_tests();
        ed.remesh_resolution = 128;
        ed.fit_voxel_grid();
        let h = ed.voxel_size().unwrap();
        let extent = Vec3::new(2.0, 1.0, 0.5);
        let step = voxel_preview_step(&ed, extent).unwrap();
        assert_eq!((step / h).fract(), 0.0);
        assert_eq!(voxel_preview_step(&ed, extent * 2.0), Some(step));
        assert_eq!(voxel_preview_step(&ed, extent * Vec3::new(0.5, 2.0, 1.0)), Some(step));
        let huge = extent * 1e6;
        assert!(huge.x / voxel_preview_step(&ed, huge).unwrap() <= 128.001);
    }

    #[test]
    fn remesh_grid_follows_the_selected_target_at_typical_resolutions() {
        let mut ed = Editor::default();
        let extent = Vec3::new(2.0, 1.5, 1.0);
        let mut last = 0;
        for resolution in [32, 64, 128, 160, 256, 512, 1024] {
            ed.remesh_resolution = resolution;
            let divisions = remesh_density_divisions(&ed, extent);
            assert!(divisions > last && divisions <= 48);
            last = divisions;
        }
        ed.oxyremesh_target_faces = 256;
        assert_eq!(remesh_density_divisions(&ed, extent), last);
        ed.remesh_density_uses_oxyremesh = true;
        let mut last = remesh_density_divisions(&ed, extent);
        for faces in [1_000, 5_000, 10_000, 100_000] {
            ed.oxyremesh_target_faces = faces;
            let divisions = remesh_density_divisions(&ed, extent);
            assert!(divisions > last && divisions <= 48);
            last = divisions;
        }
        ed.remesh_resolution = 32;
        assert_eq!(remesh_density_divisions(&ed, extent), last);
    }

    #[test]
    fn slider_thickness_changes_only_the_bar() {
        for theme in ThemePreset::ALL {
            for layout in UiLayout::ALL {
                let ctx = egui::Context::default();
                let rail = |ctx: &egui::Context, size| {
                    apply_theme(
                        ctx,
                        theme,
                        Default::default(),
                        AccentPreset::Terracotta,
                        [0; 3],
                        CornerStyle::Rounded,
                        size,
                        None,
                        false,
                        1.0,
                        layout,
                        None,
                        0.0,
                        0.0,
                    );
                    let s = ctx.global_style();
                    (s.spacing.slider_rail_height, s.spacing.interact_size.y, s.spacing.slider_width)
                };
                let normal = rail(&ctx, SliderSize::Normal);
                let thin = rail(&ctx, SliderSize::Thin);
                assert_eq!(rail(&ctx, SliderSize::Thin), thin);
                assert_eq!(rail(&ctx, SliderSize::Normal), normal);
                assert_eq!(rail(&ctx, SliderSize::Thin), thin);
                let thick = rail(&ctx, SliderSize::Thick);
                assert_eq!(rail(&ctx, SliderSize::Normal), normal);
                assert_eq!(rail(&ctx, SliderSize::Thick), thick);
                assert!(thin.0 < normal.0 && normal.0 < thick.0, "{theme:?} {layout:?}: {thin:?} {normal:?} {thick:?}");
                assert!(thick.0 <= thick.1, "{theme:?} {layout:?}: the bar fits in its control");
                assert_eq!((thin.1, thin.2), (normal.1, normal.2), "controls keep their size");
                assert_eq!((thick.1, thick.2), (normal.1, normal.2), "controls keep their size");
                // The Theme window's samples use the same Normal bar.
                let bar_style =
                    crate::settings::ThemeMix::default().controls(theme) != crate::settings::ControlStyle::Standard;
                assert_eq!(normal_rail_height(layout, bar_style), normal.0, "{theme:?} {layout:?}");
            }
        }
    }

    #[test]
    fn all_theme_presets_and_accents_apply_cleanly() {
        let ctx = egui::Context::default();
        for theme in ThemePreset::ALL {
            for accent in AccentPreset::ALL {
                for corner in CornerStyle::ALL {
                    apply_theme(
                        &ctx,
                        theme,
                        Default::default(),
                        accent,
                        [100, 150, 200],
                        corner,
                        SliderSize::Normal,
                        None,
                        false,
                        1.0,
                        UiLayout::Standard,
                        None,
                        0.0,
                        0.0,
                    );
                    let v = ctx.global_style().visuals.clone();
                    let expected_accent = Color32::from_rgb(
                        accent.rgb([100, 150, 200])[0],
                        accent.rgb([100, 150, 200])[1],
                        accent.rgb([100, 150, 200])[2],
                    );
                    if theme != ThemePreset::HighContrast {
                        assert_eq!(v.selection.stroke.color, expected_accent);
                    }
                    assert!(v.panel_fill.a() > 0);
                    assert!(v.window_fill.a() > 0);
                }
            }
        }
    }

    #[test]
    fn poly_area_drags_draw_a_closed_outline() {
        use crate::editor::SelectShape;

        let mut ed = Editor::default();
        ed.canvas = [0.0, 0.0, 400.0, 300.0];
        ed.pixels_per_point = 1.0;
        let ctx = egui::Context::default();
        for shape in [SelectShape::Rectangle, SelectShape::Lasso, SelectShape::Ellipse] {
            ed.drag = Drag::PolyAreaSelect {
                points: vec![Vec2::new(20.0, 30.0), Vec2::new(40.0, 60.0), Vec2::new(80.0, 35.0)],
                shape,
                add: false,
                subtract: false,
            };
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                draw_poly_area_outline(ui, &ed, egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 300.0)));
            });
            output.textures_delta.clear();
            assert!(output.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Path(path) if path.closed)));
        }
    }

    #[test]
    fn test_settings_window_renders_all_tabs() {
        let ctx = egui::Context::default();
        let mut ed = Editor::default();
        ed.show_settings = true;
        for tab in crate::editor::SettingsTab::ALL {
            ed.settings_tab = tab;
            let mut output = ctx.run_ui(Default::default(), |ctx| {
                settings_window(ctx, &mut ed);
            });
            output.textures_delta.clear();
            assert!(ed.show_settings);
        }
    }

    #[test]
    fn test_print_tools_dialog_renders() {
        let ctx = egui::Context::default();
        let mut ed = Editor::default();
        ed.show_print_dialog = true;
        ed.update_print_dimensions();
        assert!(ed.print_dimensions_cache.is_some());

        let mut output = ctx.run_ui(Default::default(), |ctx| {
            print_tools_dialog(ctx, &mut ed);
        });
        output.textures_delta.clear();
        assert!(ed.show_print_dialog);

        ed.analyze_print_wall_thickness();
        assert!(ed.wall_thickness_report.is_some());
    }

    #[test]
    fn pointer_sliders_open_under_the_pointer_and_change_their_setting() {
        use crate::editor::SliderKind;
        let ctx = egui::Context::default();
        let mut ed = Editor::default();
        ed.pointer = Some(glam::Vec2::new(300.0, 250.0));
        for kind in [SliderKind::Size, SliderKind::Strength, SliderKind::PaintStrength, SliderKind::FocalShift] {
            ed.perform_command(kind.command());
            assert_eq!(ed.pointer_slider.map(|s| s.kind), Some(kind));
            let mut output = ctx.run_ui(Default::default(), |ctx| pointer_slider(ctx, &mut ed));
            output.textures_delta.clear();
            assert!(ed.pointer_slider.is_some(), "stays open until closed");
        }
        // The same key again closes it.
        ed.perform_command(SliderKind::FocalShift.command());
        assert!(ed.pointer_slider.is_none());
        // Focal shift moves the cursor's inner ring.
        assert!((ed.focal_ring() - 0.5).abs() < 1e-6);
        ed.focal_shift = -0.5;
        assert!(ed.focal_ring() > 0.5, "firmer: the ring moves out");
        ed.focal_shift = 0.5;
        assert!(ed.focal_ring() < 0.5, "softer: the ring moves in");
    }

    #[test]
    fn test_quick_menu_vertical_renders() {
        let ctx = egui::Context::default();
        let mut ed = Editor::default();
        ed.quick_menu = Some(crate::editor::QuickMenu { pos: glam::Vec2::new(200.0, 200.0), held: false });

        let mut output = ctx.run_ui(Default::default(), |ctx| {
            quick_menu(ctx, &mut ed);
        });
        output.textures_delta.clear();
        assert!(ed.quick_menu.is_some());
    }

    #[test]
    fn test_shift_smooth_switches_strength_slider() {
        let ctx = egui::Context::default();
        let mut ed = Editor::default();
        ed.brush_kind = BrushKind::Clay;
        *ed.strength_mut(BrushKind::Clay) = 0.4;
        *ed.strength_mut(BrushKind::Smooth) = 0.8;

        // Holding shift should adjust Smooth strength
        ed.modifiers.shift = true;
        assert_eq!(ed.effective_brush().0, BrushKind::Smooth);

        let mut output = ctx.run_ui(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                quick_controls(ui, &mut ed, false);
            });
        });
        output.textures_delta.clear();
        assert_eq!(*ed.strength_mut(BrushKind::Smooth), 0.8);
    }

    #[test]
    fn test_hide_cursor_during_stroke_setting() {
        let mut ed = Editor::default();
        assert!(ed.hide_cursor_during_stroke);
        assert!(!ed.is_stroking());

        ed.hide_cursor_during_stroke = false;
        assert!(!ed.hide_cursor_during_stroke);
    }

    #[test]
    fn history_lists_newest_first() {
        let undo: Vec<String> = ["Draw", "Clay", "Smooth"].map(String::from).to_vec();
        // Two steps undone: the next redo is "Inflate", then "Pinch".
        let redo: Vec<String> = ["Inflate", "Pinch"].map(String::from).to_vec();
        assert_eq!(
            history_rows(&undo, &redo),
            [
                HistoryRow::Undone("Pinch"),
                HistoryRow::Undone("Inflate"),
                HistoryRow::Done("Smooth"),
                HistoryRow::Done("Clay"),
                HistoryRow::Done("Draw"),
            ]
        );
        // Only the latest 12 done steps.
        let many: Vec<String> = (0..20).map(|i| i.to_string()).collect();
        let rows = history_rows(&many, &[]);
        assert_eq!(rows.len(), 12);
        assert_eq!(rows[0], HistoryRow::Done("19"));
    }

    #[test]
    fn test_symmetry_is_active_and_indicators() {
        let mut ed = Editor::default();
        // X symmetry is enabled by default in OxyBrush
        assert!(ed.symmetry().is_active());
        assert!(ed.symmetry().x);

        ed.symmetry_mut_for_test().x = false;
        assert!(!ed.symmetry().is_active());

        ed.symmetry_mut_for_test().radial = 4;
        assert!(ed.symmetry().is_active());
        let rad_xforms = ed.symmetry().transforms();
        assert_eq!(rad_xforms.len(), 4);
    }

    #[test]
    fn test_mesh_diagnostics_dialog_and_clean_mesh() {
        let mut ed = Editor::default();
        ed.show_diagnostics = true;
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            mesh_diagnostics_dialog(ui.ctx(), &mut ed);
        });
        out.textures_delta.clear();
        assert!(ed.show_diagnostics);

        let report = ed.check_manifold();
        assert!(report.is_manifold, "default sphere is 2-manifold");
        assert_eq!(report.degenerate_triangle_count, 0);

        let removed = ed.clean_mesh();
        assert_eq!(removed, 0);
    }

    #[test]
    fn an_empty_scene_draws_without_panicking() {
        let mut ed = Editor::default();
        ed.perform(Pending::New("empty"));
        assert!(ed.scene.pieces.is_empty());
        ed.show_welcome = false;
        ed.show_panels = true;
        ed.dyntopo = true;
        ed.radius_on_model = true;
        ed.pointer = Some(Vec2::new(700.0, 400.0));
        ed.gizmo = Some(crate::pose::GizmoMode::Combined);
        ed.show_deform = true;
        ed.show_diagnostics = true;
        ed.show_print_dialog = true;
        ed.tube_armed = true;
        ed.living.enabled = true;
        ed.living.show = true;
        run_frames(&mut ed, 2);
        assert!(ed.scene.pieces.is_empty());
    }

    #[test]
    fn outliner_tree_rows_builds_hierarchy_and_supports_folding() {
        use oxy_doc::{Piece, Scene};
        use oxy_mesh::primitives;
        let mut s = Scene::new(Piece::new("Root", primitives::icosphere(1, 1.0)));
        s.pieces.push(Piece::new("Child", primitives::icosphere(1, 1.0)));
        s.pieces.push(Piece::new("Grandchild", primitives::icosphere(1, 1.0)));
        s.pieces.push(Piece::new("Sibling", primitives::icosphere(1, 1.0)));

        let root_id = s.pieces[0].id;
        let child_id = s.pieces[1].id;
        let gc_id = s.pieces[2].id;

        assert!(s.set_parent(child_id, Some(root_id)));
        assert!(s.set_parent(gc_id, Some(child_id)));

        let mut folded = std::collections::HashSet::new();
        let rows = build_tree_rows(&s, &folded, "");
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].index, 0); // Root
        assert_eq!(rows[0].depth, 0);
        assert!(rows[0].has_children);

        assert_eq!(rows[1].index, 1); // Child under Root
        assert_eq!(rows[1].depth, 1);
        assert!(rows[1].has_children);
        assert!(rows[1].is_last_child);
        assert_eq!(rows[1].ancestor_continues, vec![false]);

        assert_eq!(rows[2].index, 2); // Grandchild under Child
        assert_eq!(rows[2].depth, 2);
        assert!(!rows[2].has_children);
        assert!(rows[2].is_last_child);
        assert_eq!(rows[2].ancestor_continues, vec![false, false]);

        assert_eq!(rows[3].index, 3); // Sibling (Root level)
        assert_eq!(rows[3].depth, 0);
        assert!(!rows[3].has_children);

        // Fold Root: child and grandchild should be collapsed
        folded.insert(root_id);
        let collapsed = build_tree_rows(&s, &folded, "");
        assert_eq!(collapsed.len(), 2);
        assert_eq!(collapsed[0].index, 0);
        assert!(collapsed[0].is_folded);
        assert_eq!(collapsed[1].index, 3); // Sibling

        // Filter: search for "Grand" should reveal Root, Child, Grandchild even when Root is folded
        let filtered = build_tree_rows(&s, &folded, "Grand");
        assert_eq!(filtered.len(), 3);
        assert_eq!(filtered[0].index, 0); // Root (ancestor preserved)
        assert_eq!(filtered[1].index, 1); // Child (ancestor preserved)
        assert_eq!(filtered[2].index, 2); // Grandchild (matches)
    }

    #[test]
    fn workspaces_use_the_neutral_graphite_palette() {
        let ctx = egui::Context::default();
        apply_theme(
            &ctx,
            ThemePreset::Graphite,
            Default::default(),
            AccentPreset::Terracotta,
            [0; 3],
            CornerStyle::Rounded,
            SliderSize::Normal,
            None,
            false,
            1.0,
            UiLayout::Workspaces,
            None,
            0.0,
            0.0,
        );
        let graphite = theme_palette(ThemePreset::Graphite, false);
        let visuals = &ctx.global_style().visuals;
        assert_eq!(visuals.panel_fill, graphite.panel);
        assert_eq!(visuals.window_fill, graphite.window);
        assert_eq!(visuals.extreme_bg_color, graphite.bg);
    }

    #[test]
    fn test_ui_hue_and_palette_adjustment() {
        // 1. Hue to RGB and back
        let red = hue_to_rgb(0.0);
        assert_eq!(red, [255, 0, 0]);
        assert!((rgb_to_hue(red) - 0.0).abs() < 1.0);

        let green = hue_to_rgb(120.0);
        assert_eq!(green, [0, 255, 0]);
        assert!((rgb_to_hue(green) - 120.0).abs() < 1.0);

        let blue = hue_to_rgb(240.0);
        assert_eq!(blue, [0, 0, 255]);
        assert!((rgb_to_hue(blue) - 240.0).abs() < 1.0);

        // 2. Palette adjustment with tint and brightness
        let base = theme_palette(ThemePreset::Graphite, false);
        // Neutral with 0 tint and 0 brightness matches base
        let neutral = base.adjusted(None, 0.0, 0.0);
        assert_eq!(neutral.panel, base.panel);
        assert_eq!(neutral.bg, base.bg);

        // Blue tint shifts panels towards blue
        let tinted = base.adjusted(Some([0, 100, 255]), 0.5, 0.0);
        assert!(tinted.panel.b() > tinted.panel.r());
        assert!(tinted.bg.b() > tinted.bg.r());

        // Negative brightness darkens panels
        let darkened = base.adjusted(None, 0.0, -0.4);
        assert!(darkened.panel.r() < base.panel.r());
        assert!(darkened.bg.r() < base.bg.r());

        // Positive brightness lightens panels
        let lightened = base.adjusted(None, 0.0, 0.4);
        assert!(lightened.panel.r() > base.panel.r());
        assert!(lightened.bg.r() > base.bg.r());

        // 3. Applying custom tint in apply_theme sets visual panel fill
        let ctx = egui::Context::default();
        apply_theme(
            &ctx,
            ThemePreset::Graphite,
            Default::default(),
            AccentPreset::Terracotta,
            [0; 3],
            CornerStyle::Rounded,
            SliderSize::Normal,
            None,
            false,
            1.0,
            UiLayout::Standard,
            Some([0, 120, 240]),
            0.6,
            -0.1,
        );
        let v = ctx.global_style().visuals.clone();
        assert!(v.panel_fill.b() > v.panel_fill.r());
    }

    #[test]
    fn presentation_camera_inspector_draws_with_an_active_shot() {
        let mut ed = Editor::for_tests();
        ed.layout = UiLayout::Workspaces;
        ed.workspace.selected = crate::workspace::Workspace::Presentation;
        ed.show_welcome = false;
        ed.create_shot(false);
        let ctx = egui::Context::default();
        assert!(!widgets_labelled(&mut ed, &ctx, "Pick focus").is_empty());
    }

    #[test]
    fn workspace_command_search_enters_a_fresh_query_and_runs_it() {
        let mut ed = Editor::default();
        ed.layout = UiLayout::Workspaces;
        ed.own_title_bar = true;
        ed.show_welcome = false;
        let ctx = egui::Context::default();
        test_apply_theme(&ctx, false, 1.0, ed.layout);

        let search = widgets_labelled(&mut ed, &ctx, "Find command");
        assert_eq!(search.len(), 1);
        assert!(search[0].center().x > 1100.0);
        click_at(&mut ed, &ctx, search[0].center());
        assert!(ed.palette.is_some());

        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1440.0, 900.0))),
            events: vec![
                egui::Event::Text("brush clay".into()),
                egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Default::default(),
                },
            ],
            ..Default::default()
        };
        ctx.run_ui(raw, |ui| {
            draw(ui, &mut ed);
        })
        .textures_delta
        .clear();
        assert!(ed.palette.is_none());
        assert_eq!(ed.brush_kind, BrushKind::Clay);
    }

    #[test]
    fn workspace_command_search_exposes_the_menu_path_on_a_clickable_result() {
        use crate::palette::{Palette, PaletteMode};

        let mut ed = Editor::for_tests();
        ed.layout = UiLayout::Workspaces;
        ed.show_welcome = false;
        let ctx = egui::Context::default();
        test_apply_theme(&ctx, false, 1.0, ed.layout);
        let mut palette = Palette::new(PaletteMode::Everything);
        palette.query = "tools > sculpt versions > sculpt patches".into();
        ed.palette = Some(palette);

        let result =
            widgets_labelled(&mut ed, &ctx, "Sculpt patches (Beta)…, Tools › Sculpt versions › Sculpt patches (Beta)…");
        assert_eq!(result.len(), 1);
        assert!(result[0].height() >= 40.0);
        click_at(&mut ed, &ctx, result[0].center());
        assert!(ed.palette.is_none());
        assert!(ed.patches.open);
    }

    #[test]
    fn workspace_project_row_stays_compact_and_reveals_the_active_tab() {
        let mut ed = Editor::default();
        ed.layout = UiLayout::Workspaces;
        ed.show_welcome = false;
        let ctx = egui::Context::default();
        let id = egui::Id::unique("tab_bar_test_tabs");
        assert!(widgets_labelled(&mut ed, &ctx, "Projects").is_empty());
        let single = ctx.data(|d| d.get_temp::<Vec<(egui::Rect, egui::Rect)>>(id)).unwrap();
        assert_eq!(single.len(), 1);
        let (tab, close) = single[0];
        assert!(tab.is_positive() && tab.left() >= 0.0 && tab.right() <= close.left());
        assert!(close.is_positive() && close.right() < 1440.0);

        for n in 0..10 {
            ed.add_tab("sphere");
            ed.documents[ed.active_document].path =
                Some(format!("Long sculpt project filename {n} with more detail than fits a tab.oxb").into());
        }
        let tabs = |ed: &mut Editor| {
            for _ in 0..4 {
                widgets_labelled(ed, &ctx, "Projects");
            }
            ctx.data(|d| d.get_temp::<Vec<(egui::Rect, egui::Rect)>>(id)).unwrap()
        };
        let last = tabs(&mut ed);
        assert_eq!(last.len(), 11);
        assert!((0.0..1440.0).contains(&last[10].0.center().x));
        assert!(last[10].1.right() < 1440.0);
        assert!(last[10].0.width() < 180.0);

        ed.switch_tab(0);
        let first = tabs(&mut ed);
        assert!((0.0..1440.0).contains(&first[0].0.center().x));
        assert!(first[10].0.left() > 1440.0);

        let active = ed.documents[0].id;
        let second = first[1].0;
        drag(&mut ed, &ctx, first[0].0.center(), egui::pos2(second.right() - 4.0, second.center().y));
        assert_eq!(ed.active_document, 1, "first {:?}, second {:?}", first[0], first[1]);
        assert_eq!(ed.documents[1].id, active);
    }

    #[test]
    fn shrinking_the_project_row_keeps_the_active_tab_visible() {
        let mut ed = Editor::default();
        ed.layout = UiLayout::Workspaces;
        ed.show_welcome = false;
        let ctx = egui::Context::default();
        for n in 0..5 {
            ed.add_tab("sphere");
            ed.documents[ed.active_document].path = Some(format!("Sculpt project {n} with a long filename.oxb").into());
        }
        ed.switch_tab(3);
        let active_close = |ed: &mut Editor, screen_width| {
            let menu =
                widgets_in_screen(ed, &ctx, egui::vec2(screen_width, 900.0), |node| node.label() == Some("Projects"))
                    [0];
            let id = egui::Id::unique("tab_bar_test_tabs");
            let active_close = ctx.data(|data| data.get_temp::<Vec<(egui::Rect, egui::Rect)>>(id)).unwrap()[3].1;
            assert!(active_close.right() <= menu.left(), "active {active_close:?}, menu {menu:?}");
        };
        active_close(&mut ed, 1440.0);
        active_close(&mut ed, 800.0);
        assert_eq!(ed.active_document, 3);
    }

    #[test]
    fn tab_bar_plus_switch_and_close_buttons_work() {
        let mut ed = Editor::default();
        ed.show_welcome = false;
        let ctx = egui::Context::default();
        test_apply_theme(&ctx, false, 1.0, ed.layout);
        // Lay out once with the pointer away from the tab bar.
        click_at(&mut ed, &ctx, egui::pos2(700.0, 450.0));
        assert_eq!(ed.documents.len(), 1);

        // 1. Clicking "+" always opens a new tab even when Tab 0 is an untouched starter.
        let plus_rect = ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::unique("tab_bar_test_plus"))).unwrap();
        click_at(&mut ed, &ctx, plus_rect.center());
        assert_eq!(ed.documents.len(), 2);
        assert_eq!(ed.active_document, 1);

        let tabs =
            ctx.data(|d| d.get_temp::<Vec<(egui::Rect, egui::Rect)>>(egui::Id::unique("tab_bar_test_tabs"))).unwrap();
        assert_eq!(tabs.len(), 2);
        assert!(
            tabs[0].0.max.x <= tabs[0].1.min.x,
            "tab body {:?} and close button {:?} must not overlap",
            tabs[0].0,
            tabs[0].1
        );

        // 2. Clicking Tab 0's body switches to Tab 0.
        click_at(&mut ed, &ctx, tabs[0].0.center());
        assert_eq!(ed.active_document, 0);

        // 3. Clicking "×" on clean Tab 1 closes Tab 1 immediately.
        let tabs =
            ctx.data(|d| d.get_temp::<Vec<(egui::Rect, egui::Rect)>>(egui::Id::unique("tab_bar_test_tabs"))).unwrap();
        click_at(&mut ed, &ctx, tabs[1].1.center());
        assert_eq!(ed.documents.len(), 1);
        assert_eq!(ed.active_document, 0);

        // 4. Clicking "×" on dirty remaining Tab 0 prompts instead of silently discarding work.
        ed.add_primitive("cube");
        assert!(ed.documents[0].is_dirty());
        click_at(&mut ed, &ctx, egui::pos2(700.0, 450.0));
        let tabs =
            ctx.data(|d| d.get_temp::<Vec<(egui::Rect, egui::Rect)>>(egui::Id::unique("tab_bar_test_tabs"))).unwrap();
        click_at(&mut ed, &ctx, tabs[0].1.center());
        assert!(matches!(ed.pending, Some(Pending::CloseTab(0))));
        assert_eq!(ed.documents.len(), 1);

        // 5. Clicking "×" on a clean last tab resets and shows Welcome screen.
        ed.pending = None;
        ed = Editor::default();
        ed.show_welcome = false;
        click_at(&mut ed, &ctx, egui::pos2(700.0, 450.0));
        let tabs =
            ctx.data(|d| d.get_temp::<Vec<(egui::Rect, egui::Rect)>>(egui::Id::unique("tab_bar_test_tabs"))).unwrap();
        click_at(&mut ed, &ctx, tabs[0].1.center());
        assert_eq!(ed.documents.len(), 1);
        assert!(ed.show_welcome);
    }

    #[test]
    fn recipe_box_window_is_shown_and_remembered() {
        let mut ed = Editor::default();
        ed.show_welcome = false;
        assert!(!ed.show_parts_bin, "Recipe Box starts hidden; open from View > Recipe Box");
        let ctx = egui::Context::default();
        test_apply_theme(&ctx, false, 1.0, ed.layout);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1440.0, 900.0));
        let step = |ed: &mut Editor, frames: usize, t0: f64| {
            for k in 0..frames {
                let raw = egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(t0 + k as f64 * 0.05),
                    ..Default::default()
                };
                let mut out = ctx.run_ui(raw, |ui| {
                    let _ = draw(ui, ed);
                });
                out.textures_delta.clear();
            }
        };
        step(&mut ed, 3, 1.0);
        assert!(crate::parts_ui::last_window_rect(&ctx).is_none(), "hidden: no window");

        ed.show_parts_bin = true;
        step(&mut ed, 4, 2.0);
        let win = crate::parts_ui::last_window_rect(&ctx).expect("Recipe Box window when shown");
        assert!(win.width() > 100.0 && win.height() > 80.0, "window={win:?}");

        let settings = ed.settings();
        assert!(settings.recipe_box);
        assert!(settings.to_text().contains("recipe_box = true"));
        let back = crate::settings::Settings::from_text(&settings.to_text());
        assert!(back.recipe_box);
        let mut loaded = Editor::default();
        loaded.apply_settings(&back);
        assert!(loaded.show_parts_bin, "showing the Recipe Box survives a restart");
    }
}
