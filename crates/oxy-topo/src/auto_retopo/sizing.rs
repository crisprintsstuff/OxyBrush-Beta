//! Size requests measured on the original surface, before voxel sampling.

use super::AutoRetopoOptions;
use crate::transfer::SurfaceLookup;
use glam::Vec3;
use oxy_mesh::{Mesh, raycast::RaycastIndex};
use rayon::prelude::*;
use std::cell::OnceCell;

const MAX_PREFLIGHT_SAMPLES: usize = 4096;

pub(super) struct Sizing<'a> {
    source: &'a Mesh,
    lookup: OnceCell<Option<SurfaceLookup<'a>>>,
    rays: Option<RaycastIndex>,
    spacing: f32,
    offset: f32,
    adaptivity: f32,
    use_mask: bool,
    pub(super) min_resolution: u32,
}

impl<'a> Sizing<'a> {
    pub(super) fn new(source: &'a Mesh, closed: bool, area: f32, options: &AutoRetopoOptions) -> Self {
        // Measure thickness at the requested output spacing, including the
        // final all-quad split, rather than the coarser field lattice.
        let spacing = (area / options.target_faces.max(4) as f32).sqrt().max(1e-6);
        let extent = source.bounds().extent().max_element();
        let adaptivity = options.adaptivity.clamp(0.0, 1.0);
        let rays = (closed && adaptivity > 0.0).then(|| RaycastIndex::new(source));
        let use_mask = options.mask_density && source.mask.iter().any(|&weight| weight > 0.0);
        let mut sizing = Self {
            source,
            lookup: OnceCell::new(),
            rays,
            spacing,
            offset: (extent * 1e-6).clamp(1e-9, spacing * 0.01),
            adaptivity,
            use_mask,
            min_resolution: 0,
        };
        if let Some(rays) = &sizing.rays {
            let stride = source.triangle_count().div_ceil(MAX_PREFLIGHT_SAMPLES).max(1);
            let mut thin: Vec<_> = source
                .triangles
                .iter()
                .step_by(stride)
                .filter_map(|&triangle| {
                    let [a, b, c] = triangle.map(|v| source.positions[v as usize]);
                    let normal = (b - a).cross(c - a).try_normalize()?;
                    thickness(source, rays, (a + b + c) / 3.0, normal, sizing.offset, spacing * 2.0)
                })
                .collect();
            if !thin.is_empty() {
                thin.sort_unstable_by(f32::total_cmp);
                // Use a lower percentile so an isolated noisy sample does not
                // determine the entire grid. Aim for three cells across it.
                let width = thin[thin.len() / 10];
                let cells = (extent * 3.0 / width).ceil().min(192.0);
                let base = (extent / spacing).ceil().min(cells);
                sizing.min_resolution = (base + adaptivity * (cells - base)).ceil() as u32;
            }
        }
        sizing
    }

    pub(super) fn has_detail(&self) -> bool {
        self.use_mask || self.min_resolution > 0
    }

    pub(super) fn frequencies(&self, mesh: &Mesh) -> Vec<f32> {
        if !self.has_detail() {
            return Vec::new();
        }
        let source = self.source;
        let original = std::ptr::eq(mesh, source);
        let lookup = if original {
            None
        } else {
            self.lookup.get_or_init(|| SurfaceLookup::new(&source.positions, &source.triangles)).as_ref()
        };
        let rays = self.rays.as_ref();
        let (spacing, offset, adaptivity, use_mask) = (self.spacing, self.offset, self.adaptivity, self.use_mask);
        let reach = spacing * 2.0;
        let mut rates: Vec<_> = (0..mesh.vertex_count())
            .into_par_iter()
            .map(|i| {
                let (point, normal, mask) = if original {
                    (source.positions[i], source.normals[i], source.mask[i])
                } else {
                    let Some(sample) = lookup.and_then(|lookup| lookup.closest(mesh.positions[i], reach)) else {
                        return 1.0;
                    };
                    let [a, b, c] = sample.vertices.map(|v| v as usize);
                    let [u, v, w] = sample.bary.to_array();
                    let point = source.positions[a] * u + source.positions[b] * v + source.positions[c] * w;
                    let normal =
                        (source.normals[a] * u + source.normals[b] * v + source.normals[c] * w).normalize_or_zero();
                    if normal.dot(mesh.normals[i]) < 0.0 {
                        return 1.0;
                    }
                    let mask = source.mask[a] * u + source.mask[b] * v + source.mask[c] * w;
                    (point, normal, mask)
                };
                let thin = rays.and_then(|rays| thickness(source, rays, point, normal, offset, reach));
                let thin_rate = thin.map_or(1.0, |width| 1.0 + adaptivity * ((reach / width).clamp(1.0, 3.0) - 1.0));
                thin_rate.max(if use_mask { 1.0 + mask.clamp(0.0, 1.0) } else { 1.0 })
            })
            .collect();
        if rates.iter().all(|&rate| rate == 1.0) {
            rates.clear();
        }
        rates
    }
}

fn thickness(source: &Mesh, rays: &RaycastIndex, point: Vec3, normal: Vec3, offset: f32, reach: f32) -> Option<f32> {
    let normal = normal.try_normalize()?;
    let hit = rays.first_view_hit(source, point - normal * offset, -normal, reach)?;
    // Measure the first opposing wall. A grazing or same-facing hit is
    // ambiguous and should not raise the density of the region.
    (hit.t > offset && hit.normal.dot(normal) < -0.35).then_some(hit.t + offset)
}

/// Normalize the area integral of frequency squared so preferential sizing
/// redistributes the face budget. Empty rates mean a uniform lattice.
pub(super) fn normalize(mesh: &Mesh, rates: &mut [f32]) {
    if rates.is_empty() {
        return;
    }
    let (area, weighted) = mesh.triangles.iter().fold((0.0f64, 0.0f64), |(area, weighted), &triangle| {
        let [a, b, c] = triangle.map(|v| mesh.positions[v as usize]);
        let double_area = f64::from((b - a).cross(c - a).length());
        let mean_rate_sq = triangle.into_iter().map(|v| f64::from(rates[v as usize]).powi(2)).sum::<f64>() / 3.0;
        (area + double_area, weighted + double_area * mean_rate_sq)
    });
    if area > 0.0 && weighted > 0.0 {
        let factor = (area / weighted).sqrt() as f32;
        rates.iter_mut().for_each(|rate| *rate *= factor);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auto_retopo::{closed_euler, surface_area, voxel_fallback};
    use oxy_mesh::primitives;

    fn tapered_ring() -> Mesh {
        let ring = primitives::torus(128, 24, 1.0, 0.24);
        let mut data = ring.to_data();
        for point in &mut data.positions {
            let radial = Vec3::new(point.x, 0.0, point.z).normalize();
            let taper = (0.5 + 0.5 * radial.x).powi(12);
            *point = radial + (*point - radial) * (1.0 - 0.85 * taper);
        }
        Mesh::from_data(data)
    }

    fn recover(source: &Mesh, options: &AutoRetopoOptions) -> Mesh {
        let area = surface_area(source);
        let sizing = Sizing::new(source, true, area, options);
        let source_topology = closed_euler(source);
        let target = options.target_faces as usize;
        let result = voxel_fallback(
            source,
            area,
            options,
            target / 8,
            &sizing,
            |candidate| closed_euler(candidate) == source_topology,
            |_| true,
        )
        .expect("closed recovery");
        assert!(crate::check_watertight(&result));
        assert!(result.quad_count().abs_diff(target) <= target / 10);
        result
    }

    #[test]
    fn thickness_refines_the_thin_side_before_voxel_recovery() {
        let source = tapered_ring();
        let options = AutoRetopoOptions { target_faces: 600, adaptivity: 1.0, ..Default::default() };
        let sizing = Sizing::new(&source, true, surface_area(&source), &options);
        assert!(sizing.min_resolution > 48);
        let mut rates = sizing.frequencies(&source);
        normalize(&source, &mut rates);
        let average = |side: f32| {
            let (sum, count) = source
                .positions
                .iter()
                .zip(&rates)
                .filter(|(point, _)| side * point.x > 0.9)
                .fold((0.0, 0), |(sum, count), (_, &rate)| (sum + rate, count + 1));
            sum / count as f32
        };
        assert!(average(1.0) > 1.4 * average(-1.0));

        let start = std::time::Instant::now();
        let result = recover(&source, &options);
        eprintln!(
            "thin ring: {} quads at {} cells in {:?}",
            result.quad_count(),
            sizing.min_resolution,
            start.elapsed()
        );
        assert!(result.raycast(Vec3::Y * 3.0, Vec3::NEG_Y).is_none());
        for angle in [-0.2f32, 0.0, 0.2] {
            let (z, x) = angle.sin_cos();
            let hit = result.raycast(Vec3::new(x, 3.0, z), Vec3::NEG_Y);
            assert!(hit.is_some_and(|hit| hit.point.y > 0.015), "thin wall lost at {angle}: {hit:?}");
        }
    }

    #[test]
    fn painted_density_redistributes_faces_at_the_same_target() {
        let mut source = primitives::cube(24, 2.0);
        for (point, weight) in source.positions.iter().zip(source.mask.iter_mut()) {
            *weight = if point.x > 0.1 { 1.0 } else { 0.0 };
        }
        let options = AutoRetopoOptions { target_faces: 1200, ..Default::default() };
        let uniform = recover(&source, &options);
        let painted = recover(&source, &AutoRetopoOptions { mask_density: true, ..options });
        let on_painted_side = |mesh: &Mesh| {
            mesh.triangles
                .iter()
                .filter(|triangle| triangle.iter().map(|&v| mesh.positions[v as usize].x).sum::<f32>() > 0.3)
                .count()
        };
        let uniform_count = on_painted_side(&uniform);
        let painted_count = on_painted_side(&painted);
        eprintln!("painted side: {uniform_count} triangles before density, {painted_count} after");
        assert!(painted.quad_count().abs_diff(uniform.quad_count()) <= 6);
        assert!(painted_count > uniform_count + uniform.triangle_count() / 10);
    }
}
