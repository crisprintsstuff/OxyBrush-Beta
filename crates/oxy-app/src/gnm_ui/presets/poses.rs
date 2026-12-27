//! A pose preset owns only the local rotations in its named region.
use super::{Entry, Picker};
use crate::gnm_ui::viewport::head_limit;
use glam::{Quat, Vec3};
use oxy_doc::gnm::{BodyPose, HeadPose};
use oxy_io::gnm::Shape;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Region {
    Full,
    Head,
    Gaze,
    Upper,
    Lower,
    Hands,
    LeftHand,
    RightHand,
}

impl Region {
    fn choices(body: bool) -> &'static [Self] {
        use Region::*;
        if body { &[Full, Upper, Lower, Hands, LeftHand, RightHand, Head, Gaze] } else { &[Full, Head, Gaze] }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Full => "Full pose",
            Self::Upper => "Upper body",
            Self::Lower => "Lower body",
            Self::Hands => "Hands",
            Self::LeftHand => "Left hand",
            Self::RightHand => "Right hand",
            Self::Head => "Head & neck",
            Self::Gaze => "Gaze",
        }
    }

    fn includes(self, name: &str) -> bool {
        let bone = name.strip_prefix("left_").or_else(|| name.strip_prefix("right_")).unwrap_or(name);
        match self {
            Self::Full => true,
            Self::Upper => bone.starts_with("spine_") || matches!(bone, "shoulder" | "arm" | "elbow"),
            Self::Lower => matches!(bone, "hips" | "leg" | "knee" | "foot" | "toe_base"),
            Self::Hands | Self::LeftHand | Self::RightHand => {
                (bone == "hand" || bone.starts_with("hand_"))
                    && (self != Self::LeftHand || name.starts_with("left_"))
                    && (self != Self::RightHand || name.starts_with("right_"))
            }
            Self::Head => matches!(bone, "neck" | "head"),
            Self::Gaze => bone == "eye",
        }
    }

    fn joints(self, shape: &Shape) -> Vec<usize> {
        if let Some(rig) = shape.body_rig() {
            rig.joint_names().iter().enumerate().filter_map(|(i, name)| self.includes(name).then_some(i)).collect()
        } else {
            match self {
                Self::Full => vec![0, 1, 2, 3],
                Self::Head => vec![0, 1],
                Self::Gaze => vec![2, 3],
                _ => vec![],
            }
        }
    }

    fn stores_link(self, shape: &Shape) -> bool {
        shape.supports_head_pose() && matches!(self, Self::Full | Self::Gaze)
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedPose {
    region: Region,
    rotations: Vec<[f32; 3]>,
    linked: Option<bool>,
}

impl SavedPose {
    fn capture(region: Region, shape: &Shape, angles: &[Vec3], linked: bool) -> Self {
        let rotations = region.joints(shape).into_iter().map(|i| angles[i].to_array()).collect();
        Self { region, rotations, linked: region.stores_link(shape).then_some(linked) }
    }
}

impl Entry for SavedPose {
    type Context = Shape;

    fn label(&self, name: &str) -> String {
        format!("{} · {name}", self.region.label())
    }

    fn valid(&self, shape: &Shape) -> bool {
        let indices = self.region.joints(shape);
        if indices.is_empty()
            || indices.len() != self.rotations.len()
            || self.linked.is_some() != self.region.stores_link(shape)
        {
            return false;
        }
        if self.linked == Some(true)
            && self.rotations[self.rotations.len() - 2] != self.rotations[self.rotations.len() - 1]
        {
            return false;
        }
        indices.into_iter().zip(&self.rotations).all(|(i, &a)| {
            let v = Vec3::from_array(a);
            v.is_finite()
                && if shape.body_rig().is_some() {
                    v.length() <= 180.001
                } else {
                    v.abs().max_element() <= head_limit(i)
                }
        })
    }
}

struct PoseBlend {
    from: Vec<Vec3>,
    to: Vec<Vec3>,
    // Only Head presets that include eyes can change the gaze link.
    links: Option<(bool, bool)>,
    amount: f32,
}

impl PoseBlend {
    fn new(angles: &[Vec3]) -> Self {
        Self { from: angles.to_vec(), to: angles.to_vec(), links: None, amount: 100. }
    }

    fn load(shape: &Shape, angles: &[Vec3], linked: bool, preset: SavedPose) -> Self {
        let mut blend = Self::new(angles);
        for (i, rotation) in preset.region.joints(shape).into_iter().zip(preset.rotations) {
            blend.to[i] = Vec3::from_array(rotation);
        }
        blend.links = preset.linked.map(|target| (linked, target));
        blend
    }

    fn mirror(shape: &Shape, region: Region, angles: &[Vec3], linked: bool, from_left: bool) -> Self {
        let mut blend = Self::new(angles);
        if let Some(rig) = shape.body_rig() {
            let source = if from_left { "left_" } else { "right_" };
            for i in region.joints(shape) {
                if rig.joint_names()[i].starts_with(source)
                    && let Some((other, rotation)) = rig.mirrored(i, angles[i])
                {
                    blend.to[other] = rotation;
                }
            }
        } else if matches!(region, Region::Full | Region::Gaze) {
            let (i, other) = if from_left { (2, 3) } else { (3, 2) };
            blend.to[other] = angles[i] * Vec3::new(1., -1., -1.);
            blend.links = Some((linked, linked && blend.to[2] == blend.to[3]));
        }
        blend
    }

    fn apply(&self, angles: &mut [Vec3], linked: &mut bool, body: bool) {
        let t = self.amount / 100.;
        for ((value, &a), &b) in angles.iter_mut().zip(&self.from).zip(&self.to) {
            *value = if t == 0. || a == b {
                a
            } else if t == 1. {
                b
            } else if body {
                // Body uses rotation vectors. Interpolating their components would
                // take a joint from +170 to -170 through the neutral position.
                let rad = std::f32::consts::PI / 180.;
                let q = Quat::from_scaled_axis(a * rad).slerp(Quat::from_scaled_axis(b * rad), t).normalize();
                let shortest = if q.w < 0. { -q } else { q };
                (shortest.to_scaled_axis() / rad).clamp_length_max(180.)
            } else {
                // Head uses individually limited pitch, yaw and roll sliders.
                a.lerp(b, t).clamp(a.min(b), a.max(b))
            };
        }
        if let Some((start, end)) = self.links {
            *linked = if t == 0. {
                start
            } else if t == 1. {
                end
            } else {
                start && end
            };
        }
    }
}

pub(in crate::gnm_ui) struct PosePanel {
    picker: Picker<SavedPose>,
    region: Region,
    blend: Option<PoseBlend>,
}

impl PosePanel {
    pub(in crate::gnm_ui) fn new(root: Option<&Path>, archive: [u8; 32], shape: &Shape) -> Self {
        Self { picker: Picker::new(root, archive, "pose", shape), region: Region::Full, blend: None }
    }

    pub(in crate::gnm_ui) fn end_blend(&mut self) {
        self.blend = None;
    }

    pub(in crate::gnm_ui) fn show(
        &mut self,
        ui: &mut egui::Ui,
        shape: &Shape,
        head: &mut HeadPose,
        body: &mut BodyPose,
    ) {
        let is_body = shape.body_rig().is_some();
        let angles: &mut [Vec3] = if is_body { &mut body.degrees } else { &mut head.degrees };
        ui.horizontal(|ui| {
            ui.label("Region")
                .on_hover_text("Choose which joints to save or mirror. Load uses the region shown in the preset name.");
            egui::ComboBox::from_id_salt("pose_region").selected_text(self.region.label()).show_ui(ui, |ui| {
                for &region in Region::choices(is_body) {
                    if ui.selectable_value(&mut self.region, region, region.label()).changed() {
                        self.blend = None;
                    }
                }
            });
        });
        let saved = self.picker.show(
            ui,
            shape,
            || SavedPose::capture(self.region, shape, angles, head.linked),
            "Save rotations in the chosen region, including neutral joints",
        );
        let mut next = saved.map(|preset| {
            self.region = preset.region;
            PoseBlend::load(shape, angles, head.linked, preset)
        });
        if self.region != Region::Head {
            ui.horizontal(|ui| {
                ui.label("Mirror");
                for (left, label) in [(true, "Left to right"), (false, "Right to left")] {
                    let enabled = !matches!((self.region, left), (Region::RightHand, true) | (Region::LeftHand, false));
                    if ui
                        .add_enabled(enabled, egui::Button::new(label))
                        .on_hover_text("Copy the current rotations to the opposite side in this region")
                        .clicked()
                    {
                        next = Some(PoseBlend::mirror(shape, self.region, angles, head.linked, left));
                    }
                }
            });
        }
        if let Some(blend) = next {
            blend.apply(angles, &mut head.linked, is_body);
            self.blend = Some(blend);
        }
        if let Some(blend) = &mut self.blend {
            ui.spacing_mut().slider_width = 125.;
            if ui.add(egui::Slider::new(&mut blend.amount, 0.0..=100.).text("Blend").suffix("%")).changed() {
                blend.apply(angles, &mut head.linked, is_body);
            }
        }
    }
}

#[cfg(test)]
impl PosePanel {
    pub(in crate::gnm_ui) fn test_blend_body(&mut self, body: &mut BodyPose, amount: f32) {
        let blend = self.blend.as_mut().unwrap();
        blend.amount = amount;
        let mut linked = true;
        blend.apply(&mut body.degrees, &mut linked, true);
    }

    pub(in crate::gnm_ui) fn test_name(&mut self, name: &str) {
        self.picker.name = name.into();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rig(body: bool) -> Shape {
        let name = if body { "gnm_body_card.npz" } else { "gnm_card.npz" };
        Shape::read(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../oxy-io/tests/data").join(name)).unwrap()
    }

    #[test]
    fn gnm_regions_cover_body_once_and_recall_only_their_joints() {
        let shape = rig(true);
        let mut counts = [0; 64];
        let source = std::array::from_fn::<_, 64, _>(|i| Vec3::X * i as f32);
        for region in [Region::Upper, Region::Lower, Region::Head, Region::Hands, Region::Gaze] {
            for i in region.joints(&shape) {
                counts[i] += 1;
            }
        }
        assert_eq!(counts, [1; 64]);
        for &region in Region::choices(true) {
            let mut angles = [Vec3::Y; 64];
            let mut linked = true;
            let saved = SavedPose::capture(region, &shape, &source, true);
            assert!(saved.valid(&shape));
            let mut blend = PoseBlend::load(&shape, &angles, true, saved);
            for amount in [25., 100., 0., 65., 100.] {
                blend.amount = amount;
                blend.apply(&mut angles, &mut linked, true);
                for (i, v) in angles.iter().enumerate() {
                    if !region.joints(&shape).contains(&i) || amount == 0. {
                        assert_eq!(*v, Vec3::Y);
                    } else if amount == 100. {
                        assert_eq!(*v, source[i]);
                    }
                }
            }
        }
        assert_eq!(Region::LeftHand.joints(&shape).len(), 21);
        assert_eq!(Region::RightHand.joints(&shape).len(), 21);
    }

    #[test]
    fn gnm_mirror_uses_bone_frames_in_both_directions_and_takes_short_arc() {
        let shape = rig(true);
        let mut angles = [Vec3::ZERO; 64];
        angles[0] = Vec3::X;
        angles[1] = Vec3::X * 30.;
        angles[3] = Vec3::Z;
        angles[6] = Vec3::Y;
        let mut linked = true;
        let forward = PoseBlend::mirror(&shape, Region::Upper, &angles, linked, true);
        forward.apply(&mut angles, &mut linked, true);
        assert_eq!(angles[4], -Vec3::Y * 30.);
        assert_eq!(angles[6], Vec3::Y);
        assert_eq!(angles[0], Vec3::X);
        angles[1] = Vec3::ZERO;
        let reverse = PoseBlend::mirror(&shape, Region::Upper, &angles, linked, false);
        reverse.apply(&mut angles, &mut linked, true);
        assert_eq!(angles[1], Vec3::X * 30.);
        assert_eq!(angles[3], Vec3::Z);
        let mut blend = PoseBlend::new(&[Vec3::X * 170.]);
        blend.to[0] = Vec3::X * -170.;
        blend.amount = 50.;
        blend.apply(&mut angles[..1], &mut linked, true);
        assert!((angles[0].x.abs() - 180.).abs() < 0.001);
    }

    #[test]
    fn gnm_gaze_mirror_and_partial_recall_keep_head_and_restore_link_exactly() {
        let shape = rig(false);
        let mut angles = [Vec3::X, Vec3::Y, Vec3::new(4., 12., 3.), Vec3::new(4., 12., 3.)];
        let mut linked = true;
        let original = angles;
        let gaze = SavedPose::capture(Region::Gaze, &shape, &angles, linked);
        let mut mirror = PoseBlend::mirror(&shape, Region::Full, &angles, linked, true);
        mirror.apply(&mut angles, &mut linked, false);
        assert!(!linked);
        assert_eq!(angles[3], Vec3::new(4., -12., -3.));
        mirror.amount = 0.;
        mirror.apply(&mut angles, &mut linked, false);
        assert!(linked);
        assert_eq!(angles, original);
        let mut reverse = PoseBlend::mirror(&shape, Region::Gaze, &angles, linked, false);
        reverse.amount = 50.;
        reverse.apply(&mut angles, &mut linked, false);
        assert_eq!(angles[2], Vec3::X * 4.);
        assert!(!linked);
        angles[1] = Vec3::Z;
        PoseBlend::load(&shape, &angles, linked, gaze).apply(&mut angles, &mut linked, false);
        assert!(linked);
        assert_eq!(angles[1], Vec3::Z);
        assert_eq!(angles[2..], original[2..]);
    }

    #[test]
    fn gnm_pose_presets_reject_malformed_and_incompatible_rotations() {
        let head = rig(false);
        let mut saved = SavedPose::capture(Region::Gaze, &head, &[Vec3::ZERO; 4], true);
        assert!(saved.valid(&head));
        saved.rotations[0][0] = 1.;
        assert!(!saved.valid(&head));
        saved.linked = Some(false);
        assert!(saved.valid(&head));
        saved.rotations[0][0] = 46.;
        assert!(!saved.valid(&head));
        saved.rotations.pop();
        assert!(!saved.valid(&head));
        let body = rig(true);
        let mut saved = SavedPose::capture(Region::Hands, &body, &[Vec3::ZERO; 64], true);
        assert!(!saved.valid(&head));
        saved.rotations[0] = [130., 130., 0.];
        assert!(!saved.valid(&body));
        saved.rotations[0] = [f32::NAN, 0., 0.];
        assert!(!saved.valid(&body));
    }
}
