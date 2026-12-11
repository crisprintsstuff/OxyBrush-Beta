# RFC 0059 — Surface fur

- **Status:** Viewport coats, guide combing, Beta Grab, Smooth, and Pinch, adaptive preview density, rebinding, and print baking implemented. Coat color, grouped length tools, multi-point lock guides, Twist, and Braid in Beta
- **Scope:** Short groomable coats on sculpt pieces.

## Workflow

Select a sculpt piece and open **Materials > Fur** in the inspector. Choose
**Visible faces**, **Masked**, or **Face group**. All three respect faces hidden
with the Visibility tools. **Visible faces** includes every unhidden face on the
piece, including those facing away from the camera. Set **Spacing**, **Length**,
**Width**, and **Seed** under **Growth settings**, then click **Grow fur**. Smaller spacing makes a denser coat.
**Remove coat** clears the preview. Growing, resizing, and removing a coat
each support Undo and Redo. Click **Comb** and drag across the sculpt or directly
across strands that extend past its silhouette. A drag into the strands follows
their depth. Drag empty space away from the coat to orbit. Brush size and strength
set the reach and influence. Release to record one Undo step. Escape cancels a
drag or leaves Comb when idle.

In Beta, **Sculpt fur** in the same panel targets the coat with the regular
**Grab**, **Smooth**, and **Pinch** brushes. Start on the sculpt or
directly on a free strand. Grab keeps its starting footprint and bends the
nearby guide tips from their starting directions. Pick **Smooth** or hold Shift to blend neighboring directions.
Use **Pinch** to draw the guide tips toward the center of the stroke. Fully
masked guides stay in place. Mirror copies use the piece’s symmetry. Press
Esc during a stroke to cancel or when idle to return to the sculpt.

The piece owns its coat. Roots follow position edits and appear only on visible
faces. Save and reopen the project to continue with the same roots. After a
topology change the coat stays saved and the preview pauses. Use **Rebind coat**
to transfer the saved groom to the new mesh, **Grow fur** for a fresh coat, or
Undo to restore the original mesh. Fur is available on single-level sculpt meshes.

## Surface binding and preview

Reuse the area-weighted minimum-spacing sampler from
[Surface instances](0022-surface-instances.md). The sampler considers visible
triangles at generation time. Masked placement uses the mean corner mask and
face-group placement uses the triangle's group. Keep the triangle, barycentric
weights, and stable random key for each root. The seed changes layout, turn,
and length variation. Length and width edits preserve the existing placements
and grooming. Growing a new layout starts a new coat, and Undo restores the
previous groom.

Evaluate a root position and normal from its current triangle. Draw a shared
tapered strand ribbon at each root with the viewport instancing path. Cap a
coat at 60,000 strands in Beta. The Fur panel shows when the count reaches
this limit so the artist knows when narrower spacing stops adding strands.
Surface instance scatter has its own 20,000-root budget. Cache the transforms
by topology, face state, and mesh edits. Generation runs as a background job. Strand geometry stays in
the viewport, so the original sculpt remains the piece in the outliner.

The optional `FUR1` project section stores parameters, a topology signature,
and up to 20,000 roots. Denser coats use the optional `FUR2` section with the
same record layout and the higher bound. Loading remaps face indices as meshes
are packed into chunks. Older versions open the sculpt and skip a dense coat.

## Guide grooming

Prepare a sparse set of guides on a worker when grooming is first used. Pick
guide roots in spatial cells, with separate guides for opposed normals.
Each strand stores weights for up to three nearby guides on its side of
the surface. A swept brush stroke updates the nearby guides in their
surface tangent frames. Guide influence leans strands toward the stroke
direction as the host deforms.

Grab keeps the brush footprint at the starting hit and turns screen-plane
movement into a change in the local guide heading. Smooth averages the world
directions under its current footprint, then projects the result to each
guide’s tangent frame. Both edit the existing headings. Roots and strand
length stay fixed. A completed gesture is one Undo step.

The optional `FGR1` section stores the guide headings and strand weights
with the coat. Binding indices refer to the saved root order, so the
mesh's triangle packing during load leaves the groom intact.

## Preview density

Each viewport pane uses the projected strand spacing and width near the front
of the coat to choose full, half, quarter, or eighth density. Each pane keeps
at least 256 strands when the coat has that many. Each tier draws a prefix of the same
seeded root order. A margin between entering and leaving a tier reduces
flicker during zoom. The renderer keeps a shared ribbon batch for the base
coat and a batch per edited lock. Each receives a share of the pane's strand
budget. Camera motion leaves the root data, guides, and instance buffers intact.

## Profiling

A Linux software Vulkan run (Mesa llvmpipe) used a 327,680-triangle sphere
with 20,000 strands and a 1152 × 720 viewport. At the same distant camera,
the frame average across 96 samples fell from 109.6 ms at full density to
89.3 ms with 2,500 strands. The groom took 194 ms to bind on the worker.
A comb update averaged 1.0 ms, a full groomed transform rebuild 2.5 ms,
and collecting the root bounds during that rebuild added 0.07 ms.

## Rebind after topology changes

Before replacing the coat's mesh, record one position and normal per root
and the world-space heading for each guide root. A paused coat keeps these
samples in the optional `FRB1` project section. Older readers can skip it.
A coat saved while already paused before this feature has no transfer samples.

**Rebind coat** projects roots along their saved normals on a worker. Candidate
faces must be nearby, face the same way, and belong to the coat's saved region.
The transfer keeps each matched strand's random key and rotates the guide
headings into the new surface planes. It reports how many roots transferred.
If none match, the existing coat stays paused. Undo restores the paused coat
in one step, and the groom and its topology can be restored separately.

## Print bake

On a single closed, outward-facing sculpt with a bound coat, open
**Materials > Fur > Print bake**. Set **Tuft diameter** in scene units and
**Resolution**, then click **Bake for print**. The bake unions the thickened
tufts with the full sculpt, including any faces hidden in the viewport.
Only roots on unhidden faces contribute tufts. The bake adds a solid
piece, hides the groomed source, and selects the result. Undo restores the
source. Export the visible bake with **File > Export** as STL or 3MF.

The worker uses the full groomed strand transforms. It takes one root per
spatial cell, up to 4,096 tufts, and follows each tuft's curved centerline
with tapering round cones. Roots extend into the sculpt and share its
sparse voxel field. A base diameter of at least four voxels keeps the
thickened tufts resolvable. Resolution ranges from 64 to 256 across the
longest side. The worker checks the output for a closed, connected surface
before it adds the piece. Check the exported scale and tuft thickness in
the slicer for the printer and material you use.

## Length tools

- **Scissors** shortens strands along the stroke to the chosen length. Strands
  that are already shorter keep their length.
- **Razor** reduces length toward the surface as you brush. Strength and
  falloff control the transition from short stubble to a clean shave.
- **Extend** lengthens strands toward the chosen length. It can regrow a
  shaved patch from its original roots or lengthen a lock.

Choose the tool in **Materials > Fur > Length tools** and brush on the sculpt or free strands. Scissors
and Extend share a **Target length** in scene units. The current brush size
and strength control reach and influence. The tools respect sculpt masks,
hidden faces, and symmetry. Each stroke records one Undo step.

Edited lengths save per root in the optional `FTR1` project section. Older
coats keep their generated lengths. Rebind transfers each matched root’s
length. The viewport and print bake use the edited lengths. A shaved root
can grow hair again with Extend.

## Coat color

In **Materials > Fur > Coat color**, turn on **Custom color** for a solid
coat. Enable **Separate tip color** for a gradient from root to tip.
The viewport updates while you drag in the color picker. A color edit can
be undone without changing the strands or groom.

Colors belong to the piece and carry through regrowth, rebinding, and
save and reopen. The optional `FCL1` project section stores the sRGB
root and optional tip. Projects with no override use the piece material.
Colors appear in the viewport and viewport image export.

With **Separate tip color** on, **Gradient center** moves the midpoint
along the strand and **Gradient spread** changes the transition length.
The default center of 50% and spread of 100% preserve older coat colors.
The optional `FCG1` section stores these values alongside `FCL1`, which
still supplies the original colors to older versions. [Beta #70](https://github.com/crisprintsstuff/OxyBrush-Beta/issues/70)

## Editable locks in Beta

**Materials > Fur > Locks > New lock** arms a circular selection. Click the
sculpt to collect visible, unmasked roots inside the brush radius on that side
of the surface. A root belongs to at most one lock. Pick a saved lock to see
its guide, then drag on the surface to lay the lock in that direction. Press
Esc to finish editing. **Remove lock** returns its strands to the original
groom. Creating, moving, and removing a lock each records one Undo step.

The guide's base follows a root near the center of the selection. Its tip
follows the lock's tangent direction. The lock can lay the member strands
in a shared direction while each strand retains its own root and length
setting. The viewport updates during the drag.

An optional `FLK1` section stores the coat’s topology signature, the guide
anchor, tangent direction, and root indices for each lock. Retain matches
when rebinding and replace a lost anchor with a surviving root from the
same lock. Regrowing with new root placement starts a new coat. Older
versions can load the saved coat and groom.

### Multi-point guides

Select a lock and choose **Edit points** to show its guide points. Drag a point to bend that section of
the guide. **Insert point** splits a segment and **Remove point** joins the
segments on either side. The root stays attached to the surface. A drag on
the sculpt still lays the whole lock. Each completed edit is undoable.

Guide points use normalized height and bend in the lock's plane. Each strand
keeps its own root, width, and trimmed length. The viewport instances one
ribbon profile per edited lock, and Print bake follows the same centerline.
The optional `FLK2` section stores up to eight points per lock alongside
`FLK1`, so older builds still recover the lock membership and lay direction.

## Twist and braid

Select a lock and choose **Twist**. Set the turns and direction to wind its
strands around the editable guide. **Braid** takes that lock and two nearby
locks, in order. It uses the lead lock's guide and interleaves the three
bundles with alternating over and under crossings. Set the crossing spacing
and tightness before applying. The viewport shows the same sampled paths
that Print bake follows. Each strand starts at its original surface root.

Apply records one Undo step. Cancel discards the preview. Reopen an effect
from any participating lock, or remove it to return to the saved guides.
A lock belongs to one effect at a time. Trim and Extend scale the styled
profile while the coat Width setting sets its ribbon width. The `FST1`
project section saves the parameters and lock anchors separately from the
underlying guides. Rebinding keeps an effect when all its locks survive.

## Acceptance

- Two coats grown on the same mesh with the same seed have the same roots.
- Fur stays on its selected region, follows sculpt edits, and respects hidden
  faces.
- Growing and removing a coat are undoable and the outliner keeps its
  original piece count.
- Saving and reopening preserves root placement after the mesh has been
  sculpted and packed into chunks again.
- A topology change pauses the old coat. Undo restores it with the surface.
- Remesh, save, and reopen a piece with a groomed coat. Rebind it and check
  that the groom returns. Undo and Redo switch between paused and rebound.
- Comb changes local guide headings and leaves the roots and sculpt geometry
  attached to the same surface. Undo, Redo, and reopening preserve the groom.
- Comb long strands outside the mesh silhouette and verify that a drag farther
  from the coat still orbits. Mirror copies follow the piece's symmetry.
- Grab, Smooth, and Pinch edit the coat from the sculpt or free strands with one Undo step. Root positions and sculpt geometry stay fixed.
- Zooming away reduces the number of drawn strands. Zooming back restores the
  same coat, and split panes choose density independently.
- Baking a groomed coat adds one closed piece with solid tufts. It exports
  as a closed STL, and Undo restores the editable groom and its visibility.
