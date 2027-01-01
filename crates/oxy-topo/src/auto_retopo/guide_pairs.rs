//! Pair adjacent triangles on a source cage when field extraction cannot fit.
use super::{AutoRetopoOptions, Extracted, Graph, Sizing, assign_constraints, component_tri_sizes, mesh_from_polygons};
use glam::{Quat, Vec3};
use oxy_mesh::Mesh;
use std::collections::HashMap;

pub(super) fn extract(
    source: &Mesh,
    opts: &AutoRetopoOptions,
    spacing: f32,
    sizing: &Sizing<'_>,
    budget: usize,
) -> Option<Mesh> {
    // Simplify the source itself so details do not have to survive another
    // voxel grid.
    let cage = if source.triangle_count() > budget {
        crate::decimate::with_density(source, budget, sizing.frequencies(source))
    } else {
        source.clone()
    };
    if cage.triangle_count() > budget * 2 || !crate::check_watertight(&cage) || component_tri_sizes(&cage).0 != 1 {
        return None;
    }
    let faces = if opts.orientation_constraints.is_empty() {
        pair_cage_faces(&cage, opts.sharp_angle_deg)
    } else {
        pair_guided_cage_faces(&cage, opts, spacing)
    }?;
    let mesh = mesh_from_polygons(&Extracted { positions: cage.positions, faces }, opts.pure_quad).ok()?;
    crate::check_watertight(&mesh).then_some(mesh)
}

pub(super) fn pair_cage_faces(cage: &Mesh, sharp_angle: f32) -> Option<Vec<Vec<u32>>> {
    pair_faces(cage, &[], &[], sharp_angle)
}

pub(super) fn pair_guided_cage_faces(cage: &Mesh, opts: &AutoRetopoOptions, spacing: f32) -> Option<Vec<Vec<u32>>> {
    let graph = Graph::from_mesh(cage, opts.sharp_angle_deg);
    let pins = assign_constraints(&graph, &opts.orientation_constraints, spacing);
    if pins.is_empty() {
        return None;
    }
    let directions: Vec<_> = nearby_directions(&graph, pins, spacing * 2.5, 3)
        .into_iter()
        .map(|sample| sample.map(|(_, direction)| direction))
        .collect();
    pair_faces(cage, &graph.normals, &directions, opts.sharp_angle_deg)
}

/// Turn interior quad edges toward the guide frame when pairing alone cannot
/// change the directions of the source edges. The caller projects the result
/// and checks for folds before accepting it.
pub(super) fn align_cage(
    mesh: &Mesh,
    opts: &AutoRetopoOptions,
    spacing: f32,
    fixed_vertices: impl Iterator<Item = u32>,
) -> Option<Vec<Vec3>> {
    let graph = Graph::from_mesh(mesh, opts.sharp_angle_deg);
    let pins = assign_constraints(&graph, &opts.orientation_constraints, spacing);
    if pins.is_empty() {
        return None;
    }
    let reach = spacing * 3.0;
    let directions = nearby_directions(&graph, pins.clone(), reach, 8);
    let mut movable: Vec<_> = directions.iter().map(Option::is_some).collect();
    for vertex in fixed_vertices {
        movable[vertex as usize] = false;
    }
    if !movable.iter().any(|&can_move| can_move) {
        return None;
    }

    let mut edges = Vec::new();
    let mut weights = vec![0.0; mesh.vertex_count()];
    for a in 0..mesh.vertex_count() {
        for &b in &mesh.polygon_neighbors(a as u32) {
            let b = b as usize;
            if b <= a || !(movable[a] || movable[b]) {
                continue;
            }
            let edge = mesh.positions[b] - mesh.positions[a];
            let normal = (graph.normals[a] + graph.normals[b]).normalize_or_zero();
            let (target, weight) = directions[a].zip(directions[b]).map_or((edge, 1.0), |((da, guide), (db, _))| {
                let Some(along) = (guide - guide.dot(normal) * normal).try_normalize() else { return (edge, 1.0) };
                let across = normal.cross(along);
                let axis = if edge.dot(along).abs() > edge.dot(across).abs() { along } else { across };
                let height = edge.dot(normal) * normal;
                let strength = 1.0 - (da + db) / (2.0 * reach);
                let aligned = height + axis * (edge - height).length().copysign(edge.dot(axis));
                // Give the guide the strongest pull near its samples and a
                // softer transition into the surrounding cage.
                (aligned, 1.0 + 15.0 * strength.powi(4))
            });
            edges.push((a, b, target, weight));
            weights[a] += weight;
            weights[b] += weight;
        }
    }
    let anchors = guide_rotation_anchors(mesh, &graph, &directions, &pins, reach);
    for (i, &(_, weight)) in anchors.iter().enumerate() {
        weights[i] += weight;
    }
    let mut positions = mesh.positions.clone();
    let mut corrections = vec![Vec3::ZERO; mesh.vertex_count()];
    for _ in 0..64 {
        corrections.fill(Vec3::ZERO);
        for &(a, b, target, weight) in &edges {
            let error = (positions[b] - positions[a] - target) * weight;
            corrections[a] += error;
            corrections[b] -= error;
        }
        for (i, position) in positions.iter_mut().enumerate() {
            if movable[i] && weights[i] > 0.0 {
                let (anchor, weight) = anchors[i];
                corrections[i] += (anchor - *position) * weight;
                let delta = *position - mesh.positions[i] + corrections[i] * (0.6 / weights[i]);
                *position = mesh.positions[i] + delta.clamp_length_max(spacing);
            }
        }
    }
    Some(positions)
}

/// Give each connected guide region a common center of rotation. Position
/// targets near the guides resist the opposing pulls of an undisturbed grid.
fn guide_rotation_anchors(
    mesh: &Mesh,
    graph: &Graph,
    directions: &[Option<(f32, Vec3)>],
    pins: &HashMap<usize, Vec3>,
    reach: f32,
) -> Vec<(Vec3, f32)> {
    let mut unseen: Vec<_> = directions.iter().map(Option::is_some).collect();
    let mut anchors = vec![(Vec3::ZERO, 0.0); mesh.vertex_count()];
    let mut region = Vec::new();
    for start in 0..mesh.vertex_count() {
        if !std::mem::replace(&mut unseen[start], false) {
            continue;
        }
        region.clear();
        region.push(start);
        let mut i = 0;
        while i < region.len() {
            let a = region[i] as u32;
            for &b in &graph.neighbors[a as usize] {
                if !graph.crease_edges.contains(&[a.min(b), a.max(b)])
                    && std::mem::replace(&mut unseen[b as usize], false)
                {
                    region.push(b as usize);
                }
            }
            i += 1;
        }
        let (sum, count) = region
            .iter()
            .filter(|v| pins.contains_key(v))
            .fold((Vec3::ZERO, 0), |(sum, n), &v| (sum + mesh.positions[v], n + 1));
        if count == 0 {
            continue;
        }
        let center = sum / count as f32;
        for &v in &region {
            let (distance, guide) = directions[v].unwrap();
            let point = mesh.positions[v];
            let normal = graph.normals[v];
            let axis = mesh
                .polygon_neighbors(v as u32)
                .iter()
                .filter_map(|&n| {
                    let edge = mesh.positions[n as usize] - point;
                    (edge - normal * edge.dot(normal)).try_normalize()
                })
                .max_by(|a, b| a.dot(guide).abs().total_cmp(&b.dot(guide).abs()));
            if let Some(axis) = axis {
                let axis = axis * 1.0_f32.copysign(axis.dot(guide));
                let offset = point - center;
                let tangent = offset - normal * offset.dot(normal);
                let rotated = Quat::from_rotation_arc(axis, guide) * tangent;
                anchors[v] = (point + rotated - tangent, 18.0 * (1.0 - distance / reach).powi(4));
            }
        }
    }
    anchors
}

struct Pair {
    faces: [usize; 2],
    corners: [u32; 4],
    quality: f32,
    guided: bool,
}

impl Pair {
    fn other(&self, face: usize) -> usize {
        self.faces[0] ^ self.faces[1] ^ face
    }
}

fn pair_faces(cage: &Mesh, normals: &[Vec3], directions: &[Option<Vec3>], sharp_angle: f32) -> Option<Vec<Vec<u32>>> {
    let mut incident = HashMap::with_capacity(cage.triangle_count() * 2);
    let mut candidates = Vec::new();
    let sharp = sharp_angle.clamp(0.0, 60.0).to_radians().cos();
    for (face, tri) in cage.triangles.iter().copied().enumerate() {
        for i in 0..3 {
            let [a, b, c] = [tri[i], tri[(i + 1) % 3], tri[(i + 2) % 3]];
            if let Some((other, d)) = incident.remove(&[b, a]) {
                let corners = [a, d, b, c];
                if let Some((quality, guided)) = pair_quality(&cage.positions, normals, directions, corners, sharp) {
                    candidates.push(Pair { faces: [face, other], corners, quality, guided });
                }
            } else {
                incident.insert([a, b], (face, c));
            }
        }
    }
    candidates.sort_unstable_by(|a, b| b.quality.total_cmp(&a.quality).then_with(|| a.faces.cmp(&b.faces)));
    let mut matches = match_faces(cage.triangle_count(), &candidates);
    if incident.is_empty() && matches.contains(&None) {
        balance_pairs(cage, &candidates, &mut matches);
    }
    let used_guides = matches.iter().flatten().any(|&pair| candidates[pair].guided);
    if (!directions.is_empty() && !used_guides) || matches.iter().all(Option::is_none) {
        return None;
    }
    let faces = matches
        .iter()
        .enumerate()
        .filter_map(|(i, pair)| match pair {
            Some(pair) => {
                let candidate = &candidates[*pair];
                (candidate.faces[0] == i).then(|| candidate.corners.to_vec())
            }
            None => Some(cage.triangles[i].to_vec()),
        })
        .collect();
    Some(faces)
}

fn match_faces(count: usize, candidates: &[Pair]) -> Vec<Option<usize>> {
    let mut matched = vec![None; count];
    let mut neighbors = vec![[usize::MAX; 3]; count];
    for (i, pair) in candidates.iter().enumerate() {
        let [a, b] = pair.faces;
        for face in [a, b] {
            if let Some(slot) = neighbors[face].iter_mut().find(|slot| **slot == usize::MAX) {
                *slot = i;
            }
        }
        if matched[a].is_none() && matched[b].is_none() {
            matched[a] = Some(i);
            matched[b] = Some(i);
        }
    }
    // Pair two leftover triangles through one already matched pair. Both
    // replacement quads passed the same shape and crease tests as the first
    // pass. Keep guide coverage when the old pair was guided.
    for a in 0..count {
        if matched[a].is_some() {
            continue;
        }
        let mut best: Option<(f32, [usize; 5])> = None;
        for &ab in neighbors[a].iter().take_while(|&&i| i != usize::MAX) {
            let b = candidates[ab].other(a);
            let Some(bc) = matched[b] else { continue };
            let c = candidates[bc].other(b);
            for &cd in neighbors[c].iter().take_while(|&&i| i != usize::MAX) {
                let d = candidates[cd].other(c);
                if d == a || matched[d].is_some() {
                    continue;
                }
                if candidates[bc].guided && !candidates[ab].guided && !candidates[cd].guided {
                    continue;
                }
                let gain = candidates[ab].quality + candidates[cd].quality - candidates[bc].quality;
                if gain > 0.0 && best.is_none_or(|(score, ..)| gain > score) {
                    best = Some((gain, [ab, b, c, cd, d]));
                }
            }
        }
        if let Some((_, [ab, b, c, cd, d])) = best {
            matched[a] = Some(ab);
            matched[b] = Some(ab);
            matched[c] = Some(cd);
            matched[d] = Some(cd);
        }
    }
    matched
}

/// A leftover triangle can trade places with a neighboring quad. The two
/// possible diagonals share one endpoint, so only two degrees change. Restore
/// a three-way corner and remove one edge from a five-way corner without
/// changing the budget or crossing a crease. Keep the entire guide band fixed.
fn balance_pairs(cage: &Mesh, candidates: &[Pair], matched: &mut [Option<usize>]) {
    // On a closed triangle fan, incident triangle count equals edge degree.
    // Each paired diagonal removes one edge from both of its endpoints.
    let mut degree = vec![0i32; cage.vertex_count()];
    for (face, tri) in cage.triangles.iter().enumerate() {
        for &v in tri {
            degree[v as usize] += 1;
        }
        if let Some(id) = matched[face] {
            let pair = &candidates[id];
            if pair.faces[0] == face {
                let [a, _, b, _] = pair.corners;
                degree[a as usize] -= 1;
                degree[b as usize] -= 1;
            }
        }
    }

    // Candidates are already ordered by decreasing quality. Only accept a
    // close alternative, so fixing a pole cannot justify a skinny quad.
    for (id, next) in candidates.iter().enumerate() {
        let [a, b] = next.faces;
        let old = match (matched[a], matched[b]) {
            (None, Some(old)) | (Some(old), None) => &candidates[old],
            _ => continue,
        };
        if next.guided || old.guided || next.quality + 0.04 < old.quality {
            continue;
        }
        let [x, _, y, _] = old.corners;
        let [u, _, v, _] = next.corners;
        let restored = if x == u || x == v { y } else { x } as usize;
        let removed = if u == x || u == y { v } else { u } as usize;
        if degree[restored] == 3 && degree[removed] == 5 {
            degree[restored] = 4;
            degree[removed] = 4;
            for face in old.faces {
                matched[face] = None;
            }
            matched[a] = Some(id);
            matched[b] = Some(id);
        }
    }
}

/// Carry a nearby pin along the cage's edges. This keeps a hint on its
/// surface when two sides of a thin cut are close together in world space.
fn nearby_directions(graph: &Graph, pins: HashMap<usize, Vec3>, reach: f32, rounds: usize) -> Vec<Option<(f32, Vec3)>> {
    let mut field = vec![None; graph.len()];
    for (i, direction) in pins {
        field[i] = Some((0.0, direction));
    }
    for _ in 0..rounds {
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
    field
}

pub(super) fn pair_quality(
    positions: &[Vec3],
    normals: &[Vec3],
    guides: &[Option<Vec3>],
    corners: [u32; 4],
    sharp: f32,
) -> Option<(f32, bool)> {
    let ids = corners.map(|v| v as usize);
    let p = ids.map(|i| positions[i]);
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
        if let Some(&guide) = guides.get(ids[i]).and_then(Option::as_ref) {
            let across = normals[ids[i]].cross(guide);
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

    #[test]
    fn trading_an_unpaired_triangle_regularizes_two_corners_without_losing_a_quad() {
        use super::{Pair, balance_pairs, match_faces};

        // A pentagonal bipyramid has degree five at each tip and four on
        // the belt. Pairing across the belt drops both endpoints to three.
        let mut positions = vec![Vec3::Z, -Vec3::Z];
        let mut faces = Vec::new();
        for i in 0..5 {
            let (y, x) = (std::f32::consts::TAU * i as f32 / 5.0).sin_cos();
            positions.push(Vec3::new(x, y, 0.0));
            let (a, b) = (2 + i, 2 + (i + 1) % 5);
            faces.extend([[0, a, b], [1, b, a]]);
        }
        let mesh = Mesh::new(positions, faces);
        let vertex = |v| mesh.source_vertices().iter().position(|&i| i == v).unwrap() as u32;
        let face = |corners: [u32; 3]| {
            mesh.triangles.iter().position(|tri| corners.iter().all(|&v| tri.contains(&vertex(v)))).unwrap()
        };
        let top = face([0, 2, 3]);
        let bottom = face([1, 3, 2]);
        let neighbor = face([0, 3, 4]);
        let trade = |guided, quality| {
            let candidates = [
                Pair { faces: [top, bottom], corners: [2, 1, 3, 0].map(vertex), quality: 0.6, guided },
                Pair { faces: [top, neighbor], corners: [3, 4, 0, 2].map(vertex), quality, guided: false },
            ];
            let mut pairs = match_faces(mesh.triangle_count(), &candidates);
            balance_pairs(&mesh, &candidates, &mut pairs);
            assert_eq!(pairs.iter().flatten().count(), 2);
            [pairs[top], pairs[bottom], pairs[neighbor]]
        };
        assert_eq!(trade(false, 0.59), [Some(1), None, Some(1)]);
        assert_eq!(trade(true, 0.59), [Some(0), Some(0), None]);
        assert_eq!(trade(false, 0.4), [Some(0), Some(0), None]);
    }

    fn baked_sphere(strokes: &[BrushStroke]) -> Mesh {
        let sphere = Primitive::new(Shape::Sphere { radius: 1.0 }, Vec3::ZERO, Operation::Add);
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
    fn guided_closed_cage_retries_when_pairing_undershoots_a_dense_target() {
        let mut source = oxy_mesh::primitives::quad_sphere(14, 1.0);
        let positions =
            source.positions.iter().map(|&p| p * Vec3::new(1.0, 0.8, 0.7) + Vec3::X * (0.23 * p.y * p.z)).collect();
        source.replace_positions(positions);
        let bounds = source.bounds();
        let guides = (0..3).flat_map(|row| {
            let y = bounds.min.y + bounds.extent().y * (0.43 + 0.03 * row as f32);
            let points: Vec<_> = (0..30)
                .map(|step| {
                    let x = bounds.center().x + bounds.extent().x * (0.04 + 0.32 * step as f32 / 29.0);
                    front_surface(&source, Vec3::new(x, y, 0.0))
                })
                .collect();
            points
                .windows(2)
                .map(|p| OrientationConstraint { position: (p[0] + p[1]) * 0.5, direction: p[1] - p[0] })
                .collect::<Vec<_>>()
        });
        let target_faces = 5_100;
        let result = auto_retopo_with_report(
            &source,
            AutoRetopoOptions {
                target_faces,
                adaptivity: 1.0,
                anisotropy: 1.0,
                transfer_attributes: false,
                orientation_constraints: guides.collect(),
                ..Default::default()
            },
        )
        .unwrap();
        let (quads, triangles) = result.mesh.quad_and_triangle_counts();
        assert_eq!(triangles, 0);
        assert!(quads.abs_diff(target_faces as usize) < 600, "{quads} quads from {:?}", result.method);
        assert!(crate::check_watertight(&result.mesh));
        assert_eq!(result.mesh.island_ids().into_iter().max(), Some(0));
    }

    #[test]
    fn guide_pairing_can_handle_guides_on_opposite_sides() {
        let source = baked_sphere(&[]);
        let back = OrientationConstraint { position: Vec3::NEG_Z, direction: Vec3::X * 0.12 };
        let result = retopo(&source, 0.66, Some(back));
        assert!(matches!(result.method, AutoRetopoMethod::GuidePairs { .. }), "{:?}", result.method);
    }
}
