//! A UV face is a polygon only across continuous internal diagonals.
//! Store its representative triangle in the selection and project to
//! triangle labels and edge slots only when the selection changes.

use std::collections::HashSet;

use glam::Vec2;
use oxy_mesh::{EdgeSet, Mesh};

use super::{Component, Edge, Hits, Layout, SEAM_COLOR, UvDraft, UvInspection, UvView, edges::UvCanvas};

pub(super) fn diagonals(mesh: &Mesh) -> EdgeSet {
    let mut diagonals = mesh.quad_diagonals();
    diagonals.extend(mesh.ngon_edges());
    diagonals
}

pub(super) fn contains([a, b, c]: [Vec2; 3], point: Vec2) -> bool {
    let (ab, ac, p) = (b - a, c - a, point - a);
    let det = ab.perp_dot(ac);
    let v = p.perp_dot(ac) / det;
    let w = ab.perp_dot(p) / det;
    v.min(w).min(1.0 - v - w) >= -1e-5
}

impl Layout {
    pub(super) fn face_hit(&self, face: Option<usize>) -> Hits {
        let mut hits = Hits::default();
        if let Some(i) = face
            && self.islands.get(i).is_some_and(|&id| id != 0)
        {
            hits.faces.insert(self.polygons[i]);
        }
        hits
    }

    pub(super) fn face_triangles(&self, faces: &HashSet<usize>) -> impl Iterator<Item = usize> {
        self.polygons.iter().enumerate().filter_map(|(i, id)| faces.contains(id).then_some(i))
    }

    pub(super) fn face_fans(&self, triangles: impl Iterator<Item = usize>) -> impl Iterator<Item = u32> {
        triangles.flat_map(|i| self.fans[3 * i..3 * i + 3].iter().copied())
    }

    pub(super) fn face_slots(&self, triangles: impl Iterator<Item = usize>) -> Vec<bool> {
        let mut slots = vec![false; self.edges.len()];
        for i in triangles {
            for slot in self.face_edges[i] {
                slots[slot as usize] = true;
            }
        }
        slots
    }
}

const SELECTED: u32 = 2;

#[derive(Default)]
pub(super) struct Overlay {
    labels: Vec<u32>,
    selected: u32,
    triangles: Vec<usize>,
    slots: Vec<bool>,
    revision: u64,
}

impl UvView {
    // Reduce over the entire polygon before emitting any triangles. A
    // complete triangle in a partially selected quad must stay unfilled.
    fn complete_triangles(&self, layout: &Layout) -> Vec<usize> {
        let mut complete = vec![true; layout.polygons.len()];
        match self.component {
            Component::Point => {
                let mut picked = vec![false; layout.fans.len()];
                for &fan in &self.points {
                    picked[fan as usize] = true;
                }
                for (&polygon, fans) in layout.polygons.iter().zip(layout.fans.as_chunks::<3>().0) {
                    complete[polygon] &= fans.iter().all(|&fan| picked[fan as usize]);
                }
            }
            Component::Edge => {
                // A shared edge has a single owner. Use its stable slot to
                // count it for both faces, never across a split UV border.
                let mut covered = vec![false; layout.edges.len()];
                for edge in &layout.edges {
                    covered[edge.slot as usize] = edge.inner || self.edge_editor.selected(edge.key());
                }
                for (&polygon, slots) in layout.polygons.iter().zip(&layout.face_edges) {
                    complete[polygon] &= slots.iter().all(|&slot| covered[slot as usize]);
                }
            }
            _ => return Vec::new(),
        }
        layout
            .polygons
            .iter()
            .enumerate()
            .filter_map(|(i, &polygon)| (layout.islands[i] != 0 && complete[polygon]).then_some(i))
            .collect()
    }

    pub(super) fn refresh_faces(&mut self) {
        let Some(layout) = &self.layout else {
            self.face_overlay = Overlay::default();
            return;
        };
        let (selected, triangles) = match self.component {
            Component::Face if !self.faces.is_empty() => (SELECTED, layout.face_triangles(&self.faces).collect()),
            Component::Point | Component::Edge if self.selection_count() >= 3 => {
                (UvInspection::COMPLETE_FACE, self.complete_triangles(layout))
            }
            _ => (0, Vec::new()),
        };
        if triangles.is_empty() {
            self.face_overlay = Overlay::default();
            return;
        }
        // Avoid re-uploading the mesh when a gesture changes only loose
        // points or edges. The same triangle list drives both views.
        if self.face_overlay.selected == selected && self.face_overlay.triangles == triangles {
            return;
        }
        self.next_draft += 1;
        let mut labels: Vec<_> = layout.islands.iter().map(|&id| u32::from(id != 0)).collect();
        for &i in &triangles {
            labels[i] = selected;
        }
        self.face_overlay = Overlay {
            revision: self.next_draft,
            slots: if selected == SELECTED { layout.face_slots(triangles.iter().copied()) } else { Vec::new() },
            labels,
            selected,
            triangles,
        };
    }
}

impl Overlay {
    pub(super) fn is_empty(&self) -> bool {
        self.triangles.is_empty()
    }

    pub(super) fn triangles(&self) -> impl Iterator<Item = usize> {
        self.triangles.iter().copied()
    }

    pub(super) fn visible_edges<'a>(&self, layout: &'a Layout, mesh: &Mesh) -> impl Iterator<Item = &'a Edge> {
        // An edge's owner can be hidden on the other side of a visible
        // face, or visible while only the hidden side is selected.
        let slots = layout.face_slots(self.triangles().filter(|&i| !mesh.hidden()[i]));
        layout.edges.iter().filter(move |edge| !edge.inner && slots[edge.slot as usize])
    }

    pub(super) fn inspection<'a>(&'a self, layout: &'a Layout, checker: bool) -> UvInspection<'a> {
        UvInspection {
            islands: &self.labels,
            checker,
            selected: Some(self.selected),
            draft: Some(UvDraft { corners: &layout.corners, revision: self.revision }),
        }
    }

    pub(super) fn outlines(&self, edge: &Edge) -> bool {
        !edge.inner && self.slots.get(edge.slot as usize).copied().unwrap_or(false)
    }

    pub(super) fn paint(
        &self,
        painter: &egui::Painter,
        layout: &Layout,
        view: &UvCanvas,
        [lo, hi]: [Vec2; 2],
        active: Option<usize>,
        transform: impl Fn(Vec2, usize, usize) -> Vec2,
    ) {
        let mut fill = egui::Mesh::default();
        let tint = SEAM_COLOR.gamma_multiply(if self.selected == SELECTED { 0.38 } else { 0.18 });
        for i in self.triangles() {
            let points @ [a, b, c] = std::array::from_fn(|j| transform(layout.corners[i][j], i, j));
            if a.min(b).min(c).cmple(hi).all() && a.max(b).max(c).cmpge(lo).all() {
                let tint = if self.selected == SELECTED && active == Some(layout.polygons[i]) {
                    SEAM_COLOR.gamma_multiply(0.65)
                } else {
                    tint
                };
                let start = fill.vertices.len() as u32;
                for p in points {
                    fill.colored_vertex(view.screen(p), tint);
                }
                fill.add_triangle(start, start + 1, start + 2);
            }
        }
        if !fill.indices.is_empty() {
            painter.add(egui::Shape::mesh(fill));
        }
    }
}
