//! Bake signed stamp vectors from an undeformed plane and its sculpt.

use crate::{
    document::Document,
    editor::{Editor, JobResult},
    texture_raster,
};
use glam::{Mat3, Vec2, Vec3};
use image::{ExtendedColorType, ImageEncoder, codecs::openexr::OpenExrEncoder};
use oxy_doc::{
    Piece, Scene, SceneData,
    vdm::{MAX_VDM_PLANE_SIZE as FACE_LIMIT, SavedVdmBase},
};
use std::{
    io::Cursor,
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
};

pub(crate) const RESOLUTIONS: [u32; 4] = [256, 512, 1024, 2048];
const UV_EPSILON: f32 = 1e-5;
const PLANE_ERROR: &str = "Capture a flat rectangular plane with one unmirrored rectangular UV island";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Target {
    piece: u64,
    topology: u64,
    uv: u64,
}

impl Target {
    fn new(piece: &Piece) -> Self {
        Self { piece: piece.id, topology: piece.mesh.topology_version(), uv: piece.mesh.uv_version() }
    }
}

#[derive(Debug)]
pub(crate) struct Base {
    target: Target,
    pub(crate) name: String,
    positions: Vec<Vec3>,
    uv: Vec<[Vec2; 3]>,
    frame: Mat3,
    extent: Vec2,
}

impl Base {
    fn new(
        target: Target,
        name: String,
        positions: Vec<Vec3>,
        triangles: &[[u32; 3]],
        mut uv: Vec<[Vec2; 3]>,
    ) -> Result<Self, String> {
        if uv.is_empty() {
            // The built-in Plane sits in XZ with +Y as its front.
            uv = triangles
                .iter()
                .map(|tri| {
                    tri.map(|i| {
                        let p = positions[i as usize];
                        Vec2::new(p.x, -p.z)
                    })
                })
                .collect();
        }
        let bounds = uv
            .iter()
            .flatten()
            .copied()
            .fold((Vec2::splat(f32::INFINITY), Vec2::splat(f32::NEG_INFINITY)), |(min, max), p| {
                (min.min(p), max.max(p))
            });
        let uv_size = bounds.1 - bounds.0;
        if !uv_size.is_finite() || uv_size.min_element() <= 0.0 {
            return Err(PLANE_ERROR.into());
        }
        for p in uv.iter_mut().flatten() {
            *p = (*p - bounds.0) / uv_size;
        }

        // Use distant UV corners for the frame so that small, dense faces do
        // not amplify errors from subtracting nearly equal world positions.
        let mut corners = [None; 4];
        let mut area = 0.0_f64;
        for (triangle, coords) in triangles.iter().zip(&uv) {
            let [a, b, c] = *coords;
            let signed_area = (b - a).perp_dot(c - a);
            if !signed_area.is_finite() || signed_area <= 0.0 {
                return Err(PLANE_ERROR.into());
            }
            area += 0.5 * f64::from(signed_area);
            for (&v, &p) in triangle.iter().zip(coords) {
                for (corner, sample) in corners.iter_mut().zip([Vec2::ZERO, Vec2::X, Vec2::Y, Vec2::ONE]) {
                    if p.abs_diff_eq(sample, UV_EPSILON) {
                        *corner = Some(positions[v as usize]);
                    }
                }
            }
        }
        let [Some(origin), Some(right), Some(top), Some(_)] = corners else { return Err(PLANE_ERROR.into()) };
        if (area - 1.0).abs() > 1e-4 {
            return Err("The UV island must fill a rectangle. Check for missing or overlapping faces.".into());
        }
        let right = right - origin;
        let up = top - origin;
        let extent = Vec2::new(right.length(), up.length());
        let x = right / extent.x;
        let y = up / extent.y;
        if !extent.is_finite() || extent.min_element() <= 1e-6 || x.dot(y).abs() > 1e-4 {
            return Err(PLANE_ERROR.into());
        }
        let tolerance = extent.max_element() * 1e-4;
        for (triangle, coords) in triangles.iter().zip(&uv) {
            for (&v, &p) in triangle.iter().zip(coords) {
                let expected = origin + right * p.x + up * p.y;
                let actual = positions[v as usize];
                if !actual.is_finite() || !actual.abs_diff_eq(expected, tolerance) {
                    return Err(PLANE_ERROR.into());
                }
            }
        }
        let normal = x.cross(y).normalize();
        let frame = Mat3::from_cols(x, normal.cross(x), normal);
        Ok(Self { target, name, positions, uv, frame, extent })
    }

    fn size(&self, longest: u32) -> Result<[u32; 2], String> {
        let pixels = (self.extent / self.extent.max_element() * longest as f32).round();
        if pixels.min_element() < 3.0 {
            return Err("The plane is too narrow at this resolution".into());
        }
        Ok(pixels.as_uvec2().to_array())
    }

    fn raster(
        &self,
        positions: &[Vec3],
        triangles: &[[u32; 3]],
        longest: u32,
    ) -> Result<([u32; 2], Vec<Vec3>), String> {
        let size = self.size(longest)?;
        let count = (size[0] * size[1]) as usize;
        let radius = 0.5 * self.extent.length();
        // Bake into the same normalized right, up and normal frame used by VDM stamps.
        let world_to_stamp = self.frame.transpose() / radius;
        let vectors: Vec<_> =
            positions.iter().zip(&self.positions).map(|(&p, &base)| world_to_stamp * (p - base)).collect();
        if vectors.iter().any(|v| !v.is_finite()) {
            return Err("The sculpt contains invalid displacement values".into());
        }
        let mut samples = vec![Vec3::ZERO; count];
        let mut coverage = vec![0_u8; count];
        let mut overlap = false;
        let cancelled = AtomicBool::new(false);
        for (&tri, &uv) in triangles.iter().zip(&self.uv) {
            let [a, b, c] = tri.map(|v| vectors[v as usize]);
            texture_raster::visit_triangle(size, uv, &cancelled, |i, weight| {
                // Shared edges can legitimately be visited twice. Interior
                // texels must have one owner so folded UVs cannot hide a face.
                let interior = weight.min_element() > 1e-5;
                if coverage[i] == 2 && interior {
                    overlap = true;
                }
                if coverage[i] < 2 {
                    samples[i] = a * weight.x + b * weight.y + c * weight.z;
                    coverage[i] = if interior { 2 } else { 1 };
                }
            });
        }
        if overlap || coverage.contains(&0) {
            return Err("VDM bake UVs must cover one rectangle without holes or overlaps".into());
        }
        // Zero the outer texels and blend smoothly into the interior. The
        // stamp sampler clamps to these edge texels inside the footprint.
        let [w, h] = size.map(|side| side as usize);
        for (i, vector) in samples.iter_mut().enumerate() {
            let (x, y) = (i % w, i / w);
            let u = x.min(w - 1 - x) as f32 / (w - 1) as f32;
            let v = y.min(h - 1 - y) as f32 / (h - 1) as f32;
            let t = (u.min(v) / 0.05).min(1.0);
            *vector *= t * t * (3.0 - 2.0 * t);
        }
        Ok((size, samples))
    }

    fn write(&self, positions: &[Vec3], triangles: &[[u32; 3]], longest: u32, path: &Path) -> Result<[u32; 2], String> {
        let ([w, h], pixels) = self.raster(positions, triangles, longest)?;
        let bytes: Vec<_> =
            pixels.into_iter().flat_map(|v| v.to_array().into_iter().flat_map(f32::to_ne_bytes)).collect();
        let mut output = Cursor::new(Vec::new());
        OpenExrEncoder::new(&mut output)
            .write_image(&bytes, w, h, ExtendedColorType::Rgb32F)
            .map_err(|e| e.to_string())?;
        oxy_io::write_atomic(path, &output.into_inner()).map_err(|e| e.to_string())?;
        Ok([w, h])
    }

    pub(crate) fn saved(&self, scene: &Scene, data: &SceneData) -> Option<SavedVdmBase> {
        let index = scene.index_of(self.target.piece)?;
        let piece = &scene.pieces[index];
        if !self.matches(piece) {
            return None;
        }
        let mesh = &data.pieces.get(index)?.mesh;
        if mesh.positions.len() != self.positions.len() {
            return None;
        }
        Some(SavedVdmBase {
            piece: index.try_into().ok()?,
            signature: SavedVdmBase::signature(mesh),
            positions: self.positions.clone(),
        })
    }

    pub(crate) fn restore(scene: &Scene, saved: SavedVdmBase) -> Option<Arc<Self>> {
        let piece = scene.pieces.get(saved.piece as usize)?;
        let mesh = &piece.mesh;
        if mesh.vertex_count() != saved.positions.len() {
            return None;
        }
        let positions = mesh
            .source_vertices()
            .iter()
            .map(|&v| saved.positions.get(v as usize).copied())
            .collect::<Option<Vec<_>>>()?;
        Self::new(Target::new(piece), piece.name.clone(), positions, &mesh.triangles, mesh.uvs().to_vec())
            .ok()
            .map(Arc::new)
    }

    fn matches(&self, piece: &Piece) -> bool {
        self.target == Target::new(piece)
    }
}

#[derive(Debug)]
pub(crate) struct Request {
    document: u64,
    base: Arc<Base>,
    longest: u32,
}

pub(crate) fn capture(ed: &mut Editor) {
    if ed.documents.iter().any(|doc| doc.job.is_some()) {
        ed.status = "Another operation is still running".into();
        return;
    }
    ed.pointer_up();
    let Some(piece) = ed.scene.try_active() else {
        ed.status = "Select a flat plane to capture".into();
        return;
    };
    let mesh = &piece.mesh;
    if mesh.triangle_count() == 0 || mesh.triangle_count() > FACE_LIMIT || mesh.vertex_count() > FACE_LIMIT {
        ed.status = "Use a VDM bake plane with up to two million triangles and vertices".into();
        return;
    }
    let target = Target::new(piece);
    let name = piece.name.clone();
    let positions = mesh.positions.clone();
    let triangles = mesh.triangles.clone();
    let uv = mesh.uvs().to_vec();
    ed.start_draft_job("Capturing VDM base".into(), move || {
        Base::new(target, name, positions, &triangles, uv).map(|base| JobResult::VdmBase(Arc::new(base)))
    });
}

pub(crate) fn install(doc: &mut Document, base: Arc<Base>) -> String {
    if !doc.scene.get(base.target.piece).is_some_and(|piece| base.matches(piece)) {
        return "The VDM plane changed while capturing its base".into();
    }
    let message = format!("Captured {}. Sculpt it, then bake a VDM EXR.", base.name);
    doc.vdm_base = Some(base);
    doc.project_metadata_unsaved = true;
    doc.project_metadata_autosave_pending = true;
    message
}

pub(crate) fn ready(doc: &Document) -> bool {
    doc.vdm_base.as_ref().is_some_and(|base| doc.scene.try_active().is_some_and(|piece| base.matches(piece)))
}

pub(crate) fn request(ed: &Editor) -> Option<Request> {
    let base = ed.vdm_base.as_ref().filter(|_| ready(ed))?.clone();
    Some(Request { document: ed.id, base, longest: ed.vdm_bake_resolution })
}

pub(crate) fn start(ed: &mut Editor, req: Request, path: PathBuf) {
    if ed.documents.iter().any(|doc| doc.job.is_some()) {
        ed.status = "Another operation is still running".into();
        return;
    }
    ed.pointer_up();
    if ed.id != req.document || !ed.vdm_base.as_ref().is_some_and(|base| Arc::ptr_eq(base, &req.base)) || !ready(ed) {
        ed.status = "Select the original VDM plane and keep its captured topology and UVs".into();
        return;
    }
    let path = match path.extension() {
        None => path.with_extension("exr"),
        Some(ext) if ext.eq_ignore_ascii_case("exr") => path,
        Some(_) => {
            ed.status = "Use an .exr filename for the VDM bake".into();
            return;
        }
    };
    let mesh = &ed.scene.active().mesh;
    let positions = mesh.positions.clone();
    let triangles = mesh.triangles.clone();

    ed.start_draft_job("Baking VDM EXR".into(), move || {
        let size = req.base.write(&positions, &triangles, req.longest, &path)?;
        Ok(JobResult::VdmBaked { path, size })
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Quat;
    use oxy_mesh::{Mesh, primitives};
    use oxy_sculpt::{BrushSettings, Falloff, Stroke, StrokeSample, Symmetry};

    fn capture_piece(piece: &Piece) -> Result<Base, String> {
        let mesh = &piece.mesh;
        Base::new(Target::new(piece), piece.name.clone(), mesh.positions.clone(), &mesh.triangles, mesh.uvs().to_vec())
    }

    fn mapped_plane() -> (Piece, Quat, Vec3) {
        let mut mesh = primitives::plane(24, 2.0);
        let pivot = Vec3::new(1.0, 2.0, -3.0);
        let rotation = Quat::from_euler(glam::EulerRot::XYZ, 0.6, -0.4, 0.7);
        let mut uv = mesh
            .triangles
            .iter()
            .map(|t| {
                t.map(|v| {
                    let p = mesh.positions[v as usize];
                    Vec2::new(0.25 + 0.25 * (p.x + 1.0), 0.1 + 0.3 * (1.0 - p.z))
                })
            })
            .collect();
        mesh.swap_uvs(&mut uv);
        for p in &mut mesh.positions {
            p.z *= 0.5;
            *p = pivot + rotation * *p;
        }
        let moved: Vec<_> = (0..mesh.vertex_count() as u32).collect();
        mesh.update_after_move(&moved);
        (Piece::new("VDM plane", mesh), rotation, pivot)
    }

    fn edit_positions(mesh: &Mesh, frame: Quat, center: Vec3) -> Vec<Vec3> {
        mesh.positions
            .iter()
            .map(|&p| {
                let v = (frame.conjugate() * (p - center)).z;
                p + frame * Vec3::new(0.21 - v * 0.3, 0.34, 0.19)
            })
            .collect()
    }

    #[test]
    fn baked_exr_loads_and_restamps_signed_displacement_on_the_oriented_plane() {
        let (piece, rotation, center) = mapped_plane();
        let base = capture_piece(&piece).unwrap();
        let mesh = &piece.mesh;
        let sculpt = edit_positions(mesh, rotation, center);
        let (size, samples) = base.raster(&sculpt, &mesh.triangles, 256).unwrap();
        assert_eq!(size, [256, 128]);
        let [width, height] = size.map(|s| s as usize);
        assert!(samples[..width].iter().all(|&v| v == Vec3::ZERO));
        assert!(samples[width * (height - 1)..].iter().all(|&v| v == Vec3::ZERO));
        let mid = |y| samples[y * width + width / 2];
        assert!(mid(height / 4).x > mid(height * 3 / 4).x, "positive V starts at the top of the EXR");
        assert!(mid(height / 2).y < 0.0 && mid(height / 2).z > 0.0);

        let dir = std::env::temp_dir().join(format!("oxy-vdm-bake-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("round-trip.exr");
        base.write(&sculpt, &mesh.triangles, 256, &path).unwrap();
        let imported = crate::vdm_import::load(&path).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let radius = 0.5 * base.extent.length();
        let settings = BrushSettings { radius, strength: 1.0, falloff: Falloff::Constant, ..Default::default() };
        let stroke = Stroke::new(settings, Symmetry::default(), false);
        let mut stamped = mesh.clone();
        stroke.stamp_vdm(
            &mut stamped,
            StrokeSample { position: center, normal: base.frame.z_axis, pressure: 1.0 },
            &imported.map,
            base.frame.y_axis,
            0.0,
            &mut |_, _| {},
        );
        for (i, p) in mesh.positions.iter().enumerate() {
            let local = rotation.conjugate() * (*p - center);
            if local.x.abs() < 0.65 && local.z.abs() < 0.3 {
                assert!(stamped.positions[i].abs_diff_eq(sculpt[i], 5e-5));
            }
        }
    }

    #[test]
    fn built_in_plane_bakes_without_changing_project_uvs() {
        let piece = Piece::new("Plane", primitives::plane(20, 2.0));
        let base = capture_piece(&piece).unwrap();
        let (size, values) = base.raster(&piece.mesh.positions, &piece.mesh.triangles, 256).unwrap();
        assert_eq!(size, [256, 256]);
        assert!(values.iter().all(|&v| v == Vec3::ZERO));
        assert!(!piece.mesh.has_uvs());
    }

    #[test]
    fn rejects_nonplanar_geometry_and_invalid_uv_coverage() {
        let (mut piece, _, _) = mapped_plane();
        piece.mesh.positions[10].y += 0.05;
        assert!(capture_piece(&piece).is_err());

        let (mut piece, _, _) = mapped_plane();
        let mut invalid = piece.mesh.uvs().to_vec();
        invalid[0].swap(1, 2);
        piece.mesh.swap_uvs(&mut invalid);
        assert!(capture_piece(&piece).is_err());

        let (piece, _, _) = mapped_plane();
        let mesh = &piece.mesh;
        let mut triangles = mesh.triangles.clone();
        let mut uv = mesh.uvs().to_vec();
        let mut interior = uv.iter().enumerate().filter_map(|(i, corners)| {
            corners.iter().all(|p| p.x > 0.4 && p.x < 0.6 && p.y > 0.3 && p.y < 0.5).then_some(i)
        });
        let (a, b) = (interior.next().unwrap(), interior.next().unwrap());
        triangles[a] = triangles[b];
        uv[a] = uv[b];
        let overlap = Base::new(Target::new(&piece), "Overlap".into(), mesh.positions.clone(), &triangles, uv).unwrap();
        assert!(overlap.raster(&mesh.positions, &triangles, 256).unwrap_err().contains("overlaps"));
    }
}
