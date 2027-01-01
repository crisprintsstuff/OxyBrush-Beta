//! Connect each side of a guide in order when local diagonal swaps get stuck.
//! Each step consumes one edge of the boundary or row. The path with the
//! lowest total triangle cost joins both ends without skipping a guide edge.

use crate::auto_retopo::guide_pairs;
use glam::Vec3;
use oxy_mesh::{EdgeSet, retopo::edge_key};

pub(super) fn triangulate(
    cycle: &[u32],
    row: &[u32],
    positions: &[Vec3],
    normals: &[Vec3],
    chart: &[Vec3],
    spacing: f32,
) -> Option<(Vec<[u32; 3]>, EdgeSet)> {
    let nearest = |v: u32| {
        let dist = |u: u32| positions[u as usize].distance_squared(positions[v as usize]);
        cycle.iter().enumerate().min_by(|(_, a), (_, b)| dist(**a).total_cmp(&dist(**b))).map(|(i, _)| i)
    };
    let start = nearest(*row.first()?)?;
    let end = nearest(*row.last()?)?;
    if start == end {
        return None;
    }
    // Use the same winding, oriented area and span limits as the local
    // repair. Among viable triangles prefer a shorter span for the area.
    let cost = |triangle: [u32; 3]| {
        let [u, v, w] = triangle.map(|i| chart[i as usize].truncate());
        let [a, b, c] = triangle.map(|i| positions[i as usize]);
        let normal = triangle.map(|i| normals[i as usize]).into_iter().sum::<Vec3>();
        let area = (b - a).cross(c - a).dot(normal);
        let span = a.distance_squared(b).max(a.distance_squared(c)).max(b.distance_squared(c));
        if (v - u).perp_dot(w - u) > 0.0 && area >= 0.0001 * spacing * spacing && span <= 16.0 * spacing * spacing {
            span / area
        } else {
            f32::INFINITY
        }
    };
    let mut paired = EdgeSet::new();
    let mut faces = Vec::with_capacity(cycle.len() + 2 * (row.len() - 1));
    for (first, last, reverse) in [(start, end, false), (end, start, true)] {
        let count = (last + cycle.len() - first) % cycle.len() + 1;
        let rail: Vec<_> = cycle.iter().cycle().skip(first).take(count).copied().collect();
        let at = |j: usize| row[if reverse { row.len() - 1 - j } else { j }];
        // At (i,j) the two rails meet along the edge rail[i] -> at(j).
        // Retain one cost row and one flag per state for reconstruction.
        let mut costs = vec![f32::INFINITY; row.len()];
        costs[0] = 0.0;
        let mut from_row = vec![false; row.len() * rail.len()];
        for (i, &a) in rail.iter().enumerate() {
            for j in 0..row.len() {
                if i > 0 {
                    costs[j] += cost([rail[i - 1], a, at(j)]);
                }
                if j > 0 {
                    let next = costs[j - 1] + cost([a, at(j), at(j - 1)]);
                    if next < costs[j] {
                        costs[j] = next;
                        from_row[i * row.len() + j] = true;
                    }
                }
            }
        }
        if !costs.last()?.is_finite() {
            return None;
        }
        let (mut i, mut j) = (rail.len() - 1, row.len() - 1);
        while i + j > 0 {
            let along_row = from_row[i * row.len() + j];
            // Consecutive steps on opposite sides can form a quad. Keep
            // the chosen diagonal and hide it only for a convex pair with
            // a decent shape and at most a 45 degree change of normal.
            if i > 0 && j > 0 {
                let [a, b, c, d] = [rail[i - 1], rail[i], at(j), at(j - 1)];
                let turn = if along_row { !from_row[i * row.len() + j - 1] } else { from_row[(i - 1) * row.len() + j] };
                let corners = if along_row { [b, c, d, a] } else { [a, b, c, d] };
                if turn
                    && guide_pairs::pair_quality(positions, normals, &[], corners, std::f32::consts::FRAC_1_SQRT_2)
                        .is_some_and(|(score, _)| score > 0.4)
                {
                    let [x, y, z, w] = corners;
                    faces.extend([[x, y, z], [x, z, w]]);
                    paired.insert(edge_key(x, z));
                    i -= 1;
                    j -= 1;
                    continue;
                }
            }
            if along_row {
                faces.push([rail[i], at(j), at(j - 1)]);
                j -= 1;
            } else {
                faces.push([rail[i - 1], rail[i], at(j)]);
                i -= 1;
            }
        }
    }
    Some((faces, paired))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    // A convex chart hides a concave turn on the lower side in 3D.
    // Taking the triangle between the three lower vertices would invert it.
    fn patch() -> ([Vec3; 10], [Vec3; 10]) {
        let chart = [
            (-3.0, 0.0),
            (-2.0, -1.0),
            (0.0, -1.5),
            (2.0, -1.0),
            (3.0, 0.0),
            (1.0, 1.0),
            (-1.0, 1.0),
            (-2.0, 0.0),
            (0.0, 0.0),
            (2.0, 0.0),
        ]
        .map(|(x, y)| Vec3::new(x, y, 0.0));
        let mut positions = chart;
        positions[2].y = -0.45;
        (positions, chart)
    }

    #[test]
    fn unequal_sides_follow_every_guide_edge_in_both_directions() {
        let (positions, chart) = patch();
        let cycle = [0, 1, 2, 3, 4, 5, 6];
        for row in [[7, 8, 9], [9, 8, 7]] {
            let (faces, paired) = triangulate(&cycle, &row, &positions, &[Vec3::Z; 10], &chart, 1.0).unwrap();
            assert!(!paired.is_empty());
            assert_eq!(faces.len(), cycle.len() + 2 * (row.len() - 1));
            let mut edges = HashSet::new();
            for &[a, b] in &paired {
                assert_eq!(faces.iter().filter(|t| t.contains(&a) && t.contains(&b)).count(), 2);
            }
            for face in faces {
                for points in [positions, chart] {
                    let [a, b, c] = face.map(|v| points[v as usize]);
                    assert!((b - a).cross(c - a).z > 0.0);
                }
                for i in 0..3 {
                    let edge = [face[i], face[(i + 1) % 3]];
                    assert!(edges.insert(edge));
                }
            }
            for edge in row.windows(2) {
                assert!(!paired.contains(&edge_key(edge[0], edge[1])));
                assert!(edges.contains(&[edge[0], edge[1]]) && edges.contains(&[edge[1], edge[0]]));
            }
            for i in 0..cycle.len() {
                let [a, b] = [cycle[i], cycle[(i + 1) % cycle.len()]];
                assert!(edges.contains(&[a, b]));
                assert!(!edges.contains(&[b, a]));
            }
        }
    }

    #[test]
    fn rejects_inverted_lifts_and_oversized_spans() {
        let (positions, chart) = patch();
        let cycle = [0, 1, 2, 3, 4, 5, 6];
        let row = [7, 8, 9];
        assert!(triangulate(&cycle, &row, &positions, &[-Vec3::Z; 10], &chart, 1.0).is_none());
        assert!(triangulate(&cycle, &row, &positions, &[Vec3::Z; 10], &chart, 0.2).is_none());
    }
}
