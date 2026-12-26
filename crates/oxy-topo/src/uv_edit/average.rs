//! Normalize existing UV shells without changing their internal proportions.
use glam::{DVec2, Vec2, Vec3};
use std::collections::{HashMap, HashSet};

use super::{UvEditError, signed_area, valid_edit};

pub struct AveragedIslands {
    pub corners: Vec<[Vec2; 3]>,
    pub stats: IslandScaleStats,
}

#[derive(Clone, Copy, Debug)]
pub struct IslandScaleStats {
    pub shells: usize,
    pub pinned: usize,
    pub packed: bool,
    /// Highest divided by lowest linear texel density among movable shells.
    pub before_ratio: f64,
    pub after_ratio: f64,
    pub outside_base_tile: bool,
}

#[derive(Default)]
struct Area {
    surface: f64,
    uv: f64,
    moment: DVec2,
    result: f64,
    faces: Vec<usize>,
}

fn ratio(areas: &[Area], uv: impl Fn(&Area) -> f64) -> f64 {
    let mut low = f64::INFINITY;
    let mut high = 0f64;
    for a in areas {
        let density = (uv(a) / a.surface).sqrt();
        low = low.min(density);
        high = high.max(density);
    }
    high / low
}

/// One shell ID per triangle, zero for unmapped faces, as in pack_islands.
/// None requests the whole layout. A pin anywhere locks that entire shell.
/// In-place scaling preserves total movable UV area. Optional packing fits
/// only those same movable shells, with a single common scale.
pub fn average_island_scale(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    uvs: &[[Vec2; 3]],
    islands: &[u32],
    selected: Option<&[u32]>,
    pins: &[u32],
    pack: bool,
) -> Result<AveragedIslands, UvEditError> {
    if triangles.len() != uvs.len() || islands.len() != uvs.len() {
        return Err(UvEditError::InvalidLayout);
    }
    let selected = selected.map(|ids| ids.iter().copied().collect::<HashSet<_>>());
    let mut locked = HashSet::new();
    for &pin in pins {
        let &id = islands.get(pin as usize / 3).ok_or(UvEditError::InvalidLayout)?;
        if id != 0 && selected.as_ref().is_none_or(|ids| ids.contains(&id)) {
            locked.insert(id);
        }
    }
    // Sum in face order, independent of hash iteration or selection order.
    // Twice the triangle area cancels in both the centroid and density.
    let mut indices = HashMap::new();
    let mut areas = Vec::new();
    for (face, &id) in islands.iter().enumerate() {
        if id == 0 || locked.contains(&id) || selected.as_ref().is_some_and(|ids| !ids.contains(&id)) {
            continue;
        }
        let index = *indices.entry(id).or_insert_with(|| {
            areas.push(Area::default());
            areas.len() - 1
        });
        let [Some(a), Some(b), Some(c)] = triangles[face].map(|v| positions.get(v as usize).map(|p| p.as_dvec3()))
        else {
            return Err(UvEditError::InvalidLayout);
        };
        let area = &mut areas[index];
        let uv = signed_area(uvs[face]).abs();
        area.faces.push(face);
        area.uv += uv;
        area.moment += uvs[face].map(|p| p.as_dvec2()).into_iter().sum::<DVec2>() * (uv / 3.);
        area.surface += (b - a).cross(c - a).length();
    }
    if selected.is_some_and(|ids| ids.len() != areas.len() + locked.len()) {
        return Err(UvEditError::InvalidLayout);
    }
    if areas.len() < 2
        || areas.iter().any(|a| !a.surface.is_finite() || a.surface <= 0. || !a.uv.is_finite() || a.uv <= 0.)
    {
        return Err(UvEditError::ScaleSelection);
    }
    let before_ratio = ratio(&areas, |a| a.uv);
    // Ignore subpixel density noise on tiny, already normalized charts.
    if !pack && before_ratio <= 1.0002 {
        return Err(UvEditError::EqualDensity);
    }
    let target = areas.iter().map(|a| a.uv).sum::<f64>() / areas.iter().map(|a| a.surface).sum::<f64>();
    let mut corners = uvs.to_vec();
    for shell in &areas {
        let center = shell.moment / shell.uv;
        let scale = (target * shell.surface / shell.uv).sqrt();
        // A very thin triangle can collapse when rounded to f32. As in
        // packing, retry from the original coordinates, shifting the entire
        // shell by fractions of a texel, never individual vertices.
        let placed = (0..8).any(|attempt| {
            let offset = DVec2::new(0.37, 0.61) * (f64::from(attempt) * f64::from(f32::EPSILON));
            shell.faces.iter().all(|&face| {
                corners[face] = uvs[face].map(|p| (center + offset + (p.as_dvec2() - center) * scale).as_vec2());
                preserves_winding(uvs[face], corners[face])
            })
        });
        if !placed {
            return Err(UvEditError::CollapsedTransform);
        }
    }
    if pack {
        let moving: Vec<_> = indices.keys().copied().collect();
        corners = crate::unwrap::pack_islands(&corners, islands, Some(&moving))?;
    }
    let mut outside_base_tile = false;
    for (face, id) in islands.iter().enumerate() {
        let Some(&index) = indices.get(id) else { continue };
        if pack && !preserves_winding(uvs[face], corners[face]) {
            return Err(UvEditError::CollapsedTransform);
        }
        areas[index].result += signed_area(corners[face]).abs();
        outside_base_tile |= corners[face].iter().any(|p| p.min_element() < 0. || p.max_element() > 1.);
    }
    let stats = IslandScaleStats {
        shells: areas.len(),
        pinned: locked.len(),
        packed: pack,
        before_ratio,
        after_ratio: ratio(&areas, |a| a.result),
        outside_base_tile,
    };
    Ok(AveragedIslands { corners, stats })
}

fn preserves_winding(before: [Vec2; 3], after: [Vec2; 3]) -> bool {
    let [a, b, c] = after;
    let area = (b - a).perp_dot(c - a);
    area.is_finite() && area != 0. && valid_edit(before, after)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn area_weighted_scale_keeps_welds_centroids_winding_and_combined_area() {
        // A square and a mirrored triangle with twice the surface area.
        let pos = [Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::X + Vec3::Y, Vec3::X * 4.];
        let tris = [[0, 1, 2], [1, 3, 2], [0, 4, 2]];
        let uv = [
            [Vec2::ZERO, Vec2::X, Vec2::Y],
            [Vec2::X, Vec2::ONE, Vec2::Y],
            [Vec2::ZERO, Vec2::Y, Vec2::X].map(|p| p + Vec2::X * 3.),
        ];
        let ids = [1, 1, 3];
        let result = average_island_scale(&pos, &tris, &uv, &ids, None, &[], false).unwrap();
        assert!((result.stats.before_ratio - 2.).abs() < 1e-6);
        assert!(result.stats.after_ratio < 1.00001);
        let a = &result.corners;
        assert_eq!(a[0][1], a[1][0]);
        assert_eq!(a[0][2], a[1][2]);
        assert!(signed_area(a[2]) < 0.);
        assert!((signed_area(a[0]) + signed_area(a[1]) - 1.).abs() < 1e-6);
        assert!((signed_area(a[2]) + 2.).abs() < 1e-6);
        assert!((a[0][0] + a[1][1]).abs_diff_eq(Vec2::ONE, 1e-6));
        assert!(a[2].into_iter().sum::<Vec2>().abs_diff_eq(uv[2].into_iter().sum(), 1e-6));
        assert_eq!(average_island_scale(&pos, &tris, a, &ids, None, &[], false).err(), Some(UvEditError::EqualDensity));
    }

    #[test]
    fn a_pin_locks_the_entire_shell_and_other_tiles_remain_untouched() {
        let pos = [Vec3::ZERO, Vec3::X, Vec3::Y];
        let tri = [Vec2::ZERO, Vec2::X, Vec2::Y];
        let uv = [
            tri.map(|p| p * 0.1),
            tri.map(|p| p * 0.2 + 0.3),
            tri.map(|p| p * 0.125 + 0.75),
            tri.map(|p| Vec2::splat(0.875) - p * 0.125),
            tri.map(|p| p + 2.),
            [Vec2::new(-0., 0.); 3],
        ];
        for pack in [false, true] {
            let result =
                average_island_scale(&pos, &[[0, 1, 2]; 6], &uv, &[1, 2, 3, 3, 5, 0], Some(&[1, 2, 3]), &[10], pack)
                    .unwrap();
            assert_eq!((result.stats.shells, result.stats.pinned), (2, 1));
            assert!(result.stats.after_ratio < 1.00001);
            assert_ne!(&result.corners[..2], &uv[..2]);
            let bits = |p: &Vec2| p.to_array().map(f32::to_bits);
            assert!(result.corners[2..].iter().flatten().map(bits).eq(uv[2..].iter().flatten().map(bits)));
            let (overlap, complete) = crate::unwrap::check_overlaps(&result.corners);
            assert!(complete && overlap.is_empty());
        }
    }

    #[test]
    fn invalid_or_insufficient_selection_never_falls_back_to_all() {
        let pos = [Vec3::ZERO, Vec3::X, Vec3::Y];
        let uv = [[Vec2::ZERO, Vec2::X, Vec2::Y]; 2];
        let run = |ids: &[u32], pins: &[u32]| {
            average_island_scale(&pos, &[[0, 1, 2]; 2], &uv, &[1, 2], Some(ids), pins, false).err()
        };
        assert_eq!(run(&[], &[]), Some(UvEditError::ScaleSelection));
        assert_eq!(run(&[1, 2], &[2]), Some(UvEditError::ScaleSelection));
        assert_eq!(run(&[1, 3], &[]), Some(UvEditError::InvalidLayout));
        assert_eq!(run(&[1, 2], &[6]), Some(UvEditError::InvalidLayout));
    }
}
