//! Match UV seam copies for highlighting and explicit selection.
use super::{Component, HashSet, Hits, Layout, Mesh, Modify, Target, UvEdge, UvView, Wire};
use egui::{Color32, Pos2, Rect, Stroke};

pub(super) const COLOR: Color32 = Color32::from_rgb(205, 151, 255);

#[derive(Default)]
pub(super) struct Overlay {
    key: Option<(Target, u64, u64)>,
    points: HashSet<u32>,
    edges: Vec<(UvEdge, [u32; 2])>,
}

impl UvView {
    pub(super) fn matching_menu(&mut self, ui: &mut egui::Ui, mesh: Option<&Mesh>) {
        // The overlay is optional. Refresh the same matches on demand even
        // when the user has turned off the violet markers.
        let available = mesh.is_some_and(|mesh| {
            if self.selection_count() == 0 || !matches!(self.component, Component::Point | Component::Edge) {
                return false;
            }
            self.update_matching_seam(mesh);
            self.layout.as_ref().is_some_and(|layout| self.matching.has_visible(layout))
        });
        if ui
            .add_enabled(available, egui::Button::new("Select matching seam"))
            .on_hover_text("Add visible copies of the selected UV points or the opposite border edges")
            .on_disabled_hover_text("Select a UV point or border edge with an unselected visible copy")
            .clicked()
        {
            self.select_matching_seam();
            ui.close();
        }
    }

    fn select_matching_seam(&mut self) {
        // select_hits filters temporarily hidden shells and updates the
        // selection basis, pivot and overlays just like a Shift-click.
        let hits = Hits {
            points: self.matching.points.iter().copied().collect(),
            edges: self.matching.edges.iter().map(|&(edge, _)| (edge, false)).collect(),
            ..Default::default()
        };
        self.select_hits(hits, Modify::Add);
    }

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
                        matches.edges.push((edge.key(), edge.fans(layout)));
                    }
                }
            }
            _ => {}
        }
        self.matching = matches;
    }
}

/// Recover only complete, explicitly selected pairs of border edges. The
/// stitch worker checks connectivity, manifoldness and the safety of the fit.
pub(super) fn matching_border(
    layout: &Layout,
    mesh: &Mesh,
    points: &HashSet<u32>,
) -> Result<super::edges::StitchRequest, &'static str> {
    use super::edges::StitchRequest;
    const GUIDE: &str = "Select both ends of a seam on both shells. Use Select matching seam to add the other side.";
    let mut counts = super::HashMap::new();
    for &id in points {
        *counts.entry(layout.vertex(mesh, id)).or_insert(0usize) += 1;
    }
    if counts.values().any(|&n| n > 2) {
        return Err("Select only two copies of each point at a junction.");
    }
    if counts.len() < 2 || counts.values().any(|&n| n != 2) {
        return Err(GUIDE);
    }

    // Border edges precede shared edges in the layout. Group by source
    // vertex IDs, never by proximity in the packed tile.
    let mut sides = std::collections::BTreeMap::new();
    for edge in layout.edges.iter().take_while(|e| !e.shared) {
        if layout.visible(edge.face)
            && !mesh.hidden()[edge.face]
            && edge.fans(layout).iter().all(|p| points.contains(p))
        {
            sides.entry(edge.vertices).or_insert_with(Vec::new).push(edge);
        }
    }
    let mut covered = HashSet::new();
    let mut border = Vec::new();
    for pair in sides.values() {
        let [a, b] = pair.as_slice() else {
            return Err("Select a single continuous seam with both sides visible.");
        };
        let left = a.fans(layout);
        let right = b.fans(layout);
        if left.iter().any(|id| right.contains(id)) {
            return Err("Select separate copies on both sides of the seam.");
        }
        covered.extend(left);
        covered.extend(right);
        border.extend([a.key(), b.key()]);
    }
    if covered.len() != points.len() {
        return Err(GUIDE);
    }
    // Chain mode grows a single edge. A point selection must never do that.
    Ok(match border.as_slice() {
        [a, b] => StitchRequest::Pair([*a, *b]),
        _ => StitchRequest::Chain(border),
    })
}

impl Overlay {
    fn has_visible(&self, layout: &Layout) -> bool {
        self.points.iter().any(|&fan| layout.visible(fan as usize / 3))
            || self.edges.iter().any(|(edge, _)| layout.visible(edge.face))
    }

    // Reproject through the current pan, zoom and live
    // transform, and apply temporary shell visibility on every draw.
    pub(super) fn draw(&self, wire: &mut Wire, layout: &Layout, clip: Rect, screen: impl Fn(usize) -> Pos2) {
        for &(edge, pair) in &self.edges {
            if !layout.visible(edge.face) {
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
    use crate::uv_view::tests::{frame, paint_editor};
    use glam::{Vec2, Vec3};

    #[test]
    fn uv_matching_border_requires_complete_pairs_and_respects_the_selected_range() {
        use super::super::edges::StitchRequest;
        use oxy_topo::uv_edit::{StitchMode, preview_stitch};

        // Two strips sharing a three-edge seam. The second shell is
        // rotated a quarter turn and packed away from the first.
        let positions = (0..12).map(|v| Vec3::new((v % 3) as f32, (v / 3) as f32, 0.)).collect();
        let triangles = [0, 1, 3, 4, 6, 7].into_iter().flat_map(|v| [[v, v + 1, v + 4], [v, v + 4, v + 3]]).collect();
        let mesh = Mesh::new(positions, triangles);
        let uv: Vec<_> = mesh
            .triangles
            .iter()
            .map(|tri| {
                let right = tri.iter().any(|&v| mesh.positions[v as usize].x == 2.);
                tri.map(|v| {
                    let p = mesh.positions[v as usize].truncate();
                    if right { Vec2::new(7. - p.y, p.x) / 8. } else { p / 8. }
                })
            })
            .collect();
        let mut layout = Layout::build(mesh.triangles.clone(), uv.clone());
        // Mesh construction reorders vertices for locality.
        let seam_vertex = |row: u32| mesh.positions.iter().position(|p| p.x == 1. && p.y == row as f32).unwrap() as u32;
        let select = |rows: &[u32]| {
            rows.iter().flat_map(|&row| layout.vertex_fans(&mesh, seam_vertex(row))).collect::<HashSet<_>>()
        };
        let border = |rows: &[u32]| matching_border(&layout, &mesh, &select(rows));
        assert!(border(&[0]).is_err());
        assert!(border(&[0, 2]).is_err());
        assert!(border(&[0, 1, 3]).is_err());
        assert!(matches!(border(&[0, 1]), Ok(StitchRequest::Pair(_))));
        let Ok(StitchRequest::Chain(edges)) = border(&[0, 1, 2, 3]) else { panic!("expected a paired chain") };
        assert_eq!(edges.len(), 6);
        let fit = preview_stitch(&mesh.positions, &mesh.triangles, &uv, &edges, &[0], StitchMode::Chain).unwrap();
        assert_eq!(fit.joined.edges.len(), 3);
        assert_eq!(fit.joined.corners[0], uv[0]);
        let review = oxy_topo::unwrap::review_layout(&mesh.positions, &mesh.triangles, &fit.joined.corners);
        assert!(review.overlap_complete && review.overlapping.is_empty());

        let mut partial = select(&[0, 1, 2]);
        partial.remove(&layout.vertex_fans(&mesh, seam_vertex(0)).next().unwrap());
        assert!(matching_border(&layout, &mesh, &partial).is_err());
        let both = select(&[0, 1]);
        layout.hidden = vec![false; mesh.triangles.len() + 1];
        layout.hidden[layout.islands[0] as usize] = true;
        assert!(matching_border(&layout, &mesh, &both).is_err());
    }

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

        // Shell isolation is temporary and does not invalidate the cached
        // candidates. Only the currently visible ones can be added.
        view.hide_shells(true);
        assert!(!view.matching.has_visible(view.layout.as_ref().unwrap()));
        let layout = view.layout.as_mut().unwrap();
        layout.hidden[layout.islands[0] as usize] = false;
        assert!(view.matching.has_visible(layout));
        view.select_matching_seam();
        assert_eq!(view.points, HashSet::from([0, second]));
        view.layout.as_mut().unwrap().hidden.clear();
        view.update_matching_seam(mesh);
        view.select_matching_seam();
        assert_eq!(view.points, HashSet::from([0, second, third]));
        view.update_matching_seam(mesh);
        assert!(!view.matching.has_visible(view.layout.as_ref().unwrap()));
        assert!(!ed.can_undo());
    }
}
