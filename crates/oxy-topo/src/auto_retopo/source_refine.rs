//! Refine an existing closed polygon surface when rebuilding would change its topology.

use super::{AutoRetopoOptions, Sizing, mesh_from_triangles_and_diagonals, split_polygons};
use oxy_mesh::Mesh;

struct Quad {
    corners: [u32; 4],
    triangles: [u32; 2],
    demand: f32,
}

pub(super) fn pair_budget(source: &Mesh, options: &AutoRetopoOptions) -> Option<usize> {
    // This recovery preserves authored directions. Leave explicitly guided
    // remeshes to the solvers that can follow the requested direction.
    if !options.pure_quad || !options.orientation_constraints.is_empty() || !options.singularity_attractors.is_empty() {
        return None;
    }
    let (diagonals, _) = source.known_polygons()?;
    if diagonals.is_empty() {
        return None;
    }

    // A triangle refines to three quads. Keeping an authored pair together
    // gives four quads instead of six, so each pair adjusts the total by two.
    let triangle_quads = source.triangle_count().checked_mul(3)?;
    let target = options.target_faces.max(4) as usize;
    let pairs = triangle_quads.saturating_sub(target).div_ceil(2).min(diagonals.len()).min(source.triangle_count() / 2);
    ((triangle_quads - 2 * pairs).abs_diff(target) <= 1).then_some(pairs)
}

pub(super) fn refine(source: &Mesh, sizing: &Sizing<'_>, pairs: usize) -> Option<Mesh> {
    let (diagonals, _) = source.known_polygons()?;
    let frequency = sizing.frequencies(source);
    let mut occupied = vec![false; source.triangle_count()];
    let mut quads = Vec::with_capacity(diagonals.len());
    for &[a, b] in diagonals {
        let mut faces = source.vertex_triangles(a).into_iter().filter(|&t| source.triangles[t as usize].contains(&b));
        let (first, second) = (faces.next()?, faces.next()?);
        if faces.next().is_some() {
            return None;
        }
        let has_forward_edge = |face| {
            let vertices: [u32; 3] = source.triangles[face as usize];
            (0..3).any(|i| vertices[i] == a && vertices[(i + 1) % 3] == b)
        };
        let [first, second] = if has_forward_edge(first) { [first, second] } else { [second, first] };
        if !has_forward_edge(first) || has_forward_edge(second) {
            return None;
        }
        for triangle in [first, second] {
            if std::mem::replace(&mut occupied[triangle as usize], true) {
                return None;
            }
        }
        let opposite =
            |face: u32| source.triangles[face as usize].into_iter().find(|&vertex| vertex != a && vertex != b);
        let corners = [a, opposite(second)?, b, opposite(first)?];
        let area = source.face_normal_unnormalized(first).length() + source.face_normal_unnormalized(second).length();
        // Prefer keeping four quads on small faces and use six where there
        // is more area or the requested local density is higher.
        let rate = corners.iter().map(|&v| frequency.get(v as usize).copied().unwrap_or(1.0)).sum::<f32>() * 0.25;
        quads.push(Quad { corners, triangles: [first, second], demand: area * rate * rate });
    }
    if pairs < quads.len() {
        quads.select_nth_unstable_by(pairs, |a, b| {
            a.demand.total_cmp(&b.demand).then_with(|| a.corners.cmp(&b.corners))
        });
        quads.truncate(pairs);
    }
    quads.sort_unstable_by_key(|quad| quad.corners);
    occupied.fill(false);
    for quad in &quads {
        for triangle in quad.triangles {
            occupied[triangle as usize] = true;
        }
    }
    let quad_faces = quads.iter().map(|quad| {
        // On a warped quad the centroid can be off the original surface.
        // The shared diagonal's midpoint lets each output triangle stay
        // on one of the original triangles.
        let center = (source.positions[quad.corners[0] as usize] + source.positions[quad.corners[2] as usize]) * 0.5;
        (quad.corners.as_slice(), center)
    });
    let triangle_faces = source.triangles.iter().zip(occupied).filter(|(_, paired)| !paired).map(|(face, _)| {
        let [a, b, c] = face.map(|v| source.positions[v as usize]);
        (face.as_slice(), (a + b + c) / 3.0)
    });
    let (data, diagonals) = split_polygons(&source.positions, quad_faces.chain(triangle_faces)).ok()?;
    Some(mesh_from_triangles_and_diagonals(data, diagonals))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auto_retopo::{
        AutoRetopoMethod, OrientationConstraint, auto_retopo_with_report, closed_euler, component_tri_sizes,
    };
    use crate::transfer::SurfaceLookup;
    use glam::Vec3;
    use oxy_mesh::{MeshData, primitives};

    #[test]
    fn dense_refinement_keeps_both_closed_islands_and_their_warped_surface() {
        let mut body = primitives::quad_sphere(3, 1.0);
        let warped = body.positions.iter().map(|&p| p + Vec3::X * (0.45 * p.y * p.z)).collect();
        body.replace_positions(warped);
        let mut accessory = body.to_data();
        for p in &mut accessory.positions {
            *p = *p * 0.25 + Vec3::X * 2.0;
        }
        let diagonals = body
            .quad_diagonals_ref()
            .iter()
            .flat_map(|&edge| [edge, edge.map(|v| v + body.vertex_count() as u32)])
            .collect();
        let source = mesh_from_triangles_and_diagonals(MeshData::join(&[body.to_data(), accessory]), diagonals);
        let target_faces = 5 * source.quad_count() as u32;
        let mut options = AutoRetopoOptions { target_faces, adaptivity: 1.0, anisotropy: 1.0, ..Default::default() };
        let result = auto_retopo_with_report(&source, options.clone()).unwrap();
        assert_eq!(result.method, AutoRetopoMethod::SourceRefinement);
        assert_eq!(result.mesh.quad_and_triangle_counts(), (target_faces as usize, 0));
        assert!(crate::check_watertight(&result.mesh));
        assert_eq!(component_tri_sizes(&result.mesh).0, 2);
        assert_eq!(closed_euler(&result.mesh), closed_euler(&source));

        let lookup = SurfaceLookup::new(&source.positions, &source.triangles).unwrap();
        for &face in &result.mesh.triangles {
            let [a, b, c] = face.map(|v| result.mesh.positions[v as usize]);
            assert!(lookup.closest((a + b + c) / 3.0, 1e-5).is_some());
        }

        options.orientation_constraints.push(OrientationConstraint { position: Vec3::Y, direction: Vec3::X });
        assert!(pair_budget(&source, &options).is_none());
        options.orientation_constraints.clear();
        options.target_faces = source.quad_count() as u32;
        assert!(pair_budget(&source, &options).is_none());
    }
}
