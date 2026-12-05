# RFC 0073 · Limit cuts to the drawn segment

Plane Clip, Line Split, and Cut Away extend Line and Curve cutters past
their drawn endpoints by default. **Limit to Segment** in the cutter shape
picker adds an end boundary at each endpoint. The boundaries run
perpendicular to the direction between the endpoints. The preview shows
the end guides and Alt chooses the other side within the same limits.

Plane Clip projects selected vertices onto the drawn path. It respects
mask, visibility, and mirrored cuts. Line Split inserts the bounded outline
and marks the selected faces as a group. Cut Away inserts the same outline
before removing the selected faces. It caps the cut on closed surfaces.

The option starts off. Closed cutter shapes retain their usual behavior.
A path with coincident endpoints has no segment direction. Use a closed
shape for that cut.

## Acceptance

- Use a short Line on a sphere with the option off and on. With it on, both
  ends stay within the guides. Try Alt to choose the other side.
- Draw a bent Curve using each cutter. Verify the bend and the endpoints
  on coarse geometry. Undo and redo. Check a masked or hidden area and a
  mirrored cut.
