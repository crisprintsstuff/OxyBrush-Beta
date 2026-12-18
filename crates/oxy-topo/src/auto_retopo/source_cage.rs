use super::{AutoRetopoOptions, Sizing, closed_euler, covers_source_bounds, covers_source_samples, guide_pairs};
use oxy_mesh::Mesh;
use std::borrow::Cow;

pub(super) fn extract(
    source: &Mesh,
    opts: &AutoRetopoOptions,
    spacing: f32,
    sizing: &Sizing<'_>,
    snap: impl Fn(&mut Mesh),
) -> Option<Mesh> {
    let target = (opts.target_faces as usize).max(4);
    let budget = if opts.pure_quad { target / 3 } else { target };
    let budget = budget.clamp(4, source.triangle_count().max(4));
    let euler = closed_euler(source);
    let mut mesh = guide_pairs::extract(source, opts, spacing, sizing, budget)?;
    let faces = |mesh: &Mesh| mesh.triangle_count() - mesh.quad_diagonals_ref().len();
    let count = faces(&mesh);
    let adjusted = (budget.saturating_mul(target).div_ceil(count)).clamp(4, source.triangle_count().max(4));
    if count.abs_diff(target) > (target / 20).max(4)
        && adjusted != budget
        && let Some(next) = guide_pairs::extract(source, opts, spacing, sizing, adjusted)
        && faces(&next).abs_diff(target) < count.abs_diff(target)
    {
        mesh = next;
    }
    if faces(&mesh).abs_diff(target) > (target / 5).max(4)
        || closed_euler(&mesh) != euler
        || (opts.snap_to_surface && !guide_pairs::snap_without_flips(&mut mesh, snap))
        || !covers_source_bounds(source.bounds(), mesh.bounds(), spacing)
        || !covers_source_bounds(mesh.bounds(), source.bounds(), spacing)
        || !covers_source_samples(source, &mesh, spacing * 1.3)
        || !covers_source_samples(&mesh, source, spacing)
    {
        return None;
    }
    // Thin shells can pass proximity checks even when collapse removes much
    // of their material. Reject that loss, as well as an inverted result.
    let volume = enclosed_volume(source);
    ((enclosed_volume(&mesh) - volume).abs() <= volume.abs() * 0.10).then_some(mesh)
}

fn enclosed_volume(mesh: &Mesh) -> f64 {
    let center = mesh.bounds().center().as_dvec3();
    let six_times_volume: f64 = mesh
        .triangles
        .iter()
        .map(|tri| {
            let [a, b, c] = tri.map(|i| mesh.positions[i as usize].as_dvec3() - center);
            a.dot(b.cross(c))
        })
        .sum();
    six_times_volume / 6.0
}

// On an edge-closed mesh the triangles at a vertex form one or more cycles.
// Give coincident, disconnected fans their own vertex before edge collapse.
// This keeps the same surface without treating a point contact as a handle.
pub(super) fn separate_vertex_fans(source: &Mesh) -> Cow<'_, Mesh> {
    let mut copy = None;
    let mut corners = Vec::new();
    let mut visited = Vec::new();
    for vertex in 0..source.vertex_count() as u32 {
        let incident = source.vertex_triangles(vertex);
        if incident.len() < 4 {
            continue;
        }
        corners.clear();
        for face in incident {
            let tri = source.triangles[face as usize];
            let corner = tri.iter().position(|&v| v == vertex).unwrap();
            corners.push((tri[(corner + 1) % 3], tri[(corner + 2) % 3], face as usize, corner));
        }
        corners.sort_unstable_by_key(|entry| entry.0);
        visited.clear();
        visited.resize(corners.len(), false);
        for start in 0..corners.len() {
            if visited[start] {
                continue;
            }
            let replacement = if start == 0 {
                vertex
            } else {
                let (positions, _) = copy.get_or_insert_with(|| (source.positions.clone(), source.triangles.clone()));
                let index = positions.len() as u32;
                positions.push(source.positions[vertex as usize]);
                index
            };
            let mut next = start;
            while !visited[next] {
                visited[next] = true;
                let (_, incoming, face, corner) = corners[next];
                if replacement != vertex
                    && let Some((_, triangles)) = &mut copy
                {
                    triangles[face][corner] = replacement;
                }
                next = corners.binary_search_by_key(&incoming, |entry| entry.0).unwrap();
            }
        }
    }
    match copy {
        Some((positions, triangles)) => Cow::Owned(Mesh::new(positions, triangles)),
        None => Cow::Borrowed(source),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    #[test]
    fn splits_point_contact_without_moving_or_removing_faces() {
        let positions = vec![Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Z, -Vec3::X, -Vec3::Y, -Vec3::Z];
        let faces = vec![[0, 2, 1], [0, 1, 3], [0, 3, 2], [1, 2, 3], [0, 4, 5], [0, 6, 4], [0, 5, 6], [4, 6, 5]];
        let source = Mesh::new(positions, faces);
        assert!(crate::check_watertight(&source));
        assert_eq!(closed_euler(&source), 3);
        let separated = separate_vertex_fans(&source);
        assert_eq!(separated.vertex_count(), 8);
        assert_eq!(separated.triangle_count(), source.triangle_count());
        assert_eq!(closed_euler(&separated), 4);
        assert!(crate::check_watertight(&separated));
        assert_eq!(separated.signed_volume(), source.signed_volume());
        assert!(matches!(separate_vertex_fans(&separated), Cow::Borrowed(_)));
    }

    #[test]
    fn source_cage_keeps_a_closed_handle_at_the_requested_budget() {
        let source = oxy_mesh::primitives::torus(64, 32, 1.0, 0.32);
        let opts = AutoRetopoOptions { target_faces: 900, ..Default::default() };
        let area = super::super::surface_area(&source);
        let spacing = (4.0 * area / opts.target_faces as f32).sqrt();
        let sizing = Sizing::new(&source, true, area, &opts);
        let sources = [&source];
        let projector = crate::SurfaceProjector::new(&sources);
        let out = extract(&source, &opts, spacing, &sizing, |mesh| projector.project(mesh)).unwrap();
        let (quads, triangles) = out.quad_and_triangle_counts();
        assert!((720..=1080).contains(&quads), "{quads} quads");
        assert_eq!(triangles, 0);
        assert!(crate::check_watertight(&out));
        assert_eq!(closed_euler(&out), 0);
        assert!(out.raycast(Vec3::Y * 3.0, Vec3::NEG_Y).is_none());
    }
}
