//! Geometry operations shared by the Text and SVG extrusion drafts.
use crate::{
    Error,
    text::{Baseline, Track},
};
use glam::{Quat, Vec3};
use oxy_mesh::{Mesh, topo};

pub use crate::extrusion_profile::{EdgeFinish, finish_edges};

const MAX_WARP_TRIANGLES: usize = 100_000;

/// Keep a finite sampling budget for curves and raycast projection. Large
/// triangles need more samples than existing finely tessellated shapes do.
pub fn tessellate_for_warp(mut mesh: Mesh) -> Mesh {
    for _ in 0..3 {
        if mesh.triangle_count() > MAX_WARP_TRIANGLES / 4 {
            break;
        }
        mesh = topo::subdivide(&mesh, 0);
    }
    mesh
}

/// Bend the entire artwork, keeping XY distances along the baseline and
/// leaving the extrusion depth independent of the path.
pub fn bend_artwork(mesh: Mesh, baseline: Baseline) -> Result<Mesh, Error> {
    if baseline == Baseline::Straight {
        return Ok(mesh);
    }
    let bounds = mesh.bounds();
    let width = bounds.max.x - bounds.min.x;
    let track = Track::new(baseline, width)?;
    let mut mesh = tessellate_for_warp(mesh);
    let old = &mesh.positions;
    let positions: Vec<_> = old
        .iter()
        .map(|p| {
            let (origin, tangent) = track.sample(p.x - bounds.min.x, width);
            (origin + tangent.perp() * p.y).extend(p.z)
        })
        .collect();
    // Caps must still face the front and back. A reverse curve that
    // folds its inner edge over itself should not replace the preview.
    for (triangle, &group) in mesh.triangles.iter().zip(mesh.groups()) {
        if group == 1 || group == 2 {
            let [a, b, c] = triangle.map(|v| positions[v as usize]);
            let z = (b - a).cross(c - a).z;
            if !z.is_finite() || z * if group == 1 { 1.0 } else { -1.0 } <= 0.0 {
                return Err(Error::Format("Artwork folds on this path. Reduce the arc or curve height.".into()));
            }
        }
    }
    mesh.replace_positions(positions);
    Ok(mesh)
}

/// Project a tangent-aligned extrusion onto the visible side of a mesh.
/// Each XY sample shares a projected base across all depth rings, so the
/// walls and caps remain welded.
pub fn conform(mesh: Mesh, surface: &Mesh, origin: Vec3, rotation: Quat, reach: f32) -> Result<Mesh, Error> {
    let mut mesh = tessellate_for_warp(mesh);
    let normal = rotation * Vec3::Z;
    let mut hits = std::collections::HashMap::new();
    let mut positions = Vec::with_capacity(mesh.vertex_count());
    for &p in &mesh.positions {
        let key = (p.x.to_bits(), p.y.to_bits());
        let hit = match hits.entry(key) {
            std::collections::hash_map::Entry::Occupied(entry) => *entry.get(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let base = origin + rotation * Vec3::new(p.x, p.y, 0.0);
                let hit = surface
                    .raycast(base + reach * normal, -normal)
                    .filter(|hit| hit.t <= 2.0 * reach && hit.normal.dot(normal) > 0.05)
                    .ok_or_else(|| {
                        Error::Format(
                            "The outline extends beyond the picked surface. Try a smaller size or tangent placement."
                                .into(),
                        )
                    })?;
                *entry.insert(hit.point)
            }
        };
        positions.push(hit + normal * p.z);
    }
    mesh.replace_positions(positions);
    Ok(mesh)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rectangle() -> Mesh {
        crate::svg::parse(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><rect x="5" y="40" width="90" height="20"/></svg>"#).unwrap()
    }

    #[test]
    fn bending_keeps_artwork_caps_and_groups() {
        let mesh = bend_artwork(rectangle(), Baseline::Circle { sweep_degrees: 90.0 }).unwrap();
        assert!(!topo::inspect_import(&mesh).has_findings());
        for group in [1, 2, 3] {
            assert!(mesh.groups().contains(&group));
        }
        assert_eq!(mesh.bounds().max.z, 0.5);
    }

    #[test]
    fn projection_follows_a_curve_and_rejects_a_missing_surface() {
        let surface = oxy_mesh::primitives::uv_sphere(32, 24, 1.0);
        let origin = Vec3::Z;
        let mesh = conform(rectangle(), &surface, origin, Quat::IDENTITY, 1.0).unwrap();
        assert!(!topo::inspect_import(&mesh).has_findings());
        assert!(mesh.positions.iter().any(|p| p.z < 0.45));
        assert!(conform(rectangle(), &surface, origin + Vec3::X * 2.0, Quat::IDENTITY, 1.0).is_err());
    }
}
