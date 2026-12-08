//! Local browser entry points for the shared sculpting and project engine.

use glam::{
    Mat4, Vec3,
    camera::rh::{proj::opengl, view::look_at_mat4},
};
use oxy_doc::{Piece, PieceData, Scene, SceneData, format};
use oxy_history::History;
use oxy_mesh::{
    Aabb, Mesh, RayHit,
    hard_edges::{DEFAULT_SPLIT_ANGLE_DEG, HardEdges, clamp_split_angle},
    primitives,
};
use oxy_sculpt::{BrushKind, BrushSettings, Stroke, StrokeSample, Symmetry};
use wasm_bindgen::prelude::*;

const MAX_FILE_BYTES: usize = 32 << 20;
const MAX_DECODED_BYTES: u64 = 96 << 20;
const MAX_TRIANGLES: usize = 250_000;
const MAX_POINTS: usize = 300_000;
const FOV_Y: f32 = 0.70;

#[wasm_bindgen]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}

#[wasm_bindgen]
pub struct BrowserSculpt {
    project: SceneData,
    original: Option<Vec<u8>>,
    scene: Scene,
    history: History,
    editable: Vec<bool>,
    stroke: Option<Stroke>,
    radius: f32,
    brush: BrushSettings,
    mirror: bool,
    view: Camera,
    hard_edge_angle: f32,
    hard_edges: Vec<HardEdges>,
}

#[wasm_bindgen]
impl BrowserSculpt {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn open_project(&mut self, bytes: Vec<u8>) -> Result<(), String> {
        if bytes.len() > MAX_FILE_BYTES {
            return Err("This preview can open .oxb files up to 32 MiB.".into());
        }
        let project = format::decode_with_budget(&bytes, MAX_DECODED_BYTES).map_err(|error| error.to_string())?;
        if project.pieces.iter().map(|piece| piece.mesh.triangles.len()).sum::<usize>() > MAX_TRIANGLES
            || project.pieces.iter().map(|piece| piece.mesh.positions.len()).sum::<usize>() > MAX_POINTS
        {
            return Err("This preview can open projects with up to 250,000 triangles and 300,000 vertices.".into());
        }
        let mut next = Self::from_project(project, self.hard_edge_angle);
        next.original = Some(bytes);
        *self = next;
        Ok(())
    }

    pub fn import_obj(&mut self, name: &str, bytes: &[u8]) -> Result<(), String> {
        if bytes.len() > MAX_FILE_BYTES {
            return Err("This preview can open OBJ files up to 32 MiB.".into());
        }
        let pieces = oxy_io::import_obj_pieces_bytes(bytes, name, Some((MAX_POINTS, MAX_TRIANGLES)))
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|(name, mesh)| Piece::new(name, mesh).to_data())
            .collect();
        *self = Self::from_project(SceneData { pieces, ..SceneData::default() }, self.hard_edge_angle);
        Ok(())
    }

    pub fn export_obj(&mut self) -> Result<Vec<u8>, String> {
        self.end_stroke();
        let pieces: Vec<_> = self
            .scene
            .pieces
            .iter()
            .filter(|piece| piece.visible)
            .map(|piece| oxy_io::ExportPiece::new(&piece.name, &piece.mesh))
            .collect();
        oxy_io::export_obj_bytes(&pieces).map_err(|error| error.to_string())
    }

    pub fn has_mask(&self) -> bool {
        self.sculptable() && self.scene.active().mesh.mask.iter().any(|&amount| amount > 0.0)
    }

    pub fn clear_mask(&mut self) -> bool {
        self.end_stroke();
        if !self.has_mask() {
            return false;
        }
        let piece = self.scene.active_mut();
        let mesh = &mut piece.mesh;
        self.history.begin("Clear mask", piece.id, mesh);
        for i in 0..mesh.chunks.len() {
            let range = mesh.chunks[i].vertices.clone();
            let range = range.start as usize..range.end as usize;
            if mesh.mask[range.clone()].iter().any(|&amount| amount > 0.0) {
                self.history.touch(mesh, i as u32);
                mesh.mask[range].fill(0.0);
                mesh.mark_dirty(i as u32);
            }
        }
        self.history.commit();
        true
    }

    pub fn save_project(&mut self) -> Vec<u8> {
        self.end_stroke();
        if let Some(bytes) = &self.original
            && self.history.revision() == 0
        {
            return bytes.clone();
        }
        for (index, (data, piece)) in self.project.pieces.iter_mut().zip(&self.scene.pieces).enumerate() {
            if self.editable[index] {
                // Keep every on-disk topology index and optional section in
                // place. The engine reorders the working mesh for chunks.
                let mesh = &piece.mesh;
                if !data.mesh.mask.is_empty() || mesh.mask.iter().any(|&amount| amount != 0.0) {
                    data.mesh.mask.resize(data.mesh.positions.len(), 0.0);
                }
                for (index, (&source, &position)) in mesh.source_vertices().iter().zip(&mesh.positions).enumerate() {
                    let source = source as usize;
                    data.mesh.positions[source] = position;
                    if let Some(mask) = data.mesh.mask.get_mut(source) {
                        *mask = mesh.mask[index];
                    }
                }
            }
        }
        self.project.active = self.scene.active_index();
        format::encode(&self.project)
    }

    pub fn piece_count(&self) -> usize {
        self.scene.pieces.len()
    }

    pub fn selected(&self) -> usize {
        self.scene.active_index()
    }

    pub fn select(&mut self, index: usize) {
        self.end_stroke();
        self.scene.set_active(index);
    }

    pub fn piece_name(&self, index: usize) -> String {
        self.scene.pieces.get(index).map_or_else(String::new, |piece| piece.name.clone())
    }

    pub fn visible(&self, index: usize) -> bool {
        self.scene.pieces.get(index).is_some_and(|piece| piece.visible)
    }

    pub fn sculptable(&self) -> bool {
        self.editable.get(self.selected()).copied().unwrap_or(false) && self.visible(self.selected())
    }

    pub fn triangles(&self) -> usize {
        self.scene.pieces.iter().filter(|piece| piece.visible).map(|piece| piece.mesh.triangle_count()).sum()
    }

    pub fn hard_edge_angle(&self) -> f32 {
        self.hard_edge_angle
    }

    pub fn set_hard_edge_angle(&mut self, angle: f32) -> bool {
        let angle = clamp_split_angle(angle);
        if angle == self.hard_edge_angle {
            return false;
        }
        self.hard_edges = self.scene.pieces.iter().map(|piece| HardEdges::find(&piece.mesh, angle)).collect();
        self.hard_edge_angle = angle;
        true
    }

    pub fn vertices(&self, index: usize) -> Vec<f32> {
        let Some(piece) = self.scene.pieces.get(index) else { return Vec::new() };
        let mesh = &piece.mesh;
        let hard = &self.hard_edges[index];
        const STRIDE: usize = 10;
        let mut vertices = Vec::with_capacity(hard.vertex_count() * STRIDE);
        for (((position, normal), color), &mask) in
            mesh.positions.iter().zip(&mesh.normals).zip(&mesh.color).zip(&mesh.mask)
        {
            vertices.extend(position.to_array());
            vertices.extend(normal.to_array());
            vertices.extend(color.to_array());
            vertices.push(mask);
        }
        // Split drawing vertices copy color and mask from the sculpt vertex.
        // Only their normal differs. A stroke updates those normals without
        // rebuilding the fans or changing the drawing indices.
        for (index, fan) in hard.fans.iter().enumerate() {
            let source = fan.vertex as usize * STRIDE;
            let normal = hard.normal(mesh, index).to_array();
            if fan.vertex == fan.gpu {
                vertices[source + 3..source + 6].copy_from_slice(&normal);
            } else {
                debug_assert_eq!(vertices.len(), fan.gpu as usize * STRIDE);
                vertices.extend_from_within(source..source + 3);
                vertices.extend(normal);
                vertices.extend_from_within(source + 6..source + STRIDE);
            }
        }
        vertices
    }

    pub fn indices(&self, index: usize) -> Vec<u32> {
        let Some(piece) = self.scene.pieces.get(index) else { return Vec::new() };
        piece
            .mesh
            .triangles
            .iter()
            .zip(piece.mesh.hidden())
            .enumerate()
            .filter(|(_, (_, hidden))| !*hidden)
            .flat_map(|(index_in_mesh, (triangle, _))| self.hard_edges[index].remap(index_in_mesh as u32, *triangle))
            .collect()
    }

    pub fn frame_view(&mut self) {
        let mut bounds = Aabb::EMPTY;
        for piece in &self.scene.pieces {
            if piece.visible && piece.mesh.triangle_count() > 0 {
                let mesh_bounds = piece.mesh.bounds();
                bounds.grow(mesh_bounds.min);
                bounds.grow(mesh_bounds.max);
            }
        }
        self.view.fit(bounds);
    }

    pub fn orbit(&mut self, x: f32, y: f32) {
        self.view.yaw -= x;
        self.view.pitch = (self.view.pitch + y).clamp(-1.51, 1.51);
    }

    pub fn pan(&mut self, x: f32, y: f32) {
        let back = self.view.back();
        let right = Vec3::Y.cross(back).normalize();
        let up = back.cross(right);
        let scale = self.view.distance * 2.0 * (FOV_Y * 0.5).tan();
        self.view.center += (up * y - right * x) * scale;
    }

    pub fn zoom(&mut self, amount: f32) {
        let span = self.view.span;
        self.view.distance = (self.view.distance * amount.exp()).clamp(span * 0.2, span * 50.0);
    }

    pub fn view_projection(&self, aspect: f32) -> Vec<f32> {
        self.view.projection(aspect).to_cols_array().to_vec()
    }

    pub fn camera_position(&self) -> Vec<f32> {
        self.view.eye().to_array().to_vec()
    }

    pub fn configure_brush(&mut self, kind: &str, radius: f32, strength: f32, mirror: bool) {
        self.brush.kind = match kind {
            "Clay" => BrushKind::Clay,
            "Inflate" => BrushKind::Inflate,
            "Smooth" => BrushKind::Smooth,
            "Mask" => BrushKind::Mask,
            _ => BrushKind::Draw,
        };
        self.brush.strength = strength.clamp(0.0, 1.0);
        self.brush.accumulate = self.brush.kind.default_accumulate();
        self.radius = radius.clamp(0.002, 0.45);
        self.mirror = mirror;
    }

    pub fn start_stroke(&mut self, x: f32, y: f32, aspect: f32, pressure: f32, invert: bool) -> bool {
        if self.stroke.is_some() || !self.sculptable() {
            return false;
        }
        let Some(hit) = self.hit(x, y, aspect) else { return false };
        let piece = self.scene.active();
        let mut brush = self.brush;
        let depth = (self.view.eye() - hit.point).dot(self.view.back());
        brush.radius = depth * 2.0 * (FOV_Y * 0.5).tan() * self.radius;
        self.history.begin(brush.kind.label(), piece.id, &piece.mesh);
        self.stroke = Some(
            Stroke::new(brush, Symmetry { x: self.mirror, ..Symmetry::default() }, invert)
                .with_symmetry_center(self.project.pieces[self.selected()].symmetry_center.unwrap_or(Vec3::ZERO))
                .with_view(-self.view.back()),
        );
        self.sample(hit, pressure)
    }

    pub fn move_stroke(&mut self, x: f32, y: f32, aspect: f32, pressure: f32) -> bool {
        if self.stroke.is_none() {
            return false;
        }
        self.hit(x, y, aspect).is_some_and(|hit| self.sample(hit, pressure))
    }

    pub fn end_stroke(&mut self) -> bool {
        let Some(mut stroke) = self.stroke.take() else { return false };
        let mesh = &mut self.scene.active_mut().mesh;
        let before = self.history.revision();
        stroke.finish(mesh, &mut |mesh, chunk| self.history.touch(mesh, chunk));
        self.history.commit();
        self.history.revision() != before
    }

    pub fn cancel_stroke(&mut self) {
        if self.stroke.take().is_some() {
            self.history.revert_pending(&mut self.scene);
        }
    }

    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    pub fn undo(&mut self) -> bool {
        self.end_stroke();
        self.history.undo(&mut self.scene).is_some()
    }

    pub fn redo(&mut self) -> bool {
        self.end_stroke();
        self.history.redo(&mut self.scene).is_some()
    }
}

impl Default for BrowserSculpt {
    fn default() -> Self {
        let sphere = Piece::new("Sphere", primitives::quad_sphere(48, 1.0)).to_data();
        Self::from_project(SceneData { pieces: vec![sphere], ..SceneData::default() }, DEFAULT_SPLIT_ANGLE_DEG)
    }
}

impl BrowserSculpt {
    fn from_project(project: SceneData, hard_edge_angle: f32) -> Self {
        let editable =
            project.pieces.iter().enumerate().map(|(index, piece)| plain_mesh(&project, index, piece)).collect();
        let mut scene = Scene::empty();
        scene.pieces = project
            .pieces
            .iter()
            .map(|saved| {
                let mut piece = Piece::new(&saved.name, Mesh::from_data(saved.mesh.clone()));
                if let Some(polygons) = &saved.polygons {
                    polygons.apply(&piece.mesh);
                }
                piece.visible = saved.visible;
                piece
            })
            .collect();
        scene.set_active(project.active);
        let hard_edges = scene.pieces.iter().map(|piece| HardEdges::find(&piece.mesh, hard_edge_angle)).collect();
        let mut result = Self {
            project,
            original: None,
            scene,
            history: History::new(32 << 20),
            editable,
            stroke: None,
            radius: 0.075,
            brush: BrushSettings::default(),
            mirror: true,
            view: Camera::default(),
            hard_edge_angle,
            hard_edges,
        };
        result.frame_view();
        result
    }

    fn hit(&self, x: f32, y: f32, aspect: f32) -> Option<RayHit> {
        let origin = self.view.eye();
        let plane = self.view.projection(aspect).inverse().project_point3(Vec3::new(x, y, -1.0));
        let ray = (plane - origin).try_normalize()?;
        self.scene.active().mesh.raycast(origin, ray)
    }

    fn sample(&mut self, hit: RayHit, pressure: f32) -> bool {
        let stroke = self.stroke.as_mut().expect("active stroke");
        let mesh = &mut self.scene.active_mut().mesh;
        stroke.add_sample(
            mesh,
            StrokeSample { position: hit.point, normal: hit.normal, pressure: pressure.clamp(0.0, 1.0) },
            &mut |mesh, chunk| self.history.touch(mesh, chunk),
        );
        true
    }
}

fn plain_mesh(project: &SceneData, index: usize, piece: &PieceData) -> bool {
    !piece.mesh.triangles.is_empty()
        && project.oxymorph.is_none()
        && project.splat_reference.as_ref().is_none_or(|scan| scan.binding.is_none())
        && piece.multires.is_none()
        && piece.spheres.is_none()
        && piece.skin_of.is_none()
        && piece.cage.is_none()
        && piece.tubes.is_empty()
        && piece.curve.is_none()
        && piece.strokes.is_none()
        && piece.sculpt_checkpoint.is_none()
        && piece.rig.is_none()
        && piece.parent_joint.is_none()
        && piece.link.is_none()
        && piece.fur.is_none()
        && piece.instancers.is_empty()
        && !project.pieces.iter().any(|other| {
            other.link.is_some_and(|(source, _)| source as usize == index)
                || other.instancers.iter().any(|instancer| instancer.source as usize == index)
        })
}

struct Camera {
    center: Vec3,
    yaw: f32,
    pitch: f32,
    distance: f32,
    span: f32,
}

impl Default for Camera {
    fn default() -> Self {
        Self { center: Vec3::ZERO, yaw: 0.30, pitch: 0.14, distance: 5.0, span: 2.0 }
    }
}

impl Camera {
    fn fit(&mut self, bounds: Aabb) {
        if !bounds.min.is_finite() || !bounds.max.is_finite() {
            return;
        }
        self.center = bounds.center();
        self.span = bounds.extent().max_element().max(0.0001);
        self.distance = self.span * 1.85;
    }

    fn back(&self) -> Vec3 {
        Vec3::new(self.yaw.sin() * self.pitch.cos(), self.pitch.sin(), self.yaw.cos() * self.pitch.cos())
    }

    fn eye(&self) -> Vec3 {
        self.center + self.back() * self.distance
    }

    fn projection(&self, aspect: f32) -> Mat4 {
        let near = self.distance * 0.003;
        let far = self.distance + self.span * 100.0;
        opengl::perspective(FOV_Y, aspect.max(0.01), near, far) * look_at_mat4(self.eye(), self.center, Vec3::Y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_strokes_round_trip_with_the_same_project_topology() {
        let mut web = BrowserSculpt::new();
        let baseline = web.save_project();
        let before = format::decode(&baseline).unwrap();

        web.configure_brush("Draw", 0.09, 0.55, false);
        assert!(web.start_stroke(-0.1, 0.0, 1.6, 1.0, false));
        assert!(web.move_stroke(0.1, 0.1, 1.6, 1.0));
        assert!(web.end_stroke());
        let edited = web.save_project();
        let mut after = format::decode(&edited).unwrap();
        assert_ne!(after.pieces[0].mesh.positions, before.pieces[0].mesh.positions);
        after.pieces[0].mesh.positions.clone_from(&before.pieces[0].mesh.positions);
        assert_eq!(after, before);

        assert!(web.undo());
        assert_eq!(web.save_project(), baseline);
        assert!(web.redo());
        assert_eq!(web.save_project(), edited);
        web.open_project(edited.clone()).unwrap();
        assert_eq!(web.save_project(), edited);
    }

    #[test]
    fn obj_bytes_round_trip_multiple_named_pieces_and_reject_bad_inputs() {
        let input = b"o First
v 0 0 0
v 1 0 0
v 0 1 0
f 1 2 3
o Second
v 2 0 0
v 3 0 0
v 2 1 0
f 4 5 6
";
        let mut web = BrowserSculpt::new();
        web.import_obj("scene", input).unwrap();
        assert_eq!((web.piece_count(), web.triangles()), (2, 2));
        assert_eq!(web.piece_name(0), "First");
        assert_eq!(web.piece_name(1), "Second");
        let saved = web.save_project();
        web.open_project(saved.clone()).unwrap();
        let exported = web.export_obj().unwrap();
        let decoded = oxy_io::import_obj_pieces_bytes(&exported, "round trip", None).unwrap();
        assert_eq!(
            decoded.iter().map(|(name, mesh)| (name.as_str(), mesh.triangle_count())).collect::<Vec<_>>(),
            [("First", 1), ("Second", 1)]
        );
        assert!(oxy_io::import_obj_pieces_bytes(input, "limited", Some((8, 1))).is_err());
        assert!(web.import_obj("invalid", b"f 900 901 902").is_err());
        assert_eq!(web.save_project(), saved);
    }

    #[test]
    fn hard_edges_use_desktop_defaults_without_changing_the_project() {
        let cube = Piece::new("Cube", primitives::cube(1, 1.0)).to_data();
        let project = format::encode(&SceneData { pieces: vec![cube], ..SceneData::default() });
        let mut web = BrowserSculpt::new();
        assert_eq!(web.hard_edge_angle(), 40.0);
        web.open_project(project.clone()).unwrap();

        let hard = web.vertices(0);
        let hard_indices = web.indices(0);
        assert_eq!(hard.len(), 24 * 10);
        assert_eq!(hard_indices.len(), 12 * 3);
        for vertex in hard.as_chunks::<10>().0 {
            assert_eq!(Vec3::from_slice(&vertex[3..6]).abs().max_element(), 1.0);
        }

        assert!(web.set_hard_edge_angle(90.0));
        assert_eq!(web.vertices(0).len(), 8 * 10);
        assert!(web.indices(0).iter().all(|&index| index < 8));
        web.open_project(project.clone()).unwrap();
        assert_eq!(web.hard_edge_angle(), 90.0);
        assert_eq!(web.vertices(0).len(), 8 * 10);

        assert!(web.set_hard_edge_angle(40.0));
        assert_eq!(web.indices(0), hard_indices);
        assert_eq!(web.save_project(), project);
        assert!(!web.can_undo());
    }

    #[test]
    fn browser_masks_survive_project_round_trip_and_history() {
        let mut web = BrowserSculpt::new();
        let before = format::decode(&web.save_project()).unwrap();
        web.configure_brush("Mask", 0.14, 1.0, false);
        assert!(web.start_stroke(-0.05, 0.0, 1.6, 1.0, false));
        assert!(web.move_stroke(0.15, 0.0, 1.6, 1.0));
        assert!(web.end_stroke());
        assert!(web.has_mask());
        let mask_bytes = web.save_project();
        let masked = format::decode(&mask_bytes).unwrap();
        assert_eq!(before.pieces[0].mesh.positions, masked.pieces[0].mesh.positions);
        assert!(masked.pieces[0].mesh.mask.iter().any(|&amount| amount > 0.1));
        web.open_project(mask_bytes.clone()).unwrap();
        assert!(web.has_mask());
        assert!(web.clear_mask());
        assert!(!web.has_mask());
        assert!(web.undo());
        assert!(web.has_mask());
        assert_eq!(format::decode(&web.save_project()).unwrap(), masked);
        assert!(web.redo());
        assert!(!web.has_mask());
    }

    #[test]
    fn browser_save_keeps_linked_pieces_intact() {
        let mut project = BrowserSculpt::new().project;
        let mut source = Piece::new("Source", primitives::plane(2, 1.0)).to_data();
        source.visible = false;
        let mut read_only = source.clone();
        read_only.name = "Linked copy".into();
        read_only.visible = true;
        read_only.link = Some((1, Mat4::from_translation(Vec3::X * 2.0)));
        for position in &mut read_only.mesh.positions {
            *position += Vec3::X * 2.0;
        }
        project.pieces.extend([source, read_only]);
        let bytes = format::encode(&project);
        let mut web = BrowserSculpt::new();
        web.open_project(bytes.clone()).unwrap();
        assert!(web.sculptable());
        web.select(2);
        assert!(!web.sculptable());
        assert_eq!(web.save_project(), bytes);
        assert!(web.open_project(b"broken".to_vec()).is_err());
        assert_eq!(web.piece_count(), 3);

        web.select(0);
        let center = web.view.projection(1.6).project_point3(Vec3::ZERO);
        assert!(web.start_stroke(center.x, center.y, 1.6, 1.0, false));
        assert!(web.end_stroke());
        let edited = format::decode(&web.save_project()).unwrap();
        assert_eq!(edited.pieces[1..], project.pieces[1..]);
    }
}
