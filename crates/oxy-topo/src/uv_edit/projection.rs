//! Projection charts for selected faces. Work in turns until the cut is
//! resolved so the two sides of a welded edge get identical floats.
use super::{Topology, UvEditError, root, signed_area};
use crate::unwrap::{UnwrapSolver, Unwrapped, check_overlaps, pack_islands, stretch_count, stretched_faces};
use crate::uv_cut::UvCutTopology;
use glam::{DMat3, DVec2, DVec3, Vec2, Vec3};
use std::{collections::HashSet, f64::consts::TAU};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProjectionAxis {
    #[default]
    Auto,
    X,
    Y,
    Z,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CylinderProjection {
    pub axis: ProjectionAxis,
    /// Positive rotation follows the right-hand rule around the axis.
    pub seam_degrees: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SphereProjection {
    pub axis: ProjectionAxis,
    pub seam_degrees: f32,
    /// Tilt the pole toward the reference meridian before turning the seam.
    pub tilt_degrees: f32,
    /// Allow extra seams if a concavity cannot be flattened with the projected cuts.
    pub allow_extra_cuts: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Projection {
    /// Maximum face tilt from its chart normal in degrees (1–85).
    /// Margin is per side in UV tile units (0–0.1).
    Smart {
        angle_degrees: f32,
        margin: f32,
    },
    /// Parameterize charts along marked seams and the selection perimeter.
    Unwrap {
        solver: UnwrapSolver,
        allow_extra_cuts: bool,
    },
    /// Pack near-planar patches with a per-side gutter in texture pixels.
    Lightmap {
        resolution: u16,
        gutter: u16,
    },
    Cylinder(CylinderProjection),
    Sphere(SphereProjection),
    /// Local XYZ rotations of the projection frame in degrees.
    Cube {
        rotation_degrees: Vec3,
    },
}

impl Default for Projection {
    fn default() -> Self {
        Self::Cylinder(CylinderProjection::default())
    }
}

impl Projection {
    fn fit_error(self) -> UvEditError {
        match self {
            Self::Cylinder(_) => UvEditError::CylinderFit,
            Self::Sphere(_) => UvEditError::SphereFit,
            Self::Lightmap { .. } | Self::Cube { .. } | Self::Smart { .. } | Self::Unwrap { .. } => {
                UvEditError::InvalidLayout
            }
        }
    }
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

fn cylinder_patch(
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
        ProjectionAxis::X => DVec3::X,
        ProjectionAxis::Y => DVec3::Y,
        ProjectionAxis::Z => DVec3::Z,
        ProjectionAxis::Auto => detect_axis(&normals),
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
        unwrap_turns(face);
    }
    Ok(())
}

fn unwrap_turns(face: &mut Face) {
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

// Fit a sphere to each connected selection in a centered coordinate system.
// Weight by face area so dense eyelids do not dominate the fit.
fn sphere_patch(
    points: &[[DVec3; 3]],
    patch: &[usize],
    options: SphereProjection,
    output: &mut [Face],
) -> Result<(), UvEditError> {
    let mut center = DVec3::ZERO;
    let mut area = 0.;
    let mut lo = DVec3::splat(f64::INFINITY);
    let mut hi = -lo;
    let weight = |[a, b, c]: [DVec3; 3]| (b - a).cross(c - a).length() / 3.;
    for &i in patch {
        let w = weight(points[i]);
        if !w.is_finite() || w == 0. {
            return Err(UvEditError::InvalidLayout);
        }
        for p in points[i] {
            lo = lo.min(p);
            hi = hi.max(p);
            center += w * p;
            area += w;
        }
    }
    center /= area;
    let mut cov = DMat3::ZERO;
    let mut rhs = DVec3::ZERO;
    let mut moment = 0.;
    for &i in patch {
        let w = weight(points[i]);
        for p in points[i] {
            let q = p - center;
            cov += DMat3::from_cols(q * q.x, q * q.y, q * q.z) * w;
            rhs += q * (0.5 * w * q.length_squared());
            moment += w * q.length_squared();
        }
    }
    if cov.determinant() <= 1e-12 * moment.powi(3) {
        // A disconnected planar fragment has no unique sphere. Use its
        // tangent plane, the limit of a sphere of increasing radius.
        let [a, b, c] = points[patch[0]];
        let normal = (b - a).cross(c - a).normalize();
        let x = (b - a).normalize();
        let y = normal.cross(x);
        for &i in patch {
            output[i].cap = 1;
            output[i].uv = points[i].map(|p| DVec2::new((p - a).dot(x), (p - a).dot(y)));
        }
        return Ok(());
    }
    let shift = cov.inverse() * rhs;
    center += shift;
    let radius = (moment / area + shift.length_squared()).sqrt();
    let axis = match options.axis {
        ProjectionAxis::Auto => {
            let size = hi - lo;
            if size.y >= size.max_element() * 0.999 {
                DVec3::Y
            } else if size.x >= size.z {
                DVec3::X
            } else {
                DVec3::Z
            }
        }
        ProjectionAxis::X => DVec3::X,
        ProjectionAxis::Y => DVec3::Y,
        ProjectionAxis::Z => DVec3::Z,
    };
    let reference = if axis == DVec3::X { DVec3::Y } else { DVec3::X };
    let v = axis.cross(reference);
    let (sin, cos) = f64::from(options.tilt_degrees).to_radians().sin_cos();
    let axis = axis * cos + reference * sin;
    let u = v.cross(axis);
    let start = f64::from(options.seam_degrees).rem_euclid(360.) / 360.;
    for &i in patch {
        let face = &mut output[i];
        let directions = points[i].map(|p| (p - center).normalize_or_zero());
        if directions.contains(&DVec3::ZERO) {
            return Err(UvEditError::SphereFit);
        }
        let pole = directions.into_iter().sum::<DVec3>().normalize_or_zero().dot(axis);
        if pole.abs() >= 0.75 {
            // Azimuthal equidistant polar disks avoid collapsing the poles
            // or stretching their neighborhoods into a whole longitude row.
            face.cap = if pole > 0. { 1 } else { -1 };
            face.uv = directions.map(|d| {
                let xy = DVec2::new(d.dot(u), d.dot(v) * pole.signum());
                xy.normalize_or_zero() * (radius * xy.length().atan2(d.dot(axis) * pole.signum()))
            });
        } else {
            face.circumference = TAU * radius;
            face.uv = directions.map(|d| {
                let longitude = d.dot(v).atan2(d.dot(u)) / TAU;
                let latitude = d.dot(axis).clamp(-1., 1.).asin();
                DVec2::new((longitude - start).rem_euclid(1.), radius * latitude)
            });
            unwrap_turns(face);
        }
    }
    Ok(())
}

fn solve(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    marks: &[[u32; 2]],
    solver: UnwrapSolver,
    allow_extra: bool,
) -> Result<Unwrapped, UvEditError> {
    use crate::unwrap::{UnwrapError, solve_charts};
    let failed = || UvEditError::IslandUnwrap(UnwrapError::FlatteningFailed);
    let attempt = |cuts: &[[u32; 2]], seed: Option<&[[Vec2; 3]]>| {
        let mut layout = solve_charts(positions, triangles, cuts, solver, seed).map_err(UvEditError::IslandUnwrap)?;
        let (overlap, complete) = check_overlaps(&layout.corners);
        if !complete || !overlap.is_empty() {
            return Err(failed());
        }
        layout.automatic_cuts = layout.cut_edges.len().saturating_sub(marks.len());
        Ok(layout)
    };
    let result = attempt(marks, None);
    if result.is_ok() || !allow_extra {
        return result;
    }
    // Use projection to seed new charts. All final coordinates
    // must still come from the requested solver.
    let split = crate::unwrap::project_planes(positions, triangles, marks, None, true, 0.65).ok_or_else(failed)?;
    attempt(&split.cut_edges, Some(&split.corners))
}

pub(super) fn project(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    marks: &[[u32; 2]],
    options: Projection,
) -> Result<Unwrapped, UvEditError> {
    let valid = match options {
        Projection::Smart { angle_degrees, margin } => {
            (1.0..=85.0).contains(&angle_degrees) && (0.0..=0.1).contains(&margin)
        }
        Projection::Lightmap { resolution, gutter } => {
            (64..=16384).contains(&resolution) && gutter > 0 && gutter <= resolution / 8
        }
        Projection::Unwrap { .. } => true,
        Projection::Cube { rotation_degrees } => rotation_degrees.is_finite(),
        Projection::Cylinder(c) => c.seam_degrees.is_finite(),
        Projection::Sphere(s) => s.seam_degrees.is_finite() && s.tilt_degrees.is_finite(),
    };
    if !valid || triangles.iter().flatten().any(|&id| id as usize >= positions.len()) {
        return Err(UvEditError::InvalidLayout);
    }
    if let Projection::Unwrap { solver, allow_extra_cuts } = options {
        return solve(positions, triangles, marks, solver, allow_extra_cuts);
    }
    if let Projection::Lightmap { .. } = options {
        // A one-degree tolerance keeps tessellation noise from splitting
        // planar surfaces. Opposing or occluded layers cannot share a chart.
        return crate::unwrap::project_planes(positions, triangles, marks, None, false, 1f64.to_radians().cos())
            .ok_or(UvEditError::PackFailed);
    }
    if let Projection::Cube { rotation_degrees } = options {
        return crate::unwrap::project_planes(positions, triangles, marks, Some(rotation_degrees), false, 0.52)
            .ok_or(UvEditError::PackFailed);
    }
    if let Projection::Smart { angle_degrees, .. } = options {
        return crate::unwrap::project_planes(
            positions,
            triangles,
            marks,
            None,
            false,
            f64::from(angle_degrees).to_radians().cos(),
        )
        .ok_or(UvEditError::PackFailed);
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
        match options {
            Projection::Lightmap { .. }
            | Projection::Cube { .. }
            | Projection::Smart { .. }
            | Projection::Unwrap { .. } => {
                unreachable!("handled before angular charts")
            }
            Projection::Cylinder(c) => cylinder_patch(&points, patch, c, &mut faces)?,
            Projection::Sphere(s) => sphere_patch(&points, patch, s, &mut faces)?,
        }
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
            return Err(options.fit_error());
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
        if uv.iter().any(|p| !p.is_finite()) {
            return Err(options.fit_error());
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
    // Concave details can fold back onto the spherical chart. Refit the
    // same chart boundaries before allowing optional extra cuts.
    if corners.iter().any(|&t| signed_area(t) <= 0.) {
        if let Projection::Sphere(s) = options {
            let mut fit = crate::unwrap::unwrap_region_charts(
                positions,
                triangles,
                &cut_edges,
                if s.allow_extra_cuts { crate::unwrap::ExtraCuts::Allow } else { crate::unwrap::ExtraCuts::Forbid },
                &corners,
            )
            .map_err(|_| UvEditError::SphereFit)?;
            fit.automatic_cuts = fit.cut_edges.len().saturating_sub(marks.len());
            if let Some(cut) = UvCutTopology::from_seams(triangles, &fit.cut_edges)
                && let Some(relaxed) = relax_flags(positions, triangles, &cut, &fit.corners)
                && relaxed.iter().flatten().all(|p| p.min_element() >= 0. && p.max_element() <= 1.)
                && stretch_count(positions, triangles, &relaxed) < stretch_count(positions, triangles, &fit.corners)
            {
                fit.corners = relaxed;
            }
            return Ok(fit);
        }
        return Err(options.fit_error());
    }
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
            return Some(relax_flags(positions, triangles, &cut, &packed).unwrap_or(packed));
        }
        for i in bad {
            for v in cut.triangles[i] {
                fixed[v] = true;
            }
        }
    }
    None
}

fn relax_flags(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    cut: &UvCutTopology,
    packed: &[[Vec2; 3]],
) -> Option<Vec<[Vec2; 3]>> {
    // Release the immediate neighborhood of remaining stretch
    // flags, including free borders. Recheck both sides of a slit.
    let mut hold = vec![true; cut.source_vertices.len()];
    for i in stretched_faces(positions, triangles, packed) {
        for v in cut.triangles[i] {
            hold[v] = false;
        }
    }
    if hold.contains(&false) {
        let anchors: Vec<_> =
            cut.triangles.iter().flatten().enumerate().filter_map(|(i, &v)| hold[v].then_some(i)).collect();
        if let Ok(relaxed) = super::relax::relax_stitch(positions, cut, packed, &anchors)
            && matches!(check_overlaps(&relaxed), (hits, true) if hits.is_empty())
        {
            return Some(relaxed);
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
    use crate::{
        unwrap::review_layout,
        uv_edit::{project_cylinder, project_faces},
    };
    use glam::Quat;
    use oxy_mesh::primitives;

    #[test]
    fn solvers_open_curved_patches_without_adding_seams_and_require_permission_on_closed_meshes() {
        let points = [Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::new(1., 1., 0.5), Vec3::new(0.42, 0.55, 0.35)];
        let tris = [[0, 1, 4], [1, 3, 4], [3, 2, 4], [2, 0, 4]];
        let m = primitives::cube(2, 2.);
        for solver in [UnwrapSolver::Conformal, UnwrapSolver::AngleBased, UnwrapSolver::MinimumStretch] {
            let method = Projection::Unwrap { solver, allow_extra_cuts: false };
            let uv = project_faces(&points, &tris, &[], &[], &[0, 1, 2, 3], &[], method).unwrap();
            assert!(uv.proposed_seams.is_empty());
            assert!(uv.corners.iter().all(|&t| signed_area(t) > 0.));
            let all: Vec<_> = (0..m.triangles.len()).collect();
            assert!(project_faces(&m.positions, &m.triangles, &[], &[], &all, &[], method).is_err());
        }
    }

    fn shell_count(tris: &[[u32; 3]], uv: &[[Vec2; 3]]) -> usize {
        Topology::new(tris, uv).unwrap().islands(uv, &HashSet::new()).into_iter().collect::<HashSet<_>>().len()
    }

    #[test]
    fn optional_cuts_keep_a_curved_ring_open_at_the_mark() {
        let mesh = primitives::torus(32, 16, 0.75, 0.3);
        let all: Vec<_> = (0..mesh.triangles.len()).collect();
        let [a, b, _] = mesh.triangles[0];
        let marks = [[a.min(b), a.max(b)]];
        for solver in [UnwrapSolver::Conformal, UnwrapSolver::AngleBased, UnwrapSolver::MinimumStretch] {
            let method = Projection::Unwrap { solver, allow_extra_cuts: true };
            let split = project(&mesh.positions, &mesh.triangles, &marks, method).unwrap();
            let result = project_faces(&mesh.positions, &mesh.triangles, &[], &marks, &all, &[], method).unwrap();
            assert!(shell_count(&mesh.triangles, &result.corners) < shell_count(&mesh.triangles, &split.corners));
            assert!(
                stretch_count(&mesh.positions, &mesh.triangles, &result.corners)
                    <= stretch_count(&mesh.positions, &mesh.triangles, &split.corners)
            );
            let mut cuts: Vec<_> = Topology::edges(&mesh.triangles)
                .unwrap()
                .into_iter()
                .filter_map(|(edge, (a, b))| {
                    (a.endpoints(&result.corners) != b?.endpoints(&result.corners)).then_some(edge)
                })
                .collect();
            assert!(cuts.contains(&marks[0]));
            cuts.retain(|e| !marks.contains(e));
            cuts.sort_unstable();
            assert_eq!(result.proposed_seams, cuts);
            assert!(result.corners.iter().all(|&t| signed_area(t) > 0.));
            assert!(!result.proposed_seams.contains(&marks[0]));
            let review = review_layout(&mesh.positions, &mesh.triangles, &result.corners);
            assert!(review.overlap_complete && review.overlapping.is_empty());
        }
    }

    #[test]
    fn rejoining_preserves_pins_and_every_unselected_bit() {
        let mesh = primitives::torus(32, 16, 0.75, 0.3);
        let mut tris = mesh.triangles.clone();
        let mut positions = mesh.positions.clone();
        let n = tris.len();
        let v = positions.len() as u32;
        let method = Projection::Unwrap { solver: UnwrapSolver::Conformal, allow_extra_cuts: true };
        let split = project(&positions, &tris, &[], method).unwrap();
        let mut old: Vec<_> = split.corners.iter().map(|t| t.map(|p| p * 0.4 + Vec2::splat(0.4))).collect();
        let count = shell_count(&tris, &old);
        let selected: Vec<_> = (0..n).collect();
        positions.extend([Vec3::ZERO, Vec3::X, Vec3::Y]);
        tris.push([v, v + 1, v + 2]);
        old.push([Vec2::new(-0.0, 0.), Vec2::X * 0.1, Vec2::Y * 0.1]);
        let pins = [0, (n * 3 + 1) as u32];
        let uv = project_faces(&positions, &tris, &old, &[], &selected, &pins, method).unwrap().corners;
        assert!(shell_count(&tris[..n], &uv[..n]) < count);
        let bits = |p: Vec2| p.to_array().map(f32::to_bits);
        assert_eq!(bits(uv[0][0]), bits(old[0][0]));
        assert_eq!(uv[n].map(bits), old[n].map(bits));
        let (overlap, complete) = check_overlaps(&uv);
        assert!(complete && overlap.is_empty());
    }

    #[test]
    fn extra_cuts_keep_right_angle_box_sides_separate() {
        let mesh = primitives::cube(2, 2.);
        let method = Projection::Unwrap { solver: UnwrapSolver::Conformal, allow_extra_cuts: true };
        let faces: Vec<_> = (0..mesh.triangles.len()).collect();
        let result = project_faces(&mesh.positions, &mesh.triangles, &[], &[], &faces, &[], method).unwrap();
        assert_eq!(shell_count(&mesh.triangles, &result.corners), 6);
    }

    #[test]
    fn lightmap_gutters_are_measured_in_pixels() {
        let m = primitives::cube(2, 1.);
        let all: Vec<_> = (0..m.triangles.len()).collect();
        let run = |resolution, gutter| {
            project_faces(&m.positions, &m.triangles, &[], &[], &all, &[], Projection::Lightmap { resolution, gutter })
        };
        let uv = run(256, 4).unwrap().corners;
        assert_eq!(uv, run(512, 8).unwrap().corners);
        let ids = Topology::new(&m.triangles, &uv).unwrap().islands(&uv, &HashSet::new());
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), 6);
        let pad = 4. / 256.;
        for (i, face) in uv.iter().enumerate() {
            let lo = face.iter().copied().reduce(Vec2::min).unwrap();
            let hi = face.iter().copied().reduce(Vec2::max).unwrap();
            assert!(lo.min_element() >= pad && hi.max_element() <= 1. - pad);
            for (j, other) in uv[..i].iter().enumerate() {
                if ids[i] == ids[j] {
                    continue;
                }
                let a = other.iter().copied().reduce(Vec2::min).unwrap();
                let b = other.iter().copied().reduce(Vec2::max).unwrap();
                assert!((a - hi).max(lo - b).max_element() >= 2. * pad);
            }
        }
        assert!(run(0, 4).is_err());
        assert!(run(512, 0).is_err());
        assert!(run(64, 9).is_err());
    }

    #[test]
    fn smart_angle_controls_chart_growth_and_packing_keeps_margin() {
        let p = [Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::new(0., -0.5, 0.866)];
        let tris = [[0, 1, 2], [1, 0, 3]];
        let run = |angle_degrees, margin, marks: &[[u32; 2]]| {
            project_faces(&p, &tris, &[], marks, &[0, 1], &[], Projection::Smart { angle_degrees, margin })
        };
        let tight = run(10., 0.04, &[]).unwrap();
        assert_eq!(tight.proposed_seams, [[0, 1]]);
        assert!(tight.corners.iter().flatten().all(|p| p.min_element() >= 0.04 && p.max_element() <= 0.96));
        assert!(run(70., 0., &[]).unwrap().proposed_seams.is_empty());
        let marked = run(70., 0., &[[0, 1]]).unwrap();
        assert_ne!(marked.corners[0][0], marked.corners[1][1]);
        assert!(run(90., 0., &[]).is_err());
        assert!(run(45., f32::NAN, &[]).is_err());
    }

    #[test]
    fn cube_projection_separates_six_sides_in_a_rotated_frame() {
        let m = primitives::cube(4, 2.);
        let all: Vec<_> = (0..m.triangles.len()).collect();
        let rot = Quat::from_rotation_y(0.6);
        let pos: Vec<_> = m.positions.iter().map(|p| rot * (*p * Vec3::new(2., 1., 3.)) + Vec3::splat(2.)).collect();
        let project = |angle| {
            project_faces(
                &pos,
                &m.triangles,
                &[],
                &[],
                &all,
                &[],
                Projection::Cube { rotation_degrees: Vec3::Y * angle },
            )
        };
        let r = project(0.6f32.to_degrees()).unwrap();
        let uv = &r.corners;
        let ids = Topology::new(&m.triangles, uv).unwrap().islands(uv, &HashSet::new());
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), 6);
        assert_eq!(r.proposed_seams.len(), 48);
        let review = review_layout(&pos, &m.triangles, uv);
        assert!(review.overlap_complete && review.overlapping.is_empty() && review.stretched.is_empty());
        assert!(uv.iter().all(|&t| signed_area(t) > 0.));
        assert!(project(f32::NAN).is_err());
    }

    #[test]
    fn sphere_caps_have_no_pole_collapse_and_meridians_respect_marks() {
        let m = primitives::uv_sphere(32, 16, 1.);
        let all: Vec<_> = (0..m.triangles.len()).collect();
        let run = |seam_degrees, marks: &[[u32; 2]]| {
            let opt = SphereProjection { axis: ProjectionAxis::Y, seam_degrees, ..Default::default() };
            let result =
                project_faces(&m.positions, &m.triangles, &[], marks, &all, &[], Projection::Sphere(opt)).unwrap();
            let uv = &result.corners;
            let review = review_layout(&m.positions, &m.triangles, uv);
            assert!(review.overlap_complete && review.overlapping.is_empty());
            assert!(review.stretched.is_empty(), "{:?}", review.stretched);
            assert!(uv.iter().all(|&t| signed_area(t) > 0.));
            let ids = Topology::new(&m.triangles, uv).unwrap().islands(uv, &HashSet::new());
            assert_eq!(ids.iter().collect::<HashSet<_>>().len(), 3);
            result.proposed_seams
        };
        let cuts = run(0., &[]);
        let rotated = run(90., &[]);
        assert_ne!(cuts, rotated);
        assert_eq!(rotated, run(-270., &[]));
        let marks: Vec<_> = cuts.iter().filter(|e| !rotated.contains(e)).copied().collect();
        let other = run(90., &marks);
        assert_eq!(other, cuts.into_iter().filter(|e| !marks.contains(e)).collect::<Vec<_>>());
    }

    #[test]
    fn sphere_tilt_and_selected_patch_preserve_pin_and_outside_bits() {
        let m = primitives::icosphere(2, 1.);
        let pos: Vec<_> = m.positions.iter().map(|p| *p * 2. + Vec3::new(3., 4., -1.)).collect();
        let mut t = m.triangles.clone();
        let all: Vec<_> = (0..t.len()).collect();
        let options = |tilt_degrees| Projection::Sphere(SphereProjection { tilt_degrees, ..Default::default() });
        let base = project_faces(&pos, &t, &[], &[], &all, &[], options(0.)).unwrap();
        let mut old: Vec<_> = base.corners.iter().map(|t| t.map(|p| p * 0.45 + Vec2::splat(0.25))).collect();
        let mut pos = pos;
        let n = pos.len() as u32;
        pos.extend([Vec3::ZERO, Vec3::X, Vec3::Y]);
        t.push([n, n + 1, n + 2]);
        old.push([Vec2::new(-0., 0.), Vec2::X * 0.1, Vec2::Y * 0.1]);
        let project = |tilt| project_faces(&pos, &t, &old, &[], &all, &[3, 3 * all.len() as u32], options(tilt));
        let result = project(25.).unwrap();
        assert_ne!(result.proposed_seams, base.proposed_seams);
        let bits = |p: Vec2| p.to_array().map(f32::to_bits);
        assert_eq!(bits(result.corners[1][0]), bits(old[1][0]));
        assert_eq!(result.corners[all.len()].map(bits), old[all.len()].map(bits));
        assert!(matches!(project(f32::NAN), Err(UvEditError::InvalidLayout)));
        assert!(result.corners.iter().all(|&t| signed_area(t) > 0.));
        let review = review_layout(&pos, &t, &result.corners);
        assert!(review.overlap_complete && review.overlapping.is_empty());
    }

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
                CylinderProjection { axis: ProjectionAxis::Y, seam_degrees: angle },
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
