//! Grow connected UV charts whose projected triangles retain their shape.

use super::{Unwrapped, flat_chart, pack_cut, review};
use crate::uv_cut::UvCutTopology;
use glam::{DVec2, DVec3, IVec2, Vec2, Vec3};
use std::collections::{HashMap, HashSet};

// Orthogonal projection scales the short direction by the face normal's
// dot product with the chart normal. Keep a margin under 2:1 stretch.
const MIN_NORMAL_DOT: f64 = 0.52;

pub(super) mod curved;
mod hinted;
mod sleeve;
mod small;
type Neighbors = [Option<Link>; 3];

struct ChartLayout {
    labels: Vec<usize>,
    corners: Vec<[DVec2; 3]>,
}

#[derive(Clone, Copy)]
struct Link {
    face: usize,
    side: u8,
    marked: bool,
}

struct Projection {
    origin: DVec3,
    axes: [DVec3; 2],
    normal: DVec3,
}

impl Projection {
    fn new([a, b, _]: [DVec3; 3], normal: DVec3) -> Self {
        let edge = b - a;
        let x = (edge - normal * edge.dot(normal)).normalize();
        Self { origin: a, axes: [x, normal.cross(x)], normal }
    }

    fn point(&self, p: Vec3) -> DVec2 {
        let delta = p.as_dvec3() - self.origin;
        DVec2::from_array(self.axes.map(|axis| delta.dot(axis)))
    }
}

// Use box planes or automatically oriented charts. Use the same
// collision grid as automatic projection to separate occluding layers.
pub(crate) fn project_planes(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    seams: &[[u32; 2]],
    rotation: Option<Vec3>,
    disk_only: bool,
    min_dot: f64,
) -> Option<Unwrapped> {
    let normals = face_normals(positions, triangles);
    let areas: Vec<_> = normals.iter().map(|n| n.length()).collect();
    if areas.iter().any(|a| !a.is_finite() || *a == 0.) {
        return None;
    }
    let planes = rotation.map(|rotation| {
        let [x, y, z] = rotation.as_dvec3().to_array().map(f64::to_radians);
        let frame = glam::DQuat::from_euler(glam::EulerRot::XYZ, x, y, z);
        normals
            .iter()
            .map(|&n| {
                let d = frame.conjugate() * n;
                let axis = d.abs().max_position();
                frame * DVec3::AXES[axis] * d[axis].signum()
            })
            .collect::<Vec<_>>()
    });
    let neighbors = adjacency(triangles, seams);
    let charts = grow(
        positions,
        triangles,
        &normals,
        &neighbors,
        &areas,
        Growth { planes: planes.as_deref(), min_dot, disk_only },
    )?;
    pack_candidate(triangles, &neighbors, &areas, &charts.labels, &charts.corners, seams.len())
}

struct Growth<'a> {
    planes: Option<&'a [DVec3]>,
    min_dot: f64,
    disk_only: bool,
}

fn grow(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    normals: &[DVec3],
    neighbors: &[Neighbors],
    areas: &[f64],
    Growth { planes, min_dot, disk_only }: Growth<'_>,
) -> Option<ChartLayout> {
    let mut owner = if disk_only { vec![usize::MAX; positions.len()] } else { Vec::new() };
    let mut seeds: Vec<_> = (0..triangles.len()).collect();
    seeds.sort_unstable_by(|&a, &b| areas[b].total_cmp(&areas[a]).then_with(|| a.cmp(&b)));
    let mut projections = Vec::new();
    let mut labels = vec![usize::MAX; triangles.len()];
    let mut seen = labels.clone();
    let mut frontier = Vec::new();
    let mut budget = triangles.len().saturating_mul(128).max(1_000_000);
    for seed in seeds {
        if labels[seed] != usize::MAX {
            continue;
        }
        let id = projections.len();
        let seed_normal = normals[seed] / areas[seed];
        let average = neighbors[seed].iter().flatten().filter(|link| !link.marked).fold(normals[seed], |sum, link| {
            let n = normals[link.face];
            sum + n * (n.dot(seed_normal) / areas[link.face]).max(0.0)
        });
        let normal = average.normalize();
        let normal = if normal.dot(seed_normal) >= min_dot { normal } else { seed_normal };
        let normal = planes.map_or(normal, |p| p[seed]);
        let projection = Projection::new(triangles[seed].map(|v| positions[v as usize].as_dvec3()), normal);
        let mut grid = ProjectionGrid::new(2.0 / areas[seed].sqrt());
        frontier.clear();
        frontier.push(seed);
        let mut head = 0;
        while let Some(&face) = frontier.get(head) {
            head += 1;
            if labels[face] != usize::MAX || seen[face] == id {
                continue;
            }
            seen[face] = id;
            let projected_area = normals[face].dot(projection.normal);
            if planes.is_some_and(|p| p[seed] != p[face])
                || projected_area < areas[face] * min_dot
                || neighbors[face].iter().flatten().any(|link| link.marked && labels[link.face] == id)
            {
                continue;
            }
            // Free-boundary solvers can pull apart two fans touching at one
            // projected point. Keep each vertex fan connected as we grow.
            if disk_only
                && triangles[face].iter().enumerate().any(|(i, &v)| {
                    owner[v as usize] == id
                        && [i, (i + 2) % 3]
                            .iter()
                            .all(|&side| neighbors[face][side].is_none_or(|link| labels[link.face] != id))
                })
            {
                continue;
            }
            let points = triangles[face].map(|v| projection.point(positions[v as usize]));
            if !grid.insert(points, &mut budget)? {
                continue;
            }
            if disk_only {
                for v in triangles[face] {
                    owner[v as usize] = id;
                }
            }
            labels[face] = id;
            frontier.extend(neighbors[face].iter().flatten().filter(|link| !link.marked).map(|link| link.face));
        }
        if labels[seed] != id {
            return None;
        }
        projections.push(projection);
    }

    let projected: Vec<_> = triangles
        .iter()
        .zip(&labels)
        .map(|(face, &id)| face.map(|v| projections[id].point(positions[v as usize])))
        .collect();

    Some(ChartLayout { labels, corners: projected })
}

fn face_normals(positions: &[Vec3], triangles: &[[u32; 3]]) -> Vec<DVec3> {
    triangles
        .iter()
        .map(|t| {
            let [a, b, c] = t.map(|v| positions[v as usize].as_dvec3());
            (b - a).cross(c - a)
        })
        .collect()
}

pub(crate) struct Joined {
    pub labels: Vec<usize>,
    pub corners: Vec<[Vec2; 3]>,
}

/// Join only across soft, unmarked borders. A chart with an internal slit
/// cannot use the seam-free disk fit, even if the other chart is a disk.
pub(crate) fn join_solved(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    marks: &[[u32; 2]],
    uv: &[[Vec2; 3]],
    original: &[usize],
    fixed: &mut HashSet<usize>,
) -> Option<Joined> {
    if original.iter().all(|id| *id == original[0]) {
        return None;
    }
    let mut neighbors = adjacency(triangles, marks);
    let normals = face_normals(positions, triangles);
    let areas = normals.iter().map(|n| n.length()).collect::<Vec<_>>();
    for (i, row) in neighbors.iter_mut().enumerate() {
        for (side, link) in row.iter_mut().enumerate() {
            let Some(link) = link else {
                continue;
            };
            if original[i] == original[link.face] && !joined(uv, i, side, *link) {
                fixed.insert(original[i]);
            }
            link.marked |= normals[i].dot(normals[link.face]) <= 0.;
        }
    }
    let mut labels = original.to_vec();
    let protected = labels.iter().map(|id| fixed.contains(id)).collect::<Vec<_>>();
    let mut corners = uv.iter().map(|t| t.map(|p| p.as_dvec2())).collect::<Vec<_>>();
    if !curved::merge(
        positions,
        triangles,
        &areas,
        &neighbors,
        &mut labels,
        &mut corners,
        curved::Merge::Solved(&protected),
    ) {
        return None;
    }

    // A border fit changes the incoming chart's scale. Restore the total
    // area of each joined set before asking the packer for a common scale.
    let mut sums = vec![(0., 0.); labels.iter().max()? + 1];
    let area = |[a, b, c]: [DVec2; 3]| (b - a).perp_dot(c - a);
    for (i, &id) in labels.iter().enumerate() {
        sums[id].0 += area(uv[i].map(|p| p.as_dvec2()));
        sums[id].1 += area(corners[i]);
    }
    let corners = corners
        .into_iter()
        .enumerate()
        .map(|(i, t)| {
            let id = labels[i];
            if id == original[i] {
                return uv[i];
            }
            let (before, after) = sums[id];
            let scale = (before / after).sqrt();
            t.map(|p| (p * scale).as_vec2())
        })
        .collect();
    Some(Joined { labels, corners })
}

pub(super) fn unwrap(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    normals: &[DVec3],
    seams: &[[u32; 2]],
    marked_count: usize,
    existing: &[[Vec2; 3]],
) -> Option<Unwrapped> {
    let neighbors = adjacency(triangles, seams);
    let areas: Vec<_> = normals.iter().map(|n| n.length()).collect();
    let ChartLayout { labels, corners: projected } = grow(
        positions,
        triangles,
        normals,
        &neighbors,
        &areas,
        Growth { planes: None, min_dot: MIN_NORMAL_DOT, disk_only: false },
    )?;
    let mut merged_labels = labels.clone();
    let mut merged_uv = projected.clone();
    let merged = curved::merge(
        positions,
        triangles,
        &areas,
        &neighbors,
        &mut merged_labels,
        &mut merged_uv,
        curved::Merge::Automatic(&[]),
    );
    let (base_labels, base_uv) = if merged { (&merged_labels, &merged_uv) } else { (&labels, &projected) };
    if let Some(hinted::Layout { labels, corners, retained }) =
        hinted::join(positions, triangles, &neighbors, existing, base_labels, base_uv)
    {
        let mut rejoined_labels = labels.clone();
        let mut rejoined_uv = corners.clone();
        // Nearby fallback patches can join after taking out the hinted charts.
        if curved::merge(
            positions,
            triangles,
            &areas,
            &neighbors,
            &mut rejoined_labels,
            &mut rejoined_uv,
            curved::Merge::Automatic(&retained),
        ) && let Some(result) = pack_with_small_joins(
            positions,
            triangles,
            &neighbors,
            &areas,
            &rejoined_labels,
            &rejoined_uv,
            marked_count,
        ) {
            return Some(result);
        }
        if let Some(result) =
            pack_with_small_joins(positions, triangles, &neighbors, &areas, &labels, &corners, marked_count)
        {
            return Some(result);
        }
    }
    let small = small::reattach(positions, triangles, &neighbors, base_labels, base_uv);
    let (candidate_labels, candidate_uv) =
        small.as_ref().map_or((base_labels, base_uv), |joins| (&joins.labels, &joins.corners));
    if let Some(ChartLayout { labels, corners }) =
        sleeve::join(positions, triangles, &neighbors, &areas, candidate_labels, candidate_uv)
        && let Some(result) =
            pack_with_small_joins(positions, triangles, &neighbors, &areas, &labels, &corners, marked_count)
    {
        return Some(result);
    }
    if let Some(joins) = small
        && let Some(result) =
            pack_layout(positions, triangles, &neighbors, &areas, &joins.labels, &joins.corners, marked_count)
    {
        return Some(result);
    }
    if let Some(result) = pack_layout(positions, triangles, &neighbors, &areas, base_labels, base_uv, marked_count) {
        return Some(result);
    }
    merged
        .then(|| pack_with_small_joins(positions, triangles, &neighbors, &areas, &labels, &projected, marked_count))
        .flatten()
}

fn pack_with_small_joins(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    neighbors: &[Neighbors],
    areas: &[f64],
    labels: &[usize],
    corners: &[[DVec2; 3]],
    marked_count: usize,
) -> Option<Unwrapped> {
    if let Some(ChartLayout { labels, corners }) = small::reattach(positions, triangles, neighbors, labels, corners)
        && let Some(layout) = pack_layout(positions, triangles, neighbors, areas, &labels, &corners, marked_count)
    {
        return Some(layout);
    }
    pack_layout(positions, triangles, neighbors, areas, labels, corners, marked_count)
}

fn pack_layout(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    neighbors: &[Neighbors],
    areas: &[f64],
    labels: &[usize],
    corners: &[[DVec2; 3]],
    marked_count: usize,
) -> Option<Unwrapped> {
    let result = pack_candidate(triangles, neighbors, areas, labels, corners, marked_count)?;
    let (mut overlaps, complete) = review::check_overlaps(&result.corners);
    if !complete {
        return None;
    }
    if overlaps.is_empty() {
        return Some(result);
    }
    // Packed f32 UVs can close small gaps. Recover a few faces locally so
    // the existing shell layout can still be used.
    if overlaps.len() > (triangles.len() / 500).clamp(4, 128) {
        return None;
    }
    let mut kept = vec![true; triangles.len()];
    for &face in &overlaps {
        kept[face] = false;
    }
    overlaps.sort_unstable_by(|&a, &b| areas[b].total_cmp(&areas[a]).then_with(|| a.cmp(&b)));
    review::recover_clear_faces(&result.corners, &mut kept, overlaps.iter().copied());
    let mut labels = labels.to_vec();
    let mut corners = corners.to_vec();
    let first_label = labels.iter().max()? + 1;
    for (index, face) in overlaps.into_iter().filter(|&face| !kept[face]).enumerate() {
        let points = triangles[face].map(|v| positions[v as usize]);
        let [a, b, c] = points.map(|point| point.as_dvec3());
        let sides = [b - a, c - b, a - c];
        let start = (0..3).max_by(|&i, &j| sides[i].length_squared().total_cmp(&sides[j].length_squared()))?;
        let reordered = std::array::from_fn(|i| points[(start + i) % 3].as_dvec3());
        let projection = Projection::new(reordered, sides[0].cross(sides[1]) / areas[face]);
        labels[face] = first_label + index;
        corners[face] = points.map(|point| projection.point(point));
    }
    let result = pack_candidate(triangles, neighbors, areas, &labels, &corners, marked_count)?;
    let (overlaps, complete) = review::check_overlaps(&result.corners);
    (complete && overlaps.is_empty()).then_some(result)
}

fn pack_candidate(
    triangles: &[[u32; 3]],
    neighbors: &[Neighbors],
    areas: &[f64],
    labels: &[usize],
    corners: &[[DVec2; 3]],
    marked_count: usize,
) -> Option<Unwrapped> {
    let mut cuts = Vec::new();
    for (face, links) in neighbors.iter().enumerate() {
        for (side, link) in links.iter().enumerate() {
            if let Some(link) = link
                && face < link.face
                && (labels[face] != labels[link.face] || link.marked || !joined(corners, face, side, *link))
            {
                cuts.push(edge_key(triangles[face], side));
            }
        }
    }
    let cut = UvCutTopology::from_seams(triangles, &cuts)?;
    let count = labels.iter().max().copied()? + 1;
    let mut chart_vertices = vec![Vec::new(); count];
    let mut chart_uvs = vec![Vec::new(); count];
    let mut chart_area = vec![[0.0; 2]; count];
    let mut assigned = vec![false; cut.source_vertices.len()];
    for (face, (&id, vertices)) in labels.iter().zip(&cut.triangles).enumerate() {
        let [a, b, c] = corners[face];
        chart_area[id][0] += areas[face];
        chart_area[id][1] += (b - a).perp_dot(c - a);
        for (&v, uv) in vertices.iter().zip(corners[face]) {
            if !std::mem::replace(&mut assigned[v], true) {
                chart_vertices[id].push(v);
                chart_uvs[id].push(uv);
            }
        }
    }
    let flat = chart_vertices
        .into_iter()
        .zip(chart_uvs)
        .zip(chart_area)
        .filter(|((vertices, _), _)| !vertices.is_empty())
        .map(|((vertices, uv), [surface, flat])| flat_chart(vertices, uv, (surface / flat).sqrt()))
        .collect::<Option<Vec<_>>>()?;
    pack_cut(flat, &cut, marked_count).ok()
}

fn edge_key(triangle: [u32; 3], side: usize) -> [u32; 2] {
    let (a, b) = (triangle[side], triangle[(side + 1) % 3]);
    [a.min(b), a.max(b)]
}

// Surface winding is consistent across an interior edge, so its two
// oriented sides enumerate the same vertices in opposite order.
fn joined<T: PartialEq>(corners: &[[T; 3]], face: usize, side: usize, link: Link) -> bool {
    let other = usize::from(link.side);
    corners[face][side] == corners[link.face][(other + 1) % 3]
        && corners[face][(side + 1) % 3] == corners[link.face][other]
}

fn adjacency(triangles: &[[u32; 3]], seams: &[[u32; 2]]) -> Vec<Neighbors> {
    let marked: HashSet<_> = seams.iter().map(|&[a, b]| [a.min(b), a.max(b)]).collect();
    let mut open = HashMap::new();
    let mut neighbors = vec![[None; 3]; triangles.len()];
    for (face, &triangle) in triangles.iter().enumerate() {
        for side in 0..3 {
            let edge = edge_key(triangle, side);
            if let Some((other, other_side)) = open.remove(&edge) {
                let marked = marked.contains(&edge);
                neighbors[face][side] = Some(Link { face: other, side: other_side as u8, marked });
                neighbors[other][other_side] = Some(Link { face, side: side as u8, marked });
            } else {
                open.insert(edge, (face, side));
            }
        }
    }
    neighbors
}

struct ProjectionGrid {
    inverse_cell: f64,
    buckets: HashMap<IVec2, Vec<usize>>,
    wide: Vec<usize>,
    faces: Vec<([DVec2; 2], [DVec2; 3])>,
    checked: Vec<usize>,
    query: usize,
}

impl ProjectionGrid {
    fn new(inverse_cell: f64) -> Self {
        Self {
            inverse_cell,
            buckets: HashMap::new(),
            wide: Vec::new(),
            faces: Vec::new(),
            checked: Vec::new(),
            query: 0,
        }
    }

    fn insert(&mut self, points: [DVec2; 3], budget: &mut usize) -> Option<bool> {
        if !self.fits(points, budget)? {
            return Some(false);
        }
        self.push(points);
        Some(true)
    }

    fn fits(&mut self, points: [DVec2; 3], budget: &mut usize) -> Option<bool> {
        let [a, b, c] = points;
        let area = (b - a).perp_dot(c - a);
        if area <= 0.0 || !area.is_finite() {
            return Some(false);
        }
        let bounds = [a.min(b).min(c), a.max(b).max(c)];
        let cells = cells(bounds, self.inverse_cell);
        self.query += 1;
        let mut test = |id: usize| {
            if self.checked[id] == self.query {
                return Some(false);
            }
            self.checked[id] = self.query;
            *budget = budget.checked_sub(1)?;
            let ([lo, hi], other) = self.faces[id];
            Some(lo.cmplt(bounds[1]).all() && bounds[0].cmplt(hi).all() && review::overlaps_area(points, other))
        };
        if let Some(cells) = cells.clone() {
            for id in cells.filter_map(|cell| self.buckets.get(&cell)).flatten().chain(&self.wide) {
                if test(*id)? {
                    return Some(false);
                }
            }
        } else {
            for id in 0..self.faces.len() {
                if test(id)? {
                    return Some(false);
                }
            }
        }
        Some(true)
    }

    fn push(&mut self, points: [DVec2; 3]) {
        let [a, b, c] = points;
        let bounds = [a.min(b).min(c), a.max(b).max(c)];
        let id = self.faces.len();
        self.faces.push((bounds, points));
        self.checked.push(0);
        if let Some(cells) = cells(bounds, self.inverse_cell) {
            for cell in cells {
                self.buckets.entry(cell).or_default().push(id);
            }
        } else {
            self.wide.push(id);
        }
    }
}

fn cells(bounds: [DVec2; 2], inverse_cell: f64) -> Option<impl Iterator<Item = IVec2> + Clone> {
    let [lo, hi] = bounds.map(|p| (p * inverse_cell).floor().as_ivec2());
    let size = hi.as_i64vec2() - lo.as_i64vec2() + 1;
    // Fall back to the whole chart for projected faces spanning many cells.
    (size.x.saturating_mul(size.y) <= 64)
        .then(move || (lo.y..=hi.y).flat_map(move |y| (lo.x..=hi.x).map(move |x| IVec2::new(x, y))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_few_overlaps_do_not_discard_the_projection_layout() {
        let positions = [Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Z, Vec3::Z + Vec3::X, Vec3::Z + Vec3::Y];
        let triangles = [[0, 1, 2], [3, 4, 5]];
        let neighbors = adjacency(&triangles, &[]);
        let corners = [[DVec2::ZERO, DVec2::X, DVec2::Y]; 2];
        let result = pack_layout(&positions, &triangles, &neighbors, &[1.0; 2], &[0; 2], &corners, 0).unwrap();
        assert_eq!(review::check_overlaps(&result.corners), (Vec::new(), true));
        for [a, b, c] in result.corners {
            assert!((b - a).perp_dot(c - a) > 0.0);
        }
    }
}
