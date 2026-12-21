//! Fit the initial chart gradients in the tangent planes of source triangles.

use super::{Graph, best_rosy_match, comb_field, integrate_chart_steps, tangent_basis};
use crate::uv_cut::UvCutTopology;
use glam::{Quat, Vec2, Vec3};
use std::collections::HashMap;

mod cut_layout;
mod smooth;

pub(super) use smooth::relax as relax_field;

pub(super) fn fit_on_face_cuts(
    triangles: &[[u32; 3]],
    graph: &Graph,
    orientations: &[Vec3],
    spacing: f32,
    guides: &HashMap<usize, Vec3>,
) -> Option<(Vec<Vec2>, UvCutTopology)> {
    let field = cut_layout::face_field(triangles, graph, orientations)?;
    let layout = field.layout(triangles)?;
    let fit = |layout: &cut_layout::Layout, collapsed: &mut Vec<_>| {
        let initial = coordinates(&layout.cut, graph, orientations, spacing, Some(&layout.frames))?;
        layout.cut.fit_shared_grid_recording_collapsed_edges(
            &initial.uv,
            |a, b| initial.step(a, b),
            Some(&layout.turns),
            collapsed,
        )
    };
    let mut collapsed = Vec::new();
    if let Some(fitted) = fit(&layout, &mut collapsed) {
        return Some((fitted, layout.cut));
    }
    let source_edge = |[side, _]: [[usize; 2]; 2], cut: &UvCutTopology| side.map(|v| cut.source_vertices[v]);
    let guided = |edge: &[u32; 2]| edge.iter().any(|&v| guides.contains_key(&(v as usize)));
    let edges: Vec<_> = layout.cut.seams.iter().map(|&seam| source_edge(seam, &layout.cut)).collect();
    if collapsed.is_empty() || collapsed.len() > 4 {
        return None;
    }
    // A collapsed triangle edge can lie inside a chart. Look for an
    // existing cut entering either pinned corner. Reframe a face to join
    // across that cut and let the rotation mismatch take another route.
    let mut joined: Vec<_> = collapsed
        .iter()
        .filter_map(|collapsed| {
            edges
                .iter()
                .filter(|edge| edge.iter().any(|v| collapsed.contains(v)) && !guided(edge))
                .min_by_key(|edge| (graph.crease_edges.contains(*edge), *edge != collapsed, **edge))
                .copied()
        })
        .collect();
    joined.sort_unstable();
    joined.dedup();
    if joined.is_empty() {
        return None;
    }
    let trials =
        std::iter::once(joined.as_slice()).chain(joined.iter().map(std::slice::from_ref).filter(|_| joined.len() > 1));
    for joined in trials {
        for second_side in [false, true] {
            let Some(candidate) = field.reroute(triangles, &layout, joined, second_side) else { continue };
            if candidate.cut.seams.iter().any(|&seam| {
                let edge = source_edge(seam, &candidate.cut);
                guided(&edge) && edges.binary_search(&edge).is_err()
            }) {
                continue;
            }
            if let Some(fitted) = fit(&candidate, &mut Vec::new()) {
                return Some((fitted, candidate.cut));
            }
        }
    }
    None
}

pub(super) struct ChartCoordinates {
    pub uv: Vec<Vec2>,
    steps: HashMap<[usize; 2], (Vec2, f32)>,
}

impl ChartCoordinates {
    pub fn step(&self, i: usize, j: usize) -> Vec2 {
        let (step, count) = self.steps[&[i.min(j), i.max(j)]];
        if i < j { step / count } else { -step / count }
    }
}

pub(super) fn coordinates(
    cut: &UvCutTopology,
    graph: &Graph,
    orientations: &[Vec3],
    spacing: f32,
    frames: Option<&[[Vec3; 2]]>,
) -> Option<ChartCoordinates> {
    let mut neighbors = vec![Vec::new(); cut.source_vertices.len()];
    for &[a, b, c] in &cut.triangles {
        for [i, j] in [[a, b], [b, c], [c, a]] {
            neighbors[i].push(u32::try_from(j).ok()?);
            neighbors[j].push(u32::try_from(i).ok()?);
        }
    }
    for row in &mut neighbors {
        row.sort_unstable();
        row.dedup();
    }
    let gather = |values: &[Vec3]| cut.source_vertices.iter().map(|&v| values[v as usize]).collect::<Vec<_>>();
    let normals = gather(&graph.normals);
    let vertex_frames = gather(orientations);
    let field = comb_field(&normals, &vertex_frames, neighbors);
    let positions = gather(&graph.positions);
    let mut steps: HashMap<[usize; 2], (Vec2, f32)> = HashMap::new();
    for (face, &indices) in cut.triangles.iter().enumerate() {
        let [along, across] = if let Some(frames) = frames {
            frames[face]
        } else {
            let [a, b, c] = indices.map(|v| positions[v]);
            let normal = (b - a).cross(c - a).try_normalize()?;
            // Vertex normals can reflect a different incident face at a sharp
            // edge. Use the triangle's right-handed frame for its gradient.
            let transported = indices.map(|i| Quat::from_rotation_arc(field.normals[i], normal) * field.frames[i]);
            let along = transported
                .iter()
                .map(|&frame| best_rosy_match(frame, normal, transported[0]))
                .sum::<Vec3>()
                .normalize_or(tangent_basis(normal).0);
            [along, normal.cross(along)]
        };
        for [u, v] in [[indices[0], indices[1]], [indices[1], indices[2]], [indices[2], indices[0]]] {
            let [u, v] = [u.min(v), u.max(v)];
            let rate =
                (graph.rate(cut.source_vertices[u] as usize) + graph.rate(cut.source_vertices[v] as usize)) * 0.5;
            let edge = (positions[v] - positions[u]) * (rate / spacing);
            let step = steps.entry([u, v]).or_default();
            step.0 += Vec2::new(along.dot(edge), across.dot(edge));
            step.1 += 1.0;
        }
    }
    let mut result = ChartCoordinates { uv: Vec::new(), steps };
    result.uv = integrate_chart_steps(&field.neighbors, field.traversal, |i, j| result.step(i, j));
    Some(result)
}
