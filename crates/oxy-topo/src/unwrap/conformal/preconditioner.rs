//! Incomplete Cholesky factorization for the complex Hermitian chart matrix.

use super::product;
use glam::DVec2;

pub(super) struct Cholesky {
    lower: Vec<Vec<(usize, DVec2)>>,
    pivot: Vec<f64>,
}

impl Cholesky {
    pub(super) fn new(diagonal: &[f64], rows: &[Vec<(usize, DVec2)>], free: &[usize]) -> Self {
        let mut lower = vec![Vec::<(usize, DVec2)>::new(); diagonal.len()];
        let mut pivot = vec![0.0; diagonal.len()];
        for &v in free {
            let mut row = Vec::new();
            for &(u, coefficient) in rows[v].iter().take_while(|&&(u, _)| u < v) {
                let mut entry = coefficient;
                let mut earlier = lower[u].iter().peekable();
                for &(j, m) in &row {
                    while earlier.peek().is_some_and(|&&(k, _)| k < j) {
                        earlier.next();
                    }
                    if let Some(&(_, n)) = earlier.next_if(|&&(k, _)| k == j) {
                        entry -= product(m, DVec2::new(n.x, -n.y));
                    }
                }
                row.push((u, entry / pivot[u]));
            }
            let remaining = diagonal[v] - row.iter().map(|(_, m)| m.length_squared()).sum::<f64>();
            // Dropping fill can produce small pivots even though the original
            // matrix is positive definite. Keep the preconditioner invertible.
            pivot[v] = remaining.max(diagonal[v] * 0.05).sqrt();
            lower[v] = row;
        }
        Self { lower, pivot }
    }

    pub(super) fn apply(&self, free: &[usize], residual: &[DVec2], result: &mut [DVec2]) {
        for &v in free {
            let known = self.lower[v].iter().map(|&(u, m)| product(m, result[u])).sum::<DVec2>();
            result[v] = (residual[v] - known) / self.pivot[v];
        }
        for &v in free.iter().rev() {
            result[v] /= self.pivot[v];
            let value = result[v];
            for &(u, m) in &self.lower[v] {
                result[u] -= product(DVec2::new(m.x, -m.y), value);
            }
        }
    }
}
