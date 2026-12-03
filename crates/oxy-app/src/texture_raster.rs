//! Shared UV texel iteration for texture projection and baking.

use glam::{Mat2, Vec2, Vec3};
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) const NEIGHBORS: [[isize; 2]; 8] = [[-1, 0], [1, 0], [0, -1], [0, 1], [-1, -1], [1, 1], [1, -1], [-1, 1]];

pub(crate) fn visit_triangle(
    [w, h]: [u32; 2],
    corners: [Vec2; 3],
    cancelled: &AtomicBool,
    mut visit: impl FnMut(usize, Vec3),
) -> Option<()> {
    let extent = Vec2::new(w as f32, h as f32);
    let [a, b, c] = corners.map(|uv| Vec2::new(uv.x, 1.0 - uv.y) * extent);
    let axes = Mat2::from_cols(b - a, c - a);
    if axes.determinant().abs() < 1e-8 {
        return Some(());
    }
    let bary = axes.inverse();
    let lo = (a.min(b).min(c) - Vec2::splat(0.5)).ceil().max(Vec2::ZERO);
    let hi = (a.max(b).max(c) - Vec2::splat(0.5)).floor().min(extent - Vec2::ONE);
    if lo.cmpgt(hi).any() {
        return Some(());
    }
    for y in lo.y as usize..=hi.y as usize {
        if cancelled.load(Ordering::Relaxed) {
            return None;
        }
        let row = y * w as usize;
        for x in lo.x as usize..=hi.x as usize {
            let uv = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
            let bc = bary * (uv - a);
            let weights = Vec3::new(1.0 - bc.x - bc.y, bc.x, bc.y);
            if weights.min_element() >= -1e-6 {
                visit(row + x, weights);
            }
        }
    }
    Some(())
}

pub(crate) fn pad_gutter([w, h]: [u32; 2], occupied: &[bool], mut copy: impl FnMut(usize, usize, usize) -> bool) {
    let (w, h) = (w as isize, h as isize);
    // Only copy from covered texels into empty gutters so neighbors in a
    // different island remain intact. Cardinal neighbors are visited first.
    for (index, &inside) in occupied.iter().enumerate() {
        if inside {
            continue;
        }
        let (x, y) = (index as isize % w, index as isize / w);
        for (direction, [dx, dy]) in NEIGHBORS.into_iter().enumerate() {
            let (nx, ny) = (x + dx, y + dy);
            if !(0..w).contains(&nx) || !(0..h).contains(&ny) {
                continue;
            }
            let from = (ny * w + nx) as usize;
            if occupied[from] && copy(from, index, direction ^ 1) {
                break;
            }
        }
    }
}
