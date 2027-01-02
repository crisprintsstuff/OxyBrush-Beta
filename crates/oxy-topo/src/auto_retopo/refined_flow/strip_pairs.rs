//! Remove junctions from the triangular transitions on either side of
//! a locked row, before the first subdivision creates their face points.

use super::Cage;
use crate::auto_retopo::guide_pairs;
use oxy_mesh::{EdgeSet, retopo::edge_key};
use std::collections::HashMap;

pub(super) fn paired(cage: &Cage, locked: &[u32], minimum: usize, angle: f32) -> Option<Cage> {
    let sharp = angle.clamp(0., 45.).to_radians().cos();
    let locked: EdgeSet = locked.windows(2).map(|p| edge_key(p[0], p[1])).collect();
    let mut degree = vec![0; cage.positions.len()];
    let mut edges = HashMap::new();
    let mut candidates = Vec::new();
    let mut total = 0;
    for (face, polygon) in cage.faces.iter().enumerate() {
        // One quad per corner after subdivision. On a closed cage
        // the incident polygon count is also the edge degree.
        total += polygon.len();
        for &v in &polygon.corners {
            degree[v as usize] += 1;
        }
        let &[a, b, c] = polygon.corners.as_slice() else {
            continue;
        };
        for [a, b, c] in [[a, b, c], [b, c, a], [c, a, b]] {
            if locked.contains(&edge_key(a, b)) || cage.crease(a, b) > 0.0 {
                continue;
            }
            if let Some((other, d)) = edges.remove(&[b, a]) {
                let corners = [a, d, b, c];
                if let Some((score, _)) = guide_pairs::pair_quality(&cage.positions, &[], &[], corners, sharp)
                    && score > 0.4
                {
                    candidates.push((score, corners, face, other));
                }
            } else {
                edges.insert([a, b], (face, c));
            }
        }
    }
    candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut result = None;
    for (_, corners, i, j) in candidates {
        if total < minimum + 2 {
            break;
        }
        let [u, _, v, _] = corners.map(|v| v as usize);
        // A pair eliminates two three-way face points. Do not replace
        // them with two new junctions or leave a two-edge vertex.
        if degree[u] < 4 || degree[v] < 4 || degree[u] == 4 && degree[v] == 4 {
            continue;
        }
        let out = result.get_or_insert_with(|| cage.clone());
        if out.faces[i].len() != 3 || out.faces[j].len() != 3 {
            continue;
        }
        out.faces[i].corners = corners.to_vec();
        out.faces[j].corners.clear();
        degree[u] -= 1;
        degree[v] -= 1;
        total -= 2;
    }
    if let Some(out) = &mut result {
        out.faces.retain(|face| !face.is_empty());
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxy_mesh::{polyedit, primitives, retopo::Face};

    #[test]
    fn removes_triangle_centers_without_hiding_a_guide_or_crease() {
        let mut cage = polyedit::cage_from_mesh(&primitives::cube(3, 3.0));
        // Split a regular quad to create two five-way vertices and
        // two future three-way face points in the subdivided mesh.
        let mut degree = vec![0; cage.positions.len()];
        for face in &cage.faces {
            for &v in &face.corners {
                degree[v as usize] += 1;
            }
        }
        let index = cage.faces.iter().position(|f| f.corners.iter().all(|&v| degree[v as usize] == 4)).unwrap();
        let [a, b, c, d] = cage.faces.swap_remove(index).as_quad().unwrap();
        let target = cage.faces.len() * 4 + 4;
        cage.faces.push(Face::new(vec![a, b, c]));
        cage.faces.push(Face::new(vec![a, c, d]));
        let joined = paired(&cage, &[a, b], target, 45.).unwrap();
        assert_eq!(joined.faces.len() * 4, target);
        assert!(joined.faces.iter().all(|f| f.len() == 4));
        assert!(joined.edges().contains(&edge_key(a, b)));
        assert!(!joined.edges().contains(&edge_key(a, c)));
        assert!(paired(&cage, &[], target + 1, 45.).is_none());
        assert!(paired(&cage, &[c, a], target, 45.).is_none());
        cage.set_crease(a, c, 1.);
        assert!(paired(&cage, &[], target, 45.).is_none());
    }
}
