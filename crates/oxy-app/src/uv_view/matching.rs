//! Highlight the other UV copies without adding them to the edit selection.
use super::{Component, HashSet, Layout, Mesh, Target, UvView, Wire};
use egui::{Color32, Pos2, Rect, Stroke};

pub(super) const COLOR: Color32 = Color32::from_rgb(205, 151, 255);

#[derive(Default)]
pub(super) struct Overlay {
    key: Option<(Target, u64, u64)>,
    points: HashSet<u32>,
    edges: Vec<[u32; 2]>,
}

impl UvView {
    pub(super) fn update_matching_seam(&mut self, mesh: &Mesh) {
        let (Some(layout), Some(target)) = (&self.layout, self.target) else { return };
        let key = (target, self.selection_revision, mesh.face_version());
        if self.matching.key == Some(key) {
            return;
        }
        let mut matches = Overlay { key: Some(key), ..Default::default() };
        match self.component {
            Component::Point => {
                // A junction may have more than two copies. A welded fan may
                // occur in several faces but should only get one ring.
                let vertices: HashSet<_> = self.points.iter().map(|&p| layout.vertex(mesh, p)).collect();
                for vertex in vertices {
                    for fan in layout.vertex_fans(mesh, vertex) {
                        if !self.points.contains(&fan) {
                            matches.points.insert(fan);
                        }
                    }
                }
            }
            Component::Edge => {
                for (&key, &shared) in &self.edge_editor.selection {
                    if shared {
                        continue;
                    }
                    let [a, b] = key.vertices;
                    // Require one opposite face, even if another incident
                    // face is hidden. Never guess across a non-manifold edge.
                    let mut others = mesh
                        .vertex_triangles(a)
                        .iter()
                        .map(|f| f as usize)
                        .filter(|&f| f != key.face && mesh.triangles[f].contains(&b));
                    if let Some(face) = others.next()
                        && others.next().is_none()
                        && !mesh.hidden()[face]
                        && let Some(edge) = layout.owned_edges(face, false).find(|e| e.vertices == key.vertices)
                        && !self.edge_editor.selected(edge.key())
                    {
                        matches.edges.push(edge.fans(layout));
                    }
                }
            }
            _ => {}
        }
        self.matching = matches;
    }
}

impl Overlay {
    // Cache only fan IDs. Reproject through the current pan, zoom and live
    // transform, and apply temporary shell visibility on every draw.
    pub(super) fn draw(&self, wire: &mut Wire, layout: &Layout, clip: Rect, screen: impl Fn(usize) -> Pos2) {
        for &pair in &self.edges {
            if !layout.visible(pair[0] as usize / 3) {
                continue;
            }
            let ends = pair.map(|fan| screen(fan as usize));
            if clip.intersects(Rect::from_two_pos(ends[0], ends[1])) {
                wire.line(ends, Stroke::new(3.5, COLOR));
                wire.point(ends[0].lerp(ends[1], 0.5), 3.0, COLOR);
            }
        }
        for &fan in &self.points {
            if layout.visible(fan as usize / 3) {
                let pos = screen(fan as usize);
                if clip.contains(pos) {
                    wire.point(pos, 6.5, COLOR);
                    wire.point(pos, 4.0, Color32::from_gray(33));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::uv_view::{
        Hits, Modify,
        tests::{frame, paint_editor},
    };
    use glam::{Vec2, Vec3};

    #[test]
    fn matching_seam_uses_vertex_ids_at_junctions_and_ignores_nonmanifold_edges() {
        // Three faces share the same source edge. A fourth, unrelated
        // triangle is stacked exactly on top of one of the copies.
        let mut data = Mesh::new(
            vec![Vec3::ZERO, Vec3::X, Vec3::Y, -Vec3::Y, Vec3::Z, Vec3::ZERO, Vec3::X, Vec3::Y],
            vec![[0, 1, 2], [1, 0, 3], [0, 1, 4], [5, 6, 7]],
        )
        .to_data();
        data.uv = [0., 2., 4., 2.].map(|x| [Vec2::ZERO, Vec2::X, Vec2::Y].map(|p| p + Vec2::X * x)).to_vec();
        let mut ed = paint_editor(Mesh::from_data(data));
        frame(&mut ed, &egui::Context::default());
        ed.uv_view.finish_test_layout(ed.uv_target().unwrap());
        let mesh = &ed.documents[ed.active_document].scene.active().mesh;
        let view = &mut ed.uv_view;
        let [a, b, _] = mesh.triangles[0];
        let mut vertices = [a, b];
        vertices.sort_unstable();
        view.set_component(Component::Edge);
        view.select_test_border(vertices);
        view.update_matching_seam(mesh);
        assert!(view.matching.edges.is_empty());

        view.set_component(Component::Point);
        let pick = |id| Hits { points: vec![id], ..Default::default() };
        // Mesh construction can reverse a face to repair orientation.
        let copy = |face: usize| (3 * face + mesh.triangles[face].iter().position(|&v| v == a).unwrap()) as u32;
        let (second, third) = (copy(1), copy(2));
        view.select_hits(pick(0), Modify::Replace);
        view.update_matching_seam(mesh);
        assert_eq!(view.matching.points, HashSet::from([second, third]));
        view.select_hits(pick(second), Modify::Add);
        view.update_matching_seam(mesh);
        assert_eq!(view.matching.points, HashSet::from([third]));
        view.select_hits(pick(0), Modify::Remove);
        view.update_matching_seam(mesh);
        assert_eq!(view.matching.points, HashSet::from([0, third]));
    }
}
