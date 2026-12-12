//! Standalone OXP1 files and the optional SKPT project section.
use super::{
    Error, Reader, Result, decode_alpha, decode_stroke_recipes, decode_strokes, encode_stroke_recipes, encode_strokes,
};
use crate::sculpt_patch::{Checkpoint, MAX_FILE, MAX_RECEIPTS, MAX_STROKES, MAX_VERTICES, Patch};
use crate::sculpt_patch::{
    ConflictPoint, MAX_VERSION_BYTES, MAX_VERSIONS, NamedVersion, Receipt, Resolution, ReviewDraft, StrokePlacement,
};
use glam::{Vec2, Vec3};

const MAX_LABEL: usize = 256;
const MAX_ALPHAS: usize = 32;
pub(super) const MAX_ACCEPTED: usize = 4 + MAX_RECEIPTS * (8 + MAX_STROKES * 4);
pub(super) const MAX_DRAFT: usize = 84 + MAX_FILE + MAX_STROKES * 32 + MAX_VERTICES * 12;
pub(super) const MAX_CHECKPOINT: usize = 108 + MAX_VERTICES * 16 + MAX_RECEIPTS * 36;

fn invalid(message: &str) -> Error {
    Error::Corrupt(message.into())
}

fn number(out: &mut Vec<u8>, value: usize) {
    out.extend_from_slice(&(value as u32).to_le_bytes());
}

fn write_blob(out: &mut Vec<u8>, data: &[u8]) {
    number(out, data.len());
    out.extend_from_slice(data);
}

fn blob<'a>(r: &mut Reader<'a>, max: usize) -> Result<&'a [u8]> {
    let len = r.u32()? as usize;
    if len > max {
        return Err(invalid("Sculpt patch field exceeds its size limit"));
    }
    r.take(len)
}

fn label(r: &mut Reader<'_>) -> Result<String> {
    String::from_utf8(blob(r, MAX_LABEL)?.to_vec()).map_err(|_| invalid("Invalid sculpt patch label"))
}

fn hash(r: &mut Reader<'_>) -> Result<[u8; 32]> {
    Ok(r.take(32)?.try_into().expect("32-byte field"))
}

pub(super) fn encode_checkpoint(c: &Checkpoint) -> Vec<u8> {
    let mut out = Vec::with_capacity(108 + c.positions.len() * 16 + c.receipts.len() * 36);
    out.extend_from_slice(&c.id);
    out.extend_from_slice(&c.topology);
    out.extend_from_slice(&c.prefix);
    out.extend_from_slice(&c.prefix_len.to_le_bytes());
    number(&mut out, c.positions.len());
    number(&mut out, c.receipts.len());
    for p in c.positions.iter() {
        for value in p.to_array() {
            out.extend_from_slice(&value.to_le_bytes());
        }
    }
    for vertex in c.order.iter() {
        out.extend_from_slice(&vertex.to_le_bytes());
    }
    for receipt in &c.receipts {
        out.extend_from_slice(&receipt.file);
        out.extend_from_slice(&receipt.group.to_le_bytes());
    }
    out
}

pub(super) fn decode_checkpoint(data: &[u8], vertices: Option<usize>) -> Result<Checkpoint> {
    let mut r = Reader { data, pos: 0 };
    let id = hash(&mut r)?;
    let topology = hash(&mut r)?;
    let prefix = hash(&mut r)?;
    let prefix_len = r.u32()?;
    let count = r.u32()? as usize;
    let receipt_count = r.u32()? as usize;
    if vertices.is_some_and(|vertices| count != vertices)
        || !(1..=MAX_VERTICES).contains(&count)
        || receipt_count > MAX_RECEIPTS
    {
        return Err(invalid("Sculpt checkpoint does not match the piece"));
    }
    r.check(count, 16)?;
    let positions = (0..count).map(|_| Ok(Vec3::new(r.f32()?, r.f32()?, r.f32()?))).collect::<Result<Vec<_>>>()?.into();
    let order = (0..count).map(|_| r.u32()).collect::<Result<Vec<_>>>()?.into();
    let receipts =
        (0..receipt_count).map(|_| Ok(Receipt::whole(hash(&mut r)?, r.u32()?))).collect::<Result<Vec<_>>>()?;
    let checkpoint = Checkpoint {
        id,
        topology,
        prefix,
        prefix_len,
        level: None,
        positions,
        order,
        receipts,
        draft: None,
        versions: Vec::new(),
    };
    if r.remaining() != 0 || !checkpoint.valid() {
        return Err(invalid("Invalid sculpt checkpoint correspondence"));
    }
    Ok(checkpoint)
}

// SKPT/SKPR continue to store the file and group so older readers see a
// conservative full receipt. SACC narrows a receipt to its accepted indices.
pub(super) fn encode_accepted(c: &Checkpoint) -> Option<Vec<u8>> {
    let count = c.receipts.iter().filter(|r| r.accepted.is_some()).count();
    if count == 0 {
        return None;
    }
    let mut out = Vec::new();
    number(&mut out, count);
    for r in &c.receipts {
        if let Some(indices) = &r.accepted {
            out.extend_from_slice(&r.group.to_le_bytes());
            write_indices(&mut out, indices);
        }
    }
    Some(out)
}

fn write_indices(out: &mut Vec<u8>, indices: &[u32]) {
    number(out, indices.len());
    for &index in indices {
        out.extend_from_slice(&index.to_le_bytes());
    }
}

fn read_indices(r: &mut Reader<'_>) -> Result<Vec<u32>> {
    let count = r.u32()? as usize;
    if count > MAX_STROKES {
        return Err(invalid("Too many sculpt patch stroke indices"));
    }
    let indices = (0..count).map(|_| r.u32()).collect::<Result<Vec<_>>>()?;
    if indices.last().is_some_and(|&index| index as usize >= MAX_STROKES)
        || indices.windows(2).any(|pair| pair[0] >= pair[1])
    {
        return Err(invalid("Invalid sculpt patch stroke indices"));
    }
    Ok(indices)
}

pub(super) fn decode_accepted(c: &mut Checkpoint, data: &[u8]) -> Result<()> {
    let mut r = Reader { data, pos: 0 };
    let count = r.u32()? as usize;
    if count > c.receipts.len() {
        return Err(invalid("Too many sculpt patch receipts"));
    }
    let mut accepted = std::collections::BTreeMap::new();
    for _ in 0..count {
        let group = r.u32()?;
        let indices = read_indices(&mut r)?;
        if indices.is_empty() || accepted.insert(group, indices).is_some() {
            return Err(invalid("Invalid selective sculpt patch receipt"));
        }
    }
    if r.remaining() != 0 || accepted.keys().any(|group| !c.receipts.iter().any(|r| r.group == *group)) {
        return Err(invalid("Selective sculpt patch receipt has no group"));
    }
    for receipt in &mut c.receipts {
        if let Some(indices) = accepted.remove(&receipt.group) {
            receipt.accepted = Some(indices);
        }
    }
    Ok(())
}

pub(super) fn encode_draft(draft: &ReviewDraft) -> Vec<u8> {
    let mut out = Vec::with_capacity(draft.bytes());
    out.extend_from_slice(&draft.file);
    out.extend_from_slice(&draft.local);
    out.extend_from_slice(&draft.strength.to_le_bytes());
    write_blob(&mut out, &draft.patch);
    write_indices(&mut out, &draft.selected);
    number(&mut out, draft.masks.len());
    for &(vertex, mask) in &draft.masks {
        out.extend_from_slice(&vertex.to_le_bytes());
        out.extend_from_slice(&mask.x.to_le_bytes());
        out.extend_from_slice(&mask.y.to_le_bytes());
    }
    if !draft.placements.is_empty() {
        number(&mut out, draft.placements.len());
        for placement in &draft.placements {
            out.extend_from_slice(&placement.stroke.to_le_bytes());
            for value in placement.position.to_array().into_iter().chain(placement.normal.to_array()) {
                out.extend_from_slice(&value.to_le_bytes());
            }
        }
    }
    out
}

pub(super) fn decode_draft(c: &Checkpoint, data: &[u8]) -> Result<ReviewDraft> {
    let mut r = Reader { data, pos: 0 };
    let file = hash(&mut r)?;
    let local = hash(&mut r)?;
    let strength = r.f32()?;
    let patch = blob(&mut r, MAX_FILE)?;
    let selected = read_indices(&mut r)?;
    let count = r.u32()? as usize;
    if !(0.0..=1.5).contains(&strength) || count > c.order.len() {
        return Err(invalid("Invalid sculpt patch draft settings"));
    }
    r.check(count, 12)?;
    let mut masks = Vec::with_capacity(count);
    for _ in 0..count {
        let vertex = r.u32()?;
        let mask = Vec2::new(r.f32()?, r.f32()?);
        if vertex as usize >= c.order.len()
            || masks.last().is_some_and(|&(previous, _)| previous >= vertex)
            || !mask.cmpge(Vec2::ZERO).all()
            || mask.element_sum() > 1.00001
        {
            return Err(invalid("Invalid sculpt patch draft mask"));
        }
        masks.push((vertex, mask));
    }
    let mut placements = Vec::new();
    if r.remaining() != 0 {
        let count = r.u32()? as usize;
        if count > MAX_STROKES {
            return Err(invalid("Too many manual sculpt patch placements"));
        }
        for _ in 0..count {
            let stroke = r.u32()?;
            let position = Vec3::new(r.f32()?, r.f32()?, r.f32()?);
            let normal = Vec3::new(r.f32()?, r.f32()?, r.f32()?);
            if stroke as usize >= MAX_STROKES
                || !position.is_finite()
                || !(0.99..=1.01).contains(&normal.length_squared())
                || placements.last().is_some_and(|p: &StrokePlacement| p.stroke >= stroke)
            {
                return Err(invalid("Invalid manual sculpt patch placement"));
            }
            placements.push(StrokePlacement { stroke, position, normal });
        }
    }
    if r.remaining() != 0 || !patch.starts_with(b"OXP1") {
        return Err(invalid("Invalid sculpt patch draft"));
    }
    Ok(ReviewDraft { file, patch: patch.into(), selected, strength, local, masks, placements })
}

pub(super) fn encode_versions(versions: &[NamedVersion]) -> Vec<u8> {
    let mut out = Vec::new();
    number(&mut out, versions.len());
    for version in versions {
        out.extend_from_slice(&version.id);
        out.extend_from_slice(&version.parent);
        write_blob(&mut out, version.name.as_bytes());
        out.extend_from_slice(&version.topology);
        out.extend_from_slice(&version.prefix);
        out.extend_from_slice(&version.prefix_len.to_le_bytes());
        write_blob(&mut out, &version.project);
    }
    out
}

pub(super) fn decode_versions(data: &[u8]) -> Result<Vec<NamedVersion>> {
    let mut r = Reader { data, pos: 0 };
    let count = r.u32()? as usize;
    if count > MAX_VERSIONS || data.len() > MAX_VERSION_BYTES {
        return Err(invalid("Too many named sculpt checkpoints"));
    }
    let mut ids = std::collections::BTreeSet::new();
    let mut versions = Vec::with_capacity(count);
    for _ in 0..count {
        let id = hash(&mut r)?;
        let parent = hash(&mut r)?;
        let name = label(&mut r)?;
        let topology = hash(&mut r)?;
        let prefix = hash(&mut r)?;
        let prefix_len = r.u32()?;
        let project = blob(&mut r, MAX_VERSION_BYTES)?;
        if id == parent || !ids.insert(id) || name.trim().is_empty() || !project.starts_with(super::MAGIC) {
            return Err(invalid("Invalid named sculpt checkpoint"));
        }
        versions.push(NamedVersion { id, parent, name, topology, prefix, prefix_len, project: project.into() });
    }
    if r.remaining() != 0 {
        return Err(invalid("Trailing named sculpt checkpoint data"));
    }
    Ok(versions)
}

pub fn encode_patch(patch: &Patch) -> Result<Vec<u8>> {
    let st = &patch.strokes;
    if patch.name.trim().is_empty()
        || patch.name.len() > MAX_LABEL
        || patch.author.len() > MAX_LABEL
        || !(1..=MAX_VERTICES).contains(&(st.vertices as usize))
        || !st.groups.is_empty()
        || !st.parts.is_empty()
        || !(1..=MAX_STROKES).contains(&st.strokes.len())
    {
        return Err(invalid("Invalid sculpt patch header"));
    }
    let mut size = 72 + patch.name.len() + patch.author.len();
    for s in &st.strokes {
        if s.brush.is_empty()
            || s.brush.len() > 64
            || s.made > 253_402_300_799
            || !(0.0..=8.0).contains(&s.strength)
            || s.group.is_some()
            || s.native.is_some()
            || s.native_color.is_some()
            || s.vertices.is_empty()
            || s.vertices.len() != s.deltas.len()
            || (!s.colors.is_empty() && s.vertices.len() != s.colors.len())
            || s.vertices.iter().any(|&v| v >= st.vertices)
            || s.vertices.windows(2).any(|v| v[0] >= v[1])
            || s.deltas.iter().any(|v| !v.is_finite())
            || s.colors.iter().any(|v| !v.is_finite() || v.abs().max_element() > 1.0)
        {
            return Err(invalid("Invalid stroke in sculpt patch"));
        }
        size += 32 + s.brush.len() + 16 * s.vertices.len() + 12 * s.colors.len() + s.recipe.len();
        if size > MAX_FILE {
            return Err(invalid("Sculpt patches support up to 32 MiB of strokes"));
        }
    }
    if patch.alphas.len() > MAX_ALPHAS {
        return Err(invalid("A sculpt patch supports up to 32 brush alphas"));
    }
    for alpha in &patch.alphas {
        if alpha.name.len() > MAX_LABEL
            || !(1..=4096).contains(&alpha.size)
            || alpha.size as usize * alpha.size as usize != alpha.data.len()
        {
            return Err(invalid("Invalid sculpt patch alpha"));
        }
        size += 12 + alpha.name.len() + alpha.data.len() * 2;
        if size > MAX_FILE {
            return Err(invalid("Sculpt patches support up to 32 MiB including brush alphas"));
        }
    }
    let mut out = Vec::from(*b"OXP1");
    out.extend_from_slice(&patch.checkpoint);
    write_blob(&mut out, patch.name.as_bytes());
    write_blob(&mut out, patch.author.as_bytes());
    write_blob(&mut out, &encode_strokes(st));
    write_blob(&mut out, &encode_stroke_recipes(st));
    number(&mut out, patch.alphas.len());
    for alpha in &patch.alphas {
        number(&mut out, 8 + alpha.name.len() + alpha.data.len() * 2);
        write_blob(&mut out, alpha.name.as_bytes());
        out.extend_from_slice(&alpha.size.to_le_bytes());
        for pixel in &alpha.data {
            out.extend_from_slice(&pixel.to_le_bytes());
        }
    }
    Ok(out)
}

pub fn decode_patch(data: &[u8]) -> Result<Patch> {
    if data.len() > MAX_FILE {
        return Err(invalid("Sculpt patches support up to 32 MiB of strokes"));
    }
    let mut r = Reader { data, pos: 0 };
    if r.take(4)? != b"OXP1" {
        return Err(invalid("Unsupported sculpt patch format"));
    }
    let checkpoint = hash(&mut r)?;
    let name = label(&mut r)?;
    let author = label(&mut r)?;
    let raw = blob(&mut r, MAX_FILE)?;
    let mut header = Reader { data: raw, pos: 0 };
    let vertices = header.u32()? as usize;
    if !(1..=MAX_VERTICES).contains(&vertices)
        || header.u32()? != 0
        || !(1..=MAX_STROKES).contains(&(header.u32()? as usize))
    {
        return Err(invalid("Invalid sculpt patch stroke counts"));
    }
    let mut strokes = decode_strokes(raw, vertices)?;
    let recipes = blob(&mut r, MAX_FILE)?;
    let mut recipe_header = Reader { data: recipes, pos: 0 };
    if recipe_header.u32()? as usize != strokes.strokes.len() {
        return Err(invalid("Invalid sculpt patch recipe section"));
    }
    for (stroke, recipe) in strokes.strokes.iter_mut().zip(decode_stroke_recipes(recipes)?) {
        stroke.recipe = recipe;
    }
    let count = r.u32()? as usize;
    if count > MAX_ALPHAS {
        return Err(invalid("Too many brush alphas in sculpt patch"));
    }
    let alphas = (0..count).map(|_| decode_alpha(blob(&mut r, MAX_FILE)?)).collect::<Result<_>>()?;
    let patch = Patch { checkpoint, name, author, strokes, alphas };
    // Require the canonical bytes because project readers allow trailing data
    // and unfamiliar stroke flags for compatibility.
    if encode_patch(&patch)? != data {
        return Err(invalid("Invalid sculpt patch stroke data"));
    }
    Ok(patch)
}

pub(super) const MAX_RESOLUTION: usize = 45 + MAX_VERTICES * 36;

pub(super) fn encode_resolution(group: u32, data: &Resolution) -> Vec<u8> {
    let mut raw = Vec::with_capacity(45 + data.points.len() * 36);
    // Version 1 indexes the checkpoint. Version 2 indexes the saved piece,
    // which can have a different topology and point count.
    raw.push(if data.projected { 2 } else { 1 });
    raw.extend(group.to_le_bytes());
    raw.extend(data.checkpoint);
    number(&mut raw, data.stroke as usize);
    number(&mut raw, data.points.len());
    for point in data.points.iter() {
        raw.extend(point.vertex.to_le_bytes());
        for x in point.local.to_array().into_iter().chain(point.incoming.to_array()).chain(point.mask.to_array()) {
            raw.extend(x.to_le_bytes());
        }
    }
    raw
}

pub(super) fn decode_resolution(
    raw: &[u8],
    checkpoint: &Checkpoint,
    mesh_vertices: usize,
) -> Result<(u32, Resolution)> {
    let mut r = Reader { data: raw, pos: 0 };
    let projected = match r.u8()? {
        1 if checkpoint.level.is_some() || checkpoint.order.len() == mesh_vertices => false,
        2 if checkpoint.level.is_none() && mesh_vertices <= MAX_VERTICES => true,
        _ => return Err(invalid("sculpt resolution does not match the piece")),
    };
    let vertices = if projected { mesh_vertices } else { checkpoint.positions.len() };
    let group = r.u32()?;
    let id: [u8; 32] = r.take(32)?.try_into().unwrap();
    let stroke = u64::from(r.u32()?);
    let count = r.u32()? as usize;
    if id != checkpoint.id || count == 0 || count > vertices || raw.len() != 45 + count * 36 {
        return Err(invalid("sculpt resolution does not match the checkpoint"));
    }
    let mut points = Vec::<ConflictPoint>::with_capacity(count);
    for _ in 0..count {
        let vertex = r.u32()?;
        let local = Vec3::new(r.f32()?, r.f32()?, r.f32()?);
        let incoming = Vec3::new(r.f32()?, r.f32()?, r.f32()?);
        let mask = Vec2::new(r.f32()?, r.f32()?);
        if vertex as usize >= vertices
            || points.last().is_some_and(|p| p.vertex >= vertex)
            || !local.is_finite()
            || !incoming.is_finite()
            || !(mask.cmpge(Vec2::ZERO).all()
                && mask.cmple(Vec2::ONE).all()
                && mask.element_sum() <= 1.0 + f32::EPSILON)
        {
            return Err(invalid("invalid sculpt resolution point"));
        }
        points.push(ConflictPoint { vertex, local, incoming, mask });
    }
    Ok((group, Resolution { checkpoint: id, stroke, projected, points: points.into() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_rejects_truncated_patch_and_invalid_rows() {
        let mut patch = Patch {
            checkpoint: [3; 32],
            name: "Study".into(),
            author: "Mentor".into(),
            alphas: vec![crate::AlphaData { name: "Stamp".into(), size: 1, data: vec![42] }],
            strokes: crate::SavedStrokes {
                vertices: 4,
                strokes: vec![crate::SavedStroke {
                    brush: "draw".into(),
                    strength: 1.0,
                    vertices: vec![1, 3],
                    deltas: vec![Vec3::X, Vec3::Y],
                    recipe: vec![1, 2, 3],
                    ..Default::default()
                }],
                ..Default::default()
            },
        };
        let bytes = encode_patch(&patch).unwrap();
        assert_eq!(decode_patch(&bytes).unwrap(), patch);
        for end in 0..bytes.len() {
            assert!(decode_patch(&bytes[..end]).is_err());
        }
        patch.strokes.strokes[0].vertices[1] = 4;
        assert!(encode_patch(&patch).is_err());
        patch.strokes.strokes[0].vertices[1] = 3;
        patch.strokes.strokes[0].deltas[0].x = f32::NAN;
        assert!(encode_patch(&patch).is_err());
    }
    #[test]
    fn named_checkpoint_catalogue_round_trips_and_rejects_duplicate_ids() {
        let version = NamedVersion {
            id: [1; 32],
            parent: [0; 32],
            name: "Base form".into(),
            topology: [2; 32],
            prefix: [3; 32],
            prefix_len: 0,
            project: super::super::encode(&crate::SceneData::default()).into(),
        };
        let raw = encode_versions(std::slice::from_ref(&version));
        assert_eq!(decode_versions(&raw).unwrap(), std::slice::from_ref(&version));
        assert!(decode_versions(&raw[..raw.len() - 1]).is_err());
        assert!(decode_versions(&encode_versions(&[version.clone(), version])).is_err());
    }

    #[test]
    fn resolution_round_trips_and_rejects_out_of_range_masks() {
        let checkpoint = Checkpoint {
            id: [11; 32],
            topology: [0; 32],
            prefix: [0; 32],
            prefix_len: 0,
            level: None,
            positions: vec![Vec3::ZERO].into(),
            order: vec![0].into(),
            receipts: Vec::new(),
            draft: None,
            versions: Vec::new(),
        };
        let mut data = Resolution {
            checkpoint: checkpoint.id,
            stroke: 2,
            projected: false,
            points: vec![ConflictPoint { vertex: 0, local: Vec3::X, incoming: Vec3::Y, mask: Vec2::splat(0.5) }].into(),
        };
        let raw = encode_resolution(4, &data);
        assert_eq!(decode_resolution(&raw, &checkpoint, 1).unwrap(), (4, data.clone()));
        assert!(decode_resolution(&raw[..raw.len() - 1], &checkpoint, 1).is_err());
        std::sync::Arc::make_mut(&mut data.points)[0].mask = Vec2::ONE;
        assert!(decode_resolution(&encode_resolution(4, &data), &checkpoint, 1).is_err());

        // The saved rebuilt piece can have more vertices than its checkpoint.
        data.projected = true;
        let point = &mut std::sync::Arc::make_mut(&mut data.points)[0];
        point.vertex = 2;
        point.mask = Vec2::Y;
        let rebuilt = encode_resolution(4, &data);
        assert_eq!(decode_resolution(&rebuilt, &checkpoint, 3).unwrap(), (4, data));
        assert!(decode_resolution(&rebuilt, &checkpoint, 2).is_err());
    }
}
