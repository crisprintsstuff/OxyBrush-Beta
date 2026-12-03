//! Per-piece metallic-roughness parameters for Presentation renders.

mod layers;
pub use layers::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderMaterial {
    /// sRGB base color. Presentation can multiply it by linearized vertex paint.
    pub base_color: [u8; 3],
    pub roughness: f32,
    pub metallic: f32,
    /// Radiance emitted in the base color, in studio light units.
    pub emission: f32,
    /// Use this piece's viewport glass settings when they are available.
    pub use_viewport_glass: bool,
}

impl RenderMaterial {
    pub const MIN_ROUGHNESS: f32 = 0.04;
    pub const MAX_EMISSION: f32 = 16.0;

    pub fn valid(self) -> bool {
        (Self::MIN_ROUGHNESS..=1.0).contains(&self.roughness)
            && (0.0..=1.0).contains(&self.metallic)
            && (0.0..=Self::MAX_EMISSION).contains(&self.emission)
    }
}

impl Default for RenderMaterial {
    fn default() -> Self {
        Self { base_color: [220; 3], roughness: 0.65, metallic: 0.0, emission: 0.0, use_viewport_glass: false }
    }
}

pub const MAX_RENDER_TEXTURE_SIDE: u32 = 2048;
/// Bounds the corner preview buffer and the triangle work of a paint dab.
pub const MAX_TEXTURE_PAINT_TRIANGLES: usize = 500_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderTexture {
    pub size: [u32; 2],
    /// RGB8 from the top row. The base color map uses sRGB and the
    /// metallic-roughness map keeps its channels linear.
    pub rgb: std::sync::Arc<[u8]>,
}

impl RenderTexture {
    pub fn byte_count([width, height]: [u32; 2]) -> Option<usize> {
        ((1..=MAX_RENDER_TEXTURE_SIDE).contains(&width) && (1..=MAX_RENDER_TEXTURE_SIDE).contains(&height))
            .then(|| width as usize * height as usize * 3)
    }

    pub fn valid(&self) -> bool {
        Self::byte_count(self.size) == Some(self.rgb.len())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct RenderTextures {
    pub base_color: Option<RenderTexture>,
    pub base_color_layers: Option<Box<BaseColorLayers>>,
    /// glTF channel convention: green roughness, blue metallic.
    pub metallic_roughness: Option<RenderTexture>,
}

impl RenderTextures {
    pub fn is_empty(&self) -> bool {
        self.base_color.is_none() && self.metallic_roughness.is_none()
    }
}
