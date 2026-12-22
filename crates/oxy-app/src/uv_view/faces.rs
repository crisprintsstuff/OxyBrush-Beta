//! A UV face is a polygon only across continuous internal diagonals.
//! Store its representative triangle in the selection and project to
//! triangle labels and edge slots only when the selection changes.

use std::collections::HashSet;

use glam::Vec2;
use oxy_mesh::{EdgeSet, Mesh};

use super::{Edge, Hits, Layout, SEAM_COLOR, UvDraft, UvInspection, UvView, edges::UvCanvas};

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
    triangles: Vec<usize>,
    slots: Vec<bool>,
    revision: u64,
}

impl UvView {
    pub(super) fn refresh_faces(&mut self) {
        if self.faces.is_empty() {
            self.face_overlay = Overlay::default();
            return;
        }
        let Some(layout) = &self.layout else { return };
        // Share the draft revision sequence: the renderer caches its
        // per-corner buffer by revision, including these transient labels.
        self.next_draft += 1;
        let triangles: Vec<_> = layout.face_triangles(&self.faces).collect();
        let mut labels: Vec<_> = layout.islands.iter().map(|&id| u32::from(id != 0)).collect();
        for &i in &triangles {
            labels[i] = SELECTED;
        }
        self.face_overlay = Overlay {
            revision: self.next_draft,
            slots: layout.face_slots(triangles.iter().copied()),
            labels,
            triangles,
        };
    }
}

impl Overlay {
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
            selected: Some(SELECTED),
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
        transform: impl Fn(Vec2, usize, usize) -> Vec2,
    ) {
        let mut fill = egui::Mesh::default();
        let tint = SEAM_COLOR.gamma_multiply(0.38);
        for i in self.triangles() {
            let points @ [a, b, c] = std::array::from_fn(|j| transform(layout.corners[i][j], i, j));
            if a.min(b).min(c).cmple(hi).all() && a.max(b).max(c).cmpge(lo).all() {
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
