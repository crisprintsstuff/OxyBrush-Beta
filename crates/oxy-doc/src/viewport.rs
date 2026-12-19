//! The working viewport saved with a project.

use glam::Vec3;

/// Position of the two viewport panes, when split view is enabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SplitLayout {
    #[default]
    Off,
    LeftRight,
    TopBottom,
}

impl SplitLayout {
    pub const ALL: [Self; 3] = [Self::Off, Self::LeftRight, Self::TopBottom];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::LeftRight => "Left / right",
            Self::TopBottom => "Top / bottom",
        }
    }

    pub fn is_split(self) -> bool {
        self != Self::Off
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "single" => Some(Self::Off),
            "left_right" | "leftright" | "horizontal" | "lr" => Some(Self::LeftRight),
            "top_bottom" | "topbottom" | "vertical" | "tb" => Some(Self::TopBottom),
            _ => None,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::LeftRight => "left_right",
            Self::TopBottom => "top_bottom",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewportCamera {
    pub target: Vec3,
    pub distance: f32,
    pub yaw: f32,
    pub pitch: f32,
    pub roll: f32,
    pub fov_y: f32,
    pub orthographic: bool,
}

impl ViewportCamera {
    fn valid(self) -> bool {
        self.target.is_finite()
            && (0.001..=100_000.0).contains(&self.distance)
            && [self.yaw, self.pitch, self.roll].into_iter().all(f32::is_finite)
            && (0.001..=3.0).contains(&self.fov_y)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SavedViewport {
    /// In pane order, irrespective of which pane was active.
    pub cameras: [ViewportCamera; 2],
    pub split: SplitLayout,
    pub divider: f32,
    pub active_pane: u8,
}

impl SavedViewport {
    pub(crate) const BYTES: usize = 4 + 1 + 1 + 4 + 2 * (8 * 4 + 1);

    pub(crate) fn valid(self) -> bool {
        self.active_pane <= u8::from(self.split.is_split())
            && (0.15..=0.85).contains(&self.divider)
            && self.cameras.into_iter().all(ViewportCamera::valid)
    }
}

/// A viewport Matcap tint in sRGB and brightness as a percentage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatcapColor {
    pub tint: [u8; 3],
    pub brightness: u16,
}

impl MatcapColor {
    pub const MIN_BRIGHTNESS: u16 = 25;
    pub const MAX_BRIGHTNESS: u16 = 200;

    pub fn valid(self) -> bool {
        (Self::MIN_BRIGHTNESS..=Self::MAX_BRIGHTNESS).contains(&self.brightness)
    }
}

impl Default for MatcapColor {
    fn default() -> Self {
        Self { tint: [255; 3], brightness: 100 }
    }
}

/// Global viewport appearance. Piece materials are stored with each piece.
/// The light rig uses the same versioned text record as the application settings.
#[derive(Debug, Clone, PartialEq)]
pub struct SavedAppearance {
    pub matcap: String,
    pub custom_matcap: String,
    pub lights: String,
    pub background_style: String,
    pub inactive_look: String,
    pub xray_scope: String,
    pub background: [f64; 3],
    pub background_center: [f64; 3],
    pub wireframe_color: [f64; 3],
    pub inactive_color: [f32; 3],
    pub ambient_occlusion: f32,
    pub cavity: f32,
    pub shading_restore: [f32; 2],
    pub hard_edge_angle: f32,
    pub wireframe_opacity: f32,
    pub xray_opacity: f32,
    pub inactive_strength: f32,
    pub anti_aliasing: bool,
    pub flat_shading: bool,
    pub backface_culling: bool,
    pub wireframe: bool,
    pub xray: bool,
    pub floor_grid: bool,
    pub show_vertex_color: bool,
    pub show_mask: bool,
    pub show_groups: bool,
}

impl SavedAppearance {
    pub(crate) const MAX_BYTES: usize = 8192;
    pub(crate) const MAX_LIGHT_BYTES: usize = 4096;
    pub(crate) const MAX_KEY_BYTES: usize = 512;

    pub(crate) fn valid(&self) -> bool {
        self.lights.len() <= Self::MAX_LIGHT_BYTES
            && [&self.matcap, &self.custom_matcap, &self.background_style, &self.inactive_look, &self.xray_scope]
                .into_iter()
                .all(|key| key.len() <= Self::MAX_KEY_BYTES)
            && self
                .background
                .into_iter()
                .chain(self.background_center)
                .chain(self.wireframe_color)
                .all(|c| (0.0..=1.0).contains(&c))
            && self
                .inactive_color
                .into_iter()
                .chain(self.shading_restore)
                .chain([
                    self.ambient_occlusion,
                    self.cavity,
                    self.wireframe_opacity,
                    self.xray_opacity,
                    self.inactive_strength,
                ])
                .all(|c| (0.0..=1.0).contains(&c))
            && (0.0..=180.0).contains(&self.hard_edge_angle)
    }
}
