# RFC 0055 — Retopology contours

**Status:** Closed-section contours are implemented. Beta adds surface-drawn strips and freehand boundary bridges.
**Issue:** [#576](https://github.com/crisprintsstuff/OxyBrush/issues/576)

## Summary

Add a **Contour** mode to Retopology. Drag across a limb with the
midpoint over the source. The first cut places a ring. Each subsequent
cut on the same limb extends the cage with a strip of quads.

## Design

- Use the visible source hit at the stroke midpoint to locate the
  section. The drag direction and the view define the cutting plane in
  either perspective or orthographic projection.
- Clip source triangles to the plane. Connect segments by shared mesh
  edges or vertices, and take the closed section at the hit. Reject open
  and branched sections. Sample 4–48 points at equal distances around
  the section, starting at the hit.
- Align subsequent rings by testing cyclic offsets in both directions.
  Add each strip as one undo step with consistent face winding.
- **New strip** starts another disconnected strip. Changing point count
  also starts a new strip. Each contour runs around the drawn section.
  The mirror checkbox still applies to other retopology edits.
- Cut dense source meshes on a worker. Apply the result only if the
  source and cage are still current.

## Validation

Cover closed and open inputs, hidden faces, the selected shell in a
multi-shell source, consistent ring spacing, consecutive quad strips,
and Undo and Redo through the normal Retopology tool.

## Surface-drawn strips (Beta)

Choose **Draw strip** in Retopology and drag along the visible source mesh.
Release to preview one row of connected quads. Adjust **Width** and
**Segments**, then click **Apply strip** to add the row to the active cage
in one Undo step. **Cancel strip** or Esc discards the preview.

Resample the viewport stroke at equal intervals and project both sides of
each section onto the source. Width is measured in screen points in the
view where the stroke was drawn. Intermediate samples help detect gaps
and abrupt surface changes. Tight turns that fold the rails and sections
that miss the visible surface leave the cage untouched. Reducing the
width or drawing a smoother stroke can produce a valid preview. Dense
source meshes are sampled in a background job. The preview expires if
the source or cage changes.

The first pass adds one row on the drawn side. It shares edges between
its own quads. Connecting the strip to an existing border, mirroring
strips, and filling a patch from multiple strokes are follow-ups.

Verify width and segment changes before Apply, cancellation, and both
directions of Undo. Check that the preview follows a curved surface and
that a stroke across empty space leaves the scene unchanged. [Issue #690](https://github.com/crisprintsstuff/OxyBrush/issues/690)

## Reference

[RetopoFlow's public Contours manual](https://docs.retopoflow.com/v4/contours.html)
describes cutting loops across cylindrical forms. The mesh intersection,
ring alignment, controls and artwork are implemented in OxyBrush.

### Freehand boundaries

Choose **Strokes** in Retopology and set **Segments**. Draw two boundaries
along the visible surface to bridge them with a row of quads. Further strokes
extend the patch from its last edge, and **New patch** starts a separate area.
Draw in either direction. Undo and Redo cover the draft boundary and each bridge.
**Draw strip** still uses its adjustable preview and Apply step.
