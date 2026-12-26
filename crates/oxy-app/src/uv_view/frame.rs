//! Frame a UV selection once. Subsequent navigation in either pane stays independent.
use super::*;
use glam::{Mat3, Vec3};
use oxy_mesh::Aabb;

impl UvView {
    // Walk the selected corners, not every UV that happens to share a
    // position on the model. A model pick already includes both seam copies.
    fn selected_corners(&self, layout: &Layout, mesh: &Mesh, mut visit: impl FnMut(Vec2, Vec3)) {
        let mut corner = |face: usize, i: usize| {
            visit(layout.corners[face][i], mesh.positions[mesh.triangles[face][i] as usize]);
        };
        match self.component {
            Component::Point => {
                for &point in &self.points {
                    corner(point as usize / 3, point as usize % 3);
                }
            }
            Component::Edge => {
                for edge in self.edge_editor.selection() {
                    for (i, vertex) in mesh.triangles[edge.face].iter().enumerate() {
                        if edge.vertices.contains(vertex) {
                            corner(edge.face, i);
                        }
                    }
                }
            }
            Component::Face => {
                for face in self.face_overlay.triangles() {
                    for i in 0..3 {
                        corner(face, i);
                    }
                }
            }
            Component::Shell => {
                // Shell IDs are the representative triangle index plus one.
                let mut selected = vec![false; layout.islands.len() + 1];
                for &id in &self.selected {
                    selected[id as usize] = true;
                }
                for (face, &id) in layout.islands.iter().enumerate() {
                    if selected[id as usize] {
                        for i in 0..3 {
                            corner(face, i);
                        }
                    }
                }
            }
        }
    }
}

impl Editor {
    /// Return false to let the ordinary Frame command handle the active piece.
    pub(crate) fn frame_uv_selection(&mut self) -> bool {
        let view = &self.uv_view;
        if view.seam_tool != SeamTool::Inspect
            || view.paint_on_model
            || view.draft.is_some()
            || self.previewing_regions()
            || view.selection_count() == 0
        {
            return false;
        }
        let Some(layout) = self.uv_target().and_then(|target| view.ready(target)) else { return false };
        if view.layout_job.is_some() || view.island_editor.live_transform().is_some() || view.selection_gesture.active()
        {
            // Never change the coordinate system under a drag or pending drop.
            return true;
        }

        let mesh = &self.scene.active().mesh;
        let camera = self.camera;
        let forward = camera.forward();
        let up = camera.up();
        let axes = Mat3::from_cols(forward.cross(up), up, -forward);
        let to_view = axes.transpose();
        let mut model = Aabb::EMPTY;
        let mut lo = Vec2::splat(f32::INFINITY);
        let mut hi = Vec2::splat(f32::NEG_INFINITY);
        view.selected_corners(layout, mesh, |uv, position| {
            lo = lo.min(uv);
            hi = hi.max(uv);
            model.grow(to_view * position);
        });
        if model.is_empty() || !(hi - lo).is_finite() {
            return false;
        }

        // Fit the active viewport, including narrow split views. Leave some
        // context even for a lone point or an edge seen end-on.
        let size = self.canvas_size();
        let aspect = size.x / size.y;
        let half = model.extent() * 0.5;
        let context = mesh.bounds().extent().max_element() / 64.0;
        let height = (half.x / aspect).max(half.y).max(context);
        let distance = height * 1.15 / (camera.fov_y * 0.5).tan();
        // The near side of the box is closer to the lens in perspective.
        let distance = if camera.orthographic { distance } else { distance + half.z };
        let distance = distance.max(half.z * 1.05).max(1e-3);
        let target = axes * model.center();
        if !target.is_finite() || !distance.is_finite() {
            return false;
        }
        self.camera.target = target;
        self.camera.distance = distance;
        self.orbit_pivot = None;
        self.uv_view.edge_editor.frame([lo, hi]);
        self.status = "Framed UV selection in both views".into();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{frame, paint_editor};
    use super::*;
    use crate::keymap::{Chord, CommandId};

    fn card() -> Editor {
        let mut data =
            Mesh::new(vec![Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::X + Vec3::Y], vec![[0, 1, 2], [1, 3, 2]]).to_data();
        data.uv = vec![
            [Vec2::ZERO, Vec2::X * 0.25, Vec2::Y * 0.25],
            [Vec2::new(2., 0.), Vec2::new(2.25, 0.25), Vec2::new(2., 0.25)],
        ];
        let mut mesh = Mesh::from_data(data);
        assert!(mesh.swap_uv_pins(&mut vec![1, 3]));
        let mut e = paint_editor(mesh);
        e.canvas = [0., 0., 180., 720.];
        e.camera.snap(0., 0.);
        frame(&mut e, &egui::Context::default());
        e.uv_view.finish_test_layout(e.uv_target().unwrap());
        e
    }

    fn canvas(view: &mut UvView) -> edges::UvCanvas {
        let mut result = None;
        let mut output = egui::Context::default().run_ui(Default::default(), |ui| {
            let (rect, _) = ui.allocate_painter(egui::vec2(320., 400.), egui::Sense::click_and_drag());
            result = view.edge_editor.view(&rect, view.layout.as_ref().unwrap().bounds, true);
        });
        output.textures_delta.clear();
        result.unwrap()
    }

    fn check_fit(ed: &mut Editor) {
        let original = ed.camera;
        let selection = ed.uv_view.selection_revision;
        let cmd = ed.keymap.command_for(Chord::parse("f").unwrap()).unwrap();
        assert_eq!(cmd, CommandId::Frame);
        ed.perform_command(cmd);
        let camera = ed.camera;
        assert_eq!(camera, oxy_render::Camera { target: camera.target, distance: camera.distance, ..original });
        let uv = canvas(&mut ed.uv_view);
        let size = ed.canvas_size();
        let mut n = 0;
        let view = &ed.uv_view;
        view.selected_corners(view.layout.as_ref().unwrap(), &ed.scene.active().mesh, |p, v| {
            n += 1;
            let pixel = camera.project(v, size).unwrap();
            assert!(pixel.cmpge(Vec2::ZERO).all() && pixel.cmple(size).all(), "{pixel:?}");
            let d = (uv.screen(p) - egui::pos2(160., 200.)).abs();
            assert!(d.x < 160. && d.y < 200., "{d:?}");
        });
        assert!(n > 0);
        assert_eq!(selection, view.selection_revision);
        assert!(!ed.can_undo());
    }

    #[test]
    fn uv_frame_handles_seam_copies_single_points_and_vertical_edges() {
        let mut e = card();
        let original = e.scene.active().mesh.to_data();
        e.uv_view.set_component(Component::Point);
        e.uv_view.select_hits(Hits { points: vec![3], ..Default::default() }, Modify::Replace);
        check_fit(&mut e);
        assert_eq!(e.camera.target, Vec3::X);
        let one = canvas(&mut e.uv_view);
        assert!(one.screen(Vec2::new(2., 0.)).distance(egui::pos2(160., 200.)) < 0.01);
        let hits = e.uv_view.layout.as_ref().unwrap().vertex_hits(&e.scene.active().mesh, 1);
        e.uv_view.select_hits(hits, Modify::Replace);
        check_fit(&mut e);
        assert_eq!(e.uv_view.selection_count(), 2);
        assert!(canvas(&mut e.uv_view).scale < one.scale);
        e.uv_view.set_component(Component::Edge);
        let hits = e.uv_view.layout.as_ref().unwrap().edge_hits(&e.scene.active().mesh, [1, 2]);
        e.uv_view.select_hits(hits, Modify::Replace);
        assert_eq!(e.uv_view.selection_count(), 2);
        check_fit(&mut e);
        assert_eq!(e.camera.target, Vec3::new(0.5, 0.5, 0.));
        assert_eq!(original, e.scene.active().mesh.to_data());
    }

    #[test]
    fn uv_frame_fits_rolled_views_and_leaves_navigation_independent() {
        let mut e = card();
        e.camera.snap(0.75, 0.4);
        e.camera.roll = 0.7;
        e.uv_view.set_component(Component::Face);
        e.uv_view.select_hits(Hits { faces: HashSet::from([0]), ..Default::default() }, Modify::Replace);
        check_fit(&mut e);
        e.camera.orthographic = true;
        e.uv_view.set_component(Component::Shell);
        check_fit(&mut e);
        let uv = canvas(&mut e.uv_view);
        e.camera.orbit(Vec2::new(12., 5.));
        let after = canvas(&mut e.uv_view);
        assert_eq!(after.screen(Vec2::ZERO), uv.screen(Vec2::ZERO));
        let camera = e.camera;
        e.uv_view.edge_editor.fit();
        assert!(canvas(&mut e.uv_view).scale < after.scale);
        assert_eq!(e.camera, camera);
        e.uv_view.paint_on_model = true;
        assert!(!e.frame_uv_selection());
        e.uv_view.paint_on_model = false;
        e.uv_view.select_all();
        check_fit(&mut e);
        e.uv_view.select_hits(Hits::default(), Modify::Replace);
        assert!(!e.frame_uv_selection());
        e.uv_view.open = false;
        e.perform_command(CommandId::Frame);
        assert_eq!(e.camera.target, e.scene.active().mesh.bounds().center());
    }
}
