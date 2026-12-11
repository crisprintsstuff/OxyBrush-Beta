//! A provisional volume sweep on the surface and view captured by the gesture.

use super::{cutter_sample, stroke_footprint};
use crate::editor::{curve_points, simplify_path};
use egui::{Color32, Rect, Shape, Stroke, Ui, pos2};
use glam::{Vec2, Vec3};
use oxy_mesh::{Mesh, RayHit, raycast::RaycastIndex};
use oxy_render::Camera;
use oxy_topo::sdf_model::BrushStroke;

const MAX_CONTROLS: usize = 16;
const HANDLE_PT: f32 = 9.0;

#[derive(Clone, Copy)]
struct Control {
    pixel: Vec2,
    point: Vec3,
}

pub(super) struct Curve {
    pub(super) source: Mesh,
    index: RaycastIndex,
    camera: Camera,
    size: Vec2,
    controls: Vec<Control>,
    samples: Vec<Vec3>,
    pub(super) held: Option<usize>,
    pub(super) stroke: BrushStroke,
    point_limit: usize,
}

impl Curve {
    pub(super) fn fit(camera: &Camera, size: Vec2, path: &[Vec3], dpi: f32) -> Option<Vec<Vec2>> {
        let pixels: Vec<_> = path.iter().filter_map(|&point| camera.project(point, size)).collect();
        let tolerance = 6.0 * dpi;
        let mut controls = simplify_path(&pixels, tolerance, MAX_CONTROLS);
        match controls.as_slice() {
            [] | [_] => return None,
            [a, b] if a.distance(*b) < tolerance => return None,
            [a, b] => controls.insert(1, a.lerp(*b, 0.5)),
            _ => {}
        }
        Some(controls)
    }

    pub(super) fn new(
        source: Mesh,
        camera: Camera,
        size: Vec2,
        pixels: Vec<Vec2>,
        stroke: BrushStroke,
        point_limit: usize,
    ) -> Self {
        let index = RaycastIndex::new(&source);
        let mut curve = Self {
            source,
            index,
            camera,
            size,
            controls: Vec::new(),
            samples: Vec::new(),
            held: None,
            stroke,
            point_limit,
        };
        curve.controls = pixels
            .into_iter()
            .filter_map(|pixel| curve.hit(&camera, size, pixel).map(|hit| Control { pixel, point: hit.point }))
            .collect();
        curve.rebuild();
        curve
    }

    fn hit(&self, camera: &Camera, size: Vec2, pixel: Vec2) -> Option<RayHit> {
        let (origin, direction) = camera.ray(pixel, size);
        self.index.first_view_hit(&self.source, origin, direction, f32::INFINITY)
    }

    pub(super) fn pending(&self) -> Option<&BrushStroke> {
        (!self.stroke.points.is_empty()).then_some(&self.stroke)
    }

    fn rebuild(&mut self) {
        self.samples.clear();
        self.stroke.points.clear();
        self.stroke.normals.clear();
        if let Some((surface, stroke)) = self.project_sweep() {
            self.samples = surface;
            self.stroke = stroke;
        }
    }

    fn project_sweep(&self) -> Option<(Vec<Vec3>, BrushStroke)> {
        if self.controls.len() < 2 {
            return None;
        }
        let radius = self.stroke.radius;
        let width = stroke_footprint(&self.stroke);
        let world_per_pixel =
            self.controls.iter().map(|p| self.camera.world_per_pixel(p.point, self.size.y)).fold(0.0_f32, f32::max);
        let step = (width * 0.4 / world_per_pixel).clamp(1.0, 18.0);
        let segments = self
            .controls
            .windows(2)
            .map(|p| (p[0].pixel.distance(p[1].pixel) / step).ceil().max(1.0) as usize)
            .sum::<usize>();
        if segments >= self.point_limit {
            return None;
        }
        let controls: Vec<_> = self.controls.iter().map(|p| (p.pixel.extend(0.0), Vec3::Z)).collect();
        let points = curve_points(&controls, false, step);
        let mut surface: Vec<Vec3> = Vec::with_capacity(points.len());
        let mut stroke =
            BrushStroke::new(self.stroke.operation, radius, self.stroke.amount, Vec::with_capacity(points.len()));
        let max_span_sq = (radius * 2.0).powi(2);
        for (pixel, ..) in points {
            let hit = self.hit(&self.camera, self.size, pixel.truncate())?;
            let (center, normal) = cutter_sample(&self.source, hit, &stroke);
            if !BrushStroke::valid_point(center)
                || surface.last().is_some_and(|p| p.distance_squared(hit.point) > max_span_sq)
                || stroke.points.last().is_some_and(|p| p.distance_squared(center) > max_span_sq)
                || normal.is_some_and(|n| !stroke.accepts_normal(n))
            {
                // A surface jump is not a sweep across the gap.
                return None;
            }
            surface.push(hit.point);
            stroke.points.push(center);
            stroke.normals.extend(normal);
        }
        stroke.valid().then_some((surface, stroke))
    }

    pub(super) fn pick(&mut self, camera: &Camera, size: Vec2, pixel: Vec2, dpi: f32) -> bool {
        self.held = self
            .controls
            .iter()
            .enumerate()
            .filter_map(|(index, control)| {
                let pos = camera.project(control.point, size)?;
                let distance = pos.distance_squared(pixel);
                (distance <= (HANDLE_PT * dpi).powi(2)).then_some((index, distance))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(index, _)| index);
        self.held.is_some()
    }

    pub(super) fn move_handle(&mut self, camera: &Camera, size: Vec2, pixel: Vec2, index: usize) -> bool {
        let Some(hit) = self.hit(camera, size, pixel) else { return false };
        let Some(reference_pixel) = self.camera.project(hit.point, self.size) else { return false };
        let Some(reference_hit) = self.hit(&self.camera, self.size, reference_pixel) else { return false };
        // If the handle moves to a surface hidden in the authoring view,
        // keep its current position instead of jumping to the front shell.
        let tolerance = self.source.bounds().extent().max_element() * 1e-4;
        if reference_hit.point.distance_squared(hit.point) > tolerance * tolerance
            || self.controls[index].pixel.distance_squared(reference_pixel) < 0.01
        {
            return false;
        }
        self.controls[index] = Control { pixel: reference_pixel, point: reference_hit.point };
        self.rebuild();
        true
    }

    pub(super) fn overlay(&self, ui: &Ui, canvas: Rect, camera: &Camera, rect: [f32; 4], dpi: f32) {
        let [x, y, w, h] = rect;
        let size = Vec2::new(w, h);
        let pane = Rect::from_min_size(pos2(x / dpi, y / dpi), egui::vec2(w, h) / dpi);
        let painter = ui.painter_at(canvas.intersect(pane));
        let color = ui.visuals().selection.stroke.color;
        let project = |point| camera.project(point, size).map(|p| pos2((p.x + x) / dpi, (p.y + y) / dpi));
        let points: Vec<_> = self.samples.iter().filter_map(|&p| project(p)).collect();
        if points.len() >= 2 {
            painter.add(Shape::line(points, Stroke::new(1.5, color)));
        }
        for (i, control) in self.controls.iter().enumerate() {
            if let Some(pos) = project(control.point) {
                let color = if self.held == Some(i) { Color32::WHITE } else { color };
                painter.circle_filled(pos, 4.0, color);
                painter.circle_stroke(pos, 4.0, Stroke::new(1.0, Color32::BLACK));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxy_topo::sdf_model::{self, BrushOperation, Operation, Primitive, Shape};

    #[test]
    fn the_sweep_cannot_connect_two_disjoint_surfaces() {
        let shapes = [-0.65, 0.65].map(|x| Primitive {
            center: Vec3::X * x,
            shape: Shape::Sphere { radius: 0.35 },
            operation: Operation::Add,
        });
        let mesh = sdf_model::mesh(&shapes, 48).unwrap().unwrap();
        let mut camera = Camera::default();
        camera.snap(0.0, 0.0);
        camera.frame(mesh.bounds());
        let size = Vec2::new(800.0, 600.0);
        let pixels: Vec<_> = shapes.iter().map(|p| camera.project(p.center, size).unwrap()).collect();
        let stroke = BrushStroke {
            normals: Vec::new(),
            operation: BrushOperation::Add,
            radius: 0.22,
            amount: 0.0,
            points: Vec::new(),
        };
        let curve = Curve::new(mesh, camera, size, pixels, stroke, 256);
        assert_eq!(curve.controls.len(), 2);
        assert!(curve.pending().is_none());
    }
}
