//! Choose nearby integer translations that keep pinned chart triangles oriented.

use super::{Grid, Transform, UvSeamTransition, loops::Routing, unfold::MIN_AREA};
use crate::uv_cut::UvCutTopology;
use glam::DVec2;

const DIRECTIONS: [DVec2; 8] = [
    DVec2::X,
    DVec2::NEG_X,
    DVec2::Y,
    DVec2::NEG_Y,
    DVec2::ONE,
    DVec2::NEG_ONE,
    DVec2::new(1.0, -1.0),
    DVec2::new(-1.0, 1.0),
];

#[derive(Clone, Copy)]
struct Edge {
    vertex: usize,
    endpoint: usize,
    reverse: bool,
}

impl Edge {
    fn seam(self) -> usize {
        self.endpoint / 2
    }

    fn transform(self, transitions: &[UvSeamTransition]) -> Transform {
        let seam = transitions[self.seam()];
        let forward = Transform { turns: seam.quarter_turns % 4, shift: seam.translation.as_dvec2() };
        if self.reverse { forward.inverse() } else { forward }
    }
}

struct Fan {
    root: usize,
    cycle: Vec<Edge>,
    faces: Vec<usize>,
}

impl Fan {
    fn positions(&self, transitions: &[UvSeamTransition], uv: &mut [DVec2]) -> Option<()> {
        let cycle = self.cycle.iter().fold(Transform::IDENTITY, |path, edge| edge.transform(transitions).after(path));
        let x = DVec2::X - Transform::rotate(DVec2::X, cycle.turns);
        let y = DVec2::Y - Transform::rotate(DVec2::Y, cycle.turns);
        let det = x.perp_dot(y);
        if det == 0.0 {
            return None;
        }
        let mut point = DVec2::new(cycle.shift.perp_dot(y), x.perp_dot(cycle.shift)) / det;
        uv[self.root] = point;
        for edge in &self.cycle {
            point = edge.transform(transitions).apply(point);
            uv[edge.vertex] = point;
        }
        Some(())
    }
}

struct Pinned {
    fans: Vec<Fan>,
    sides: Vec<[Option<usize>; 2]>,
    faces: Vec<[usize; 3]>,
}

impl Pinned {
    fn new(cut: &UvCutTopology, grid: &Grid) -> Option<Self> {
        let mut edges = vec![Vec::new(); grid.coordinates.len()];
        for (seam, &[a, b]) in cut.seams.iter().enumerate() {
            for i in 0..2 {
                let endpoint = seam * 2 + i;
                edges[a[i]].push(Edge { vertex: b[i], endpoint, reverse: false });
                edges[b[i]].push(Edge { vertex: a[i], endpoint, reverse: true });
            }
        }
        let faces: Vec<_> =
            cut.triangles.iter().copied().filter(|face| face.iter().all(|&v| grid.fixed[grid.maps[v].0])).collect();
        let mut index = vec![None; edges.len()];
        let mut fans = Vec::<Fan>::new();
        for (i, vertices) in faces.iter().enumerate() {
            for &vertex in vertices {
                let root = grid.maps[vertex].0;
                let fan = if let Some(fan) = index[root] {
                    fan
                } else {
                    let mut cycle = Vec::new();
                    let (mut next, mut previous) = (root, usize::MAX);
                    loop {
                        if edges[next].len() != 2 {
                            return None;
                        }
                        let edge = *edges[next].iter().find(|edge| edge.endpoint != previous)?;
                        cycle.push(edge);
                        (next, previous) = (edge.vertex, edge.endpoint);
                        if next == root {
                            break;
                        }
                    }
                    let fan = fans.len();
                    index[root] = Some(fan);
                    fans.push(Fan { root, cycle, faces: Vec::new() });
                    fan
                };
                fans[fan].faces.push(i);
            }
        }
        let sides = cut.seams.iter().map(|[a, _]| a.map(|v| index[grid.maps[v].0])).collect();
        Some(Self { fans, sides, faces })
    }
}

pub(super) const MAX_FOLDS: usize = 64;
type Penalty = (usize, f64, f64);

fn penalty([a, b, c]: [DVec2; 3]) -> Penalty {
    let area = (b - a).perp_dot(c - a);
    if area > MIN_AREA {
        return (0, 0.0, 0.0);
    }
    // Coincident corners can require two edits before the area changes.
    // On an area tie, favor increasing separation between close corners.
    let spread: f64 = [a.distance_squared(b), b.distance_squared(c), c.distance_squared(a)]
        .into_iter()
        .map(|length| length.min(1.0))
        .sum();
    (1, MIN_AREA - area, -spread)
}

fn score(deficits: impl IntoIterator<Item = Penalty>) -> Penalty {
    deficits.into_iter().fold((0, 0.0, 0.0), |(n, total, ties), error| (n + error.0, total + error.1, ties + error.2))
}

/// Trial edits preserve all translation loops. Every affected rotational
/// fan is re-evaluated before accepting a candidate offset.
pub(super) fn choose(
    cut: &UvCutTopology,
    grid: &Grid,
    mut transitions: Vec<UvSeamTransition>,
    coincident: &mut Vec<[u32; 2]>,
) -> Option<Vec<UvSeamTransition>> {
    let pinned = Pinned::new(cut, grid)?;
    let routing = Routing::new(cut, &transitions)?;
    let initial = transitions.clone();
    let mut uv = grid.coordinates.clone();
    let mut work = 12_000usize;
    for _ in 0..64 {
        let errors: Vec<_> = pinned.faces.iter().map(|face| penalty(face.map(|v| uv[v]))).collect();
        let current = score(errors.iter().copied());
        if current.0 == 0 {
            return Some(transitions);
        }
        if current.0 > MAX_FOLDS {
            return None;
        }
        let mut active = vec![false; pinned.fans.len()];
        for (i, fan) in pinned.fans.iter().enumerate() {
            active[i] = fan.faces.iter().any(|&f| errors[f].0 > 0);
        }
        let protected: Vec<_> = pinned.sides.iter().map(|sides| sides.iter().flatten().any(|&i| active[i])).collect();
        let mut best = None;
        for radius in [1.0, 2.0, 3.0] {
            for (reverse, terminals) in [(false, None), (true, None), (false, Some(protected.as_slice()))] {
                if terminals.is_some() && best.is_some() {
                    break;
                }
                for (seam, fans) in pinned.sides.iter().enumerate() {
                    if !fans.iter().flatten().any(|&i| active[i]) {
                        continue;
                    }
                    for delta in DIRECTIONS {
                        work = work.checked_sub(1)?;
                        let mut trial = transitions.clone();
                        let Some(changed) = routing.perturb(&mut trial, seam, delta * radius, reverse, terminals)
                        else {
                            continue;
                        };
                        if changed.iter().any(|&i| {
                            (trial[i].translation.as_dvec2() - initial[i].translation.as_dvec2()).abs().max_element()
                                > 3.0
                        }) {
                            continue;
                        }
                        let mut changed_fans: Vec<_> =
                            changed.iter().flat_map(|&i| pinned.sides[i].into_iter().flatten()).collect();
                        changed_fans.sort_unstable();
                        changed_fans.dedup();
                        let mut faces = Vec::new();
                        for &i in &changed_fans {
                            pinned.fans[i].positions(&trial, &mut uv)?;
                            faces.extend_from_slice(&pinned.fans[i].faces);
                        }
                        faces.sort_unstable();
                        faces.dedup();
                        let before = score(faces.iter().map(|&i| errors[i]));
                        let after = score(faces.iter().map(|&i| penalty(pinned.faces[i].map(|v| uv[v]))));
                        let total = (
                            current.0 - before.0 + after.0,
                            current.1 - before.1 + after.1,
                            current.2 - before.2 + after.2,
                        );
                        if total.0 == 0 {
                            return Some(trial);
                        }
                        for &i in &changed_fans {
                            pinned.fans[i].positions(&transitions, &mut uv)?;
                        }
                        if after < before && best.as_ref().is_none_or(|&(old, _, _)| total < old) {
                            best = Some((total, trial, changed_fans));
                        }
                    }
                }
            }
            if best.is_some() {
                break;
            }
        }
        let Some((_, trial, changed_fans)) = best else {
            for face in &pinned.faces {
                if penalty(face.map(|v| uv[v])).0 == 0 {
                    continue;
                }
                let [a, b, c] = *face;
                for [from, to] in [[a, b], [b, c], [c, a]] {
                    if uv[from].distance_squared(uv[to]) <= MIN_AREA * MIN_AREA {
                        let [u, v] = [from, to].map(|i| cut.source_vertices[i]);
                        coincident.push([u.min(v), u.max(v)]);
                    }
                }
            }
            coincident.sort_unstable();
            coincident.dedup();
            return None;
        };
        for i in changed_fans {
            pinned.fans[i].positions(&trial, &mut uv)?;
        }
        transitions = trial;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{IVec2, Vec2};

    #[test]
    fn chooses_integer_offsets_that_open_a_folded_pinned_triangle() {
        // A half-turn at each seam tip pins the corner to half the shift.
        let cut = UvCutTopology {
            triangles: vec![[0, 1, 2]],
            source_vertices: vec![0, 1, 2, 3, 3, 4, 4, 5, 5],
            seams: vec![[[0, 3], [0, 4]], [[1, 5], [1, 6]], [[2, 7], [2, 8]]],
        };
        let initial = [Vec2::ZERO; 9];
        let folded = [IVec2::ZERO, IVec2::new(2, 0), IVec2::NEG_Y]
            .map(|translation| UvSeamTransition { quarter_turns: 2, translation })
            .to_vec();
        let before = cut.resolve_grid(&initial, &folded).unwrap();
        assert_eq!(super::super::unfold::pinned_folds(&before, &cut.triangles), 1);

        let repaired = choose(&cut, &before, folded, &mut Vec::new()).expect("find an orientation-preserving offset");
        let after = cut.resolve_grid(&initial, &repaired).unwrap();
        assert_eq!(super::super::unfold::pinned_folds(&after, &cut.triangles), 0);
        assert!(repaired.iter().all(|seam| seam.quarter_turns == 2));
    }
}
