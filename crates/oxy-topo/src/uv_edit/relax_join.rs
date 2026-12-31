//! Optional, bounded relaxation of a completed stitch preview.
use super::{StitchPreview, Topology, UvEditError, relax::relax_faces, stitch_chain::exact_join, valid_edit};
use crate::unwrap::{check_overlaps, clear_of_unselected_uvs, stretch_count};
use glam::{Vec2, Vec3};
use std::collections::{HashSet, VecDeque};

impl StitchPreview {
    /// Relax from this exact fit. Zero returns the original stitch. The
    /// first side stays fixed unless the caller explicitly releases it
    /// with `both_sides` or both shells already had to be translated.
    pub fn relax_join(
        &self,
        positions: &[Vec3],
        triangles: &[[u32; 3]],
        pins: &[u32],
        passes: u8,
        both_sides: bool,
    ) -> Result<Vec<[Vec2; 3]>, UvEditError> {
        let uv = &self.joined.corners;
        if passes == 0 {
            return Ok(uv.clone());
        }
        let topology = Topology::new(triangles, uv)?;
        let welds: HashSet<_> = self.joined.edges.iter().copied().collect();
        // A slit can be walked around at either tip. Grow both fronts
        // together, seeding the held side first so it wins distance ties.
        // Only the moving front belongs to the relax patch unless the
        // caller released the hold. Separate shells never meet this way.
        let mut band = vec![false; uv.len()];
        let mut seen = vec![false; uv.len()];
        let mut queue = VecDeque::new();
        for (side, border) in self.borders.iter().enumerate() {
            for &edge in border {
                let (a, b) = topology.pair(edge).ok_or(UvEditError::StitchSelection)?;
                if !welds.contains(&edge.vertices) || a.endpoints(uv) != b.endpoints(uv) {
                    return Err(UvEditError::StitchSelection);
                }
                if !std::mem::replace(&mut seen[a.face], true) {
                    band[a.face] = side == 1 || both_sides || self.relocated;
                    queue.push_back((a.face, 0));
                }
            }
        }
        while let Some((face, depth)) = queue.pop_front() {
            if depth >= 12 {
                break;
            }
            let tri = triangles[face];
            for i in 0..3 {
                let mut vertices = [tri[i], tri[(i + 1) % 3]];
                vertices.sort_unstable();
                if welds.contains(&vertices) {
                    continue;
                }
                if let Some((a, b)) = topology.pair(super::UvEdge { face, vertices })
                    && !seen[b.face]
                    && a.endpoints(uv) == b.endpoints(uv)
                {
                    seen[b.face] = true;
                    band[b.face] = band[face];
                    queue.push_back((b.face, depth + 1));
                }
            }
        }
        // Compact in source order. Open edges of this patch are fixed by
        // the ordinary relax solver, including the perimeter of the band.
        let faces: Vec<_> = (0..band.len()).filter(|&f| band[f]).collect();
        let local_triangles: Vec<_> = faces.iter().map(|&i| triangles[i]).collect();
        let before: Vec<_> = faces.iter().map(|&i| uv[i]).collect();
        let mut local_pins = Vec::new();
        for &corner in pins {
            if corner as usize / 3 >= uv.len() {
                return Err(UvEditError::InvalidLayout);
            }
            if let Ok(face) = faces.binary_search(&(corner as usize / 3)) {
                local_pins.push(3 * face as u32 + corner % 3);
            }
        }
        let after =
            relax_faces(positions, &local_triangles, &before, &local_pins, None, &HashSet::new(), passes as usize)?;
        if stretch_count(positions, &local_triangles, &after) > stretch_count(positions, &local_triangles, &before) {
            return Err(UvEditError::NoRelaxation);
        }
        let mut result = uv.clone();
        let mut moved = Vec::new();
        for (i, face) in faces.into_iter().zip(after) {
            band[i] = face != uv[i];
            if band[i] {
                if !valid_edit(uv[i], face) {
                    return Err(UvEditError::StitchFold);
                }
                result[i] = face;
                moved.push(face);
            }
        }
        if !exact_join(&topology, &[], uv, &result, &band) {
            return Err(UvEditError::StitchFold);
        }
        let (overlaps, complete) = check_overlaps(&moved);
        if !complete || !overlaps.is_empty() || !clear_of_unselected_uvs(uv, &band, &moved) {
            return Err(UvEditError::StitchOverlap);
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::uv_edit::{UvEdge, preview_stitch_fixed};
    use glam::Vec3;

    #[test]
    fn uv_relax_join_keeps_the_weld_pins_and_unrelated_bits_in_both_windings() {
        let mut positions: Vec<_> = (0..12).map(|v| Vec3::new((v % 3) as f32, (v / 3) as f32, 0.)).collect();
        positions.extend([Vec3::Z, Vec3::Z + Vec3::X, Vec3::Z + Vec3::Y]);
        let mut triangles = Vec::new();
        let mut edges = Vec::new();
        for row in 0..3 {
            let i = row * 3;
            edges.push(UvEdge { face: triangles.len(), vertices: [i + 1, i + 4] });
            triangles.extend([[i, i + 1, i + 4], [i, i + 4, i + 3], [i + 1, i + 2, i + 5], [i + 1, i + 5, i + 4]]);
        }
        triangles.push([12, 13, 14]);
        for sign in [1., -1.] {
            let mut uv: Vec<_> = triangles
                .iter()
                .map(|t| {
                    let right = t.iter().any(|v| v % 3 == 2);
                    t.map(|v| {
                        let mut p = positions[v as usize].truncate();
                        p.y *= sign;
                        if v == 4 {
                            p.x += 0.58;
                        }
                        if v == 7 {
                            p.x -= 0.28;
                        }
                        if right {
                            p.x += 3.;
                        }
                        p
                    })
                })
                .collect();
            uv[12] = [Vec2::new(-0., -8.), Vec2::new(-1., -8.), Vec2::new(0., -7.)];
            let fit = preview_stitch_fixed(&positions, &triangles, &uv, &edges, &[36]).unwrap();
            let base = &fit.joined.corners;
            let bits = |p: Vec2| p.to_array().map(f32::to_bits);
            assert_eq!(fit.relax_join(&positions, &triangles, &[36], 0, true).unwrap(), *base);
            // One cell wide. With the left side held every point is constrained.
            assert_eq!(fit.relax_join(&positions, &triangles, &[36], 16, false), Err(UvEditError::NoRelaxation));
            let relaxed = fit.relax_join(&positions, &triangles, &[36], 64, true).unwrap();
            assert!(stretch_count(&positions, &triangles, &relaxed) < stretch_count(&positions, &triangles, base));
            let pinned = fit.relax_join(&positions, &triangles, &[2, 36], 64, true).unwrap();
            assert_ne!(relaxed[0][2], base[0][2]);
            assert_ne!(pinned, *base);
            for (i, t) in triangles.iter().enumerate() {
                for (c, &v) in t.iter().enumerate() {
                    if v == 4 {
                        assert_eq!(bits(pinned[i][c]), bits(base[0][2]));
                    }
                }
            }
            for result in [&relaxed, &pinned] {
                assert_eq!(result[12].map(bits), uv[12].map(bits));
                assert_eq!(check_overlaps(result), (vec![], true));
                assert!(result.iter().zip(base).all(|(&a, &b)| valid_edit(b, a)));
                for &edge in &edges {
                    let (a, b) = Topology::new(&triangles, result).unwrap().pair(edge).unwrap();
                    assert_eq!(a.endpoints(result), b.endpoints(result));
                }
            }
        }
    }

    #[test]
    fn uv_relax_slit_stops_at_the_held_side_even_around_the_tips() {
        // Two triangles per cell. A vertical slit in the middle of a
        // single chart leaves short paths around both ends.
        let width = 33_u32;
        let center = 16 * width + 16;
        let positions: Vec<_> =
            (0..width * width).map(|i| Vec3::new((i % width) as f32, (i / width) as f32, 0.)).collect();
        let triangles: Vec<_> = (0..width * (width - 1))
            .filter(|i| i % width != width - 1)
            .flat_map(|i| [[i, i + 1, i + width + 1], [i, i + width + 1, i + width]])
            .collect();
        let uv: Vec<_> = triangles
            .iter()
            .map(|tri| {
                let left = tri.iter().any(|i| i % width < 16);
                tri.map(|v| {
                    let mut p = positions[v as usize].truncate();
                    if v == center {
                        p.x += if left { -0.36 } else { 0.36 };
                    } else if v.abs_diff(center) == 1 || v == center + 10 {
                        p.y += 0.45;
                    }
                    p
                })
            })
            .collect();
        let seed = [center - width, center];
        let face = triangles.iter().position(|tri| seed.iter().all(|v| tri.contains(v))).unwrap();
        let fit =
            crate::uv_edit::preview_stitch_chain(&positions, &triangles, &uv, &[UvEdge { face, vertices: seed }], &[])
                .unwrap();
        assert_eq!(fit.joined.edges.len(), 2);
        let bits = |p: Vec2| p.to_array().map(f32::to_bits);
        for border in &fit.borders {
            let preview = preview_stitch_fixed(&positions, &triangles, &uv, border, &[]).unwrap();
            let base = &preview.joined.corners;
            let held_left = triangles[border[0].face].iter().any(|i| i % width < 16);
            let pin = triangles.iter().flatten().position(|&v| v == center - 1).unwrap() as u32;
            for both in [false, true] {
                let pins = if both { vec![pin] } else { vec![] };
                let result = preview.relax_join(&positions, &triangles, &pins, 16, both).unwrap();
                assert_ne!(&result, base);
                let mut adjusted = false;
                for (i, (&v, (&old, &new))) in
                    triangles.iter().flatten().zip(base.iter().flatten().zip(result.iter().flatten())).enumerate()
                {
                    let held = if held_left { v == center - 1 } else { v == center + 1 };
                    if (!both && (held || v == center)) || (both && v == center - 1) || v == center + 10 {
                        assert_eq!(bits(old), bits(new), "corner {i}");
                    }
                    if (both && v == center) || (!both && v.abs_diff(center) == 1 && !held) {
                        adjusted |= old != new;
                    }
                }
                assert!(adjusted);
                assert_eq!(check_overlaps(&result), (vec![], true));
                assert!(result.iter().zip(base).all(|(&a, &b)| valid_edit(b, a)));
                assert!(
                    Topology::new(&triangles, &result)
                        .unwrap()
                        .islands(&result, &HashSet::new())
                        .iter()
                        .all(|&id| id == 0)
                );
            }
        }
    }
}
