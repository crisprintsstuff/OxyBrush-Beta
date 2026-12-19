use std::collections::BTreeSet;

use egui::{Painter, PointerButton, Pos2, Response, Stroke, Ui};
use glam::Vec2;
use oxy_topo::uv_edit::UvEdge;

use super::{Layout, edges::UvCanvas};
use crate::{
    editor::{SelectShape, point_in_polygon},
    select_shapes::select_outline,
    widgets::{self, Icon},
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Component {
    Point,
    Edge,
    #[default]
    Shell,
}

#[derive(Default)]
pub(super) struct SelectionGesture {
    shape: SelectShape,
    path: Vec<Vec2>,
}

pub(super) struct Area {
    outline: Vec<Vec2>,
    pub extend: bool,
}

#[derive(Default)]
pub(super) struct Hits {
    pub points: Vec<u32>,
    pub edges: Vec<(UvEdge, bool)>,
    pub shells: BTreeSet<u32>,
}

impl SelectionGesture {
    pub fn controls(&mut self, ui: &mut Ui) {
        for shape in [SelectShape::Rectangle, SelectShape::Lasso, SelectShape::Ellipse, SelectShape::Circle] {
            if widgets::icon_button(ui, Icon::Selection(shape), self.shape == shape, true, shape.label()).clicked() {
                self.shape = shape;
                self.cancel();
            }
        }
    }

    pub fn cancel(&mut self) {
        self.path.clear();
    }

    pub fn update(&mut self, response: &Response, release: Option<(Pos2, bool)>) -> Option<Area> {
        if response.ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            self.cancel();
            return None;
        }
        if response.drag_started_by(PointerButton::Primary)
            && let Some(pos) = response.ctx.input(|input| input.pointer.press_origin())
        {
            self.path = vec![vec2(pos)];
        }
        let stopped = response.drag_stopped_by(PointerButton::Primary);
        if !response.dragged_by(PointerButton::Primary) && !stopped {
            self.cancel();
        }
        let first = *self.path.first()?;
        let point = release.filter(|_| stopped).map(|(pos, _)| pos).or_else(|| response.interact_pointer_pos());
        if let Some(pos) = point {
            let p = vec2(pos);
            if self.shape == SelectShape::Lasso {
                if stopped || p.distance_squared(*self.path.last().unwrap()) >= 4.0 {
                    self.path.push(p);
                }
            } else {
                self.path.truncate(1);
                self.path.push(if self.shape == SelectShape::Circle {
                    p
                } else {
                    p.max(vec2(response.rect.min)).min(vec2(response.rect.max))
                });
            }
        }
        if stopped {
            let meaningful = self.path.len() > 1 && self.path.iter().any(|&p| p.distance_squared(first) > 4.0);
            let outline = meaningful.then(|| select_outline(self.shape, &self.path));
            self.cancel();
            return outline
                .filter(|outline| outline.len() >= 3)
                .map(|outline| Area { outline, extend: release.is_some_and(|(_, shift)| shift) });
        }
        None
    }

    pub fn paint(&self, painter: &Painter, stroke: Stroke) {
        if self.path.len() >= 2 {
            painter.add(egui::Shape::closed_line(
                select_outline(self.shape, &self.path).into_iter().map(|p| Pos2::new(p.x, p.y)).collect(),
                stroke,
            ));
        }
    }
}

fn vec2(p: Pos2) -> Vec2 {
    Vec2::new(p.x, p.y)
}

impl Area {
    pub fn hits(&self, layout: &Layout, view: &UvCanvas, component: Component) -> Hits {
        let outline: Vec<_> = self.outline.iter().map(|p| view.uv(Pos2::new(p.x, p.y))).collect();
        hits_uv(layout, &outline, component)
    }
}

fn hits_uv(layout: &Layout, outline: &[Vec2], component: Component) -> Hits {
    let (min, max) = outline
        .iter()
        .fold((Vec2::splat(f32::INFINITY), Vec2::splat(f32::NEG_INFINITY)), |(lo, hi), &p| (lo.min(p), hi.max(p)));
    let contains = |p: Vec2| p.cmpge(min).all() && p.cmple(max).all() && point_in_polygon(p, outline);
    let hits_segment = |[a, b]: [Vec2; 2]| {
        a.min(b).cmple(max).all()
            && a.max(b).cmpge(min).all()
            && (contains(a)
                || contains(b)
                || outline.iter().zip(outline.iter().cycle().skip(1)).any(|(&c, &d)| crosses(a, b, c, d)))
    };
    let mut hits = Hits::default();
    match component {
        Component::Point => {
            for (index, &fan) in layout.fans.iter().enumerate() {
                if index == fan as usize
                    && layout.islands[index / 3] != 0
                    && contains(layout.corners[index / 3][index % 3])
                {
                    hits.points.push(fan);
                }
            }
        }
        Component::Edge => {
            for edge in &layout.edges {
                if hits_segment(edge.positions) {
                    hits.edges.push((UvEdge { face: edge.face, vertices: edge.vertices }, edge.shared));
                }
            }
        }
        Component::Shell => {
            for edge in &layout.edges {
                let id = layout.islands[edge.face];
                if !hits.shells.contains(&id) && hits_segment(edge.positions) {
                    hits.shells.insert(id);
                }
            }
            // A small gesture can fall entirely inside a triangle.
            hits.shells.extend(layout.pick(outline[0], None));
        }
    }
    hits
}

fn crosses(a: Vec2, b: Vec2, c: Vec2, d: Vec2) -> bool {
    let ab = b - a;
    let cd = d - c;
    let cross = ab.perp_dot(cd);
    if cross == 0.0 {
        return false;
    }
    let t = (c - a).perp_dot(cd) / cross;
    let u = (c - a).perp_dot(ab) / cross;
    (0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn area_selection_distinguishes_points_crossed_edges_and_shells() {
        let layout = Layout::build(
            vec![[0, 1, 2], [3, 4, 5]],
            vec![[Vec2::ZERO, Vec2::X, Vec2::Y], [Vec2::splat(2.0), Vec2::new(3.0, 2.0), Vec2::new(2.0, 3.0)]],
        );
        let box_shape = select_outline(SelectShape::Rectangle, &[Vec2::new(0.4, -0.1), Vec2::new(0.6, 0.1)]);
        assert!(hits_uv(&layout, &box_shape, Component::Point).points.is_empty());
        let edges = hits_uv(&layout, &box_shape, Component::Edge).edges;
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0].0.vertices, [0, 1]);
        assert_eq!(hits_uv(&layout, &box_shape, Component::Shell).shells, BTreeSet::from([1]));

        for outline in [
            select_outline(SelectShape::Circle, &[Vec2::ZERO, Vec2::splat(0.2)]),
            select_outline(SelectShape::Ellipse, &[Vec2::splat(-0.1), Vec2::splat(0.1)]),
            vec![Vec2::splat(-0.2), Vec2::new(0.24, -0.1), Vec2::new(0.0, 0.4)],
        ] {
            assert_eq!(hits_uv(&layout, &outline, Component::Point).points, [0]);
        }
    }
}
