# RFC 0074 · Text and SVG geometry

**Status** · Text, SVG fill and stroke extrusion, path layout, surface placement, and edge finishes are available for Beta testing. [Request #154](https://github.com/crisprintsstuff/OxyBrush-Beta/issues/154)

## Workflow

**Pieces > Add > Text** opens a draft. Type, paste, or load a plain-text
file, then choose a font and adjust size, alignment, spacing, and depth. **Pieces > Add >
SVG** opens the same draft with shapes from a local SVG. Both tools show the
result in the viewport. Move, rotate, or scale it with the gizmo. **Apply**
creates a mesh piece in a single Undo step. **Cancel** discards the draft.
Saved projects carry the applied geometry and can reopen it on a machine
without the source font or SVG.

Start with a straight baseline and hard edges. Choose **Fill** for solid
letters or **Outline** to extrude a band with a width in ems. The band can
be inside, centered on, or outside the glyph boundary. Text uses bundled Inter
Regular or SemiBold, or a local TTF/OTF chosen in the font picker.
It shapes each line with OpenType kerning and glyph advances. Extra
spacing applies between shaped clusters. Text input is limited to 4 KiB
of UTF-8, local fonts to 32 MiB, and outlines share the SVG geometry budget.
A missing glyph, unsupported outline, or empty result keeps the last
valid preview.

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

## Placement and edge finishes

- **Circle and curve.** Choose an arc sweep, or edit the two handles of
  a cubic baseline. Text follows the tangent at each shaped cluster.
  SVG bends across the path with additional surface samples.
- **Surface placement.** **Pick tangent** aligns the back of the extrusion
  at the clicked spot. **Pick conformed** projects the outline and caps
  onto the visible side of one mesh (up to 1 million triangles). Shrink
  the draft or use tangent placement if the outline extends beyond the
  surface. Conformed placement uses the numeric controls for alignment.
- **Chamfer and fillet.** Set independent front and back radii in model units.
  The two radii together must fit within the depth. A radius that would
  cross a narrow feature is rejected, and zero restores a hard edge.
  Finished front and back edges get their own face groups.
- **Transform gizmo.** Enable the gizmo in either draft to move, rotate,
  or scale free or tangent-aligned geometry directly in the viewport.
  Reset gizmo transform clears those adjustments. Per-tab drafts remain
  independent, and Apply keeps the exact current preview.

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
