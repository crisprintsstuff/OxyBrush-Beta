//! Align rebuilt charts to hard UV constraints.

use glam::{DVec2, Vec2};

use crate::{unwrap::solve_harmonic, uv_cut::UvCutTopology};

use super::valid_edit;

/// First fit a similarity to each chart's anchors, then interpolate any
/// residual offsets with the anchors fixed. Free charts keep their placement.
pub(super) fn fit_pinned_charts(
    cut: &UvCutTopology,
    placed: &[[Vec2; 3]],
    original: &[[Vec2; 3]],
    pins: &[usize],
) -> Option<Vec<[Vec2; 3]>> {
    let (corners, mirrored) = align_charts(cut, placed, original, pins, true)?;
    placed
        .iter()
        .zip(&corners)
        .zip(&cut.triangles)
        .all(|((&before, &after), face)| {
            let [a, b, c] = after;
            valid_edit(before, if mirrored[face[0]] { [a, c, b] } else { after })
        })
        .then_some(corners)
}

/// An intermediate fit only. A curved stitch can repair folds in the
/// harmonic seed, but callers must validate winding before using it.
pub(super) fn stitch_seed(
    cut: &UvCutTopology,
    placed: &[[Vec2; 3]],
    targets: &[[Vec2; 3]],
    anchors: &[usize],
) -> Option<Vec<[Vec2; 3]>> {
    align_charts(cut, placed, targets, anchors, false).map(|(corners, _)| corners)
}

fn align_charts(
    cut: &UvCutTopology,
    placed: &[[Vec2; 3]],
    original: &[[Vec2; 3]],
    pins: &[usize],
    allow_reflection: bool,
) -> Option<(Vec<[Vec2; 3]>, Vec<bool>)> {
    let count = cut.source_vertices.len();
    let mut points = vec![DVec2::ZERO; count];
    let mut neighbors = vec![Vec::new(); count];
    for (&ids, &uv) in cut.triangles.iter().zip(placed) {
        for (&id, point) in ids.iter().zip(uv) {
            points[id] = point.as_dvec2();
        }
        let [a, b, c] = ids;
        for (a, b) in [(a, b), (b, c), (c, a)] {
            neighbors[a].push(b);
            neighbors[b].push(a);
        }
    }
    for row in &mut neighbors {
        row.sort_unstable();
        row.dedup();
    }

    let mut anchors = vec![None; count];
    for &pin in pins {
        let (face, corner) = (pin / 3, pin % 3);
        let uv = original[face][corner];
        let vertex = cut.triangles[face][corner];
        if anchors[vertex].is_some_and(|previous| previous != uv) {
            return None;
        }
        anchors[vertex] = Some(uv);
    }

    let mut fixed = vec![false; count];
    let mut offsets = vec![DVec2::ZERO; count];
    let mut mirrored = vec![false; count];
    let mut seen = vec![false; count];
    for start in 0..count {
        if std::mem::replace(&mut seen[start], true) {
            continue;
        }
        let mut chart = vec![start];
        let mut at = 0;
        while at < chart.len() {
            for &neighbor in &neighbors[chart[at]] {
                if !std::mem::replace(&mut seen[neighbor], true) {
                    chart.push(neighbor);
                }
            }
            at += 1;
        }

        let paired: Vec<_> =
            chart.iter().filter_map(|&v| anchors[v].map(|target| (points[v], target.as_dvec2()))).collect();
        if paired.is_empty() {
            for vertex in chart {
                fixed[vertex] = true;
            }
            continue;
        }
        let (a, b) = paired.iter().fold((DVec2::ZERO, DVec2::ZERO), |(a, b), &(p, q)| (a + p, b + q));
        let from = a / paired.len() as f64;
        let to = b / paired.len() as f64;
        let (covariance, reflected, spread) =
            paired.iter().fold((DVec2::ZERO, DVec2::ZERO, 0.0), |(covariance, reflected, spread), &(p, q)| {
                let (p, q) = (p - from, q - to);
                let reflected_p = DVec2::new(p.x, -p.y);
                (
                    covariance + DVec2::new(p.dot(q), p.perp_dot(q)),
                    reflected + DVec2::new(reflected_p.dot(q), reflected_p.perp_dot(q)),
                    spread + p.length_squared(),
                )
            });
        // Three or more anchors can specify a reflected chart. Choose the
        // orientation with the lower anchor residual, keeping ties unreflected.
        let mirror = allow_reflection && reflected.length_squared() > covariance.length_squared() * (1.0 + 1e-12);
        let covariance = if mirror { reflected } else { covariance };
        let transform = if spread > 0.0 && covariance != DVec2::ZERO { covariance / spread } else { DVec2::X };
        for vertex in chart {
            let mut delta = points[vertex] - from;
            if mirror {
                delta.y = -delta.y;
                mirrored[vertex] = true;
            }
            points[vertex] = to + transform.x * delta + transform.y * delta.perp();
            if let Some(target) = anchors[vertex] {
                fixed[vertex] = true;
                offsets[vertex] = target.as_dvec2() - points[vertex];
            }
        }
    }

    let offsets = solve_harmonic(&neighbors, &fixed, offsets)?;
    let assembled: Vec<_> = points
        .iter()
        .zip(offsets)
        .zip(anchors)
        .map(|((&p, d), anchor)| anchor.unwrap_or_else(|| (p + d).as_vec2()))
        .collect();
    let mut corners: Vec<_> = cut.triangles.iter().map(|ids| ids.map(|i| assembled[i])).collect();
    for &pin in pins {
        // The original float bits are authoritative, including signed zero.
        corners[pin / 3][pin % 3] = original[pin / 3][pin % 3];
    }
    Some((corners, mirrored))
}
