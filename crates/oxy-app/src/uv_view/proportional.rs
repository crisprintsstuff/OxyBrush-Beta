//! Cache graph distances once per gesture. Only welded UV points connect.
use super::{HashSet, Layout, snapping};
use glam::{DAffine2, Vec2};
use oxy_topo::uv_edit::TransformedIslands;
use std::{collections::VecDeque, sync::OnceLock};

#[derive(Clone, Copy, Default, PartialEq)]
enum Curve {
    #[default]
    Smooth,
    Linear,
    Sharp,
}

#[derive(Clone, Copy)]
pub(super) struct Settings {
    pub enabled: bool,
    rings: u8,
    curve: Curve,
}
impl Default for Settings {
    fn default() -> Self {
        Self { enabled: false, rings: 4, curve: Curve::Smooth }
    }
}
impl Settings {
    pub(super) fn controls(&mut self, ui: &mut egui::Ui, live: &mut bool) {
        if ui.checkbox(&mut self.enabled, "Proportional editing").changed() && self.enabled {
            *live = false;
        }
        if self.enabled {
            ui.add(egui::Slider::new(&mut self.rings, 1..=24).text("Rings"));
            ui.horizontal(|ui| {
                for (curve, label) in [(Curve::Smooth, "Smooth"), (Curve::Linear, "Linear"), (Curve::Sharp, "Sharp")] {
                    ui.selectable_value(&mut self.curve, curve, label);
                }
            });
        }
        ui.separator();
    }
    fn weight(self, d: u8) -> f32 {
        let t = 1. - f32::from(d) / f32::from(self.rings + 1);
        match self.curve {
            Curve::Smooth => t * t * (3. - 2. * t),
            Curve::Linear => t,
            Curve::Sharp => t * t,
        }
    }
}
pub(super) struct Patch {
    settings: Settings,
    fans: Vec<u32>,
    edges: Vec<[u32; 2]>,
    seeds: Vec<u32>,
    pins: Vec<u32>,
    weights: OnceLock<Vec<(usize, [f32; 3])>>,
}
impl Patch {
    pub(super) fn new(layout: &Layout, handles: &HashSet<u32>, pins: &[u32], settings: Settings) -> Self {
        Self {
            settings,
            fans: layout.fans.clone(),
            edges: layout.edges.iter().filter(|e| !e.inner).map(|e| e.fans(layout)).collect(),
            seeds: handles.iter().copied().collect(),
            pins: pins.iter().map(|&i| layout.fans[i as usize]).collect(),
            weights: OnceLock::new(),
        }
    }

    fn weights(&self) -> &[(usize, [f32; 3])] {
        self.weights.get_or_init(|| {
            let mut neighbors = vec![Vec::new(); self.fans.len()];
            for &[a, b] in &self.edges {
                neighbors[a as usize].push(b);
                neighbors[b as usize].push(a);
            }
            let mut seen = vec![false; neighbors.len()];
            for &p in &self.pins {
                seen[p as usize] = true;
            }
            let mut queue = VecDeque::new();
            for &p in &self.seeds {
                if !seen[p as usize] {
                    seen[p as usize] = true;
                    queue.push_back((p, 0));
                }
            }
            let mut w = vec![0.; neighbors.len()];
            while let Some((id, d)) = queue.pop_front() {
                w[id as usize] = self.settings.weight(d);
                if d < self.settings.rings {
                    for &next in &neighbors[id as usize] {
                        if !std::mem::replace(&mut seen[next as usize], true) {
                            queue.push_back((next, d + 1));
                        }
                    }
                }
            }
            self.fans
                .as_chunks::<3>()
                .0
                .iter()
                .enumerate()
                .filter_map(|(i, ids)| {
                    let weights = ids.map(|id| w[id as usize]);
                    (weights != [0.; 3]).then_some((i, weights))
                })
                .collect()
        })
    }

    pub(super) fn solve(&self, uv: &[[Vec2; 3]], t: DAffine2) -> Result<TransformedIslands, String> {
        let mut corners = uv.to_vec();
        let mut outside_base_tile = false;
        let area = |[a, b, c]: [Vec2; 3]| (b.as_dvec2() - a.as_dvec2()).perp_dot(c.as_dvec2() - a.as_dvec2());
        for &(face, weights) in self.weights() {
            for (p, w) in corners[face].iter_mut().zip(weights) {
                if w == 0. {
                    continue;
                }
                let start = p.as_dvec2();
                let end = t.transform_point2(start);
                *p = if w == 1. { end } else { start.lerp(end, f64::from(w)) }.as_vec2();
                outside_base_tile |= !snapping::inside(*p);
            }
            let a = area(corners[face]);
            if !a.is_finite() || a * area(uv[face]) <= 0. {
                return Err("Proportional edit would collapse or flip a UV triangle.".into());
            }
        }
        Ok(TransformedIslands { corners, outside_base_tile, flipped_faces: 0 })
    }
}
#[test]
fn uv_series_falloff_stays_on_one_uv_side_and_stops_at_pins() {
    let uv = vec![[Vec2::ZERO, Vec2::X, Vec2::Y], [Vec2::X * 2., Vec2::ZERO, -Vec2::Y]];
    let layout = Layout::build(vec![[0, 1, 2], [1, 0, 3]], uv.clone());
    for (curve, weight) in [(Curve::Smooth, 0.5), (Curve::Linear, 0.5), (Curve::Sharp, 0.25)] {
        let patch = Patch::new(&layout, &HashSet::from([0]), &[1], Settings { enabled: true, rings: 1, curve });
        let result = patch.solve(&uv, DAffine2::from_translation(glam::DVec2::X * 0.25)).unwrap();
        assert_eq!(result.corners[1], uv[1]);
        assert_eq!(result.corners[0], [Vec2::X * 0.25, Vec2::X, Vec2::Y + Vec2::X * weight * 0.25]);
        assert!(patch.solve(&uv, DAffine2::from_translation(glam::DVec2::X * 2.)).is_err());
    }
}
