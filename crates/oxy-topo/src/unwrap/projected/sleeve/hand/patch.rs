//! Try opening a side branch that did not fit in the outline chart.

use super::hinted;
use crate::unwrap::projected::Neighbors;
use crate::uv_cut::UvCutTopology;
use glam::DVec3;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashSet};

pub(super) fn seam(
    mesh: &UvCutTopology,
    neighbors: &[Neighbors],
    points: &[DVec3],
    border: &HashSet<usize>,
    fraction: &[f64],
    chart: &[(usize, [glam::DVec2; 3])],
    existing: &[[u32; 2]],
) -> Option<Vec<[u32; 2]>> {
    let mut accepted = vec![false; fraction.len()];
    for &(face, _) in chart {
        accepted[face] = true;
    }
    let mut dropped = Vec::new();
    hinted::visit_components(
        neighbors,
        |face| !accepted[face] && fraction[face] >= 0.58,
        |_, _, _| true,
        |faces| {
            if faces.len() > dropped.len() && faces.iter().any(|&f| fraction[f] < 0.74) {
                dropped.clear();
                dropped.extend_from_slice(faces);
            }
        },
    );
    if dropped.len() < 40 {
        return None;
    }

    let mut edges = vec![Vec::new(); points.len()];
    let mut in_patch = vec![false; points.len()];
    let mut in_chart = vec![false; points.len()];
    for &face in &dropped {
        for v in mesh.triangles[face] {
            in_patch[v] = true;
        }
    }
    for &(face, _) in chart {
        for v in mesh.triangles[face] {
            in_chart[v] = true;
        }
    }
    for triangle in &mesh.triangles {
        for i in 0..3 {
            let a = triangle[i];
            let b = triangle[(i + 1) % 3];
            if a < b {
                let weight = (points[a].distance(points[b]) * 1e7).round().max(1.0) as u64;
                edges[a].push((b, weight));
                edges[b].push((a, weight));
            }
        }
    }
    let seam_vertices: HashSet<_> = existing.iter().flatten().copied().collect();
    let on_seam = |v: usize| seam_vertices.contains(&mesh.source_vertices[v]);
    // Find the tip of the excluded lobe by distance from where it still
    // touches the arm. Then connect it to the existing slit, favoring edges
    // in the excluded patch so the opening stays off the rest of the arm.
    let contact = (0..points.len()).filter(|&v| in_patch[v] && in_chart[v]);
    let (inside, _) = distances(&edges, contact, |_, v| in_patch[v].then_some(1));
    let (access, next) = distances(&edges, (0..points.len()).filter(|&v| on_seam(v)), |u, v| {
        (!border.contains(&v)).then_some(if in_patch[u] && in_patch[v] { 1 } else { 4 })
    });
    let peak = (0..points.len())
        .filter(|&v| in_patch[v] && !in_chart[v] && !on_seam(v) && inside[v] != u64::MAX && access[v] != u64::MAX)
        .max_by_key(|&v| inside[v])?;
    let path: Vec<_> = std::iter::successors(Some(peak), |&v| next[v]).collect();
    (path.len() > 2)
        .then(|| path.windows(2).map(|e| [mesh.source_vertices[e[0]], mesh.source_vertices[e[1]]]).collect())
}

fn distances(
    edges: &[Vec<(usize, u64)>],
    seeds: impl IntoIterator<Item = usize>,
    cost: impl Fn(usize, usize) -> Option<u64>,
) -> (Vec<u64>, Vec<Option<usize>>) {
    let mut distance = vec![u64::MAX; edges.len()];
    let mut parent = vec![None; edges.len()];
    let mut queue = BinaryHeap::new();
    for v in seeds {
        distance[v] = 0;
        queue.push(Reverse((0, v)));
    }
    while let Some(Reverse((d, v))) = queue.pop() {
        if distance[v] != d {
            continue;
        }
        for &(next, length) in &edges[v] {
            let Some(weight) = cost(v, next) else { continue };
            let d = d.saturating_add(length.saturating_mul(weight));
            if d < distance[next] {
                distance[next] = d;
                parent[next] = Some(v);
                queue.push(Reverse((d, next)));
            }
        }
    }
    (distance, parent)
}
