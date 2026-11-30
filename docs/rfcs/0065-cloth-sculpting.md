# RFC 0065 — Cloth sculpting

**Status:** Cloth Filter, local Cloth Brush, and separate-mesh contact implemented in OxyBrush Beta. Pending artist feedback on the defaults and mesh budget. Tracks [#669](https://github.com/crisprintsstuff/OxyBrush/issues/669).

## Summary

Add a whole-piece Cloth Filter for draping a modeled sheet or garment, then
reuse its solver for a Cloth Brush that pulls local folds around the cursor.
The result is editable sculpt geometry. Both tools use the existing mask to
hold parts of the piece in place.

## Phase 1 — Cloth Filter

- Open **Tools > Cloth Filter…** on a visible mesh with up to 24,000 triangles. Mask an
  attachment such as a waistband or the top of a curtain before previewing.
  In Beta, **Tools > Allow dense cloth meshes** raises the limit to 250,000
  triangles for the current session. Dense previews can take longer.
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

## Local brush and contact

1. Turn on **Tools > Cloth Brush**. Drag to pull a connected
   patch within the brush radius. Its rim, fully masked vertices, and
   hidden boundaries stay pinned. Releasing applies the finished preview
   in one Undo step. Press Esc to leave the brush.
2. Choose an optional **Collider** for the filter from the separate
   visible meshes with up to 8,000 triangles. Moving vertices stop at the
   surface they cross. Start with the cloth outside the collider.
3. Self-contact, sliding existing folds, and directional wrinkle gestures
   remain follow-up work.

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

## Filter modes

Keep Gravity as the default drape. Add modes to the Cloth Filter window
that reuse the current preview, masking, collider, and Undo behavior.

- **Inflate** applies pressure along the cloth’s surface normals.
- **Expand** lengthens the rest edges and lets the constraints create folds
  around pinned regions.
- **Scale** guides the cloth toward scaled positions around the piece pivot,
  with the simulation shaping folds around the held areas.
- **Pinch** draws the cloth toward a picked point on the surface.

Use the public [Blender Cloth Filter manual](https://docs.blender.org/manual/id/4.5/sculpt_paint/sculpting/tools/cloth_filter.html)
as a reference for the mode behavior. These modes are planned.
