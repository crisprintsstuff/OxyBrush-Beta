//! Cut an editable surface into UV charts and pack them into one tile.

use std::collections::{HashMap, hash_map::Entry};

use glam::{DVec2, DVec3, Vec2, Vec3};

use crate::uv_cut::UvCutTopology;

mod angles;
mod conformal;
pub(crate) use conformal::balance_density;
mod pack;
mod projected;
pub(crate) use pack::pack_with_margin;
pub(crate) use projected::{join_solved, project_planes};
mod review;
mod suggest;
pub use pack::{PackOptions, PackedIslands, pack_islands, pack_islands_with_options};
pub use review::{UnwrapReview, review_layout, stretch_count};
pub(crate) use review::{
    check_overlaps, clear_of_unselected_uvs, first_clear_placement, first_moving_overlap, stretched_faces,
    with_placement_check,
};
pub use suggest::{SeamSuggestions, suggest_group_seams};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnwrapError {
    InvalidSurface,
    FlatteningFailed,
    PackingFailed,
}

impl std::fmt::Display for UnwrapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidSurface => "Unwrap needs a surface with valid triangles and manifold edges.",
            Self::FlatteningFailed => "The UV charts could not be flattened. Try adding seams to make smaller islands.",
            Self::PackingFailed => "The UV islands are too small or thin to pack into one tile.",
        })
    }
}

impl std::error::Error for UnwrapError {}

pub struct Unwrapped {
    pub corners: Vec<[Vec2; 3]>,
    pub automatic_cuts: usize,
    /// Interior mesh edges cut in the packed layout, in source vertex order.
    pub cut_edges: Vec<[u32; 2]>,
}

/// Respect marked seams and grow and merge connected charts where automatic
/// cuts are needed. Coordinates are returned in the original corner order.
pub fn unwrap_and_pack(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    seams: &[[u32; 2]],
) -> Result<Unwrapped, UnwrapError> {
    unwrap_and_pack_with_seam_hints(positions, triangles, seams, &[])
}

/// Use existing UV connectivity as a hint for wrapping large curved surfaces.
/// All coordinates are generated anew and marked seams still take precedence.
pub fn unwrap_and_pack_with_seam_hints(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    seams: &[[u32; 2]],
    existing: &[[Vec2; 3]],
) -> Result<Unwrapped, UnwrapError> {
    unwrap_layout(positions, triangles, seams, existing, ChartMode::Automatic)
}

/// Group cuts describe entire regions. Give curved regions a free-boundary
/// conformal solve before falling back to the usual automatic cuts.
pub(crate) fn unwrap_group_charts(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    seams: &[[u32; 2]],
    extra: ExtraCuts,
) -> Result<Unwrapped, UnwrapError> {
    let mode = if extra == ExtraCuts::Allow { ChartMode::Groups } else { ChartMode::RequiredOnly };
    unwrap_layout(positions, triangles, seams, &[], mode)
}

pub(crate) fn unwrap_region_charts(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    seams: &[[u32; 2]],
    extra: ExtraCuts,
    existing: &[[Vec2; 3]],
) -> Result<Unwrapped, UnwrapError> {
    let mode = if extra == ExtraCuts::Allow { ChartMode::Region } else { ChartMode::RequiredOnly };
    unwrap_layout(positions, triangles, seams, existing, mode)
}

/// Decide whether manual unwrapping may split regions beyond the supplied cuts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtraCuts {
    Forbid,
    Allow,
}

enum ChartMode {
    RequiredOnly,
    Automatic,
    Groups,
    Region,
}

fn unwrap_layout(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    seams: &[[u32; 2]],
    existing: &[[Vec2; 3]],
    mode: ChartMode,
) -> Result<Unwrapped, UnwrapError> {
    if triangles.is_empty() {
        return Err(UnwrapError::InvalidSurface);
    }
    let normals: Vec<DVec3> = triangles
        .iter()
        .map(|&triangle| {
            let [Some(a), Some(b), Some(c)] = triangle.map(|v| positions.get(v as usize).map(|p| p.as_dvec3())) else {
                return Err(UnwrapError::InvalidSurface);
            };
            let normal = (b - a).cross(c - a);
            (normal.is_finite() && normal.length_squared() > 0.0).then_some(normal).ok_or(UnwrapError::InvalidSurface)
        })
        .collect::<Result<_, _>>()?;
    let marked = UvCutTopology::from_seams(triangles, seams).ok_or(UnwrapError::InvalidSurface)?;
    let marked_count = marked.seams.len();
    // Bound the extra work across all charts, in free vertex iterations.
    let solve_budget = match mode {
        ChartMode::Automatic => 0,
        ChartMode::RequiredOnly | ChartMode::Groups | ChartMode::Region => 48_000_000,
    };
    let initial = flatten_and_pack(positions, &marked, marked_count, solve_budget);
    // A fallback here would recut even unrelated regions of the mesh.
    if matches!(mode, ChartMode::RequiredOnly) {
        return initial;
    }
    if let Ok(result) = initial {
        // A disk can be valid but compress a branching surface into its
        // narrow rim. Try extra cuts only for a focused region with more
        // than 5% of triangles above the 2:1 stretch warning threshold.
        if matches!(mode, ChartMode::Region) {
            let stretched = stretch_count(positions, triangles, &result.corners);
            if stretched > triangles.len() / 20
                && let Some(split) = projected::unwrap(positions, triangles, &normals, seams, marked_count, existing)
                && stretch_count(positions, triangles, &split.corners) < stretched
            {
                return Ok(split);
            }
        }
        return Ok(result);
    }
    drop(marked);

    if let Some(result) = projected::unwrap(positions, triangles, &normals, seams, marked_count, existing) {
        return Ok(result);
    }

    // Normal-direction charts leave annuli on some closed surfaces, such as
    // the top of a torus. Spatial cuts break those rings and limit the length
    // of a boundary whose neighboring corners must stay distinct in f32.
    let mut extra = Vec::new();
    for side in [1, 2, 4] {
        extra = automatic_seams(positions, triangles, &normals, seams, side);
        let cut = UvCutTopology::from_seams(triangles, &extra).ok_or(UnwrapError::InvalidSurface)?;
        if let Ok(result) = flatten_and_pack(positions, &cut, marked_count, 0) {
            return Ok(result);
        }
    }

    let cut = UvCutTopology::complete(triangles, &extra).ok_or(UnwrapError::InvalidSurface)?;
    flatten_and_pack(positions, &cut, marked_count, 0)
}

fn automatic_seams(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    normals: &[DVec3],
    marked: &[[u32; 2]],
    side: u32,
) -> Vec<[u32; 2]> {
    let (lo, hi) = if side > 1 {
        triangles
            .iter()
            .flatten()
            .map(|&v| positions[v as usize].as_dvec3())
            .fold((DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY)), |(lo, hi), p| (lo.min(p), hi.max(p)))
    } else {
        (DVec3::ZERO, DVec3::ONE)
    };
    let extent = (hi - lo).max(DVec3::splat(f64::MIN_POSITIVE));
    let mut sides = HashMap::new();
    let mut cuts = marked.to_vec();
    for (&triangle, &normal) in triangles.iter().zip(normals) {
        let [a, b, c] = triangle;
        let abs = normal.abs();
        let axis = if abs.x >= abs.y && abs.x >= abs.z {
            0
        } else if abs.y >= abs.z {
            1
        } else {
            2
        };
        let direction = 2 * axis + usize::from(normal[axis] < 0.0);
        let cell = if side > 1 {
            let center = triangle.into_iter().map(|v| positions[v as usize].as_dvec3()).sum::<DVec3>() / 3.0;
            (((center - lo) / extent) * f64::from(side))
                .floor()
                .clamp(DVec3::ZERO, DVec3::splat(f64::from(side - 1)))
                .as_uvec3()
        } else {
            glam::UVec3::ZERO
        };
        let label = (direction, cell);
        for [a, b] in [[a, b], [b, c], [c, a]] {
            let edge = [a.min(b), a.max(b)];
            if let Some(other) = sides.insert(edge, label)
                && other != label
            {
                cuts.push(edge);
            }
        }
    }
    cuts
}

#[derive(Default)]
struct Chart {
    first_face: usize,
    closed_slit: bool,
    vertices: Vec<usize>,
    faces: Vec<[usize; 3]>,
}

struct FlatChart {
    vertices: Vec<usize>,
    coordinates: Vec<DVec2>,
    size: DVec2,
}

/// Free-boundary methods for explicitly cut charts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UnwrapSolver {
    Conformal,
    AngleBased,
    MinimumStretch,
}

#[derive(Clone, Copy)]
struct Solve<'a> {
    method: UnwrapSolver,
    seed: Option<&'a [DVec2]>,
}

pub(crate) fn solve_charts(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    seams: &[[u32; 2]],
    solver: UnwrapSolver,
    seed: Option<&[[Vec2; 3]]>,
) -> Result<Unwrapped, UnwrapError> {
    let cut = UvCutTopology::from_seams(triangles, seams).ok_or(UnwrapError::InvalidSurface)?;
    let vertices = seed.map(|seed| {
        let mut uv = vec![DVec2::ZERO; cut.source_vertices.len()];
        for (face, t) in cut.triangles.iter().zip(seed) {
            for (&i, p) in face.iter().zip(t) {
                uv[i] = p.as_dvec2();
            }
        }
        uv
    });
    let solve = Solve { method: solver, seed: vertices.as_deref() };
    let flat = flatten_charts(positions, &cut, 48_000_000, Some(solve))
        .map(|(_, chart)| chart)
        .collect::<Option<Vec<_>>>()
        .ok_or(UnwrapError::FlatteningFailed)?;
    pack_cut(flat, &cut, seams.len())
}

fn flatten_and_pack(
    positions: &[Vec3],
    cut: &UvCutTopology,
    marked_count: usize,
    solve_budget: usize,
) -> Result<Unwrapped, UnwrapError> {
    // A single-edge slit can keep both endpoints joined through their fans.
    // Complete the cuts in that case so it really becomes a UV border.
    if cut.seams.iter().any(|&[a, b]| a == b) {
        return Err(UnwrapError::FlatteningFailed);
    }
    let flat = flatten_charts(positions, cut, solve_budget, None)
        .map(|(_, chart)| chart)
        .collect::<Option<Vec<_>>>()
        .ok_or(UnwrapError::FlatteningFailed)?;
    pack_cut(flat, cut, marked_count)
}

/// Return a representative source face for each chart that fails the
/// direct solve. Do not try automatic cuts, pins or packing during preview.
pub(crate) fn failed_charts(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    seams: &[[u32; 2]],
) -> Result<Vec<usize>, UnwrapError> {
    if triangles.iter().flatten().any(|&i| positions.get(i as usize).is_none_or(|p| !p.is_finite())) {
        return Err(UnwrapError::InvalidSurface);
    }
    let cut = UvCutTopology::from_seams(triangles, seams).ok_or(UnwrapError::InvalidSurface)?;
    Ok(flatten_charts(positions, &cut, 48_000_000, None)
        .filter_map(|(face, chart)| chart.is_none().then_some(face))
        .collect())
}

// Normal unwrap stops at the first failure. The seam preview visits every
// chart with the same shared solve budget, dropping each result immediately.
fn flatten_charts(
    positions: &[Vec3],
    cut: &UvCutTopology,
    mut solve_budget: usize,
    solver: Option<Solve<'_>>,
) -> impl Iterator<Item = (usize, Option<FlatChart>)> {
    let count = cut.source_vertices.len();
    let mut neighbors = vec![Vec::new(); count];
    for &[a, b, c] in &cut.triangles {
        for (a, b) in [(a, b), (b, c), (c, a)] {
            neighbors[a].push(b);
            neighbors[b].push(a);
        }
    }

    let mut chart_of = vec![usize::MAX; count];
    let mut local = vec![0; count];
    let mut charts: Vec<Chart> = Vec::new();
    for start in 0..count {
        if chart_of[start] != usize::MAX {
            continue;
        }
        let id = charts.len();
        let mut chart = Chart { vertices: vec![start], ..Default::default() };
        chart_of[start] = id;
        let mut at = 0;
        while at < chart.vertices.len() {
            let v = chart.vertices[at];
            local[v] = at;
            at += 1;
            for &n in &neighbors[v] {
                if chart_of[n] == usize::MAX {
                    chart_of[n] = id;
                    chart.vertices.push(n);
                }
            }
        }
        charts.push(chart);
    }
    for (i, &face) in cut.triangles.iter().enumerate() {
        let chart = &mut charts[chart_of[face[0]]];
        if chart.faces.is_empty() {
            chart.first_face = i;
        }
        chart.faces.push(face.map(|v| local[v]));
    }
    for &[a, b] in &cut.seams {
        if a == b {
            charts[chart_of[a[0]]].closed_slit = true;
        }
    }

    charts.into_iter().map(move |chart| {
        let face = chart.first_face;
        if chart.closed_slit {
            return (face, None);
        }
        let vertices: Vec<_> =
            chart.vertices.iter().map(|&v| positions[cut.source_vertices[v] as usize].as_dvec3()).collect();
        let rows: Vec<_> = chart
            .vertices
            .iter()
            .map(|&v| {
                let mut row: Vec<_> = neighbors[v].iter().map(|&i| local[i]).collect();
                row.sort_unstable();
                row.dedup();
                row
            })
            .collect();
        (face, flatten_chart(chart, &vertices, &rows, &mut solve_budget, solver))
    })
}

fn pack_cut(mut flat: Vec<FlatChart>, cut: &UvCutTopology, marked_count: usize) -> Result<Unwrapped, UnwrapError> {
    let packed = pack::pack(&mut flat, cut.source_vertices.len(), &cut.triangles).ok_or(UnwrapError::PackingFailed)?;
    let corners: Vec<_> = cut.triangles.iter().map(|t| t.map(|v| packed[v])).collect();
    let cut_edges = cut.seams.iter().map(|&[side, _]| side.map(|v| cut.source_vertices[v])).collect();
    Ok(Unwrapped { corners, automatic_cuts: cut.seams.len().saturating_sub(marked_count), cut_edges })
}

fn disk_border(faces: &[[usize; 3]], vertex_count: usize) -> Option<Vec<usize>> {
    chart_border(faces, vertex_count, false)
}

/// Recover oriented boundaries of a connected, genus-zero chart. The
/// conformal solve can leave an open boundary around an eye or mouth.
fn chart_border(faces: &[[usize; 3]], vertex_count: usize, allow_holes: bool) -> Option<Vec<usize>> {
    let (border, loops) = chart_boundaries(faces, vertex_count)?;
    (allow_holes || loops.len() == 1).then_some(border)
}

fn chart_boundaries(faces: &[[usize; 3]], vertex_count: usize) -> Option<(Vec<usize>, Vec<std::ops::Range<usize>>)> {
    let mut edges = HashMap::new();
    for &[a, b, c] in faces {
        for [a, b] in [[a, b], [b, c], [c, a]] {
            match edges.entry([a.min(b), a.max(b)]) {
                Entry::Vacant(e) => {
                    e.insert(Some([a, b]));
                }
                Entry::Occupied(mut e) => {
                    if e.get_mut().take()? != [b, a] {
                        return None;
                    }
                }
            }
        }
    }
    let edge_count = edges.len();
    let mut next = vec![None; vertex_count];
    let mut boundary_count = 0;
    for [a, b] in edges.into_values().flatten() {
        if next[a].replace(b).is_some() {
            return None;
        }
        boundary_count += 1;
    }
    let mut border = Vec::with_capacity(boundary_count);
    let mut loops = Vec::new();
    for start in 0..next.len() {
        if next[start].is_none() {
            continue;
        }
        let offset = border.len();
        let mut v = start;
        loop {
            border.push(v);
            v = next[v].take()?;
            if v == start {
                break;
            }
        }
        if border.len() - offset < 3 {
            return None;
        }
        loops.push(offset..border.len());
    }
    (!loops.is_empty() && vertex_count + faces.len() + loops.len() == edge_count + 2).then_some((border, loops))
}

// Backtrack a free-boundary update before a narrow opening closes or a
// face shrinks enough to be lost when the packed chart is rounded to f32.
fn safe_step(faces: &[[usize; 3]], start: &[DVec2], end: &[DVec2]) -> Option<Vec<DVec2>> {
    let mut alpha = 1.;
    (0..14).find_map(|_| {
        let trial = start.iter().zip(end).map(|(&a, &b)| a.lerp(b, alpha)).collect::<Vec<_>>();
        alpha *= 0.5;
        let mut tris = Vec::with_capacity(faces.len());
        for face in faces {
            let [a, b, c] = face.map(|i| start[i]);
            let [u, v, w] = face.map(|i| trial[i].as_vec2());
            if f64::from((v - u).perp_dot(w - u)) <= 0.2 * (b - a).perp_dot(c - a) {
                return None;
            }
            tris.push([u, v, w]);
        }
        let (overlap, complete) = check_overlaps(&tris);
        (complete && overlap.is_empty()).then_some(trial)
    })
}

fn flatten_chart(
    chart: Chart,
    points: &[DVec3],
    rows: &[Vec<usize>],
    solve_budget: &mut usize,
    solver: Option<Solve<'_>>,
) -> Option<FlatChart> {
    let uv = if let Some(solve) = solver {
        let seed = solve.seed.map(|uv| chart.vertices.iter().map(|&v| uv[v]).collect::<Vec<_>>());
        // A projected seed can carry several boundary loops or a split
        // vertex fan. Use the existing embedding to choose free anchors.
        let border =
            if seed.is_some() { (0..points.len()).collect() } else { disk_border(&chart.faces, points.len())? };
        let initial = seed.or_else(|| harmonic_chart(points, rows, &border))?;
        let (start, end) = conformal::flatten(points, &chart.faces, &border, &initial, solve_budget)?;
        if *solve_budget == 0 {
            return None;
        }
        let fit = if solve.seed.is_some() { safe_step(&chart.faces, &start, &end)? } else { end };
        if solve.method == UnwrapSolver::AngleBased {
            let optimized = angles::minimize(points, &chart.faces, fit.clone(), solve_budget)?;
            safe_step(&chart.faces, &fit, &optimized)?
        } else if solve.method == UnwrapSolver::MinimumStretch {
            let optimized = crate::uv_edit::minimize_chart(points, &chart.faces, &fit)?;
            safe_step(&chart.faces, &fit, &optimized)?
        } else {
            fit
        }
    } else {
        let border = disk_border(&chart.faces, points.len())?;
        planar_chart(points, &chart.faces, &border).or_else(|| {
            let initial = harmonic_chart(points, rows, &border)?;
            // A fixed circular border can compress the ends of a long strip.
            // Retain the disk if freeing its boundary would fold or overlap it.
            if *solve_budget > 0
                && let Some((_, solved)) = conformal::flatten(points, &chart.faces, &border, &initial, solve_budget)
                && projected::curved::valid_chart(points, &chart.faces, &solved)
            {
                return Some(solved);
            }
            Some(initial)
        })?
    };
    let mut surface_area = 0.0;
    let mut uv_area = 0.0;
    for &[a, b, c] in &chart.faces {
        let area = (uv[b] - uv[a]).perp_dot(uv[c] - uv[a]);
        if !area.is_finite() || area <= 0.0 {
            return None;
        }
        uv_area += area;
        surface_area += (points[b] - points[a]).cross(points[c] - points[a]).length();
    }
    flat_chart(chart.vertices, uv, (surface_area / uv_area).sqrt())
}

fn flat_chart(vertices: Vec<usize>, mut uv: Vec<DVec2>, scale: f64) -> Option<FlatChart> {
    // Align elongated shells before packing. Retain the current orientation
    // when the principal direction would leave a larger rectangle.
    let (min, max) = bounds(&uv);
    let size = max - min;
    let center = uv.iter().copied().sum::<DVec2>() / uv.len() as f64;
    let covariance = uv
        .iter()
        .map(|&point| {
            let DVec2 { x, y } = point - center;
            DVec2::new(x * x - y * y, 2.0 * x * y)
        })
        .sum::<DVec2>();
    if covariance.is_finite() && covariance != DVec2::ZERO {
        let axis = DVec2::from_angle(0.5 * covariance.y.atan2(covariance.x));
        let rotate = |point: DVec2| DVec2::new(axis.dot(point - center), axis.perp_dot(point - center));
        let (lo, hi) = uv
            .iter()
            .copied()
            .map(rotate)
            .fold((DVec2::splat(f64::INFINITY), DVec2::splat(f64::NEG_INFINITY)), |(lo, hi), point| {
                (lo.min(point), hi.max(point))
            });
        let rotated = hi - lo;
        if rotated.x * rotated.y < 0.98 * size.x * size.y {
            uv.iter_mut().for_each(|point| *point = rotate(*point));
        }
    }
    let (min, max) = bounds(&uv);
    if (max - min).y > (max - min).x {
        for p in &mut uv {
            *p = DVec2::new(-p.y, p.x);
        }
    }
    let (min, max) = bounds(&uv);
    for p in &mut uv {
        *p = (*p - min) * scale;
    }
    let size = (max - min) * scale;
    (size.is_finite() && size.min_element() > 0.0).then_some(FlatChart { vertices, coordinates: uv, size })
}

fn bounds(points: &[DVec2]) -> (DVec2, DVec2) {
    points
        .iter()
        .copied()
        .fold((DVec2::splat(f64::INFINITY), DVec2::splat(f64::NEG_INFINITY)), |(lo, hi), p| (lo.min(p), hi.max(p)))
}

// Preserve proportions for planar charts with a simple convex border.
// Positive face areas and one turn around a convex boundary rule out overlaps.
fn planar_chart(points: &[DVec3], faces: &[[usize; 3]], border: &[usize]) -> Option<Vec<DVec2>> {
    let [a, b, c] = *faces.first()?;
    let x = (points[b] - points[a]).normalize();
    let normal = x.cross(points[c] - points[a]).normalize();
    let y = normal.cross(x);
    let delta: Vec<_> = points.iter().map(|&p| p - points[a]).collect();
    let size = delta.iter().map(|p| p.length()).fold(0.0, f64::max);
    if delta.iter().any(|p| p.dot(normal).abs() > 1e-9 * size) {
        return None;
    }
    let uv: Vec<_> = delta.iter().map(|p| DVec2::new(p.dot(x), p.dot(y))).collect();
    let mut turn = 0.0;
    for i in 0..border.len() {
        let a = uv[border[i]];
        let b = uv[border[(i + 1) % border.len()]];
        let c = uv[border[(i + 2) % border.len()]];
        let u = b - a;
        let v = c - b;
        let angle = u.perp_dot(v).atan2(u.dot(v));
        if angle < -1e-9 {
            return None;
        }
        turn += angle;
    }
    ((turn - std::f64::consts::TAU).abs() <= 1e-6
        && faces.iter().all(|&[a, b, c]| (uv[b] - uv[a]).perp_dot(uv[c] - uv[a]) > 0.0))
    .then_some(uv)
}

// Place the boundary on a circle by arc length and solve a positive-weight
// discrete harmonic map (Tutte, 1963). A convex boundary prevents foldovers.
fn harmonic_chart(points: &[DVec3], rows: &[Vec<usize>], border: &[usize]) -> Option<Vec<DVec2>> {
    let lengths: Vec<_> =
        (0..border.len()).map(|i| points[border[i]].distance(points[border[(i + 1) % border.len()]])).collect();
    let perimeter: f64 = lengths.iter().sum();
    let mut uv = vec![DVec2::ZERO; points.len()];
    let mut fixed = vec![false; points.len()];
    let mut arc = 0.0;
    for (&v, length) in border.iter().zip(lengths) {
        fixed[v] = true;
        uv[v] = DVec2::from_angle(std::f64::consts::TAU * arc / perimeter);
        arc += length;
    }
    solve_harmonic(rows, &fixed, uv)
}

/// Interpolate fixed values over each connected graph with a Dirichlet boundary.
/// The input values at free vertices must be zero.
pub(crate) fn solve_harmonic(rows: &[Vec<usize>], fixed: &[bool], mut values: Vec<DVec2>) -> Option<Vec<DVec2>> {
    let free: Vec<_> = (0..values.len()).filter(|&i| !fixed[i]).collect();
    let mut residual = vec![DVec2::ZERO; values.len()];
    let mut direction = residual.clone();
    let mut product = residual.clone();
    for &i in &free {
        residual[i] = rows[i].iter().filter(|&&j| fixed[j]).map(|&j| values[j]).sum();
        direction[i] = residual[i] / rows[i].len() as f64;
    }
    let mut rr: f64 = free.iter().map(|&i| residual[i].dot(direction[i])).sum();
    let tolerance = rr * 1e-20 + 1e-26;
    // Jacobi-preconditioned conjugate gradients on the free vertices.
    for _ in 0..768 {
        if rr <= tolerance {
            return Some(values);
        }
        for &i in &free {
            product[i] = direction[i] * rows[i].len() as f64 - rows[i].iter().map(|&j| direction[j]).sum::<DVec2>();
        }
        let denom: f64 = free.iter().map(|&i| direction[i].dot(product[i])).sum();
        let alpha = rr / denom;
        if !alpha.is_finite() || denom <= 0.0 {
            return None;
        }
        for &i in &free {
            values[i] += alpha * direction[i];
            residual[i] -= alpha * product[i];
        }
        let next: f64 = free.iter().map(|&i| residual[i].length_squared() / rows[i].len() as f64).sum();
        let beta = next / rr;
        for &i in &free {
            direction[i] = residual[i] / rows[i].len() as f64 + beta * direction[i];
        }
        rr = next;
    }
    (rr <= tolerance).then_some(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn planar_quad_stays_a_quad_and_marked_edge_separates_its_charts() {
        let positions = [Vec3::ZERO, Vec3::X * 2.0, Vec3::new(2.0, 1.0, 0.0), Vec3::Y];
        let faces = [[0, 1, 2], [0, 2, 3]];
        let joined = unwrap_and_pack(&positions, &faces, &[]).unwrap();
        let [a, b] = joined.corners.as_slice() else { panic!("two faces") };
        assert_eq!(joined.automatic_cuts, 0);
        assert_eq!(a[0], b[0]);
        assert_eq!(a[2], b[1]);
        assert!((a[0].distance(a[1]) / a[1].distance(a[2]) - 2.0).abs() < 1e-6);
        let split = unwrap_and_pack(&positions, &faces, &[[0, 2]]).unwrap();
        let [a, b] = split.corners.as_slice() else { panic!("two faces") };
        let bounds = |f: &[Vec2; 3]| f.iter().fold((Vec2::ONE, Vec2::ZERO), |(lo, hi), &p| (lo.min(p), hi.max(p)));
        let (lo_a, hi_a) = bounds(a);
        let (lo_b, hi_b) = bounds(b);
        assert!(hi_a.x < lo_b.x || hi_b.x < lo_a.x || hi_a.y < lo_b.y || hi_b.y < lo_a.y);
        assert_eq!(split.automatic_cuts, 0);
        assert_eq!(split.cut_edges, [[0, 2]]);
    }

    #[test]
    fn focused_region_can_split_a_stretched_capped_tube_but_keeps_a_flat_disk() {
        // The narrow open rim forces the wider capped end into the center.
        let profile = [(0.5, 0.), (1., 0.5), (1., 1.)];
        let mesh = oxy_mesh::primitives::lathe(&profile, 8, false, true);
        let (p, t) = (&mesh.positions, &mesh.triangles);
        let single = unwrap_group_charts(p, t, &[], ExtraCuts::Forbid).unwrap();
        let region = unwrap_region_charts(p, t, &[], ExtraCuts::Allow, &[]).unwrap();
        let strict = unwrap_region_charts(p, t, &[], ExtraCuts::Forbid, &[]).unwrap();
        assert_eq!(strict.corners, single.corners);
        assert_eq!(strict.automatic_cuts, 0);
        assert_eq!(single.automatic_cuts, 0);
        assert!(region.automatic_cuts > 0);
        assert!(stretch_count(p, t, &region.corners) < stretch_count(p, t, &single.corners));
        assert_eq!(check_overlaps(&region.corners), (vec![], true));

        let plane = oxy_mesh::primitives::plane(4, 2.);
        assert_eq!(
            unwrap_region_charts(&plane.positions, &plane.triangles, &[], ExtraCuts::Allow, &[])
                .unwrap()
                .automatic_cuts,
            0
        );
    }

    #[test]
    fn curved_disk_flattens_without_adding_cuts() {
        let points = [Vec3::ZERO, Vec3::X, Vec3::X + Vec3::Y, Vec3::Y, Vec3::new(0.5, 0.5, 0.6)];
        let out = unwrap_and_pack(&points, &[[0, 1, 4], [1, 2, 4], [2, 3, 4], [3, 0, 4]], &[]).unwrap();
        assert_eq!(out.automatic_cuts, 0);
        assert!(out.corners.iter().all(|f| f[2] == out.corners[0][2]));
    }

    #[test]
    fn automatic_cuts_open_a_closed_box_and_keep_a_marked_cut() {
        let mesh = oxy_mesh::primitives::cube(1, 1.0);
        let [a, b, _] = mesh.triangles[0];
        let edge = [a.min(b), a.max(b)];
        let out = unwrap_and_pack(&mesh.positions, &mesh.triangles, &[edge]).unwrap();
        assert!(out.automatic_cuts > 0);
        assert_eq!(out.cut_edges.len(), 1 + out.automatic_cuts);
        assert!(out.cut_edges.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(out.cut_edges.contains(&edge));
        let review = review_layout(&mesh.positions, &mesh.triangles, &out.corners);
        assert!(review.overlap_complete);
        assert!(review.overlapping.is_empty());
        let mut sides =
            mesh.triangles.iter().zip(&out.corners).filter(|(face, _)| face.contains(&a) && face.contains(&b));
        let endpoints =
            |(face, uv): (&[u32; 3], &[Vec2; 3])| edge.map(|v| uv[face.iter().position(|&i| i == v).unwrap()]);
        assert_ne!(endpoints(sides.next().unwrap()), endpoints(sides.next().unwrap()));
        assert!(out.corners.iter().flatten().all(|uv| uv.min_element() > 0.0 && uv.max_element() < 1.0));
    }
    #[test]
    fn projected_charts_open_a_curved_torus_and_keep_the_marked_seam() {
        let mesh = oxy_mesh::primitives::torus(64, 28, 0.75, 0.3);
        let [a, b, _] = mesh.triangles[0];
        let seam = [a.min(b), a.max(b)];
        let out = unwrap_and_pack(&mesh.positions, &mesh.triangles, &[seam]).unwrap();
        assert!(out.cut_edges.contains(&seam));
        assert!(out.automatic_cuts > 0 && out.automatic_cuts < mesh.triangle_count() / 4);
        let review = review_layout(&mesh.positions, &mesh.triangles, &out.corners);
        assert!(review.stretched.len() * 20 <= mesh.triangle_count(), "only local stretch may increase");
        assert!(review.overlap_complete && review.overlapping.is_empty());
    }

    #[test]
    fn curved_charts_join_around_an_opening_and_keep_marked_cuts() {
        let columns = 16_u32;
        let rows = 6_u32;
        let vertex = |x, y| y * (columns + 1) + x;
        let mut positions = Vec::new();
        let mut triangles = Vec::new();
        for y in 0..=rows {
            for x in 0..=columns {
                let (s, c) = (x as f32 * 3.6 / columns as f32).sin_cos();
                positions.push(Vec3::new(s, y as f32 * 0.2, c));
            }
        }
        for y in 0..rows {
            for x in 0..columns {
                if (9..11).contains(&x) && (2..4).contains(&y) {
                    continue;
                }
                let a = vertex(x, y);
                let b = vertex(x + 1, y);
                let c = vertex(x + 1, y + 1);
                let d = vertex(x, y + 1);
                triangles.extend([[a, b, c], [a, c, d]]);
            }
        }
        let marked: Vec<_> = (0..rows).map(|y| [vertex(5, y), vertex(5, y + 1)]).collect();
        for seams in [&[][..], &marked] {
            let result = unwrap_and_pack(&positions, &triangles, seams).unwrap();
            assert_eq!(result.cut_edges, seams);
            assert_eq!(result.automatic_cuts, 0);
            let review = review_layout(&positions, &triangles, &result.corners);
            assert!(review.overlap_complete && review.overlapping.is_empty());
            assert!(review.stretched.is_empty());
        }
    }

    #[test]
    fn dense_torus_packs_without_collapsed_corners() {
        let mesh = oxy_mesh::primitives::torus(256, 96, 0.75, 0.3);
        let out = unwrap_and_pack(&mesh.positions, &mesh.triangles, &[]).unwrap();
        assert_eq!(out.corners.len(), mesh.triangle_count());
        assert!(out.automatic_cuts > 0);
        assert!(out.corners.iter().all(|&[a, b, c]| (b - a).perp_dot(c - a) > 0.0));
    }

    #[test]
    fn existing_seam_keeps_a_large_curved_shell_together() {
        let (columns, rows) = (96_u32, 36_u32);
        let vertex = |x, y| y * columns + x % columns;
        let mut positions = Vec::new();
        let mut triangles = Vec::new();
        let mut existing = Vec::new();
        for y in 0..=rows {
            for x in 0..columns {
                let angle = x as f32 * std::f32::consts::TAU / columns as f32;
                positions.push(Vec3::new(angle.sin(), y as f32 / rows as f32, angle.cos()));
            }
        }
        for y in 0..rows {
            for x in 0..columns {
                let quad = [[x, y], [x + 1, y], [x + 1, y + 1], [x, y + 1]];
                for face in [[0, 1, 2], [0, 2, 3]] {
                    triangles.push(face.map(|i| vertex(quad[i][0], quad[i][1])));
                    // A mirrored map still gives valid seam hints.
                    existing.push(face.map(|i| Vec2::new(-(quad[i][0] as f32), quad[i][1] as f32)));
                }
            }
        }
        let result = unwrap_and_pack_with_seam_hints(&positions, &triangles, &[], &existing).unwrap();
        let seam: Vec<_> = (0..rows).map(|y| [vertex(0, y), vertex(0, y + 1)]).collect();
        assert_eq!(result.cut_edges, seam);
        assert!(result.corners.iter().all(|&[a, b, c]| (b - a).perp_dot(c - a) > 0.0));
        let review = review_layout(&positions, &triangles, &result.corners);
        assert!(review.overlap_complete && review.overlapping.is_empty());
        assert!(review.stretched.is_empty());
    }
}
