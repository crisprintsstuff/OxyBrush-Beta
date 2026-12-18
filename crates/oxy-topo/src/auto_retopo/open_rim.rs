//! Recover a connected shell while keeping its open rims.

use super::{
    AutoRetopoOptions, Extracted, Sizing, component_tri_sizes, covers_source_bounds, covers_source_samples,
    guide_pairs, mesh_from_polygons,
};
use glam::Vec3;
use oxy_mesh::{Aabb, Mesh, topo};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

pub(super) struct Rims {
    loops: Vec<Vec<u32>>,
    bounds: Aabb,
    euler: i64,
}

impl Rims {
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
        let loops = topo::boundary_loops(&mesh.triangles);
        let vertices = loops.iter().flatten().copied();
        if vertices.clone().count() != edges || vertices.clone().collect::<HashSet<_>>().len() != edges {
            return None;
        }
        let bounds = Aabb::from_points(vertices.map(|v| mesh.positions[v as usize]));
        let triangle_edges = (mesh.triangle_count() + edges) / 2;
        Some(Self { loops, bounds, euler: mesh.vertex_count() as i64 - triangle_edges as i64 })
    }

    pub(super) fn matches_field(&self, source: &Mesh, output_rims: &Self, output: &Mesh, spacing: f32) -> bool {
        if self.loops.len() > 1 {
            return self.preserves_rims(source, output_rims, output);
        }
        self.same_topology(output_rims)
            && covers_source_bounds(self.bounds, output_rims.bounds, spacing)
            && covers_source_bounds(output_rims.bounds, self.bounds, spacing)
    }

    fn same_topology(&self, output: &Self) -> bool {
        self.euler == output.euler && self.loops.len() == output.loops.len()
    }

    fn preserves_rims(&self, source: &Mesh, output_rims: &Self, output: &Mesh) -> bool {
        if !self.same_topology(output_rims) {
            return false;
        }
        // Trace each output rim through the original anchors. Bounds or a rim
        // count alone cannot tell nearby openings apart.
        let key = |v: Vec3| v.to_array().map(|x| if x == 0.0 { 0 } else { x.to_bits() });
        let mut anchors = HashMap::new();
        for (rim, vertices) in self.loops.iter().enumerate() {
            for (corner, &vertex) in vertices.iter().enumerate() {
                if anchors.insert(key(source.positions[vertex as usize]), (rim, corner)).is_some() {
                    return false;
                }
            }
        }
        let mut matched = vec![false; self.loops.len()];
        for vertices in &output_rims.loops {
            let corners: Vec<_> = vertices
                .iter()
                .enumerate()
                .filter_map(|(i, &v)| anchors.get(&key(output.positions[v as usize])).map(|&at| (i, at)))
                .collect();
            let Some(&(_, (rim, _))) = corners.first() else { return false };
            let original = &self.loops[rim];
            if corners.len() != original.len() || std::mem::replace(&mut matched[rim], true) {
                return false;
            }
            for (&(from, (rim_a, a)), &(to, (rim_b, b))) in corners.iter().zip(corners.iter().cycle().skip(1)) {
                if rim_a != rim || rim_b != rim || b != (a + 1) % original.len() {
                    return false;
                }
                let start = source.positions[original[a] as usize];
                let end = source.positions[original[b] as usize];
                let steps = (to + vertices.len() - from) % vertices.len();
                let points = (1..steps).map(|step| output.positions[vertices[(from + step) % vertices.len()] as usize]);
                if !follows_segment(start, end, points) {
                    return false;
                }
            }
        }
        true
    }
}

fn follows_segment(start: Vec3, end: Vec3, points: impl Iterator<Item = Vec3>) -> bool {
    let start = start.as_dvec3();
    let end = end.as_dvec3();
    let edge = end - start;
    let length_squared = edge.length_squared();
    // Midpoints are stored in f32. Allow for rounding at the rim's scale.
    let tolerance = 8.0 * f32::EPSILON as f64 * start.abs().max(end.abs()).max_element().max(edge.length());
    let mut previous = 0.0;
    for point in points {
        let offset = point.as_dvec3() - start;
        let along = offset.dot(edge) / length_squared;
        if !(previous < along && along < 1.0) || (offset - edge * along).length_squared() > tolerance * tolerance {
            return false;
        }
        previous = along;
    }
    true
}

pub(super) fn covers_shell(source: &Mesh, output: &Mesh, spacing: f32) -> bool {
    covers_source_bounds(source.bounds(), output.bounds(), spacing)
        && covers_source_bounds(output.bounds(), source.bounds(), spacing)
        && covers_source_samples(source, output, spacing)
        && covers_source_samples(output, source, spacing)
}

pub(super) fn recover(
    source: &Mesh,
    rims: &Rims,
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
    let output_rims = Rims::of(&output)?;
    if faces(&output).abs_diff(target) > (target / 5).max(4) || !rims.preserves_rims(source, &output_rims, &output) {
        return None;
    }
    if opts.snap_to_surface {
        let pinned: Vec<_> =
            output_rims.loops.iter().flatten().map(|&v| (v as usize, output.positions[v as usize])).collect();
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
            let source_rim = Rims::of(&source).unwrap();
            let result = auto_retopo_with_report(&source, opts.clone()).expect("remesh the open half sphere");
            let output = result.mesh;
            let output_rim = Rims::of(&output).expect("one clean, connected rim");
            let (quads, tris) = output.quad_and_triangle_counts();
            assert!((800..=1200).contains(&quads), "{quads} quads via {:?}", result.method);
            assert_eq!(tris, 0);
            assert_eq!(output_rim.euler, source_rim.euler);
            assert!(output.raycast(-0.25 * Vec3::Y, Vec3::Y).is_none(), "the mouth was capped");
            let hit = output.raycast(Vec3::Y, -Vec3::Y).expect("the bowl still has a bottom");
            assert!(hit.point.y < -0.99);

            assert_eq!(output_rim.loops.len(), 1);
            let source_points: Vec<_> = source_rim.loops[0].iter().map(|&v| source.positions[v as usize]).collect();
            let edges = source_points.iter().zip(source_points.iter().cycle().skip(1));
            for &vertex in &output_rim.loops[0] {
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
                assert!(output_rim.loops[0].iter().any(|&v| output.positions[v as usize] == point));
            }
        }
    }

    fn tube(height: f32) -> Mesh {
        let profile: Vec<_> = (0..=8).map(|row| (1.0, height * (row as f32 / 8.0 - 0.5))).collect();
        oxy_mesh::primitives::lathe(&profile, 32, false, false)
    }

    fn punched_sheet() -> Mesh {
        let plane = oxy_mesh::primitives::plane(24, 4.0);
        let mut sheet = plane.extract(|face| {
            let [a, b, c] = plane.triangles[face].map(|vertex| plane.positions[vertex as usize]);
            let center = (a + b + c) / 3.0;
            (center.x.abs() - 1.0).abs() >= 1.0 / 3.0 || center.z.abs() >= 1.0 / 3.0
        });
        for p in &mut sheet.positions {
            p.y = 0.1 * p.x * p.x + 0.06 * p.z * p.z;
        }
        Mesh::from_data(sheet)
    }

    #[test]
    fn remesh_preserves_both_ends_of_a_tube() {
        for height in [1.2, 0.04] {
            let source = tube(height);
            let out = remesh_open_shell(&source, 2);
            assert!(out.raycast(Vec3::ZERO, Vec3::Y).is_none(), "the top rim was capped");
            assert!(out.raycast(Vec3::ZERO, Vec3::NEG_Y).is_none(), "the bottom rim was capped");
            assert!(out.raycast(Vec3::ZERO, Vec3::X).is_some(), "the tube wall was lost");
        }
    }

    #[test]
    fn remesh_preserves_the_outside_rim_and_both_cutouts_of_a_curved_sheet() {
        let source = punched_sheet();
        let out = remesh_open_shell(&source, 3);
        for x in [-1.0, 1.0, 2.25] {
            assert!(out.raycast(Vec3::new(x, 1.0, 0.0), Vec3::NEG_Y).is_none(), "closed the opening at x={x}");
        }
        for x in [-1.75, 0.0, 1.75] {
            assert!(out.raycast(Vec3::new(x, 1.0, 0.0), Vec3::NEG_Y).is_some(), "lost the sheet at x={x}");
        }
    }

    #[test]
    fn a_nearby_displaced_rim_does_not_count_as_the_original() {
        let source = tube(0.04);
        let rims = Rims::of(&source).unwrap();
        let mut shifted = source.to_data();
        for &v in &rims.loops[0] {
            shifted.positions[v as usize].y += 0.001;
        }
        let shifted = Mesh::from_data(shifted);
        let shifted_rims = Rims::of(&shifted).unwrap();
        assert!(rims.same_topology(&shifted_rims));
        assert!(!rims.matches_field(&source, &shifted_rims, &shifted, 0.1));
    }

    fn remesh_open_shell(source: &Mesh, rim_count: usize) -> Mesh {
        let source_rims = Rims::of(source).unwrap();
        let opts = AutoRetopoOptions { target_faces: 1000, ..Default::default() };
        let result = auto_retopo_with_report(source, opts).expect("remesh the open shell");
        let output = result.mesh;
        let output_rims = Rims::of(&output).expect("clean, separate rims on one surface");
        assert_eq!(source_rims.loops.len(), rim_count);
        assert_eq!(output_rims.loops.len(), rim_count);
        assert!(source_rims.preserves_rims(source, &output_rims, &output));
        let (quads, tris) = output.quad_and_triangle_counts();
        assert!((800..=1200).contains(&quads), "{quads} quads via {:?}", result.method);
        assert_eq!(tris, 0);
        output
    }
}
