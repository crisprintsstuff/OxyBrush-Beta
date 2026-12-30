//! Distortion and positive-area overlap checks for an unwrap preview.

use glam::{DVec2, DVec3, Vec2, Vec3};
use std::ops::ControlFlow;

// For two singular values with ratio r, ||J||² / |det J| = r + 1/r.
pub(super) const STRETCH_FLAG: f64 = 2.5; // 2:1

pub struct UnwrapReview {
    pub stretched: Vec<usize>,
    pub overlapping: Vec<usize>,
    pub overlap_complete: bool,
}

/// Inspect a layout in source triangle order. Directional stretch compares
/// the two singular values of each triangle's surface-to-UV transform.
pub fn review_layout(positions: &[Vec3], triangles: &[[u32; 3]], corners: &[[Vec2; 3]]) -> UnwrapReview {
    let stretched = stretched_faces(positions, triangles, corners).collect();
    let (overlapping, overlap_complete) = check_overlaps(corners);
    UnwrapReview { stretched, overlapping, overlap_complete }
}

/// Count triangles whose directional stretch exceeds 2:1.
pub fn stretch_count(positions: &[Vec3], triangles: &[[u32; 3]], corners: &[[Vec2; 3]]) -> usize {
    stretched_faces(positions, triangles, corners).count()
}

pub(crate) fn stretched_faces<'a>(
    positions: &'a [Vec3],
    triangles: &'a [[u32; 3]],
    corners: &'a [[Vec2; 3]],
) -> impl Iterator<Item = usize> + 'a {
    triangles.iter().zip(corners).enumerate().filter_map(|(face, (&triangle, &uv))| {
        let [Some(a), Some(b), Some(c)] = triangle.map(|v| positions.get(v as usize).map(|p| p.as_dvec3())) else {
            return None;
        };
        let (energy, determinant) = distortion([a, b, c], uv.map(|p| p.as_dvec2()))?;
        (energy > STRETCH_FLAG * determinant.abs()).then_some(face)
    })
}

/// Squared norm and signed determinant of the surface-to-UV transform.
pub(super) fn distortion([a, b, c]: [DVec3; 3], [u, v, w]: [DVec2; 3]) -> Option<(f64, f64)> {
    let (ab, ac) = (b - a, c - a);
    let width = ab.length();
    let height = ab.cross(ac).length() / width;
    if width <= 0.0 || !height.is_finite() || height <= 0.0 {
        return None;
    }
    let x = (v - u) / width;
    let y = (w - u - x * ab.dot(ac) / width) / height;
    Some((x.length_squared() + y.length_squared(), x.perp_dot(y)))
}

pub(crate) fn check_overlaps(corners: &[[Vec2; 3]]) -> (Vec<usize>, bool) {
    find_overlaps(corners, corners.len().saturating_mul(64).max(1_000_000))
}

/// Add faces in order when they clear the kept UVs. The tree is static because
/// each candidate keeps its coordinates. Unkept faces are ignored by queries.
pub(super) fn recover_clear_faces(
    corners: &[[Vec2; 3]],
    kept: &mut [bool],
    candidates: impl IntoIterator<Item = usize>,
) {
    let mut faces: Vec<_> = corners.iter().enumerate().filter_map(|(i, &uv)| Face::new(i, uv)).collect();
    let tree = Node::build(&mut faces);
    let mut budget = corners.len().saturating_mul(64).max(1_000_000);
    for index in candidates {
        let Some(face) = Face::new(index, corners[index]) else { continue };
        let triangle = corners[index].map(|p| p.as_dvec2());
        match tree.visit(face.bounds, &mut budget, &mut |other| {
            kept[other.index] && overlaps_area(triangle, corners[other.index].map(|p| p.as_dvec2()))
        }) {
            ControlFlow::Continue(()) => kept[index] = true,
            ControlFlow::Break(SearchStop::OverlapFound) => {}
            ControlFlow::Break(SearchStop::LimitReached) => break,
        }
    }
}

/// Find one witness in the rejected layout, retaining source face IDs.
/// Never blame a pre-existing collision between two stationary faces.
/// A budget stop is inconclusive, so it produces no highlight.
pub(crate) fn first_moving_overlap(corners: &[[Vec2; 3]], moving: &[bool]) -> Option<[usize; 2]> {
    let mut faces: Vec<_> = corners.iter().enumerate().filter_map(|(i, &uv)| Face::new(i, uv)).collect();
    let tree = Node::build(&mut faces);
    let mut budget = corners.len().saturating_mul(64).max(1_000_000);
    for (i, &uv) in corners.iter().enumerate().filter(|(i, _)| moving[*i]) {
        let Some(query) = Face::new(i, uv) else { continue };
        let triangle = uv.map(|p| p.as_dvec2());
        let mut hit = None;
        if tree
            .visit(query.bounds, &mut budget, &mut |other| {
                if i != other.index && overlaps_area(triangle, corners[other.index].map(|p| p.as_dvec2())) {
                    hit = Some([i, other.index]);
                }
                hit.is_some()
            })
            .is_break()
        {
            return hit;
        }
    }
    None
}

/// Check a proposed placement against stationary triangles. Existing overlap
/// between stationary faces does not count against the new placement.
pub(crate) fn clear_of_unselected_uvs(original: &[[Vec2; 3]], selected: &[bool], proposed: &[[Vec2; 3]]) -> bool {
    first_clear_placement(original, selected, [proposed]).is_some()
}

/// Test alternative placements against a single stationary UV tree.
pub(crate) fn first_clear_placement<T: AsRef<[[Vec2; 3]]>>(
    original: &[[Vec2; 3]],
    selected: &[bool],
    candidates: impl IntoIterator<Item = T>,
) -> Option<T> {
    with_placement_check(original, selected, |clear| candidates.into_iter().find(|c| clear(c.as_ref())))
}

/// Reuse the stationary tree across trial fits without retaining it after the search.
pub(crate) fn with_placement_check<T>(
    original: &[[Vec2; 3]],
    selected: &[bool],
    search: impl FnOnce(&dyn Fn(&[[Vec2; 3]]) -> bool) -> T,
) -> T {
    let mut obstacles: Vec<_> = original
        .iter()
        .zip(selected)
        .enumerate()
        .filter_map(|(i, (&uv, &selected))| if selected { None } else { Face::new(i, uv) })
        .collect();
    let tree = Node::build(&mut obstacles);
    search(&|proposed| {
        let mut budget = proposed.len().saturating_mul(64).max(1_000_000);
        proposed.iter().enumerate().all(|(i, &uv)| {
            Face::new(i, uv).is_some_and(|query| {
                let triangle = uv.map(|p| p.as_dvec2());
                tree.visit(query.bounds, &mut budget, &mut |face| {
                    overlaps_area(triangle, original[face.index].map(|p| p.as_dvec2()))
                })
                .is_continue()
            })
        })
    })
}

type Bounds = [Vec2; 2];

#[derive(Clone, Copy)]
struct Face {
    index: usize,
    bounds: Bounds,
}

impl Face {
    fn new(index: usize, [a, b, c]: [Vec2; 3]) -> Option<Self> {
        let area = (b.as_dvec2() - a.as_dvec2()).perp_dot(c.as_dvec2() - a.as_dvec2());
        (area.is_finite() && area != 0.0).then_some(Self { index, bounds: [a.min(b).min(c), a.max(b).max(c)] })
    }
}

struct Node<'a> {
    bounds: Bounds,
    children: Children<'a>,
}

enum Children<'a> {
    Leaves(&'a [Face]),
    Branch(Box<[Node<'a>; 2]>),
}

enum SearchStop {
    OverlapFound,
    LimitReached,
}

impl<'a> Node<'a> {
    fn build(faces: &'a mut [Face]) -> Self {
        let bounds =
            faces.iter().fold([Vec2::splat(f32::INFINITY), Vec2::splat(f32::NEG_INFINITY)], |[lo, hi], face| {
                [lo.min(face.bounds[0]), hi.max(face.bounds[1])]
            });
        let children = if faces.len() <= 8 {
            Children::Leaves(faces)
        } else {
            let size = bounds[1] - bounds[0];
            let axis = usize::from(size.y > size.x);
            let midpoint = faces.len() / 2;
            faces.select_nth_unstable_by(midpoint, |a, b| {
                let mid = |face: &Face| 0.5 * face.bounds[0][axis] + 0.5 * face.bounds[1][axis];
                mid(a).total_cmp(&mid(b)).then_with(|| a.index.cmp(&b.index))
            });
            let (left, right) = faces.split_at_mut(midpoint);
            Children::Branch(Box::new([Self::build(left), Self::build(right)]))
        };
        Self { bounds, children }
    }

    fn visit(
        &self,
        query: Bounds,
        budget: &mut usize,
        check: &mut impl FnMut(Face) -> bool,
    ) -> ControlFlow<SearchStop> {
        spend(budget)?;
        if intersects(self.bounds, query) {
            match &self.children {
                Children::Leaves(faces) => {
                    for &face in *faces {
                        spend(budget)?;
                        if intersects(face.bounds, query) && check(face) {
                            return ControlFlow::Break(SearchStop::OverlapFound);
                        }
                    }
                }
                Children::Branch(nodes) => {
                    for node in nodes.iter() {
                        node.visit(query, budget, check)?;
                    }
                }
            }
        }
        ControlFlow::Continue(())
    }

    // Walk two branches together. Disjoint pairs skip whole subtrees,
    // and a pair of triangles is considered only once.
    fn visit_pairs(
        &self,
        other: &Self,
        budget: &mut usize,
        check: &mut impl FnMut(usize, usize),
    ) -> ControlFlow<SearchStop> {
        spend(budget)?;
        if !intersects(self.bounds, other.bounds) {
            return ControlFlow::Continue(());
        }
        let same_node = std::ptr::eq(self, other);
        match (&self.children, &other.children) {
            (Children::Leaves(a), Children::Leaves(b)) => {
                for (i, first) in a.iter().enumerate() {
                    let start = if same_node { i + 1 } else { 0 };
                    for second in &b[start..] {
                        spend(budget)?;
                        if intersects(first.bounds, second.bounds) {
                            check(first.index, second.index);
                        }
                    }
                }
            }
            (Children::Branch(nodes), _) if same_node => {
                nodes[0].visit_pairs(&nodes[0], budget, check)?;
                nodes[0].visit_pairs(&nodes[1], budget, check)?;
                nodes[1].visit_pairs(&nodes[1], budget, check)?;
            }
            (Children::Branch(a), Children::Branch(b)) => {
                for first in a.iter() {
                    for second in b.iter() {
                        first.visit_pairs(second, budget, check)?;
                    }
                }
            }
            (Children::Branch(nodes), Children::Leaves(_)) => {
                for node in nodes.iter() {
                    node.visit_pairs(other, budget, check)?;
                }
            }
            (Children::Leaves(_), Children::Branch(nodes)) => {
                for node in nodes.iter() {
                    self.visit_pairs(node, budget, check)?;
                }
            }
        }
        ControlFlow::Continue(())
    }
}

fn spend(budget: &mut usize) -> ControlFlow<SearchStop> {
    if *budget == 0 {
        return ControlFlow::Break(SearchStop::LimitReached);
    }
    *budget -= 1;
    ControlFlow::Continue(())
}

fn intersects(a: Bounds, b: Bounds) -> bool {
    a[0].cmplt(b[1]).all() && b[0].cmplt(a[1]).all()
}

fn find_overlaps(corners: &[[Vec2; 3]], mut budget: usize) -> (Vec<usize>, bool) {
    let mut faces: Vec<_> = corners.iter().enumerate().filter_map(|(i, &uv)| Face::new(i, uv)).collect();
    let tree = Node::build(&mut faces);
    let mut overlaps = vec![false; corners.len()];
    let complete = tree
        .visit_pairs(&tree, &mut budget, &mut |a, b| {
            if !(overlaps[a] && overlaps[b])
                && overlaps_area(corners[a].map(|p| p.as_dvec2()), corners[b].map(|p| p.as_dvec2()))
            {
                overlaps[a] = true;
                overlaps[b] = true;
            }
        })
        .is_continue();
    (overlaps.into_iter().enumerate().filter_map(|(i, overlap)| overlap.then_some(i)).collect(), complete)
}

pub(super) fn overlaps_area(a: [DVec2; 3], b: [DVec2; 3]) -> bool {
    // A separating axis for triangles is perpendicular to an edge of one
    // of them. Including points exactly on that axis allows shared borders.
    let separated = |[a, b, c]: [DVec2; 3], other: [DVec2; 3]| {
        let sign = (b - a).perp_dot(c - a).signum();
        [(a, b), (b, c), (c, a)].into_iter().any(|(a, b)| other.iter().all(|&p| sign * (b - a).perp_dot(p - a) <= 0.0))
    };
    !separated(a, b) && !separated(b, a)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dense_tiles_clear_the_overlap_budget_and_detect_a_duplicate() {
        let mut triangles: Vec<_> = (0..64)
            .flat_map(|y| {
                (0..64).map(move |x| {
                    let p = Vec2::new(x as f32, y as f32);
                    [p, p + Vec2::X * 0.5, p + Vec2::Y * 0.5]
                })
            })
            .collect();
        let budget = triangles.len() * 12;
        assert_eq!(find_overlaps(&triangles, budget), (Vec::new(), true));
        let other = triangles.len();
        triangles.push(triangles[0]);
        assert_eq!(find_overlaps(&triangles, budget), (vec![0, other], true));
    }

    #[test]
    fn stretch_is_independent_of_rotation_and_uniform_scale() {
        let p = [Vec3::Y, Vec3::Y + Vec3::Z, Vec3::Y + Vec3::X];
        let uv = [Vec2::ONE, Vec2::ONE + Vec2::Y * 5.0, Vec2::ONE - Vec2::X * 5.0];
        assert!(review_layout(&p, &[[0, 1, 2]], &[uv]).stretched.is_empty());
        let stretched = [uv[0], uv[1], uv[2] - Vec2::X * 12.0];
        assert_eq!(review_layout(&p, &[[0, 1, 2]], &[stretched]).stretched, [0]);
    }

    #[test]
    fn overlap_checks_area_and_marks_both_faces_even_when_one_was_already_flagged() {
        let a = [Vec2::ZERO, Vec2::X, Vec2::Y];
        let adjacent = [Vec2::X, Vec2::ONE, Vec2::Y];
        let contained = a.map(|p| p * 0.3 + Vec2::splat(0.1));
        let duplicate = [a[0], a[2], a[1]];
        let touching = [Vec2::ONE, Vec2::ONE + Vec2::Y, Vec2::ONE + Vec2::X];
        let mut triangles = vec![a, adjacent, contained, duplicate, touching, [Vec2::ZERO; 3]];
        triangles.extend((0..12).map(|i| a.map(|p| p + Vec2::splat(i as f32 + 2.0))));
        assert_eq!(find_overlaps(&triangles, 20_000), (vec![0, 2, 3], true));
        assert_eq!(find_overlaps(&triangles, 0), (vec![], false));
    }

    #[test]
    fn recovery_accepts_a_shared_border_and_keeps_only_one_of_two_overlapping_candidates() {
        let base = [Vec2::ZERO, Vec2::X, Vec2::Y];
        let neighbor = [Vec2::X, Vec2::ONE, Vec2::Y];
        let competing = neighbor.map(|p| p * 0.2 + Vec2::splat(0.75));
        let distant = base.map(|p| p + Vec2::splat(2.0));
        let uv = [base, neighbor, competing, distant];
        let mut kept = [true, false, false, false];
        recover_clear_faces(&uv, &mut kept, [1, 2, 3]);
        assert_eq!(kept, [true, true, false, true]);
        let packed: Vec<_> = uv.into_iter().zip(kept).filter_map(|(face, kept)| kept.then_some(face)).collect();
        assert_eq!(check_overlaps(&packed), (Vec::new(), true));
    }
}
