//! Last resort for two unpinned shells that wrap around the same short seam.
//! Use the edge midpoint as a polar origin. Contracting the angular span
//! leaves room for the other chart without shearing the whole outline.
use super::{
    DVec2, HashMap, Join, Side, StitchPreview, StitchedChain, UvEdge, Vec2, clear_inside, exact_join, place_pair,
    valid_edit,
};
use crate::{
    unwrap::{stretch_count, with_placement_check},
    uv_edit::{relax::relax_faces, signed_area},
};
use std::f64::consts::TAU;

struct Shape {
    uv: Vec<[Vec2; 3]>,
    area: f64,
    stretch: usize,
    angle: f64,
}

fn area(uv: &[[Vec2; 3]]) -> f64 {
    uv.iter().map(|&face| signed_area(face).abs()).sum()
}

// Work in units of half the selected edge, with its two ends at (-1,0)
// and (1,0). Measure angles from the inward normal. A concave outline
// can cross the atan2 cut, so propagate phase along actual UV adjacency.
fn shapes(input: &Join<'_>, faces: &[usize], side: Side) -> Option<Vec<Shape>> {
    let [a, b] = side.endpoints(input.uvs).map(|p| p.as_dvec2());
    let center = (a + b) * 0.5;
    let axis = (b - a) * 0.5;
    if axis.length_squared() == 0. {
        return None;
    }
    let sign = axis.perp_dot(input.uvs[side.face][side.opposite].as_dvec2() - center).signum();
    let local = |p: Vec2| {
        let d = p.as_dvec2() - center;
        DVec2::new(axis.dot(d), sign * axis.perp_dot(d)) / axis.length_squared()
    };
    let mut ids = HashMap::new();
    let mut points = Vec::new();
    let mut links = Vec::new();
    let mut triangles = Vec::with_capacity(faces.len());
    for &face in faces {
        let tri: [usize; 3] = std::array::from_fn(|i| {
            *ids.entry(input.fans[3 * face + i]).or_insert_with(|| {
                points.push(local(input.uvs[face][i]));
                links.push(Vec::new());
                points.len() - 1
            })
        });
        for i in 0..3 {
            links[tri[i]].push(tri[(i + 1) % 3]);
        }
        triangles.push(tri);
    }
    let ends = side.corners.map(|c| ids[&input.fans[3 * side.face + c]]);
    let mut angle = vec![None; points.len()];
    let mut stack = ends.to_vec();
    for &i in &ends {
        angle[i] = Some(points[i].x.atan2(points[i].y));
    }
    while let Some(i) = stack.pop() {
        for &j in &links[i] {
            if angle[j].is_some() {
                continue;
            }
            let phase = points[j].x.atan2(points[j].y);
            angle[j] = Some(phase + TAU * ((angle[i]? - phase) / TAU).round());
            stack.push(j);
        }
    }
    let angle: Vec<_> = angle.into_iter().collect::<Option<_>>()?;
    let source: Vec<_> = faces.iter().map(|&f| input.triangles[f]).collect();
    let mut variants = Vec::new();
    // Equal exponents approximate a conformal power map. A milder
    // radial falloff keeps more area at distant tips of long shells.
    for angular in [1., 0.9, 0.85, 0.8, 0.75, 0.7, 0.65, 0.6, 0.55] {
        for radial in [angular, (1. + angular) * 0.5, angular - 0.03, angular + 0.2] {
            if !(0.55..=1.).contains(&radial) {
                continue;
            }
            let mut moved: Vec<_> = points
                .iter()
                .zip(&angle)
                .map(|(p, t)| {
                    let (x, y) = (angular * t).sin_cos();
                    (DVec2::new(x, sign * y) * p.length().powf(radial)).as_vec2()
                })
                .collect();
            moved[ends[0]] = -Vec2::X;
            moved[ends[1]] = Vec2::X;
            let uv: Vec<_> = triangles.iter().map(|tri| tri.map(|i| moved[i])).collect();
            if faces.iter().zip(&uv).all(|(&i, &new)| valid_edit(input.uvs[i], new)) {
                variants.push(Shape {
                    area: area(&uv),
                    stretch: stretch_count(input.positions, &source, &uv),
                    angle: angular,
                    uv,
                });
            }
            if angular == 1. {
                break;
            }
        }
    }
    Some(variants)
}

pub(super) fn fit(input: &Join<'_>, edge: [u32; 2], (a, b): (Side, Side)) -> Option<StitchPreview> {
    // Opposite windings land on the same side of the common axis.
    let inward = |side: Side| {
        let [x, y] = side.endpoints(input.uvs);
        signed_area([x, y, input.uvs[side.face][side.opposite]]).signum()
    };
    if inward(a) == inward(b) {
        return None;
    }
    let ids = [a, b].map(|side| input.islands[side.face]);
    if input.pins.iter().any(|&p| input.islands.get(p as usize / 3).is_none_or(|id| ids.contains(id))) {
        return None;
    }
    let [left, right] =
        ids.map(|id| input.islands.iter().enumerate().filter_map(|(i, &v)| (v == id).then_some(i)).collect::<Vec<_>>());
    let count = left.len() + right.len();
    // Bound both retained candidates and the total overlap search.
    if count > 16_384 {
        return None;
    }
    let mask: Vec<_> = input.islands.iter().map(|id| ids.contains(id)).collect();
    let faces: Vec<_> = left.iter().chain(&right).copied().collect();
    let source: Vec<_> = faces.iter().map(|&i| input.triangles[i]).collect();
    let original: Vec<_> = faces.iter().map(|&i| input.uvs[i]).collect();
    let total = area(&original);
    let original_ratio = area(&original[..left.len()]) / area(&original[left.len()..]);
    // Allow a small margin during the search for triangles that
    // relaxation can fix. The placed result gets no such allowance.
    let limit = stretch_count(input.positions, &source, &original);
    let left_shapes = shapes(input, &left, a)?;
    let right_shapes = shapes(input, &right, b)?;
    let mut choices = Vec::new();
    for (index, x) in left_shapes.iter().enumerate() {
        for y in &right_shapes {
            // Bound the relative change in linear texel density, then
            // prefer less angular change and better balanced charts.
            let ratio = (x.area / y.area / original_ratio).sqrt();
            if !(1. / 1.5..=1.5).contains(&ratio) || x.stretch + y.stretch > limit + count / 200 {
                continue;
            }
            // One flag has the same penalty as a five percentage
            // point reduction in angular span. The log term treats
            // reciprocal changes in density equally.
            let cost = (x.stretch + y.stretch) as f64 + 20. * (2. - x.angle - y.angle) + 8. * ratio.ln().abs();
            choices.push((cost, index, y));
        }
    }
    choices.sort_by(|a, b| a.0.total_cmp(&b.0));
    // Reuse one spatial tree per shape for the cheap cross-shell test.
    // Only the best few candidates reach full validation and placement.
    let mut fits = Vec::new();
    let empty = vec![false; left.len()];
    for (index, x) in left_shapes.iter().enumerate() {
        let mut trials = choices.iter().take(192).filter(|(_, i, _)| *i == index).peekable();
        if trials.peek().is_some() {
            with_placement_check(&x.uv, &empty, |clear| {
                if let Some(&(cost, _, y)) = trials.find(|(_, _, y)| clear(&y.uv)) {
                    fits.push((cost, x, y));
                }
            });
        }
    }
    fits.sort_by(|a, b| a.0.total_cmp(&b.0));
    let [start, end] = a.endpoints(input.uvs);
    let direction = (end.as_dvec2() - start.as_dvec2()).normalize();
    for (_, x, y) in fits.into_iter().take(4) {
        // Restore the combined UV area before packing. Relax only the
        // interior, keeping the new outlines and seam endpoints fixed.
        let scale = direction * (total / (x.area + y.area)).sqrt();
        let mut joined: Vec<_> =
            x.uv.iter().chain(&y.uv).map(|tri| tri.map(|p| scale.rotate(p.as_dvec2()).as_vec2())).collect();
        if let Ok(relaxed) = relax_faces(input.positions, &source, &joined, &[], None, &Default::default(), 12)
            && stretch_count(input.positions, &source, &relaxed) < x.stretch + y.stretch
        {
            joined = relaxed;
        }
        if !clear_inside(&joined) || stretch_count(input.positions, &source, &joined) > limit {
            continue;
        }
        let mut corners = input.uvs.to_vec();
        for (&i, tri) in faces.iter().zip(joined) {
            corners[i] = tri;
        }
        let Ok(corners) =
            place_pair(&corners, &mask, |trial| exact_join(input.topology, &[edge], input.uvs, trial, &mask))
        else {
            continue;
        };
        let placed: Vec<_> = faces.iter().map(|&i| corners[i]).collect();
        // Check the rounded coordinates, including any move outside
        // the base tile. Never accept extra stretch to force a fit.
        if !original.iter().zip(&placed).all(|(&old, &new)| valid_edit(old, new))
            || (area(&placed) / total - 1.).abs() > 1e-4
            || stretch_count(input.positions, &source, &placed) > limit
        {
            continue;
        }
        return Some(StitchPreview {
            joined: StitchedChain { corners, edges: vec![edge] },
            borders: [a, b].map(|s| vec![UvEdge { face: s.face, vertices: edge }]),
            relocated: true,
            original_count: None,
            remaining: Vec::new(),
        });
    }
    None
}
