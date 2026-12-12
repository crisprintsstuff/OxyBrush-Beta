//! One tangent-space vector displacement stamp on the existing surface.

use super::{Stroke, StrokeSample, gather_affected};
use glam::{Vec2, Vec3};
use oxy_mesh::Mesh;
use std::collections::HashMap;
use std::sync::OnceLock;

pub const MAX_VDM_SIDE: u32 = 2048;

#[derive(Debug)]
pub struct VdmMap {
    size: [u32; 2],
    half_extent: Vec2,
    vectors: Vec<Vec3>,
    recipe_pixels: OnceLock<Vec<u8>>,
}

impl PartialEq for VdmMap {
    fn eq(&self, other: &Self) -> bool {
        self.size == other.size && self.vectors == other.vectors
    }
}

impl VdmMap {
    pub fn new(size: [u32; 2], vectors: Vec<Vec3>) -> Option<Self> {
        if Self::decoded_bytes(size)? / 12 != vectors.len() || vectors.iter().any(|v| !v.is_finite()) {
            return None;
        }
        let [width, height] = size;
        let half_extent = Vec2::new(width as f32, height as f32).normalize();
        Some(Self { size, half_extent, vectors, recipe_pixels: OnceLock::new() })
    }

    pub fn size(&self) -> [u32; 2] {
        self.size
    }

    pub fn vectors(&self) -> &[Vec3] {
        &self.vectors
    }

    pub(crate) fn decoded_bytes(size: [u32; 2]) -> Option<usize> {
        size.iter().all(|n| (2..=MAX_VDM_SIDE).contains(n)).then(|| size[0] as usize * size[1] as usize * 12)
    }

    /// Reserve space for the live vectors and their cached recipe payload.
    pub fn bytes(&self) -> usize {
        self.vectors.len() * (std::mem::size_of::<Vec3>() + 12)
    }

    pub(crate) fn recipe_pixels(&self) -> &[u8] {
        self.recipe_pixels.get_or_init(|| {
            let mut raw = Vec::with_capacity(self.vectors.len() * 12);
            for pixel in &self.vectors {
                for component in pixel.to_array() {
                    raw.extend_from_slice(&component.to_le_bytes());
                }
            }
            let packed = miniz_oxide::deflate::compress_to_vec(&raw, 1);
            if packed.len() < raw.len() { packed } else { raw }
        })
    }

    pub(crate) fn from_recipe_pixels(size: [u32; 2], pixels: &[u8]) -> Result<Self, String> {
        use std::borrow::Cow;
        let len = Self::decoded_bytes(size).ok_or("Invalid VDM recipe dimensions")?;
        let raw = match pixels.len().cmp(&len) {
            std::cmp::Ordering::Equal => Cow::Borrowed(pixels),
            std::cmp::Ordering::Less => Cow::Owned(
                miniz_oxide::inflate::decompress_to_vec_with_limit(pixels, len)
                    .map_err(|_| "Invalid compressed VDM recipe pixels")?,
            ),
            std::cmp::Ordering::Greater => return Err("Invalid VDM recipe pixel count".into()),
        };
        if raw.len() != len {
            return Err("Invalid VDM recipe pixel count".into());
        }
        let vectors = raw
            .as_chunks::<12>()
            .0
            .iter()
            .map(|pixel| {
                let components = pixel.as_chunks::<4>().0;
                Vec3::new(
                    f32::from_le_bytes(components[0]),
                    f32::from_le_bytes(components[1]),
                    f32::from_le_bytes(components[2]),
                )
            })
            .collect();
        let map = Self::new(size, vectors).ok_or("VDM recipe pixels must be finite")?;
        let _ = map.recipe_pixels.set(pixels.to_vec());
        Ok(map)
    }

    fn sample(&self, offset: Vec2) -> Option<Vec3> {
        let local = offset / self.half_extent;
        if local.abs().max_element() > 1.0 {
            return None;
        }
        let [width, height] = self.size;
        let size = Vec2::new(width as f32, height as f32);
        let uv = local * 0.5 + Vec2::splat(0.5);
        let at = (uv * size - Vec2::splat(0.5)).clamp(Vec2::ZERO, size - Vec2::ONE);
        let [x, y] = at.as_uvec2().to_array();
        let read = |x, y| self.vectors[(y * width + x) as usize];
        let x1 = (x + 1).min(width - 1);
        let y1 = (y + 1).min(height - 1);
        let f = at.fract();
        Some(read(x, y).lerp(read(x1, y), f.x).lerp(read(x, y1).lerp(read(x1, y1), f.x), f.y))
    }
}

impl Stroke {
    /// Move vertices by one signed map sample, with the stamp's axes shared by
    /// the footprint and displacement. The source mesh is read before any
    /// symmetry copy writes to it.
    pub fn stamp_vdm(
        &self,
        mesh: &mut Mesh,
        sample: StrokeSample,
        map: &VdmMap,
        up: Vec3,
        angle: f32,
        touch: &mut dyn FnMut(&Mesh, u32),
    ) {
        let base = self.make_dab(sample, 0.0).oriented_stamp(up, angle);
        if base.radius <= 0.0 || base.strength <= 0.0 {
            return;
        }
        let scale = if self.invert { -1.0 } else { 1.0 } * base.strength * base.radius;
        // Blend overlapping symmetry copies by weight, holding the strongest
        // influence so the same pixels do not accumulate on a mirror plane.
        let mut moves = HashMap::<u32, (Vec3, f32, f32)>::new();
        let mut chunks = Vec::new();
        for &transform in &self.transforms {
            let dab = base.transformed(transform, self.sym_center);
            let (nearby, affected) = gather_affected(mesh, &self.settings, &dab, None);
            let before = moves.len();
            for (vertex, weight) in affected {
                let offset = (mesh.positions[vertex as usize] - dab.center) / dab.radius;
                let uv = Vec2::new(offset.dot(dab.tangent), -offset.dot(dab.bitangent));
                let Some(v) = map.sample(uv) else { continue };
                let delta = (dab.tangent * v.x + dab.bitangent * v.y + dab.normal * v.z) * scale;
                if !delta.is_finite() {
                    continue;
                }
                let entry = moves.entry(vertex).or_default();
                entry.0 += delta * weight;
                entry.1 += weight;
                entry.2 = entry.2.max(weight);
            }
            if moves.len() > before {
                chunks.extend(nearby);
            }
        }
        let mut targets: Vec<_> = moves
            .into_iter()
            .filter_map(|(v, (delta, sum, peak))| {
                let old = mesh.positions[v as usize];
                let moved = old + delta * (peak / sum);
                (moved.is_finite() && moved != old).then_some((v, moved))
            })
            .collect();
        if targets.is_empty() {
            return;
        }
        chunks.sort_unstable();
        chunks.dedup();
        for chunk in chunks {
            touch(mesh, chunk);
        }
        targets.sort_unstable_by_key(|(vertex, _)| *vertex);
        let moved: Vec<_> = targets
            .into_iter()
            .map(|(v, target)| {
                mesh.positions[v as usize] = target;
                v
            })
            .collect();
        mesh.update_after_move(&moved);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BrushSettings, Falloff, Symmetry};
    use oxy_mesh::primitives;

    #[test]
    fn signed_components_and_top_row_survive_sampling() {
        let map = VdmMap::new([2, 4], vec![Vec3::NEG_X, Vec3::X, Vec3::Y, Vec3::Y, Vec3::Y, Vec3::Y, Vec3::Z, Vec3::Z])
            .unwrap();
        assert_eq!(map.sample(Vec2::new(0.0, -0.8)), Some(Vec3::ZERO));
        assert_eq!(map.sample(Vec2::new(-0.25, -0.8)), Some(Vec3::NEG_X));
        assert_eq!(map.sample(Vec2::new(0.0, 0.8)), Some(Vec3::Z));
        assert_eq!(map.sample(Vec2::new(0.5, 0.0)), None);
        assert!(VdmMap::new([2, 2], vec![Vec3::NAN; 4]).is_none());
    }

    #[test]
    fn an_asymmetric_map_rotates_its_footprint_with_its_vectors() {
        let mut original = primitives::plane(32, 2.0);
        let mut turned = original.clone();
        let right = Vec3::X * 0.25;
        let up = Vec3::NEG_Z * 0.25;
        let right_vertex = original.positions.iter().position(|p| *p == right).unwrap();
        let up_vertex = original.positions.iter().position(|p| *p == up).unwrap();
        let settings = BrushSettings { radius: 0.5, strength: 1.0, falloff: Falloff::Constant, ..Default::default() };
        let stroke = Stroke::new(settings, Symmetry::default(), false);
        let sample = StrokeSample { position: Vec3::ZERO, normal: Vec3::Y, pressure: 1.0 };
        let map = VdmMap::new([2, 2], vec![Vec3::Y, Vec3::X, Vec3::Y, Vec3::X]).unwrap();
        stroke.stamp_vdm(&mut original, sample, &map, Vec3::NEG_Z, 0.0, &mut |_, _| {});
        stroke.stamp_vdm(&mut turned, sample, &map, Vec3::NEG_Z, std::f32::consts::FRAC_PI_2, &mut |_, _| {});
        assert!(original.positions[right_vertex].abs_diff_eq(right + Vec3::X * 0.5, 1e-6));
        assert!(turned.positions[up_vertex].abs_diff_eq(up + Vec3::NEG_Z * 0.5, 1e-6));
        assert!(turned.positions[right_vertex].x < original.positions[right_vertex].x);
    }

    #[test]
    fn stamp_rotates_vector_components_and_respects_mask_and_symmetry() {
        let mut mesh = primitives::plane(32, 2.0);
        let center = |x: f32| mesh.positions.iter().position(|p| p.x == x && p.z == 0.0).unwrap();
        let (left, right, masked) = (center(-0.5), center(0.5), center(0.5625));
        mesh.mask[masked] = 1.0;
        let original = mesh.positions.clone();
        let settings = BrushSettings { radius: 0.3, strength: 1.0, falloff: Falloff::Constant, ..Default::default() };
        let stroke = Stroke::new(settings, Symmetry { x: true, ..Default::default() }, false);
        let map = VdmMap::new([2, 2], vec![Vec3::new(0.5, 0.0, -0.25); 4]).unwrap();
        let sample = StrokeSample { position: original[right], normal: Vec3::Y, pressure: 1.0 };
        stroke.stamp_vdm(&mut mesh, sample, &map, Vec3::NEG_Z, 0.0, &mut |_, _| {});
        assert!(mesh.positions[right].abs_diff_eq(original[right] + Vec3::new(0.15, -0.075, 0.0), 1e-6));
        assert!(mesh.positions[left].abs_diff_eq(original[left] + Vec3::new(-0.15, -0.075, 0.0), 1e-6));
        assert_eq!(mesh.positions[masked], original[masked]);

        let mut rotated = primitives::plane(32, 2.0);
        stroke.stamp_vdm(&mut rotated, sample, &map, Vec3::NEG_Z, std::f32::consts::FRAC_PI_2, &mut |_, _| {});
        assert!(rotated.positions[right].abs_diff_eq(original[right] + Vec3::new(0.0, -0.075, -0.15), 1e-6));
    }
}
