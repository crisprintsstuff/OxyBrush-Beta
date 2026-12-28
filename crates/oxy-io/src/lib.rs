//! Mesh import and export.
//!
//! Supported: local Google GNM v4 Shape template import (desktop NPZ),
//! OBJ import/export, binary/ASCII STL import, binary STL export,
//! PLY import/export, glTF 2.0 import (`.glb`, `.gltf`; see
//! [`gltf_import`]) and export (`.glb` and self-contained `.gltf`), 3MF
//! geometry export (`.3mf`; see [`threemf`]), and Autodesk FBX import
//! (`.fbx`, binary and ASCII; see [`fbx_import`]). Several pieces at once go
//! through [`export_pieces`]. Imported geometry is split into triangles
//! (remembering which triangles make each polygon, see [`keep_polygons`])
//! and welded so it can be sculpted as one continuous surface.

use glam::Vec3;
use oxy_mesh::{Mesh, MeshData, Vec2, primitives::weld_with_map};
use std::fmt;
use std::io::{self, Write};
use std::path::Path;

pub mod bridge;
pub mod extrusion;
mod extrusion_profile;
mod fbx_export;
mod fbx_import;
mod gltf;
mod gltf_import;
#[cfg(not(target_arch = "wasm32"))]
pub mod gnm;
mod meshopt;
mod ply;
mod scene;
pub mod svg;
pub mod text;
mod threemf;

pub use fbx_export::{FbxExportPiece, export_fbx};
pub use fbx_import::{FbxImport, FbxImportedPiece, import_fbx_rigs};
pub use gltf::GltfCompression;
pub use ply::{export_splat_ply, read_ply, read_splat_ply, write_ply, write_splat_ply};
pub use scene::{
    ExportOptions, ExportPiece, ExportShape, ExportStats, export_animated_mix, export_obj_bytes, export_pieces,
    export_pieces_with, write_atomic, write_atomic_with,
};

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Obj(tobj::LoadError),
    Format(String),
    Unsupported(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "I/O error: {e}"),
            Error::Obj(e) => write!(f, "OBJ error: {e}"),
            Error::Format(e) => write!(f, "invalid file: {e}"),
            Error::Unsupported(e) => write!(f, "unsupported file type: {e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Import by file extension.
pub fn import(path: &Path) -> Result<Mesh> {
    match extension(path).as_str() {
        #[cfg(not(target_arch = "wasm32"))]
        "npz" => gnm::import(path),
        "obj" => import_obj(path),
        "stl" => import_stl(&std::fs::read(path)?),
        "ply" => import_ply(&std::fs::read(path)?),
        "ztl" | "zpr" => oxy_ztl::import(&std::fs::read(path)?).map_err(Error::Format),
        // One mesh: every piece of the file merged.
        "glb" | "gltf" => {
            let pieces = gltf_import::import_pieces(path, "Imported")?;
            let parts: Vec<MeshData> = pieces.iter().map(|(_, m)| m.to_data()).collect();
            Ok(Mesh::from_data(MeshData::join(&parts)))
        }
        "fbx" => {
            let pieces = fbx_import::import_pieces(&std::fs::read(path)?, "Imported")?;
            let parts: Vec<MeshData> = pieces.iter().map(|(_, m)| m.to_data()).collect();
            Ok(Mesh::from_data(MeshData::join(&parts)))
        }
        other => Err(Error::Unsupported(other.to_string())),
    }
}

/// Import by file extension, keeping separate objects apart: each named
/// OBJ object (`o`) or group (`g`) becomes its own `(name, mesh)`; STL files
/// give one. ZBrush (`.ztl`, `.zpr`) files give one piece per SubTool.
pub fn import_pieces(path: &Path) -> Result<Vec<(String, Mesh)>> {
    let stem = path.file_stem().map_or("Imported".into(), |s| s.to_string_lossy().into_owned());
    match extension(path).as_str() {
        #[cfg(not(target_arch = "wasm32"))]
        "npz" => Ok(vec![(stem, gnm::import(path)?)]),
        "obj" => import_obj_pieces_bytes(&std::fs::read(path)?, &stem, None),
        "stl" => Ok(vec![(stem, import_stl(&std::fs::read(path)?)?)]),
        "ply" => Ok(vec![(stem, import_ply(&std::fs::read(path)?)?)]),
        "ztl" | "zpr" => oxy_ztl::import_pieces(&std::fs::read(path)?).map_err(Error::Format),
        "glb" | "gltf" => gltf_import::import_pieces(path, &stem),
        "fbx" => fbx_import::import_pieces(&std::fs::read(path)?, &stem),
        other => Err(Error::Unsupported(other.to_string())),
    }
}

/// The models of an OBJ file, geometry only.
///
/// OxyBrush doesn't use materials, so `mtllib` and `usemtl` lines are
/// dropped before parsing and no `.mtl` file is read. Files whose material
/// lines the parser rejects (a bare `usemtl` with no name, as some exporters
/// write, fails the whole load with "material parse error") import anyway.
/// Text that isn't valid UTF-8 (a name in another encoding) is read lossily
/// for the same reason.
fn load_obj_geometry(bytes: &[u8]) -> Result<Vec<tobj::Model>> {
    let text = String::from_utf8_lossy(bytes);
    let is_material = |line: &str| {
        let mut words = line.split_whitespace();
        matches!(words.next(), Some("usemtl" | "mtllib"))
    };
    let lines: Vec<&str> = text.lines().filter(|l| !is_material(l)).collect();
    let geometry = with_comment_colors(&lines);
    // Polygons as written (split by `model_triangles`), so the quads are known.
    let opts = tobj::LoadOptions { triangulate: false, single_index: false, ignore_points: true, ignore_lines: true };
    let (models, _) = tobj::load_obj_buf(&mut geometry.as_bytes(), &opts, |_| Err(tobj::LoadError::OpenFileFailed))
        .map_err(Error::Obj)?;
    Ok(models)
}

/// Vertex colors stored as `#MRGB` comment blocks (as some sculpting apps
/// write them; Paul Bourke, "Vertex colour in OBJ files", describes the
/// layout), moved onto the `v` lines as `v x y z r g b` so the parser reads
/// them like the common extension and they stay with their vertices
/// through its renumbering. Returns the text to parse.
///
/// ```text
/// #MRGB <hex>...      one or more lines, after the v lines
///   per vertex, in v-line order: 8 hex digits MM RR GG BB
///   MM: mask (not used here), RR GG BB: color 0..255
/// ```
///
/// Ignored (the file reads as before) when the count doesn't match the
/// number of `v` lines, a digit isn't hex, or `v` lines already have colors.
fn with_comment_colors(lines: &[&str]) -> String {
    let mut hex = String::new();
    for l in lines {
        if let Some(rest) = l.trim_start().strip_prefix("#MRGB") {
            hex.extend(rest.chars().filter(|c| !c.is_whitespace()));
        }
    }
    let is_v = |l: &str| l.split_whitespace().next() == Some("v");
    let v_count = lines.iter().filter(|l| is_v(l)).count();
    let colors: Option<Vec<[u8; 3]>> =
        (!hex.is_empty() && hex.len() == v_count * 8 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then(|| {
            hex.as_bytes()
                .chunks(8)
                .map(|c| {
                    let byte = |i: usize| {
                        u8::from_str_radix(std::str::from_utf8(&c[i..i + 2]).unwrap_or("ff"), 16).unwrap_or(255)
                    };
                    [byte(2), byte(4), byte(6)]
                })
                .collect()
        });
    let plain_v = lines.iter().filter(|l| is_v(l)).all(|l| l.split_whitespace().count() == 4);
    let mut out = String::with_capacity(lines.iter().map(|l| l.len() + 1).sum::<usize>() + v_count * 24);
    let mut k = 0;
    for l in lines {
        out.push_str(l);
        if let Some(colors) = colors.as_ref().filter(|_| plain_v)
            && is_v(l)
        {
            let [r, g, b] = colors[k];
            out.push_str(&format!(" {} {} {}", r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0));
            k += 1;
        }
        out.push('\n');
    }
    out
}

/// A model's vertex colors as sRGB 0..=1, when it has them (written as
/// 0..1, or as 0..255 by some exporters).
fn model_colors(m: &tobj::Model) -> Option<Vec<Vec3>> {
    let c = &m.mesh.vertex_color;
    if c.is_empty() || c.len() != m.mesh.positions.len() {
        return None;
    }
    let scale = if c.iter().any(|&x| x > 1.0) { 1.0 / 255.0 } else { 1.0 };
    Some(
        c.as_chunks::<3>()
            .0
            .iter()
            .map(|&[r, g, b]| (Vec3::new(r, g, b) * scale).clamp(Vec3::ZERO, Vec3::ONE))
            .collect(),
    )
}

/// A model's triangles as corner numbers (positions in `mesh.indices`, so
/// texture indices can be read alongside), each with the number of the
/// polygon it came from, counted from `first_face`. Polygons are split by
/// [`split_polygon`].
fn model_triangles(m: &tobj::Model, first_face: u32) -> (Vec<[usize; 3]>, Vec<u32>) {
    let idx = &m.mesh.indices;
    let positions: &[[f32; 3]] = m.mesh.positions.as_chunks::<3>().0;
    let points: Vec<Vec3> = positions.iter().map(|&p| Vec3::from(p)).collect();
    let mut corners = Vec::with_capacity(idx.len());
    let mut faces = Vec::with_capacity(idx.len());
    let arities: Vec<usize> = if m.mesh.face_arities.is_empty() {
        vec![3; idx.len() / 3]
    } else {
        m.mesh.face_arities.iter().map(|&n| n as usize).collect()
    };
    let mut start = 0;
    for (f, n) in arities.into_iter().enumerate() {
        let Some(poly) = idx.get(start..start + n) else { break };
        split_polygon(&points, poly, |t| {
            corners.push(t.map(|k| start + k));
            faces.push(first_face + f as u32);
        });
        start += n;
    }
    (corners, faces)
}

/// An OBJ object being gathered: points, triangles, the polygon of each
/// triangle, per-point colors and per-corner UVs.
#[derive(Default)]
struct Gathered {
    positions: Vec<Vec3>,
    tris: Vec<[u32; 3]>,
    faces: Vec<u32>,
    colors: Vec<Option<Vec3>>,
    uvs: Vec<[Vec2; 3]>,
}

impl Gathered {
    /// Add a model's points and polygons (split into triangles).
    fn add(&mut self, m: &tobj::Model) {
        let base = self.positions.len() as u32;
        let first_face = self.faces.last().map_or(0, |&f| f + 1);
        let (corners, faces) = model_triangles(m, first_face);
        let before = self.tris.len();
        self.positions.extend(m.mesh.positions.as_chunks::<3>().0.iter().map(|&p| Vec3::from(p)));
        self.tris.extend(corners.iter().map(|c| c.map(|k| m.mesh.indices[k] + base)));
        self.faces.extend(faces);
        push_colors(&mut self.colors, m);
        push_uvs(&mut self.uvs, before, &corners, m);
    }

    fn finish(self) -> Result<Mesh> {
        finish_with(self.positions, self.tris, self.colors, self.uvs, Vec::new(), self.faces)
    }
}

/// Read named OBJ meshes from memory. Optional limits bound the input
/// vertex count and triangulated face count before constructing mesh chunks.
pub fn import_obj_pieces_bytes(
    bytes: &[u8],
    stem: &str,
    limits: Option<(usize, usize)>,
) -> Result<Vec<(String, Mesh)>> {
    let models = load_obj_geometry(bytes)?;
    if let Some((max_vertices, max_triangles)) = limits {
        let vertices = models.iter().map(|model| model.mesh.positions.len() / 3).sum::<usize>();
        let triangles = models
            .iter()
            .map(|model| {
                let mesh = &model.mesh;
                if mesh.face_arities.is_empty() {
                    mesh.indices.len() / 3
                } else {
                    mesh.face_arities.iter().map(|&n| n.saturating_sub(2) as usize).sum()
                }
            })
            .sum::<usize>();
        if vertices > max_vertices || triangles > max_triangles {
            return Err(Error::Format(format!(
                "geometry exceeds {max_vertices} vertices or {max_triangles} triangles"
            )));
        }
    }
    // Objects in file order, merged by name.
    let mut parts: Vec<(String, Gathered)> = Vec::new();
    for m in models {
        if m.mesh.indices.len() < 3 {
            continue;
        }
        let name =
            if m.name.trim().is_empty() || m.name == "unnamed_object" { stem.to_owned() } else { m.name.clone() };
        let i = match parts.iter().position(|p| p.0 == name) {
            Some(i) => i,
            None => {
                parts.push((name, Gathered::default()));
                parts.len() - 1
            }
        };
        parts[i].1.add(&m);
    }
    if parts.is_empty() {
        return Err(Error::Format("no triangles".into()));
    }
    parts.into_iter().map(|(name, g)| Ok((name, g.finish()?))).collect()
}

/// Append a model's UVs per triangle corner (`vt`, by each corner's own
/// texture index; `corners` are positions in the model's index list),
/// filling with zeros the triangles of earlier models that had none when
/// this one has some, so the list stays aligned with the triangles.
/// `before` is the number of triangles before this model's.
fn push_uvs(uvs: &mut Vec<[Vec2; 3]>, before: usize, corners: &[[usize; 3]], m: &tobj::Model) {
    let tc = &m.mesh.texcoords;
    let ti = &m.mesh.texcoord_indices;
    let has = !tc.is_empty() && ti.len() == m.mesh.indices.len();
    if !has && uvs.is_empty() {
        return;
    }
    uvs.resize(before, [Vec2::ZERO; 3]);
    if has {
        let uv = |k: u32| tc.get(2 * k as usize..2 * k as usize + 2).map_or(Vec2::ZERO, |c| Vec2::new(c[0], c[1]));
        uvs.extend(corners.iter().map(|c| c.map(|k| uv(ti[k]))));
    }
    uvs.resize(before + corners.len(), [Vec2::ZERO; 3]);
}

/// Append a model's per-vertex colors (None for each vertex without).
fn push_colors(colors: &mut Vec<Option<Vec3>>, m: &tobj::Model) {
    match model_colors(m) {
        Some(c) => colors.extend(c.into_iter().map(Some)),
        None => colors.extend(std::iter::repeat_n(None, m.mesh.positions.len() / 3)),
    }
}

/// Export one mesh by file extension (`obj`, `stl`, `ply`, `glb`, `gltf`),
/// written atomically.
pub fn export(mesh: &Mesh, path: &Path) -> Result<()> {
    export_pieces(&[ExportPiece::new("OxyBrush", mesh)], path).map(|_| ())
}

/// File extensions `export`/`export_pieces` can write.
pub const EXPORT_EXTENSIONS: [&str; 6] = ["glb", "gltf", "obj", "stl", "ply", "3mf"];

fn extension(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

pub fn import_obj(path: &Path) -> Result<Mesh> {
    let mut all = Gathered::default();
    for m in load_obj_geometry(&std::fs::read(path)?)? {
        all.add(&m);
    }
    all.finish()
}

pub fn import_stl(bytes: &[u8]) -> Result<Mesh> {
    let positions = if is_ascii_stl(bytes) { parse_ascii_stl(bytes)? } else { parse_binary_stl(bytes)? };
    let tris = (0..positions.len() as u32 / 3).map(|i| [i * 3, i * 3 + 1, i * 3 + 2]).collect();
    finish(positions, tris, Vec::new(), Vec::new())
}

/// Import a PLY file, with its vertex colors when it has them.
pub fn import_ply(bytes: &[u8]) -> Result<Mesh> {
    let d = read_ply(bytes).map_err(Error::Format)?;
    let n = d.positions.len() as u32;
    if d.triangles.iter().flatten().any(|&i| i >= n) {
        return Err(Error::Format("a face refers to a missing vertex".into()));
    }
    let colors =
        if d.colors.len() == d.positions.len() { d.colors.into_iter().map(Some).collect() } else { Vec::new() };
    finish(d.positions, d.triangles, colors, Vec::new())
}

/// Check, weld and build. `colors` (one per input vertex, or empty) become
/// the mesh's vertex colors when any vertex has one; the rest are white.
/// `uvs` (one per triangle, or empty) stay on the corners, so welding the
/// points a UV seam split keeps each face's UVs.
fn finish(positions: Vec<Vec3>, tris: Vec<[u32; 3]>, colors: Vec<Option<Vec3>>, uvs: Vec<[Vec2; 3]>) -> Result<Mesh> {
    finish_with(positions, tris, colors, uvs, Vec::new(), Vec::new())
}

/// [`finish`] with face groups (one per triangle, or empty) and, for files
/// made of polygons, the polygon each triangle came from (`faces`, or
/// empty): see [`keep_polygons`].
pub(crate) fn finish_with(
    positions: Vec<Vec3>,
    tris: Vec<[u32; 3]>,
    colors: Vec<Option<Vec3>>,
    uvs: Vec<[Vec2; 3]>,
    groups: Vec<u32>,
    faces: Vec<u32>,
) -> Result<Mesh> {
    finish_with_weld(positions, tris, colors, uvs, groups, faces, true)
}

pub(crate) fn finish_with_weld(
    positions: Vec<Vec3>,
    tris: Vec<[u32; 3]>,
    colors: Vec<Option<Vec3>>,
    uvs: Vec<[Vec2; 3]>,
    groups: Vec<u32>,
    faces: Vec<u32>,
    weld: bool,
) -> Result<Mesh> {
    if tris.is_empty() {
        return Err(Error::Format("no triangles".into()));
    }
    let n_verts = positions.len() as u32;
    for (ti, &[a, b, c]) in tris.iter().enumerate() {
        if a >= n_verts || b >= n_verts || c >= n_verts {
            return Err(Error::Format(format!(
                "triangle {ti} references out-of-bounds vertex index ({a}, {b}, {c} >= {n_verts})"
            )));
        }
    }
    for (vi, p) in positions.iter().enumerate() {
        if !p.is_finite() {
            return Err(Error::Format(format!("vertex {vi} contains non-finite coordinate: {p}")));
        }
    }
    let (positions, tris, map) = if weld {
        let bounds = oxy_mesh::Aabb::from_points(positions.iter().copied());
        let eps = bounds.extent().max_element().max(1e-6) * 1e-6;
        weld_with_map(positions, tris, eps)
    } else {
        (positions, tris, (0..n_verts).collect())
    };
    let color = if colors.len() == map.len() && colors.iter().any(|c| c.is_some()) {
        let mut out = vec![Vec3::ONE; positions.len()];
        let mut set = vec![false; positions.len()];
        for (i, c) in colors.into_iter().enumerate() {
            let at = map[i] as usize;
            if let Some(c) = c
                && !set[at]
            {
                out[at] = c;
                set[at] = true;
            }
        }
        out
    } else {
        Vec::new()
    };
    let uv = if uvs.len() == tris.len() { uvs } else { Vec::new() };
    let groups = if groups.len() == tris.len() { groups } else { Vec::new() };
    let mesh = Mesh::from_data(MeshData { positions, triangles: tris, color, uv, groups, ..Default::default() });
    keep_polygons(&mesh, &faces);
    Ok(mesh)
}

/// Tell `mesh` which of its edges lie inside the file's polygons, so its
/// quads stay quads (for the wireframe, quad subdivision and export) and
/// its n-gons stay n-gons, whatever their shape. Without this the quads are
/// guessed from the triangles, and a quad folded along its diagonal (not
/// flat) is taken for two triangles.
///
/// PRECONDITION: `faces[t]` is the polygon that triangle `t` of the
/// `MeshData` the mesh was built from came from, and each polygon's
/// triangles are next to each other (the mesh may reorder triangles; its
/// `source_triangles` say how).
/// No effect when `faces` doesn't match, or when every polygon was a
/// triangle: a file of triangles keeps the guessed quads, as before.
pub fn keep_polygons(mesh: &Mesh, faces: &[u32]) {
    if faces.is_empty() || faces.windows(2).all(|w| w[0] != w[1]) {
        return;
    }
    let mut mesh_tri = vec![u32::MAX; faces.len()];
    for (t, &s) in mesh.source_triangles().iter().enumerate() {
        match mesh_tri.get_mut(s as usize) {
            Some(slot) => *slot = t as u32,
            None => return,
        }
    }
    // The edge triangles `x` and `y` share, if they share one.
    let shared = |x: u32, y: u32| -> Option<[u32; 2]> {
        let (x, y) = (mesh.triangles.get(x as usize)?, mesh.triangles.get(y as usize)?);
        let mut it = x.iter().copied().filter(|v| y.contains(v));
        let (a, b) = (it.next()?, it.next()?);
        (it.next().is_none() && a != b).then(|| [a.min(b), a.max(b)])
    };
    let (mut diagonals, mut ngon) = (std::collections::HashSet::new(), std::collections::HashSet::new());
    let mut start = 0;
    for run in faces.chunk_by(|a, b| a == b) {
        let ts = &mesh_tri[start..start + run.len()];
        start += run.len();
        match ts {
            [_] => {}
            [x, y] => diagonals.extend(shared(*x, *y)),
            _ => {
                for (i, &x) in ts.iter().enumerate() {
                    ngon.extend(ts[i + 1..].iter().filter_map(|&y| shared(x, y)));
                }
            }
        }
    }
    mesh.set_quad_diagonals(diagonals);
    mesh.set_ngon_edges(ngon);
}

/// Split one polygon (point numbers `poly`) into triangles, given to
/// `out` as positions in `poly`. A quad is split along the diagonal across
/// which its two halves agree best (the one inside a quad that isn't
/// convex); a larger polygon is fanned from its first corner. Points and
/// lines give none.
pub(crate) fn split_polygon(positions: &[Vec3], poly: &[u32], mut out: impl FnMut([usize; 3])) {
    match poly.len() {
        0..=2 => {}
        4 => {
            let p = |i: usize| positions.get(poly[i] as usize).copied().unwrap_or(Vec3::ZERO);
            let normal = |a: usize, b: usize, c: usize| (p(b) - p(a)).cross(p(c) - p(a)).normalize_or_zero();
            let agree_02 = normal(0, 1, 2).dot(normal(0, 2, 3));
            let agree_13 = normal(0, 1, 3).dot(normal(1, 2, 3));
            let halves = if agree_13 > agree_02 + 1e-4 { [[0, 1, 3], [1, 2, 3]] } else { [[0, 1, 2], [0, 2, 3]] };
            halves.into_iter().for_each(out);
        }
        n => (1..n - 1).for_each(|k| out([0, k, k + 1])),
    }
}

fn is_ascii_stl(bytes: &[u8]) -> bool {
    // Binary files may also start with "solid"; trust the size check first.
    if bytes.len() >= 84 {
        let n = u32::from_le_bytes([bytes[80], bytes[81], bytes[82], bytes[83]]) as usize;
        if 84 + n * 50 == bytes.len() {
            return false;
        }
    }
    bytes.trim_ascii_start().starts_with(b"solid")
}

fn parse_binary_stl(bytes: &[u8]) -> Result<Vec<Vec3>> {
    if bytes.len() < 84 {
        return Err(Error::Format("STL too short".into()));
    }
    let n = u32::from_le_bytes([bytes[80], bytes[81], bytes[82], bytes[83]]) as usize;
    let body = &bytes[84..];
    if body.len() < n.checked_mul(50).ok_or_else(|| Error::Format("STL triangle count overflow".into()))? {
        return Err(Error::Format("STL truncated".into()));
    }
    let f = |b: &[u8], i: usize| f32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let mut out = Vec::with_capacity(n * 3);
    for t in body.as_chunks::<50>().0.iter().take(n) {
        for k in 0..3 {
            let o = 12 + k * 12;
            out.push(Vec3::new(f(t, o), f(t, o + 4), f(t, o + 8)));
        }
    }
    Ok(out)
}

fn parse_ascii_stl(bytes: &[u8]) -> Result<Vec<Vec3>> {
    let text = std::str::from_utf8(bytes).map_err(|_| Error::Format("STL is not UTF-8".into()))?;
    let mut out = Vec::new();
    for line in text.lines() {
        let mut it = line.split_whitespace();
        if it.next() == Some("vertex") {
            let mut c = [0f32; 3];
            for v in &mut c {
                *v = it
                    .next()
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| Error::Format(format!("bad vertex line: {line}")))?;
            }
            out.push(Vec3::from(c));
        }
    }
    if out.len() % 3 != 0 {
        return Err(Error::Format("vertex count not a multiple of 3".into()));
    }
    Ok(out)
}

pub fn write_obj(mesh: &Mesh, w: &mut impl Write) -> io::Result<()> {
    writeln!(w, "# Exported by OxyBrush {}", env!("CARGO_PKG_VERSION"))?;
    let painted = mesh.is_painted();
    for (v, p) in mesh.positions.iter().enumerate() {
        if painted {
            let c = mesh.color[v];
            writeln!(w, "v {} {} {} {} {} {}", p.x, p.y, p.z, c.x, c.y, c.z)?;
        } else {
            writeln!(w, "v {} {} {}", p.x, p.y, p.z)?;
        }
    }
    for n in &mesh.normals {
        writeln!(w, "vn {} {} {}", n.x, n.y, n.z)?;
    }
    let (list, corners) = dedupe_uvs(mesh.uvs());
    for uv in &list {
        writeln!(w, "vt {} {}", uv.x, uv.y)?;
    }
    let uvs = mesh.has_uvs().then_some(ObjUvs { corners: &corners, base: 1 });
    write_obj_faces_with_diagonals(&mesh.positions, &mesh.triangles, 1, Some(mesh.quad_diagonals_ref()), uvs, w)
}

/// UV indices for OBJ faces: per triangle, each corner's `vt` number
/// (0-based within `uvs`), and the number of the first `vt` line.
pub(crate) struct ObjUvs<'a> {
    pub corners: &'a [[u32; 3]],
    pub base: u32,
}

/// The unique UVs of `corner_uvs` (per triangle corner) and each corner's
/// index into them, for `vt` lines.
pub(crate) fn dedupe_uvs(corner_uvs: &[[Vec2; 3]]) -> (Vec<Vec2>, Vec<[u32; 3]>) {
    let mut index: std::collections::HashMap<[u32; 2], u32> = std::collections::HashMap::new();
    let mut list = Vec::new();
    let corners = corner_uvs
        .iter()
        .map(|t| {
            t.map(|uv| {
                *index.entry([uv.x.to_bits(), uv.y.to_bits()]).or_insert_with(|| {
                    list.push(uv);
                    list.len() as u32 - 1
                })
            })
        })
        .collect();
    (list, corners)
}

pub(crate) fn write_obj_faces_with_diagonals(
    positions: &[glam::Vec3],
    triangles: &[[u32; 3]],
    base: u32,
    diagonals: Option<&std::collections::HashSet<[u32; 2]>>,
    uvs: Option<ObjUvs>,
    w: &mut impl Write,
) -> io::Result<()> {
    let owned;
    let diagonals = match diagonals {
        Some(d) => d,
        None => {
            owned = oxy_mesh::topo::find_quad_diagonals(positions, triangles);
            &owned
        }
    };
    // `vt` number of point `v` in triangle `t` (1-based), if any.
    let vt = |t: usize, v: u32| -> Option<u32> {
        let u = uvs.as_ref()?;
        let k = triangles[t].iter().position(|&x| x == v)?;
        Some(u.corners[t][k] + u.base)
    };
    let corner = |t: usize, v: u32| -> String {
        let a = v + base;
        match vt(t, v) {
            Some(tv) => format!("{a}/{tv}/{a}"),
            None => format!("{a}//{a}"),
        }
    };
    let tri_line = |t: usize| -> String {
        let [a, b, c] = triangles[t].map(|v| corner(t, v));
        format!("f {a} {b} {c}")
    };
    // A quad from triangles t1 and t2 sharing edge (u, v), in t1's winding.
    // None when a UV seam runs along the shared edge.
    let quad_line = |t1: usize, t2: usize, u: u32, v: u32| -> Option<String> {
        if vt(t1, u) != vt(t2, u) || vt(t1, v) != vt(t2, v) {
            return None;
        }
        let a1 = triangles[t1];
        let b = a1.iter().copied().find(|&x| x != u && x != v)?;
        let d = triangles[t2].iter().copied().find(|&x| x != u && x != v)?;
        let (q0, q1, q2, q3) = if (a1[0] == u && a1[1] == b) || (a1[1] == u && a1[2] == b) || (a1[2] == u && a1[0] == b)
        {
            (u, b, v, d)
        } else {
            (v, b, u, d)
        };
        Some(format!("f {} {} {} {}", corner(t1, q0), corner(t1, q1), corner(t1, q2), corner(t2, q3)))
    };
    if diagonals.is_empty() {
        for t in 0..triangles.len() {
            writeln!(w, "{}", tri_line(t))?;
        }
        return Ok(());
    }
    let mut used = vec![false; triangles.len()];

    // Pass 1: consecutive pairs sharing a quad diagonal
    if triangles.len() >= 2 {
        for i in (0..triangles.len() - 1).step_by(2) {
            let (t1, t2) = (triangles[i], triangles[i + 1]);
            let shared: Vec<u32> = t1.iter().copied().filter(|v| t2.contains(v)).collect();
            if shared.len() == 2 {
                let key = [shared[0].min(shared[1]), shared[0].max(shared[1])];
                if diagonals.contains(&key)
                    && let Some(line) = quad_line(i, i + 1, shared[0], shared[1])
                {
                    writeln!(w, "{line}")?;
                    used[i] = true;
                    used[i + 1] = true;
                }
            }
        }
    }

    // Pass 2: pair non-consecutive triangles sharing a quad diagonal
    let mut edge_map: std::collections::HashMap<[u32; 2], usize> =
        std::collections::HashMap::with_capacity(triangles.len());
    for (i, t) in triangles.iter().enumerate() {
        if used[i] {
            continue;
        }
        for (u, v) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            let key = [u.min(v), u.max(v)];
            if diagonals.contains(&key) {
                if let Some(&other) = edge_map.get(&key) {
                    if !used[other]
                        && let Some(line) = quad_line(i, other, u, v)
                    {
                        writeln!(w, "{line}")?;
                        used[i] = true;
                        used[other] = true;
                        edge_map.remove(&key);
                        break;
                    }
                } else {
                    edge_map.insert(key, i);
                }
            }
        }
    }

    // Remaining standalone triangles
    for (i, done) in used.iter().enumerate() {
        if !done {
            writeln!(w, "{}", tri_line(i))?;
        }
    }
    Ok(())
}

pub fn write_stl(mesh: &Mesh, w: &mut impl Write) -> io::Result<()> {
    let mut header = [0u8; 80];
    let tag = b"OxyBrush binary STL";
    header[..tag.len()].copy_from_slice(tag);
    w.write_all(&header)?;
    w.write_all(&(mesh.triangle_count() as u32).to_le_bytes())?;
    for t in 0..mesh.triangle_count() as u32 {
        let n = mesh.face_normal_unnormalized(t).normalize_or_zero();
        for v in [n].into_iter().chain(mesh.triangles[t as usize].map(|i| mesh.positions[i as usize])) {
            for c in v.to_array() {
                w.write_all(&c.to_le_bytes())?;
            }
        }
        w.write_all(&[0, 0])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxy_mesh::primitives;

    /// A grid of `n`×`n` quads with every other point raised by `lift`, so
    /// each quad is folded along its diagonal (not flat), as OBJ text.
    fn folded_grid_obj(n: usize, lift: f32) -> String {
        let mut text = String::new();
        for j in 0..=n {
            for i in 0..=n {
                let z = if (i + j) % 2 == 0 { lift } else { 0.0 };
                text.push_str(&format!("v {i} {j} {z}\n"));
            }
        }
        for j in 0..n {
            for i in 0..n {
                let a = j * (n + 1) + i + 1;
                text.push_str(&format!("f {a} {} {} {}\n", a + 1, a + n + 2, a + n + 1));
            }
        }
        text
    }

    fn temp_obj(name: &str, text: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("oxy-io-polys-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, text).unwrap();
        p
    }

    #[test]
    fn folded_quads_in_an_obj_stay_quads() {
        // Folded about 77° across the diagonal: the shape alone doesn't say
        // these are quads (the old import made 72 triangles of them).
        let p = temp_obj("folded.obj", &folded_grid_obj(6, 0.8));
        let mesh = import(&p).unwrap();
        assert_eq!(mesh.quad_and_triangle_counts(), (36, 0));
        assert!(mesh.known_polygons().is_some());
        // Quad subdivision then makes 4 quads of each, not 3 of each half.
        assert_eq!(oxy_mesh::multires::Multires::first_quad_level_triangles(&mesh, None), 36 * 4 * 2);
        let pieces = import_pieces(&p).unwrap();
        assert_eq!(pieces[0].1.quad_count(), 36);
    }

    #[test]
    fn obj_polygons_keep_their_uvs_and_ngons() {
        // A pentagon and a quad with texture coordinates, then a triangle.
        let text = "v 0 0 0\nv 2 0 0\nv 3 1 0\nv 1 2 0\nv -1 1 0\nv 2 -2 0\nv 0 -2 0\nv 5 5 0\n\
                    vt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nvt 0.5 0.5\n\
                    f 1/1 2/2 3/3 4/4 5/5\nf 1/1 7/4 6/3 2/2\nf 2 8 3\n";
        let mesh = import(&temp_obj("ngon.obj", text)).unwrap();
        assert_eq!(mesh.triangle_count(), 3 + 2 + 1);
        let (diagonals, ngon) = mesh.known_polygons().unwrap();
        assert_eq!((diagonals.len(), ngon.len()), (1, 2), "one quad diagonal, two edges inside the pentagon");
        assert_eq!(mesh.quad_and_triangle_counts(), (1, 4));
        // Quad subdivision sees a pentagon, a quad and a triangle.
        assert_eq!(oxy_mesh::multires::Multires::first_quad_level_triangles(&mesh, None), 2 * (5 + 4 + 3));
        // Each corner kept its own texture coordinate.
        let p0 = mesh.positions.iter().position(|p| *p == Vec3::ZERO).unwrap() as u32;
        for (t, tri) in mesh.triangles.iter().enumerate() {
            if let Some(k) = tri.iter().position(|&v| v == p0) {
                assert_eq!(mesh.uvs()[t][k], Vec2::ZERO);
            }
        }
    }

    #[test]
    fn a_quad_that_is_not_convex_splits_inside_itself() {
        // An arrowhead: corner 3 points in, so the 1–3 diagonal lies outside.
        let p = [Vec3::ZERO, Vec3::new(2.0, 0.0, 0.0), Vec3::new(0.0, 2.0, 0.0), Vec3::new(0.5, 0.5, 0.0)];
        let poly = [0, 1, 3, 2];
        let mut tris = Vec::new();
        split_polygon(&p, &poly, |t| tris.push(t));
        let up = |t: [usize; 3]| {
            let [a, b, c] = t.map(|k| p[poly[k] as usize]);
            (b - a).cross(c - a).z
        };
        assert!(tris.iter().all(|&t| up(t) > 0.0), "both halves face the same way: {tris:?}");
        split_polygon(&p, &[0, 1], |_| panic!("a line gives no triangles"));
    }

    #[test]
    fn an_obj_of_triangles_still_guesses_its_quads() {
        // Two triangles making a flat square: guessed as one quad, as before.
        let text = "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nf 1 2 3\nf 1 3 4\n";
        let mesh = import(&temp_obj("tris.obj", text)).unwrap();
        assert!(mesh.known_polygons().is_none());
        assert_eq!(mesh.quad_count(), 1);
    }

    #[test]
    fn obj_objects_become_separate_pieces() {
        let dir = std::env::temp_dir().join(format!("oxy-io-pieces-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("scene.obj");
        let tri = |o: f32| format!("v {o} 0 0\nv {} 0 0\nv {o} 1 0\nv {} 1 0\n", o + 1.0, o + 1.0);
        let text = format!(
            "o Head\n{}f 1 2 3\nf 2 4 3\no Hat\n{}f 5 6 7\nf 6 8 7\ng Head\n{}f 9 10 11\no Empty\n",
            tri(0.0),
            tri(5.0),
            tri(10.0)
        );
        std::fs::write(&p, text).unwrap();
        let pieces = import_pieces(&p).unwrap();
        let names: Vec<&str> = pieces.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["Head", "Hat"], "same names combine, empty objects are skipped");
        assert_eq!(pieces[0].1.triangle_count(), 3);
        assert_eq!(pieces[1].1.triangle_count(), 2);
        // The single-mesh import still combines everything.
        assert_eq!(import(&p).unwrap().triangle_count(), 5);
        // A file without object names is one piece named after the file.
        std::fs::write(&p, format!("{}f 1 2 3\n", tri(0.0))).unwrap();
        assert_eq!(import_pieces(&p).unwrap()[0].0, "scene");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn obj_materials_are_ignored_even_when_broken() {
        let dir = std::env::temp_dir().join(format!("oxy-io-mtl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("model.obj");
        // A missing .mtl, a bare `usemtl` (which used to fail the whole
        // import with "material parse error"), material switches inside an
        // object, and a name that isn't UTF-8.
        let text = b"mtllib missing.mtl\no Body\nusemtl\nv 0 0 0\nv 1 0 0\nv 0 1 0\nv 1 1 0\nf 1 2 3\nusemtl Skin\nf 2 4 3\no Hat\xe9\nusemtl  \nv 0 0 1\nv 1 0 1\nv 0 1 1\nf 5 6 7\n".to_vec();
        std::fs::write(&p, &text).unwrap();
        let pieces = import_pieces(&p).unwrap();
        assert_eq!(pieces.len(), 2, "material switches don't split an object");
        assert_eq!(pieces[0].0, "Body");
        assert_eq!(pieces[0].1.triangle_count(), 2);
        assert_eq!(pieces[1].1.triangle_count(), 1);
        assert_eq!(import(&p).unwrap().triangle_count(), 3);
        // A broken .mtl next to the file changes nothing.
        std::fs::write(dir.join("missing.mtl"), "newmtl Skin\nKd one two three\n").unwrap();
        assert_eq!(import_pieces(&p).unwrap().len(), 2);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn stl_roundtrip_welds() {
        let m = primitives::icosphere(3, 1.0);
        let mut buf = Vec::new();
        write_stl(&m, &mut buf).unwrap();
        let back = import_stl(&buf).unwrap();
        assert_eq!(back.triangle_count(), m.triangle_count());
        assert_eq!(back.vertex_count(), m.vertex_count());
    }

    #[test]
    fn ascii_stl() {
        let src = b"solid t\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid t\n";
        assert_eq!(import_stl(src).unwrap().triangle_count(), 1);
    }

    /// Import OBJ `text` from a temporary file.
    fn import_text(name: &str, text: &str) -> Mesh {
        let dir = std::env::temp_dir().join(format!("oxy-io-color-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("m.obj");
        std::fs::write(&path, text).unwrap();
        let m = import(&path).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        m
    }

    fn color_at(m: &Mesh, p: Vec3) -> Vec3 {
        let v = m.positions.iter().position(|q| q.distance(p) < 1e-5).unwrap();
        m.color[v]
    }

    #[test]
    fn obj_vertex_colors_import_in_every_common_form() {
        let quad = "f 1 2 3 4\n";
        // v x y z r g b, 0..1.
        let m = import_text("float", &format!("v 0 0 0 1 0 0\nv 1 0 0 0 1 0\nv 1 1 0 0 0 1\nv 0 1 0 1 1 1\n{quad}"));
        assert!(m.is_painted());
        assert_eq!(color_at(&m, Vec3::new(1.0, 0.0, 0.0)), Vec3::new(0.0, 1.0, 0.0));
        // 0..255.
        let m = import_text(
            "bytes",
            &format!("v 0 0 0 255 0 0\nv 1 0 0 0 255 0\nv 1 1 0 0 0 255\nv 0 1 0 51 51 51\n{quad}"),
        );
        assert!((color_at(&m, Vec3::new(0.0, 1.0, 0.0)) - Vec3::splat(0.2)).length() < 1e-6);
        // #MRGB comment blocks (mask byte first, then red, green, blue), split over two lines.
        let mrgb =
            format!("v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\n#MRGB ffff0000ff00ff00\n#MRGB ff0000ffff336699\n{quad}");
        let m = import_text("mrgb", &mrgb);
        assert!(m.is_painted());
        assert_eq!(color_at(&m, Vec3::ZERO), Vec3::new(1.0, 0.0, 0.0));
        assert_eq!(color_at(&m, Vec3::new(1.0, 1.0, 0.0)), Vec3::new(0.0, 0.0, 1.0));
        assert!((color_at(&m, Vec3::new(0.0, 1.0, 0.0)) - Vec3::new(0.2, 0.4, 0.6)).length() < 1e-5);
        // A block that doesn't match the vertices is ignored; the mesh still loads.
        let m = import_text("short", &format!("v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\n#MRGB ffff0000\n{quad}"));
        assert!(!m.is_painted());
        assert_eq!(m.triangle_count(), 2);
        // No colors: unpainted, as before.
        let m = import_text("plain", &format!("v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\n{quad}"));
        assert!(!m.is_painted());
        // Colors stay with their own piece when objects are kept apart.
        let dir = std::env::temp_dir().join(format!("oxy-io-color-pieces-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("two.obj");
        std::fs::write(
            &path,
            "o red\nv 0 0 0 1 0 0\nv 1 0 0 1 0 0\nv 0 1 0 1 0 0\nf 1 2 3\n\
             o blue\nv 5 0 0 0 0 1\nv 6 0 0 0 0 1\nv 5 1 0 0 0 1\nf 4 5 6\n",
        )
        .unwrap();
        let pieces = import_pieces(&path).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(pieces.len(), 2);
        assert!(pieces[0].1.color.iter().all(|&c| c == Vec3::X));
        assert!(pieces[1].1.color.iter().all(|&c| c == Vec3::Z));
    }

    #[test]
    fn ply_import_brings_its_colors() {
        let mut m = primitives::icosphere(1, 1.0);
        m.color = m.positions.iter().map(|p| (*p * 0.5 + Vec3::splat(0.5)).clamp(Vec3::ZERO, Vec3::ONE)).collect();
        let mut bytes = Vec::new();
        write_ply(&m, &mut bytes).unwrap();
        let back = import_ply(&bytes).unwrap();
        assert_eq!(back.triangle_count(), m.triangle_count());
        assert!(back.is_painted());
        for (p, c) in back.positions.iter().zip(&back.color) {
            let want = (*p * 0.5 + Vec3::splat(0.5)).clamp(Vec3::ZERO, Vec3::ONE);
            assert!((*c - want).abs().max_element() < 0.01, "{c} vs {want}");
        }
    }

    #[test]
    fn obj_roundtrip() {
        let m = primitives::cube(3, 1.0);
        let dir = std::env::temp_dir().join(format!("oxy-io-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("cube.obj");
        export(&m, &p).unwrap();
        let back = import(&p).unwrap();
        assert_eq!(back.triangle_count(), m.triangle_count());
        assert_eq!(back.vertex_count(), m.vertex_count());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn test_obj_writes_quads() {
        let m = primitives::cube(1, 1.0);
        let mut buf = Vec::new();
        write_obj(&m, &mut buf).unwrap();
        let text = String::from_utf8(buf).unwrap();
        // A 1-division cube has 6 quads
        let quad_count = text.lines().filter(|l| l.split_whitespace().count() == 5 && l.starts_with("f ")).count();
        assert_eq!(quad_count, 6);
    }

    #[test]
    fn truncated_stl_is_an_error() {
        let mut bytes = vec![0u8; 84];
        bytes[80] = 10;
        assert!(import_stl(&bytes).is_err());
    }

    #[test]
    fn corrupt_indices_and_nan_reject() {
        let pos = vec![Vec3::ZERO, Vec3::X, Vec3::Y];
        // Index 5 is out of bounds for 3 vertices
        let bad_tris = vec![[0, 1, 5]];
        assert!(finish(pos.clone(), bad_tris, Vec::new(), Vec::new()).is_err());

        // NaN position is rejected
        let nan_pos = vec![Vec3::ZERO, Vec3::new(f32::NAN, 1.0, 0.0), Vec3::Y];
        let good_tris = vec![[0, 1, 2]];
        assert!(finish(nan_pos, good_tris, Vec::new(), Vec::new()).is_err());
    }

    #[test]
    fn ztl_and_zpr_import_if_present() {
        let dir = Path::new("/home/cris/ztl files");
        if !dir.exists() {
            return;
        }

        let ztl_path = dir.join("T-shirt.ztl");
        if ztl_path.exists() {
            let mesh = import(&ztl_path).expect("failed to import T-shirt.ztl mesh");
            assert!(mesh.vertex_count() > 0);
            assert!(mesh.triangle_count() > 0);

            let pieces = import_pieces(&ztl_path).expect("failed to import T-shirt.ztl pieces");
            assert!(!pieces.is_empty());
            assert_eq!(pieces[0].0, "Low_T_shirt");
        }

        let zpr_path = dir.join("DefaultProject.ZPR");
        if zpr_path.exists() {
            let pieces = import_pieces(&zpr_path).expect("failed to import DefaultProject.ZPR pieces");
            assert!(!pieces.is_empty());
        }
    }

    #[test]
    fn fbx_synthetic_quad_mesh() {
        let fbx = b"; FBX 7.4.0 project file\n\
FBXHeaderExtension:  {\n\
    FBXHeaderVersion: 1003\n\
    FBXVersion: 7400\n\
}\n\
Objects:  {\n\
    Model: 100, \"Model::TestQuad\", \"Mesh\" {\n\
    }\n\
    Geometry: 200, \"Geometry::\", \"Mesh\" {\n\
        Vertices: *12 {\n\
            a: 0,0,0, 1,0,0, 1,1,0, 0,1,0\n\
        }\n\
        PolygonVertexIndex: *4 {\n\
            a: 0,1,2,-4\n\
        }\n\
    }\n\
}\n\
Connections:  {\n\
    C: \"OO\",200,100\n\
}\n";
        let pieces = fbx_import::import_pieces(fbx, "Test").expect("parse synthetic FBX");
        assert_eq!(pieces.len(), 1);
        let (ref name, ref mesh) = pieces[0];
        assert_eq!(name, "TestQuad");
        assert_eq!(mesh.triangle_count(), 2);
        assert_eq!(mesh.vertex_count(), 4);
    }

    #[test]
    fn fbx_import_if_present() {
        let dir = Path::new("/home/cris/oxylabs/FbxFiles");
        if !dir.exists() {
            return;
        }

        let p1 = dir.join("Dragon 2.5_fbx.fbx");
        if p1.exists() {
            let m = import(&p1).expect("import Dragon 2.5");
            assert_eq!(m.triangle_count(), 37986);
            assert_eq!(m.vertex_count(), 19381);
            let pieces = import_pieces(&p1).expect("import pieces Dragon 2.5");
            assert_eq!(pieces.len(), 1);
            assert_eq!(pieces[0].0, "Cube");
        }

        let p2 = dir.join("Dragon_Baked_Actions_fbx_7.4_binary.fbx");
        if p2.exists() {
            let m = import(&p2).expect("import Dragon 7.4 binary");
            assert_eq!(m.triangle_count(), 37986);
            assert_eq!(m.vertex_count(), 19381);
            let pieces = import_pieces(&p2).expect("import pieces Dragon 7.4 binary");
            assert_eq!(pieces.len(), 1);
            assert_eq!(pieces[0].0, "Dragon_Mesh");
        }

        let p3 = dir.join("Dragon_Baked_Actions_fbx_6.1_ASCII.fbx");
        if p3.exists() {
            let m = import(&p3).expect("import Dragon 6.1 ASCII");
            assert_eq!(m.triangle_count(), 37986);
            assert_eq!(m.vertex_count(), 19381);
            let pieces = import_pieces(&p3).expect("import pieces Dragon 6.1 ASCII");
            assert_eq!(pieces.len(), 1);
            assert_eq!(pieces[0].0, "Dragon_Mesh");
        }
    }
}
