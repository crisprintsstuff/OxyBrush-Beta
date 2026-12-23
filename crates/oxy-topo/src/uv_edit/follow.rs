//! Propagate the active face's UV frame across a rectangular quad lattice.
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use glam::{DVec2, IVec2, Vec2, Vec3};
use oxy_mesh::EdgeSet;

use super::{Topology, UvEditError, partial};
use crate::unwrap::stretched_faces;

#[derive(Debug)]
pub struct FollowedQuads {
    pub corners: Vec<[Vec2; 3]>,
    pub quads: usize,
    pub previous_stretch: usize,
    pub outside_base_tile: bool,
}

struct Quad {
    faces: [usize; 2],
    // UV fan representatives in perimeter order, independent of winding.
    ring: [usize; 4],
}

impl Quad {
    fn sides(&self) -> impl Iterator<Item = [usize; 4]> + '_ {
        (0..4).map(|i| std::array::from_fn(|j| self.ring[(i + j) % 4]))
    }
}

fn edge(a: usize, b: usize) -> [usize; 2] {
    [a.min(b), a.max(b)]
}

// A shared side determines the two new grid coordinates. Checking the
// inverse map too catches distinct UV points trying to occupy one cell.
fn lattice(
    quads: &[Quad],
    seed: usize,
    blocked: &HashSet<[usize; 2]>,
) -> Result<(Vec<usize>, HashMap<usize, IVec2>), UvEditError> {
    let mut sides = HashMap::new();
    let mut adjacent = HashMap::new();
    for (i, quad) in quads.iter().enumerate() {
        for [a, b, ..] in quad.sides() {
            let key = edge(a, b);
            if !blocked.contains(&key)
                && let Some(j) = sides.insert(key, i)
            {
                adjacent.insert((i, key), j);
                adjacent.insert((j, key), i);
            }
        }
    }
    let mut coords = HashMap::new();
    let mut occupied = HashMap::new();
    let mut place = |id, p| {
        if coords.insert(id, p).is_some_and(|old| old != p) || occupied.insert(p, id).is_some_and(|old| old != id) {
            return Err(UvEditError::QuadConflict);
        }
        Ok(())
    };
    let unit = [IVec2::ZERO, IVec2::X, IVec2::ONE, IVec2::Y];
    let mut queue = VecDeque::from([(seed, unit)]);
    let mut reached = Vec::new();
    let mut seen = vec![false; quads.len()];
    while let Some((i, grid)) = queue.pop_front() {
        for (id, p) in quads[i].ring.into_iter().zip(grid) {
            place(id, p)?;
        }
        if std::mem::replace(&mut seen[i], true) {
            continue;
        }
        reached.push(i);
        for (k, [a, b, ..]) in quads[i].sides().enumerate() {
            let Some(&j) = adjacent.get(&(i, edge(a, b))) else { continue };
            if seen[j] {
                continue;
            }
            let origin = grid[k];
            let along = grid[(k + 1) % 4] - origin;
            let across = origin - grid[(k + 3) % 4];
            let ring = quads[j].ring;
            let mut next = [IVec2::ZERO; 4];
            let start = ring.iter().position(|&v| v == a).unwrap();
            let step = if ring[(start + 1) % 4] == b { 1 } else { 3 };
            for n in 0..4 {
                next[(start + step * n) % 4] = origin + [IVec2::ZERO, along, along + across, across][n];
            }
            queue.push_back((j, next));
        }
    }
    if reached.len() < 2 {
        return Err(UvEditError::QuadSelection);
    }
    Ok((reached, coords))
}

/// Source triangle indices, including either triangle of the reference quad.
pub struct QuadSelection<'a> {
    pub faces: &'a [usize],
    pub active: usize,
}

/// Select both triangles across each continuous internal diagonal. Never cut a
/// boundary or move the unselected side of a shared UV point.
pub fn follow_active_quads(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    uv: &[[Vec2; 3]],
    diagonals: &EdgeSet,
    marks: &[[u32; 2]],
    pins: &[u32],
    QuadSelection { faces: selected, active }: QuadSelection<'_>,
) -> Result<FollowedQuads, UvEditError> {
    let topo = Topology::new(triangles, uv)?;
    if triangles.as_flattened().iter().any(|&v| v as usize >= positions.len())
        || selected.iter().any(|&i| i >= uv.len())
    {
        return Err(UvEditError::InvalidLayout);
    }
    let cuts = BTreeSet::new();
    let fans = partial::fans(&topo, uv, &cuts);
    let mut fixed = vec![false; fans.len()];
    for &pin in pins {
        fixed[*fans.get(pin as usize).ok_or(UvEditError::InvalidLayout)?] = true;
    }
    let mut blocked = HashSet::new();
    let marked: EdgeSet = marks.iter().map(|&[a, b]| [a.min(b), a.max(b)]).collect();
    for key in &marked {
        if let Some(&(a, b)) = topo.edges.get(key) {
            for side in [Some(a), b].into_iter().flatten() {
                let [u, v] = side.corners.map(|c| fans[3 * side.face + c]);
                blocked.insert(edge(u, v));
                fixed[u] = true;
                fixed[v] = true;
            }
        }
    }
    let mut hidden = vec![0; uv.len()];
    for e in diagonals {
        if let Some(&(a, Some(b))) = topo.edges.get(e)
            && a.endpoints(uv) == b.endpoints(uv)
        {
            hidden[a.face] += 1;
            hidden[b.face] += 1;
        }
    }
    let selected: HashSet<_> = selected.iter().copied().collect();
    let mut quads = Vec::new();
    for e in diagonals {
        let Some(&(a, Some(b))) = topo.edges.get(e) else { continue };
        let faces = [a.face, b.face];
        if marked.contains(e)
            || a.endpoints(uv) != b.endpoints(uv)
            || !faces.iter().all(|&i| selected.contains(&i) && topo.mapped[i] && hidden[i] == 1)
        {
            continue;
        }
        let [x, y] = a.corners.map(|c| fans[3 * a.face + c]);
        quads.push(Quad { faces, ring: [x, fans[3 * a.face + a.opposite], y, fans[3 * b.face + b.opposite]] });
    }
    let seed = quads.iter().position(|q| q.faces.contains(&active)).ok_or(UvEditError::QuadSelection)?;
    let (reached, coords) = lattice(&quads, seed, &blocked)?;
    let mut moving = vec![false; uv.len()];
    let mut links = BTreeSet::new();
    for &i in &reached {
        for face in quads[i].faces {
            moving[face] = true;
        }
        for [a, b, ..] in quads[i].sides() {
            links.insert(edge(a, b));
        }
    }
    for (i, &fan) in fans.iter().enumerate() {
        if !moving[i / 3] {
            fixed[fan] = true;
        }
    }
    let points = uv.as_flattened();
    let [a, b, c, d] = quads[seed].ring.map(|id| {
        fixed[id] = true;
        points[id].as_dvec2()
    });
    let u = ((b - a) + (c - d)) * 0.5;
    let v = ((d - a) + (c - b)) * 0.5;
    let origin = (a + b + c + d) * 0.25 - (u + v) * 0.5;
    if u.perp_dot(v) == 0. {
        return Err(UvEditError::QuadConflict);
    }
    let ideal = |id: usize| {
        let xy = coords[&id].as_dvec2();
        origin + u * xy.x + v * xy.y
    };
    let free: Vec<_> = coords.keys().copied().filter(|&id| !fixed[id]).collect();
    if free.is_empty() {
        return Err(UvEditError::QuadLocked);
    }
    // Diffuse anchor offsets over the grid. Sorted links make the sums
    // deterministic, even when selections arrive in different orders.
    let mut offset = vec![DVec2::ZERO; fans.len()];
    let mut degree = vec![0u32; fans.len()];
    for &id in coords.keys() {
        if fixed[id] {
            offset[id] = points[id].as_dvec2() - ideal(id);
        }
    }
    for &[i, j] in &links {
        degree[i] += 1;
        degree[j] += 1;
    }
    let mut sum = vec![DVec2::ZERO; fans.len()];
    for _ in 0..24 {
        for &[i, j] in &links {
            sum[i] += offset[j];
            sum[j] += offset[i];
        }
        for &i in &free {
            offset[i] = sum[i] / f64::from(degree[i]);
            sum[i] = DVec2::ZERO;
        }
    }
    // Equal midpoint sums on the two diagonals characterize a
    // parallelogram. Project toward that constraint while retaining the
    // reference spacing, especially where the perimeter is locked.
    for &id in coords.keys() {
        offset[id] += ideal(id);
    }
    let targets = offset;
    let mut fit = targets.clone();
    degree.fill(0);
    for &q in &reached {
        for id in quads[q].ring {
            degree[id] += 1;
        }
    }
    for _ in 0..16 {
        for &q in &reached {
            let [a, b, c, d] = quads[q].ring;
            let error = (fit[a] - fit[b] + fit[c] - fit[d]) * 0.25;
            sum[a] -= error;
            sum[b] += error;
            sum[c] -= error;
            sum[d] += error;
        }
        for &i in &free {
            fit[i] = (fit[i] + sum[i] / f64::from(degree[i])).lerp(targets[i], 0.05);
            sum[i] = DVec2::ZERO;
        }
    }
    let deviation = |layout: &[[Vec2; 3]]| -> f64 {
        reached
            .iter()
            .map(|&q| {
                let [a, b, c, d] = quads[q].ring.map(|id| layout.as_flattened()[id].as_dvec2());
                (b - a).angle_to(c - d).abs() + (c - b).angle_to(d - a).abs()
            })
            .sum()
    };
    let before = deviation(uv);
    let count =
        |layout: &[[Vec2; 3]]| stretched_faces(positions, triangles, layout).filter(|i| selected.contains(i)).count();
    let previous_stretch = count(uv);
    let mut corners = uv.to_vec();
    for n in 0..6 {
        let t = 0.5_f64.powi(n);
        let mut outside_base_tile = false;
        for (i, &fan) in fans.iter().enumerate() {
            if moving[i / 3] && !fixed[fan] {
                let p = points[i].as_dvec2().lerp(fit[fan], t).as_vec2();
                corners[i / 3][i % 3] = p;
                outside_base_tile |= p.min_element() < 0. || p.max_element() > 1.;
            }
        }
        if corners == uv {
            return Err(UvEditError::NoTransformation);
        }
        if deviation(&corners) <= before + 1e-6 * reached.len() as f64
            && count(&corners) <= previous_stretch
            && partial::safe_edit(&topo, uv, &corners, &cuts)
        {
            return Ok(FollowedQuads { corners, quads: reached.len(), previous_stretch, outside_base_tile });
        }
    }
    Err(UvEditError::QuadUnsafe)
}

#[cfg(test)]
mod tests {
    use super::*;
    const TRIS: [[u32; 3]; 6] = [[0, 1, 5], [0, 5, 4], [1, 2, 6], [1, 6, 5], [2, 3, 7], [2, 7, 6]];
    fn run(faces: &[usize], marks: &[[u32; 2]], pins: &[u32], split: bool) -> Result<FollowedQuads, UvEditError> {
        let pos: [_; 8] = std::array::from_fn(|i| Vec3::new((i % 4) as f32, (i / 4) as f32, 0.));
        let mut uv = TRIS
            .map(|tri| tri.map(|v| pos[v as usize].truncate() + if v == 6 { Vec2::new(0.2, 0.1) } else { Vec2::ZERO }));
        if split {
            for p in uv[4..].iter_mut().flatten() {
                p.x += 2.;
            }
        }
        follow_active_quads(
            &pos,
            &TRIS,
            &uv,
            &EdgeSet::from([[0, 5], [1, 6], [2, 7]]),
            marks,
            pins,
            QuadSelection { faces, active: 1 },
        )
    }
    #[test]
    fn uv_follow_preserves_the_reference_stops_at_splits_and_pins() {
        let faces = [0, 1, 2, 3, 4, 5];
        let out = run(&faces, &[], &[], false).unwrap();
        assert_eq!(out.quads, 3);
        for (i, tri) in TRIS.iter().enumerate() {
            assert_eq!(out.corners[i], tri.map(|v| Vec2::new((v % 4) as f32, (v / 4) as f32)));
        }
        let split = run(&faces, &[], &[], true).unwrap();
        assert_eq!(split.quads, 2);
        assert_eq!(split.corners[2][2], Vec2::new(2., 1.));
        assert_eq!(split.corners[5][2], Vec2::new(4.2, 1.1));
        let pinned = run(&faces, &[], &[10], false).unwrap();
        assert_eq!(pinned.corners[2][2], Vec2::new(2.2, 1.1));
        assert_eq!(pinned.corners[5][2], pinned.corners[2][2]);
        assert_eq!(run(&faces, &[[1, 5]], &[], false).unwrap_err(), UvEditError::QuadSelection);
        assert_eq!(run(&faces[..4], &[], &[], false).unwrap_err(), UvEditError::QuadLocked);
        assert_eq!(run(&faces, &[[6, 2]], &[], false).unwrap_err(), UvEditError::QuadLocked);
    }
    #[test]
    fn uv_follow_rejects_a_pole_and_visits_a_regular_grid_once() {
        let make = |ring| Quad { ring, faces: [0, 1] };
        let grid = [make([0, 1, 4, 3]), make([1, 2, 5, 4]), make([3, 4, 7, 6]), make([4, 5, 8, 7])];
        let (reached, coords) = lattice(&grid, 0, &HashSet::new()).unwrap();
        assert_eq!(reached.len(), 4);
        assert_eq!(coords[&8], IVec2::splat(2));
        let pole = [make([0, 1, 2, 3]), make([0, 3, 4, 5]), make([0, 5, 6, 1])];
        assert_eq!(lattice(&pole, 0, &HashSet::new()).unwrap_err(), UvEditError::QuadConflict);
    }
}
