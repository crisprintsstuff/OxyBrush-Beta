//! Rebuild every closed island against its own source so proximity alone
//! cannot weld islands or project a small one onto the main surface.

use super::{
    AutoRetopoError, AutoRetopoMethod, AutoRetopoOptions, AutoRetopoResult, mesh_from_triangles_and_diagonals, solve,
};
use crate::transfer::SurfaceLookup;
use glam::Vec3;
use oxy_mesh::{EdgeSet, Mesh, MeshData};

// The field solver requires at least 32 render triangles. Reserve space for
// small islands before distributing the rest by surface area.
const MIN_FACES: u32 = 16;

pub(super) fn remesh(source: &Mesh, options: AutoRetopoOptions) -> Result<AutoRetopoResult, AutoRetopoError> {
    remesh_with(source, options, |shell, options| solve(shell, options, true))
}

pub(super) fn remesh_with(
    source: &Mesh,
    options: AutoRetopoOptions,
    rebuild: impl Fn(&Mesh, AutoRetopoOptions) -> Result<AutoRetopoResult, AutoRetopoError>,
) -> Result<AutoRetopoResult, AutoRetopoError> {
    let ids = source.island_ids();
    let count = ids.iter().copied().max().unwrap_or(0) + 1;
    let reserve = if options.pure_quad { MIN_FACES } else { 2 * MIN_FACES };
    let minimum = count.saturating_mul(reserve);
    if options.target_faces < minimum {
        return Err(AutoRetopoError::IslandBudget { islands: count, minimum });
    }

    let shells = source.split_by(&ids);
    let targets =
        face_targets(shells.iter().map(|(_, shell)| shell.surface_area() as f64), options.target_faces, count, reserve);
    let mut inputs = vec![
        AutoRetopoOptions {
            orientation_constraints: Vec::new(),
            singularity_attractors: Vec::new(),
            ..options.clone()
        };
        count as usize
    ];
    if !options.orientation_constraints.is_empty() || !options.singularity_attractors.is_empty() {
        let mut vertex_island = vec![0; source.vertex_count()];
        for (triangle, &island) in source.triangles.iter().zip(&ids) {
            for &v in triangle {
                vertex_island[v as usize] = island as usize;
            }
        }
        let lookup = SurfaceLookup::new(&source.positions, &source.triangles).ok_or(AutoRetopoError::Degenerate)?;
        let island_at =
            |point: Vec3| lookup.closest(point, f32::INFINITY).map(|hit| vertex_island[hit.vertices[0] as usize]);
        for constraint in options.orientation_constraints {
            if let Some(island) = island_at(constraint.position) {
                inputs[island].orientation_constraints.push(constraint);
            }
        }
        for point in options.singularity_attractors {
            if let Some(island) = island_at(point) {
                inputs[island].singularity_attractors.push(point);
            }
        }
    }

    let mut parts = Vec::with_capacity(count as usize);
    let mut diagonals = EdgeSet::new();
    let mut groups = Vec::new();
    let mut offset = 0;
    let mut adaptivity_retries = 0;
    let mut shared_grid_islands = 0;
    for (((id, shell), mut options), target) in shells.into_iter().zip(inputs).zip(targets) {
        options.target_faces = target;
        let uniform_group = shell
            .groups
            .first()
            .copied()
            .filter(|group| options.transfer_attributes && shell.groups.iter().all(|id| id == group));
        let shell = Mesh::from_data(shell);
        let result = rebuild(&shell, options.clone())
            .or_else(|reason| {
                if options.adaptivity <= 0.0 {
                    return Err(reason);
                }
                // A small face budget can leave too little room for the
                // requested density variation. Retry only this island and
                // keep its guides, mask and topology checks.
                options.adaptivity = 0.0;
                let result = rebuild(&shell, options).or(Err(reason))?;
                adaptivity_retries += 1;
                Ok(result)
            })
            .map_err(|reason| AutoRetopoError::IslandFailed { island: id + 1, reason: Box::new(reason) })?;
        shared_grid_islands += result.shared_grid_islands;
        let mesh = result.mesh;
        diagonals.extend(mesh.quad_diagonals_ref().iter().map(|edge| edge.map(|v| v + offset)));
        offset += mesh.vertex_count() as u32;
        let mut data = mesh.to_data();
        // The shells belong to one piece, where face group identifiers can
        // intentionally span multiple islands.
        if let Some(group) = uniform_group {
            data.groups.fill(group);
        }
        groups.append(&mut data.groups);
        parts.push(data);
    }
    let mut data = MeshData::join(&parts);
    data.groups = groups;
    let mesh = mesh_from_triangles_and_diagonals(data, diagonals);
    Ok(AutoRetopoResult {
        mesh,
        method: AutoRetopoMethod::ClosedIslands { count, adaptivity_retries },
        shared_grid_islands,
    })
}

fn face_targets(areas: impl Iterator<Item = f64> + Clone, target: u32, count: u32, reserve: u32) -> Vec<u32> {
    let total_area: f64 = areas.clone().sum();
    let extras = target - reserve * count;
    let mut area = 0.0;
    let mut assigned = 0;
    areas
        .enumerate()
        .map(|(index, part)| {
            area += part;
            let cumulative =
                if index + 1 == count as usize { extras } else { (extras as f64 * area / total_area).round() as u32 };
            let faces = reserve + (cumulative - assigned);
            assigned = cumulative;
            faces
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auto_retopo::{OrientationConstraint, auto_retopo_with_report, closed_euler};
    use oxy_mesh::primitives;

    #[test]
    fn remesh_keeps_a_small_island_and_the_main_opening() {
        let torus = primitives::torus(60, 24, 1.0, 0.28);
        let mut small = primitives::cube(10, 0.20).to_data();
        for point in &mut small.positions {
            point.x += 1.40;
        }
        let mut data = MeshData::join(&[torus.to_data(), small]);
        data.groups.fill(11);
        let source = Mesh::from_data(data);
        let target_faces = 1_200;
        let out = auto_retopo_with_report(
            &source,
            AutoRetopoOptions {
                target_faces,
                orientation_constraints: vec![OrientationConstraint { position: 1.28 * Vec3::X, direction: Vec3::Z }],
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(out.method, AutoRetopoMethod::ClosedIslands { count: 2, adaptivity_retries: 0 });
        let (quads, triangles) = out.mesh.quad_and_triangle_counts();
        assert_eq!(triangles, 0);
        assert!(quads.abs_diff(target_faces as usize) < 180, "{quads}");
        assert!(out.mesh.groups().iter().all(|&id| id == 11));
        assert!(crate::check_watertight(&out.mesh));
        assert_eq!(closed_euler(&out.mesh), closed_euler(&source));
        let shells = out.mesh.split_by(&out.mesh.island_ids());
        assert_eq!(shells.len(), 2);
        assert!(shells.iter().any(|(_, shell)| shell.positions.iter().all(|p| p.x > 1.29)));
        assert!(out.mesh.raycast(Vec3::Y * 3.0, Vec3::NEG_Y).is_none());
    }

    #[test]
    fn face_budget_reserves_space_for_every_island() {
        assert_eq!(face_targets([0.001, 0.999].into_iter(), 100, 2, MIN_FACES), [16, 84]);
        assert_eq!(face_targets([1.0, 1.0, 1.0].into_iter(), 100, 3, MIN_FACES), [33, 34, 33]);
    }
}
