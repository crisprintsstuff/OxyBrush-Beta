# RFC 0078 · Paged viewport vertices

A single piece currently needs one GPU vertex buffer, even though its
triangle indices and face colors are already split into draw partitions.
A sculpt can therefore hit the adapter's maximum buffer size while the
system still has memory available.

Keep the shared vertex buffer when it fits. Above that limit, give each
draw partition a vertex page containing the vertices its triangles use.
Keep source face order so hidden faces, face-group colors, and the UV
preview all agree. A triangle can use vertices from anywhere in the
editable mesh. Page boundaries can duplicate those vertices, including
split normals at hard edges. Submit uploads as pages are built so native
staging allocations can be released before the whole piece is drawn.

The editable mesh and undo history keep their existing vertex IDs. Each
page retains its sorted source vertex IDs to upload the parts that dirty
chunks affect. Editable duplicates share geometry until the first edit.
When paged, an edit copies only the affected shared vertex pages.

## Verification

Test the same mesh through both paths by requesting a small buffer limit
from a software Vulkan device. Compare rendered pixels before and after
an edit that touches vertices shared across pages, then compare again
after Undo. On target hardware, record the largest single piece that can
open, orbit, take a stroke, and undo. Record peak RAM, GPU memory, and
first-stroke latency against the same scene and hardware on the previous
beta. Check duplicate and first-edit times on the 25-million-quad sphere.

## Viewport residency

For desktop pieces whose buffers would exceed the 512 MiB per-piece cache target,
select pages using conservative bounds from the mesh chunks and the union
of the live view frustums. Upload newly visible pages before drawing.
Retain recently visible pages while they fit and evict the oldest off-screen
pages first. Visible geometry can exceed the cache target. Dropping a page
releases its vertex, triangle, and per-face color buffers when their last
GPU user is done. Rebuild it from the current mesh on return.

Synchronize page selection with geometry edits and Undo. A saved camera
export includes its camera in the selection. Shadow maps and transformed
instances use the full geometry because the live camera bounds alone cannot
select all their contributors. Benchmark orbiting, revisiting an evicted
area, and editing a duplicate on the same dense scene.

Use smaller resident pages so a page with at most 65,536 drawing vertices
can draw with 16-bit indices. Pages with more vertices use 32-bit indices.
Keep primitive order and apply the same bounds rules to both formats. For
whole chunks without hidden faces or split normals, remap their contiguous
owned vertex IDs directly and sort only the vertices shared across page
boundaries. Submit about 32 MiB of uploads at a time and wait for the
previous batch before packing another. This bounds staging memory without
waiting on every page when a zoom or orbit needs dozens of uploads.

## Progressive preview

Prototype progressive uploads in the capacity probe. Before returning from
a close-up, prepare a Level 3 preview of the same human base. Draw the whole
preview while the stationary target view uploads its Level 7 pages in
bounded batches, then switch to the complete detailed surface. Compare
time to the first preview, preview frame times, and time to full detail
with the eager orbit.

The desktop preference is off by default. For the active subdivided piece
in a single viewport, use the highest coarse level within 350,000 triangles
and vertices. Map its inherited vertex IDs on a worker and sample the
current positions, mask and paint so the preview includes edits. Keep the
mapping while topology stays the same and reject worker results for older
mesh revisions. While the camera moves, draw the cached coarse surface and
pause high-detail uploads. After the camera settles, reevaluate the current
frustum and load up to eight pages per frame. Resume full detail when all
visible pages are ready. Editing, screenshots, shaded comparisons, hidden
faces, wireframe, shadows, and views with special piece rendering use the
detailed path.

### Desktop timing

Launch with `--profile-navigation` and use **Help > Copy performance report**
to compare the latest completed navigation with the preview on and off.
Measure time to the first coarse frame and to full detail, frame cadence,
active mesh synchronization, page upload submissions and waits, and peak
resident pages. Use the same Level 7 scene and the same hardware for both
runs. See the [desktop test procedure](../TESTING_GUIDE.md#timing-the-return-to-full-detail-in-the-desktop-app).

## Follow-up work

CPU mesh storage and streaming project files remain follow-up work. Total
memory and CPU mesh limits still determine how large a sculpt can get.
