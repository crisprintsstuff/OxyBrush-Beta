//! Standalone OXP1 files and the optional SKPT project section.
use super::{
    Error, Reader, Result, decode_alpha, decode_stroke_recipes, decode_strokes, encode_stroke_recipes, encode_strokes,
};
use crate::sculpt_patch::{Checkpoint, MAX_FILE, MAX_RECEIPTS, MAX_STROKES, MAX_VERTICES, Patch};
use glam::Vec3;

const MAX_LABEL: usize = 256;
const MAX_ALPHAS: usize = 32;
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
    let mut out = Vec::with_capacity(c.bytes());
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
    for (id, group) in &c.receipts {
        out.extend_from_slice(id);
        out.extend_from_slice(&group.to_le_bytes());
    }
    out
}

pub(super) fn decode_checkpoint(data: &[u8], vertices: usize) -> Result<Checkpoint> {
    let mut r = Reader { data, pos: 0 };
    let id = hash(&mut r)?;
    let topology = hash(&mut r)?;
    let prefix = hash(&mut r)?;
    let prefix_len = r.u32()?;
    let count = r.u32()? as usize;
    let receipt_count = r.u32()? as usize;
    if count != vertices || !(1..=MAX_VERTICES).contains(&count) || receipt_count > MAX_RECEIPTS {
        return Err(invalid("Sculpt checkpoint does not match the piece"));
    }
    r.check(count, 16)?;
    let positions = (0..count).map(|_| Ok(Vec3::new(r.f32()?, r.f32()?, r.f32()?))).collect::<Result<Vec<_>>>()?.into();
    let order = (0..count).map(|_| r.u32()).collect::<Result<Vec<_>>>()?.into();
    let receipts = (0..receipt_count).map(|_| Ok((hash(&mut r)?, r.u32()?))).collect::<Result<Vec<_>>>()?;
    let checkpoint = Checkpoint { id, topology, prefix, prefix_len, positions, order, receipts };
    if r.remaining() != 0 || !checkpoint.valid() {
        return Err(invalid("Invalid sculpt checkpoint correspondence"));
    }
    Ok(checkpoint)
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
}
