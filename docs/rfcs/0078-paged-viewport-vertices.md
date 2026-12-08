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

## Follow-up work

Pages are initially resident together. Viewport residency and eviction,
CPU mesh storage, and streaming project files are follow-up work. Total
memory and CPU mesh limits still determine how large a sculpt can get.
