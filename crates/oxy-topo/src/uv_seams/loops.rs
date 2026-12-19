//! Route integer offset corrections through adjacent cut-vertex fans.

use super::{Transform, UvSeamTransition, grid_translation};
use crate::uv_cut::UvCutTopology;
use glam::DVec2;
use std::collections::VecDeque;

const DIRECTIONS: [DVec2; 4] = [DVec2::X, DVec2::Y, DVec2::NEG_X, DVec2::NEG_Y];

#[derive(Clone, Copy)]
struct Link {
    to: usize,
    endpoint: usize,
    backwards: bool,
}

#[derive(Clone, Copy)]
struct Term {
    seam: usize,
    turns: u8,
}

impl Term {
    fn apply(self, shift: DVec2) -> DVec2 {
        Transform::rotate(shift, self.turns)
    }
}

/// Each fan is a cycle of cut copies of one source vertex. A cycle with
/// zero net turn must close in translation. Other cycles may fix a pole,
/// so defer those to the exact seam fit after routing the corrections.
fn translation_loops(cut: &UvCutTopology, transitions: &[UvSeamTransition]) -> Option<Vec<Vec<Term>>> {
    let mut links = vec![Vec::new(); cut.source_vertices.len()];
    for (seam, &[a, b]) in cut.seams.iter().enumerate() {
        for k in 0..2 {
            let endpoint = seam * 2 + k;
            links.get_mut(a[k])?.push(Link { to: b[k], endpoint, backwards: false });
            links.get_mut(b[k])?.push(Link { to: a[k], endpoint, backwards: true });
        }
    }
    if links.iter().any(|row| row.len() > 2) {
        return None;
    }

    let mut seen = vec![false; links.len()];
    let mut loops = Vec::new();
    let mut walk = Vec::new();
    for root in 0..links.len() {
        let (mut vertex, mut previous) = (root, usize::MAX);
        walk.clear();
        while !seen[vertex] && links[vertex].len() == 2 {
            seen[vertex] = true;
            let link = *links[vertex].iter().find(|link| link.endpoint != previous)?;
            walk.push(link);
            (vertex, previous) = (link.to, link.endpoint);
        }
        if walk.is_empty() || vertex != root {
            continue;
        }
        let mut turns = 0;
        let terms: Vec<_> = walk
            .iter()
            .rev()
            .map(|link| {
                let seam = link.endpoint / 2;
                let turn = transitions[seam].quarter_turns;
                let rotation = if link.backwards { (4 - turn) % 4 } else { turn };
                let term = Term { seam, turns: (turns + if link.backwards { rotation + 2 } else { 0 }) % 4 };
                turns = (turns + rotation) % 4;
                term
            })
            .collect();
        if turns == 0 {
            loops.push(terms);
        }
    }
    Some(loops)
}

type Incidence = [Option<(usize, u8)>; 2];

struct Hop {
    from: usize,
    seam: usize,
    delta: DVec2,
}

/// Keep routing one cell of translation until its contribution meets an
/// opposite residual, or reaches a seam next to an open fan or a pole.
/// Every step changes the same offset at both endpoints of its seam.
pub(super) fn close(cut: &UvCutTopology, transitions: &mut [UvSeamTransition]) -> Option<()> {
    route(cut, transitions, 128, 12, 1.0)
}

pub(super) fn close_shared(cut: &UvCutTopology, transitions: &mut [UvSeamTransition]) -> Option<()> {
    // Larger cut graphs can have more rounding residuals than the original
    // small repair pass. Bound the work and keep offsets near their targets.
    route(cut, transitions, cut.seams.len().saturating_mul(2).max(128), 128, 2.0)
}

struct Search {
    probes: usize,
    shift_limit: f64,
}

fn route(
    cut: &UvCutTopology,
    transitions: &mut [UvSeamTransition],
    corrections: usize,
    probes_per_edge: usize,
    shift_limit: f64,
) -> Option<()> {
    let loops = translation_loops(cut, transitions)?;
    let mut shared = vec![[None; 2]; cut.seams.len()];
    let mut residuals = vec![DVec2::ZERO; loops.len()];
    let initial: Vec<_> = transitions.iter().map(|t| t.translation.as_dvec2()).collect();
    for (i, terms) in loops.iter().enumerate() {
        for &term in terms {
            let incident = &mut shared[term.seam];
            if incident.iter().flatten().any(|&(j, _)| i == j) {
                return None;
            }
            *incident.iter_mut().find(|entry| entry.is_none())? = Some((i, term.turns));
            residuals[i] += term.apply(initial[term.seam]);
        }
    }

    let mut search = Search { probes: cut.seams.len().saturating_mul(probes_per_edge).max(32), shift_limit };
    for _ in 0..corrections {
        let Some(start) = residuals.iter().position(|&p| p != DVec2::ZERO) else { return Some(()) };
        let dir = DIRECTIONS.iter().position(|&e| residuals[start].dot(e) > 0.0)?;
        let (mut hop, mut trail) =
            find_path(&loops, &shared, &residuals, transitions, &initial, (start, dir), &mut search)?;
        loop {
            let value = transitions[hop.seam].translation.as_dvec2() + hop.delta;
            transitions[hop.seam].translation = grid_translation(value)?;
            for &(i, turns) in shared[hop.seam].iter().flatten() {
                residuals[i] += Transform::rotate(hop.delta, turns);
            }
            if hop.from == start {
                break;
            }
            hop = trail[hop.from].take()?;
        }
    }
    residuals.iter().all(|&p| p == DVec2::ZERO).then_some(())
}

fn find_path(
    loops: &[Vec<Term>],
    shared: &[Incidence],
    residuals: &[DVec2],
    transitions: &[UvSeamTransition],
    initial: &[DVec2],
    (start, direction): (usize, usize),
    search: &mut Search,
) -> Option<(Hop, Vec<Option<Hop>>)> {
    let mut trail: Vec<Option<Hop>> = (0..loops.len()).map(|_| None).collect();
    let mut queue = VecDeque::from([(start, direction)]);
    while let Some((i, dir)) = queue.pop_front() {
        for &term in &loops[i] {
            search.probes = search.probes.checked_sub(1)?;
            // Cancel one cell in this fan, expressed in the seam frame.
            let delta_dir = (dir + 2 + 4 - usize::from(term.turns)) % 4;
            let delta = DIRECTIONS[delta_dir];
            let next_value = transitions[term.seam].translation.as_dvec2() + delta;
            if (next_value - initial[term.seam]).abs().max_element() > search.shift_limit
                || grid_translation(next_value).is_none()
            {
                continue;
            }
            let hop = Hop { from: i, seam: term.seam, delta };
            let Some(&(j, turns)) = shared[term.seam].iter().flatten().find(|&&(j, _)| j != i) else {
                return Some((hop, trail));
            };
            if j == start || trail[j].is_some() {
                continue;
            }
            let next_dir = (delta_dir + usize::from(turns)) % 4;
            if residuals[j].dot(DIRECTIONS[next_dir]) < 0.0 {
                return Some((hop, trail));
            }
            trail[j] = Some(hop);
            queue.push_back((j, next_dir));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::IVec2;

    #[test]
    fn a_cell_can_pass_through_a_closed_intermediate_loop() {
        let cut = UvCutTopology {
            triangles: Vec::new(),
            source_vertices: vec![0, 0, 1, 1, 2, 2, 3, 3],
            seams: vec![[[0, 2], [1, 3]], [[2, 4], [3, 5]], [[4, 6], [5, 7]], [[0, 6], [1, 7]]],
        };
        let mut transitions = [IVec2::ZERO, IVec2::ZERO, IVec2::X, IVec2::X]
            .map(|translation| UvSeamTransition { quarter_turns: 1, translation });
        close(&cut, &mut transitions).expect("route the correction between nonadjacent loops");
        assert!(transitions.iter().all(|seam| seam.translation == transitions[0].translation));
    }
}
