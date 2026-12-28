//! Exporting several pieces at once.
//!
//! glTF/GLB keep every piece as its own named mesh and node, so game
//! engines and DCC tools see separate objects. OBJ keeps them as separate
//! `o` objects. 3MF keeps them as separate mesh objects in millimetres.
//! STL and PLY have no notion of objects, so the pieces are merged.
//! Hidden faces are never exported.
//!
//! All writes are atomic: a unique temporary file beside the target is
//! renamed over it only when complete.

use crate::{Error, Result};
use glam::Vec3;
use oxy_mesh::Mesh;
use std::io::{self, BufWriter, Write};
use std::path::Path;

/// One piece to export.
pub struct ExportPiece<'a> {
    pub name: &'a str,
    pub mesh: &'a Mesh,
    /// Shape keys (glTF morph targets) on top of `mesh`. Formats without
    /// them (OBJ, STL, PLY) get the shapes added at their weights instead,
    /// so every format shows the same surface.
    pub shapes: Vec<ExportShape>,
}

impl<'a> ExportPiece<'a> {
    pub fn new(name: &'a str, mesh: &'a Mesh) -> Self {
        ExportPiece { name, mesh, shapes: Vec::new() }
    }
}

/// A shape key: a change to some of a piece's points, by the mesh's point
/// numbers, shown at `weight` (0 off, 1 full).
#[derive(Debug, Clone, PartialEq)]
pub struct ExportShape {
    pub name: String,
    pub vertices: Vec<u32>,
    pub deltas: Vec<Vec3>,
    pub weight: f32,
}

/// Visible geometry of one piece, with unused vertices dropped.
pub(crate) struct Geometry {
    pub name: String,
    pub positions: Vec<Vec3>,
    pub normals: Vec<Vec3>,
    /// Original point numbers when a format has parallel per-vertex data.
    pub source: Option<Vec<u32>>,
    pub triangles: Vec<[u32; 3]>,
    /// Vertex color (sRGB 0..=1), when the piece is painted.
    pub colors: Option<Vec<Vec3>>,
    /// The quads' shared diagonals, in this geometry's vertex numbers
    /// (exact for meshes that know their quads, such as retopology).
    pub diagonals: std::collections::HashSet<[u32; 2]>,
    /// Shape keys: name, a change per vertex of this geometry, weight.
    pub shapes: Vec<(String, Vec<Vec3>, f32)>,
    /// Normal deltas for the animated mix's one position target.
    pub animated_normals: Option<Vec<Vec3>>,
    /// UVs per triangle corner (RFC 0020), when the piece has them.
    pub uvs: Option<Vec<[oxy_mesh::Vec2; 3]>>,
}

pub(crate) fn visible_geometry(piece: &ExportPiece) -> Geometry {
    visible_geometry_with_normals(piece, None, false)
}

pub(crate) fn visible_fbx_geometry(name: &str, mesh: &Mesh, skinned: bool) -> Geometry {
    visible_geometry_with_normals(&ExportPiece::new(name, mesh), None, skinned)
}

fn visible_geometry_with_normals(piece: &ExportPiece, end_normals: Option<&[Vec3]>, keep_source: bool) -> Geometry {
    let m = piece.mesh;
    let painted = m.is_painted();
    let mut remap = vec![u32::MAX; m.positions.len()];
    let mut g = Geometry {
        name: piece.name.to_owned(),
        positions: Vec::new(),
        normals: Vec::new(),
        source: keep_source.then(Vec::new),
        triangles: Vec::new(),
        colors: painted.then(Vec::new),
        diagonals: Default::default(),
        shapes: Vec::new(),
        animated_normals: end_normals.map(|_| Vec::new()),
        uvs: m.has_uvs().then(Vec::new),
    };
    for (t, tri) in m.triangles.iter().enumerate() {
        if m.hidden()[t] {
            continue;
        }
        if let Some(uvs) = &mut g.uvs {
            uvs.push(m.uvs()[t]);
        }
        g.triangles.push(tri.map(|v| {
            let r = &mut remap[v as usize];
            if *r == u32::MAX {
                *r = g.positions.len() as u32;
                g.positions.push(m.positions[v as usize]);
                g.normals.push(m.normals[v as usize]);
                if let Some(source) = &mut g.source {
                    source.push(v);
                }
                if let Some((normals, end)) = g.animated_normals.as_mut().zip(end_normals) {
                    normals.push(end[v as usize] - m.normals[v as usize]);
                }
                if let Some(c) = &mut g.colors {
                    c.push(m.color[v as usize]);
                }
            }
            *r
        }));
    }
    g.diagonals = m
        .quad_diagonals_ref()
        .iter()
        .filter_map(|&[a, b]| {
            let (ra, rb) = (remap[a as usize], remap[b as usize]);
            (ra != u32::MAX && rb != u32::MAX).then(|| [ra.min(rb), ra.max(rb)])
        })
        .collect();
    for shape in &piece.shapes {
        let mut dense = vec![Vec3::ZERO; g.positions.len()];
        let mut any = false;
        for (&v, d) in shape.vertices.iter().zip(&shape.deltas) {
            if let Some(&r) = remap.get(v as usize)
                && r != u32::MAX
            {
                dense[r as usize] = *d;
                any |= *d != Vec3::ZERO;
            }
        }
        if any {
            g.shapes.push((shape.name.clone(), dense, shape.weight));
        }
    }
    g
}

impl Geometry {
    /// Add the shape keys to the positions at their weights and drop them,
    /// for formats without shape keys.
    fn bake_shapes(&mut self) {
        for (_, deltas, w) in std::mem::take(&mut self.shapes) {
            for (p, d) in self.positions.iter_mut().zip(&deltas) {
                *p += *d * w;
            }
        }
    }
}

/// What an export wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportStats {
    pub pieces: usize,
    pub triangles: usize,
}

/// Export options beyond the file format.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExportOptions {
    /// How glTF/GLB files store their data (other formats ignore it).
    pub gltf: crate::gltf::GltfCompression,
    /// Millimetres in one scene unit. Used by 3MF (and ignored elsewhere).
    pub mm_per_unit: f32,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self { gltf: crate::gltf::GltfCompression::default(), mm_per_unit: 10.0 }
    }
}

/// Export pieces by file extension: `glb`, `gltf`, `obj`, `stl`, `ply`, `3mf`.
pub fn export_pieces(pieces: &[ExportPiece], path: &Path) -> Result<ExportStats> {
    export_pieces_with(pieces, path, ExportOptions::default())
}

/// Write a single morph target and a one-second 0-to-1 weight animation.
pub fn export_animated_mix(
    piece: &ExportPiece,
    end_normals: &[Vec3],
    path: &Path,
    compression: crate::GltfCompression,
) -> Result<()> {
    if crate::extension(path) != "glb" || piece.shapes.len() != 1 || end_normals.len() != piece.mesh.vertex_count() {
        return Err(Error::Format("an animated mix needs a GLB path and one matching shape target".into()));
    }
    let geometry = visible_geometry_with_normals(piece, Some(end_normals), false);
    if geometry.triangles.is_empty() || geometry.shapes.is_empty() {
        return Err(Error::Format("the visible mesh does not change across the mix".into()));
    }
    write_atomic(path, &crate::gltf::write_glb(&[geometry], compression))?;
    Ok(())
}

/// [`export_pieces`] with options (glTF compression, 3MF millimetre scale).
pub fn export_pieces_with(pieces: &[ExportPiece], path: &Path, options: ExportOptions) -> Result<ExportStats> {
    let (bytes, stats) = encode_pieces(pieces, &crate::extension(path), options)?;
    write_atomic(path, &bytes)?;
    Ok(stats)
}

/// Encode visible named pieces to an OBJ for download or other in-memory
/// use. Vertex colors, normals, and UVs are written like file exports.
pub fn export_obj_bytes(pieces: &[ExportPiece]) -> Result<Vec<u8>> {
    encode_pieces(pieces, "obj", ExportOptions::default()).map(|(bytes, _)| bytes)
}

fn encode_pieces(pieces: &[ExportPiece], ext: &str, options: ExportOptions) -> Result<(Vec<u8>, ExportStats)> {
    let mut geoms: Vec<Geometry> = pieces.iter().map(visible_geometry).filter(|g| !g.triangles.is_empty()).collect();
    if !matches!(ext, "glb" | "gltf") {
        geoms.iter_mut().for_each(Geometry::bake_shapes);
    }
    let stats = ExportStats { pieces: geoms.len(), triangles: geoms.iter().map(|g| g.triangles.len()).sum() };
    if geoms.is_empty() {
        return Err(Error::Format("nothing to export (no visible faces)".into()));
    }
    let bytes: Vec<u8> = match ext {
        "glb" => crate::gltf::write_glb(&geoms, options.gltf),
        "gltf" => crate::gltf::write_gltf_embedded(&geoms, options.gltf).into_bytes(),
        "obj" => {
            let mut out = Vec::new();
            write_obj_objects(&geoms, &mut out)?;
            out
        }
        "3mf" => crate::threemf::write_3mf(&geoms, options.mm_per_unit),
        "stl" | "ply" => {
            let merged = merge(&geoms);
            let mut out = Vec::new();
            if ext == "stl" {
                crate::write_stl(&merged, &mut out)?;
            } else {
                crate::ply::write_ply(&merged, &mut out)?;
            }
            out
        }
        other => return Err(Error::Unsupported(other.to_string())),
    };
    Ok((bytes, stats))
}

fn merge(geoms: &[Geometry]) -> Mesh {
    let mut data = oxy_mesh::MeshData::default();
    let painted = geoms.iter().any(|g| g.colors.is_some());
    for g in geoms {
        let base = data.positions.len() as u32;
        data.positions.extend_from_slice(&g.positions);
        data.triangles.extend(g.triangles.iter().map(|t| t.map(|v| v + base)));
        if painted {
            match &g.colors {
                Some(c) => data.color.extend_from_slice(c),
                None => data.color.extend(std::iter::repeat_n(oxy_mesh::WHITE, g.positions.len())),
            }
        }
    }
    Mesh::from_data(data)
}

fn write_obj_objects(geoms: &[Geometry], w: &mut impl Write) -> io::Result<()> {
    writeln!(w, "# Exported by OxyBrush {}", env!("CARGO_PKG_VERSION"))?;
    let mut base = 1u32;
    let mut vt_base = 1u32;
    for g in geoms {
        writeln!(w, "o {}", g.name.replace(['\n', '\r'], " "))?;
        match &g.colors {
            // The widely read "v x y z r g b" form (sRGB 0..=1).
            Some(c) => {
                for (p, c) in g.positions.iter().zip(c) {
                    writeln!(w, "v {} {} {} {} {} {}", p.x, p.y, p.z, c.x, c.y, c.z)?;
                }
            }
            None => {
                for p in &g.positions {
                    writeln!(w, "v {} {} {}", p.x, p.y, p.z)?;
                }
            }
        }
        for n in &g.normals {
            writeln!(w, "vn {} {} {}", n.x, n.y, n.z)?;
        }
        // UVs as `vt` lines, shared by the faces that use the same UV.
        let (list, corners) = crate::dedupe_uvs(g.uvs.as_deref().unwrap_or_default());
        for uv in &list {
            writeln!(w, "vt {} {}", uv.x, uv.y)?;
        }
        let uvs = g.uvs.is_some().then_some(crate::ObjUvs { corners: &corners, base: vt_base });
        // The mesh's own quads when it knows them; otherwise they are guessed.
        let diagonals = (!g.diagonals.is_empty()).then_some(&g.diagonals);
        crate::write_obj_faces_with_diagonals(&g.positions, &g.triangles, base, diagonals, uvs, w)?;
        base += g.positions.len() as u32;
        vt_base += list.len() as u32;
    }
    Ok(())
}

/// Write `bytes` to `path` via a temporary file and a rename.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic_with(path, |file| file.write_all(bytes))
}

/// Stream to a sibling temporary file. Publish only after the callback,
/// flush and sync all succeed.
pub fn write_atomic_with(
    path: &Path,
    write: impl FnOnce(&mut BufWriter<std::fs::File>) -> io::Result<()>,
) -> io::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TMP: AtomicU64 = AtomicU64::new(0);
    if path.file_name().is_none() {
        return Err(io::Error::other("no file name"));
    }
    let (tmp, file) = loop {
        let index = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_file_name(format!(".oxybrush-{}-{index}.tmp", std::process::id()));
        match std::fs::File::options().create_new(true).write(true).open(&tmp) {
            Ok(file) => break (tmp, file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let mut out = BufWriter::new(file);
    let written = write(&mut out).and_then(|()| out.flush()).and_then(|()| out.get_ref().sync_all());
    drop(out);
    written.and_then(|()| std::fs::rename(&tmp, path)).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_export_rolls_back_a_failed_write() {
        let dir = std::env::temp_dir().join(format!("oxy-io-atomic-stream-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("existing.ply");
        std::fs::write(&path, b"original").unwrap();

        let failed = write_atomic_with(&path, |out| {
            out.write_all(b"partial")?;
            Err(io::Error::other("simulated interrupted export"))
        });
        assert!(failed.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"original");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        write_atomic(&path, b"replacement").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"replacement");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn obj_and_gltf_carry_vertex_color() {
        let mut m = oxy_mesh::primitives::icosphere(2, 1.0);
        m.color[0] = Vec3::new(1.0, 0.0, 0.0);
        let plain = oxy_mesh::primitives::cube(1, 1.0);
        let dir = std::env::temp_dir().join(format!("oxy-io-color-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pieces = [ExportPiece::new("Painted", &m), ExportPiece::new("Plain", &plain)];
        // OBJ: "v x y z r g b" for the painted piece, plain "v x y z" for the other.
        let obj = dir.join("c.obj");
        export_pieces(&pieces, &obj).unwrap();
        let text = std::fs::read_to_string(&obj).unwrap();
        let mut objects = text.split("\no ").skip(1);
        let painted = objects.next().unwrap();
        let plain_obj = objects.next().unwrap();
        assert!(painted.lines().filter(|l| l.starts_with("v ")).all(|l| l.split_whitespace().count() == 7));
        assert!(painted.lines().any(|l| l.starts_with("v ") && l.ends_with(" 1 0 0")));
        assert!(plain_obj.lines().filter(|l| l.starts_with("v ")).all(|l| l.split_whitespace().count() == 4));
        // glTF: COLOR_0 on the painted mesh only, linear (red stays 1, 0, 0).
        let gltf = dir.join("c.gltf");
        export_pieces(&pieces, &gltf).unwrap();
        let doc: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&gltf).unwrap()).unwrap();
        let attrs0 = &doc["meshes"][0]["primitives"][0]["attributes"];
        let attrs1 = &doc["meshes"][1]["primitives"][0]["attributes"];
        assert!(attrs0["COLOR_0"].is_u64());
        assert!(attrs1.get("COLOR_0").is_none());
        let acc = &doc["accessors"][attrs0["COLOR_0"].as_u64().unwrap() as usize];
        assert_eq!(acc["type"], "VEC3");
        assert_eq!(acc["count"].as_u64().unwrap() as usize, m.vertex_count());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exact_quads_export_as_quads_even_when_bent() {
        // Two quads folded 60 degrees along their shared edge, the first one
        // also twisted hard out of plane: guessing from the shape alone
        // splits it into triangles; the mesh's own quads keep it whole.
        let positions = vec![
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(1.0, 1.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(1.5, 0.0, 0.87),
            Vec3::new(1.5, 1.0, 0.87),
        ];
        let mut cage = oxy_mesh::retopo::Cage { positions, ..Default::default() };
        cage.add_face(&[0, 1, 2, 3], Vec3::Z).unwrap();
        cage.add_face(&[1, 4, 5, 2], Vec3::Z).unwrap();
        cage.positions[3].z = 1.5; // twist the first quad hard: the guess makes this two triangles
        let mesh = cage.build_mesh().unwrap();
        let dir = std::env::temp_dir().join(format!("oxy-io-quads-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let obj = dir.join("q.obj");
        export_pieces(&[ExportPiece::new("Retopo", &mesh)], &obj).unwrap();
        let text = std::fs::read_to_string(&obj).unwrap();
        let faces: Vec<usize> =
            text.lines().filter(|l| l.starts_with("f ")).map(|l| l.split_whitespace().count() - 1).collect();
        assert_eq!(faces, vec![4, 4]);
        let _ = std::fs::remove_dir_all(&dir);
    }
    use oxy_mesh::primitives;

    #[test]
    fn animated_mix_writes_position_and_normal_targets_with_a_linear_weight_track() {
        let mut mesh = primitives::cube(2, 1.0);
        let mut hidden = vec![false; mesh.triangle_count()];
        hidden[0] = true;
        mesh.set_hidden(hidden);
        let dir = std::env::temp_dir().join(format!("oxy-io-animated-mix-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut piece = ExportPiece::new("Variant", &mesh);
        piece.shapes.push(ExportShape {
            name: "Mix".into(),
            vertices: (0..mesh.vertex_count() as u32).collect(),
            deltas: vec![Vec3::X * 0.25; mesh.vertex_count()],
            weight: 0.3,
        });
        let normals = vec![Vec3::Y; mesh.vertex_count()];
        for compression in crate::GltfCompression::ALL {
            let path = dir.join(format!("{}.glb", compression.key()));
            export_animated_mix(&piece, &normals, &path, compression).unwrap();
            let bytes = std::fs::read(path).unwrap();
            let length = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
            let doc: serde_json::Value = serde_json::from_slice(&bytes[20..20 + length]).unwrap();
            let animation = &doc["animations"][0];
            assert_eq!(animation["channels"][0]["target"]["node"], 0);
            assert_eq!(animation["channels"][0]["target"]["path"], "weights");
            assert_eq!(animation["samplers"][0]["interpolation"], "LINEAR");
            let input = animation["samplers"][0]["input"].as_u64().unwrap() as usize;
            let output = animation["samplers"][0]["output"].as_u64().unwrap() as usize;
            assert_eq!(doc["accessors"][input]["max"][0], 1.0);
            assert_eq!(doc["accessors"][output]["count"], 2);
            assert!((doc["meshes"][0]["weights"][0].as_f64().unwrap() - 0.3).abs() < 1e-6);
            let target = &doc["meshes"][0]["primitives"][0]["targets"][0];
            let position = target["POSITION"].as_u64().unwrap() as usize;
            let normal = target["NORMAL"].as_u64().unwrap() as usize;
            assert_eq!(doc["accessors"][position]["count"], doc["accessors"][normal]["count"]);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn exports_every_format_and_skips_hidden_faces() {
        let dir = std::env::temp_dir().join(format!("oxy-io-scene-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sphere = primitives::icosphere(2, 1.0);
        let mut cube = primitives::cube(2, 1.0);
        let mut hidden = vec![false; cube.triangle_count()];
        hidden[0] = true;
        cube.set_hidden(hidden);
        let pieces = [ExportPiece::new("Sphere", &sphere), ExportPiece::new("Cube", &cube)];
        let total = sphere.triangle_count() + cube.triangle_count() - 1;
        for ext in ["glb", "gltf", "obj", "stl", "ply", "3mf"] {
            let path = dir.join(format!("scene.{ext}"));
            let stats = export_pieces(&pieces, &path).unwrap();
            assert_eq!(stats, ExportStats { pieces: 2, triangles: total }, "{ext}");
            assert!(std::fs::metadata(&path).unwrap().len() > 100);
            assert!(!dir.join(format!("scene.{ext}.tmp")).exists());
        }
        let obj = std::fs::read_to_string(dir.join("scene.obj")).unwrap();
        assert!(obj.contains("o Sphere") && obj.contains("o Cube"));
        // OBJ re-imports with every visible triangle.
        assert_eq!(crate::import(&dir.join("scene.obj")).unwrap().triangle_count(), total);
        assert!(matches!(export_pieces(&pieces, &dir.join("scene.xyz")), Err(Error::Unsupported(_))));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn formats_without_shape_keys_get_them_added_at_their_weights() {
        let m = oxy_mesh::primitives::icosphere(1, 1.0);
        let dir = std::env::temp_dir().join(format!("oxy-shapes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut piece = ExportPiece::new("S", &m);
        piece.shapes = vec![
            ExportShape { name: "On".into(), vertices: vec![0], deltas: vec![Vec3::X], weight: 1.0 },
            ExportShape { name: "Half".into(), vertices: vec![0], deltas: vec![Vec3::Y], weight: 0.5 },
        ];
        let ply = dir.join("s.ply");
        export_pieces(&[piece], &ply).unwrap();
        let back = crate::import(&ply).unwrap();
        let want = m.positions[0] + Vec3::X + Vec3::Y * 0.5;
        assert!(back.positions.iter().any(|p| p.distance(want) < 1e-5));
        std::fs::remove_dir_all(&dir).ok();
    }
}
