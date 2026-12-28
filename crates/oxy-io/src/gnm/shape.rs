//! GNM bind-pose deformation, following gnm_common.vertex_positions_bind_pose.
use super::{JointFrame, Model, invalid, open_file, unicode};
use crate::Result;
use glam::Vec3;
use oxy_mesh::Mesh;
use std::{io::Read, ops::RangeInclusive, path::Path};

/// One coefficient in the archive's original order and native units.
pub struct Channel {
    pub name: String,
    pub range: RangeInclusive<f32>,
    offsets: Vec<(u32, Vec3)>,
}

impl Channel {
    /// Nonzero displacements for one unit of this control, sorted in
    /// Shape::template().positions order. These are bind-space offsets.
    pub fn offsets(&self) -> &[(u32, Vec3)] {
        &self.offsets
    }
}

/// Immutable local basis data. Identity channels precede expression channels.
pub struct Shape {
    template: Mesh,
    channels: Vec<Channel>,
    identity_count: usize,
    rig: Option<super::pose::Rig>,
    body: Option<super::BodyRig>,
    face: Option<Vec<[f64; 4]>>,
}

impl Shape {
    /// Read the local archive on a worker. No model data is needed after apply.
    pub fn read(path: &Path) -> Result<Self> {
        Self::read_file(std::fs::File::open(path)?)
    }

    /// Use the same file handle that the caller verified against a saved recipe.
    pub fn read_file(file: std::fs::File) -> Result<Self> {
        let (mut model, template, variant) = open_file(file)?;
        let (identity_width, expression_width) = match variant.as_str() {
            "body" => (24, 21),
            "openxr_head" => (9, 22),
            _ => (9, 21),
        };
        let mut channels: Vec<Channel> = Vec::new();
        let mut identity_count = 0;
        for (name, width, basis) in [
            ("identity_names", identity_width, "vertex_identity_basis"),
            ("expression_names", expression_width, "expression_basis"),
        ] {
            let names = model.array(name, &format!("<U{width}"), &[], 384)?;
            let start = channels.len();
            for raw in names.chunks_exact(width * 4) {
                let label = unicode(raw)?;
                if label.is_empty()
                    || label.chars().any(char::is_control)
                    || channels[start..].iter().any(|c| c.name == label)
                {
                    return Err(invalid("invalid or duplicate coefficient name"));
                }
                let range =
                    if variant == "openxr_head" && basis == "expression_basis" { 0.0..=1.0 } else { -3.0..=3.0 };
                channels.push(Channel { name: label, range, offsets: Vec::new() });
            }
            let rows = &mut channels[start..];
            if start == 0 {
                identity_count = rows.len();
            }
            if start == 0 && variant == "body" {
                skeletal_ranges(&mut model, rows)?;
            }
            read_basis(&mut model, basis, template.source_vertices(), rows)?;
        }
        let source = template.source_vertices();
        let (rig, body) = if variant == "body" {
            (None, super::BodyRig::read(&mut model, identity_count, source)?)
        } else {
            (super::pose::Rig::read(&mut model, identity_count, source)?, None)
        };
        let face = face_metrics(&mut model, source, &channels[..identity_count])?;
        Ok(Self { template, channels, identity_count, rig, body, face })
    }

    pub fn channels(&self) -> &[Channel] {
        &self.channels
    }
    /// Per identity coefficient, changes in cheek width, eye spacing,
    /// nose projection and chin length in bind-space millimetres.
    pub fn face_responses(&self) -> Option<&[[f64; 4]]> {
        self.face.as_deref()
    }
    pub fn identity_count(&self) -> usize {
        self.identity_count
    }
    pub fn template(&self) -> &Mesh {
        &self.template
    }

    /// Translate the neutral pose once when placing a new piece in an existing scene.
    pub fn translate(&mut self, delta: Vec3) -> Result<()> {
        if !delta.is_finite() {
            return Err(invalid("invalid placement"));
        }
        for p in &mut self.template.positions {
            *p += delta;
        }
        if let Some(body) = &mut self.body {
            body.translate(delta);
        }
        self.template.refresh_positions();
        Ok(())
    }

    /// Rebuild from neutral on each evaluation, so resetting any combination
    /// of controls never accumulates floating point drift.
    pub fn evaluate(&self, weights: &[f32]) -> Result<Mesh> {
        self.evaluate_at(weights, Vec3::ZERO)
    }

    /// Apply placement before deformation in the same order as the original preview.
    pub fn evaluate_at(&self, weights: &[f32], translation: Vec3) -> Result<Mesh> {
        let mut mesh = self.bind(weights, translation)?;
        mesh.refresh_positions();
        Ok(mesh)
    }

    pub fn supports_head_pose(&self) -> bool {
        self.rig.is_some()
    }

    pub fn body_rig(&self) -> Option<&super::BodyRig> {
        self.body.as_ref()
    }

    /// Body rotation vectors in bone-aligned degrees, in joint_names() order.
    /// Zero rotations follow the original bind evaluation exactly.
    pub fn evaluate_body_at(&self, weights: &[f32], translation: Vec3, degrees: &[Vec3; 64]) -> Result<Mesh> {
        if self.body.is_none() {
            return Err(invalid("this template has no Body rig"));
        }
        if degrees.iter().all(|&v| v == Vec3::ZERO) {
            return self.evaluate_at(weights, translation);
        }
        Ok(self.evaluate_with_joints(weights, translation, [Vec3::ZERO; 4], degrees)?.0)
    }

    /// Joint order is neck, head, left eye, right eye. XYZ degrees, Y-X-Z Euler order.
    pub fn evaluate_posed_at(&self, weights: &[f32], translation: Vec3, degrees: [Vec3; 4]) -> Result<Mesh> {
        if degrees == [Vec3::ZERO; 4] {
            return self.evaluate_at(weights, translation);
        }
        Ok(self.evaluate_with_joints(weights, translation, degrees, &[Vec3::ZERO; 64])?.0)
    }

    /// Return the posed mesh and its matching control frames. Supply zero
    /// rotations for the unused rig. Body uses joint_names() order, Head
    /// uses the canonical order of evaluate_posed_at. Unrigged shapes return
    /// no frames. At rest, retain the exact original placement arithmetic.
    pub fn evaluate_with_joints(
        &self,
        weights: &[f32],
        translation: Vec3,
        head: [Vec3; 4],
        body: &[Vec3; 64],
    ) -> Result<(Mesh, Vec<JointFrame>)> {
        let posed_head = head != [Vec3::ZERO; 4];
        let posed_body = body.iter().any(|&v| v != Vec3::ZERO);
        if (posed_head && self.rig.is_none()) || (posed_body && self.body.is_none()) {
            return Err(invalid("pose does not match the template rig"));
        }
        let placement = if posed_head || posed_body { Vec3::ZERO } else { translation };
        let mut mesh = self.bind(weights, placement)?;
        let identity = &weights[..self.identity_count];
        let joints = if let Some(rig) = &self.body {
            rig.pose(&mut mesh.positions, identity, body, translation)?
        } else if let Some(rig) = &self.rig {
            rig.pose(&mut mesh.positions, identity, head, translation)?
        } else {
            Vec::new()
        };
        mesh.refresh_positions();
        Ok((mesh, joints))
    }

    /// Export the current evaluated shape as a new linear skin bind pose.
    /// Pose correctives and fractional twist are baked into this snapshot.
    pub fn export_rigged_fbx(
        &self,
        path: &Path,
        weights: &[f32],
        translation: Vec3,
        head: [Vec3; 4],
        body: &[Vec3; 64],
    ) -> Result<crate::ExportStats> {
        use oxy_mesh::rig::{BindJoint, Rig};
        let (mesh, joints) = self.evaluate_with_joints(weights, translation, head, body)?;
        let mut rows = vec![Vec::new(); mesh.vertex_count()];
        let names = if let Some(rig) = &self.body {
            rig.control_weights(&mut rows);
            rig.joint_names().to_vec()
        } else if let Some(rig) = &self.rig {
            rig.control_weights(&mut rows);
            ["neck", "head", "left_eye", "right_eye"].map(String::from).to_vec()
        } else {
            return Err(invalid("no skeleton on this template"));
        };
        let bind: Vec<_> = joints
            .into_iter()
            .zip(names)
            .map(|(joint, name)| BindJoint {
                name,
                parent: joint.parent,
                frame: glam::Mat4::from_mat3_translation(joint.axes, joint.pivot),
            })
            .collect();
        // GNM skin weights are already in live mesh order. Rig takes
        // source order and tighter normalization than the archive.
        let mut source = vec![Vec::new(); rows.len()];
        for (mut row, &id) in rows.into_iter().zip(mesh.source_vertices()) {
            let sum = row.iter().map(|&(_, w)| w).sum::<f32>();
            for (_, w) in &mut row {
                *w /= sum;
            }
            source[id as usize] = row;
        }
        let skin = Rig::from_bind_joints(&bind)
            .and_then(|rig| rig.with_source_weights(&source, &mesh))
            .ok_or_else(|| invalid("cannot bind the template skin"))?;
        crate::export_fbx(
            path,
            &[crate::FbxExportPiece { name: "OxyForm", mesh: &mesh, rig: Some(&skin) }],
            "OxyForm Rig",
        )
    }

    fn bind(&self, weights: &[f32], translation: Vec3) -> Result<Mesh> {
        if !translation.is_finite() {
            return Err(invalid("invalid placement"));
        }
        if weights.len() != self.channels.len() {
            return Err(invalid("wrong coefficient count"));
        }
        let mut mesh = self.template.clone();
        if translation != Vec3::ZERO {
            for point in &mut mesh.positions {
                *point += translation;
            }
        }
        for (channel, &weight) in self.channels.iter().zip(weights) {
            if !channel.range.contains(&weight) {
                return Err(invalid("coefficient outside slider range"));
            }
            if weight == 0.0 {
                continue;
            }
            for &(i, d) in &channel.offsets {
                mesh.positions[i as usize] += weight * d;
            }
        }
        Ok(mesh)
    }
}

// Per-bone controls are length ratios, unlike standard deviation PCA weights.
// The columns of the mapping follow skel_* in identity_names order.
fn skeletal_ranges(model: &mut Model, rows: &mut [Channel]) -> Result<()> {
    let bones: Vec<_> = rows.iter_mut().filter(|r| r.name.starts_with("skel_")).collect();
    let n = bones.len();
    if n != 61 {
        return Err(invalid("expected 61 skeletal components"));
    }
    let map = model.floats("skeletal_pca_mapping", &[n], n)?;
    if map.len() != n * n {
        return Err(invalid("incomplete skeletal mapping"));
    }
    for (i, bone) in bones.into_iter().enumerate() {
        let limit = 3.0 * map[i..].iter().step_by(n).map(|x| x * x).sum::<f32>().sqrt();
        if !(limit > 0.0 && limit <= 3.0) {
            return Err(invalid("invalid skeletal scale"));
        }
        bone.range = -limit..=limit;
    }
    Ok(())
}

// Stream one displacement field at a time. Mouth and eye coefficients
// mostly contain exact zeros, especially on Body. Keep only affected points.
fn read_basis(model: &mut Model, name: &str, source: &[u32], rows: &mut [Channel]) -> Result<()> {
    let n = source.len();
    if n == 0 || n > 40_000 || source.iter().any(|&s| s as usize >= n) {
        return Err(invalid("too many vertices for parametric preview"));
    }
    let (mut reader, size) = model.reader(name, "<f4", &[n, 3], rows.len())?;
    if size != rows.len() * n * 12 {
        return Err(invalid("coefficient and basis counts differ"));
    }
    let mut buf = vec![0; n * 12];
    for row in rows {
        reader.read_exact(&mut buf)?;
        let vectors = buf.as_chunks::<12>().0;
        for (i, &s) in source.iter().enumerate() {
            let v = vectors[s as usize].as_chunks::<4>().0;
            let d = Vec3::new(f32::from_le_bytes(v[0]), f32::from_le_bytes(v[1]), f32::from_le_bytes(v[2]));
            if !d.is_finite() || d.abs().max_element() > 1.0 {
                return Err(invalid("invalid displacement vector"));
            }
            if d != Vec3::ZERO {
                row.offsets.push((i as u32, d));
            }
        }
        row.offsets.shrink_to_fit();
    }
    if reader.read(&mut [0])? != 0 {
        return Err(invalid("trailing displacement data"));
    }
    Ok(())
}

// Project identity offsets onto named region centroids in bind space.
// The Body and Head archives use different group indices.
fn face_metrics(model: &mut Model, source: &[u32], channels: &[Channel]) -> Result<Option<Vec<[f64; 4]>>> {
    let labels = model.array("vertex_group_names", "<U32", &[], 128)?;
    let labels = labels.as_chunks::<128>().0.iter().map(|s| unicode(s)).collect::<Result<Vec<_>>>()?;
    let names = [
        "left_cheek_region",
        "right_cheek_region",
        "left_eye",
        "right_eye",
        "nose_region",
        "upper_lip_region",
        "chin_region",
    ];
    let Some(indices) = names.iter().map(|name| labels.iter().position(|s| s == name)).collect::<Option<Vec<_>>>()
    else {
        return Ok(None);
    };
    let n = source.len();
    let rows = model.floats("vertex_groups", &[n], labels.len())?;
    if rows.len() != labels.len() * n {
        return Ok(None);
    }
    let mut centers = Vec::new();
    for index in indices {
        let weights = &rows[index * n..(index + 1) * n];
        let sum = weights.iter().map(|&w| w as f64).sum::<f64>();
        if sum <= 0. || weights.iter().any(|&w| w < 0.) {
            return Ok(None);
        }
        centers.push(source.iter().map(|&v| weights[v as usize] as f64 * 1000. / sum).collect::<Vec<_>>());
    }
    Ok(Some(
        channels
            .iter()
            .map(|channel| {
                if !(channel.name.starts_with("head_") || channel.name.starts_with("face_")) {
                    return [0.; 4];
                }
                let mut response = [0.; 4];
                for &(i, p) in channel.offsets() {
                    let w = |j: usize| centers[j][i as usize];
                    response[0] += (w(0) - w(1)) * p.x as f64;
                    response[1] += (w(2) - w(3)) * p.x as f64;
                    response[2] += (w(4) - (w(0) + w(1)) * 0.5) * p.z as f64;
                    response[3] += (w(5) - w(6)) * p.y as f64;
                }
                response
            })
            .collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn check_skin(root: &Path, file: &str) {
        let shape = Shape::read(&root.join(file)).unwrap();
        let mut weights = vec![0.; shape.channels().len()];
        weights[shape.identity_count()] = 0.25;
        let mut head = [Vec3::ZERO; 4];
        let mut body = [Vec3::ZERO; 64];
        if shape.body_rig().is_some() {
            body[1] = Vec3::Z * 12.;
        } else {
            head[1] = Vec3::Y * 10.;
            head[2] = Vec3::X * 6.;
        }
        let translation = Vec3::new(1., 0.5, -0.2);
        let (mesh, joints) = shape.evaluate_with_joints(&weights, translation, head, &body).unwrap();
        let path = std::env::temp_dir().join(format!("oxyform-{}-{file}.fbx", std::process::id()));
        let stats = shape.export_rigged_fbx(&path, &weights, translation, head, &body).unwrap();
        assert_eq!(stats.triangles, mesh.triangle_count());
        let mut imported = crate::import_fbx_rigs(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        assert!(imported.warnings.is_empty(), "{:?}", imported.warnings);
        let piece = imported.pieces.pop().unwrap();
        let rig = piece.rig.unwrap();
        let hierarchy = rig.joints();
        assert_eq!(hierarchy.len(), joints.len());
        let mut rows = vec![Vec::new(); mesh.vertex_count()];
        let names = if let Some(body) = &shape.body {
            body.control_weights(&mut rows);
            body.joint_names().to_vec()
        } else {
            shape.rig.as_ref().unwrap().control_weights(&mut rows);
            ["neck", "head", "left_eye", "right_eye"].map(String::from).to_vec()
        };
        let order: Vec<_> = names.iter().map(|n| rig.names().position(|v| v == n).unwrap()).collect();
        for (i, j) in joints.iter().enumerate() {
            assert_eq!(hierarchy[order[i]].1, j.parent.map(|id| order[id]));
            let frame = glam::Mat4::from_mat3_translation(j.axes, j.pivot);
            assert!(rig.joint_frame(order[i]).unwrap().abs_diff_eq(frame, 3e-5), "{file} joint {i}");
        }
        let skin = rig.mesh_weights(&piece.mesh).unwrap();
        assert!(skin.iter().all(|row| !row.is_empty()));
        assert_eq!(piece.mesh.has_uvs(), mesh.has_uvs());
        assert_eq!(mesh.vertex_count(), piece.mesh.vertex_count());
        let geometry = crate::scene::visible_fbx_geometry("preview", &mesh, true);
        let source = geometry.source.unwrap();
        for ((&i, &p), row) in piece.mesh.source_vertices().iter().zip(&piece.mesh.positions).zip(skin) {
            let v = source[i as usize] as usize;
            assert!(mesh.positions[v].abs_diff_eq(p, 2e-5), "{file} vertex {v}");
            let sum = rows[v].iter().map(|&(_, w)| w).sum::<f32>();
            for &(id, w) in &rows[v] {
                let found = row.iter().find(|&&(j, _)| j as usize == order[id as usize]).map_or(0., |r| r.1);
                assert!((found - w / sum).abs() < 1e-5, "{file} joint {id}, vertex {v}");
            }
        }
        if mesh.has_uvs() {
            let mut uv = std::collections::HashSet::new();
            for (tri, corners) in mesh.triangles.iter().zip(mesh.uvs()) {
                for (&v, p) in tri.iter().zip(corners) {
                    uv.insert((v, p.to_array().map(f32::to_bits)));
                }
            }
            for (tri, corners) in piece.mesh.triangles.iter().zip(piece.mesh.uvs()) {
                for (&v, p) in tri.iter().zip(corners) {
                    let original = source[piece.mesh.source_vertices()[v as usize] as usize];
                    assert!(uv.contains(&(original, p.to_array().map(f32::to_bits))));
                }
            }
        }
    }

    #[test]
    fn gnm_fbx_rigged_cards() {
        let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data"));
        for file in ["gnm_card.npz", "gnm_body_card.npz"] {
            check_skin(root, file);
        }
    }

    #[test]
    #[ignore = "requires Google v4 templates"]
    fn gnm_fbx_rigged_templates() {
        let root = std::path::PathBuf::from(std::env::var_os("OXY_GNM_DIR").unwrap());
        for file in ["gnm_head.npz", "gnm_openxr_head.npz", "gnm_body.npz"] {
            check_skin(&root, file);
        }
    }

    #[test]
    fn gnm_pose_uses_identity_pivots_parent_rotations_and_named_eye_weights() {
        let path = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/gnm_card.npz"));
        let shape = Shape::read(path).unwrap();
        assert!(shape.face_responses().is_none());
        assert!(shape.supports_head_pose());
        let offset = Vec3::new(2., 0., -1.);
        let weights = [2., -1., 0.5];
        let bind = shape.evaluate_at(&weights, offset).unwrap();
        let neutral = [Vec3::ZERO; 4];
        let flat = shape.evaluate_posed_at(&weights, offset, neutral).unwrap();
        assert_eq!(bind.to_data(), flat.to_data());
        let quarter = Vec3::Z * 90.;
        let angles = [quarter, -quarter, Vec3::Y * 90., Vec3::ZERO];
        let mesh = shape.evaluate_posed_at(&weights, offset, angles).unwrap();
        let (preview, joints) = shape.evaluate_with_joints(&weights, offset, angles, &[Vec3::ZERO; 64]).unwrap();
        assert_eq!(preview.to_data(), mesh.to_data());
        assert_eq!(joints.len(), 4);
        assert_eq!(joints[2].parent, Some(1));
        assert!(joints[2].pivot.abs_diff_eq(offset + Vec3::new(-1., 0.25, 0.), 1e-5));
        assert!(joints[3].pivot.abs_diff_eq(offset + Vec3::new(0., 0.25, 0.), 1e-5));
        assert!(joints[2].axes.z_axis.abs_diff_eq(Vec3::X, 1e-5));
        assert!(joints[3].axes.z_axis.abs_diff_eq(Vec3::Z, 1e-5));
        // The neck turns the identity-adjusted head pivot (.25, 1, 0)
        // to (-1, .25, 0). The inverse head rotation cancels the turn.
        let shift = Vec3::new(-1.25, -0.75, 0.);
        for (i, &v) in shape.template().source_vertices().iter().enumerate() {
            let point = bind.positions[i] - offset;
            let neck = Vec3::new(-point.y, point.x, point.z);
            let head = point + shift;
            let expected = match v {
                0 => neck,
                3 => (head + neck) * 0.5,
                6 | 7 => Vec3::new(-1. + point.z, head.y, 0.25 - point.x),
                _ => head,
            };
            assert!((mesh.positions[i] - offset - expected).length() < 1e-5);
        }
        assert_eq!(mesh.uvs(), bind.uvs());
        assert_eq!(mesh.groups(), bind.groups());
        assert_eq!(mesh.quad_diagonals_ref(), bind.quad_diagonals_ref());
        let mut bad = neutral;
        bad[3].x = f32::NAN;
        assert!(shape.evaluate_posed_at(&weights, offset, bad).is_err());
    }

    #[test]
    fn gnm_weights_follow_source_indices_and_only_change_positions() {
        let shape = Shape::read(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/gnm_card.npz"))).unwrap();
        assert_eq!(shape.identity_count(), 2);
        assert_eq!(shape.channels()[2].name, "lower_face_region_000");
        let neutral = shape.template();
        let mut reconstructed = neutral.positions.clone();
        for (channel, weight) in shape.channels().iter().zip([2., -1., -1.]) {
            assert!(channel.offsets().windows(2).all(|pair| pair[0].0 < pair[1].0));
            for &(index, delta) in channel.offsets() {
                reconstructed[index as usize] += delta * weight;
            }
        }
        let edited = shape.evaluate(&[2., -1., -1.]).unwrap();
        assert_eq!(reconstructed, edited.positions);
        for (i, &source) in neutral.source_vertices().iter().enumerate() {
            let delta = match source {
                0 => Vec3::X * 0.1875,
                5 => Vec3::Y * 0.125,
                _ => Vec3::ZERO,
            };
            assert_eq!(edited.positions[i], neutral.positions[i] + delta);
        }
        assert_eq!(edited.uvs(), neutral.uvs());
        assert_eq!(edited.groups(), neutral.groups());
        assert_eq!(edited.quad_diagonals_ref(), neutral.quad_diagonals_ref());
        assert_eq!(shape.evaluate(&[0.; 3]).unwrap().to_data(), neutral.to_data());
        for bad in [&[1.][..], &[4., 0., 0.], &[0., f32::NAN, 0.], &[0., 0., f32::INFINITY]] {
            assert!(shape.evaluate(bad).is_err());
        }
    }
}
