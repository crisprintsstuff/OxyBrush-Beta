# RFC 0081 · Voxelize Piece add-on

**Status** · Beta prototype.

## Workflow

Install Voxelize Piece as an optional WebAssembly add-on. Choose a source
piece, a resolution of 32, 64 or 128 cells along its longest side, and
whether to fill enclosed space. Preview shows a block-shaped mesh at the
source location. Apply adds a new, independently editable piece in one
Undo step. Cancel discards the draft. A change to the selected source
invalidates an additive preview that reads meshes.

The visible triangles determine the voxel shell. **Fill enclosed spaces**
fills any empty cells that are cut off from the outside. This can fill
cavities inside a hollow model. Leave it off to keep only the sampled
surface. The output is a polygon mesh with welded grid corners and
triangulated square faces.

## Calculation and bounds

Use grid cells aligned with the piece's scene axes. Put a padded grid
around its visible bounds. Test contact with the standard separating axes
for triangle-box overlap and descend through octants only where a triangle
can touch. For a triangle whose bounds cover a few cells, test those cells
directly. Flood the outside through face-adjacent empty cells for solid
mode. Emit only occupied faces next to empty space.

Use a bounded temporary grid and report progress through the existing
add-on worker. Stop or a budget error leaves the project untouched. API 9's `read_active_mesh` snapshots the selected piece's geometry alone.
The active piece keeps its scene index in the guest. Full-scene readers
continue to use `read_mesh`. This removes the cost of copying unrelated
meshes in large scenes. The voxel engine keeps its own per-mesh bounds.
Brush editing of a volume would need its own scene and
stroke representation.

## Sources

The gist prompted the mesh-to-voxel workflow. The code is an original
implementation. The triangle overlap test follows the standard set of
separating axes described by Akenine-Möller.

- [Voxelization Algorithm Based on Octree Spatial Averaging](https://doi.org/10.1109/ICTech63197.2024.00070)
- [Fast 3D Triangle-Box Overlap Testing](https://doi.org/10.1145/1198555.1198747)
- [IcedQuinn’s voxelizer](https://gist.github.com/IcedQuinn/b9cfb15b1e11e19065a850549cf31a55)
