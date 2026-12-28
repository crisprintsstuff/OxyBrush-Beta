//! OxyForm's Body and Face pages are a change of coordinates on the native identity
//! sliders. The native weights remain the only input to preview and save.
use glam::Vec3;
use oxy_io::gnm::{Channel, Shape};
use std::ops::RangeInclusive;

pub(super) struct Anatomy {
    controls: Vec<Control>,
    // Keep a higher precision working copy while scrubbing. Resync on
    // entering the page after a preset load or individual slider edit.
    working: Vec<f64>,
}

struct Control {
    label: &'static str,
    hint: &'static str,
    unit: &'static str,
    neutral: f64,
    span: f64,
    // Read the current value, including any hand-edited asymmetry.
    measure: Vec<f64>,
    // Native coefficient changes per displayed unit.
    step: Vec<f64>,
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

impl Control {
    fn value(&self, weights: &[f64]) -> f64 {
        self.neutral + dot(&self.measure, weights)
    }

    // Intersect all participating limits before moving anything. Clipping
    // each bone independently would change left/right differences.
    fn range(&self, weights: &[f64], channels: &[Channel]) -> RangeInclusive<f64> {
        let value = self.value(weights);
        let mut lo = (self.neutral - self.span).min(value);
        let mut hi = (self.neutral + self.span).max(value);
        for ((&w, &step), channel) in weights.iter().zip(&self.step).zip(channels) {
            if step == 0. {
                continue;
            }
            let a = (*channel.range.start() as f64 - w) / step;
            let b = (*channel.range.end() as f64 - w) / step;
            lo = lo.max(value + a.min(b));
            hi = hi.min(value + a.max(b));
        }
        lo.min(value)..=hi.max(value)
    }

    fn set(&self, target: f64, working: &mut [f64], weights: &mut [f32], channels: &[Channel]) {
        let range = self.range(working, channels);
        let delta = target.clamp(*range.start(), *range.end()) - self.value(working);
        for (((w, out), &step), channel) in working.iter_mut().zip(weights).zip(&self.step).zip(channels) {
            if step != 0. {
                *w = (*w + delta * step).clamp(*channel.range.start() as f64, *channel.range.end() as f64);
                if w.abs() < 1e-12 {
                    *w = 0.;
                }
                *out = *w as f32;
            }
        }
    }
}

// Calibrate from the supplied template on the loading worker. A numbered
// PCA mode has no inherent meaning or sign. Score radial expansion around
// the trunk between pelvis and chest, omitting the outstretched arms.
fn build_direction(points: &[Vec3], channels: &[Channel], floor: f32, height: f32) -> Option<Vec<f64>> {
    let mut rays = vec![Vec3::ZERO; points.len()];
    let mut center = Vec3::ZERO;
    let mut indices = Vec::new();
    for (i, &p) in points.iter().enumerate() {
        if (0.52..0.74).contains(&((p.y - floor) / height)) && p.x.abs() < height * 0.115 {
            center += p;
            indices.push(i);
        }
    }
    if indices.is_empty() {
        return None;
    }
    center /= indices.len() as f32;
    for i in indices {
        let d = points[i] - center;
        rays[i] = Vec3::new(d.x, 0., d.z).normalize_or_zero();
    }
    let mut scores = vec![0.; channels.len()];
    for (i, c) in channels.iter().enumerate() {
        if c.name.starts_with("body_") {
            scores[i] = c.offsets().iter().map(|&(index, d)| d.dot(rays[index as usize]) as f64).sum();
        }
    }
    // Retain the strongest responses rather than activating the entire
    // dense body basis on every preview frame.
    let mut order: Vec<_> = (0..scores.len()).collect();
    order.sort_by(|&a, &b| scores[b].abs().total_cmp(&scores[a].abs()));
    for i in order.into_iter().skip(8) {
        scores[i] = 0.;
    }
    let norm = dot(&scores, &scores).sqrt();
    if !norm.is_finite() || norm < 1e-8 {
        return None;
    }
    for v in &mut scores {
        *v /= norm;
    }
    Some(scores)
}

impl Anatomy {
    // For four region measurements M, Mᵀ(M Mᵀ)⁻¹ gives the smallest
    // coefficient change for each isolated millimetre. Hold saturated
    // photo/preset channels aside so they cannot lock all four sliders.
    pub(super) fn face(shape: &Shape, weights: &[f32]) -> Option<Self> {
        use glam::{DMat4, DVec4};
        let rows = shape.face_responses()?;
        let mut gram = DMat4::ZERO;
        let columns: Vec<_> = rows
            .iter()
            .zip(weights)
            .map(|(&r, &w)| {
                let c = if w.abs() >= 2.9999 { DVec4::ZERO } else { DVec4::from_array(r) };
                gram += DMat4::from_cols(c * c.x, c * c.y, c * c.z, c * c.w);
                c
            })
            .collect();
        if gram.determinant() < 1e-9 || !gram.is_finite() {
            return None;
        }
        let inverse = gram.inverse();
        let mut controls = vec![];
        for (index, (label, hint, span)) in [
            ("Cheek width", "Distance between cheek centers.", 14.),
            ("Eye spacing", "Distance between the two eye regions.", 8.),
            ("Nose projection", "Forward movement relative to the cheeks.", 8.),
            ("Chin length", "Vertical distance from upper lip to chin.", 10.),
        ]
        .into_iter()
        .enumerate()
        {
            let measure = rows.iter().map(|r| r[index]).collect();
            let step = columns.iter().map(|v| v.dot(inverse.col(index))).collect();
            controls.push(Control { label, hint, unit: " mm", neutral: 0., span, measure, step });
        }
        let mut result = Self { controls, working: vec![0.; rows.len()] };
        result.sync(weights);
        Some(result)
    }

    pub(super) fn new(shape: &Shape, weights: &[f32]) -> Option<Self> {
        shape.body_rig()?;
        let points = &shape.template().positions;
        let channels = &shape.channels()[..shape.identity_count()];
        let crown = points.iter().enumerate().max_by(|a, b| a.1.y.total_cmp(&b.1.y))?.0;
        let sole = points.iter().enumerate().min_by(|a, b| a.1.y.total_cmp(&b.1.y))?.0;
        let height = points[crown].y - points[sole].y;
        if !height.is_finite() || height <= 0. {
            return None;
        }
        // Track the same two landmarks in bind space even while posed.
        let vertical = |c: &Channel, i: usize| {
            let offsets = c.offsets();
            offsets.binary_search_by_key(&(i as u32), |d| d.0).map_or(0., |j| offsets[j].1.y as f64)
        };
        let rise: Vec<_> = channels.iter().map(|c| 100. * (vertical(c, crown) - vertical(c, sole))).collect();
        let build = build_direction(points, channels, points[sole].y, height)?;
        let names: Vec<_> = channels.iter().map(|c| c.name.as_str()).collect();
        let controls = axes(&names, height as f64 * 100., rise, build)?;
        let mut result = Self { controls, working: vec![0.; channels.len()] };
        result.sync(weights);
        Some(result)
    }

    pub(super) fn sync_if_needed(&mut self, weights: &[f32]) {
        if self.working.iter().zip(weights).any(|(&w, &x)| w as f32 != x) {
            self.sync(weights);
        }
    }

    fn sync(&mut self, weights: &[f32]) {
        for (w, &x) in self.working.iter_mut().zip(weights) {
            *w = x as f64;
        }
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, channels: &[Channel], weights: &mut [f32]) -> bool {
        let mut changed = false;
        egui::ScrollArea::vertical()
            .id_salt(self.controls[0].label)
            .max_height(ui.ctx().viewport_rect().height() * 0.55)
            .show(ui, |ui| {
                for control in &self.controls {
                    ui.push_id(control.label, |ui| {
                        let mut value = control.value(&self.working);
                        let range = control.range(&self.working, channels);
                        ui.label(control.label).on_hover_text(control.hint);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().slider_width = 145.;
                            let slider = egui::Slider::new(&mut value, range.clone())
                                .suffix(control.unit)
                                .clamping(egui::SliderClamping::Edits)
                                .max_decimals(1);
                            let edited = ui
                                .add_enabled(range.end() - range.start() > 1e-6, slider)
                                .on_hover_text(control.hint)
                                .changed();
                            let reset = ui
                                .add_enabled(
                                    (value - control.neutral).abs() > 1e-5 && range.contains(&control.neutral),
                                    egui::Button::new("Reset"),
                                )
                                .clicked();
                            if edited || reset {
                                control.set(
                                    if reset { control.neutral } else { value },
                                    &mut self.working,
                                    weights,
                                    channels,
                                );
                                changed = true;
                            }
                        });
                    });
                }
            });
        changed
    }
}

fn axes(names: &[&str], height: f64, rise: Vec<f64>, build: Vec<f64>) -> Option<Vec<Control>> {
    // skel_<joint> changes the bone ending at that joint, in fractional
    // units. The neck and clavicles are sibling branches above spine_3.
    let group = |bones: &[&str]| {
        let mut mask = vec![0.; names.len()];
        for &bone in bones {
            let i = names.iter().position(|name| name.strip_prefix("skel_") == Some(bone))?;
            mask[i] = 1.;
        }
        Some(mask)
    };
    let legs = group(&["left_knee", "right_knee", "left_foot", "right_foot"])?;
    let torso = group(&["spine_1", "spine_2", "spine_3", "neck", "left_shoulder", "right_shoulder"])?;
    let lower = dot(&rise, &legs);
    let upper = dot(&rise, &torso);
    if lower <= 0.01 || upper <= 0.01 {
        return None;
    }
    let stature: Vec<_> = legs.iter().zip(&torso).map(|(a, b)| (a + b) / (lower + upper)).collect();
    // Trade one centimetre of torso length for one centimetre of leg
    // length. Equal fractional height changes cancel in the readout.
    let balance = legs.iter().zip(&torso).map(|(a, b)| (a / 4. - b / 6.) * lower * upper / (lower + upper)).collect();
    let shift = legs.iter().zip(&torso).map(|(a, b)| a / lower - b / upper).collect();
    let mut controls = vec![
        Control {
            label: "Height",
            hint: "Standing crown to sole. Lengthens legs and torso together.",
            unit: " cm",
            neutral: height,
            span: 30.,
            measure: rise.clone(),
            step: stature.clone(),
        },
        Control {
            label: "Leg balance",
            hint: "Positive values move length from the torso to the legs. Negative values lengthen the torso.",
            unit: " cm",
            neutral: 0.,
            span: 8.,
            measure: balance,
            step: shift,
        },
    ];
    let mut arm_balance = group(&["left_elbow", "right_elbow"])?;
    for (w, forearm) in arm_balance.iter_mut().zip(group(&["left_hand", "right_hand"])?) {
        *w -= forearm;
    }
    let hands = names
        .iter()
        .map(|n| f64::from(n.starts_with("skel_left_hand_") || n.starts_with("skel_right_hand_")))
        .collect();
    for (label, hint, mask, scale) in [
        (
            "Arm length",
            "Upper arms and forearms on both sides.",
            group(&["left_elbow", "right_elbow", "left_hand", "right_hand"])?,
            0.01,
        ),
        (
            "Shoulder width",
            "Distance from the shoulders to the upper arm joints.",
            group(&["left_arm", "right_arm"])?,
            0.01,
        ),
        ("Hip width", "Distance from the pelvis to the leg joints.", group(&["left_leg", "right_leg"])?, 0.01),
        ("Build", "Move left for a leaner build or right for a fuller build.", build, 0.02),
        ("Arm balance", "Lengthen upper arms while shortening forearms, or vice versa.", arm_balance, 0.01),
        ("Finger length", "Scale both sets of finger bones together.", hands, 0.01),
    ] {
        let norm = dot(&mask, &mask);
        if norm == 0. {
            continue;
        }
        let measure = mask.iter().map(|m| m / (scale * norm)).collect();
        let correction = dot(&rise, &mask);
        let step = mask.iter().zip(&stature).map(|(m, h)| scale * (m - h * correction)).collect();
        controls.push(Control { label, hint, unit: "%", neutral: 0., span: 100., measure, step });
    }
    Some(controls)
}

#[cfg(test)]
pub(crate) fn test_face(ed: &mut super::Editor, target: Option<f64>) -> f64 {
    let Some(super::Session::Ready(d)) = ed.gnm.as_mut() else { panic!("no draft") };
    let a = d.face.as_mut().unwrap();
    a.sync_if_needed(&d.weights);
    let c = &a.controls[2];
    if let Some(v) = target {
        c.set(v, &mut a.working, &mut d.weights, d.shape.channels());
    }
    c.value(&a.working)
}

#[cfg(test)]
pub(crate) fn test_anatomy(ed: &mut super::Editor, edits: &[(usize, f64)]) -> Vec<f64> {
    let Some(super::Session::Ready(d)) = ed.gnm.as_mut() else { panic!("no draft") };
    let a = d.anatomy.as_mut().unwrap();
    a.sync_if_needed(&d.weights);
    for &(index, target) in edits {
        a.controls[index].set(target, &mut a.working, &mut d.weights, d.shape.channels());
    }
    a.controls.iter().map(|c| c.value(&a.working)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires Google v4 templates"]
    fn gnm_face_measurements_are_independent() {
        let root = std::path::PathBuf::from(std::env::var_os("OXY_GNM_DIR").unwrap());
        for file in ["gnm_head.npz", "gnm_openxr_head.npz", "gnm_body.npz"] {
            let shape = Shape::read(&root.join(file)).unwrap();
            let mut weights = vec![0.; shape.channels().len()];
            if shape.body_rig().is_some() {
                assert_eq!(Anatomy::new(&shape, &weights).unwrap().controls.len(), 8);
            }
            weights[shape.identity_count()] = 0.3;
            let original = weights.clone();
            let mut a = Anatomy::face(&shape, &weights).expect(file);
            for (i, c) in a.controls.iter().enumerate() {
                c.set(1., &mut a.working, &mut weights, shape.channels());
                let check = Anatomy::face(&shape, &weights).unwrap();
                for (j, other) in check.controls.iter().enumerate() {
                    assert!((other.value(&check.working) - f64::from(j <= i)).abs() < 1e-4, "{file} {}", other.label);
                }
            }
            assert_ne!(shape.evaluate(&original).unwrap().positions, shape.evaluate(&weights).unwrap().positions);
            for c in &a.controls {
                c.set(0., &mut a.working, &mut weights, shape.channels());
            }
            assert_eq!(weights, original);
        }
    }

    #[test]
    fn gnm_anatomy_respects_native_limits_asymmetry_and_independent_resets() {
        let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../oxy-io/tests/data/gnm_body_card.npz");
        let shape = Shape::read(&source).unwrap();
        let channels = shape.channels();
        let mut weights = vec![0.; channels.len()];
        // The synthetic rig has no torso basis. Simulate an identity
        // channel that changes both girth and standing height.
        assert!(Anatomy::new(&shape, &weights).is_none());
        let mut names: Vec<_> = channels[..shape.identity_count()].iter().map(|c| c.name.as_str()).collect();
        let index = |key| names.iter().position(|&n| n == key).unwrap();
        let mut rise = vec![0.; names.len()];
        rise[index("skel_spine_1")] = 50.;
        rise[index("skel_right_knee")] = 80.;
        let (left, right) = (index("skel_left_arm"), index("skel_right_arm"));
        let basis = index("skel_head");
        let mut build = vec![0.; names.len()];
        names[basis] = "body_000";
        build[basis] = 1.;
        rise[basis] = 0.4;
        let controls = axes(&names, 170., rise, build).unwrap();
        for (i, c) in controls.iter().enumerate() {
            for (j, other) in controls.iter().enumerate() {
                assert!((dot(&c.measure, &other.step) - f64::from(i == j)).abs() < 1e-8);
            }
        }
        weights[left] = 0.1;
        weights[right] = -0.1;
        weights[names.len()] = 0.5;
        let original = weights.clone();
        let mut working: Vec<_> = weights[..names.len()].iter().map(|&v| v as f64).collect();
        for (c, target) in controls.iter().zip([180., 3., 10., 1000., 5., 20.]) {
            c.set(target, &mut working, &mut weights, channels);
        }
        assert!((controls[0].value(&working) - 180.).abs() < 1e-6);
        assert_eq!(weights[left], *channels[left].range.end());
        assert!((weights[left] - weights[right] - 0.2).abs() < 1e-6);
        assert_eq!(weights[names.len()], 0.5);
        for c in controls.iter().rev() {
            c.set(c.neutral, &mut working, &mut weights, channels);
        }
        assert_eq!(weights, original);
    }
}
