# RFC 0074 · Text and SVG geometry

**Status** · SVG fill and stroke extrusion are in Beta. Text and the follow-up slices are proposed. [Request #154](https://github.com/crisprintsstuff/OxyBrush-Beta/issues/154)

## Workflow

**Pieces > Add > Text** opens a draft. Type, paste, or load a plain-text
file, then choose a font and adjust size, alignment, spacing, and depth. **Pieces > Add >
SVG** opens the same draft with shapes from a local SVG. Both tools show the
result in the viewport. Move, rotate, or scale it with the gizmo. **Apply**
creates a mesh piece in a single Undo step. **Cancel** discards the draft.
Saved projects carry the applied geometry and can reopen it on a machine
without the source font or SVG.

Start with a straight baseline, planar filled SVG shapes, and hard-edged
extrusion. Shape text with a local OpenType font, respecting kerning and
glyph advances. Prefer a bundled font with outline data and a license that
permits redistribution. Local font selection can reference additional font
files. Supply feedback for missing glyphs, unsupported SVG features, and
empty outlines.

## SVG extrusion in Beta

Choose **Pieces > Add > SVG…** or search for **Extrude SVG** in Find
command. The viewport draft has **Size** for the original longest side, **Depth**
for the extrusion distance, and **Offset** and **Rotation** for placement.
After applying, the piece can also use the normal gizmo. Each tab owns
its draft, and a failed load leaves the last preview available.

The importer unions filled paths and shapes, respects nonzero and even-odd
fill, and reads group transforms and viewBox. It accepts local SVG files
up to 2 MiB and caps flattened outline complexity. Convert embedded text to vector paths in the
authoring app. Raster images, clip paths,
masks, and filters require a filled vector export.

### SVG stroke controls

Stroke extrusion uses each path's SVG width, cap, join, miter limit, and
dash pattern. **Stroke width** scales the widths together from 0.1× to
4× while keeping the original drawing's mesh frame. Open paths always
use centered alignment. For closed paths, **Centered** straddles the
outline, **Inside** extends the full width into the interior, and
**Outside** extends the full width outward. Stroke-only compound paths
use even–odd nesting to identify the interior and its holes. When a
path has a fill rule, that rule defines the interior. Filled and stroked
regions form one union, so an inside stroke on an already-filled shape
is covered by that fill.

Width and alignment changes rebuild the extrusion in the background.
Apply uses the preview for the current settings. If a rebuild fails,
**Keep last preview** restores the last working settings.

## Shared geometry

Convert glyph outlines and SVG path geometry to the same set of closed
2D contours. Apply SVG transforms and the document viewBox, and flatten
curves to a tolerance in the resulting model units. Resolve contour
overlap and holes using the source fill rule before building the
boundaries. Tessellate the caps with holes intact, reuse the cap boundary
vertices on the walls, and orient the back cap and the hole walls
consistently. The output is an ordinary piece, with distinct face groups
for the front, back, and sides for editing and printing.

Read vector paths and shapes from the local document. Report linked
resources, scripts, external font references, and animation as
unsupported. Bound input and flattened path complexity and build large
previews off the UI thread.
Apply the newest preview for the current document only.

## Follow-up slices

- **Circle and curve.** Place glyph outlines along a circle or an editable
  path using arc length. Keep glyph spacing independent of path point
  density. For artwork, provide matching placement and preview controls.
- **Surface placement.** Let the user choose a point and tangent frame on a
  piece. Start with placement against the surface, then add conformed
  outlines for curved surfaces. Keep the new piece separate so the user can
  move it, merge it, or use it in a boolean.
- **Chamfer and fillet.** Expose separate front and back radii. Limit bevels
  on narrow stroke regions and around counters, and keep the hard-edge
  preview available where the requested radius would cross a boundary.

## Acceptance

- Extrude text containing A, O, and B. The counters stay open and the
  result is manifold through save, reopen, export, Undo, and Redo.
- Import paths with a concave outline, nested holes, multiple shapes,
  and transformed groups. Test both SVG fill rules with overlapping
  contours. Verify cap normals and the front, back, and side groups.
- Cancel from a populated draft and verify the piece list and history.
  Apply from the preview, undo once, and verify the original scene.
- Test a malformed SVG and a large input. Report errors without replacing
  the last good preview or locking the editor.
