//! Repair signed chart area in the same root coordinates as the grid fit.

use super::{Grid, Transform};
use glam::{DVec2, Vec2};

pub(super) const MIN_AREA: f64 = 4e-6;
const MAX_SWEEPS: usize = 96;

struct Face {
    vertices: [usize; 3],
    min_area: f64,
    max_step: f64,
}

pub(super) fn pinned_folds(grid: &Grid, triangles: &[[usize; 3]]) -> usize {
    triangles
        .iter()
        .filter(|face| {
            face.iter().all(|&v| grid.fixed[grid.maps[v].0]) && !positive(face.map(|v| grid.coordinates[v]), MIN_AREA)
        })
        .count()
}

pub(super) fn repair(grid: &mut Grid, triangles: &[[usize; 3]], step: impl Fn(usize, usize) -> Vec2) -> Option<()> {
    let mut needs_repair = false;
    for &face in triangles {
        if positive(face.map(|v| grid.coordinates[v]), MIN_AREA) {
            continue;
        }
        if face.iter().all(|&v| grid.fixed[grid.maps[v].0]) {
            return None;
        }
        needs_repair = true;
    }
    if !needs_repair {
        return Some(());
    }

    let faces: Vec<_> = triangles
        .iter()
        .map(|&vertices @ [a, b, c]| {
            let ab = step(a, b).as_dvec2();
            let ac = step(a, c).as_dvec2();
            let min_area = (0.04 * ab.perp_dot(ac).abs()).max(2.0 * MIN_AREA);
            Face { vertices, min_area, max_step: 0.5 * ab.length().max(ac.length()).max((ac - ab).length()) }
        })
        .collect();
    let mut roots = grid.coordinates.clone();
    for sweep in 0..MAX_SWEEPS {
        // Alternate the order so an early seam has no permanent priority.
        if sweep % 2 == 0 {
            faces.iter().for_each(|face| project(grid, &mut roots, face));
        } else {
            faces.iter().rev().for_each(|face| project(grid, &mut roots, face));
        }
        if faces.iter().all(|face| positive(points(grid, &roots, face.vertices), MIN_AREA)) {
            for (coordinate, &(root, frame)) in grid.coordinates.iter_mut().zip(&grid.maps) {
                *coordinate = frame.apply(roots[root]);
            }
            return Some(());
        }
    }
    None
}

fn positive([a, b, c]: [DVec2; 3], min_area: f64) -> bool {
    let area = (b - a).perp_dot(c - a);
    area.is_finite() && area > min_area
}

fn points(grid: &Grid, roots: &[DVec2], vertices: [usize; 3]) -> [DVec2; 3] {
    vertices.map(|v| {
        let (root, frame) = grid.maps[v];
        frame.apply(roots[root])
    })
}

fn project(grid: &Grid, roots: &mut [DVec2], face: &Face) {
    let [a, b, c] = points(grid, roots, face.vertices);
    let area = (b - a).perp_dot(c - a);
    if area >= face.min_area || !area.is_finite() {
        return;
    }
    let gradients = [(c - b).perp(), (a - c).perp(), (b - a).perp()];
    let mut directions = [(usize::MAX, DVec2::ZERO); 3];
    for (vertex, gradient) in face.vertices.into_iter().zip(gradients) {
        let (root, frame) = grid.maps[vertex];
        if !grid.fixed[root]
            && let Some((id, direction)) = directions.iter_mut().find(|(id, _)| *id == root || *id == usize::MAX)
        {
            *id = root;
            *direction += Transform::rotate(gradient, (4 - frame.turns) % 4);
        }
    }
    let norm = directions.iter().map(|(_, direction)| direction.length_squared()).sum::<f64>();
    if norm <= 1e-24 {
        return;
    }
    let scale = ((face.min_area - area) / norm).min(face.max_step / norm.sqrt());
    for (root, direction) in directions {
        if root != usize::MAX {
            roots[root] += scale * direction;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unfolds_a_triangle_without_breaking_a_rotated_seam() {
        let rotated = Transform { turns: 1, shift: DVec2::new(3.0, 2.0) };
        let mut grid = Grid {
            coordinates: vec![
                DVec2::ZERO,
                DVec2::X,
                DVec2::Y,
                rotated.apply(DVec2::ZERO),
                rotated.apply(DVec2::X),
                DVec2::new(2.5, 2.5),
            ],
            maps: vec![
                (0, Transform::IDENTITY),
                (1, Transform::IDENTITY),
                (2, Transform::IDENTITY),
                (0, rotated),
                (1, rotated),
                (5, Transform::IDENTITY),
            ],
            fixed: vec![true, false, false, false, false, false],
        };
        let triangles = [[0, 1, 2], [4, 3, 5]];
        let mut target = grid.coordinates.clone();
        target[5] = DVec2::new(4.0, 2.5);
        assert!(!positive(triangles[1].map(|v| grid.coordinates[v]), MIN_AREA));
        repair(&mut grid, &triangles, |a, b| (target[b] - target[a]).as_vec2()).unwrap();
        assert!(triangles.iter().all(|face| positive(face.map(|v| grid.coordinates[v]), MIN_AREA)));
        assert_eq!(grid.coordinates[0], DVec2::ZERO);
        assert_eq!(grid.coordinates[3], rotated.apply(grid.coordinates[0]));
        assert_eq!(grid.coordinates[4], rotated.apply(grid.coordinates[1]));
    }

    #[test]
    fn leaves_an_unrepairable_pinned_fold_unmodified() {
        let coordinates = vec![DVec2::ZERO, DVec2::Y, DVec2::X];
        let mut grid = Grid {
            coordinates: coordinates.clone(),
            maps: (0..3).map(|i| (i, Transform::IDENTITY)).collect(),
            fixed: vec![true; 3],
        };
        assert!(repair(&mut grid, &[[0, 1, 2]], |a, b| (coordinates[b] - coordinates[a]).as_vec2()).is_none());
        assert_eq!(grid.coordinates, coordinates);
    }
}
