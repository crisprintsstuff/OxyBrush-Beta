//! Subdivide a coarse quad flow and fit it to the source with orientation checks.

use super::{
    AutoRetopoError, AutoRetopoMethod, AutoRetopoOptions, AutoRetopoResult, closed_islands, covers_source_bounds,
    covers_source_samples,
    locked_loop::{Guide, GuidePoint},
    preview,
    refined_creases::{CreaseRow, Creases},
    refined_guides, solve, source_topology_error,
};
use glam::Vec3;
use oxy_mesh::{Mesh, catmull_clark, polyedit, retopo::Cage};
use rayon::prelude::*;

const MIN_ORIENTED_AREA: f32 = 0.05;

struct ProjectedCage {
    mesh: Mesh,
    reference: Option<Vec<Vec3>>,
    coarse_spacing: f32,
    locked: Vec<u32>,
}

/// Build a lower-density cage for each closed island, then refine and fit it.
/// One pass gives four times the coarse quad count. Two passes give sixteen.
pub fn remesh(source: &Mesh, options: AutoRetopoOptions, passes: u8) -> Result<AutoRetopoResult, AutoRetopoError> {
    remesh_inner(source, options, passes, None)
}

/// Try carrying a single open guide through the subdivision of a locally
/// rebuilt coarse strip. Return the ordinary refinement if the strip cannot
/// connect the whole guide or would lose crease or flow coverage.
pub fn remesh_with_open_row(
    source: &Mesh,
    options: AutoRetopoOptions,
    passes: u8,
    path: &[GuidePoint],
) -> Result<(AutoRetopoResult, Option<Vec<u32>>), AutoRetopoError> {
    if !options.snap_to_surface || !super::locked_loop::open::can_lock(path) {
        return remesh(source, options, passes).map(|output| (output, None));
    }
    let locations = std::cell::RefCell::new(Vec::new());
    let candidate = remesh_inner(source, options.clone(), passes, Some((path, &locations)))?;
    let locations = locations.into_inner();
    if locations.is_empty() {
        return Ok((candidate, None));
    }

    let locate = |p: Vec3| p.to_array().map(f32::to_bits);
    let by_position: std::collections::HashMap<_, _> =
        candidate.mesh.positions.iter().enumerate().map(|(i, &p)| (locate(p), i as u32)).collect();
    let row: Option<Vec<_>> = locations.iter().map(|&p| by_position.get(&locate(p)).copied()).collect();
    let spacing = (source.surface_area() / options.target_faces.max(4) as f32).sqrt();
    let trace = surface_guides(source, &[path.iter().map(|p| p.position).collect()], options.target_faces);
    let full_row = row.as_ref().is_some_and(|row| {
        row.windows(2).all(|edge| candidate.mesh.polygon_neighbors(edge[0]).contains(&edge[1]))
            && super::locked_loop::open::connected_percent(&candidate.mesh, &trace[0], spacing) == Some(100)
    });
    let baseline = remesh(source, options.clone(), passes)?;
    if full_row {
        let guides = surface_guides(source, &guide_paths(&options, spacing), options.target_faces);
        let before = preview::measure_with_continuity(source, &baseline.mesh, &guides, &options);
        let after = preview::measure_with_continuity(source, &candidate.mesh, &guides, &options);
        if keeps_guide_and_crease_coverage(&before, &after) {
            return Ok((candidate, row));
        }
    }
    Ok((baseline, None))
}

type LockRequest<'a> = (&'a [GuidePoint], &'a std::cell::RefCell<Vec<Vec3>>);

fn remesh_inner(
    source: &Mesh,
    mut options: AutoRetopoOptions,
    passes: u8,
    lock: Option<LockRequest<'_>>,
) -> Result<AutoRetopoResult, AutoRetopoError> {
    if source.triangle_count() == 0 {
        return Err(AutoRetopoError::Empty);
    }
    if !crate::check_watertight(source) {
        return Err(source_topology_error(source).unwrap_or(AutoRetopoError::UnsafeRefinedProjection));
    }
    let multiplier = match passes {
        1 => 4,
        2 => 16,
        _ => return Err(AutoRetopoError::UnsafeRefinedProjection),
    };
    options.pure_quad = true;
    options.target_faces = options.target_faces.div_ceil(multiplier);
    options.prefer_source_mesh &= source.triangle_count() <= options.target_faces as usize * 8;
    let rebuild = |shell: &Mesh, options: AutoRetopoOptions| {
        if let Some((path, locations)) = lock
            && locations.borrow().is_empty()
            && let Some((result, row)) = refine_strip(shell, &options, passes, path)
        {
            *locations.borrow_mut() = row;
            return Ok(result);
        }
        refine(shell, options, passes)
    };
    let mut result = if source.island_ids().contains(&1) {
        closed_islands::remesh_with(source, options, rebuild).map_err(|error| match error {
            AutoRetopoError::IslandBudget { islands, minimum } => {
                AutoRetopoError::IslandBudget { islands, minimum: minimum.saturating_mul(multiplier) }
            }
            other => other,
        })?
    } else {
        rebuild(source, options)?
    };
    result.method = AutoRetopoMethod::RefinedFlow;
    Ok(result)
}

fn refine_strip(
    source: &Mesh,
    options: &AutoRetopoOptions,
    passes: u8,
    path: &[GuidePoint],
) -> Option<(AutoRetopoResult, Vec<Vec3>)> {
    let coarse_spacing = (source.surface_area() / options.target_faces.max(4) as f32).sqrt();
    let reach = 0.3 * coarse_spacing;
    let surfaces = [source];
    let source_projector = crate::SurfaceProjector::new(&surfaces);
    if path.iter().any(|p| {
        source.bounds().distance_sq(p.position) > reach.powi(2)
            || source_projector.closest_point(p.position).is_none_or(|q| q.distance_squared(p.position) > reach.powi(2))
    }) {
        return None;
    }
    let coarse_opts = AutoRetopoOptions { transfer_attributes: false, ..options.clone() };
    let base = solve(source, coarse_opts.clone(), true).ok()?;
    let dense_target = options.target_faces.saturating_mul(1 << (2 * passes));
    // Use one arc-length trace for the coarse row and its descendants.
    let trace = super::locked_loop::open::trace(source, path, dense_target);
    let (coarse, row) = super::guide_grid::fit_centered(source, &base.mesh, &trace, &coarse_opts)?;
    let guide = Guide::from_points(&trace, false);
    let spacing = (source.surface_area() / coarse.quad_count().max(1) as f32).sqrt();
    let mut cage = polyedit::cage_from_mesh(&coarse);
    let creases = Creases::new(source, spacing * 0.6, options.sharp_angle_deg);
    let features = creases.as_ref().map(|creases| (creases, creases.match_rows(&mut cage)));
    let mut projected = project_cage(source, cage, passes, options, spacing, features, Some((&row, &guide)))?;
    if let Some(reference) = projected.reference.take() {
        recover_dense_creases(source, options, &mut projected, &reference, dense_target);
        even_dense_spacing(source, options, &mut projected, &reference, dense_target);
    }
    let audit = oxy_mesh::topo::inspect_import(&projected.mesh);
    if audit.has_findings() {
        return None;
    }
    let positions = projected.locked.iter().map(|&v| projected.mesh.positions[v as usize]).collect();
    if options.transfer_attributes {
        crate::transfer_attributes(&[source], &mut projected.mesh);
    }
    Some((
        AutoRetopoResult {
            mesh: projected.mesh,
            method: AutoRetopoMethod::RefinedFlow,
            shared_grid_islands: base.shared_grid_islands,
        },
        positions,
    ))
}

/// Densify curved guide spans for measuring the edge fit against the source.
pub fn surface_guides(source: &Mesh, guides: &[Vec<Vec3>], target_faces: u32) -> Vec<Vec<Vec3>> {
    let spacing = (source.surface_area() / target_faces.max(4) as f32).sqrt();
    if guides.iter().all(|path| path.len() < 2) {
        return guides.to_vec();
    }
    let Some(trace) = refined_guides::SurfaceGuides::new(source, spacing) else { return guides.to_vec() };
    guides
        .iter()
        .map(|path| {
            let mut points = Vec::new();
            points.extend(path.first());
            for pair in path.windows(2) {
                let [a, b] = [pair[0], pair[1]];
                if let Some(segment) = trace.trace([a, b]) {
                    points.extend(segment.into_iter().skip(1));
                } else {
                    points.push(b);
                }
            }
            points
        })
        .collect()
}

fn refine(source: &Mesh, mut options: AutoRetopoOptions, passes: u8) -> Result<AutoRetopoResult, AutoRetopoError> {
    let transfer_attributes = std::mem::replace(&mut options.transfer_attributes, false);
    let candidate = refine_candidate(source, &options, passes);
    let mut result = if options.shared_chart_grid
        && !candidate.as_ref().is_ok_and(|result| result.shared_grid_islands == 0)
    {
        let regular = AutoRetopoOptions { shared_chart_grid: false, ..options.clone() };
        match (candidate, refine_candidate(source, &regular, passes)) {
            (Ok(grid), Ok(base)) if shared_grid_preserves_quality(source, &base.mesh, &grid.mesh, &options, passes) => {
                grid
            }
            (_, Ok(base)) => base,
            (candidate, Err(_)) => candidate?,
        }
    } else {
        candidate?
    };
    if transfer_attributes {
        crate::transfer_attributes(&[source], &mut result.mesh);
    }
    Ok(result)
}

fn shared_grid_preserves_quality(
    source: &Mesh,
    baseline: &Mesh,
    candidate: &Mesh,
    options: &AutoRetopoOptions,
    passes: u8,
) -> bool {
    let dense_options =
        AutoRetopoOptions { target_faces: options.target_faces.saturating_mul(1 << (2 * passes)), ..options.clone() };
    let spacing = (source.surface_area() / dense_options.target_faces.max(4) as f32).sqrt();
    let paths = surface_guides(source, &guide_paths(options, spacing), dense_options.target_faces);
    let before = preview::measure_with_continuity(source, baseline, &paths, &dense_options);
    let after = preview::measure_with_continuity(source, candidate, &paths, &dense_options);
    keeps_guide_and_crease_coverage(&before, &after)
}

fn keeps_guide_and_crease_coverage(before: &preview::Quality, after: &preview::Quality) -> bool {
    let keeps = |old: &[Option<u8>], new: &[Option<u8>]| {
        old.len() == new.len() && old.iter().zip(new).all(|(old, new)| new >= old)
    };
    after.sharp_edges >= before.sharp_edges
        && keeps(&before.guides, &after.guides)
        && keeps(&before.connected_guides, &after.connected_guides)
}

fn refine_candidate(
    source: &Mesh,
    options: &AutoRetopoOptions,
    passes: u8,
) -> Result<AutoRetopoResult, AutoRetopoError> {
    let rounded = super::box_charts::extract_rounded(source, options)
        .and_then(|cage| refine_cage(source, options, passes, cage).ok());
    let rounded_grid = rounded.is_some();
    let refine_field = || {
        let result = solve(source, options.clone(), true)?;
        let projected = refine_cage(source, options, passes, result.mesh)?;
        Ok((projected, result.shared_grid_islands))
    };
    let (mut projected, shared_grid_islands) = if let Some(cage) = rounded {
        (cage, 0)
    } else if let Some(guides) = options
        .snap_to_surface
        .then(|| refined_guides::coarse_guides(source, &options.orientation_constraints, options.target_faces, passes))
        .flatten()
    {
        let guided_options = AutoRetopoOptions { orientation_constraints: guides, ..options.clone() };
        refine_traced_cage(source, options, guided_options, passes).or_else(|_| refine_field())?
    } else {
        refine_field()?
    };
    if !rounded_grid && let Some(reference) = projected.reference.take() {
        let dense_target = options.target_faces.saturating_mul(1 << (2 * passes));
        recover_dense_creases(source, options, &mut projected, &reference, dense_target);
        even_dense_spacing(source, options, &mut projected, &reference, dense_target);
    }
    Ok(AutoRetopoResult { mesh: projected.mesh, method: AutoRetopoMethod::RefinedFlow, shared_grid_islands })
}

fn refine_traced_cage(
    source: &Mesh,
    options: &AutoRetopoOptions,
    guided_options: AutoRetopoOptions,
    passes: u8,
) -> Result<(ProjectedCage, u32), AutoRetopoError> {
    let result = solve(source, guided_options.clone(), true)?;
    let coarse = result.mesh;
    let original = refine_cage(source, options, passes, coarse.clone());
    let spacing = (source.surface_area() / coarse.quad_count().max(1) as f32).sqrt();
    let angle = options.sharp_angle_deg;
    let rows = Creases::new(source, spacing * 0.6, angle)
        .map_or_else(Vec::new, |creases| creases.match_rows(&mut polyedit::cage_from_mesh(&coarse)));
    let fixed = fixed_vertices(&coarse, &rows, angle);
    let anchors = fixed.iter().enumerate().filter_map(|(i, &fixed)| fixed.then_some(i as u32));
    let Some(targets) = super::guide_pairs::align_cage(&coarse, &guided_options, spacing, anchors) else {
        return original.map(|cage| (cage, result.shared_grid_islands));
    };
    let sources = [source];
    let projector = crate::SurfaceProjector::new(&sources);
    let dense_options =
        AutoRetopoOptions { target_faces: options.target_faces.saturating_mul(1 << (2 * passes)), ..options.clone() };
    let fine_spacing = spacing / (1 << passes) as f32;
    let paths = surface_guides(source, &guide_paths(options, fine_spacing), dense_options.target_faces);
    let reference =
        original.as_ref().ok().map(|projected| preview::measure(source, &projected.mesh, &paths, &dense_options));

    // Judge the coarse adjustment after subdivision. A stronger fit can
    // crowd dense rows even when it aligns the coarse cage.
    for strength in [0.65, 0.35] {
        let positions = targets
            .par_iter()
            .zip(&coarse.positions)
            .map(|(&target, &before)| {
                if target == before {
                    before
                } else {
                    projector.closest_point(before.lerp(target, strength)).unwrap_or(before)
                }
            })
            .collect();
        let mut adjusted = coarse.clone();
        if !fit_positions(&mut adjusted, positions) {
            continue;
        }
        if let Ok(candidate) = refine_cage(source, options, passes, adjusted)
            && reference.as_ref().is_none_or(|reference| {
                improves_strokes(reference, &preview::measure(source, &candidate.mesh, &paths, &dense_options))
            })
        {
            return Ok((candidate, result.shared_grid_islands));
        }
    }
    original.map(|cage| (cage, result.shared_grid_islands))
}

fn guide_paths(options: &AutoRetopoOptions, fine_spacing: f32) -> Vec<Vec<Vec3>> {
    options
        .orientation_constraints
        .chunk_by(|a, b| (a.position + a.direction).distance_squared(b.position) < (fine_spacing * 0.25).powi(2))
        .map(|stroke| {
            std::iter::once(stroke[0].position).chain(stroke.iter().map(|s| s.position + s.direction)).collect()
        })
        .collect()
}

fn improves_strokes(before: &preview::Quality, after: &preview::Quality) -> bool {
    let sum = |quality: &preview::Quality| quality.guides.iter().flatten().map(|&score| u32::from(score)).sum::<u32>();
    // Allow small changes to individual sampled strokes only when the total improves.
    after.sharp_edges >= before.sharp_edges
        && sum(after) > sum(before)
        && after
            .guides
            .iter()
            .zip(&before.guides)
            .all(|(&after, &before)| after.unwrap_or_default() + 2 >= before.unwrap_or_default())
}

fn refine_cage(
    source: &Mesh,
    options: &AutoRetopoOptions,
    passes: u8,
    mut coarse: Mesh,
) -> Result<ProjectedCage, AutoRetopoError> {
    let angle = options.sharp_angle_deg;
    let spacing = (source.surface_area() / coarse.quad_count().max(1) as f32).sqrt();
    let cage = polyedit::cage_from_mesh(&coarse);
    let fitted =
        if let Some(creases) = options.snap_to_surface.then(|| Creases::new(source, spacing * 0.6, angle)).flatten() {
            let mut feature_cage = cage.clone();
            let rows = creases.match_rows(&mut feature_cage);
            if rows.is_empty() {
                None
            } else {
                let mut targets = coarse.positions.clone();
                creases.align_targets(&coarse.positions, &rows, &mut targets);
                if fit_positions(&mut coarse, targets) {
                    feature_cage.positions.clone_from(&coarse.positions);
                }
                project_cage(source, feature_cage, passes, options, spacing, Some((&creases, rows)), None)
            }
        } else {
            None
        };

    // Retain the ordinary refinement if the matched rows fail projection or coverage checks.
    fitted
        .or_else(|| project_cage(source, cage, passes, options, spacing, None, None))
        .ok_or(AutoRetopoError::UnsafeRefinedProjection)
}

fn project_cage(
    source: &Mesh,
    mut cage: Cage,
    passes: u8,
    options: &AutoRetopoOptions,
    spacing: f32,
    features: Option<(&Creases<'_>, Vec<CreaseRow>)>,
    lock: Option<(&[u32], &Guide)>,
) -> Option<ProjectedCage> {
    let (creases, rows) = features.map_or((None, Vec::new()), |(creases, rows)| (Some(creases), rows));
    let mut tracks: Vec<_> = rows.into_iter().map(|(edge, crease)| (edge, Some(crease))).collect();
    if let Some((row, _)) = lock {
        tracks.extend(row.windows(2).map(|edge| ([edge[0], edge[1]], None)));
    }
    for _ in 0..passes {
        let mut next = catmull_clark::subdivide_with_edge_tracks(&cage, &mut tracks);
        next.positions[..cage.positions.len()].copy_from_slice(&cage.positions);
        cage = next;
    }
    let (mut output, order) = cage.build_mesh_with_order()?;
    let mut rows = Vec::new();
    let mut edges = Vec::new();
    for (edge, feature) in tracks {
        let edge = edge.map(|v| order[v as usize]);
        match feature {
            Some(crease) => rows.push((edge, crease)),
            None => edges.push(edge),
        }
    }
    let locked = if let Some((row, _)) = lock {
        ordered_track(&edges, order[row[0] as usize], order[*row.last()? as usize])?
    } else {
        Vec::new()
    };
    let reference = if options.snap_to_surface {
        let sources = [source];
        let projector = crate::SurfaceProjector::new(&sources);
        // Fit each cage against the source island that produced it.
        let mut targets: Vec<_> =
            output.positions.par_iter().map(|&p| projector.closest_point(p).unwrap_or(p)).collect();
        if let Some(creases) = creases {
            creases.align_targets(&output.positions, &rows, &mut targets);
        }
        let mut lock_positions = Vec::new();
        if let Some((_, guide)) = lock {
            let rays = oxy_mesh::raycast::RaycastIndex::new(source);
            for (i, &vertex) in locked.iter().enumerate() {
                let point = guide.at(guide.length * i as f32 / (locked.len() - 1) as f32);
                let hit = super::guide_grid::project(&rays, source, point.position, point.normal, spacing)?;
                targets[vertex as usize] = hit.position;
                lock_positions.push(hit.position);
            }
        }
        let reference = output.positions.clone();
        if !fit_positions(&mut output, targets)
            || locked.iter().zip(lock_positions).any(|(&v, target)| {
                output.positions[v as usize].distance_squared(target) > (0.05 * spacing / (1 << passes) as f32).powi(2)
            })
        {
            return None;
        }
        if !options.orientation_constraints.is_empty() {
            follow_dense_guides(source, &mut output, options, &projector, (&rows, &locked), &reference, spacing);
        }
        Some(reference)
    } else {
        None
    };
    (covers_source_bounds(source.bounds(), output.bounds(), spacing * 2.0)
        && covers_source_samples(source, &output, spacing * 2.0))
    .then_some(ProjectedCage { mesh: output, reference, coarse_spacing: spacing, locked })
}

fn ordered_track(edges: &[[u32; 2]], first: u32, last: u32) -> Option<Vec<u32>> {
    let mut adjacent: std::collections::HashMap<u32, Vec<u32>> = std::collections::HashMap::new();
    for &[a, b] in edges {
        adjacent.entry(a).or_default().push(b);
        adjacent.entry(b).or_default().push(a);
    }
    if adjacent.get(&first)?.len() != 1 || adjacent.get(&last)?.len() != 1 {
        return None;
    }
    let mut row = vec![first];
    let mut current = first;
    let mut previous = first;
    for _ in edges {
        let choices = adjacent.get(&current)?;
        if choices.len() > 2 {
            return None;
        }
        let &next = choices.iter().find(|&&v| v != previous)?;
        row.push(next);
        previous = current;
        current = next;
    }
    (current == last).then_some(row)
}

fn recover_dense_creases(
    source: &Mesh,
    options: &AutoRetopoOptions,
    projected: &mut ProjectedCage,
    reference: &[Vec3],
    dense_target: u32,
) {
    let spacing = (source.surface_area() / dense_target.max(4) as f32).sqrt();
    let angle = options.sharp_angle_deg;
    let Some(creases) = Creases::new(source, spacing, angle) else { return };
    let dense_options = AutoRetopoOptions { target_faces: dense_target, ..options.clone() };
    let mesh = &mut projected.mesh;
    let before = preview::measure(source, mesh, &[], &dense_options);
    if before.missed_sharp_edges.is_empty() {
        return;
    }
    let mut fixed = fixed_vertices(mesh, &[], angle);
    for &v in &projected.locked {
        fixed[v as usize] = true;
    }
    let Some(targets) = creases.recover_targets(mesh, &before.missed_sharp_edges, &fixed) else { return };
    let mut candidate = mesh.clone();
    let reach = projected.coarse_spacing * 2.0;
    if fit_positions_with_reference(&mut candidate, targets, Some(reference))
        && covers_source_bounds(source.bounds(), candidate.bounds(), reach)
        && covers_source_samples(source, &candidate, reach)
        && preview::measure(source, &candidate, &[], &dense_options).sharp_edges > before.sharp_edges
    {
        let guide_spacing = (source.surface_area() / mesh.quad_count().max(1) as f32).sqrt();
        let guides = dense_constraints(source, options, guide_spacing);
        if preview::guides_preserved(mesh, &candidate, &guides, guide_spacing) {
            *mesh = candidate;
        }
    }
}

fn even_dense_spacing(
    source: &Mesh,
    options: &AutoRetopoOptions,
    projected: &mut ProjectedCage,
    reference: &[Vec3],
    dense_target: u32,
) {
    let mesh = &mut projected.mesh;
    let spacing = (source.surface_area() / mesh.quad_count().max(1) as f32).sqrt();
    let dense_options = AutoRetopoOptions { target_faces: dense_target, ..options.clone() };
    let guides = dense_constraints(source, options, spacing);
    let mut fixed = fixed_vertices(mesh, &[], options.sharp_angle_deg);
    for &v in &projected.locked {
        fixed[v as usize] = true;
    }
    preview::hold_guide_matches(mesh, &guides, spacing, &mut fixed);
    preview::hold_guide_matches(mesh, &options.orientation_constraints, spacing, &mut fixed);
    let neighbors: Vec<_> = (0..mesh.vertex_count() as u32)
        .map(|v| {
            if fixed[v as usize] {
                return None;
            }
            let ring = mesh.polygon_neighbors(v);
            <[u32; 4]>::try_from(&*ring).ok()
        })
        .collect();
    let sources = [source];
    let projector = crate::SurfaceProjector::new(&sources);
    let mut candidate = mesh.clone();
    let mut changed = false;
    for _ in 0..6 {
        let targets: Vec<_> = candidate
            .positions
            .par_iter()
            .zip(&neighbors)
            .map(|(&p, &ring)| {
                let Some(ring) = ring else { return p };
                let edges = ring.map(|v| candidate.positions[v as usize] - p);
                let offset = spacing_offset(edges).clamp_length_max(spacing * 0.22);
                if offset.length_squared() <= spacing.powi(2) * 1e-6 {
                    return p;
                }
                projector
                    .closest_point(p + offset)
                    .filter(|q| q.distance_squared(p) < (spacing * 0.45).powi(2))
                    .unwrap_or(p)
            })
            .collect();
        if targets == candidate.positions || !fit_positions_with_reference(&mut candidate, targets, Some(reference)) {
            break;
        }
        changed = true;
    }
    let error = |positions: &[Vec3]| {
        positions
            .iter()
            .zip(&neighbors)
            .filter_map(|(&p, &ring)| {
                let ring = ring?;
                Some(spacing_offset(ring.map(|v| positions[v as usize] - p)).length_squared())
            })
            .sum::<f32>()
    };
    let reach = projected.coarse_spacing * 2.0;
    if changed
        && error(&candidate.positions) < error(&mesh.positions)
        && covers_source_bounds(source.bounds(), candidate.bounds(), reach)
        && covers_source_samples(source, &candidate, reach)
        && preview::guides_preserved(mesh, &candidate, &guides, spacing)
        && preview::measure(source, &candidate, &[], &dense_options).sharp_edges
            >= preview::measure(source, mesh, &[], &dense_options).sharp_edges
    {
        *mesh = candidate;
    }
}

fn spacing_offset(edges: [Vec3; 4]) -> Vec3 {
    let directions = edges.map(Vec3::normalize_or_zero);
    // Pair the two continuations of each row. Balance lengths along those
    // axes independently so an intentionally stretched grid keeps its aspect.
    let [a, b, c] = [[1, 2, 3], [2, 1, 3], [3, 1, 2]]
        .into_iter()
        .min_by(|&[a, b, c], &[x, y, z]| {
            let cost =
                |a: usize, b: usize, c: usize| directions[0].dot(directions[a]) + directions[b].dot(directions[c]);
            cost(a, b, c).total_cmp(&cost(x, y, z))
        })
        .unwrap();
    let center = |a: usize, b: usize| {
        if directions[a].dot(directions[b]) > -0.5 {
            return Vec3::ZERO;
        }
        let axis = (edges[a] - edges[b]).normalize_or_zero();
        axis * (edges[a] + edges[b]).dot(axis) * 0.32
    };
    center(0, a) + center(b, c)
}

fn follow_dense_guides(
    source: &Mesh,
    mesh: &mut Mesh,
    options: &AutoRetopoOptions,
    projector: &crate::SurfaceProjector<'_>,
    (rows, locked): (&[CreaseRow], &[u32]),
    reference: &[Vec3],
    coarse_spacing: f32,
) {
    let spacing = (source.surface_area() / mesh.quad_count().max(1) as f32).sqrt();
    let mut fixed = fixed_vertices(mesh, rows, options.sharp_angle_deg);
    for &v in locked {
        fixed[v as usize] = true;
    }
    let guides = dense_constraints(source, options, spacing);
    let Some(mut targets) = refined_guides::guide_targets(mesh, &guides, spacing, &fixed) else { return };
    targets.par_iter_mut().zip(&mesh.positions).for_each(|(p, &before)| {
        if *p != before {
            *p = projector.closest_point(*p).unwrap_or(before);
        }
    });
    let mut candidate = mesh.clone();
    if fit_positions(&mut candidate, targets)
        && candidate.triangles.iter().all(|&triangle| {
            let before = normal(triangle, reference);
            let area = normal(triangle, &candidate.positions).dot(before);
            area.is_finite() && area >= MIN_ORIENTED_AREA * before.length_squared()
        })
        && preview::guides_improved(mesh, &candidate, &guides, spacing)
        && covers_source_bounds(source.bounds(), candidate.bounds(), coarse_spacing * 2.0)
        && covers_source_samples(source, &candidate, coarse_spacing * 2.0)
    {
        *mesh = candidate;
    }
}

fn fixed_vertices(mesh: &Mesh, rows: &[CreaseRow], angle: f32) -> Vec<bool> {
    let mut fixed = vec![false; mesh.vertex_count()];
    let mut protect = |[a, b]: [u32; 2]| {
        for face in mesh.vertex_triangles(a) {
            let triangle = mesh.triangles[face as usize];
            if triangle.contains(&b) {
                for vertex in triangle {
                    fixed[vertex as usize] = true;
                }
            }
        }
    };
    for &(edge, _) in rows {
        protect(edge);
    }
    let angle = oxy_mesh::hard_edges::clamp_split_angle(angle);
    if angle < 180.0 {
        preview::for_each_crease(mesh, 1, angle.to_radians().cos(), |edge, _| protect(edge));
    }
    fixed
}

fn dense_constraints(source: &Mesh, options: &AutoRetopoOptions, spacing: f32) -> Vec<super::OrientationConstraint> {
    let trace = refined_guides::SurfaceGuides::new(source, spacing);
    let mut guides = Vec::with_capacity(options.orientation_constraints.len());
    for guide in &options.orientation_constraints {
        let end = guide.position + guide.direction;
        if let Some(path) = trace.as_ref().and_then(|trace| trace.trace([guide.position, end])) {
            guides.extend(
                path.windows(2)
                    .map(|pair| super::OrientationConstraint { position: pair[0], direction: pair[1] - pair[0] }),
            );
        } else {
            guides.push(guide.clone());
        }
    }
    guides
}

fn normal(triangle: [u32; 3], positions: &[Vec3]) -> Vec3 {
    let [a, b, c] = triangle.map(|v| positions[v as usize]);
    (b - a).cross(c - a)
}

pub(super) fn fit_positions(mesh: &mut Mesh, targets: Vec<Vec3>) -> bool {
    fit_positions_with_reference(mesh, targets, None)
}

fn fit_positions_with_reference(mesh: &mut Mesh, mut targets: Vec<Vec3>, original: Option<&[Vec3]>) -> bool {
    // Retain some oriented area as well as the winding. Vertices stopped
    // short at creases can otherwise leave nearly collapsed render faces.
    let reference: Vec<_> = mesh.triangles.iter().map(|&t| normal(t, &mesh.positions)).collect();
    if reference.iter().any(|n| !n.length_squared().is_finite() || n.length_squared() == 0.0) {
        return false;
    }
    let original = original.map(|positions| mesh.triangles.iter().map(|&t| normal(t, positions)).collect::<Vec<_>>());
    let mut shorten = vec![false; targets.len()];
    for _ in 0..=12 {
        let mut safe = true;
        for (i, (&triangle, &reference)) in mesh.triangles.iter().zip(&reference).enumerate() {
            let after = normal(triangle, &targets);
            let keeps_orientation = |before: Vec3| {
                let area = after.dot(before);
                area.is_finite() && area >= MIN_ORIENTED_AREA * before.length_squared()
            };
            if !keeps_orientation(reference) || original.as_ref().is_some_and(|normals| !keeps_orientation(normals[i]))
            {
                safe = false;
                for vertex in triangle {
                    shorten[vertex as usize] = true;
                }
            }
        }
        if safe {
            mesh.replace_positions(targets);
            return true;
        }
        for (i, marked) in shorten.iter_mut().enumerate() {
            if std::mem::take(marked) {
                targets[i] = mesh.positions[i].lerp(targets[i], 0.5);
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spaces_crowded_quads_and_holds_the_guide_and_crease() {
        use super::super::OrientationConstraint;

        let opts = AutoRetopoOptions {
            target_faces: 216,
            orientation_constraints: vec![OrientationConstraint {
                position: Vec3::new(-2.0 / 3.0, 1.0 / 3.0, 1.0),
                direction: Vec3::X * (4.0 / 3.0),
            }],
            ..Default::default()
        };
        let source = oxy_mesh::primitives::cube(6, 2.0);
        let mut mesh = super::super::box_charts::extract(
            &source,
            &AutoRetopoOptions { target_faces: opts.target_faces, ..Default::default() },
        )
        .unwrap();
        let reference = mesh.positions.clone();
        let center = reference.iter().position(|p| p.abs_diff_eq(Vec3::Z, 1e-5)).unwrap();
        let mut crowded = reference.clone();
        crowded[center].x += 0.23;
        mesh.replace_positions(crowded);
        let triangles = mesh.triangles.clone();
        let mut projected = ProjectedCage { mesh, reference: None, coarse_spacing: 0.5, locked: Vec::new() };
        even_dense_spacing(&source, &opts, &mut projected, &reference, opts.target_faces);
        let mesh = projected.mesh;
        assert!(mesh.positions[center].x.abs() < 0.06);
        for (&before, &after) in reference.iter().zip(&mesh.positions) {
            if (before.y - 1.0 / 3.0).abs() < 1e-5 && before.z == 1.0
                || before.abs().to_array().iter().filter(|&&v| v == 1.0).count() >= 2
            {
                assert_eq!(before, after);
            }
        }
        assert_eq!(mesh.triangles, triangles);
        assert!(triangles.iter().all(|&t| normal(t, &mesh.positions).dot(normal(t, &reference)) > 0.0));
        assert_eq!(preview::measure(&source, &mesh, &[], &opts).sharp_edges, Some(100));
    }

    #[test]
    fn recovers_a_missed_crease_between_projected_quad_rows() {
        use oxy_mesh::retopo::Face;

        let wedge = |offset| {
            Cage {
                positions: vec![
                    Vec3::new(-0.5, offset, offset),
                    Vec3::new(0.5, offset, offset),
                    Vec3::new(0.5, 0.6, 0.0),
                    Vec3::new(-0.5, 0.6, 0.0),
                    Vec3::new(0.5, 0.0, 0.6),
                    Vec3::new(-0.5, 0.0, 0.6),
                ],
                faces: vec![Face::new(vec![0, 1, 2, 3]), Face::new(vec![1, 0, 5, 4])],
                ..Default::default()
            }
            .build_mesh()
            .unwrap()
        };
        let source = wedge(0.0);
        let mesh = wedge(0.23);
        let reference = mesh.positions.clone();
        let triangles = mesh.triangles.clone();
        let mut projected = ProjectedCage { mesh, reference: None, coarse_spacing: 0.5, locked: Vec::new() };
        let options = AutoRetopoOptions { target_faces: 4, sharp_angle_deg: 45.0, ..Default::default() };
        assert_eq!(preview::measure(&source, &projected.mesh, &[], &options).sharp_edges, Some(0));

        recover_dense_creases(&source, &options, &mut projected, &reference, 4);

        assert_eq!(preview::measure(&source, &projected.mesh, &[], &options).sharp_edges, Some(100));
        assert_eq!(projected.mesh.triangles, triangles);
        assert!(triangles.iter().all(|&t| normal(t, &projected.mesh.positions).dot(normal(t, &reference)) > 0.0));
    }

    #[test]
    fn fit_checks_the_original_cage_after_multiple_projection_steps() {
        use oxy_mesh::retopo::Face;

        let mut mesh = Cage {
            positions: vec![Vec3::ZERO, Vec3::X, Vec3::Y],
            faces: vec![Face::new(vec![0, 1, 2])],
            ..Default::default()
        }
        .build_mesh()
        .unwrap();
        let original = mesh.positions.clone();
        let rotated = |degrees: f32| {
            let turn = glam::Quat::from_rotation_x(degrees.to_radians());
            original.iter().map(|&p| turn * p).collect()
        };
        mesh.replace_positions(rotated(75.0));
        let previous = mesh.positions.clone();
        let targets = rotated(145.0);
        let triangle = mesh.triangles[0];
        assert!(normal(triangle, &targets).dot(normal(triangle, &previous)) > 0.0);
        assert!(normal(triangle, &targets).dot(normal(triangle, &original)) < 0.0);

        assert!(fit_positions_with_reference(&mut mesh, targets, Some(&original)));
        assert_ne!(mesh.positions, previous);
        assert!(normal(triangle, &mesh.positions).dot(normal(triangle, &original)) > 0.0);
    }

    #[test]
    fn coarse_fit_requires_a_guide_gain_and_keeps_crease_coverage() {
        let quality = |guides: [u8; 3], crease| preview::Quality {
            guides: guides.map(Some).to_vec(),
            sharp_edges: Some(crease),
            ..Default::default()
        };
        let before = quality([78, 90, 95], 62);
        assert!(improves_strokes(&before, &quality([83, 90, 94], 62)));
        assert!(!improves_strokes(&before, &quality([83, 90, 94], 61)));
        assert!(!improves_strokes(&before, &quality([83, 90, 92], 62)));
        assert!(!improves_strokes(&before, &quality([80, 90, 93], 62)));
    }

    #[test]
    fn open_strip_keeps_a_full_row_through_subdivision() {
        let source = oxy_mesh::primitives::cube(6, 6.0);
        let guide: Vec<_> = (0..=16)
            .map(|i| GuidePoint { position: Vec3::new(-2.0 + i as f32 * 0.25, 3.0, 0.0), normal: Vec3::Y })
            .collect();
        for passes in [1, 2] {
            let options = AutoRetopoOptions {
                target_faces: source.quad_count() as u32 * (1 << (2 * passes)),
                ..Default::default()
            };
            let (result, row) = remesh_with_open_row(&source, options, passes, &guide).unwrap();
            let row = row.expect("the coarse strip survives subdivision");
            let mesh = result.mesh;
            assert!(row.len() > 4 * (1 << passes));
            assert!(mesh.positions[row[0] as usize].distance(guide[0].position) < 1e-4);
            assert!(mesh.positions[*row.last().unwrap() as usize].distance(guide[16].position) < 1e-4);
            assert!(row.windows(2).all(|edge| mesh.polygon_neighbors(edge[0]).contains(&edge[1])));
            assert!(!oxy_mesh::topo::inspect_import(&mesh).has_findings());
        }
    }

    #[test]
    fn shared_grid_rejects_regressions_in_dense_guide_rows_and_creases() {
        let quality = |alignment, connected, crease| preview::Quality {
            guides: vec![Some(alignment)],
            connected_guides: vec![Some(connected)],
            sharp_edges: Some(crease),
            ..Default::default()
        };
        let before = quality(90, 49, 54);
        assert!(keeps_guide_and_crease_coverage(&before, &quality(90, 100, 54)));
        assert!(!keeps_guide_and_crease_coverage(&before, &quality(89, 100, 54)));
        assert!(!keeps_guide_and_crease_coverage(&before, &quality(95, 48, 54)));
        assert!(!keeps_guide_and_crease_coverage(&before, &quality(95, 100, 53)));
    }

    #[test]
    fn guides_move_dense_rows_without_changing_sharp_faces() {
        let source = oxy_mesh::primitives::cube(8, 1.0);
        let mut options = AutoRetopoOptions { target_faces: 384, ..Default::default() };
        let mut output = super::super::box_charts::extract(&source, &options).unwrap();
        options.orientation_constraints.push(super::super::OrientationConstraint {
            position: Vec3::new(-0.28, 0.06, 0.5),
            direction: Vec3::X * 0.56,
        });
        let reference = output.positions.clone();
        let sources = [&source];
        let projector = crate::SurfaceProjector::new(&sources);
        let mut sharp_faces = Vec::new();
        preview::for_each_crease(&output, 1, 45.0_f32.to_radians().cos(), |[a, b], _| {
            sharp_faces
                .extend(output.vertex_triangles(a).into_iter().filter(|&f| output.triangles[f as usize].contains(&b)));
        });
        assert!(!sharp_faces.is_empty());
        let original = output.clone();
        follow_dense_guides(&source, &mut output, &options, &projector, (&[], &[]), &reference, 0.5);
        assert!(preview::guides_improved(&original, &output, &options.orientation_constraints, 0.125));
        for face in sharp_faces {
            for vertex in output.triangles[face as usize] {
                let vertex = vertex as usize;
                assert_eq!(output.positions[vertex], reference[vertex]);
            }
        }
        assert!(crate::check_watertight(&output));
    }

    #[test]
    fn refines_each_closed_island_against_its_own_source() {
        let left = oxy_mesh::primitives::cube(4, 1.0).to_data();
        let mut right = left.clone();
        for position in &mut right.positions {
            *position += Vec3::X * 1.08;
        }
        let source = Mesh::from_data(oxy_mesh::MeshData::join(&[left, right]));
        let result = remesh(&source, AutoRetopoOptions { target_faces: 800, ..Default::default() }, 1).unwrap();
        assert_eq!(result.method, AutoRetopoMethod::RefinedFlow);
        let mesh = result.mesh;
        let (quads, triangles) = mesh.quad_and_triangle_counts();
        assert!((680..=960).contains(&quads), "{quads} quads");
        assert_eq!(triangles, 0);
        assert!(crate::check_watertight(&mesh));
        let mut shells: Vec<_> =
            mesh.split_by(&mesh.island_ids()).into_iter().map(|(_, shell)| Mesh::from_data(shell)).collect();
        shells.sort_by(|a, b| a.bounds().center().x.total_cmp(&b.bounds().center().x));
        assert_eq!(shells.len(), 2);
        assert!((shells[0].bounds().max.x - 0.5).abs() < 1e-4);
        assert!((shells[1].bounds().min.x - 0.58).abs() < 1e-4);
    }

    #[test]
    fn shortens_only_moves_that_would_flip_or_collapse_a_triangle() {
        let mut mesh = Mesh::from_data(oxy_mesh::MeshData {
            positions: vec![Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Z, Vec3::Z + Vec3::X, Vec3::Z + Vec3::Y],
            triangles: vec![[0, 1, 2], [3, 4, 5]],
            ..Default::default()
        });
        let mut targets = mesh.positions.clone();
        let risky = mesh.positions.iter().position(|&p| p == Vec3::Y).unwrap();
        let unaffected = mesh.positions.iter().position(|&p| p == Vec3::Z).unwrap();
        targets[risky] = Vec3::NEG_Y;
        targets[unaffected] += Vec3::Z * 0.25;
        let triangle = mesh.triangles.iter().copied().find(|t| t.contains(&(risky as u32))).unwrap();
        let before = normal(triangle, &mesh.positions);
        assert!(normal(triangle, &targets).dot(before) < 0.0);
        let unchanged_target = targets[unaffected];
        assert!(fit_positions(&mut mesh, targets));
        assert!(normal(triangle, &mesh.positions).dot(before) >= 0.05 * before.length_squared());
        assert!((0.0..1.0).contains(&mesh.positions[risky].y));
        assert_eq!(mesh.positions[unaffected], unchanged_target);
    }
}
