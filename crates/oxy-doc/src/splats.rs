//! A project-owned Gaussian scan and its independent placement.

use glam::{Affine3A, EulerRot, Quat, Vec3};
use oxy_mesh::{
    Aabb, Mesh,
    fur::topology_signature,
    splat::{BindingData, FREE_SPLAT, Gaussian, MAX_SPLATS},
};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplatPlacement {
    pub offset: Vec3,
    pub rotation_degrees: Vec3,
    pub scale: f32,
    pub opacity: f32,
    pub crop: Vec3,
    /// Position of the crop within the remaining room on each axis, from -1 to 1.
    pub crop_offset: Vec3,
    pub visible: bool,
}

impl Default for SplatPlacement {
    fn default() -> Self {
        Self {
            offset: Vec3::ZERO,
            rotation_degrees: Vec3::ZERO,
            scale: 1.0,
            opacity: 1.0,
            crop: Vec3::ONE,
            crop_offset: Vec3::ZERO,
            visible: true,
        }
    }
}

impl SplatPlacement {
    pub fn rotation(self) -> Quat {
        let a = self.rotation_degrees * std::f32::consts::PI / 180.0;
        Quat::from_euler(EulerRot::XYZ, a.x, a.y, a.z)
    }

    pub fn valid(self) -> bool {
        self.offset.is_finite()
            && self.offset.abs().max_element() <= 1e8
            && self.rotation_degrees.is_finite()
            && self.rotation_degrees.abs().max_element() <= 360.0
            && (0.0001..=10_000.0).contains(&self.scale)
            && (0.0..=1.0).contains(&self.opacity)
            && self.crop.cmpge(Vec3::ZERO).all()
            && self.crop.cmple(Vec3::ONE).all()
            && self.crop_offset.is_finite()
            && self.crop_offset.abs().cmple(Vec3::ONE).all()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SplatReference {
    pub name: String,
    pub points: Arc<[Gaussian]>,
    pub bounds: Aabb,
    pub placement: SplatPlacement,
    pub binding: Option<SplatBinding>,
}

impl SplatReference {
    pub fn new(name: String, points: Vec<Gaussian>) -> Option<Self> {
        if !(1..=MAX_SPLATS).contains(&points.len()) || !points.iter().all(|s| s.valid()) {
            return None;
        }
        let bounds = Aabb::from_points(points.iter().map(|s| s.center));
        Some(Self {
            name: name.chars().take(128).collect(),
            points: points.into(),
            bounds,
            placement: SplatPlacement::default(),
            binding: None,
        })
    }

    pub fn center(&self) -> Vec3 {
        self.bounds.center() + self.placement.offset
    }

    pub fn to_world(&self) -> Affine3A {
        let placement = self.placement;
        Affine3A::from_scale_rotation_translation(Vec3::splat(placement.scale), placement.rotation(), self.center())
    }

    /// Crop in scan space, relative to the scan's untransformed center.
    pub fn crop_bounds(&self, p: SplatPlacement) -> Aabb {
        let full_half = self.bounds.extent() * 0.5;
        let center = full_half * (Vec3::ONE - p.crop) * p.crop_offset;
        let half = full_half * p.crop;
        // Include samples on a crop plane despite rounding the two bounds.
        let epsilon = full_half * 2e-6;
        Aabb { min: center - half - epsilon, max: center + half + epsilon }
    }

    pub fn world_bounds(&self) -> Aabb {
        let p = self.placement;
        let crop = self.crop_bounds(p);
        let rotation = p.rotation();
        let center = self.center() + rotation * (crop.center() * p.scale);
        let half = crop.extent() * (p.scale * 0.5);
        Aabb::from_points((0..8).map(|i| {
            let sign = |axis| if i & (1 << axis) == 0 { -1.0 } else { 1.0 };
            center + rotation * (half * Vec3::new(sign(0), sign(1), sign(2)))
        }))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SplatBinding {
    /// Piece ID in a live scene, or piece index in serialized SceneData.
    pub target: u64,
    pub signature: u64,
    /// Identifies the runtime topology. File readers resolve this on load.
    pub topology: u64,
    pub data: Arc<BindingData>,
}

impl SplatBinding {
    pub fn matches(&self, mesh: &Mesh) -> bool {
        self.topology == mesh.topology_version() && self.data.rest.len() == mesh.vertex_count()
    }

    pub(super) fn matches_file_mesh(&self, mesh: &oxy_mesh::MeshData) -> bool {
        self.data.rest.len() == mesh.positions.len()
            && self.signature == topology_signature(mesh.positions.len(), &mesh.triangles)
    }

    pub(super) fn restore(mut self, piece: &crate::Piece) -> Option<Self> {
        let mesh = &piece.mesh;
        if piece.multires.is_some() || self.data.rest.len() != mesh.vertex_count() {
            return None;
        }
        let mut old_to_new = vec![u32::MAX; self.data.rest.len()];
        let rest: Vec<_> = mesh
            .source_vertices()
            .iter()
            .enumerate()
            .map(|(new, &old)| {
                let previous = old_to_new.get_mut(old as usize)?;
                if *previous != u32::MAX {
                    return None;
                }
                *previous = new as u32;
                self.data.rest.get(old as usize).copied()
            })
            .collect::<Option<_>>()?;
        let data = Arc::make_mut(&mut self.data);
        for anchor in &mut data.anchors {
            if anchor.triangle != FREE_SPLAT {
                anchor.triangle = anchor.triangle.map(|old| old_to_new[old as usize]);
            }
        }
        data.rest = rest;
        self.target = piece.id;
        self.topology = mesh.topology_version();
        self.signature = topology_signature(mesh.vertex_count(), &mesh.triangles);
        Some(self)
    }

    pub fn bytes(&self) -> usize {
        std::mem::size_of_val(self.data.anchors.as_slice())
            + std::mem::size_of_val(self.data.rest.as_slice())
            + self.data.baseline.as_deref().map_or(0, std::mem::size_of_val)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gaussian_reference_roundtrips_without_a_mesh() {
        let mut splat = SplatReference::new(
            "Head scan".to_owned(),
            vec![Gaussian {
                center: Vec3::new(5.0, 2.0, 0.0),
                radius: Vec3::splat(0.1),
                rotation: Quat::IDENTITY,
                color: Vec3::ONE,
                opacity: 0.8,
            }],
        )
        .unwrap();
        splat.placement.offset = Vec3::X;
        splat.placement.crop.z = 0.7;
        let legacy =
            crate::format::encode(&crate::SceneData { splat_reference: Some(splat.clone()), ..Default::default() });
        assert_eq!(crate::format::decode(&legacy).unwrap().splat_reference.as_ref(), Some(&splat));

        splat.placement.crop_offset.z = -0.6;
        let mut bytes =
            crate::format::encode(&crate::SceneData { splat_reference: Some(splat.clone()), ..Default::default() });
        let source = crate::format::decode(&bytes).unwrap();
        assert_eq!(source.splat_reference.as_ref(), Some(&splat));
        assert_eq!(crate::Scene::from_data(source).unwrap().splat_reference, Some(splat));

        let section = bytes.windows(4).position(|s| s == b"SPLT").unwrap();
        bytes[section + 20] ^= 0x80;
        assert!(crate::format::decode(&bytes).unwrap().splat_reference.is_none());
    }

    #[test]
    fn damaged_binding_leaves_the_scan_and_host_open() {
        use oxy_mesh::splat::Anchor;
        let mut scene = crate::Scene::new(crate::Piece::new(
            "Host",
            Mesh::new(vec![Vec3::ZERO, Vec3::X, Vec3::Y], vec![[0, 1, 2]]),
        ));
        let host = scene.active();
        let mut scan = SplatReference::new(
            "Reference".into(),
            vec![Gaussian {
                center: Vec3::new(0.1, 0.1, 0.01),
                radius: Vec3::splat(0.02),
                rotation: Quat::IDENTITY,
                color: Vec3::X,
                opacity: 1.0,
            }],
        )
        .unwrap();
        scan.binding = Some(SplatBinding {
            target: host.id,
            topology: host.mesh.topology_version(),
            signature: topology_signature(host.mesh.vertex_count(), &host.mesh.triangles),
            data: Arc::new(BindingData {
                rest: host.mesh.positions.clone(),
                anchors: vec![Anchor { point: 0, triangle: host.mesh.triangles[0] }],
                baseline: None,
            }),
        });
        scene.splat_reference = Some(scan);
        let mut bytes = crate::format::encode(&scene.to_data());
        let loaded = crate::Scene::from_data(crate::format::decode(&bytes).unwrap()).unwrap();
        let binding = loaded.splat_reference.as_ref().unwrap().binding.as_ref().unwrap();
        assert_eq!(binding.target, loaded.active().id);
        assert!(binding.matches(&loaded.active().mesh));

        let section = bytes.windows(4).position(|s| s == b"SPBD").unwrap();
        bytes[section + 20] ^= 0x80;
        let loaded = crate::Scene::from_data(crate::format::decode(&bytes).unwrap()).unwrap();
        assert_eq!(loaded.pieces.len(), 1);
        assert!(loaded.splat_reference.unwrap().binding.is_none());
    }
}
