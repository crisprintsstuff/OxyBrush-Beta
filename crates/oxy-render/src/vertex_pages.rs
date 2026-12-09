//! Draw-local vertex buffers for pieces larger than the device's buffer limit.

use std::ops::Range;
use std::sync::Arc;

use oxy_mesh::{Mesh, hard_edges::HardEdges};
use rayon::prelude::*;

use crate::{GpuVertex, detach_vertices, new_vertex_buffer, vertex};

pub(super) struct PageLayout {
    /// Sorted drawing vertex IDs, including hard-edge copies.
    pub ids: Vec<u32>,
    pub faces: Range<usize>,
}

impl PageLayout {
    pub fn remap(indices: &mut [[u32; 3]], faces: Range<usize>, owned: Option<Range<u32>>) -> Self {
        if let Some(owned) = owned {
            // Full, unfiltered chunks reference all of their own vertices.
            // Only vertices shared across page boundaries need a sort.
            let mut ids: Vec<_> = indices.as_flattened().iter().copied().filter(|v| !owned.contains(v)).collect();
            ids.sort_unstable();
            ids.dedup();
            let prefix = ids.partition_point(|&v| v < owned.start);
            drop(ids.splice(prefix..prefix, owned.clone()));
            let layout = Self { ids, faces };
            indices.par_iter_mut().for_each(|triangle| {
                *triangle = triangle
                    .map(|v| if owned.contains(&v) { v - owned.start + prefix as u32 } else { layout.local(v) });
            });
            return layout;
        }
        let mut ids = indices.as_flattened().to_vec();
        ids.par_sort_unstable();
        ids.dedup();
        ids.shrink_to_fit();
        let layout = Self { ids, faces };
        indices.par_iter_mut().for_each(|triangle| *triangle = triangle.map(|v| layout.local(v)));
        layout
    }

    pub fn local(&self, vertex: u32) -> u32 {
        self.ids.binary_search(&vertex).expect("vertex in draw partition") as u32
    }

    fn local_range(&self, ids: Range<u32>) -> Range<usize> {
        self.ids.partition_point(|&v| v < ids.start)..self.ids.partition_point(|&v| v < ids.end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owned_vertex_remap_matches_sorting_including_shared_vertices() {
        let faces = [[6, 7, 2], [7, 8, 12], [2, 8, 6]];
        let mut sorted = faces;
        let mut by_owner = faces;
        let expected = PageLayout::remap(&mut sorted, 0..3, None);
        let actual = PageLayout::remap(&mut by_owner, 0..3, Some(6..9));
        assert_eq!(actual.ids, expected.ids);
        assert_eq!(by_owner, sorted);
    }
}

#[derive(Clone)]
pub(super) struct VertexPage {
    pub buffer: Arc<wgpu::Buffer>,
    pub layout: Option<Arc<PageLayout>>,
}

/// Locate each split vertex's normal by its appended drawing ID. The
/// original fan at a vertex uses the mesh ID and is found by binary search.
pub(super) fn copy_fans(hard: &HardEdges) -> Arc<[u32]> {
    hard.fans.iter().enumerate().filter(|&(_, fan)| fan.gpu != fan.vertex).map(|(i, _)| i as u32).collect()
}

pub(super) struct PageVertices<'a> {
    pub mesh: &'a Mesh,
    pub lut: &'a [u32],
    pub hard: &'a HardEdges,
    pub copy_fans: &'a [u32],
}

impl PageVertices<'_> {
    pub fn upload(&self, device: &wgpu::Device, layout: PageLayout) -> VertexPage {
        let buffer = new_vertex_buffer(device, layout.ids.len());
        {
            let mut mapped = buffer.slice(..).get_mapped_range_mut().expect("mapped vertex page");
            self.pack(&layout.ids, mapped.slice(..));
        }
        buffer.unmap();
        VertexPage { buffer: Arc::new(buffer), layout: Some(Arc::new(layout)) }
    }

    pub fn update<'p>(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pages: impl IntoIterator<Item = &'p mut VertexPage>,
        runs: &[Range<usize>],
    ) {
        let copies = runs.iter().filter_map(|run| {
            let fans = self.hard.fans_in(run.start as u32..run.end as u32);
            // The first fan in a run always uses its mesh vertex ID.
            let ids = &self.hard.fans[fans];
            let last = ids.last()?;
            let first = ids.iter().find(|f| f.gpu != f.vertex)?;
            // The last vertex in this slice is split, so its last fan is a copy.
            Some(first.gpu..last.gpu + 1)
        });
        let ids = runs.iter().map(|r| r.start as u32..r.end as u32).chain(copies);
        for page in pages {
            let layout = page.layout.as_ref().expect("paged layout");
            for ids in ids.clone() {
                let local = layout.local_range(ids);
                if local.is_empty() {
                    continue;
                }
                detach_vertices(device, queue, &mut page.buffer);
                let stride = size_of::<GpuVertex>() as u64;
                let start = local.start as u64 * stride;
                let count = local.len() as u64;
                let ids = &layout.ids[local];
                if let Some(mut staging) = queue.write_buffer_with(
                    &page.buffer,
                    start,
                    wgpu::BufferSize::new(count * stride).expect("nonempty page write"),
                ) {
                    self.pack(ids, staging.slice(..));
                } else {
                    let staging: Vec<_> = ids.iter().map(|&id| self.vertex(id)).collect();
                    queue.write_buffer(&page.buffer, start, bytemuck::cast_slice(&staging));
                }
            }
        }
    }

    fn pack(&self, ids: &[u32], staging: wgpu::WriteOnly<'_, [u8]>) {
        const STRIDE: usize = size_of::<GpuVertex>();
        const BATCH: usize = 16 * 1024;
        if ids.len() > 4 * BATCH {
            let (batches, tail) = staging.into_chunks::<{ BATCH * STRIDE }>();
            let batches: Vec<_> = batches.into_iter().collect();
            let split = batches.len() * BATCH;
            batches.into_par_iter().zip(ids[..split].par_chunks(BATCH)).for_each(|(batch, ids)| {
                self.pack(ids, batch.into());
            });
            self.pack(&ids[split..], tail);
            return;
        }
        let (slots, remainder) = staging.into_chunks::<STRIDE>();
        debug_assert!(remainder.is_empty());
        for (slot, &id) in slots.into_iter().zip(ids) {
            slot.write(*bytemuck::bytes_of(&self.vertex(id)).first_chunk::<STRIDE>().unwrap());
        }
    }

    fn vertex(&self, id: u32) -> GpuVertex {
        if self.hard.is_empty() {
            return vertex(self.mesh, id as usize, self.lut);
        }
        let fan = if id < self.hard.base {
            let i = self.hard.fans.partition_point(|f| f.vertex < id);
            self.hard.fans.get(i).filter(|f| f.vertex == id).map(|_| i)
        } else {
            Some(self.copy_fans[(id - self.hard.base) as usize] as usize)
        };
        if let Some(i) = fan {
            let mut vertex = vertex(self.mesh, self.hard.fans[i].vertex as usize, self.lut);
            vertex.normal = self.hard.normal(self.mesh, i).to_array();
            return vertex;
        }
        vertex(self.mesh, id as usize, self.lut)
    }
}
