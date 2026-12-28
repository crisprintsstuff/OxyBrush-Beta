//! GNM Body v4. See Google's README_BODY.md, gnm_common.py and
//! gnm_deformation_rig.py. Bind-frame axes and control order come from the NPZ.
use super::{JointFrame, Model, invalid, unicode};
use crate::Result;
use glam::{Mat3, Quat, Vec3};

const N: usize = 64;
const MAX_SKIN: usize = 88;

struct SkinJoint {
    control: usize,
    driver: Option<usize>,
    fraction: f32,
    weights: Vec<(u32, f32)>,
}

/// Articulated skeleton for the Body template. Helpers never appear as controls.
pub struct BodyRig {
    names: Vec<String>,
    parents: Vec<usize>,
    axes: Vec<Mat3>,
    pivots: Vec<Vec3>,
    basis: Vec<Vec3>,
    skin: Vec<SkinJoint>,
}

fn names(model: &mut Model, key: &str, count: usize) -> Result<Vec<String>> {
    let (width, raw) = (1..=64)
        .find_map(|n| model.array(key, &format!("<U{n}"), &[], count).ok().map(|b| (4 * n, b)))
        .ok_or_else(|| invalid("invalid Body joint names"))?;
    let mut result = Vec::new();
    for row in raw.chunks_exact(width) {
        let s = unicode(row)?;
        if s.is_empty() || s.chars().any(char::is_control) || result.contains(&s) {
            return Err(invalid("empty or duplicate Body joint name"));
        }
        result.push(s);
    }
    if result.len() != count {
        return Err(invalid("wrong Body joint count"));
    }
    Ok(result)
}

fn indices(model: &mut Model, key: &str, count: usize) -> Result<Vec<i64>> {
    let rows: Vec<i64> = match model.array(key, "<i4", &[], count) {
        Ok(raw) => raw.as_chunks::<4>().0.iter().map(|&b| i64::from(i32::from_le_bytes(b))).collect(),
        Err(_) => {
            model.array(key, "<i8", &[], count)?.as_chunks::<8>().0.iter().map(|&b| i64::from_le_bytes(b)).collect()
        }
    };
    if rows.len() != count {
        return Err(invalid("incomplete Body joint indices"));
    }
    Ok(rows)
}

fn skin(model: &mut Model, controls: &[String], source: &[u32]) -> Result<Vec<SkinJoint>> {
    let helpers = model.0.file_names().any(|f| f.is_ok_and(|s| s.starts_with("deformation_rig/")));
    let n = source.len();
    let (follow, drivers, fractions, weights) = if helpers {
        let labels = names(model, "deformation_rig/joint_names", MAX_SKIN)?;
        if labels[..N] != *controls {
            return Err(invalid("Body skin and control names differ"));
        }
        (
            indices(model, "deformation_rig/control_joint_indices", MAX_SKIN)?,
            indices(model, "deformation_rig/twist_driver_indices", MAX_SKIN)?,
            model.floats("deformation_rig/twist_fractions", &[], MAX_SKIN)?,
            model.floats("deformation_rig/skinning_weights", &[n], MAX_SKIN)?,
        )
    } else {
        ((0..N as i64).collect(), vec![-1; N], vec![0.; N], model.floats("skinning_weights", &[n], N)?)
    };
    if fractions.len() != follow.len() || weights.len() != follow.len() * n {
        return Err(invalid("incomplete Body skin"));
    }
    let mut total = vec![0.; n];
    let mut skin = Vec::new();
    for (j, row) in weights.chunks_exact(n).enumerate() {
        let control = follow[j] as usize;
        let driver = drivers[j];
        let fraction = fractions[j];
        if control >= N
            || (j < N && control != j)
            || !(-1..N as i64).contains(&driver)
            || !(0.0..=1.0).contains(&fraction)
        {
            return Err(invalid("invalid Body twist helper"));
        }
        let driver = (driver >= 0).then_some(driver as usize);
        // Store only nonzero influences, in the same spatial order as the mesh.
        let mut weights = Vec::new();
        for (i, &v) in source.iter().enumerate() {
            let w = row[v as usize];
            if w < 0. {
                return Err(invalid("negative Body skin weight"));
            }
            if w != 0. {
                total[i] += w;
                weights.push((i as u32, w));
            }
        }
        skin.push(SkinJoint { control, driver, fraction, weights });
    }
    if total.iter().any(|&sum| (sum - 1.).abs() > 0.001) {
        return Err(invalid("invalid Body skin weights"));
    }
    Ok(skin)
}

impl BodyRig {
    pub(super) fn read(model: &mut Model, identities: usize, source: &[u32]) -> Result<Option<Self>> {
        if !model.0.file_names().any(|f| f.is_ok_and(|s| s == "joint_names.npy")) {
            return Ok(None);
        }
        if unicode(&model.array("rotation_frame", "scalar", &[], 32)?)? != "bone_aligned" {
            return Err(invalid("expected bone-aligned Body rotations"));
        }
        let names = names(model, "joint_names", N)?;
        let mut parents = indices(model, "joint_parent_indices", N)?;
        if names[0] != "hips" || !matches!(parents[0], -1 | 0) {
            return Err(invalid("invalid Body root"));
        }
        parents[0] = 0;
        if parents.iter().enumerate().skip(1).any(|(i, &p)| p < 0 || p as usize >= i) {
            return Err(invalid("invalid Body hierarchy"));
        }
        let parents = parents.into_iter().map(|p| p as usize).collect();
        let rest = model.floats("template_joint_positions", &[3], N)?;
        let basis = model.floats("joint_identity_basis", &[N, 3], identities)?;
        let frames = model.floats("bone_aligned_template_joint_orientations", &[3, 3], N)?;
        if rest.len() != 3 * N || basis.len() != identities * N * 3 || frames.len() != 9 * N {
            return Err(invalid("incomplete Body bind data"));
        }
        let pivots = rest.as_chunks::<3>().0.iter().copied().map(Vec3::from_array).collect();
        let basis = basis.as_chunks::<3>().0.iter().copied().map(Vec3::from_array).collect();
        let mut axes = Vec::new();
        for frame in frames.as_chunks::<9>().0 {
            let m = Mat3::from_cols_array(frame).transpose();
            if !(m.transpose() * m).abs_diff_eq(Mat3::IDENTITY, 0.001) || (m.determinant() - 1.).abs() > 0.001 {
                return Err(invalid("invalid Body bone axes"));
            }
            axes.push(m);
        }
        let skin = skin(model, &names, source)?;
        Ok(Some(Self { names, parents, axes, pivots, basis, skin }))
    }

    /// The archive order also indexes the pose vectors stored in a project.
    pub fn joint_names(&self) -> &[String] {
        &self.names
    }

    /// Reflect an axial vector across X in bind space, then convert to the
    /// opposite joint's own axes. Midline joints have no partner.
    pub fn mirrored(&self, index: usize, degrees: Vec3) -> Option<(usize, Vec3)> {
        let name = self.names.get(index)?;
        let opposite = if let Some(tail) = name.strip_prefix("left_") {
            format!("right_{tail}")
        } else {
            format!("left_{}", name.strip_prefix("right_")?)
        };
        let other = self.names.iter().position(|s| s == &opposite)?;
        let v = (self.axes[index] * degrees) * Vec3::new(1., -1., -1.);
        Some((other, (self.axes[other].transpose() * v).clamp_length_max(180.)))
    }

    pub(super) fn translate(&mut self, delta: Vec3) {
        for p in &mut self.pivots {
            *p += delta;
        }
    }

    // Fold twist helpers onto their owning controls after evaluating the pose.
    pub(super) fn control_weights(&self, rows: &mut [Vec<(u16, f32)>]) {
        for joint in &self.skin {
            let id = joint.control as u16;
            for &(i, w) in &joint.weights {
                let row = &mut rows[i as usize];
                if let Some((_, weight)) = row.iter_mut().find(|(j, _)| *j == id) {
                    *weight += w;
                } else {
                    row.push((id, w));
                }
            }
        }
    }

    pub(super) fn pose(
        &self,
        vertices: &mut [Vec3],
        identity: &[f32],
        degrees: &[Vec3; N],
        translation: Vec3,
    ) -> Result<Vec<JointFrame>> {
        if degrees.iter().any(|v| !v.is_finite() || v.length() > 180.001) {
            return Err(invalid("invalid Body joint angle"));
        }
        let mut bind = self.pivots.clone();
        for (row, &w) in self.basis.as_chunks::<N>().0.iter().zip(identity) {
            if w != 0. {
                for (p, delta) in bind.iter_mut().zip(row) {
                    *p += *delta * w;
                }
            }
        }
        let mut world = bind.clone();
        let radians = std::f32::consts::PI / 180.;
        let local: [Quat; N] = std::array::from_fn(|i| Quat::from_scaled_axis(self.axes[i] * degrees[i] * radians));
        let mut rotation = local;
        for i in 1..N {
            let p = self.parents[i];
            world[i] = world[p] + rotation[p] * (bind[i] - bind[p]);
            rotation[i] = rotation[p] * local[i];
        }

        let joints = (0..N)
            .map(|i| JointFrame {
                pivot: world[i] + translation,
                axes: Mat3::from_quat(rotation[i]) * self.axes[i],
                parent: (i != 0).then_some(self.parents[i]),
            })
            .collect();
        if degrees.iter().all(|&v| v == Vec3::ZERO) {
            return Ok(joints);
        }

        // Keep the full control transform for descendants. Only the skin
        // receives the fractional twist (or the proximal twist removal).
        let mut result = vec![translation; vertices.len()];
        for joint in &self.skin {
            let j = joint.control;
            let mut r = rotation[j];
            if let Some(driver) = joint.driver {
                let axis = self.axes[j].z_axis.normalize();
                let q = local[driver];
                let twist = 2. * q.xyz().dot(axis).atan2(q.w);
                let scale = if driver == j { joint.fraction - 1. } else { joint.fraction };
                r *= Quat::from_axis_angle(axis, scale * twist);
            }
            for &(v, w) in &joint.weights {
                let i = v as usize;
                result[i] += (world[j] + r * (vertices[i] - bind[j])) * w;
            }
        }
        if !result.iter().all(|p| p.is_finite()) {
            return Err(invalid("non-finite Body pose"));
        }
        vertices.copy_from_slice(&result);
        Ok(joints)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gnm::Shape;
    use std::path::Path;

    #[test]
    fn gnm_body_local_mirroring_hierarchy_and_fractional_twist() {
        let path = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/gnm_body_card.npz"));
        let shape = Shape::read(path).unwrap();
        let rig = shape.body_rig().unwrap();
        assert_eq!(rig.joint_names().len(), 64);
        assert_eq!(rig.mirrored(0, Vec3::Y), None);
        let offset = Vec3::new(3., -2., 0.5);
        let mut weights = vec![0.; shape.channels().len()];
        let bind = shape.evaluate_at(&weights, offset).unwrap();
        let mut pose = [Vec3::ZERO; N];
        let neutral = shape.evaluate_body_at(&weights, offset, &pose).unwrap();
        assert_eq!(neutral.to_data(), bind.to_data());

        // Right axes are turned 90 degrees relative to left in this archive.
        pose[1] = Vec3::X * 90.;
        let (other, paired) = rig.mirrored(1, pose[1]).unwrap();
        assert_eq!(other, 4);
        assert_eq!(paired, -Vec3::Y * 90.);
        assert_eq!(rig.mirrored(other, paired), Some((1, pose[1])));
        pose[other] = paired;
        let bent = shape.evaluate_body_at(&weights, offset, &pose).unwrap();
        let (preview, joints) = shape.evaluate_with_joints(&weights, offset, [Vec3::ZERO; 4], &pose).unwrap();
        assert_eq!(preview.to_data(), bent.to_data());
        assert_eq!(joints.len(), 64);
        assert_eq!(joints[3].parent, Some(2));
        assert!(joints[3].pivot.abs_diff_eq(offset + Vec3::new(2., 0., 1.), 1e-5));
        assert!(joints[2].axes.y_axis.abs_diff_eq(Vec3::Z, 1e-5));
        assert!(joints[4].axes.x_axis.abs_diff_eq(Vec3::Z, 1e-5));
        let index = |source| bind.source_vertices().iter().position(|&v| v == source).unwrap();
        for (source, x) in [(2, 2.), (6, -2.)] {
            assert!((bent.positions[index(source)] - offset - Vec3::new(x, 0., 1.)).length() < 1e-5);
        }
        // A local elbow bend acts before the parent arm rotation.
        pose[2] = Vec3::Z * 90.;
        let elbow = shape.evaluate_body_at(&weights, offset, &pose).unwrap();
        assert!((elbow.positions[index(2)] - offset - Vec3::X).length() < 1e-5);
        assert_eq!(elbow.positions[index(6)], bent.positions[index(6)]);

        pose.fill(Vec3::ZERO);
        pose[1] = Vec3::Z * 90.;
        weights[0] = 0.5;
        let twisted = shape.evaluate_body_at(&weights, offset, &pose).unwrap();
        let d = 0.875 * std::f32::consts::FRAC_1_SQRT_2;
        let expected = Vec3::new(1.125 + d, d, 0.);
        assert!((twisted.positions[index(1)] - offset - expected).length() < 1e-5);
        assert!((twisted.positions[index(3)] - bind.positions[index(3)]).length() < 1e-5);
        assert_eq!(twisted.uvs(), bind.uvs());
        assert_eq!(twisted.groups(), bind.groups());
        assert_eq!(twisted.quad_diagonals_ref(), bind.quad_diagonals_ref());
        pose[1] = Vec3::splat(150.);
        assert!(shape.evaluate_body_at(&weights, offset, &pose).is_err());
        pose[1] = Vec3::NAN;
        assert!(shape.evaluate_body_at(&weights, offset, &pose).is_err());
    }
}
