//! Fit the three surface angles of each triangle in UV space.
//! Shared chart vertices enforce connectivity during the solve.
use glam::{DVec2, DVec3};

struct Term {
    ids: [usize; 3],
    target: [f64; 3],
}

fn terms(points: &[DVec3], faces: &[[usize; 3]]) -> Vec<Term> {
    faces
        .iter()
        .map(|&ids| {
            let target = std::array::from_fn(|i| {
                let p = points[ids[i]];
                let a = points[ids[(i + 1) % 3]] - p;
                let b = points[ids[(i + 2) % 3]] - p;
                a.cross(b).length().atan2(a.dot(b))
            });
            Term { ids, target }
        })
        .collect()
}

// Half the squared error in radians. The diagonal of JᵀJ accounts for
// short edges, whose direction changes rapidly for small vertex motions.
fn score(terms: &[Term], uv: &[DVec2], mut derivatives: Option<(&mut [DVec2], &mut [f64])>) -> f64 {
    let mut total = 0.;
    for t in terms {
        for i in 0..3 {
            let [p, q, r] = [t.ids[i], t.ids[(i + 1) % 3], t.ids[(i + 2) % 3]];
            let a = uv[q] - uv[p];
            let b = uv[r] - uv[p];
            let det = a.perp_dot(b);
            if det <= 0. {
                return f64::INFINITY;
            }
            let error = det.atan2(a.dot(b)) - t.target[i];
            total += 0.5 * error * error;
            if let Some((gradient, diagonal)) = &mut derivatives {
                // angle = arg(b) - arg(a)
                let dq = -a.perp() / a.length_squared();
                let dr = b.perp() / b.length_squared();
                for (v, d) in [(p, -dq - dr), (q, dq), (r, dr)] {
                    gradient[v] += d * error;
                    diagonal[v] += d.length_squared();
                }
            }
        }
    }
    total
}

pub(super) fn minimize(
    points: &[DVec3],
    faces: &[[usize; 3]],
    mut uv: Vec<DVec2>,
    work: &mut usize,
) -> Option<Vec<DVec2>> {
    let terms = terms(points, faces);
    let mut gradient = vec![DVec2::ZERO; uv.len()];
    let mut diagonal = vec![0.; uv.len()];
    let mut trial = uv.clone();
    for _ in 0..24 {
        gradient.fill(DVec2::ZERO);
        diagonal.fill(0.);
        *work = work.checked_sub(faces.len())?;
        let before = score(&terms, &uv, Some((&mut gradient, &mut diagonal)));
        if !before.is_finite() {
            return None;
        }
        if before < 1e-20 {
            break;
        }
        let mut step = 1.;
        let mut accepted = false;
        for _ in 0..10 {
            *work = work.checked_sub(faces.len())?;
            for i in 0..uv.len() {
                trial[i] = uv[i] - gradient[i] * (step / diagonal[i]);
            }
            if score(&terms, &trial, None) < before * (1. - 1e-10) {
                std::mem::swap(&mut trial, &mut uv);
                accepted = true;
                break;
            }
            step *= 0.5;
        }
        if !accepted {
            break;
        }
    }
    Some(uv)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn angle_error_decreases_without_reversing_a_face() {
        let points = [DVec3::ZERO, DVec3::X, DVec3::Y, DVec3::ONE];
        let faces = [[0, 1, 2], [2, 1, 3]];
        let uv = vec![DVec2::ZERO, DVec2::X * 2., DVec2::Y, DVec2::ONE];
        let target = terms(&points, &faces);
        let before = score(&target, &uv, None);
        let mut work = 10000;
        let result = minimize(&points, &faces, uv, &mut work).unwrap();
        assert!(score(&target, &result, None) < before * 0.01);
    }
}
