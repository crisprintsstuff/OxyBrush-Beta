//! Editable source data for a piece's flattened surface maps.

use super::RenderTexture;
use std::sync::Arc;

pub const MAX_BASE_COLOR_LAYERS: usize = 8;
pub const MAX_BASE_COLOR_LAYER_BYTES: usize = 64 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BaseColorLayerSource {
    Paint(Arc<[u8]>),
    Fill([u8; 3]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaterialChannel {
    Roughness,
    Metallic,
}

impl MaterialChannel {
    pub fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MaterialLayerSource {
    /// Linear value and coverage per texel.
    Paint(Arc<[u8]>),
    Fill(u8),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MaterialLayerBase {
    pub values: [u8; 2],
    /// Original factor map. Also restored when the last material channel is removed.
    pub map: Option<RenderTexture>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BaseColorLayer {
    pub visible: bool,
    /// Layer opacity in percent.
    pub opacity: u8,
    pub source: BaseColorLayerSource,
    pub color_enabled: bool,
    pub material: [Option<MaterialLayerSource>; 2],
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
    pub material_base: Option<MaterialLayerBase>,
    /// Bottom to top.
    pub layers: Vec<BaseColorLayer>,
    pub selected: usize,
}

impl BaseColorLayers {
    pub fn new(size: [u32; 2], base: Option<RenderTexture>) -> Self {
        Self { size, base, material_base: None, layers: Vec::new(), selected: 0 }
    }

    pub fn bytes(&self) -> usize {
        self.base.as_ref().map_or(0, |base| base.rgb.len())
            + self.material_base.as_ref().and_then(|base| base.map.as_ref()).map_or(0, |map| map.rgb.len())
            + self
                .layers
                .iter()
                .map(|layer| {
                    let source_bytes = match &layer.source {
                        BaseColorLayerSource::Paint(rgba) => rgba.len(),
                        BaseColorLayerSource::Fill(_) => 3,
                    };
                    source_bytes
                        + layer.mask.as_ref().map_or(0, |mask| mask.len())
                        + layer
                            .material
                            .iter()
                            .flatten()
                            .map(|source| match source {
                                MaterialLayerSource::Paint(pixels) => pixels.len(),
                                MaterialLayerSource::Fill(_) => 1,
                            })
                            .sum::<usize>()
                })
                .sum::<usize>()
    }

    pub fn valid(&self) -> bool {
        let Some(bytes) = RenderTexture::byte_count(self.size) else { return false };
        !self.layers.is_empty()
            && self.layers.len() <= MAX_BASE_COLOR_LAYERS
            && self.selected < self.layers.len()
            && self.base.as_ref().is_none_or(|base| base.size == self.size && base.valid())
            && self.material_base.as_ref().is_none_or(|base| base.map.as_ref().is_none_or(RenderTexture::valid))
            && (!self.has_material_channels() || self.material_base.is_some())
            && self.bytes() <= MAX_BASE_COLOR_LAYER_BYTES
            && self.layers.iter().all(|layer| {
                layer.opacity <= 100
                    && (!layer.from_vertex_color || layer.color_enabled)
                    && layer.material.iter().flatten().all(|material| match (&layer.source, material) {
                        (BaseColorLayerSource::Paint(_), MaterialLayerSource::Paint(pixels)) => {
                            pixels.len() == bytes / 3 * 2
                        }
                        (BaseColorLayerSource::Fill(_), MaterialLayerSource::Fill(_)) => true,
                        _ => false,
                    })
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
        self.layers.push(BaseColorLayer {
            visible: true,
            opacity: 100,
            source,
            color_enabled: true,
            material: [None, None],
            from_vertex_color: false,
            mask: None,
        });
        true
    }

    pub fn enable_material_channel(&mut self, channel: MaterialChannel, value: u8, base: MaterialLayerBase) -> bool {
        let Some(layer) = self.layers.get(self.selected) else { return false };
        let slot = channel.index();
        if layer.material[slot].is_some() {
            return true;
        }
        let count = self.size[0] as usize * self.size[1] as usize;
        let paint = matches!(layer.source, BaseColorLayerSource::Paint(_));
        let added_base = self.material_base.is_none().then_some(base);
        let base_bytes = added_base.as_ref().and_then(|base| base.map.as_ref()).map_or(0, |map| map.rgb.len());
        if self.bytes() + base_bytes + if paint { count * 2 } else { 1 } > MAX_BASE_COLOR_LAYER_BYTES {
            return false;
        }
        self.layers[self.selected].material[slot] = Some(if paint {
            MaterialLayerSource::Paint(vec![0; count * 2].into())
        } else {
            MaterialLayerSource::Fill(value)
        });
        if let Some(base) = added_base {
            self.material_base = Some(base);
        }
        true
    }

    pub fn has_color(&self) -> bool {
        self.base.is_some() || self.layers.iter().any(|layer| layer.color_enabled)
    }

    pub fn has_material_channels(&self) -> bool {
        self.layers.iter().any(|layer| layer.material.iter().any(Option::is_some))
    }

    /// The flattened map packs the absolute linear material values into G and B.
    pub fn material_pixel(&self, index: usize, base: &MaterialLayerBase) -> [u8; 3] {
        let mut dst = base.values.map(f32::from);
        if let Some(map) = &base.map {
            let [w, h] = self.size.map(|side| side as usize);
            let [mw, mh] = map.size.map(|side| side as usize);
            let [_, g, b] = map.rgb.as_chunks::<3>().0[(index / w) * mh / h * mw + (index % w) * mw / w];
            dst[0] *= f32::from(g) / 255.0;
            dst[1] *= f32::from(b) / 255.0;
        }
        for layer in &self.layers {
            if !layer.visible || layer.opacity == 0 {
                continue;
            }
            let alpha = layer.alpha(index);
            for (dst, source) in dst.iter_mut().zip(&layer.material) {
                let (value, coverage) = match source {
                    Some(MaterialLayerSource::Paint(pixels)) => {
                        let [value, coverage] = pixels.as_chunks::<2>().0[index];
                        (value, f32::from(coverage) / 255.0)
                    }
                    Some(MaterialLayerSource::Fill(value)) => (*value, 1.0),
                    None => continue,
                };
                *dst += (f32::from(value) - *dst) * alpha * coverage;
            }
        }
        [255, dst[0].round() as u8, dst[1].round() as u8]
    }

    pub fn composite_material(&self) -> Option<RenderTexture> {
        let base = self.material_base.as_ref()?;
        if !self.has_material_channels() {
            return base.map.clone();
        }
        let count = self.size[0] as usize * self.size[1] as usize;
        let mut rgb = Vec::with_capacity(count * 3);
        for index in 0..count {
            rgb.extend(self.material_pixel(index, base));
        }
        Some(RenderTexture { size: self.size, rgb: rgb.into() })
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
            if !layer.visible || !layer.color_enabled || layer.opacity == 0 {
                continue;
            }
            let (rgb, coverage) = match &layer.source {
                BaseColorLayerSource::Paint(rgba) => {
                    let [r, g, b, a] = rgba.as_chunks::<4>().0[index];
                    ([r, g, b], f32::from(a) / 255.0)
                }
                BaseColorLayerSource::Fill(rgb) => (*rgb, 1.0),
            };
            let alpha = coverage * layer.alpha(index);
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

impl BaseColorLayer {
    fn alpha(&self, index: usize) -> f32 {
        let mask = self.mask.as_ref().map_or(255, |mask| mask[index]);
        f32::from(self.opacity) / 100.0 * f32::from(mask) / 255.0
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
    fn material_layers_share_mask_and_opacity_and_keep_the_imported_factor_map() {
        let map = RenderTexture { size: [1, 1], rgb: [255, 128, 64].into() };
        let base = MaterialLayerBase { values: [200, 255], map: Some(map.clone()) };
        let mut stack = BaseColorLayers::new([2, 1], None);
        assert!(stack.add(Some([80; 3])));
        assert!(stack.enable_material_channel(MaterialChannel::Roughness, 0, base.clone()));
        assert!(stack.enable_material_channel(MaterialChannel::Metallic, 255, base));
        stack.layers[0].opacity = 50;
        stack.layers[0].mask = Some([255, 0].into());
        assert!(stack.valid());
        assert_eq!(&*stack.composite().rgb, &[168, 168, 168, 255, 255, 255]);
        assert_eq!(&*stack.composite_material().unwrap().rgb, &[255, 50, 160, 255, 100, 64]);
        stack.layers[0].material = [None, None];
        assert_eq!(stack.composite_material(), Some(map));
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
