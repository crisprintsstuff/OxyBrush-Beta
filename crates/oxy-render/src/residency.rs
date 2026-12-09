//! Select and retain GPU pages from an ordinary world-space mesh.

use std::collections::BTreeMap;
use std::ops::Range;

use glam::{Mat4, Vec4};
use oxy_mesh::{Aabb, Mesh};

use crate::{
    GpuPartition, GpuVertex, PageVertices, PartitionMesh, PartitionPlan, VertexPage, ViewportRenderer,
    dirty_vertex_runs, upload_wire_pages,
};

/// Clip transforms for every view that needs the piece in this frame.
pub struct MeshView<'a> {
    pub split_angle_deg: f32,
    pub wireframe: bool,
    pub frustums: &'a [Mat4],
}

/// Keep off-screen geometry within a per-piece budget. Visible geometry
/// has priority even when the whole piece fills the frame.
pub(super) const PAGE_CACHE_BYTES: u64 = 512 * 1024 * 1024;
// A dense surface generally needs one vertex per two triangles. Leave
// room for boundary vertices so most pages can use 16-bit indices.
const PAGE_TRIANGLES: usize = 96 * 1024;

pub(super) fn should_page(mesh: &Mesh, max_buffer_size: u64, budget: u64) -> bool {
    let bytes = mesh.vertex_count() as u64 * size_of::<GpuVertex>() as u64;
    bytes > max_buffer_size || bytes + mesh.triangle_count() as u64 * size_of::<[u32; 3]>() as u64 > budget
}

struct Frustum([Vec4; 6]);

impl Frustum {
    fn new(matrix: &Mat4) -> Self {
        let w = matrix.row(3);
        let z = matrix.row(2);
        Self([w + matrix.row(0), w - matrix.row(0), w + matrix.row(1), w - matrix.row(1), z, w - z])
    }

    fn intersects(&self, bounds: Aabb) -> bool {
        let center = bounds.center();
        let half_size = bounds.extent() * 0.5;
        self.0.iter().all(|plane| {
            let n = plane.truncate();
            let distance = n.dot(center) + plane.w;
            let radius = n.abs().dot(half_size);
            // Leave a rounding margin at the clip planes. Non-finite
            // math must not make conservatively visible geometry disappear.
            let margin = 8.0 * f32::EPSILON * (n.abs().dot(center.abs() + half_size) + plane.w.abs());
            !distance.is_finite() || !radius.is_finite() || distance + radius >= -margin
        })
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Selection {
    Draw,
    Keep,
    Drop,
}

#[derive(Clone)]
struct Page {
    range: Range<usize>,
    bounds: Aabb,
    /// Last frame this page was required by any view of the piece.
    last_visible: u64,
    bytes: u64,
    empty: bool,
}

#[derive(Clone)]
pub(super) struct PageCache {
    plan: PartitionPlan,
    pages: Vec<Page>,
    frame: u64,
    bounds_version: u64,
}

impl PageCache {
    pub fn new(mesh: &Mesh, mut plan: PartitionPlan) -> Self {
        let limit = plan.triangle_limit.min(PAGE_TRIANGLES);
        // An aligned page never inherits a neighboring page's chunk box
        // when the device can fit at least one chunk of worst-case vertices.
        let chunk = oxy_mesh::CHUNK_TRIANGLES;
        plan.triangle_limit = if limit >= chunk { limit / chunk * chunk } else { limit };
        let pages = plan
            .ranges(mesh.triangle_count())
            .map(|range| Page {
                bounds: page_bounds(mesh, &range),
                // Until the first upload, assume each corner needs its own vertex.
                bytes: range.len() as u64 * (3 * size_of::<GpuVertex>() as u64 + 16),
                range,
                last_visible: 0,
                empty: false,
            })
            .collect();
        Self { plan, pages, frame: 0, bounds_version: mesh.edit_version() }
    }

    fn select(
        &mut self,
        mesh: &Mesh,
        views: &[Mat4],
        budget: u64,
        resident: impl Iterator<Item = usize>,
    ) -> Vec<Selection> {
        if !views.is_empty() && self.bounds_version != mesh.edit_version() {
            self.bounds_version = mesh.edit_version();
            // Chunk bounds include cross-page corners that moved and their
            // incident triangles. Refit from these summaries, never by
            // walking the triangles of every off-screen page.
            for page in &mut self.pages {
                page.bounds = page_bounds(mesh, &page.range);
            }
        }
        self.frame += 1;
        let frustums: Vec<_> = views.iter().map(Frustum::new).collect();
        let mut in_view_bytes = 0;
        let mut wanted: Vec<_> = self
            .pages
            .iter_mut()
            .map(|page| {
                let visible =
                    !page.empty && (frustums.is_empty() || frustums.iter().any(|v| v.intersects(page.bounds)));
                if visible {
                    page.last_visible = self.frame;
                    in_view_bytes += page.bytes;
                    Selection::Draw
                } else {
                    Selection::Drop
                }
            })
            .collect();
        let mut available = budget.saturating_sub(in_view_bytes);
        if available > 0 {
            let mut recent: Vec<_> = resident.filter(|&slot| wanted[slot] == Selection::Drop).collect();
            recent.sort_unstable_by_key(|&slot| std::cmp::Reverse((self.pages[slot].last_visible, slot)));
            for slot in recent {
                let bytes = self.pages[slot].bytes;
                if bytes <= available {
                    wanted[slot] = Selection::Keep;
                    available -= bytes;
                }
            }
        }
        wanted
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    fn slot(&self, page: &VertexPage) -> usize {
        page.layout.as_ref().expect("paged draw layout").faces.start / self.plan.triangle_limit
    }
}

fn page_bounds(mesh: &Mesh, faces: &Range<usize>) -> Aabb {
    let first = mesh.triangle_chunk(faces.start as u32) as usize;
    let last = mesh.triangle_chunk((faces.end - 1) as u32) as usize;
    mesh.chunks[first..=last].iter().fold(Aabb::EMPTY, |bounds, chunk| bounds.union(&chunk.aabb))
}

pub(super) struct PageUploadBudget<'a> {
    pub cache_bytes: u64,
    pub max_new_pages: usize,
    pub pending: Option<&'a mut usize>,
}

pub(super) struct ResidentSync<'a> {
    pub views: &'a [Mat4],
    pub upload: PageUploadBudget<'a>,
    pub wireframe: bool,
    pub reused: bool,
}

impl ViewportRenderer {
    pub(super) fn sync_resident_pages(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        id: u64,
        mesh: &mut Mesh,
        options: ResidentSync<'_>,
    ) -> usize {
        let mut gpu = self.meshes.remove(&id).expect("cached piece");
        let cache = gpu.residency.as_mut().expect("cached pages");
        let dirty = mesh.take_dirty();
        let copy_fans = gpu.copy_fans.as_deref().expect("paged fans");
        let lut = if self.exact_face_colors { &[][..] } else { &gpu.group_lut };
        let edits = PageVertices { mesh, lut, hard: &gpu.hard, copy_fans };
        let runs = if options.reused { Vec::new() } else { dirty_vertex_runs(mesh, &dirty) };
        let limit = cache.plan.triangle_limit;
        let wanted = cache.select(
            mesh,
            options.views,
            options.upload.cache_bytes,
            gpu.vertices.iter().map(|page| page.layout.as_ref().expect("paged layout").faces.start / limit),
        );
        let mut load: Vec<_> = wanted
            .iter()
            .enumerate()
            .filter_map(|(slot, want)| {
                if *want != Selection::Draw {
                    return None;
                }
                let start = cache.pages[slot].range.start;
                gpu.vertices
                    .binary_search_by_key(&start, |p| p.layout.as_ref().expect("paged layout").faces.start)
                    .is_err()
                    .then_some(slot)
            })
            .collect();
        let evict = gpu.vertices.iter().any(|page| wanted[cache.slot(page)] == Selection::Drop);
        let changed = evict || !load.is_empty();
        if !changed {
            for (part, page) in gpu.partitions.iter_mut().zip(&gpu.vertices) {
                part.draw = wanted[cache.slot(page)] == Selection::Draw;
            }
            if options.wireframe != gpu.wireframe {
                gpu.line_indices = if options.wireframe {
                    upload_wire_pages(device, mesh, &gpu.vertices, &gpu.hard)
                } else {
                    Vec::new()
                };
            }
            if !runs.is_empty() {
                edits.update(device, queue, &mut gpu.vertices, &runs);
            }
            gpu.wireframe = options.wireframe;
            gpu.viewport_share = mesh.viewport_share();
            self.meshes.insert(id, gpu);
            return if options.reused { 0 } else { dirty.len() };
        }
        let mut kept = BTreeMap::new();
        // Drop vertex, index and face-color handles for evicted pages before
        // staging more. A duplicate can still own the shared allocations.
        gpu.line_indices.clear();
        for (page, partition) in gpu.vertices.drain(..).zip(gpu.partitions.drain(..)) {
            let slot = cache.slot(&page);
            if wanted[slot] != Selection::Drop {
                kept.insert(slot, (page, partition));
            }
        }
        if !runs.is_empty() {
            edits.update(device, queue, kept.values_mut().map(|(page, _)| page), &runs);
        }

        if let Some(share) = mesh.viewport_share() {
            // A page loaded by an identical visible duplicate can also
            // supply the copy turning back toward it in this frame.
            load.retain(|&slot| {
                let start = cache.pages[slot].range.start;
                let shared = self.meshes.values().find_map(|peer| {
                    if peer.viewport_share != Some(share)
                        || peer.topology_version != gpu.topology_version
                        || peer.face_version != gpu.face_version
                        || peer.split_angle != gpu.split_angle
                        || peer.residency.as_ref()?.plan.triangle_limit != cache.plan.triangle_limit
                    {
                        return None;
                    }
                    let index = peer
                        .vertices
                        .binary_search_by_key(&start, |p| p.layout.as_ref().expect("paged layout").faces.start)
                        .ok()?;
                    Some((&peer.vertices[index], &peer.partitions[index]))
                });
                let Some((page, source)) = shared else {
                    return true;
                };
                cache.pages[slot].bytes = page_bytes(page, source, &cache.plan);
                let partition = self.bind_partition(
                    device,
                    &gpu.piece_uniforms,
                    source.indices.clone(),
                    (source.index_count, source.index_format),
                    source.face_colors.clone(),
                    0,
                );
                kept.insert(slot, (page.clone(), partition));
                false
            });
        }
        if let Some(pending) = options.upload.pending {
            *pending = load.len().saturating_sub(options.upload.max_new_pages);
        }
        load.truncate(options.upload.max_new_pages);
        if !load.is_empty() {
            let (parts, pages) = self.upload_partitions(
                device,
                PartitionMesh { mesh, hard: &gpu.hard, lut: &gpu.group_lut, uniforms: &gpu.piece_uniforms },
                &cache.plan,
                Some((copy_fans, queue)),
                load.iter().map(|&slot| cache.pages[slot].range.clone()),
            );
            for slot in load {
                cache.pages[slot].empty = true;
            }
            for (part, page) in parts.into_iter().zip(pages) {
                let slot = cache.slot(&page);
                cache.pages[slot].empty = false;
                cache.pages[slot].bytes = page_bytes(&page, &part, &cache.plan);
                kept.insert(slot, (page, part));
            }
        }

        for (slot, (page, mut partition)) in kept {
            partition.draw = wanted[slot] == Selection::Draw;
            partition.page = gpu.vertices.len();
            gpu.vertices.push(page);
            gpu.partitions.push(partition);
        }
        if options.wireframe {
            gpu.line_indices = upload_wire_pages(device, mesh, &gpu.vertices, &gpu.hard);
        }
        gpu.wireframe = options.wireframe;
        gpu.viewport_share = mesh.viewport_share();
        self.meshes.insert(id, gpu);
        if options.reused { 0 } else { dirty.len() }
    }
}

fn page_bytes(page: &VertexPage, partition: &GpuPartition, plan: &PartitionPlan) -> u64 {
    page.buffer.size() + partition.indices.size() + if plan.per_face_colors { partition.face_colors.size() } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    #[test]
    fn cache_keeps_recent_pages_within_budget_and_draws_all_required_views() {
        use Selection::{Draw, Drop, Keep};

        let mesh = Mesh::new(Vec::new(), Vec::new());
        let mut cache = PageCache {
            plan: PartitionPlan { triangle_limit: 1, per_face_colors: false, uniform_color: None, any_hidden: false },
            pages: [-5.0, 0.0, 5.0]
                .iter()
                .enumerate()
                .map(|(i, &x)| Page {
                    range: i..i + 1,
                    bounds: Aabb { min: Vec3::new(x - 0.2, -0.2, 0.2), max: Vec3::new(x + 0.2, 0.2, 0.8) },
                    last_visible: 0,
                    bytes: 100,
                    empty: false,
                })
                .collect(),
            frame: 0,
            bounds_version: mesh.edit_version(),
        };
        let [left, center, right] = [-5.0, 0.0, 5.0].map(|x| Mat4::from_translation(Vec3::new(-x, 0.0, 0.0)));
        let select = |cache: &mut PageCache, views: &[Mat4], budget, resident: &[usize]| {
            cache.select(&mesh, views, budget, resident.iter().copied())
        };
        assert!(select(&mut cache, &[left], 200, &[]) == [Draw, Drop, Drop]);
        assert!(select(&mut cache, &[center], 200, &[0]) == [Keep, Draw, Drop]);
        assert!(select(&mut cache, &[right], 200, &[0, 1]) == [Drop, Keep, Draw]);
        assert!(select(&mut cache, &[left, right], 100, &[1, 2]) == [Draw, Drop, Draw]);
        assert!(select(&mut cache, &[], 100, &[0, 2]) == [Draw, Draw, Draw]);
    }
}
