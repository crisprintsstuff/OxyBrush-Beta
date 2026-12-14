# RFC 0085 · Voxel Sculpt

**Status** · Bore, Carve Path, Add Clay, and Smooth Volume in desktop Beta

## Direction

Treat the volume as clay that can grow into empty space. Add Clay
allocates tiles along the brush path and keeps the original voxel
spacing as the sculpt grows. Sparse allocation gives artists room to
build outward within the tile budget.

## Workflow

Open **Tools > Voxel Sculpt…** to start a solid sphere or reopen the
selected editable volume. Set the **Bore** radius in model units.
Press on the surface and drag away from the starting point to push the
cutter along the view ray. Drag back toward the starting point to shorten
the cut. The depth readout tracks the cutter through the interior.
For a through-hole, drag until the cutter clears the back, then release
and orbit to inspect both openings.

Choose **Carve Path** to cut a curved tunnel or **Add Clay** to build
outward. Start on the surface. While still dragging, hold **Shift** and
move up to push the tip deeper or down to pull it closer. Release
**Shift** and keep drawing at that depth. The highlighted ring shows the
tool tip and the depth readout measures from the first hit.

Choose **Smooth Volume** and brush over the surface to soften clay joins
and cut edges. Adjust **Radius** to cover the area you want to round and
**Strength** to control the amount of smoothing.

Release to keep one stroke. Press Escape to cancel the active stroke.
**Undo stroke** and **Redo stroke** work inside the draft. **Save model**
keeps the volume editable in the project, and **Bake mesh** creates a
polygon piece. Reopen an editable piece using the same Voxel Sculpt command.

## First milestone

The first hit fixes the ray in model space for the gesture. The drag
controls distance along that ray and can continue through the interior,
across an existing void, and out the opposite side. It uses the field
from before the stroke as the starting state. The round cutter removes
material along a continuous capsule sweep, so mouse event spacing does
not leave gaps. The stroke uses the existing volume masks and brush path
budget. Small radii and thin walls depend on the selected grid resolution.

Use the [SDF field sampler and contour cache](0082-sdf-modeling.md) to
show the cut as it develops. The displayed triangles come from the
volume and reflect its changing topology without a manual remesh step.
Store the absolute cutter path as a subtract stroke in the project's
existing editable volume recipe. Bore follows a straight ray through
the first hit.

## Add Clay milestone

Sweep a round addition through the volume, starting in the view plane
at the first hit.
Keep the origin and voxel spacing of the volume before its first clay
stroke. Sample additional tiles along each segment, and regenerate
contour tiles only around changed samples. The preview uses a lower
resolution while dragging and restores the chosen resolution on release.
The radius, path length, and tile budget bound each edit. Use **Undo stroke**
to recover from a budget error.

Save the Add Clay path in the optional editable volume recipe. An older
version can still open the piece's polygon mesh.

## Live previews and stroke history

During a Voxel Sculpt drag, group the contour tiles into independently
drawable viewport pages. Update the pages touched by the new and old
brush footprints, including the neighboring tiles whose faces share
edited samples. Use field normals at shared vertices to keep page
boundaries smooth. Wireframe and volume mask previews use the ordinary
mesh path. Release builds the full contour for picking, saving, and
baking. [Kizamu, §6.2](https://www.ronaldperry.org/SIG2001_Kizamu.pdf)

On a stable sampling lattice, keep a sampled field every eight committed
strokes. The preview worker holds up to four snapshots within an estimated
24 MiB field budget per resolution. Undo or redo can restore the longest saved prefix that
matches the source and sampling parameters and replay the remaining
strokes. Snapshots live in memory. The project still stores the editable
recipe. [Kizamu, §§4.3 and 5.3](https://www.ronaldperry.org/SIG2001_Kizamu.pdf)

## Depth-controlled paths

Carve Path and Add Clay accumulate a continuous sweep. During a depth
adjustment the tip stays on its current screen ray. Once Shift is
released, lateral motion resumes from the tip at its new depth. This
keeps the path continuous when switching between the two motions.
Record the path in world space so both edits replay with the existing
volume recipe. [Kizamu, §§4.2 and 4.4](https://www.ronaldperry.org/SIG2001_Kizamu.pdf)

## Surface smoothing

Smooth Volume follows the surface at the start of the stroke and uses
the same local field averaging as [SDF modeling](0082-sdf-modeling.md).
After the first smoothing stroke initializes the sampled field, live
previews use the existing tile cache. The brush keeps the voxel spacing
of the starting volume and saves in the existing edit recipe.

## Acceptance

Start with a solid sphere. Bore through it in one gesture and verify that
both ends open onto the same tunnel. Undo to restore the solid sphere,
redo the cut, then save and reopen the editable piece. The same tunnel
should remain when the volume is rebuilt at the saved resolution.

With the tunnel still open, draw one connected clay arm beyond the
sphere's starting bounds. Both tunnel openings should stay clear, and
undo, redo, save, and reopen should preserve the edits. At the same
resolution, the untouched tunnel triangles should match the original.

Start a fresh sphere and cut a tunnel with one bend. Push Carve Path to
the middle, then release Shift and exit through a side. Verify both
openings and the solid rear wall through undo, redo, save, and reopen.

Smooth a clay seam and the rim of a tunnel. Verify that smoothing is
visible along the stroke, both openings stay clear, and undo, redo, and
reopening preserve the edits.
