//! PLY export (binary little-endian): positions and normals per vertex,
//! triangles as 3-index lists. Read by Blender, MeshLab, CloudCompare and
//! most 3D-printing tools.
//!
//! PLY import ([`read_ply`]): ASCII and binary (either byte order), the
//! vertex `x y z` and, when present, `red green blue` (integers 0..255 or
//! floats 0..1), and the face index lists (polygons are fanned into
//! triangles). Other elements and properties are skipped. Format as
//! described by Greg Turk, "The PLY Polygon File Format" (1994).

use glam::Vec3;
use oxy_mesh::Mesh;
use std::io::{self, Write};

/// A PLY file's points, triangles and per-point colors (empty if none).
pub struct PlyData {
    pub positions: Vec<Vec3>,
    pub triangles: Vec<[u32; 3]>,
    pub colors: Vec<Vec3>,
}

#[derive(Clone, Copy, PartialEq)]
enum Encoding {
    Ascii,
    Little,
    Big,
}

#[derive(Clone, Copy, Debug)]
enum Scalar {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    F32,
    F64,
}

impl Scalar {
    fn parse(s: &str) -> Option<Scalar> {
        Some(match s {
            "char" | "int8" => Scalar::I8,
            "uchar" | "uint8" => Scalar::U8,
            "short" | "int16" => Scalar::I16,
            "ushort" | "uint16" => Scalar::U16,
            "int" | "int32" => Scalar::I32,
            "uint" | "uint32" => Scalar::U32,
            "float" | "float32" => Scalar::F32,
            "double" | "float64" => Scalar::F64,
            _ => return None,
        })
    }

    fn size(self) -> usize {
        match self {
            Scalar::I8 | Scalar::U8 => 1,
            Scalar::I16 | Scalar::U16 => 2,
            Scalar::I32 | Scalar::U32 | Scalar::F32 => 4,
            Scalar::F64 => 8,
        }
    }

    fn is_integer(self) -> bool {
        !matches!(self, Scalar::F32 | Scalar::F64)
    }
}

struct Property {
    name: String,
    /// `Some(count type)` for a list.
    list: Option<Scalar>,
    kind: Scalar,
}

struct Element {
    name: String,
    count: usize,
    props: Vec<Property>,
}

/// Reads values one after another from the body.
struct Body<'a> {
    bytes: &'a [u8],
    pos: usize,
    encoding: Encoding,
    words: Option<std::str::SplitAsciiWhitespace<'a>>,
}

impl Body<'_> {
    fn value(&mut self, kind: Scalar) -> Result<f64, String> {
        if self.encoding == Encoding::Ascii {
            let w = self.words.as_mut().and_then(|w| w.next()).ok_or("the file ends early")?;
            return w.parse::<f64>().map_err(|_| format!("not a number: {w:?}"));
        }
        let n = kind.size();
        let raw = self.bytes.get(self.pos..self.pos + n).ok_or("the file ends early")?;
        self.pos += n;
        let mut b = [0u8; 8];
        b[..n].copy_from_slice(raw);
        if self.encoding == Encoding::Big {
            b[..n].reverse();
        }
        Ok(match kind {
            Scalar::I8 => b[0] as i8 as f64,
            Scalar::U8 => b[0] as f64,
            Scalar::I16 => i16::from_le_bytes([b[0], b[1]]) as f64,
            Scalar::U16 => u16::from_le_bytes([b[0], b[1]]) as f64,
            Scalar::I32 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
            Scalar::U32 => u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
            Scalar::F32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
            Scalar::F64 => f64::from_le_bytes(b),
        })
    }
}

fn header_and_body(bytes: &[u8]) -> Result<(Vec<Element>, Body<'_>), String> {
    let end = bytes.windows(10).position(|w| w == b"end_header").ok_or("no PLY header")?;
    let header = std::str::from_utf8(&bytes[..end]).map_err(|_| "the PLY header isn't text")?;
    let mut lines = header.lines();
    if lines.next().map(str::trim) != Some("ply") {
        return Err("not a PLY file".into());
    }
    let mut encoding = None;
    let mut elements: Vec<Element> = Vec::new();
    for line in lines {
        let w: Vec<&str> = line.split_whitespace().collect();
        match w.as_slice() {
            ["format", f, ..] => {
                encoding = Some(match *f {
                    "ascii" => Encoding::Ascii,
                    "binary_little_endian" => Encoding::Little,
                    "binary_big_endian" => Encoding::Big,
                    other => return Err(format!("unknown PLY format {other}")),
                })
            }
            ["element", name, count] => elements.push(Element {
                name: name.to_string(),
                count: count.parse().map_err(|_| format!("bad element count {count}"))?,
                props: Vec::new(),
            }),
            ["property", "list", count, kind, name] => {
                elements.last_mut().ok_or("property before element")?.props.push(Property {
                    name: name.to_string(),
                    list: Some(Scalar::parse(count).ok_or(format!("unknown type {count}"))?),
                    kind: Scalar::parse(kind).ok_or(format!("unknown type {kind}"))?,
                })
            }
            ["property", kind, name] => elements.last_mut().ok_or("property before element")?.props.push(Property {
                name: name.to_string(),
                list: None,
                kind: Scalar::parse(kind).ok_or(format!("unknown type {kind}"))?,
            }),
            _ => {}
        }
    }
    let encoding = encoding.ok_or("no PLY format line")?;
    // The body starts after the newline that ends "end_header".
    let mut start = end + "end_header".len();
    while start < bytes.len() && bytes[start] != b'\n' {
        start += 1;
    }
    let body_bytes = &bytes[(start + 1).min(bytes.len())..];
    let text;
    let mut body = Body { bytes: body_bytes, pos: 0, encoding, words: None };
    if encoding == Encoding::Ascii {
        text = std::str::from_utf8(body_bytes).map_err(|_| "the PLY body isn't text")?;
        body.words = Some(text.split_ascii_whitespace());
    }
    Ok((elements, body))
}

/// Read a PLY file (see the module docs). Errors are plain text.
pub fn read_ply(bytes: &[u8]) -> Result<PlyData, String> {
    let (elements, mut body) = header_and_body(bytes)?;
    let mut out = PlyData { positions: Vec::new(), triangles: Vec::new(), colors: Vec::new() };
    for el in &elements {
        let is_vertex = el.name == "vertex";
        let is_face = el.name == "face";
        let find = |n: &str| el.props.iter().position(|p| p.name == n);
        let (xi, yi, zi) = (find("x"), find("y"), find("z"));
        let (ri, gi, bi) = (find("red").or(find("r")), find("green").or(find("g")), find("blue").or(find("b")));
        let has_color = is_vertex && ri.is_some() && gi.is_some() && bi.is_some();
        // Integer colors are 0..255, float ones 0..1.
        let color_scale = ri.map_or(1.0, |i| if el.props[i].kind.is_integer() { 1.0 / 255.0 } else { 1.0 });
        if is_vertex {
            out.positions.reserve(el.count);
        }
        let mut values = vec![0.0f64; el.props.len()];
        for _ in 0..el.count {
            let mut indices: Vec<u32> = Vec::new();
            for (pi, prop) in el.props.iter().enumerate() {
                match prop.list {
                    Some(count_kind) => {
                        let n = body.value(count_kind)? as usize;
                        let face_list = is_face && (prop.name == "vertex_indices" || prop.name == "vertex_index");
                        for _ in 0..n {
                            let v = body.value(prop.kind)?;
                            if face_list {
                                indices.push(v as u32);
                            }
                        }
                    }
                    None => values[pi] = body.value(prop.kind)?,
                }
            }
            if is_vertex {
                let (Some(x), Some(y), Some(z)) = (xi, yi, zi) else { return Err("vertices without x, y, z".into()) };
                out.positions.push(Vec3::new(values[x] as f32, values[y] as f32, values[z] as f32));
                if has_color {
                    let c =
                        Vec3::new(values[ri.unwrap()] as f32, values[gi.unwrap()] as f32, values[bi.unwrap()] as f32);
                    out.colors.push((c * color_scale).clamp(Vec3::ZERO, Vec3::ONE));
                }
            } else if is_face && indices.len() >= 3 {
                for k in 1..indices.len() - 1 {
                    out.triangles.push([indices[0], indices[k], indices[k + 1]]);
                }
            }
        }
    }
    Ok(out)
}

// The constant spherical-harmonic basis used for base color by Gaussian PLY.
const SPLAT_DC: f32 = 0.282_094_8;

/// Read the scalar fields used by standard 3D Gaussian splat PLY files.
/// Base color uses degree-zero spherical harmonics (Kerbl et al., 2023).
pub fn read_splat_ply(bytes: &[u8]) -> Result<Vec<oxy_mesh::splat::Gaussian>, String> {
    use glam::Quat;
    use oxy_mesh::splat::{Gaussian, MAX_SPLATS};
    const NAMES: [&str; 14] = [
        "x", "y", "z", "scale_0", "scale_1", "scale_2", "rot_0", "rot_1", "rot_2", "rot_3", "f_dc_0", "f_dc_1",
        "f_dc_2", "opacity",
    ];

    // Capture headers are small. Bound the header search and allocation before reading vertices.
    if !bytes[..bytes.len().min(64 * 1024)].windows(10).any(|w| w == b"end_header") {
        return Err("Missing or oversized splat PLY header".into());
    }
    let (elements, mut body) = header_and_body(bytes)?;
    let [el] = elements.as_slice() else { return Err("A splat PLY must contain a single vertex element".into()) };
    if el.name != "vertex" || !(1..=MAX_SPLATS).contains(&el.count) || el.props.len() > 256 {
        return Err(format!("A splat PLY needs 1–{MAX_SPLATS} splat vertices"));
    }
    if el.props.iter().any(|p| p.list.is_some()) {
        return Err("Splat vertices need scalar properties".into());
    }
    let mut targets = vec![None; el.props.len()];
    for (out, name) in NAMES.iter().enumerate() {
        let index =
            el.props.iter().position(|p| p.name == *name).ok_or_else(|| format!("Missing splat field {name}"))?;
        targets[index] = Some(out);
    }
    let stride: usize = el.props.iter().map(|p| p.kind.size()).sum();
    if body.encoding != Encoding::Ascii && body.bytes.len() / stride < el.count {
        return Err("Truncated splat PLY body".into());
    }
    let mut out = Vec::with_capacity(el.count);
    let mut data = [0.0; 14];
    for _ in 0..el.count {
        for (prop, &target) in el.props.iter().zip(&targets) {
            let value = body.value(prop.kind)? as f32;
            if let Some(target) = target {
                data[target] = value;
            }
        }
        if !data.iter().all(|v| v.is_finite()) {
            return Err("The splat PLY contains a non-finite value".into());
        }
        let [x, y, z, sx, sy, sz, qw, qx, qy, qz, red, green, blue, logit] = data;
        let rotation = Quat::from_xyzw(qx, qy, qz, qw);
        if rotation.length_squared() <= 1e-12 {
            return Err("The splat PLY contains a zero rotation".into());
        }
        let splat = Gaussian {
            center: Vec3::new(x, y, z),
            radius: Vec3::new(sx.exp(), sy.exp(), sz.exp()),
            rotation: rotation.normalize(),
            color: (Vec3::splat(0.5) + Vec3::new(red, green, blue) * SPLAT_DC).clamp(Vec3::ZERO, Vec3::ONE),
            opacity: if logit < 0.0 {
                let e = logit.exp();
                e / (1.0 + e)
            } else {
                1.0 / (1.0 + (-logit).exp())
            },
        };
        if !splat.valid() {
            return Err("The splat PLY contains an invalid scale, position or rotation".into());
        }
        out.push(splat);
    }
    Ok(out)
}

/// Write a binary little-endian Gaussian PLY. Include the conventional
/// normal and degree-three SH slots for readers that require them. The scan
/// contains only degree-zero color so the extra coefficients are zero.
pub fn write_splat_ply(points: &[oxy_mesh::splat::Gaussian], out: &mut impl Write) -> io::Result<()> {
    use oxy_mesh::splat::{Gaussian, MAX_SPLATS};

    if !(1..=MAX_SPLATS).contains(&points.len()) || points.iter().any(|p| !p.valid()) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid Gaussian scan"));
    }
    write!(
        out,
        "ply\nformat binary_little_endian 1.0\ncomment Exported by OxyBrush {}\nelement vertex {}\n",
        env!("CARGO_PKG_VERSION"),
        points.len()
    )?;
    for field in ["x", "y", "z", "nx", "ny", "nz", "f_dc_0", "f_dc_1", "f_dc_2"] {
        writeln!(out, "property float {field}")?;
    }
    for i in 0..45 {
        writeln!(out, "property float f_rest_{i}")?;
    }
    for field in ["opacity", "scale_0", "scale_1", "scale_2", "rot_0", "rot_1", "rot_2", "rot_3"] {
        writeln!(out, "property float {field}")?;
    }
    writeln!(out, "end_header")?;

    // The logarithm of the maximum radius can round up past the legal
    // endpoint when decoded, so keep that log scale on the inside.
    let max_log = Gaussian::MAX_RADIUS.ln().next_down();
    let mut row = [0.0f32; 62];
    let mut bytes = [0; 62 * 4];
    for point in points {
        row[..3].copy_from_slice(&point.center.to_array());
        row[6..9].copy_from_slice(&((point.color - Vec3::splat(0.5)) / SPLAT_DC).to_array());
        let opacity = point.opacity;
        row[54] = if opacity == 0.0 {
            -104.0
        } else if opacity == 1.0 {
            104.0
        } else {
            opacity.ln() - (-opacity).ln_1p()
        };
        row[55..58].copy_from_slice(&point.radius.to_array().map(|radius| radius.ln().min(max_log)));
        let q = point.rotation.normalize();
        row[58..].copy_from_slice(&[q.w, q.x, q.y, q.z]);
        let (fields, _) = bytes.as_chunks_mut::<4>();
        for (field, value) in fields.iter_mut().zip(row) {
            *field = value.to_le_bytes();
        }
        out.write_all(&bytes)?;
    }
    Ok(())
}

/// Save a scan with the same atomic replacement used for mesh export.
pub fn export_splat_ply(points: &[oxy_mesh::splat::Gaussian], path: &std::path::Path) -> io::Result<()> {
    crate::scene::write_atomic_with(path, |out| write_splat_ply(points, out))
}

pub fn write_ply(mesh: &Mesh, w: &mut impl Write) -> io::Result<()> {
    let painted = mesh.is_painted();
    let color_props = if painted { "property uchar red\nproperty uchar green\nproperty uchar blue\n" } else { "" };
    write!(
        w,
        "ply\nformat binary_little_endian 1.0\ncomment Exported by OxyBrush {}\n\
         element vertex {}\nproperty float x\nproperty float y\nproperty float z\n\
         property float nx\nproperty float ny\nproperty float nz\n{color_props}\
         element face {}\nproperty list uchar uint vertex_indices\nend_header\n",
        env!("CARGO_PKG_VERSION"),
        mesh.vertex_count(),
        mesh.triangle_count()
    )?;
    for (v, (p, n)) in mesh.positions.iter().zip(&mesh.normals).enumerate() {
        for c in p.to_array().into_iter().chain(n.to_array()) {
            w.write_all(&c.to_le_bytes())?;
        }
        if painted {
            // sRGB, 0..=255.
            let c = mesh.color[v].clamp(glam::Vec3::ZERO, glam::Vec3::ONE) * 255.0;
            w.write_all(&[c.x.round() as u8, c.y.round() as u8, c.z.round() as u8])?;
        }
    }
    for t in &mesh.triangles {
        w.write_all(&[3])?;
        for v in t {
            w.write_all(&v.to_le_bytes())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxy_mesh::primitives;

    #[test]
    fn header_and_size_match_the_mesh() {
        let m = primitives::icosphere(2, 1.0);
        let mut out = Vec::new();
        write_ply(&m, &mut out).unwrap();
        let end = out.windows(11).position(|w| w == b"end_header\n").unwrap() + 11;
        let header = std::str::from_utf8(&out[..end]).unwrap();
        assert!(header.contains(&format!("element vertex {}", m.vertex_count())));
        assert!(header.contains(&format!("element face {}", m.triangle_count())));
        assert_eq!(out.len() - end, m.vertex_count() * 24 + m.triangle_count() * 13);
        // First vertex reads back.
        let x = f32::from_le_bytes(out[end..end + 4].try_into().unwrap());
        assert_eq!(x, m.positions[0].x);
        assert!(!header.contains("red"), "no color properties for an unpainted mesh");
    }

    #[test]
    fn reads_back_what_it_writes_and_ascii_with_colors() {
        let mut m = primitives::cube(1, 1.0);
        let n = m.vertex_count();
        m.color = (0..n).map(|v| glam::Vec3::new(v as f32 / n as f32, 0.5, 1.0)).collect();
        let mut bytes = Vec::new();
        write_ply(&m, &mut bytes).unwrap();
        let back = read_ply(&bytes).unwrap();
        assert_eq!(back.positions, m.positions);
        assert_eq!(back.triangles, m.triangles);
        for (a, b) in back.colors.iter().zip(&m.color) {
            assert!((*a - *b).abs().max_element() <= 0.5 / 255.0 + 1e-6, "{a} vs {b}");
        }
        // ASCII, a quad face, float colors, an extra element and property.
        let ascii = "ply\nformat ascii 1.0\ncomment hi\nelement vertex 4\nproperty float x\nproperty float y\n\
                     property float z\nproperty float confidence\nproperty float red\nproperty float green\n\
                     property float blue\nelement face 1\nproperty list uchar int vertex_indices\n\
                     element edge 0\nproperty int vertex1\nend_header\n\
                     0 0 0 1 1 0 0\n1 0 0 1 0 1 0\n1 1 0 1 0 0 1\n0 1 0 1 1 1 1\n4 0 1 2 3\n";
        let d = read_ply(ascii.as_bytes()).unwrap();
        assert_eq!(d.positions.len(), 4);
        assert_eq!(d.triangles, vec![[0, 1, 2], [0, 2, 3]]);
        assert_eq!(d.colors[2], glam::Vec3::new(0.0, 0.0, 1.0));
        assert!(read_ply(b"ply\nformat ascii 1.0\nelement vertex 2\nproperty float x\nend_header\n1\n").is_err());
    }

    #[test]
    fn painted_meshes_write_rgb() {
        let mut m = primitives::icosphere(2, 1.0);
        m.color[0] = glam::Vec3::new(1.0, 0.5, 0.0);
        let mut out = Vec::new();
        write_ply(&m, &mut out).unwrap();
        let end = out.windows(11).position(|w| w == b"end_header\n").unwrap() + 11;
        let header = std::str::from_utf8(&out[..end]).unwrap();
        assert!(header.contains("property uchar red\nproperty uchar green\nproperty uchar blue\n"));
        assert_eq!(out.len() - end, m.vertex_count() * 27 + m.triangle_count() * 13);
        assert_eq!(&out[end + 24..end + 27], &[255, 128, 0]);
        assert_eq!(&out[end + 27 + 24..end + 27 + 27], &[255, 255, 255], "unpainted vertices are white");
    }
}

#[cfg(test)]
mod splat_tests {
    use super::*;

    #[test]
    fn splat_ply_reads_log_scale_rotation_base_color_and_opacity() {
        let mut ply = "ply\nformat ascii 1.0\nelement vertex 1\n".to_owned();
        for field in [
            "x", "y", "z", "scale_0", "scale_1", "scale_2", "rot_0", "rot_1", "rot_2", "rot_3", "f_dc_0", "f_dc_1",
            "f_dc_2", "opacity",
        ] {
            ply.push_str(&format!("property float {field}\n"));
        }
        ply.push_str("end_header\n1 2 3 0 0 -1 2 0 0 0 1 0 -1 0\n");
        let splats = read_splat_ply(ply.as_bytes()).unwrap();
        assert_eq!(splats[0].center, Vec3::new(1.0, 2.0, 3.0));
        assert_eq!(splats[0].rotation, glam::Quat::IDENTITY);
        assert_eq!(splats[0].opacity, 0.5);
        assert!(splats[0].radius.z < splats[0].radius.x);
        assert!(splats[0].color.x > splats[0].color.y && splats[0].color.y > splats[0].color.z);
        assert!(read_splat_ply(ply.replace("vertex 1", "vertex 1000001").as_bytes()).is_err());
        assert!(read_splat_ply(ply.replace("1 2 3", "NaN 2 3").as_bytes()).is_err());
    }

    #[test]
    fn gaussian_export_round_trips_geometry_color_and_opacity() {
        use glam::Quat;
        use oxy_mesh::splat::Gaussian;

        let point = Gaussian {
            center: Vec3::new(2.0, -3.5, 44.0),
            radius: Vec3::new(0.01, 0.4, Gaussian::MAX_RADIUS),
            rotation: Quat::from_rotation_y(0.9),
            color: Vec3::new(0.0, 0.36, 1.0),
            opacity: 0.35,
        };
        let mut points = vec![point];
        points.extend([0.0, f32::from_bits(1), 1.0].map(|opacity| Gaussian { opacity, ..point }));
        let mut ply = Vec::new();
        write_splat_ply(&points, &mut ply).unwrap();
        let end = ply.windows(11).position(|w| w == b"end_header\n").unwrap() + 11;
        let header = std::str::from_utf8(&ply[..end]).unwrap();
        assert_eq!(header.matches("property float f_rest_").count(), 45);
        assert_eq!(ply.len() - end, points.len() * 62 * 4);
        assert!(ply[end + 9 * 4..end + 54 * 4].iter().all(|&b| b == 0));
        let decoded = read_splat_ply(&ply).unwrap();
        for (original, decoded) in points.into_iter().zip(decoded) {
            assert_eq!(decoded.center, original.center);
            assert!(decoded.color.abs_diff_eq(original.color, 2e-7));
            assert!(decoded.rotation.dot(original.rotation).abs() > 0.999_999);
            assert!((decoded.radius / original.radius - Vec3::ONE).abs().max_element() < 2e-6);
            if original.opacity == 0.35 {
                assert!((decoded.opacity - 0.35).abs() < 1e-7);
            } else {
                assert_eq!(decoded.opacity, original.opacity);
            }
        }
    }
}
