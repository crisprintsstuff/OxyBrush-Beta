//! Recover a connected shell while keeping its single open rim.

use super::{
    AutoRetopoOptions, Extracted, Sizing, component_tri_sizes, covers_source_bounds, covers_source_samples,
    guide_pairs, mesh_from_polygons,
};
use oxy_mesh::{Aabb, Mesh, topo};
use std::borrow::Cow;
use std::collections::HashSet;

pub(super) struct Rim {
    vertices: Vec<u32>,
    bounds: Aabb,
    euler: i64,
}

impl Rim {
    pub(super) fn of(mesh: &Mesh) -> Option<Self> {
        let report = topo::inspect_import(mesh);
        let edges = report.topology.boundary_edge_count;
        if edges == 0
            || report.topology.non_manifold_edge_count != 0
            || report.inconsistent_winding_edges != 0
            || report.duplicate_triangles != 0
            || report.zero_area_triangles != 0
            || component_tri_sizes(mesh).0 != 1
        {
            return None;
        }
        let mut loops = topo::boundary_loops(&mesh.triangles);
        let vertices = loops.pop()?;
        if !loops.is_empty() || vertices.len() != edges || vertices.iter().collect::<HashSet<_>>().len() != edges {
            return None;
        }
        let bounds = Aabb::from_points(vertices.iter().map(|&v| mesh.positions[v as usize]));
        let triangle_edges = (mesh.triangle_count() + edges) / 2;
        Some(Self { vertices, bounds, euler: mesh.vertex_count() as i64 - triangle_edges as i64 })
    }

    pub(super) fn matches(&self, output: &Self, spacing: f32) -> bool {
        self.euler == output.euler
            && covers_source_bounds(self.bounds, output.bounds, spacing)
            && covers_source_bounds(output.bounds, self.bounds, spacing)
    }
}

pub(super) fn covers_shell(source: &Mesh, output: &Mesh, spacing: f32) -> bool {
    covers_source_bounds(source.bounds(), output.bounds(), spacing)
        && covers_source_bounds(output.bounds(), source.bounds(), spacing)
        && covers_source_samples(source, output, spacing)
        && covers_source_samples(output, source, spacing)
}

pub(super) fn recover(
    source: &Mesh,
    rim: &Rim,
    opts: &AutoRetopoOptions,
    spacing: f32,
    sizing: &Sizing<'_>,
    snap: impl Fn(&mut Mesh),
) -> Option<Mesh> {
    let target = opts.target_faces.max(4) as usize;
    let budget = if opts.pure_quad { target / 3 } else { target * 3 / 2 }.max(4);
    let mut input = Cow::Borrowed(source);
    while input.triangle_count() < budget {
        // Linear subdivision inserts points on the existing rim segments.
        input = Cow::Owned(topo::subdivide(&input, 0));
    }

    let make_candidate = |budget| {
        // Decimation fixes the boundary vertices. Pairing interior edges and
        // splitting polygons can then subdivide the rim without moving it.
        let cage = crate::decimate::with_density(&input, budget, sizing.frequencies(&input));
        let faces = guide_pairs::pair_cage_faces(&cage, opts.sharp_angle_deg)
            .unwrap_or_else(|| cage.triangles.iter().map(|tri| tri.to_vec()).collect());
        mesh_from_polygons(&Extracted { positions: cage.positions, faces }, opts.pure_quad).ok()
    };
    let mut output = make_candidate(budget)?;
    let faces = |mesh: &Mesh| mesh.triangle_count() - mesh.quad_diagonals_ref().len();
    let count = faces(&output);
    let adjusted = (budget.saturating_mul(target).div_ceil(count.max(1))).clamp(4, input.triangle_count().max(4));
    if count.abs_diff(target) > (target / 20).max(4)
        && adjusted != budget
        && let Some(next) = make_candidate(adjusted)
        && faces(&next).abs_diff(target) < count.abs_diff(target)
    {
        output = next;
    }
    let output_rim = Rim::of(&output)?;
    if faces(&output).abs_diff(target) > (target / 5).max(4) || !rim.matches(&output_rim, spacing) {
        return None;
    }
    if opts.snap_to_surface {
        let pinned: Vec<_> = output_rim.vertices.iter().map(|&v| (v as usize, output.positions[v as usize])).collect();
        if !guide_pairs::snap_without_flips(&mut output, |mesh| {
            snap(mesh);
            for &(index, point) in &pinned {
                mesh.positions[index] = point;
            }
            mesh.refresh_positions();
        }) {
            return None;
        }
    }
    covers_shell(source, &output, spacing).then_some(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auto_retopo_with_report;
    use glam::Vec3;

    fn half_sphere(segments: u32, rings: u32) -> Mesh {
        let sphere = oxy_mesh::primitives::uv_sphere(segments, rings, 1.0);
        let data =
            sphere.extract(|face| sphere.triangles[face].iter().all(|&v| sphere.positions[v as usize].y <= 1e-6));
        Mesh::from_data(data)
    }

    #[test]
    fn remesh_keeps_the_hemisphere_rim_open_at_a_thousand_faces() {
        let opts = AutoRetopoOptions { target_faces: 1000, ..Default::default() };
        for source in [half_sphere(24, 8), half_sphere(48, 24)] {
            let source_rim = Rim::of(&source).unwrap();
            let result = auto_retopo_with_report(&source, opts.clone()).expect("remesh the open half sphere");
            let output = result.mesh;
            let output_rim = Rim::of(&output).expect("one clean, connected rim");
            let (quads, tris) = output.quad_and_triangle_counts();
            assert!((800..=1200).contains(&quads), "{quads} quads via {:?}", result.method);
            assert_eq!(tris, 0);
            assert_eq!(output_rim.euler, source_rim.euler);
            assert!(output.raycast(-0.25 * Vec3::Y, Vec3::Y).is_none(), "the mouth was capped");
            let hit = output.raycast(Vec3::Y, -Vec3::Y).expect("the bowl still has a bottom");
            assert!(hit.point.y < -0.99);

            let source_points: Vec<_> = source_rim.vertices.iter().map(|&v| source.positions[v as usize]).collect();
            let edges = source_points.iter().zip(source_points.iter().cycle().skip(1));
            for &vertex in &output_rim.vertices {
                let point = output.positions[vertex as usize];
                assert!(
                    edges.clone().any(|(&a, &b)| {
                        let edge = b - a;
                        let t = ((point - a).dot(edge) / edge.length_squared()).clamp(0.0, 1.0);
                        point.distance_squared(a + edge * t) < 1e-10
                    }),
                    "rim point left the source border at {point}"
                );
            }
            for point in source_points {
                assert!(output_rim.vertices.iter().any(|&v| output.positions[v as usize] == point));
            }
        }
    }
}
