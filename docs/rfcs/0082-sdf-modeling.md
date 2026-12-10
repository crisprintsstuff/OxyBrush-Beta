# RFC 0082 · SDF modeling

**Status** · Desktop Beta modeling and editable project pieces

## Workflow

Open **Tools > SDF modeling…** to start a draft with a sphere. Add spheres
and axis-aligned boxes, select one in the list, and drag the XYZ position
and size values. Each shape adds to or subtracts from the result of the
shapes above it. The viewport outlines the selected shape's bounds. Use
**Frame preview** to fit the draft and selected shape in the viewport.

The preview rebuilds in the background as the shapes or resolution change.
It keeps the last surface visible during the rebuild. **Bake mesh** adds
the current surface to Pieces as a sculptable mesh in one Undo step.
Cancel discards the draft. Switching tabs keeps each tab's own draft.

## Geometry

Evaluate signed distances to the analytic spheres and boxes. Compose them
in list order using the minimum for an addition and the maximum against
the negated cutter for a subtraction. Use the union of additive bounds
to size the grid. Far-away cutters have no effect on sampling resolution.

Sample the field near its zero surface into the existing sparse VDB grid.
Use the distance at each leaf's center to skip leaves outside the sampled
band. The sphere and box distances and their min/max combinations have
a slope of at most one, so the distance plus the leaf radius bounds every
sample in the leaf. Use the existing dual contourer to extract the result.

The prototype supports up to 16 shapes and 32–128 cells along the longest
additive dimension. Treat a composition with no extractable surface as
an empty preview. Very small features need enough cells across them to
survive extraction.

## Editable pieces and project data

**Save model** adds an editable piece. Select that piece and open
**Tools > SDF modeling…** again to change its primitive stack. **Update
model** replaces the generated mesh and stack in a single undo step.
**Pieces > Add > SDF model…** starts a new stack from any selection.
**Bake mesh** creates a separate sculptable piece. The draft is a preview
until the user saves, updates, or bakes it.

The project stores the generated mesh in `PIEC` and the ordered primitive
stack and resolution in a bounded, optional `SDFM` section. Older readers
can display the saved mesh. If the recipe is invalid, keep the mesh.
Record a geometry fingerprint with the recipe and refresh it if the file
loader renumbers the same surface. If the piece carries edited geometry
or data tied to its topology, open its recipe as a copy so replacing the
surface cannot discard that work.

Direct viewport manipulation and volume brushes are later milestones. The
[Voxelize Piece add-on](0081-voxelize-piece-addon.md) converts an existing
mesh to a block-shaped copy through its own workflow.
