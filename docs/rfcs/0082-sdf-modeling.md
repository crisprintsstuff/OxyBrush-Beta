# RFC 0082 · SDF modeling

**Status** · Desktop Beta primitives, viewport transforms, and Add/Carve Volume brushes

## Workflow

Open **Tools > SDF modeling…** to start a draft with a sphere. Add spheres
and boxes, select one in the list, then choose **Move**, **Scale**, or
**Rotate** in the Viewport row. Move uses scene axes. Scale is uniform for
spheres and follows the box's own axes for boxes. Boxes can rotate whether
they add volume or cut it away. Position, size, and box rotation can also
be typed. Each shape adds to or subtracts from the result of the shapes
above it. The viewport outlines the selected shape even when the cutter
misses the surface. Use **Frame preview** to fit the draft and selected shape
in the viewport.

Drag outside the handles to orbit. Hold Shift to snap a transform and press
Escape during a drag to restore the shape. The preview rebuilds in the
background, capped at 40 cells along the longest side during a viewport
drag. It keeps the last surface visible while rebuilding and waits for the
requested resolution before enabling Save or Bake. **Bake mesh** adds
the current surface to Pieces as a sculptable mesh in one Undo step.
Cancel discards the draft. Switching tabs keeps each tab's own draft.

## Volume brushes

Choose **Add Volume** or **Carve Volume** in the SDF modeling window and
set the radius in model units. Click for a dab or drag on the surface to
sweep the brush. Each drag uses the surface from before that stroke so
the brush keeps its depth as material is added or removed. When the path
leaves the surface, release before starting another stroke. Choose
**Shapes** to go back to the primitive controls.

**Undo stroke** and **Redo stroke** work on the editable draft, as do the
regular Undo and Redo shortcuts while a volume brush is selected. Escape
cancels the current stroke. **Save model** and **Update model** commit the
draft as one project Undo step. Brush paths stay at their recorded
positions when you transform a primitive.

## Geometry

Evaluate signed distances to the analytic spheres and boxes. Transform each
sample into a rotated box's local coordinates with a precomputed inverse
rotation. Compose the distances
in list order using the minimum for an addition and the maximum against
the negated cutter for a subtraction. Each brush stroke is a union of
capsules between sampled points, or a sphere for a dab. Apply strokes in
order after the primitive stack. Take the union of additive shapes and
strokes to size the grid. Far-away cutters have no effect on sampling
resolution.

Sample the field near its zero surface into the existing sparse VDB grid.
Use the distance at each leaf's center to skip leaves outside the sampled
band. The sphere, box, and capsule distances and their min/max combinations
have a slope of at most one, so the distance plus the leaf radius bounds
every sample in the leaf. Restrict capsule evaluation to leaves intersecting
each capsule's band. Use the existing dual contourer to extract the result.

The prototype supports up to 16 shapes, 64 brush strokes, 256 points per
stroke, 4,096 points per model, and 32–128 cells along the longest
additive dimension. A composition with no extractable surface stays
empty in the preview. Very small features need enough cells across them
to survive extraction.

## Editable pieces and project data

**Save model** adds an editable piece. Select that piece and open
**Tools > SDF modeling…** again to change its primitive stack. **Update
model** replaces the generated mesh and stack in a single undo step.
**Pieces > Add > SDF model…** starts a new stack from any selection.
**Bake mesh** creates a separate sculptable piece. The draft is a preview
until the user saves, updates, or bakes it.

The project stores the generated mesh in `PIEC` and the ordered primitive
stack, brush strokes and resolution in a bounded, optional `SDFM` section.
Version 1 boxes open at zero rotation. Version 2 stores the box angles.
Version 3 includes ordered brush paths and their operations and radii.
Older readers can display the saved mesh of stacks using newer recipes.
If the recipe is invalid, keep the mesh.
Record a geometry fingerprint with the recipe and refresh it if the file
loader renumbers the same surface. If the piece carries edited geometry
or data tied to its topology, open its recipe as a copy so replacing the
surface cannot discard that work.

Volume smoothing and blendable brush transitions are later milestones. The
[Voxelize Piece add-on](0081-voxelize-piece-addon.md) converts an existing
mesh to a block-shaped copy through its own workflow.
