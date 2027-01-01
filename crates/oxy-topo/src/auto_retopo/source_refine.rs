//! Refine an existing closed polygon surface when rebuilding would change its topology.

use super::{AutoRetopoOptions, Sizing, mesh_from_triangles_and_diagonals, split_polygons};
use glam::Vec2;
use oxy_mesh::Mesh;
use std::collections::HashMap;

mod strips;

struct Quad {
    grid: [usize; 2],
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

    // Express the target in units of two extra quads, the cost of
    // splitting the two triangles separately instead of a 2x2 grid.
    // Whole strips can then use this budget before individual splits.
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
        quads.push(Quad { grid: [2, 2], corners, triangles: [first, second], demand: area * rate * rate });
    }
    quads.sort_unstable_by_key(|quad| quad.corners);
    // Spend the first available splits on folds. Hiding a right angle
    // (or worse) inside a child quad would leave it doubled back on itself.
    let mut splits = quads.len() - pairs;
    quads.retain(|quad| {
        if splits > 0 {
            let [a, b] = quad.triangles.map(|face| source.face_normal_unnormalized(face));
            if a.dot(b) <= 0.0 {
                splits -= 1;
                return false;
            }
        }
        true
    });
    let remaining = strips::plan(source, &mut quads, splits);
    let grids: Vec<_> = quads.extract_if(.., |q| q.grid != [2, 2]).collect();
    if remaining > 0 {
        let keep = quads.len() - remaining;
        quads
            .select_nth_unstable_by(keep, |a, b| a.demand.total_cmp(&b.demand).then_with(|| a.corners.cmp(&b.corners)));
        quads.truncate(keep);
        quads.sort_unstable_by_key(|quad| quad.corners);
    }
    occupied.fill(false);
    for quad in quads.iter().chain(&grids) {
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
    let triangle_faces = source.triangles.iter().zip(&occupied).filter(|(_, paired)| !**paired).map(|(face, _)| {
        let [a, b, c] = face.map(|v| source.positions[v as usize]);
        (face.as_slice(), (a + b + c) / 3.0)
    });
    let mut midpoints = HashMap::new();
    let (mut data, mut diagonals) = if quads.is_empty() && !occupied.contains(&false) {
        (super::mesh_data_from(source.positions.clone(), Vec::new()), Default::default())
    } else {
        split_polygons(&source.positions, quad_faces.chain(triangle_faces), &mut midpoints).ok()?
    };
    if source.has_uvs() {
        data.uv.reserve(data.triangles.len());
        for quad in &quads {
            quad_uvs(source, quad, &mut data.uv);
        }
        for (&[a, b, c], paired) in source.uvs().iter().zip(occupied) {
            if !paired {
                let center = (a + b + c) / 3.0;
                split_uvs(&[[a, b, center], [b, c, center], [c, a, center]], &mut data.uv);
            }
        }
    }
    if !grids.is_empty() {
        let mut output = strips::Grids {
            data: &mut data,
            diagonals: &mut diagonals,
            midpoints: &mut midpoints,
            thirds: HashMap::new(),
        };
        for quad in &grids {
            output.append(source, quad);
        }
        data.mask.resize(data.positions.len(), 0.);
        data.color.resize(data.positions.len(), oxy_mesh::WHITE);
        data.groups.resize(data.triangles.len(), 0);
        data.hidden.resize(data.triangles.len(), false);
    }
    if !source.uv_seams().is_empty() {
        // The diagonal of a paired quad is split at its face point rather
        // than through the shared edge midpoint table.
        for (quad, triangles) in quads.iter().zip(data.triangles.as_chunks::<8>().0) {
            let [a, _, b, _] = quad.corners;
            midpoints.insert([a, b], triangles[0][2]);
        }
        data.uv_seams = source
            .uv_seams()
            .iter()
            .filter_map(|edge| midpoints.get(edge).map(|&mid| [[edge[0], mid], [mid, edge[1]]]))
            .flatten()
            .collect();
    }
    Some(mesh_from_triangles_and_diagonals(data, diagonals))
}

fn quad_uvs(source: &Mesh, quad: &Quad, output: &mut Vec<[Vec2; 3]>) {
    let [a, d, b, c] = quad.corners;
    let [first, second] = quad.triangles.map(|face| face as usize);
    let uv = |face: usize, vertex: u32| {
        let triangle = source.triangles[face];
        source.uvs()[face][triangle.iter().position(|&v| v == vertex).expect("vertex belongs to the paired triangle")]
    };
    let [a0, b0, c0] = [a, b, c].map(|vertex| uv(first, vertex));
    let [a1, d1, b1] = [a, d, b].map(|vertex| uv(second, vertex));
    // Evaluate the diagonal midpoint on each side independently. Even an
    // edge inside an authored quad can be a discontinuity in corner UVs.
    let center0 = a0.lerp(b0, 0.5);
    let center1 = a1.lerp(b1, 0.5);
    split_uvs(&[[a1, d1, center1], [d1, b1, center1], [b0, c0, center0], [c0, a0, center0]], output);
}

fn split_uvs(sides: &[[Vec2; 3]], output: &mut Vec<[Vec2; 3]>) {
    // Match the two triangles emitted at each corner by split_polygons.
    for (&[a, b, center], &[previous, at_corner, previous_center]) in
        sides.iter().zip(sides.iter().cycle().skip(sides.len() - 1))
    {
        output.push([a, a.lerp(b, 0.5), center]);
        output.push([at_corner, previous_center, previous.lerp(at_corner, 0.5)]);
    }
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

    fn warped_islands() -> Mesh {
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
        mesh_from_triangles_and_diagonals(MeshData::join(&[body.to_data(), accessory]), diagonals)
    }

    #[test]
    fn closed_strip_adds_a_row_without_new_junctions() {
        let source = primitives::quad_sphere(4, 1.0);
        source.set_ngon_edges(Default::default());
        // A strip across four cube sides contains 16 original quads.
        let target_faces = (4 * source.quad_count() + 2 * 16) as u32;
        let opts = AutoRetopoOptions { target_faces, ..Default::default() };
        let sizing = Sizing::new(&source, true, source.surface_area(), &opts);
        let result = refine(&source, &sizing, pair_budget(&source, &opts).unwrap()).unwrap();
        assert_eq!(result.quad_and_triangle_counts(), (target_faces as usize, 0));
        assert!(crate::check_watertight(&result));
        let irregular = (0..result.vertex_count() as u32).filter(|&i| result.polygon_neighbors(i).len() != 4).count();
        assert_eq!(irregular, 8, "only the original cube corners should interrupt rows");
    }

    #[test]
    fn partial_budgets_and_blocked_strips_preserve_topology() {
        let mut source = primitives::quad_sphere(2, 1.0);
        source.set_ngon_edges(Default::default());
        for blocked in [false, true] {
            if blocked {
                for edge in source.quad_diagonals() {
                    assert!(source.set_uv_seam(edge, true));
                }
            }
            let opts = AutoRetopoOptions::default();
            let sizing = Sizing::new(&source, true, source.surface_area(), &opts);
            let n = source.quad_count();
            for extra in 0..=n {
                let out = refine(&source, &sizing, n - extra).unwrap();
                assert_eq!(out.quad_and_triangle_counts(), (4 * n + 2 * extra, 0));
                assert!(crate::check_watertight(&out));
                assert_eq!(closed_euler(&out), closed_euler(&source));
                assert_eq!(out.uv_seams().len(), 2 * source.uv_seams().len());
            }
        }
    }

    #[test]
    fn dense_refinement_keeps_both_closed_islands_and_their_warped_surface() {
        let source = warped_islands();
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

    #[test]
    fn refinement_keeps_per_corner_uvs_and_splits_marked_seams() {
        let mut source = warped_islands();
        // Give each triangle its own chart, including the two sides of a
        // stored quad diagonal. The chart origin encodes the parent face.
        let mut uvs: Vec<_> = (0..source.triangle_count())
            .map(|face| {
                let origin = Vec2::new(4.0 * face as f32, -2.0);
                [origin, origin + Vec2::X, origin + Vec2::Y]
            })
            .collect();
        assert!(source.swap_uvs(&mut uvs));
        let diagonal = *source.quad_diagonals_ref().iter().min().unwrap();
        let side = source.triangles[0]
            .into_iter()
            .zip(source.triangles[0].into_iter().cycle().skip(1))
            .map(|(a, b)| [a.min(b), a.max(b)])
            .find(|&edge| !source.is_inner_edge(edge))
            .unwrap();
        for edge in [diagonal, side] {
            assert!(source.set_uv_seam(edge, true));
        }
        for multiplier in [4, 5, 6] {
            let options =
                AutoRetopoOptions { target_faces: source.quad_count() as u32 * multiplier, ..Default::default() };
            let result = auto_retopo_with_report(&source, options).unwrap();
            assert_eq!(result.method, AutoRetopoMethod::SourceRefinement);
            let mesh = &result.mesh;
            assert_eq!(mesh.uvs().len(), mesh.triangle_count());
            for (i, (&face, &uv)) in mesh.triangles.iter().zip(mesh.uvs()).enumerate() {
                let source_face = (uv[0].x / 4.0).floor() as usize;
                let child_normal = mesh.face_normal_unnormalized(i as u32);
                assert!(child_normal.dot(source.face_normal_unnormalized(source_face as u32)) > 0.0);
                let [a, b, c] = source.triangles[source_face].map(|v| source.positions[v as usize]);
                for (vertex, uv) in face.into_iter().zip(uv) {
                    assert_eq!((uv.x / 4.0).floor() as usize, source_face);
                    let local = uv - source.uvs()[source_face][0];
                    let expected = a + local.x * (b - a) + local.y * (c - a);
                    assert!(expected.distance(mesh.positions[vertex as usize]) < 0.0001);
                }
            }
            assert_eq!(mesh.uv_seams().len(), 4);
            for edge in [diagonal, side] {
                let [a, b] = edge.map(|v| source.positions[v as usize]);
                let mid = (a + b) * 0.5;
                for start in [a, b] {
                    assert!(mesh.uv_seams().iter().any(|&edge| {
                        let endpoints = edge.map(|v| mesh.positions[v as usize]);
                        endpoints.contains(&start) && endpoints.contains(&mid)
                    }));
                }
            }
        }
    }
}
