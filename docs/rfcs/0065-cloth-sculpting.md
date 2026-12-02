# RFC 0065 — Cloth sculpting

**Status:** Cloth Filter, local Cloth Brush, scene colliders, optional size retention, and reversible filter modes are implemented in OxyBrush Beta. Tracks [#669](https://github.com/crisprintsstuff/OxyBrush/issues/669) and [Beta #56](https://github.com/crisprintsstuff/OxyBrush-Beta/issues/56).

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
  a setting and changing it back reproduces the earlier drape until you apply it.
- A fully masked vertex stays at its original position. Partially masked
  vertices move less. Hidden regions and the vertices on their boundary
  stay in place. The status text can suggest a pinned region when the
  piece would otherwise fall freely.
- **Apply** writes the preview as one undoable shape edit and keeps the
  filter open. **Cancel** drops pending changes. Faces, mask, vertex colors, UVs, and face group IDs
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
2. Choose **Colliders** from the other visible pieces. The filter uses
   their edited surfaces and ignores hidden faces. It caches a collision
   index for each selected surface across preview updates. A warning
   appears at 100,000 combined collider triangles because denser selections
   can slow the preview and use more memory. Moving vertices hit the closest
   surface along their path and can slide tangentially around it. The solver
   also sweeps edge midpoints and triangle centers against mesh colliders to
   catch features between cloth vertices. It gathers sample contacts from
   the same vertex-corrected positions and averages each corner's corrections.
   This prevents one sample from multiplying the next sample's motion within
   the same step. Very small features can still fall between samples.
   Start the cloth outside the selected pieces. Enable **Use base levels for
   colliders** before selecting a dense subdivided piece to use its lowest
   subdivision level while viewing the higher level. The triangle count
   and warning reflect the collision geometry.
3. Enable **Ground plane** to drape against a horizontal plane. Its **Height**
   is a scene Y coordinate and defaults to zero.
4. Self-contact, sliding existing folds, and directional wrinkle gestures
   remain follow-up work.

Mesh sweeps compute the triangle edge tests in double precision so grazing
motion does not slip between adjacent faces.

Collision clearance moves vertices out of contact without increasing their
motion. During each solve iteration, bend, area, and volume corrections are
bounded by the local rest scale to reduce spikes in stiff cloth.

## Phase 2 — Preserve size

**Preserve size** is an optional Cloth Filter setting for draping without
shrinking or stretching the material as much. It adds local rest-area
constraints to open sheets and closed shells. Each closed, consistently
oriented component also gets its own signed rest-volume constraint. An
open edge, inconsistent winding, or hidden face can open a component and
leave it with area preservation alone. Constraints use the existing
mobility weights and run before scene contact, so the solver can still
fold the cloth and respect masks and colliders.

Preserve size also stiffens the edge length constraints. During gravity
drapes with a collider or ground plane, the solver subdivides each step
into smaller time steps so contact and size corrections act sooner. The
Steps control still sets the total simulated duration. The smaller steps
improve size retention and take longer to compute.

The checkbox is off by default. Each preview starts from the last
committed shape and follows the same Apply and Cancel workflow. Compare an open
sheet over a stepped support with the setting off and on, then compare a
closed shell draping against the ground. Check area or volume drift and
exact pin positions. Cloth self-contact remains a separate phase.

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
- A sheet dropped over an edited, stepped surface contacts its high and low
  regions at different heights. Separate pieces can support the same sheet,
  and a ground plane catches portions that fall past them.
- Review the first controls and practical mesh-size budget with an artist
  using a pinned curtain and a shoulder cape before tuning defaults.

## References

- Macklin, Müller, and Chentanez (2016), *XPBD: Position-Based Simulation of Compliant Constrained Dynamics*. [Paper](https://mmacklin.com/xpbd.pdf)
- Macklin et al. (2019), *Small Steps in Physics Simulation*. [Paper](https://doi.org/10.1145/3309486.3340247)
- Müller, Heidelberger, Hennix, and Ratcliff (2007), *Position Based Dynamics*, §4.4 on cloth balloons. [Paper](https://matthias-research.github.io/pages/publications/posBasedDyn.pdf)
- The volume and area retention request includes a picture of a sheet draped over a chair shape. [#701](https://github.com/crisprintsstuff/OxyBrush/issues/701)
- The feature request describes the whole-piece filter and local brush and links to Blender’s user manuals. [#669](https://github.com/crisprintsstuff/OxyBrush/issues/669)

## Filter modes

Choose **Mode** in the Cloth Filter window. **Gravity** is the default.
All five modes reuse the preview, masking, colliders, and Apply and Undo
workflow. Change the sign of the slider to reverse the effect.

Each mode keeps its amount, resistance, steps, and Preserve size setting
while the window is open. Gravity starts active. Enable another effect by
moving its amount away from zero. The preview runs active effects in the
order you first enable them, with each effect starting on the result of the
previous one. Set an amount to zero to omit that effect. The preview reuses
earlier results when their settings, colliders, and ground agree.

**Apply** commits the combined preview in one undo step and clears the
pending effects. The filter stays open and retains the mode settings,
colliders, ground plane, and pinch point. On the resulting shape, adjust a
setting to preview another effect or click **Repeat** to apply the selected
mode again at its saved strength. Each repeat has its own undo step.
**Cancel** discards the current preview or stops an unfinished repeat.

| Mode | Positive | Negative |
| --- | --- | --- |
| Gravity | Pulls cloth down | Lifts cloth up |
| Inflate | Pushes out along the surface normals | Pulls in along the normals |
| Expand | Lengthens rest edges so restrained cloth folds | Shortens rest edges |
| Scale | Guides the cloth away from the piece center | Guides the cloth toward the piece center |
| Pinch | Pulls toward a point you click on the cloth | Pushes away from that point |

**Move pinch point** lets you pick again on the starting shape. The new
point is marked in the viewport. Expand scales the area and volume targets
when **Preserve size** is on so the cloth retains the new rest size.
Scale and Pinch apply soft position targets as the solver keeps the cloth
connected and resolves contact.

The [Blender Cloth Filter manual](https://projects.blender.org/blender/blender-manual/src/branch/main/manual/sculpt_paint/sculpting/tools/cloth_filter.rst)
describes the reference behavior.
