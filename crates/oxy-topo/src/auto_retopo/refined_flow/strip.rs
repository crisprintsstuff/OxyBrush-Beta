//! Project a locked guide strip in stages so the surrounding cage keeps its flow.

use super::{
    AutoRetopoMethod, AutoRetopoOptions, AutoRetopoResult, CreaseRow, Creases, Guide, GuidePoint, MIN_ORIENTED_AREA,
    ProjectedCage, even_dense_spacing, fit_positions, fit_positions_with_reference, fixed_vertices,
    follow_dense_guides, guide_paths, keeps_guide_and_crease_coverage, normal, preview, project_cage,
    recover_dense_creases, refine_cage, refine_traced_cage_with_source, refined_guides, solve, surface_guides,
};
use crate::auto_retopo::{OrientationConstraint, guide_grid, locked_loop::open};
use crate::transfer::SurfaceLookup;
use glam::{IVec3, Vec3};
use oxy_mesh::{Mesh, polyedit, raycast::RaycastIndex, retopo::Cage};
use std::collections::HashMap;

pub(super) fn refine(
    source: &Mesh,
    options: &AutoRetopoOptions,
    passes: u8,
    path: &[GuidePoint],
) -> Option<(AutoRetopoResult, Vec<Vec3>)> {
    let coarse_spacing = (source.surface_area() / options.target_faces.max(4) as f32).sqrt();
    let reach = 0.3 * coarse_spacing;
    let surfaces = [source];
    let projector = crate::SurfaceProjector::new(&surfaces);
    if path.iter().any(|p| {
        source.bounds().distance_sq(p.position) > reach.powi(2)
            || projector.closest_point(p.position).is_none_or(|q| q.distance_squared(p.position) > reach.powi(2))
    }) {
        return None;
    }
    let coarse_options = AutoRetopoOptions {
        transfer_attributes: false,
        orientation_constraints: refined_guides::coarse_guides(
            source,
            &options.orientation_constraints,
            options.target_faces,
            passes,
        )
        .unwrap_or_else(|| options.orientation_constraints.clone()),
        ..options.clone()
    };
    let (mut base, shared_grid_islands, baseline) = if let Ok((projected, grids, cage)) =
        refine_traced_cage_with_source(source, options, coarse_options.clone(), passes)
    {
        (cage, grids, Some(projected))
    } else {
        let base = solve(source, coarse_options.clone(), true).ok()?;
        (base.mesh, base.shared_grid_islands, None)
    };

    // Fit the same coarse creases before replacing the guide strip.
    let spacing = (source.surface_area() / base.quad_count().max(1) as f32).sqrt();
    if let Some(creases) = Creases::new(source, spacing * 0.6, options.sharp_angle_deg) {
        let rows = creases.match_rows(&mut polyedit::cage_from_mesh(&base));
        let mut targets = base.positions.clone();
        creases.align_targets(&base.positions, &rows, &mut targets);
        fit_positions(&mut base, targets);
    }
    let dense_target = options.target_faces.saturating_mul(1 << (2 * passes));
    let trace = open::trace(source, path, dense_target);
    let (coarse, vertices) = guide_grid::fit_centered(source, &base, &trace, &coarse_options)?;
    let guide = Guide::from_points(&trace, false);
    let spacing = (source.surface_area() / coarse.quad_count().max(1) as f32).sqrt();
    let mut cage = polyedit::cage_from_mesh(&coarse);
    let creases = Creases::new(source, spacing * 0.6, options.sharp_angle_deg);
    let features = creases.as_ref().map(|creases| (creases, creases.match_rows(&mut cage)));
    // Limit the shortfall against the unmodified cage to 5% of the
    // target (at least six coarse faces). Each quad yields four children.
    let minimum = base.quad_count().saturating_sub((options.target_faces as usize / 20).max(6)) * 4;
    let fit = |cage: &Cage| {
        [false, true].into_iter().find_map(|keep_transition_edges| {
            let lock = RowProjection {
                vertices: &vertices,
                guide: &guide,
                keep_transition_edges,
                spacing,
                fine_spacing: spacing / (1 << passes) as f32,
                sharp_angle_deg: options.sharp_angle_deg,
            };
            project_cage(source, cage.clone(), passes, options, spacing, features.clone(), Some(lock))
        })
    };
    let pair = |input: &Cage| super::strip_pairs::paired(input, &vertices, minimum, options.sharp_angle_deg);
    let paired = pair(&cage);
    let original = paired.as_ref().unwrap_or(&cage);
    let mut projected = super::rotations::regularized(original, &vertices, options.sharp_angle_deg)
        .and_then(|rotated| {
            // A new split can put two compatible triangles side by side.
            fit(pair(&rotated).as_ref().unwrap_or(&rotated))
        })
        .or_else(|| paired.as_ref().and_then(fit))
        .or_else(|| fit(&cage))?;
    let reference = projected.reference.take()?;
    let baseline = baseline.or_else(|| refine_cage(source, options, passes, base).ok());
    let exterior = baseline.and_then(|mut baseline| {
        let before = baseline.reference.take()?;
        recover_dense_creases(source, options, &mut baseline, &before, dense_target);
        even_dense_spacing(source, options, &mut baseline, &before, dense_target);
        restore_exterior(&mut projected, &reference, &baseline.mesh, &before, &guide, spacing);
        Some(baseline.mesh)
    });
    recover_dense_creases(source, options, &mut projected, &reference, dense_target);
    even_dense_spacing(source, options, &mut projected, &reference, dense_target);
    if let Some(baseline) = exterior {
        recover_neighbor_flows(source, options, &mut projected, &baseline, &reference, dense_target);
        recover_neighbor_alignment(source, options, &mut projected, &baseline, &reference, dense_target);
    }
    super::folds::repair(
        source,
        &mut projected,
        &reference,
        (source.surface_area() / dense_target.max(4) as f32).sqrt(),
        options.sharp_angle_deg,
    );
    // Check the final fit against the subdivided cage, not just the
    // previous pass. Several small moves can add up to a reversal.
    if !super::keeps_orientation(&projected.mesh, &reference)
        || oxy_mesh::topo::inspect_import(&projected.mesh).has_findings()
    {
        return None;
    }
    let positions = projected.locked.iter().map(|&v| projected.mesh.positions[v as usize]).collect();
    if options.transfer_attributes {
        crate::transfer_attributes(&[source], &mut projected.mesh);
    }
    let result = AutoRetopoResult { mesh: projected.mesh, method: AutoRetopoMethod::RefinedFlow, shared_grid_islands };
    Some((result, positions))
}

#[derive(Clone, Copy)]
pub(super) struct RowProjection<'a> {
    pub(super) vertices: &'a [u32],
    guide: &'a Guide,
    keep_transition_edges: bool,
    spacing: f32,
    fine_spacing: f32,
    sharp_angle_deg: f32,
}

impl RowProjection<'_> {
    pub(super) fn mark_edges(self, cage: &mut Cage) {
        if self.keep_transition_edges {
            // Straight subdivision edges give a narrow transition more room to project.
            let edges: Vec<_> = cage
                .faces
                .iter()
                .filter(|face| face.len() == 3)
                .flat_map(|face| {
                    let a = face.corners[0];
                    let b = face.corners[1];
                    let c = face.corners[2];
                    [[a, b], [b, c], [c, a]]
                })
                .collect();
            for [a, b] in edges {
                cage.set_crease(a, b, 1.0);
            }
        }
        for edge in self.vertices.windows(2) {
            cage.set_crease(edge[0], edge[1], 1.0);
        }
    }

    pub(super) fn fit(
        self,
        source: &Mesh,
        mesh: &mut Mesh,
        mut targets: Vec<Vec3>,
        locked: &[u32],
        rows: &[CreaseRow],
    ) -> Option<bool> {
        let rays = RaycastIndex::new(source);
        let step = self.guide.length / (locked.len() - 1) as f32;
        let mut moves = Vec::with_capacity(locked.len());
        let mut pinned = Vec::with_capacity(locked.len());
        for (i, &v) in locked.iter().enumerate() {
            let point = self.guide.at(step * i as f32);
            let hit = guide_grid::project(&rays, source, point.position, point.normal, self.spacing)?;
            moves.push(hit.position - targets[v as usize]);
            targets[v as usize] = hit.position;
            pinned.push(hit.position);
        }

        // Share the displacement with the adjacent rows before testing face orientations.
        let mut held = fixed_vertices(mesh, rows, self.sharp_angle_deg);
        for &v in locked {
            held[v as usize] = true;
        }
        let mut offsets = vec![(Vec3::ZERO, 0.0_f32); mesh.vertex_count()];
        for (&v, delta) in locked.iter().zip(moves) {
            for &u in &mesh.polygon_neighbors(v) {
                if !held[u as usize] {
                    offsets[u as usize].0 += 0.75 * delta;
                    offsets[u as usize].1 += 0.75;
                }
                for &w in &mesh.polygon_neighbors(u) {
                    if !held[w as usize] {
                        offsets[w as usize].0 += 0.18 * delta;
                        offsets[w as usize].1 += 0.18;
                    }
                }
            }
        }
        let surfaces = [source];
        let projector = crate::SurfaceProjector::new(&surfaces);
        for (target, (offset, weight)) in targets.iter_mut().zip(offsets) {
            if weight > 0.0 {
                *target = projector.closest_point(*target + offset / weight.max(1.0)).unwrap_or(*target);
            }
        }
        repair_row_neighbors(source, mesh, &mut targets, locked, rows, self.fine_spacing);
        Some(
            fit_positions(mesh, targets)
                && locked.iter().zip(pinned).all(|(&v, target)| {
                    mesh.positions[v as usize].distance_squared(target) <= (0.05 * self.fine_spacing).powi(2)
                }),
        )
    }
}

fn restore_exterior(
    projected: &mut ProjectedCage,
    reference: &[Vec3],
    baseline: &Mesh,
    original: &[Vec3],
    guide: &Guide,
    spacing: f32,
) {
    // Match subdivision vertices before projection. A small tolerance allows
    // for floats summed in a different order after the patch is stitched.
    let tolerance = spacing * 0.00025;
    let key = |p: Vec3| (p / tolerance).floor().as_ivec3();
    let mut positions = HashMap::<_, Vec<_>>::new();
    for (&before, &after) in original.iter().zip(&baseline.positions) {
        positions.entry(key(before)).or_default().push((before, after));
    }
    let mut targets = projected.mesh.positions.clone();
    for ((vertex, target), &point) in targets.iter_mut().enumerate().zip(reference) {
        if projected.locked.contains(&(vertex as u32))
            || guide.nearest(point, Vec3::ZERO).is_some_and(|sample| sample.distance_sq < (1.45 * spacing).powi(2))
        {
            continue;
        }
        let cell = key(point);
        let mut best = None;
        for x in -1..=1 {
            for y in -1..=1 {
                for z in -1..=1 {
                    let cell = IVec3::new(cell.x.saturating_add(x), cell.y.saturating_add(y), cell.z.saturating_add(z));
                    let Some(bucket) = positions.get(&cell) else { continue };
                    for &(before, after) in bucket {
                        let distance = before.distance_squared(point);
                        if distance < tolerance.powi(2) && best.is_none_or(|(d, _)| distance < d) {
                            best = Some((distance, after));
                        }
                    }
                }
            }
        }
        if let Some((_, position)) = best {
            *target = position;
        }
    }
    if !fit_positions_with_reference(&mut projected.mesh, targets.clone(), Some(reference)) {
        fit_independent_moves(&mut projected.mesh, &targets, reference);
    }
}

fn recover_neighbor_flows(
    source: &Mesh,
    options: &AutoRetopoOptions,
    projected: &mut ProjectedCage,
    baseline: &Mesh,
    reference: &[Vec3],
    dense_target: u32,
) {
    let spacing = (source.surface_area() / dense_target.max(4) as f32).sqrt();
    let guides = surface_guides(source, &guide_paths(options, spacing), dense_target);
    let Some(lookup) = SurfaceLookup::new(&source.positions, &source.triangles) else { return };
    for path in guides {
        let before = open::connected_percent(baseline, &path, spacing);
        if before <= open::connected_percent(&projected.mesh, &path, spacing) {
            continue;
        }
        let samples: Vec<_> = path
            .iter()
            .map(|&position| {
                let normal = lookup.closest(position, spacing).map_or(Vec3::ZERO, |hit| {
                    let [a, b, c] = hit.vertices.map(|v| source.positions[v as usize]);
                    (b - a).cross(c - a).normalize_or_zero()
                });
                GuidePoint { position, normal }
            })
            .collect();
        let guide = Guide::from_points(&samples, false);
        extend_guide_run(source, projected, reference, &guide, &path, spacing);
    }
}

fn recover_neighbor_alignment(
    source: &Mesh,
    options: &AutoRetopoOptions,
    projected: &mut ProjectedCage,
    baseline: &Mesh,
    reference: &[Vec3],
    dense_target: u32,
) {
    let spacing = (source.surface_area() / dense_target.max(4) as f32).sqrt();
    let guides = surface_guides(source, &guide_paths(options, spacing), dense_target);
    let options = AutoRetopoOptions { target_faces: dense_target, ..options.clone() };
    let desired = preview::measure(source, baseline, &guides, &options);
    let mut quality = preview::measure_with_continuity(source, &projected.mesh, &guides, &options);
    let sources = [source];
    let projector = crate::SurfaceProjector::new(&sources);
    for (i, path) in guides.iter().enumerate() {
        if desired.guides[i] <= quality.guides[i] {
            continue;
        }
        let orientation_constraints = path
            .windows(2)
            .map(|pair| OrientationConstraint { position: pair[0], direction: pair[1] - pair[0] })
            .collect();
        let focused = AutoRetopoOptions { orientation_constraints, ..options.clone() };
        for _ in 0..4 {
            let mut mesh = projected.mesh.clone();
            follow_dense_guides(
                source,
                &mut mesh,
                &focused,
                &projector,
                (&[], &projected.locked),
                reference,
                projected.coarse_spacing,
            );
            if mesh.positions == projected.mesh.positions {
                break;
            }
            let after = preview::measure_with_continuity(source, &mesh, &guides, &options);
            if !keeps_guide_and_crease_coverage(&quality, &after) {
                break;
            }
            projected.mesh = mesh;
            quality = after;
            if quality.guides[i] >= desired.guides[i] {
                break;
            }
        }
        if quality.guides[i] >= desired.guides[i] {
            continue;
        }
        // A matched crease edge can stay fixed while its neighboring faces
        // move. Keep those edge endpoints and the locked row pinned.
        let mesh = &projected.mesh;
        let mut fixed = vec![false; mesh.vertex_count()];
        for &vertex in &projected.locked {
            fixed[vertex as usize] = true;
        }
        let sharp = oxy_mesh::hard_edges::clamp_split_angle(options.sharp_angle_deg);
        if sharp < 180.0 {
            preview::for_each_crease(mesh, 1, sharp.to_radians().cos(), |edge, _| {
                for vertex in edge {
                    fixed[vertex as usize] = true;
                }
            });
        }
        let Some(mut targets) = refined_guides::guide_targets(mesh, &focused.orientation_constraints, spacing, &fixed)
        else {
            continue;
        };
        for (target, &before) in targets.iter_mut().zip(&mesh.positions) {
            if *target != before {
                *target = projector.closest_point(*target).unwrap_or(before);
            }
        }
        let mut candidate = mesh.clone();
        if fit_independent_moves(&mut candidate, &targets, reference) {
            let after = preview::measure_with_continuity(source, &candidate, &guides, &options);
            if after.guides[i] >= desired.guides[i] && keeps_guide_and_crease_coverage(&quality, &after) {
                projected.mesh = candidate;
                quality = after;
            }
        }
    }
}

fn extend_guide_run(
    source: &Mesh,
    projected: &mut ProjectedCage,
    reference: &[Vec3],
    guide: &Guide,
    path: &[Vec3],
    spacing: f32,
) {
    let rays = oxy_mesh::raycast::RaycastIndex::new(source);
    let mesh = &mut projected.mesh;
    for _ in 0..8 {
        let Some((start, end, _, [first, last])) = open::connected_run(mesh, path, spacing) else {
            return;
        };
        let mut best = None;
        for (endpoint, direction, arc) in [(first, -1.0, start), (last, 1.0, end)] {
            for &vertex in &mesh.polygon_neighbors(endpoint as u32) {
                if projected.locked.contains(&vertex) {
                    continue;
                }
                let v = vertex as usize;
                let p = mesh.positions[v];
                let Some(nearest) = guide.nearest(p, mesh.normals[v]) else {
                    continue;
                };
                for offset in [0.0, 0.24, -0.24, 0.48, -0.48, 0.72, -0.72, 0.96, -0.96] {
                    let next = nearest.arc + offset * spacing;
                    if !(0.08 * spacing..2.4 * spacing).contains(&((next - arc) * direction))
                        || !(0.0..=guide.length).contains(&next)
                    {
                        continue;
                    }
                    let aim = guide.at(next);
                    let Some(hit) = guide_grid::project(&rays, source, aim.position, aim.normal, spacing) else {
                        continue;
                    };
                    let move_sq = p.distance_squared(hit.position);
                    if move_sq > (1.55 * spacing).powi(2) || move_sq <= 1e-12 {
                        continue;
                    }
                    let mut targets = mesh.positions.clone();
                    targets[v] = hit.position;
                    let safe = mesh.vertex_triangles(vertex).into_iter().all(|i| {
                        let tri = mesh.triangles[i as usize];
                        let moved = normal(tri, &targets);
                        [normal(tri, reference), normal(tri, &mesh.positions)].into_iter().all(|n| {
                            let a = moved.dot(n);
                            a.is_finite() && a >= MIN_ORIENTED_AREA * n.length_squared()
                        })
                    });
                    if !safe {
                        let mut pins = projected.locked.clone();
                        pins.extend([endpoint as u32, vertex]);
                        repair_row_neighbors(source, mesh, &mut targets, &pins, &[], spacing);
                        for &pin in &projected.locked {
                            if targets[pin as usize] != mesh.positions[pin as usize] {
                                return;
                            }
                        }
                        if !mesh.triangles.iter().all(|&tri| {
                            let moved = normal(tri, &targets);
                            [normal(tri, reference), normal(tri, &mesh.positions)].into_iter().all(|n| {
                                let a = moved.dot(n);
                                a.is_finite() && a >= MIN_ORIENTED_AREA * n.length_squared()
                            })
                        }) {
                            continue;
                        }
                    }
                    let mut candidate = mesh.clone();
                    candidate.replace_positions(targets);
                    let Some((a, b, _, _)) = open::connected_run(&candidate, path, spacing) else {
                        continue;
                    };
                    let run = b - a;
                    if run > end - start + 0.002 * spacing
                        && best.as_ref().is_none_or(|&(old, movement, _)| (run, -move_sq) > (old, movement))
                    {
                        best = Some((run, -move_sq, candidate));
                    }
                }
            }
        }
        let Some((_, _, candidate)) = best else {
            break;
        };
        *mesh = candidate;
    }
}

// Find nearby source points that satisfy the orientation constraints of each incident triangle.
fn repair_row_neighbors(
    source: &Mesh,
    mesh: &Mesh,
    targets: &mut [Vec3],
    locked: &[u32],
    rows: &[CreaseRow],
    spacing: f32,
) {
    use crate::transfer::SurfaceLookup;
    use oxy_mesh::raycast::closest_point_and_barycentric;
    let Some(lookup) = SurfaceLookup::new(&source.positions, &source.triangles) else { return };
    let mut fixed = vec![false; mesh.vertex_count()];
    for v in locked.iter().copied().chain(rows.iter().flat_map(|(edge, _)| *edge)) {
        fixed[v as usize] = true;
    }
    let faces: std::collections::BTreeSet<_> = locked.iter().flat_map(|&v| mesh.vertex_triangles(v)).collect();
    let reference: Vec<_> = mesh.triangles.iter().map(|&t| normal(t, &mesh.positions)).collect();
    let limit = (spacing * 1.55).powi(2);
    for _ in 0..6 {
        let mut updated = 0;
        for &face in &faces {
            let face = face as usize;
            let tri = mesh.triangles[face];
            let n = reference[face];
            if normal(tri, targets).dot(n) >= MIN_ORIENTED_AREA * n.length_squared() {
                continue;
            }
            let mut best = None;
            for v in tri {
                if fixed[v as usize] {
                    continue;
                }
                let origin = targets[v as usize];
                let planes: Vec<_> = mesh
                    .vertex_triangles(v)
                    .into_iter()
                    .filter_map(|neighbor| {
                        let neighbor = neighbor as usize;
                        let tri = mesh.triangles[neighbor];
                        let at = tri.iter().position(|&vi| vi == v)?;
                        let r = reference[neighbor];
                        let gradient =
                            (targets[tri[(at + 1) % 3] as usize] - targets[tri[(at + 2) % 3] as usize]).cross(r);
                        Some((
                            gradient.try_normalize()?,
                            (0.085 * r.length_squared() - normal(tri, targets).dot(r)) / gradient.length(),
                        ))
                    })
                    .collect();
                let nn = mesh.normals[v as usize];
                lookup.any_face_near(origin, limit, |face| {
                    let [a, b, c] = face.map(|i| source.positions[i as usize]);
                    if (b - a).cross(c - a).dot(nn) <= 0.0 {
                        return false;
                    }
                    let mut polygon = vec![a - origin, b - origin, c - origin];
                    for &(direction, height) in &planes {
                        let mut clipped = Vec::new();
                        for (&a, &b) in polygon.iter().zip(polygon.iter().cycle().skip(1)) {
                            let da = a.dot(direction) - height;
                            let db = b.dot(direction) - height;
                            if da >= 0.0 {
                                clipped.push(a);
                            }
                            if (da >= 0.0) != (db >= 0.0) {
                                clipped.push(a.lerp(b, (da / (da - db)).clamp(0.0, 1.0)));
                            }
                        }
                        if clipped.len() < 3 {
                            return false;
                        }
                        polygon = clipped;
                    }
                    for edge in polygon[1..].windows(2) {
                        let (point, _) = closest_point_and_barycentric(Vec3::ZERO, polygon[0], edge[0], edge[1]);
                        let distance = point.length_squared();
                        if distance < limit && best.is_none_or(|(old, _, _)| distance < old) {
                            best = Some((distance, v, origin + point));
                        }
                    }
                    false
                });
            }
            if let Some((_, v, p)) = best {
                targets[v as usize] = p;
                updated += 1;
            }
        }
        if updated == 0 {
            break;
        }
    }
}

pub(super) fn fit_independent_moves(mesh: &mut Mesh, targets: &[Vec3], raw: &[Vec3]) -> bool {
    let raw_normals: Vec<_> = mesh.triangles.iter().map(|&t| normal(t, raw)).collect();
    let start_normals: Vec<_> = mesh.triangles.iter().map(|&t| normal(t, &mesh.positions)).collect();
    let mut positions = mesh.positions.clone();
    let moving: Vec<_> = (0..positions.len()).filter(|&v| positions[v] != targets[v]).collect();
    let safe = |vertex: usize, positions: &[Vec3]| {
        mesh.vertex_triangles(vertex as u32).into_iter().all(|f| {
            let f = f as usize;
            let moved = normal(mesh.triangles[f], positions);
            [raw_normals[f], start_normals[f]].into_iter().all(|n| {
                let area = moved.dot(n);
                area.is_finite() && area >= MIN_ORIENTED_AREA * n.length_squared()
            })
        })
    };
    for _ in 0..3 {
        // Try paired moves before singles so both ends of a crease edge can travel together.
        for &a in &moving {
            if positions[a] == targets[a] {
                continue;
            }
            for &b in &mesh.polygon_neighbors(a as u32) {
                let b = b as usize;
                if b <= a || positions[b] == targets[b] {
                    continue;
                }
                let old = [positions[a], positions[b]];
                positions[a] = targets[a];
                positions[b] = targets[b];
                if !safe(a, &positions) || !safe(b, &positions) {
                    [positions[a], positions[b]] = old;
                } else {
                    break;
                }
            }
        }
        for &a in &moving {
            if positions[a] == targets[a] {
                continue;
            }
            let old = positions[a];
            positions[a] = targets[a];
            if !safe(a, &positions) {
                positions[a] = old;
            }
        }
    }
    let fit = moving.iter().filter(|&&a| positions[a] != mesh.positions[a]).count();
    if fit == 0 {
        return false;
    }
    mesh.replace_positions(positions);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxy_mesh::MeshData;

    #[test]
    fn independent_fit_keeps_safe_crease_moves_and_rejects_a_flip() {
        let mut mesh = Mesh::from_data(MeshData {
            positions: vec![Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Z, Vec3::X + Vec3::Z, Vec3::Y + Vec3::Z],
            triangles: vec![[0, 1, 2], [3, 4, 5]],
            ..Default::default()
        });
        let original = mesh.positions.clone();
        let mut targets = original.clone();
        targets[2] = -Vec3::Y;
        targets[5] += Vec3::Y;
        assert!(fit_independent_moves(&mut mesh, &targets, &original));
        assert_eq!(&mesh.positions[..3], &original[..3]);
        assert_eq!(&mesh.positions[3..], &targets[3..]);
    }
}
