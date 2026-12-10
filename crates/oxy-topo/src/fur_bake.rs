//! Fuse thickened, groomed tufts into a solid copy of the fur host.

use glam::IVec3;
use oxy_mesh::{
    Mesh,
    armature::RoundCone,
    fur::{Coat, profile_taper},
    topo::inspect_import,
};
use oxy_vdb::{VdbFloatGrid, VolumeToMeshOptions};
use std::collections::HashSet;

pub const DEFAULT_RESOLUTION: u32 = 160;
pub const RESOLUTION_RANGE: std::ops::RangeInclusive<u32> = 64..=256;
const MAX_TUFTS: usize = 4096;

#[derive(Debug, Clone, Copy)]
pub struct Options {
    /// Target diameter near the base of each tuft, in scene units.
    pub diameter: f32,
    /// Voxels across the longest side of the bake region.
    pub resolution: u32,
}

pub struct Bake {
    pub mesh: Mesh,
    pub tufts: usize,
    pub diameter: f32,
}

/// Only publish a closed, connected result. The same checks on the source
/// avoid silently sealing holes or joining separate shells when baking fur.
fn is_solid(mesh: &Mesh) -> bool {
    let volume = mesh.signed_volume();
    mesh.triangle_count() >= 4
        && volume.is_finite()
        && volume > 0.0
        && !inspect_import(mesh).has_findings()
        && mesh.island_ids().iter().all(|&island| island == 0)
}

/// Uses the full visible coat, independent of the viewport density tier.
/// The groomed ribbon centerlines become overlapping tapered solids in
/// the same level set as the host, so their interiors cannot leave seams.
pub fn bake(host: &Mesh, coat: &Coat, options: Options) -> Result<Bake, &'static str> {
    if !coat.fits(host) {
        return Err("Rebind the coat to the current surface first");
    }
    if !options.diameter.is_finite() || options.diameter <= 0.0 {
        return Err("Choose a positive tuft diameter");
    }
    if !is_solid(host) {
        return Err("Fur bake needs one closed, outward-facing sculpt");
    }
    let styles = coat.style_profiles(host);
    let strands: Vec<_> = coat
        .strands(host)
        .map(|strand| {
            let style = strand.lock.and_then(|index| styles.get(index)?.as_ref());
            strand.shape(style)
        })
        .collect();
    if strands.is_empty() {
        return Err("The coat has no visible strands to bake");
    }
    let mut bounds = host.bounds();
    for &(transform, path) in &strands {
        if !transform.is_finite() {
            return Err("The coat has an invalid strand position or length");
        }
        for (_, point) in path.samples() {
            let point = transform.transform_point3(point);
            if !point.is_finite() {
                return Err("The coat has an invalid strand position or length");
            }
            bounds.grow(point);
        }
    }
    let span = bounds.extent().max_element();
    let resolution = options.resolution.clamp(*RESOLUTION_RANGE.start(), *RESOLUTION_RANGE.end());
    let h = (span / resolution as f32).max(1e-6);
    let diameter = options.diameter.min(span * 0.12).max(4.0 * h);
    if !diameter.is_finite() || bounds.min.abs().max(bounds.max.abs()).max_element() / h > 1e6 {
        return Err("The coat's dimensions are out of range for baking");
    }
    let radius = diameter * 0.5;
    let mut field = crate::remesh::union_level_set(&[host], h, None).map_err(|_| "Could not voxelize the sculpt")?;
    let mut occupied = HashSet::new();
    let mut tufts = 0;
    for (transform, path) in strands {
        let root = transform.w_axis.truncate();
        let cell = ((root - bounds.min) / (diameter * 1.5)).floor().as_ivec3();
        if !occupied.insert(cell) {
            continue;
        }
        let up = transform.y_axis.truncate().normalize_or_zero();
        let mut start = root - up * radius;
        let mut ra = radius;
        for (height, point) in path.samples().skip(1) {
            let end = transform.transform_point3(point);
            let rb = (profile_taper(height, [1.0, 0.85, 0.6, 0.4]) * radius).max(h);
            union_cone(&mut field, RoundCone { a: start, b: end, ra, rb });
            start = end;
            ra = rb;
        }
        tufts += 1;
        if tufts >= MAX_TUFTS {
            break;
        }
    }

    let mut mesh =
        oxy_vdb::volume_to_mesh(&field, VolumeToMeshOptions { isovalue: 0.0, adaptivity: 0.0, smooth_passes: 0 })
            .ok_or("No surface could be extracted from the baked coat")?;
    if !is_solid(&mesh) {
        return Err("The baked surface did not close as one solid. Try a larger tuft diameter or higher resolution");
    }
    crate::transfer_attributes(&[host], &mut mesh);
    Ok(Bake { mesh, tufts, diameter })
}

fn union_cone(field: &mut VdbFloatGrid, cone: RoundCone) {
    let band = field.background;
    let bounds = cone.bounds(band);
    let lo = field.transform.world_to_continuous_index(bounds.min).floor().as_ivec3();
    let hi = field.transform.world_to_continuous_index(bounds.max).ceil().as_ivec3();
    for z in lo.z..=hi.z {
        for y in lo.y..=hi.y {
            for x in lo.x..=hi.x {
                let at = IVec3::new(x, y, z);
                let distance = cone.distance(field.transform.index_to_world(at)).max(-band);
                if distance < field.get_value(at) {
                    field.set_value(at, distance);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;
    use oxy_mesh::{
        fur::{Region, Settings},
        primitives,
    };

    const OPTIONS: Options = Options { diameter: 0.015, resolution: 64 };

    #[test]
    fn bake_fuses_thickened_tufts_into_one_closed_surface() {
        let mut host = primitives::icosphere(3, 1.0);
        let links = host
            .triangles
            .iter()
            .map(|&triangle| {
                let [a, b, c] = triangle.map(|v| host.positions[v as usize]);
                u32::from((a + b + c).z > 2.2)
            })
            .collect();
        host.set_groups(links);
        let settings = Settings { region: Region::Group(1), spacing: 0.26, length: 0.16, ..Settings::for_span(2.0) };
        let coat = Coat::generate(&host.to_data(), settings);
        let out = bake(&host, &coat, OPTIONS).unwrap();
        assert!(out.tufts > 2);
        assert!(out.diameter > OPTIONS.diameter);
        assert!(crate::check_watertight(&out.mesh));
        assert!(out.mesh.island_ids().into_iter().all(|i| i == 0));
        assert!(out.mesh.bounds().max.z > host.bounds().max.z + 0.08);
        assert!(out.mesh.signed_volume() > host.signed_volume());
        assert!(out.mesh.groups().contains(&1));
        assert_eq!(host.bounds().max.z, 1.0);

        host.set_hidden(vec![true; host.triangle_count()]);
        assert_eq!(bake(&host, &coat, OPTIONS).err(), Some("The coat has no visible strands to bake"));
    }

    #[test]
    fn bake_requires_a_closed_source_and_a_current_coat() {
        let sheet = primitives::plane(3, 2.0);
        let coat = Coat::generate(&sheet.to_data(), Settings::for_span(2.0));
        assert_eq!(bake(&sheet, &coat, OPTIONS).err(), Some("Fur bake needs one closed, outward-facing sculpt"));
        let sphere = primitives::icosphere(2, 1.0);
        assert_eq!(bake(&sphere, &coat, OPTIONS).err(), Some("Rebind the coat to the current surface first"));
    }

    #[test]
    fn bake_follows_an_edited_interior_guide_point() {
        let mut host = primitives::icosphere(2, 1.0);
        let group = host
            .triangles
            .iter()
            .map(|tri| {
                let [a, b, c] = tri.map(|v| host.positions[v as usize]);
                u32::from((a + b + c).z > 2.5)
            })
            .collect();
        host.set_groups(group);
        let settings = Settings { region: Region::Group(1), spacing: 0.24, length: 0.3, ..Settings::for_span(2.0) };
        let mut coat = Coat::generate(&host.to_data(), settings);
        let hit = oxy_mesh::RayHit { point: Vec3::Z, normal: Vec3::Z, t: 1.0, triangle: 0 };
        let lock = coat.add_lock(&host, hit, 0.7).unwrap();
        assert!(coat.lay_lock(&host, lock, glam::Vec2::ZERO, Vec3::X, 0.7));
        let before = bake(&host, &coat, OPTIONS).unwrap();
        assert!(coat.move_lock_point(lock, 1, glam::Vec2::new(0.4, 0.95)));
        let after = bake(&host, &coat, OPTIONS).unwrap();
        assert_ne!(before.mesh.positions, after.mesh.positions);
        assert!(crate::check_watertight(&after.mesh));
        let anchor = coat.locks[lock].anchor;
        assert!(coat.set_lock_style(anchor, oxy_mesh::fur::LockStyle::Twist { anchor, turns: 1.5 }));
        let twisted = bake(&host, &coat, OPTIONS).unwrap();
        assert_ne!(after.mesh.positions, twisted.mesh.positions);
        assert!(crate::check_watertight(&twisted.mesh));
    }
}
