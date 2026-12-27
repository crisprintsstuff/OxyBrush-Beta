//! Local GNM v4 Shape templates. Ordinary imports skip the deformation
//! bases. Load a [Shape] explicitly to evaluate identity and expression.
//! Schema and tile conventions: https://github.com/google/GNM/tree/main/gnm/shape
use super::{Error, Result, finish_with_weld};
use glam::{Mat3, Vec2, Vec3};
use std::{fs::File, io::Read, path::Path};
use zip::ZipArchive;

mod body;
mod pose;
mod shape;
pub use body::BodyRig;
pub use shape::{Channel, Shape};

/// One posed control joint, in the same coordinate system as the evaluated mesh.
#[derive(Clone, Copy, Debug)]
pub struct JointFrame {
    pub pivot: Vec3,
    pub axes: Mat3,
    pub parent: Option<usize>,
}

fn invalid(detail: &str) -> Error {
    Error::Format(format!("Google GNM template: {detail}"))
}

/// The published v4 files use NumPy's canonical NPY 1.0 headers. Accept only
/// their little-endian, C-order subset. Validate declared sizes against
/// bounded dimensions, then require exact reads and EOF (including CRC).
struct Model(ZipArchive<File>);

impl Model {
    fn reader<'a>(
        &'a mut self,
        name: &str,
        dtype: &str,
        tail: &[usize],
        max_rows: usize,
    ) -> Result<(impl Read + use<'a>, usize)> {
        let err = || invalid(&format!("missing or invalid {name} array"));
        let mut entry = self.0.by_name(&format!("{name}.npy")).map_err(|_| err())?;
        let width = match dtype {
            "<i8" => 8,
            _ => dtype.strip_prefix("<U").map_or(4, |n| 4 * n.parse::<usize>().expect("fixed Unicode width")),
        };
        let row_size = width * tail.iter().product::<usize>();
        let limit = max_rows * row_size;
        let mut prefix = [0; 10];
        entry.read_exact(&mut prefix).map_err(|_| err())?;
        let len = u16::from_le_bytes([prefix[8], prefix[9]]) as usize;
        if &prefix[..8] != b"\x93NUMPY\x01\x00" || len > 1024 {
            return Err(err());
        }
        let mut header = vec![0; len];
        entry.read_exact(&mut header).map_err(|_| err())?;
        let header = std::str::from_utf8(&header).map_err(|_| err())?.trim_end();
        let size = entry.size().checked_sub((10 + len) as u64).ok_or_else(err)?;
        if size == 0 || size > limit as u64 || !(size as usize).is_multiple_of(row_size) {
            return Err(err());
        }
        let rows = size as usize / row_size;
        let (dtype, shape) = if dtype == "scalar" {
            (format!("<U{rows}"), String::new())
        } else {
            let mut shape = format!("{rows},");
            for (i, n) in tail.iter().enumerate() {
                if i != 0 {
                    shape.push(',');
                }
                shape.push_str(&format!(" {n}"));
            }
            (dtype.to_owned(), shape)
        };
        if header != format!("{{'descr': '{dtype}', 'fortran_order': False, 'shape': ({shape}), }}") {
            return Err(err());
        }
        Ok((entry, size as usize))
    }

    fn array(&mut self, name: &str, dtype: &str, tail: &[usize], max_rows: usize) -> Result<Vec<u8>> {
        let (mut reader, size) = self.reader(name, dtype, tail, max_rows)?;
        let mut bytes = Vec::new();
        reader.by_ref().take(size as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() != size {
            return Err(invalid(&format!("wrong length for {name}")));
        }
        Ok(bytes)
    }

    fn floats(&mut self, name: &str, tail: &[usize], max_rows: usize) -> Result<Vec<f32>> {
        self.array(name, "<f4", tail, max_rows)?
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&b| {
                let x = f32::from_le_bytes(b);
                x.is_finite().then_some(x).ok_or_else(|| invalid(&format!("non-finite {name}")))
            })
            .collect()
    }
}

fn unicode(bytes: &[u8]) -> Result<String> {
    let mut text = String::new();
    for &b in bytes.as_chunks::<4>().0 {
        text.push(char::from_u32(u32::from_le_bytes(b)).ok_or_else(|| invalid("invalid Unicode"))?);
    }
    Ok(text.trim_end_matches('\0').to_owned())
}

// Group names are stable across Head and Body, but their indices differ.
// A face belongs to a region only when all four corners belong to it.
// See GNM's gnm_udim.py. Two regions share the teeth and gums tile.
fn regions(model: &mut Model, vertices: usize) -> Result<Vec<u8>> {
    let labels = model.array("vertex_group_names", "<U32", &[], 128)?;
    let labels = labels.as_chunks::<128>().0.iter().map(|s| unicode(s)).collect::<Result<Vec<_>>>()?;
    let weights = model.floats("vertex_groups", &[vertices], labels.len())?;
    if weights.len() != labels.len() * vertices {
        return Err(invalid("vertex group count mismatch"));
    }
    let group = |name: &str| -> Result<&[f32]> {
        let i = labels.iter().position(|s| s == name).ok_or_else(|| invalid(&format!("missing {name}")))?;
        Ok(&weights[i * vertices..(i + 1) * vertices])
    };
    let skin = group("skin")?;
    let left = group("left_eye")?;
    let right = group("right_eye")?;
    let inside = group("eye_interiors")?;
    let outside = group("eye_exteriors")?;
    let upper = group("upper_teeth_and_gums")?;
    let lower = group("lower_teeth_and_gums")?;
    let tongue = group("tongue")?;
    Ok((0..vertices)
        .map(|v| {
            let membership = [
                skin[v] > 0.,
                left[v] > 0. && inside[v] > 0.,
                left[v] > 0. && outside[v] > 0.,
                right[v] > 0. && inside[v] > 0.,
                right[v] > 0. && outside[v] > 0.,
                upper[v] > 0. || lower[v] > 0.,
                tongue[v] > 0.,
            ];
            membership.iter().enumerate().fold(0, |bits, (i, &yes)| bits | (u8::from(yes) << i))
        })
        .collect())
}

pub(super) fn import(path: &Path) -> Result<oxy_mesh::Mesh> {
    open(path).map(|(_, mesh, _)| mesh)
}

fn open(path: &Path) -> Result<(Model, oxy_mesh::Mesh, String)> {
    open_file(File::open(path)?)
}

fn open_file(file: File) -> Result<(Model, oxy_mesh::Mesh, String)> {
    if file.metadata()?.len() > 128 * 1024 * 1024 {
        return Err(invalid("archive exceeds 128 MiB"));
    }
    let mut model = Model(ZipArchive::new(file).map_err(|_| invalid("expected a GNM v4 .npz file"))?);
    let variant = unicode(&model.array("variant", "scalar", &[], 16)?)?;
    if unicode(&model.array("version", "scalar", &[], 16)?)? != "4.0"
        || !matches!(variant.as_str(), "head" | "openxr_head" | "body")
    {
        return Err(invalid("expected v4.0 Head, OpenXR Head or Body"));
    }
    let positions: Vec<_> = model
        .floats("template_vertex_positions", &[3], 65_536)?
        .as_chunks::<3>()
        .0
        .iter()
        .map(|&p| Vec3::from(p))
        .collect();
    let masks = regions(&mut model, positions.len())?;
    let quads = model.array("quads", "<i4", &[4], 65_536)?;
    let n = quads.len() / 16;
    let uv = model.floats("quad_uvs", &[4, 2], n)?;
    if uv.len() != n * 8 || uv.iter().any(|x| !(0.0..1.0).contains(x)) {
        return Err(invalid("expected four unit-square UVs per quad"));
    }
    let mut triangles = Vec::with_capacity(n * 2);
    let mut corners = Vec::with_capacity(n * 2);
    let mut groups = Vec::with_capacity(n * 2);
    let mut faces = Vec::with_capacity(n * 2);
    for (i, bytes) in quads.as_chunks::<16>().0.iter().enumerate() {
        let q: [u32; 4] = std::array::from_fn(|j| u32::from_le_bytes(bytes.as_chunks::<4>().0[j]));
        if q.iter().enumerate().any(|(j, &v)| v as usize >= positions.len() || q[..j].contains(&v)) {
            return Err(invalid("quad has invalid or repeated vertex indices"));
        }
        let common = q.iter().fold(u8::MAX, |mask, &v| mask & masks[v as usize]);
        if common.count_ones() != 1 {
            return Err(invalid("quad has no unique UV region"));
        }
        let tile = common.trailing_zeros();
        // Use the same 0–2 diagonal as the GNM triangle buffers. Store
        // each pair consecutively for keep_polygons, without welding.
        for indices in [[0, 1, 2], [2, 3, 0]] {
            triangles.push(indices.map(|j| q[j]));
            corners.push(indices.map(|j| {
                let k = 8 * i + 2 * j;
                Vec2::new(uv[k] + tile as f32, uv[k + 1])
            }));
            groups.push(tile + 1);
            faces.push(i as u32);
        }
    }
    let mesh = finish_with_weld(positions, triangles, Vec::new(), corners, groups, faces, false)?;
    Ok((model, mesh, variant))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use zip::{ZipWriter, write::SimpleFileOptions};

    const SAMPLE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/gnm_card.npz");

    #[test]
    fn gnm_separates_overlapping_regions_and_keeps_quads() {
        let mesh = crate::import(Path::new(SAMPLE)).unwrap();
        assert_eq!(mesh.positions.len(), 8);
        assert_eq!(mesh.quad_diagonals_ref().len(), 2);
        assert_eq!(mesh.uvs().len(), 4);
        for ((&group, uv), tri) in mesh.groups().iter().zip(mesh.uvs()).zip(&mesh.triangles) {
            for (&v, &point) in tri.iter().zip(uv) {
                let p = mesh.positions[v as usize];
                assert_eq!(group, if p.z == 0. { 1 } else { 7 });
                assert_eq!(point, p.truncate() * 0.75 + Vec2::X * (group - 1) as f32);
            }
        }
    }

    #[test]
    fn gnm_rejects_unrelated_or_malformed_archives() {
        let path = std::env::temp_dir().join(format!("invalid-gnm-{}.npz", std::process::id()));
        for key in [
            "version",
            "variant",
            "template_vertex_positions",
            "quads",
            "quad_uvs",
            "vertex_groups",
            "vertex_group_names",
            "unrelated",
            "expression_basis",
            "vertex_identity_basis",
            "joint_parent_indices",
            "skinning_weights",
        ] {
            let mut archive = ZipArchive::new(File::open(SAMPLE).unwrap()).unwrap();
            let mut out = ZipWriter::new(Cursor::new(Vec::new()));
            for i in 0..archive.len() {
                let mut f = archive.by_index(i).unwrap();
                let name = f.name().unwrap().strip_suffix(".npy").unwrap().to_owned();
                if key == "unrelated" && name == "version" {
                    continue;
                }
                let mut buf = Vec::new();
                f.read_to_end(&mut buf).unwrap();
                if name == key {
                    match key {
                        "version" | "variant" => buf[128] = b'x',
                        "template_vertex_positions" => buf[128..132].copy_from_slice(&f32::NAN.to_le_bytes()),
                        "quads" => buf[128..132].copy_from_slice(&(-1i32).to_le_bytes()),
                        "quad_uvs" => buf.truncate(129),
                        "vertex_groups" => buf[128..].fill(0),
                        "expression_basis" => buf[128..132].copy_from_slice(&f32::INFINITY.to_le_bytes()),
                        "vertex_identity_basis" => buf.truncate(128 + 8 * 12),
                        "joint_parent_indices" => buf[132..136].copy_from_slice(&2i32.to_le_bytes()),
                        "skinning_weights" => buf[128..].fill(0),
                        "vertex_group_names" => buf[22] = b'O',
                        _ => unreachable!(),
                    }
                }
                out.start_file(f.name().unwrap(), SimpleFileOptions::default()).unwrap();
                out.write_all(&buf).unwrap();
            }
            std::fs::write(&path, out.finish().unwrap().into_inner()).unwrap();
            if key.ends_with("_basis") || matches!(key, "joint_parent_indices" | "skinning_weights") {
                assert!(crate::import_pieces(&path).is_ok(), "neutral import skips {key}");
                assert!(Shape::read(&path).is_err(), "{key}");
            } else {
                assert!(matches!(crate::import_pieces(&path), Err(Error::Format(_))), "{key}");
            }
        }
        std::fs::remove_file(path).unwrap();
    }
}
