//! Least-squares conformal maps (Lévy et al., SIGGRAPH 2002) for disk charts.
//! Each row minimizes a triangle's Cauchy–Riemann residual, weighted by area.

use glam::{DVec2, DVec3};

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
    mut uv: Vec<DVec2>,
    fixed: &[bool],
    iterations: usize,
    work: &mut usize,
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
        rows[v].retain(|(j, _)| !fixed[*j]);
        rows[v].sort_unstable_by_key(|&(j, _)| j);
        let mut len = 0;
        for i in 0..rows[v].len() {
            let (j, coefficient) = rows[v][i];
            if len > 0 && rows[v][len - 1].0 == j {
                rows[v][len - 1].1 += coefficient;
            } else {
                rows[v][len] = (j, coefficient);
                len += 1;
            }
        }
        rows[v].truncate(len);
    }
    let mut direction = vec![DVec2::ZERO; points.len()];
    let mut applied = direction.clone();
    for &v in &free {
        direction[v] = residual[v] / diagonal[v];
    }
    let mut rr = preconditioned_norm(&free, &residual, &diagonal);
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
        for &v in &free {
            applied[v] =
                direction[v] * diagonal[v] + rows[v].iter().map(|&(j, m)| product(m, direction[j])).sum::<DVec2>();
        }
        let denom: f64 = free.iter().map(|&v| direction[v].dot(applied[v])).sum();
        let step = rr / denom;
        if denom <= 0.0 || !step.is_finite() {
            return None;
        }
        for &v in &free {
            uv[v] += direction[v] * step;
            residual[v] -= applied[v] * step;
        }
        let next = preconditioned_norm(&free, &residual, &diagonal);
        let beta = next / rr;
        for &v in &free {
            direction[v] = residual[v] / diagonal[v] + direction[v] * beta;
        }
        rr = next;
    }
    uv.iter().all(|p| p.is_finite()).then_some(uv)
}

pub(super) fn product(a: DVec2, b: DVec2) -> DVec2 {
    DVec2::new(a.x * b.x - a.y * b.y, a.x * b.y + a.y * b.x)
}

fn preconditioned_norm(free: &[usize], residual: &[DVec2], diagonal: &[f64]) -> f64 {
    free.iter().map(|&v| residual[v].length_squared() / diagonal[v]).sum()
}
