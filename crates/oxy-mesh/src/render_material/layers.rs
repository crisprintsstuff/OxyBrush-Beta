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
                .map(|layer| match &layer.source {
                    BaseColorLayerSource::Paint(rgba) => rgba.len(),
                    BaseColorLayerSource::Fill(_) => 3,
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
                    && match &layer.source {
                        BaseColorLayerSource::Paint(rgba) => rgba.len() == bytes / 3 * 4,
                        BaseColorLayerSource::Fill(_) => true,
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
        self.layers.push(BaseColorLayer { visible: true, opacity: 100, source });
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
            let alpha = coverage * f32::from(layer.opacity) / 100.0;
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
    fn layer_storage_is_bounded_before_allocating() {
        let mut stack = BaseColorLayers::new([1, 1], None);
        for _ in 0..MAX_BASE_COLOR_LAYERS {
            assert!(stack.add(None));
        }
        assert!(!stack.add(Some([0; 3])));
        assert!(stack.valid());
    }
}
