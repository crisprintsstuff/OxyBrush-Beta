# RFC 0075 · Dedicated Decimate tool

**Status** · Implemented for Beta testing.

## Workflow

Open **Mesh > Decimate…** or use **Decimate…** in the Topology panel.
Select a target triangle count or enter the percentage to remove. Click
**Preview** to calculate the result on a worker. The window reports the
original, requested, and resulting triangle counts, plus the actual
percentage removed. Switch between **Original** and **Reduced** in the
viewport, and inspect the silhouette with the same camera or wireframe.

**Apply** replaces the selected piece with the exact reduced mesh in one
Undo step. **Cancel** discards the result. A preview belongs to a piece in
one project tab. A changed source or target requires a new preview.

## Geometry and scope

Use the existing quadric-error decimator for this tool. Open boundaries
and face-group borders constrain how far it can simplify. Surviving
vertices retain their colors, and surviving faces keep their face groups.
The resulting count can differ from the target, especially where many
edges are protected. The dialog reports the resulting count and
disables Apply when no triangles were removed.

Decimation rebuilds topology. The tool calls out UV loss and subdivision
level removal before applying. Undo restores the original topology,
including UVs and subdivision levels. The CLI, agent, and Python
commands continue to accept triangle counts.

## Acceptance

- Calculate a preview of a sphere, compare the two views, and verify Apply
  uses the exact reduced result. Undo restores the original and Redo
  restores the reduced mesh.
- Cancel a preview and leave the mesh and history intact. Verify that a
  stale result cannot be applied after changing its settings or source.
- Compare requested and actual counts on a mesh with locked borders.
