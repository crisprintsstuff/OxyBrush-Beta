//! Fit the cut chart gradients on a single constrained integer grid.
//! Integer chart transitions follow the model in RFC 0044 and Bommes et
//! al., Integer-Grid Maps for Reliable Quad Meshing (SIGGRAPH 2013).

use super::{Grid, Transform};
use glam::{DVec2, Vec2};

const ANCHOR_WEIGHT: f64 = 0.025;

struct Edge {
    a: usize,
    b: usize,
    error: DVec2,
}

impl Grid {
    fn vary(&self, i: usize, x: &[DVec2]) -> DVec2 {
        let (root, frame) = self.maps[i];
        Transform::rotate(x[root], frame.turns)
    }

    fn accumulate(&self, i: usize, delta: DVec2, sum: &mut [DVec2]) {
        let (root, frame) = self.maps[i];
        if !self.fixed[root] {
            sum[root] += Transform::rotate(delta, (4 - frame.turns) % 4);
        }
    }
}

pub(super) fn fit(
    grid: &mut Grid,
    triangles: &[[usize; 3]],
    initial: &[Vec2],
    step: impl Fn(usize, usize) -> Vec2,
) -> Option<()> {
    let mut pairs = Vec::with_capacity(triangles.len() * 3);
    for &[a, b, c] in triangles {
        for [u, v] in [[a, b], [b, c], [c, a]] {
            pairs.push([u.min(v), u.max(v)]);
        }
    }
    pairs.sort_unstable();
    pairs.dedup();
    let target: Vec<_> = initial.iter().map(|uv| uv.as_dvec2()).collect();
    let edges = pairs
        .into_iter()
        .map(|[a, b]| {
            let current = *grid.coordinates.get(b)? - *grid.coordinates.get(a)?;
            let error = step(a, b).as_dvec2() - current;
            error.is_finite().then_some(Edge { a, b, error })
        })
        .collect::<Option<Vec<_>>>()?;
    let offsets = solve(grid, &target, &edges)?;
    for i in 0..grid.coordinates.len() {
        let delta = grid.vary(i, &offsets);
        grid.coordinates[i] += delta;
    }
    Some(())
}

fn solve(grid: &Grid, target: &[DVec2], edges: &[Edge]) -> Option<Vec<DVec2>> {
    let size = target.len();
    let mut x = vec![DVec2::ZERO; size];
    let mut residual = x.clone();
    let mut diagonal = vec![0.0; size];
    for (i, &uv) in target.iter().enumerate() {
        grid.accumulate(i, ANCHOR_WEIGHT * (uv - grid.coordinates[i]), &mut residual);
        diagonal[grid.maps[i].0] += ANCHOR_WEIGHT;
    }
    for &Edge { a, b, error } in edges {
        grid.accumulate(a, -error, &mut residual);
        grid.accumulate(b, error, &mut residual);
        diagonal[grid.maps[a].0] += 1.0;
        diagonal[grid.maps[b].0] += 1.0;
    }
    let mut direction: Vec<_> = residual.iter().zip(&diagonal).map(|(&r, &d)| r / d.max(ANCHOR_WEIGHT)).collect();
    let mut product = x.clone();
    let dot = |a: &[DVec2], b: &[DVec2]| a.iter().zip(b).map(|(&a, &b)| a.dot(b)).sum::<f64>();
    let mut rr = dot(&residual, &direction);
    let tolerance = (rr * 1e-12).max(1e-20);
    // Free chart vertices and welded seam representatives share this
    // least-squares system. Rotating directions through the seam maps
    // makes every iterate satisfy the exact integer constraints.
    for _ in 0..128 {
        if rr <= tolerance {
            break;
        }
        product.fill(DVec2::ZERO);
        for i in 0..size {
            grid.accumulate(i, ANCHOR_WEIGHT * grid.vary(i, &direction), &mut product);
        }
        for &Edge { a, b, .. } in edges {
            let delta = grid.vary(b, &direction) - grid.vary(a, &direction);
            grid.accumulate(a, -delta, &mut product);
            grid.accumulate(b, delta, &mut product);
        }
        let denom = dot(&product, &direction);
        if !denom.is_finite() || denom <= 0.0 {
            return None;
        }
        let alpha = rr / denom;
        for i in 0..size {
            x[i] += alpha * direction[i];
            residual[i] -= alpha * product[i];
        }
        let next: f64 = residual.iter().zip(&diagonal).map(|(&r, &d)| r.length_squared() / d.max(ANCHOR_WEIGHT)).sum();
        let beta = next / rr;
        for i in 0..size {
            direction[i] = residual[i] / diagonal[i].max(ANCHOR_WEIGHT) + beta * direction[i];
        }
        rr = next;
    }
    x.iter().all(|p| p.is_finite()).then_some(x)
}
