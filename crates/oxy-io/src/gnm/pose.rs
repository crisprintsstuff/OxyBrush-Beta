//! World-aligned GNM Head rig. See Google's gnm_common.py for the
//! bind-pose, rotation corrective, hierarchy and linear skinning equations.
use super::{JointFrame, Model, invalid, unicode};
use crate::Result;
use glam::{EulerRot, Mat3, Quat, Vec3};

pub(super) struct Rig {
    joints: [Vec3; 4],
    basis: Vec<[Vec3; 4]>,
    weights: Vec<[f32; 4]>,
    // Archive joint index -> canonical UI index. Keep corrective rows in file order.
    controls: [usize; 4],
    source: Vec<u32>,
    correctives: Vec<f32>,
}

fn contains(model: &Model, name: &str) -> bool {
    model.0.file_names().any(|item| item.is_ok_and(|s| s == name))
}

impl Rig {
    pub(super) fn read(model: &mut Model, identities: usize, source: &[u32]) -> Result<Option<Self>> {
        if !contains(model, "joint_names.npy") {
            return Ok(None);
        }
        if contains(model, "rotation_frame.npy")
            && unicode(&model.array("rotation_frame", "scalar", &[], 32)?)? != "world_aligned"
        {
            return Err(invalid("expected world-aligned Head rotations"));
        }
        // NumPy sizes Unicode fields by the longest name, sometimes padded.
        let (width, names) = (9..=64)
            .find_map(|n| model.array("joint_names", &format!("<U{n}"), &[], 4).ok().map(|b| (4 * n, b)))
            .ok_or_else(|| invalid("missing Head joint names"))?;
        if names.len() != 4 * width {
            return Err(invalid("expected four Head joints"));
        }
        let mut controls = [0; 4];
        for (i, name) in names.chunks_exact(width).enumerate() {
            controls[i] = match unicode(name)?.as_str() {
                "neck" => 0,
                "head" => 1,
                "left_eye" => 2,
                "right_eye" => 3,
                _ => return Err(invalid("unknown Head joint")),
            };
        }
        if !matches!(controls, [0, 1, 2, 3] | [0, 1, 3, 2]) {
            return Err(invalid("invalid Head joint order"));
        }
        let parents: Vec<i64> = match model.array("joint_parent_indices", "<i4", &[], 4) {
            Ok(raw) => raw.as_chunks::<4>().0.iter().map(|&b| i64::from(i32::from_le_bytes(b))).collect(),
            Err(_) => model
                .array("joint_parent_indices", "<i8", &[], 4)?
                .as_chunks::<8>()
                .0
                .iter()
                .map(|&b| i64::from_le_bytes(b))
                .collect(),
        };
        if !matches!(parents.as_slice(), [-1 | 0, 0, 1, 1]) {
            return Err(invalid("invalid Head hierarchy"));
        }

        let rest = model.floats("template_joint_positions", &[3], 4)?;
        let deltas = model.floats("joint_identity_basis", &[4, 3], identities)?;
        let n = source.len();
        let skin = model.floats("skinning_weights", &[n], 4)?;
        if rest.len() != 12 || deltas.len() != identities * 12 || skin.len() != 4 * n {
            return Err(invalid("incomplete Head rig"));
        }
        let row = |r: &[f32]| std::array::from_fn(|i| Vec3::from_slice(&r[3 * i..]));
        let joints = row(&rest);
        let basis = deltas.as_chunks::<12>().0.iter().map(|r| row(r)).collect();
        let mut weights = Vec::with_capacity(n);
        for &v in source {
            let w: [f32; 4] = std::array::from_fn(|j| skin[j * n + v as usize]);
            if w.iter().any(|&x| x < 0.0) || (w.iter().sum::<f32>() - 1.0).abs() > 0.001 {
                return Err(invalid("invalid Head skinning weights"));
            }
            weights.push(w);
        }
        let mut correctives = Vec::new();
        if contains(model, "pose_correctives_regressor.npy") {
            correctives = model.floats("pose_correctives_regressor", &[3 * n], 36)?;
            if correctives.len() != 36 * 3 * n {
                return Err(invalid("incomplete Head pose correctives"));
            }
        }
        Ok(Some(Self { joints, basis, weights, controls, source: source.to_vec(), correctives }))
    }

    pub(super) fn control_weights(&self, rows: &mut [Vec<(u16, f32)>]) {
        for (row, weights) in rows.iter_mut().zip(&self.weights) {
            for (&control, &w) in self.controls.iter().zip(weights) {
                if w > 0. {
                    row.push((control as u16, w));
                }
            }
        }
    }

    pub(super) fn pose(
        &self,
        vertices: &mut [Vec3],
        identity: &[f32],
        degrees: [Vec3; 4],
        translation: Vec3,
    ) -> Result<Vec<JointFrame>> {
        if degrees.iter().any(|a| !a.is_finite() || a.abs().max_element() > 180.0) {
            return Err(invalid("invalid joint angle"));
        }
        let mut pivots = self.joints;
        for (&amount, row) in identity.iter().zip(&self.basis) {
            for (p, delta) in pivots.iter_mut().zip(row) {
                *p += *delta * amount;
            }
        }
        let local = self.controls.map(|control| {
            let v = degrees[control] * (std::f32::consts::PI / 180.0);
            Quat::from_euler(EulerRot::YXZ, v.y, v.x, v.z)
        });
        if !self.correctives.is_empty() {
            for (j, rotation) in local.iter().enumerate() {
                // GNM flattens each (R - I) in row-major order.
                let features = (Mat3::from_quat(*rotation) - Mat3::IDENTITY).transpose().to_cols_array();
                for (k, value) in features.into_iter().enumerate().filter(|(_, v)| *v != 0.0) {
                    let row = &self.correctives[(9 * j + k) * vertices.len() * 3..];
                    for (v, &source) in vertices.iter_mut().zip(&self.source) {
                        *v += Vec3::from_slice(&row[3 * source as usize..]) * value;
                    }
                }
            }
        }
        let mut rotation = local;
        let mut world = pivots;
        for (j, parent) in [(1, 0), (2, 1), (3, 1)] {
            world[j] = world[parent] + rotation[parent] * (pivots[j] - pivots[parent]);
            rotation[j] = rotation[parent] * local[j];
        }
        // Mesh skinning uses archive order. The editor always uses left eye
        // before right eye, even for templates that store the eyes reversed.
        let mut joints = vec![JointFrame { pivot: Vec3::ZERO, axes: Mat3::IDENTITY, parent: None }; 4];
        for (i, &control) in self.controls.iter().enumerate() {
            joints[control] = JointFrame {
                pivot: world[i] + translation,
                axes: Mat3::from_quat(rotation[i]),
                parent: [None, Some(0), Some(1), Some(1)][control],
            };
        }
        if degrees == [Vec3::ZERO; 4] {
            return Ok(joints);
        }
        for (v, weights) in vertices.iter_mut().zip(&self.weights) {
            let mut result = translation;
            for (j, &w) in weights.iter().enumerate() {
                result += (world[j] + rotation[j] * (*v - pivots[j])) * w;
            }
            if !result.is_finite() {
                return Err(invalid("non-finite posed vertex"));
            }
            *v = result;
        }
        Ok(joints)
    }
}
