//! Rebuild one connected surface region, independently of old UV islands.
use super::{ReunwrappedIsland, Topology, UvEditError, pins::fit_pinned_charts};
use crate::{
    unwrap::{ExtraCuts, check_overlaps, clear_of_unselected_uvs, pack_islands, stretch_count, unwrap_region_charts},
    uv_cut::UvCutTopology,
};
use glam::{Vec2, Vec3};
use std::collections::HashSet;

/// `faces` are source triangle indices from a single seam preview region.
/// Its perimeter is already a boundary in the extracted mesh. Only marks
/// with two selected sides are passed to the local chart solver.
/// Allows automatic cuts for compatibility. Use [unwrap_seam_region_with_cuts] to limit cuts.
pub fn unwrap_seam_region(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    uvs: &[[Vec2; 3]],
    marks: &[[u32; 2]],
    faces: &[usize],
    pins: &[u32],
) -> Result<ReunwrappedIsland, UvEditError> {
    unwrap_seam_region_with_cuts(positions, triangles, uvs, marks, faces, pins, ExtraCuts::Allow)
}

/// As [unwrap_seam_region], with explicit control over automatic cuts.
pub fn unwrap_seam_region_with_cuts(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    uvs: &[[Vec2; 3]],
    marks: &[[u32; 2]],
    faces: &[usize],
    pins: &[u32],
    extra: ExtraCuts,
) -> Result<ReunwrappedIsland, UvEditError> {
    if faces.is_empty() || triangles.len() != uvs.len() || uvs.iter().flatten().any(|p| !p.is_finite()) {
        return Err(UvEditError::InvalidLayout);
    }
    let mut selected = vec![false; triangles.len()];
    let mut local = Vec::with_capacity(faces.len());
    let mut before = Vec::with_capacity(faces.len());
    for &face in faces {
        let flag = selected.get_mut(face).ok_or(UvEditError::InvalidLayout)?;
        if std::mem::replace(flag, true) {
            return Err(UvEditError::InvalidLayout);
        }
        local.push(triangles[face]);
        before.push(uvs[face]);
    }
    let pins: HashSet<_> = pins.iter().map(|&p| p as usize).collect();
    if pins.iter().any(|p| p / 3 >= triangles.len()) {
        return Err(UvEditError::InvalidLayout);
    }
    let local_pins: Vec<_> = (0..faces.len() * 3).filter(|&p| pins.contains(&(faces[p / 3] * 3 + p % 3))).collect();
    let marks: HashSet<_> = marks.iter().map(|&[a, b]| [a.min(b), a.max(b)]).collect();
    let mut interior = Vec::new();
    let mut required = Vec::new();
    let mut proposed_seams = Vec::new();
    for (edge, (a, b)) in Topology::edges(triangles)? {
        let Some(b) = b else { continue };
        if selected[a.face] != selected[b.face] {
            if !marks.contains(&edge) {
                proposed_seams.push(edge);
            }
            required.push((a, b));
        } else if selected[a.face] && marks.contains(&edge) {
            interior.push(edge);
            required.push((a, b));
        }
    }
    interior.sort_unstable();
    let rebuilt = unwrap_region_charts(positions, &local, &interior, extra).map_err(UvEditError::IslandUnwrap)?;

    // Pack only the new shells. ID 1 reserves all untouched triangles as
    // obstacles, including the stationary portion of a split old island.
    let labels = Topology::new(&local, &rebuilt.corners)?.islands(&rebuilt.corners, &HashSet::new());
    let anchored: HashSet<_> = local_pins.iter().map(|p| labels[p / 3]).collect();
    let mut initial = rebuilt.corners;
    if !anchored.is_empty() {
        // A single anchor fixes translation only. Start close to the
        // original texel density before fitting the remaining constraints.
        let area = |uv: &[[Vec2; 3]]| uv.iter().map(|&t| super::signed_area(t).abs()).sum::<f64>();
        let scale = (area(&before) / area(&initial)).sqrt() as f32;
        if scale.is_finite() && scale > 0.0 {
            for point in initial.iter_mut().flatten() {
                *point *= scale * 0.98;
            }
        }
        let cut = UvCutTopology::from_seams(&local, &rebuilt.cut_edges).ok_or(UvEditError::PinConflict)?;
        initial = fit_pinned_charts(&cut, &initial, &before, &local_pins).ok_or(UvEditError::PinConflict)?;
    }

    let mut ids = vec![1; triangles.len()];
    let mut moving = Vec::new();
    let mut corners = uvs.to_vec();
    for (i, &face) in faces.iter().enumerate() {
        let id = labels[i] as u32 + 2;
        ids[face] = id;
        if labels[i] == i && !anchored.contains(&labels[i]) {
            moving.push(id);
        }
        corners[face] = initial[i];
    }
    if !moving.is_empty() {
        corners = pack_islands(&corners, &ids, Some(&moving))?;
    }
    let placed: Vec<_> = faces.iter().map(|&f| corners[f]).collect();
    if !anchored.is_empty() && !clear_of_unselected_uvs(uvs, &selected, &placed) {
        return Err(UvEditError::PinConflict);
    }
    let (overlap, complete) = check_overlaps(&placed);
    if !complete || !overlap.is_empty() || required.iter().any(|(a, b)| a.endpoints(&corners) == b.endpoints(&corners))
    {
        return Err(if local_pins.is_empty() { UvEditError::PackFailed } else { UvEditError::PinConflict });
    }
    proposed_seams.extend(rebuilt.cut_edges.into_iter().filter(|edge| !marks.contains(edge)));
    proposed_seams.sort_unstable();
    Ok(ReunwrappedIsland {
        corners,
        proposed_seams,
        outside_base_tile: placed.iter().flatten().any(|p| p.min_element() < 0. || p.max_element() > 1.),
        previous_stretch: stretch_count(positions, &local, &before),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::uv_edit::SeamRegionGraph;
    const FACES: [[u32; 3]; 4] = [[0, 1, 4], [0, 4, 3], [1, 2, 5], [1, 5, 4]];
    const POS: [Vec3; 6] =
        [Vec3::ZERO, Vec3::X, Vec3::new(2., 0., 0.), Vec3::Y, Vec3::new(1., 1., 0.), Vec3::new(2., 1., 0.)];
    fn layout() -> [[Vec2; 3]; 4] {
        FACES.map(|f| f.map(|v| POS[v as usize].truncate() * 0.4))
    }

    #[test]
    fn region_crosses_old_islands_and_detaches_a_partial_shell() {
        let mut old = layout();
        old[1] = old[1].map(|p| p + Vec2::Y * 0.55);
        let cuts = [[1, 4]];
        let regions = SeamRegionGraph::new(&FACES).unwrap().preview(&cuts, None).unwrap();
        assert_eq!(regions.ids, [1, 1, 2, 2]);
        let result = unwrap_seam_region(&POS, &FACES, &old, &cuts, &[0, 1], &[6, 7, 8]).unwrap();
        assert_eq!(result.corners[0][0], result.corners[1][0]);
        assert_eq!(result.corners[0][2], result.corners[1][1]);
        assert_ne!([result.corners[0][1], result.corners[0][2]], [old[3][0], old[3][2]]);
        assert_eq!(result.corners[2..], old[2..]);
        assert!(!result.outside_base_tile);
        assert_eq!(check_overlaps(&result.corners), (vec![], true));
        assert!(result.proposed_seams.is_empty());
    }

    #[test]
    fn region_pins_cannot_silently_weld_a_cut() {
        let old = layout();
        let result = unwrap_seam_region(&POS, &FACES, &old, &[], &[0, 1], &[0, 6]).unwrap();
        assert_eq!(result.corners[0][0], old[0][0]);
        assert_eq!(result.corners[2..], old[2..]);
        assert!(matches!(
            unwrap_seam_region(&POS, &FACES, &old, &[[1, 4]], &[0, 1], &[1, 2]),
            Err(UvEditError::PinConflict)
        ));
        for bad in [&[][..], &[0, 0], &[5]] {
            assert!(unwrap_seam_region(&POS, &FACES, &old, &[], bad, &[]).is_err());
        }
    }
}
