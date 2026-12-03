use super::{BrushKind, BrushSettings, Mesh, Vec3};
use rayon::prelude::*;
use std::collections::HashMap;
use std::ops::Range;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum SmoothMode {
    #[default]
    Standard,
    Surface,
}

impl SmoothMode {
    pub const ALL: [Self; 2] = [Self::Standard, Self::Surface];

    pub fn label(self) -> &'static str {
        match self {
            Self::Standard => "Standard",
            Self::Surface => "Surface",
        }
    }

    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Surface => "surface",
        }
    }

    pub(crate) fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.key() == key)
    }
}

struct Neighborhood {
    local: Range<usize>,
    fixed_sum: Vec3,
    inverse_count: f32,
}

pub(super) fn targets(
    mesh: &Mesh,
    settings: &BrushSettings,
    strength: f32,
    affected: &[(u32, f32)],
) -> Vec<(u32, Vec3)> {
    let slots: HashMap<_, _> = affected.iter().enumerate().map(|(index, &(vertex, _))| (vertex, index)).collect();
    let mut current: Vec<_> = affected.iter().map(|&(vertex, _)| mesh.positions[vertex as usize]).collect();
    let mut next = current.clone();
    let mut local_neighbors = Vec::with_capacity(affected.len() * 6);
    let neighborhoods: Vec<_> = affected
        .iter()
        .map(|&(vertex, _)| {
            let neighbors =
                if settings.legacy_triangle_smooth { mesh.neighbors(vertex) } else { mesh.polygon_neighbors(vertex) };
            let start = local_neighbors.len();
            let mut fixed_sum = Vec3::ZERO;
            for &neighbor in &neighbors {
                if let Some(&index) = slots.get(&neighbor) {
                    local_neighbors.push(index);
                } else {
                    fixed_sum += mesh.positions[neighbor as usize];
                }
            }
            Neighborhood {
                local: start..local_neighbors.len(),
                fixed_sum,
                inverse_count: if neighbors.is_empty() { 0.0 } else { (neighbors.len() as f32).recip() },
            }
        })
        .collect();
    let pass = |from: &[Vec3], to: &mut [Vec3], intensity: f32, coefficient: f32| {
        let move_vertex = |(index, output): (usize, &mut Vec3)| {
            let falloff = affected[index].1;
            let point = from[index];
            let Neighborhood { local, fixed_sum, inverse_count } = &neighborhoods[index];
            if *inverse_count == 0.0 {
                *output = point;
                return;
            }
            let moving = &local_neighbors[local.clone()];
            let average = (moving.iter().map(|&i| from[i]).sum::<Vec3>() + *fixed_sum) * *inverse_count;
            let weight = (falloff * intensity).min(1.0);
            *output = point + (average - point) * (coefficient * weight);
        };
        if affected.len() >= 1024 {
            to.par_iter_mut().enumerate().for_each(move_vertex);
        } else {
            to.iter_mut().enumerate().for_each(move_vertex);
        }
    };

    let strength = strength.clamp(0.0, BrushKind::Smooth.max_strength());
    for step in 0..strength.ceil() as usize {
        let intensity = (strength - step as f32).min(1.0);
        if settings.smooth_mode == SmoothMode::Surface {
            // Taubin, "A Signal Processing Approach to Fair Surface Design"
            // (SIGGRAPH 1995). The negative pass counters shrinkage from the
            // first. Vertices outside the dab keep their original positions.
            pass(&current, &mut next, intensity, 0.5);
            pass(&next, &mut current, intensity, -0.53);
        } else {
            let coefficient = if step == 0 { 1.0 } else { 0.5 };
            pass(&current, &mut next, intensity, coefficient);
            std::mem::swap(&mut current, &mut next);
        }
    }
    affected.iter().zip(current).map(|(&(vertex, _), point)| (vertex, point)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn higher_strength_flattens_more_relief_and_surface_retains_the_sphere_radius() {
        let mut mesh = oxy_mesh::primitives::icosphere(3, 1.0);
        let affected: Vec<_> = (0..mesh.vertex_count() as u32).map(|v| (v, 1.0)).collect();
        for (i, point) in mesh.positions.iter_mut().enumerate() {
            if i % 7 == 0 {
                *point *= 1.08;
            }
        }
        let settings = BrushSettings { kind: BrushKind::Smooth, ..Default::default() };
        let surface = BrushSettings { smooth_mode: SmoothMode::Surface, ..settings };
        let radius_stats = |samples: &[(u32, Vec3)]| {
            let radius = samples.iter().map(|(_, p)| p.length()).sum::<f32>() / samples.len() as f32;
            let variation: f32 = samples.iter().map(|(_, p)| (p.length() - radius).powi(2)).sum();
            (radius, variation)
        };
        let original =
            radius_stats(&affected.iter().map(|&(v, _)| (v, mesh.positions[v as usize])).collect::<Vec<_>>());
        let normal = radius_stats(&targets(&mesh, &settings, 1.0, &affected));
        let stronger = radius_stats(&targets(&mesh, &settings, 4.0, &affected));
        let preserved = radius_stats(&targets(&mesh, &surface, 4.0, &affected));
        assert!(stronger.1 < normal.1 && normal.1 < original.1, "{original:?} {normal:?} {stronger:?}");
        assert!(preserved.1 < original.1, "{original:?} {preserved:?}");
        assert!(
            (preserved.0 - original.0).abs() < (stronger.0 - original.0).abs() * 0.5,
            "{original:?} {stronger:?} {preserved:?}"
        );
    }
}
