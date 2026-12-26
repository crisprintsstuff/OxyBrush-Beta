# RFC 0082 · SDF modeling

**Status** · Desktop Beta ray-marched primitive preview, editable primitive stacks, closed mesh conversion, height-controlled buildup, depth-controlled carving, editable volume curves, Grab Volume, volume masks, chisel profiles, and adaptive preview meshing

## Workflow

Open **Tools > SDF modeling…** to start a draft with a sphere. Use
**Add shape** to add a sphere, box, cylinder, capsule, or rounded box.
Select an entry to edit its dimensions, operation, and transform. Cylinders
and capsules extend along local Y. A capsule's **Straight length** measures
the section between its rounded ends. **Corner radius** rounds a box inside
its outer dimensions.

The stack evaluates from top to bottom. **Add** joins a shape to the result
above it, **Subtract** cuts away its volume, and **Intersect** keeps the
volume they share. **Blend** sets the width of the join in model units.
Zero gives a sharp Boolean. **Move earlier** and **Move later** reorder
rows. Clear **Enabled** to omit a shape from preview and bake while keeping
the row editable. The selected shape keeps its outline and gizmo, including
when the current result is empty. Use **Frame preview** to fit both. An
empty stack result can be saved as an editable piece. Baking requires a
surface at the chosen resolution.

Use **Move**, **Scale**, or **Rotate** in the Viewport row. Move uses scene
axes. Scale follows a shape's local axes. Spheres scale uniformly and round
shapes retain their circular cross sections. Rotation is available for
boxes, cylinders, capsules, and rounded boxes. Position, dimensions, and
rotation can also be entered numerically.

Drag outside the handles to orbit. Hold Shift to snap a transform and press
Escape during a drag to restore the shape. The preview rebuilds in the
background, capped at 40 cells along the longest side during a viewport
drag. It keeps the last surface visible while rebuilding and waits for the
requested resolution before enabling Save or Bake. **Bake mesh** adds
the current surface to Pieces as a sculptable mesh in one Undo step.
Cancel discards the draft. Switching tabs keeps each tab's own draft.

## Editable groups

Select a shape or group and use **Group through** to combine it with one
or more following siblings. The menu offers complete subtrees up to three
levels deep. The first row supplies the
new group’s operation and blend, then seeds its inner field. Select the
group row to move,
rotate, or uniformly scale its shapes together. Use the indented rows to
edit the individual shapes and their inner Boolean order. Adding a shape
while a group or its member is selected appends it to that group.

Each group evaluates its members as a separate field. It then contributes
one Add, Subtract, or Intersect to the main stack at its row, with its own
Blend in model units. Group scale also scales distances and blends inside
the group. The sampled preview uses exact field samples for grouped
recipes, including when adaptive contour detail is enabled. Save and
reopen the recipe to keep group
membership, poses, and Boolean settings editable.

## Convert a mesh to SDF

Select a closed, consistently wound mesh and choose **Tools > Convert mesh
to SDF…**. The draft uses the active mesh level as its base volume. Use
the existing volume brushes, masks, and Boolean shapes on the preview.
**Save model** creates an editable copy and hides the original in the same
Undo step. **Cancel** restores the original view.

The first pass budgets up to 250,000 vertices and triangles each and
bounds rasterization work at the chosen resolution. Open, non-manifold,
and degenerate surfaces need repair before conversion. The volume stores
geometry in model space. Paint, UVs, and rigging stay on the original
piece. Fine features depend on the sampling resolution. Height and depth
constraints are approximate beyond the converted field's sampled band.

The optional SDF recipe embeds the source positions and triangles so the
model can rebuild on another machine or after deleting the original piece.
On a background worker, rasterize the source onto the draft lattice with
the existing mesh-to-level-set converter. Preserve signed interior samples
and replay the primitive and brush edits using the sampled checkpoint.
[Kizamu, §§5.1 and 7.1](https://www.ronaldperry.org/SIG2001_Kizamu.pdf)

## Volume brushes

Choose **Add Volume**, **Carve Volume**, or **Smooth Volume** in the SDF
modeling window and set the radius in model units. **Blend** controls how
softly added or carved volume joins the current shape. Zero gives a sharp
join. **Strength** controls how much Smooth Volume relaxes the field within
the brush radius. Click for a dab or drag on the surface to sweep the brush. Each drag uses the surface from before that stroke so
the brush keeps its depth as material is added or removed. When the path
leaves the surface, release before starting another stroke. Choose
**Shapes** to go back to the primitive controls.

**Undo stroke** and **Redo stroke** work on the editable draft, as do the
regular Undo and Redo shortcuts while a volume brush is selected. Escape
cancels the current stroke. **Save model** and **Update model** commit the
draft as one project Undo step. Brush paths stay at their recorded
positions when you transform a primitive.

Enable **Limit depth** under **Carve Volume** to set a groove depth in
model units, up to the cutter radius. This mode uses a hard round cutter.
The viewport ring shows its footprint on the local surface. Increase
**Cells along longest side** for shallow grooves near the grid spacing.

For each hit on the pre-stroke surface, offset the cutter center outward
along the interpolated normal by radius minus depth. Clamp the subtract
result to the previous field plus depth, which limits extra penetration
where adjacent capsules overlap. The field is sampled, and Boolean joins
and tight curvature can affect the measured depth. The dense working grid
retains the signed values needed for this cap after Smooth Volume.
[Kizamu, §§4.1, 4.4, 5.4](https://www.ronaldperry.org/SIG2001_Kizamu.pdf)

Enable **Limit height** under **Add Volume** to raise a round ridge up to
the chosen height in model units. Height ranges from zero to the brush
radius. Draw freehand or use **Draw curve**. The pointer ring estimates
the footprint on the starting surface. The limit applies to each stroke,
so a later stroke can build on an earlier ridge.

Place the sweep centers inward from the starting surface by radius minus
height. Take the union of the sweep and the pre-stroke field, then clamp
the resulting distance to the pre-stroke distance minus height. This
caps overlapping segments with the same offset field. The volume mask
weights the capped edit. The grid limits the accuracy of shallow ridges
and tight curves. A sweep that reaches across a thin wall can raise its
other side too.
[Kizamu, §§4.1 and 4.4](https://www.ronaldperry.org/SIG2001_Kizamu.pdf)

## Editable curves

Enable **Draw curve** under **Add Volume** or **Carve Volume**. Draw the
path, then drag the control points to shape the preview. **Apply curve**
records one stroke. **Cancel curve**, Escape, or Undo dismisses the
preview. Set the cutter radius, blend, or carve depth before drawing.
The settled preview uses the chosen grid resolution.

Fit a Catmull–Rom spline to the drawn path. Reproject its samples from
the drawing view onto the starting surface, so a path follows the model
as you move its control points. A path that crosses a gap or exceeds
the stroke point limit stays unapplied. The applied stroke stores its
sampled sweep in the existing project recipe.
[Kizamu, §4.2](https://www.ronaldperry.org/SIG2001_Kizamu.pdf)

## Grab Volume

Start on the surface and drag in the view plane to move a soft region.
**Radius** controls its footprint. The grab stays anchored at the first
hit, so dragging past the silhouette continues moving the same region.
Each drag can move up to half the radius. Release to record one stroke,
or press Escape to return to the starting shape. Volume masks pin
protected samples and feather the move across the mask edge.

This adapts Kizamu's local control-point editing to the sampled field.
For each destination sample, read the pre-stroke field at the position
offset back along the drag. The offset falls to zero at the edge of the
brush and at fully masked samples. Read across neighboring tiles with
trilinear interpolation. Keep the sampling bounds fixed for each drag,
refresh the affected tiles, and reuse the surrounding contour when its
samples match. The model stores the starting point, target and radius
for replay. [Kizamu, §4.5](https://www.ronaldperry.org/SIG2001_Kizamu.pdf)

## Chisel profiles

In **Carve Volume**, choose **Flat** for a flat-bottomed groove or
**V groove** for a sloped cut that gets deeper toward its center. Set
**Half width** and **Depth** in model units, then draw freehand or
enable **Draw curve**. The profile follows the surface captured at
the start of the stroke. Moving a curve handle recalculates the
surface normals along the reshaped path. Volume masks apply to both
profiles.

For each path segment, project onto its centerline and interpolate the
two stored surface normals. Resolve the sample's offset into height
and lateral distance from that normal. The lateral distance defines
the mouth and rounds the ends of a segment. Flat uses a constant-depth
floor. V groove tapers the depth with the lateral distance. Take the
union of segment fields and cap the carved result against the field at
the start of the stroke plus the requested depth. Sample intersecting
tiles before filtering to the surface band because the changing normal
can steepen the field. The grid limits how sharply thin grooves and
tight turns can be resolved.
[Kizamu, §§4.2 and 4.4](https://www.ronaldperry.org/SIG2001_Kizamu.pdf)

## Volume masks

Choose **Volume Mask** and click or drag on the preview to paint
protection. The dark area shows which part of the volume is protected.
Use **Erase** to remove protection with the same brush or **Clear mask**
to remove it everywhere. Mask edits share the draft's stroke limits
and Undo and Redo history.

Add, Carve, Smooth, and Grab Volume respect the mask, including height-limited
buildup, depth-limited carves, and editable curves. Paint sweeps define regions in model space,
so nearby surfaces within the radius can share protection. A sweep
fully protects its inner three quarters and tapers to zero at the edge.
At each field sample, weight the next edit between the previous and
edited distances. Smooth Volume scales its averaging strength by the
unprotected fraction. Erase and Clear affect later strokes and previously
applied strokes keep the protection they had when applied.

Mask edits leave the field and sampling bounds intact. In tiles where
the feather can change the field's slope, sample the entire tile before
narrow-band filtering. Paint and erase paths replay with the model after
saving. Save and Bake leave the surface free of ordinary sculpt mask
weights.
[Kizamu, §§4.4, 5.1–5.3](https://www.ronaldperry.org/SIG2001_Kizamu.pdf)

## Geometry

Evaluate signed distances to the analytic spheres and boxes. Transform each
sample into a rotated box's local coordinates with a precomputed inverse
rotation. Compose the distances
in list order using the minimum for an addition and the maximum against
the negated cutter for a subtraction. Round brush strokes union capsules between sampled points. Chisels union
oriented groove segments. Apply strokes in
order after the primitive stack. For Add and Carve, use a quadratic smooth
minimum or maximum with a blend width equal to the radius times Blend.
Include the additive blend width when sizing the grid. Far-away cutters have no effect on sampling
resolution.

Sample the field near its zero surface into the existing sparse VDB grid.
Use the distance at each leaf's center to skip leaves outside the sampled
band. The sphere, box, and capsule distances and their min/max combinations
have a slope of at most one, so the distance plus the leaf radius bounds
every sample in the leaf. Restrict capsule evaluation to leaves intersecting
each capsule's band. Smooth strokes use a signed working grid. At each
sample inside the sweep, blend the field toward the mean of six nearby
samples from before that stroke. The strength tapers smoothly to zero at
the brush edge. Replay later Add and Carve strokes against that updated
field, then extract its surface band with the existing dual contourer.

## Preview checkpoints

Keep the field after completed strokes as a checkpoint. Analytic Add and
Carve commits resample affected leaves from the ordered recipe. A carve can
expose an interior surface that had no samples in the checkpoint's narrow
band, and a refill can remove that surface. Once the draft uses Smooth
or Grab Volume, the checkpoint keeps a signed field with sampled and saturated
tiles. A live brush stroke computes replacement tiles for contouring and
leaves the checkpoint intact until the stroke is complete. Smooth reads
neighbors from the previous field so the filter crosses tile boundaries.

Keep separate checkpoints for interactive and final resolution when they
differ. Rebuild when the primitive stack or sampling lattice changes, or when
the cached strokes are no longer a prefix of the current history. Checkpoints
are temporary and stay out of the project file.

This adapts Kizamu’s intermediate field checkpoints and tiled editing to
the existing VDB leaves. [Kizamu, §4.3 and §5.3](https://www.ronaldperry.org/SIG2001_Kizamu.pdf)

## Adaptive signed-field tiles

The signed working field keeps fine samples where distances vary within
the working band. When an analytic tile's center distance and a
conservative bound prove every sample will clamp to the same value, store
the tile at one resolution for its entire extent. Positive saturated
tiles use the field's implicit exterior value. Negative saturated tiles
record their interior sign and take the corresponding negative value.
Tiles near mask feathers or rotating chisel frames evaluate the full
grid because their distance can change faster within a tile.

A later stroke materializes the affected tiles from either representation
and reads the original signed samples across their boundaries. A tile
that becomes saturated again returns to compact storage. Both paths
supply the same distances to the brushes. The contourer reads the
explicit surface band, and the existing adaptive mesh setting controls
the output tessellation. Working tiles are temporary and reconstructed
from the recipe.

With **Adaptive detail** enabled at 64 cells or more, the signed
checkpoint can also store varying distances on a half-resolution grid
inside a tile. A coarse tile needs a single sphere or planar box face to
dominate the field throughout its bounds. Variation bounds keep Boolean
joins and nonplanar box corners at fine resolution. An unedited sphere tile
uses coarse samples only when its curvature bounds the interpolation error
to 0.08 fine cells. Contour reconstruction interpolates the interior and
evaluates the tile boundary exactly on the shared fine lattice. Brushes
read analytic tiles from their original sources at fine resolution.

An edited tile can use the same coarse grid with exact boundary samples
stored alongside it. Compare the reconstructed interior with the full
edited field and keep it only if every sample stays within 0.08 fine
cells and retains its sign and narrow-band membership. Keep fine samples
around volume masks where protection affects the stroke. A later edit
promotes a coarse edited tile from its reconstructed values. Store that
tile at fine resolution for the rest of the checkpoint's lifetime to
avoid accumulating error from repeated compression.
[Kizamu, §§5.1 and 5.3](https://www.ronaldperry.org/SIG2001_Kizamu.pdf)

## Incremental preview meshing

During a live stroke, cache contour cells and their triangles by VDB
tile. Compare the old and new stroke footprints with the committed band
to identify changed samples, including samples restored when a stroke
moves. Refresh the neighboring cells and face owners that read those
samples. Store triangle references to the owning cells' tiles so
vertices are shared across tile boundaries. A new lattice starts a
fresh cache.

On release, reconcile the live tiles with the committed field and
reuse contour cells and faces whose samples match. On cancel, restore
the contour around the former stroke footprint. A full-resolution
cache also reuses unaffected tiles across commits when a stroke was
previewed at lower resolution. Cold builds use the full contourer
when there is no live stroke. Assemble the result into one mesh for
topology cleanup and viewport upload. [Voxel Sculpt](0085-voxel-sculpt.md)
updates its viewport pages directly during a drag. This adapts Kizamu’s local
triangle regeneration to the existing dual contourer.
[Kizamu, §6.2](https://www.ronaldperry.org/SIG2001_Kizamu.pdf)

The prototype supports up to 64 expanded primitive slots, 64 brush strokes, 256 points per
stroke, 4,096 points per model, and 32–128 cells along the longest
additive dimension. A composition with no extractable surface stays
empty in the preview. Very small features need enough cells across them
to survive extraction.

## Adaptive mesh detail

Enable **Adaptive detail** in **SDF modeling** to choose a mesh with two
levels of detail. **Cells along longest side** controls the fine grid.
The settled mesh keeps fine triangles near volume strokes and in areas
with sharp turns or tightly connected features. Smooth areas can use
larger triangles. While a pointer gesture is active the interactive
preview uses the regular contour.

Sample the signed field on the existing lattice. Protect the tiles under
the brush paths and a halo around their footprints. Outside those tiles,
consider dual vertices within each 2×2×2 block for coarsening. An
interior edge contracts only when the link condition preserves topology
and the neighboring faces stay consistently oriented. The surviving
triangles connect coarse and fine vertices from the same contour, so
the two resolutions share their boundaries. The field checkpoint works
with either mesh setting.

Mesh detail uses the signed field's fine lattice near the surface.
The grid resolution limits the smallest features the tool can represent.
[Kizamu, §§5.1–5.3 and 6](https://www.ronaldperry.org/SIG2001_Kizamu.pdf)

## Editable pieces and project data

**Save model** adds an editable piece. Select that piece and open
**Tools > SDF modeling…** again to change its primitive stack. **Update
model** replaces the generated mesh and stack in a single undo step.
**Pieces > Add > SDF model…** starts a new stack from any selection.
**Bake mesh** creates a separate sculptable piece. **Bake + flow guides…**
bakes the same copy and opens [OxyRemesh flow guides](0044-auto-retopology.md)
on that piece. Draw guides and preview the quad flow before applying.
**Bake resolution** offers **Match preview**, **128**, **256**, **384**, and
**512** cells. Choosing a number rebuilds the original shapes, source
mesh, and brush strokes on a fresh grid in the background. The interactive
preview and editable model use their existing 32–128 cell setting. The
bake still uses the mesh conversion and voxel growth budgets.
The viewport hides a coincident saved source during guide review.
Save or update the model before baking if you want to keep the current
recipe editable. Baking and applying the quad preview are separate Undo
steps. Cancel from flow guides to keep the triangle bake.

For a baked contour near the requested face density, OxyRemesh attempts
the field fit on its triangles first. If the contour and resampled field
fits fail, a closed bake that can be sampled from its center can use the
guides to orient six charts with joined grid edges. Guided face pairing
and voxel recovery are also available.
The live SDF preview uses the cached dual contourer. For blended joins on
converted meshes, the evaluator uses indexed surface distances wherever the
initial signed raster saturates within the wider blend band.

The project stores the generated mesh in `PIEC` and the ordered primitive
stack, brush strokes and resolution in a bounded, optional `SDFM` section.
Version 1 boxes open at zero rotation. Version 2 stores the box angles.
Version 3 includes ordered brush paths with sharp Add and Carve joins.
Version 4 adds Smooth Volume and saves each stroke's blend or strength.
Version 5 adds a depth-controlled carve operation. Its stroke amount is
the depth divided by the radius, and its path stores the offset cutter centers.
Version 6 adds Paint Mask, Erase Mask, and an empty-path Clear Mask record.
Version 7 adds chisel operations and stores a surface normal for each
point of a chisel stroke. Version 8 saves the Adaptive detail setting,
including on stacks without strokes. Versions 1–7 open with Adaptive
detail off and retain their existing shapes and joins. Version 9 adds
height-limited Add Volume. Its stroke amount is the height divided by
the radius and its path stores the inward-offset sweep centers. Version
10 adds Grab Volume. Its two points hold the original hit and displaced
target. Normal fields are empty and the amount is zero. Version 11
embeds mesh sources after the detail flag. Two unsigned 32-bit counts
precede the source positions (three f32 values each) and triangle
indices (three u32 values each). Version 12 adds an explicit mesh-source flag and supports Add Clay strokes.
Version 13 adds cylinders, capsules, rounded boxes, and Intersect. Each
primitive record extends the rotated record with a corner radius and a blend
width as two f32 values, followed by an enabled byte. The size slots hold
radius and height for a cylinder, radius and straight length for a capsule,
or the outer dimensions for a rounded box. Earlier recipes load with shapes
enabled and primitive blend at zero. Saving a stack that uses only earlier
features retains its compatible recipe version. Older readers can
display the saved mesh of stacks using newer recipes.
If the recipe is invalid, keep the mesh.
Record a geometry fingerprint with the recipe and refresh it if the file
loader renumbers the same surface. If the piece carries edited geometry
or data tied to its topology, open its recipe as a copy so replacing the
surface cannot discard that work.

The [Voxelize Piece add-on](0081-voxelize-piece-addon.md) converts an existing
mesh to a block-shaped copy through its own workflow.

Version 14 appends ordered group records after the optional source mesh.
Each record identifies a non-overlapping span of shapes and stores the
pivot, position, rotation, uniform scale, operation, blend, and enabled
state. Ungrouped recipes keep their earlier version. Older readers can
still display the generated surface of a grouped recipe.

## Direct viewport rendering

[Stable issue #697](https://github.com/crisprintsstuff/OxyBrush/issues/697)
asks for real-time ray marching. In **SDF modeling**, enable
**Ray-marched preview** while editing a primitive-only stack. It evaluates
all five shapes and their ordered Boolean blends directly on the GPU.
Gizmo drags update immediately, and the background contour job resumes
when the drag ends. **Save model**, **Update model**, and the bake actions
use the generated mesh at the chosen resolution.

Project the stack bounds into the pane and restrict each ray to the
intersection with those bounds. March a bounded number of steps using the
analytic field and estimate the surface normal at the hit. Write window
depth, view-space normals, and linear depth into the same targets as mesh
pieces. This preserves occlusion with polygon pieces and supplies the
ambient occlusion and cavity passes in orthographic and perspective views.

While the camera or stack changes, sample the field at half the pane's
width and height. Reconstruct continuous surfaces from neighboring
samples. Trace fresh rays at silhouettes and depth or normal breaks.
Write each result at full viewport resolution and depth-test it against
polygon pieces. The full-resolution trace returns 120 ms after motion
stops and is used for screenshots. The smallest details can read less
clearly during motion. This quality change only affects the viewport.

For larger stacks, compare each eligible Add or Subtract operand against
the current field before evaluating its exact distance. Use the largest
axis distance to its enclosing box as a lower bound, with the box grown
by the full blend width and a floating-point margin. An Add can be skipped
if this bound exceeds the accumulated distance. A Subtract can be
skipped if it exceeds the *negated* accumulated distance. In both cases
the smooth minimum has already reached its constant branch and the
accumulator would receive the same value. Intersections and inexpensive
spheres always use their exact distances. Enable the bounds check when
there are at least four eligible operands after the first Add. Keep the
operation order for ray steps, normals, and the interior check.

The checkbox is opt-in for each draft. Switching to volume brushes uses
the mesh. Converted meshes, recipes with volume strokes, flat shading,
wireframe, backface culling, and glass previews also use the mesh path.
Direct rendering of sparse edited tiles remains a separate pass. Compare
frame times and memory on supported hardware before enabling the feature by
default. Check thin cuts, views that enter a solid, and both sides of an
occluding polygon piece when comparing the two previews.

A 512×512 software Vulkan probe with four enabled shapes measured 53 ms
for ray marching and 41 ms for contour-and-draw at 40 cells, including
readback in both cases. About 14 ms of the mesh path went to CPU
contouring. These are medians of nine warmed cutter moves on llvmpipe.
The settled trace uses the existing viewport targets. The interactive
pass adds one half-size normal and depth texture while the preview is open.

On the same software Vulkan adapter, alternating between full and adaptive
traces over 19 warmed frames per mode gave these median frame times,
including GPU completion and readback.

| Viewport | Cutter drag, full → adaptive | Orbit, full → adaptive |
|---|---:|---:|
| 512 × 512 | 54 → 35 ms | 54 → 36 ms |
| 1024 × 1024 | 206 → 122 ms | 217 → 128 ms |

Shape skipping gave the following median frame times on llvmpipe at
512 × 512 with 15 enabled shapes. Each median covers 15 warmed orbit
frames and includes rendering and readback.

| Stack | Settled, full evaluation → skipping | Adaptive, full evaluation → skipping |
|---|---:|---:|
| Dispersed | 260 → 206 ms | 137 → 119 ms |
| Overlapping | 226 → 177 ms | 127 → 111 ms |

## Chamfer blends for OxyShape

A chamfered Boolean uses the minimum of both signed distances and their
mean minus half the blend width. The mean retains the usual safe
ray-marching step. Apply the same sign changes as a smooth blend for
Subtract and Intersect. Zero width gives the hard Boolean. A chamfered
Add can extend the surface by half the width, so both preview and bake
bounds account for that growth.

Each operand and group stores its blend profile. The default is Smooth.
SDFM version 17 stores chamfer mode in the operation byte and retains
the existing width and operation.

## Operand colors for OxyShape

OxyShape supplies optional shape and group swatches in sRGB. The preview
and the bake use the same linear RGB interpolation. The distance winner
supplies the color at hard Boolean joins, and the smooth or chamfered
join supplies the mixing weight. A group can override its children's colors.

Color-only operands use their signed distances to paint the preceding surface.
A positive falloff sets the width of a smooth transition across the mask
boundary. Color-only operands are ignored by the geometry bounds, tracing,
and contour bake, but respect transforms, mirrors, and stack order in color
evaluation. Baking samples the color recipe at each vertex of the existing
contour and the GLB writer encodes the result in COLOR_0.

## Continuous spline sweeps for OxyShape

An open spline interpolates two to eight local control points with a uniform
sweep radius. Preparation flattens the cubic segments into a connected
centerline with up to 128 samples, subdividing the largest remaining
flatness error first against a tolerance relative to the radius. The distance
to the closest segment produces a continuous round tube with rounded caps.
The cubic control hull plus the radius bounds the entire shape.

The CPU mesher and GPU preview use the same prepared centerline, including
group transforms, mirrors, and Boolean blends. An SDFM version 18 spline
record appends the point count and local XYZ coordinates to the primitive
record. Projects without splines keep their existing SDFM versions.

### Per-control spline radii

An explicit profile stores one positive local radius per control. Set it
with `SplinePoints::with_radii`, read effective values with `radius_at`,
and change one value with `set_radius`. The first edit starts the other
controls at the shape's uniform radius. Insert and remove operations keep
points and radii paired. To insert on an existing span, use
`interpolate(segment, t, uniform_radius)` and pass its returned
`SplineControl` to `insert_with_radius(segment + 1, control, uniform_radius)`.
The inserted control uses the current interpolated values. The adjacent
cubic segments are then fitted using the updated control list.

The centerline keeps its existing interpolating cubic. Radius interpolates
monotonically between the adjacent values with cubic smoothstep
`t²(3 - 2t)`, with zero radius slope at each control. Sampling considers
both centerline and radius error and keeps every control in the sweep.
Each sampled edge sweeps a ball with linearly varying radius. CPU and GPU
both evaluate its continuous envelope. Coincident centers and edges whose
radius changes at least as fast as their length use the larger ball.
Equal radii reuse the uniform sweep. Bounds use the cubic centerline hull
and the largest active radius. Group scaling scales the centerline and
radii together. Local XYZ scaling and mirrors follow the same rules as
uniform sweeps.

Explicit profiles use SDFM version 24 and primitive kind 10. A record has
the same layout as a uniform spline, followed by one `f32` radius per
control in the same order as the XYZ points. Uniform spline kind 9 and
all Boolean operation codes keep their existing layout. Recipes without
profiles keep their earliest compatible SDFM version.

## Primitive edge profiles for OxyShape

Boxes and straight cylinders offer fillets and chamfers within their outer
dimensions. The rounded box retains its existing distance field. A filleted
cylinder rounds the two corners of its radial-height section. Chamfers use
a single setback on each adjoining face and exact distances to the resulting
planes, edges, and vertices. For a box, the chamfer also clips the corners
where three edges meet.

Chamfered boxes and profiled cylinders use SDFM version 16 in OxyBrush
projects. The existing primitive records retain their original encoding.

## Cylinder taper for OxyShape

A tapered cylinder has independent bottom and top radii along local Y.
Either radius may be zero to form a cone. Both radii scale together under
radial gizmo scaling, while height scales independently. The shared CPU
and GPU fields measure the distance to the side and cap segments in the
radial-height section. A zero cap is a point in that section.

Tapered cylinders use a new primitive type and a version 15 SDF recipe
when serialized in an OxyBrush project. Existing cylinder records retain
their original encoding.

## Operand mirrors for OxyShape

OxyShape supplies an optional world-origin mirror plane per shape or group
to the shared analytic bake and ray marcher. The reflection samples the same
operand on the opposite side of the plane, after any group transform. A
hard union combines the two distances before the operand's Boolean and
blend apply to the preceding field. Mirroring a group therefore preserves
its internal cuts, and Intersect uses the union of both halves. Mirroring
does not consume an additional stack slot.

The companion owns the mirror settings in its project recipe. OxyBrush
continues using the same analytic renderer and mesher with mirror planes
off for its existing SDF recipes.

## Beta availability

OxyBrush 6.0.0-beta.5.5 includes depth-limited carving, chisel profiles,
editable volume curves, volume masks, adaptive mesh detail, and coarse
field samples for eligible smooth regions created by earlier strokes.
Settled previews reuse unaffected field and contour tiles.

[Kizamu, §§4.2, 4.4, 5.1–5.3, 7.2](https://www.ronaldperry.org/SIG2001_Kizamu.pdf)

[Quadratic smooth minimum](https://iquilezles.org/articles/smin/)

## Analytic Emboss and Engrave for OxyShape

An editable primitive or group can use `Operation::Emboss { height }` or
`Operation::Engrave { depth }` from `oxy_mesh::sdf`. Both values are finite
model-unit distances from zero through `MAX_SIZE`. A zero distance preserves
the preceding field and its color in geometry mode.

The analytic operand clips the relief as a three-dimensional footprint.
Place it across the intended surface and extend it past the desired cap.
Given preceding field `f` and operand distance `d`, Emboss takes
`max(blend_min(f, d), f - height)`. Engrave takes
`min(-blend_min(-f, d), f + depth)`. The existing smooth or chamfer blend
shapes the joins while the cap limits each operation. Relief applies in
stack order and uses the prior field, including any preceding relief.
A group combines and mirrors its footprint before applying its outer
operation once. A group's uniform scale scales its children's relief
distances. The outer operation retains its model-unit height or depth.

The same `Stack` goes to `oxy_vdb::model::bake_stack`,
`bake_mirrored_stack`, or `bake_colored_stack` and to
`oxy_render::SdfPreview`. A colored relief operand uses the existing
join colors on its modified surface. Color-only operands still preserve
the geometry field. Mesh-based bakes extend signed source sampling when
relief reaches beyond the usual narrow band.

Recipes with either operation require at least `SDFM` v19. Each primitive and
group record stores a little-endian f32 relief distance alongside its
operation code, with zero for the existing Boolean operations. Older
recipes retain their previous encoding. A reader without version 19
support can still open the baked `PIEC` geometry. The editable recipe
requires support for its stored SDFM version.

### Independent relief edges

In **Tools > SDF modeling**, select a shape or group. **Emboss** uses
**Height** and a **Base** blend. Enable **Top edge** for a second width
and profile. **Engrave** uses **Depth**, **Rim** and **Floor edge**.
Each junction supports **Smooth** or **Chamfer**. Paint only continues
to use the primary width for feathering.

Keep `Operation::Emboss { height }` and `Operation::Engrave { depth }`.
The existing `blend` and `blend_profile` control the original surface
junction. The new `Primitive::relief_edge` and `Group::relief_edge` take
`Option<ReliefEdge>`. Constructors use `None`. Exhaustive Rust literals
must specify the field.

```rust
use oxy_mesh::sdf::{BlendProfile, Operation, Primitive, ReliefEdge, Shape};

let mut stamp = Primitive::new(Shape::Sphere { radius: 0.5 },
    glam::Vec3::X, Operation::Emboss { height: 0.2 });
stamp.blend = 0.04;
stamp.blend_profile = BlendProfile::Smooth;
stamp.relief_edge = Some(ReliefEdge { width: 0.08, profile: BlendProfile::Chamfer });
```

For Emboss, round the maximum of the primary join and the offset field
`f - height` using the negative blended minimum of their negatives.
For Engrave, negate the input field and result and use depth. Limit the
effective secondary width to the offset so this operation can only
remove material from the raised feature or restore it inside the recess.
The existing conservative bounds still apply. Zero displacement is inert.
A missing or zero-width edge uses the sharp cap. Keep the requested
width in the recipe even if the effective width is smaller. A group's
own scale affects its members' widths and displacements. Its own edge
uses the same parent scale as its Boolean blend and displacement.

SDFM v30 extends v29 with one tag per source primitive followed by each
source group, including disabled rows. Tag 0 means absent. Tags 1 and 2
select Smooth and Chamfer and carry one little-endian f32 width in
`0..=MAX_SIZE`. Reject unknown tags, nonfinite or out-of-range widths,
truncated data and empty v30 extensions. An explicit zero preserves the
selected profile. Recipes with all edges absent retain their previous
minimum version. The [editable test plate](../../crates/oxy-app/tests/data/relief-edges-v30.oxb)
contains a red raised feature and a blue recessed group.

## Analytic Push for OxyShape

An editable primitive or group can use `Operation::Push { clearance }`
from `oxy_mesh::sdf`. Clearance is finite and nonnegative in model units.
With preceding field `f` and operand distance `d`, Push evaluates
`-blend_min(-f, d - clearance)`. At zero clearance it behaves like
Subtract, including its blend and cut color. A standalone cutter has
no surface.

The engine evaluates transforms, combines a group's members, and mirrors
the operand before applying its outer clearance. Scaling a group scales
the clearance of each member. The group's outer clearance stays in
model units. Push expands operand bounds and leaves the enclosing
stack's surface bounds conservative. Smooth and chamfer blends use the
expanded operand, as does the existing cut-color mix. Color-only
operands retain their original paint footprint and preserve geometry.

The same `Stack` works with the analytic CPU bake APIs and
`oxy_render::SdfPreview`. Recipes with Push use `SDFM` version 20 and
operation code 9, with the existing f32 operation field storing the
clearance. Earlier recipes retain their original encoding and remain
readable. Readers without version 20 support can still open the baked
piece geometry.

## Retained-insert Push for OxyShape

Use `oxy_mesh::sdf::Operation::RetainedPush { gap }` on an editable
primitive or group. The gap is finite and nonnegative in model units.
The original `Operation::Push { clearance }` remains an empty clearance
cut and keeps its recipe code.

For positive gap, subtract the combined operand field expanded by the
gap, using the step's blend width and profile on the socket rim. Take a
hard union with the original operand so the insert keeps its own surface
and color and the blend cannot bridge the gap. The socket wall keeps the
preceding surface's color. At zero gap the result is a hard union without
a socket and there are no coincident internal surfaces.

Mirrors and local scale are applied to the operand before the offset.
A group's own gap stays in model units and its members' gaps scale with
the group. Non-uniformly scaled shapes use the same conservative
model-space field as the rest of the engine. The insert, including any
protruding part or mirrored copy, contributes its unblended bounds.

`SDFM` version 23 introduces operation code 11, with the existing chamfer
flag and amount field. The record layout otherwise matches version 22.
Recipes without the operation still use their earliest compatible
version, including version 20 with code 9 for legacy clearance cuts.

## Analytic Shell for OxyShape

Use `oxy_mesh::sdf::Operation::Shell { thickness }` on an editable
stack entry. Shell hollows the field built by the entries before it and
keeps its exterior. Within a group, it hollows the preceding members of
that group. A Shell operation on the group itself hollows the preceding
field of the outer stack. The shape and blend on the Shell entry do not
affect its wall geometry.

For preceding field `f` and positive thickness `t`, Shell evaluates
`max(f, -f - t)`. Thickness is finite and measured in model units from
zero through `MAX_SIZE`. Zero preserves the preceding field. A group's
scale applies to Shell thickness on its members. The group's outer
Shell thickness stays in model units. Later operations can cut openings
or join solids to the shell. The new inner surface inherits the
preceding field's color.

The CPU field and ray-marched preview use the same wall formula. Baking
samples the inner wall from the same field, including when the prefix
comes from a converted mesh. Very thin walls need a bake resolution
that resolves the thickness. `SDFM` version 21 stores Shell as
operation code 10 with thickness in the existing f32 distance field.
Earlier recipes retain their encoding and remain readable. Older
readers can still open the baked piece geometry.

## Local axis scaling

Use `oxy_mesh::sdf::Primitive::with_local_scale(Vec3)` or set the
`local_scale` field. The three finite factors range from 0.05 to 20
and default to `(1, 1, 1)`. Scaling acts along the primitive's axes
before its rotation, translation, and parent group transform. For a
cylinder, X and Z set the radii of its elliptical section and Y adjusts
its height. Uniform group scale still applies to all child geometry,
and local scaling leaves blend widths and operation distances in model
units. `local_half_size()` returns the scaled half-extents in shape space.

The CPU and shader evaluate the same inverse transform and preserve the
transformed shape boundary. For non-uniform curved shapes the field is
a conservative distance estimate, so a blend or offset can have a
different Euclidean thickness along different axes. The distance to
the enclosing box supplies a lower bound for preview skipping and
sampling bounds. Plain boxes and uniformly scaled shapes retain their
ordinary distance formulas.

`SDFM` version 22 adds three little-endian f32 factors to each primitive
after its enabled byte and before any spline controls. Earlier recipes
load with identity factors. Recipes using identity throughout keep their
earlier encodings, and readers that lack version 22 can still open the
baked geometry.

## Radial and mirror symmetry for OxyShape

`Primitive::with_symmetry` and `Group::with_symmetry` select one
`OperandSymmetry` per row. `Radial { axis, repetitions }` takes world X,
Y, or Z through the origin. It evaluates equally spaced rotations and
uses the nearest copy, including the original. One repetition keeps the
original by itself. The maximum is 12 repetitions per operand and 192
primitive evaluations per sample after multiplying member copies by
their group's copies. Copies share the original stack row.

`Mirror { axis, width, profile }` reflects across the world-origin plane
perpendicular to the axis. A positive width uses a smooth or chamfered
union of the original and reflected fields. The independent mirror
width stays in model units, including on transformed members. At zero
width the union is hard. Explicit symmetry takes precedence over legacy
`OperandMirrors` on the same row. Existing callers using only that API
still get a hard mirror.

Local scale and the primitive and group transforms apply before member
symmetry. Each member's copies combine before that member's Boolean.
Group symmetry then repeats the complete result of the group's internal
Booleans before the group applies its operation to the preceding stack.
Copies inherit colors and paint behavior. For mirrored groups with a
positive width the same blend weights control the field and color join.

`SDFM` version 25 adds `mode:u8 axis:u8 parameter:u8 width:f32` after
primitive scale and after group blend width. Mode 0 has all remaining
fields zero. Mode 1 uses parameter 0 for smooth or 1 for chamfer. Mode
2 stores the repetition count in the parameter and a zero width. Axis
codes 0, 1, and 2 mean X, Y, and Z. Older recipes load without explicit
symmetry and still save in their earliest compatible encodings. Boolean
and spline codes retain their existing layout.


## Editable operand colors

Set `OperandStyles::shapes` and `OperandStyles::groups` by their original
stack indices. Each `OperandStyle` stores an optional sRGB swatch and a
`paint_only` flag. Disabled rows keep their style for later use. A paint
operand supplies a color footprint. It leaves the preceding distance
field, sampling bounds, and mesh topology intact. Its blend width
feathers the footprint in linear RGB. Group transforms and symmetry
apply to the footprint just as they do to a solid operand.

Use `oxy_vdb::model::bake_stack_with_styles` to bake recipes, including
those with an embedded source mesh or volume strokes. The analytic
`set_sdf_preview_with_styles` path uses the same style indices and color
blending. A new recipe can store styles with `SdfModel::with_styles`.
Pass the mesh produced by that recipe to record the generated colors.
OxyBrush uses that record to allow updates in place while protecting
later vertex painting.

`SDFM` version 26 appends a four-byte style for each primitive, then each
group, after the version 25 records. Flag bit 0 marks a present swatch,
bit 1 marks paint only, and the remaining bits are zero. The next three
bytes hold sRGB channels, or zero when the swatch is absent. A final
byte is zero if the recipe has no baked color digest and one when a
32-byte digest follows. Versions 1–25 load with empty styles. Unstyled
recipes continue to use the earliest compatible version. Older readers
can still open the baked mesh and its vertex colors.

## Expanded stack capacity

Use `Stack::expanded_len()?` to preflight an edit. It validates the whole
stack and returns the number of expanded slots. Include disabled shapes,
Color only masks and every linear copy. An enabled group array repeats
all its member slots. For example, eight groups of eight spheres fill
all 64 slots. Each array still accepts 1–16 copies. Symmetry has its own
192-evaluation limit. A 64-slot stack with three radial copies per shape
fits exactly. Reject the whole edit if one of those shapes needs four.

`MAX_SHAPES` is now 64. Rebuild engine consumers together. Use
`OperandStyles::default()` and `OperandMirrors::default()` or size the
arrays using the shared constant. The Rust and WGSL blocks reserve 64
shape and 64 group records. The complete 14,528-byte uniform stays
within the 16 KiB minimum binding size. Spline samples stay in a texture.

SDFM v28 uses v27 records for recipes requiring 17–64 slots, even when
fewer source rows are stored. Opening those editable stacks requires a
v28 reader. Smaller stacks retain their previous versions. The
[24-slot fixture](../../crates/oxy-app/tests/data/large-stack-v28.oxb)
has six source rows. A transformed group repeats two rounded blocks and
two cylinder cuts five times. The other four rows include a color mask,
a single copy, a disabled operand and a tapered spline.

### Capacity measurements

The Linux CPU example (`cargo run --release -p oxy-vdb --example stack_capacity`)
adds cylindrical cutters to a colored plate at 48 cells. This sample used
two Rayon workers, opt-level 2 for oxy-mesh and oxy-vdb and debug dependencies.
Times are medians of five fresh styled bakes after a warm-up.

| Slots | Triangles | Styled bake | Software Vulkan draw and readback |
| ---: | ---: | ---: | ---: |
| 16 | 17,908 | 29.75 ms | 54.44 ms |
| 32 | 23,572 | 85.81 ms | 64.92 ms |
| 64 | 34,912 | 103.14 ms | 213.11 ms |

The separate Vulkan regression uses one group per row, subtractive
spheres and a transformed mirrored paint spline in the final slot. Each
single draw includes readback from a 128 × 128 target on Mesa lavapipe
during a concurrent build. At all three sizes the ray and raster silhouettes
shared 8,642 of 8,658 pixels and the final blue mask was visible in both.
Hardware frame times and performance at maximum resolution remain untested.

## Linear arrays

`Primitive::array` and `Group::array` each hold an `Option<LinearArray>`.
Both constructors start with `None`. Use `with_array` on either type or
edit the field in place. Struct literals need the new field. For example,

```rust
use glam::Vec3;
use oxy_mesh::sdf::{ArraySpace, Group, LinearArray, Operation, Primitive, Shape, Stack};

let step = LinearArray {
    enabled: true,
    count: 3,
    spacing: Vec3::X * 0.6,
    space: ArraySpace::Local,
};
let rows = [Primitive::new(Shape::Sphere { radius: 0.2 }, Vec3::ZERO, Operation::Add)
    .with_array(step)];
let groups = [Group::new(0, 1, Vec3::ZERO)
    .with_array(LinearArray { count: 2, spacing: Vec3::NEG_Y, ..step })];
let stack = Stack { primitives: &rows, groups: &groups };
assert!(stack.valid());
```

Count includes the original. For each index from zero to count minus one,
translate by the index times the signed XYZ spacing in model units.
World spacing uses the vector directly. Local spacing rotates it by the
operand's world orientation, including the parent rotation. Neither
parent scale nor primitive scale changes the step. Convert member
offsets back through the inverse parent rotation and scale. Translate
each group center, retaining its source pivot and member order.

Each translated row applies world symmetry, then its Boolean, blend and
style as a separate operand. A group finishes its members in order before
applying its own symmetry and Boolean. Zero spacing still applies repeated
blends. Run volume strokes once after the complete stack. Keep source
rows, group ranges and style indices in the editor and in `SdfModel`.
`Stack::expand_arrays(mirrors, &styles)` produces temporary explicit rows
and styles for evaluation. It folds legacy mirrors into symmetry.

Each count must be 1–16 and each component finite. A disabled modifier
emits one row. Disabled operands still reserve slots. Reject arrays on
Shell carriers, invalid positions, more than 64 expanded primitive slots
or more than 192 active symmetry evaluations across both levels. Validate
the entire stack before committing an edit.

`SDFM` version 27 appends a tag for every source primitive and then every
group after the v26 color digest field. Tag 0 means absent, 1 disabled,
2 enabled. A nonzero tag stores count and space as one byte each (0 world,
1 local for space), then three little-endian f32 spacing components in XYZ
order. Older recipes load with absent modifiers. Recipes using up to 16 slots without arrays
still use their previous encoding. An older reader can use the baked mesh
but needs v27 support to edit the recipe.

The [original interoperability fixture](../../crates/oxy-app/tests/data/linear-array-v27.oxb)
has five source rows. A group rotated −12° about Z and scaled by 1.25
covers rows 0–1. Its two local Y copies each contain two rounded boxes
(local X) followed by two cylinder cuts (world X). Row 2 paints orange
without an array, row 3 has an enabled one-count array and disabled row
4 retains a disabled 16-count array. Expect one source group and 11
expanded slots, including the disabled row. The editor regression updates
the model in place five times and checks the embedded mesh after each reload.

## Incremental styled preview pages

One StrokePreviewCache serves one ordered consumer. Call pages_with_styles
with the same inputs as mesh_with_styles. Clear all previous pages on reset,
replace each origin with its complete Some(mesh), and delete each None.
A successful call advances the baseline even when the caller discards its
result. If a result is lost or applied out of order, discard the cache and
request the latest state on a fresh cache. Apply the reset before drawing.
Start a fresh cache when switching documents without a distinct source.

Keep the full contour's normals and color sampling origin across boundaries.
Global speck removal and adaptive coarsening can affect neighboring pages.
Compare final drawable attributes after geometry edits, and reuse geometry
for swatch changes. Procedural inputs and SDFM stay unchanged.

### Styled page measurements

Run `cargo run --release -p oxy-vdb --example styled_pages` to repeat the
96-cell sphere, cutter and Color only brush sequence. This Linux sample
used two Rayon workers, opt-level 2 for oxy-mesh and oxy-vdb, and debug
dependencies. CPU sums scheduled thread time, RSS is process residency
after each call, and bytes count positions, normals, colors and indices.
These single calls illustrate invalidation, not a frame-rate guarantee.

| Edit | Changed pages | Upload bytes | CPU ms | RSS KiB |
| --- | ---: | ---: | ---: | ---: |
| Initial reset | 35 | 2,763,168 | 132.38 | 26,980 |
| Move cutter | 3 | 141,936 | 80.48 | 25,736 |
| Recolor | 1 | 61,272 | 8.62 | 25,736 |
| Pending carve | 2 | 120,732 | 46.22 | 26,540 |
| Commit carve | 0 | 0 | 51.60 | 26,636 |
| Undo | 2 | 89,772 | 76.54 | 27,704 |
| New converted source | 44 | 2,757,936 | 196.77 | 31,644 |

Changing a Boolean can affect distant regions. Re-evaluate its field and
reuse unchanged contour tiles when the lattice matches. Geometry edits
still assemble and shade the complete contour before comparing pages.
Swatch edits resample all cached vertices, including distant copies.

## Nested groups

Artists need to edit a cutter built from other Boolean groups without
baking it into a mesh. Preserve the source primitives, styles and group
records. List groups in preorder using their contiguous leaf ranges.
Set `Group.parent` to the index of the nearest preceding enclosing group
using `with_parent(index)`. Roots use `None`, the default for `Group::new`.
Exhaustive Rust literals now need a `parent` field. Equal ranges form
a chain, so even a group containing just one subgroup is representable.
Reject crossing ranges, backwards order and depth above three. Keep the
existing 64 primitive and 64 group record limits after expansion and
multiply symmetry costs through every enabled ancestor.

Prepare descendants in world space. Compose pivots, rotations and scales
from the root. Scale each operation and blend by its ancestors. Symmetry
planes and radial axes stay in world space. Mirror widths and array steps
stay in model units. Evaluate a child on an independent field before
combining it into the parent. Apply volume brushes once at the root.

Use SDFM v29 only for nested recipes. Append one parent byte per source
group to the v28 layout, using zero for root and index plus one otherwise.
Verify the table against the canonical ranges before accepting a recipe.
Earlier versions still require disjoint groups.

### Picking and integration

```rust
use glam::Vec3;
use oxy_mesh::sdf::{Group, Operation, Primitive, Shape, Stack, MAX_GROUP_DEPTH};

let ball = Primitive::new(Shape::Sphere { radius: 0.5 }, Vec3::ZERO, Operation::Add);
let rows = [ball, ball, ball];
let groups = [
    Group::new(0, 3, Vec3::ZERO),
    Group { operation: Operation::Subtract, ..Group::new(1, 2, Vec3::ZERO).with_parent(0) },
    Group { operation: Operation::Intersect, ..Group::new(2, 1, Vec3::ZERO).with_parent(1) },
];
let stack = Stack { primitives: &rows, groups: &groups };
assert_eq!(MAX_GROUP_DEPTH, 3);
assert_eq!(stack.expanded_len(), Ok(3));
assert_eq!(stack.group_parent(2), Some(1));
let prepared = stack.prepare(Vec3::ZERO);
assert_eq!(prepared.sources.shapes[2].index, 2);
```

Preflight the complete proposed stack with `expanded_len()` before
committing. Use `group_transform(i)` for a group's world transform.
For picking, call `prepare_with_styles` on the **source** stack. Index
`prepared.sources.shapes` or `prepared.sources.groups` in prepared row
order. Each `OperandSource.index` addresses the corresponding original
primitive or group. Its `copies` array holds zero-based copy numbers for
each ancestor followed by the row itself, padded with zeros to four
entries. For example, a primitive under two groups uses slots 0 and 1 for
the group copies and slot 2 for its own copy. Symmetry reuses the row.
Use `expand_arrays_with_sources(mirrors, &styles)?` for the equivalent
map **including** disabled and unseeded rows. Expanded parent indices refer
to the expanded group slice. Keep the original model for
editing, serialization and undo.

The [three-level fixture](../../crates/oxy-app/tests/data/nested-groups-v29.oxb)
has four source primitives, three groups, and five expanded primitive
slots. It contains a rotated blue plate, an array of two elliptical cuts,
a gold paint mask and a disabled row. Expect parent bytes 0, 1, 2.

## Mesh smoothing

**Mesh smoothing** runs after Dual Contouring and adaptive detail, before
sampling colors. It affects the settled mesh and bake. The ray marcher,
interactive field, volume strokes and editable operands stay unchanged.
A pass averages one-ring displacements with a curvature correction. Creases
and boundaries stay fixed. Total displacement is limited to one fifth of the
shortest incident edge. A pass that risks folding or collapsing a triangle is
discarded. Use sufficient resolution for thin walls and gaps. Smoothing cannot
recover a feature missing from the contour.

Pass `oxy_mesh::sdf::BakeOptions { smooth_passes: 2 }` as the last argument
to `oxy_vdb::model::bake_colored_stack_with_options`,
`bake_stack_with_styles_and_options` or the matching `StrokePreviewCache::mesh_with_styles_and_options` and
`pages_with_styles_and_options` methods.
Use the same value for `SdfModel.bake_options`. Existing calls and older recipes
use zero passes. Only nonzero counts require SDFM v31, which appends one byte
(1–4) to the v30 layout. Earlier readers can open the embedded mesh without
editing the new recipe. See `crates/oxy-app/tests/data/smoothing-v31.oxb`.

## Boolean color blending

**Color blending** applies to the whole editable model. New OxyBrush SDF
drafts use **Continuous**. Open an existing recipe and choose **Continuous**
to opt in, or **Legacy** to restore its original weights. Use **Update model**
and save to retain the choice. Mesh smoothing is independent.

Legacy smooth joins use a linear ramp and legacy chamfers mix both colors
equally across the bevel. Continuous joins use the same linear RGB space
and operation-specific signed distances as before. For positive width,
compute `t = clamp(0.5 + 0.5 * (a - b) / width, 0, 1)` and give the incoming
color weight `t * t * (3 - 2 * t)`. Both ends now have zero slope. The center
of a smooth transition is steeper. Neither mode changes geometry, hard joins,
paint-only falloff or explicit group color overrides. Baked colors are sampled
at mesh vertices, so very narrow transitions need sufficient mesh resolution.

For compatibility, `SdfModel::new` and the previous styling APIs use Legacy.
When creating a new project, use
`.with_color_blend_mode(oxy_mesh::sdf::ColorBlendMode::Continuous)`.
On load, always use the stored `model.color_blend_mode`. Pass
`model.styles.appearance(model.color_blend_mode)` in place of the styles
reference to `bake_stack_with_appearance`, `bake_colored_stack_with_appearance`,
`StrokePreviewCache::mesh_with_appearance` and `pages_with_appearance`.
Each takes `model.bake_options` last. Pass the same appearance to
`ViewportRenderer::set_sdf_preview_with_appearance`.

SDFM v32 stores a smoothing byte (0–4) and a required mode byte (1) after
the v30 fields. Older versions always imply Legacy. Switching back writes
the minimum version needed for the other settings. Readers without v32
support can use the embedded mesh. Compare the editable fixtures
`boolean-colors-legacy-v29.oxb` and `boolean-colors-continuous-v32.oxb`
in `crates/oxy-app/tests/data`. Both contain the same three overlapping
spheres, a smooth join, a nested chamfered group and a gold color-only mask.
