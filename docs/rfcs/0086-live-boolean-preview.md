# RFC 0086 · Live Boolean preview

**Status** · Saved, ordered stacks with cached previews and operand sculpting in desktop Beta development

[Beta request](https://github.com/crisprintsstuff/OxyBrush-Beta/issues/268) · [Stable tracking](https://github.com/crisprintsstuff/OxyBrush/issues/727)

## Workflow

Select a closed mesh and open **Mesh > Live Boolean…**. Choose a base and
one or more tools. **Subtract** cuts the tool out of the current result,
**Union** combines them, and **Intersect** keeps the overlap.
**Add operation** appends a row. Use the arrows to move rows up or down.
The stack runs from top to bottom.

**Result** draws the preview. Select an operand in Pieces to transform it
with the gizmo. Choose **Sculpt operand** to show the selected original
mesh translucently over the result. Brush the overlay to edit that mesh.
Alt/Option reverses the brush on the selected operand. Switch to
**Operands** to see all the original surfaces at once.

While sculpting, the preview shows the latest completed result. It
recomputes in the background as you edit the operands, order, operation,
or resolution. Undo and Redo work while the preview recalculates. The
next preview uses the restored source shape.

**Bake result** makes a new mesh and hides the originals. Undo removes
the baked result and restores the setup and source visibility. Choose
**Match preview** or use **Bake resolution** to resample the operands at
**128**, **256**, **384**, or **512** cells in the background. The live
preview uses the separate **Preview resolution** setting up to 128. Closing
the window keeps the setup. **Clear setup** removes it in one scene Undo
step. A deleted operand leaves a row you can replace or remove.

## Evaluation

Capture the order, operations, resolution, and each operand's mesh
versions. Run one background evaluation at a time. Keep displaying the
last surface while the same setup's operands move or are sculpted. Bake requires the
result to match current geometry and operation order. A bake at a
separate resolution evaluates the full stack on a fresh lattice. It can
resolve features absent from a coarse preview. The bake checks its raster
budget before allocating the triangle bins.

Keep up to an estimated 64 MiB of operand distance fields per open Live
Boolean panel. Reuse fields when changing the operation or order and
when editing another operand on the same voxel lattice. Rebuild a
field when its mesh changes. Keep the preview spacing while it is within
a factor of 1.125 of the spacing requested by the current combined bounds.
The fields use a shared world-space lattice. A moved cutter can allocate
sparse leaves beyond its old bounds. A larger scale change or a new
resolution calculates fresh spacing. The cache is temporary and the final
surface and its attributes are rebuilt for every result. **Match preview**
uses the resulting mesh. A separate bake resolution or a reopened project
samples at the spacing requested by its current geometry.

Use a common voxel spacing for all operands in a stack. Apply operations
to the combined field and extract the final surface once. This lets a
later Union add geometry after an empty intermediate result. A single
operation uses the existing two-piece Boolean engine. The result uses
the base material and transfers attributes from its source meshes.

Each setup supports up to eight operations. Each operand can have up to
500,000 triangles at its displayed level.

## Project format

Store one setup per project in the optional `LBOL` section. Save the
base, resolution, and ordered tool references and operations. Map
on-disk piece indices to new scene IDs when opening the file. Retain
missing references as empty selectors. Save the original meshes and
rebuild the live preview after reopening. Older readers can skip
`LBOL` and open the source meshes.

## Preview timings

A Linux benchmark at resolution 96 used a 327,680-triangle base and two
81,920-triangle cutters. With two Rayon threads, the median of five
updates went from 2.61 s to 0.64 s for a move, from 2.28 s to 0.80 s for a
local surface edit, and from 2.64 s to 0.54 s for reordering. These timings
cover field evaluation, surface extraction, and attribute transfer.

### Near-limit operands

A release-mode Linux probe on Beta commit `47b6f97` used two Rayon threads
and four subdivided quad spheres of 480,000 triangles each. The base was
stretched along X and three overlapping cutters were subtracted in order.
The table shows wall time in milliseconds. Each update is a median of
three runs. The cold result is the first solve in each process.

| Action | Resolution 96 | Resolution 128 |
| --- | ---: | ---: |
| Cold preview | 1,811 | 1,938 |
| Reorder cutters | 216 | 257 |
| Move one cutter at fixed voxel spacing | 520 | 631 |
| Deform a small area on one cutter | 542 | 596 |
| Move a cutter far enough to grow the combined bounds | 1,614 | 1,807 |

At resolution 128, a typical fixed-spacing move spent 373 ms on operand
fields, 8 ms combining them, 37 ms extracting the surface, and 216 ms
transferring attributes. When the bounds changed the spacing, the field
stage rose to 1,533 ms. Peak process RSS was 247 MiB at resolution 96 and
248 MiB at 128. RSS includes the test meshes, caches, and temporary CPU
working data. The probe covers the Boolean evaluator in isolation.

### Dragging beyond the previous bounds

The same four-operand probe translated the last cutter by 0.53, 0.59,
and 0.65 scene units along X. Each move grew the combined X bounds by
about 5–9% relative to the starting width. Median solver wall times with
two Rayon threads on the same Linux host:

| Preview resolution | Previous median | With bounded spacing reuse |
| --- | ---: | ---: |
| 96 | 1,628 ms | 542 ms |
| 128 | 1,766 ms | 664 ms |

The probe includes contouring and attribute transfer. A preview can
retain finer spacing than a fresh solve after modest growth, so the
triangle count can differ. A regression test grows a union past the
original bounds and checks that the preview and a fresh bake are closed
and agree on the extent and volume within the test tolerances.

## Follow-up

Measure peak desktop memory and latency with detailed production meshes
on supported systems before raising the 500,000-triangle per-operand limit.
