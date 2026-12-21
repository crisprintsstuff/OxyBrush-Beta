//! Fixed integer-grid constraints for cut UV charts (RFC 0044).

use glam::{DVec2, IVec2, Vec2};

use crate::uv_cut::UvCutTopology;

mod chains;
mod grid;
mod loops;
mod orientation;
mod unfold;

/// Map the first side of a cut to its second side, rotating counterclockwise
/// around the UV origin before applying the translation.
#[derive(Clone, Copy)]
pub struct UvSeamTransition {
    pub quarter_turns: u8,
    pub translation: IVec2,
}

#[derive(Clone, Copy, PartialEq)]
struct Transform {
    turns: u8,
    shift: DVec2,
}

impl Transform {
    const IDENTITY: Self = Self { turns: 0, shift: DVec2::ZERO };

    fn rotate(uv: DVec2, turns: u8) -> DVec2 {
        match turns % 4 {
            0 => uv,
            1 => DVec2::new(-uv.y, uv.x),
            2 => -uv,
            _ => DVec2::new(uv.y, -uv.x),
        }
    }

    fn apply(self, uv: DVec2) -> DVec2 {
        Self::rotate(uv, self.turns) + self.shift
    }

    fn after(self, before: Self) -> Self {
        Self { turns: (self.turns + before.turns) % 4, shift: self.apply(before.shift) }
    }

    fn inverse(self) -> Self {
        let turns = (4 - self.turns) % 4;
        Self { turns, shift: Self::rotate(-self.shift, turns) }
    }
}

/// Union-find with a chart transform from each parent to its child.
struct SeamForest {
    parents: Vec<usize>,
    transforms: Vec<Transform>,
    sizes: Vec<usize>,
}

impl SeamForest {
    fn new(size: usize) -> Self {
        Self { parents: (0..size).collect(), transforms: vec![Transform::IDENTITY; size], sizes: vec![1; size] }
    }

    fn root(&self, mut i: usize) -> (usize, Transform) {
        let mut transform = Transform::IDENTITY;
        while self.parents[i] != i {
            transform = transform.after(self.transforms[i]);
            i = self.parents[i];
        }
        (i, transform)
    }

    fn translation_on_path(&self, a: usize, b: usize, turns: u8) -> Option<DVec2> {
        let (ra, from_a_root) = self.root(a);
        let (rb, from_b_root) = self.root(b);
        let path = from_b_root.after(from_a_root.inverse());
        (ra == rb && path.turns == turns).then_some(path.shift)
    }

    fn join(&mut self, a: usize, b: usize, forward: Transform) {
        let (ra, from_a_root) = self.root(a);
        let (rb, from_b_root) = self.root(b);
        if ra == rb {
            return;
        }
        let a_to_b = from_b_root.inverse().after(forward).after(from_a_root);
        if self.sizes[ra] < self.sizes[rb] {
            self.parents[ra] = rb;
            self.transforms[ra] = a_to_b.inverse();
            self.sizes[rb] += self.sizes[ra];
        } else {
            self.parents[rb] = ra;
            self.transforms[rb] = a_to_b;
            self.sizes[ra] += self.sizes[rb];
        }
    }
}

struct Grid {
    coordinates: Vec<DVec2>,
    maps: Vec<(usize, Transform)>,
    fixed: Vec<bool>,
}

impl Grid {
    fn into_uvs(self) -> Vec<Vec2> {
        self.coordinates.into_iter().map(|uv| uv.as_vec2()).collect()
    }
}

impl UvCutTopology {
    /// Prefer the closest grid transitions. When independent rounding is
    /// inconsistent, keep the best fits first and close each translation
    /// loop using the offsets already implied by its connected endpoints.
    /// Neighboring loops can then trade a cell of translation across
    /// their shared seam before the exact fit checks every cycle.
    pub fn fit_automatic_seam_uvs(&self, initial: &[Vec2]) -> Option<Vec<Vec2>> {
        self.automatic_grid(initial, false, None).map(|(grid, _)| grid.into_uvs())
    }

    /// Fit chart gradients while holding the same integer transitions on
    /// both sides of every cut. A seam adjustment can move chart interiors.
    pub(crate) fn fit_shared_grid_uvs(
        &self,
        initial: &[Vec2],
        step: impl Fn(usize, usize) -> Vec2,
        turns: Option<&[u8]>,
    ) -> Option<Vec<Vec2>> {
        self.fit_shared_grid_recording_collapsed_edges(initial, step, turns, &mut Vec::new())
    }

    pub(crate) fn fit_shared_grid_recording_collapsed_edges(
        &self,
        initial: &[Vec2],
        step: impl Fn(usize, usize) -> Vec2,
        turns: Option<&[u8]>,
        coincident: &mut Vec<[u32; 2]>,
    ) -> Option<Vec<Vec2>> {
        // Different fractions of a grid cell can round the same fitted
        // seam to different integer translations. Prefer a consistent
        // phase whose rotational pins already leave every face oriented.
        let phases = [Vec2::ZERO, Vec2::new(0.5, 0.0), Vec2::splat(0.25), Vec2::new(0.5, 0.25)];
        let mut best = None;
        for offset in phases {
            if turns.is_none() && offset != Vec2::ZERO {
                break;
            }
            let shifted: Vec<_> = initial.iter().map(|&uv| uv + offset).collect();
            let Some((grid, transitions)) = self.automatic_grid(&shifted, true, turns) else { continue };
            let folded = unfold::pinned_folds(&grid, &self.triangles);
            if folded > orientation::MAX_FOLDS {
                break;
            }
            if best.as_ref().is_none_or(|&(count, _, _, _)| folded < count) {
                best = Some((folded, shifted, grid, transitions));
            }
            if folded == 0 {
                break;
            }
        }
        let (folded, shifted, mut grid, transitions) = best?;
        if folded != 0 {
            let transitions = orientation::choose(self, &grid, transitions, coincident)?;
            grid = self.resolve_grid(&shifted, &transitions)?;
        }
        grid::fit(&mut grid, &self.triangles, &shifted, &step)?;
        unfold::repair(&mut grid, &self.triangles, step)?;
        Some(grid.into_uvs())
    }

    fn automatic_grid(
        &self,
        initial: &[Vec2],
        shared: bool,
        turns: Option<&[u8]>,
    ) -> Option<(Grid, Vec<UvSeamTransition>)> {
        let candidates = match turns {
            Some(turns) => {
                if self.seams.len() != turns.len() || self.source_vertices.len() != initial.len() {
                    return None;
                }
                chains::transitions(self, initial, turns)?
            }
            None => self
                .seams
                .iter()
                .map(|&[first, second]| {
                    let a = [initial.get(first[0])?.as_dvec2(), initial.get(first[1])?.as_dvec2()];
                    let b = [initial.get(second[0])?.as_dvec2(), initial.get(second[1])?.as_dvec2()];
                    closest_transition(a, b)
                })
                .collect::<Option<Vec<_>>>()?,
        };
        let mut transitions: Vec<_> = candidates.iter().map(|&(transition, _)| transition).collect();
        if let Some(fitted) = self.resolve_grid(initial, &transitions) {
            return Some((fitted, transitions));
        }
        let mut order: Vec<_> = (0..self.seams.len()).collect();
        order.sort_unstable_by(|&a, &b| candidates[a].1.total_cmp(&candidates[b].1).then(a.cmp(&b)));
        if self.close_in_order(&mut transitions, &order, initial.len()).is_some()
            && let Some(fitted) = self.resolve_grid(initial, &transitions)
        {
            return Some((fitted, transitions));
        }
        for (transition, (nearest, _)) in transitions.iter_mut().zip(candidates) {
            *transition = nearest;
        }
        if shared {
            loops::close_shared(self, &mut transitions)?;
        } else {
            loops::close(self, &mut transitions)?;
        }
        self.resolve_grid(initial, &transitions).map(|grid| (grid, transitions))
    }

    fn close_in_order(&self, transitions: &mut [UvSeamTransition], order: &[usize], vertex_count: usize) -> Option<()> {
        let mut forest = SeamForest::new(vertex_count);
        for &i in order {
            let [a, b] = self.seams[i];
            let turn = transitions[i].quarter_turns;
            let [first, second] = std::array::from_fn(|k| forest.translation_on_path(a[k], b[k], turn));
            if let Some(shift) = first.or(second) {
                // A translation belongs to the whole edge. Allow one cell
                // of rounding error, and let the exact fit check all cycles.
                if second.is_some_and(|other| other != shift)
                    || (shift - transitions[i].translation.as_dvec2()).abs().max_element() > 1.0
                {
                    return None;
                }
                transitions[i].translation = grid_translation(shift)?;
            }
            let forward = Transform { turns: turn, shift: transitions[i].translation.as_dvec2() };
            for k in 0..2 {
                forest.join(a[k], b[k], forward);
            }
        }
        Some(())
    }

    /// Find the closest cut coordinates to the initial fit in squared UV
    /// distance, subject to one fixed integer-grid transition per seam.
    /// Return `None` if the transitions conflict or cannot be represented
    /// at the precision required by the isoline extractor.
    pub fn fit_seam_uvs(&self, initial: &[Vec2], transitions: &[UvSeamTransition]) -> Option<Vec<Vec2>> {
        self.resolve_grid(initial, transitions).map(Grid::into_uvs)
    }

    fn resolve_grid(&self, initial: &[Vec2], transitions: &[UvSeamTransition]) -> Option<Grid> {
        const EPS: f64 = 1e-4;
        if self.seams.len() != transitions.len()
            || self.source_vertices.len() != initial.len()
            || initial.iter().any(|uv| !uv.is_finite())
        {
            return None;
        }
        let mut edges = vec![Vec::new(); initial.len()];
        for (&[first, second], transition) in self.seams.iter().zip(transitions) {
            let forward = Transform { turns: transition.quarter_turns % 4, shift: transition.translation.as_dvec2() };
            for (a, b) in first.into_iter().zip(second) {
                edges.get_mut(a)?.push((b, forward));
                edges.get_mut(b)?.push((a, forward.inverse()));
            }
        }

        let mut maps = vec![None; initial.len()];
        let mut output: Vec<_> = initial.iter().map(|uv| uv.as_dvec2()).collect();
        let mut frames: Vec<_> = (0..initial.len()).map(|i| (i, Transform::IDENTITY)).collect();
        let mut pinned = vec![false; initial.len()];
        let mut component = Vec::new();
        for root in 0..initial.len() {
            if maps[root].is_some() || edges[root].is_empty() {
                continue;
            }
            maps[root] = Some(Transform::IDENTITY);
            component.clear();
            component.push(root);
            let mut fixed: Option<DVec2> = None;
            let mut sum = DVec2::ZERO;
            let mut cursor = 0;
            while cursor < component.len() {
                let i = component[cursor];
                cursor += 1;
                let map = maps[i].expect("queued vertex has a transform");
                sum += map.inverse().apply(initial[i].as_dvec2());
                for &(j, edge) in &edges[i] {
                    let path = edge.after(map);
                    if let Some(existing) = maps[j] {
                        let cycle = existing.inverse().after(path);
                        if cycle.turns == 0 {
                            if cycle != Transform::IDENTITY {
                                return None;
                            }
                            continue;
                        }
                        // Solve (I - R) x = t for the root UV. For a nonzero
                        // quarter turn this matrix is always invertible.
                        let x = DVec2::X - Transform::rotate(DVec2::X, cycle.turns);
                        let y = DVec2::Y - Transform::rotate(DVec2::Y, cycle.turns);
                        let det = x.perp_dot(y);
                        let point = DVec2::new(cycle.shift.perp_dot(y), x.perp_dot(cycle.shift)) / det;
                        if fixed.is_some_and(|old| (old - point).abs().max_element() > EPS) {
                            return None;
                        }
                        fixed = Some(point);
                    } else {
                        maps[j] = Some(path);
                        component.push(j);
                    }
                }
            }
            pinned[root] = fixed.is_some();
            let uv = fixed.unwrap_or(sum / component.len() as f64);
            for &i in &component {
                let transform = maps[i]?;
                frames[i] = (root, transform);
                output[i] = transform.apply(uv);
            }
        }
        for (i, row) in edges.iter().enumerate() {
            for &(j, map) in row {
                let error =
                    (map.apply(output[i].as_vec2().as_dvec2()) - output[j].as_vec2().as_dvec2()).abs().max_element();
                if !error.is_finite() || error > EPS {
                    return None;
                }
            }
        }
        Some(Grid { coordinates: output, maps: frames, fixed: pinned })
    }
}

fn grid_translation(shift: DVec2) -> Option<IVec2> {
    (shift.is_finite() && shift.min_element() >= f64::from(i32::MIN) && shift.max_element() <= f64::from(i32::MAX))
        .then(|| shift.as_ivec2())
}

fn closest_transition(first: [DVec2; 2], second: [DVec2; 2]) -> Option<(UvSeamTransition, f64)> {
    (0..4).filter_map(|turn| rounded_transition(first, second, turn)).min_by(|(_, a), (_, b)| a.total_cmp(b))
}

fn rounded_transition(first: [DVec2; 2], second: [DVec2; 2], quarter_turns: u8) -> Option<(UvSeamTransition, f64)> {
    let [a, b] = first.map(|p| Transform::rotate(p, quarter_turns));
    let da = second[0] - a;
    let db = second[1] - b;
    // For a fixed rotation, the closest integer translation is the
    // rounded mean of the two endpoint offsets.
    let shift = ((da + db) * 0.5).round();
    let translation = grid_translation(shift)?;
    let error = (da - shift).length_squared() + (db - shift).length_squared();
    Some((UvSeamTransition { quarter_turns, translation }, error))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_fit_recovers_a_noisy_quarter_turn_and_integer_offset() {
        let cut = UvCutTopology::from_seams(&[[0, 1, 2], [1, 0, 3]], &[[0, 1]]).unwrap();
        let initial = [
            Vec2::new(0.1, 0.2),
            Vec2::new(2.1, 0.2),
            Vec2::Y,
            Vec2::new(2.85, 0.05),
            Vec2::new(2.75, -1.8),
            Vec2::ONE,
        ];
        let output = cut.fit_automatic_seam_uvs(&initial).unwrap();
        let [first, second] = cut.seams[0];
        for (a, b) in first.into_iter().zip(second) {
            let mapped = Vec2::new(-output[a].y + 3.0, output[a].x - 2.0);
            assert!((output[b] - mapped).length() < 1e-5);
        }
    }

    #[test]
    fn joint_fit_distributes_rounding_across_both_chart_interiors() {
        let cut = UvCutTopology::from_seams(&[[0, 1, 2], [1, 0, 3]], &[[0, 1]]).unwrap();
        let a = Vec2::new(0.2, 0.2);
        let b = Vec2::new(2.2, 0.2);
        let turn = |p: Vec2| Vec2::new(-p.y, p.x);
        let shift = Vec2::new(5.4, -3.2);
        let initial = [a, b, Vec2::new(0.2, 2.0), turn(b) + shift, turn(a) + shift, turn(Vec2::new(0.2, -1.0)) + shift];
        let independent = cut.fit_automatic_seam_uvs(&initial).unwrap();
        let shared = cut.fit_shared_grid_uvs(&initial, |a, b| initial[b] - initial[a], None).unwrap();
        let [first, second] = cut.seams[0];
        for (a, b) in first.into_iter().zip(second) {
            assert!(shared[b].distance(turn(shared[a]) + Vec2::new(5.0, -3.0)) < 1e-5);
        }
        let energy = |uv: &[Vec2]| -> f32 {
            cut.triangles
                .iter()
                .flat_map(|&[a, b, c]| [[a, b], [b, c], [c, a]])
                .map(|[a, b]| ((uv[b] - uv[a]) - (initial[b] - initial[a])).length_squared())
                .sum()
        };
        assert!(energy(&shared) < energy(&independent) * 0.1);
        assert!(shared[2].distance(initial[2]) > 0.1 && shared[5].distance(initial[5]) > 0.1);
    }

    #[test]
    fn automatic_fit_corrects_rounded_offsets_around_a_loop() {
        let cut = UvCutTopology {
            triangles: Vec::new(),
            source_vertices: vec![0, 0, 0, 1, 1, 1],
            seams: vec![[[0, 3], [1, 4]], [[1, 4], [2, 5]], [[2, 5], [0, 3]]],
        };
        let initial =
            [Vec2::ZERO, Vec2::X * 0.4, Vec2::X * 0.8, Vec2::Y * 2.0, Vec2::new(0.4, 2.0), Vec2::new(0.8, 2.0)];
        let output = cut.fit_automatic_seam_uvs(&initial).unwrap();
        for [a, b] in cut.seams {
            let shift = output[b[0]] - output[a[0]];
            assert!((shift - shift.round()).length() < 1e-5);
            assert!((output[b[1]] - output[a[1]] - shift).length() < 1e-5);
        }
        assert!(output.iter().zip(initial).all(|(&a, b)| a.distance(b) < 0.5));
    }

    #[test]
    fn automatic_fit_recovers_when_neighboring_loops_disagree_at_their_shared_edge() {
        let cut = UvCutTopology {
            triangles: Vec::new(),
            source_vertices: vec![0, 0, 0, 1, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5],
            seams: vec![[[0, 3], [1, 4]], [[1, 6], [2, 7]], [[2, 8], [0, 9]], [[4, 10], [5, 11]], [[5, 12], [3, 13]]],
        };
        let initial = [
            [0.0, 0.0],
            [0.4, 0.0],
            [0.8, 0.0],
            [0.0, 2.0],
            [0.4, 2.0],
            [0.1, 2.0],
            [0.0, 3.0],
            [0.0, 3.0],
            [0.0, 3.0],
            [-1.0, 3.0],
            [0.0, 4.0],
            [0.0, 4.0],
            [0.0, 4.0],
            [0.0, 4.0],
        ]
        .map(Vec2::from_array);
        let mut nearest = cut
            .seams
            .iter()
            .map(|&[a, b]| {
                closest_transition(a.map(|v| initial[v].as_dvec2()), b.map(|v| initial[v].as_dvec2())).unwrap().0
            })
            .collect::<Vec<_>>();
        assert!(cut.close_in_order(&mut nearest, &[4, 2, 3, 1, 0], initial.len()).is_none());
        let output = cut.fit_automatic_seam_uvs(&initial).unwrap();
        for [a, b] in cut.seams {
            let shift = output[b[0]] - output[a[0]];
            assert!((shift - shift.round()).length() < 1e-5);
            assert!((output[b[1]] - output[a[1]] - shift).length() < 1e-5);
        }
    }

    #[test]
    fn seam_fit_rotates_and_translates_both_endpoints() {
        let cut = UvCutTopology::from_seams(&[[0, 1, 2], [1, 0, 3]], &[[0, 1]]).unwrap();
        let initial = [Vec2::ZERO, Vec2::X, Vec2::Y, Vec2::new(3.0, 5.0), Vec2::new(3.0, 4.0), Vec2::ONE];
        let aligned = cut
            .fit_seam_uvs(&initial, &[UvSeamTransition { quarter_turns: 1, translation: IVec2::new(2, 4) }])
            .unwrap();
        let [a, b] = cut.seams[0];
        assert_eq!(aligned[a[0]], Vec2::new(0.0, -0.5));
        for (a, b) in a.into_iter().zip(b) {
            assert_eq!(aligned[b], Vec2::new(-aligned[a].y + 2.0, aligned[a].x + 4.0));
        }
        assert_eq!(aligned[2], initial[2]);
        assert_eq!(aligned[5], initial[5]);
    }

    #[test]
    fn rotational_cycle_pins_a_seam_tip_and_translation_cycle_is_rejected() {
        let cut =
            UvCutTopology { triangles: Vec::new(), source_vertices: vec![0, 1, 1], seams: vec![[[0, 1], [0, 2]]] };
        let initial = [Vec2::splat(8.0); 3];
        let output = cut
            .fit_seam_uvs(&initial, &[UvSeamTransition { quarter_turns: 1, translation: IVec2::new(3, 1) }])
            .unwrap();
        assert_eq!(output[0], Vec2::new(1.0, 2.0));
        assert!(cut.fit_seam_uvs(&initial, &[UvSeamTransition { quarter_turns: 0, translation: IVec2::X }]).is_none());
    }
}
