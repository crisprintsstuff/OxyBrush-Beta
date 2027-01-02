//! Reroute the edge between a transition triangle and its neighbor.
//! Subdivision preserves the valence of every coarse vertex, so a
//! better split here also removes junctions from the dense mesh.

use glam::Vec3;
use oxy_mesh::{
    EdgeSet,
    retopo::{Cage, edge_key},
};
use std::collections::HashMap;

struct Rotation {
    faces: [usize; 2],
    old: [u32; 2],
    // Closed patch boundary, starting with the new triangle. The
    // remaining polygon runs from the triangle's third vertex to its first.
    ring: Vec<u32>,
    gain: (i32, i32),
    quality: f32,
}

pub(super) fn regularized(cage: &Cage, row: &[u32], angle: f32) -> Option<Cage> {
    if cage.triangle_count() == 0 {
        return None;
    }
    let locked: EdgeSet = row.windows(2).map(|p| edge_key(p[0], p[1])).collect();
    let mut degree = vec![0i32; cage.positions.len()];
    for f in &cage.faces {
        for &v in &f.corners {
            degree[v as usize] += 1;
        }
    }
    let sharp = angle.clamp(0., 45.).to_radians().cos();
    let mut result = None;
    // A rotation can open up a better split on the next triangle.
    // Bound the work even for a long chain of transitions.
    for _ in 0..5 {
        let mut moves = candidates(result.as_ref().unwrap_or(cage), &degree, &locked, sharp);
        if moves.is_empty() {
            break;
        }
        moves.sort_by(|a, b| b.gain.cmp(&a.gain).then(b.quality.total_cmp(&a.quality)));
        let out = result.get_or_insert_with(|| cage.clone());
        let mut used = vec![false; cage.positions.len()];
        for Rotation { faces: [i, j], ring, old, .. } in moves {
            // Only use disjoint patches so all scores and link checks
            // remain valid until we rebuild adjacency on the next pass.
            if ring.iter().any(|&v| used[v as usize]) {
                continue;
            }
            for &v in &ring {
                used[v as usize] = true;
            }
            for v in old {
                degree[v as usize] -= 1;
            }
            for v in [ring[0], ring[2]] {
                degree[v as usize] += 1;
            }
            out.faces[i].corners = ring[..3].to_vec();
            out.faces[j].corners = ring[2..].to_vec();
        }
    }
    result
}

fn candidates(cage: &Cage, degree: &[i32], locked: &EdgeSet, sharp: f32) -> Vec<Rotation> {
    let mut edges = HashMap::new();
    for (i, f) in cage.faces.iter().enumerate() {
        for (k, &a) in f.corners.iter().enumerate() {
            edges.insert([a, f.corners[(k + 1) % f.len()]], i);
        }
    }
    let mut moves = Vec::new();
    // Iterate in face order so ties are independent of hash order.
    for (i, left) in cage.faces.iter().enumerate() {
        let &[x, y, z] = left.corners.as_slice() else { continue };
        for [a, b, c] in [[x, y, z], [y, z, x], [z, x, y]] {
            if locked.contains(&edge_key(a, b)) || cage.crease(a, b) > 0.0 {
                continue;
            }
            let Some(&j) = edges.get(&[b, a]) else { continue };
            let right = &cage.faces[j];
            if left.group != right.group || !matches!(right.len(), 3 | 4) || (right.len() == 3 && j < i) {
                continue;
            }
            let n0 = normal(&cage.positions, &left.corners);
            let n1 = normal(&cage.positions, &right.corners);
            if n0.dot(n1) < sharp {
                continue;
            }
            let axis = (n0 + n1).normalize_or_zero();
            // Walk b -> c -> a and continue around the other face, omitting
            // the common edge. Only a simple disk admits a new diagonal.
            let mut boundary = vec![b, c, a];
            let start = right.corners.iter().position(|&v| v == a).unwrap();
            boundary.extend(right.corners.iter().cycle().skip(start + 1).take(right.len() - 2).copied());
            if boundary.iter().enumerate().any(|(k, v)| boundary[..k].contains(v)) {
                continue;
            }
            let count = if right.len() == 3 { 2 } else { 5 };
            for k in 1..count {
                let new = [boundary[k], boundary[(k + 2) % boundary.len()]];
                if edges.contains_key(&new) {
                    continue;
                }
                let Some(gain) = improvement(&boundary, degree, [a, b], new) else { continue };
                let mut ring = boundary.clone();
                ring.rotate_left(k);
                ring.push(ring[0]);
                let Some(quality) = quality(&cage.positions, &ring, axis, sharp) else { continue };
                moves.push(Rotation { faces: [i, j], ring, old: [a, b], gain, quality });
            }
        }
    }
    moves
}

// Prefer more four-way vertices. A tie is useful only when it reduces
// the sum of squared deviations from four, for instance by spreading
// the edges of an eight-way vertex. Neither metric may get worse.
fn improvement(boundary: &[u32], degree: &[i32], old: [u32; 2], new: [u32; 2]) -> Option<(i32, i32)> {
    let mut regular = 0;
    let mut balance = 0;
    for &v in boundary {
        let before = degree[v as usize];
        let after = before - i32::from(old.contains(&v)) + i32::from(new.contains(&v));
        if after < 3 {
            return None;
        }
        regular += i32::from(after == 4) - i32::from(before == 4);
        balance += (before - 4).pow(2) - (after - 4).pow(2);
    }
    (regular >= 0 && balance >= 0 && (regular > 0 || balance > 0)).then_some((regular, balance))
}

fn normal(p: &[Vec3], f: &[u32]) -> Vec3 {
    let at = |k: usize| p[f[k] as usize];
    (at(2) - at(0)).cross(at(f.len() - 1) - at(1)).normalize_or_zero()
}

fn quality(p: &[Vec3], ring: &[u32], axis: Vec3, sharp: f32) -> Option<f32> {
    let faces = [&ring[..3], &ring[2..]];
    if normal(p, faces[0]).dot(normal(p, faces[1])) < sharp {
        return None;
    }
    // Signed corner sines in the old tangent plane reject inverted,
    // concave and nearly collapsed replacements.
    let mut score = 1.0f32;
    for face in faces {
        for (i, &v) in face.iter().enumerate() {
            let edge = |k: usize| (p[face[k % face.len()] as usize] - p[v as usize]).normalize_or_zero();
            let sine = edge(i + 1).cross(edge(i + face.len() - 1)).dot(axis);
            if sine <= 0.1 {
                return None;
            }
            score = score.min(sine);
        }
    }
    Some(score)
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxy_mesh::retopo::Face;

    // A pentagonal cap on a closed pyramid. Splitting the spoke from
    // 1 to the apex gives the ends of the cap diagonal five edges each.
    fn pyramid() -> Cage {
        let mut cage = Cage::default();
        for i in 0..5 {
            let (y, x) = (std::f32::consts::TAU * i as f32 / 5.).sin_cos();
            cage.positions.push(Vec3::new(x, y, 0.));
        }
        cage.positions.push(Vec3::NEG_Z);
        cage.positions.push(cage.positions[1].midpoint(Vec3::NEG_Z));
        cage.faces.push(Face::new(vec![0, 1, 2]));
        cage.faces.push(Face::new(vec![2, 3, 4, 0]));
        for [a, b, c] in [[1, 0, 6], [6, 0, 5], [2, 1, 6], [2, 6, 5], [3, 2, 5], [4, 3, 5], [0, 4, 5]] {
            cage.faces.push(Face::with_group(vec![a, b, c], 1));
            cage.set_crease(a, b, 1.);
            cage.set_crease(b, c, 1.);
            cage.set_crease(c, a, 1.);
        }
        cage
    }

    #[test]
    fn turns_a_transition_edge_without_moving_the_row_or_changing_the_budget() {
        let cage = pyramid();
        let mut result = regularized(&cage, &[4, 0, 1], 45.).unwrap();
        assert_eq!(result.positions, cage.positions);
        assert_eq!(result.quad_count(), cage.quad_count());
        assert_eq!(result.triangle_count(), cage.triangle_count());
        assert_eq!(result.faces[2..], cage.faces[2..]);
        assert!(!result.edges().contains(&[0, 2]));
        assert!(result.edges().contains(&[0, 4]) && result.edges().contains(&[0, 1]));
        let irregular =
            |cage: &Cage| (0..5).filter(|v| cage.faces.iter().filter(|f| f.corners.contains(v)).count() != 4).count();
        assert_eq!(irregular(&cage), 5);
        assert_eq!(irregular(&result), 1);
        assert!(crate::check_watertight(&result.build_mesh().unwrap()));
    }

    #[test]
    fn leaves_protected_edges_and_folded_patches_alone() {
        let mut cage = pyramid();
        assert!(regularized(&cage, &[2, 0], 45.).is_none());
        cage.faces[0].group = 2;
        assert!(regularized(&cage, &[], 45.).is_none());
        cage.faces[0].group = 0;
        cage.set_crease(0, 2, 1.);
        assert!(regularized(&cage, &[], 45.).is_none());
        cage.set_crease(0, 2, 0.);
        cage.positions[1].z = 3.;
        assert!(regularized(&cage, &[], 45.).is_none());
    }

    #[test]
    fn rejects_a_second_edge_between_the_same_vertices() {
        let mut cage = pyramid();
        // Block both possible four-junction improvements in the cap.
        cage.faces.push(Face::with_group(vec![1, 3, 4], 2));
        cage.faces.push(Face::with_group(vec![4, 3, 1], 3));
        let degree = [5, 3, 5, 3, 3, 5, 4];
        let options = candidates(&cage, &degree, &EdgeSet::default(), 0.7);
        assert!(options.iter().all(|r| r.gain.0 < 4));
    }
}
