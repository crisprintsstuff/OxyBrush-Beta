/// Compressed sparse row adjacency list.
#[derive(Debug, Clone, Default)]
pub(crate) struct Csr {
    offsets: Vec<u32>,
    items: Vec<u32>,
}

impl Csr {
    /// Bytes allocated.
    pub fn bytes(&self) -> usize {
        (self.offsets.capacity() + self.items.capacity()) * 4
    }

    pub fn get(&self, i: usize) -> &[u32] {
        &self.items[self.offsets[i] as usize..self.offsets[i + 1] as usize]
    }

    pub fn vertex_triangles(vertex_count: usize, triangles: &[[u32; 3]]) -> Self {
        let mut counts = vec![0u32; vertex_count + 1];
        for t in triangles {
            for &v in t {
                counts[v as usize + 1] += 1;
            }
        }
        for i in 0..vertex_count {
            counts[i + 1] += counts[i];
        }
        let mut offsets = counts;
        let mut items = vec![0u32; triangles.len() * 3];
        for (ti, t) in triangles.iter().enumerate() {
            for &v in t {
                items[offsets[v as usize] as usize] = ti as u32;
                offsets[v as usize] += 1;
            }
        }
        offsets.copy_within(..vertex_count, 1);
        offsets[0] = 0;
        Csr { offsets, items }
    }

    /// Index an undirected edge list by both endpoints.
    pub fn edge_neighbors(vertex_count: usize, edges: impl Iterator<Item = [u32; 2]> + Clone) -> Self {
        let edges = edges.filter(|&[a, b]| a != b && (a as usize) < vertex_count && (b as usize) < vertex_count);
        let mut offsets = vec![0u32; vertex_count + 1];
        for [a, b] in edges.clone() {
            offsets[a as usize + 1] += 1;
            offsets[b as usize + 1] += 1;
        }
        for i in 0..vertex_count {
            offsets[i + 1] += offsets[i];
        }
        let mut items = vec![0u32; offsets[vertex_count] as usize];
        let mut cursor = offsets.clone();
        for [a, b] in edges {
            items[cursor[a as usize] as usize] = b;
            items[cursor[b as usize] as usize] = a;
            cursor[a as usize] += 1;
            cursor[b as usize] += 1;
        }
        Csr { offsets, items }
    }
}

/// Face IDs around one mesh vertex, in mesh triangle order.
#[derive(Debug, Clone, Copy)]
pub struct VertexFaces<'a>(FaceIds<'a>);

#[derive(Debug, Clone, Copy)]
enum FaceIds<'a> {
    Full(&'a [u32]),
    Offsets { base: u32, ids: &'a [u16] },
}

impl VertexFaces<'_> {
    pub fn len(self) -> usize {
        match self.0 {
            FaceIds::Full(ids) => ids.len(),
            FaceIds::Offsets { ids, .. } => ids.len(),
        }
    }

    pub fn is_empty(self) -> bool {
        self.len() == 0
    }

    pub fn get(self, index: usize) -> Option<u32> {
        match self.0 {
            FaceIds::Full(ids) => ids.get(index).copied(),
            FaceIds::Offsets { base, ids } => ids.get(index).map(|&id| base + u32::from(id)),
        }
    }

    pub fn first(self) -> Option<u32> {
        self.get(0)
    }

    pub fn contains(self, id: &u32) -> bool {
        match self.0 {
            FaceIds::Full(ids) => ids.binary_search(id).is_ok(),
            FaceIds::Offsets { base, ids } => id
                .checked_sub(base)
                .and_then(|diff| u16::try_from(diff).ok())
                .is_some_and(|diff| ids.binary_search(&diff).is_ok()),
        }
    }
}

impl<'a> VertexFaces<'a> {
    pub fn iter(self) -> VertexFacesIter<'a> {
        self.into_iter()
    }
}

impl<'a> IntoIterator for VertexFaces<'a> {
    type Item = u32;
    type IntoIter = VertexFacesIter<'a>;

    fn into_iter(self) -> Self::IntoIter {
        VertexFacesIter(self.0)
    }
}

pub struct VertexFacesIter<'a>(FaceIds<'a>);

impl Iterator for VertexFacesIter<'_> {
    type Item = u32;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match &mut self.0 {
            FaceIds::Full(ids) => {
                let (&first, rest) = ids.split_first()?;
                *ids = rest;
                Some(first)
            }
            FaceIds::Offsets { base, ids } => {
                let (&first, rest) = ids.split_first()?;
                *ids = rest;
                Some(*base + u32::from(first))
            }
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = VertexFaces(self.0).len();
        (len, Some(len))
    }

    #[inline]
    fn fold<B, F: FnMut(B, u32) -> B>(self, initial: B, f: F) -> B {
        // Select the representation once for row-wide operations.
        match self.0 {
            FaceIds::Full(ids) => ids.iter().copied().fold(initial, f),
            FaceIds::Offsets { base, ids } => ids.iter().map(|&id| base + u32::from(id)).fold(initial, f),
        }
    }
}

impl ExactSizeIterator for VertexFacesIter<'_> {}

/// Consecutive vertices typically share a small range of sorted face IDs.
const FACE_BLOCK_VERTICES: usize = 64;
const COMPACT_FROM_TRIANGLES: usize = 1 << 20;
const FULL_FACE_IDS: u32 = u32::MAX;

#[derive(Debug, Clone, Copy)]
struct FaceBlock {
    /// Minimum face ID in a compact block, or FULL_FACE_IDS for a wide block.
    base: u32,
    /// First entry in the compact or wide backing array.
    start: u32,
    /// Global CSR offset of the block's first row.
    row_start: u32,
}

#[derive(Debug)]
pub(crate) struct TriangleAdjacency {
    rows: Vec<u32>,
    blocks: Vec<FaceBlock>,
    compact: Vec<u16>,
    full: Vec<u32>,
}

impl TriangleAdjacency {
    pub fn new(vertex_count: usize, triangles: &[[u32; 3]]) -> Self {
        // Small meshes already have a cheap direct path. Indexed topology
        // elsewhere (for example edge lists) continues to use Csr.
        if triangles.len() < COMPACT_FROM_TRIANGLES {
            let csr = Csr::vertex_triangles(vertex_count, triangles);
            return Self { rows: csr.offsets, blocks: Vec::new(), compact: Vec::new(), full: csr.items };
        }
        let mut rows = vec![0u32; vertex_count + 1];
        let mut extents = vec![(u32::MAX, 0u32); vertex_count.div_ceil(FACE_BLOCK_VERTICES)];
        for (face, triangle) in triangles.iter().enumerate() {
            let face = face as u32;
            for &v in triangle {
                let v = v as usize;
                rows[v + 1] += 1;
                let (min, max) = &mut extents[v / FACE_BLOCK_VERTICES];
                *min = (*min).min(face);
                *max = face;
            }
        }
        for i in 0..vertex_count {
            rows[i + 1] += rows[i];
        }
        let (mut compact_count, mut full_count) = (0, 0);
        let blocks: Vec<_> = extents
            .into_iter()
            .enumerate()
            .map(|(block, (min, max))| {
                let v = block * FACE_BLOCK_VERTICES;
                let row_start = rows[v];
                let count = rows[(v + FACE_BLOCK_VERTICES).min(vertex_count)] - row_start;
                if u16::try_from(max.saturating_sub(min)).is_ok() && min != FULL_FACE_IDS {
                    let start = compact_count;
                    compact_count += count;
                    FaceBlock { base: min, start, row_start }
                } else {
                    let start = full_count;
                    full_count += count;
                    FaceBlock { base: FULL_FACE_IDS, start, row_start }
                }
            })
            .collect();
        let mut compact = vec![0u16; compact_count as usize];
        let mut full = vec![0u32; full_count as usize];
        for (face, triangle) in triangles.iter().enumerate() {
            let face = face as u32;
            for &v in triangle {
                let v = v as usize;
                let block = blocks[v / FACE_BLOCK_VERTICES];
                let slot = (block.start + (rows[v] - block.row_start)) as usize;
                if block.base == FULL_FACE_IDS {
                    full[slot] = face;
                } else {
                    compact[slot] = (face - block.base) as u16;
                }
                rows[v] += 1;
            }
        }
        // Each cursor now marks its row's end, the next row's start.
        rows.copy_within(..vertex_count, 1);
        rows[0] = 0;
        let blocks = if compact.is_empty() { Vec::new() } else { blocks };
        Self { rows, blocks, compact, full }
    }

    #[inline]
    pub fn get(&self, v: usize) -> VertexFaces<'_> {
        let a = self.rows[v];
        let b = self.rows[v + 1];
        if self.blocks.is_empty() {
            return VertexFaces(FaceIds::Full(&self.full[a as usize..b as usize]));
        }
        let block = self.blocks[v / FACE_BLOCK_VERTICES];
        let start = (block.start + (a - block.row_start)) as usize;
        let end = start + (b - a) as usize;
        VertexFaces(if block.base == FULL_FACE_IDS {
            FaceIds::Full(&self.full[start..end])
        } else {
            FaceIds::Offsets { base: block.base, ids: &self.compact[start..end] }
        })
    }

    pub fn bytes(&self) -> usize {
        self.rows.capacity() * size_of::<u32>()
            + self.blocks.capacity() * size_of::<FaceBlock>()
            + self.full.capacity() * size_of::<u32>()
            + self.compact.capacity() * size_of::<u16>()
    }
}

/// The neighbours of one vertex (the other corners of its triangles),
/// sorted and without repeats, gathered when asked for instead of stored:
/// a stored list cost 14 bytes per triangle, a sixth of the whole mesh.
/// Vertices with up to 32 triangles around them need no allocation.
pub struct Neighbors {
    len: usize,
    inline: [u32; 64],
    spill: Vec<u32>,
}

impl Neighbors {
    pub(crate) fn gather(v: u32, around: VertexFaces<'_>, triangles: &[[u32; 3]], keep: impl Fn(u32) -> bool) -> Self {
        let mut n = Neighbors { len: 0, inline: [0; 64], spill: Vec::new() };
        if around.len() * 2 > n.inline.len() {
            // More than 32 triangles around it (a cone's tip, say).
            n.spill = around.iter().flat_map(|t| triangles[t as usize]).filter(|&o| o != v && keep(o)).collect();
            n.spill.sort_unstable();
            n.spill.dedup();
            return n;
        }
        // Every other corner of every triangle (each neighbour usually
        // twice), then sorted with an insertion sort, fast for the dozen or
        // so there are, and repeats dropped.
        let mut len = 0;
        for t in around {
            for &o in &triangles[t as usize] {
                if o != v && keep(o) {
                    n.inline[len] = o;
                    len += 1;
                }
            }
        }
        let buf = &mut n.inline[..len];
        for i in 1..len {
            let x = buf[i];
            let mut j = i;
            while j > 0 && buf[j - 1] > x {
                buf[j] = buf[j - 1];
                j -= 1;
            }
            buf[j] = x;
        }
        let mut out = 0;
        for i in 0..len {
            if out == 0 || buf[out - 1] != buf[i] {
                buf[out] = buf[i];
                out += 1;
            }
        }
        n.len = out;
        n
    }
}

impl std::ops::Deref for Neighbors {
    type Target = [u32];
    fn deref(&self) -> &[u32] {
        if self.spill.is_empty() { &self.inline[..self.len] } else { &self.spill }
    }
}

impl<'a> IntoIterator for &'a Neighbors {
    type Item = &'a u32;
    type IntoIter = std::slice::Iter<'a, u32>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_and_wide_face_rows_keep_the_full_ids_and_order() {
        let face_count = COMPACT_FROM_TRIANGLES;
        let vertex_count = FACE_BLOCK_VERTICES * face_count / 512;
        let mut triangles: Vec<_> = (0..face_count)
            .map(|face| {
                let v = ((face / 512) * FACE_BLOCK_VERTICES + face % (FACE_BLOCK_VERTICES - 3)) as u32;
                [v, v + 1, v + 2]
            })
            .collect();
        triangles[face_count - 1][0] = 0;
        let reference = Csr::vertex_triangles(vertex_count, &triangles);
        let adjacency = TriangleAdjacency::new(vertex_count, &triangles);

        assert!(!adjacency.compact.is_empty());
        assert!(!adjacency.full.is_empty());
        assert!(adjacency.bytes() < reference.bytes() * 3 / 4);
        for v in 0..vertex_count {
            let row = adjacency.get(v);
            let expected = reference.get(v);
            assert!(row.iter().eq(expected.iter().copied()));
            assert_eq!(row.first(), expected.first().copied());
            assert_eq!(row.len(), expected.len());
            assert!(expected.iter().all(|face| row.contains(face)));
            assert!(!row.contains(&(face_count as u32)));
        }
        assert!(adjacency.get(0).contains(&((face_count - 1) as u32)));
    }
}
