use super::{
    AutoRetopoOptions, Guide, GuidePoint, Mesh, RaycastIndex, chart_faces, closed_euler, covers_source_samples,
};
use super::{locked_loop, mesh_data_from, mesh_from_triangles_and_diagonals, outside_mesh, project};
use crate::transfer::SurfaceLookup;
use glam::{Vec2, Vec3};
use oxy_mesh::retopo::edge_key;
use spade::{ConstrainedDelaunayTriangulation, Point2, Triangulation, handles::FixedVertexHandle};
use std::collections::{BTreeSet, HashMap};

mod ordered;

/// Keep the cage boundary fixed and insert the guide as an interior edge
/// chain. Triangles accommodate unequal rails and become quads when refined.
pub(super) fn fit(
    source: &Mesh,
    cage: &Mesh,
    guide: &Guide,
    spacing: f32,
    options: &AutoRetopoOptions,
) -> Option<(Mesh, Vec<u32>)> {
    let count = (guide.length / spacing).round().clamp(2.0, 128.0) as usize;
    let rays = RaycastIndex::new(source);
    let row = (0..=count)
        .map(|i| {
            let point = guide.at(guide.length * i as f32 / count as f32);
            project(&rays, source, point.position, point.normal, spacing)
        })
        .collect::<Option<Vec<_>>>()?;
    let mut boundaries = Vec::new();
    for factor in [1.15, 1.65, 2.15, 2.65] {
        let Some(cycle) = boundary(cage, guide, spacing * factor, spacing) else { continue };
        for clearance in [0.55, 0.4, 0.7] {
            let dimensions =
                Dimensions { spacing, support_gap: Some(clearance * spacing), target_faces: options.target_faces };
            if let Some(result) = stitch(source, cage, &cycle, guide, &row, dimensions) {
                return Some(result);
            }
        }
        boundaries.push(cycle);
    }

    // Preserve successful fits with interior cage samples. Only when all
    // fail, try spanning the two sides directly in guide order.
    let dimensions = Dimensions { spacing, support_gap: None, target_faces: options.target_faces };
    boundaries.iter().find_map(|cycle| stitch(source, cage, cycle, guide, &row, dimensions))
}

fn boundary(cage: &Mesh, guide: &Guide, reach: f32, spacing: f32) -> Option<Vec<u32>> {
    let start = guide.at(0.0).position;
    let end = guide.at(guide.length).position;
    let along_start = (guide.at(spacing).position - start).try_normalize()?;
    let along_end = (end - guide.at(guide.length - spacing).position).try_normalize()?;
    let (diagonals, _) = cage.known_polygons()?;
    let mut inside = vec![false; cage.triangle_count()];
    for (i, &[a, b, c]) in cage.triangles.iter().enumerate() {
        let [p, q, r] = [a, b, c].map(|v| cage.positions[v as usize]);
        let center = (p + q + r) / 3.0;
        let Some(sample) = guide.nearest(center, (q - p).cross(r - p).normalize_or_zero()) else { continue };
        if sample.distance_sq > reach.powi(2)
            || (sample.arc < spacing && (center - start).dot(along_start) < -1.35 * spacing)
            || (sample.arc > guide.length - spacing && (center - end).dot(along_end) > 1.35 * spacing)
        {
            continue;
        }
        let edge = [[a, b], [b, c], [c, a]].into_iter().find(|&[a, b]| diagonals.contains(&[a.min(b), a.max(b)]))?;
        let other = cage
            .vertex_triangles(edge[0])
            .into_iter()
            .find(|&face| face as usize != i && cage.triangles[face as usize].contains(&edge[1]))?;
        inside[i] = true;
        inside[other as usize] = true;
    }
    let selected: Vec<_> = cage.triangles.iter().zip(inside).filter_map(|(&face, keep)| keep.then_some(face)).collect();
    // Flood-fill from the outer loop to include any missed quads inside it.
    let mut cycle = oxy_mesh::topo::boundary_loops(&selected).into_iter().max_by_key(Vec::len)?;
    cycle.reverse();
    Some(cycle)
}

// Use a convex boundary and harmonic interior coordinates so folds in
// the 3D corridor do not stack unrelated edges in a planar projection.
fn flatten(cage: &Mesh, triangles: &[[u32; 3]], cycle: &[u32], guide: &Guide, spacing: f32) -> Vec<Vec3> {
    let mut coords = vec![Vec3::ZERO; cage.vertex_count()];
    let mut fixed = vec![false; cage.vertex_count()];
    let end = guide.at(guide.length).position;
    let phase = cycle
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| {
            cage.positions[**a as usize]
                .distance_squared(end)
                .total_cmp(&cage.positions[**b as usize].distance_squared(end))
        })
        .map_or(0, |(i, _)| i);
    let lengths: Vec<_> = cycle
        .iter()
        .zip(cycle.iter().cycle().skip(1))
        .map(|(&a, &b)| cage.positions[a as usize].distance(cage.positions[b as usize]))
        .collect();
    let perimeter = lengths.iter().sum::<f32>();
    let mut distance = 0.0;
    for offset in 0..cycle.len() {
        let i = (phase + offset) % cycle.len();
        let angle = std::f32::consts::TAU * distance / perimeter;
        let vertex = cycle[i] as usize;
        coords[vertex] = Vec3::new(guide.length * 0.55 * angle.cos(), 1.55 * spacing * angle.sin(), 0.0);
        fixed[vertex] = true;
        distance += lengths[i];
    }

    let mut neighbors = vec![Vec::new(); cage.vertex_count()];
    for &[a, b, c] in triangles {
        for (first, second) in [(a, b), (b, c), (c, a)] {
            neighbors[first as usize].push(second);
            neighbors[second as usize].push(first);
        }
    }
    let interior: Vec<_> = neighbors
        .iter_mut()
        .enumerate()
        .filter(|(i, neighbors)| !fixed[*i] && !neighbors.is_empty())
        .map(|(i, neighbors)| {
            neighbors.sort_unstable();
            neighbors.dedup();
            (i, neighbors)
        })
        .collect();
    for _ in 0..128 {
        let mut change = 0.0_f32;
        for (i, neighbors) in &interior {
            let mean = neighbors.iter().map(|&v| coords[v as usize]).sum::<Vec3>() / neighbors.len() as f32;
            change = change.max(coords[*i].distance_squared(mean));
            coords[*i] = mean;
        }
        if change < (1e-4 * spacing).powi(2) {
            break;
        }
    }
    coords
}

fn contains(polygon: &[Vec2], p: Vec2) -> bool {
    polygon.iter().zip(polygon.iter().cycle().skip(1)).fold(false, |inside, (&a, &b)| {
        inside ^ ((a.y > p.y) != (b.y > p.y) && (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x > p.x)
    })
}

#[derive(Clone, Copy)]
struct Dimensions {
    spacing: f32,
    support_gap: Option<f32>,
    target_faces: u32,
}

fn stitch(
    source: &Mesh,
    cage: &Mesh,
    cycle: &[u32],
    guide: &Guide,
    row: &[GuidePoint],
    dimensions: Dimensions,
) -> Option<(Mesh, Vec<u32>)> {
    let Dimensions { spacing, support_gap, target_faces } = dimensions;
    let inside = chart_faces(cage, cycle, true)?;
    let patch: Vec<_> = cage.triangles.iter().zip(&inside).filter_map(|(&face, &keep)| keep.then_some(face)).collect();
    let mut coords = flatten(cage, &patch, cycle, guide, spacing);
    let polygon: Vec<_> = cycle.iter().map(|&v| coords[v as usize].truncate()).collect();
    let lookup = SurfaceLookup::new(&cage.positions, &patch)?;
    let row_coords = row
        .iter()
        .map(|sample| {
            let hit = lookup.closest(sample.position, 1.25 * spacing)?;
            let [a, b, c] = hit.vertices.map(|v| cage.positions[v as usize]);
            ((b - a).cross(c - a).dot(sample.normal) > 0.0).then(|| hit.sample(&coords).truncate())
        })
        .collect::<Option<Vec<_>>>()?;
    let mut positions = cage.positions.clone();
    let mut normals = cage.normals.clone();
    let start = positions.len() as u32;
    positions.extend(row.iter().map(|p| p.position));
    normals.extend(row.iter().map(|p| p.normal));
    let row_ids: Vec<_> = (start..positions.len() as u32).collect();
    if row_coords.iter().any(|&p| !contains(&polygon, p)) {
        return None;
    }
    coords.extend(row_coords.iter().map(|p| p.extend(0.0)));
    let (transition, paired) = if let Some(support_gap) = support_gap {
        let mut transition = supported_faces(cage, &patch, cycle, &row_ids, &coords, guide, support_gap)?;
        if !repair_lifted_triangles(&mut transition, &positions, &normals, &coords, &row_ids, spacing) {
            return None;
        }
        (transition, oxy_mesh::EdgeSet::new())
    } else {
        ordered::triangulate(cycle, &row_ids, &positions, &normals, &coords, spacing)?
    };
    let (mut triangles, mut diagonals) = outside_mesh(cage, &inside);
    let inserted_faces = transition.len();
    triangles.extend(transition);
    // One subdivision makes three quads per triangle or four per
    // paired quad. Each hidden diagonal saves two output quads.
    let old = inside.iter().filter(|&&face| face).count() * 2;
    let new = inserted_faces * 3 - paired.len() * 2;
    diagonals.extend(paired);
    if new.abs_diff(old) > ((target_faces as usize / 20).max(6) * 4) {
        return None;
    }
    let vertex_count = positions.len();
    let mesh = mesh_from_triangles_and_diagonals(mesh_data_from(positions, triangles), diagonals);
    if !crate::check_watertight(&mesh)
        || closed_euler(&mesh) != closed_euler(cage)
        || !covers_source_samples(source, &mesh, 2.0 * spacing)
    {
        return None;
    }
    let row = locked_loop::remap_cycle(&mesh, &row_ids, vertex_count)?;
    row.windows(2).all(|edge| mesh.polygon_neighbors(edge[0]).contains(&edge[1])).then_some((mesh, row))
}

fn supported_faces(
    cage: &Mesh,
    patch: &[[u32; 3]],
    cycle: &[u32],
    row_ids: &[u32],
    coords: &[Vec3],
    guide: &Guide,
    support_gap: f32,
) -> Option<Vec<[u32; 3]>> {
    let polygon: Vec<_> = cycle.iter().map(|&v| coords[v as usize].truncate()).collect();
    let mut chart = ConstrainedDelaunayTriangulation::<Point2<f64>>::new();
    let mut vertices = Vec::with_capacity(cycle.len() + row_ids.len());
    for &vertex in cycle.iter().chain(row_ids) {
        let p = coords[vertex as usize];
        let handle = chart.insert(Point2::new(f64::from(p.x), f64::from(p.y))).ok()?;
        if handle.index() != vertices.len() {
            return None;
        }
        vertices.push(vertex);
    }
    // Keep interior cage samples far enough from the new row to support
    // curved areas that would otherwise span the strip in one triangle.
    let interior: BTreeSet<_> = patch.iter().flatten().copied().filter(|v| !cycle.contains(v)).collect();
    for vertex in interior {
        let i = vertex as usize;
        if guide.nearest(cage.positions[i], Vec3::ZERO).is_none_or(|sample| sample.distance_sq < support_gap.powi(2)) {
            continue;
        }
        let p = coords[i];
        let handle = chart.insert(Point2::new(f64::from(p.x), f64::from(p.y))).ok()?;
        if handle.index() == vertices.len() {
            vertices.push(vertex);
        }
    }
    let add_edge = |chart: &mut ConstrainedDelaunayTriangulation<_>, a, b| {
        let a = FixedVertexHandle::from_index(a);
        let b = FixedVertexHandle::from_index(b);
        chart.can_add_constraint(a, b) && chart.add_constraint(a, b)
    };
    for a in 0..cycle.len() {
        if !add_edge(&mut chart, a, (a + 1) % cycle.len()) {
            return None;
        }
    }
    for a in cycle.len()..cycle.len() + row_ids.len() - 1 {
        if !add_edge(&mut chart, a, a + 1) {
            return None;
        }
    }
    let mut transition = Vec::new();
    for face in chart.inner_faces() {
        let p = face.center();
        if contains(&polygon, Vec2::new(p.x as f32, p.y as f32)) {
            transition.push(face.vertices().map(|v| vertices[v.fix().index()]));
        }
    }
    Some(transition)
}

// A triangulation chosen in the plane can lift across a crease in 3D.
// Try the other diagonal where it reduces the fold or a long edge. The
// chart winding, existing boundary, and guide edges stay fixed.
fn repair_lifted_triangles(
    faces: &mut [[u32; 3]],
    positions: &[Vec3],
    normals: &[Vec3],
    chart: &[Vec3],
    row: &[u32],
    spacing: f32,
) -> bool {
    let locked: BTreeSet<_> = row.windows(2).map(|pair| edge_key(pair[0], pair[1])).collect();
    let penalty = |tri: [u32; 3]| {
        let [a, b, c] = tri.map(|v| positions[v as usize]);
        let [na, nb, nc] = tri.map(|v| normals[v as usize]);
        let area = (b - a).cross(c - a).dot(na + nb + nc) / (spacing * spacing);
        let length = a.distance(b).max(a.distance(c)).max(b.distance(c)) / spacing;
        (0.0001 - area).max(0.0) + (length - 4.0).max(0.0)
    };
    let chart_area = |tri: [u32; 3]| {
        let [a, b, c] = tri.map(|v| chart[v as usize].truncate());
        (b - a).perp_dot(c - a)
    };
    for _ in 0..faces.len() {
        let mut adjacency = HashMap::<[u32; 2], Vec<(usize, u32)>>::new();
        for (i, &[a, b, c]) in faces.iter().enumerate() {
            for [first, second, opposite] in [[a, b, c], [b, c, a], [c, a, b]] {
                adjacency.entry(edge_key(first, second)).or_default().push((i, opposite));
            }
        }
        let mut best = None;
        let mut valid = true;
        for (i, &[a, b, c]) in faces.iter().enumerate() {
            let current = penalty(faces[i]);
            if current == 0.0 {
                continue;
            }
            valid = false;
            for [a, b, c] in [[a, b, c], [b, c, a], [c, a, b]] {
                let edge = edge_key(a, b);
                if locked.contains(&edge) {
                    continue;
                }
                let Some((j, d)) = adjacency[&edge].iter().copied().find(|&(j, _)| j != i) else { continue };
                if adjacency.contains_key(&edge_key(c, d)) {
                    continue;
                }
                let replacement = [[c, a, d], [d, b, c]];
                if replacement.iter().any(|&tri| chart_area(tri) <= 0.0) {
                    continue;
                }
                let gain = current + penalty(faces[j]) - penalty(replacement[0]) - penalty(replacement[1]);
                if gain > 1e-5 && best.is_none_or(|(best_gain, _, _, _)| gain > best_gain) {
                    best = Some((gain, i, j, replacement));
                }
            }
        }
        if valid {
            return true;
        }
        let Some((_, i, j, [first, second])) = best else { return false };
        faces[i] = first;
        faces[j] = second;
    }
    faces.iter().all(|&face| penalty(face) == 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxy_mesh::{catmull_clark, polyedit};

    #[test]
    fn lifted_diagonal_can_flip_while_the_guide_edge_stays_fixed() {
        let chart = [Vec3::ZERO, Vec3::X, Vec3::X + Vec3::Y, Vec3::Y];
        let positions = [Vec3::ZERO, Vec3::X, Vec3::new(0.3, 0.3, 0.0), Vec3::Y];
        let normals = [Vec3::Z; 4];
        let original = [[0, 1, 3], [1, 2, 3]];
        let mut faces = original;
        assert!(!repair_lifted_triangles(&mut faces, &positions, &normals, &chart, &[1, 3], 1.0));
        assert_eq!(faces, original);
        assert!(repair_lifted_triangles(&mut faces, &positions, &normals, &chart, &[], 1.0));
        assert!(faces.iter().all(|face| face.contains(&0) && face.contains(&2)));
    }

    #[test]
    fn corridor_inserts_an_interior_row_without_moving_its_boundary() {
        let source = oxy_mesh::primitives::cube(6, 6.0);
        let options = AutoRetopoOptions { target_faces: 216, ..Default::default() };
        let cage = super::super::super::box_charts::extract(&source, &options).unwrap();
        let endpoints = [-2.0, 2.0].map(|x| Vec3::new(x, 3.0, 0.12));
        let points = endpoints.map(|position| GuidePoint { position, normal: Vec3::Y });
        let guide = Guide::from_points(&points, false);
        let (mesh, row) = fit(&source, &cage, &guide, 1.0, &options).expect("fixed boundary supports an interior row");
        let ends = [row[0], *row.last().unwrap()].map(|v| mesh.positions[v as usize]);
        assert!(ends.into_iter().zip(endpoints).all(|(a, b)| a.distance(b) < 1e-5));
        assert!(mesh.positions.iter().all(|p| cage.positions.contains(p) || (p.z - 0.12).abs() < 1e-5));
        assert!(!oxy_mesh::topo::inspect_import(&mesh).has_findings());
        let mut edges: Vec<_> = row.windows(2).map(|pair| ([pair[0], pair[1]], ())).collect();
        let subdivided = catmull_clark::subdivide_with_edge_tracks(&polyedit::cage_from_mesh(&mesh), &mut edges);
        assert_eq!(edges.len(), 2 * (row.len() - 1));
        assert!(subdivided.faces.iter().all(|face| face.len() == 4));
    }
}
