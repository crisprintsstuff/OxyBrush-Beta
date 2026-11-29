//! Reconstruct a sculpting surface from the summed opacity of captured Gaussians (RFC 0021).
use crate::remesh::{Grid, surface_nets};
use glam::{Affine3A, Mat3, UVec3, Vec3, Vec4};
use oxy_mesh::{Aabb, Mesh, MeshData, splat::Gaussian};
use rayon::prelude::*;

pub const MIN_RESOLUTION: u32 = 24;
pub const MAX_RESOLUTION: u32 = 128;
pub const MIN_DENSITY: f32 = 0.05;
pub const MAX_DENSITY: f32 = 2.0;

const SUPPORT: f32 = 3.0;
const MAX_GRID_VISITS: usize = 160_000_000;

#[derive(Clone, Copy)]
pub struct Options {
    pub resolution: u32,
    pub density: f32,
    pub keep_largest: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { resolution: 80, density: 0.35, keep_largest: false }
    }
}

pub struct Source<'a> {
    pub points: &'a [Gaussian],
    pub center: Vec3,
    pub crop: Aabb,
    /// Maps a point relative to the center of the source scan into scene space.
    pub to_world: Affine3A,
}

fn support_half(basis: Mat3) -> Vec3 {
    let [x, y, z] = basis.to_cols_array_2d().map(Vec3::from_array);
    SUPPORT * (x * x + y * y + z * z).sqrt()
}

fn advance(progress: &mut impl FnMut(u8) -> bool, percent: u8) -> Result<(), &'static str> {
    if progress(percent) { Ok(()) } else { Err("Scan conversion cancelled") }
}

/// The field sums each local Gaussian's opacity, truncated to three standard
/// deviations. Surface Nets extracts the chosen density. A weighted color field
/// gives the mesh vertex colors without a search through the entire capture.
pub fn make_mesh(
    source: Source<'_>,
    options: Options,
    mut progress: impl FnMut(u8) -> bool,
) -> Result<Mesh, &'static str> {
    advance(&mut progress, 0)?;
    if !(MIN_RESOLUTION..=MAX_RESOLUTION).contains(&options.resolution)
        || !(MIN_DENSITY..=MAX_DENSITY).contains(&options.density)
    {
        return Err("Invalid scan conversion settings");
    }

    let mut bounds = Aabb::EMPTY;
    let mut samples = Vec::new();
    for (i, sample) in source.points.iter().enumerate() {
        if i % 4096 == 0 {
            advance(&mut progress, (10 * i / source.points.len()) as u8)?;
        }
        let center = sample.center - source.center;
        if sample.opacity <= 0.0 || !source.crop.contains(center) {
            continue;
        }
        if !sample.valid() {
            return Err("The scan contains an invalid Gaussian");
        }
        let rotation = Mat3::from_quat(sample.rotation);
        let half = support_half(rotation * Mat3::from_diagonal(sample.radius));
        bounds.grow(center - half);
        bounds.grow(center + half);
        samples.push((center, sample));
    }
    if samples.is_empty() {
        return Err("No usable splats in the crop");
    }
    let h = (bounds.extent().max_element() / options.resolution as f32).max(1e-9);
    // Keep the outer nodes empty even after giving sub-voxel splats a minimum width.
    let pad = Vec3::splat(3.0);
    let dims = ((bounds.extent() / h).ceil() + 2.0 * pad + Vec3::ONE).as_uvec3();
    let grid = Grid { h, dims, origin: bounds.min - pad * h };
    let mut values = vec![Vec4::ZERO; grid.len()];
    let mut remaining = MAX_GRID_VISITS;
    for (i, &(center, sample)) in samples.iter().enumerate() {
        if i % 2048 == 0 {
            advance(&mut progress, 10 + (64 * i / samples.len()) as u8)?;
        }
        let position = (center - grid.origin) / h;
        let radii = (sample.radius / h).max(Vec3::splat(0.5));
        let rotation = Mat3::from_quat(sample.rotation);
        let half = support_half(rotation * Mat3::from_diagonal(radii));
        let lo = (position - half).floor().max(Vec3::ONE).as_uvec3();
        let hi = (position + half).ceil().min((dims - UVec3::splat(2)).as_vec3()).as_uvec3();
        let extent = hi - lo + UVec3::ONE;
        remaining = remaining
            .checked_sub(extent.x as usize * extent.y as usize * extent.z as usize)
            .ok_or("Scan conversion exceeds its sampling budget. Reduce Resolution or narrow the crop.")?;
        let transform = Mat3::from_diagonal(radii.recip()) * rotation.transpose();
        let weighted_color = sample.color.extend(1.0) * sample.opacity;
        for z in lo.z..=hi.z {
            for y in lo.y..=hi.y {
                let mut delta = transform * (Vec3::new(lo.x as f32, y as f32, z as f32) - position);
                let row = grid.index(0, y, z);
                for x in lo.x..=hi.x {
                    let distance_squared = delta.length_squared();
                    if distance_squared <= SUPPORT * SUPPORT {
                        values[row + x as usize] += weighted_color * (-0.5 * distance_squared).exp();
                    }
                    delta += transform.x_axis;
                }
            }
        }
    }

    advance(&mut progress, 76)?;
    let sdf: Vec<_> = values.par_iter().map(|v| options.density - v.w).collect();
    let (mut positions, triangles) = surface_nets(&grid, &sdf);
    advance(&mut progress, 90)?;
    if triangles.is_empty() {
        return Err("No surface at this density. Lower Density or increase Resolution.");
    }
    let color = positions.par_iter().map(|&point| vertex_color(&grid, &values, point)).collect();
    positions.par_iter_mut().for_each(|p| *p = source.to_world.transform_point3(*p));
    let mut mesh = Mesh::from_data(MeshData { positions, triangles, color, ..Default::default() });
    if options.keep_largest {
        let islands = mesh.island_ids();
        let mut counts = vec![0; islands.iter().max().map_or(0, |&i| i as usize + 1)];
        for &island in &islands {
            counts[island as usize] += 1;
        }
        if counts.len() > 1 {
            let largest = (0..counts.len()).max_by_key(|&i| (counts[i], std::cmp::Reverse(i))).unwrap();
            mesh = Mesh::from_data(mesh.extract(|i| islands[i] as usize == largest));
        }
    }
    advance(&mut progress, 100)?;
    if mesh.triangle_count() == 0 {
        return Err("The scan placement produced an empty mesh");
    }
    Ok(mesh)
}

fn vertex_color(grid: &Grid, values: &[Vec4], point: Vec3) -> Vec3 {
    let at = ((point - grid.origin) / grid.h).clamp(Vec3::ZERO, (grid.dims - UVec3::splat(2)).as_vec3());
    let start = at.as_uvec3();
    let fraction = at - start.as_vec3();
    let row = |y, z| {
        let i = grid.index(start.x, start.y + y, start.z + z);
        values[i].lerp(values[i + 1], fraction.x)
    };
    let a = row(0, 0).lerp(row(1, 0), fraction.y);
    let b = row(0, 1).lerp(row(1, 1), fraction.y);
    let sample = a.lerp(b, fraction.z);
    (sample.truncate() / sample.w.max(f32::MIN_POSITIVE)).clamp(Vec3::ZERO, Vec3::ONE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Quat;

    fn sample(center: Vec3, radius: Vec3, color: Vec3) -> Gaussian {
        Gaussian { center, radius, rotation: Quat::IDENTITY, color, opacity: 1.0 }
    }

    #[test]
    fn crop_density_and_placement_preserve_color() {
        let scan =
            [sample(Vec3::X * 3.0, Vec3::new(0.4, 0.1, 0.1), Vec3::X), sample(Vec3::ZERO, Vec3::splat(0.25), Vec3::Z)];
        let extract = |density| {
            make_mesh(
                Source {
                    points: &scan,
                    center: Vec3::ZERO,
                    crop: Aabb { min: Vec3::new(2.0, -1.0, -1.0), max: Vec3::new(4.0, 1.0, 1.0) },
                    to_world: Affine3A::from_scale_rotation_translation(
                        Vec3::splat(2.0),
                        Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
                        Vec3::Y,
                    ),
                },
                Options { resolution: 48, density, keep_largest: false },
                |_| true,
            )
            .unwrap()
        };
        let loose = extract(0.25);
        let tight = extract(0.65);
        assert!(loose.signed_volume() > tight.signed_volume() && tight.signed_volume() > 0.0);
        assert!(crate::check_watertight(&loose));
        assert!(loose.bounds().center().abs_diff_eq(Vec3::Y * 7.0, 0.02));
        assert!(loose.bounds().extent().y > 3.0 * loose.bounds().extent().x);
        assert!(loose.color.iter().all(|c| c.abs_diff_eq(Vec3::X, 1e-5)));
    }

    #[test]
    fn keeps_largest_island_and_honors_cancel() {
        let scan = [sample(-Vec3::X, Vec3::splat(0.36), Vec3::Y), sample(Vec3::X, Vec3::splat(0.20), Vec3::Z)];
        let source = || Source {
            points: &scan,
            center: Vec3::ZERO,
            crop: Aabb { min: Vec3::splat(-3.0), max: Vec3::splat(3.0) },
            to_world: Affine3A::IDENTITY,
        };
        let options = Options { resolution: 48, ..Default::default() };
        assert!(make_mesh(source(), options, |_| true).unwrap().island_ids().contains(&1));
        let largest = make_mesh(source(), Options { keep_largest: true, ..options }, |_| true).unwrap();
        assert!(largest.island_ids().iter().all(|&id| id == 0));
        assert!(largest.color.iter().all(|c| c.abs_diff_eq(Vec3::Y, 1e-5)));
        assert_eq!(make_mesh(source(), options, |stage| stage < 76).err(), Some("Scan conversion cancelled"));
    }
}
