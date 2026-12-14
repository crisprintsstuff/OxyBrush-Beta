//! Editable Live Boolean settings. The preview mesh is rebuilt on demand.

pub const MIN_RESOLUTION: u32 = 24;
pub const MAX_RESOLUTION: u32 = 128;
pub const MAX_OPERATIONS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Difference,
    Union,
    Intersection,
}

/// Piece references use session IDs in a Scene and piece indices in a file.
/// A missing operand can be replaced or removed after re-opening a project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Setup<PieceRef> {
    pub base: Option<PieceRef>,
    pub resolution: u32,
    pub tools: Vec<Tool<PieceRef>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tool<PieceRef> {
    pub piece: Option<PieceRef>,
    pub operation: Operation,
}

impl<T: Copy> Setup<T> {
    pub(crate) fn map_pieces<U>(&self, mut find: impl FnMut(T) -> Option<U>) -> Setup<U> {
        Setup {
            base: self.base.and_then(&mut find),
            resolution: self.resolution,
            tools: self
                .tools
                .iter()
                .map(|tool| Tool { piece: tool.piece.and_then(&mut find), operation: tool.operation })
                .collect(),
        }
    }
}

const VERSION: u8 = 1;
const HEADER: usize = 7;
const TOOL_BYTES: usize = 5;
const MISSING: u32 = u32::MAX;
pub(crate) const MAX_BYTES: usize = HEADER + TOOL_BYTES * MAX_OPERATIONS;

impl Setup<u32> {
    fn valid(&self, pieces: usize) -> bool {
        (MIN_RESOLUTION..=MAX_RESOLUTION).contains(&self.resolution)
            && self.tools.len() <= MAX_OPERATIONS
            && self
                .base
                .into_iter()
                .chain(self.tools.iter().filter_map(|tool| tool.piece))
                .all(|i| (i as usize) < pieces)
            && self.tools.iter().all(|tool| tool.piece.is_none() || tool.piece != self.base)
    }

    /// LBOL v1, little-endian. Offsets 0/1/2 store version, resolution and
    /// tool count (one byte each). Offset 3 holds the base u32. Each
    /// following record holds a tool u32 and a one-byte operation.
    /// Missing piece references use u32::MAX.
    pub(crate) fn encode(&self, pieces: usize) -> Option<Vec<u8>> {
        if !self.valid(pieces) {
            return None;
        }
        let mut out = vec![VERSION, self.resolution as u8, self.tools.len() as u8];
        out.extend_from_slice(&self.base.unwrap_or(MISSING).to_le_bytes());
        for tool in &self.tools {
            out.extend_from_slice(&tool.piece.unwrap_or(MISSING).to_le_bytes());
            out.push(match tool.operation {
                Operation::Difference => 0,
                Operation::Union => 1,
                Operation::Intersection => 2,
            });
        }
        Some(out)
    }

    pub(crate) fn decode(raw: &[u8], pieces: usize) -> Option<Self> {
        let [VERSION, resolution, count, a, b, c, d, records @ ..] = raw else { return None };
        if *count as usize > MAX_OPERATIONS || records.len() != *count as usize * TOOL_BYTES {
            return None;
        }
        let index = |bytes| {
            let i = u32::from_le_bytes(bytes);
            (i != MISSING).then_some(i)
        };
        let mut tools = Vec::with_capacity(*count as usize);
        for &[a, b, c, d, op] in records.as_chunks::<TOOL_BYTES>().0 {
            let operation = match op {
                0 => Operation::Difference,
                1 => Operation::Union,
                2 => Operation::Intersection,
                _ => return None,
            };
            tools.push(Tool { piece: index([a, b, c, d]), operation });
        }
        let setup = Self { base: index([*a, *b, *c, *d]), resolution: u32::from(*resolution), tools };
        setup.valid(pieces).then_some(setup)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Piece, Scene, format};
    use oxy_mesh::primitives::cube;

    #[test]
    fn file_round_trip_maps_piece_order_and_keeps_missing_rows() {
        let mut scene = Scene::new(Piece::new("Base", cube(1, 1.0)));
        let wrench = Piece::new("Tool", cube(1, 1.0));
        let base = scene.active().id;
        let tool = wrench.id;
        scene.pieces.insert(0, wrench);
        scene.live_boolean = Some(Setup {
            base: Some(base),
            resolution: 91,
            tools: vec![
                Tool { piece: Some(tool), operation: Operation::Union },
                Tool { piece: Some(tool + 9000), operation: Operation::Difference },
                Tool { piece: Some(tool), operation: Operation::Intersection },
            ],
        });
        let data = scene.to_data();
        let bytes = format::encode(&data);
        let file = format::decode(&bytes).unwrap();
        assert_eq!(file, data);
        assert_eq!(file.live_boolean.as_ref().unwrap().base, Some(1));
        assert_eq!(file.live_boolean.as_ref().unwrap().tools[1].piece, None);
        let reopened = Scene::from_data(file).unwrap();
        assert_ne!(reopened.pieces[1].id, base);
        assert_eq!(reopened.live_boolean.as_ref().unwrap().tools[2].piece, Some(reopened.pieces[0].id));
        assert_eq!(reopened.to_data().live_boolean, data.live_boolean);
    }

    #[test]
    fn unsupported_or_invalid_setup_leaves_meshes_readable() {
        let mut scene = Scene::new(Piece::new("Base", cube(1, 1.0)));
        scene.pieces.push(Piece::new("Tool", cube(1, 1.0)));
        scene.live_boolean = Some(Setup {
            base: Some(scene.pieces[0].id),
            resolution: 64,
            tools: vec![Tool { piece: Some(scene.pieces[1].id), operation: Operation::Difference }],
        });
        let data = scene.to_data();
        let mut bytes = format::encode(&data);
        let tag = bytes.windows(4).rposition(|tag| tag == b"LBOL").unwrap();
        let mut skipped = bytes.clone();
        skipped[tag..tag + 4].copy_from_slice(b"LBXX");
        let old = format::decode(&skipped).unwrap();
        assert!(old.live_boolean.is_none());
        assert_eq!(old.pieces, data.pieces);
        // Flip a bit in the CRC without changing the section framing.
        bytes[tag + 20] ^= 1;
        let file = format::decode(&bytes).unwrap();
        assert!(file.live_boolean.is_none());
        assert_eq!(file.pieces, data.pieces);
        let mut raw = data.live_boolean.unwrap().encode(2).unwrap();
        raw[0] = 99;
        assert!(Setup::decode(&raw, 2).is_none());
        raw[0] = VERSION;
        raw[HEADER..HEADER + 4].copy_from_slice(&2_u32.to_le_bytes());
        assert!(Setup::decode(&raw, 2).is_none());
    }
}
