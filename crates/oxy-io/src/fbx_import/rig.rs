use fbx_reader::{Scene, Skin, transform};
use glam::Mat4;
use oxy_mesh::rig::{BindJoint, MAX_BONES, MAX_JOINT_NAME_BYTES, Rig};
use std::collections::{BTreeMap, BTreeSet};

type FbxMatrix = transform::Mat4;

pub(super) struct Binding {
    pub(super) rig: Rig,
    pub(super) name: String,
    joint_indices: BTreeMap<usize, u16>,
    bind_links: BTreeMap<usize, Mat4>,
    bind_pose: BTreeMap<i64, FbxMatrix>,
}

impl Binding {
    pub(super) fn new(scene: &Scene, skins: &[Option<Skin>], axis: &FbxMatrix) -> Result<Option<Self>, &'static str> {
        let nodes = &scene.hierarchy.nodes;
        let limb = |index: usize| {
            scene.document.object(nodes[index].id).is_some_and(|o| matches!(o.sub_class.as_str(), "LimbNode" | "Root"))
        };
        let mut marked = BTreeSet::new();
        let mut links = BTreeMap::new();
        for cluster in skins.iter().flatten().flat_map(|skin| &skin.clusters) {
            let link = to_glam(&cluster.bind_to_world);
            if valid(link) {
                links.entry(cluster.bone).or_insert(link);
            }
            let mut current = Some(cluster.bone);
            while let Some(index) = current {
                if !marked.insert(index) {
                    break;
                }
                if marked.len() > MAX_BONES * 2 {
                    return Err("too many joints for OxyPose");
                }
                current = nodes[index].parent.filter(|&parent| limb(parent));
            }
        }
        if marked.is_empty() {
            return Ok(None);
        }
        // Continue through limb descendants to retain joints without weights.
        let roots: Vec<_> =
            marked.iter().copied().filter(|&j| nodes[j].parent.is_none_or(|p| !marked.contains(&p))).collect();
        let owner = roots.first().and_then(|&j| nodes[j].parent);
        if roots.iter().all(|&j| nodes[j].parent == owner) && owner.is_some() {
            for (j, node) in nodes.iter().enumerate() {
                if node.parent == owner && limb(j) {
                    marked.insert(j);
                }
            }
        }
        for (j, node) in nodes.iter().enumerate() {
            if node.parent.is_some_and(|p| marked.contains(&p)) && limb(j) {
                marked.insert(j);
            }
        }
        // OxyBrush emits sibling bones for individual links at a guide fork.
        // Recover the same source joints and parent relationships on reimport.
        let guide_source = |index: usize| {
            scene
                .document
                .node(scene.document.object(nodes[index].id)?)?
                .child("OxyBrushGuideSource")?
                .value(0)?
                .as_i64()
                .and_then(|id| scene.hierarchy.index_of(id))
        };
        let guide_links: BTreeMap<_, _> = marked
            .iter()
            .filter_map(|&index| {
                let source = guide_source(index)?;
                (source < index
                    && marked.contains(&source)
                    && guide_source(source).is_none()
                    && nodes[source].parent == nodes[index].parent
                    && !links.contains_key(&index)
                    && to_glam(&scene.worlds[source].world)
                        .w_axis
                        .abs_diff_eq(to_glam(&scene.worlds[index].world).w_axis, 1e-4))
                .then_some((index, source))
            })
            .collect();
        marked.retain(|index| !guide_links.contains_key(index));
        if marked.len() > MAX_BONES {
            return Err("too many joints for OxyPose");
        }
        let bind_pose = read_bind_pose(scene);
        let axis = to_glam(axis);
        let joint_indices: BTreeMap<_, _> =
            marked.iter().enumerate().map(|(joint, &node)| (node, joint as u16)).collect();
        let joints: Vec<_> = marked
            .iter()
            .map(|&j| {
                let node = &nodes[j];
                let link = links
                    .get(&j)
                    .copied()
                    .or_else(|| bind_pose.get(&node.id).map(to_glam))
                    .unwrap_or_else(|| to_glam(&scene.worlds[j].world));
                let mut parent = node.parent;
                while let Some(p) = parent {
                    if let Some(&source) = guide_links.get(&p) {
                        parent = Some(source);
                        break;
                    }
                    if joint_indices.contains_key(&p) {
                        break;
                    }
                    parent = nodes[p].parent;
                }
                let raw = node.name.trim();
                let name = if raw.is_empty() {
                    format!("Joint {}", joint_indices[&j] + 1)
                } else {
                    let end = (0..=MAX_JOINT_NAME_BYTES.min(raw.len()))
                        .rfind(|&i| raw.is_char_boundary(i))
                        .expect("index zero is a character boundary");
                    raw[..end].to_owned()
                };
                BindJoint { name, parent: parent.map(|p| usize::from(joint_indices[&p])), frame: axis * link }
            })
            .collect();
        let rig = Rig::from_bind_joints(&joints).ok_or("invalid bind transforms")?;
        let name = owner
            .filter(|&p| !roots.iter().any(|&j| nodes[j].parent != Some(p)))
            .map(|p| nodes[p].name.trim())
            .filter(|name| !name.is_empty())
            .unwrap_or("FBX Armature")
            .to_owned();
        Ok(Some(Self { rig, name, joint_indices, bind_links: links, bind_pose }))
    }

    pub(super) fn geometry_bind(&self, scene: &Scene, mesh_node: usize) -> Option<FbxMatrix> {
        let node = scene.hierarchy.nodes.get(mesh_node)?;
        let model = self.bind_pose.get(&node.id)?;
        Some(transform::mul(model, &node.props.geometric()))
    }

    pub(super) fn weights(&self, skin: &Skin) -> Option<Vec<Vec<(u16, f32)>>> {
        let indices = skin
            .clusters
            .iter()
            .map(|cluster| {
                let link = to_glam(&cluster.bind_to_world);
                if valid(link) && !self.bind_links.get(&cluster.bone)?.abs_diff_eq(link, 1e-3) {
                    return None;
                }
                self.joint_indices.get(&cluster.bone).copied()
            })
            .collect::<Option<Vec<_>>>()?;

        let mut weights = Vec::with_capacity(skin.points());
        for vertex in 0..skin.points() {
            let mut row = BTreeMap::new();
            for influence in skin.influences(vertex) {
                if !influence.weight.is_finite() || influence.weight < 0.0 {
                    return None;
                }
                if influence.weight > 0.0 {
                    *row.entry(indices[influence.cluster as usize]).or_insert(0.0) += influence.weight;
                }
            }
            let total: f64 = row.values().sum();
            if !total.is_finite() {
                return None;
            }
            weights.push(row.into_iter().map(|(joint, w)| (joint, (w / total) as f32)).collect());
        }
        Some(weights)
    }
}

fn valid(m: Mat4) -> bool {
    m.is_finite() && m.determinant().abs() > 1e-12
}

fn to_glam(m: &FbxMatrix) -> Mat4 {
    Mat4::from_cols_array(&std::array::from_fn(|i| m[i % 4][i / 4] as f32))
}

fn read_bind_pose(scene: &Scene) -> BTreeMap<i64, FbxMatrix> {
    let mut result = BTreeMap::new();
    if let Some(objects) = scene.document.tree.top("Objects") {
        for pose in objects.children_named("Pose").filter(|p| p.child_str("Type") == Some("BindPose")) {
            for entry in pose.children_named("PoseNode") {
                let Some(id) = entry.child("Node").and_then(|n| n.value(0)).and_then(fbx_reader::Value::as_i64) else {
                    continue;
                };
                let Some(values) = entry.child_array("Matrix").filter(|values| values.len() == 16) else { continue };
                let frame =
                    std::array::from_fn(|r| std::array::from_fn(|c| values.f64_at(c * 4 + r).unwrap_or(f64::NAN)));
                if valid(to_glam(&frame)) {
                    result.entry(id).or_insert(frame);
                }
            }
        }
    }
    result
}
