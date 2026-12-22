//! Unwrap from face labels without changing the artist's seam marks.

use super::{Topology, UvEditError, pins::fit_pinned_charts};
use crate::{
    unwrap::{ExtraCuts, UnwrapError, check_overlaps, unwrap_group_charts},
    uv_cut::UvCutTopology,
};
use glam::{Vec2, Vec3};
use std::collections::HashSet;

pub struct GroupUnwrap {
    pub corners: Vec<[Vec2; 3]>,
    /// Group borders and extra cuts, excluding any explicitly supplied marks.
    pub proposed_seams: Vec<[u32; 2]>,
    pub group_borders: usize,
    pub automatic_cuts: usize,
    pub outside_base_tile: bool,
}

/// Rebuild the whole layout from interior edges between different groups.
/// Pass no marks for groups alone, or the mesh's marked seams to require
/// both. Old UV connectivity is ignored. Only pins use existing coordinates.
/// Allows automatic cuts for compatibility. Use [unwrap_face_groups_with_cuts] to limit cuts.
pub fn unwrap_face_groups(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    groups: &[u32],
    marked: &[[u32; 2]],
    existing: &[[Vec2; 3]],
    pins: &[u32],
) -> Result<GroupUnwrap, UvEditError> {
    unwrap_face_groups_with_cuts(positions, triangles, groups, marked, existing, pins, ExtraCuts::Allow)
}

/// As [unwrap_face_groups], with explicit control over automatic cuts.
pub fn unwrap_face_groups_with_cuts(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    groups: &[u32],
    marked: &[[u32; 2]],
    existing: &[[Vec2; 3]],
    pins: &[u32],
    extra: ExtraCuts,
) -> Result<GroupUnwrap, UvEditError> {
    if triangles.len() != groups.len() {
        return Err(UvEditError::IslandUnwrap(UnwrapError::InvalidSurface));
    }
    let pins: Vec<_> = pins.iter().map(|&pin| pin as usize).collect();
    if !pins.is_empty()
        && (existing.len() != triangles.len()
            || pins.iter().any(|&pin| pin / 3 >= existing.len() || !existing[pin / 3][pin % 3].is_finite()))
    {
        return Err(UvEditError::InvalidLayout);
    }

    let marks: HashSet<_> = marked.iter().map(|&[a, b]| [a.min(b), a.max(b)]).collect();
    let mut group_borders = 0;
    let mut cuts = Vec::new();
    let mut pinned_sides = Vec::new();
    for (edge, (a, other)) in Topology::edges(triangles)? {
        let Some(b) = other else { continue };
        let border = groups[a.face] != groups[b.face];
        group_borders += usize::from(border);
        if border || marks.contains(&edge) {
            cuts.push(edge);
            if !pins.is_empty() {
                pinned_sides.push((a, b));
            }
        }
    }
    cuts.sort_unstable();
    if marks.iter().any(|edge| cuts.binary_search(edge).is_err()) {
        return Err(UvEditError::IslandUnwrap(UnwrapError::InvalidSurface));
    }
    let mut result = unwrap_group_charts(positions, triangles, &cuts, extra).map_err(UvEditError::IslandUnwrap)?;
    if !pins.is_empty() {
        let cut = UvCutTopology::from_seams(triangles, &result.cut_edges).ok_or(UvEditError::PinConflict)?;
        result.corners = fit_pinned_charts(&cut, &result.corners, existing, &pins).ok_or(UvEditError::PinConflict)?;
        // Two pinned sides may land on the same edge without overlapping
        // any area. That would silently weld a required cut on application.
        let (overlap, complete) = check_overlaps(&result.corners);
        if !complete
            || !overlap.is_empty()
            || pinned_sides.iter().any(|&(a, b)| a.endpoints(&result.corners) == b.endpoints(&result.corners))
        {
            return Err(UvEditError::PinConflict);
        }
    }
    let outside_base_tile = result.corners.iter().flatten().any(|p| p.min_element() < 0.0 || p.max_element() > 1.0);
    result.cut_edges.retain(|edge| !marks.contains(edge));
    Ok(GroupUnwrap {
        corners: result.corners,
        proposed_seams: result.cut_edges,
        group_borders,
        automatic_cuts: result.automatic_cuts,
        outside_base_tile,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unwrap::review_layout;

    const STRIP: [[u32; 3]; 6] = [[0, 1, 4], [4, 1, 5], [1, 2, 5], [5, 2, 6], [2, 3, 6], [6, 3, 7]];
    const GROUPS: [u32; 6] = [0, 0, 17, 17, 0, 0];

    fn strip() -> Vec<Vec3> {
        (0..8).map(|i| Vec3::new((i % 4) as f32, (i / 4) as f32, 0.0)).collect()
    }

    #[test]
    fn face_groups_split_disconnected_labels_and_combine_marks_once() {
        let positions = strip();
        // A previous layout with every triangle split must not dictate new cuts.
        let old: Vec<_> =
            (0..6).map(|i| [Vec2::ZERO, Vec2::X, Vec2::Y].map(|p| p + Vec2::X * (i * 2) as f32)).collect();
        for (marks, count) in [(&[][..], 3), (&[[5, 1], [2, 5], [5, 2]][..], 4)] {
            let result = unwrap_face_groups(&positions, &STRIP, &GROUPS, marks, &old, &[]).unwrap();
            assert_eq!(result.group_borders, 2);
            assert_eq!(result.automatic_cuts, 0);
            assert_eq!(result.proposed_seams, if marks.is_empty() { vec![[1, 5], [2, 6]] } else { vec![[2, 6]] });
            assert!(!result.outside_base_tile);
            let topology = Topology::new(&STRIP, &result.corners).unwrap();
            let shells = topology.islands(&result.corners, &HashSet::new());
            assert_eq!(shells.iter().collect::<HashSet<_>>().len(), count);
            assert_ne!(shells[0], shells[4]);
            assert_eq!(shells[2] == shells[3], marks.is_empty());
            let review = review_layout(&positions, &STRIP, &result.corners);
            assert!(review.stretched.is_empty() && review.overlap_complete && review.overlapping.is_empty());
        }
    }

    #[test]
    fn face_groups_and_one_longitudinal_seam_unroll_a_cylinder_without_stretch() {
        let n = 24;
        let mut positions = Vec::new();
        for z in [0.0, 1.0] {
            for i in 0..n {
                let angle = std::f32::consts::TAU * i as f32 / n as f32;
                positions.push(Vec3::new(angle.cos(), angle.sin(), z));
            }
        }
        positions.extend([Vec3::ZERO, Vec3::Z]);
        let mut triangles = Vec::new();
        let mut groups = Vec::new();
        for i in 0..n {
            let j = (i + 1) % n;
            triangles.extend([[i, j, i + n], [i + n, j, j + n], [j, i, 2 * n], [i + n, j + n, 2 * n + 1]]);
            groups.extend([0, 0, 1, 2]);
        }
        let strict = |marks: &[[u32; 2]]| {
            unwrap_face_groups_with_cuts(&positions, &triangles, &groups, marks, &[], &[], ExtraCuts::Forbid)
        };
        assert!(matches!(strict(&[]), Err(UvEditError::IslandUnwrap(UnwrapError::FlatteningFailed))));
        let result = strict(&[[0, n]]).unwrap();
        assert_eq!(result.group_borders, 2 * n as usize);
        assert_eq!(result.automatic_cuts, 0);
        let review = review_layout(&positions, &triangles, &result.corners);
        assert!(review.overlap_complete && review.overlapping.is_empty());
        assert!(review.stretched.is_empty(), "{} stretched faces", review.stretched.len());
        let topology = Topology::new(&triangles, &result.corners).unwrap();
        let shells = topology.islands(&result.corners, &HashSet::new());
        assert_eq!(shells.iter().collect::<HashSet<_>>().len(), 3);
    }

    #[test]
    fn face_groups_hold_pins_and_reject_a_weld_across_a_required_border() {
        let positions = strip();
        let existing: Vec<_> = STRIP.iter().map(|t| t.map(|i| positions[i as usize].truncate() * 0.2)).collect();
        let result = unwrap_face_groups(&positions, &STRIP, &GROUPS, &[], &existing, &[0]).unwrap();
        assert_eq!(result.corners[0][0], existing[0][0]);
        let all: Vec<_> = (0..18).collect();
        assert!(matches!(
            unwrap_face_groups(&positions, &STRIP, &GROUPS, &[], &existing, &all),
            Err(UvEditError::PinConflict)
        ));
        assert!(unwrap_face_groups(&positions, &STRIP, &GROUPS[..5], &[], &existing, &[]).is_err());
        assert!(unwrap_face_groups(&positions, &STRIP, &GROUPS, &[[0, 1]], &existing, &[]).is_err());
    }

    #[test]
    fn face_groups_keep_required_borders_when_a_closed_component_needs_more_cuts() {
        let cube = oxy_mesh::primitives::cube(1, 1.0);
        let mut positions = strip();
        let mut triangles = STRIP.to_vec();
        positions.extend(cube.positions);
        triangles.extend(cube.triangles.iter().map(|t| t.map(|v| v + 8)));
        let mut groups = GROUPS.to_vec();
        groups.resize(triangles.len(), 17);
        assert!(matches!(
            unwrap_face_groups_with_cuts(&positions, &triangles, &groups, &[[2, 5]], &[], &[], ExtraCuts::Forbid),
            Err(UvEditError::IslandUnwrap(UnwrapError::FlatteningFailed))
        ));
        let result = unwrap_face_groups(&positions, &triangles, &groups, &[[2, 5]], &[], &[]).unwrap();
        assert!(result.automatic_cuts > 0);
        assert_eq!(result.group_borders, 2);
        let topology = Topology::new(&triangles, &result.corners).unwrap();
        for edge in [[1, 5], [2, 5], [2, 6]] {
            let (a, b) = topology.edges[&edge];
            assert_ne!(a.endpoints(&result.corners), b.unwrap().endpoints(&result.corners));
        }
        let review = review_layout(&positions, &triangles, &result.corners);
        assert!(review.overlap_complete && review.overlapping.is_empty());
    }
}
