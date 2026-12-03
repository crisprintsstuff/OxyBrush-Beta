//! Editable source data for a piece's flattened base color map.

use super::RenderTexture;
use std::sync::Arc;

pub const MAX_BASE_COLOR_LAYERS: usize = 8;
pub const MAX_BASE_COLOR_LAYER_BYTES: usize = 64 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BaseColorLayerSource {
    Paint(Arc<[u8]>),
    Fill([u8; 3]),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BaseColorLayer {
    pub visible: bool,
    /// Layer opacity in percent.
    pub opacity: u8,
    pub source: BaseColorLayerSource,
    /// The layer already incorporates the piece's vertex color.
    pub from_vertex_color: bool,
    /// One coverage byte per texel. An absent mask leaves the layer fully open.
    pub mask: Option<Arc<[u8]>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BaseColorLayers {
    pub size: [u32; 2],
    /// The imported or legacy map underneath the editable layers.
    pub base: Option<RenderTexture>,
    /// Bottom to top.
    pub layers: Vec<BaseColorLayer>,
    pub selected: usize,
}

impl BaseColorLayers {
    pub fn new(size: [u32; 2], base: Option<RenderTexture>) -> Self {
        Self { size, base, layers: Vec::new(), selected: 0 }
    }

    pub fn bytes(&self) -> usize {
        self.base.as_ref().map_or(0, |base| base.rgb.len())
            + self
                .layers
                .iter()
                .map(|layer| {
                    let source_bytes = match &layer.source {
                        BaseColorLayerSource::Paint(rgba) => rgba.len(),
                        BaseColorLayerSource::Fill(_) => 3,
                    };
                    source_bytes + layer.mask.as_ref().map_or(0, |mask| mask.len())
                })
                .sum::<usize>()
    }

    pub fn valid(&self) -> bool {
        let Some(bytes) = RenderTexture::byte_count(self.size) else { return false };
        !self.layers.is_empty()
            && self.layers.len() <= MAX_BASE_COLOR_LAYERS
            && self.selected < self.layers.len()
            && self.base.as_ref().is_none_or(|base| base.size == self.size && base.valid())
            && self.bytes() <= MAX_BASE_COLOR_LAYER_BYTES
            && self.layers.iter().all(|layer| {
                layer.opacity <= 100
                    && layer.mask.as_ref().is_none_or(|mask| mask.len() == bytes / 3)
                    && match &layer.source {
                        BaseColorLayerSource::Paint(rgba) => rgba.len() == bytes / 3 * 4,
                        BaseColorLayerSource::Fill(_) => !layer.from_vertex_color,
                    }
            })
    }

    pub fn add(&mut self, fill: Option<[u8; 3]>) -> bool {
        let Some(bytes) = RenderTexture::byte_count(self.size) else { return false };
        let added_bytes = fill.map_or(bytes / 3 * 4, |_| 3);
        if self.layers.len() >= MAX_BASE_COLOR_LAYERS || self.bytes() + added_bytes > MAX_BASE_COLOR_LAYER_BYTES {
            return false;
        }
        let source =
            fill.map_or_else(|| BaseColorLayerSource::Paint(vec![0; added_bytes].into()), BaseColorLayerSource::Fill);
        self.selected = self.layers.len();
        self.layers.push(BaseColorLayer { visible: true, opacity: 100, source, from_vertex_color: false, mask: None });
        true
    }

    pub fn has_vertex_color_bake(&self) -> bool {
        self.layers.iter().any(|layer| layer.from_vertex_color)
    }

    pub fn add_mask(&mut self) -> bool {
        let Some(bytes) = RenderTexture::byte_count(self.size) else { return false };
        if !self.layers.get(self.selected).is_some_and(|layer| layer.mask.is_none())
            || self.bytes() + bytes / 3 > MAX_BASE_COLOR_LAYER_BYTES
        {
            return false;
        }
        self.layers[self.selected].mask = Some(vec![255; bytes / 3].into());
        true
    }

    /// The preview and saved map use the same sRGB blending as direct texture paint.
    pub fn pixel(&self, index: usize) -> [u8; 3] {
        let mut dst = self.base.as_ref().map_or([255; 3], |base| base.rgb.as_chunks::<3>().0[index]).map(f32::from);
        for layer in &self.layers {
            if !layer.visible || layer.opacity == 0 {
                continue;
            }
            let (rgb, coverage) = match &layer.source {
                BaseColorLayerSource::Paint(rgba) => {
                    let [r, g, b, a] = rgba.as_chunks::<4>().0[index];
                    ([r, g, b], f32::from(a) / 255.0)
                }
                BaseColorLayerSource::Fill(rgb) => (*rgb, 1.0),
            };
            let mask = layer.mask.as_ref().map_or(255, |mask| mask[index]);
            let alpha = coverage * f32::from(layer.opacity) / 100.0 * (f32::from(mask) / 255.0);
            for (dst, src) in dst.iter_mut().zip(rgb) {
                *dst += (f32::from(src) - *dst) * alpha;
            }
        }
        dst.map(|c| c.round() as u8)
    }

    pub fn composite(&self) -> RenderTexture {
        let count = self.size[0] as usize * self.size[1] as usize;
        let mut rgb = Vec::with_capacity(count * 3);
        for index in 0..count {
            rgb.extend(self.pixel(index));
        }
        RenderTexture { size: self.size, rgb: rgb.into() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_opacity_order_and_visibility_affect_the_composite() {
        let mut stack = BaseColorLayers::new([1, 1], None);
        assert!(stack.add(Some([100, 0, 0])));
        assert!(stack.add(Some([0, 0, 200])));
        stack.layers[1].opacity = 50;
        assert!(stack.valid());
        assert_eq!(&*stack.composite().rgb, &[50, 0, 100]);
        stack.layers.swap(0, 1);
        assert_eq!(stack.pixel(0), [100, 0, 0]);
        stack.layers[1].visible = false;
        assert_eq!(stack.pixel(0), [128, 128, 228]);
    }

    #[test]
    fn masks_multiply_layer_opacity_and_paint_coverage() {
        let mut stack = BaseColorLayers::new([2, 1], None);
        assert!(stack.add(Some([0; 3])));
        assert!(stack.add_mask());
        assert_eq!(stack.bytes(), 5);
        stack.layers[0].mask = Some([255, 0].into());
        assert!(stack.add(None));
        stack.layers[1].source = BaseColorLayerSource::Paint([255, 0, 0, 128, 255, 0, 0, 255].into());
        stack.layers[1].opacity = 50;
        stack.layers[1].mask = Some([128, 0].into());
        assert!(stack.valid());
        assert_eq!(stack.pixel(0), [32, 0, 0]);
        assert_eq!(stack.pixel(1), [255; 3]);
        stack.layers[1].mask = Some([0].into());
        assert!(!stack.valid());
    }

    #[test]
    fn layer_storage_is_bounded_before_allocating() {
        let mut stack = BaseColorLayers::new([1, 1], None);
        for _ in 0..MAX_BASE_COLOR_LAYERS {
            assert!(stack.add(None));
        }
        assert!(!stack.add(Some([0; 3])));
        assert!(stack.valid());
    }
}
