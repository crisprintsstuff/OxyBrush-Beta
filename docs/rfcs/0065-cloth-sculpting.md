# RFC 0065 — Cloth sculpting

**Status:** Proposed. Tracks [#669](https://github.com/crisprintsstuff/OxyBrush/issues/669).

## Summary

Add a whole-piece Cloth Filter for draping a modeled sheet or garment, then
reuse its solver for a Cloth Brush that pulls local folds around the cursor.
The result is editable sculpt geometry. Both tools use the existing mask to
hold parts of the piece in place.

## Phase 1 — Cloth Filter

- Open **Cloth Filter** from **Deform** on a mesh with triangles. Mask an
  attachment such as a waistband or the top of a curtain before previewing.
- Set **Gravity**, **Stretch resistance**, **Bend resistance**, and the
  **Steps** to preview. The gravity direction follows scene down. The
  controls adjust the preview from the same starting shape, so changing
  a setting and changing it back reproduces the earlier drape.
- A fully masked vertex stays at its original position. Partially masked
  vertices move less. Hidden regions and the vertices on their boundary
  stay in place. The status text can suggest a pinned region when the
  piece would otherwise fall freely.
- **Apply** writes the preview as one undoable shape edit. **Cancel**
  drops the preview. Faces, mask, vertex colors, UVs, and face group IDs
  carry through the edit. The first pass targets a single mesh without
  subdivision levels or Dynamic detail enabled.

## Solver and integration

- Implement a GPU-free position-based solver from the published XPBD
  method. Use rest lengths on the mesh edges for stretch and rest
  dihedral angles on adjacent triangles for bending. Weight mobility by
  the mask, and start with area-based vertex masses to reduce sensitivity
  to triangulation density. Use the piece's starting size as the reference
  length for solver tolerances and normalized gravity.
- Use a fixed time step and bounded work per preview. Compute from an
  immutable position and constraint snapshot on a worker. A request
  carries the piece ID, topology and edit revisions, and preview
  generation. A newer request supersedes a pending result.
- Handle open boundaries. Skip degenerate constraints and report a mesh
  with no usable cloth faces in the filter panel. Validate position values
  before rendering or applying them.
- Keep preview positions separate from the saved project. On Apply,
  touch the moved chunks before updating their vertices so Undo and Redo
  use the existing history and normal-update path.

## Later phases

1. **Cloth Brush.** Pull nearby vertices through a temporary cursor
   attraction constraint. Scope the solve to the local surface region
   with a pinned rim, respect existing masks, and record one Undo step
   per stroke. Use the brush test fixtures to compare drag speed, fold
   shape, and the influence radius on coarse and fine triangulations.
2. **Contact and additional gestures.** Evaluate draping over a separate
   collider first. Self-contact, folds dragged along the surface, and
   directional wrinkle gestures each get their own acceptance cases.

## Acceptance for the filter

- On a hanging sheet with a masked row, the pinned vertices stay exact
  and the free part sags. Stretch and bending settings visibly change
  the drape.
- A partially masked boundary transitions smoothly into the free part.
  Hidden faces, connectivity, and non-position attributes survive.
- Repeated previews agree on a fixed input and slider changes stay
  responsive at the chosen mesh budget. Test an uneven triangulation and
  the same pattern at two scene scales.
- Cancel, an intervening edit, and switching projects prevent a stale
  preview from being applied. Undo and Redo restore the expected shape
  in one step.
- Review the first controls and practical mesh-size budget with an artist
  using a pinned curtain and a shoulder cape before tuning defaults.

## References

- Macklin, Müller, and Chentanez (2016), *XPBD: Position-Based Simulation of Compliant Constrained Dynamics*. [Paper](https://mmacklin.com/xpbd.pdf)
- The feature request describes the whole-piece filter and local brush and links to Blender’s user manuals. [#669](https://github.com/crisprintsstuff/OxyBrush/issues/669)
