//! Match coarse quad rows to nearby source creases and fit their descendants.

use super::preview;
use crate::transfer::SurfaceLookup;
use glam::Vec3;
use oxy_mesh::{
    Mesh, hard_edges,
    retopo::{Cage, edge_key},
};
use std::collections::HashMap;

type Edge = [u32; 2];
pub(super) type CreaseRow = (Edge, u32);

pub(super) struct Creases<'a> {
    positions: &'a [Vec3],
    lookup: SurfaceLookup<'a>,
    chains: HashMap<Edge, u32>,
    reach: f32,
}

impl<'a> Creases<'a> {
    pub(super) fn new(source: &'a Mesh, reach: f32, angle: f32) -> Option<Self> {
        let angle = hard_edges::clamp_split_angle(angle);
        if angle >= 180.0 {
            return None;
        }
        let mut neighbors = HashMap::<u32, Vec<u32>>::new();
        preview::for_each_crease(source, 1, angle.to_radians().cos(), |[a, b], _| {
            neighbors.entry(a).or_default().push(b);
            neighbors.entry(b).or_default().push(a);
        });
        if neighbors.is_empty() {
            return None;
        }
        // Group adjacent source segments so a row stays attached to the
        // feature it was fitted to, even where another crease comes close.
        let mut chains = HashMap::new();
        let mut stack = Vec::new();
        let mut seeds: Vec<_> = neighbors.keys().copied().collect();
        seeds.sort_unstable();
        for seed in seeds {
            stack.push(seed);
            while let Some(a) = stack.pop() {
                let Some(adjacent) = neighbors.remove(&a) else { continue };
                for b in adjacent {
                    chains.insert(edge_key(a, b), seed);
                    stack.push(b);
                }
            }
        }
        let crease_faces: Vec<_> = source
            .triangles
            .iter()
            .copied()
            .filter(|&[a, b, c]| {
                [[a, b], [b, c], [c, a]].map(|[u, v]| [u.min(v), u.max(v)]).iter().any(|edge| chains.contains_key(edge))
            })
            .collect();
        let lookup = SurfaceLookup::new(&source.positions, &crease_faces)?;
        Some(Self { positions: &source.positions, lookup, chains, reach })
    }

    pub(super) fn match_rows(&self, cage: &mut Cage) -> Vec<CreaseRow> {
        let mut rows = Vec::new();
        for edge @ [a, b] in cage.edges() {
            let [start, end] = edge.map(|v| cage.positions[v as usize]);
            let Some(direction) = (end - start).try_normalize() else { continue };
            let Some((_, chain)) = self.nearest(start.midpoint(end), direction, None) else { continue };
            if self.nearest(start, direction, Some(chain)).is_some()
                && self.nearest(end, direction, Some(chain)).is_some()
            {
                cage.set_crease(a, b, 1.0);
                rows.push((edge, chain));
            }
        }
        rows
    }

    pub(super) fn align_targets(&self, positions: &[Vec3], rows: &[CreaseRow], targets: &mut [Vec3]) {
        let mut distance = vec![f32::INFINITY; positions.len()];
        for &(edge, chain) in rows {
            let [start, end] = edge.map(|v| positions[v as usize]);
            let Some(direction) = (end - start).try_normalize() else { continue };
            for vertex in edge.map(|v| v as usize) {
                let p = positions[vertex];
                if let Some((target, _)) = self.nearest(p, direction, Some(chain)) {
                    let dist = p.distance_squared(target);
                    if dist < distance[vertex] {
                        targets[vertex] = target;
                        distance[vertex] = dist;
                    }
                }
            }
        }
    }

    // Fit nearby polygon edges to the missed source segments. Existing sharp
    // faces stay fixed, and both ends of a new row must reach the same chain.
    pub(super) fn recover_targets(
        &self,
        mesh: &Mesh,
        misses: &[preview::MissedEdge],
        fixed: &[bool],
    ) -> Option<Vec<Vec3>> {
        let lookup = SurfaceLookup::new(&mesh.positions, &mesh.triangles)?;
        let reach_sq = self.reach.powi(2);
        let mut targets = mesh.positions.clone();
        let mut distances = vec![f32::INFINITY; mesh.vertex_count()];
        let mut changed = false;
        for miss in misses {
            let [start, end] = miss.points;
            let middle = start.midpoint(end);
            let Some(along) = (end - start).try_normalize() else { continue };
            let Some((_, chain)) = self.nearest(middle, along, None) else { continue };
            let mut best = None;
            lookup.any_face_near(middle, reach_sq, |[a, b, c]| {
                for edge in [[a, b], [b, c], [c, a]].map(|[a, b]| edge_key(a, b)) {
                    if mesh.is_inner_edge(edge) || edge.iter().all(|&v| fixed[v as usize]) {
                        continue;
                    }
                    let [a, b] = edge.map(|v| mesh.positions[v as usize]);
                    let span = b - a;
                    let Some(tangent) = span.try_normalize() else { continue };
                    let alignment = tangent.dot(along).abs();
                    if alignment < 0.78 {
                        continue;
                    }
                    let along_edge = (middle - a).dot(tangent).clamp(0.0, span.length());
                    let gap = middle.distance_squared(a + tangent * along_edge);
                    if gap >= reach_sq {
                        continue;
                    }
                    let Some((pa, _)) = self.nearest(a, tangent, Some(chain)) else { continue };
                    let Some((pb, _)) = self.nearest(b, tangent, Some(chain)) else { continue };
                    if (pb - pa).dot(tangent) < span.length() * 0.45 {
                        continue;
                    }
                    let score =
                        gap + (a.distance_squared(pa) + b.distance_squared(pb)) * 0.25 + reach_sq * (1.0 - alignment);
                    if best.is_none_or(|(prev, key, _)| (score, edge) < (prev, key)) {
                        best = Some((score, edge, [pa, pb]));
                    }
                }
                false
            });
            if let Some((score, edge, points)) = best {
                for (v, p) in edge.map(|v| v as usize).into_iter().zip(points) {
                    if !fixed[v] && score < distances[v] {
                        changed |= mesh.positions[v] != p;
                        targets[v] = p;
                        distances[v] = score;
                    }
                }
            }
        }
        changed.then_some(targets)
    }

    fn nearest(&self, p: Vec3, direction: Vec3, wanted: Option<u32>) -> Option<(Vec3, u32)> {
        let reach_sq = self.reach * self.reach;
        let mut best = None;
        let mut best_dist = reach_sq;
        self.lookup.any_face_near(p, reach_sq, |[a, b, c]| {
            for [u, v] in [[a, b], [b, c], [c, a]] {
                let edge = edge_key(u, v);
                let Some(&chain) = self.chains.get(&edge) else { continue };
                if wanted.is_some_and(|wanted| wanted != chain) {
                    continue;
                }
                let [a, b] = edge.map(|v| self.positions[v as usize]);
                let span = b - a;
                let Some(tangent) = span.try_normalize() else { continue };
                if tangent.dot(direction).abs() < preview::MIN_ALIGNMENT {
                    continue;
                }
                let target = a + tangent * (p - a).dot(tangent).clamp(0.0, span.length());
                let dist = p.distance_squared(target);
                if dist < best_dist {
                    best = Some((target, chain));
                    best_dist = dist;
                }
            }
            false
        });
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxy_mesh::{catmull_clark, primitives, retopo::Face};

    #[test]
    fn an_aligned_row_tracks_a_crease_through_subdivision() {
        let source = primitives::cube(4, 1.0);
        let creases = Creases::new(&source, 0.12, 45.0).unwrap();
        let mut cage = Cage {
            positions: vec![
                Vec3::new(-0.35, 0.48, 0.47),
                Vec3::new(0.35, 0.48, 0.47),
                Vec3::new(0.35, 0.2, 0.47),
                Vec3::new(-0.35, 0.2, 0.47),
            ],
            faces: vec![Face::new(vec![0, 1, 2, 3])],
            ..Default::default()
        };
        let mut rows = creases.match_rows(&mut cage);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, [0, 1]);
        let chain = rows[0].1;
        let dense = catmull_clark::subdivide_with_edge_tracks(&cage, &mut rows);
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|&(_, id)| id == chain));

        let mut targets = dense.positions.clone();
        creases.align_targets(&dense.positions, &rows, &mut targets);
        for ([a, b], _) in rows {
            for vertex in [a, b] {
                let point = targets[vertex as usize];
                assert!((point.y - 0.5).abs() < 1e-6);
                assert!((point.z - 0.5).abs() < 1e-6);
            }
        }
        assert_eq!(targets[2], dense.positions[2]);
    }
}
