//! A weighted skeleton bound to the vertex order of a sculptable mesh.

use crate::{Mesh, armature::Armature, multires::Multires};
use glam::{EulerRot, Mat4, Quat, Vec3, Vec4};
use std::sync::Arc;

pub const MAX_BYTES: usize = 8 << 20;
pub const MAX_VERTICES: usize = 100_000;
pub const MAX_BONES: usize = 256;
pub const MAX_ANGLE: f32 = 120.0;

#[derive(Debug, Clone, PartialEq)]
struct Bone {
    name: String,
    parent: Option<usize>,
    bind: Mat4,
    base: Quat,
}

type Weights = Vec<Vec<(u16, f32)>>;

#[derive(Debug, Clone, PartialEq)]
struct Skeleton {
    bones: Arc<[Bone]>,
    weights: Weights,
}

/// An immutable bind skeleton plus the current local offsets and placement.
#[derive(Debug, Clone, PartialEq)]
pub struct Rig {
    skeleton: Arc<Skeleton>,
    angles: Vec<Vec3>,
    world_from_bind: Mat4,
    topology: u64,
    /// Base triangulation signature for a subdivision rig, in level order.
    level_base: Option<u64>,
}

impl Rig {
    /// Bind the current surface to the joints of an OxySpheres armature.
    /// The mesh positions and the generated weights already use chunk order.
    pub fn from_armature(armature: &Armature, mesh: &Mesh) -> Option<Self> {
        let mut rig = Self::bind_points(armature, &mesh.positions)?;
        rig.topology = mesh.topology_version();
        Some(rig)
    }

    /// Store weights in base-level order so subdivision navigation changes
    /// which skin is shown without changing the rig.
    pub fn from_level_armature(armature: &Armature, stack: &Multires) -> Option<Self> {
        let mut rig = Self::bind_points(armature, stack.base_positions())?;
        rig.level_base = Some(stack.rig_base_signature());
        Some(rig)
    }

    fn bind_points(armature: &Armature, positions: &[Vec3]) -> Option<Self> {
        let count = armature.len();
        if !(2..=MAX_BONES).contains(&count) || !(1..=MAX_VERTICES).contains(&positions.len()) || !armature.is_valid() {
            return None;
        }
        // Inserting a sphere into an existing link can give a child a
        // higher-indexed parent. The rig format expects parent-first order.
        let order = armature.branch(0);
        let mut indices = vec![0; count];
        for (index, &sphere) in order.iter().enumerate() {
            indices[sphere] = index;
        }
        let bones: Arc<[Bone]> = order
            .iter()
            .map(|&index| {
                let sphere = armature.spheres[index];
                Bone {
                    name: if index == 0 { "Root".into() } else { format!("Joint {index}") },
                    parent: sphere.parent.map(|parent| indices[parent as usize]),
                    bind: Mat4::from_translation(sphere.center),
                    base: Quat::IDENTITY,
                }
            })
            .collect();
        let joints: Vec<_> = order
            .iter()
            .map(|&index| {
                let sphere = armature.spheres[index];
                (sphere.center.as_dvec3(), f64::from(sphere.radius).powi(2).recip())
            })
            .collect();
        let weights = Self::weights_near_joints(&bones, &joints, positions)?;
        Some(Self {
            skeleton: Arc::new(Skeleton { bones, weights }),
            angles: vec![Vec3::ZERO; count],
            world_from_bind: Mat4::IDENTITY,
            topology: 0,
            level_base: None,
        })
    }

    fn weights_near_joints(bones: &[Bone], joints: &[(glam::DVec3, f64)], positions: &[Vec3]) -> Option<Weights> {
        // Blend around the dominant joint within its local chain. Inverse
        // distance alone mixes unrelated limbs whenever they pass nearby.
        let neighborhoods: Vec<Vec<usize>> = bones
            .iter()
            .enumerate()
            .map(|(joint, bone)| {
                std::iter::once(joint)
                    .chain(bone.parent)
                    .chain(bones.iter().enumerate().filter_map(|(i, b)| (b.parent == Some(joint)).then_some(i)))
                    .collect()
            })
            .collect();
        positions
            .iter()
            .map(|point| {
                if !point.is_finite() {
                    return None;
                }
                let point = point.as_dvec3();
                let distance = |i: usize| {
                    let (center, radius) = joints[i];
                    point.distance_squared(center) * radius
                };
                let nearest = (0..joints.len()).min_by(|&a, &b| distance(a).total_cmp(&distance(b)))?;
                let radius = distance(nearest) + 0.01;
                let mut nearby: Vec<_> = neighborhoods[nearest].iter().map(|&i| (i, distance(i))).collect();
                nearby.sort_unstable_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
                nearby.truncate(4);
                let raw = nearby.iter().map(|&(_, d)| (radius / (d + 0.01)).powi(2));
                let sum: f64 = raw.clone().sum();
                Some(
                    nearby
                        .iter()
                        .zip(raw)
                        .filter_map(|(&(i, _), w)| {
                            let weight = (w / sum) as f32;
                            (weight > 0.0).then_some((i as u16, weight))
                        })
                        .collect(),
                )
            })
            .collect()
    }

    /// Weight a replacement sculpt in its current pose using the existing
    /// joints. The pose and rest skeleton stay fixed when rebinding.
    pub fn rebind(&self, mesh: &Mesh, stack: Option<&Multires>) -> Option<Self> {
        let positions = stack.map_or(mesh.positions.as_slice(), Multires::base_positions);
        if !(1..=MAX_VERTICES).contains(&positions.len()) {
            return None;
        }
        let world = self.joints();
        let mut lengths = vec![f64::INFINITY; world.len()];
        for (joint, &(point, parent)) in world.iter().enumerate() {
            if let Some(parent) = parent {
                let length = point.as_dvec3().distance(world[parent].0.as_dvec3());
                if length > 1e-7 {
                    lengths[joint] = lengths[joint].min(length);
                    lengths[parent] = lengths[parent].min(length);
                }
            }
        }
        let fallback = mesh.bounds().extent().max_element().max(1e-4) as f64;
        let joints: Vec<_> = world
            .iter()
            .zip(lengths)
            .map(|(&(point, _), length)| {
                let radius = if length.is_finite() { length } else { fallback };
                (point.as_dvec3(), radius.powi(2).recip())
            })
            .collect();
        let mut next = self.clone();
        next.skeleton = Arc::new(Skeleton {
            bones: Arc::clone(&self.skeleton.bones),
            weights: Self::weights_near_joints(&self.skeleton.bones, &joints, positions)?,
        });
        next.topology = mesh.topology_version();
        next.level_base = stack.map(Multires::rig_base_signature);
        Some(next)
    }

    /// Weights of the selected joint in the active mesh's order.
    pub fn joint_weights(&self, joint: usize, mesh: &Mesh, stack: Option<&Multires>) -> Option<Vec<f32>> {
        if joint >= self.skeleton.bones.len() || !self.fits_surface(mesh, stack) || self.is_unweighted() {
            return None;
        }
        let weight =
            |rows: &Vec<(u16, f32)>| rows.iter().find(|&&(i, _)| usize::from(i) == joint).map_or(0.0, |&(_, w)| w);
        if let Some(stack) = stack {
            let base = self.skeleton.weights.iter().map(|rows| Vec3::X * weight(rows)).collect();
            let projected = stack.transfer_color_deltas(0, stack.active(), base)?;
            return Some(stack.level_indices(mesh).iter().map(|&v| projected[v as usize].x).collect());
        }
        Some(self.skeleton.weights.iter().map(weight).collect())
    }

    /// Copy the skeleton and pose as a scene armature without skin weights.
    pub fn unweighted(&self) -> Self {
        Self {
            skeleton: Arc::new(Skeleton { bones: self.skeleton.bones.clone(), weights: Vec::new() }),
            angles: self.angles.clone(),
            world_from_bind: self.world_from_bind,
            topology: 0,
            level_base: None,
        }
    }

    pub fn is_unweighted(&self) -> bool {
        self.skeleton.weights.is_empty()
    }

    pub fn decode_armature(data: &[u8]) -> Option<Self> {
        Self::decode_payload(data, 0)
    }

    /// Decode a subdivision rig, using the stored base topology signature.
    pub fn decode_levels(data: &[u8], stack: &Multires) -> Option<Self> {
        let (header, payload) = data.split_first_chunk()?;
        let signature = u64::from_le_bytes(*header);
        if signature != stack.rig_base_signature() {
            return None;
        }
        let mut rig = Self::decode(payload, stack.base_positions().len())?;
        rig.level_base = Some(signature);
        Some(rig)
    }

    pub fn encode_levels(&self, stack: &Multires) -> Option<Vec<u8>> {
        let signature = self.level_base.filter(|&hash| hash == stack.rig_base_signature())?;
        let mut data = signature.to_le_bytes().to_vec();
        data.extend(self.encode());
        Some(data)
    }

    /// Decode the payload shared by add_piece_rig and RIGG, with column-major
    /// matrices and weights in the source vertex order.
    pub fn decode(data: &[u8], vertices: usize) -> Option<Self> {
        (1..=MAX_VERTICES).contains(&vertices).then(|| Self::decode_payload(data, vertices))?
    }

    fn decode_payload(mut data: &[u8], vertices: usize) -> Option<Self> {
        if data.len() > MAX_BYTES || take::<1>(&mut data)? != [1] {
            return None;
        }
        let world_from_bind = Mat4::from_cols_array(&floats(&mut data)?);
        let count = usize::from(u16::from_le_bytes(take(&mut data)?));
        if !(1..=MAX_BONES).contains(&count) || !affine(world_from_bind) {
            return None;
        }
        let mut bones = Vec::with_capacity(count);
        let mut angles = Vec::with_capacity(count);
        for i in 0..count {
            let [len] = take::<1>(&mut data)?;
            let (name, rest) = data.split_at_checked(usize::from(len))?;
            let name = std::str::from_utf8(name).ok()?;
            data = rest;
            let parent = u16::from_le_bytes(take(&mut data)?);
            let parent = (parent != u16::MAX).then_some(usize::from(parent));
            let bind = Mat4::from_cols_array(&floats(&mut data)?);
            let base = Quat::from_array(floats(&mut data)?);
            let offset = Vec3::from_array(floats(&mut data)?);
            if name.trim().is_empty()
                || parent.is_some_and(|p| p >= i)
                || !affine(bind)
                || !base.is_normalized()
                || !valid_angles(offset)
            {
                return None;
            }
            bones.push(Bone { name: name.to_owned(), parent, bind, base });
            angles.push(offset);
        }
        let weights =
            if vertices == 0 && data.is_empty() { Vec::new() } else { read_weights(data, vertices, bones.len())? };
        Some(Self {
            skeleton: Arc::new(Skeleton { bones: bones.into(), weights }),
            angles,
            world_from_bind,
            topology: 0,
            level_base: None,
        })
    }

    /// Bind another mesh to the same bones and starting pose.
    pub fn follower(&self, weights: &[u8], vertices: usize) -> Option<Self> {
        let bone_bytes: usize = self.skeleton.bones.iter().map(|bone| 95 + bone.name.len()).sum();
        if 67 + bone_bytes + weights.len() > MAX_BYTES {
            return None;
        }
        let weights = read_weights(weights, vertices, self.skeleton.bones.len())?;
        Some(Self {
            skeleton: Arc::new(Skeleton { bones: self.skeleton.bones.clone(), weights }),
            angles: self.angles.clone(),
            world_from_bind: self.world_from_bind,
            topology: 0,
            level_base: None,
        })
    }

    pub fn shares_skeleton(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.skeleton.bones, &other.skeleton.bones) || self.skeleton.bones == other.skeleton.bones
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![1];
        extend_floats(&mut out, self.world_from_bind.to_cols_array());
        out.extend((self.skeleton.bones.len() as u16).to_le_bytes());
        for (bone, angles) in self.skeleton.bones.iter().zip(&self.angles) {
            out.push(bone.name.len() as u8);
            out.extend(bone.name.as_bytes());
            out.extend(bone.parent.map_or(u16::MAX, |p| p as u16).to_le_bytes());
            extend_floats(&mut out, bone.bind.to_cols_array());
            extend_floats(&mut out, bone.base.to_array());
            extend_floats(&mut out, angles.to_array());
        }
        for influences in &self.skeleton.weights {
            out.push(influences.len() as u8);
            for (bone, weight) in influences {
                out.extend(bone.to_le_bytes());
                out.extend(weight.to_le_bytes());
            }
        }
        out
    }

    /// Match the mesh's chunk-local numbering after import or reopening.
    pub fn bind(mut self, mesh: &Mesh) -> Option<Self> {
        if self.level_base.is_some() {
            return None;
        }
        let skeleton = Arc::make_mut(&mut self.skeleton);
        skeleton.weights =
            mesh.source_vertices().iter().map(|&v| skeleton.weights.get(v as usize).cloned()).collect::<Option<_>>()?;
        self.topology = mesh.topology_version();
        Some(self)
    }

    pub fn fits(&self, mesh: &Mesh) -> bool {
        self.level_base.is_none()
            && self.topology == mesh.topology_version()
            && self.skeleton.weights.len() == mesh.vertex_count()
    }

    pub fn fits_surface(&self, mesh: &Mesh, stack: Option<&Multires>) -> bool {
        match stack {
            Some(stack) => {
                stack.is_bound_to(mesh)
                    && self.level_base == Some(stack.rig_base_signature())
                    && self.skeleton.weights.len() == stack.base_positions().len()
            }
            None => self.fits(mesh),
        }
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.skeleton.bones.iter().map(|bone| bone.name.as_str())
    }

    pub fn angles(&self) -> &[Vec3] {
        &self.angles
    }

    pub fn set_angles(&mut self, angles: Vec<Vec3>) -> bool {
        if angles.len() != self.angles.len() || angles.iter().any(|&angle| !valid_angles(angle)) {
            return false;
        }
        self.angles = angles;
        true
    }

    pub fn transform(&mut self, transform: Mat4) -> bool {
        let placed = transform * self.world_from_bind;
        if !affine(placed) {
            return false;
        }
        self.world_from_bind = placed;
        true
    }

    /// Transfer the current surface, including sculpt edits, from the old
    /// weighted affine frames into the new ones. Undo stores the exact
    /// positions. A singular blend is rejected before changing the mesh.
    pub fn reposed(&self, next: &Self, positions: &[Vec3]) -> Option<Vec<Vec3>> {
        let transforms = self.pose_transforms(next)?;
        if positions.len() != transforms.len() {
            return None;
        }
        positions
            .iter()
            .zip(transforms)
            .map(|(&point, frame)| {
                let moved = frame.transform_point3(point);
                moved.is_finite().then_some(moved)
            })
            .collect()
    }

    /// Per-vertex affine maps between poses. Apply the linear part to a
    /// stored sculpt displacement so edits follow the same skin as points.
    pub fn pose_transforms(&self, next: &Self) -> Option<Vec<Mat4>> {
        if !Arc::ptr_eq(&self.skeleton, &next.skeleton) {
            return None;
        }
        self.between_frames(next, &self.skin_frames(), &next.skin_frames())
    }

    pub fn level_pose_transforms(&self, next: &Self, stack: &Multires) -> Option<Vec<Vec<Mat4>>> {
        if self.level_base != Some(stack.rig_base_signature()) || !Arc::ptr_eq(&self.skeleton, &next.skeleton) {
            return None;
        }
        let mut old = self.skin_frames();
        let mut new = next.skin_frames();
        let mut transforms = Vec::with_capacity(stack.level_count());
        for level in 0..stack.level_count() {
            if level > 0 {
                old = stack.refine_skin_frames(level, &old)?;
                new = stack.refine_skin_frames(level, &new)?;
            }
            transforms.push(self.between_frames(next, &old, &new)?);
        }
        Some(transforms)
    }

    fn skin_frames(&self) -> Vec<Mat4> {
        let matrices = self.skin_matrices();
        self.skeleton
            .weights
            .iter()
            .map(|influences| {
                let mut blend = if influences.is_empty() {
                    Mat4::IDENTITY
                } else {
                    influences.iter().fold(Mat4::ZERO, |m, &(bone, weight)| m + matrices[usize::from(bone)] * weight)
                };
                blend.w_axis.w = 1.0;
                blend
            })
            .collect()
    }

    fn between_frames(&self, next: &Self, before: &[Mat4], after: &[Mat4]) -> Option<Vec<Mat4>> {
        let to_bind = self.world_from_bind.inverse();
        before
            .iter()
            .zip(after)
            .map(|(&old, &new)| {
                if old == new && self.world_from_bind == next.world_from_bind {
                    return Some(Mat4::IDENTITY);
                }
                if old.determinant().abs() < 1e-5 || new.determinant().abs() < 1e-5 {
                    return None;
                }
                let transform = next.world_from_bind * new * old.inverse() * to_bind;
                transform.is_finite().then_some(transform)
            })
            .collect()
    }

    /// World-space positions and parent indices for the currently applied pose.
    pub fn joints(&self) -> Vec<(Vec3, Option<usize>)> {
        self.posed_frames()
            .into_iter()
            .zip(self.skeleton.bones.iter())
            .map(|(frame, bone)| (self.world_from_bind.transform_point3(frame.w_axis.truncate()), bone.parent))
            .collect()
    }

    /// World frame of a joint for its viewport rotation gizmo.
    pub fn joint_frame(&self, index: usize) -> Option<Mat4> {
        Some(self.world_from_bind * *self.posed_frames().get(index)?)
    }

    fn posed_frames(&self) -> Vec<Mat4> {
        // The same parent-first local rotation convention as OxyCharacter.
        let mut posed = Vec::with_capacity(self.skeleton.bones.len());
        for (bone, &offset) in self.skeleton.bones.iter().zip(&self.angles) {
            let frame = bone.parent.map_or(bone.bind, |p| posed[p] * self.skeleton.bones[p].bind.inverse() * bone.bind);
            let [x, y, z] = offset.to_array().map(f32::to_radians);
            posed.push(frame * Mat4::from_quat(bone.base * Quat::from_euler(EulerRot::XYZ, x, y, z)));
        }
        posed
    }

    fn skin_matrices(&self) -> Vec<Mat4> {
        self.posed_frames()
            .into_iter()
            .zip(self.skeleton.bones.iter())
            .map(|(matrix, bone)| matrix * bone.bind.inverse())
            .collect()
    }
}

fn read_weights(mut data: &[u8], vertices: usize, bones: usize) -> Option<Weights> {
    if data.len() > MAX_BYTES || !(1..=MAX_VERTICES).contains(&vertices) {
        return None;
    }
    let mut weights = Vec::with_capacity(vertices);
    for _ in 0..vertices {
        let [count] = take::<1>(&mut data)?;
        let mut influences = Vec::with_capacity(usize::from(count));
        for _ in 0..count {
            let bone = u16::from_le_bytes(take(&mut data)?);
            let weight = f32::from_le_bytes(take(&mut data)?);
            if usize::from(bone) >= bones || !(0.0..=1.0).contains(&weight) {
                return None;
            }
            influences.push((bone, weight));
        }
        let sum: f32 = influences.iter().map(|&(_, weight)| weight).sum();
        if !influences.is_empty() && (sum - 1.0).abs() > 1e-4 {
            return None;
        }
        weights.push(influences);
    }
    data.is_empty().then_some(weights)
}

fn affine(matrix: Mat4) -> bool {
    matrix.is_finite() && matrix.row(3) == Vec4::W && matrix.determinant().abs() > 1e-12 && matrix.inverse().is_finite()
}

fn valid_angles(angles: Vec3) -> bool {
    angles.is_finite() && angles.abs().max_element() <= MAX_ANGLE
}

fn take<const N: usize>(data: &mut &[u8]) -> Option<[u8; N]> {
    let (value, rest) = data.split_first_chunk()?;
    *data = rest;
    Some(*value)
}

fn floats<const N: usize>(data: &mut &[u8]) -> Option<[f32; N]> {
    let mut out = [0.0; N];
    for value in &mut out {
        *value = f32::from_le_bytes(take(data)?);
    }
    Some(out)
}

fn extend_floats(out: &mut Vec<u8>, values: impl IntoIterator<Item = f32>) {
    out.extend(values.into_iter().flat_map(f32::to_le_bytes));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transfers_sculpt_detail_through_a_weighted_joint_and_back() {
        let root = Bone { name: "Root".into(), parent: None, bind: Mat4::IDENTITY, base: Quat::IDENTITY };
        let joint =
            Bone { name: "Arm".into(), parent: Some(0), bind: Mat4::from_translation(Vec3::X), base: Quat::IDENTITY };
        let bind = Rig {
            skeleton: Arc::new(Skeleton { bones: vec![root, joint].into(), weights: vec![vec![(0, 0.25), (1, 0.75)]] }),
            angles: vec![Vec3::ZERO; 2],
            world_from_bind: Mat4::IDENTITY,
            topology: 0,
            level_base: None,
        };
        let bytes = bind.encode();
        assert_eq!(Rig::decode(&bytes, 1), Some(bind.clone()));
        assert!(Rig::decode(&bytes[..bytes.len() - 1], 1).is_none());
        assert!(Rig::decode(&bytes, 2).is_none());
        let weights = [1, 1, 0, 0, 0, 128, 63]; // One full influence from bone 1.
        let part = bind.follower(&weights, 1).unwrap();
        assert!(bind.shares_skeleton(&part));
        assert_eq!(part.skeleton.weights[0], [(1, 1.0)]);
        let mut invalid = weights;
        invalid[1] = 2;
        assert!(bind.follower(&invalid, 1).is_none());
        assert!(bind.follower(&weights, 2).is_none());

        let mut posed = bind.clone();
        assert!(posed.set_angles(vec![Vec3::ZERO, Vec3::Z * 90.0]));
        let sculpted = Vec3::new(1.25, 2.0, 0.1);
        let turned = Vec3::new(-1.0, 0.25, 0.1);
        let expected = sculpted * 0.25 + turned * 0.75;
        let actual = bind.reposed(&posed, &[sculpted]).unwrap()[0];
        assert!(actual.abs_diff_eq(expected, 1e-5));
        let restored = posed.reposed(&bind, &[actual]).unwrap()[0];
        assert!(restored.abs_diff_eq(sculpted, 1e-5));

        let placement = Mat4::from_scale_rotation_translation(
            Vec3::new(1.4, 0.75, 2.1),
            Quat::from_rotation_y(0.8),
            Vec3::new(3.0, -1.0, 2.0),
        );
        let mut placed_bind = bind.clone();
        let mut placed_pose = posed.clone();
        assert!(placed_bind.transform(placement));
        assert!(placed_pose.transform(placement));
        let moved = placed_bind.reposed(&placed_pose, &[placement.transform_point3(sculpted)]).unwrap()[0];
        assert!(moved.abs_diff_eq(placement.transform_point3(expected), 1e-5));
    }
}
