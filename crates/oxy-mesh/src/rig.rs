//! A weighted skeleton bound to the vertex order of a sculptable mesh.

mod guide;
mod library;
mod paint;
mod pose;
mod pull;

pub use guide::suggest_humanoid_guide;
pub use paint::{CopiedWeights, WeightPaintMode};
pub use pose::RigPose;

pub use library::{MAX_POSE_LIBRARY_BYTES, MAX_POSE_NAME_BYTES, MAX_SAVED_POSES, SavedPose};

use crate::{
    Mesh,
    adjacency::{Neighbors, TriangleAdjacency},
    armature::Armature,
    multires::Multires,
};
use glam::{DVec3, Mat4, Quat, Vec3, Vec4};
use std::sync::Arc;

pub const MAX_BYTES: usize = 8 << 20;
pub const MAX_VERTICES: usize = 100_000;
pub const MAX_BONES: usize = 256;
/// The rig payload stores the UTF-8 name length in one byte.
pub const MAX_JOINT_NAME_BYTES: usize = u8::MAX as usize;
pub const MAX_ANGLE: f32 = 120.0;

#[derive(Debug, Clone, PartialEq)]
struct Bone {
    parent: Option<usize>,
    bind: Mat4,
    base: Quat,
}

/// One joint of a rest skeleton in the same world space as its skin.
#[derive(Debug, Clone, PartialEq)]
pub struct BindJoint {
    pub name: String,
    pub parent: Option<usize>,
    pub frame: Mat4,
}

type Weights = Vec<Vec<(u16, f32)>>;

struct SkinLink {
    parent: u16,
    child: u16,
    start: DVec3,
    direction: DVec3,
    inverse_length_squared: f64,
}

impl SkinLink {
    fn project(&self, point: DVec3) -> (f64, f64) {
        let offset = point - self.start;
        let t = (offset.dot(self.direction) * self.inverse_length_squared).clamp(0.0, 1.0);
        ((offset - self.direction * t).length_squared(), t)
    }

    fn weights(&self, t: f64) -> Vec<(u16, f32)> {
        // Keep most of the segment on its parent joint. Ease into the
        // child near the pivot, where the next segment starts.
        let blend = ((t - 0.5) * 2.0).clamp(0.0, 1.0) as f32;
        let child = blend * blend * (3.0 - 2.0 * blend);
        if child == 0.0 {
            vec![(self.parent, 1.0)]
        } else if child == 1.0 {
            vec![(self.child, 1.0)]
        } else {
            vec![(self.parent, 1.0 - child), (self.child, child)]
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Skeleton {
    bones: Arc<[Bone]>,
    weights: Weights,
}

/// An immutable bind skeleton plus the current local offsets and placement.
#[derive(Debug, Clone, PartialEq)]
pub struct Rig {
    skeleton: Arc<Skeleton>,
    // Keep labels independent of bind frames and shared vertex weights.
    names: Arc<[String]>,
    pose: RigPose,
    saved_poses: Arc<[SavedPose]>,
    world_from_bind: Mat4,
    topology: u64,
    /// Base triangulation signature for a subdivision rig, in level order.
    level_base: Option<u64>,
}

impl Rig {
    /// Install an authored bind skeleton, in parent-first order.
    pub fn from_bind_joints(joints: &[BindJoint]) -> Option<Self> {
        if !(1..=MAX_BONES).contains(&joints.len())
            || joints.iter().enumerate().any(|(i, j)| {
                j.name.trim().is_empty()
                    || j.name.len() > MAX_JOINT_NAME_BYTES
                    || j.parent.is_some_and(|p| p >= i)
                    || !affine(j.frame)
            })
        {
            return None;
        }
        let bones = joints.iter().map(|j| Bone { parent: j.parent, bind: j.frame, base: Quat::IDENTITY }).collect();
        Some(Self {
            skeleton: Arc::new(Skeleton { bones, weights: Vec::new() }),
            names: joints.iter().map(|j| j.name.clone()).collect(),
            pose: RigPose::rest(joints.len()),
            saved_poses: Arc::default(),
            world_from_bind: Mat4::IDENTITY,
            topology: 0,
            level_base: None,
        })
    }

    /// Attach file-ordered weights and match the mesh's reordered vertices.
    pub fn with_source_weights(&self, weights: &[Vec<(u16, f32)>], mesh: &Mesh) -> Option<Self> {
        if !(1..=MAX_VERTICES).contains(&mesh.vertex_count()) {
            return None;
        }
        let weights =
            mesh.source_vertices().iter().map(|&v| weights.get(v as usize).cloned()).collect::<Option<Weights>>()?;
        if self.header_bytes() + weights.iter().map(|row| 1 + row.len() * 6).sum::<usize>() > MAX_BYTES
            || weights.iter().any(|row| {
                row.len() > u8::MAX as usize
                    || row
                        .iter()
                        .any(|&(j, w)| usize::from(j) >= self.skeleton.bones.len() || !(0.0..=1.0).contains(&w))
                    || (!row.is_empty() && (row.iter().map(|&(_, w)| w).sum::<f32>() - 1.0).abs() > 1e-4)
            })
        {
            return None;
        }
        let mut rig = self.unweighted();
        Arc::make_mut(&mut rig.skeleton).weights = weights;
        rig.topology = mesh.topology_version();
        Some(rig)
    }

    /// Joint transforms and recovered vertices for exchanging an editable skin.
    pub fn bind_geometry(&self, mesh: &Mesh) -> Option<(Vec<BindJoint>, Vec<Vec3>)> {
        if !self.fits(mesh) {
            return None;
        }
        let mut rest = self.clone();
        rest.pose = RigPose::rest(self.skeleton.bones.len());
        let joints = rest
            .posed_frames()
            .into_iter()
            .zip(self.skeleton.bones.iter())
            .zip(self.names())
            .map(|((frame, bone), name)| BindJoint {
                name: name.to_owned(),
                parent: bone.parent,
                frame: rest.world_from_bind * frame,
            })
            .collect();
        Some((joints, self.reposed(&rest, &mesh.positions)?))
    }

    /// Translation-only bind frames have joint locations but no authored axes.
    pub fn has_translation_only_bind_frames(&self) -> bool {
        self.skeleton.bones.iter().all(|joint| {
            joint.bind.x_axis == Vec4::X
                && joint.bind.y_axis == Vec4::Y
                && joint.bind.z_axis == Vec4::Z
                && joint.base == Quat::IDENTITY
        })
    }

    /// Bring base-level weights into a separately built base mesh for exchange.
    pub fn exchange_base(&self, stack: &Multires, base: &Mesh) -> Option<Self> {
        (stack.active() == 0 && self.fits_surface(base, Some(stack))).then_some(())?;
        self.with_source_weights(&self.skeleton.weights, base)
    }

    /// Use the existing live-order weights as the base of a new level stack.
    pub fn carry_to_first_level(&self, mesh: &Mesh, stack: &Multires) -> Option<Self> {
        (self.fits(mesh) && stack.is_bound_to(mesh) && stack.is_base_in_mesh_order()).then_some(())?;
        let mut skin = self.clone();
        skin.level_base = Some(stack.rig_base_signature());
        Some(skin)
    }

    /// Retain the base weights when subdivision levels above it are removed.
    pub fn carry_to_base_mesh(&self, mesh: &Mesh, stack: &Multires) -> Option<Self> {
        (stack.active() == 0 && self.fits_surface(mesh, Some(stack))).then_some(())?;
        let mut skin = self.clone();
        if !stack.is_base_in_mesh_order() {
            let weights = mesh
                .source_vertices()
                .iter()
                .map(|&source| self.skeleton.weights.get(source as usize).cloned())
                .collect::<Option<Weights>>()?;
            Arc::make_mut(&mut skin.skeleton).weights = weights;
        }
        skin.topology = mesh.topology_version();
        skin.level_base = None;
        Some(skin)
    }

    /// The weight table in the live mesh order (single-resolution skins).
    pub fn mesh_weights(&self, mesh: &Mesh) -> Option<&[Vec<(u16, f32)>]> {
        self.fits(mesh).then_some(&self.skeleton.weights)
    }

    /// Bind the current surface to the joints of an OxySpheres armature.
    /// The mesh positions and the generated weights already use chunk order.
    pub fn from_armature(armature: &Armature, mesh: &Mesh) -> Option<Self> {
        let mut rig = Self::bind_points(armature, &mesh.positions, &mesh.triangles)?;
        rig.topology = mesh.topology_version();
        Some(rig)
    }

    /// Store weights in base-level order so subdivision navigation changes
    /// which skin is shown without changing the rig.
    pub fn from_level_armature(armature: &Armature, stack: &Multires) -> Option<Self> {
        let mut rig = Self::bind_points(armature, stack.base_positions(), stack.base_triangles())?;
        rig.level_base = Some(stack.rig_base_signature());
        Some(rig)
    }

    fn bind_points(armature: &Armature, positions: &[Vec3], triangles: &[[u32; 3]]) -> Option<Self> {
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
                    parent: sphere.parent.map(|parent| indices[parent as usize]),
                    bind: Mat4::from_translation(sphere.center),
                    base: Quat::IDENTITY,
                }
            })
            .collect();
        let names =
            order.iter().map(|&index| if index == 0 { "Root".into() } else { format!("Joint {index}") }).collect();
        let joints: Vec<_> = order.iter().map(|&index| armature.spheres[index].center).collect();
        let weights = Self::weights_near_links(&bones, &joints, positions, triangles)?;
        Some(Self {
            skeleton: Arc::new(Skeleton { bones, weights }),
            names,
            pose: RigPose::rest(count),
            saved_poses: Arc::default(),
            world_from_bind: Mat4::IDENTITY,
            topology: 0,
            level_base: None,
        })
    }

    fn weights_near_links(
        bones: &[Bone],
        joints: &[Vec3],
        positions: &[Vec3],
        triangles: &[[u32; 3]],
    ) -> Option<Weights> {
        // Choose a link by geometric distance. Using sphere size to choose
        // the region can let a large pelvis overpower tiny finger joints.
        let links: Vec<_> = bones
            .iter()
            .enumerate()
            .filter_map(|(child, bone)| {
                let parent = bone.parent?;
                let start = joints[parent].as_dvec3();
                let direction = joints[child].as_dvec3() - start;
                let length_squared = direction.length_squared();
                (length_squared > 0.0).then(|| SkinLink {
                    parent: parent as u16,
                    child: child as u16,
                    start,
                    direction,
                    inverse_length_squared: length_squared.recip(),
                })
            })
            .collect();
        let (nearest, mut weights): (Vec<_>, Weights) = positions
            .iter()
            .map(|point| {
                if !point.is_finite() {
                    return None;
                }
                let point = point.as_dvec3();
                let nearest = links
                    .iter()
                    .enumerate()
                    .map(|(index, link)| (index, link, link.project(point)))
                    .min_by(|(_, _, (a, _)), (_, _, (b, _))| a.total_cmp(b));
                Some(
                    nearest
                        .map_or_else(|| (None, vec![(0, 1.0)]), |(index, link, (_, t))| (Some(index), link.weights(t))),
                )
            })
            .collect::<Option<Vec<_>>>()?
            .into_iter()
            .unzip();
        let adjacency = TriangleAdjacency::new(positions.len(), triangles);
        // A nearest-link boundary can cross the surface under an arm and
        // give neighboring vertices very different skin weights. Soften that
        // boundary along mesh edges. Disconnected fingers and limbs cannot
        // borrow weights from each other across a gap.
        let mut boundary = Vec::new();
        for (vertex, link) in nearest.iter().enumerate() {
            let neighbors = Neighbors::gather(vertex as u32, adjacency.get(vertex), triangles, |_| true);
            if neighbors.iter().any(|&v| nearest[v as usize] != *link) {
                let mut blended = [0.0; MAX_BONES];
                for &(joint, weight) in &weights[vertex] {
                    blended[joint as usize] = weight * 0.5;
                }
                let share = 0.5 / neighbors.len() as f32;
                for &neighbor in &neighbors {
                    for &(joint, weight) in &weights[neighbor as usize] {
                        blended[joint as usize] += weight * share;
                    }
                }
                let mut row: Vec<_> = blended
                    .into_iter()
                    .enumerate()
                    .filter_map(|(joint, weight)| (weight > 0.0).then_some((joint as u16, weight)))
                    .collect();
                row.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
                row.truncate(4);
                let sum = row.iter().map(|(_, weight)| weight).sum::<f32>();
                for (_, weight) in &mut row {
                    *weight /= sum;
                }
                boundary.push((vertex, row));
            }
        }
        for (vertex, row) in boundary {
            weights[vertex] = row;
        }
        Some(weights)
    }

    /// Weight a replacement sculpt in its current pose using the existing
    /// joints. The pose and rest skeleton stay fixed when rebinding.
    pub fn rebind(&self, mesh: &Mesh, stack: Option<&Multires>) -> Option<Self> {
        let positions = stack.map_or(mesh.positions.as_slice(), Multires::base_positions);
        let triangles = stack.map_or(mesh.triangles.as_slice(), Multires::base_triangles);
        if !(1..=MAX_VERTICES).contains(&positions.len()) {
            return None;
        }
        let joints: Vec<_> = self.joints().into_iter().map(|(point, _)| point).collect();
        let mut next = self.clone();
        // Binding a skin from a scene armature leaves its library on the armature.
        if self.is_unweighted() {
            next.saved_poses = Arc::default();
        }
        next.skeleton = Arc::new(Skeleton {
            bones: Arc::clone(&self.skeleton.bones),
            weights: Self::weights_near_links(&self.skeleton.bones, &joints, positions, triangles)?,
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
        let weight = |rows: &Vec<(u16, f32)>| paint::joint_weight(rows, joint as u16);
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
            names: Arc::clone(&self.names),
            pose: self.pose.clone(),
            saved_poses: Arc::default(),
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
        if data.len() > MAX_BYTES {
            return None;
        }
        let [version @ 1..=3] = take::<1>(&mut data)? else { return None };
        let world_from_bind = Mat4::from_cols_array(&floats(&mut data)?);
        let root_offset = if version == 3 { Vec3::from_array(floats(&mut data)?) } else { Vec3::ZERO };
        let count = usize::from(u16::from_le_bytes(take(&mut data)?));
        if !(1..=MAX_BONES).contains(&count) || !affine(world_from_bind) {
            return None;
        }
        let mut bones = Vec::with_capacity(count);
        let mut names = Vec::with_capacity(count);
        let mut pose = RigPose { root_offset, ..RigPose::rest(count) };
        for i in 0..count {
            let [len] = take::<1>(&mut data)?;
            let (name, rest) = data.split_at_checked(usize::from(len))?;
            let name = std::str::from_utf8(name).ok()?;
            data = rest;
            let parent = u16::from_le_bytes(take(&mut data)?);
            let parent = (parent != u16::MAX).then_some(usize::from(parent));
            let bind = Mat4::from_cols_array(&floats(&mut data)?);
            let base = Quat::from_array(floats(&mut data)?);
            pose.joint_angles[i] = Vec3::from_array(floats(&mut data)?);
            if version >= 2 {
                pose.bone_angles[i] = Vec3::from_array(floats(&mut data)?);
            }
            if name.trim().is_empty() || parent.is_some_and(|p| p >= i) || !affine(bind) || !base.is_normalized() {
                return None;
            }
            bones.push(Bone { parent, bind, base });
            names.push(name.to_owned());
        }
        let weights =
            if vertices == 0 && data.is_empty() { Vec::new() } else { read_weights(data, vertices, bones.len())? };
        let mut rig = Self {
            skeleton: Arc::new(Skeleton { bones: bones.into(), weights }),
            names: names.into(),
            pose: RigPose::rest(count),
            saved_poses: Arc::default(),
            world_from_bind,
            topology: 0,
            level_base: None,
        };
        rig.set_pose(pose).then_some(rig)
    }

    /// Bind another mesh to the same bones and starting pose.
    pub fn follower(&self, weights: &[u8], vertices: usize) -> Option<Self> {
        if self.header_bytes() + weights.len() > MAX_BYTES {
            return None;
        }
        let weights = read_weights(weights, vertices, self.skeleton.bones.len())?;
        Some(Self {
            skeleton: Arc::new(Skeleton { bones: self.skeleton.bones.clone(), weights }),
            names: Arc::clone(&self.names),
            pose: self.pose.clone(),
            saved_poses: Arc::default(),
            world_from_bind: self.world_from_bind,
            topology: 0,
            level_base: None,
        })
    }

    fn header_bytes(&self) -> usize {
        let version = self.pose.encoding_version();
        let bone_bytes = if version >= 2 { 107 } else { 95 };
        let header = if version == 3 { 79 } else { 67 };
        header + self.names.iter().map(|name| bone_bytes + name.len()).sum::<usize>()
    }

    pub fn shares_skeleton(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.skeleton.bones, &other.skeleton.bones) || self.skeleton.bones == other.skeleton.bones
    }

    pub fn encode(&self) -> Vec<u8> {
        let version = self.pose.encoding_version();
        let mut out = vec![version];
        extend_floats(&mut out, self.world_from_bind.to_cols_array());
        if version == 3 {
            extend_floats(&mut out, self.pose.root_offset.to_array());
        }
        out.extend((self.skeleton.bones.len() as u16).to_le_bytes());
        for (i, (bone, name)) in self.skeleton.bones.iter().zip(self.names.iter()).enumerate() {
            out.push(name.len() as u8);
            out.extend(name.as_bytes());
            out.extend(bone.parent.map_or(u16::MAX, |p| p as u16).to_le_bytes());
            extend_floats(&mut out, bone.bind.to_cols_array());
            extend_floats(&mut out, bone.base.to_array());
            extend_floats(&mut out, self.pose.joint_angles[i].to_array());
            if version >= 2 {
                extend_floats(&mut out, self.pose.bone_angles[i].to_array());
            }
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
        self.names.iter().map(String::as_str)
    }

    /// Edit the display label for a stable joint index.
    pub fn rename_joint(&mut self, index: usize, name: &str) -> Result<bool, &'static str> {
        let name = name.trim();
        if name.is_empty() {
            return Err("Enter a joint name");
        }
        if name.len() > MAX_JOINT_NAME_BYTES {
            return Err("This joint name is too long");
        }
        let current = self.names.get(index).ok_or("Select a joint to rename")?;
        if current == name {
            return Ok(false);
        }
        Arc::make_mut(&mut self.names)[index] = name.to_owned();
        Ok(true)
    }

    pub fn transform(&mut self, transform: Mat4) -> bool {
        let placed = transform * self.world_from_bind;
        if !affine(placed) || !placed.transform_point3(self.pose.root_offset).is_finite() {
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
        if !self.same_skin_order(next) {
            return None;
        }
        self.between_frames(next, &self.skin_frames(), &next.skin_frames())
    }

    pub fn level_pose_transforms(&self, next: &Self, stack: &Multires) -> Option<Vec<Vec<Mat4>>> {
        self.level_pose_transforms_through(next, stack, stack.level_count().checked_sub(1)?)
    }

    /// Refine skin frames only through the finest level with a stored stroke.
    pub fn level_pose_transforms_through(
        &self,
        next: &Self,
        stack: &Multires,
        through: usize,
    ) -> Option<Vec<Vec<Mat4>>> {
        if through >= stack.level_count()
            || self.level_base != Some(stack.rig_base_signature())
            || !self.same_skin_order(next)
        {
            return None;
        }
        let mut old = self.skin_frames();
        let mut new = next.skin_frames();
        let mut transforms = Vec::with_capacity(through + 1);
        for level in 0..=through {
            if level > 0 {
                old = stack.refine_skin_frames(level, &old)?;
                new = stack.refine_skin_frames(level, &new)?;
            }
            transforms.push(self.between_frames(next, &old, &new)?);
        }
        Some(transforms)
    }

    /// Painting replaces weight rows but retains their vertex order and
    /// the shared immutable bind frames.
    fn same_skin_order(&self, other: &Self) -> bool {
        self.topology == other.topology
            && self.level_base == other.level_base
            && self.skeleton.weights.len() == other.skeleton.weights.len()
            && Arc::ptr_eq(&self.skeleton.bones, &other.skeleton.bones)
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
        let old_world = self.world_from_pose();
        let new_world = next.world_from_pose();
        let to_bind = old_world.inverse();
        before
            .iter()
            .zip(after)
            .map(|(&old, &new)| {
                if old == new && old_world == new_world {
                    return Some(Mat4::IDENTITY);
                }
                if old.determinant().abs() < 1e-5 || new.determinant().abs() < 1e-5 {
                    return None;
                }
                let transform = new_world * new * old.inverse() * to_bind;
                transform.is_finite().then_some(transform)
            })
            .collect()
    }

    /// Parent indices in the same order as the joint names.
    pub fn joint_parents(&self) -> impl Iterator<Item = Option<usize>> + '_ {
        self.skeleton.bones.iter().map(|bone| bone.parent)
    }

    /// World-space positions and parent indices for the currently applied pose.
    pub fn joints(&self) -> Vec<(Vec3, Option<usize>)> {
        let world = self.world_from_pose();
        self.posed_frames()
            .into_iter()
            .zip(self.skeleton.bones.iter())
            .map(|(frame, bone)| (world.transform_point3(frame.w_axis.truncate()), bone.parent))
            .collect()
    }

    /// World frame of a joint for its viewport rotation gizmo.
    pub fn joint_frame(&self, index: usize) -> Option<Mat4> {
        Some(self.world_from_pose() * *self.posed_frames().get(index)?)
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
    fn stroke_pose_frames_can_stop_before_the_finest_level() {
        let mut mesh = crate::primitives::quad_sphere(4, 1.0);
        let mut stack = Multires::new_catmull_clark(&mesh, None);
        for _ in 0..3 {
            mesh = Mesh::from_data(stack.add_level(&mesh));
            stack.bind(&mesh);
        }
        let mut guide = Armature::new(Vec3::NEG_Y * 0.5, 0.2, None);
        let joint = guide.add_child(0, Vec3::ZERO, 0.2);
        guide.add_child(joint, Vec3::Y * 0.5, 0.2);
        let rig = Rig::from_level_armature(&guide, &stack).unwrap();
        let mut pose = rig.clone();
        assert!(pose.set_angles(vec![Vec3::ZERO, Vec3::Z * 30.0, Vec3::ZERO]));
        let full = rig.level_pose_transforms(&pose, &stack).unwrap();
        for through in [0, 1] {
            let frames = rig.level_pose_transforms_through(&pose, &stack, through).unwrap();
            assert_eq!(frames, full[..=through]);
            assert_eq!(frames[through].len(), stack.level_vertex_count(through));
        }
        assert!(rig.level_pose_transforms_through(&pose, &stack, stack.level_count()).is_none());
    }

    #[test]
    fn armpit_boundary_borrows_torso_support_along_the_skin() {
        let mut guide = Armature::new(Vec3::ZERO, 0.2, None);
        let chest = guide.add_child(0, Vec3::Y, 0.2);
        let shoulder = guide.add_child(chest, Vec3::new(0.30, 1.0, 0.0), 0.07);
        guide.add_child(shoulder, Vec3::new(0.38, 0.3, 0.0), 0.05);
        let armpit = Vec3::new(0.24, 0.68, 0.02);
        let mesh = Mesh::new(
            vec![
                armpit,
                Vec3::new(0.09, 0.60, 0.02),
                Vec3::new(0.09, 0.75, 0.02),
                Vec3::new(0.41, 0.63, 0.02),
                Vec3::new(0.43, 0.51, 0.02),
                Vec3::new(0.43, 0.62, 0.02),
                Vec3::new(0.46, 0.54, 0.02),
            ],
            vec![[0, 1, 2], [0, 3, 2], [4, 5, 6]],
        );
        let rig = Rig::from_armature(&guide, &mesh).unwrap();
        let mut pose = rig.clone();
        let mut angles = rig.angles().to_vec();
        angles[shoulder] = Vec3::Z * 45.0;
        assert!(pose.set_angles(angles));
        let moved = rig.reposed(&pose, &mesh.positions).unwrap();

        let index = mesh.positions.iter().position(|p| *p == armpit).unwrap();
        let row = &rig.skeleton.weights[index];
        let arm_weight = paint::joint_weight(row, shoulder as u16);
        assert!((0.55..0.75).contains(&arm_weight), "{row:?}");
        assert!((row.iter().map(|&(_, w)| w).sum::<f32>() - 1.0).abs() < 1e-6);
        let pivot = guide.spheres[shoulder].center;
        let rotation = Quat::from_rotation_z(45f32.to_radians());
        let full_displacement = armpit.distance(pivot + rotation * (armpit - pivot));
        assert!(moved[index].distance(armpit) < full_displacement * 0.8);

        for (index, &source) in mesh.source_vertices().iter().enumerate().filter(|&(_, &s)| s >= 4) {
            let point = mesh.positions[index];
            let row = &rig.skeleton.weights[index];
            assert!(row.iter().all(|&(joint, _)| joint >= shoulder as u16), "{source}: {row:?}");
            assert!(moved[index].abs_diff_eq(pivot + rotation * (point - pivot), 1e-6));
        }
    }

    #[test]
    fn spine_bend_moves_hands_as_part_of_the_arm_beside_the_hips() {
        let spine_center = Vec3::Y * 0.35;
        let mut guide = Armature::new(Vec3::ZERO, 0.33, None);
        let spine = guide.add_child(0, spine_center, 0.16);
        let chest = guide.add_child(spine, Vec3::Y * 0.68, 0.19);
        guide.add_child(0, Vec3::new(0.13, -0.08, 0.0), 0.14);
        guide.add_child(0, Vec3::new(-0.13, -0.08, 0.0), 0.14);

        let mut positions = Vec::new();
        let mut triangles = Vec::new();
        for side in [-1.0, 1.0] {
            let shoulder = guide.add_child(chest, Vec3::new(side * 0.24, 0.64, 0.0), 0.06);
            let elbow = guide.add_child(shoulder, Vec3::new(side * 0.30, 0.37, 0.0), 0.04);
            let wrist = guide.add_child(elbow, Vec3::new(side * 0.29, 0.13, 0.0), 0.03);
            for x in [0.25, 0.32] {
                let middle = guide.add_child(wrist, Vec3::new(side * x, 0.065, 0.0), 0.009);
                guide.add_child(middle, Vec3::new(side * x, 0.0, 0.0), 0.007);
                let first = positions.len() as u32;
                positions.extend([
                    Vec3::new(side * x, 0.015, 0.012),
                    Vec3::new(side * x, 0.055, 0.012),
                    Vec3::new(side * (x + 0.006), 0.035, -0.012),
                ]);
                triangles.push([first, first + 1, first + 2]);
            }
        }
        let first = positions.len() as u32;
        positions.extend([Vec3::new(-0.1, -0.06, 0.0), Vec3::new(0.1, -0.06, 0.0), Vec3::ZERO]);
        triangles.push([first, first + 1, first + 2]);
        let mesh = Mesh::new(positions, triangles);
        let rig = Rig::from_armature(&guide, &mesh).unwrap();
        guide.spheres[0].radius = 0.03;
        assert_eq!(Rig::from_armature(&guide, &mesh).unwrap().skeleton.weights, rig.skeleton.weights);
        let mut pose = rig.clone();
        let mut angles = rig.angles().to_vec();
        angles[rig.names().position(|name| name == "Joint 1").unwrap()] = Vec3::X * 21.0;
        assert!(pose.set_angles(angles));
        let posed = rig.reposed(&pose, &mesh.positions).unwrap();
        let rotation = Quat::from_rotation_x(21f32.to_radians());
        for (&before, &after) in mesh.positions.iter().zip(&posed) {
            let expected =
                if before.x.abs() > 0.2 { spine_center + rotation * (before - spine_center) } else { before };
            assert!(after.abs_diff_eq(expected, 1e-6), "{before:?} moved to {after:?}, expected {expected:?}");
        }

        let mut posed_mesh = mesh.clone();
        posed_mesh.replace_positions(posed);
        let rebound = pose.rebind(&posed_mesh, None).unwrap();
        let mut rest = rebound.clone();
        assert!(rest.set_angles(vec![Vec3::ZERO; rebound.angles().len()]));
        let restored = rebound.reposed(&rest, &posed_mesh.positions).unwrap();
        for (&before, &after) in mesh.positions.iter().zip(&restored) {
            assert!(after.abs_diff_eq(before, 1e-6), "{before:?} restored to {after:?}");
        }
    }

    #[test]
    fn skin_retains_its_weight_rows_when_entering_and_leaving_subdivision() {
        let mesh = crate::primitives::icosphere(1, 1.0);
        let mut guide = Armature::new(Vec3::NEG_Y, 0.4, None);
        guide.add_child(0, Vec3::Y, 0.4);
        let mut skin = Rig::from_armature(&guide, &mesh).unwrap();
        assert!(skin.set_angles(vec![Vec3::ZERO, Vec3::Z * 24.0]));
        let mut stack = Multires::new(&mesh);
        let rig = skin.carry_to_first_level(&mesh, &stack).unwrap();
        assert!(Arc::ptr_eq(&skin.skeleton, &rig.skeleton));
        assert!(rig.fits_surface(&mesh, Some(&stack)));

        let prepared = stack.prepare(&mesh);
        let fine = Mesh::from_data(stack.add_level_prepared_with(prepared, true));
        stack.bind(&fine);
        assert!(rig.fits_surface(&fine, Some(&stack)));
        assert!(rig.carry_to_base_mesh(&fine, &stack).is_none());
        let prepared = stack.prepare(&fine);
        let base = Mesh::from_data(stack.set_level_prepared(prepared, 0));
        stack.bind(&base);
        let collapsed = rig.carry_to_base_mesh(&base, &stack).unwrap();
        assert!(collapsed.fits(&base));
        assert_eq!(collapsed.pose(), skin.pose());
        for (&source, row) in base.source_vertices().iter().zip(collapsed.mesh_weights(&base).unwrap()) {
            assert_eq!(row, &skin.mesh_weights(&mesh).unwrap()[source as usize]);
        }
    }

    #[test]
    fn joint_names_round_trip_without_changing_the_bind() {
        let mesh = crate::primitives::icosphere(1, 1.0);
        let mut guide = Armature::new(Vec3::NEG_Y, 0.4, None);
        guide.add_child(0, Vec3::Y, 0.3);
        let rig = Rig::from_armature(&guide, &mesh).unwrap();
        let mut renamed = rig.clone();

        assert!(renamed.rename_joint(1, "   ").is_err());
        assert!(renamed.rename_joint(2, "Wrist").is_err());
        assert!(renamed.rename_joint(1, &"é".repeat(128)).is_err());
        assert_eq!(renamed.rename_joint(1, "  左手首  "), Ok(true));
        assert_eq!(renamed.rename_joint(1, "左手首"), Ok(false));
        assert!(Arc::ptr_eq(&rig.skeleton, &renamed.skeleton));
        assert!(rig.shares_skeleton(&renamed));
        assert_eq!(rig.joint_frame(1), renamed.joint_frame(1));
        assert_eq!(rig.names().nth(1), Some("Joint 1"));

        let encoded = renamed.encode();
        let loaded = Rig::decode(&encoded, mesh.vertex_count()).unwrap();
        assert_eq!(loaded.names().nth(1), Some("左手首"));
        assert_eq!(loaded.encode(), encoded);
        assert_eq!(renamed.unweighted().names().nth(1), Some("左手首"));
    }

    #[test]
    fn transfers_sculpt_detail_through_a_weighted_joint_and_back() {
        let root = Bone { parent: None, bind: Mat4::IDENTITY, base: Quat::IDENTITY };
        let joint = Bone { parent: Some(0), bind: Mat4::from_translation(Vec3::X), base: Quat::IDENTITY };
        let bind = Rig {
            skeleton: Arc::new(Skeleton { bones: vec![root, joint].into(), weights: vec![vec![(0, 0.25), (1, 0.75)]] }),
            names: vec!["Root".into(), "Arm".into()].into(),
            pose: RigPose::rest(2),
            saved_poses: Arc::default(),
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
