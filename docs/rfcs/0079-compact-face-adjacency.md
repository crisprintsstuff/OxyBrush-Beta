# RFC 0079 · Compact face adjacency

The editable mesh stores three face references per triangle in its vertex
adjacency. Spatially reordered meshes tend to use nearby face IDs.
Store references using 16-bit offsets in blocks of vertices whose incident
faces span at most 65,536 IDs. Keep 32-bit references for blocks that span
farther. Preserve face order and the full original IDs when reading a row.

Build both buffers directly from the triangle list. Reuse the row offsets
as fill cursors and restore the offsets afterwards. Duplicates continue
to share the adjacency. Measure retained mesh memory, construction peak,
and the CPU brush path on dense meshes of the same topology before and
after the change.

A billion-triangle capacity test needs enough system RAM and GPU memory
to open or construct the mesh, orbit, make a stroke, and undo. Reopening
the same large single piece also needs a change to the current project
format, which has a 4 GiB decoded limit for each section.

## Construction peak

Reorder very large valid triangle arrays in place using one visited bit
per triangle, preserving the source order map for existing callers.
Generated meshes allocate their default mask, face group, and visibility
arrays as zero-filled buffers without populating each entry individually.

## Procedural quad spheres

Generate and index face polygons from two adjacent rows at a time.
Interior vertices require no weld lookup. Merge shared edge and corner
vertices by their integer cube coordinates. Record the quad pairing
implicitly through the source face order, so the status bar can count
quads without building a mesh-sized edge table.
