//! Binary FBX 7.4 exchange of visible rest meshes and their linear skin.
use crate::scene::{Geometry, visible_fbx_geometry};
use crate::{Error, ExportStats, Result, write_atomic};
use fbx_reader::write::{connection, leaf, object, prop, prop3};
use fbx_reader::{Array, Node, Value};
use glam::{EulerRot, Mat4, Vec3};
use oxy_mesh::{
    Mesh,
    rig::{BindJoint, MAX_JOINT_NAME_BYTES, Rig},
};
use std::collections::HashSet;
use std::path::Path;

pub struct FbxExportPiece<'a> {
    pub name: &'a str,
    pub mesh: &'a Mesh,
    pub rig: Option<&'a Rig>,
}

pub fn export_fbx(path: &Path, pieces: &[FbxExportPiece<'_>], armature_name: &str) -> Result<ExportStats> {
    let mut file = Fbx::default();
    let mut shared: Option<Armature> = None;
    let mut stats = ExportStats { pieces: 0, triangles: 0 };
    for piece in pieces {
        let mut geometry = visible_fbx_geometry(piece.name, piece.mesh, piece.rig.is_some());
        if geometry.triangles.is_empty() {
            continue;
        }
        if geometry.positions.len() > i32::MAX as usize {
            return Err(Error::Format("FBX piece has too many control points".into()));
        }
        let weights = if let Some(rig) = piece.rig {
            let (joints, positions) = rig.bind_geometry(piece.mesh).ok_or_else(|| {
                Error::Format(format!("{} needs a valid single-resolution skin to export an FBX bind pose", piece.name))
            })?;
            let (joints, source_joints, guide_sources) = if rig.has_translation_only_bind_frames() {
                guide_bone_links(&joints)
            } else {
                let source_joints = (0..joints.len()).collect();
                (joints, source_joints, Vec::new())
            };
            let rows = rig.mesh_weights(piece.mesh).expect("validated rig and mesh");
            let order = geometry.source.take().expect("skinned geometry keeps its point order");
            for (output, &vertex) in geometry.positions.iter_mut().zip(&order) {
                *output = positions[vertex as usize];
            }
            if let Some(armature) = &shared {
                if !armature.matches(&joints, &source_joints) {
                    return Err(Error::Format("FBX can export one armature and its bound meshes at a time".into()));
                }
            } else {
                shared = Some(file.armature(armature_name, joints, source_joints, &guide_sources)?);
            }
            Some((order, rows))
        } else {
            None
        };
        stats.pieces += 1;
        stats.triangles += geometry.triangles.len();
        let id = file.geometry(geometry, weights.as_ref().and(shared.as_ref()).map_or(0, |a| a.node));
        if let Some(((order, rows), armature)) = weights.zip(shared.as_ref()) {
            file.skin(id, armature, &order, rows);
        }
    }
    if stats.pieces == 0 {
        return Err(Error::Format("nothing to export (no visible faces)".into()));
    }
    write_atomic(path, &fbx_reader::write::to_bytes(7400, &file.finish(), true))?;
    Ok(stats)
}

/// Lay out a bone along each distinct guide link. At a fork, the outgoing
/// bones share the incoming bone as parent. This lets FBX readers measure
/// each bone from its own child rather than averaging all the fork's ends.
/// Leaf joints mark the ends of the incoming bones.
fn guide_bone_links(joints: &[BindJoint]) -> (Vec<BindJoint>, Vec<usize>, Vec<Option<usize>>) {
    let mut primary = vec![None; joints.len()];
    for (index, joint) in joints.iter().enumerate() {
        if let Some(parent) = joint.parent {
            let length = |child: usize| (joints[child].frame.w_axis - joints[parent].frame.w_axis).length_squared();
            if primary[parent].is_none_or(|child| length(index) > length(child)) {
                primary[parent] = Some(index);
            }
        }
    }
    let mut output: Vec<BindJoint> = Vec::with_capacity(joints.len());
    let mut source_joints: Vec<usize> = Vec::with_capacity(joints.len());
    let mut guide_sources = Vec::new();
    let mut names: HashSet<_> = joints.iter().map(|joint| joint.name.clone()).collect();
    for (index, joint) in joints.iter().enumerate() {
        let parent = joint.parent.map(|source| {
            let source_bone = source_joints[source];
            let frame = joints[source].frame;
            let direction = (joint.frame.w_axis - frame.w_axis).truncate();
            // Several joints can share exactly the same start or end,
            // especially when a linked FBX is imported and exported again.
            let primary_at_end =
                primary[source].is_some_and(|child| joints[child].frame.w_axis.abs_diff_eq(joint.frame.w_axis, 1e-6));
            if primary_at_end || direction.length_squared() <= f32::EPSILON * f32::EPSILON {
                return source_bone;
            }
            let link = output.len();
            guide_sources.push(Some(source_bone));
            output.push(BindJoint {
                name: link_name(&joint.name, index, &mut names),
                parent: output[source_bone].parent,
                frame: align_bone_axis(frame, direction),
            });
            link
        });
        let direction = if let Some(child) = primary[index] {
            (joints[child].frame.w_axis - joint.frame.w_axis).truncate()
        } else if let Some(parent) = joint.parent {
            (joint.frame.w_axis - joints[parent].frame.w_axis).truncate()
        } else {
            Vec3::ZERO
        };
        source_joints.push(output.len());
        guide_sources.push(None);
        output.push(BindJoint { name: joint.name.clone(), parent, frame: align_bone_axis(joint.frame, direction) });
    }
    (output, source_joints, guide_sources)
}

fn align_bone_axis(frame: Mat4, direction: Vec3) -> Mat4 {
    let Some(y) = direction.try_normalize() else { return frame };
    let z =
        frame.x_axis.truncate().cross(y).try_normalize().or_else(|| frame.z_axis.truncate().cross(y).try_normalize());
    let Some(z) = z else { return frame };
    Mat4::from_cols(y.cross(z).extend(0.0), y.extend(0.0), z.extend(0.0), frame.w_axis)
}

fn link_name(target: &str, index: usize, used: &mut HashSet<String>) -> String {
    let preferred = format!("Link to {target}");
    if preferred.len() <= MAX_JOINT_NAME_BYTES && used.insert(preferred.clone()) {
        return preferred;
    }
    for number in 1.. {
        let name = format!("Guide link {}.{number}", index + 1);
        if used.insert(name.clone()) {
            return name;
        }
    }
    unreachable!()
}

struct Armature {
    node: i64,
    joints: Vec<BindJoint>,
    ids: Vec<i64>,
    source_joints: Vec<usize>,
}

impl Armature {
    fn matches(&self, joints: &[BindJoint], source_joints: &[usize]) -> bool {
        self.source_joints == source_joints
            && joints.len() == self.joints.len()
            && joints
                .iter()
                .zip(&self.joints)
                .all(|(a, b)| a.name == b.name && a.parent == b.parent && a.frame.abs_diff_eq(b.frame, 1e-4))
    }
}

#[derive(Default)]
struct Fbx {
    objects: Vec<Node>,
    connections: Vec<Node>,
    bind_pose: Vec<Node>,
}

impl Fbx {
    fn add(&mut self, class: &str, name: &str, subtype: &str, props: Vec<Node>, data: Vec<Node>) -> i64 {
        let id = self.objects.len() as i64 + 1;
        self.objects.push(object(class, id, name, subtype, props, data));
        id
    }

    fn link(&mut self, child: i64, parent: i64) {
        self.connections.push(connection("OO", child, parent, None));
    }

    fn armature(
        &mut self,
        name: &str,
        joints: Vec<BindJoint>,
        source_joints: Vec<usize>,
        guide_sources: &[Option<usize>],
    ) -> Result<Armature> {
        let node = self.add("Model", name, "Null", Vec::new(), Vec::new());
        self.link(node, 0);
        self.bind_pose.push(pose_node(node, Mat4::IDENTITY));
        let mut ids = Vec::with_capacity(joints.len());
        for (index, joint) in joints.iter().enumerate() {
            let local = joint.parent.map_or(joint.frame, |parent| joints[parent].frame.inverse() * joint.frame);
            let (scale, rotation, translation) = local.to_scale_rotation_translation();
            if !scale.is_finite()
                || !rotation.is_finite()
                || !translation.is_finite()
                || !Mat4::from_scale_rotation_translation(scale, rotation, translation).abs_diff_eq(local, 1e-4)
            {
                return Err(Error::Format(format!("{} has a bind transform that FBX cannot represent", joint.name)));
            }
            let (x, y, z) = rotation.to_euler(EulerRot::XYZEx);
            let properties = vec![
                prop3("Lcl Translation", "Lcl Translation", translation.to_array().map(f64::from)),
                prop3("Lcl Rotation", "Lcl Rotation", [x, y, z].map(|v| f64::from(v.to_degrees()))),
                prop3("Lcl Scaling", "Lcl Scaling", scale.to_array().map(f64::from)),
                prop("InheritType", "enum", vec![Value::I32(1)]),
            ];
            // FBX clients see a regular bone. OxyBrush can use the source
            // pivot to reconstruct its original guide hierarchy on reimport.
            let guide_source = guide_sources
                .get(index)
                .copied()
                .flatten()
                .map(|source| leaf("OxyBrushGuideSource", Value::I64(ids[source])));
            let joint_id = self.add("Model", &joint.name, "LimbNode", properties, guide_source.into_iter().collect());
            let attribute = self.add(
                "NodeAttribute",
                &joint.name,
                "LimbNode",
                Vec::new(),
                vec![leaf("TypeFlags", text("Skeleton"))],
            );
            self.link(attribute, joint_id);
            self.link(joint_id, joint.parent.map_or(node, |parent| ids[parent]));
            self.bind_pose.push(pose_node(joint_id, joint.frame));
            ids.push(joint_id);
        }
        Ok(Armature { node, joints, ids, source_joints })
    }

    fn geometry(&mut self, g: Geometry, parent: i64) -> i64 {
        let model = self.add("Model", &g.name, "Mesh", Vec::new(), Vec::new());
        self.link(model, parent);
        if parent != 0 {
            self.bind_pose.push(pose_node(model, Mat4::IDENTITY));
        }
        let mut data = vec![
            leaf("GeometryVersion", Value::I32(124)),
            leaf("Vertices", double_array(g.positions.iter().flat_map(|v| v.to_array().map(f64::from)).collect())),
            leaf(
                "PolygonVertexIndex",
                signed_array(g.triangles.iter().flat_map(|&[a, b, c]| [a as i32, b as i32, !(c as i32)]).collect()),
            ),
        ];
        let mut layers = Vec::new();
        if let Some(uvs) = g.uvs {
            let uv = uvs.into_iter().flatten().flat_map(|v| v.to_array().map(f64::from)).collect();
            add_layer(
                &mut data,
                &mut layers,
                "LayerElementUV",
                "UVMap",
                "ByPolygonVertex",
                vec![leaf("UV", double_array(uv))],
            );
        }
        if let Some(colors) = g.colors {
            let rgb = colors.iter().flat_map(|c| [c.x, c.y, c.z, 1.0].map(f64::from)).collect();
            add_layer(
                &mut data,
                &mut layers,
                "LayerElementColor",
                "Color",
                "ByVertice",
                vec![leaf("Colors", double_array(rgb))],
            );
        }
        if !layers.is_empty() {
            layers.insert(0, leaf("Version", Value::I32(100)));
            data.push(Node::new("Layer", vec![Value::I32(0)], layers));
        }
        let id = self.add("Geometry", &g.name, "Mesh", Vec::new(), data);
        self.link(id, model);
        id
    }

    fn skin(&mut self, geometry: i64, armature: &Armature, order: &[u32], rows: &[Vec<(u16, f32)>]) {
        let skin = self.add(
            "Deformer",
            "",
            "Skin",
            Vec::new(),
            vec![leaf("Version", Value::I32(101)), leaf("SkinningType", text("Linear"))],
        );
        self.link(skin, geometry);
        let mut clusters = vec![(Vec::new(), Vec::new()); armature.joints.len()];
        for (out, &source) in order.iter().enumerate() {
            for &(joint, weight) in &rows[source as usize] {
                let (indices, weights) = &mut clusters[armature.source_joints[joint as usize]];
                indices.push(out as i32);
                weights.push(f64::from(weight));
            }
        }
        for (index, ((joint, &id), (indices, weights))) in
            armature.joints.iter().zip(&armature.ids).zip(clusters).enumerate()
        {
            if indices.is_empty() && armature.source_joints.binary_search(&index).is_err() {
                continue;
            }
            let cluster = self.add(
                "Deformer",
                &joint.name,
                "Cluster",
                Vec::new(),
                vec![
                    leaf("Version", Value::I32(100)),
                    leaf("Mode", text("Normalize")),
                    leaf("Indexes", signed_array(indices)),
                    leaf("Weights", double_array(weights)),
                    // Mesh model and geometry are in world space. Transform takes
                    // their coordinates into this bone's bind space.
                    leaf("Transform", matrix(joint.frame.inverse())),
                    leaf("TransformLink", matrix(joint.frame)),
                ],
            );
            self.link(cluster, skin);
            self.link(id, cluster);
        }
    }

    fn finish(mut self) -> Vec<Node> {
        if !self.bind_pose.is_empty() {
            let mut data = vec![
                leaf("Type", text("BindPose")),
                leaf("Version", Value::I32(100)),
                leaf("NbPoseNodes", Value::I32(self.bind_pose.len() as i32)),
            ];
            data.append(&mut self.bind_pose);
            self.add("Pose", "BindPose", "BindPose", Vec::new(), data);
        }
        let axes = [
            ("UpAxis", 1),
            ("UpAxisSign", 1),
            ("FrontAxis", 2),
            ("FrontAxisSign", 1),
            ("CoordAxis", 0),
            ("CoordAxisSign", 1),
        ];
        let mut settings: Vec<_> =
            axes.into_iter().map(|(name, value)| setting(name, "int", "Integer", Value::I32(value))).collect();
        settings.push(setting("UnitScaleFactor", "double", "Number", Value::F64(100.0)));
        vec![
            Node::new(
                "FBXHeaderExtension",
                Vec::new(),
                vec![
                    leaf("FBXHeaderVersion", Value::I32(1003)),
                    leaf("FBXVersion", Value::I32(7400)),
                    leaf("Creator", text("OxyBrush")),
                ],
            ),
            Node::new("GlobalSettings", Vec::new(), vec![Node::new("Properties70", Vec::new(), settings)]),
            Node::new("Objects", Vec::new(), self.objects),
            Node::new("Connections", Vec::new(), self.connections),
        ]
    }
}

fn setting(name: &str, storage_type: &str, property_type: &str, value: Value) -> Node {
    Node::new("P", vec![text(name), text(storage_type), text(property_type), text(""), value], Vec::new())
}

fn add_layer(geometry: &mut Vec<Node>, layers: &mut Vec<Node>, kind: &str, name: &str, mapping: &str, data: Vec<Node>) {
    let mut attributes = vec![
        leaf("Version", Value::I32(101)),
        leaf("Name", text(name)),
        leaf("MappingInformationType", text(mapping)),
        leaf("ReferenceInformationType", text("Direct")),
    ];
    attributes.extend(data);
    geometry.push(Node::new(kind, vec![Value::I32(0)], attributes));
    layers.push(Node::new(
        "LayerElement",
        Vec::new(),
        vec![leaf("Type", text(kind)), leaf("TypedIndex", Value::I32(0))],
    ));
}

fn pose_node(id: i64, frame: Mat4) -> Node {
    Node::new("PoseNode", Vec::new(), vec![leaf("Node", Value::I64(id)), leaf("Matrix", matrix(frame))])
}

fn text(s: &str) -> Value {
    Value::String(s.into())
}

fn matrix(m: Mat4) -> Value {
    double_array(m.to_cols_array().map(f64::from).to_vec())
}

fn double_array(values: Vec<f64>) -> Value {
    Value::Array(Array::F64(values))
}

fn signed_array(values: Vec<i32>) -> Value {
    Value::Array(Array::I32(values))
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{Quat, Vec2, Vec3};
    use oxy_mesh::MeshData;

    #[test]
    fn fbx_exports_each_oxyspheres_link_and_preserves_its_skin() {
        let dir = std::env::temp_dir().join(format!("oxy-fbx-oriented-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("guide.fbx");

        let mut guide = oxy_mesh::armature::Armature::new(Vec3::ZERO, 0.3, None);
        let elbow = guide.add_child(0, Vec3::X, 0.3);
        guide.add_child(elbow, Vec3::X + Vec3::Y * 0.6, 0.2);
        guide.add_child(0, Vec3::Z * 0.25, 0.2);
        let mesh = oxy_mesh::primitives::quad_sphere(4, 1.0);
        let rig = Rig::from_armature(&guide, &mesh).unwrap();
        let parts = [FbxExportPiece { name: "Body", mesh: &mesh, rig: Some(&rig) }];
        export_fbx(&path, &parts, "Guide").unwrap();
        let scene = fbx_reader::Scene::parse(&std::fs::read(&path).unwrap(), &fbx_reader::Limits::default()).unwrap();
        let nodes = &scene.hierarchy.nodes;
        let root = nodes.iter().position(|node| node.name == "Root").unwrap();
        let branch = nodes.iter().position(|node| node.name == "Link to Joint 3").unwrap();
        let end = nodes.iter().position(|node| node.name == "Joint 3").unwrap();
        assert_eq!(nodes[branch].parent, nodes[root].parent);
        assert_eq!(nodes[end].parent, Some(branch));
        let model = scene.document.object(nodes[branch].id).unwrap();
        assert_eq!(
            scene.document.node(model).unwrap().child("OxyBrushGuideSource").unwrap().value(0).unwrap().as_i64(),
            Some(nodes[root].id)
        );
        let import = crate::import_fbx_rigs(&path).unwrap();
        assert!(import.warnings.is_empty(), "{:?}", import.warnings);
        let (_, imported) = import.armature.unwrap();
        let original_joints = rig.joints();
        let imported_joints = imported.joints();
        let original_names: Vec<_> = rig.names().collect();
        let imported_names: Vec<_> = imported.names().collect();
        assert_eq!(original_names.len(), imported_names.len());
        for (index, (origin, parent)) in original_joints.iter().enumerate() {
            let imported_index = imported_names.iter().position(|&name| name == original_names[index]).unwrap();
            let (position, actual_parent) = imported_joints[imported_index];
            assert!(origin.abs_diff_eq(position, 1e-5));
            assert_eq!(parent.map(|p| original_names[p]), actual_parent.map(|p| imported_names[p]));
        }
        for (name, direction) in [("Root", Vec3::X), ("Joint 1", Vec3::Y), ("Joint 2", Vec3::Y), ("Joint 3", Vec3::Z)] {
            let index = imported.names().position(|label| label == name).unwrap();
            assert!(imported.joint_frame(index).unwrap().y_axis.truncate().abs_diff_eq(direction, 1e-5));
        }
        let piece = &import.pieces[0];
        let imported_skin = piece.rig.as_ref().unwrap();
        let before = rig.mesh_weights(&mesh).unwrap();
        let after = imported_skin.mesh_weights(&piece.mesh).unwrap();
        for (&point, row) in piece.mesh.positions.iter().zip(after) {
            assert!(mesh.positions.iter().zip(before).any(|(p, weights)| {
                p.abs_diff_eq(point, 1e-5)
                    && weights.len() == row.len()
                    && row.iter().all(|&(joint, weight)| {
                        let name = imported_names[joint as usize];
                        weights.iter().any(|&(original, amount)| {
                            original_names[original as usize] == name && (weight - amount).abs() < 1e-6
                        })
                    })
            }));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn binary_fbx_restores_the_skin_after_a_pose_and_keeps_coincident_weights_separate() {
        let dir = std::env::temp_dir().join(format!("oxy-fbx-skin-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("character.fbx");

        let root = Mat4::from_rotation_translation(Quat::from_rotation_z(0.17) * Quat::from_rotation_x(0.28), Vec3::X);
        let elbow = root * Mat4::from_rotation_translation(Quat::from_rotation_y(0.2), Vec3::Y);
        let joints = [
            BindJoint { name: "Root".into(), parent: None, frame: root },
            BindJoint { name: "Elbow".into(), parent: Some(0), frame: elbow },
        ];
        let armature = Rig::from_bind_joints(&joints).unwrap();
        let positions = [Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::ZERO, Vec3::Z, Vec3::ONE];
        let weights = [
            vec![(0, 1.0)],
            vec![(0, 0.25), (1, 0.75)],
            vec![(0, 1.0)],
            vec![(1, 1.0)],
            vec![(1, 1.0)],
            vec![(1, 1.0)],
        ];
        let mut mesh = Mesh::from_data(MeshData {
            positions: positions.to_vec(),
            triangles: vec![[0, 1, 2], [3, 4, 5], [0, 2, 5]],
            uv: vec![[Vec2::ZERO, Vec2::X, Vec2::Y]; 3],
            ..Default::default()
        });
        let hide: Vec<_> = mesh.source_triangles().iter().map(|&source| source == 2).collect();
        mesh.set_hidden(hide);
        let rest = armature.with_source_weights(&weights, &mesh).unwrap();
        let start = mesh.positions.clone();
        let mut posed = rest.clone();
        assert!(posed.set_angles(vec![Vec3::ZERO, Vec3::Z * 35.0]));
        mesh.replace_positions(rest.reposed(&posed, &start).unwrap());
        let saved_pose = mesh.positions.clone();
        let parts = [
            FbxExportPiece { name: "Body", mesh: &mesh, rig: Some(&posed) },
            FbxExportPiece { name: "Sleeve", mesh: &mesh, rig: Some(&posed) },
        ];
        let written = export_fbx(&path, &parts, "Character").unwrap();
        assert_eq!(written, ExportStats { pieces: 2, triangles: 4 });
        assert_eq!(mesh.positions, saved_pose);
        let import = crate::import_fbx_rigs(&path).unwrap();
        assert!(import.warnings.is_empty(), "{:?}", import.warnings);
        let (name, armature) = import.armature.unwrap();
        assert_eq!(name, "Character");
        assert_eq!(armature.names().collect::<Vec<_>>(), ["Root", "Elbow"]);
        for (i, joint) in joints.iter().enumerate() {
            assert!(armature.joint_frame(i).unwrap().abs_diff_eq(joint.frame, 2e-5));
        }
        assert_eq!(armature.joints()[1].1, Some(0));
        assert_eq!(import.pieces.len(), 2);
        for piece in import.pieces {
            let rig = piece.rig.unwrap();
            assert!(armature.shares_skeleton(&rig));
            assert_eq!(piece.mesh.vertex_count(), 6);
            assert_eq!(piece.mesh.triangle_count(), 2);
            assert!(piece.mesh.has_uvs());
            let weights = rig.mesh_weights(&piece.mesh).unwrap();
            let at_origin: Vec<_> = piece
                .mesh
                .positions
                .iter()
                .zip(weights)
                .filter(|(v, _)| v.length() < 1e-4)
                .map(|(_, row)| row[0].0)
                .collect();
            assert_eq!(at_origin.len(), 2);
            assert!(at_origin.contains(&0) && at_origin.contains(&1));
            assert!(weights.iter().any(|row| row == &[(0, 0.25), (1, 0.75)]));
            let mut next = rig.clone();
            assert!(next.set_angles(posed.angles().to_vec()));
            let moved = rig.reposed(&next, &piece.mesh.positions).unwrap();
            assert!(moved.iter().all(|p| saved_pose.iter().any(|q| p.abs_diff_eq(*q, 1e-4))));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
