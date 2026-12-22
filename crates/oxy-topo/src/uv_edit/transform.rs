//! Move, rotate, and scale selected UV corners.

use glam::{DAffine2, DMat2, DVec2, Vec2};

use super::{UvEditError, signed_area};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IslandTransform {
    pub pivot: Vec2,
    pub translation: Vec2,
    /// Radians in the UV plane.
    pub angle: f32,
    pub scale: f32,
}

impl Default for IslandTransform {
    fn default() -> Self {
        Self { pivot: Vec2::ZERO, translation: Vec2::ZERO, angle: 0.0, scale: 1.0 }
    }
}

impl IslandTransform {
    /// Use the same mapping for drawing the gesture and preparing the edit.
    pub fn affine(self) -> DAffine2 {
        let pivot = self.pivot.as_dvec2();
        let quarter = std::f32::consts::FRAC_PI_2;
        let turns = (self.angle / quarter).round();
        // Keep an exact grid alignment for the common typed quarter turns.
        let rotation = if turns.abs() <= 4.0 && self.angle == turns * quarter {
            match (turns as i32).rem_euclid(4) {
                0 => DMat2::IDENTITY,
                1 => DMat2::from_cols(DVec2::Y, DVec2::NEG_X),
                2 => DMat2::from_cols(DVec2::NEG_X, DVec2::NEG_Y),
                _ => DMat2::from_cols(DVec2::NEG_Y, DVec2::X),
            }
        } else {
            DMat2::from_angle(f64::from(self.angle))
        };
        let matrix2 = rotation * f64::from(self.scale);
        DAffine2 { matrix2, translation: pivot - matrix2 * pivot + self.translation.as_dvec2() }
    }

    pub fn is_identity(self) -> bool {
        self.translation == Vec2::ZERO && self.angle == 0.0 && self.scale == 1.0
    }
}

pub struct TransformedIslands {
    pub corners: Vec<[Vec2; 3]>,
    pub outside_base_tile: bool,
    pub flipped_faces: usize,
}

/// The caller supplies the faces in the selected islands. Pins are associated
/// with corner indices, so they follow the transformed faces.
pub fn transform_islands(
    uvs: &[[Vec2; 3]],
    selection: &[usize],
    transform: IslandTransform,
) -> Result<TransformedIslands, UvEditError> {
    transform_corners(uvs, selection.iter().map(|&face| (face, [true; 3])), transform)
}

/// Move selected corners of each face. The caller includes every corner
/// belonging to a selected UV point so shared UV edges stay welded.
pub fn transform_corners(
    uvs: &[[Vec2; 3]],
    selection: impl IntoIterator<Item = (usize, [bool; 3])>,
    transform: IslandTransform,
) -> Result<TransformedIslands, UvEditError> {
    if !transform.pivot.is_finite()
        || !transform.translation.is_finite()
        || !transform.angle.is_finite()
        || !transform.scale.is_finite()
        || transform.scale <= 0.0
    {
        return Err(UvEditError::InvalidTransform);
    }
    transform_corners_affine(uvs, selection, transform.affine())
}

/// Apply the exact mapping shown during a UV drag, including independent
/// U and V scaling. Reject singular or orientation-reversing mappings.
pub fn transform_corners_affine(
    uvs: &[[Vec2; 3]],
    selection: impl IntoIterator<Item = (usize, [bool; 3])>,
    affine: DAffine2,
) -> Result<TransformedIslands, UvEditError> {
    let mut selection = selection.into_iter().peekable();
    if selection.peek().is_none() {
        return Err(UvEditError::TransformSelection);
    }
    let det = affine.matrix2.determinant();
    if !affine.is_finite() || !det.is_finite() || det <= 0.0 {
        return Err(UvEditError::InvalidTransform);
    }
    if affine == DAffine2::IDENTITY {
        return Err(UvEditError::NoTransformation);
    }
    let mut corners = uvs.to_vec();
    let mut outside_base_tile = false;
    let mut flipped_faces = 0;
    let mut changed = false;
    for (face, change) in selection {
        let &before = uvs.get(face).ok_or(UvEditError::TransformSelection)?;
        let after = std::array::from_fn(|i| {
            if change[i] { affine.transform_point2(before[i].as_dvec2()).as_vec2() } else { before[i] }
        });
        if !after.into_iter().all(Vec2::is_finite) {
            return Err(UvEditError::InvalidTransform);
        }
        let area = signed_area(after);
        if !area.is_finite() || area == 0.0 {
            return Err(UvEditError::CollapsedTransform);
        }
        flipped_faces += usize::from(area * signed_area(before) < 0.0);
        outside_base_tile |= after.iter().any(|p| !p.cmpge(Vec2::ZERO).all() || !p.cmple(Vec2::ONE).all());
        changed |= before != after;
        corners[face] = after;
    }
    if !changed {
        return Err(UvEditError::NoTransformation);
    }
    Ok(TransformedIslands { corners, outside_base_tile, flipped_faces })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn axis_scale_uses_the_preview_mapping_and_preserves_other_corners() {
        let uv = [[Vec2::ZERO, Vec2::X, Vec2::Y], [Vec2::X, Vec2::ONE, Vec2::Y]];
        let selected = [(0, [true, false, true]), (1, [false, false, true])];
        let scale = DAffine2::from_scale_angle_translation(DVec2::new(0.5, 1.), 0., DVec2::new(0.25, 0.));
        let result = transform_corners_affine(&uv, selected, scale).unwrap();
        assert_eq!(result.corners[0][0], Vec2::new(0.25, 0.));
        assert_eq!(result.corners[0][2], Vec2::new(0.25, 1.));
        assert_eq!(result.corners[1], [Vec2::X, Vec2::ONE, result.corners[0][2]]);
        for u in [0., -1., f64::NAN, f64::INFINITY] {
            let bad = DAffine2::from_scale(DVec2::new(u, 1.));
            assert!(matches!(transform_corners_affine(&uv, selected, bad), Err(UvEditError::InvalidTransform)));
        }
    }

    #[test]
    fn transform_moves_several_selected_faces_and_keeps_the_rest_bit_identical() {
        let packed = [
            [Vec2::new(0.1, 0.1), Vec2::new(0.2, 0.1), Vec2::new(0.1, 0.2)],
            [Vec2::new(-0.0, 0.7), Vec2::new(0.3, 0.7), Vec2::new(0.1, 0.8)],
            [Vec2::new(0.6, 0.6), Vec2::new(0.7, 0.6), Vec2::new(0.6, 0.7)],
        ];
        let pivot = packed[0][0];
        let translation = Vec2::new(0.1, 0.2);
        let result = transform_islands(
            &packed,
            &[0, 2],
            IslandTransform { pivot, translation, angle: std::f32::consts::FRAC_PI_2, scale: 2.0 },
        )
        .unwrap();
        assert!(result.corners[0][0].abs_diff_eq(pivot + translation, 1e-6));
        assert!(result.corners[0][1].abs_diff_eq(pivot + translation + Vec2::new(0.0, 0.2), 1e-6));
        assert_ne!(result.corners[2], packed[2]);
        assert!(result.outside_base_tile);
        let bits = |uv: Vec2| uv.to_array().map(f32::to_bits);
        assert_eq!(result.corners[1].map(bits), packed[1].map(bits));
    }

    #[test]
    fn a_manual_corner_move_reports_a_flip_and_rejects_an_exact_collapse() {
        let uv = [[Vec2::ZERO, Vec2::X, Vec2::Y]];
        let selected = [(0, [false, false, true])];
        let move_by = |y| IslandTransform { translation: Vec2::Y * y, ..Default::default() };

        let result = transform_corners(&uv, selected, move_by(-1.1)).unwrap();
        assert_eq!(result.flipped_faces, 1);
        assert_eq!(result.corners[0], [Vec2::ZERO, Vec2::X, Vec2::Y + Vec2::Y * -1.1]);
        assert!(matches!(transform_corners(&uv, selected, move_by(-1.0)), Err(UvEditError::CollapsedTransform)));
    }

    #[test]
    fn transform_rejects_a_scale_that_collapses_the_rounded_coordinates() {
        let uv = [[Vec2::ZERO, Vec2::X, Vec2::Y]];
        let transform = IslandTransform { pivot: Vec2::splat(0.5), scale: 1e-20, ..Default::default() };
        assert!(matches!(transform_islands(&uv, &[0], transform), Err(UvEditError::CollapsedTransform)));
        let transform = IslandTransform { scale: -1.0, ..Default::default() };
        assert!(matches!(transform_islands(&uv, &[0], transform), Err(UvEditError::InvalidTransform)));
    }

    #[test]
    fn quarter_turns_stay_on_the_uv_axes() {
        let uv = [[Vec2::ZERO, Vec2::X, Vec2::Y]];
        let transform = IslandTransform { angle: std::f32::consts::FRAC_PI_2, ..Default::default() };
        let result = transform_islands(&uv, &[0], transform).unwrap();
        assert_eq!(result.corners[0], [Vec2::ZERO, Vec2::Y, Vec2::NEG_X]);
    }
}
