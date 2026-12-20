//! Balance a conformal chart with a uniform-scale, locally rigid fit.

use super::{Cholesky, compact_row, iterate, product};
use glam::{DVec2, DVec3};

// A conformal chart has good local angles but can change scale considerably
// across the surface. Add a metric term to limit that change.
const METRIC_WEIGHT: f64 = 0.35;

struct Triangle {
    vertices: [usize; 3],
    width: f64,
    height: f64,
    slant: f64,
    gradients: [DVec2; 3],
    area_root: f64,
}

impl Triangle {
    fn new(points: &[DVec3], vertices: [usize; 3]) -> Option<Self> {
        let [a, b, c] = vertices.map(|i| points[i]);
        let ab = b - a;
        let ac = c - a;
        let width = ab.length();
        let area = ab.cross(ac).length();
        if !area.is_finite() || area <= 0.0 {
            return None;
        }
        let height = area / width;
        let slant = ab.dot(ac) / width;
        let area_root = area.sqrt();
        let gradients = [DVec2::new(-height, slant - width), DVec2::new(height, -slant), DVec2::new(0.0, width)]
            .map(|p| p / area_root);
        Some(Self { vertices, width, height, slant, gradients, area_root })
    }

    fn rotation(&self, uv: &[DVec2]) -> DVec2 {
        let [a, b, c] = self.vertices.map(|i| uv[i]);
        let x = (b - a) / self.width;
        let y = (c - a - x * self.slant) / self.height;
        // Closest proper rotation to the surface-to-UV Jacobian.
        (x + DVec2::new(y.y, -y.x)).normalize_or(DVec2::X)
    }
}

pub(in crate::unwrap) fn balance_density(
    points: &[DVec3],
    faces: &[[usize; 3]],
    mut uv: Vec<DVec2>,
    fixed: &[bool],
    work: &mut usize,
) -> Option<Vec<DVec2>> {
    let triangles = faces.iter().map(|&face| Triangle::new(points, face)).collect::<Option<Vec<_>>>()?;
    let area_3d: f64 = triangles.iter().map(|triangle| triangle.area_root.powi(2)).sum();
    let area_uv: f64 = faces
        .iter()
        .map(|face| {
            let [a, b, c] = face.map(|v| uv[v]);
            (b - a).perp_dot(c - a)
        })
        .sum();
    let scale = (area_uv / area_3d).sqrt();
    if !scale.is_finite() || scale <= 0.0 {
        return None;
    }

    let mut diagonal = vec![0.0; points.len()];
    let mut rows = vec![Vec::new(); points.len()];
    let mut fixed_term = vec![DVec2::ZERO; points.len()];
    let free: Vec<_> = (0..points.len()).filter(|&v| !fixed[v]).collect();
    for triangle in &triangles {
        for (i, (&v, g)) in triangle.vertices.iter().zip(triangle.gradients).enumerate() {
            if fixed[v] {
                continue;
            }
            diagonal[v] += g.length_squared();
            for (j, (&other, h)) in triangle.vertices.iter().zip(triangle.gradients).enumerate() {
                if i == j {
                    continue;
                }
                let coefficient = DVec2::new(g.dot(h), (1.0 - METRIC_WEIGHT) * g.perp_dot(h));
                if fixed[other] {
                    fixed_term[v] += product(coefficient, uv[other]);
                } else {
                    rows[v].push((other, coefficient));
                }
            }
        }
    }
    for &v in &free {
        if !diagonal[v].is_finite() || diagonal[v] <= 0.0 {
            return None;
        }
        compact_row(&mut rows[v], fixed);
    }

    let factor = Cholesky::new(&diagonal, &rows, &free);
    for _ in 0..14 {
        if *work == 0 {
            break;
        }
        let mut residual = vec![DVec2::ZERO; points.len()];
        for triangle in &triangles {
            let target = triangle.rotation(&uv) * (METRIC_WEIGHT * scale * triangle.area_root);
            for (&v, gradient) in triangle.vertices.iter().zip(triangle.gradients) {
                residual[v] += product(target, gradient);
            }
        }
        for &v in &free {
            residual[v] -=
                fixed_term[v] + uv[v] * diagonal[v] + rows[v].iter().map(|&(j, m)| product(m, uv[j])).sum::<DVec2>();
        }
        iterate(&mut uv, &free, &diagonal, &rows, residual, 768, work, Some(&factor))?;
    }
    Some(uv)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn balances_an_undersized_tip_with_the_anchors_held_fixed() {
        let points: Vec<_> =
            (0..=8).flat_map(|x| [DVec3::new(x as f64, 0.0, 0.0), DVec3::new(x as f64, 1.0, 0.0)]).collect();
        let faces: Vec<_> = (0..16).step_by(2).flat_map(|a| [[a, a + 2, a + 1], [a + 1, a + 2, a + 3]]).collect();
        let uv: Vec<_> = points
            .iter()
            .map(|p| {
                let u = (p.x.min(6.0) * 1.25) + ((p.x - 6.0).max(0.0) * 0.25);
                DVec2::new(u, p.y)
            })
            .collect();
        let fixed: Vec<_> = points.iter().map(|p| p.x == 0.0 || p.x == 8.0).collect();
        let balanced = balance_density(&points, &faces, uv.clone(), &fixed, &mut 100_000).unwrap();
        for (v, &fixed) in fixed.iter().enumerate() {
            if fixed {
                assert_eq!(balanced[v], uv[v]);
            }
        }
        assert!((balanced[16] - balanced[14]).length() > 0.9);
        assert!(faces.iter().all(|f| {
            let [a, b, c] = f.map(|v| balanced[v]);
            (b - a).perp_dot(c - a) > 0.0
        }));
    }
}
