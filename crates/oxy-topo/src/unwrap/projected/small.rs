//! Attach small fragments along a shared border without refitting their neighbors.

use glam::{DVec2, Vec3};
use std::collections::HashMap;

use super::{Neighbors, ProjectionGrid, curved};
use crate::unwrap::conformal;
use crate::uv_cut::UvCutTopology;

const MAX_FRAGMENT_FACES: usize = 24;

#[derive(Default)]
struct Border {
    length: f64,
    marked: bool,
}

pub(super) struct Reattached {
    pub labels: Vec<usize>,
    pub corners: Vec<[DVec2; 3]>,
}

pub(super) fn reattach(
    positions: &[Vec3],
    triangles: &[[u32; 3]],
    neighbors: &[Neighbors],
    labels: &[usize],
    corners: &[[DVec2; 3]],
) -> Option<Reattached> {
    let mut groups = vec![Vec::new(); labels.iter().max()? + 1];
    for (face, &group) in labels.iter().enumerate() {
        groups[group].push(face);
    }
    let mut pending: Vec<_> = groups
        .iter()
        .enumerate()
        .filter_map(|(group, faces)| (1..=MAX_FRAGMENT_FACES).contains(&faces.len()).then_some(group))
        .collect();
    if pending.is_empty() {
        return None;
    }
    let mut labels = labels.to_vec();
    let mut corners = corners.to_vec();
    let mut grids = HashMap::new();
    let mut overlap_work = triangles.len().saturating_mul(32).min(4_000_000);
    let mut solve_work = triangles.len().saturating_mul(8).min(500_000);
    let mut changed = false;
    // A first join can expose a shared edge to the next fragment. The
    // recipient charts stay fixed in both passes and keep their spatial grids.
    for _ in 0..2 {
        let mut joined = false;
        pending.retain(|&group| {
            let faces = &groups[group];
            let mut borders = HashMap::<usize, Border>::new();
            for &face in faces {
                for (side, link) in neighbors[face].iter().enumerate() {
                    let Some(link) = link else { continue };
                    let target = labels[link.face];
                    if groups[target].len() > MAX_FRAGMENT_FACES {
                        let border = borders.entry(target).or_default();
                        let edge = triangles[face];
                        border.length += positions[edge[side] as usize]
                            .as_dvec3()
                            .distance(positions[edge[(side + 1) % 3] as usize].as_dvec3());
                        border.marked |= link.marked;
                    }
                }
            }
            let mut candidates: Vec<_> = borders.into_iter().filter(|(_, border)| !border.marked).collect();
            candidates
                .sort_unstable_by(|(a, left), (b, right)| right.length.total_cmp(&left.length).then_with(|| a.cmp(b)));
            for (target, _) in candidates {
                if overlap_work == 0 {
                    break;
                }
                let grid = grids.entry(target).or_insert_with(|| chart_grid(&groups[target], &corners));
                let fits =
                    |patch: &[[DVec2; 3]]| patch.iter().all(|&uv| grid.fits(uv, &mut overlap_work) == Some(true));
                let source = Patch { positions, triangles, neighbors, labels: &labels, corners: &corners };
                let Some(patch) = source.fit(faces, target, &mut solve_work, fits) else {
                    continue;
                };
                for (&face, uv) in faces.iter().zip(patch) {
                    grid.push(uv);
                    labels[face] = target;
                    corners[face] = uv;
                }
                joined = true;
                return false;
            }
            true
        });
        changed |= joined;
        if !joined || overlap_work == 0 || pending.is_empty() {
            break;
        }
    }
    changed.then_some(Reattached { labels, corners })
}

fn chart_grid(faces: &[usize], corners: &[[DVec2; 3]]) -> ProjectionGrid {
    let area: f64 = faces
        .iter()
        .map(|&face| {
            let [a, b, c] = corners[face];
            (b - a).perp_dot(c - a)
        })
        .sum();
    let mut grid = ProjectionGrid::new(2.0 / (area / faces.len() as f64).sqrt());
    for &face in faces {
        grid.push(corners[face]);
    }
    grid
}

struct Patch<'a> {
    positions: &'a [Vec3],
    triangles: &'a [[u32; 3]],
    neighbors: &'a [Neighbors],
    labels: &'a [usize],
    corners: &'a [[DVec2; 3]],
}

impl Patch<'_> {
    fn fit(
        &self,
        faces: &[usize],
        target: usize,
        work: &mut usize,
        mut fits: impl FnMut(&[[DVec2; 3]]) -> bool,
    ) -> Option<Vec<[DVec2; 3]>> {
        let source: Vec<_> = faces.iter().map(|&face| self.triangles[face]).collect();
        let cut = UvCutTopology::from_seams(&source, &[])?;
        let points: Vec<_> =
            cut.source_vertices.iter().map(|&vertex| self.positions[vertex as usize].as_dvec3()).collect();
        let mut placed = vec![[None; 2]; points.len()];
        for (&face, &local) in faces.iter().zip(&cut.triangles) {
            for (side, (vertex, uv)) in local.into_iter().zip(self.corners[face]).enumerate() {
                set_position(&mut placed[vertex][1], uv)?;
                if let Some(link) = self.neighbors[face][side]
                    && self.labels[link.face] == target
                {
                    let opposite = usize::from(link.side);
                    set_position(&mut placed[vertex][0], self.corners[link.face][(opposite + 1) % 3])?;
                    set_position(&mut placed[local[(side + 1) % 3]][0], self.corners[link.face][opposite])?;
                }
            }
        }
        let initial = curved::fit_border(&placed)?;
        let mut accept = |uv: &[DVec2]| {
            if !curved::valid_chart(&points, &cut.triangles, uv) {
                return None;
            }
            let patch: Vec<_> = cut.triangles.iter().map(|face| face.map(|vertex| uv[vertex])).collect();
            fits(&patch).then_some(patch)
        };
        if let Some(patch) = accept(&initial) {
            return Some(patch);
        }
        if *work == 0 {
            return None;
        }
        let fixed: Vec<_> = placed.iter().map(|p| p[0].is_some()).collect();
        let solved = conformal::solve_with_limit(&points, &cut.triangles, initial, &fixed, 64, work)?;
        accept(&solved)
    }
}

fn set_position(slot: &mut Option<DVec2>, point: DVec2) -> Option<()> {
    if slot.is_some_and(|old| old != point) {
        return None;
    }
    *slot = Some(point);
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unwrap::projected::adjacency;

    fn strip() -> (Vec<Vec3>, Vec<[u32; 3]>) {
        let points = (0..=14).flat_map(|x| [Vec3::new(x as f32, 0.0, 0.0), Vec3::new(x as f32, 1.0, 0.0)]).collect();
        let faces = (0..28).step_by(2).flat_map(|i| [[i, i + 2, i + 1], [i + 1, i + 2, i + 3]]).collect();
        (points, faces)
    }

    fn separated_layout(positions: &[Vec3], triangles: &[[u32; 3]]) -> (Vec<usize>, Vec<[DVec2; 3]>) {
        triangles
            .iter()
            .enumerate()
            .map(|(face, triangle)| {
                let fragment = usize::from((26..28).contains(&face));
                let offset = DVec2::splat((fragment * 32) as f64);
                (fragment, triangle.map(|v| positions[v as usize].as_dvec3().truncate() + offset))
            })
            .unzip()
    }

    #[test]
    fn reconnects_a_fragment_and_keeps_the_recipient_uvs_exactly_fixed() {
        let (positions, triangles) = strip();
        let (labels, corners) = separated_layout(&positions, &triangles);
        let neighbors = adjacency(&triangles, &[]);
        let result = reattach(&positions, &triangles, &neighbors, &labels, &corners).unwrap();
        assert_eq!(result.labels, vec![0; 28]);
        assert_eq!(result.corners[..26], corners[..26]);
        for (&before, &after) in corners[26..].iter().zip(&result.corners[26..]) {
            assert_eq!(after, before.map(|p| p - DVec2::splat(32.0)));
        }
    }

    #[test]
    fn a_marked_join_and_an_overlapping_join_leave_the_fragment_separate() {
        let (mut positions, mut triangles) = strip();
        let (labels, corners) = separated_layout(&positions, &triangles);
        let neighbors = adjacency(&triangles, &[[26, 27]]);
        assert!(reattach(&positions, &triangles, &neighbors, &labels, &corners).is_none());

        let blocker = triangles[26].map(|v| positions[v as usize] + Vec3::Z);
        let first = positions.len() as u32;
        positions.extend(blocker);
        triangles.push([first, first + 1, first + 2]);
        let (labels, corners) = separated_layout(&positions, &triangles);
        let neighbors = adjacency(&triangles, &[]);
        assert!(reattach(&positions, &triangles, &neighbors, &labels, &corners).is_none());
    }
}
