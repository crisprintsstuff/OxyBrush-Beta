//! Least-squares conformal maps (Lévy et al., SIGGRAPH 2002) for disk charts.
//! Each row minimizes a triangle's Cauchy–Riemann residual, weighted by area.

use glam::{DVec2, DVec3};

mod metric;
mod preconditioner;

pub(crate) use metric::balance_density;
use preconditioner::Cholesky;

pub(super) fn flatten(
    points: &[DVec3],
    faces: &[[usize; 3]],
    border: &[usize],
    initial: &[DVec2],
    work: &mut usize,
) -> Option<(Vec<DVec2>, Vec<DVec2>)> {
    let farthest = |from: usize| {
        border.iter().copied().max_by(|&a, &b| {
            points[a].distance_squared(points[from]).total_cmp(&points[b].distance_squared(points[from]))
        })
    };
    let a = farthest(*border.first()?)?;
    let b = farthest(a)?;

    let axis = initial[b] - initial[a];
    let rotation = DVec2::new(axis.x, -axis.y) / axis.length_squared();
    if !rotation.is_finite() {
        return None;
    }
    let mut uv: Vec<_> = initial.iter().map(|&p| product(rotation, p - initial[a])).collect();
    uv[a] = DVec2::ZERO;
    uv[b] = DVec2::X;
    let mut fixed = vec![false; uv.len()];
    fixed[a] = true;
    fixed[b] = true;
    let solved = solve(points, faces, uv.clone(), &fixed, work)?;
    Some((uv, solved))
}

pub(super) fn solve(
    points: &[DVec3],
    faces: &[[usize; 3]],
    uv: Vec<DVec2>,
    fixed: &[bool],
    work: &mut usize,
) -> Option<Vec<DVec2>> {
    solve_with_limit(points, faces, uv, fixed, 512, work)
}

pub(super) fn solve_with_limit(
    points: &[DVec3],
    faces: &[[usize; 3]],
    uv: Vec<DVec2>,
    fixed: &[bool],
    iterations: usize,
    work: &mut usize,
) -> Option<Vec<DVec2>> {
    solve_system(points, faces, uv, fixed, iterations, work, false)
}

pub(super) fn solve_preconditioned(
    points: &[DVec3],
    faces: &[[usize; 3]],
    uv: Vec<DVec2>,
    fixed: &[bool],
    work: &mut usize,
) -> Option<Vec<DVec2>> {
    solve_system(points, faces, uv, fixed, 2048, work, true)
}

fn solve_system(
    points: &[DVec3],
    faces: &[[usize; 3]],
    mut uv: Vec<DVec2>,
    fixed: &[bool],
    iterations: usize,
    work: &mut usize,
    preconditioned: bool,
) -> Option<Vec<DVec2>> {
    let mut diagonal = vec![0.0; points.len()];
    let mut rows = vec![Vec::<(usize, DVec2)>::new(); points.len()];
    for &face in faces {
        let [a, b, c] = face.map(|i| points[i]);
        let ab = b - a;
        let ac = c - a;
        let w = ab.length();
        let h = ab.cross(ac).length() / w;
        let x = ab.dot(ac) / w;
        let inverse = (w * h).sqrt().recip();
        let gradients = [DVec2::new(-h, x - w), DVec2::new(h, -x), DVec2::new(0.0, w)].map(|p| p * inverse);
        for (i, g) in gradients.into_iter().enumerate() {
            let v = face[i];
            if fixed[v] {
                continue;
            }
            diagonal[v] += g.length_squared();
            for (j, other) in gradients.into_iter().enumerate() {
                if j != i {
                    rows[v].push((face[j], DVec2::new(g.dot(other), g.perp_dot(other))));
                }
            }
        }
    }

    let free: Vec<_> = (0..points.len()).filter(|&i| !fixed[i]).collect();
    let mut residual = vec![DVec2::ZERO; points.len()];
    for &v in &free {
        if !diagonal[v].is_finite() || diagonal[v] <= 0.0 {
            return None;
        }
        residual[v] = -(uv[v] * diagonal[v] + rows[v].iter().map(|&(j, m)| product(m, uv[j])).sum::<DVec2>());
        compact_row(&mut rows[v], fixed);
    }
    let factor = preconditioned.then(|| Cholesky::new(&diagonal, &rows, &free));
    iterate(&mut uv, &free, &diagonal, &rows, residual, iterations, work, factor.as_ref())?;
    Some(uv)
}

fn compact_row(row: &mut Vec<(usize, DVec2)>, fixed: &[bool]) {
    row.retain(|(j, _)| !fixed[*j]);
    row.sort_unstable_by_key(|&(j, _)| j);
    let mut len = 0;
    for i in 0..row.len() {
        let (j, coefficient) = row[i];
        if len > 0 && row[len - 1].0 == j {
            row[len - 1].1 += coefficient;
        } else {
            row[len] = (j, coefficient);
            len += 1;
        }
    }
    row.truncate(len);
}

#[allow(clippy::too_many_arguments)]
fn iterate(
    uv: &mut [DVec2],
    free: &[usize],
    diagonal: &[f64],
    rows: &[Vec<(usize, DVec2)>],
    mut residual: Vec<DVec2>,
    iterations: usize,
    work: &mut usize,
    factor: Option<&Cholesky>,
) -> Option<()> {
    let mut direction = vec![DVec2::ZERO; uv.len()];
    let mut applied = direction.clone();
    let mut conditioned = direction.clone();
    let mut rr = precondition(free, diagonal, factor, &residual, &mut conditioned);
    direction.copy_from_slice(&conditioned);
    let tolerance = rr * 1e-12 + 1e-30;
    for _ in 0..iterations {
        if rr <= tolerance {
            break;
        }
        let Some(remaining) = work.checked_sub(free.len()) else {
            *work = 0;
            break;
        };
        *work = remaining;
        for &v in free {
            applied[v] =
                direction[v] * diagonal[v] + rows[v].iter().map(|&(j, m)| product(m, direction[j])).sum::<DVec2>();
        }
        let denom: f64 = free.iter().map(|&v| direction[v].dot(applied[v])).sum();
        let step = rr / denom;
        if denom <= 0.0 || !step.is_finite() {
            return None;
        }
        for &v in free {
            uv[v] += direction[v] * step;
            residual[v] -= applied[v] * step;
        }
        let next = precondition(free, diagonal, factor, &residual, &mut conditioned);
        let beta = next / rr;
        for &v in free {
            direction[v] = conditioned[v] + direction[v] * beta;
        }
        rr = next;
    }
    uv.iter().all(|p| p.is_finite()).then_some(())
}

pub(super) fn product(a: DVec2, b: DVec2) -> DVec2 {
    DVec2::new(a.x * b.x - a.y * b.y, a.x * b.y + a.y * b.x)
}

fn precondition(
    free: &[usize],
    diagonal: &[f64],
    factor: Option<&Cholesky>,
    residual: &[DVec2],
    conditioned: &mut [DVec2],
) -> f64 {
    if let Some(factor) = factor {
        factor.apply(free, residual, conditioned);
        free.iter().map(|&v| residual[v].dot(conditioned[v])).sum()
    } else {
        for &v in free {
            conditioned[v] = residual[v] / diagonal[v];
        }
        free.iter().map(|&v| residual[v].length_squared() / diagonal[v]).sum()
    }
}
