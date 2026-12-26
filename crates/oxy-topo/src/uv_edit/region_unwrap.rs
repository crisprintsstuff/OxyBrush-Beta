//! Rebuild selected source faces without moving the rest of the UV layout.
use super::{ReunwrappedIsland, Topology, UvEditError, pins::fit_pinned_charts};
use crate::{
    unwrap::{
        ExtraCuts, check_overlaps, clear_of_unselected_uvs, join_solved, pack_islands, pack_with_margin, stretch_count,
        stretched_faces, unwrap_and_pack_with_seam_hints, unwrap_region_charts,
    },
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
    unwrap_selection(positions, triangles, uvs, marks, faces, pins, Method::Region(extra))
}

/// Run Auto Unwrap on arbitrary source triangle indices, including disconnected
/// patches and parts of a shell. Existing UVs give seam hints only within the
/// selection. Pins remain fixed and all unselected corners are copied verbatim.
pub fn auto_unwrap_selected_faces(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    uvs: &[[Vec2; 3]],
    marks: &[[u32; 2]],
    faces: &[usize],
    pins: &[u32],
) -> Result<ReunwrappedIsland, UvEditError> {
    unwrap_selection(positions, triangles, uvs, marks, faces, pins, Method::Auto)
}

/// Project the specified source triangles. For a first layout pass all
/// triangle indices, no pins and an empty UV slice.
pub fn project_cylinder(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    uvs: &[[Vec2; 3]],
    marks: &[[u32; 2]],
    faces: &[usize],
    pins: &[u32],
    projection: super::CylinderProjection,
) -> Result<ReunwrappedIsland, UvEditError> {
    project_faces(positions, triangles, uvs, marks, faces, pins, super::Projection::Cylinder(projection))
}

/// Project complete source triangles, keeping pins and all other UVs fixed.
/// A whole piece without a previous layout may pass an empty UV slice.
pub fn project_faces(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    uvs: &[[Vec2; 3]],
    marks: &[[u32; 2]],
    faces: &[usize],
    pins: &[u32],
    projection: super::Projection,
) -> Result<ReunwrappedIsland, UvEditError> {
    let blank;
    let layout = if uvs.is_empty() && pins.is_empty() && faces.len() == triangles.len() {
        blank = vec![[Vec2::ZERO; 3]; triangles.len()];
        &blank[..]
    } else {
        uvs
    };
    unwrap_selection(positions, triangles, layout, marks, faces, pins, Method::Projection(projection))
}

enum Method {
    Projection(super::Projection),
    Region(ExtraCuts),
    Auto,
}

fn unwrap_selection(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    uvs: &[[Vec2; 3]],
    marks: &[[u32; 2]],
    faces: &[usize],
    pins: &[u32],
    method: Method,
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
    let rebuilt = if let Method::Projection(options) = method {
        super::projection::project(positions, &local, &interior, options)?
    } else {
        match method {
            Method::Region(extra) => unwrap_region_charts(positions, &local, &interior, extra, &[]),
            // A partial selection often forms a curved disk. Free its boundary
            // before trying extra cuts so a limb patch isn't forced into a circle.
            Method::Auto if faces.len() < triangles.len() => {
                unwrap_region_charts(positions, &local, &interior, ExtraCuts::Allow, &before)
            }
            _ => unwrap_and_pack_with_seam_hints(positions, &local, &interior, &before),
        }
        .map_err(UvEditError::IslandUnwrap)?
    };

    // Pack only the new shells. ID 1 reserves all untouched triangles as
    // obstacles, including the stationary portion of a split old island.
    let topology = Topology::new(&local, &rebuilt.corners)?;
    let labels = topology.islands(&rebuilt.corners, &HashSet::new());
    let rejoin = matches!(method, Method::Projection(super::Projection::Unwrap { allow_extra_cuts: true, .. }))
        && rebuilt.automatic_cuts > 0;
    let join_topology = rejoin.then_some(topology);
    let anchored: HashSet<_> = local_pins.iter().map(|p| labels[p / 3]).collect();
    let mut initial = rebuilt.corners;
    let auto = matches!(method, Method::Auto | Method::Projection(_));
    if !anchored.is_empty() || (auto && faces.len() < triangles.len()) {
        // Auto Unwrap normalizes even one selected quad to a whole tile.
        // Restore the selection's total UV area before packing around its
        // neighbors. A single pin also needs a starting scale.
        let area = |uv: &[[Vec2; 3]]| uv.iter().map(|&t| super::signed_area(t).abs()).sum::<f64>();
        let scale = (area(&before) / area(&initial)).sqrt() as f32;
        if scale.is_finite() && scale > 0.0 {
            let scale = if anchored.is_empty() { scale } else { scale * 0.98 };
            for point in initial.iter_mut().flatten() {
                *point *= scale;
            }
        }
    }
    if !anchored.is_empty() {
        let cut = UvCutTopology::from_seams(&local, &rebuilt.cut_edges).ok_or(UvEditError::PinConflict)?;
        initial = fit_pinned_charts(&cut, &initial, &before, &local_pins).ok_or(UvEditError::PinConflict)?;
        if matches!(method, Method::Projection(_)) && anchored.len() == 1 && faces.len() < triangles.len() {
            let pin = local_pins[0];
            let pivot = before[pin / 3][pin % 3];
            if local_pins.iter().all(|&i| before[i / 3][i % 3] == pivot) {
                super::projection::place_pinned(uvs, &selected, &mut initial, &labels, labels[pin / 3], pivot);
            }
        }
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
    // A full unpinned Auto Unwrap already has its final packed layout.
    let margin = match method {
        Method::Projection(super::Projection::Lightmap { resolution, gutter }) => {
            Some(f32::from(gutter) / f32::from(resolution))
        }
        Method::Projection(super::Projection::Smart { margin, .. }) => Some(margin),
        _ => None,
    };
    let already_packed = margin.is_none() && auto && faces.len() == triangles.len() && anchored.is_empty();
    if !moving.is_empty() && !already_packed {
        corners = pack_with_margin(&corners, &ids, Some(&moving), margin)?;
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
    let mut layout = SelectionLayout { packed: corners, selected: placed };
    let mut cuts = rebuilt.cut_edges;
    // Keep the successful layout as a fallback. Only the seam solvers'
    // optional projection retry can introduce fragments we may remove.
    if let Some(topology) = join_topology
        && let Some(joined) = rejoin_fragments(positions, &local, &interior, &labels, anchored, faces, &layout)
        && required.iter().all(|(a, b)| a.endpoints(&joined.packed) != b.endpoints(&joined.packed))
    {
        layout = joined;
        cuts.retain(|edge| match topology.edges.get(edge) {
            Some((a, Some(b))) => a.endpoints(&layout.selected) != b.endpoints(&layout.selected),
            _ => true,
        });
    }
    proposed_seams.extend(cuts.into_iter().filter(|edge| !marks.contains(edge)));
    proposed_seams.sort_unstable();
    Ok(ReunwrappedIsland {
        corners: layout.packed,
        proposed_seams,
        outside_base_tile: layout.selected.iter().flatten().any(|p| p.min_element() < 0. || p.max_element() > 1.),
        previous_stretch: stretch_count(positions, &local, &before),
    })
}

struct SelectionLayout {
    packed: Vec<[Vec2; 3]>,
    selected: Vec<[Vec2; 3]>,
}

// Work in selection-local triangle order until packing. All unselected
// faces share obstacle ID 1, including the unselected half of a split shell.
fn rejoin_fragments(
    positions: &[Vec3],
    local: &[[u32; 3]],
    marks: &[[u32; 2]],
    labels: &[usize],
    mut fixed: HashSet<usize>,
    faces: &[usize],
    layout: &SelectionLayout,
) -> Option<SelectionLayout> {
    let SelectionLayout { packed: corners, selected: before } = layout;
    fixed.extend(stretched_faces(positions, local, before).map(|i| labels[i]));
    let joined = join_solved(positions, local, marks, before, labels, &mut fixed)?;
    let mut trial = corners.to_vec();
    let mut ids = vec![1; corners.len()];
    let mut moving = Vec::new();
    for (i, &f) in faces.iter().enumerate() {
        if !fixed.contains(&labels[i]) {
            ids[f] = joined.labels[i] as u32 + 2;
            moving.push(ids[f]);
            trial[f] = joined.corners[i];
        }
    }
    moving.sort_unstable();
    moving.dedup();
    let packed = pack_islands(&trial, &ids, Some(&moving)).ok()?;
    let after = faces.iter().map(|&f| packed[f]).collect::<Vec<_>>();
    // Larger shells may no longer fit between obstacles at the original
    // scale. Avoid trading away more than a quarter of the movable UV area.
    let area = |layout: &[[Vec2; 3]]| {
        layout
            .iter()
            .enumerate()
            .filter(|(i, _)| ids[faces[*i]] != 1)
            .map(|(_, &t)| super::signed_area(t).abs())
            .sum::<f64>()
    };
    if area(&after) < 0.75 * area(before)
        || !before.iter().zip(&after).all(|(&a, &b)| super::valid_edit(a, b))
        || stretched_faces(positions, local, &after).any(|i| ids[faces[i]] != 1)
    {
        return None;
    }
    let (overlap, complete) = check_overlaps(&after);
    (complete && overlap.is_empty()).then_some(SelectionLayout { packed, selected: after })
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
    fn selected_faces_split_one_welded_shell_without_touching_other_corners() {
        let mut old = layout();
        old[0][0].x = -0.0;
        let bits = |tri: [Vec2; 3]| tri.map(|p| p.to_array().map(f32::to_bits));
        // Two disconnected picks in reverse order, sharing original UVs
        // with both stationary triangles. Include an unselected pin.
        let result = auto_unwrap_selected_faces(&POS, &FACES, &old, &[], &[2, 1], &[0]).unwrap();
        for i in [0, 3] {
            assert_eq!(bits(result.corners[i]), bits(old[i]));
        }
        for i in [1, 2] {
            assert_ne!(result.corners[i], old[i]);
        }
        assert_eq!(result.proposed_seams, [[0, 4], [1, 5]]);
        assert_eq!(check_overlaps(&result.corners), (vec![], true));
        for invalid in [&[][..], &[0, 0], &[4]] {
            assert!(auto_unwrap_selected_faces(&POS, &FACES, &old, &[], invalid, &[]).is_err());
        }
    }

    #[test]
    fn auto_unwrap_frees_the_border_of_a_curved_strip_inside_a_shell() {
        let mut positions = Vec::new();
        let mut faces = Vec::new();
        let mut uv = Vec::new();
        for y in 0..=5 {
            for x in 0..=12 {
                let angle = x as f32 * 0.12;
                positions.push(Vec3::new(angle.sin(), y as f32 * 0.12, angle.cos()));
                if x < 12 && y < 5 {
                    let a = y * 13 + x;
                    for tri in [[a, a + 1, a + 14], [a, a + 14, a + 13]] {
                        faces.push(tri);
                        uv.push(tri.map(|i| Vec2::new((i % 13) as f32, (i / 13) as f32) * 0.04));
                    }
                }
            }
        }
        let pick: Vec<_> = (24..96).collect();
        let result = auto_unwrap_selected_faces(&positions, &faces, &uv, &[], &pick, &[]).unwrap();
        assert_eq!(stretch_count(&positions, &faces, &result.corners), 0);
        assert_eq!(&result.corners[..24], &uv[..24]);
        assert_eq!(&result.corners[96..], &uv[96..]);
        assert_eq!(check_overlaps(&result.corners), (vec![], true));
    }

    #[test]
    fn selected_faces_respect_internal_marks_and_pins_and_match_full_auto_when_all_selected() {
        let old = layout();
        let pinned = auto_unwrap_selected_faces(&POS, &FACES, &old, &[], &[0, 1], &[0, 6]).unwrap();
        assert_eq!(pinned.corners[0][0], old[0][0]);
        assert_eq!(pinned.corners[2..], old[2..]);
        let marks = [[1, 4]];
        let full = unwrap_and_pack_with_seam_hints(&POS, &FACES, &marks, &old).unwrap();
        let all = auto_unwrap_selected_faces(&POS, &FACES, &old, &marks, &[0, 1, 2, 3], &[]).unwrap();
        assert_eq!(all.corners, full.corners);
        assert_ne!([all.corners[0][1], all.corners[0][2]], [all.corners[3][0], all.corners[3][2]]);
        assert!(matches!(
            auto_unwrap_selected_faces(&POS, &FACES, &old, &marks, &[0, 1, 2, 3], &[1, 2, 9, 11]),
            Err(UvEditError::PinConflict)
        ));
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
