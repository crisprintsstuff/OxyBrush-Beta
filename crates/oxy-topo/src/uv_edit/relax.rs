//! Minimize directional UV stretch with fixed chart borders.

use glam::{DVec2, Vec2, Vec3};
use std::collections::{HashMap, HashSet, hash_map::Entry};

use super::{Side, UvEditError, root, signed_area};

const PASSES: usize = 16;
const LINE_SEARCH_STEPS: usize = 10;
// For a singular-value ratio r our measure is r + 1/r - 2.
const STRETCH_FLAG: f64 = 0.5; // 2:1, the preview threshold.
const SEVERE_STRETCH: f64 = 6.125; // 8:1.

#[derive(Clone, Copy)]
enum Edge {
    Boundary(Side),
    Pair([Side; 2]),
    NonManifold,
}

struct Fans {
    corners: Vec<usize>,
    pinned: Vec<bool>,
}

impl Fans {
    fn build(
        triangles: &[[u32; 3]],
        uv: &[[Vec2; 3]],
        faces: &[Option<StretchFace>],
        marks: &HashSet<[u32; 2]>,
    ) -> Self {
        let mut edges = HashMap::<_, Edge>::with_capacity(triangles.len());
        let mut pinned = vec![false; uv.len() * 3];
        let pin = |pinned: &mut [bool], side: Side| {
            for k in side.corners {
                pinned[side.face * 3 + k] = true;
            }
        };
        for (face, &[a, b, c]) in triangles.iter().enumerate() {
            let vertices = [a, b, c];
            for (i, j) in [(0, 1), (1, 2), (2, 0)] {
                let (p, q) = if vertices[i] < vertices[j] { (i, j) } else { (j, i) };
                let side = Side { face, corners: [p, q], opposite: 3 - i - j };
                match edges.entry([vertices[p], vertices[q]]) {
                    Entry::Vacant(entry) => {
                        entry.insert(Edge::Boundary(side));
                    }
                    Entry::Occupied(mut entry) => match *entry.get() {
                        Edge::Boundary(first) => {
                            entry.insert(Edge::Pair([first, side]));
                        }
                        Edge::Pair(pair) => {
                            for side in [pair[0], pair[1], side] {
                                pin(&mut pinned, side);
                            }
                            entry.insert(Edge::NonManifold);
                        }
                        Edge::NonManifold => pin(&mut pinned, side),
                    },
                }
            }
        }
        let mut parents: Vec<_> = (0..pinned.len()).collect();
        for (key, edge) in edges {
            match edge {
                Edge::Boundary(side) => pin(&mut pinned, side),
                Edge::Pair([a, b]) => {
                    let endpoints = a.endpoints(uv);
                    if faces[a.face].is_none()
                        || faces[b.face].is_none()
                        || endpoints != b.endpoints(uv)
                        || marks.contains(&key)
                    {
                        pin(&mut pinned, a);
                        pin(&mut pinned, b);
                        continue;
                    }
                    for k in 0..2 {
                        let a = root(&mut parents, a.face * 3 + a.corners[k]);
                        let b = root(&mut parents, b.face * 3 + b.corners[k]);
                        parents[a.max(b)] = a.min(b);
                    }
                    // Both faces of a folded edge lie on the same side in UV space.
                    let [start, end] = endpoints.map(|p| p.as_dvec2());
                    let side_of_edge =
                        |side: Side| (end - start).perp_dot(uv[side.face][side.opposite].as_dvec2() - start);
                    if side_of_edge(a) * side_of_edge(b) >= 0.0 {
                        pin(&mut pinned, a);
                        pin(&mut pinned, b);
                    }
                }
                Edge::NonManifold => {}
            }
        }
        let corners: Vec<_> = (0..parents.len()).map(|corner| root(&mut parents, corner)).collect();
        for (corner, &vertex) in corners.iter().enumerate() {
            pinned[vertex] |= pinned[corner];
        }
        Self { corners, pinned }
    }
}

struct StretchFace {
    derivatives: [DVec2; 3],
    area: f64,
    winding: f64,
    min_area: f64,
}

impl StretchFace {
    fn new(positions: &[Vec3], triangle: [u32; 3], uv: [Vec2; 3]) -> Option<Self> {
        let [Some(a), Some(b), Some(c)] = triangle.map(|i| positions.get(i as usize).map(|p| p.as_dvec3())) else {
            return None;
        };
        let (ab, ac) = (b - a, c - a);
        let width = ab.length();
        let area = ab.cross(ac).length();
        let uv_area = signed_area(uv);
        if !area.is_finite() || area <= 0.0 || uv_area == 0.0 {
            return None;
        }
        let projected_fraction = ab.dot(ac) / width.powi(2);
        let inv_height = width / area;
        let derivatives = [
            DVec2::new(-width.recip(), (projected_fraction - 1.0) * inv_height),
            DVec2::new(width.recip(), -projected_fraction * inv_height),
            DVec2::new(0.0, inv_height),
        ];
        Some(Self { derivatives, area, winding: uv_area.signum(), min_area: uv_area.abs() * 1e-6 })
    }

    /// Surface-to-UV transform on a local orthonormal basis, from corner offsets.
    fn jacobian(&self, [a, b, c]: [DVec2; 3]) -> [DVec2; 2] {
        let (ab, ac) = (b - a, c - a);
        let [_, d_b, d_c] = self.derivatives;
        [ab * d_b.x, ab * d_b.y + ac * d_c.y]
    }

    fn distortion(&self, [a, b, c]: [DVec2; 3]) -> f64 {
        if self.winding * (b - a).perp_dot(c - a) <= self.min_area {
            return f64::INFINITY;
        }
        let [x, y] = self.jacobian([a, b, c]);
        let det = self.winding * x.perp_dot(y);
        ((x.length_squared() + y.length_squared()) / det - 2.0).max(0.0)
    }

    fn gradient(&self, uv: [DVec2; 3], corner: usize) -> DVec2 {
        let [x, y] = self.jacobian(uv);
        let d = self.derivatives[corner];
        let det = self.winding * x.perp_dot(y);
        let trace_over_det = (x.length_squared() + y.length_squared()) / det;
        let det_gradient = self.winding * (d.y * x.perp() - d.x * y.perp());
        self.area / det * (2.0 * (d.x * x + d.y * y) - trace_over_det * det_gradient)
    }
}

/// Relax a layout within its existing island outlines. Welded UV
/// corner fans move as one point and every UV border endpoint stays fixed.
/// The objective is the area-weighted directional stretch in each triangle.
pub fn relax(positions: &[Vec3], triangles: &[[u32; 3]], uv: &[[Vec2; 3]]) -> Result<Vec<[Vec2; 3]>, UvEditError> {
    relax_with_pins(positions, triangles, uv, &[])
}

/// Relax a UV layout while also holding the corner fans named by the pins.
pub fn relax_with_pins(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    uv: &[[Vec2; 3]],
    pins: &[u32],
) -> Result<Vec<[Vec2; 3]>, UvEditError> {
    relax_faces(positions, triangles, uv, pins, None, &HashSet::new(), PASSES)
}

pub struct RelaxedSelection {
    pub corners: Vec<[Vec2; 3]>,
    /// Number of selected triangles above 2:1 directional stretch before the edit.
    pub previous_stretch: usize,
}

/// Relax only the given source faces, which can cross UV shells or stop
/// partway through one. Keep UV borders, the perimeter of the selection,
/// marked edges (including loose ends) and pinned corner fans fixed.
pub fn relax_selected(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    uv: &[[Vec2; 3]],
    selection: &[usize],
    pins: &[u32],
    marks: &[[u32; 2]],
) -> Result<RelaxedSelection, UvEditError> {
    if selection.is_empty() {
        return Err(UvEditError::NoRelaxation);
    }
    let mut selected = vec![false; triangles.len()];
    for &face in selection {
        let flag = selected.get_mut(face).ok_or(UvEditError::InvalidLayout)?;
        if std::mem::replace(flag, true) {
            return Err(UvEditError::InvalidLayout);
        }
    }
    let marks = marks.iter().map(|&[a, b]| [a.min(b), a.max(b)]).collect();
    let corners = relax_faces(positions, triangles, uv, pins, Some(&selected), &marks, PASSES)?;
    let previous_stretch = crate::unwrap::stretched_faces(positions, triangles, uv).filter(|&i| selected[i]).count();
    Ok(RelaxedSelection { corners, previous_stretch })
}

pub(super) fn relax_faces(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    uv: &[[Vec2; 3]],
    pins: &[u32],
    selected: Option<&[bool]>,
    marks: &HashSet<[u32; 2]>,
    passes: usize,
) -> Result<Vec<[Vec2; 3]>, UvEditError> {
    if triangles.len() != uv.len()
        || uv.iter().flatten().any(|p| !p.is_finite())
        || triangles.iter().flatten().any(|&v| v as usize >= positions.len())
    {
        return Err(UvEditError::InvalidLayout);
    }

    // Keep all faces in the adjacency map. A missing stretch term pins
    // both ends of each incident edge, even on a continuous UV shell.
    let faces: Vec<_> = triangles
        .iter()
        .zip(uv)
        .enumerate()
        .map(
            |(i, (&triangle, &uv))| {
                if selected.is_some_and(|mask| !mask[i]) { None } else { StretchFace::new(positions, triangle, uv) }
            },
        )
        .collect();
    let Fans { corners, mut pinned } = Fans::build(triangles, uv, &faces, marks);
    for &pin in pins {
        let vertex = *corners.get(pin as usize).ok_or(UvEditError::InvalidLayout)?;
        pinned[vertex] = true;
    }
    optimize(&faces, uv, corners.as_chunks::<3>().0, &pinned, passes)
}

/// A stitched chart already has explicit fan IDs and constraints. Its free
/// outline can move because the caller checks the final fit for collisions.
pub(super) fn relax_stitch(
    positions: &[Vec3],
    cut: &crate::uv_cut::UvCutTopology,
    uv: &[[Vec2; 3]],
    anchors: &[usize],
) -> Result<Vec<[Vec2; 3]>, UvEditError> {
    let faces: Vec<_> = cut
        .triangles
        .iter()
        .zip(uv)
        .map(|(&ids, &uv)| StretchFace::new(positions, ids.map(|i| cut.source_vertices[i]), uv))
        .collect();
    if faces.iter().any(Option::is_none) {
        return Err(UvEditError::NoRelaxation);
    }
    let mut pinned = vec![false; cut.source_vertices.len()];
    for &i in anchors {
        pinned[cut.triangles[i / 3][i % 3]] = true;
    }
    optimize(&faces, uv, &cut.triangles, &pinned, PASSES)
}

// Reuse the free-border optimizer before packing, while every chart has
// room to grow. The caller checks the resulting outline for collisions.
pub(crate) fn minimize_chart(points: &[glam::DVec3], indices: &[[usize; 3]], uv: &[DVec2]) -> Option<Vec<DVec2>> {
    let positions = points.iter().map(|p| p.as_vec3()).collect::<Vec<_>>();
    let corners = indices.iter().map(|t| t.map(|i| uv[i].as_vec2())).collect::<Vec<_>>();
    let faces = indices
        .iter()
        .zip(&corners)
        .map(|(t, &c)| StretchFace::new(&positions, t.map(|i| i as u32), c))
        .collect::<Vec<_>>();
    if faces.iter().any(Option::is_none) {
        return None;
    }
    let mut updated = uv.to_vec();
    match optimize(&faces, &corners, indices, &vec![false; points.len()], PASSES) {
        Ok(result) => {
            for (ids, tri) in indices.iter().zip(result) {
                for (&i, p) in ids.iter().zip(tri) {
                    updated[i] = p.as_dvec2();
                }
            }
        }
        Err(UvEditError::NoRelaxation) => {}
        Err(_) => return None,
    }
    Some(updated)
}

fn optimize(
    faces: &[Option<StretchFace>],
    uv: &[[Vec2; 3]],
    indices: &[[usize; 3]],
    pinned: &[bool],
    passes: usize,
) -> Result<Vec<[Vec2; 3]>, UvEditError> {
    let mut points = vec![DVec2::ZERO; pinned.len()];
    for (ids, face) in indices.iter().zip(uv) {
        for (&id, point) in ids.iter().zip(face) {
            points[id] = point.as_dvec2();
        }
    }
    let mut incident = vec![Vec::<(usize, usize)>::new(); points.len()];
    for (face, ids) in indices.iter().enumerate() {
        if faces[face].is_some() {
            for (corner, &vertex) in ids.iter().enumerate().filter(|&(_, &v)| !pinned[v]) {
                incident[vertex].push((face, corner));
            }
        }
    }
    let free: Vec<_> = incident.iter().enumerate().filter(|(_, faces)| !faces.is_empty()).collect();
    let mut distortion: Vec<_> = faces
        .iter()
        .zip(indices)
        .map(|(face, ids)| face.as_ref().map_or(0.0, |f| f.distortion(ids.map(|i| points[i]))))
        .collect();
    let mut candidate_distortion = Vec::new();
    let mut changed = false;
    for _ in 0..passes {
        let mut moved = false;
        // Move one welded fan at a time. Its outer edges stay fixed during the
        // line search, so a move can be checked against just its incident faces.
        for &(vertex, adjacent) in &free {
            let old = points[vertex];
            let (mut energy, mut gradient, mut distance) = (0.0, DVec2::ZERO, f64::INFINITY);
            let mut flags = 0;
            for &(face, corner) in adjacent {
                let triangle = indices[face].map(|i| points[i]);
                let stretch = faces[face].as_ref().expect("movable face");
                energy += stretch.area * distortion[face];
                flags += usize::from(distortion[face] > STRETCH_FLAG);
                gradient += stretch.gradient(triangle, corner);
                distance = distance.min(old.distance(triangle[(corner + 1) % 3]));
                distance = distance.min(old.distance(triangle[(corner + 2) % 3]));
            }
            let mut step = -gradient.normalize_or_zero() * (0.4 * distance);
            for _ in 0..LINE_SEARCH_STEPS {
                // Check the rounded coordinates that will be written to the layout.
                let proposed = (old + step).as_vec2().as_dvec2();
                if proposed == old || !proposed.is_finite() {
                    break;
                }
                points[vertex] = proposed;
                candidate_distortion.clear();
                let (mut candidate_energy, mut candidate_flags) = (0.0, 0);
                for &(face, _) in adjacent {
                    let stretch = faces[face].as_ref().expect("movable face");
                    let value = stretch.distortion(indices[face].map(|i| points[i]));
                    if !value.is_finite() || value > distortion[face].max(SEVERE_STRETCH) + 1e-10 {
                        break;
                    }
                    candidate_distortion.push(value);
                    candidate_energy += stretch.area * value;
                    candidate_flags += usize::from(value > STRETCH_FLAG);
                }
                if candidate_distortion.len() == adjacent.len()
                    && candidate_flags <= flags
                    && energy - candidate_energy > 1e-9 * energy
                {
                    for (&(face, _), &value) in adjacent.iter().zip(&candidate_distortion) {
                        distortion[face] = value;
                    }
                    moved = true;
                    break;
                }
                points[vertex] = old;
                step *= 0.5;
            }
        }
        if !moved {
            break;
        }
        changed = true;
    }
    if !changed {
        return Err(UvEditError::NoRelaxation);
    }
    Ok(uv
        .iter()
        .zip(indices)
        .map(|(&original, ids)| {
            std::array::from_fn(|corner| {
                let vertex = ids[corner];
                if pinned[vertex] { original[corner] } else { points[vertex].as_vec2() }
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unwrap::review_layout;

    const FAN: [[u32; 3]; 4] = [[0, 1, 4], [1, 2, 4], [2, 3, 4], [3, 0, 4]];

    #[test]
    fn relax_reduces_stretch_in_both_uv_windings_and_holds_the_border() {
        let positions = [Vec3::ZERO, Vec3::X, Vec3::new(1.0, 1.0, 0.0), Vec3::Y, Vec3::new(0.5, 0.5, 0.0)];
        for winding in [-1.0, 1.0] {
            let mut corners = positions.map(|p| Vec2::new(p.x * winding, p.y));
            corners[4] = Vec2::new(winding * 0.83, 0.21);
            let uv = FAN.map(|tri| tri.map(|v| corners[v as usize]));
            let relaxed = relax(&positions, &FAN, &uv).unwrap();
            for (before, after) in uv.iter().zip(&relaxed) {
                assert_eq!(&before[..2], &after[..2]);
                assert_eq!(signed_area(*before).signum(), signed_area(*after).signum());
                assert_eq!(after[2], relaxed[0][2]);
            }
            assert!(relaxed[0][2].distance(Vec2::new(winding * 0.5, 0.5)) < 0.02);
            assert!(!review_layout(&positions, &FAN, &uv).stretched.is_empty());
            let review = review_layout(&positions, &FAN, &relaxed);
            assert!(review.stretched.is_empty());
            assert!(review.overlap_complete && review.overlapping.is_empty());
        }
    }

    #[test]
    fn relax_leaves_folds_and_triangles_without_interior_points_in_place() {
        let positions = [Vec3::ZERO, Vec3::X, Vec3::new(1.0, 1.0, 0.0), Vec3::Y, Vec3::new(0.5, 0.5, 0.0)];
        let mut corners = positions.map(|p| p.truncate());
        corners[4] = Vec2::new(0.6, -0.2);
        let uv = FAN.map(|tri| tri.map(|v| corners[v as usize]));
        assert_eq!(relax(&positions, &FAN, &uv), Err(UvEditError::NoRelaxation));
        assert_eq!(relax(&positions, &FAN[..1], &uv[..1]), Err(UvEditError::NoRelaxation));
    }

    #[test]
    fn seam_corners_stay_pinned_even_when_their_uvs_touch() {
        let positions = [Vec3::ZERO, Vec3::X, Vec3::new(1.0, 1.0, 0.0), Vec3::Y, Vec3::new(0.5, 0.5, 0.0)];
        let mut uv = FAN.map(|tri| tri.map(|v| positions[v as usize].truncate()));
        // The seam tip touches at a single UV point. It still belongs to an island border.
        uv[0][1].y -= 0.25;
        assert_eq!(relax(&positions, &FAN, &uv), Err(UvEditError::NoRelaxation));
    }

    #[test]
    fn relax_selected_protects_a_continuous_border_and_unselected_distortion() {
        // Two adjacent squares with a shared border but no UV cut.
        let positions = [
            Vec3::ZERO,
            Vec3::X,
            Vec3::new(1., 1., 0.),
            Vec3::Y,
            Vec3::new(0.5, 0.5, 0.),
            Vec3::new(2., 0., 0.),
            Vec3::new(2., 1., 0.),
            Vec3::new(1.5, 0.5, 0.),
        ];
        let mut points = positions.map(|p| p.truncate());
        points[4] = Vec2::new(0.8, 0.3);
        points[7] = Vec2::new(1.8, 0.3);
        points[5].y = -0.0;
        let mut triangles = FAN.to_vec();
        triangles.extend([[1, 5, 7], [5, 6, 7], [6, 2, 7], [2, 1, 7]]);
        let uv: Vec<_> = triangles.iter().map(|face| face.map(|v| points[v as usize])).collect();
        let selection = [3, 1, 2, 0];
        let result = relax_selected(&positions, &triangles, &uv, &selection, &[], &[]).unwrap();
        assert_eq!(result.previous_stretch, crate::unwrap::stretch_count(&positions, &FAN, &uv[..4]));
        assert!(result.previous_stretch > 0);
        let review = review_layout(&positions, &triangles, &result.corners);
        assert!(review.overlap_complete && review.overlapping.is_empty());
        assert!(!review.stretched.is_empty() && review.stretched.iter().all(|&i| i >= 4));
        for (i, (a, b)) in uv.iter().zip(&result.corners).enumerate() {
            for c in 0..3 {
                if i >= 4 || c != 2 {
                    assert_eq!(a[c].to_array().map(f32::to_bits), b[c].to_array().map(f32::to_bits));
                }
            }
        }
        // The excluded face makes the center a boundary of this partial fan.
        for faces in [&selection[..3], &[]] {
            assert!(matches!(
                relax_selected(&positions, &triangles, &uv, faces, &[], &[]),
                Err(UvEditError::NoRelaxation)
            ));
        }
        for faces in [[0, 0], [0, 8]] {
            assert!(matches!(
                relax_selected(&positions, &triangles, &uv, &faces, &[], &[]),
                Err(UvEditError::InvalidLayout)
            ));
        }
        for (pins, marks) in [(&[2][..], &[][..]), (&[][..], &[[4, 1]][..])] {
            assert!(matches!(
                relax_selected(&positions, &triangles, &uv, &selection, pins, marks),
                Err(UvEditError::NoRelaxation)
            ));
        }
    }

    #[test]
    fn relax_holds_the_whole_pinned_fan_while_other_interiors_move() {
        let positions: Vec<_> = (0..12).map(|i| Vec3::new((i % 4) as f32, (i / 4) as f32, 0.0)).collect();
        let faces: Vec<_> = (0..2)
            .flat_map(|y| {
                (0..3).flat_map(move |x| {
                    let a = y * 4 + x;
                    [[a, a + 1, a + 5], [a, a + 5, a + 4]]
                })
            })
            .collect();
        let mut points: Vec<_> = positions.iter().map(|p| p.truncate()).collect();
        points[6] = Vec2::new(2.28, 0.66);
        let uv: Vec<_> = faces.iter().map(|tri| tri.map(|v| points[v as usize])).collect();
        let pin = faces.iter().flatten().position(|&vertex| vertex == 5).unwrap() as u32;
        let relaxed = relax_with_pins(&positions, &faces, &uv, &[pin]).unwrap();
        let mut moved = false;
        for (&vertex, &uv) in faces.iter().flatten().zip(relaxed.iter().flatten()) {
            if vertex == 5 {
                assert_eq!(uv, points[5]);
            } else if vertex == 6 {
                moved |= uv != points[6];
            }
        }
        assert!(moved);
    }
}
