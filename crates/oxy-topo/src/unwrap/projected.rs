//! Grow connected UV charts whose projected triangles retain their shape.

use super::{Unwrapped, flat_chart, pack_cut, review};
use crate::uv_cut::UvCutTopology;
use glam::{DVec2, DVec3, IVec2, Vec2, Vec3};
use std::collections::{HashMap, HashSet};

// Orthogonal projection scales the short direction by the face normal's
// dot product with the chart normal. Keep a margin under 2:1 stretch.
const MIN_NORMAL_DOT: f64 = 0.52;

mod curved;
mod hinted;
type Neighbors = [Option<Link>; 3];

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
        let normal = if normal.dot(seed_normal) >= MIN_NORMAL_DOT { normal } else { seed_normal };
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
            if projected_area < areas[face] * MIN_NORMAL_DOT
                || neighbors[face].iter().flatten().any(|link| link.marked && labels[link.face] == id)
            {
                continue;
            }
            let points = triangles[face].map(|v| projection.point(positions[v as usize]));
            if !grid.insert(points, &mut budget)? {
                continue;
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
    let mut merged_labels = labels.clone();
    let mut merged_uv = projected.clone();
    let merged = curved::merge(positions, triangles, &areas, &neighbors, &mut merged_labels, &mut merged_uv, &[]);
    let (base_labels, base_uv) = if merged { (&merged_labels, &merged_uv) } else { (&labels, &projected) };
    if let Some(hinted::Layout { labels, corners, retained }) =
        hinted::join(positions, triangles, &neighbors, existing, base_labels, base_uv)
    {
        let mut rejoined_labels = labels.clone();
        let mut rejoined_uv = corners.clone();
        // Nearby fallback patches can join after taking out the hinted charts.
        if curved::merge(positions, triangles, &areas, &neighbors, &mut rejoined_labels, &mut rejoined_uv, &retained)
            && let Some(result) =
                pack_layout(triangles, &neighbors, &areas, &rejoined_labels, &rejoined_uv, marked_count)
        {
            return Some(result);
        }
        if let Some(result) = pack_layout(triangles, &neighbors, &areas, &labels, &corners, marked_count) {
            return Some(result);
        }
    }
    if merged && let Some(result) = pack_layout(triangles, &neighbors, &areas, &merged_labels, &merged_uv, marked_count)
    {
        return Some(result);
    }
    pack_layout(triangles, &neighbors, &areas, &labels, &projected, marked_count)
}

fn pack_layout(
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
    let result = pack_cut(flat, &cut, marked_count).ok()?;
    // Quantization into packed f32 coordinates can collapse small gaps.
    let (overlaps, complete) = review::check_overlaps(&result.corners);
    (complete && overlaps.is_empty()).then_some(result)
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
        let id = self.faces.len();
        self.faces.push((bounds, points));
        self.checked.push(0);
        if let Some(cells) = cells {
            for cell in cells {
                self.buckets.entry(cell).or_default().push(id);
            }
        } else {
            self.wide.push(id);
        }
        Some(true)
    }
}

fn cells(bounds: [DVec2; 2], inverse_cell: f64) -> Option<impl Iterator<Item = IVec2> + Clone> {
    let [lo, hi] = bounds.map(|p| (p * inverse_cell).floor().as_ivec2());
    let size = hi.as_i64vec2() - lo.as_i64vec2() + 1;
    // Fall back to the whole chart for projected faces spanning many cells.
    (size.x.saturating_mul(size.y) <= 64)
        .then(move || (lo.y..=hi.y).flat_map(move |y| (lo.x..=hi.x).map(move |x| IVec2::new(x, y))))
}
