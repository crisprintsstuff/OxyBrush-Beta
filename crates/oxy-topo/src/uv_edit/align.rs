//! Align selected UV fans or straighten open rows in the existing layout.
use std::collections::{BTreeMap, BTreeSet, HashSet};

use glam::Vec2;
use oxy_mesh::EdgeSet;

use super::{ComponentSelection, Topology, UvEditError, partial};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlignMode {
    Horizontal,
    Vertical,
    Straighten,
}

/// Points and pins are source corners (3 * face + slot). Welded copies
/// share one vote and move together. A seam's opposite copy is independent.
pub fn align_components(
    triangles: &[[u32; 3]],
    uv: &[[Vec2; 3]],
    selection: ComponentSelection<'_>,
    diagonals: &EdgeSet,
    pins: &[u32],
    mode: AlignMode,
) -> Result<Vec<[Vec2; 3]>, UvEditError> {
    let topology = Topology::new(triangles, uv)?;
    let cuts = BTreeSet::new();
    let fans = partial::fans(&topology, uv, &cuts);
    let fan = |&i: &u32| fans.get(i as usize).copied().ok_or(UvEditError::InvalidLayout);
    let pinned = pins.iter().map(fan).collect::<Result<HashSet<_>, _>>()?;
    let mut selected = BTreeSet::new();
    let mut links = BTreeSet::new();
    match selection {
        ComponentSelection::Points(points) => {
            for point in points {
                let id = fan(point)?;
                if !topology.mapped[id / 3] {
                    return Err(UvEditError::AlignSelection);
                }
                selected.insert(id);
            }
            if mode == AlignMode::Straighten {
                for (&edge, &(first, second)) in &topology.edges {
                    if diagonals.contains(&edge) {
                        continue;
                    }
                    for side in [Some(first), second].into_iter().flatten() {
                        let [a, b] = side.corners.map(|c| fans[3 * side.face + c]);
                        if selected.contains(&a) && selected.contains(&b) {
                            links.insert([a, b]);
                        }
                    }
                }
            }
        }
        ComponentSelection::Edges(edges) => {
            for edge in edges {
                let &(first, second) = topology.edges.get(&edge.vertices).ok_or(UvEditError::AlignSelection)?;
                let side = [Some(first), second]
                    .into_iter()
                    .flatten()
                    .find(|side| side.face == edge.face && topology.mapped[side.face])
                    .ok_or(UvEditError::AlignSelection)?;
                let ends = side.corners.map(|c| fans[3 * side.face + c]);
                selected.extend(ends);
                links.insert(ends);
            }
        }
    }

    let points = uv.as_flattened();
    let mut targets = BTreeMap::new();
    match mode {
        AlignMode::Horizontal | AlignMode::Vertical => {
            if selected.len() < 2 {
                return Err(UvEditError::AlignSelection);
            }
            // Ordered fan IDs keep the mean independent of pick order.
            let axis = usize::from(mode == AlignMode::Horizontal);
            let mut anchor = None;
            let mut sum = 0.;
            for &id in &selected {
                let value = points[id][axis];
                if pinned.contains(&id) && anchor.replace(value).is_some_and(|old| old != value) {
                    return Err(UvEditError::AlignPins);
                }
                sum += f64::from(value);
            }
            let value = anchor.unwrap_or((sum / selected.len() as f64) as f32);
            for id in selected {
                if points[id][axis] != value {
                    let mut p = points[id];
                    p[axis] = value;
                    targets.insert(id, p);
                }
            }
        }
        AlignMode::Straighten => {
            for row in rows(selected, links)? {
                let mut start = 0;
                for end in 1..row.len() {
                    if end + 1 == row.len() || pinned.contains(&row[end]) {
                        straighten_span(points, &row[start..=end], &mut targets)?;
                        start = end;
                    }
                }
            }
        }
    }

    let mut corners = uv.to_vec();
    for (point, id) in corners.as_flattened_mut().iter_mut().zip(&fans) {
        if let Some(&target) = targets.get(id) {
            *point = target;
        }
    }
    if corners == uv {
        return Err(UvEditError::NoTransformation);
    }
    if !partial::safe_edit(&topology, uv, &corners, &cuts) {
        return Err(UvEditError::AlignUnsafe);
    }
    Ok(corners)
}

// Order by connectivity, never by screen coordinates or click order.
// Consuming from endpoints leaves cycles and isolated points unvisited.
fn rows(mut remaining: BTreeSet<usize>, links: BTreeSet<[usize; 2]>) -> Result<Vec<Vec<usize>>, UvEditError> {
    let mut neighbors = BTreeMap::<_, Vec<_>>::new();
    for [a, b] in links {
        neighbors.entry(a).or_default().push(b);
        neighbors.entry(b).or_default().push(a);
    }
    let mut rows = Vec::new();
    for (&start, adjacent) in &neighbors {
        if adjacent.len() != 1 || !remaining.contains(&start) {
            continue;
        }
        let mut row = vec![start];
        remaining.remove(&start);
        let mut current = start;
        while let Some(&next) = neighbors[&current].iter().find(|id| remaining.contains(*id)) {
            if neighbors[&next].len() > 2 {
                return Err(UvEditError::StraightenRow);
            }
            remaining.remove(&next);
            row.push(next);
            current = next;
        }
        if row.len() < 3 {
            return Err(UvEditError::StraightenRow);
        }
        rows.push(row);
    }
    if rows.is_empty() || !remaining.is_empty() {
        return Err(UvEditError::StraightenRow);
    }
    Ok(rows)
}

fn straighten_span(points: &[Vec2], span: &[usize], targets: &mut BTreeMap<usize, Vec2>) -> Result<(), UvEditError> {
    let p = |i: usize| points[i].as_dvec2();
    let a = p(span[0]);
    let b = p(span[span.len() - 1]);
    if a == b {
        return Err(UvEditError::AlignUnsafe);
    }
    let length = |pair: &[usize]| p(pair[0]).distance(p(pair[1]));
    let total: f64 = span.windows(2).map(length).sum();
    let mut distance = 0.;
    for pair in span[..span.len() - 1].windows(2) {
        distance += length(pair);
        targets.insert(pair[1], a.lerp(b, distance / total).as_vec2());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::uv_edit::{
        ComponentSelection::{Edges, Points},
        UvEdge,
    };

    // Two quads share an unevenly spaced lower row. The last triangle
    // uses the same source edge but has its own UVs across the seam.
    const TRIS: [[u32; 3]; 5] = [[0, 1, 4], [0, 4, 3], [1, 2, 5], [1, 5, 4], [1, 0, 6]];
    fn strip() -> [[Vec2; 3]; 5] {
        let p = [
            Vec2::ZERO,
            Vec2::new(1., 0.5),
            Vec2::new(3., 0.),
            Vec2::new(0., 2.),
            Vec2::new(1., 2.),
            Vec2::new(3., 2.),
        ];
        let mut uv = [[Vec2::ZERO; 3]; 5];
        for i in 0..4 {
            uv[i] = TRIS[i].map(|v| p[v as usize]);
        }
        uv[4] = [Vec2::new(1., -1.), Vec2::new(-0., -1.), Vec2::new(0., -2.)];
        uv
    }
    const ROW: [UvEdge; 2] = [UvEdge { face: 2, vertices: [1, 2] }, UvEdge { face: 0, vertices: [0, 1] }];

    #[test]
    fn uv_align_weights_fans_once_and_respects_pins_on_duplicate_corners() {
        let uv = strip();
        let align = |sel, pins: &[u32]| align_components(&TRIS, &uv, sel, &EdgeSet::new(), pins, AlignMode::Horizontal);
        let mean = align(Points(&[6, 0, 7, 1, 9]), &[]).unwrap();
        assert_eq!(mean, align(Edges(&ROW), &[]).unwrap());
        for i in [0, 1, 3, 6, 7, 9] {
            assert_eq!(mean.as_flattened()[i].y, 0.5 / 3.);
        }
        let pinned = align(Points(&[0, 1, 7]), &[9]).unwrap();
        assert_eq!(pinned[0][0].y, 0.5);
        assert_eq!(pinned[2][1].y, 0.5);
        for (i, (before, after)) in uv.as_flattened().iter().zip(pinned.as_flattened()).enumerate() {
            assert_eq!(before.x.to_bits(), after.x.to_bits());
            if ![0, 3, 7].contains(&i) {
                assert_eq!(before.y.to_bits(), after.y.to_bits());
            }
        }
        assert_eq!(align(Edges(&ROW), &[3, 9]), Err(UvEditError::AlignPins));
        assert_eq!(align(Points(&[1, 6]), &[]), Err(UvEditError::AlignSelection));
        assert_eq!(align(Points(&[1, 77]), &[]), Err(UvEditError::InvalidLayout));
        assert_eq!(align(Points(&[0, 7]), &[]), Err(UvEditError::NoTransformation));
    }

    #[test]
    fn uv_straighten_follows_connectivity_and_preserves_relative_lengths() {
        let uv = strip();
        let straighten =
            |sel, pins: &[u32]| align_components(&TRIS, &uv, sel, &EdgeSet::new(), pins, AlignMode::Straighten);
        let result = straighten(Edges(&ROW), &[]).unwrap();
        assert_eq!(result, straighten(Points(&[7, 3, 9]), &[]).unwrap());
        let first = uv[0][0].distance(uv[0][1]);
        let second = uv[2][0].distance(uv[2][1]);
        let expected = Vec2::new(3. * first / (first + second), 0.);
        for (i, (before, after)) in uv.as_flattened().iter().zip(result.as_flattened()).enumerate() {
            if [1, 6, 9].contains(&i) {
                assert!(after.distance(expected) < 1e-6);
            } else {
                assert_eq!(before.to_array().map(f32::to_bits), after.to_array().map(f32::to_bits));
            }
        }
        assert_eq!(straighten(Edges(&ROW), &[9]), Err(UvEditError::NoTransformation));
        // Fork through vertex 1, closed triangle, and an isolated point.
        for ids in [&[0, 1, 7, 4][..], &[0, 1, 2], &[0, 1, 7, 12]] {
            assert_eq!(straighten(Points(ids), &[]), Err(UvEditError::StraightenRow));
        }
    }

    #[test]
    fn uv_straighten_ignores_polygon_diagonals_and_locks_interior_pins() {
        let uv = strip();
        // The diagonal 0-4 closes a triangle unless it is hidden. Moving
        // all three of that triangle's points to a line is still unsafe.
        let diagonal = EdgeSet::from([[0, 4]]);
        assert_eq!(
            align_components(&TRIS, &uv, Points(&[0, 1, 2]), &diagonal, &[], AlignMode::Straighten),
            Err(UvEditError::AlignUnsafe)
        );
        let tris = [[0, 1, 5], [1, 6, 5], [1, 2, 6], [2, 7, 6], [2, 3, 7], [3, 8, 7], [3, 4, 8], [4, 9, 8]];
        let points = [0., 0.5, 0.25, 0.6, 0., 2., 2., 2., 2., 2.];
        let uv = tris.map(|t| t.map(|v| Vec2::new((v % 5) as f32, points[v as usize])));
        let out =
            align_components(&tris, &uv, Points(&[19, 7, 0, 1, 13]), &EdgeSet::new(), &[9], AlignMode::Straighten)
                .unwrap();
        for (i, t) in tris.iter().enumerate() {
            for (j, &v) in t.iter().enumerate() {
                let p = out[i][j];
                match v {
                    1 => assert!((p.y - p.x / 8.).abs() < 1e-6),
                    3 => assert!((p.y - (4. - p.x) / 8.).abs() < 1e-6),
                    _ => assert_eq!(p, uv[i][j]),
                }
            }
        }
    }

    #[test]
    fn uv_alignment_rejects_collapses_unintended_welds_and_obstacles() {
        let mut uv = strip();
        let align = |uv: &[[Vec2; 3]], sel, pins: &[u32]| {
            align_components(&TRIS, uv, sel, &EdgeSet::new(), pins, AlignMode::Horizontal)
        };
        assert_eq!(align(&uv, Points(&[0, 1, 2]), &[]), Err(UvEditError::AlignUnsafe));
        // Two copies of the same edge must never be sewn by alignment.
        assert_eq!(align(&uv, Points(&[0, 1, 12]), &[12]), Err(UvEditError::AlignUnsafe));
        uv[4] = [Vec2::new(1., 0.1), Vec2::new(0.8, 0.1), Vec2::new(0.9, 0.2)];
        assert_eq!(align(&uv, Edges(&ROW), &[0]), Err(UvEditError::AlignUnsafe));
    }
}
