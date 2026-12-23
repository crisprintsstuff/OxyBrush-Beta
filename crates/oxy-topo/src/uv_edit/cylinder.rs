//! Cylindrical charts for selected faces. Work in turns until the cut is
//! resolved so the two sides of a welded edge get identical floats.
use super::{Topology, UvEditError, root, signed_area};
use crate::unwrap::{Unwrapped, check_overlaps, pack_islands, stretch_count, stretched_faces};
use crate::uv_cut::UvCutTopology;
use glam::{DMat3, DVec2, DVec3, Vec2, Vec3};
use std::{collections::HashSet, f64::consts::TAU};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CylinderAxis {
    #[default]
    Auto,
    X,
    Y,
    Z,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CylinderProjection {
    pub axis: CylinderAxis,
    /// Positive rotation follows the right-hand rule around the axis.
    pub seam_degrees: f32,
}

// A side normal is orthogonal to the axis even on a short, wide tube.
// Consider both extremes of the normal covariance to accommodate end
// caps. Favor the candidate with normals either parallel or transverse.
fn detect_axis(normals: &[DVec3]) -> DVec3 {
    let axes = [DVec3::X, DVec3::Y, DVec3::Z];
    let mut cov = DMat3::ZERO;
    for &n in normals {
        let v = n.normalize();
        cov += DMat3::from_cols(n * v.x, n * v.y, n * v.z);
    }
    let dominant = |matrix: DMat3| {
        let seed = axes.into_iter().max_by(|a, b| a.dot(matrix * *a).total_cmp(&b.dot(matrix * *b))).unwrap();
        (0..32).fold(seed, |v, _| (matrix * v).normalize_or(v))
    };
    let [x, y, z] = cov.to_cols_array_2d().map(DVec3::from_array);
    let major = dominant(cov);
    let minor = dominant(DMat3::from_cols(y.cross(z), z.cross(x), x.cross(y)));
    let error = |axis: DVec3| {
        normals
            .iter()
            .map(|n| {
                let d = n.normalize().dot(axis).powi(2);
                n.length() * d * (1.0 - d).max(0.)
            })
            .sum::<f64>()
    };
    if error(major) <= error(minor) { major } else { minor }
}

#[derive(Clone, Copy, Default)]
struct Face {
    // -1 and 1 are the two cap planes, 0 is the cylindrical wall.
    cap: i8,
    uv: [DVec2; 3],
    turns: [i32; 3],
    circumference: f64,
}

fn project_patch(
    points: &[[DVec3; 3]],
    patch: &[usize],
    options: CylinderProjection,
    output: &mut [Face],
) -> Result<(), UvEditError> {
    let normals: Vec<_> = patch
        .iter()
        .map(|&i| {
            let [a, b, c] = points[i];
            (b - a).cross(c - a)
        })
        .collect();
    if normals.iter().any(|n| !n.is_finite() || n.length_squared() == 0.) {
        return Err(UvEditError::InvalidLayout);
    }
    let axis = match options.axis {
        CylinderAxis::X => DVec3::X,
        CylinderAxis::Y => DVec3::Y,
        CylinderAxis::Z => DVec3::Z,
        CylinderAxis::Auto => detect_axis(&normals),
    };
    let reference = if axis.x.abs() < 0.9 { DVec3::X } else { DVec3::Y };
    let v = axis.cross(reference).normalize();
    let u = v.cross(axis);
    let radial = |p: DVec3| DVec2::new(p.dot(u), p.dot(v));
    let mut center = DVec3::ZERO;
    let mut area = 0.;
    for (&i, n) in patch.iter().zip(&normals) {
        let d = n.normalize().dot(axis);
        if d.abs() > 0.85 {
            output[i].cap = if d > 0. { 1 } else { -1 };
            continue;
        }
        center += points[i].into_iter().sum::<DVec3>() * (n.length() / 3.);
        area += n.length();
    }
    if area > 0. {
        center /= area;
    }
    // Solve for the center of the least-squares circle in the transverse
    // plane. Using the area centroid as origin eliminates the constant term.
    let mut xx = 0.;
    let mut xy = 0.;
    let mut yy = 0.;
    let mut rhs = DVec2::ZERO;
    for (&i, n) in patch.iter().zip(&normals) {
        if output[i].cap != 0 {
            continue;
        }
        let weight = n.length() / 3.;
        for p in points[i] {
            let q = radial(p - center);
            xx += weight * q.x * q.x;
            xy += weight * q.x * q.y;
            yy += weight * q.y * q.y;
            rhs += q * (0.5 * weight * q.length_squared());
        }
    }
    let det = xx * yy - xy * xy;
    let mut radius = 0.;
    if area > 0. {
        if det <= (xx + yy).powi(2) * 1e-12 {
            return Err(UvEditError::CylinderFit);
        }
        let shift = DVec2::new(yy * rhs.x - xy * rhs.y, xx * rhs.y - xy * rhs.x) / det;
        center += u * shift.x + v * shift.y;
        radius = ((xx + yy) / area + shift.length_squared()).sqrt();
    }
    let start = f64::from(options.seam_degrees).rem_euclid(360.) / 360.;
    for &i in patch {
        let face = &mut output[i];
        if face.cap != 0 {
            face.uv = points[i].map(|p| radial(p - points[patch[0]][0]) * DVec2::new(1., f64::from(face.cap)));
            continue;
        }
        face.circumference = radius * TAU;
        face.uv = points[i].map(|p| {
            let q = radial(p - center);
            DVec2::new((q.y.atan2(q.x) / TAU - start).rem_euclid(1.), (p - center).dot(axis))
        });
        let angles = face.uv.map(|p| p.x);
        let min = angles.into_iter().reduce(f64::min).unwrap();
        let max = angles.into_iter().reduce(f64::max).unwrap();
        if max - min > 0.5 {
            // Keep both halves of a regular quad on the same turn.
            let near = angles.into_iter().filter(|&a| a < 0.5).reduce(f64::max).unwrap();
            let far = angles.into_iter().filter(|&a| a >= 0.5).reduce(f64::min).unwrap();
            let turn = i32::from(near + far < 1.);
            face.turns = angles.map(|a| turn - i32::from(a >= 0.5));
        }
    }
    Ok(())
}

pub(super) fn project(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    marks: &[[u32; 2]],
    options: CylinderProjection,
) -> Result<Unwrapped, UvEditError> {
    if !options.seam_degrees.is_finite() || triangles.iter().flatten().any(|&id| id as usize >= positions.len()) {
        return Err(UvEditError::InvalidLayout);
    }
    let edges = Topology::edges(triangles)?;
    let mut parent: Vec<_> = (0..triangles.len()).collect();
    for &(a, other) in edges.values() {
        if let Some(b) = other {
            let (x, y) = (root(&mut parent, a.face), root(&mut parent, b.face));
            parent[x.max(y)] = x.min(y);
        }
    }
    let mut patches = vec![Vec::new(); triangles.len()];
    for i in 0..triangles.len() {
        patches[root(&mut parent, i)].push(i);
    }
    let points: Vec<_> = triangles.iter().map(|t| t.map(|v| positions[v as usize].as_dvec3())).collect();
    let mut faces = vec![Face::default(); triangles.len()];
    for patch in patches.iter().filter(|p| !p.is_empty()) {
        project_patch(&points, patch, options, &mut faces)?;
    }

    // A marked opening or a partial selection can already break the ring.
    // Lift angles continuously along unmarked edges whenever possible.
    // Only closed bands need the extra cut at the requested meridian.
    let mut cuts: HashSet<_> = marks.iter().copied().collect();
    let mut links = vec![Vec::new(); faces.len()];
    for (&edge, &(a, other)) in &edges {
        let Some(b) = other else { continue };
        let (left, right) = (faces[a.face], faces[b.face]);
        if left.cap != right.cap {
            cuts.insert(edge);
        }
        if cuts.contains(&edge) {
            continue;
        }
        let [s, t] = [0, 1].map(|j| left.turns[a.corners[j]] - right.turns[b.corners[j]]);
        if s != t {
            return Err(UvEditError::CylinderFit);
        }
        links[a.face].push((b.face, s));
        links[b.face].push((a.face, -s));
    }
    let mut lift = vec![None; faces.len()];
    for seed in 0..faces.len() {
        if lift[seed].is_some() {
            continue;
        }
        let mut open = true;
        let mut visit = vec![seed];
        lift[seed] = Some(0);
        let mut at = 0;
        while at < visit.len() {
            let a = visit[at];
            at += 1;
            for &(b, delta) in &links[a] {
                let next = lift[a].unwrap() + delta;
                if let Some(prior) = lift[b] {
                    open &= prior == next;
                } else {
                    lift[b] = Some(next);
                    visit.push(b);
                }
            }
        }
        if open {
            for i in visit {
                faces[i].turns = faces[i].turns.map(|n| n + lift[i].unwrap());
            }
        }
    }
    let mut corners = Vec::with_capacity(faces.len());
    for face in faces {
        let uv = std::array::from_fn(|i| {
            let mut p = face.uv[i];
            if face.cap == 0 {
                p.x = (p.x + f64::from(face.turns[i])) * face.circumference;
            }
            p.as_vec2()
        });
        if signed_area(uv) <= 0. {
            return Err(UvEditError::CylinderFit);
        }
        corners.push(uv);
    }
    for (&edge, &(a, other)) in &edges {
        if let Some(b) = other
            && a.endpoints(&corners) != b.endpoints(&corners)
        {
            cuts.insert(edge);
        }
    }
    let ids: Vec<_> =
        Topology::new(triangles, &corners)?.islands(&corners, &cuts).into_iter().map(|i| i as u32 + 1).collect();

    let mut cut_edges: Vec<_> = cuts.into_iter().collect();
    cut_edges.sort_unstable();
    let flags = stretch_count(positions, triangles, &corners);
    corners = if flags > 0
        && let Some(fit) = refine(positions, triangles, &corners, &ids, &cut_edges)
        && stretch_count(positions, triangles, &fit) < flags
    {
        fit
    } else {
        pack_islands(&corners, &ids, None)?
    };
    Ok(Unwrapped { corners, automatic_cuts: cut_edges.len() - marks.len(), cut_edges })
}

// A tapered limb can depart substantially from a perfect cylinder.
// Retain each strip's projected diagonal and cut, allowing a bounded
// metric fit to ease local compression before placing pins.
fn refine(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    corners: &[[Vec2; 3]],
    ids: &[u32],
    cuts: &[[u32; 2]],
) -> Option<Vec<[Vec2; 3]>> {
    let cut = UvCutTopology::from_seams(triangles, cuts)?;
    let mut ends = vec![None; triangles.len()];
    let diagonal = |i: usize| corners[i / 3][i % 3].element_sum();
    for (i, &id) in ids.iter().enumerate() {
        let (lo, hi) = ends[id as usize - 1].get_or_insert((3 * i, 3 * i));
        for j in 3 * i..3 * i + 3 {
            if diagonal(j) < diagonal(*lo) {
                *lo = j;
            }
            if diagonal(j) > diagonal(*hi) {
                *hi = j;
            }
        }
    }
    let points: Vec<_> = cut.source_vertices.iter().map(|&i| positions[i as usize].as_dvec3()).collect();
    let mut uv = vec![DVec2::ZERO; points.len()];
    for (&v, p) in cut.triangles.iter().flatten().zip(corners.iter().flatten()) {
        uv[v] = p.as_dvec2();
    }
    let mut fixed = vec![false; points.len()];
    for (a, b) in ends.into_iter().flatten() {
        for i in [a, b] {
            fixed[cut.triangles[i / 3][i % 3]] = true;
        }
    }
    // Hold colliding triangles in their original projection on retries.
    let mut work = 12_000_000;
    for _ in 0..3 {
        let solved = crate::unwrap::balance_density(&points, &cut.triangles, uv.clone(), &fixed, &mut work)?;
        let fit: Vec<_> = cut.triangles.iter().map(|face| face.map(|i| solved[i].as_vec2())).collect();
        let packed = pack_islands(&fit, ids, None).ok()?;
        let (mut bad, complete) = check_overlaps(&packed);
        if !complete {
            return None;
        }
        bad.extend(packed.iter().enumerate().filter_map(|(i, &t)| (signed_area(t) <= 0.).then_some(i)));
        if bad.is_empty() {
            // Release the immediate neighborhood of remaining stretch
            // flags, including free borders. Recheck both sides of a slit.
            let mut hold = vec![true; points.len()];
            for i in stretched_faces(positions, triangles, &packed) {
                for v in cut.triangles[i] {
                    hold[v] = false;
                }
            }
            if hold.contains(&false) {
                let anchors: Vec<_> =
                    cut.triangles.iter().flatten().enumerate().filter_map(|(i, &v)| hold[v].then_some(i)).collect();
                if let Ok(relaxed) = super::relax::relax_stitch(positions, &cut, &packed, &anchors)
                    && matches!(check_overlaps(&relaxed), (hits, true) if hits.is_empty())
                {
                    return Some(relaxed);
                }
            }
            return Some(packed);
        }
        for i in bad {
            for v in cut.triangles[i] {
                fixed[v] = true;
            }
        }
    }
    None
}

// A single anchor fixes translation but leaves rotation and size free.
// Prefer the largest clear fit in the tile. Never nudge the anchor.
pub(super) fn place_pinned(
    original: &[[Vec2; 3]],
    selected: &[bool],
    initial: &mut [[Vec2; 3]],
    labels: &[usize],
    chart: usize,
    pivot: Vec2,
) {
    let indices: Vec<_> = labels.iter().enumerate().filter_map(|(i, &id)| (id == chart).then_some(i)).collect();
    let candidates = (0..11)
        .flat_map(|step| {
            let scale = 0.75_f32.powi(step);
            let diagonal = Vec2::splat(std::f32::consts::FRAC_1_SQRT_2);
            [Vec2::X, Vec2::Y, Vec2::NEG_X, Vec2::NEG_Y, diagonal, diagonal.perp(), -diagonal, -diagonal.perp()]
                .map(|axis| axis * scale)
        })
        .filter_map(|turn| {
            let mut result = Vec::with_capacity(indices.len());
            for &i in &indices {
                let t = initial[i].map(|p| if p == pivot { p } else { pivot + turn.rotate(p - pivot) });
                if signed_area(t) <= 0. || t.iter().any(|p| p.min_element() < 0. || p.max_element() > 1.) {
                    return None;
                }
                result.push(t);
            }
            Some(result)
        });
    if let Some(fit) = crate::unwrap::first_clear_placement(original, selected, candidates) {
        for (i, t) in indices.into_iter().zip(fit) {
            initial[i] = t;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{unwrap::review_layout, uv_edit::project_cylinder};
    use glam::Quat;
    use oxy_mesh::primitives;

    #[test]
    fn cylinder_caps_strip_and_seam_rotation() {
        let m = primitives::cylinder(32, 1., 3.);
        let faces: Vec<_> = (0..m.triangles.len()).collect();
        let project = |angle, marks: &[[u32; 2]]| {
            let result = project_cylinder(
                &m.positions,
                &m.triangles,
                &[],
                marks,
                &faces,
                &[],
                CylinderProjection { axis: CylinderAxis::Y, seam_degrees: angle },
            )
            .unwrap();
            let uv = &result.corners;
            let review = review_layout(&m.positions, &m.triangles, uv);
            assert!(review.stretched.is_empty() && review.overlap_complete && review.overlapping.is_empty());
            assert!(uv.iter().all(|&t| signed_area(t) > 0.));
            let labels = Topology::new(&m.triangles, uv).unwrap().islands(uv, &HashSet::new());
            assert_eq!(labels.iter().collect::<HashSet<_>>().len(), 3);
            assert_eq!(result.proposed_seams.len() + marks.len(), 65);
            result.proposed_seams
        };
        let start = project(0., &[]);
        let seam = *start.iter().find(|&&[a, b]| m.positions[a as usize].y != m.positions[b as usize].y).unwrap();
        assert_eq!(m.positions[seam[0] as usize].x, 1.);
        let turned = project(90., &[]);
        assert!(!turned.contains(&seam));
        assert_eq!(turned, project(-270., &[]));
        let marked = project(90., &[[seam[1], seam[0]]]);
        assert_eq!(marked, start.into_iter().filter(|e| *e != seam).collect::<Vec<_>>());
    }

    #[test]
    fn cylinder_auto_handles_rotated_open_bands_and_respects_pins() {
        let m = primitives::cylinder_with(32, 8, 1., 1., false);
        let pos: Vec<_> =
            m.positions.iter().map(|p| Quat::from_rotation_z(0.81) * *p + Vec3::new(-5., 4., 3.)).collect();
        let all: Vec<_> = (0..m.triangles.len()).collect();
        let p = |uv: &[[Vec2; 3]], pins: &[u32], options| {
            project_cylinder(&pos, &m.triangles, uv, &[], &all, pins, options)
        };
        let original = p(&[], &[], Default::default()).unwrap();
        assert_eq!(stretch_count(&pos, &m.triangles, &original.corners), 0);
        let old: Vec<_> = original.corners.iter().map(|t| t.map(|v| v * 0.7 + Vec2::splat(0.1))).collect();
        let changed = p(&old, &[12], CylinderProjection { seam_degrees: 110., ..Default::default() }).unwrap();
        assert_ne!(changed.proposed_seams, original.proposed_seams);
        assert_eq!(changed.corners[4][0].to_array().map(f32::to_bits), old[4][0].to_array().map(f32::to_bits));
        assert!(p(&old, &[u32::MAX], Default::default()).is_err());
        assert!(p(&old, &[], CylinderProjection { seam_degrees: f32::NAN, ..Default::default() }).is_err());
    }

    #[test]
    fn cylinder_selected_band_keeps_caps_and_pinned_corners_bit_exact() {
        let m = primitives::cylinder(24, 1., 3.);
        let all: Vec<_> = (0..m.triangles.len()).collect();
        let is_cap = |i: usize| {
            m.triangles[i].iter().any(|&v| m.positions[v as usize].x == 0. && m.positions[v as usize].z == 0.)
        };
        let wall: Vec<_> = all.iter().copied().filter(|&i| !is_cap(i)).collect();
        let pin = wall[1] * 3;
        let outside = all.iter().copied().find(|&i| is_cap(i)).unwrap() * 3;
        let before =
            project_cylinder(&m.positions, &m.triangles, &[], &[], &all, &[], Default::default()).unwrap().corners;
        let mut old = before.clone();
        old[wall[0]][0].y += 0.0001;
        let result = project_cylinder(
            &m.positions,
            &m.triangles,
            &old,
            &[],
            &wall,
            &[pin as u32, outside as u32],
            Default::default(),
        )
        .unwrap();
        for (i, (a, b)) in old.iter().flatten().zip(result.corners.iter().flatten()).enumerate() {
            if i == pin || is_cap(i / 3) {
                assert_eq!(a.to_array().map(f32::to_bits), b.to_array().map(f32::to_bits));
            }
        }
        assert_ne!(result.corners, old);
        assert!(project_cylinder(&m.positions, &m.triangles, &[], &[], &wall, &[], Default::default()).is_err());
    }
}
