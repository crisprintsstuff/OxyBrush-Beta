//! Fit one closed guide to a verified cycle of real output polygon edges.

use super::{
    AutoRetopoOptions, Extracted, Sizing, closed_euler, component_tri_sizes, covers_source_samples, guide_pairs,
    mesh_data_from, mesh_from_polygons, mesh_from_triangles_and_diagonals, preview, surface_area,
};
use crate::transfer::SurfaceLookup;
use glam::Vec3;
use oxy_mesh::{Aabb, EdgeSet, Mesh, raycast::RaycastIndex};
use std::cell::Cell;

#[derive(Clone, Copy, PartialEq)]
pub struct GuidePoint {
    pub position: Vec3,
    pub normal: Vec3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    OpenGuide,
    NoFit,
}

pub fn can_close(points: &[GuidePoint]) -> bool {
    if points.len() < 4 || points.iter().any(|p| !p.position.is_finite() || !p.normal.is_finite()) {
        return false;
    }
    let length: f32 = points.windows(2).map(|p| p[0].position.distance(p[1].position)).sum();
    let gap = points[0].position.distance(points.last().unwrap().position);
    length.is_finite() && length > 0.0 && gap <= length * (2.0 / (points.len() - 1) as f32).min(0.25)
}

struct Segment {
    from: GuidePoint,
    to: GuidePoint,
    offset: f32,
    length: f32,
}

impl Segment {
    fn at(&self, t: f32) -> GuidePoint {
        GuidePoint {
            position: self.from.position.lerp(self.to.position, t),
            normal: self.from.normal.lerp(self.to.normal, t).normalize_or_zero(),
        }
    }
}

struct Guide {
    segments: Vec<Segment>,
    length: f32,
}

#[derive(Clone, Copy)]
struct Sample {
    arc: f32,
    distance_sq: f32,
}

impl Guide {
    fn new(points: &[GuidePoint]) -> Self {
        let mut length = 0.0;
        let segments = points
            .iter()
            .zip(points.iter().cycle().skip(1))
            .filter_map(|(&from, &to)| {
                let span = from.position.distance(to.position);
                let offset = length;
                length += span;
                (span > 0.0).then_some(Segment { from, to, offset, length: span })
            })
            .collect();
        Self { segments, length }
    }

    fn nearest(&self, p: Vec3, normal: Vec3) -> Option<Sample> {
        self.segments
            .iter()
            .filter_map(|segment| {
                let delta = segment.to.position - segment.from.position;
                let t = ((p - segment.from.position).dot(delta) / delta.length_squared()).clamp(0.0, 1.0);
                let hit = segment.at(t);
                (hit.normal.dot(normal) > 0.15).then(|| Sample {
                    arc: (segment.offset + t * segment.length).rem_euclid(self.length),
                    distance_sq: hit.position.distance_squared(p),
                })
            })
            .min_by(|a, b| a.distance_sq.total_cmp(&b.distance_sq))
    }

    fn at(&self, arc: f32) -> GuidePoint {
        let arc = arc.rem_euclid(self.length);
        let index = self.segments.partition_point(|segment| segment.offset <= arc).saturating_sub(1);
        let segment = &self.segments[index];
        segment.at(((arc - segment.offset) / segment.length).clamp(0.0, 1.0))
    }

    fn follows_arc(&self, start: f32, span: f32, a: Vec3, b: Vec3, reach: f32) -> bool {
        // Between guide corners both curves are linear, so matching every
        // corner and endpoint bounds the distance along the fitted edge.
        self.segments.iter().all(|segment| {
            let offset = (segment.offset - start).rem_euclid(self.length);
            offset >= span || a.lerp(b, offset / span).distance(segment.from.position) <= reach
        })
    }
}

/// Fit one connected closed row of polygon edges with the existing face
/// budget. A failed fit leaves the supplied preview mesh untouched.
pub fn fit(source: &Mesh, output: &mut Mesh, points: &[GuidePoint]) -> Result<Vec<u32>, Failure> {
    if !can_close(points) {
        return Err(Failure::OpenGuide);
    }
    let guide = Guide::new(points);
    let (quads, triangles) = output.quad_and_triangle_counts();
    let spacing = (surface_area(source) / (quads + triangles).max(1) as f32).sqrt().max(1e-6);
    let mut rays = None;
    let (cycle, positions) = find_cycle(output, &guide, spacing, |targets| {
        fit_positions(
            source,
            rays.get_or_insert_with(|| RaycastIndex::new(source)),
            output,
            &guide,
            targets,
            spacing,
            false,
        )
    })
    .ok_or(Failure::NoFit)?;
    output.replace_positions(positions);
    Ok(cycle)
}

fn find_cycle<T>(
    mesh: &Mesh,
    guide: &Guide,
    spacing: f32,
    mut accept: impl FnMut(&[(usize, f32)]) -> Option<T>,
) -> Option<(Vec<u32>, T)> {
    let reach = 0.85 * spacing;
    let fit_reach = 0.32 * spacing;
    let bounds = Aabb::from_points(guide.segments.iter().map(|segment| segment.from.position));
    let samples: Vec<_> = mesh
        .positions
        .iter()
        .zip(&mesh.normals)
        .map(|(&point, &normal)| {
            (bounds.distance_sq(point) <= reach * reach)
                .then(|| guide.nearest(point, normal))
                .flatten()
                .filter(|sample| sample.distance_sq <= reach * reach)
        })
        .collect();
    let mut order: Vec<_> = samples.iter().enumerate().filter_map(|(i, sample)| sample.map(|_| i)).collect();
    order.sort_unstable_by(|&a, &b| samples[a].unwrap().arc.total_cmp(&samples[b].unwrap().arc).then(a.cmp(&b)));
    let mut edges = vec![Vec::new(); mesh.vertex_count()];
    let mut closing = Vec::new();
    for &a in &order {
        let from = samples[a].unwrap();
        let start = guide.at(from.arc).position;
        for &neighbor in &mesh.polygon_neighbors(a as u32) {
            let b = neighbor as usize;
            let Some(to) = samples[b] else { continue };
            let advance = (to.arc - from.arc).rem_euclid(guide.length);
            if !(0.025 * spacing..=(2.0 * spacing).min(0.26 * guide.length)).contains(&advance) {
                continue;
            }
            let end = guide.at(to.arc).position;
            if !guide.follows_arc(from.arc, advance, start, end, fit_reach) {
                continue;
            }
            let length_change = (mesh.positions[a].distance(mesh.positions[b]) - start.distance(end)).powi(2);
            let cost = advance * (1.0 + (from.distance_sq + to.distance_sq + length_change) / (spacing * spacing));
            if to.arc > from.arc {
                edges[a].push((b, cost));
            } else {
                closing.push((a, b, cost));
            }
        }
    }
    closing.sort_unstable_by(|a, b| a.2.total_cmp(&b.2).then((a.0, a.1).cmp(&(b.0, b.1))));
    let mut costs = vec![f32::INFINITY; mesh.vertex_count()];
    let mut previous = vec![usize::MAX; mesh.vertex_count()];
    for (last, first, _) in closing.into_iter().take(16) {
        costs.fill(f32::INFINITY);
        costs[first] = 0.0;
        // Removing the one edge across the guide's start makes the rest a
        // forward-only graph. A walk around it cannot repeat a vertex.
        for &a in &order {
            if a == last {
                break;
            }
            for &(b, cost) in &edges[a] {
                let cost = costs[a] + cost;
                if cost < costs[b] {
                    costs[b] = cost;
                    previous[b] = a;
                }
            }
        }
        if !costs[last].is_finite() {
            continue;
        }
        let mut cycle = vec![last];
        while *cycle.last().unwrap() != first {
            cycle.push(previous[*cycle.last().unwrap()]);
        }
        cycle.reverse();
        if cycle.len() >= 4 {
            let targets: Vec<_> = cycle.iter().map(|&i| (i, samples[i].unwrap().arc)).collect();
            if let Some(accepted) = accept(&targets) {
                return Some((cycle.into_iter().map(|i| i as u32).collect(), accepted));
            }
        }
    }
    None
}

/// If the first cage has no suitable cycle, build a new cage around a
/// reserved row on the source. Return whether the cage was rebuilt.
pub fn fit_preview(
    source: &Mesh,
    output: &mut Mesh,
    points: &[GuidePoint],
    options: &AutoRetopoOptions,
) -> Result<(Vec<u32>, bool), Failure> {
    match fit(source, output, points) {
        Ok(cycle) => Ok((cycle, false)),
        Err(Failure::OpenGuide) => Err(Failure::OpenGuide),
        Err(Failure::NoFit) => {
            let (mesh, cycle) = rebuild(source, points, options).ok_or(Failure::NoFit)?;
            *output = mesh;
            Ok((cycle, true))
        }
    }
}

// The source pass is serial at the decimator. Keep its cost bounded and
// leave multi-piece or open meshes on the regular fitting path.
const MAX_SOURCE_TRIANGLES: usize = 120_000;

fn rebuild(source: &Mesh, points: &[GuidePoint], options: &AutoRetopoOptions) -> Option<(Mesh, Vec<u32>)> {
    if source.triangle_count() > MAX_SOURCE_TRIANGLES
        || !crate::check_watertight(source)
        || component_tri_sizes(source).0 != 1
    {
        return None;
    }
    let area = surface_area(source);
    let target = options.target_faces.max(4) as usize;
    let spacing = (area / target as f32).sqrt().max(1e-6);
    // The all-quad split produces three quads per cage triangle, and a
    // closed triangulation always has an even number of triangles.
    let triangle_target = ((target + 3) / 6 * 2).max(4);
    let mut cage = Mesh::from_data(mesh_data_from(source.positions.clone(), source.triangles.clone()));
    cage.set_quad_diagonals(Default::default());
    cage.set_ngon_edges(Default::default());

    let guide = Guide::new(points);
    // Search at the requested output scale. The source often has much
    // shorter edges, which can trace the bend before cage reduction.
    let rays = RaycastIndex::new(source);
    let (seam, (arcs, positions)) = find_cycle(&cage, &guide, spacing, |targets| {
        let positions = fit_positions(source, &rays, &cage, &guide, targets, spacing, true)?;
        Some((targets.iter().map(|&(_, arc)| arc).collect::<Vec<_>>(), positions))
    })?;
    cage.replace_positions(positions);
    let sizing = Sizing::new(source, true, area, options);
    let source_euler = closed_euler(source);
    let try_cage = |cage: &Mesh, seam: &[u32], arcs: &[f32], crease: &[u32], redistribute: bool| {
        let mut frequency = sizing.frequencies(cage);
        // Keep a length term even with even density. Geometry error alone
        // permits long thin faces where the surface is flat beside the rim.
        if redistribute && frequency.is_empty() {
            frequency.resize(cage.vertex_count(), 1.0);
        }
        let fixed: Vec<_> = seam.iter().chain(crease).copied().collect();
        let reduced = crate::decimate::with_fixed_vertices(cage, triangle_target, frequency, &fixed);
        let count = reduced.triangle_count() * 3;
        if count.abs_diff(target) > (target / 10).max(6) {
            return None;
        }
        let seam = remap_cycle(&reduced, seam, cage.vertex_count())?;
        let crease = remap_cycle(&reduced, crease, cage.vertex_count())?;
        let reduced_vertices = reduced.vertex_count();
        let mut output = mesh_from_polygons(
            &Extracted {
                positions: reduced.positions,
                faces: reduced.triangles.iter().map(|tri| tri.to_vec()).collect(),
            },
            true,
        )
        .ok()?;
        let seam = remap_cycle(&output, &seam, reduced_vertices)?;
        let crease = remap_cycle(&output, &crease, reduced_vertices)?;
        let mut cycle = Vec::with_capacity(seam.len() * 2);
        for (&a, &b) in seam.iter().zip(seam.iter().cycle().skip(1)) {
            // A retained cage edge splits into two real edges at its midpoint.
            let a_neighbors = output.polygon_neighbors(a);
            let b_neighbors = output.polygon_neighbors(b);
            let mut midpoints = a_neighbors.iter().copied().filter(|m| b_neighbors.contains(m));
            let midpoint = midpoints.next()?;
            if midpoints.next().is_some() {
                return None;
            }
            cycle.extend([a, midpoint]);
        }
        if options.snap_to_surface {
            let sources = [source];
            let projector = crate::SurfaceProjector::new(&sources);
            if !guide_pairs::snap_without_flips(&mut output, |mesh| projector.project(mesh)) {
                return None;
            }
        }
        let targets: Vec<_> = arcs
            .iter()
            .zip(arcs.iter().cycle().skip(1))
            .flat_map(|(&start, &end)| [start, start + 0.5 * (end - start).rem_euclid(guide.length)])
            .zip(&cycle)
            .map(|(arc, &vertex)| (vertex as usize, arc.rem_euclid(guide.length)))
            .collect();
        let positions = fit_positions(source, &rays, &output, &guide, &targets, spacing, true)?;
        output.replace_positions(positions);
        if redistribute && options.snap_to_surface {
            relax_rim(source, &mut output, &mut cycle, &crease, spacing, options.sharp_angle_deg);
        }
        if !crate::check_watertight(&output)
            || closed_euler(&output) != source_euler
            || component_tri_sizes(&output).0 != 1
            || !covers_source_samples(source, &output, spacing * 2.0)
        {
            return None;
        }
        Some((output, cycle))
    };

    if guide.length >= 2.0 * spacing {
        let mut triangles = cage.triangles.clone();
        let kept = crate::decimate::thin_loop(&cage.positions, &mut triangles, &seam, |[a, _, b], limit| {
            let span = (arcs[b] - arcs[a]).rem_euclid(guide.length);
            span <= (limit * spacing).min(0.26 * guide.length)
                && guide.follows_arc(
                    arcs[a],
                    span,
                    cage.positions[seam[a] as usize],
                    cage.positions[seam[b] as usize],
                    0.27 * spacing,
                )
        });
        if kept.len() < seam.len() {
            let thinned = Mesh::from_data(mesh_data_from(cage.positions.clone(), triangles));
            let kept_vertices: Vec<_> = kept.iter().map(|&i| seam[i]).collect();
            let kept_arcs: Vec<_> = kept.iter().map(|&i| arcs[i]).collect();
            if let Some(kept) = remap_cycle(&thinned, &kept_vertices, cage.vertex_count()) {
                let mut source_to_cage = vec![None; source.vertex_count()];
                for (new, &old) in thinned.source_vertices().iter().enumerate() {
                    source_to_cage[cage.source_vertices()[old as usize] as usize] = Some(new as u32);
                }
                let crease = nearby_crease_anchors(
                    source,
                    &guide,
                    spacing,
                    options.sharp_angle_deg,
                    (triangle_target / 16).clamp(4, 64),
                )
                .into_iter()
                .filter_map(|vertex| {
                    let v = source_to_cage[vertex as usize]?;
                    (thinned.positions[v as usize] == source.positions[vertex as usize] && !kept.contains(&v))
                        .then_some(v)
                })
                .collect::<Vec<_>>();
                if !crease.is_empty()
                    && let Some(result) = try_cage(&thinned, &kept, &kept_arcs, &crease, true)
                {
                    return Some(result);
                }
                if let Some(result) = try_cage(&thinned, &kept, &kept_arcs, &[], true) {
                    return Some(result);
                }
            }
        }
    }
    // A short loop or a tight corner can need every fitted source vertex.
    try_cage(&cage, &seam, &arcs, &[], false)
}

/// Sample nearby sharp creases along the guide, with priority to corners. These are separate from the locked row, which can
/// run just outside a sharp lip instead of directly on the crease.
fn nearby_crease_anchors(source: &Mesh, guide: &Guide, spacing: f32, sharp: f32, limit: usize) -> Vec<u32> {
    let bounds = Aabb::from_points(guide.segments.iter().map(|segment| segment.from.position));
    let reach_sq = (1.2 * spacing).powi(2);
    let mut candidates = vec![None::<(Vec3, bool, f32)>; source.vertex_count()];
    preview::for_each_crease(source, 1, sharp.clamp(15.0, 90.0).to_radians().cos(), |[a, b], normal| {
        let [p, q] = [a, b].map(|v| source.positions[v as usize]);
        let Some(tangent) = (q - p).try_normalize() else { return };
        for (v, point, direction) in [(a, p, tangent), (b, q, -tangent)] {
            if bounds.distance_sq(point) > reach_sq {
                continue;
            }
            let Some(sample) = guide.nearest(point, normal).filter(|hit| hit.distance_sq <= reach_sq) else { continue };
            match &mut candidates[v as usize] {
                Some((first, corner, _)) => *corner |= first.dot(direction) > -0.866_025_4,
                slot @ None => *slot = Some((direction, false, sample.arc)),
            }
        }
    });
    let mut slots = vec![None; limit];
    for (vertex, sample) in candidates.into_iter().enumerate() {
        let Some((_, corner, arc)) = sample else { continue };
        let section = arc / guide.length * limit as f32;
        let bin = (section as usize).min(limit - 1);
        let score = (section.fract() - 0.5).abs() + if corner { 0.0 } else { 1.0 };
        if slots[bin].is_none_or(|(best, _)| score < best) {
            slots[bin] = Some((score, vertex as u32));
        }
    }
    let mut kept = Vec::new();
    for (_, vertex) in slots.into_iter().flatten() {
        let point = source.positions[vertex as usize];
        if kept.iter().all(|&v| source.positions[v as usize].distance_squared(point) >= (0.4 * spacing).powi(2)) {
            kept.push(vertex);
        }
    }
    kept
}

/// Fair the nearby quads with the fitted row held fixed. Only accept a
/// surface-projected step that improves the neighboring triangles, and
/// keep vertices on the same side of a sharp source crease.
fn relax_rim(source: &Mesh, mesh: &mut Mesh, cycle: &mut Vec<u32>, crease: &[u32], spacing: f32, sharp_angle: f32) {
    let Some(lookup) = SurfaceLookup::new(&source.positions, &source.triangles) else { return };
    let mut near = cycle.to_vec();
    let mut seen = vec![false; mesh.vertex_count()];
    for &vertex in cycle.iter() {
        seen[vertex as usize] = true;
    }
    let mut start = 0;
    for _ in 0..2 {
        let end = near.len();
        for i in start..end {
            for &neighbor in &mesh.polygon_neighbors(near[i]) {
                if !std::mem::replace(&mut seen[neighbor as usize], true) {
                    near.push(neighbor);
                }
            }
        }
        start = end;
    }
    let sharp = sharp_angle.clamp(15.0, 60.0).to_radians().cos();
    let reach = 0.5 * spacing;
    let mut creases = EdgeSet::new();
    preview::for_each_crease(source, 1, sharp, |edge, _| {
        creases.insert(edge);
    });
    let mut crease_targets = vec![None; mesh.vertex_count()];
    if !creases.is_empty() {
        preview::for_each_crease(mesh, 1, sharp, |edge, _| {
            let [a, b] = edge.map(|v| mesh.positions[v as usize]);
            let Some(direction) = (b - a).try_normalize() else { return };
            for vertex in edge.into_iter().filter(|&v| seen[v as usize]) {
                let position = mesh.positions[vertex as usize];
                let target = &mut crease_targets[vertex as usize];
                let best = Cell::new(*target);
                let distance = Cell::new(target.map_or((0.4 * spacing).powi(2), |p| position.distance_squared(p)));
                lookup.any_face_near(position, (0.4 * spacing).powi(2), |[a, b, c]| {
                    for [u, v] in [[a, b], [b, c], [c, a]] {
                        if !creases.contains(&[u.min(v), u.max(v)]) {
                            continue;
                        }
                        let [p, q] = [u, v].map(|v| source.positions[v as usize]);
                        let span = q - p;
                        let Some(tangent) = span.try_normalize() else { continue };
                        if direction.dot(tangent).abs() < 0.866_025_4 {
                            continue;
                        }
                        let point = p + tangent * (position - p).dot(tangent).clamp(0.0, span.length());
                        let error = position.distance_squared(point);
                        if error < distance.get() {
                            distance.set(error);
                            best.set(Some(point));
                        }
                    }
                    false
                });
                *target = best.get();
            }
        });
    }
    let source_normal = |corner: [u32; 3]| {
        let [a, b, c] = corner.map(|v| source.positions[v as usize]);
        (b - a).cross(c - a).normalize_or_zero()
    };
    let mut positions = mesh.positions.clone();
    for _ in 0..4 {
        for &vertex in &near[cycle.len()..] {
            if crease.contains(&vertex) {
                continue;
            }
            let i = vertex as usize;
            let current = positions[i];
            let Some(at) = lookup.closest(current, reach) else { continue };
            let normal = source_normal(at.vertices);
            let neighbors = mesh.polygon_neighbors(vertex);
            let average = neighbors.iter().map(|&v| positions[v as usize]).sum::<Vec3>() / neighbors.len() as f32;
            let delta = average - current;
            let tangent = (delta - delta.dot(normal) * normal).clamp_length_max(spacing);
            let crease = crease_targets[i];
            let candidates = crease.into_iter().chain([0.4, 0.2].into_iter().filter_map(|fraction| {
                let hit = lookup.closest(current + fraction * tangent, reach)?;
                (source_normal(hit.vertices).dot(normal) >= sharp).then(|| hit.sample(&source.positions))
            }));
            for proposed in candidates {
                let mut change =
                    crease.map_or(0.0, |point| 8.0 * (proposed.distance(point) - current.distance(point)) / spacing);
                for face in mesh.vertex_triangles(vertex) {
                    let corners = mesh.triangles[face as usize];
                    let before = corners.map(|v| positions[v as usize]);
                    let center = before.iter().sum::<Vec3>() / 3.0;
                    let reference = lookup.closest(center, spacing).map_or(normal, |hit| source_normal(hit.vertices));
                    let after = corners.map(|v| if v == vertex { proposed } else { positions[v as usize] });
                    let old_normal = (before[1] - before[0]).cross(before[2] - before[0]);
                    let new_normal = (after[1] - after[0]).cross(after[2] - after[0]);
                    if new_normal.dot(old_normal) <= 0.2 * old_normal.length_squared() {
                        change = f32::INFINITY;
                        break;
                    }
                    change += face_penalty(after, new_normal, reference) - face_penalty(before, old_normal, reference);
                }
                if change < -1e-3 {
                    positions[i] = proposed;
                    break;
                }
            }
        }
    }
    mesh.replace_positions(positions);
    let score = |points: [Vec3; 3], normal: Vec3| {
        let center = points.iter().sum::<Vec3>() / 3.0;
        let reference = lookup.closest(center, spacing).map_or(normal.normalize(), |hit| source_normal(hit.vertices));
        face_penalty(points, normal, reference)
    };
    if let Some(updated) = improve_rim_diagonals(mesh, &seen, score)
        && let Some(remapped) = remap_cycle(&updated, cycle, mesh.vertex_count())
    {
        *mesh = updated;
        *cycle = remapped;
    }
}

/// A warped quad can shade very differently across its two diagonals.
/// Choose the split with better-shaped triangles and source-facing
/// normals without changing any real edge or vertex.
fn improve_rim_diagonals(mesh: &Mesh, near: &[bool], score: impl Fn([Vec3; 3], Vec3) -> f32) -> Option<Mesh> {
    let mut diagonals = mesh.quad_diagonals();
    let mut triangles = mesh.triangles.clone();
    let mut changed = false;
    let face = |tri: [u32; 3]| {
        let points @ [a, b, c] = tri.map(|v| mesh.positions[v as usize]);
        (points, (b - a).cross(c - a))
    };
    for (corners, faces) in oxy_mesh::instances::polygons(mesh) {
        let (&[a, b, c, d], &[left, right]) = (corners.as_slice(), faces.as_slice()) else { continue };
        let edge = [a.min(c), a.max(c)];
        if !corners.iter().any(|&v| near[v as usize]) || diagonals.contains(&edge) || mesh.neighbors(a).contains(&c) {
            continue;
        }
        let (left, right) = (left as usize, right as usize);
        let (p, n) = face(triangles[left]);
        let (q, m) = face(triangles[right]);
        let split = [[a, b, c], [a, c, d]];
        let (u, k) = face(split[0]);
        let (v, l) = face(split[1]);
        let normal = n + m;
        if k.dot(normal) > 0.0 && l.dot(normal) > 0.0 && score(u, k) + score(v, l) + 1e-3 < score(p, n) + score(q, m) {
            triangles[left] = split[0];
            triangles[right] = split[1];
            diagonals.remove(&[b.min(d), b.max(d)]);
            diagonals.insert(edge);
            changed = true;
        }
    }
    changed.then(|| mesh_from_triangles_and_diagonals(mesh_data_from(mesh.positions.clone(), triangles), diagonals))
}

fn face_penalty([a, b, c]: [Vec3; 3], cross: Vec3, reference: Vec3) -> f32 {
    let area_twice = cross.length();
    // Inverse triangle mean ratio, plus disagreement with the source
    // normal so a nicer aspect ratio cannot excuse a fold near the rim.
    (a.distance_squared(b) + b.distance_squared(c) + c.distance_squared(a)) / area_twice
        + 4.0 * (1.0 - cross.dot(reference) / area_twice)
}

fn remap_cycle(mesh: &Mesh, cycle: &[u32], original_vertices: usize) -> Option<Vec<u32>> {
    if cycle.is_empty() {
        return Some(Vec::new());
    }
    let mut new_of = vec![u32::MAX; original_vertices];
    for (new, &old) in mesh.source_vertices().iter().enumerate() {
        if let Some(slot) = new_of.get_mut(old as usize) {
            *slot = new as u32;
        }
    }
    cycle
        .iter()
        .map(|&old| {
            let new = new_of[old as usize];
            (new != u32::MAX).then_some(new)
        })
        .collect()
}

fn fit_positions(
    source: &Mesh,
    rays: &RaycastIndex,
    output: &Mesh,
    guide: &Guide,
    targets: &[(usize, f32)],
    spacing: f32,
    shorten_steps: bool,
) -> Option<Vec<Vec3>> {
    let reach = 0.32 * spacing;
    let mut positions = output.positions.clone();
    for &(i, arc) in targets {
        let point = guide.at(arc);
        let hit = rays.first_view_hit(source, point.position + point.normal * reach, -point.normal, 2.0 * reach)?;
        if hit.normal.dot(point.normal) <= 0.15 || hit.point.distance_squared(positions[i]) > spacing * spacing {
            return None;
        }
        positions[i] = hit.point;
    }
    let mut shorten = if shorten_steps { vec![false; positions.len()] } else { Vec::new() };
    let rounds = if shorten_steps { 8 } else { 0 };
    for round in 0..=rounds {
        let mut flipped = false;
        for &(vertex, _) in targets {
            for face in output.vertex_triangles(vertex as u32) {
                let corners = output.triangles[face as usize];
                let [a, b, c] = corners.map(|v| positions[v as usize]);
                let before = output.face_normal_unnormalized(face);
                let alignment = (b - a).cross(c - a).dot(before);
                if !alignment.is_finite() || alignment <= 0.10 * before.length_squared() {
                    if round == rounds {
                        return None;
                    }
                    flipped = true;
                    for v in corners {
                        shorten[v as usize] = true;
                    }
                }
            }
        }
        if !flipped {
            return targets
                .iter()
                .zip(targets.iter().cycle().skip(1))
                .all(|(&(a, start), &(b, end))| {
                    let span = (end - start).rem_euclid(guide.length);
                    positions[a].distance(guide.at(start).position) <= reach
                        && guide.follows_arc(start, span, positions[a], positions[b], reach)
                })
                .then_some(positions);
        }
        // Shorten only moves touching a face that would fold or collapse.
        for &(vertex, _) in targets {
            if std::mem::take(&mut shorten[vertex]) {
                positions[vertex] = output.positions[vertex].lerp(positions[vertex], 0.5);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxy_mesh::primitives;
    use std::collections::HashSet;

    fn assert_curved_recovery(
        source: &Mesh,
        points: &[GuidePoint],
        target_faces: u32,
        euler: i64,
        max_mean_normal_error: f32,
    ) -> Mesh {
        use super::super::{OrientationConstraint, auto_retopo_with_report};

        let options = AutoRetopoOptions {
            target_faces,
            orientation_constraints: points
                .iter()
                .zip(points.iter().cycle().skip(1))
                .map(|(a, b)| OrientationConstraint { position: a.position, direction: b.position - a.position })
                .collect(),
            iterations_per_level: 2,
            prefer_source_mesh: true,
            resample: false,
            ..Default::default()
        };
        let mut output = auto_retopo_with_report(source, options.clone()).unwrap().mesh;
        assert_eq!(fit(source, &mut output, points), Err(Failure::NoFit));
        let (cycle, rebuilt) = fit_preview(source, &mut output, points, &options).unwrap();
        assert!(rebuilt);
        assert!(cycle.len() >= 8);
        assert_eq!(cycle.iter().collect::<HashSet<_>>().len(), cycle.len());
        let (quads, tris) = output.quad_and_triangle_counts();
        assert_eq!(tris, 0);
        assert!(quads.abs_diff(target_faces as usize) <= 3, "{quads} quads");
        assert!(crate::check_watertight(&output));
        assert_eq!(closed_euler(&output), euler);
        let spacing = (surface_area(source) / quads as f32).sqrt();
        let short_edges = cycle
            .iter()
            .zip(cycle.iter().cycle().skip(1))
            .filter(|&(&a, &b)| output.positions[a as usize].distance(output.positions[b as usize]) < 0.35 * spacing)
            .count();
        assert!(short_edges * 2 < cycle.len(), "{short_edges} short edges in a {}-edge loop", cycle.len());
        let mean_error = mean_rim_normal_error(source, &output, &cycle, spacing);
        assert!(mean_error < max_mean_normal_error, "mean source-normal error {mean_error:.1}°");
        for (&a, &b) in cycle.iter().zip(cycle.iter().cycle().skip(1)) {
            assert!(output.polygon_neighbors(a).contains(&b));
            let pa = output.positions[a as usize];
            let pb = output.positions[b as usize];
            for step in 0..=4 {
                let p = pa.lerp(pb, step as f32 / 4.0);
                let distance = points
                    .iter()
                    .zip(points.iter().cycle().skip(1))
                    .map(|(a, b)| segment_distance(p, a.position, b.position))
                    .reduce(f32::min)
                    .unwrap();
                assert!(distance <= spacing * 0.33, "edge is {distance} from the guide");
            }
        }
        for point in points {
            let distance = cycle
                .iter()
                .zip(cycle.iter().cycle().skip(1))
                .map(|(&a, &b)| {
                    segment_distance(point.position, output.positions[a as usize], output.positions[b as usize])
                })
                .reduce(f32::min)
                .unwrap();
            assert!(distance <= spacing * 0.33);
        }
        output
    }

    fn mean_rim_normal_error(source: &Mesh, output: &Mesh, cycle: &[u32], spacing: f32) -> f32 {
        let lookup = SurfaceLookup::new(&source.positions, &source.triangles).unwrap();
        let faces: HashSet<_> = cycle.iter().flat_map(|&v| output.vertex_triangles(v)).collect();
        let error: f32 = faces
            .iter()
            .map(|&face| {
                let [a, b, c] = output.triangles[face as usize].map(|v| output.positions[v as usize]);
                let hit = lookup.closest((a + b + c) / 3.0, spacing).unwrap();
                let [u, v, w] = hit.vertices.map(|v| source.positions[v as usize]);
                let normal = (b - a).cross(c - a).normalize();
                let reference = (v - u).cross(w - u).normalize();
                normal.dot(reference).clamp(-1.0, 1.0).acos().to_degrees()
            })
            .sum();
        error / faces.len() as f32
    }

    fn segment_distance(point: Vec3, start: Vec3, end: Vec3) -> f32 {
        let edge = end - start;
        let t = ((point - start).dot(edge) / edge.length_squared()).clamp(0.0, 1.0);
        point.distance(start + t * edge)
    }

    #[test]
    fn rebuilds_a_closed_loop_around_an_eyelid() {
        let mut head = primitives::quad_sphere(36, 1.0);
        let raised = head
            .positions
            .iter()
            .map(|&p| {
                let r = ((p.x - 0.24) / 0.26).hypot((p.y - 0.20 - 0.25 * (p.x - 0.24)) / 0.12);
                p + Vec3::Z * (0.045 * (-((r - 1.0) / 0.22).powi(2)).exp() * p.z.max(0.0))
            })
            .collect();
        head.replace_positions(raised);
        let eyelid: Vec<_> = (0..64)
            .map(|i| {
                let (y, x) = (std::f32::consts::TAU * i as f32 / 64.0).sin_cos();
                let hit = head.raycast(Vec3::new(0.24 + 0.26 * x, 0.20 + 0.12 * y + 0.065 * x, 3.0), -Vec3::Z).unwrap();
                GuidePoint { position: hit.point, normal: hit.normal }
            })
            .collect();
        assert_curved_recovery(&head, &eyelid, 600, 2, 25.0);
    }

    #[test]
    fn rebuilds_the_loop_without_closing_an_sdf_hole() {
        let source = super::super::handle_tests::sdf_handle();
        let rim: Vec<_> = (0..64)
            .map(|i| {
                let (z, x) = (std::f32::consts::TAU * i as f32 / 64.0).sin_cos();
                let r = 0.57 / x.abs().max(z.abs());
                let hit = source.raycast(Vec3::new(r * x, 3.0, r * z), -Vec3::Y).unwrap();
                GuidePoint { position: hit.point, normal: hit.normal }
            })
            .collect();
        let output = assert_curved_recovery(&source, &rim, 1200, 0, 35.0);
        let spacing = (surface_area(&source) / 1200.0).sqrt();
        let anchors = nearby_crease_anchors(&source, &Guide::new(&rim), spacing, 45.0, 25);
        let kept = anchors
            .iter()
            .filter(|&&vertex| {
                let point = source.positions[vertex as usize];
                output.positions.iter().any(|&p| point.distance_squared(p) < (spacing * 0.001).powi(2))
            })
            .count();
        assert!(kept >= 4 && kept * 2 >= anchors.len(), "retained {kept}/{} crease samples", anchors.len());
        for (x, z) in [(0.0, 0.0), (0.25, -0.25), (-0.25, 0.25)] {
            assert!(output.raycast(Vec3::new(x, 3.0, z), -Vec3::Y).is_none());
        }
    }

    fn latitude(y: f32) -> Vec<GuidePoint> {
        let radius = (1.0 - y * y).sqrt();
        (0..40)
            .map(|i| {
                let (z, x) = (std::f32::consts::TAU * i as f32 / 40.0).sin_cos();
                let position = Vec3::new(radius * x, y, radius * z);
                GuidePoint { position, normal: position }
            })
            .collect()
    }

    #[test]
    fn fits_a_single_connected_quad_edge_loop_on_the_original_surface() {
        let source = primitives::quad_sphere(24, 1.0);
        let mut output = primitives::quad_sphere(8, 1.0);
        let before = output.to_data();
        let start = std::time::Instant::now();
        let cycle = fit(&source, &mut output, &latitude(0.05)).expect("offset equator fits");
        eprintln!("Fit {} locked edges in {:?}", cycle.len(), start.elapsed());
        assert!(cycle.len() >= 16);
        assert_eq!(cycle.iter().collect::<HashSet<_>>().len(), cycle.len());
        assert_eq!(output.triangles, before.triangles);
        assert!(crate::check_watertight(&output));
        for (&a, &b) in cycle.iter().zip(cycle.iter().cycle().skip(1)) {
            assert!(output.polygon_neighbors(a).contains(&b));
            assert!(!output.is_inner_edge([a.min(b), a.max(b)]));
            assert!((output.positions[a as usize].y - 0.05).abs() < 0.01);
        }
        assert!(cycle.iter().any(|&v| output.positions[v as usize] != before.positions[v as usize]));
    }

    #[test]
    fn rejects_open_or_undersized_guides_without_moving_the_result() {
        let source = primitives::quad_sphere(24, 1.0);
        let mut output = primitives::quad_sphere(3, 1.0);
        let before = output.to_data();
        let equator = latitude(0.0);
        let options = AutoRetopoOptions { target_faces: 54, ..Default::default() };
        assert_eq!(fit_preview(&source, &mut output, &equator[..20], &options), Err(Failure::OpenGuide));
        assert_eq!(fit_preview(&source, &mut output, &latitude(0.999), &options), Err(Failure::NoFit));
        assert_eq!(output.to_data(), before);
    }

    #[test]
    fn a_square_guide_keeps_its_corners_on_the_fitted_cycle() {
        let source = primitives::plane(24, 2.0);
        let mut output = primitives::plane(12, 2.0);
        let corners = [
            Vec3::new(-0.47, 0.0, -0.48),
            Vec3::new(0.53, 0.0, -0.48),
            Vec3::new(0.53, 0.0, 0.52),
            Vec3::new(-0.47, 0.0, 0.52),
        ];
        let points: Vec<_> = corners
            .iter()
            .zip(corners.iter().cycle().skip(1))
            .flat_map(|(&a, &b)| {
                (0..6).map(move |i| GuidePoint { position: a.lerp(b, i as f32 / 6.0), normal: Vec3::Y })
            })
            .collect();
        let cycle = fit(&source, &mut output, &points).expect("a row around an offset square");
        for corner in corners {
            assert!(cycle.iter().any(|&v| output.positions[v as usize].distance(corner) < 0.04));
        }
        for (&a, &b) in cycle.iter().zip(cycle.iter().cycle().skip(1)) {
            assert!(output.polygon_neighbors(a).contains(&b));
        }
    }
}
