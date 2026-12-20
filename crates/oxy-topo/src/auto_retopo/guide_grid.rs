//! Replace a bounded surface patch with one grid between two flow guides.

use super::{
    AutoRetopoOptions, closed_euler, covers_source_samples, locked_loop, mesh_data_from,
    mesh_from_triangles_and_diagonals, push_quad, surface_area,
};
use glam::Vec3;
use locked_loop::{Guide, GuidePoint};
use oxy_mesh::raycast::RaycastIndex;
use oxy_mesh::{EdgeSet, Mesh};

/// Try a rectangular grid between two open, adjacent guides. Keep the cage
/// outside the fitted boundary, and use the very same vertices at its seams.
pub fn fit(source: &Mesh, output: &Mesh, guides: [&[GuidePoint]; 2], options: &AutoRetopoOptions) -> Option<Mesh> {
    fit_grid(source, output, guides, options, None, false).map(|(mesh, _)| mesh)
}

pub(super) fn fit_centered(
    source: &Mesh,
    output: &Mesh,
    path: &[GuidePoint],
    options: &AutoRetopoOptions,
) -> Option<(Mesh, Vec<u32>)> {
    if !locked_loop::open::can_lock(path) {
        return None;
    }
    let path = locked_loop::open::trace(source, path, options.target_faces);
    let center = Guide::from_points(&path, false);
    let spacing = (surface_area(source) / output.quad_count().max(1) as f32).sqrt();
    if center.length < 2.0 * spacing {
        return None;
    }
    let count = (center.length / (0.5 * spacing)).ceil().clamp(4.0, 128.0) as usize;
    let rays = RaycastIndex::new(source);
    for width in [1.15, 1.65, 2.15] {
        let offset = |arc| {
            let point = center.at(arc);
            let tangent = center.at(arc + 0.5 * spacing).position - center.at(arc - 0.5 * spacing).position;
            let across = point.normal.cross(tangent).try_normalize()?;
            let positions = [-1.0, 1.0].map(|sign| point.position + sign * width * spacing * across);
            let [Some(a), Some(b)] = positions.map(|p| project(&rays, source, p, point.normal, 2.0 * spacing)) else {
                return None;
            };
            Some([a, b])
        };
        let rails = (0..=count).map(|i| offset(center.length * i as f32 / count as f32)).collect::<Option<Vec<_>>>();
        if let Some(rails) = rails {
            let [lower, upper] = [0, 1].map(|side| rails.iter().map(|pair| pair[side]).collect::<Vec<_>>());
            if let Some(result) = fit_grid(source, output, [&lower, &upper], options, Some(&center), false) {
                return Some(result);
            }
        }
        if let (Some([a, d]), Some([b, c])) = (offset(0.0), offset(center.length))
            && let Some(result) = fit_grid(source, output, [&[a, b], &[d, c]], options, Some(&center), true)
        {
            return Some(result);
        }
    }
    None
}

fn fit_grid(
    source: &Mesh,
    output: &Mesh,
    guides: [&[GuidePoint]; 2],
    options: &AutoRetopoOptions,
    center: Option<&Guide>,
    corridor: bool,
) -> Option<(Mesh, Vec<u32>)> {
    let [lower, upper] = guides;
    let [a, b] = [*lower.first()?, *lower.last()?];
    let [c, d] = [*upper.first()?, *upper.last()?];
    let reverse = a.position.distance_squared(d.position) + b.position.distance_squared(c.position)
        < a.position.distance_squared(c.position) + b.position.distance_squared(d.position);
    let upper: Vec<_> = if reverse { upper.iter().copied().rev().collect() } else { upper.to_vec() };
    let [d, c] = [upper[0], *upper.last()?];
    let corners = [a, b, c, d];
    let span = b.position - a.position;
    let across = ((d.position - a.position) + (c.position - b.position)) * 0.5;
    let normal = (a.normal + b.normal + c.normal + d.normal).try_normalize()?;
    let orientation = span.cross(across).dot(normal);
    let spacing = (surface_area(source) / options.target_faces.max(4) as f32).sqrt();
    if corners.iter().any(|corner| corner.normal.dot(normal) < 0.2)
        || span.dot(c.position - d.position) <= 0.0
        || orientation.abs() < spacing * spacing * 2.0
        || !crate::check_watertight(output)
    {
        return None;
    }

    let rays = RaycastIndex::new(source);
    let connect = |start: GuidePoint, end: GuidePoint| {
        let steps = (start.position.distance(end.position) / (0.4 * spacing)).ceil().clamp(1.0, 64.0) as usize;
        (1..steps)
            .map(|i| {
                let t = i as f32 / steps as f32;
                let normal = start.normal.lerp(end.normal, t).try_normalize()?;
                let point = start.position.lerp(end.position, t);
                project(&rays, source, point, normal, 3.0 * spacing)
            })
            .collect::<Option<Vec<_>>>()
    };
    let mut cage = output.clone();
    let cycle = if corridor {
        let path = center?;
        let reach = (a.position.distance(d.position) + b.position.distance(c.position)) * 0.25;
        corridor_cycle(output, path, reach, spacing, orientation > 0.0)?
    } else {
        let mut boundary = lower.to_vec();
        boundary.extend(connect(b, c)?);
        boundary.extend(upper.iter().copied().rev());
        boundary.extend(connect(d, a)?);
        if center.is_some() {
            locked_loop::fit(source, &mut cage, &boundary).ok()?
        } else {
            locked_loop::fit_preview(source, &mut cage, &boundary, options).ok()?.0
        }
    };
    let (cage_quads, _) = cage.quad_and_triangle_counts();
    let tolerance = if corridor { 2.2 * spacing } else { 0.9 * spacing };
    let (start, width, height) = layout(&cage, &cycle, corners, tolerance, center.is_some())?;
    let cycle: Vec<_> = cycle.iter().cycle().skip(start).take(cycle.len()).copied().collect();
    let inside = chart_faces(&cage, &cycle, orientation > 0.0)?;
    let old_faces = inside.iter().filter(|&&inside| inside).count() / 2;
    let face_limit = (options.target_faces as usize / 20).max(6);
    if old_faces.abs_diff(width * height) > face_limit {
        return None;
    }

    let id = |i, j| j * (width + 1) + i;
    let mut grid = vec![0; (width + 1) * (height + 1)];
    for i in 0..=width {
        grid[id(i, 0)] = cycle[i];
        grid[id(i, height)] = cycle[2 * width + height - i];
    }
    for j in 1..height {
        grid[id(0, j)] = cycle[cycle.len() - j];
        grid[id(width, j)] = cycle[width + j];
    }
    let middle = height / 2;
    let center_points = if let Some(path) = center {
        Some(
            (0..=width)
                .map(|i| {
                    let point = path.at(path.length * i as f32 / width as f32);
                    project(&rays, source, point.position, point.normal, spacing)
                })
                .collect::<Option<Vec<_>>>()?,
        )
    } else {
        None
    };
    if let Some(points) = &center_points {
        let ends = [grid[id(0, middle)] as usize, grid[id(width, middle)] as usize];
        let mut targets = cage.positions.clone();
        for (&end, point) in ends.iter().zip([points[0], points[width]]) {
            if targets[end].distance_squared(point.position) > spacing.powi(2) {
                return None;
            }
            targets[end] = point.position;
        }
        if !super::refined_flow::fit_positions(&mut cage, targets)
            || ends
                .iter()
                .zip([points[0], points[width]])
                .any(|(&end, point)| cage.positions[end].distance_squared(point.position) > (spacing * 0.05).powi(2))
        {
            return None;
        }
    }
    let mut positions = cage.positions.clone();
    let mut normals = vec![Vec3::ZERO; grid.len()];
    for j in 0..=height {
        for i in 0..=width {
            let index = id(i, j);
            if i == 0 || i == width || j == 0 || j == height {
                normals[index] = cage.normals[grid[index] as usize];
                continue;
            }
            let u = i as f32 / width as f32;
            let v = j as f32 / height as f32;
            let p = |x, y| cage.positions[grid[id(x, y)] as usize];
            let n = |x, y| cage.normals[grid[id(x, y)] as usize];
            // Blend all four boundary curves, subtracting their bilinear
            // corner contribution so neither direction is counted twice.
            let interpolate = |v, left: Vec3, right: Vec3| {
                p(i, 0).lerp(p(i, height), v) + left.lerp(right, u)
                    - p(0, 0).lerp(p(width, 0), u).lerp(p(0, height).lerp(p(width, height), u), v)
            };
            let mut point = interpolate(v, p(0, j), p(width, j));
            let normal = (n(i, 0).lerp(n(i, height), v) + n(0, j).lerp(n(width, j), u)).try_normalize()?;
            let hit = match &center_points {
                Some(center) if j == middle => center[i],
                Some(center) => {
                    let center_delta = center[i].position - interpolate(0.5, p(0, middle), p(width, middle));
                    point += center_delta * (1.0 - (2.0 * v - 1.0).abs());
                    project(&rays, source, point, normal, 1.5 * spacing)?
                }
                None => project(&rays, source, point, normal, 1.5 * spacing)?,
            };
            grid[index] = positions.len() as u32;
            positions.push(hit.position);
            normals[index] = hit.normal;
        }
    }
    let (mut triangles, mut diagonals) = outside_mesh(&cage, &inside);
    for j in 0..height {
        for i in 0..width {
            let mut indices = [id(i, j), id(i + 1, j), id(i + 1, j + 1), id(i, j + 1)];
            if orientation < 0.0 {
                indices.reverse();
            }
            let [a, b, c, d] = indices.map(|index| grid[index]);
            let [p, q, r, s] = [a, b, c, d].map(|v| positions[v as usize]);
            let [na, nb, nc, nd] = indices.map(|index| normals[index]);
            let align = |e: Vec3, f: Vec3, n: Vec3| e.cross(f).dot(n) > 0.0;
            if align(q - p, r - p, na + nb + nc) && align(r - p, s - p, na + nc + nd) {
                push_quad(&mut triangles, &mut diagonals, a, b, c, d);
            } else if align(r - q, s - q, nb + nc + nd) && align(s - q, p - q, nb + nd + na) {
                push_quad(&mut triangles, &mut diagonals, b, c, d, a);
            } else {
                return None;
            }
        }
    }
    let vertex_count = positions.len();
    let mesh = mesh_from_triangles_and_diagonals(mesh_data_from(positions, triangles), diagonals);
    let (quads, tris) = mesh.quad_and_triangle_counts();
    (tris == 0
        && quads.abs_diff(cage_quads) <= face_limit
        && crate::check_watertight(&mesh)
        && closed_euler(&mesh) == closed_euler(output)
        && covers_source_samples(source, &mesh, 2.0 * spacing))
    .then(|| {
        let row = if center.is_some() {
            locked_loop::remap_cycle(&mesh, &grid[id(0, middle)..=id(width, middle)], vertex_count)?
        } else {
            Vec::new()
        };
        Some((mesh, row))
    })
    .flatten()
}

pub(super) fn project(rays: &RaycastIndex, source: &Mesh, p: Vec3, n: Vec3, reach: f32) -> Option<GuidePoint> {
    let hit = rays.first_view_hit(source, p + n * reach, -n, 2.0 * reach)?;
    (hit.normal.dot(n) > 0.25).then_some(GuidePoint { position: hit.point, normal: hit.normal })
}

// A guide can cross a cage with no row near its intended rails. Collect
// whole quads in its corridor and use their existing polygon boundary.
fn corridor_cycle(cage: &Mesh, guide: &Guide, reach: f32, spacing: f32, forward: bool) -> Option<Vec<u32>> {
    let start = guide.at(0.0).position;
    let end = guide.at(guide.length).position;
    let along_start = (guide.at(spacing).position - start).try_normalize()?;
    let along_end = (end - guide.at(guide.length - spacing).position).try_normalize()?;
    let (diagonals, _) = cage.known_polygons()?;
    let mut inside = vec![false; cage.triangle_count()];
    for (i, &[a, b, c]) in cage.triangles.iter().enumerate() {
        let [p, q, r] = [a, b, c].map(|v| cage.positions[v as usize]);
        let center = (p + q + r) / 3.0;
        if (center - start).dot(along_start) < -0.4 * spacing
            || (center - end).dot(along_end) > 0.4 * spacing
            || guide
                .nearest(center, (q - p).cross(r - p).normalize_or_zero())
                .is_none_or(|sample| sample.distance_sq > reach.powi(2))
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
    let triangles: Vec<_> =
        cage.triangles.iter().zip(inside).filter_map(|(&face, keep)| keep.then_some(face)).collect();
    let [mut cycle]: [Vec<u32>; 1] = oxy_mesh::topo::boundary_loops(&triangles).try_into().ok()?;
    if forward {
        cycle.reverse();
    }
    Some(cycle)
}

/// Pick the four corners of the cycle so opposite sides have the same edge
/// count. A one-edge adjustment near a corner often resolves a rounding tie.
fn layout(
    cage: &Mesh,
    cycle: &[u32],
    corners: [GuidePoint; 4],
    tolerance: f32,
    even_height: bool,
) -> Option<(usize, usize, usize)> {
    if cycle.len() < 8 || !cycle.len().is_multiple_of(2) {
        return None;
    }
    let half = cycle.len() / 2;
    let at = |i| cage.positions[cycle[i % cycle.len()] as usize];
    let nearest = corners.map(|point| {
        (0..cycle.len())
            .min_by(|&i, &j| at(i).distance_squared(point.position).total_cmp(&at(j).distance_squared(point.position)))
            .unwrap()
    });
    let mut best = None;
    let mut best_cost = f32::INFINITY;
    for start in [nearest[0] + cycle.len() - 1, nearest[0], nearest[0] + 1] {
        for end in [nearest[1] + cycle.len() - 1, nearest[1], nearest[1] + 1] {
            let width = (end + cycle.len() - start % cycle.len()) % cycle.len();
            if width < 2 || width + 2 > half || (even_height && !(half - width).is_multiple_of(2)) {
                continue;
            }
            let corners_on_cage = [start, start + width, start + half, start + half + width].map(at);
            let error =
                corners_on_cage.into_iter().zip(corners).map(|(p, q)| p.distance_squared(q.position)).sum::<f32>();
            if error < best_cost && error <= tolerance.powi(2) {
                best = Some((start % cycle.len(), width, half - width));
                best_cost = error;
            }
        }
    }
    best
}

fn chart_faces(cage: &Mesh, cycle: &[u32], forward: bool) -> Option<Vec<bool>> {
    let mut edges = EdgeSet::new();
    let edge = |a: u32, b: u32| [a.min(b), a.max(b)];
    for (&a, &b) in cycle.iter().zip(cycle.iter().cycle().skip(1)) {
        if !edges.insert(edge(a, b)) {
            return None;
        }
    }
    let [a, b] = if forward { [cycle[0], cycle[1]] } else { [cycle[1], cycle[0]] };
    let seed = cage.vertex_triangles(a).into_iter().find(|&face| {
        let triangle = cage.triangles[face as usize];
        (0..3).any(|i| triangle[i] == a && triangle[(i + 1) % 3] == b)
    })?;
    let mut inside = vec![false; cage.triangle_count()];
    let mut pending = vec![seed];
    inside[seed as usize] = true;
    let mut count = 1;
    while let Some(face) = pending.pop() {
        let triangle = cage.triangles[face as usize];
        for i in 0..3 {
            let [a, b] = [triangle[i], triangle[(i + 1) % 3]];
            if edges.contains(&edge(a, b)) {
                continue;
            }
            let next = cage
                .vertex_triangles(a)
                .into_iter()
                .find(|&other| other != face && cage.triangles[other as usize].contains(&b))?;
            if !std::mem::replace(&mut inside[next as usize], true) {
                count += 1;
                pending.push(next);
            }
        }
    }
    (count < cage.triangle_count() / 2).then_some(inside)
}

fn outside_mesh(cage: &Mesh, inside: &[bool]) -> (Vec<[u32; 3]>, EdgeSet) {
    let mut triangles = Vec::new();
    let mut diagonals = EdgeSet::new();
    let known = cage.known_polygons().map(|(quads, _)| quads);
    for (i, &triangle) in cage.triangles.iter().enumerate() {
        if !inside[i] {
            triangles.push(triangle);
            for j in 0..3 {
                let [a, b] = [triangle[j], triangle[(j + 1) % 3]];
                let edge = [a.min(b), a.max(b)];
                if known.is_some_and(|quads| quads.contains(&edge)) {
                    diagonals.insert(edge);
                }
            }
        }
    }
    (triangles, diagonals)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_accepts_a_side_that_wraps_the_cycle() {
        let cage = oxy_mesh::primitives::cube(2, 2.0);
        let points =
            [(-1.0, 0.0), (-1.0, 1.0), (0.0, 1.0), (1.0, 1.0), (1.0, 0.0), (1.0, -1.0), (0.0, -1.0), (-1.0, -1.0)]
                .map(|(x, z)| GuidePoint { position: Vec3::new(x, 1.0, z), normal: Vec3::Y });
        let cycle = points.map(|point| cage.positions.iter().position(|&p| p == point.position).unwrap() as u32);
        let corners = [7, 1, 3, 5].map(|i| points[i]);
        assert_eq!(layout(&cage, &cycle, corners, 0.9, true), Some((7, 2, 2)));
    }
}
