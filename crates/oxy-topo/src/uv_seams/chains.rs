//! Round one translation along each constant-rotation seam chain.

use super::{SeamForest, Transform, UvSeamTransition, grid_translation};
use crate::uv_cut::UvCutTopology;
use glam::{DVec2, Vec2};
use std::collections::HashMap;

pub(super) fn transitions(cut: &UvCutTopology, uv: &[Vec2], turns: &[u8]) -> Option<Vec<(UvSeamTransition, f64)>> {
    let mut chains = SeamForest::new(cut.seams.len());
    let mut endpoints = HashMap::new();
    let mut desired = Vec::with_capacity(cut.seams.len());
    for (seam, (&[first, second], &turn)) in cut.seams.iter().zip(turns).enumerate() {
        let [Some(a), Some(b)] = std::array::from_fn(|end| {
            let first = uv.get(first[end])?.as_dvec2();
            let second = uv.get(second[end])?.as_dvec2();
            Some(second - Transform::rotate(first, turn))
        }) else {
            return None;
        };
        desired.push([a, b]);
        for (a, b) in first.into_iter().zip(second) {
            if a == b {
                // A rotational tip has no distinct seam sides to compare.
                continue;
            }
            let (pair, canonical_turn, translation_turn) =
                if a < b { ([a, b], turn, 0) } else { ([b, a], (4 - turn) % 4, (6 - turn) % 4) };
            let (other, other_turn) = *endpoints.entry((pair, canonical_turn)).or_insert((seam, translation_turn));
            // Reversing a seam applies -R⁻¹ to its translation. Both
            // translations must agree after restoring their common order.
            let to_seam = (other_turn + 4 - translation_turn) % 4;
            chains.join(other, seam, Transform { turns: to_seam, shift: DVec2::ZERO });
        }
    }

    let mut averages = vec![(DVec2::ZERO, 0.0); cut.seams.len()];
    for (seam, &[a, b]) in desired.iter().enumerate() {
        let (root, from_root) = chains.root(seam);
        averages[root].0 += from_root.inverse().apply((a + b) * 0.5);
        averages[root].1 += 1.0;
    }
    desired
        .into_iter()
        .zip(turns)
        .enumerate()
        .map(|(seam, ([a, b], &quarter_turns))| {
            let (root, from_root) = chains.root(seam);
            let (sum, count) = averages[root];
            let shift = from_root.apply((sum / count).round());
            let translation = grid_translation(shift)?;
            let error = (a - shift).length_squared() + (b - shift).length_squared();
            Some((UvSeamTransition { quarter_turns, translation }, error))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::IVec2;

    #[test]
    fn reversed_seam_segments_round_to_one_transform() {
        let cut = UvCutTopology {
            triangles: Vec::new(),
            source_vertices: vec![0, 1, 2, 0, 1, 2],
            seams: vec![[[0, 1], [3, 4]], [[4, 5], [1, 2]]],
        };
        let uv = [Vec2::ZERO, Vec2::X, 2.0 * Vec2::X, Vec2::new(1.0, 3.1), Vec2::new(1.0, 4.4), Vec2::new(1.0, 5.9)];
        let shifts = transitions(&cut, &uv, &[1, 3]).unwrap();
        assert_eq!(shifts[0].0.translation, IVec2::new(1, 3));
        assert_eq!(shifts[1].0.translation, IVec2::new(-3, 1));
        let out = cut.fit_seam_uvs(&uv, &[shifts[0].0, shifts[1].0]).unwrap();
        assert!(out[4].distance(Vec2::new(-out[1].y, out[1].x) + Vec2::new(1.0, 3.0)) < 1e-5);
    }
}
