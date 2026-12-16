//! Pair adjacent triangles on a closed cage when field extraction cannot close.
use super::{AutoRetopoOptions, Extracted, Graph, Sizing, assign_constraints, component_tri_sizes, mesh_from_polygons};
use glam::{Quat, Vec3};
use oxy_mesh::Mesh;
use std::collections::HashMap;

pub(super) fn extract(source: &Mesh, opts: &AutoRetopoOptions, spacing: f32, sizing: &Sizing<'_>) -> Option<Mesh> {
    // Each triangle contributes at most three output quads, including when
    // no eligible neighbor can be paired. Simplify the source itself so
    // details do not have to survive another voxel grid.
    let budget = (opts.target_faces as usize / 3).max(8);
    let cage = if source.triangle_count() > budget {
        crate::decimate::with_density(source, budget, sizing.frequencies(source))
    } else {
        source.clone()
    };
    if cage.triangle_count() > budget * 2 || !crate::check_watertight(&cage) || component_tri_sizes(&cage).0 != 1 {
        return None;
    }
    let graph = Graph::from_mesh(&cage, opts.sharp_angle_deg);
    let pins = assign_constraints(&graph, &opts.orientation_constraints, spacing);
    if pins.is_empty() {
        return None;
    }
    let directions = nearby_directions(&graph, pins, spacing * 2.5);
    let mut incident = HashMap::with_capacity(cage.triangle_count() * 2);
    let mut candidates = Vec::new();
    let sharp = opts.sharp_angle_deg.clamp(0.0, 60.0).to_radians().cos();
    for (face, tri) in cage.triangles.iter().copied().enumerate() {
        for i in 0..3 {
            let [a, b, c] = [tri[i], tri[(i + 1) % 3], tri[(i + 2) % 3]];
            if let Some((other, d)) = incident.remove(&[b, a]) {
                let corners = [a, d, b, c];
                if let Some((quality, guided)) = pair_quality(&graph, &directions, corners, sharp) {
                    candidates.push((quality, face, other, corners, guided));
                }
            } else {
                incident.insert([a, b], (face, c));
            }
        }
    }
    candidates.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then_with(|| (a.1, a.2).cmp(&(b.1, b.2))));
    let mut used = vec![false; cage.triangle_count()];
    let mut faces = Vec::with_capacity(cage.triangle_count());
    let mut used_guides = false;
    for (_, a, b, corners, guided) in candidates {
        if !used[a] && !used[b] {
            used[a] = true;
            used[b] = true;
            used_guides |= guided;
            faces.push(corners.to_vec());
        }
    }
    if !used_guides {
        return None;
    }
    faces.extend(cage.triangles.iter().zip(used).filter(|(_, used)| !used).map(|(tri, _)| tri.to_vec()));
    let mesh = mesh_from_polygons(&Extracted { positions: cage.positions, faces }, opts.pure_quad).ok()?;
    crate::check_watertight(&mesh).then_some(mesh)
}

/// Carry a nearby pin along the cage's edges. This keeps a hint on its
/// surface when two sides of a thin cut are close together in world space.
fn nearby_directions(graph: &Graph, pins: HashMap<usize, Vec3>, reach: f32) -> Vec<Option<Vec3>> {
    let mut field = vec![None; graph.len()];
    for (i, direction) in pins {
        field[i] = Some((0.0, direction));
    }
    for _ in 0..3 {
        let mut next = field.clone();
        for (i, neighbors) in graph.neighbors.iter().enumerate() {
            let mut best = (next[i].map_or(reach, |(distance, _)| distance), usize::MAX);
            for &j in neighbors {
                let j = j as usize;
                if graph.crease_edges.contains(&[i.min(j) as u32, i.max(j) as u32]) {
                    continue;
                }
                let Some((distance, _)) = field[j] else { continue };
                let distance = distance + graph.positions[i].distance(graph.positions[j]);
                if (distance, j) < best {
                    best = (distance, j);
                }
            }
            if best.1 != usize::MAX {
                let j = best.1;
                let direction = Quat::from_rotation_arc(
                    graph.normals[j].normalize_or(Vec3::Y),
                    graph.normals[i].normalize_or(Vec3::Y),
                ) * field[j].unwrap().1;
                next[i] = Some((best.0, direction));
            }
        }
        field = next;
    }
    field.into_iter().map(|sample| sample.map(|(_, direction)| direction)).collect()
}

fn pair_quality(graph: &Graph, guides: &[Option<Vec3>], corners: [u32; 4], sharp: f32) -> Option<(f32, bool)> {
    let ids = corners.map(|v| v as usize);
    let p = ids.map(|i| graph.positions[i]);
    let n0 = (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero();
    let n1 = (p[2] - p[0]).cross(p[3] - p[0]).normalize_or_zero();
    let flatness = n0.dot(n1);
    if flatness < sharp {
        return None;
    }
    let normal = (n0 + n1).normalize_or_zero();
    let mut shape = 0.0;
    let mut alignment = 0.0;
    let mut samples = 0;
    for i in 0..4 {
        let incoming = (p[i] - p[(i + 3) % 4]).normalize_or_zero();
        let outgoing = (p[(i + 1) % 4] - p[i]).normalize_or_zero();
        if incoming.cross(outgoing).dot(normal) <= 0.0 {
            return None;
        }
        shape += (1.0 - incoming.dot(outgoing).abs()) * 0.25;
        if let Some(guide) = guides[ids[i]] {
            let across = graph.normals[ids[i]].cross(guide);
            let score = |edge: Vec3| edge.dot(guide).powi(2).max(edge.dot(across).powi(2));
            alignment += 0.5 * (score(incoming) + score(outgoing));
            samples += 1;
        }
    }
    // At a guide, choose the edges it can actually steer before considering
    // unpinned neighbors. The shape score breaks ties and keeps fair quads.
    let guided = samples > 0;
    let hint = if guided { alignment / samples as f32 } else { 0.0 };
    Some((2.0 * hint + 0.5 * shape + 0.25 * flatness, guided))
}

pub(super) fn snap_without_flips(mesh: &mut Mesh, snap: impl FnOnce(&mut Mesh)) -> bool {
    let normal = |tri: [u32; 3], positions: &[Vec3]| {
        let [a, b, c] = tri.map(|v| positions[v as usize]);
        (b - a).cross(c - a)
    };
    let before = mesh.positions.clone();
    snap(mesh);
    let mut reduce = vec![false; before.len()];
    for round in 0..=8 {
        let mut flipped = false;
        for &tri in &mesh.triangles {
            let alignment = normal(tri, &before).dot(normal(tri, &mesh.positions));
            if !alignment.is_finite() || alignment <= 0.0 {
                flipped = true;
                for vertex in tri {
                    reduce[vertex as usize] = true;
                }
            }
        }
        if !flipped {
            if round != 0 {
                mesh.refresh_positions();
            }
            return true;
        }
        if round == 8 {
            break;
        }
        // A midpoint or face point can snap past a neighbor at a sharp
        // rim. Shorten only the steps that participate in those faces.
        for (i, shorten) in reduce.iter_mut().enumerate() {
            if std::mem::take(shorten) {
                mesh.positions[i] = mesh.positions[i].lerp(before[i], 0.5);
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use crate::auto_retopo::{
        AutoRetopoMethod, AutoRetopoOptions, AutoRetopoResult, OrientationConstraint, auto_retopo_with_report,
    };
    use crate::sdf_model::{self, BrushOperation, BrushStroke, ChiselProfile, Operation, Primitive, Shape};
    use glam::Vec3;
    use oxy_mesh::Mesh;

    fn baked_sphere(strokes: &[BrushStroke]) -> Mesh {
        let sphere = Primitive { center: Vec3::ZERO, operation: Operation::Add, shape: Shape::Sphere { radius: 1.0 } };
        sdf_model::sculpted_mesh(&[sphere], strokes, 32).unwrap().unwrap()
    }

    fn front_surface(mesh: &Mesh, point: Vec3) -> Vec3 {
        mesh.raycast(point + Vec3::Z * 3.0, -Vec3::Z).unwrap().point
    }

    fn retopo(source: &Mesh, angle: f32, extra: Option<OrientationConstraint>) -> AutoRetopoResult {
        let (sine, cosine) = angle.sin_cos();
        let along = Vec3::new(cosine, sine, 0.0);
        let across = Vec3::new(-sine, cosine, 0.0);
        let guides = [-0.28, 0.2]
            .into_iter()
            .flat_map(|offset| {
                (0..8).map(move |i| {
                    let p = along * (-0.44 + i as f32 * 0.11) + across * offset;
                    let position = front_surface(source, p);
                    let direction = front_surface(source, p + along * 0.11) - position;
                    OrientationConstraint { position, direction }
                })
            })
            .chain(extra)
            .collect();
        let result = auto_retopo_with_report(
            source,
            AutoRetopoOptions {
                target_faces: 1600,
                iterations_per_level: 2,
                resample: false,
                orientation_constraints: guides,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(crate::check_watertight(&result.mesh));
        let (quads, standalone_triangles) = result.mesh.quad_and_triangle_counts();
        assert!(quads > 0);
        assert_eq!(standalone_triangles, 0);
        result
    }

    fn front_alignment(mesh: &Mesh, angle: f32) -> f32 {
        let mut sum = 0.0;
        let mut length = 0.0;
        for [a, b, c] in mesh.triangles.iter().copied() {
            for [u, v] in [[a, b], [b, c], [c, a]] {
                if u > v || mesh.is_inner_edge([u, v]) {
                    continue;
                }
                let (a, b) = (mesh.positions[u as usize], mesh.positions[v as usize]);
                let mid = (a + b) * 0.5;
                if mid.z < 0.8 || mid.x.abs() > 0.5 || mid.y.abs() > 0.5 {
                    continue;
                }
                let edge = b - a;
                let len = edge.length();
                // Fourfold symmetry counts either axis of the guide frame.
                sum += ((edge.y.atan2(edge.x) - angle) * 4.0).cos() * len;
                length += len;
            }
        }
        sum / length
    }

    #[test]
    fn rotated_guides_steer_closed_quads_on_a_baked_sphere() {
        let source = baked_sphere(&[]);
        let angles = [0.05, 0.66];
        let meshes = angles.map(|angle| {
            let result = retopo(&source, angle, None);
            assert!(matches!(result.method, AutoRetopoMethod::RadialCharts { .. }), "{:?}", result.method);
            result.mesh
        });
        for i in 0..2 {
            let aligned = front_alignment(&meshes[i], angles[i]);
            let other = front_alignment(&meshes[1 - i], angles[i]);
            assert!(aligned > other + 0.08, "{aligned} vs {other} at {}", angles[i]);
        }
    }

    #[test]
    fn guided_quads_preserve_a_thin_groove_on_a_baked_sphere() {
        let points: Vec<_> = [-0.6_f32, -0.45, -0.3, -0.15, 0.0, 0.15, 0.3, 0.45, 0.6]
            .map(|x| Vec3::new(x, -0.34, (1.0 - x * x - 0.34 * 0.34).sqrt()))
            .into();
        let mut groove = BrushStroke::new(BrushOperation::Chisel(ChiselProfile::VGroove), 0.11, 0.89, points.clone());
        groove.normals = points;
        let source = baked_sphere(&[groove]);
        let result = retopo(&source, 0.66, None);
        assert!(matches!(result.method, AutoRetopoMethod::RadialCharts { .. }), "{:?}", result.method);
        let output = result.mesh;
        for x in [-0.4_f32, -0.2, 0.0, 0.2, 0.4] {
            let query = Vec3::new(x, -0.34, 0.0);
            let before = front_surface(&source, query).z;
            let after = front_surface(&output, query).z;
            let uncut = (1.0 - x * x - 0.34 * 0.34).sqrt();
            assert!(uncut - before > 0.06, "fixture must have a groove");
            assert!((before - after).abs() < 0.025, "groove depth changed at {x}");
        }
    }

    #[test]
    fn guide_pairing_can_handle_guides_on_opposite_sides() {
        let source = baked_sphere(&[]);
        let back = OrientationConstraint { position: Vec3::NEG_Z, direction: Vec3::X * 0.12 };
        let result = retopo(&source, 0.66, Some(back));
        assert!(matches!(result.method, AutoRetopoMethod::GuidePairs { .. }), "{:?}", result.method);
    }
}
