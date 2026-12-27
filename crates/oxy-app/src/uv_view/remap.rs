//! Explicit UV edits that cannot use a single positive-determinant affine.
use super::{DraftOperation, Layout, snapping};
use glam::Vec2;
use std::collections::HashSet;

#[derive(Clone, Copy)]
pub(super) enum Command {
    Flip(usize),
    Pixels { size: [u32; 2], centers: bool, bounds: bool },
    Individual(glam::DAffine2),
}

pub(super) struct Edit {
    mask: Vec<[bool; 3]>,
    islands: Vec<u32>,
    command: Command,
    pivot: Vec2,
    origins: Vec<Vec2>,
}

impl Edit {
    pub(super) fn new(
        layout: &Layout,
        fans: &HashSet<u32>,
        shells: &[u32],
        command: Command,
        pivot: Vec2,
        origins: &super::pivot::Origins,
    ) -> Self {
        let ids: HashSet<_> = shells.iter().copied().collect();
        let mask = layout
            .fans
            .as_chunks::<3>()
            .0
            .iter()
            .enumerate()
            .map(
                |(f, points)| {
                    if ids.contains(&layout.islands[f]) { [true; 3] } else { points.map(|p| fans.contains(&p)) }
                },
            )
            .collect();
        Self {
            mask,
            islands: shells.to_vec(),
            command,
            pivot,
            origins: if origins.is_empty() {
                vec![]
            } else {
                layout.islands.iter().map(|id| origins.get(id).copied().unwrap_or(pivot)).collect()
            },
        }
    }

    pub(super) fn apply(self, uv: &[[Vec2; 3]], pins: &[u32]) -> Result<(DraftOperation, Vec<[Vec2; 3]>), String> {
        if self.mask.len() != uv.len() || pins.iter().any(|&p| self.mask.as_flattened().get(p as usize) != Some(&false))
        {
            return Err("Select unpinned UVs to transform.".into());
        }
        let mut corners = uv.to_vec();
        let mut outside_base_tile = false;
        let mut flipped_faces = 0;
        let area = |[a, b, c]: [Vec2; 3]| (b.as_dvec2() - a.as_dvec2()).perp_dot(c.as_dvec2() - a.as_dvec2());
        for (face, (tri, mask)) in corners.iter_mut().zip(self.mask).enumerate() {
            if !mask.contains(&true) {
                continue;
            }
            for (p, selected) in tri.iter_mut().zip(mask) {
                if !selected {
                    continue;
                }
                let center = self.origins.get(face).copied().unwrap_or(self.pivot);
                match self.command {
                    Command::Pixels { size, centers, bounds } => *p = rounded(*p, size, centers, bounds),

                    Command::Individual(t) => *p = super::pivot::around(t, *p, center),
                    Command::Flip(axis) => p[axis] = (2. * f64::from(center[axis]) - f64::from(p[axis])) as f32,
                }
                outside_base_tile |= !snapping::inside(*p);
            }
            let a = area(*tri);
            if !a.is_finite() || a == 0. {
                return Err("This transform would collapse UV triangles.".into());
            }
            if a * area(uv[face]) < 0. {
                if matches!(self.command, Command::Pixels { .. }) {
                    return Err("Rounding would flip UV triangles. Try a higher resolution.".into());
                }
                flipped_faces += 1;
            }
        }
        if corners == uv {
            return Err("UVs already match the requested positions.".into());
        }
        Ok((DraftOperation::Transform { islands: self.islands, outside_base_tile, flipped_faces }, corners))
    }
}

fn rounded(p: Vec2, size: [u32; 2], centers: bool, bounds: bool) -> Vec2 {
    let n = glam::DVec2::from_array(size.map(f64::from));
    let grid = p.as_dvec2() * n;
    if !centers {
        return (grid.round() / n).as_vec2();
    }
    let center = grid.floor() + glam::DVec2::splat(0.5);
    let half = glam::DVec2::splat(0.5);
    let target = if bounds { center.clamp(half, n - half) } else { center };
    (target / n).as_vec2()
}
#[test]
fn uv_series_pixels_use_rectangular_textures_and_signed_tiles() {
    assert_eq!(rounded(Vec2::new(-0.26, 1.13), [4, 8], false, false), Vec2::new(-0.25, 1.125));
    assert_eq!(rounded(Vec2::new(-0.26, 1.13), [4, 8], true, false), Vec2::new(-0.375, 1.1875));
    assert_eq!(rounded(Vec2::ONE, [4, 8], true, true), Vec2::new(0.875, 0.9375));
}
