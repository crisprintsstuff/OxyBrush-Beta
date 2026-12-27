//! Joint markers and the standard rotation gizmo over the displayed GNM frame.
use super::{BodyPose, Draft, Editor, HeadPose, Page, Session};
use crate::pose::{self, DragInput, GizmoMode};
use egui::{Color32, Rect, Stroke};
use glam::{EulerRot, Quat, Vec2, Vec3};

pub(super) struct RingDrag {
    start: Vec2,
    input: DragInput,
    frame: Quat,
    head: HeadPose,
    body: BodyPose,
}

pub(super) fn head_limit(index: usize) -> f32 {
    [60., 90., 45., 45.][index]
}

fn active(ed: &Editor) -> Option<&Draft> {
    let Session::Ready(d) = ed.gnm.as_ref()? else { return None };
    (d.page == Page::Pose && d.show_rig && !d.joints.is_empty()).then_some(d)
}

fn projected(ed: &Editor, d: &Draft, i: usize) -> Option<Vec2> {
    ed.camera.project(d.joints[i].pivot, ed.canvas_size()).filter(|p| p.is_finite())
}

fn pick(ed: &Editor, d: &Draft, p: Vec2) -> Option<usize> {
    let radius = 8. * ed.pixels_per_point;
    (0..d.joints.len())
        .filter_map(|i| {
            let center = projected(ed, d, i)?;
            let distance = center.distance_squared(p);
            let inside = center.cmpge(Vec2::ZERO).all() && center.cmplt(ed.canvas_size()).all();
            (inside && distance <= radius * radius).then_some((i, distance))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

pub(crate) fn layout(ed: &Editor) -> Option<pose::Layout> {
    let d = active(ed)?;
    let joint = d.joints.get(d.joint)?;
    ed.gizmo_layout_at(GizmoMode::Rotate, joint.pivot, joint.axes)
}

pub(crate) fn overlay(ui: &egui::Ui, ed: &Editor, canvas: Rect) {
    let Some(d) = active(ed) else { return };
    let [x, y, w, h] = ed.canvas;
    let scale = ed.pixels_per_point.max(0.1);
    let origin = egui::pos2(x, y) / scale;
    let pane = Rect::from_min_size(origin, egui::vec2(w, h) / scale);
    let painter = ui.painter_at(canvas.intersect(pane));
    let point = |i| projected(ed, d, i).map(|p| origin + egui::vec2(p.x, p.y) / scale);
    let hover = ed.pointer.filter(|_| ed.pointer_in_canvas()).and_then(|p| pick(ed, d, ed.canvas_local(p)));
    let accent = ed.accent_color();
    let outline = Stroke::new(1.0, Color32::from_black_alpha(210));
    for (i, joint) in d.joints.iter().enumerate() {
        if let Some((a, b)) = point(i).zip(joint.parent.and_then(point)) {
            let color = if i == d.joint { accent } else { Color32::from_white_alpha(155) };
            painter.line_segment([a, b], Stroke::new(3., Color32::from_black_alpha(115)));
            painter.line_segment([a, b], Stroke::new(1.4, color));
        }
    }
    for i in 0..d.joints.len() {
        let Some(p) = point(i) else { continue };
        let selected = d.joint == i;
        let radius = if selected { 5.5 } else { 3.5 };
        painter.circle(p, radius, if selected { accent } else { Color32::WHITE }, outline);
        if hover == Some(i) || selected {
            painter.circle_stroke(p, radius + 2., Stroke::new(1., Color32::WHITE));
        }
    }
}

pub(crate) fn start(ed: &mut Editor, pixel: Vec2) -> bool {
    if !ed.pointer_in_canvas() || ed.job.is_some() {
        return false;
    }
    let Some(d) = active(ed) else { return false };
    let local = ed.canvas_local(pixel);
    // Dots take priority where a ring crosses a neighbouring joint.
    if let Some(i) = pick(ed, d, local) {
        let Some(Session::Ready(d)) = ed.gnm.as_mut() else { return false };
        d.joint = i;
        d.reveal_joint = true;
        d.search.clear();
        d.edited = false;
        return true;
    }
    let Some(layout) = layout(ed) else { return false };
    let Some(handle) = layout.pick(local, pose::PICK_PT * ed.pixels_per_point) else { return false };
    if !d.current() {
        return true;
    }
    let input = ed.gizmo_drag_input(&layout, GizmoMode::Rotate, handle, local);
    let Some(Session::Ready(d)) = ed.gnm.as_mut() else { return false };
    d.ring_drag = Some(RingDrag {
        start: pixel,
        input,
        frame: Quat::from_mat3(&d.joints[d.joint].axes).normalize(),
        head: d.pose,
        body: d.body,
    });
    true
}

pub(crate) fn move_drag(ed: &mut Editor, pixel: Vec2) -> bool {
    let snap = (ed.active_modifiers().shift || ed.gizmo_snap).then_some(ed.gizmo_snap_steps);
    let Some(Session::Ready(d)) = ed.gnm.as_mut() else { return false };
    let Some(drag) = d.ring_drag.as_mut() else { return false };
    drag.input.delta = pixel - drag.start;
    drag.input.snap = snap;
    let motion = pose::drag_transform(&drag.input).linear;
    // Always compose from pointer down. Returning to the start restores
    // even an asymmetric opposite limb when mirroring is enabled.
    d.body = drag.body;
    d.pose = drag.head;
    if motion == glam::Mat3::IDENTITY {
        return true;
    }
    let delta = drag.frame.inverse() * Quat::from_mat3(&motion) * drag.frame;
    let i = d.joint;
    let radians = std::f32::consts::PI / 180.;
    if d.shape.body_rig().is_some() {
        let original = Quat::from_scaled_axis(d.body.degrees[i] * radians);
        let combined = (original * delta).normalize();
        let shortest = if combined.w < 0. { -combined } else { combined };
        d.rotate_joint(shortest.to_scaled_axis() / radians);
    } else {
        let v = d.pose.degrees[i] * radians;
        let original = Quat::from_euler(EulerRot::YXZ, v.y, v.x, v.z);
        let (y, x, z) = (original * delta).normalize().to_euler(EulerRot::YXZ);
        let limit = Vec3::splat(head_limit(i));
        let degrees = (Vec3::new(x, y, z) / radians).clamp(-limit, limit);
        d.pose.degrees[i] = degrees;
        if i >= 2 && d.pose.linked {
            d.pose.degrees[2..].fill(degrees);
        }
    }
    true
}

pub(crate) fn end_drag(ed: &mut Editor, cancel: bool) -> bool {
    let Some(Session::Ready(d)) = ed.gnm.as_mut() else { return false };
    let Some(drag) = d.ring_drag.take() else { return false };
    if cancel {
        d.pose = drag.head;
        d.body = drag.body;
        d.cancelled_drag = true;
    } else if d.pose != drag.head || d.body != drag.body {
        d.pose_presets.end_blend();
    }
    true
}

pub(super) fn cancel_draft_on_escape(ed: &mut Editor, escape: bool) -> bool {
    if escape {
        end_drag(ed, true);
    }
    let cancelled = match ed.gnm.as_mut() {
        Some(Session::Ready(d)) => std::mem::take(&mut d.cancelled_drag),
        _ => false,
    };
    escape && !cancelled
}
