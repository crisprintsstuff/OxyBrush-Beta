//! Interface preferences remembered between sessions.
//!
//! Stored as a small `key = value` text file in the per-user config folder
//! (`%APPDATA%\OxyBrush\settings.txt` on Windows,
//! `~/.config/oxybrush/settings.txt` on Linux, inside `~/.var/app/…` for
//! the Flatpak, `~/Library/Application Support/oxybrush` on macOS).
//! Unknown keys and invalid values are ignored, so older and newer versions
//! can share the file. Writes are atomic (temp file + rename).

use oxy_render::{BackgroundStyle, DEFAULT_SPLIT_ANGLE_DEG, MatcapPreset, ViewSettings};
use oxy_sculpt::BrushKind;
use std::path::{Path, PathBuf};

/// What orbiting turns around.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OrbitAround {
    /// The middle of the view (the camera's target), as in older versions.
    Centre,
    /// Where the last stroke ended.
    LastStroke,
    /// The surface under the pointer when the orbit starts (from empty
    /// space, the nearest surface to the pointer); else the last pivot.
    #[default]
    Cursor,
}

impl OrbitAround {
    pub const ALL: [OrbitAround; 3] = [OrbitAround::Cursor, OrbitAround::LastStroke, OrbitAround::Centre];

    pub fn label(self) -> &'static str {
        match self {
            OrbitAround::Centre => "Centre of the view",
            OrbitAround::LastStroke => "Last stroke",
            OrbitAround::Cursor => "Cursor",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            OrbitAround::Centre => "centre",
            OrbitAround::LastStroke => "stroke",
            OrbitAround::Cursor => "cursor",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|o| o.key() == key)
    }
}

/// How lengths are shown to the user (Preferences > Units): Measure and any
/// plugin that asks (`units()` in the plugin API).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Units {
    /// Millimetres (volumes in cubic centimetres).
    #[default]
    Metric,
    /// Inches (volumes in cubic inches).
    Imperial,
}

impl Units {
    pub const ALL: [Units; 2] = [Units::Metric, Units::Imperial];

    pub fn label(self) -> &'static str {
        match self {
            Units::Metric => "Metric (mm)",
            Units::Imperial => "Imperial (in)",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Units::Metric => "metric",
            Units::Imperial => "imperial",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|u| u.key() == key)
    }
}

/// How the interface is laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UiLayout {
    /// Mouse and keyboard: brush list with names, tooltips.
    #[default]
    Standard,
    /// Small screens: tighter spacing, icon-only brush grid, narrower panels.
    Compact,
    /// Touch screens and pen tablets: large targets, brush tiles, on-screen
    /// Smooth / Mask / Invert buttons instead of modifier keys.
    Touch,
    /// Dense workstation layout: two-column brush shelf and the main controls in the top bar.
    Workstation,
    /// Sculpt focus: Pieces + Brush in the settings panel; other sections stay in menus / palette.
    Focus,
    /// Desktop workspaces with a contextual toolbar and dock.
    Workspaces,
}

impl UiLayout {
    pub const ALL: [UiLayout; 6] = [
        UiLayout::Standard,
        UiLayout::Compact,
        UiLayout::Touch,
        UiLayout::Workstation,
        UiLayout::Focus,
        UiLayout::Workspaces,
    ];

    pub fn label(self) -> &'static str {
        match self {
            UiLayout::Standard => "Standard",
            UiLayout::Compact => "Compact",
            UiLayout::Touch => "Touch friendly",
            UiLayout::Workstation => "Workstation",
            UiLayout::Focus => "Focus",
            UiLayout::Workspaces => "Workspaces",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            UiLayout::Standard => "Mouse and keyboard. Brush list with names.",
            UiLayout::Compact => "Small screens. Tighter spacing and an icon-only brush grid.",
            UiLayout::Touch => "Touch screens and pens. Large buttons and on-screen Smooth, Mask and Invert.",
            UiLayout::Workstation => {
                "Dense workstation layout: two-column brush shelf and the main controls in the top bar."
            }
            UiLayout::Focus => {
                "Sculpt focus: Pieces and Brush in the settings panel; Topology and the rest stay in menus and the command palette."
            }
            UiLayout::Workspaces => "Sculpt, Retopology, Paint, Materials and Presentation share a scene and dock.",
        }
    }

    fn key(self) -> &'static str {
        match self {
            UiLayout::Standard => "standard",
            UiLayout::Compact => "compact",
            UiLayout::Touch => "touch",
            UiLayout::Workstation => "workstation",
            UiLayout::Focus => "focus",
            UiLayout::Workspaces => "workspaces",
        }
    }
}

/// Where the brush shelf (with the brush/alpha/material previews) sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShelfPosition {
    #[default]
    Left,
    Bottom,
    Right,
}

/// Which side the settings panel and the view strip are on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PanelSide {
    #[default]
    Right,
    Left,
}

/// Where the brush size / strength / Raise-Carve controls are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QuickBar {
    /// Floating, centered at the top of the viewport.
    #[default]
    ViewportTop,
    /// Floating, centered at the bottom of the viewport.
    ViewportBottom,
    /// In the toolbar under the menus.
    Toolbar,
}

/// Whether OxyBrush looks for new versions (it never does unless asked).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UpdateMode {
    /// No network access at all (the default). "Check now" still works.
    #[default]
    Off,
    /// Check about once a day and show a notice when a new version is out.
    Notify,
    /// Also download it in the background (installing still waits for you).
    Download,
}

/// Labels and file keys for the arrangement options.
pub trait Choice: Copy + PartialEq + 'static {
    const ALL: &'static [Self];
    fn label(self) -> &'static str;
    fn key(self) -> &'static str;
    fn from_key(k: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|c| c.key() == k)
    }
}

impl Choice for ShelfPosition {
    const ALL: &'static [Self] = &[ShelfPosition::Left, ShelfPosition::Bottom, ShelfPosition::Right];
    fn label(self) -> &'static str {
        match self {
            ShelfPosition::Left => "Left",
            ShelfPosition::Bottom => "Bottom",
            ShelfPosition::Right => "Right",
        }
    }
    fn key(self) -> &'static str {
        match self {
            ShelfPosition::Left => "left",
            ShelfPosition::Bottom => "bottom",
            ShelfPosition::Right => "right",
        }
    }
}

impl Choice for PanelSide {
    const ALL: &'static [Self] = &[PanelSide::Right, PanelSide::Left];
    fn label(self) -> &'static str {
        match self {
            PanelSide::Right => "Right",
            PanelSide::Left => "Left",
        }
    }
    fn key(self) -> &'static str {
        match self {
            PanelSide::Right => "right",
            PanelSide::Left => "left",
        }
    }
}

impl Choice for UpdateMode {
    const ALL: &'static [Self] = &[UpdateMode::Off, UpdateMode::Notify, UpdateMode::Download];
    fn label(self) -> &'static str {
        match self {
            UpdateMode::Off => "Off (never connect)",
            UpdateMode::Notify => "Tell me about new versions",
            UpdateMode::Download => "Download new versions automatically",
        }
    }
    fn key(self) -> &'static str {
        match self {
            UpdateMode::Off => "off",
            UpdateMode::Notify => "notify",
            UpdateMode::Download => "download",
        }
    }
}

impl Choice for oxy_update::ReleaseChannel {
    const ALL: &'static [Self] = &[Self::Stable, Self::Beta];

    fn label(self) -> &'static str {
        match self {
            Self::Stable => "Stable",
            Self::Beta => "Beta",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Beta => "beta",
        }
    }
}

impl Choice for QuickBar {
    const ALL: &'static [Self] = &[QuickBar::ViewportTop, QuickBar::ViewportBottom, QuickBar::Toolbar];
    fn label(self) -> &'static str {
        match self {
            QuickBar::ViewportTop => "Center top of the viewport",
            QuickBar::ViewportBottom => "Center bottom of the viewport",
            QuickBar::Toolbar => "In the toolbar",
        }
    }
    fn key(self) -> &'static str {
        match self {
            QuickBar::ViewportTop => "viewport_top",
            QuickBar::ViewportBottom => "viewport_bottom",
            QuickBar::Toolbar => "toolbar",
        }
    }
}

/// Stable file key for a brush (independent of its display label).
/// `key:value, key:value` per brush, dropping unknown brushes and values
/// outside `range`.
fn parse_brush_values(v: &str, range: std::ops::RangeInclusive<f32>) -> Vec<(BrushKind, f32)> {
    v.split(',')
        .filter_map(|e| {
            let (k, x) = e.trim().split_once(':')?;
            let k = oxy_sculpt::preset::legacy_kind_key(k.trim());
            let kind = BrushKind::ALL.into_iter().find(|b| brush_key(*b) == k)?;
            let x: f32 = x.trim().parse().ok()?;
            (x.is_finite() && range.contains(&x)).then_some((kind, x))
        })
        .collect()
}

pub fn brush_key(k: BrushKind) -> &'static str {
    match k {
        BrushKind::Draw => "draw",
        BrushKind::Clay => "clay",
        BrushKind::ClayStrips => "clay_strips",
        BrushKind::Smooth => "smooth",
        BrushKind::Inflate => "inflate",
        BrushKind::Flatten => "flatten",
        BrushKind::Amplify => "amplify",
        BrushKind::SceneProject => "scene_project",
        BrushKind::Pinch => "pinch",
        BrushKind::Crease => "crease",
        BrushKind::SharpCrease => "sharp_crease",
        BrushKind::Layer => "layer",
        BrushKind::Grab => "grab",
        BrushKind::SnakeHook => "snake_hook",
        BrushKind::TopoMove => "topological_move",
        BrushKind::Polish => "polish",
        BrushKind::PlanarTrim => "planar_trim",
        BrushKind::Noise => "noise",
        BrushKind::KelvinGrab => "kelvin_grab",
        BrushKind::KelvinTwist => "kelvin_twist",
        BrushKind::KelvinScale => "kelvin_scale",
        BrushKind::CurveMove => "curve_move",
        BrushKind::Mask => "mask",
        BrushKind::Paint => "paint",
        BrushKind::PaintGroups => "paint_groups",
        BrushKind::InsertPrimitive => "insert_primitive",
        BrushKind::Tube => "tube",
        BrushKind::PlaneClip => "plane_clip",
        BrushKind::LineSplit => "line_split",
        BrushKind::CutAway => "cut_away",
    }
}

/// Parse a comma-separated brush order. Unknown names are skipped,
/// duplicates dropped, and brushes missing from the list (e.g. added in a
/// newer version) are appended in their default order.
pub fn parse_brush_order(v: &str) -> Vec<BrushKind> {
    let mut order = parse_brush_subset(v);
    for k in BrushKind::ALL {
        if !order.contains(&k) {
            order.push(k);
        }
    }
    order
}

/// Parse a comma-separated list of brush kinds; unknown and duplicates skipped.
/// Unlike [`parse_brush_order`], missing kinds are not appended.
pub fn parse_brush_subset(v: &str) -> Vec<BrushKind> {
    let mut order: Vec<BrushKind> = Vec::new();
    for name in v.split(',').map(str::trim) {
        if name.is_empty() {
            continue;
        }
        let name = oxy_sculpt::preset::legacy_kind_key(name);
        if let Some(k) = BrushKind::ALL.into_iter().find(|k| brush_key(*k) == name)
            && !order.contains(&k)
        {
            order.push(k);
        }
    }
    order
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub layout: UiLayout,
    pub workspace: crate::workspace::WorkspaceSettings,
    pub ui_scale: f32,
    pub high_contrast: bool,
    /// Show the welcome window every time OxyBrush starts (it always shows
    /// on the very first start).
    pub welcome_at_startup: bool,
    pub bridge_listen: bool,
    /// Share a fixed activity through the local Discord desktop client.
    pub discord_presence: bool,
    pub autosave_minutes: f32,
    pub matcap: MatcapPreset,
    pub shelf: ShelfPosition,
    pub panels: PanelSide,
    pub menu_docks: crate::menu_dock::MenuDocks,
    pub quick_bar: QuickBar,
    /// Brush order in the shelf; number keys 1–9, 0 follow it.
    pub brush_order: Vec<BrushKind>,
    /// Favourite brush kinds for the Favorites strip (RFC 0049).
    pub favorite_brushes: Vec<BrushKind>,
    /// Favourite preset names (starred in Presets…).
    pub favorite_presets: Vec<String>,
    pub(crate) brush_shelves: crate::brush_shelves::Shelves,
    /// Viewport ambient occlusion and cavity strengths, 0 (off) to 1.
    pub ambient_occlusion: f32,
    pub cavity: f32,
    pub anti_aliasing: bool,
    /// Update checks (off unless the user turns them on).
    pub updates: UpdateMode,
    pub update_channel: oxy_update::ReleaseChannel,
    /// When updates were last checked (seconds since 1970), to check at most daily.
    pub update_last_check: u64,
    /// The skipped version for each channel ("" for none).
    pub update_skip: String,
    pub update_beta_skip: String,
    /// Faceted instead of smooth shading in the viewport.
    pub flat_shading: bool,
    pub backface_culling: bool,
    /// View > Shading > Hard edge angle, in degrees. 180 keeps every edge smooth.
    pub hard_edge_angle: f32,
    /// View > Show vertex color.
    pub show_vertex_color: bool,
    /// View > Inactive pieces.
    pub inactive_look: oxy_render::InactiveLook,
    pub inactive_strength: f32,
    pub inactive_color: [f32; 3],
    /// View > X-ray scope when X-ray is turned on (#521). X-ray itself stays
    /// off at launch; only which pieces ghost is remembered.
    pub xray_scope: oxy_render::XrayScope,
    /// Overlay polygon edges atop shaded surfaces.
    pub wireframe: bool,
    /// Show the blue tint on modeling previews. The settings file keeps the original key.
    pub modeling_preview_tint: bool,
    /// Wireframe line opacity (0.0 to 1.0).
    pub wireframe_opacity: f32,
    /// Wireframe line color (linear RGB).
    pub wireframe_color: [f64; 3],
    /// Strokes may start on empty space (orbit with the middle mouse button).
    pub stroke_from_empty: bool,
    /// Holding still during a freehand stroke turns it into a curve.
    pub hold_to_curve: bool,
    /// Ask before doing so.
    pub hold_to_curve_ask: bool,
    /// Viewport lights (View > Shading > Lights).
    pub lighting: oxy_render::lighting::Lighting,
    /// Curve Move draws its curve through the middle of the part.
    pub curve_move_centred: bool,
    /// Dynamic detail on, and how fine (0..=1).
    pub dyntopo: bool,
    pub dyntopo_detail: f32,
    /// Pen pressure curve shape (exponent; 1 is linear).
    pub pressure_gamma: f32,
    /// Strength of the lightest touch, 0..0.5 (output floor).
    pub pressure_min: f32,
    /// Pen pressure that already counts as full, 0.3..1.
    pub pressure_full: f32,
    /// Two-point pressure curve shape, [x1, y1, x2, y2] in 0..1.
    pub pressure_shape: [f32; 4],
    /// The size curve's shape (#305), like `pressure_shape`.
    pub pressure_shape_size: [f32; 4],
    /// Draw the brush cursor in the surface's tangent plane. Off (the default)
    /// keeps the ring flat to the screen.
    pub surface_cursor: bool,
    /// Grid on the floor under the model.
    pub floor_grid: bool,
    /// Hide the circular brush outline while actively sculpting, keeping only the crosshair.
    pub hide_cursor_during_stroke: bool,
    /// Local MCP agent listener (off unless the user turns it on). The token is not stored.
    pub agent_mcp: bool,
    /// Split view layout key (`off`, `left_right`, `top_bottom`); [RFC 0054](../../docs/rfcs/0054-split-view.md).
    pub split_view: String,
    /// Fraction of the split axis for pane 0 (0.15..=0.85).
    pub split_ratio: f32,
    /// Name of the custom matcap in use ("" for a built-in material).
    pub custom_matcap: String,
    /// Viewport backdrop: gradient (center and edge) or one flat color.
    /// Colors are linear RGB, 0..=1, the same values the renderer uses.
    pub background_style: BackgroundStyle,
    pub background: [f64; 3],
    pub background_center: [f64; 3],
    /// Perspective lens, 35mm-equivalent focal length in millimeters.
    /// Orthographic view does not use it. Missing or invalid values keep
    /// the default lens (35° vertical).
    pub focal_mm: f32,
    /// Recently used files, most recent first (one `recent = ` line each).
    pub recent_files: Vec<PathBuf>,
    /// Active visual theme preset.
    pub theme: ThemePreset,
    /// Parts of the look taken from other themes.
    pub theme_mix: ThemeMix,
    /// Accent color preset.
    pub accent: AccentPreset,
    /// Custom accent RGB when `accent == AccentPreset::Custom`.
    pub custom_accent: [u8; 3],
    /// Window and button corner rounding style.
    pub corner_style: CornerStyle,
    pub slider_size: SliderSize,
    /// Fill of buttons and other controls; `None` keeps the theme's.
    pub button_color: Option<[u8; 3]>,
    /// Tint color for UI panels and chrome; `None` keeps the base theme neutral.
    pub ui_tint_color: Option<[u8; 3]>,
    /// Strength of the UI tint color in `0.0..=1.0` (0 = neutral base theme).
    pub ui_tint_intensity: f32,
    /// UI brightness / intensity offset in `-1.0..=1.0` (0 = base theme default).
    pub ui_brightness: f32,
    pub brush_icon_color: BrushIconColor,
    pub brush_icon_custom: [u8; 3],
    /// Maximum triangles allowed during subdivision (0 = unlimited).
    pub max_triangles: usize,
    /// Default extrusion thickness for Mask Extract (in scene units).
    pub extract_thickness: f32,
    /// Number of Laplacian boundary smoothing iterations for Mask Extract.
    pub extract_smooth: usize,
    /// Preferred volumetric remeshing engine (OpenVDB sparse or Regular Grid).
    pub remesh_engine: oxy_topo::RemeshEngine,
    /// How far a Boolean rounds its seam, in voxels (0: sharp).
    pub boolean_blend: f32,
    /// The brush in use and its settings when OxyBrush last closed (a
    /// brush-preset code line); None keeps the defaults.
    pub brush: Option<oxy_sculpt::BrushPreset>,
    /// Each brush's strength (brushes keep their own).
    pub brush_strengths: Vec<(BrushKind, f32)>,
    /// Each brush's Gravity, where it isn't 0 (with `remember_brushes`).
    pub brush_gravity: Vec<(BrushKind, f32)>,
    /// Save `brush` and `brush_strengths` on exit and restore them at
    /// start. Off (the default) starts every session with the default
    /// brushes.
    pub remember_brushes: bool,
    /// Each brush keeps its own settings (#305), and also its size.
    pub settings_per_brush: bool,
    pub size_per_brush: bool,
    /// Show inactive pieces with levels at their lowest level.
    pub lighter_inactive: bool,
    pub progressive_viewport: bool,
    /// Each brush's settings (with `remember_brushes`): `brush_look` lines.
    pub brush_looks: Vec<oxy_sculpt::BrushPreset>,
    pub undo_per_piece: bool,
    /// Closing the transform gizmo (Done, another tool) puts back changes
    /// not applied with Apply. Off: closing keeps everything.
    pub gizmo_done_reverts: bool,
    /// The gizmo pivot moves to the unmasked part after each change.
    pub gizmo_pivot_follows: bool,
    /// What orbiting turns around.
    pub orbit_around: OrbitAround,
    /// How lengths are shown, and how many millimetres one scene unit is
    /// (also the 3D print window's scale).
    pub units: Units,
    pub scene_unit_mm: f32,
    /// New subdivision levels are quads (Catmull–Clark); false: triangles (Loop).
    pub subdivision_quads: bool,
    /// New subdivision levels are smoothed (false: split in place).
    pub subdivision_smooth: bool,
    /// Brush size on the model instead of on screen, for all brushes.
    pub radius_on_model: bool,
    /// Living strokes (RFC 0017): keep strokes editable. Off by default.
    pub living_strokes: bool,
    /// Save Living strokes with the project (the `STRK` section).
    pub living_save: bool,
    /// Memory Living strokes may use, in megabytes.
    pub living_budget_mb: u32,
    /// How glTF/GLB exports are compressed. None by default: some readers
    /// don't support the extensions.
    pub gltf_compression: oxy_io::GltfCompression,
    /// The brush size on the model (world units), with `radius_on_model`
    /// and `remember_brushes` on; 0 when not saved.
    pub brush_radius_world: f32,
    /// In-app plugins' panel settings, by `<plugin folder>/<param id>`: one
    /// value, or three for a color (RFC 0013).
    pub plugin_params: std::collections::BTreeMap<String, Vec<f32>>,
    /// The main window as it was when OxyBrush last closed (issue #95).
    pub window: Option<WindowGeometry>,
    /// Show each brush's name in the brush shelf; off shows icons only
    /// (names still appear on hover).
    pub show_brush_names: bool,
    /// A side shelf as one narrow column: the current brush, alpha and
    /// material stacked, then one brush per row with its name underneath.
    pub narrow_shelf: bool,
    /// The settings panel (inspector) is shown; Shift+Tab or the view
    /// strip's button hides it on its own (#260).
    pub settings_panel: bool,
    /// Remembered settings-panel width in points (0 = use the layout default).
    pub inspector_width: f32,
    /// Show the movable Recipe Box window (View > Recipe Box).
    pub recipe_box: bool,
    /// Side of a captured alpha in pixels (Capture from view).
    pub alpha_capture_size: u32,
    /// When dragging empty space in a panel scrolls it (RFC 0015).
    pub panel_drag_scroll: PanelDragScroll,
    /// Maximum visible height of the scrollable Pieces outliner box in the inspector.
    pub pieces_box_height: f32,
    /// Reopen the previously open saved project tabs at startup (RFC 0027).
    pub restore_session: bool,
    /// Open saved project paths remembered across restarts, in tab order.
    pub session_files: Vec<PathBuf>,
    /// Index of the active tab within `session_files`.
    pub session_active: usize,
    /// The material a new tab starts with.
    pub new_tab_material: NewTabMaterial,
    /// For [`NewTabMaterial::Chosen`]: the built-in material, used when
    /// `new_tab_custom_matcap` is empty or not loaded.
    pub new_tab_matcap: MatcapPreset,
    /// For [`NewTabMaterial::Chosen`]: a custom matcap by name ("" for none).
    pub new_tab_custom_matcap: String,
    /// Use the system's title bar, with the menus in a row under it,
    /// instead of OxyBrush's own bar holding the menus and window buttons
    /// (RFC 0028). Read when the window is made, so it applies at the next
    /// start.
    pub system_title_bar: bool,
}

/// What material a new tab starts with (Preferences > General).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NewTabMaterial {
    /// The material of the tab you were in.
    #[default]
    Current,
    /// The default material (Terracotta), as before this option.
    Default,
    /// A material chosen in Preferences.
    Chosen,
}

impl NewTabMaterial {
    pub const ALL: [NewTabMaterial; 3] = [NewTabMaterial::Current, NewTabMaterial::Default, NewTabMaterial::Chosen];

    pub fn label(self) -> &'static str {
        match self {
            NewTabMaterial::Current => "Same as the current tab",
            NewTabMaterial::Default => "Default material",
            NewTabMaterial::Chosen => "A material I pick",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            NewTabMaterial::Current => "current",
            NewTabMaterial::Default => "default",
            NewTabMaterial::Chosen => "chosen",
        }
    }

    pub fn from_key(k: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.key() == k)
    }
}

/// A monitor's physical top-left corner and size.
pub type MonitorRect = ((i32, i32), (u32, u32));

/// Where the main window was and how big, to open it the same way again.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowGeometry {
    /// Inner size in logical points (independent of the display's scale).
    pub width: f32,
    pub height: f32,
    /// Outer top-left corner in physical pixels; None where the system
    /// doesn't say (Wayland).
    pub position: Option<(i32, i32)>,
    pub maximized: bool,
}

impl WindowGeometry {
    pub const MIN: (f32, f32) = (640.0, 400.0);

    /// Parse `width, height, maximized[, x, y]`.
    fn parse(v: &str) -> Option<WindowGeometry> {
        let parts: Vec<&str> = v.split(',').map(str::trim).collect();
        let (w, h) = (parts.first()?.parse::<f32>().ok()?, parts.get(1)?.parse::<f32>().ok()?);
        if !(w.is_finite() && h.is_finite()) {
            return None;
        }
        let maximized = parts.get(2)?.parse::<bool>().ok()?;
        let position = match (parts.get(3), parts.get(4)) {
            (Some(x), Some(y)) => Some((x.parse().ok()?, y.parse().ok()?)),
            _ => None,
        };
        Some(WindowGeometry {
            width: w.clamp(Self::MIN.0, 16384.0),
            height: h.clamp(Self::MIN.1, 16384.0),
            position,
            maximized,
        })
    }

    fn to_line(self) -> String {
        let pos = self.position.map_or(String::new(), |(x, y)| format!(", {x}, {y}"));
        format!("window = {}, {}, {}{pos}\n", self.width, self.height, self.maximized)
    }

    /// Whether a window at `position` with physical size `size` would show
    /// enough of its title bar on one of `monitors` (each: physical
    /// top-left and size) to be moved: at least 120 by 40 pixels of its top.
    pub fn top_is_visible(position: (i32, i32), size: (u32, u32), monitors: &[MonitorRect]) -> bool {
        let (x, y) = (position.0 as i64, position.1 as i64);
        let (right, top_band) = (x + size.0 as i64, y + 40);
        monitors.iter().any(|&((mx, my), (mw, mh))| {
            let (mx, my, mr, mb) = (mx as i64, my as i64, mx as i64 + mw as i64, my as i64 + mh as i64);
            let overlap_x = right.min(mr) - x.max(mx);
            let overlap_y = top_band.min(mb) - y.max(my);
            overlap_x >= 120 && overlap_y >= 40
        })
    }
}

/// When dragging empty space in a panel or list scrolls it, as a finger
/// does on a touch screen (RFC 0015). A pen usually reaches OxyBrush as a
/// mouse without a wheel, so without this it can't scroll panels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PanelDragScroll {
    /// While using a pen (OxyBrush saw its pressure). The default.
    #[default]
    Pen,
    /// With any pointer, for pens whose drivers send no pressure.
    Always,
    /// Never (touch screens still scroll by dragging).
    Off,
}

impl PanelDragScroll {
    pub const ALL: [PanelDragScroll; 3] = [PanelDragScroll::Pen, PanelDragScroll::Always, PanelDragScroll::Off];

    pub fn key(self) -> &'static str {
        match self {
            PanelDragScroll::Pen => "pen",
            PanelDragScroll::Always => "always",
            PanelDragScroll::Off => "off",
        }
    }

    pub fn from_key(k: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.key() == k)
    }

    pub fn label(self) -> &'static str {
        match self {
            PanelDragScroll::Pen => "With a pen",
            PanelDragScroll::Always => "Always",
            PanelDragScroll::Off => "Never",
        }
    }
}

/// Overall visual theme preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemePreset {
    /// Neutral dark gray (industry standard graphite).
    #[default]
    Graphite,
    /// Matte dark panels with brighter buttons for a dense workstation look.
    Matte,
    /// OLED deep black and dark gray.
    Charcoal,
    /// Cool slate blue-gray tone (Blender / Maya feel).
    Slate,
    /// Sculptor's warm studio umber / clay tone.
    WarmUmber,
    /// Clean bright neutral studio light theme.
    StudioLight,
    /// Pure black & white maximum contrast mode.
    HighContrast,
    /// Deep navy glass: dark blue panels, cards that read as frosted glass,
    /// thin blue outlines. Pairs with pill corners and the emerald accent.
    Midnight,
    /// Flat neutral dark for long sessions: low-contrast panels with crisp
    /// edges, bar sliders with a fill and a thin handle, small corners, and
    /// the accent kept for what is selected or active.
    Studio,
    /// Tactile sculptor's studio: dark charcoal slate panels, concentric clay
    /// sliders, card-based brush tiles, and sculpted silver-clay icons.
    Sculptor,
}

impl ThemePreset {
    pub const ALL: [ThemePreset; 10] = [
        ThemePreset::Sculptor,
        ThemePreset::Studio,
        ThemePreset::Graphite,
        ThemePreset::Matte,
        ThemePreset::Midnight,
        ThemePreset::Charcoal,
        ThemePreset::Slate,
        ThemePreset::WarmUmber,
        ThemePreset::StudioLight,
        ThemePreset::HighContrast,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ThemePreset::Sculptor => "Sculptor (Clay & Charcoal)",
            ThemePreset::Graphite => "Graphite (Neutral Dark)",
            ThemePreset::Matte => "Matte (Workstation Dark)",
            ThemePreset::Charcoal => "Charcoal (OLED Deep)",
            ThemePreset::Slate => "Slate (Cool Studio)",
            ThemePreset::WarmUmber => "Warm Umber (Clay)",
            ThemePreset::StudioLight => "Studio Light (Bright)",
            ThemePreset::HighContrast => "High Contrast",
            ThemePreset::Midnight => "Midnight (Navy Glass)",
            ThemePreset::Studio => "Studio (Flat Neutral)",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            ThemePreset::Sculptor => "sculptor",
            ThemePreset::Graphite => "graphite",
            ThemePreset::Matte => "matte",
            ThemePreset::Charcoal => "charcoal",
            ThemePreset::Slate => "slate",
            ThemePreset::WarmUmber => "warm_umber",
            ThemePreset::StudioLight => "studio_light",
            ThemePreset::HighContrast => "high_contrast",
            ThemePreset::Midnight => "midnight",
            ThemePreset::Studio => "studio",
        }
    }

    pub fn from_key(k: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.key() == k)
    }

    #[allow(dead_code)]
    pub fn is_light(self) -> bool {
        matches!(self, ThemePreset::StudioLight)
    }
}

/// How sliders, buttons and tiles are drawn, independent of the colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlStyle {
    /// egui's own: thin rails with a round handle.
    Standard,
    /// Studio: bar sliders with a fill and a thin handle, squarer corners.
    StudioBars,
    /// Sculptor: concentric clay sliders, card brush tiles, silver-clay icons.
    SculptorClay,
}

impl ControlStyle {
    pub const ALL: [ControlStyle; 3] = [ControlStyle::Standard, ControlStyle::StudioBars, ControlStyle::SculptorClay];

    /// The controls theme `t` comes with.
    pub fn of(t: ThemePreset) -> Self {
        match t {
            ThemePreset::Studio => ControlStyle::StudioBars,
            ThemePreset::Sculptor => ControlStyle::SculptorClay,
            _ => ControlStyle::Standard,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ControlStyle::Standard => "Standard",
            ControlStyle::StudioBars => "Studio bars",
            ControlStyle::SculptorClay => "Sculptor clay",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            ControlStyle::Standard => "standard",
            ControlStyle::StudioBars => "studio",
            ControlStyle::SculptorClay => "sculptor",
        }
    }
}

/// The shadow under windows and menus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShadowStyle {
    /// egui's own.
    Standard,
    /// Studio: tight and faint, windows sit just off the panels.
    Studio,
    /// Midnight: soft and wide, windows float.
    Midnight,
}

impl ShadowStyle {
    pub const ALL: [ShadowStyle; 3] = [ShadowStyle::Standard, ShadowStyle::Studio, ShadowStyle::Midnight];

    /// The shadows theme `t` comes with.
    pub fn of(t: ThemePreset) -> Self {
        match t {
            ThemePreset::Studio => ShadowStyle::Studio,
            ThemePreset::Midnight => ShadowStyle::Midnight,
            _ => ShadowStyle::Standard,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ShadowStyle::Standard => "Standard",
            ShadowStyle::Studio => "Studio (tight)",
            ShadowStyle::Midnight => "Midnight (soft, wide)",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            ShadowStyle::Standard => "standard",
            ShadowStyle::Studio => "studio",
            ShadowStyle::Midnight => "midnight",
        }
    }
}

/// Parts of the look taken from another theme than the chosen one (Theme
/// window > Mix). Each `None` follows the theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ThemeMix {
    /// Panel, window, text and control colors.
    pub colors: Option<ThemePreset>,
    pub controls: Option<ControlStyle>,
    pub shadows: Option<ShadowStyle>,
}

impl ThemeMix {
    /// The theme whose colors are shown with theme `t`.
    pub fn colors(&self, t: ThemePreset) -> ThemePreset {
        self.colors.unwrap_or(t)
    }

    pub fn controls(&self, t: ThemePreset) -> ControlStyle {
        self.controls.unwrap_or(ControlStyle::of(t))
    }

    pub fn shadows(&self, t: ThemePreset) -> ShadowStyle {
        self.shadows.unwrap_or(ShadowStyle::of(t))
    }

    pub fn is_mixed(&self) -> bool {
        *self != ThemeMix::default()
    }
}

/// Highlight and selection accent color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AccentPreset {
    /// OxyBrush signature clay #E07A4F.
    #[default]
    Terracotta,
    /// Warm tangerine orange.
    Tangerine,
    /// Precision electric cyan #38BDF8.
    Cyan,
    /// Calming mint emerald #10B981.
    Emerald,
    /// Warm golden amber #F59E0B.
    Amber,
    /// Dynamic vivid ruby #F43F5E.
    Crimson,
    /// Modern studio violet #A855F7.
    Violet,
    /// Custom RGB swatch.
    Custom,
}

impl AccentPreset {
    pub const ALL: [AccentPreset; 8] = [
        AccentPreset::Terracotta,
        AccentPreset::Tangerine,
        AccentPreset::Cyan,
        AccentPreset::Emerald,
        AccentPreset::Amber,
        AccentPreset::Crimson,
        AccentPreset::Violet,
        AccentPreset::Custom,
    ];

    pub fn label(self) -> &'static str {
        match self {
            AccentPreset::Terracotta => "Terracotta (Clay)",
            AccentPreset::Tangerine => "Tangerine (Orange)",
            AccentPreset::Cyan => "Cyan (Electric)",
            AccentPreset::Emerald => "Emerald (Mint)",
            AccentPreset::Amber => "Amber (Gold)",
            AccentPreset::Crimson => "Crimson (Ruby)",
            AccentPreset::Violet => "Violet (Purple)",
            AccentPreset::Custom => "Custom RGB",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            AccentPreset::Terracotta => "terracotta",
            AccentPreset::Tangerine => "tangerine",
            AccentPreset::Cyan => "cyan",
            AccentPreset::Emerald => "emerald",
            AccentPreset::Amber => "amber",
            AccentPreset::Crimson => "crimson",
            AccentPreset::Violet => "violet",
            AccentPreset::Custom => "custom",
        }
    }

    pub fn from_key(k: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.key() == k)
    }

    pub fn rgb(self, custom: [u8; 3]) -> [u8; 3] {
        match self {
            AccentPreset::Terracotta => [0xE0, 0x7A, 0x4F],
            AccentPreset::Tangerine => [0xEC, 0x86, 0x3E],
            AccentPreset::Cyan => [0x38, 0xBD, 0xF8],
            AccentPreset::Emerald => [0x10, 0xB9, 0x81],
            AccentPreset::Amber => [0xF5, 0x9E, 0x0B],
            AccentPreset::Crimson => [0xF4, 0x3F, 0x5E],
            AccentPreset::Violet => [0xA8, 0x55, 0xF7],
            AccentPreset::Custom => custom,
        }
    }
}

/// What color the brush icons' clay is (Theme window > Colors).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BrushIconColor {
    /// The original terracotta clay.
    #[default]
    Clay,
    /// Shaded silver-slate monochrome clay (from the Sculptor theme).
    Silver,
    /// The accent color, so the icons match the theme.
    Accent,
    /// A color of the user's choosing (`brush_icon_custom`).
    Custom,
}

impl BrushIconColor {
    pub const ALL: [BrushIconColor; 4] =
        [BrushIconColor::Clay, BrushIconColor::Silver, BrushIconColor::Accent, BrushIconColor::Custom];

    pub fn label(self) -> &'static str {
        match self {
            BrushIconColor::Clay => "Clay",
            BrushIconColor::Silver => "Silver clay",
            BrushIconColor::Accent => "Match accent",
            BrushIconColor::Custom => "Custom",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            BrushIconColor::Clay => "clay",
            BrushIconColor::Silver => "silver",
            BrushIconColor::Accent => "accent",
            BrushIconColor::Custom => "custom",
        }
    }

    pub fn from_key(k: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.key() == k)
    }
}

/// Shaded silver-slate monochrome clay (Sculptor theme).
pub const SILVER_CLAY_RGB: [u8; 3] = [170, 175, 185];

/// The custom brush icon color a fresh install starts from: the clay's own
/// terracotta, so switching to Custom starts where the icons already are.
pub const DEFAULT_BRUSH_ICON_RGB: [u8; 3] = [207, 140, 108];

/// How thick slider bars are drawn (Theme window > Size & shape). Only the
/// bar changes: the rest of the interface keeps its size, which the
/// interface scale controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SliderSize {
    /// A thin line, for a quieter look.
    Thin,
    /// The theme's own bar.
    #[default]
    Normal,
    /// A fat bar, easier to see and to hit with a pen.
    Thick,
}

impl SliderSize {
    pub const ALL: [SliderSize; 3] = [SliderSize::Thin, SliderSize::Normal, SliderSize::Thick];

    pub fn label(self) -> &'static str {
        match self {
            SliderSize::Thin => "Thin",
            SliderSize::Normal => "Normal",
            SliderSize::Thick => "Thick",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            SliderSize::Thin => "thin",
            SliderSize::Normal => "normal",
            SliderSize::Thick => "thick",
        }
    }

    pub fn from_key(k: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.key() == k)
    }

    /// The bar's height in points, given the theme's normal bar and the
    /// height of a control (the bar never outgrows the control it sits in).
    pub fn rail_height(self, normal: f32, control_height: f32) -> f32 {
        match self {
            SliderSize::Thin => (normal * 0.5).clamp(3.0, 6.0),
            SliderSize::Normal => normal,
            SliderSize::Thick => (normal * 1.75).max(14.0).min(control_height - 2.0).max(normal),
        }
    }
}

/// Interface corner rounding style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CornerStyle {
    /// Crisp sharp corners (0 px).
    Sharp,
    /// Balanced rounded corners (6 px).
    #[default]
    Rounded,
    /// Smooth soft corners (10 px).
    Soft,
    /// Fully rounded pill buttons and fields, with large window corners.
    Pill,
}

impl CornerStyle {
    pub const ALL: [CornerStyle; 4] = [CornerStyle::Sharp, CornerStyle::Rounded, CornerStyle::Soft, CornerStyle::Pill];

    pub fn label(self) -> &'static str {
        match self {
            CornerStyle::Sharp => "Sharp (0 px)",
            CornerStyle::Rounded => "Rounded (6 px)",
            CornerStyle::Soft => "Soft (10 px)",
            CornerStyle::Pill => "Pill (fully rounded)",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            CornerStyle::Sharp => "sharp",
            CornerStyle::Rounded => "rounded",
            CornerStyle::Soft => "soft",
            CornerStyle::Pill => "pill",
        }
    }

    pub fn from_key(k: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.key() == k)
    }

    /// Corner radius of buttons, fields and other widgets. egui clamps a
    /// radius to half the shape's height, so `Pill` gives fully round ends.
    pub fn radius_pt(self) -> f32 {
        match self {
            CornerStyle::Sharp => 0.0,
            CornerStyle::Rounded => 6.0,
            CornerStyle::Soft => 10.0,
            CornerStyle::Pill => 255.0,
        }
    }

    /// Corner radius of menus and popups.
    pub fn menu_radius_pt(self) -> f32 {
        match self {
            CornerStyle::Pill => 14.0,
            c => c.radius_pt(),
        }
    }

    /// Corner radius of windows.
    pub fn window_radius_pt(self) -> f32 {
        match self {
            CornerStyle::Pill => 20.0,
            c => (c.radius_pt() * 1.5).round(),
        }
    }
}

pub fn default_max_triangles() -> usize {
    if let Ok(v) = std::env::var("OXYBRUSH_MAX_TRIANGLES")
        && let Ok(n) = v.parse::<usize>()
    {
        return n;
    }
    24_000_000
}

/// How many recent files are remembered.
pub const MAX_RECENT: usize = 10;

/// The widest Boolean seam blend, in voxels.
pub const MAX_BOOLEAN_BLEND: f32 = 4.0;

/// Maximum number of open project tabs remembered for session restore.
pub const MAX_SESSION_FILES: usize = 64;

impl Default for Settings {
    fn default() -> Self {
        let view = ViewSettings::default();
        Self {
            layout: UiLayout::Standard,
            workspace: Default::default(),
            ui_scale: 1.0,
            high_contrast: false,
            welcome_at_startup: false,
            bridge_listen: true,
            discord_presence: false,
            autosave_minutes: 2.0,
            matcap: MatcapPreset::Terracotta,
            shelf: ShelfPosition::Left,
            panels: PanelSide::Right,
            menu_docks: Default::default(),
            quick_bar: QuickBar::ViewportTop,
            brush_order: BrushKind::ALL.to_vec(),
            favorite_brushes: Vec::new(),
            favorite_presets: Vec::new(),
            brush_shelves: Default::default(),
            ambient_occlusion: 0.7,
            anti_aliasing: false,
            cavity: 0.6,
            updates: UpdateMode::Off,
            update_channel: oxy_update::release::DEFAULT_CHANNEL,
            update_last_check: 0,
            update_skip: String::new(),
            update_beta_skip: String::new(),
            flat_shading: false,
            backface_culling: false,
            hard_edge_angle: DEFAULT_SPLIT_ANGLE_DEG,
            show_vertex_color: true,
            inactive_look: oxy_render::InactiveLook::GreyOut,
            inactive_strength: 1.0,
            inactive_color: [0.25, 0.35, 0.6],
            xray_scope: oxy_render::XrayScope::default(),
            wireframe: false,
            modeling_preview_tint: true,
            wireframe_opacity: 0.7,
            wireframe_color: view.wireframe_color,
            stroke_from_empty: false,
            hold_to_curve: true,
            hold_to_curve_ask: false,
            lighting: oxy_render::lighting::Lighting::default(),
            curve_move_centred: true,
            dyntopo: false,
            dyntopo_detail: 0.5,
            pressure_gamma: 1.0,
            pressure_min: 0.0,
            pressure_full: 1.0,
            pressure_shape: crate::editor::LINEAR_PRESSURE_SHAPE,
            pressure_shape_size: crate::editor::LINEAR_PRESSURE_SHAPE,
            surface_cursor: false,
            floor_grid: true,
            hide_cursor_during_stroke: true,
            agent_mcp: false,
            split_view: "off".into(),
            split_ratio: 0.5,
            custom_matcap: String::new(),
            background_style: view.background_style,
            background: view.background,
            background_center: view.background_center,
            focal_mm: oxy_render::default_focal_mm(),
            recent_files: Vec::new(),
            theme: ThemePreset::Graphite,
            theme_mix: ThemeMix::default(),
            accent: AccentPreset::Terracotta,
            custom_accent: [0xE0, 0x7A, 0x4F],
            corner_style: CornerStyle::Rounded,
            slider_size: SliderSize::Normal,
            button_color: None,
            ui_tint_color: None,
            ui_tint_intensity: 0.0,
            ui_brightness: 0.0,
            brush_icon_color: BrushIconColor::Clay,
            brush_icon_custom: DEFAULT_BRUSH_ICON_RGB,
            max_triangles: default_max_triangles(),
            extract_thickness: 0.02,
            extract_smooth: 2,
            remesh_engine: oxy_topo::RemeshEngine::Vdb,
            boolean_blend: oxy_topo::DEFAULT_BOOLEAN_BLEND,
            brush: None,
            brush_strengths: Vec::new(),
            brush_gravity: Vec::new(),
            remember_brushes: false,
            settings_per_brush: true,
            size_per_brush: false,
            brush_looks: Vec::new(),
            lighter_inactive: false,
            progressive_viewport: false,
            undo_per_piece: false,
            gizmo_done_reverts: false,
            gizmo_pivot_follows: true,
            orbit_around: OrbitAround::Cursor,
            units: Units::Metric,
            scene_unit_mm: 10.0,
            subdivision_quads: true,
            subdivision_smooth: true,
            radius_on_model: false,
            brush_radius_world: 0.0,
            living_strokes: false,
            living_save: true,
            living_budget_mb: crate::living::DEFAULT_BUDGET_MB,
            gltf_compression: oxy_io::GltfCompression::None,
            plugin_params: Default::default(),
            window: None,
            show_brush_names: true,
            narrow_shelf: false,
            settings_panel: true,
            inspector_width: 0.0,
            recipe_box: false,
            alpha_capture_size: 1024,
            panel_drag_scroll: PanelDragScroll::Pen,
            pieces_box_height: 240.0,
            restore_session: true,
            session_files: Vec::new(),
            session_active: 0,
            new_tab_material: NewTabMaterial::Current,
            new_tab_matcap: MatcapPreset::Terracotta,
            new_tab_custom_matcap: String::new(),
            system_title_bar: false,
        }
    }
}

fn parse_u8_rgb(v: &str) -> Option<[u8; 3]> {
    let parts: Vec<&str> = v.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
    if parts.len() != 3 {
        return None;
    }
    let r = parts[0].parse::<u8>().ok()?;
    let g = parts[1].parse::<u8>().ok()?;
    let b = parts[2].parse::<u8>().ok()?;
    Some([r, g, b])
}

fn format_rgb(c: [f64; 3]) -> String {
    format!("{}, {}, {}", c[0], c[1], c[2])
}

/// Three linear RGB channels in `0..=1`. Anything else is rejected so a
/// bad line keeps the default instead of painting the viewport with NaN.
fn parse_rgb(v: &str) -> Option<[f64; 3]> {
    let parts: Vec<&str> = v.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
    if parts.len() != 3 {
        return None;
    }
    let mut c = [0.0; 3];
    for (i, p) in parts.iter().enumerate() {
        let x = p.parse::<f64>().ok()?;
        if !x.is_finite() || !(0.0..=1.0).contains(&x) {
            return None;
        }
        c[i] = x;
    }
    Some(c)
}

pub(crate) fn matcap_key(m: MatcapPreset) -> &'static str {
    match m {
        MatcapPreset::Terracotta => "terracotta",
        MatcapPreset::CrimsonClay => "crimson_clay",
        MatcapPreset::GreyClay => "grey_clay",
        MatcapPreset::Jade => "jade",
        MatcapPreset::Pearl => "pearl",
        MatcapPreset::Bronze => "bronze",
    }
}

impl Settings {
    /// Default location of the settings file.
    pub fn default_path() -> Option<PathBuf> {
        let app = if cfg!(windows) { "OxyBrush" } else { "oxybrush" };
        Some(dirs::config_dir()?.join(app).join("settings-beta.txt"))
    }

    /// Serialize as `key = value` lines.
    pub fn to_text(&self) -> String {
        let focal_mm = format!("{:.4}", oxy_render::quantize_focal_mm(self.focal_mm));
        let split_ratio = format!("{:.3}", self.split_ratio.clamp(0.15, 0.85));
        let background = format_rgb(self.background);
        let background_center = format_rgb(self.background_center);
        let wireframe_color = format_rgb(self.wireframe_color);
        format!(
            "# OxyBrush settings. Safe to delete: defaults are used for anything missing.\n\
             layout = {}\nui_scale = {}\nhigh_contrast = {}\nwelcome_at_startup = {}\nbridge_listen = {}\ndiscord_presence = {}\n\
             autosave_minutes = {}\nmaterial = {}\nshelf = {}\npanels = {}\nquick_bar = {}\nbrush_order = {}\nambient_occlusion = {}\ncavity = {}\nanti_aliasing = {}\nupdates = {}\nupdate_channel = {}\nupdate_last_check = {}\nupdate_skip = {}\nupdate_beta_skip = {}\nflat_shading = {}\nbackface_culling = {}\nhard_edge_angle = {}\nwireframe = {}\nwireframe_opacity = {}\nwireframe_color = {}\nstroke_from_empty = {}\nsurface_cursor = {}\nhide_cursor_during_stroke = {}\nagent_mcp = {}\nsplit_view = {}\nsplit_ratio = {}\ncustom_matcap = {}\nbackground_style = {}\nbackground = {}\nbackground_center = {}\nfocal_mm = {}\ntheme = {}\naccent = {}\ncustom_accent = {}, {}, {}\ncorner_style = {}\nslider_size = {}\nbutton_color = {}\nbrush_icon_color = {}\nbrush_icon_custom = {}\nmax_triangles = {}\nextract_thickness = {}\nextract_smooth = {}\nremesh_engine = {}\n",
            self.layout.key(),
            self.ui_scale,
            self.high_contrast,
            self.welcome_at_startup,
            self.bridge_listen,
            self.discord_presence,
            self.autosave_minutes,
            matcap_key(self.matcap),
            self.shelf.key(),
            self.panels.key(),
            self.quick_bar.key(),
            self.brush_order.iter().map(|k| brush_key(*k)).collect::<Vec<_>>().join(", "),
            self.ambient_occlusion,
            self.cavity,
            self.anti_aliasing,
            self.updates.key(),
            self.update_channel.key(),
            self.update_last_check,
            self.update_skip,
            self.update_beta_skip,
            self.flat_shading,
            self.backface_culling,
            self.hard_edge_angle,
            self.wireframe,
            self.wireframe_opacity,
            wireframe_color,
            self.stroke_from_empty,
            self.surface_cursor,
            self.hide_cursor_during_stroke,
            self.agent_mcp,
            self.split_view,
            split_ratio,
            self.custom_matcap,
            self.background_style.key(),
            background,
            background_center,
            focal_mm,
            self.theme.key(),
            self.accent.key(),
            self.custom_accent[0],
            self.custom_accent[1],
            self.custom_accent[2],
            self.corner_style.key(),
            self.slider_size.key(),
            self.button_color.map_or("theme".to_string(), |[r, g, b]| format!("{r}, {g}, {b}")),
            self.brush_icon_color.key(),
            {
                let [r, g, b] = self.brush_icon_custom;
                format!("{r}, {g}, {b}")
            },
            self.max_triangles,
            self.extract_thickness,
            self.extract_smooth,
            match self.remesh_engine {
                oxy_topo::RemeshEngine::Vdb => "vdb",
                oxy_topo::RemeshEngine::RegularGrid => "regular_grid",
            },
        ) + &format!(
            "workspace = {}\nworkspace_panels = {}\nworkspace_dock_version = 2\n{}",
            self.workspace.selected.settings_key(),
            self.workspace.panel_flags(),
            self.workspace.placement_lines()
        ) + &format!("boolean_blend = {}\n", self.boolean_blend)
            + &format!(
                "pressure_shape_size = {}, {}, {}, {}\n",
                self.pressure_shape_size[0],
                self.pressure_shape_size[1],
                self.pressure_shape_size[2],
                self.pressure_shape_size[3]
            )
            + &format!(
                "pressure_gamma = {}\npressure_min = {}\npressure_full = {}\npressure_shape = {}, {}, {}, {}\nfloor_grid = {}\nhold_to_curve = {}\nhold_to_curve_ask = {}\ncurve_move_centred = {}\ndyntopo = {}\ndyntopo_detail = {}\nlighting = {}\n",
                self.pressure_gamma,
                self.pressure_min,
                self.pressure_full,
                self.pressure_shape[0],
                self.pressure_shape[1],
                self.pressure_shape[2],
                self.pressure_shape[3],
                self.floor_grid,
                self.hold_to_curve,
                self.hold_to_curve_ask,
                self.curve_move_centred,
                self.dyntopo,
                self.dyntopo_detail,
                self.lighting.to_line()
            )
            + &format!("remember_brushes = {}\n", self.remember_brushes)
            + &self.brush_shelves.settings_line()
            + &if self.favorite_brushes.is_empty() {
                String::new()
            } else {
                format!(
                    "favorite_brushes = {}\n",
                    self.favorite_brushes.iter().map(|k| brush_key(*k)).collect::<Vec<_>>().join(", ")
                )
            }
            + &self
                .favorite_presets
                .iter()
                .filter(|n| !n.is_empty() && !n.contains(['\n', '\r']))
                .map(|n| format!("favorite_preset = {n}\n"))
                .collect::<String>()
            + &format!("settings_per_brush = {}\nsize_per_brush = {}\n", self.settings_per_brush, self.size_per_brush)
            + &format!("lighter_inactive = {}\n", self.lighter_inactive)
            + &format!("progressive_viewport = {}\n", self.progressive_viewport)
            + &self.brush_looks.iter().map(|l| format!("brush_look = {}\n", l.to_code())).collect::<String>()
            + &format!("undo_per_piece = {}\n", self.undo_per_piece)
            + &format!("gizmo_done_reverts = {}\n", self.gizmo_done_reverts)
            + &format!("gizmo_pivot_follows = {}\n", self.gizmo_pivot_follows)
            + &format!("orbit_around = {}\n", self.orbit_around.key())
            + &format!("units = {}\nscene_unit_mm = {}\n", self.units.key(), self.scene_unit_mm)
            + &format!("show_vertex_color = {}\n", self.show_vertex_color)
            + &format!("primitive_preview_tint = {}\n", self.modeling_preview_tint)
            + &format!(
                "inactive_look = {}\ninactive_strength = {}\ninactive_color = {}, {}, {}\nxray_scope = {}\n",
                self.inactive_look.key(),
                self.inactive_strength,
                self.inactive_color[0],
                self.inactive_color[1],
                self.inactive_color[2],
                self.xray_scope.key()
            )
            + &format!("subdivision = {}\n", if self.subdivision_quads { "quads" } else { "triangles" })
            + &format!("subdivision_smooth = {}\n", self.subdivision_smooth)
            + &format!("radius_on_model = {}\n", self.radius_on_model)
            + &format!("living_strokes = {}\n", self.living_strokes)
            + &format!("living_save = {}\n", self.living_save)
            + &format!("living_budget_mb = {}\n", self.living_budget_mb)
            + &format!("gltf_compression = {}\n", self.gltf_compression.key())
            + &format!("brush_radius_world = {}\n", self.brush_radius_world)
            + &self
                .plugin_params
                .iter()
                .map(|(k, v)| {
                    let v: Vec<String> = v.iter().map(f32::to_string).collect();
                    format!("plugin_param = {k}: {}\n", v.join(", "))
                })
                .collect::<String>()
            + &self.window.map_or(String::new(), WindowGeometry::to_line)
            + &format!("brush_names = {}\n", self.show_brush_names)
            + &format!("narrow_shelf = {}\n", self.narrow_shelf)
            + &format!("settings_panel = {}\n", self.settings_panel)
            + &PanelSide::ALL
                .iter()
                .map(|side| {
                    let menus = crate::menu_dock::DockMenu::ALL
                        .iter()
                        .filter(|&&menu| self.menu_docks[menu as usize] == Some(*side))
                        .map(|menu| menu.label())
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("dock_{} = {menus}\n", side.key())
                })
                .collect::<String>()
            + &format!("inspector_width = {:.0}\n", self.inspector_width)
            + &format!("recipe_box = {}\n", self.recipe_box)
            + &format!("alpha_capture_size = {}\n", self.alpha_capture_size)
            + &format!("panel_drag_scroll = {}\n", self.panel_drag_scroll.key())
            + &format!("pieces_box_height = {}\n", self.pieces_box_height)
            + &format!(
                "ui_tint = {}\nui_tint_intensity = {}\nui_brightness = {}\n",
                self.ui_tint_color.map_or("none".to_string(), |[r, g, b]| format!("{r}, {g}, {b}")),
                self.ui_tint_intensity,
                self.ui_brightness,
            )
            + &self.brush.as_ref().map_or(String::new(), |b| format!("brush = {}\n", b.to_code()))
            + &if self.brush_gravity.is_empty() {
                String::new()
            } else {
                format!(
                    "brush_gravity = {}\n",
                    self.brush_gravity
                        .iter()
                        .map(|(k, v)| format!("{}:{v}", brush_key(*k)))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }
            + &if self.brush_strengths.is_empty() {
                String::new()
            } else {
                format!(
                    "brush_strengths = {}\n",
                    self.brush_strengths
                        .iter()
                        .map(|(k, v)| format!("{}:{v}", brush_key(*k)))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }
            + &format!("restore_session = {}\nsession_active = {}\n", self.restore_session, self.session_active)
            + &format!("system_title_bar = {}\n", self.system_title_bar)
            + &format!(
                "theme_colors = {}\ntheme_controls = {}\ntheme_shadows = {}\n",
                self.theme_mix.colors.map_or("", |t| t.key()),
                self.theme_mix.controls.map_or("", |c| c.key()),
                self.theme_mix.shadows.map_or("", |c| c.key())
            )
            + &format!(
                "new_tab_material = {}\nnew_tab_matcap = {}\nnew_tab_custom_matcap = {}\n",
                self.new_tab_material.key(),
                matcap_key(self.new_tab_matcap),
                self.new_tab_custom_matcap.replace(['\n', '\r'], " ")
            )
            + &self
                .session_files
                .iter()
                .filter_map(|p| p.to_str())
                .filter(|p| !p.contains(['\n', '\r']))
                .map(|p| format!("session_file = {p}\n"))
                .collect::<String>()
            + &self
                .recent_files
                .iter()
                .filter_map(|p| p.to_str())
                .filter(|p| !p.contains(['\n', '\r']))
                .map(|p| format!("recent = {p}\n"))
                .collect::<String>()
    }

    /// Parse; anything missing, unknown or invalid keeps its default.
    pub fn from_text(text: &str) -> Settings {
        let mut s = Settings::default();
        let mut workspace_dock_version = 1;
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            match k {
                "layout" => {
                    // Older settings files used "zbrush_classic" for the workstation layout.
                    let v = if v == "zbrush_classic" { "workstation" } else { v };
                    if let Some(l) = UiLayout::ALL.into_iter().find(|l| l.key() == v) {
                        s.layout = l;
                    }
                }
                "ui_scale" => {
                    if let Ok(x) = v.parse::<f32>()
                        && (0.75..=3.0).contains(&x)
                    {
                        s.ui_scale = x;
                    }
                }
                "high_contrast" => s.high_contrast = v.parse().unwrap_or(s.high_contrast),
                "bridge_listen" => s.bridge_listen = v.parse().unwrap_or(s.bridge_listen),
                "welcome_at_startup" => s.welcome_at_startup = v.parse().unwrap_or(s.welcome_at_startup),
                "discord_presence" => s.discord_presence = v.parse().unwrap_or(s.discord_presence),
                "autosave_minutes" => {
                    if let Ok(x) = v.parse::<f32>()
                        && (0.0..=30.0).contains(&x)
                    {
                        s.autosave_minutes = x;
                    }
                }
                "material" => {
                    let v = if v == "red_wax" { "crimson_clay" } else { v };
                    if let Some(m) = MatcapPreset::ALL.into_iter().find(|m| matcap_key(*m) == v) {
                        s.matcap = m;
                    }
                }
                "shelf" => s.shelf = ShelfPosition::from_key(v).unwrap_or(s.shelf),
                "panels" => s.panels = PanelSide::from_key(v).unwrap_or(s.panels),
                "quick_bar" => s.quick_bar = QuickBar::from_key(v).unwrap_or(s.quick_bar),
                "brush_order" => s.brush_order = parse_brush_order(v),
                "workspace" => {
                    if let Some(workspace) = crate::workspace::Workspace::from_label(v) {
                        s.workspace.selected = workspace;
                    }
                }
                "workspace_panels" => s.workspace.read_panel_flags(v),
                "workspace_docks" => s.workspace.read_placements(v),
                "workspace_custom_menus" => s.workspace.read_custom_menus(v),
                "workspace_custom_toolbar" => s.workspace.read_custom_toolbar(v),
                "workspace_profile" => s.workspace.read_profile(v),
                "workspace_addon_layout" => s.workspace.read_addon_layout(v),
                "workspace_dock_version" => workspace_dock_version = v.parse().unwrap_or(1),
                "brush_shelves" => s.brush_shelves = crate::brush_shelves::Shelves::from_text(v),
                "favorite_brushes" => s.favorite_brushes = parse_brush_subset(v),
                "favorite_preset" => {
                    if !v.is_empty() && !s.favorite_presets.iter().any(|n| n == v) {
                        s.favorite_presets.push(v.to_string());
                    }
                }
                "ambient_occlusion" => {
                    if let Ok(x) = v.parse::<f32>()
                        && (0.0..=1.0).contains(&x)
                    {
                        s.ambient_occlusion = x;
                    }
                }
                "cavity" => {
                    if let Ok(x) = v.parse::<f32>()
                        && (0.0..=1.0).contains(&x)
                    {
                        s.cavity = x;
                    }
                }
                "anti_aliasing" => s.anti_aliasing = v.parse().unwrap_or(s.anti_aliasing),
                "updates" => s.updates = UpdateMode::from_key(v).unwrap_or(s.updates),
                "update_channel" => {
                    s.update_channel = oxy_update::ReleaseChannel::from_key(v).unwrap_or(s.update_channel);
                }
                "flat_shading" => s.flat_shading = v.parse().unwrap_or(s.flat_shading),
                "backface_culling" => s.backface_culling = v.parse().unwrap_or(s.backface_culling),
                "hard_edge_angle" => {
                    if let Ok(x) = v.parse::<f32>()
                        && x.is_finite()
                        && (0.0..=180.0).contains(&x)
                    {
                        s.hard_edge_angle = x;
                    }
                }
                "show_vertex_color" => s.show_vertex_color = v.parse().unwrap_or(s.show_vertex_color),
                "inactive_look" => s.inactive_look = oxy_render::InactiveLook::from_key(v).unwrap_or(s.inactive_look),
                "xray_scope" => s.xray_scope = oxy_render::XrayScope::from_key(v).unwrap_or(s.xray_scope),
                "inactive_strength" => {
                    s.inactive_strength = v
                        .parse::<f32>()
                        .ok()
                        .filter(|x| x.is_finite())
                        .map_or(s.inactive_strength, |x| x.clamp(0.0, 1.0))
                }
                "inactive_color" => {
                    let c: Vec<f32> = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                    if let [r, g, b] = c[..]
                        && [r, g, b].iter().all(|x| x.is_finite())
                    {
                        s.inactive_color = [r, g, b].map(|x| x.clamp(0.0, 1.0));
                    }
                }
                "wireframe" => s.wireframe = v.parse().unwrap_or(s.wireframe),
                "primitive_preview_tint" => s.modeling_preview_tint = v.parse().unwrap_or(s.modeling_preview_tint),
                "wireframe_opacity" => {
                    if let Ok(x) = v.parse::<f32>()
                        && (0.0..=1.0).contains(&x)
                    {
                        s.wireframe_opacity = x;
                    }
                }
                "wireframe_color" => s.wireframe_color = parse_rgb(v).unwrap_or(s.wireframe_color),
                "stroke_from_empty" => s.stroke_from_empty = v.parse().unwrap_or(s.stroke_from_empty),
                "floor_grid" => s.floor_grid = v.parse().unwrap_or(s.floor_grid),
                "hold_to_curve" => s.hold_to_curve = v.parse().unwrap_or(s.hold_to_curve),
                "hold_to_curve_ask" => s.hold_to_curve_ask = v.parse().unwrap_or(s.hold_to_curve_ask),
                "lighting" => s.lighting = oxy_render::lighting::Lighting::from_line(v).unwrap_or(s.lighting),
                "curve_move_centred" => s.curve_move_centred = v.parse().unwrap_or(s.curve_move_centred),
                "dyntopo" => s.dyntopo = v.parse().unwrap_or(s.dyntopo),
                "dyntopo_detail" => {
                    s.dyntopo_detail =
                        v.parse::<f32>().ok().filter(|d| d.is_finite()).map_or(s.dyntopo_detail, |d| d.clamp(0.0, 1.0))
                }
                "surface_cursor" => s.surface_cursor = v.parse().unwrap_or(s.surface_cursor),
                "hide_cursor_during_stroke" => {
                    s.hide_cursor_during_stroke = v.parse().unwrap_or(s.hide_cursor_during_stroke)
                }
                "agent_mcp" => s.agent_mcp = v.parse().unwrap_or(s.agent_mcp),
                "split_view" => {
                    if crate::split_view::SplitLayout::parse(v).is_some() {
                        s.split_view = v.trim().to_ascii_lowercase();
                    }
                }
                "split_ratio" => {
                    if let Ok(x) = v.parse::<f32>()
                        && x.is_finite()
                    {
                        s.split_ratio = x.clamp(0.15, 0.85);
                    }
                }
                "custom_matcap" => s.custom_matcap = v.to_owned(),
                "background_style" => s.background_style = BackgroundStyle::from_key(v).unwrap_or(s.background_style),
                "background" => s.background = parse_rgb(v).unwrap_or(s.background),
                "background_center" => s.background_center = parse_rgb(v).unwrap_or(s.background_center),
                "focal_mm" => {
                    if let Ok(x) = v.parse::<f32>()
                        && (oxy_render::FOCAL_MM_MIN..=oxy_render::FOCAL_MM_MAX).contains(&x)
                    {
                        s.focal_mm = oxy_render::quantize_focal_mm(x);
                    }
                }
                "recent" if !v.is_empty() && s.recent_files.len() < MAX_RECENT => {
                    let p = PathBuf::from(v);
                    if !s.recent_files.contains(&p) {
                        s.recent_files.push(p);
                    }
                }
                "restore_session" => s.restore_session = v.parse().unwrap_or(s.restore_session),
                "system_title_bar" => s.system_title_bar = v.parse().unwrap_or(s.system_title_bar),
                "new_tab_material" => s.new_tab_material = NewTabMaterial::from_key(v).unwrap_or(s.new_tab_material),
                "new_tab_matcap" => {
                    if let Some(m) = MatcapPreset::ALL.into_iter().find(|m| matcap_key(*m) == v) {
                        s.new_tab_matcap = m;
                    }
                }
                "new_tab_custom_matcap" => s.new_tab_custom_matcap = v.to_owned(),
                "session_active" => {
                    if let Ok(n) = v.parse::<usize>() {
                        s.session_active = n;
                    }
                }
                "session_file" if !v.is_empty() && s.session_files.len() < MAX_SESSION_FILES => {
                    let p = PathBuf::from(v);
                    if !s.session_files.contains(&p) {
                        s.session_files.push(p);
                    }
                }
                "update_last_check" => s.update_last_check = v.parse().unwrap_or(0),
                "pressure_gamma" => {
                    s.pressure_gamma = v.parse().ok().filter(|x| (0.2..=5.0).contains(x)).unwrap_or(s.pressure_gamma)
                }
                "pressure_min" => {
                    s.pressure_min = v.parse().ok().filter(|x| (0.0..=0.5).contains(x)).unwrap_or(s.pressure_min)
                }
                "pressure_shape" | "pressure_shape_size" => {
                    if let Some(shape) = oxy_sculpt::preset::parse_pressure_shape(v) {
                        if k == "pressure_shape" {
                            s.pressure_shape = shape;
                        } else {
                            s.pressure_shape_size = shape;
                        }
                    }
                }
                "pressure_full" => {
                    s.pressure_full = v.parse().ok().filter(|x| (0.3..=1.0).contains(x)).unwrap_or(s.pressure_full)
                }
                "update_skip" if v.is_empty() || oxy_update::Version::parse(v).is_some() => {
                    s.update_skip = v.to_owned();
                }
                "update_beta_skip" if v.is_empty() || oxy_update::Version::parse(v).is_some() => {
                    s.update_beta_skip = v.to_owned();
                }
                "theme_colors" => s.theme_mix.colors = ThemePreset::from_key(v),
                "theme_controls" => s.theme_mix.controls = ControlStyle::ALL.into_iter().find(|c| c.key() == v),
                "theme_shadows" => s.theme_mix.shadows = ShadowStyle::ALL.into_iter().find(|c| c.key() == v),
                "theme" => {
                    let v = if v == "zbrush_classic" { "matte" } else { v };
                    if let Some(t) = ThemePreset::from_key(v) {
                        s.theme = t;
                        if t == ThemePreset::HighContrast {
                            s.high_contrast = true;
                        }
                    }
                }
                "accent" => {
                    let v = if v == "zbrush_orange" { "tangerine" } else { v };
                    if let Some(a) = AccentPreset::from_key(v) {
                        s.accent = a;
                    }
                }
                "custom_accent" => {
                    if let Some(c) = parse_u8_rgb(v) {
                        s.custom_accent = c;
                    }
                }
                "button_color" => s.button_color = parse_u8_rgb(v),
                "ui_tint" => {
                    s.ui_tint_color = if v == "none" || v.is_empty() { None } else { parse_u8_rgb(v) };
                }
                "ui_tint_intensity" => {
                    if let Ok(x) = v.parse::<f32>()
                        && (0.0..=1.0).contains(&x)
                    {
                        s.ui_tint_intensity = x;
                    }
                }
                "ui_brightness" => {
                    if let Ok(x) = v.parse::<f32>()
                        && (-1.0..=1.0).contains(&x)
                    {
                        s.ui_brightness = x;
                    }
                }
                "brush_icon_color" => {
                    if let Some(c) = BrushIconColor::from_key(v) {
                        s.brush_icon_color = c;
                    }
                }
                "brush_icon_custom" => {
                    if let Some(c) = parse_u8_rgb(v) {
                        s.brush_icon_custom = c;
                    }
                }
                "slider_size" => {
                    if let Some(c) = SliderSize::from_key(v) {
                        s.slider_size = c;
                    }
                }
                "corner_style" => {
                    if let Some(c) = CornerStyle::from_key(v) {
                        s.corner_style = c;
                    }
                }
                "max_triangles" => {
                    if let Ok(n) = v.parse::<usize>() {
                        s.max_triangles = n;
                    }
                }
                "extract_thickness" => {
                    if let Ok(x) = v.parse::<f32>()
                        && (0.0..=1.0).contains(&x)
                    {
                        s.extract_thickness = x;
                    }
                }
                "extract_smooth" => {
                    if let Ok(n) = v.parse::<usize>()
                        && n <= 10
                    {
                        s.extract_smooth = n;
                    }
                }
                "remember_brushes" => s.remember_brushes = v.parse().unwrap_or(s.remember_brushes),
                "settings_per_brush" => s.settings_per_brush = v.parse().unwrap_or(s.settings_per_brush),
                "size_per_brush" => s.size_per_brush = v.parse().unwrap_or(s.size_per_brush),
                "lighter_inactive" => s.lighter_inactive = v.parse().unwrap_or(s.lighter_inactive),
                "progressive_viewport" => s.progressive_viewport = v.parse().unwrap_or(s.progressive_viewport),
                // A triangle budget for lighter pieces (4.0.0-beta.23.2 and
                // .3); they now go to their lowest level (#451).
                "lighter_budget" => {}
                "brush_look" => {
                    if let Ok(l) = oxy_sculpt::BrushPreset::from_code(v)
                        && !s.brush_looks.iter().any(|x| x.kind == l.kind)
                    {
                        s.brush_looks.push(l);
                    }
                }
                "undo_per_piece" => s.undo_per_piece = v.parse().unwrap_or(s.undo_per_piece),
                "gizmo_done_reverts" => s.gizmo_done_reverts = v.parse().unwrap_or(s.gizmo_done_reverts),
                "gizmo_pivot_follows" => s.gizmo_pivot_follows = v.parse().unwrap_or(s.gizmo_pivot_follows),
                "orbit_around" => s.orbit_around = OrbitAround::from_key(v).unwrap_or(s.orbit_around),
                "units" => s.units = Units::from_key(v).unwrap_or(s.units),
                "scene_unit_mm" => {
                    if let Ok(x) = v.parse::<f32>()
                        && x.is_finite()
                        && x > 0.0
                    {
                        s.scene_unit_mm = x.clamp(0.001, 100_000.0);
                    }
                }
                // Written by builds between 4.0.0-beta.10 and the Cursor choice.
                "orbit_around_stroke" => {
                    if v == "false" {
                        s.orbit_around = OrbitAround::Centre;
                    }
                }
                "subdivision" => s.subdivision_quads = v != "triangles",
                "subdivision_smooth" => s.subdivision_smooth = v.parse().unwrap_or(s.subdivision_smooth),
                "radius_on_model" => s.radius_on_model = v.parse().unwrap_or(s.radius_on_model),
                "living_strokes" => s.living_strokes = v.parse().unwrap_or(s.living_strokes),
                "living_save" => s.living_save = v.parse().unwrap_or(s.living_save),
                "gltf_compression" => {
                    s.gltf_compression = oxy_io::GltfCompression::from_key(v).unwrap_or(s.gltf_compression)
                }
                "living_budget_mb" => {
                    s.living_budget_mb = v.parse::<u32>().map(|m| m.clamp(16, 8192)).unwrap_or(s.living_budget_mb)
                }
                "brush_radius_world" => {
                    s.brush_radius_world =
                        v.parse::<f32>().ok().filter(|r| r.is_finite() && *r >= 0.0).unwrap_or(s.brush_radius_world)
                }
                "window" => s.window = WindowGeometry::parse(v).or(s.window),
                "brush_names" => s.show_brush_names = v.parse().unwrap_or(s.show_brush_names),
                "narrow_shelf" => s.narrow_shelf = v.parse().unwrap_or(s.narrow_shelf),
                "settings_panel" => s.settings_panel = v.parse().unwrap_or(s.settings_panel),
                "dock_left" | "dock_right" => {
                    let side = if k == "dock_left" { PanelSide::Left } else { PanelSide::Right };
                    for menu in crate::menu_dock::DockMenu::ALL {
                        if v.split(',').any(|name| name.trim() == menu.label()) {
                            s.menu_docks[menu as usize] = Some(side);
                        }
                    }
                }
                "inspector_width" => {
                    if let Ok(x) = v.parse::<f32>()
                        && (0.0..=800.0).contains(&x)
                    {
                        s.inspector_width = x;
                    }
                }
                "recipe_box" => s.recipe_box = v.parse().unwrap_or(s.recipe_box),
                "panel_drag_scroll" => {
                    s.panel_drag_scroll = PanelDragScroll::from_key(v).unwrap_or(s.panel_drag_scroll)
                }
                "pieces_box_height" => {
                    s.pieces_box_height = v
                        .parse::<f32>()
                        .ok()
                        .filter(|h| h.is_finite())
                        .map_or(s.pieces_box_height, |h| h.clamp(100.0, 800.0))
                }
                "alpha_capture_size" => {
                    s.alpha_capture_size = v
                        .parse()
                        .ok()
                        .filter(|n| crate::editor::CAPTURE_SIZES.contains(n))
                        .unwrap_or(s.alpha_capture_size)
                }
                "plugin_param" => {
                    // `<plugin folder>/<param id>: v[, v, v]`; bad lines are skipped.
                    if let Some((key, vals)) = v.rsplit_once(':') {
                        let vals: Option<Vec<f32>> =
                            vals.split(',').map(|x| x.trim().parse::<f32>().ok().filter(|f| f.is_finite())).collect();
                        if let Some(vals) = vals.filter(|v| v.len() == 1 || v.len() == 3)
                            && key.contains('/')
                        {
                            s.plugin_params.insert(key.trim().to_owned(), vals);
                        }
                    }
                }
                "brush" => s.brush = oxy_sculpt::BrushPreset::from_code(v).ok(),
                "brush_strengths" => s.brush_strengths = parse_brush_values(v, 0.0..=4.0),
                "brush_gravity" => s.brush_gravity = parse_brush_values(v, 0.0..=1.0),
                "boolean_blend" => {
                    if let Ok(x) = v.parse::<f32>()
                        && (0.0..=MAX_BOOLEAN_BLEND).contains(&x)
                    {
                        s.boolean_blend = x;
                    }
                }
                "remesh_engine" => {
                    s.remesh_engine = match v {
                        "regular_grid" => oxy_topo::RemeshEngine::RegularGrid,
                        _ => oxy_topo::RemeshEngine::Vdb,
                    };
                }
                _ => {}
            }
        }
        if workspace_dock_version < 2 {
            s.workspace.upgrade_inspector_docks();
        }
        s
    }

    /// Load from `path`. Returns None if there is no file yet (first start).
    pub fn load(path: &Path) -> Option<Settings> {
        let text = std::fs::read_to_string(path).ok()?;
        Some(Settings::from_text(&text))
    }

    /// Write atomically: a temp file next to the target, then rename.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("txt.tmp");
        std::fs::write(&tmp, self.to_text())?;
        std::fs::rename(&tmp, path)
    }
}

/// Whether to show the welcome window at startup: on the very first start,
/// then only if the user asked for it; never when a file was opened or in
/// the demo. Automated screenshot runs (which use no settings file) show it
/// so the docs can capture it.
pub fn show_welcome(
    first_start: bool,
    welcome_at_startup: bool,
    no_settings_file: bool,
    opening_something: bool,
) -> bool {
    (first_start || welcome_at_startup || no_settings_file) && !opening_something
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_listening_defaults_on_and_remembers_the_opt_out() {
        assert!(Settings::from_text("welcome_at_startup = false").bridge_listen);
        let off = Settings::from_text("bridge_listen = false");
        assert!(!Settings::from_text(&off.to_text()).bridge_listen);
    }

    #[test]
    fn studio_theme_is_saved_and_graphite_stays_the_default() {
        assert_eq!(Settings::default().theme, ThemePreset::Graphite);
        let s = Settings { theme: ThemePreset::Studio, ..Settings::default() };
        assert!(s.to_text().contains("theme = studio"));
        assert_eq!(Settings::from_text(&s.to_text()).theme, ThemePreset::Studio);
    }

    #[test]
    fn brush_names_are_shown_unless_turned_off() {
        assert!(Settings::default().show_brush_names);
        assert!(Settings::from_text("ui_scale = 1\n").show_brush_names, "older files keep the names");
        let off = Settings { show_brush_names: false, ..Settings::default() };
        assert!(off.to_text().contains("brush_names = false"));
        assert!(!Settings::from_text(&off.to_text()).show_brush_names);
        // The narrow (one-column) shelf is off unless chosen.
        assert!(!Settings::default().narrow_shelf);
        let narrow = Settings { narrow_shelf: true, ..Settings::default() };
        assert!(Settings::from_text(&narrow.to_text()).narrow_shelf);
        // The settings panel shows unless hidden, and stays hidden (#260).
        assert!(Settings::default().settings_panel);
        let hidden = Settings { settings_panel: false, ..Settings::default() };
        assert!(!Settings::from_text(&hidden.to_text()).settings_panel);
        assert_eq!(Settings::default().alpha_capture_size, 1024);
        let big = Settings { alpha_capture_size: 4096, ..Settings::default() };
        assert_eq!(Settings::from_text(&big.to_text()).alpha_capture_size, 4096);
        assert_eq!(Settings::from_text("alpha_capture_size = 300\n").alpha_capture_size, 1024, "only offered sizes");
    }
    #[test]
    fn window_geometry_is_read_back_and_kept_on_screen() {
        let t = "window = 1300, 850, false, 100, 200\n";
        let w = Settings::from_text(t).window.unwrap();
        assert_eq!(w, WindowGeometry { width: 1300.0, height: 850.0, position: Some((100, 200)), maximized: false });
        // Wayland gives no position; tiny or huge sizes are clamped; junk is ignored.
        let w = Settings::from_text("window = 10, 99999, true\n").window.unwrap();
        assert_eq!((w.width, w.height, w.position, w.maximized), (640.0, 16384.0, None, true));
        assert!(Settings::from_text("window = big, 3, x\n").window.is_none());
        assert!(Settings::from_text("ui_scale = 1\n").window.is_none(), "older files: no saved window");
        // On screen: two monitors side by side, the left one at negative x.
        let monitors = [((0, 0), (2560, 1440)), ((-1920, 200), (1920, 1080))];
        let visible = |p, s| WindowGeometry::top_is_visible(p, s, &monitors);
        assert!(visible((100, 100), (1440, 900)));
        assert!(visible((-1800, 300), (1000, 700)), "on the left monitor");
        assert!(!visible((-1800, 0), (1000, 700)), "above the left monitor, beside the right one: title hidden");
        assert!(!visible((5000, 100), (1440, 900)), "on a monitor that's gone");
        assert!(!visible((2500, 100), (1440, 900)), "only a sliver left on screen");
        assert!(!visible((100, 1430), (1440, 900)), "title bar below the bottom edge");
    }
    #[test]
    fn renamed_options_still_load_from_older_files() {
        let old = "layout = zbrush_classic\ntheme = zbrush_classic\naccent = zbrush_orange\nmaterial = red_wax\n\
                   brush_order = clip_curve, slice_curve, trim_curve\n";
        let s = Settings::from_text(old);
        assert_eq!(s.layout, UiLayout::Workstation);
        assert_eq!(s.theme, ThemePreset::Matte);
        assert_eq!(s.accent, AccentPreset::Tangerine);
        assert_eq!(s.matcap, MatcapPreset::CrimsonClay);
        assert_eq!(&s.brush_order[..3], &[BrushKind::PlaneClip, BrushKind::LineSplit, BrushKind::CutAway]);
        // New files use the new names.
        let text = s.to_text();
        assert!(!text.contains("zbrush") && text.contains("workstation") && text.contains("plane_clip"));
        assert_eq!(oxy_sculpt::preset::kind_from_key("trim_curve"), Some(BrushKind::CutAway));
    }

    #[test]
    fn backface_culling_defaults_off_and_round_trips() {
        assert!(!Settings::from_text("").backface_culling);
        let enabled = Settings::from_text("backface_culling = true");
        assert!(enabled.backface_culling);
        assert!(Settings::from_text(&enabled.to_text()).backface_culling);
    }

    #[test]
    fn hard_edge_angle_defaults_to_40_and_is_remembered() {
        assert_eq!(Settings::default().hard_edge_angle, DEFAULT_SPLIT_ANGLE_DEG);
        let off = Settings::from_text("hard_edge_angle = 180\n");
        assert_eq!(off.hard_edge_angle, 180.0);
        assert_eq!(Settings::from_text(&off.to_text()).hard_edge_angle, 180.0);
        let gentle = Settings::from_text("hard_edge_angle = 55.5\n");
        assert_eq!(gentle.hard_edge_angle, 55.5);
        // Out of range, or not a number, keeps the default.
        let bad = Settings::from_text("hard_edge_angle = 200\nhard_edge_angle = off\nhard_edge_angle = -1\n");
        assert_eq!(bad.hard_edge_angle, DEFAULT_SPLIT_ANGLE_DEG);
    }

    #[test]
    fn floor_grid_is_on_by_default_and_remembered() {
        assert!(Settings::default().floor_grid);
        let off = Settings::from_text("floor_grid = false\n");
        assert!(!off.floor_grid);
        assert!(!Settings::from_text(&off.to_text()).floor_grid);
    }

    #[test]
    fn xray_scope_defaults_to_inactive_and_is_remembered() {
        assert_eq!(Settings::default().xray_scope, oxy_render::XrayScope::Inactive);
        let all = Settings::from_text("xray_scope = all\n");
        assert_eq!(all.xray_scope, oxy_render::XrayScope::AllVisible);
        assert_eq!(Settings::from_text(&all.to_text()).xray_scope, oxy_render::XrayScope::AllVisible);
        let active = Settings::from_text("xray_scope = active\n");
        assert_eq!(active.xray_scope, oxy_render::XrayScope::Active);
        let bad = Settings::from_text("xray_scope = nope\n");
        assert_eq!(bad.xray_scope, oxy_render::XrayScope::Inactive);
    }

    #[test]
    fn pen_pressure_settings_are_remembered_and_validated() {
        let s = Settings::from_text("pressure_gamma = 1.6\npressure_min = 0.1\npressure_full = 0.8\n");
        assert_eq!((s.pressure_gamma, s.pressure_min, s.pressure_full), (1.6, 0.1, 0.8));
        let back = Settings::from_text(&s.to_text());
        assert_eq!((back.pressure_gamma, back.pressure_min, back.pressure_full), (1.6, 0.1, 0.8));
        // Nonsense keeps the defaults (a straight line).
        let bad = Settings::from_text("pressure_gamma = 40\npressure_min = -1\npressure_full = 0.01\n");
        assert_eq!((bad.pressure_gamma, bad.pressure_min, bad.pressure_full), (1.0, 0.0, 1.0));
    }

    #[test]
    fn midnight_theme_and_pill_corners_are_remembered() {
        let s = Settings::from_text("theme = midnight\ncorner_style = pill\nslider_size = thick\n");
        assert_eq!(s.slider_size, SliderSize::Thick);
        assert_eq!(Settings::from_text(&s.to_text()).slider_size, SliderSize::Thick);
        assert_eq!(Settings::default().slider_size, SliderSize::Normal);
        // Button and brush icon colors round-trip; "theme" means no custom color.
        let mut c = Settings::default();
        assert_eq!(Settings::from_text(&c.to_text()).button_color, None);
        c.button_color = Some([10, 20, 30]);
        c.brush_icon_color = BrushIconColor::Custom;
        c.brush_icon_custom = [40, 50, 60];
        let back = Settings::from_text(&c.to_text());
        assert_eq!(back.button_color, Some([10, 20, 30]));
        assert_eq!((back.brush_icon_color, back.brush_icon_custom), (BrushIconColor::Custom, [40, 50, 60]));
        assert_eq!(Settings::from_text("button_color = theme\n").button_color, None);
        assert_eq!(s.theme, ThemePreset::Midnight);
        assert_eq!(s.corner_style, CornerStyle::Pill);
        let back = Settings::from_text(&s.to_text());
        assert_eq!((back.theme, back.corner_style), (ThemePreset::Midnight, CornerStyle::Pill));
        // Pill: round-ended widgets, but windows and menus keep a sensible radius.
        assert!(CornerStyle::Pill.radius_pt() >= 255.0);
        assert_eq!(CornerStyle::Pill.window_radius_pt(), 20.0);
        assert_eq!(CornerStyle::Soft.window_radius_pt(), 15.0);
    }

    #[test]
    fn welcome_shows_once_unless_asked_for() {
        assert!(show_welcome(true, false, false, false), "first start");
        assert!(!show_welcome(false, false, false, false), "later starts skip it");
        assert!(show_welcome(false, true, false, false), "unless 'Show at startup' is on");
        assert!(!show_welcome(true, true, false, true), "never when opening a file or the demo");
        assert!(show_welcome(false, false, true, false), "automated screenshots");
    }

    #[test]
    fn roundtrip_and_tolerant_parsing() {
        let s = Settings {
            workspace: Default::default(),
            layout: UiLayout::Touch,
            ui_scale: 1.5,
            high_contrast: true,
            welcome_at_startup: true,
            bridge_listen: false,
            discord_presence: true,
            autosave_minutes: 5.0,
            matcap: MatcapPreset::Jade,
            shelf: ShelfPosition::Bottom,
            panels: PanelSide::Left,
            menu_docks: [Some(PanelSide::Right), None, None, None, None, Some(PanelSide::Left), None],
            quick_bar: QuickBar::ViewportBottom,
            brush_order: BrushKind::ALL.into_iter().rev().collect(),
            favorite_brushes: vec![BrushKind::Clay, BrushKind::Draw],
            favorite_presets: vec!["Soft clay".into(), "Deep cracks".into()],
            brush_shelves: Default::default(),
            ambient_occlusion: 0.25,
            anti_aliasing: true,
            cavity: 0.0,
            updates: UpdateMode::Notify,
            update_channel: oxy_update::ReleaseChannel::Beta,
            update_last_check: 1_800_000_000,
            update_skip: "0.4.0".into(),
            update_beta_skip: "0.4.0-beta.1".into(),
            flat_shading: true,
            backface_culling: true,
            hard_edge_angle: 75.0,
            show_vertex_color: false,
            inactive_look: oxy_render::InactiveLook::Darken,
            inactive_strength: 0.5,
            inactive_color: [0.1, 0.2, 0.3],
            xray_scope: oxy_render::XrayScope::AllVisible,
            wireframe: true,
            modeling_preview_tint: false,
            wireframe_opacity: 0.85,
            wireframe_color: [0.15, 0.2, 0.25],
            stroke_from_empty: true,
            hold_to_curve: false,
            hold_to_curve_ask: true,
            lighting: oxy_render::lighting::Lighting { enabled: true, exposure: 0.5, ..Default::default() },
            curve_move_centred: false,
            dyntopo: true,
            dyntopo_detail: 0.25,
            pressure_gamma: 1.6,
            pressure_min: 0.1,
            pressure_full: 0.8,
            pressure_shape: [0.4, 0.1, 0.6, 0.9],
            pressure_shape_size: [0.2, 0.3, 0.7, 0.8],
            surface_cursor: true,
            floor_grid: false,
            hide_cursor_during_stroke: false,
            agent_mcp: false,
            split_view: "off".into(),
            split_ratio: 0.5,
            custom_matcap: "Crimson Wax".into(),
            background_style: BackgroundStyle::Flat,
            background: [0.2, 0.25, 0.3],
            background_center: [0.4, 0.45, 0.5],
            focal_mm: 85.0,
            recent_files: vec![PathBuf::from("/work/head = v2.oxb"), PathBuf::from("C:\\Sculpts\\Dragon.obj")],
            theme: ThemePreset::Slate,
            accent: AccentPreset::Cyan,
            custom_accent: [0x38, 0xBD, 0xF8],
            corner_style: CornerStyle::Soft,
            slider_size: SliderSize::Thick,
            button_color: Some([1, 2, 3]),
            ui_tint_color: Some([30, 60, 90]),
            ui_tint_intensity: 0.4,
            ui_brightness: -0.1,
            brush_icon_color: BrushIconColor::Accent,
            brush_icon_custom: [4, 5, 6],
            max_triangles: 48_000_000,
            extract_thickness: 0.035,
            extract_smooth: 3,
            remesh_engine: oxy_topo::RemeshEngine::Vdb,
            boolean_blend: 0.5,
            brush: Some(oxy_sculpt::BrushPreset {
                radius_pt: 72.5,
                ..oxy_sculpt::BrushPreset::new("Last brush", BrushKind::ClayStrips)
            }),
            brush_strengths: vec![(BrushKind::Draw, 0.25), (BrushKind::ClayStrips, 0.75)],
            brush_gravity: vec![(BrushKind::Clay, 0.5)],
            remember_brushes: false,
            lighter_inactive: true,
            progressive_viewport: true,
            settings_per_brush: false,
            size_per_brush: true,
            brush_looks: vec![oxy_sculpt::BrushPreset::new("Clay", BrushKind::Clay)],
            undo_per_piece: false,
            gizmo_done_reverts: true,
            gizmo_pivot_follows: false,
            orbit_around: OrbitAround::LastStroke,
            units: Units::Imperial,
            scene_unit_mm: 25.4,
            subdivision_quads: false,
            subdivision_smooth: false,
            radius_on_model: true,
            brush_radius_world: 0.125,
            living_strokes: true,
            living_save: false,
            living_budget_mb: 512,
            gltf_compression: oxy_io::GltfCompression::Meshopt,
            plugin_params: [
                ("displace/amount".to_string(), vec![2.5]),
                ("tint/color".to_string(), vec![0.25, 0.5, 1.0]),
            ]
            .into_iter()
            .collect(),
            window: Some(WindowGeometry { width: 1200.5, height: 800.0, position: Some((-1920, 40)), maximized: true }),
            show_brush_names: false,
            narrow_shelf: true,
            settings_panel: false,
            inspector_width: 312.0,
            recipe_box: false,
            alpha_capture_size: 2048,
            panel_drag_scroll: crate::settings::PanelDragScroll::Always,
            pieces_box_height: 280.0,
            restore_session: false,
            session_files: vec![PathBuf::from("/work/tab1.oxb"), PathBuf::from("/work/tab2.oxb")],
            session_active: 1,
            new_tab_material: NewTabMaterial::Chosen,
            new_tab_matcap: MatcapPreset::Jade,
            new_tab_custom_matcap: "Crimson Wax".into(),
            theme_mix: ThemeMix {
                colors: Some(ThemePreset::Graphite),
                controls: None,
                shadows: Some(ShadowStyle::Studio),
            },
            system_title_bar: true,
        };
        assert_eq!(Settings::from_text(&s.to_text()), s);
        assert!(!Settings::default().system_title_bar, "OxyBrush's own title bar by default");
        // Duplicate session entries are dropped and capped at MAX_SESSION_FILES.
        let many_sessions: String = (0..80).map(|i| format!("session_file = /s{}.oxb\n", i % 70)).collect();
        assert_eq!(Settings::from_text(&many_sessions).session_files.len(), MAX_SESSION_FILES);
        assert!(Settings::default().restore_session);
        assert_eq!(Settings::default().new_tab_material, NewTabMaterial::Current, "new tabs keep the current material");
        // Duplicate recent entries are dropped and the list is capped.
        let many: String = (0..20).map(|i| format!("recent = /f{}.oxb\n", i % 15)).collect();
        assert_eq!(Settings::from_text(&many).recent_files.len(), MAX_RECENT);
        // Unknown keys, junk lines and out-of-range values fall back to defaults.
        let t = "layout = sideways\nui_scale = 99\nfuture_option = 3\nnot a setting\nhigh_contrast=true\n";
        let p = Settings::from_text(t);
        assert_eq!(p.layout, UiLayout::Standard);
        assert_eq!(p.ui_scale, 1.0);
        assert!(p.high_contrast);
        assert_eq!(Settings::from_text(""), Settings::default());
        // A bad color or style keeps the default backdrop (the one screenshots use).
        let bad = Settings::from_text(
            "background_style = stripes\nbackground = 2, 0, 0\nbackground_center = no\nbackground = 0.5, 0.5\n",
        );
        assert_eq!(bad.background_style, BackgroundStyle::Gradient);
        assert_eq!(bad.background, Settings::default().background);
        assert_eq!(bad.background_center, Settings::default().background_center);
        // The built-in gradient and the default lens survive a save.
        let defaults = Settings::default();
        let saved = Settings::from_text(&defaults.to_text());
        assert_eq!(saved.background, defaults.background);
        assert_eq!(saved.background_center, defaults.background_center);
        assert_eq!(saved.focal_mm, defaults.focal_mm);
        assert!((oxy_render::fov_y_from_focal_mm(defaults.focal_mm) - oxy_render::DEFAULT_FOV_Y).abs() < 1e-6);
        let ignored = Settings::from_text("focal_mm = 3\nfocal_mm = wide\nfocal_mm = 200.1\n");
        assert_eq!(ignored.focal_mm, defaults.focal_mm);
        assert!((Settings::from_text("focal_mm = 18\n").focal_mm - 18.0).abs() < 1e-6);
        assert!((Settings::from_text("focal_mm = 200\n").focal_mm - 200.0).abs() < 1e-4);
        assert_eq!(Settings::from_text("autosave_minutes = 0\n").autosave_minutes, 0.0);
        assert_eq!(Settings::from_text("autosave_minutes = -1\n").autosave_minutes, defaults.autosave_minutes);
        assert_eq!(Settings::from_text("autosave_minutes = 31\n").autosave_minutes, defaults.autosave_minutes);
    }

    #[test]
    fn discord_presence_is_off_for_existing_preferences() {
        assert!(!Settings::from_text("welcome_at_startup = true\n").discord_presence);
        let enabled = Settings::from_text("discord_presence = true\n");
        assert!(Settings::from_text(&enabled.to_text()).discord_presence);
    }

    #[test]
    fn brush_order_is_tolerant() {
        let o = parse_brush_order("mask, draw, mask, made_up_brush");
        assert_eq!(o.len(), BrushKind::ALL.len());
        assert_eq!(&o[..2], &[BrushKind::Mask, BrushKind::Draw]);
        // The rest follow in default order.
        assert_eq!(o[2], BrushKind::Clay);
        assert_eq!(parse_brush_order(""), BrushKind::ALL.to_vec());
    }

    #[test]
    fn saves_atomically_and_loads() {
        let dir = std::env::temp_dir().join(format!("oxy-settings-{}", std::process::id()));
        let path = dir.join("nested").join("settings.txt");
        assert_eq!(Settings::load(&path), None, "no file yet means first start");
        let s = Settings { layout: UiLayout::Compact, ..Default::default() };
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path), Some(s));
        let s2 = Settings { layout: UiLayout::Workstation, ..Default::default() };
        s2.save(&path).unwrap();
        assert_eq!(Settings::load(&path), Some(s2));
        assert!(!path.with_extension("txt.tmp").exists());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn focus_layout_and_inspector_width_round_trip() {
        assert_eq!(UiLayout::Focus.key(), "focus");
        assert!(UiLayout::ALL.contains(&UiLayout::Focus));
        let s = Settings { layout: UiLayout::Focus, inspector_width: 301.0, ..Default::default() };
        let back = Settings::from_text(&s.to_text());
        assert_eq!(back.layout, UiLayout::Focus);
        assert!((back.inspector_width - 301.0).abs() < 1e-3);
        assert_eq!(Settings::from_text("inspector_width = 900\n").inspector_width, 0.0);
    }
}
