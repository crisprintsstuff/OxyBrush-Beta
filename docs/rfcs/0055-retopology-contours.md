# RFC 0055 — Retopology contours

**Status:** Closed-section contours are implemented. Beta adds surface-drawn strips, freehand boundary bridges, X mirroring for all three drawing modes, and Edge slide.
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
  Beta can sample and mirror one side of a centered section.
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

Draw strip adds one row of connected quads, with an optional mirrored row.
Start on a visible cage border edge and drag outward to extend the cage.
The first cross section snaps to the center of the edge and reuses its
two vertices. Width changes resize the rest of the strip. The joined
strip is previewed before Apply and committed in one Undo step. With
**Mirror across X** enabled, start on a border with a matching reflected
edge so both sides can attach together. Start away from the cage to draw
a separate strip, or use **Strokes** to bridge multiple boundaries.

Verify width and segment changes before Apply, cancellation, and both
directions of Undo. For a joined strip, check that the first edge stays
in place during width and segment changes, that its two vertex indices
are reused, and that Undo restores the open border. Check that the
preview follows a curved surface and that a stroke across empty space
leaves the scene unchanged. [Issue #690](https://github.com/crisprintsstuff/OxyBrush/issues/690)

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

## Mirrored strokes and strips

Enable **Mirror across X** in Retopology and draw on one side of the source.
**Draw strip** previews both rows. **Strokes** shows both draft boundaries
and extends both sides of the patch as you draw. The opposite side reflects
the drawn side across the source piece’s X symmetry plane. Points close
to the plane snap to it and both sides use the same vertices there.

Keep the strip rails or successive boundaries on the same side of the
plane. For a stroke that crosses the plane, turn mirroring off and draw
across the surface. Changing the mirror setting clears the pending path
preview. Each Apply or bridge commits both sides together in one Undo step.
## Mirrored contours (Beta)

For a centered neck or tail, enable **Mirror across X** and draw each
**Contour** cut over the side of the source you want to follow. The midpoint
of the drag picks the side. The cut samples the arc between two crossings
of the piece’s X symmetry plane and reflects it to form a closed ring.
Both halves share each seam vertex. **Points** counts the full ring and
rounds up to an even number for a mirrored cut.

Draw another cut on the same limb to connect both halves in one Undo step.
Ring alignment keeps the two seam vertices and each side paired as the
cuts turn. A section entirely on one side of the plane uses the usual
closed ring. A second cut that changes between a mirrored and ordinary
ring starts a separate strip. The source section must be closed, and the
drawn side must form a single arc between the seam points.

Check successive cuts on a curved tail, including cuts from opposite
sides. Each seam edge should have two incident quads and each end ring
should be the only open border there. Verify Undo and Redo for the first
guide and each bridge. [Beta #61](https://github.com/crisprintsstuff/OxyBrush-Beta/issues/61)


## Edge slide (Beta)

Choose **Edge slide** and drag across a visible cage edge. The default
**Slide edge loop** follows the connected loop. Clear it to adjust a single
edge. Vertices follow their neighbouring edges, then project locally onto
the reference surface. The slide stops short of the next row. A drag that
would fold a face or leave the surface holds the last valid preview.

Pinned vertices stay fixed. With **Mirror across X**, reflected partners
move together, and shared seam vertices stay on the plane. If either
partner is pinned, the pair stays fixed. Release to commit one Undo step,
or press Esc to restore the cage before the drag.

Verify both directions on an interior edge, a mirrored contour loop on
a curved source, fixed pins, and Undo, Redo, and Esc. Connectivity stays
the same throughout the drag.
