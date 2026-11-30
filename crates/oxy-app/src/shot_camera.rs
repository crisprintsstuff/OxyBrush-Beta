//! Presentation camera controls and the raster camera gate (RFC 0066).

use crate::editor::{Drag, Editor};
use crate::settings::UiLayout;
use crate::workspace::Workspace;
use glam::Vec2;
use oxy_doc::cameras::{MAX_OUTPUT_SIDE, MAX_SHOTS, Shot};
use oxy_history::Step;
use oxy_render::Camera;

pub(crate) fn raster_settings(mut settings: oxy_render::ViewSettings) -> oxy_render::ViewSettings {
    settings.show_mask = false;
    settings.show_groups = false;
    settings.xray = false;
    settings.floor = None;
    settings
}

pub(crate) fn raster_camera(shot: &Shot) -> Camera {
    let fov_y = if shot.orthographic { 2.0 * (shot.ortho_height / (2.0 * shot.distance)).atan() } else { shot.fov_y() };
    Camera {
        target: shot.target,
        distance: shot.distance,
        yaw: shot.yaw,
        pitch: shot.pitch,
        roll: shot.roll,
        fov_y,
        orthographic: shot.orthographic,
    }
}

fn match_view(shot: &mut Shot, camera: Camera) {
    let slope = (camera.fov_y * 0.5).tan();
    shot.target = camera.target;
    shot.distance = camera.distance.clamp(0.001, 100_000.0);
    shot.yaw = camera.yaw;
    shot.pitch = camera.pitch;
    shot.roll = camera.roll;
    shot.focal_mm = (shot.gate_height_mm() / (2.0 * slope)).clamp(1.0, 2000.0);
    shot.orthographic = camera.orthographic;
    shot.ortho_height = (2.0 * camera.distance * slope).clamp(0.001, 1_000_000.0);
}

impl Editor {
    pub(crate) fn viewing_shot(&self) -> Option<&Shot> {
        (self.shot_view && self.can_view_shot()).then(|| self.scene.cameras.active()).flatten()
    }

    pub(crate) fn can_view_shot(&self) -> bool {
        self.layout == UiLayout::Workspaces
            && self.workspace.selected == Workspace::Presentation
            && self.workspace.addon().is_none()
            && !self.split.is_split()
            && self.oxymorph_comparison().is_none()
            && self.retopo.is_none()
            && self.poly_edit.is_none()
            && self.spheres.is_none()
            && self.tube.is_none()
    }

    pub(crate) fn set_shot_view(&mut self, enabled: bool) {
        self.shot_preview.clear();
        self.finish_shot_edit();
        self.pointer_up();
        self.shot_view = enabled && self.can_view_shot() && self.scene.cameras.active().is_some();
        self.shot_focus_pick = false;
    }

    pub(crate) fn shot_navigation_active(&self) -> bool {
        self.viewing_shot().is_some() && matches!(self.drag, Drag::Orbit | Drag::Pan | Drag::Zoom)
    }

    pub(crate) fn move_shot_camera(&mut self, delta: Vec2) -> bool {
        if !self.shot_unlocked || delta == Vec2::ZERO || !self.shot_navigation_active() {
            return false;
        }
        if matches!(self.drag, Drag::Zoom) {
            let sign = if self.keymap.zoom_drag_down_in { 1.0 } else { -1.0 };
            self.zoom_shot(sign * delta.y / self.pixels_per_point.max(0.1) * 0.05, true);
            return true;
        }
        let Some(mut shot) = self.viewing_shot().cloned() else { return false };
        let mut camera = raster_camera(&shot);
        if matches!(self.drag, Drag::Orbit) {
            camera.orbit(delta);
            shot.yaw = camera.yaw;
            shot.pitch = camera.pitch;
        } else {
            camera.pan(delta, shot.gate(self.canvas_full)[3].max(1.0));
            shot.target = camera.target;
        }
        self.change_shot(shot, true);
        true
    }

    pub(crate) fn zoom_shot(&mut self, steps: f32, dragging: bool) {
        let Some(mut shot) = self.viewing_shot().cloned() else { return };
        let mut camera = raster_camera(&shot);
        camera.zoom(steps);
        if shot.orthographic {
            shot.ortho_height = (shot.ortho_height * camera.distance / shot.distance).clamp(0.001, 1_000_000.0);
        }
        shot.distance = camera.distance;
        self.change_shot(shot, dragging);
    }

    pub(crate) fn shot_render(&self, canvas: [f32; 4]) -> Option<(Camera, [f32; 4])> {
        let shot = self.viewing_shot()?;
        let gate = shot.gate(canvas);
        (gate[2] >= 1.0 && gate[3] >= 1.0).then(|| (raster_camera(shot), gate))
    }

    pub(crate) fn finish_shot_edit(&mut self) {
        if let Some(previous) = self.shot_edit_before.take()
            && previous != self.scene.cameras
        {
            self.history.record("Edit camera", Step::Cameras { previous });
        }
    }

    pub(crate) fn change_shot(&mut self, shot: Shot, dragging: bool) {
        if !shot.valid() || self.scene.cameras.active().is_none_or(|old| *old == shot || old.id != shot.id) {
            return;
        }
        if self.shot_edit_before.is_none() {
            self.shot_edit_before = Some(self.scene.cameras.clone());
        }
        if let Some(slot) = self.scene.cameras.shots.iter_mut().find(|old| old.id == shot.id) {
            *slot = shot;
        }
        if !dragging {
            self.finish_shot_edit();
        }
    }

    pub(crate) fn create_shot(&mut self, duplicate: bool) {
        if self.scene.cameras.shots.len() >= MAX_SHOTS {
            self.status = format!("A project can hold {MAX_SHOTS} cameras");
            return;
        }
        let id = (1..).find(|id| self.scene.cameras.shots.iter().all(|shot| shot.id != *id)).unwrap();
        let mut shot = if duplicate {
            let Some(active) = self.scene.cameras.active() else { return };
            active.clone()
        } else {
            let mut shot = Shot { scene_unit_mm: self.print_scale_mm_per_unit, ..Shot::default() };
            match_view(&mut shot, self.camera);
            shot.focus_depth = shot.distance;
            shot
        };
        shot.id = id;
        shot.name = format!("Camera {id}");
        self.finish_shot_edit();
        let previous = self.scene.cameras.clone();
        self.scene.cameras.shots.push(shot);
        self.scene.cameras.selected = Some(id);
        self.history.record("Add camera", Step::Cameras { previous });
        self.shot_focus_marker = None;
        self.set_shot_view(true);
    }

    fn remove_shot(&mut self) {
        let Some(id) = self.scene.cameras.active().map(|shot| shot.id) else { return };
        self.finish_shot_edit();
        let previous = self.scene.cameras.clone();
        self.scene.cameras.shots.retain(|shot| shot.id != id);
        self.scene.cameras.selected = self.scene.cameras.shots.first().map(|shot| shot.id);
        self.history.record("Remove camera", Step::Cameras { previous });
        self.shot_focus_marker = None;
        if self.scene.cameras.shots.is_empty() {
            self.set_shot_view(false);
        }
    }

    pub(crate) fn frame_shot(&mut self) {
        let Some(mut shot) = self.scene.cameras.active().cloned() else { return };
        let Some(piece) = self.scene.try_active() else { return };
        let bounds = piece.mesh.bounds();
        if bounds.is_empty() {
            return;
        }
        let radius = bounds.extent().length().max(0.002) * 0.55;
        shot.target = bounds.center();
        let fit = shot.aspect().min(1.0);
        if shot.orthographic {
            shot.ortho_height = (2.0 * radius / fit).clamp(0.001, 1_000_000.0);
            shot.distance = shot.distance.max(radius * 2.0).min(100_000.0);
        } else {
            let half_angle = ((shot.fov_y() * 0.5).tan() * fit).atan();
            shot.distance = (radius / half_angle.sin()).clamp(0.001, 100_000.0);
        }
        self.change_shot(shot, false);
    }

    pub(crate) fn pick_shot_focus(&mut self, pointer: Vec2) {
        if !self.shot_focus_pick {
            return;
        }
        let Some((camera, [x, y, w, h])) = self.shot_render(self.canvas_full) else { return };
        let pixel = pointer - Vec2::new(x, y);
        if pixel.x < 0.0 || pixel.y < 0.0 || pixel.x > w || pixel.y > h {
            return;
        }
        let (origin, dir) = camera.ray(pixel, Vec2::new(w, h));
        let Some((_, hit)) = self.pick_piece(origin, dir) else {
            self.status = "Click a visible surface in the camera frame".into();
            return;
        };
        let depth = (hit.point - camera.eye()).dot(camera.forward());
        if !(0.001..=1_000_000.0).contains(&depth) {
            return;
        }
        let mut shot = self.scene.cameras.active().unwrap().clone();
        shot.focus_depth = depth;
        let id = shot.id;
        self.change_shot(shot, false);
        self.shot_focus_marker = Some((id, hit.point));
        self.shot_focus_pick = false;
        self.status = format!("Camera focus at {depth:.3} scene units");
    }
}

pub(crate) fn view_button(ui: &mut egui::Ui, ed: &mut Editor) {
    let viewing = ed.viewing_shot().is_some();
    let label = if viewing { "Back to sculpt view" } else { "Camera view" };
    if ui
        .add_enabled(ed.can_view_shot() && ed.scene.cameras.active().is_some(), egui::Button::new(label))
        .on_disabled_hover_text("Add a camera and use a single viewport in Presentation")
        .clicked()
    {
        ed.set_shot_view(!viewing);
    }
}

pub(crate) fn controls(ui: &mut egui::Ui, ed: &mut Editor) {
    ui.strong("Cameras");
    if ui.button("Add camera from view").clicked() {
        ed.create_shot(false);
    }
    let Some(mut shot) = ed.scene.cameras.active().cloned() else {
        crate::shot_preview::final_controls(ui, ed);
        return;
    };
    let mut selected = shot.id;
    egui::ComboBox::from_id_salt("shot_camera").selected_text(&shot.name).show_ui(ui, |ui| {
        for shot in &ed.scene.cameras.shots {
            ui.selectable_value(&mut selected, shot.id, &shot.name);
        }
    });
    if selected != shot.id {
        ed.finish_shot_edit();
        let previous = ed.scene.cameras.clone();
        ed.scene.cameras.selected = Some(selected);
        ed.history.record("Select camera", Step::Cameras { previous });
        ed.shot_focus_pick = false;
        return;
    }
    ui.horizontal_wrapped(|ui| {
        view_button(ui, ed);
        if ed.viewing_shot().is_some() {
            ui.checkbox(&mut ed.shot_unlocked, "Move camera")
                .on_hover_text("Orbit, pan or zoom the saved shot with viewport gestures");
        }
        if ui.button("Duplicate").clicked() {
            ed.create_shot(true);
        }
        if ui.button("Delete").clicked() {
            ed.remove_shot();
        }
    });
    if ed.scene.cameras.active().is_none_or(|active| active.id != shot.id) {
        return;
    }
    let name_id = ui.make_persistent_id(("shot_name", ed.documents[ed.active_document].id, shot.id));
    let mut name = ui.data(|data| data.get_temp::<String>(name_id)).unwrap_or_else(|| shot.name.clone());
    let name_field =
        ui.add(egui::TextEdit::singleline(&mut name).id(name_id).char_limit(64)).on_hover_text("Camera name");
    if name_field.lost_focus() && !name.trim().is_empty() {
        shot.name = name.trim().to_owned();
    }
    let editing_name = name_field.has_focus();
    ui.data_mut(|data| {
        if editing_name {
            data.insert_temp(name_id, name);
        } else {
            data.remove::<String>(name_id);
        }
    });
    ui.horizontal_wrapped(|ui| {
        if ui.button("Match viewport").clicked() {
            match_view(&mut shot, ed.camera);
        }
        if ui.button("Frame piece").clicked() {
            ed.change_shot(shot.clone(), false);
            ed.frame_shot();
            shot = ed.scene.cameras.active().unwrap().clone();
        }
    });
    ui.horizontal_wrapped(|ui| {
        ui.selectable_value(&mut shot.orthographic, false, "Perspective");
        ui.selectable_value(&mut shot.orthographic, true, "Orthographic");
    });
    if shot.orthographic {
        number(ui, "Frame height", &mut shot.ortho_height, 0.001..=1_000_000.0, 0.01);
    } else {
        number(ui, "Focal length (mm)", &mut shot.focal_mm, 1.0..=2000.0, 0.4);
    }
    ui.horizontal_wrapped(|ui| {
        ui.label("Output");
        let [width, height] = &mut shot.output;
        ui.add(egui::DragValue::new(width).range(16..=MAX_OUTPUT_SIDE).update_while_editing(false));
        ui.label("×");
        ui.add(egui::DragValue::new(height).range(16..=MAX_OUTPUT_SIDE).update_while_editing(false));
    });
    let [width, height] = shot.output;
    if ui
        .add_enabled(
            ed.can_view_shot() && crate::snapshot::camera_size_supported(shot.output),
            egui::Button::new("Export viewport PNG…"),
        )
        .on_hover_text(format!("Save this camera at {width} × {height} with viewport materials and lighting"))
        .on_disabled_hover_text("Use a single viewport and a camera output of up to 16 megapixels")
        .clicked()
    {
        ed.shot_preview.export_viewport_requested = true;
    }
    egui::CollapsingHeader::new("Camera position").show(ui, |ui| {
        angle(ui, "Orbit", &mut shot.yaw);
        angle(ui, "Tilt", &mut shot.pitch);
        angle(ui, "Roll", &mut shot.roll);
        number(ui, "Distance", &mut shot.distance, 0.001..=100_000.0, 0.05);
        number(ui, "Target X", &mut shot.target.x, -100_000.0..=100_000.0, 0.02);
        number(ui, "Target Y", &mut shot.target.y, -100_000.0..=100_000.0, 0.02);
        number(ui, "Target Z", &mut shot.target.z, -100_000.0..=100_000.0, 0.02);
    });
    number(ui, "Focus distance", &mut shot.focus_depth, 0.001..=1_000_000.0, 0.05);
    if ui.add_enabled(ed.can_view_shot(), egui::Button::new("Pick focus")).clicked() {
        ed.set_shot_view(true);
        ed.shot_focus_pick = true;
        ed.status = "Click a visible surface in the camera frame".into();
    }
    ui.add_enabled(!shot.orthographic, egui::Checkbox::new(&mut shot.depth_of_field, "Depth of field"));
    if shot.depth_of_field && !shot.orthographic {
        number(ui, "Aperture f-number", &mut shot.f_number, 0.5..=64.0, 0.07);
    }
    number(ui, "Exposure (stops)", &mut shot.exposure, -12.0..=12.0, 0.04);
    ui.horizontal_wrapped(|ui| {
        ui.label("Render lights");
        ui.selectable_value(&mut shot.use_viewport_lights, false, "Studio");
        ui.selectable_value(&mut shot.use_viewport_lights, true, "Viewport");
        if shot.use_viewport_lights && ui.button("Lights…").clicked() {
            ed.show_lights = true;
        }
    });
    let dragging = ui.ctx().dragged_id().is_some();
    ed.change_shot(shot, dragging);
    egui::CollapsingHeader::new("Render material").show(ui, |ui| crate::shot_preview::material_controls(ui, ed));
    crate::shot_preview::controls(ui, ed);
    crate::shot_preview::final_controls(ui, ed);
}

fn number(ui: &mut egui::Ui, label: &str, v: &mut f32, range: std::ops::RangeInclusive<f32>, speed: f32) {
    ui.horizontal_wrapped(|ui| {
        ui.label(label);
        ui.add(egui::DragValue::new(v).range(range).speed(speed).update_while_editing(false));
    });
}

fn angle(ui: &mut egui::Ui, label: &str, radians: &mut f32) {
    let mut degrees = radians.to_degrees();
    number(ui, label, &mut degrees, -360.0..=360.0, 0.5);
    if degrees != radians.to_degrees() {
        *radians = degrees.to_radians();
    }
}

pub(crate) fn overlay(ui: &egui::Ui, ed: &Editor, canvas: egui::Rect) {
    let Some(shot) = ed.viewing_shot() else { return };
    let [x, y, w, h] = shot.gate([canvas.min.x, canvas.min.y, canvas.width(), canvas.height()]);
    let gate = egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, h));
    let painter = ui.painter_at(canvas);
    let matte = egui::Color32::from_black_alpha(150);
    for outside in [
        egui::Rect::from_min_max(canvas.min, egui::pos2(canvas.right(), gate.top())),
        egui::Rect::from_min_max(egui::pos2(canvas.left(), gate.bottom()), canvas.max),
        egui::Rect::from_min_max(egui::pos2(canvas.left(), gate.top()), gate.left_bottom()),
        egui::Rect::from_min_max(gate.right_top(), egui::pos2(canvas.right(), gate.bottom())),
    ] {
        painter.rect_filled(outside, 0.0, matte);
    }
    let preview = ed.shot_preview.paint(&painter, gate);
    let accent = ui.visuals().selection.stroke.color;
    painter.rect_stroke(gate, 0.0, egui::Stroke::new(1.0, accent), egui::StrokeKind::Inside);
    if !preview && let Some((id, point)) = ed.shot_focus_marker {
        let camera = raster_camera(shot);
        let depth = (point - camera.eye()).dot(camera.forward());
        if id == shot.id
            && (depth - shot.focus_depth).abs() < 1e-3
            && let Some(pixel) = camera.project(point, Vec2::new(w, h))
        {
            let pos = gate.min + egui::vec2(pixel.x, pixel.y);
            if gate.contains(pos) {
                painter.circle_stroke(pos, 5.0, egui::Stroke::new(2.0, accent));
            }
        }
    }
}
