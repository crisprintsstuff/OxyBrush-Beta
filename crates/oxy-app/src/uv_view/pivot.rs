use super::{HashMap, HashSet, Layout, UvEdge, UvView, Vec2, selection::Hits};
use glam::DAffine2;

#[derive(Default, Copy, Clone, PartialEq, Eq)]
pub(super) enum Mode {
    #[default]
    Center,
    Active,
    Cursor,
    Individual,
}
impl Mode {
    pub(super) fn controls(&mut self, ui: &mut egui::Ui) {
        ui.strong("Pivot");
        for (mode, label) in [
            (Self::Center, "Selection center"),
            (Self::Active, "Active component"),
            (Self::Cursor, "UV cursor"),
            (Self::Individual, "Individual origins"),
        ] {
            if ui.radio_value(self, mode, label).clicked() {
                ui.close();
            }
        }
        ui.separator();
    }
}
#[derive(Clone, Copy)]
pub(super) enum Active {
    Point(u32),
    Edge(UvEdge),
    Face(usize),
    Shell(u32),
}
impl Active {
    pub(super) fn from_hits(h: &Hits) -> Option<Self> {
        if let [id] = h.points.as_slice() {
            Some(Self::Point(*id))
        } else if let [(edge, _)] = h.edges.as_slice() {
            Some(Self::Edge(*edge))
        } else if h.faces.len() == 1 {
            h.faces.iter().copied().next().map(Self::Face)
        } else if h.shells.len() == 1 {
            h.shells.first().copied().map(Self::Shell)
        } else {
            None
        }
    }
    pub(super) fn center(self, v: &UvView, l: &Layout) -> Option<Vec2> {
        match self {
            Self::Point(id) if v.points.contains(&id) => l.corners.as_flattened().get(id as usize).copied(),
            Self::Edge(e) if v.edge_editor.selected(e) => {
                l.edges.iter().find(|edge| edge.key() == e).map(|edge| (edge.positions[0] + edge.positions[1]) * 0.5)
            }
            Self::Shell(id) if v.selected.contains(&id) => l.selection_pivot(&[id]),
            Self::Face(id) if v.faces.contains(&id) => {
                l.point_pivot(&l.face_fans(l.face_triangles(&HashSet::from([id]))).collect())
            }
            _ => None,
        }
    }
}

pub(super) type Origins = HashMap<u32, Vec2>;
pub(super) fn origins(layout: &Layout, fans: &HashSet<u32>, shells: &[u32]) -> Origins {
    let mut bounds: HashMap<u32, [Vec2; 2]> = HashMap::new();
    for &id in shells {
        if let Some(&b) = layout.island_bounds.get(&id) {
            bounds.insert(id, b);
        }
    }
    for &id in fans {
        let p = layout.corners.as_flattened()[id as usize];
        let b = bounds.entry(layout.islands[id as usize / 3]).or_insert([p, p]);
        b[0] = b[0].min(p);
        b[1] = b[1].max(p);
    }
    bounds.into_iter().map(|(id, [a, b])| (id, a * 0.5 + b * 0.5)).collect()
}
pub(super) fn around(t: DAffine2, point: Vec2, pivot: Vec2) -> Vec2 {
    let p = pivot.as_dvec2();
    (p + t.matrix2 * (point.as_dvec2() - p)).as_vec2()
}

#[test]
fn uv_series_individual_scale_ignores_global_translation() {
    let t = DAffine2::from_scale_angle_translation(glam::DVec2::splat(0.5), 0., glam::DVec2::ONE);
    assert_eq!(around(t, Vec2::ZERO, Vec2::X), Vec2::new(0.5, 0.));
}
