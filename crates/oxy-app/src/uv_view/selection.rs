use std::collections::{BTreeMap, BTreeSet, HashSet};

use egui::{Painter, PointerButton, Pos2, Response, Stroke, Ui};
use glam::Vec2;
use oxy_mesh::Mesh;
use oxy_topo::uv_edit::UvEdge;

use super::{Layout, UvView, edges::UvCanvas, pivot};
use crate::{
    editor::{SelectShape, point_in_polygon},
    select_shapes::select_outline,
    widgets::{self, Icon},
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Component {
    Point,
    Edge,
    Face,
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
}

#[derive(Default)]
pub(super) struct Hits {
    pub points: Vec<u32>,
    pub edges: Vec<(UvEdge, bool)>,
    pub faces: HashSet<usize>,
    pub shells: BTreeSet<u32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Modify {
    Replace,
    Add,
    Remove,
}

impl Modify {
    pub(super) fn from_keys(shift: bool, command: bool) -> Self {
        if command {
            Self::Remove
        } else if shift {
            Self::Add
        } else {
            Self::Replace
        }
    }
}

// Retain the exact selection across mode changes. Projecting a projection
// (one point -> shell -> points) would otherwise grow it on every round trip.
pub(super) enum Basis {
    Points(HashSet<u32>),
    Edges(BTreeMap<UvEdge, bool>),
    Faces(HashSet<usize>),
    Shells(Vec<u32>),
}

impl Layout {
    // Match source IDs, never positions. A seam may have several UV
    // copies at identical coordinates, and unrelated shells can overlap.
    fn visible_faces<'a>(&'a self, mesh: &'a Mesh, vertex: u32) -> impl Iterator<Item = usize> + 'a {
        mesh.vertex_triangles(vertex).iter().map(|t| t as usize).filter(|&f| !mesh.hidden()[f] && self.islands[f] != 0)
    }

    pub(super) fn vertex_fans<'a>(&'a self, mesh: &'a Mesh, vertex: u32) -> impl Iterator<Item = u32> + 'a {
        self.visible_faces(mesh, vertex).filter_map(move |face| {
            let corner = mesh.triangles[face].iter().position(|&v| v == vertex)?;
            Some(self.fans[3 * face + corner])
        })
    }

    pub(super) fn vertex_hits(&self, mesh: &Mesh, vertex: u32) -> Hits {
        Hits { points: self.vertex_fans(mesh, vertex).collect(), ..Default::default() }
    }

    // The layout stores each continuous edge only on its first face.
    // Search the two face-ordered runs without scanning the whole mesh.
    pub(super) fn owned_edges(&self, face: usize, shared: bool) -> impl Iterator<Item = &super::Edge> {
        let (border, interior) = self.edges.split_at(self.edges.partition_point(|e| !e.shared));
        let run = if shared { interior } else { border };
        let start = run.partition_point(|e| e.face < face);
        run[start..].iter().take_while(move |e| e.face == face)
    }

    pub(super) fn edge_hits(&self, mesh: &Mesh, vertices: [u32; 2]) -> Hits {
        let mut hits = Hits::default();
        for face in mesh.vertex_triangles(vertices[0]).iter().map(|f| f as usize) {
            if !mesh.triangles[face].contains(&vertices[1]) {
                continue;
            }
            for shared in [false, true] {
                for edge in self.owned_edges(face, shared) {
                    if edge.vertices != vertices {
                        continue;
                    }
                    // A continuous UV edge can be stored on a hidden
                    // triangle while the other side is still visible.
                    if !mesh.hidden()[face] || (edge.shared && self.has_visible_side(mesh, edge)) {
                        hits.edges.push((edge.key(), edge.shared));
                    }
                }
            }
        }
        hits
    }

    fn has_visible_side(&self, mesh: &Mesh, edge: &super::Edge) -> bool {
        let fans = edge.fans(self);
        self.visible_faces(mesh, edge.vertices[0]).any(|face| {
            edge.vertices.iter().zip(fans).all(|(v, fan)| {
                mesh.triangles[face].iter().position(|x| x == v).is_some_and(|c| self.fans[3 * face + c] == fan)
            })
        })
    }

    fn components(&self, mode: Component, include: impl Fn(u32) -> bool) -> Hits {
        let mut hits = Hits::default();
        match mode {
            Component::Point => {
                for (corner, &fan) in self.fans.iter().enumerate() {
                    let id = self.islands[corner / 3];
                    if corner == fan as usize && id != 0 && include(id) {
                        hits.points.push(fan);
                    }
                }
            }
            Component::Edge => {
                for edge in &self.edges {
                    if include(self.islands[edge.face]) {
                        hits.edges.push((edge.key(), edge.shared));
                    }
                }
            }
            Component::Face => {
                for (i, &id) in self.islands.iter().enumerate() {
                    if id != 0 && include(id) {
                        hits.faces.insert(self.polygons[i]);
                    }
                }
            }
            Component::Shell => hits.shells.extend(self.island_bounds.keys().copied().filter(|&id| include(id))),
        }
        hits
    }
}

impl super::Edge {
    pub(super) fn key(&self) -> UvEdge {
        UvEdge { face: self.face, vertices: self.vertices }
    }

    pub(super) fn fans(&self, layout: &Layout) -> [u32; 2] {
        self.corners.map(|corner| layout.fans[3 * self.face + corner as usize])
    }
}

impl UvView {
    pub(super) fn set_component(&mut self, mode: Component) {
        if self.component == mode {
            return;
        }
        self.active_uv = None;
        self.last_pick = None;
        self.selection_gesture.cancel();
        self.island_editor.cancel();
        if self.selection_count() == 0 && self.basis.is_none() {
            self.component = mode;
            return;
        }
        let basis = self.basis.take().unwrap_or_else(|| match self.component {
            Component::Point => Basis::Points(std::mem::take(&mut self.points)),
            Component::Edge => Basis::Edges(std::mem::take(&mut self.edge_editor.selection)),
            Component::Face => Basis::Faces(std::mem::take(&mut self.faces)),
            Component::Shell => Basis::Shells(std::mem::take(&mut self.selected)),
        });
        self.component = mode;
        self.selection_revision = self.selection_revision.wrapping_add(1);
        self.points.clear();
        self.faces.clear();
        self.edge_editor.clear();
        self.selected.clear();
        let Some(layout) = &self.layout else { return };
        match (mode, basis) {
            (Component::Point, Basis::Points(points)) => self.points = points,
            (Component::Edge, Basis::Edges(edges)) => self.edge_editor.selection = edges,
            (Component::Face, Basis::Faces(faces)) => self.faces = faces,
            (Component::Shell, Basis::Shells(shells)) => self.selected = shells,
            (_, basis) => {
                let mut hits = Hits::default();
                match &basis {
                    Basis::Points(points) if mode == Component::Edge => {
                        for edge in &layout.edges {
                            if edge.fans(layout).iter().any(|id| points.contains(id)) {
                                hits.edges.push((edge.key(), edge.shared));
                            }
                        }
                    }
                    Basis::Edges(edges) if mode == Component::Point => {
                        for edge in &layout.edges {
                            if edges.contains_key(&edge.key()) {
                                hits.points.extend(edge.fans(layout));
                            }
                        }
                    }
                    Basis::Points(points) if mode == Component::Face => {
                        for (i, fans) in layout.fans.as_chunks::<3>().0.iter().enumerate() {
                            if fans.iter().any(|fan| points.contains(fan)) {
                                hits.faces.insert(layout.polygons[i]);
                            }
                        }
                    }
                    Basis::Edges(edges) if mode == Component::Face => {
                        let mut slots = vec![false; layout.edges.len()];
                        for edge in &layout.edges {
                            slots[edge.slot as usize] = edges.contains_key(&edge.key());
                        }
                        for (i, ids) in layout.face_edges.iter().enumerate() {
                            if layout.islands[i] != 0 && ids.iter().any(|&id| slots[id as usize]) {
                                hits.faces.insert(layout.polygons[i]);
                            }
                        }
                    }
                    Basis::Faces(faces) if mode == Component::Point => {
                        hits.points.extend(layout.face_fans(layout.face_triangles(faces)))
                    }
                    Basis::Faces(faces) if mode == Component::Edge => {
                        let slots = layout.face_slots(layout.face_triangles(faces));
                        for edge in &layout.edges {
                            if !edge.inner && slots[edge.slot as usize] {
                                hits.edges.push((edge.key(), edge.shared));
                            }
                        }
                    }
                    Basis::Faces(faces) => hits.shells.extend(faces.iter().map(|&i| layout.islands[i])),
                    Basis::Points(points) => hits.shells.extend(points.iter().map(|&p| layout.islands[p as usize / 3])),
                    Basis::Edges(edges) => hits.shells.extend(edges.keys().map(|e| layout.islands[e.face])),
                    Basis::Shells(shells) => {
                        let ids: HashSet<_> = shells.iter().copied().collect();
                        hits = layout.components(mode, |id| ids.contains(&id));
                    }
                }
                self.points.extend(hits.points);
                self.faces.extend(hits.faces);
                self.edge_editor.selection.extend(hits.edges);
                self.selected.extend(hits.shells);
                self.basis = Some(basis);
            }
        }
        self.refresh_faces();
    }

    pub(super) fn select_hits(&mut self, mut hits: Hits, change: Modify) {
        if let Some(layout) = &self.layout
            && !layout.hidden.is_empty()
        {
            hits.points.retain(|&p| layout.visible(p as usize / 3));
            hits.edges.retain(|(e, _)| layout.visible(e.face));
            hits.faces.retain(|&f| layout.visible(f));
            hits.shells.retain(|&id| layout.visible(id as usize - 1));
        }
        if change != Modify::Remove {
            self.active_uv = pivot::Active::from_hits(&hits);
        }
        let before = self.selection_count();
        let previous = self.active_face;
        if change == Modify::Replace {
            self.active_face = None;
            self.points.clear();
            self.faces.clear();
            self.edge_editor.clear();
            self.selected.clear();
        }
        if change == Modify::Remove {
            for i in hits.faces {
                self.faces.remove(&i);
                if self.active_face == Some(i) {
                    self.active_face = None;
                }
            }
            for p in hits.points {
                self.points.remove(&p);
            }
            for (edge, _) in hits.edges {
                self.edge_editor.selection.remove(&edge);
            }
            if !hits.shells.is_empty() {
                self.selected.retain(|id| !hits.shells.contains(id));
            }
        } else {
            if hits.faces.len() == 1 {
                self.active_face = hits.faces.iter().next().copied();
            }
            self.points.extend(hits.points);
            self.faces.extend(hits.faces);
            self.edge_editor.selection.extend(hits.edges);
            if !hits.shells.is_empty() {
                let mut new = hits.shells;
                for id in &self.selected {
                    new.remove(id);
                }
                self.selected.extend(new);
            }
        }
        if change == Modify::Replace || before != self.selection_count() || previous != self.active_face {
            self.edge_editor.remaining.clear();
            self.basis = None;
            self.refresh_faces();
            self.selection_revision = self.selection_revision.wrapping_add(1);
            self.island_editor.cancel();
        }
    }

    pub(crate) fn selection_count(&self) -> usize {
        match self.component {
            Component::Point => self.points.len(),
            Component::Edge => self.edge_editor.selection.len(),
            Component::Face => self.faces.len(),
            Component::Shell => self.selected.len(),
        }
    }

    pub(super) fn hide_shells(&mut self, isolate: bool) {
        let Some(l) = self.layout.as_mut() else {
            return;
        };
        let ids: HashSet<u32> = match self.component {
            Component::Shell => self.selected.iter().copied().collect(),
            Component::Point => self.points.iter().map(|&p| l.islands[p as usize / 3]).collect(),
            Component::Edge => self.edge_editor.selection().map(|e| l.islands[e.face]).collect(),
            Component::Face => self.faces.iter().map(|&f| l.islands[f]).collect(),
        };
        if ids.is_empty() {
            return;
        }
        l.hidden.resize(l.islands.len() + 1, false);
        for &id in l.island_bounds.keys() {
            if ids.contains(&id) != isolate {
                l.hidden[id as usize] = true;
            }
        }
        if !isolate {
            self.select_hits(Hits::default(), Modify::Replace);
        }
    }

    pub(super) fn resize_selection(&mut self, grow: bool) {
        let Some(layout) = &self.layout else {
            return;
        };
        // Discover all transitions before applying any of them. Otherwise a
        // single click could flood a shell in triangle storage order.
        let mut hits = Hits::default();
        match self.component {
            Component::Point => {
                for edge in layout.edges.iter().filter(|e| !e.inner) {
                    let [a, b] = edge.fans(layout);
                    if self.points.contains(&a) != self.points.contains(&b) {
                        hits.points.push(if self.points.contains(&a) == grow { b } else { a });
                    }
                }
            }
            Component::Edge => {
                let mut seeds = vec![false; layout.fans.len()];
                for e in &layout.edges {
                    if !e.inner && self.edge_editor.selected(e.key()) == grow {
                        for id in e.fans(layout) {
                            seeds[id as usize] = true;
                        }
                    }
                }
                for e in &layout.edges {
                    if !e.inner
                        && self.edge_editor.selected(e.key()) != grow
                        && e.fans(layout).iter().any(|&id| seeds[id as usize])
                    {
                        hits.edges.push((e.key(), e.shared));
                    }
                }
            }
            Component::Face => {
                let mut seeds = vec![false; layout.edges.len()];
                for (f, slots) in layout.face_edges.iter().enumerate() {
                    if layout.islands[f] != 0 && self.faces.contains(&layout.polygons[f]) == grow {
                        for &s in slots {
                            seeds[s as usize] = true;
                        }
                    }
                }
                for (f, slots) in layout.face_edges.iter().enumerate() {
                    if layout.islands[f] != 0
                        && self.faces.contains(&layout.polygons[f]) != grow
                        && slots.iter().any(|&s| seeds[s as usize])
                    {
                        hits.faces.insert(layout.polygons[f]);
                    }
                }
            }
            Component::Shell => return,
        }
        self.select_hits(hits, if grow { Modify::Add } else { Modify::Remove });
    }

    pub(super) fn select_all(&mut self) {
        if let Some(layout) = &self.layout {
            self.select_hits(layout.components(self.component, |_| true), Modify::Replace);
        }
    }

    pub(super) fn link_at(&mut self, uv: Vec2) {
        let Some(layout) = &self.layout else { return };
        if let Some(id) = layout.pick(uv, self.selected.last().copied()) {
            self.select_hits(layout.components(self.component, |shell| shell == id), Modify::Add);
        }
    }

    pub(super) fn select_linked(&mut self) {
        let Some(layout) = &self.layout else { return };
        if self.selection_count() == 0 {
            return;
        }
        // The mesh can have different UVs on each side of a seam, or
        // unrelated shells at identical coordinates. Use UV island IDs.
        let ids: HashSet<_> = match self.component {
            Component::Point => self.points.iter().map(|&p| layout.islands[p as usize / 3]).collect(),
            Component::Edge => self.edge_editor.selection().map(|e| layout.islands[e.face]).collect(),
            Component::Face => self.faces.iter().map(|&i| layout.islands[i]).collect(),
            Component::Shell => {
                self.basis = None;
                return;
            }
        };
        self.select_hits(layout.components(self.component, |id| ids.contains(&id)), Modify::Replace);
    }
}

impl SelectionGesture {
    pub fn active(&self) -> bool {
        !self.path.is_empty()
    }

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

    pub fn update(&mut self, response: &Response, release: Option<Pos2>) -> Option<Area> {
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
        let point = release.filter(|_| stopped).or_else(|| response.interact_pointer_pos());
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
            return outline.filter(|outline| outline.len() >= 3).map(|outline| Area { outline });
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
                    hits.edges.push((edge.key(), edge.shared));
                }
            }
        }
        Component::Face => {
            for (i, &uv @ [a, b, c]) in layout.corners.iter().enumerate() {
                if layout.islands[i] != 0
                    && a.min(b).min(c).cmple(max).all()
                    && a.max(b).max(c).cmpge(min).all()
                    && (super::faces::contains(uv, outline[0])
                        || [[a, b], [b, c], [c, a]].into_iter().any(hits_segment))
                {
                    hits.faces.insert(layout.polygons[i]);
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
    fn model_picks_use_visible_uv_copies_even_if_the_shared_edge_owner_is_hidden() {
        let mut mesh = Mesh::with_mask(
            vec![glam::Vec3::ZERO, glam::Vec3::X, glam::Vec3::Y, glam::Vec3::ONE],
            vec![[0, 1, 2], [2, 1, 3]],
            vec![0.; 4],
        );
        let mut pair = mesh.triangles[0].into_iter().filter(|v| mesh.triangles[1].contains(v)).collect::<Vec<_>>();
        pair.sort_unstable();
        let vertices = [pair[0], pair[1]];
        let mut uv: Vec<_> =
            mesh.triangles.iter().map(|tri| tri.map(|v| mesh.positions[v as usize].truncate())).collect();
        let layout = Layout::build(mesh.triangles.clone(), uv.clone());
        let continuous = layout.edge_hits(&mesh, vertices).edges;
        assert_eq!(continuous, [(UvEdge { face: 0, vertices }, true)]);
        mesh.set_hidden(vec![true, false]);
        assert_eq!(layout.edge_hits(&mesh, vertices).edges, continuous);

        let mut view = UvView { layout: Some(layout), component: Component::Face, ..Default::default() };
        for (i, count) in [(0, 0), (1, 3)] {
            let hit = view.layout.as_ref().unwrap().face_hit(Some(i));
            view.select_hits(hit, Modify::Replace);
            assert_eq!(view.face_overlay.visible_edges(view.layout.as_ref().unwrap(), &mesh).count(), count);
        }

        // Keep one endpoint coincident while the other side splits.
        let c = mesh.triangles[1].iter().position(|&v| v == vertices[1]).unwrap();
        uv[1][c] += Vec2::splat(0.1);
        let layout = Layout::build(mesh.triangles.clone(), uv);
        assert_eq!(layout.edge_hits(&mesh, vertices).edges, [(UvEdge { face: 1, vertices }, false)]);
        assert_eq!(layout.vertex_hits(&mesh, vertices[0]).points.len(), 1);
        mesh.set_hidden(vec![false, false]);
        assert_eq!(layout.edge_hits(&mesh, vertices).edges.len(), 2);
        let points = layout.vertex_hits(&mesh, vertices[0]).points;
        assert_eq!(points.len(), 2);
        assert_ne!(points[0], points[1]);
    }

    fn seam_view() -> UvView {
        // Second shell shares source vertices with the first. Third shell
        // has different vertices but lies exactly over the first.
        let card = [Vec2::ZERO, Vec2::X, Vec2::Y];
        let layout = Layout::build(
            vec![[0, 1, 2], [2, 1, 3], [1, 3, 4], [5, 6, 7], [8, 9, 10]],
            vec![card, [Vec2::Y, Vec2::X, Vec2::ONE], card.map(|p| p + 2.0 * Vec2::X), card, [Vec2::ZERO; 3]],
        );
        UvView { layout: Some(layout), ..Default::default() }
    }

    #[test]
    fn uv_series_grow_and_shrink_stop_at_seams_and_take_one_step() {
        let mut view = seam_view();
        view.set_component(Component::Point);
        view.select_hits(point(0), Modify::Replace);
        view.resize_selection(true);
        assert_eq!(view.points, HashSet::from([0, 1, 2]));
        view.resize_selection(false);
        assert_eq!(view.points, HashSet::from([0]));
        view.set_component(Component::Face);
        view.resize_selection(true);
        assert_eq!(view.faces, HashSet::from([0, 1]));
        view.set_component(Component::Edge);
        let e = UvEdge { face: 0, vertices: [0, 1] };
        view.select_hits(Hits { edges: vec![(e, false)], ..Hits::default() }, Modify::Replace);
        view.resize_selection(true);
        assert_eq!(view.selection_count(), 4);
        assert!(view.edge_editor.selection().all(|e| e.face < 2));
    }

    #[test]
    fn uv_series_hidden_shell_never_occludes_overlapping_visible_copy() {
        let mut view = seam_view();
        view.set_component(Component::Point);
        view.select_hits(point(0), Modify::Replace);
        view.hide_shells(false);
        let l = view.layout.as_ref().unwrap();
        assert_eq!(l.pick(Vec2::splat(0.1), None), Some(4));
        assert_eq!(l.pick_pin(Vec2::ZERO, 0.01, None), Some(9));
        view.select_all();
        assert!(!view.points.contains(&0));
        assert!(view.points.contains(&9));
    }

    #[test]
    fn face_switches_always_start_from_the_exact_original_components() {
        let mut view = seam_view();
        view.set_component(Component::Face);
        let hit = view.layout.as_ref().unwrap().face_hit(Some(1));
        view.select_hits(hit, Modify::Replace);
        view.set_component(Component::Shell);
        assert_eq!(view.selected, [1]);
        view.set_component(Component::Point);
        assert_eq!(view.points, HashSet::from([1, 2, 5]));
        view.set_component(Component::Edge);
        assert_eq!(view.selection_count(), 3);
        let shared = UvEdge { face: 0, vertices: [1, 2] };
        assert!(view.edge_editor.selected(shared), "the other face owns the shared edge");
        view.set_component(Component::Face);
        assert_eq!(view.faces, HashSet::from([1]));

        view.set_component(Component::Edge);
        view.select_hits(Hits { edges: vec![(shared, true)], ..Default::default() }, Modify::Replace);
        view.set_component(Component::Face);
        assert_eq!(view.faces, HashSet::from([0, 1]));
        view.set_component(Component::Shell);
        view.set_component(Component::Edge);
        assert_eq!(view.edge_editor.selection().collect::<Vec<_>>(), [shared]);
        view.set_component(Component::Point);
        view.select_hits(point(1), Modify::Replace);
        view.set_component(Component::Face);
        assert_eq!(view.faces, HashSet::from([0, 1]));
        view.set_component(Component::Edge);
        view.set_component(Component::Shell);
        view.set_component(Component::Point);
        assert_eq!(view.points, HashSet::from([1]));
    }

    #[test]
    fn face_areas_and_linked_selection_respect_uv_sides_and_overlapping_shells() {
        let mut view = seam_view();
        view.set_component(Component::Face);
        let layout = view.layout.as_ref().unwrap();
        let outline = [Vec2::splat(0.1), Vec2::new(0.2, 0.1), Vec2::splat(0.2)];
        let hits = hits_uv(layout, &outline, Component::Face);
        assert_eq!(hits.faces, HashSet::from([0, 3]));
        let face = layout.faces_at(outline[0]).next();
        view.select_hits(layout.face_hit(face), Modify::Replace);
        assert_eq!(view.faces, HashSet::from([0]));
        view.select_linked();
        assert_eq!(view.faces, HashSet::from([0, 1]));
        view.select_all();
        assert_eq!(view.faces, HashSet::from([0, 1, 2, 3]));
        view.select_hits(hits, Modify::Remove);
        assert_eq!(view.faces, HashSet::from([1, 2]));
        view.set_component(Component::Shell);
        assert_eq!(view.selected, [1, 3]);
        view.select_island(Some(1), Modify::Replace);
        view.set_component(Component::Face);
        assert_eq!(view.faces, HashSet::from([0, 1]));
        view.set_component(Component::Shell);
        assert_eq!(view.selected, [1]);
    }

    #[test]
    fn complete_components_only_tint_their_own_uv_side_and_clear_on_deselect() {
        for mode in [Component::Point, Component::Edge] {
            let mut view = seam_view();
            view.set_component(Component::Face);
            view.select_hits(view.layout.as_ref().unwrap().face_hit(Some(1)), Modify::Replace);
            view.set_component(mode);
            let layout = view.layout.as_ref().unwrap();
            assert!(view.faces.is_empty());
            assert_eq!(view.face_overlay.triangles().collect::<Vec<_>>(), [1]);
            let inspection = view.face_overlay.inspection(layout, false);
            assert_eq!(inspection.islands, [1, oxy_render::UvInspection::COMPLETE_FACE, 1, 1, 0]);
            assert!(!inspection.checker);
            let revision = inspection.draft.unwrap().revision;
            view.select_hits(layout.components(mode, |id| id == 1), Modify::Add);
            assert_eq!(view.face_overlay.triangles().collect::<Vec<_>>(), [0, 1]);
            let shared = || match mode {
                Component::Point => point(1),
                _ => Hits { edges: vec![(UvEdge { face: 0, vertices: [1, 2] }, true)], ..Default::default() },
            };
            view.select_hits(shared(), Modify::Remove);
            assert!(view.face_overlay.is_empty());
            view.select_hits(shared(), Modify::Add);
            let layout = view.layout.as_ref().unwrap();
            assert_ne!(view.face_overlay.inspection(layout, false).draft.unwrap().revision, revision);
            assert_eq!(view.face_overlay.triangles().collect::<Vec<_>>(), [0, 1]);
            view.select_all();
            assert_eq!(view.face_overlay.triangles().collect::<Vec<_>>(), [0, 1, 2, 3]);
            view.set_component(Component::Shell);
            assert!(view.face_overlay.is_empty());
        }
    }

    #[test]
    fn component_fill_requires_the_whole_polygon_and_ignores_internal_diagonals() {
        let tris = vec![[0, 1, 2], [2, 1, 3], [2, 3, 4]];
        let uv =
            vec![[Vec2::ZERO, Vec2::X, Vec2::Y], [Vec2::Y, Vec2::X, Vec2::ONE], [Vec2::Y, Vec2::ONE, Vec2::Y * 2.]];
        for mode in [Component::Point, Component::Edge] {
            let layout = Layout::build_polygons(tris.clone(), uv.clone(), &HashSet::from([[1, 2], [2, 3]]));
            let mut view = UvView { layout: Some(layout), component: Component::Face, ..Default::default() };
            view.select_hits(view.layout.as_ref().unwrap().face_hit(Some(0)), Modify::Replace);
            view.set_component(mode);
            assert_eq!(view.selection_count(), 5);
            assert_eq!(view.face_overlay.triangles().collect::<Vec<_>>(), [0, 1, 2]);
            let last = match mode {
                Component::Point => point(8),
                _ => Hits { edges: vec![(UvEdge { face: 2, vertices: [3, 4] }, false)], ..Default::default() },
            };
            view.select_hits(last, Modify::Remove);
            assert_eq!(view.selection_count(), 4);
            assert!(view.face_overlay.is_empty());
        }
    }

    #[test]
    fn continuous_polygon_diagonals_join_faces_but_split_diagonals_do_not() {
        let tris = vec![[0, 1, 2], [2, 1, 3], [2, 3, 4]];
        let mut uv =
            vec![[Vec2::ZERO, Vec2::X, Vec2::Y], [Vec2::Y, Vec2::X, Vec2::ONE], [Vec2::Y, Vec2::ONE, Vec2::Y * 2.]];
        let diagonals = HashSet::from([[1, 2], [2, 3]]);
        for (expected, corners) in [(3, 5), (2, 4)] {
            let layout = Layout::build_polygons(tris.clone(), uv.clone(), &diagonals);
            let hit = layout.face_hit(Some(1));
            let mut view = UvView { layout: Some(layout), component: Component::Face, ..Default::default() };
            view.select_hits(hit, Modify::Replace);
            assert_eq!(view.selection_count(), 1);
            let layout = view.layout.as_ref().unwrap();
            assert_eq!(view.transform_fans(&tris, layout).len(), corners);
            let preview = view.face_overlay.inspection(layout, true);
            assert_eq!(preview.islands.iter().filter(|&&id| Some(id) == preview.selected).count(), expected);
            assert_eq!(layout.edges.iter().filter(|e| view.face_overlay.outlines(e)).count(), corners);
            view.set_component(Component::Edge);
            assert_eq!(view.selection_count(), corners);
            view.set_component(Component::Point);
            assert_eq!(view.selection_count(), corners);
            uv[2] = uv[2].map(|p| p + Vec2::X * 3.);
        }
    }

    fn point(p: u32) -> Hits {
        Hits { points: vec![p], ..Default::default() }
    }

    #[test]
    fn linked_uses_uv_connectivity_and_all_includes_other_tiles_but_skips_degenerate_faces() {
        let mut view = seam_view();
        view.link_at(Vec2::new(2.1, 0.1));
        assert_eq!(view.selected, [3]);
        view.link_at(Vec2::splat(0.1));
        assert_eq!(view.selected, [3, 1]);
        view.set_component(Component::Point);
        view.select_hits(point(1), Modify::Replace);
        view.select_linked();
        assert_eq!(view.points, HashSet::from([0, 1, 2, 5]));
        view.select_hits(point(9), Modify::Add);
        view.select_linked();
        assert_eq!(view.points, HashSet::from([0, 1, 2, 5, 9, 10, 11]));
        view.select_all();
        assert_eq!(view.selection_count(), 10);

        view.set_component(Component::Edge);
        let border = UvEdge { face: 1, vertices: [1, 3] };
        view.select_hits(Hits { edges: vec![(border, false)], ..Hits::default() }, Modify::Replace);
        view.select_linked();
        assert_eq!(view.selection_count(), 5);
        assert!(view.edge_editor.selection().all(|e| e.face < 2));
        assert_eq!(view.edge_editor.selection.values().filter(|&&shared| shared).count(), 1);
        view.select_all();
        assert_eq!(view.selection_count(), 11);
        view.set_component(Component::Shell);
        view.select_all();
        assert_eq!(view.selected, [1, 3, 4]);
    }

    #[test]
    fn round_trips_restore_exact_components_until_the_converted_selection_changes() {
        let mut view = seam_view();
        view.set_component(Component::Point);
        view.select_hits(point(1), Modify::Replace);
        view.set_component(Component::Shell);
        assert_eq!(view.selected, [1]);
        view.set_component(Component::Edge);
        assert_eq!(view.selection_count(), 3);
        view.set_component(Component::Point);
        assert_eq!(view.points, HashSet::from([1]));

        view.set_component(Component::Edge);
        let edge = UvEdge { face: 1, vertices: [1, 3] };
        let hit = || Hits { edges: vec![(edge, false)], ..Hits::default() };
        view.select_hits(hit(), Modify::Replace);
        view.select_hits(hit(), Modify::Add);
        view.set_component(Component::Point);
        assert_eq!(view.points, HashSet::from([1, 5]));
        view.set_component(Component::Shell);
        assert_eq!(view.selected, [1]);
        view.select_island(Some(1), Modify::Add);
        view.select_island(Some(4), Modify::Remove);
        view.set_component(Component::Edge);
        assert_eq!(view.edge_editor.selection, BTreeMap::from([(edge, false)]));
        view.select_hits(hit(), Modify::Remove);
        view.set_component(Component::Shell);
        assert!(view.selected.is_empty());

        view.select_island(Some(3), Modify::Replace);
        view.select_island(Some(1), Modify::Add);
        view.set_component(Component::Point);
        assert_eq!(view.selection_count(), 7);
        view.set_component(Component::Edge);
        assert_eq!(view.selection_count(), 8);
        view.set_component(Component::Shell);
        assert_eq!(view.selected, [3, 1]);
        view.set_component(Component::Point);
        view.select_hits(point(6), Modify::Remove);
        view.set_component(Component::Shell);
        view.set_component(Component::Point);
        assert_eq!(view.selection_count(), 6);
        assert!(!view.points.contains(&6));
    }

    #[test]
    fn area_modifiers_add_once_and_remove_only_hits_in_every_mode() {
        for (mode, total) in [(Component::Point, 10), (Component::Edge, 11), (Component::Shell, 3)] {
            let mut view = seam_view();
            view.set_component(mode);
            let outline = select_outline(SelectShape::Rectangle, &[Vec2::new(1.9, -0.1), Vec2::new(3.1, 1.1)]);
            let hits = |view: &UvView| hits_uv(view.layout.as_ref().unwrap(), &outline, mode);
            view.select_all();
            view.select_hits(hits(&view), Modify::from_keys(true, true));
            assert_eq!(view.selection_count(), total - if mode == Component::Shell { 1 } else { 3 });
            for _ in 0..2 {
                view.select_hits(hits(&view), Modify::from_keys(true, false));
                assert_eq!(view.selection_count(), total);
            }
        }
    }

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
