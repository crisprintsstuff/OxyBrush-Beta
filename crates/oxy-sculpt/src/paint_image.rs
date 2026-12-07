//! A color image projected in the plane of a Paint stamp.
use super::{AlphaStamp, BrushSettings, Dab, gather_affected};
use glam::{Vec2, Vec3, Vec4};
use oxy_mesh::Mesh;
use std::sync::Arc;

#[derive(Clone)]
pub struct PaintImage {
    size: [u32; 2],
    pixels: Arc<[u8]>,
    // Fit the image's diagonal into the circular brush, preserving its aspect ratio.
    half_extent: Vec2,
}

impl PaintImage {
    pub fn new(size: [u32; 2], pixels: Arc<[u8]>) -> Option<Self> {
        let [width, height] = size;
        let pixel_count = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
        if width == 0 || height == 0 || pixels.len() != pixel_count {
            return None;
        }
        let half_extent = Vec2::new(width as f32, height as f32).normalize();
        Some(Self { size, pixels, half_extent })
    }

    fn sample(&self, offset: Vec2) -> Option<(Vec3, f32)> {
        let local = offset / self.half_extent;
        if local.abs().max_element() > 1.0 {
            return None;
        }
        let [width, height] = self.size;
        let size = Vec2::new(width as f32, height as f32);
        let uv = local * 0.5 + Vec2::splat(0.5);
        let at = (uv * size - Vec2::splat(0.5)).clamp(Vec2::ZERO, size - Vec2::ONE);
        let [x, y] = at.as_uvec2().to_array();
        let read = |x: u32, y: u32| {
            let i = y as usize * width as usize + x as usize;
            let [r, g, b, a] = self.pixels.as_chunks::<4>().0[i].map(|channel| f32::from(channel) / 255.0);
            Vec4::new(r * a, g * a, b * a, a)
        };
        let x1 = (x + 1).min(width - 1);
        let y1 = (y + 1).min(height - 1);
        let f = at.fract();
        let rgba = read(x, y).lerp(read(x1, y), f.x).lerp(read(x, y1).lerp(read(x1, y1), f.x), f.y);
        (rgba.w > 0.0).then(|| (rgba.truncate() / rgba.w, rgba.w))
    }
}

pub(super) struct Stamp {
    pub(super) image: PaintImage,
    pub(super) up: Vec3,
    pub(super) angle: f32,
}

impl Stamp {
    /// The image follows the drag even when a separate brush alpha has its own rotation.
    pub(super) fn frame(&self, dab: Dab) -> Dab {
        let normal = dab.normal;
        let up =
            (self.up - normal * self.up.dot(normal)).try_normalize().unwrap_or_else(|| normal.any_orthonormal_vector());
        Dab { tangent: up.cross(normal), bitangent: up, ..dab }.rotated(self.angle)
    }

    pub(super) fn apply(
        &self,
        mesh: &mut Mesh,
        settings: &BrushSettings,
        dab: &Dab,
        frame: &Dab,
        alpha: Option<&AlphaStamp>,
        touch: &mut dyn FnMut(&Mesh, u32),
    ) {
        if dab.strength <= 0.0 || dab.radius <= 0.0 {
            return;
        }
        let (chunks, affected) = gather_affected(mesh, settings, dab, alpha);
        let painted: Vec<_> = affected
            .into_iter()
            .filter_map(|(vertex, weight)| {
                let offset = (mesh.positions[vertex as usize] - dab.center) / dab.radius;
                let (color, opacity) =
                    self.image.sample(Vec2::new(offset.dot(frame.tangent), -offset.dot(frame.bitangent)))?;
                let old = mesh.color[vertex as usize];
                let target = old.lerp(color, (weight * opacity * dab.strength).clamp(0.0, 1.0));
                (target != old).then_some((vertex, target))
            })
            .collect();
        if painted.is_empty() {
            return;
        }
        for &chunk in &chunks {
            touch(mesh, chunk);
        }
        for (vertex, color) in painted {
            mesh.color[vertex as usize] = color;
        }
        for chunk in chunks {
            mesh.mark_dirty(chunk);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_sampling_respects_aspect_and_filters_transparency() {
        let image = PaintImage::new([2, 1], Arc::from([255, 0, 0, 255, 0, 255, 0, 0])).unwrap();
        assert!(image.sample(Vec2::new(0.0, 0.5)).is_none());
        assert_eq!(image.sample(Vec2::ZERO), Some((Vec3::X, 0.5)));
        assert!(image.sample(Vec2::new(0.8, 0.0)).is_none());
        assert!(PaintImage::new([2, 1], Arc::from([0; 4])).is_none());
    }
}
