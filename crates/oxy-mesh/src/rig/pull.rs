//! A short inverse-kinematics pull that stores its result as ordinary pose angles.

use super::{MAX_ANGLE, Rig};
use glam::{EulerRot, Mat4, Quat, Vec3};

impl Rig {
    /// Pull a non-root joint toward a world-space target. Keep the chain
    /// anchored and rotate only its nearest two usable parent joints.
    pub fn pull_joint(&self, joint: usize, target: Vec3, bend_hint: Vec3) -> Option<Self> {
        let parent = self.skeleton.bones.get(joint)?.parent?;
        let world_to_rig = self.world_from_pose().inverse();
        let target = world_to_rig.transform_point3(target);
        let hint = world_to_rig.transform_vector3(bend_hint);
        if !target.is_finite() || !hint.is_finite() {
            return None;
        }

        let frames = self.posed_frames();
        let end = point(&frames, joint);
        let pivot = point(&frames, parent);
        let outer = self.skeleton.bones[parent].parent.filter(|&index| {
            // A branch is an anchor for the two-link solve. For example,
            // pulling an elbow should not also turn the other shoulder.
            self.skeleton.bones.iter().filter(|bone| bone.parent == Some(index)).count() == 1
        });
        let mut next = self.clone();
        let Some(outer) = outer else {
            next.aim_joint(parent, end, target, frames[parent]);
            return Some(next);
        };
        let start = point(&frames, outer);
        let upper = pivot.distance(start);
        let lower = end.distance(pivot);
        if upper <= f32::EPSILON || lower <= f32::EPSILON {
            // Coincident joints have no useful bend plane.
            let usable = if lower > upper { parent } else { outer };
            next.aim_joint(usable, end, target, frames[usable]);
            return Some(next);
        }

        let (middle_goal, end_goal) = two_link_goals(start, pivot, end, target, hint, upper, lower);
        next.aim_joint(outer, pivot, middle_goal, frames[outer]);
        let frames = next.posed_frames();
        next.aim_joint(parent, point(&frames, joint), end_goal, frames[parent]);

        // The analytic solution assumes free rotations. Refine a few times
        // after applying the existing Euler limits and retain the best pose.
        let mut best = self.clone();
        let mut error = end.distance_squared(end_goal);
        let tolerance = ((upper + lower) * 1e-4).powi(2);
        for iteration in 0..=4 {
            let frames = next.posed_frames();
            let p = point(&frames, joint);
            let distance = p.distance_squared(end_goal);
            if distance < error {
                error = distance;
                best.pose.joint_angles.clone_from(&next.pose.joint_angles);
            }
            if error <= tolerance || iteration == 4 {
                break;
            }
            next.aim_joint(parent, p, end_goal, frames[parent]);
            let frames = next.posed_frames();
            next.aim_joint(outer, point(&frames, joint), end_goal, frames[outer]);
        }
        Some(best)
    }

    fn aim_joint(&mut self, joint: usize, from: Vec3, to: Vec3, frame: Mat4) {
        let origin = frame.w_axis.truncate();
        let local = frame.inverse();
        let Some(a) = local.transform_vector3(from - origin).try_normalize() else { return };
        let Some(b) = local.transform_vector3(to - origin).try_normalize() else { return };
        let delta = Quat::from_rotation_arc(a, b);
        if delta == Quat::IDENTITY {
            return;
        }
        let [x, y, z] = self.pose.joint_angles[joint].to_array().map(f32::to_radians);
        let offset = (Quat::from_euler(EulerRot::XYZ, x, y, z) * delta).normalize();
        let (x, y, z) = offset.to_euler(EulerRot::XYZ);
        let angles = Vec3::new(x.to_degrees(), y.to_degrees(), z.to_degrees());
        if angles.is_finite() {
            self.pose.joint_angles[joint] = angles.clamp(Vec3::splat(-MAX_ANGLE), Vec3::splat(MAX_ANGLE));
        }
    }
}

fn point(frames: &[Mat4], joint: usize) -> Vec3 {
    frames[joint].w_axis.truncate()
}

/// Reachable endpoint and elbow of a two-link chain, keeping the existing
/// bend side. A straight chain uses a direction supplied by the viewport.
fn two_link_goals(
    start: Vec3,
    middle: Vec3,
    end: Vec3,
    target: Vec3,
    hint: Vec3,
    upper: f32,
    lower: f32,
) -> (Vec3, Vec3) {
    let old_axis = (end - start).normalize_or((middle - start).normalize());
    let offset = target - start;
    let axis = offset.normalize_or(old_axis);
    let distance = offset.length().clamp((upper - lower).abs(), upper + lower);
    let along = if distance > f32::EPSILON {
        ((upper * upper - lower * lower + distance * distance) / (2.0 * distance)).clamp(-upper, upper)
    } else {
        0.0
    };
    let height = (upper * upper - along * along).max(0.0).sqrt();
    let old_bend = (middle - start).reject_from_normalized(old_axis);
    let bend = if old_bend.length_squared() > (upper * 1e-4).powi(2) {
        Quat::from_rotation_arc(old_axis, axis) * old_bend.normalize()
    } else {
        hint.reject_from_normalized(axis).normalize_or(axis.any_orthonormal_vector())
    };
    (start + axis * along + bend * height, start + axis * distance)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{armature::Armature, primitives};

    fn chain() -> Armature {
        let mut a = Armature::new(Vec3::ZERO, 0.2, None);
        let middle = a.add_child(0, Vec3::X, 0.2);
        a.add_child(middle, Vec3::X * 2.0, 0.2);
        a
    }

    fn rig(guide: &Armature) -> Rig {
        Rig::from_armature(guide, &primitives::icosphere(0, 1.0)).unwrap()
    }

    #[test]
    fn pulling_straight_links_inward_bends_them_and_clamps_extension() {
        let initial = rig(&chain());
        let target = Vec3::X * 1.5;
        let pulled = initial.pull_joint(2, target, Vec3::Y).unwrap();
        let joints = pulled.joints();
        assert!(joints[2].0.abs_diff_eq(target, 2e-4), "{joints:?}");
        assert!(joints[1].0.y > 0.5);
        assert_eq!(joints[0].0, Vec3::ZERO);
        assert!((joints[0].0.distance(joints[1].0) - 1.0).abs() < 1e-5);
        assert!((joints[1].0.distance(joints[2].0) - 1.0).abs() < 1e-5);
        assert_eq!(pulled.angles()[2], Vec3::ZERO);
        let far = initial.pull_joint(2, Vec3::new(3.0, 4.0, 0.0), Vec3::Y).unwrap();
        assert!(far.joints()[2].0.abs_diff_eq(Vec3::new(1.2, 1.6, 0.0), 2e-4));
        assert!(initial.pull_joint(0, target, Vec3::Y).is_none());
    }

    #[test]
    fn a_pull_leaves_other_limbs_and_shared_ancestors_in_place() {
        let mut guide = chain();
        guide.add_child(0, Vec3::NEG_X, 0.2);
        let initial = rig(&guide);
        let joints = initial.joints();
        let end = joints.iter().position(|&(p, _)| p == Vec3::X * 2.0).unwrap();
        let sibling = joints.iter().position(|&(p, _)| p == Vec3::NEG_X).unwrap();
        let target = Vec3::new(1.0, 1.0, 0.0);
        let pulled = initial.pull_joint(end, target, Vec3::Y).unwrap();
        assert_eq!(pulled.angles()[0], Vec3::ZERO);
        assert_eq!(pulled.joints()[sibling], joints[sibling]);
        assert!(pulled.joints()[end].0.abs_diff_eq(target, 2e-4));
    }

    #[test]
    fn a_world_space_drag_uses_the_armatures_local_link_lengths() {
        let mut initial = rig(&chain());
        assert!(initial.set_angles(vec![Vec3::Z * 15.0, Vec3::Z * 30.0, Vec3::ZERO]));
        let placement = Mat4::from_scale_rotation_translation(
            Vec3::new(2.0, 0.5, 1.25),
            Quat::from_rotation_y(0.23),
            Vec3::new(2.0, 1.0, -1.0),
        );
        assert!(initial.transform(placement));
        let target = placement.transform_point3(Vec3::new(1.2, 0.8, 0.0));
        let pulled = initial.pull_joint(2, target, Vec3::Y).unwrap();
        assert!(pulled.joints()[2].0.abs_diff_eq(target, 3e-4));
        assert!(pulled.joints()[0].0.abs_diff_eq(placement.w_axis.truncate(), 1e-6));
    }
}
