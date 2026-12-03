//! Closed, topology-aware cross sections of a triangulated surface.

use crate::{Mesh, Vec3};
use std::collections::{HashMap, HashSet};

/// Cut the visible surface at a plane through `anchor` and resample the
/// closed section nearest the anchor. Open or branched sections cannot
/// define a ring. Start the ring near the anchor so repeated cuts have a
/// useful initial alignment.
pub fn ring(mesh: &Mesh, anchor: Vec3, normal: Vec3, count: usize) -> Option<Vec<Vec3>> {
    let (points, edge, parameter) = section(mesh, anchor, normal)?;
    sample_ring(points, edge, parameter, count)
}

pub enum Section {
    Closed(Vec<Vec3>),
    Mirrored(Vec<Vec3>),
}

/// On a centered section, sample the side under the pointer and reflect it.
/// The returned ring has its two shared seam vertices at 0 and len / 2.
/// A section wholly to one side of the plane still produces a closed ring.
pub fn mirrored_ring(
    mesh: &Mesh,
    anchor: Vec3,
    normal: Vec3,
    count: usize,
    mirror_x: f32,
    tolerance: f32,
) -> Option<Section> {
    let (points, edge, parameter) = section(mesh, anchor, normal)?;
    let first = points[edge].lerp(points[(edge + 1) % points.len()], parameter);
    let side = if first.x < mirror_x - tolerance { -1.0 } else { 1.0 };
    let distance = |p: Vec3| {
        let x = p.x - mirror_x;
        if x.abs() <= tolerance { 0.0 } else { side * x }
    };
    if !points.iter().any(|&p| distance(p) < 0.0) || !points.iter().any(|&p| distance(p) > 0.0) {
        return sample_ring(points, edge, parameter, count).map(Section::Closed);
    }

    let n = points.len();
    let before = |i| (i + n - 1) % n;
    let after = |i| (i + 1) % n;
    let mut starts = (0..n).filter(|&i| distance(points[i]) > 0.0 && distance(points[before(i)]) <= 0.0);
    let mut at = starts.next()?;
    // More than one arc on the chosen side would introduce additional seam
    // crossings. A single tube can only join cleanly at two seam vertices.
    if starts.next().is_some() || count < 4 {
        return None;
    }
    let seam = |a: Vec3, b: Vec3| {
        let da = distance(a);
        let db = distance(b);
        let mut point = a.lerp(b, da / (da - db));
        point.x = mirror_x;
        point
    };
    let mut path = vec![seam(points[before(at)], points[at])];
    while distance(points[at]) > 0.0 {
        path.push(points[at]);
        at = after(at);
    }
    path.push(seam(points[before(at)], points[at]));
    let segments = count.div_ceil(2);
    let half = sample_path(path, segments, true)?;
    let other: Vec<_> = half[1..segments].iter().rev().map(|p| Vec3::new(2.0 * mirror_x - p.x, p.y, p.z)).collect();
    Some(Section::Mirrored(half.into_iter().chain(other).collect()))
}

fn section(mesh: &Mesh, anchor: Vec3, normal: Vec3) -> Option<(Vec<Vec3>, usize, f32)> {
    let normal = normal.try_normalize()?;
    if !anchor.is_finite() {
        return None;
    }
    let mut points = Vec::new();
    let mut nodes = HashMap::new();
    let mut edges = HashSet::new();
    let mut neighbors: Vec<Vec<usize>> = Vec::new();
    for chunk in &mesh.chunks {
        let half_span = 0.5 * chunk.aabb.extent().dot(normal.abs());
        if (chunk.aabb.center() - anchor).dot(normal).abs() > half_span {
            continue;
        }
        for face in chunk.triangles.clone() {
            if mesh.hidden()[face as usize] {
                continue;
            }
            let tri = mesh.triangles[face as usize];
            let p = tri.map(|v| mesh.positions[v as usize]);
            let d = p.map(|p| (p - anchor).dot(normal));
            let cut: Vec<_> = [(0, 1), (1, 2), (2, 0)]
                .into_iter()
                .filter(|&(a, b)| (d[a] < 0.0) != (d[b] < 0.0))
                .map(|(a, b)| {
                    // When a cut hits a vertex exactly, all incident edges
                    // meet at the same node.
                    let key = if d[a] == 0.0 {
                        [tri[a]; 2]
                    } else if d[b] == 0.0 {
                        [tri[b]; 2]
                    } else {
                        [tri[a].min(tri[b]), tri[a].max(tri[b])]
                    };
                    *nodes.entry(key).or_insert_with(|| {
                        let i = points.len();
                        points.push(p[a].lerp(p[b], d[a] / (d[a] - d[b])));
                        neighbors.push(Vec::new());
                        i
                    })
                })
                .collect();
            if let [a, b] = *cut.as_slice()
                && a != b
                && edges.insert([a.min(b), a.max(b)])
            {
                neighbors[a].push(b);
                neighbors[b].push(a);
            }
        }
    }

    let mut seen = vec![false; points.len()];
    let mut nearest = None;
    for start in 0..points.len() {
        if seen[start] || neighbors[start].len() != 2 {
            continue;
        }
        let mut order = Vec::new();
        let (mut prev, mut at) = (start, neighbors[start][0]);
        loop {
            if seen[at] || neighbors[at].len() != 2 {
                break;
            }
            seen[at] = true;
            order.push(points[at]);
            if at == start {
                let (edge, distance, parameter) = nearest_segment(&order, anchor);
                if nearest.as_ref().is_none_or(|&(_, old, _, _)| distance < old) {
                    nearest = Some((order, distance, edge, parameter));
                }
                break;
            }
            let next = if neighbors[at][0] == prev { neighbors[at][1] } else { neighbors[at][0] };
            (prev, at) = (at, next);
        }
    }
    let (contour, distance, edge, parameter) = nearest?;
    // The pointer hit the source on this plane. Don't jump from an open
    // section beneath it to an unrelated closed section elsewhere.
    let tolerance = (mesh.bounds().extent().max_element() * 1e-4).max(1e-6);
    if distance > tolerance * tolerance {
        return None;
    }
    Some((contour, edge, parameter))
}

fn sample_ring(mut contour: Vec<Vec3>, edge: usize, parameter: f32, count: usize) -> Option<Vec<Vec3>> {
    if count < 3 {
        return None;
    }
    contour.rotate_left(edge);
    let first = contour[0].lerp(contour[1], parameter);
    contour.rotate_left(1);
    let mut path = Vec::with_capacity(contour.len() + 2);
    path.push(first);
    path.extend(contour);
    path.push(first);
    sample_path(path, count, false)
}

fn nearest_segment(points: &[Vec3], at: Vec3) -> (usize, f32, f32) {
    points
        .iter()
        .zip(points.iter().cycle().skip(1))
        .enumerate()
        .map(|(index, (&a, &b))| {
            let delta = b - a;
            let t =
                if delta == Vec3::ZERO { 0.0 } else { ((at - a).dot(delta) / delta.length_squared()).clamp(0.0, 1.0) };
            (index, a.lerp(b, t).distance_squared(at), t)
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .expect("closed contour")
}

fn sample_path(mut path: Vec<Vec3>, segments: usize, keep_end: bool) -> Option<Vec<Vec3>> {
    path.dedup();
    let mut distances = Vec::with_capacity(path.len());
    distances.push(0.0);
    for segment in path.windows(2) {
        distances.push(distances.last()? + segment[0].distance(segment[1]));
    }
    let length = *distances.last()?;
    if length <= f32::EPSILON || !length.is_finite() {
        return None;
    }
    let mut index = 0;
    let mut points: Vec<_> = (0..segments)
        .map(|i| {
            let distance = length * (i as f32 / segments as f32);
            while index + 2 < distances.len() && distances[index + 1] <= distance {
                index += 1;
            }
            let t = (distance - distances[index]) / (distances[index + 1] - distances[index]);
            path[index].lerp(path[index + 1], t)
        })
        .collect();
    if keep_end {
        points.push(*path.last()?);
    }
    Some(points)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitives;

    #[test]
    fn selects_nearest_closed_shell_and_samples_at_the_cut() {
        let mesh = primitives::icosphere(3, 1.0);
        let mut positions = mesh.positions.clone();
        let n = positions.len() as u32;
        positions.extend(mesh.positions.iter().map(|p| *p + 3.0 * Vec3::X));
        let triangles = mesh.triangles.iter().copied().chain(mesh.triangles.iter().map(|t| t.map(|v| v + n))).collect();
        let mesh = Mesh::new(positions, triangles);
        let anchor = mesh.raycast(Vec3::new(3.0, 0.13, 3.0), Vec3::NEG_Z).unwrap().point;
        let points = ring(&mesh, anchor, Vec3::Y, 12).unwrap();
        assert_eq!(points.len(), 12);
        assert!(points[0].distance(anchor) < 0.02);
        assert!(points.iter().all(|p| (p.y - anchor.y).abs() < 1e-5 && p.x > 1.9));
        let lengths: Vec<_> = points.iter().zip(points.iter().cycle().skip(1)).map(|(&a, &b)| a.distance(b)).collect();
        assert!(lengths.iter().all(|&x| (x - lengths[0]).abs() < 0.015), "{lengths:?}");
    }

    #[test]
    fn centered_sections_reflect_the_selected_side_with_two_shared_seam_points() {
        let source = primitives::icosphere(3, 1.0);
        let center = 1.25;
        let positions = source
            .positions
            .into_iter()
            .map(|mut p| {
                p.x *= if p.x > 0.0 { 1.4 } else { 0.6 };
                p.x += center;
                p
            })
            .collect();
        let mesh = Mesh::new(positions, source.triangles);
        let anchor = mesh.raycast(Vec3::new(center + 0.4, 0.17, 3.0), Vec3::NEG_Z).unwrap().point;
        let Some(Section::Mirrored(points)) = mirrored_ring(&mesh, anchor, Vec3::Y, 13, center, 1e-4) else {
            panic!("expected a reflected ring")
        };
        assert_eq!(points.len(), 14);
        assert_eq!(points[0].x, center);
        assert_eq!(points[7].x, center);
        for i in 1..7 {
            assert!(points[i].x > center);
            let reflected = Vec3::new(2.0 * center - points[i].x, points[i].y, points[i].z);
            assert_eq!(points[14 - i], reflected);
        }
        assert!(points.iter().any(|p| p.x < center - 1.0), "the narrower side was replaced by the drawn side");
        assert!(points.iter().all(|p| (p.y - anchor.y).abs() <= 1e-5));
    }

    #[test]
    fn sections_away_from_the_mirror_plane_keep_their_closed_ring() {
        let mesh = primitives::icosphere(3, 1.0);
        let anchor = mesh.raycast(Vec3::new(0.15, 0.19, 3.0), Vec3::NEG_Z).unwrap().point;
        let Some(Section::Closed(points)) = mirrored_ring(&mesh, anchor, Vec3::Y, 11, 2.0, 1e-4) else {
            panic!("expected the original closed ring")
        };
        assert_eq!(points, ring(&mesh, anchor, Vec3::Y, 11).unwrap());
    }

    #[test]
    fn open_or_hidden_sections_do_not_form_rings() {
        let plane = primitives::plane(6, 2.0);
        assert!(ring(&plane, Vec3::ZERO, Vec3::X, 8).is_none());
        let mut mesh = primitives::icosphere(2, 1.0);
        mesh.set_hidden(mesh.triangles.iter().map(|tri| mesh.positions[tri[0] as usize].x < -0.25).collect());
        assert!(ring(&mesh, Vec3::Z, Vec3::Y, 8).is_none());
        assert!(mirrored_ring(&mesh, Vec3::Z, Vec3::Y, 8, 0.0, 1e-4).is_none());
    }
}
