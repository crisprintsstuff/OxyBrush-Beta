//! Constrained local parameterization during a UV transform.
use super::{Topology, TransformedIslands, UvEditError, partial, relax, transform_corners_affine, valid_edit};
use glam::{DAffine2, Vec2, Vec3};
use std::collections::{BTreeSet, HashSet};

/// Reusable neighborhood for a single drag. The original layout never changes,
/// so a repeated pointer position gives the same result at any frame rate.
pub struct LiveUnwrap {
    topology: Topology,
    original: Vec<[Vec2; 3]>,
    positions: Vec<Vec3>,
    triangles: Vec<[u32; 3]>,
    local: Vec<[Vec2; 3]>,
    faces: Vec<usize>,
    handles: Vec<(usize, [bool; 3])>,
    anchors: Vec<u32>,
    marks: HashSet<[u32; 2]>,
}

impl LiveUnwrap {
    /// Handles and pins name source corners. One corner addresses the whole
    /// welded point. Pins take precedence over handles in a mixed selection.
    pub fn new(
        positions: &[Vec3],
        triangles: &[[u32; 3]],
        uv: &[[Vec2; 3]],
        handles: &[u32],
        pins: &[u32],
        marks: &[[u32; 2]],
    ) -> Result<Self, UvEditError> {
        let topology = Topology::new(triangles, uv)?;
        let fans = partial::fans(&topology, uv, &BTreeSet::new());
        let fan = |&i: &u32| fans.get(i as usize).copied().ok_or(UvEditError::InvalidLayout);
        let mut moving = vec![false; fans.len()];
        let mut held = vec![false; fans.len()];
        for handle in handles {
            let id = fan(handle)?;
            if !topology.mapped[id / 3] {
                return Err(UvEditError::InvalidLayout);
            }
            moving[id] = true;
        }
        for pin in pins {
            let id = fan(pin)?;
            moving[id] = false;
            held[id] = true;
        }
        if !moving.contains(&true) {
            return Err(UvEditError::TransformSelection);
        }
        let marks: HashSet<_> = marks.iter().map(|&[a, b]| [a.min(b), a.max(b)]).collect();
        // Never propagate relaxation across a marked but still welded seam.
        for edge in &marks {
            if let Some(&(first, second)) = topology.edges.get(edge) {
                for side in [Some(first), second].into_iter().flatten() {
                    for k in side.corners {
                        held[fans[3 * side.face + k]] = true;
                    }
                }
            }
        }
        // Grow by welded UV points rather than mesh vertices. Synchronous
        // rounds avoid any dependence on storage order or triangle winding.
        let mut reached = moving.clone();
        let mut included = vec![false; uv.len()];
        for _ in 0..4 {
            let mut next = reached.clone();
            for (f, ids) in fans.as_chunks::<3>().0.iter().enumerate() {
                if !included[f] && ids.iter().any(|&i| reached[i]) {
                    included[f] = true;
                    for &i in ids {
                        next[i] |= !held[i];
                    }
                }
            }
            reached = next;
        }
        let mut patch = Self {
            topology,
            original: uv.to_vec(),
            positions: positions.to_vec(),
            triangles: Vec::new(),
            local: Vec::new(),
            faces: Vec::new(),
            handles: Vec::new(),
            anchors: Vec::new(),
            marks,
        };
        for (face, _) in included.into_iter().enumerate().filter(|(_, yes)| *yes) {
            let index = patch.faces.len();
            let mut mask = [false; 3];
            for (k, slot) in mask.iter_mut().enumerate() {
                let id = fans[3 * face + k];
                *slot = moving[id];
                if *slot || held[id] {
                    patch.anchors.push((index * 3 + k) as u32);
                }
            }
            if mask.contains(&true) {
                patch.handles.push((index, mask));
            }
            patch.triangles.push(triangles[face]);
            patch.local.push(uv[face]);
            patch.faces.push(face);
        }
        Ok(patch)
    }

    /// Fast intermediate layout. Do the whole-piece collision check only on drop.
    pub fn preview(&self, transform: DAffine2) -> Result<TransformedIslands, UvEditError> {
        let moved = transform_corners_affine(&self.local, self.handles.iter().copied(), transform)?;
        if moved.flipped_faces != 0 {
            return Err(UvEditError::Collapsed);
        }
        let relaxed = match relax::relax_faces(
            &self.positions,
            &self.triangles,
            &moved.corners,
            &self.anchors,
            None,
            &self.marks,
            8,
        ) {
            Ok(uv) => uv,
            Err(UvEditError::NoRelaxation) => moved.corners,
            Err(error) => return Err(error),
        };
        let mut corners = self.original.clone();
        for (&face, after) in self.faces.iter().zip(relaxed) {
            if !valid_edit(corners[face], after) {
                return Err(UvEditError::Collapsed);
            }
            corners[face] = after;
        }
        Ok(TransformedIslands { corners, outside_base_tile: moved.outside_base_tile, flipped_faces: 0 })
    }

    /// Recompute the exact release position, even when the preview worker is behind.
    pub fn finish(&self, transform: DAffine2) -> Result<TransformedIslands, UvEditError> {
        let result = self.preview(transform)?;
        if !partial::safe_edit(&self.topology, &self.original, &result.corners, &BTreeSet::new()) {
            return Err(UvEditError::LiveUnsafe);
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unwrap::review_layout;

    #[test]
    fn live_unwrap_relaxes_a_neighbor_but_leaves_pins_and_an_unrelated_chart_exact() {
        let mut positions = Vec::new();
        let mut triangles = Vec::new();
        for y in 0..5 {
            for x in 0..5 {
                positions.push(Vec3::new(x as f32, y as f32, 0.));
                let i = y * 5 + x;
                if x < 4 && y < 4 {
                    triangles.extend([[i, i + 1, i + 6], [i, i + 6, i + 5]]);
                }
            }
        }
        positions.extend([Vec3::X * 7., Vec3::X * 8., Vec3::X * 7. + Vec3::Y]);
        triangles.push([25, 26, 27]);
        let mut uv: Vec<_> = triangles.iter().map(|t| t.map(|v| positions[v as usize].truncate() / 8.)).collect();
        for (t, face) in triangles.iter().zip(&mut uv) {
            for (v, p) in t.iter().zip(face) {
                if *v == 13 {
                    p.x += 0.075;
                }
            }
        }
        let id = |v| triangles.as_flattened().iter().rposition(|&i| i == v).unwrap() as u32;
        let patch = LiveUnwrap::new(&positions, &triangles, &uv, &[id(12), id(11)], &[id(11)], &[[7, 8]]).unwrap();
        let transform = DAffine2::from_translation(glam::DVec2::X * 0.02);
        let result = patch.finish(transform).unwrap();
        assert_eq!(result.corners, patch.preview(transform).unwrap().corners);
        for (i, &v) in triangles.as_flattened().iter().enumerate() {
            let old = uv.as_flattened()[i];
            let new = result.corners.as_flattened()[i];
            match v {
                12 => assert_eq!(new, transform.transform_point2(old.as_dvec2()).as_vec2()),
                13 => assert!(new.x < old.x),
                7 | 8 | 11 | 25..=27 => assert_eq!(new.to_array().map(f32::to_bits), old.to_array().map(f32::to_bits)),
                _ => {}
            }
        }
        let review = review_layout(&positions, &triangles, &result.corners);
        assert!(review.stretched.len() < review_layout(&positions, &triangles, &uv).stretched.len());
        assert!(review.overlap_complete && review.overlapping.is_empty());
        assert!(patch.finish(DAffine2::from_translation(glam::DVec2::X)).is_err());
    }

    #[test]
    fn live_unwrap_respects_seam_copies_even_at_identical_coordinates_and_rejects_collisions() {
        let positions = [Vec3::ZERO, Vec3::X, Vec3::Y, -Vec3::Y];
        let tris = [[0, 1, 2], [1, 0, 3]];
        let uv = [[Vec2::ZERO, Vec2::X, Vec2::Y], [Vec2::X * 2., Vec2::ZERO, -Vec2::Y]];
        let patch = LiveUnwrap::new(&positions, &tris, &uv, &[0], &[4], &[]).unwrap();
        let good = patch.finish(DAffine2::from_translation(glam::DVec2::Y * 0.2)).unwrap();
        assert_eq!(good.corners[1], uv[1]);
        assert_eq!(good.corners[0][0], Vec2::Y * 0.2);
        assert!(matches!(
            patch.finish(DAffine2::from_translation(-glam::DVec2::Y * 0.2)),
            Err(UvEditError::LiveUnsafe)
        ));
        assert!(LiveUnwrap::new(&positions, &tris, &uv, &[0], &[0], &[]).is_err());
        assert!(LiveUnwrap::new(&positions, &tris, &uv, &[77], &[], &[]).is_err());
    }
}
