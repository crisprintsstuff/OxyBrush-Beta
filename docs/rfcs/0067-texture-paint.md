# RFC 0067 · Texture painting in Beta

**Status** · Base color painting and linked UV inspection merged. Editable paint and fill layers support base color, roughness, and metallic in Beta. Builds on [per-corner UVs](0020-uvs.md),
the [Paint workspace](0062-desktop-workspaces.md), and
[Presentation texture maps](0066-path-traced-presentation.md).

## First slice

In **Paint**, choose **Texture paint**. Paint on the active piece in the
3D viewport using its existing UVs. Create a 1024 × 1024 map or edit the
piece’s loaded base color map. Newly created maps start white. RGB PNG export
writes the current map directly. The same map is saved in the project and
used by Presentation.

Use the Paint brush size, strength, and color. The cursor starts on the front
surface and the dab follows nearby front-facing triangles. UVs are sampled
per corner, so distinct islands receive paint at a geometric seam. The brush
respects the sculpt mask and hidden faces. One drag makes one Undo step.
Escape discards the current stroke.

The first brush uses a single UV tile and pieces with up to 500,000 triangles. Overlapping islands share pixels.
There is no automatic padding or UV reprojection after topology changes.
The viewport preview uses the existing opaque viewport shading. The texture
stays available for PNG export if an edit drops the piece’s UVs.

## Linked UV inspection

Open **Paint > UV view** to see the active piece’s charts beside the model.
Choose **UV points**, **UV edges**, **UV faces** or **UV shells**. Click to select, or drag
with Rectangle, Lasso, Ellipse, or Circle. A plain gesture replaces the
selection. Shift adds, even on an already selected item. Ctrl or Cmd removes
and takes precedence over Shift. The same modifiers work on the model.
In the UV pane, **Select all** (Ctrl/Cmd+A) covers the entire layout, including
offscreen tiles. **Select linked** (L) expands each selected point, edge or face
to all components of that kind in its UV shell. Shells are already connected
units. With an empty selection or in shell mode, L adds the shell under
the pointer in the current mode. Only matching UVs across a shared mesh
edge connect faces.

Switching modes shows the corresponding components. A shell includes
all its points, edges and faces. Until the selection changes, each switch
uses the original selection, so returning to the original mode restores
even a single point or a partial border.

### Morph UV

In **Paint**, choose **Morph UV** to see the visible
triangles of the active piece flattened into its committed UV layout.
Finish any pending UV edit first. The existing UV view
limit of 500,000 triangles applies. A piece needs at least one visible
triangle with nonzero UV area.

Give every visible triangle corner its own position (U, V, 0) and the
corresponding vertex color. Keep mirrored winding, tile offsets, seams
and overlaps exactly as authored. Overlapping triangles can cover one
another. Draw both windings. Toggle **Wireframe** or **Checker**, scroll
to zoom, middle-drag to pan and use **Fit** to frame all visible shells.

Choose **Raise** or **Carve** to sculpt the 3D surface from this view.
**Size** sets the brush radius on screen. **Height** sets the maximum
displacement per stroke as a percentage of the piece’s longest dimension
when you begin sculpting (0–1%, initially 0.2%). Move vertices along their
3D normals at the start of each stroke. Limit the component of each move
parallel to a face to one fifth of the local triangle altitude. Even a
perpendicular move stops at two altitudes. Check all incident triangles,
including those across shell borders.
This guards against local folds. It does not check for collisions between
separate surfaces. Use successive strokes to build up detail.

Raise and Carve shade height relative to the mesh at entry. Switch to
Vertex paint to see the colors without relief shading. Returning
to 3D keeps the sculpted positions. The next flat session starts from
that surface with a fresh shading reference. With Living strokes enabled,
store the deformation as a transform that can be faded on its layer.

Turn on **Vertex paint**, pick a color and adjust **Size** and **Strength**.
Drag over vertices to paint. Detail depends on mesh density. On a coarse
mesh, turn **Wireframe** back on to see where to aim. The brush respects
vertex masks and skips hidden faces. Overlapping shells under the brush
paint together. All UV copies of a seam vertex share its color. Use the
strongest hit per vertex along the stroke to avoid darkening seams.

During a drag, preview the stroke only on the flat mesh. On release,
commit the changed positions or colors to the original piece in one
undo step. Use **Undo** and **Redo** in the brush toolbar or the usual
shortcuts in 3D.
**Return to 3D** or **Esc** keeps completed strokes. Esc during a drag
discards that unfinished stroke. Changing the source also drops the preview.

Only committed 3D geometry and colors enter autosaves and `.oxb` files.
Preserve topology, UVs, pins, seams, texture images and the 3D camera.
See [#450](https://github.com/crisprintsstuff/OxyBrush-Beta/issues/450).

### Highlight matching seam

In **Inspect**, select a point or border edge in the UV pane. A violet ring
marks each other visible copy of the same mesh vertex. A thick violet line
with a midpoint dot identifies the opposite edge, including along a selected
border run. Turn this overlay off under **Select… → Highlight matching seam**.
It starts on and belongs to the view.

Choose **Select… → Select matching seam** to add all visible matches to
the selection. This works even with highlights off. In point mode a junction
can add several copies. In edge mode a border run can add its entire
opposite run. Hidden shells and hidden mesh faces stay excluded. If no
visible matches remain, the command is disabled.

Selection alone leaves UVs, pins, seams and undo history untouched.
Use **Frame selected** to see both sides, then preview a merge or stitch.
Review the stitch direction before applying.

Match by source vertex IDs and UV connectivity. Coincident positions alone
cannot match. An edge needs exactly two incident faces and separate UV
sides. Skip open rims, continuous edges and ambiguous non-manifold edges.
Keep selected copies in their selection colors. A model pick that already
selects every copy needs no extra marks.

Cache the matching corner IDs until selection, layout or mesh visibility
changes. Draw them in the existing wire pass with current shell visibility
and preview coordinates. Hide the overlay during seam marking, paint and
layout review. These hints never expand a selection or change the side
held by Stitch. Stitch still checks whether the join
can fit without overlap.

### Frame selected UVs

In **Paint → UV view → Inspect**, use **Frame selected** beside the island
count or the Frame command (F or Ctrl+0 by default). This centers the
UV pane and the active 3D view on the current points, edges, faces or
shells once. The camera keeps its viewing direction, roll, lens and
projection. A single point leaves some surrounding detail visible.
Geometry on the far side of the model can still require an orbit.

A model pick on a seam can include several UV copies. A UV pick includes
only the chosen copies, even when unrelated shells overlap. To inspect
stretch or density, select the flagged faces in **UV checks** and press F.
Panning, orbiting and zooming remain independent. **Fit UVs** restores
the full layout in the UV pane alone.

The shortcut respects custom bindings. With no selection, outside Inspect,
in a layout preview or with **Paint on model** enabled, the regular Frame
command keeps its usual behavior. Framing does not change the selection,
UVs, pins, seams, paint or undo history.

### Check a committed UV layout

In **Paint → UV view → Inspect**, open **UV checks** beside the island
count. Run the same directional stretch and positive-area overlap checks
as an unwrap preview on the current layout, even for imported UVs. Show
the search limit if the overlap check is incomplete. Shared edges and
point contacts do not count. Both faces of an overlap count.

**Density** compares linear texel density on each triangle to the mapped
surface as a whole, or to one chosen UV shell. Use the square root of
total absolute UV area divided by total model area for the reference.
A mirrored triangle has the same density as its unmirrored counterpart.
Ignore unmapped UVs and zero-area model faces. Flag below 0.8× in blue
and above 1.25× in orange. Changing the reference changes only the display.

Counts refer to triangles. Select a result to switch to **UV faces** and
pick complete UV polygons. Shift adds and Ctrl/Cmd removes. Both views
use the same flags and keep the checker available. Diagnostics do not
change UVs, pins, seam marks, textures or project history. Recheck after
geometry or UV edits and discard obsolete background results.

### Select UV faces

Choose **UV faces** in Inspect. Click a polygon on the model or in the
UV pane to highlight it in both views. In the pane, drag a selection
shape to include every face it touches. Shift adds and Ctrl/Cmd removes.
Quads and n-gons follow the model wire, stopping where a UV split
separates their triangles. A click on overlapping UVs picks the first
hit. Pick on the model to disambiguate.

In **UV points** or **UV edges**, a light orange fill appears in both
views when all the polygon’s points or all its perimeter edges are selected.
Internal triangulation edges are optional. UV splits separate the two sides.
Deselect any required point or edge to clear the fill. This cue leaves the
active mode, selection and undo history unchanged.

Switch to points for the corners of selected faces or to edges for their
polygon edges, including edges shared by neighboring faces. From points
or edges, switch to faces to see all incident faces on the selected UV
side. Transforming faces moves their UV points, including points shared
with adjacent faces. Cut first to move a patch independently.

### Sphere Projection

Select a round patch with **UV faces**, or use a whole piece even without
a first layout. Choose **Inspect > Unwrap by… > Sphere Projection**.
Preview the result with the checker, stretch, overlap and seam overlays.
Apply in one Undo step or cancel. Unselected corners and pins stay fixed.

Each connected patch fits its own sphere by surface area. **Auto** picks
the longest bounding-box axis, favoring Y on a round sphere. Choose X, Y
or Z to override it. **Pole tilt** turns the axis toward +X (+Y for X).
**Seam angle** turns the opening around the tilted axis. A complete marked
opening takes priority. The middle band uses longitude and latitude.
Separate polar caps use distance along the sphere from the pole to avoid
a pinched row. Flat fragments use a tangent plane.

For concave surfaces that fold, try a chart fit along the projected cuts.
Enable **Allow extra cuts** to let the unwrapper subdivide these charts
around difficult features. Check proposed seams and retained area before
applying. A conflicting pin or unsafe placement blocks the edit.

### Cube Projection

In **Inspect > Unwrap by…**, choose **Cube** under **Projection**.
Rotate the box in degrees around its local X, Y and Z axes to match the
piece. Each triangle projects onto the side most closely aligned with
its outward normal. Separate sides pack independently. Opposite sides
retain positive winding. Marked cuts stay open, and pins and unselected
corners stay fixed. Preview, check seams and apply in one Undo step.
Parts that would overlap on one side get separate charts.

### Smart UV Project

Choose **Smart UV Project** to grow charts from large triangles toward
connected neighbors. The angle limits the tilt of each triangle relative
to the chart normal. Choose a lower limit for less stretch or a higher one
for fewer cuts. Marked seams and projected collisions stop growth.
Island margin pads each side of movable shells in fractions of one tile.
Pins and unselected UVs take priority and stay fixed. If packing fails,
reduce the margin or free up space. Auto Unwrap keeps its original defaults.

### Seam unwrap methods

In **Inspect > Unwrap by…**, select one of the three unwrap methods.
Mark cuts that open the surface into disks or select a patch with an open
boundary. The solver first tries only those edges and the selection border.
With **Allow extra cuts**, a failed fit can retry with additional projected
boundaries. Each new chart still uses the requested method.

- **Conformal** uses a least-squares conformal map with two boundary
  anchors per disk. Extra charts start from a projection, then limit the
  conformal step if needed to keep their borders clear.
- **Angle Based** starts from the conformal fit and minimizes squared
  corner angle differences with a bounded line search. It uses shared UV
  coordinates directly, so adjacent triangles agree at every step.
- **Minimum Stretch** starts from the conformal fit and reduces area-weighted
  directional stretch. It can move the border before packing.

All three use the existing pin fit after solving. Constraints can change
distortion. Review the preview before applying. Unsolved charts, incompatible
pins or unsafe packing leave the previous layout intact.

When the solver needs extra cuts, it tries to rejoin adjacent shells after
fitting pins. The smaller side can have up to 64 triangles. The larger side
keeps its shape. The smaller side fits the shared border and can receive a
local conformal correction, with a 1.2:1 stretch limit. Marked seams and
edges turning 90 degrees or more stay split. Shells containing pins,
internal slits or stretch warnings stay out of this pass.

Repacking may move other unpinned shells inside the selection. Unselected
corners remain fixed. The original solved layout wins if the new one
introduces stretch warnings, changes winding, closes a required seam,
fails overlap checks or loses more than a quarter of the movable UV area.

### Lightmap Pack

Choose **Lightmap Pack** in **Inspect > Unwrap by…**. Adjacent faces within
one degree of the chart plane can share a patch. Overlapping layers, marked
seams and opposing faces stay separate. The packer uses a square texture size
of 64 to 16384 pixels and a gutter on each side of every movable patch.
Two movable neighbors get twice that space between them.

Applying replaces the current UVs on the target faces. This does not create
a second UV channel or bake lighting. Pins and unselected corners stay fixed,
so their existing padding cannot be guaranteed. For a complete lightmap,
clear pins and project the whole piece. Dense curved pieces can produce
many small patches. Increase the texture size or reduce the gutter if
the patches cannot fit.

### Cylinder Projection

In **Paint > UV view > Inspect**, choose **UV faces** and select a tubular
patch. Open **Unwrap by… > Cylinder Projection**, choose Auto or the mesh X, Y or Z
axis, and turn the seam around the axis in degrees. Preview the selected
faces or explicitly project the whole piece, including an unmapped mesh.
Use angular distance around the axis and height along it for the wall.
Map end caps separately. A complete marked opening takes priority over
the angle. Reject a fold, an unresolved cut or unsafe placement.

Keep all pins and unselected corners at their exact coordinates. Inspect
the proposed cuts, directional stretch and overlap before applying in one
Undo step. Cancel leaves the mesh unchanged.

**Auto** estimates an axis for each connected patch from area-weighted
face normals. Zero degrees starts toward mesh +X projected onto the
cross-section, or +Y near the X axis. Positive angles follow the right-hand
rule. The cut follows existing mesh edges, so small changes in angle can
produce the same opening. On an open patch the tool keeps the strip
continuous across the angle wrap. A partial mark that cannot open the
strip safely blocks the operation.

The wall uses a least-squares circle fit. On irregular bands with stretch
above 2:1 the preview tries a bounded fit to improve local angles and
density. It retains the projection if the fit adds overlap or folds or
fails to reduce the flag count. A strip with a single fixed point may
rotate or shrink around that point to fit beside stationary UVs. The
selected-face preview shows the percentage of original UV area and
warns when the selection retains less than half its area. Review
the checker scale, especially near the tile edge. Multiple incompatible
anchors can prevent a fit. Select a shorter tube or split off branches
such as fingers before projecting a forearm.

### Follow Active Quads

In **Inspect > UV faces**, select a patch, then Shift-click the reference
quad on the model or in the UV pane. The last single face picked is the
reference and has a brighter fill in the pane. Choose **Follow Active
Quads…** to preview a grid based on the average directions and lengths
of its opposite UV edges. Review the number of reached quads, stretch
and overlap. Apply in one Undo step or cancel to keep the selection.

Follow continuous selected quads across shared edges. Stop at marked
seams, UV splits and other polygons. Reject conflicting paths around a
pole or a closed band. Keep the reference, pins, marked edges and points
shared with untouched faces fixed. Ease the grid toward those constraints
and reduce the adjustment if needed to avoid folds, overlaps, changes in
connectivity or additional stretch flags. If no points are free, select a
wider patch or split the strip first.

### Double-click UV rows and borders

In **Inspect**, double-click a **UV edge** to follow its row in both
directions. A closed loop stops when it reaches the start. Interior rows
pass straight through regular four-way junctions, skipping triangulation
diagonals. They stop at irregular junctions, hidden faces, marked seams
and UV borders. Double-click a border to follow the continuous run where
the opposite UVs also stay connected. The run stops at a slit tip, a
branch or the change from a paired seam to an open mesh rim.

In **UV points**, double-click just off the center of a point toward
the desired row. An exact center hit favors the most horizontal row
on screen. Border points follow the border. At an ambiguous junction,
the point alone stays selected.

In the UV pane, the gesture follows only the picked UV copy. On the
model, it follows each visible copy independently. Hold Shift to add or
Ctrl/Cmd to remove the run. The same modifier must apply to both clicks.
A drag on a transform handle still transforms the selection.

### Pick UVs on the model

With a layout open, Inspect uses the active piece’s visible surface for
selection by default. In **UV shells**, click a face to select its shell.
In **UV points** or **UV edges**, use the polygon wire on the model to
pick a vertex or edge. A pick selects every matching UV copy on visible
faces, including both sides of a seam. Match mesh indices and UV connectivity
so unrelated shells that overlap in the UV pane stay independent.
Picking in the UV pane still selects one side, useful for choosing which
border to hold fixed during Stitch.

Selected points appear as orange dots. Edges and shell borders show as
orange lines. The model hides marks behind its surface. Drag empty space
to orbit. **Paint on model** lets the brush work with the pane open.
Choosing a component mode, changing pieces or reopening UV view returns
to model picking. **Checker** shows a tiled pattern to help spot stretching.
Selection changes leave the texture, UVs and undo history untouched.

Drag the divider to resize either view. Scroll or pinch to zoom the UV pane
and middle-drag to pan. The 3D camera keeps its view. **Fit UVs** frames the
entire layout. Keep every visible edge, border and point when panning or
zooming. Keep the same level of detail as more shells enter the pane.
For dense layouts, batch strokes and points as GPU instances clipped to the
UV pane. Choose the drawing path from the full layout so the same mesh
keeps the same appearance throughout navigation. Draw every visible
stretch and overlap highlight. Picking and selection use the original UVs.

Inspection supports existing UVs across tiles on pieces up to 500,000
triangles. A 3D pick can distinguish overlapping charts that occupy the
same coordinates. The 2D view keeps the current chart selected when it
is among the hits.

## Base color layers

In **Paint > Texture paint**, open **Texture layers** to add a transparent
**Paint** layer or a **Fill** with the current brush color. The first stroke creates a Paint layer
if the piece has none. Choose a visible Paint layer to receive strokes.
Select any layer to change opacity, move it up or down, or remove it. Use the
checkbox next to a layer to toggle visibility. Select a Fill and click **Use
brush color** to update its color. Each stroke or layer edit is one Undo step.

Each piece can hold up to eight editable layers, within a 64 MiB source-data
budget including masks. Imported and older flattened maps start underneath the layers at
their original resolution. A piece without a map starts on white at
1024 × 1024. Replacing or removing the base color map from **UV textures**
also replaces or removes its layer stack and can be undone.

The optional `PLAY` project section stores editable layers. `PTEX` holds
their flattened RGB result so earlier versions can open the project with the
composite intact. Current versions use the same composite in the viewport,
Presentation, and PNG export. Texture paint keeps the single UV tile and
triangle limits above.

## Seam marking

In **Paint > UV view**, select **Mark seam** or **Clear seam** and click
interior edges in the 3D viewport. Editing shows the piece's wireframe.
Hold **Ctrl** (**Cmd** on macOS) over an edge to preview the path in
orange. Click with the key held to mark or clear that path as one Undo
step. A plain click edits one edge. Marked edges use a depth-tested
highlight.

Trace both directions through vertices with four visible polygon edges,
skipping triangulation diagonals. Stop at an open boundary, a hidden face,
a pole or an ambiguous junction. A closed loop visits each edge once.
Face group borders do not stop the trace. **Face groups + marked seams**
uses the union of both sets of cuts, including where they cross.

A piece can have marks before it has UV coordinates. The marks save with
single-level pieces in the optional `UVSM` section. The unwrap uses those
marks as cuts. Marks are stored separately from coordinates
and textures. Rebuilding the topology can remove marks, and Undo restores
the seam marks with the original mesh.

### Seams from Islands

In **Paint → UV view → Inspect → UV shells**, choose **Seams from Islands…** and
preview all islands or just the selected UV shells. Compare the UV
coordinates at both endpoints of each shared model edge. A split at
either endpoint is a seam even if the faces connect elsewhere in the same
shell. Require exactly two mapped incident faces. Skip open borders,
unmapped neighbors and non-manifold junctions.

Cyan shows new marks in both views. **Preserve existing seams** starts on.
Turn it off to remove redundant marks where both faces belong to the
requested scope and the UVs are continuous. Orange shows the marks that
will stay. A shared split is marked once even when just one side is
selected. The mirror setting for manual edits does not add unrelated cuts.

**Apply seams** changes only the marked edge set in a single Undo step.
Cancel leaves the original marks intact. UV coordinates, pins and the
selection stay fixed. The marks use the existing UVSM project data and
can guide **Unwrap by… → Face groups + marked seams**.

### Mirrored seam editing

In **Paint > UV view**, choose **Mark seam**, **Clear seam** or
**Waypoints**. **Mirror seams** starts at **Off**. Choose **X**, **Y** or
**Z** to reflect each edit about the corresponding plane through the active
piece's symmetry centre. This tool setting is independent of brush symmetry.
Finish or cancel the current path before changing axes.

Hover to preview both sides of a single edge, Ctrl/Cmd loop or Shift path.
Waypoint drafts include the reflected edges on the model and in **Preview
seam regions**. Back revises both sides. Finish records both in one Undo
step. Shared edges, including those on the plane, are edited once. Existing
UV coordinates and pins stay in place. Projects store the resulting seam
marks using the existing format.

The match uses source positions before or after unwrapping. Search within
three quarters of the average incident edge length at each reflected point.
Require a unique nearby vertex on the opposite side and compatible surface
normals for approximate matches. A different local split can use two visible
edges through a shared neighbor, or contract one step where two adjacent
vertices map to one. This can produce different edge counts. Review the
preview on asymmetric surfaces. Red hover indicates a failed match.
If the full chain cannot be matched, neither side is committed. Shorten
the run or switch mirroring off to work on one side.

### Shortest seam paths

In **Mark seam**, Shift+click a vertex at one end of a gap. Hold Shift over
the other end to preview the route in cyan. Shift+click it to commit the
path as one Undo step. Esc or Shift+clicking the start again cancels.
Use **Clear seam** with the same gesture to remove the shortest marked
path between two vertices.

Find the least total 3D edge length with Dijkstra's algorithm. Follow
polygon edges with two visible incident triangles, skipping internal
diagonals, mesh borders and non-manifold edges. A path can pass through
irregular junctions. Mark follows unmarked edges and may start or finish
on a seam. It cannot cross another marked vertex mid-path, which prevents
a bridge from branching back into the loop. A detour can be long, so check
the preview first. Use **Waypoints** to steer a longer path.

Compute the paths from the first vertex once in a worker. Reuse the tree
for hover and commit. Discard it if the target, geometry, visibility,
marks or tool change. A failed route keeps the first endpoint available.
Completed paths use ordinary seam marks and work with **Face groups +
marked seams**.

### Seam waypoints

In **Paint > UV view > Waypoints**, click vertices on the model to guide a
cut. For a sleeve, place points on the front, outside, back and inside.
The cyan path follows the surface between consecutive vertices. Choose
**Close loop** to preview the return to the first vertex, or click that
vertex again. **Back** removes one segment, including the closing segment.
**Finish** marks the open or closed path in one Undo step. **Cancel** or
Esc drops the draft. The existing two-click tools keep their shortcuts.

Each leg uses the shortest-path rules above and avoids vertices already
in the draft, except the first vertex when closing. A draft can end on
an existing seam. It cannot continue through it. The draft is temporary.
Only finished marks are saved or used by **Face groups + marked seams**.

### Preview seam regions

In **Paint > UV view**, enable **Preview seam regions** to color the
connected areas of the active mesh before unwrapping. This also works
without UVs. Marked seams block connectivity across shared edges. Turn
on **Face group borders** to include boundaries between unlike group IDs.
Count the entire piece, including temporarily hidden faces, as unwrap does.

A red cross marks a loose end inside the surface. An open rim, an included
group boundary or another cut can anchor an endpoint. An intentional slit
can have loose ends. A closed loop on a handle can leave a single region.
The region count describes connectivity before automatic cuts and packing.

Use **Inspect** and click the model to focus one region. Click again or
choose **Show all** to restore the colors. Mark, clear, undo, redo and
waypoint edits refresh the preview. A staged path contributes until it is
canceled or committed. The preview changes no stored mesh or UV data.

#### Find groups that need seams

With **Face group borders** on, **Needs seams** colors each connected
region pink if the manual solver cannot flatten it with the current
cuts. Blue-gray regions passed. A tube can have no loose ends and still
need a seam from one rim to the other. Opening it can clear a warning
without changing the number of connected regions.

Count each affected face group once, even when several of its regions
fail. In **Inspect**, choose **Next problem** to focus each failing
region in turn. The panel shows its group and region IDs. **Show all**
clears focus. Choose **All regions** to return to distinct colors and
skip the check.

Run the direct chart solve in the preview worker. Use group borders,
marked seams and staged paths, including mirrored copies. Discard stale
results after edits. This checks flattening before automatic cuts, pin
fitting and packing. It does not place seams or change the UVs.

#### Suggest additional seams

With **Needs seams** active in **Inspect**, choose **Suggest seams** for
all pink regions or **Suggest for region** for a focused problem.
Review the green edges on the model. **Dismiss** drops the proposal.
**Mark suggested** adds exactly the displayed edges in one Undo step.
Existing marks, face groups and UV coordinates stay intact. Use
**Face groups + marked seams** to preview the new layout.

For each failing region, connect the rims using the fewest new mesh
edges. A rim or existing seam costs zero. Paths can share branches.
Break ties by surface length and test up to eight minimum-edge candidates
for flattening and overlap. Prefer fewer triangles over 2:1 stretch.
The search supports two to seven boundary components with a budget of
one million vertex and subset combinations. For a closed surface or a
single connected border, try short slits. The minimum applies to joining
rims. It does not guarantee the best layout for arbitrary topology.
Leave regions without a checked solution for manual cuts. Review pins,
stretch and packing in the final unwrap.

### Unwrap a selected seam region

In **Preview seam regions**, use **Inspect** to focus a connected region.
On an unmapped piece, **Unwrap all regions…** first creates a complete
layout using committed marks and, when enabled, face group borders.
Finish or cancel any waypoint draft first.

On a mapped piece, **Unwrap selected region…** rebuilds just the focused
faces. A region may span several old islands or cut across one. Its
interior marks remain cuts. Fit new shells into available tile space and
respect pins. All other corners keep their exact coordinates. If there
is no safe fit or pins would close a cut, leave the layout unchanged.

**Allow extra cuts** is off by default and shared with **Unwrap by…**.
Only when enabled, if direct flattening puts more than 5% of the region's triangles
above 2:1 stretch, compare a layout with extra cuts. Use the alternative
only if it reduces that count. This comparison happens before fitting
pins and placing shells.

Review the region's stretch before and after, additional cuts and full
layout overlap. **Cancel** discards the draft. **Apply UV layout** stores
one Undo step. Moving a seam, changing face groups or switching pieces
invalidates a stale result.

## Auto Unwrap

Open **Paint > UV view** and choose **Auto Unwrap…** for a visible,
single-level mesh. A worker prepares the layout using the marked seams.
If the cuts do not form disk charts, the unwrap adds cuts and reports them
in the preview. A checker appears on the model and the new islands show
in the UV pane. **Apply UV layout** stores the coordinates in one Undo
step. **Cancel** returns to the previous layout.

The pack fits the islands into one tile with padding and keeps their
relative surface areas. Existing texture pixels stay in the project,
and applying the new coordinates changes where the pixels appear.
Undo restores the earlier coordinates. The first unwrap expects manifold,
nondegenerate triangles.

### Auto Unwrap Selected Faces

On a mapped piece, turn off **Preview seam regions** and choose **Inspect**
then **UV faces**. Select a patch or several disconnected patches in the
UV pane or on the model. Choose **Auto Unwrap Selected Faces…** to rebuild
only those polygons. Use **Auto Unwrap…** for a piece with no UVs yet.

The selection perimeter becomes a UV boundary. Marked seams inside the
selection stay cut. Auto Unwrap can add cuts independently of the manual
**Allow extra cuts** setting. For a curved patch, the solver tries to free
the border to reduce stretch before adding extra cuts. The worker uses
the selected UVs as chart hints and starts near their previous total
area. It fits the new shells into free space in the base tile. Every
unselected corner retains its exact coordinates, including the stationary
side of a shared edge. Pins stay fixed. If a pin prevents a cut or there is
no safe fit, the layout stays unchanged.

Review the proposed cuts, selected stretch before and after, and overlap
across the whole layout. **Cancel** returns to the selection. **Apply UV
layout** keeps the rebuilt faces selected and records one Undo step.

### Unwrap by face groups

In **Paint > UV view > Unwrap by…**, choose **Face groups** or
**Face groups + marked seams**. Both rebuild the entire piece, including
a remesh without UVs. Every interior edge between different face group
IDs becomes a required cut. Zero is a regular ID. Disconnected regions
with the same ID remain separate. Open boundaries already form borders.

**Face groups** ignores stored marks and hides them during preview.
**Face groups + marked seams** adds the marks to the required cuts.
An edge on a group border that is also marked counts as one cut.
Neither mode uses the previous UV layout to infer seams. Pins retain
their exact coordinates. Conflicting pins that would close a required
cut or cause an overlap prevent the edit.

For example, put the two caps and the side of a cylinder in three groups.
Mark one path along the side from rim to rim. The combined mode can then
lay out two disks and a continuous strip. For curved disks, try a
free-boundary conformal fit and check winding, distortion and overlap
before accepting it. The solve has a shared work budget across groups.
By default the solver stops if those cuts cannot produce a packed
layout. UVs and marks stay intact. For closed regions or tubes, add
opening seams and choose **Face groups + marked seams**.

Enable **Allow extra cuts** before unwrapping to allow automatic charting
if the first attempt fails. It may split multiple groups across the piece.
This option also applies to all and selected seam regions. It defaults
off in a new UV view and leaves **Auto Unwrap** unchanged. **Show group
borders** and **Show cuts** control only the cyan overlay.

The preview counts group border edges and additional automatic cuts.
Cyan shows proposed cuts and orange shows included marks. Review the
checker, stretch and overlap before applying. **Apply UV layout** changes
only UV coordinates, in one Undo step. **Cancel** discards the preview.
Changing face groups invalidates a pending result. Group IDs and marked
seams remain editable and save independently of the layout.

### Review an unwrap

During **Auto Unwrap**, show the proposed automatic seams in cyan and the
artist's marked seams in orange in both the UV pane and the viewport. The UV
pane flags triangles with more than 2:1 directional stretch and triangles that
share UV area with another triangle. Toggle each highlight to inspect it on
its own. Touching along a point or edge is allowed. If the overlap check
reaches its search limit, show that its result is partial.

**Cancel** returns to the saved layout so the artist can adjust seam marks and
preview again. **Apply UV layout** commits the coordinates in one Undo step.
Automatic seams are preview feedback, and the artist's marks remain editable.

### Keep automatic islands connected

When the marked seams leave a surface that needs automatic cuts, grow charts
along mesh edges. Start with the largest remaining face and keep neighbors
whose projection stays within a directional stretch bound and clears the
faces already in the chart. Keep marked edges at chart boundaries.

Try joining nearby projected charts along their shared unmarked borders.
Fit one chart along the other, then try a least-squares conformal solve
(Lévy, Petitjean, Ray, and Maillot, SIGGRAPH 2002) when that fit fails.
For uneven joins, the solver can hold the larger chart's UVs while opening
the smaller one. A connected chart can keep several boundary loops, including
openings around the eyes and mouth.
Disjoint UV corner fans at the same source vertex stay separate.

Reject joins with collapsed or reversed triangles, overlap, or too much
directional stretch. At most 5% of the joined triangles can exceed the
preview's 2:1 stretch threshold, and none can exceed about 4.5:1 before
packing. Bound the amount of merge and solve work. Align elongated charts
and try quarter turns to fit them into the tile with padding and consistent
relative surface area. Check overlap across pairs of spatial tree branches so
dense layouts can skip entire groups of distant triangles. If rounding into
the packed tile collapses or reverses a thin triangle, first check that
the original chart has positive area on every face. Retry affected shells
with small rigid rotations inside their padding, always from the original
double-precision coordinates. Check the stored corners for positive winding
in both picking and overlap arithmetic. Keep all cuts, welded corners and
relative scales. Limit retries and overlap checks across the tile and reject
a recovery if validation is incomplete.

If a few faces overlap after packing, separate those faces and validate
the whole atlas again. If the merged layout still fails validation, use the
projected charts and the existing fallbacks.

Before packing, try attaching fragments of up to 24 triangles to a larger
neighbor along an unmarked border. Match the shared UV edges and hold them
fixed while fitting the fragment. The larger shell keeps its shape. Leave
the fragment separate if the fit would fold, stretch excessively, or overlap
either itself or the larger shell. Validate the entire tile again after packing.

After OxyRemesh, choose **Paint > UV view > Auto Unwrap…** to generate a
new layout on a piece whose UVs were cleared. Review the new shells and
checker on the mesh, then apply the layout to edit its UVs.

When an imported or applied UV map already identifies a large curved shell,
Auto Unwrap can use that shell’s edge connectivity before packing. This lets
a face and scalp stay together around the eye and mouth openings. Solve new
coordinates from the surface, with a few anchor pairs on the outer boundary.
With small inner openings such as fingernail rims, keep more of the connected
hand shell by recovering faces that fit alongside the accepted faces and
stay within the 2:1 stretch limit. Use the existing automatic charts for
the remaining folded or overlapping patches.
Keep the larger chart only when it retains at least 90% of the original shell
and at most 5% of its faces exceed 2:1 directional stretch. Artist-marked
seams remain cuts. Check the packed result for overlap again before showing
the preview. A mesh without usable seam hints uses the regular automatic
charts.

### Character unwrap quality

Use the repaired Ork and a stock human to review automatic character
layouts. Aim for continuous face and scalp UVs, coherent palm and finger
shells, and seams along intentional anatomical boundaries such as wrists
and the sides of fingers. Check checker distortion, texel density, and
overlap alongside shell count. A guided single-shell layout is a separate
goal for artists who want fewer seams and can direct their placement.

#### Longitudinal seams for limb sections

For a heavily fragmented region that extends along the model's dominant
axis, try an elongated band with a base rim and one or more distal rims.
Use surface edges to open the band lengthwise and branch the seam to
each distal rim. Fit the whole connected band before packing so its
opposite sides share the same shell. Marked seams and valid charts
recovered from existing UVs take precedence.

Keep the joined chart only when almost the whole band remains connected,
with limited directional stretch, variation in texel density, and zero
overlap after packing. Leave folded pockets and details beyond the
accepted band in the automatic chart layout. For a band with several distal branches, first try a cut along the
hand outline while leaving part of the seam joined. Balance the fit's
angular distortion and texel density before packing. Retain the connected
part only if it covers most of the arm and a substantial part of the
fingertips without overlaps or triangles with very low relative density.
Faces that fail those checks remain in separate shells. A single shell
through all the fingertips remains a separate quality target.

If the first outline leaves a connected side branch such as the thumb
folded away from the arm, try adding a seam from the branch to the
existing outline. Keep the new fit when it recovers more coverage
without giving up wrist or fingertip coverage. A partial hand fit can
also replace an open band if it keeps nearly all of the band's proximal
coverage and adds a useful part of the hand.

On the 38,990-triangle repaired Ork, the current unwrap puts 7,538 of
7,756 faces from the imported face-and-scalp shell together. Each hand
region beyond the wrist plane at `|X| > 1.03` has 5,216 triangles. Those
regions touch 25 and 29 shells, including 19 and 23 shells of 24 triangles
or fewer. Use those counts to measure detached hand patches while keeping
the main head chart and checking the full atlas for overlap.

### Split selected faces

In **Inspect > UV faces**, select part of a shell and choose **Split
Selected Faces…**. The preview cuts only welded UV edges between selected
and unselected faces. Each connected patch keeps its shape, size and
orientation. Existing splits and marked seams are preserved. Unselected
corners and shells already separate from their neighbors stay exactly
where they are, even when the selection covers most of a shell.

Check the new borders in both views. Patches move into free space in the
base tile when possible, otherwise to the right of the layout. A pin on
a moving patch blocks the whole edit. Cancel retains the selection.
Apply keeps the faces selected and records one Undo step. Texture pixels
stay in place, so the moved faces may show a different part of the texture.

### Split UV points and partial seams

In **Inspect**, use **Split points…** on shared UV points to give each
incident polygon its own copy. Keep the triangles inside each polygon
together. **Split edges…** opens a narrow gap along selected welded edges
without translating a whole patch. A run can end inside the shell. A tip
surrounded by connected faces stays together.

A lone edge with two closed tips cannot open by itself in per-corner UVs.
Preview one additional adjoining edge in that case and warn before Apply.
Select a second edge yourself to choose the direction. Prefer a straight
continuation and keep hidden diagonals intact. Never extend a longer run.

Move only split copies, using a small fraction of the local triangle height.
Keep pins, other UVs, the source geometry and saved seam marks untouched.
Check the actual rounded UVs for the exact new borders, winding and overlap.
Cancel keeps the selection. Apply records one Undo step. Use **Cut** for
full separation with rigid placement instead.

### Cut and stitch a UV layout

Apply a layout, then choose **UV edges** in the UV pane. Click an edge to
select it and Shift-click to add edges. Zoom and pan to reach smaller edges.
**Cut** separates the chart along selected interior edges that divide it into
parts. The part with the most faces stays in place. Detached parts keep their
size and move to free space in the base tile when available, or beside the
layout. The status bar reports placement outside the tile.

For **Stitch…**, select one UV border edge to hold its side fixed in the
initial preview. Fit the matching island to the two endpoints. Check the
join before applying. Cut and Stitch each record
one Undo step. Existing texture pixels stay in place and may appear on
different parts of the model after an edit.

### Stitch within one shell

A split can leave the two sides connected around a tip. In **UV edges**,
pick a side of the split in the UV pane or pick both copies on the model.
**Stitch…** closes exactly one edge. **Stitch chain…** follows both matching
sides to their tips. If one edge would also close an adjoining edge, use
the chain to preview the whole slit. Shift-select a continuous section to
limit the join.

**Hold A** and **Hold B** choose which side stays put. The labels sit on
the two faces beside the seam. A model pick can try the opposite hold if
a pin or another constraint blocks the first. With **Relax join** off, only split points on
the moving side can change. This fit skips shell placement and leaves
shared tips, pins and all other UVs exactly where they are.

Choose **Light**, **Medium** or **Strong** to ease stretch around the closed
slit. The held side and the weld stay fixed. Choose **Both sides** to
relax across the weld as well. **Off** restores the exact fitted slit.
**Apply UV layout** commits the preview in one undo step. **Cancel**
discards it.

Match source edges by the two local sets of welded UV corners at each
endpoint. Carry the selected side along the slit even when face indices
alternate. Stop at a shared tip. Reject conflicts with pins, changes to
other welds, flipped or collapsed triangles and overlaps involving any
changed triangle. Closing a slit preserves the chosen side’s current UVs.
Use Undo to restore the exact coordinates from before a split.

### Stitch a UV chain

In **UV edges**, click a seam between two shells on the model. Both UV
copies highlight. **Stitch…** previews just that edge. **Stitch chain…**
follows the matching border in both directions. Shift-click a continuous
run or double-click a border to limit the join to the picked edges.
Count each source edge once. Require both matching sides for the entire
run when picking pairs. Reject gaps, duplicate sides and mixed shell pairs.

When both sides are selected, prefer to hold the pinned shell fixed, then
the shell with more triangles. Break ties by lowest source face index.
Try the other direction before offering to move both shells. Preview the
joined edges, stretch and overlap before applying. Unrelated UV coordinates
must remain bit-for-bit identical.

To choose the preferred fixed side, select one border edge in the UV
pane and choose **Stitch chain…**. Follow the matching border in both directions.
Stop when either UV fan ends or the neighboring shell changes. To limit
the join, Shift-click a connected run on the same side before previewing.
The two sides must share source edges. A split at a common mesh vertex
does not connect two separate runs.

Fit the other shell to the exact border coordinates and its own pins.
Use an orientation-preserving similarity and distribute the residual
offsets harmonically. Relax free points on that shell with the join and
pins fixed. Check for flipped or collapsed triangles, accidental welds,
self-overlap and collisions with stationary UVs. If relaxation cannot fit,
try the unrelaxed alignment. For a short explicit run, the preview can
also ease apart the free ends of the opposite shell to avoid a crossing or
an unintended extra weld. This adjustment leaves the entire selected span
unchanged and skips a moving shell with pins.

For difficult curved borders, retry the moving shell using surface triangles
to balance local angles and texel density. Keep every joined point and pin
fixed. A folded initial fit can seed this solve but must never reach the
preview. Validate the rounded result against the original winding, exact
welds and the entire stationary layout before accepting it.

If only other UVs block a clean fit, **Stitch chain…** can preview a
translation of both shells together. A warning above the layout identifies
this move. The pair keeps its fitted size and orientation. Try free space
in the base tile first, then space to the right of the occupied UVs.
If rounding collapses a thin triangle or changes a weld, also try just
left of the base tile. Compute each translation from the original fit.
Pin either shell to prevent relocation. The fixed-side API remains available
as `stitch_chain`. The editor uses `preview_stitch` with `StitchMode::Chain` and reports
whether the proposed join requires relocation.

For one paired edge, **Stitch…** and **Align and merge…** have one more
option when both directions fail and translation cannot clear the overlap.
The preview can open the two shell outlines around the selected edge,
then relax their interiors and place them together. Check the outlines
and stretch when the preview warns that both shells will move. **Hold A**,
**Hold B** or a pin on either shell prevents this adjustment.

This search runs only on separate shells with at most 16,384 triangles
combined. It contracts angles around the edge midpoint and tests several
radial scales. The fit restores the combined UV area to within 0.01% and
limits the change in relative linear texel density between shells to a
factor of 1.5. Local texel density can change. Reject a fit that increases
the count of triangles with more than 2:1 directional stretch. Keep the
original failure diagnostic if no safe fit is found.

Check the final rounded coordinates again for overlap, orientation and
the exact requested welds. Reject unsafe results and incomplete collision
checks. If the pair is outside the tile, **Pack all** can arrange the
layout after applying the stitch.

Review the joined edges in cyan on both views. The UV pane labels the
original shells A and B. The orange badge marks the fixed shell. If both
shells move in the initial preview, neither badge is orange.

Choose **Hold A** or **Hold B** to fit the other shell to its original
border. Each change starts from the committed coordinates and uses the
exact same mesh edges. Pass the chosen run from `StitchPreview::borders`
to `preview_stitch_fixed`. A hold never swaps sides, grows the run, moves
a pin or translates the pair. If it fails, explain why and keep the last
valid preview. Disable Apply while fitting. Cancel discards the entire
preview, including any direction changes.

The stretch comparison covers the entire layout. Previous stretch shows
the count above 2:1 in the last successful preview. The stretch checkbox
compares the committed layout to the current preview. Joining a tight bend or closing a hole can increase
stretch, especially if every point is constrained. Cancel to try a shorter
run or the other side. **Apply UV layout** records one Undo step. Other
shells, stored seam marks, pin indices and texture pixels stay unchanged.
A later unwrap that uses the marks can split the border again.

### Stitch failure diagnostics

If **Stitch…** or **Stitch chain…** fails, look for the highlighted pin
or faces on the model and in the UV pane. The marks identify the source
of the conflict on the current layout. The rejected coordinates are never
applied. If **Hold A** or **Hold B** fails, keep the last valid preview.

- **Show pin** zooms to a point that would have to move. Try holding its
  shell fixed instead.
- **Moving face** and **Show blocker** frame the proposed moving face and
  the stationary face in its path. Try the opposite direction.
- If two faces of the joined shell would overlap, inspect **Show face A**
  and **Show face B** and try a shorter run. **Show face** locates a fold
  or a disconnected part of the selection.
- **Dismiss** clears the marks. Framing and dismissing leave UVs, pins,
  selection and undo history intact.

The preview worker reports one example using source triangle or corner
indices. It ignores overlap between stationary faces. If it cannot verify
a location, it gives advice without marking a guessed face. Discard stale
locations when the selection, target mesh, pins or UV layout change.

### Partial stitch suggestions

If a continuous chain fails because of a pin, fold or overlap, choose
**Find shorter stitch…**. The search runs in the background on request.
A preview shows the edges that would join in cyan and reports how many
would stay open. Check the held side, stretch and overlap. **Cancel**
leaves the layout untouched. **Apply UV layout** commits one undo step.
A failed search keeps the original diagnostic and selection.

The editor checks the whole chain first. For a model pick it tries both
directions. If the border has at least two edges and no branches,
`StitchMode::SuggestChain` can try shorter sections. It follows matching
UV corners on both sides, stopping at splits. A closed border starts at
a consistent pair of corners. Each direction samples up to nine lengths,
longest first. For each length it checks the ends and a section chosen
by how far both borders face outwards. This bounded search can miss a
fit. Select a specific run to try a different section.

Each candidate goes through the same stitch checks as an explicit run.
Only the requested edges in that section may weld. Pinned coordinates
and unrelated shells stay fixed. The same relocation warning applies
if the unpinned pair would move together.

### Continue Stitch

After applying a partial stitch, select both UV copies of every remaining
edge from the original run. Count source edges once. **Continue stitch…**
previews exactly that selection, even when only one edge remains. If the
join left two disconnected runs, select a run first. Keep the other run
available after applying the next stitch. Each Apply records one Undo step.

Carry the open runs through hold changes and relaxation. Track them by
source face and edge, never by UV proximity. Respect the original chain
limits, including explicit subranges and closed loops. Do not grow into
adjacent seams, retry automatically or release pins. Cancel leaves the
selection in place. A new manual selection replaces the continuation.

### Relax after Stitch

**Relax join** starts **Off**. In a Stitch or Stitch chain preview, choose
**Light**, **Medium** or **Strong** to relax near the weld. A held side
stays fixed. Choose **Both sides** to release the hold and let the welded
points move as a unit. This starts at Medium if relaxation was off. If
the fit already moves both shells together, choose a strength directly.
**Off** restores the exact unrelaxed fit. Choosing a new held side starts
a fresh fit with relaxation off.

The worker starts each adjustment from the same fit. Walk up to 12
triangle edges from the joined faces along UV connectivity. When holding a
side, start from both borders without crossing the new weld. Only relax
faces strictly closer to the moving border. This prevents the selection
from wrapping around a slit tip onto the held side of the same shell.
Keep pins, the perimeter of that band and all other UVs fixed. Run at most 4, 16 or
64 passes of the island relax solver. Check the rounded UVs for flips,
unintended seam changes and overlaps with both moving and stationary
faces. Keep the previous preview if checks are incomplete, the number of
stretch warnings rises or no points can move safely.

**Join stretch** compares warning counts across the whole layout before
and after relaxation. **Stretch** still compares the committed project to
the current preview. Check **Overlap** before applying the stitch and
relaxation together in one Undo step.

### Relax island interiors

**Relax UVs** in UV view reduces directional stretch in an applied layout.
The operation holds existing island borders and seam endpoints at their
current coordinates. It preserves every triangle's UV winding and leaves
collapsed faces and existing folds in place. Islands with no movable
interior points stay unchanged. The completed relaxation is one Undo step.

### Relax a selected region

With a UV layout applied, enable **Preview seam regions** and click a
region on the model in **Inspect**. Choose **Relax selected region…**.
The region can span several UV shells or cover only part of one. **Face
group borders** includes group boundaries when determining the region.
With region preview off, select one or more **UV shells** and choose
**Relax selected shells…** to use their faces directly.

The same fixed-border solver runs in both cases. Excluding a face
constrains the shared edge even within a continuous UV shell. Stored seam
marks, including loose ends, constrain both sides. Pinned points hold
their entire UV corner fan. The edit keeps the existing layout, with no
new cuts or packing. If no interior point can improve, leave UVs and
history alone.

**Selected stretch** counts triangles above 2:1 directional stretch
in the selection before and after relaxing. **Overlap** still covers
the full layout. **Apply UV layout** records one Undo step. **Cancel**
discards the preview. **Relax UVs** remains the whole-layout command.

### Re-unwrap a selected island

Select an island in the UV pane or pick it on the model. **Re-unwrap island**
flattens only its faces and uses any existing seam marks within that selection.
Curved regions can produce multiple charts. Fit the resulting charts near the
original position when they clear the surrounding UVs. Otherwise use free
space in the base tile or place them beside the atlas and flag that placement
in the status bar. UV coordinates outside the selection stay in place, and
the completed re-unwrap is one Undo step.

### Advanced UV pinning

In Inspect, use **Pins…** to pin (P), unpin (Alt+P) or invert pins on the
current selection. **Pin borders** pins only selected points on an open UV
border, including cuts. **Select pinned** (Shift+P) switches to UV points
and replaces the selection with the active piece's pinned points. Shortcuts
apply while the pointer is over the UV pane. **Clear pins** acts on the
whole piece. The single-click **UV pins** tool remains available.

**Hide pin markers** hides the green dots without changing the constraints.
The individual pin tool always shows the markers. Selected pinned UV points
have a green ring so the selection color remains visible.

Resolve selected points, edge endpoints, polygon corners and whole shells
to connected UV points. Treat a point as pinned if any of its corners is
pinned. Pin all its corners together or unpin them together, leaving other
seam copies and unrelated corner records untouched. A batch changes only
pin metadata in one undo step. Repeating an edit with no change adds no
history. Keep the existing project format and each layout tool's pin rules.

### Pin UV points

Choose **UV pins** in the UV pane and click a UV point to pin or unpin it.
A pin holds a connected UV vertex, including its corners on neighboring
faces. A copy across a seam can be pinned separately. Pins save with the
project, and pin changes can be undone. **Clear pins** clears the active
piece's pins.

Relax holds pins along with island borders. When re-unwrapping, fit rebuilt
charts to their pins and distribute the remaining adjustment over unpinned
points. If the constraints would collapse, fold, or overlap the rebuilt
layout, report the conflict and keep the saved layout available.

### Average Island Scale

Use **Paint → UV view → Average Island Scale…** to match the average texture
detail per unit of surface across **Selected shells** or **All shells**.
Select at least two shells in UV shells mode for the selected commands.
A pin anywhere in a shell locks the entire shell and excludes it from the
target. Unselected shells and unmapped faces keep their original coordinates.

For each eligible shell, sum absolute UV triangle areas and corresponding
3D triangle areas in model space. Its linear density is the square root of
UV area divided by surface area, in tiles per model unit. The target uses
the totals over all eligible shells. Scale uniformly by target divided by
current density about each shell's UV area centroid. This preserves the
combined UV area and the shape of each shell, including mirrored shells.
A spread within 0.02% of equal is already matched for in-place scaling.

The preview shows the highest divided by the lowest eligible density before
and after scaling. A spread of 1× means equal shell averages. Stretch and
overlap counts cover the whole layout. Enlarging a shell in place may
overlap another shell or cross a tile edge. Choose **Scale and pack selected**
or **Scale and pack all** to fit the same movable shells into the base tile
with a common packing scale. Fixed UVs act as obstacles. Packing cannot
repair self-overlap inside a shell. If no safe placement fits, the command
leaves the layout unchanged. Cancel to discard the preview or apply it in
one undoable step.

### Pack existing UV islands

In **Paint → UV view**, **Pack all** fits the existing shells into the
0–1 tile. **Pack selected** works on whole selected shells and treats
unselected triangles as fixed obstacles. Both commands use translation,
quarter turns and a common positive scale. With other shells fixed, keep
the selected scale at or below its original size. Pins travel with their
shells, as they do during a manual transform. Preserve seams, winding,
relative shell sizes and unmapped faces. Each successful pack is one
undoable edit.

In **Inspect → UV shells**, **Advanced pack…** previews a layout before
committing. Set **Texture size** to the width of a square texture (64–16,384 pixels). **Spacing**
is the minimum distance in pixels from a moved shell to another shell or
the edge of the tile. The default 8 pixels at 2048 × 2048 means a gap of
8/2048 UV units. This setting does not resize a texture. Allow zero for
no requested gutter. Leave a small numerical margin for UV rounding.

Choose **Preview all** or select whole shells and choose **Preview
selected**. A single pinned point fixes its whole shell, even if selected.
**Lock orientation** prevents quarter turns. **Keep scale** preserves
texel density at 1:1. With both on, only translation is allowed. If the
search cannot find a safe fit, keep the source layout and report the
failure. Never silently reduce spacing or unlock scale.

The cyan rectangle marks the inner tile margin. Check the shell counts,
turns, scale, stretch and overlap, then choose **Apply UV layout** for
one undoable edit. **Cancel** keeps the original UVs and selection.

Use conservative padded rectangles and a bounded search for free space.
If no safe placement fits, leave the layout unchanged. Packing separates
shells but cannot unfold self-overlap or separate two fixed shells.

### Align and straighten UVs

In **Inspect**, select **UV points** or **UV edges**. **Horizontal**
sets V to the mean of the selected UV points. **Vertical** does the same
for U. Count each welded UV point once. A selected pin sets the target
coordinate. If selected pins disagree along that axis, leave the layout
unchanged.

**Straighten** follows an open row of three or more UV points. Select the
edges explicitly or select their points to infer the row from polygon
edges. Internal triangulation diagonals do not connect a point selection.
Keep endpoints and pins fixed. Between consecutive anchors, place points
on the straight segment in proportion to the original UV edge lengths.
Separate open rows can be straightened together. Reject ambiguous
branches, isolated points and closed loops.

Each command keeps the selection, moves only the selected UV copies and
records one Undo step. Reject the entire edit on a flip, collapse, seam
change, overlap involving a moved triangle or incomplete collision check.

### Merge UV points

In **Inspect > UV points**, select two or more points. Picking a seam
vertex on the model selects its corresponding UV copies. Switch from
**UV edges** to **UV points** to work with the selected endpoints.

- **At center…** uses the mean of the selected points. Each connected UV
  point counts once, independent of how many faces share it.
- **At cursor…** uses the crosshair. Right-click in the UV canvas to place
  it without changing the selection, or enter U and V directly.
- **By distance…** groups only selected points within the UV distance of
  a seed. Visit points in corner order and choose the nearest existing
  seed within range. This keeps a chain of close neighbors from bridging
  a wider gap. Each group uses its own mean. Singletons stay put.
- **Merge matching…** groups selected UV copies by mesh vertex. For
  example, select a border in **UV edges**, use **Select… → Select matching
  seam**, then switch to **UV points**. Both ends of each edge can now
  meet their own counterparts in one preview. Each selected copy counts
  once at a junction. A pin anchors only the group it belongs to. A lone
  selected copy stays put even if other copies exist outside the selection.

Merge matching moves only
the selected points. If any group would flip or collapse a triangle or
move a pin, the entire operation stops.

Each mode opens a preview in the UV pane and on the model. Cyan dots mark
the destinations of points that would move. A distance group with only one
point has no marker. Compare stretch and overlap counts for the whole
layout and toggle their highlights before applying. Counts are triangles,
not pairs of faces. If either overlap search reaches its limit, treat the
result as incomplete. An increase is a warning and does not block Apply.

For distant shells, use **Align and merge…** in **UV points**. Pick both
ends of an edge or a continuous row of border points, then use **Select…
→ Select matching seam** to add their copies. Keep exactly two copies of
each vertex selected. One pair alone cannot determine rotation.

The [Stitch preview](#stitch-a-uv-chain) fits the shells to the selected
border. A single edge stays a single edge. Check the highlighted sides,
stretch and overlap. A warning appears if both shells need to move to find
space. Pins and unrelated shells stay fixed. Choose **Hold A** or **Hold B**
to try a specific anchor. If the fit fails, adjust the selection or move
the shells. **Cancel** keeps the point selection. **Apply UV layout**
commits one undoable edit and leaves marked seams intact.

**Apply UV layout** commits the displayed coordinates in one Undo step.
**Cancel** keeps the original UVs and point selection. To try another mode,
cursor position or distance, cancel and preview again.

A pin anchors its group. Conflicting pins, a conflicting cursor target,
or any collapsed or flipped triangle cancel the entire edit. Unselected
coordinates, marked seams and the mesh stay unchanged. Merge updates
per-corner UVs in one Undo step. Both ends of a shared mesh edge must
match to join shells. Unrelated vertices can share a UV position without
becoming connected. A merge can increase stretch or introduce overlap.
Check texture placement after moving UVs.

### UV snapping

In **Inspect**, activate **Move** (W) and open **Snap…**. Start with
snapping off. Snap a single UV point directly. For multiple points,
edges, faces or shells, translate the selection by its bounding box
center so all selected UVs keep their relative spacing. U and V arrows
adjust only their own coordinate. The center grip moves both.

- **Pixel corners** and **Pixel centers** use the chosen texture width
  and height. **Grid** uses equal subdivisions of each UV tile.
- **Cursor** uses the Merge cursor. Right-click the UV pane to place it.
- **UV point** targets a mapped point outside the selection, including
  a pinned point or the matching point on another shell.

Drag near a point or cursor to attract the center within 12 screen points.
A ring marks an acquired target. **Snap now** aligns directly without the
distance limit. Grid lines appear when the spacing is at least six screen
points. Pixel centers are halfway between the pixel boundaries. To keep
thin triangles intact, whole shells use a common translation rounded to
the nearest single-precision step near the edge of the unit tile.
Numeric offsets remain explicit. A selected pin blocks the move while
snapping is active. Reject collapsed or
flipped triangles. Escape cancels a drag. A completed move uses one Undo
step. Check for overlap after moving, as with other manual transforms.

### Transform UV components

In Inspect, use **W** to move, **E** to scale and **R** to rotate UVs.
These follow the single-key tools preset and work after picking on the
model or in the UV pane. Keep keyboard focus in numeric fields while typing.
The selection bounds determine the pivot.

Drag an arrow to move along U or V, or its center grip to move freely.
Drag an end box to scale along one axis, or the center box to scale evenly.
Drag the rotation ring to turn around the pivot. Enter precise values and
choose **Transform** for numeric edits. Only a press on a handle starts a
transform. Clicking or dragging elsewhere still selects UVs. Shift adds and
Ctrl/Cmd removes, even on a handle. Crossing a handle mid-drag never
changes a selection gesture into a transform.

The transform carries the selection's UV pins with it. Surrounding UV
coordinates stay fixed. Release the drag to record one Undo step. The UV pane
keeps its framing and shows the drop while the layout updates. Press Escape
during the drag to cancel it. Manual edits can flip UV triangles. The status
bar reports flips and placement outside the base tile, and an edit that
collapses a triangle is rejected.

## Paintable layer masks

In **Paint > Texture paint > Texture layers**, select a Paint or Fill
layer and click **Add mask**. Brush on the model with **Hide** or **Reveal**.
Size and Strength control the brush, and partial strokes blend gradually.
Use **Layer color** to resume color editing. **Remove mask** restores the
layer's full coverage at its current opacity.

The mask multiplies the layer's opacity and paint coverage. It saves as
one coverage byte per texel in `PLAY` v2. Files without masks use v1.
Older readers load the composited texture from `PTEX`. The viewport
previews mask strokes as you paint, and the committed result is available
in Presentation and PNG export. Adding or removing a mask and each stroke
can be undone.

## Projection paint

Open **Paint > Texture paint > Projection paint** with a visible piece
that has UVs. Choose a visible Paint layer, or start with an empty stack
to create one when you apply. Choose **Base color**, **Roughness**, or
**Metallic** in the Paint toolbar. Use the current color or **Value**
along with size, strength, and pen pressure. The brush projects from the current camera
across UV seams, previews every stroke, and respects the sculpt mask and
visible occluders. No stencil image is required.

Drag empty space to orbit, or use your usual pan and zoom controls. The
draft stays visible while the brush prepares the new view. Once it is
ready, start the next stroke on the visible surface of the active piece.
Switch channels between strokes to keep working in the same draft.
Each channel keeps its own paint coverage.

In the Texture layers panel, **Apply** writes the strokes from every view
and channel to the editable Paint layer in one Undo step. **Cancel** or Escape
discards the draft. Apply before switching the target piece or layer.
Saving the project during a draft saves the committed texture.

The first pass uses a single active piece, a single viewport, and the same
single-tile UV and triangle limits as projected stencils. The worker
reuses the source geometry and refreshes the screen bins after the view
settles. The brush sweeps between pointer events and pads UV gutters
by one texel. Overlapping UVs share pixels.

## Projected stencils

In **Paint > Texture paint > Stencil**, load a PNG or JPEG. Position
the image in the current view with **Horizontal**, **Vertical**, **Scale**,
**Rotation**, and the flip controls. **Overlay opacity** adjusts the guide.

Choose **Base color**, **Roughness**, or **Metallic** in the texture paint
toolbar. For a material channel, **Image channel** reads **Brightness** from
a grayscale image or a single **Red**, **Green**, or **Blue** component
from a packed image. The selected value ranges from 0 at black to 1 at white.
Image alpha controls opacity. For a packed glTF texture, use **Green** for
roughness and **Blue** for metallic. The image keeps its placement when you
switch channels.

**Preview stamp** shows the projected result on the model. **Apply** writes
it to the selected visible Paint layer, or creates a Paint layer if the
piece has no layers. **Cancel** discards the preview. **Brush through**
prepares the same projection and lets you brush parts of it onto the
layer using the current size and strength. An applied stamp or each
brush stroke is one Undo step. Prepare a fresh projection after changing
the view, mesh, target layer, or source or destination channel. The stencil image is a session tool and the
applied paint saves in the same layer stack as other texture paint.

A worker maps per-corner UV texels into the view, tests depth against the
scene's visible piece triangles, and samples the image with alpha. The
projection respects hidden faces and the sculpt mask. Separate UV charts
receive paint across a seam, with one texel of padding for texture filtering. Overlapping UVs share pixels. This slice uses
one viewport, the existing single-tile texture limits, and a one-million
triangle budget across the visible pieces. Projection uses piece meshes
and their face visibility for occlusion.

## Image-driven vertex paint

In **Paint > Vertex color**, choose **Load paint image…** for a PNG or JPEG
and drag the Stamp gesture to size and rotate it on the mesh. The image
supplies RGB and opacity in the brush frame. Its opacity combines with the
brush alpha, falloff, pressure, strength, sculpt mask, and face visibility.

Each stamp takes one Undo step and saves its result as ordinary vertex
colors. Detail depends on vertex density. The loaded image is available
during the session, and a stroke recipe does not embed its pixels.
Layered image projection into a UV texture remains available under
**Texture paint > Stencil**. [Beta #89](https://github.com/crisprintsstuff/OxyBrush-Beta/issues/89)

## Texture retouching

In **Paint > Texture paint > Texture layers**, select **Eyedropper**
and click the model to sample its composited base color and return to
Paint. **Clone** starts with a source click, then copies from the
composited texture into the selected visible Paint layer. Use **Pick new
source** to place a different anchor. The UV offset is determined by the
source and the start of each stroke. Each stroke samples the texture as
it looked when that stroke began.

**Blur** softens color on the selected visible Paint layer using nearby
texels and preserves its existing coverage and layer mask. Transparent
neighbors contribute no color. Both brushes use the usual size,
strength, sculpt mask, and face visibility. The tools work in the
single UV tile using texture coordinates. Leave UV gutters between
islands to keep their neighboring texels separate.

The eyedropper and source pick leave the project untouched. Clone and
Blur preview during the stroke, apply as one Undo step, and save with
the existing texture layers.

## Layer masks from sculpt detail

Under **Paint > Texture paint > Texture layers**, choose **Mask from…**
on a visible Paint or Fill layer. **Sculpt mask** reveals areas protected
by the current sculpt mask, including its soft edges. **Face group…**
lets you click a visible face to reveal its entire visible group. Choose
**Cavities** for concave details or **Peaks** for convex ridges. The same
curvature calculation drives the corresponding sculpt mask commands.

A worker transfers coverage into the current single UV tile. Hidden faces
contribute zero, and overlapping UVs share the highest coverage at a
texel. One texel of gutter padding keeps chart edges visible when filtered.
The viewport previews the result while you orbit the model. **Apply**
sets the editable mask as one Undo step. If the layer already has a mask,
**Replace mask** commits the preview over it. **Cancel** discards the
preview. Use **Hide** and **Reveal** to refine the applied mask. The
layer saves with the existing paint stack.

For a dry-brush highlight, add a light Fill layer, choose **Peaks**, and
adjust the layer opacity after applying.

## Bake vertex color to a Paint layer

After unwrapping a vertex-painted piece, open **Paint > Texture paint >
Texture layers** and click **Bake vertex color…**. A worker transfers the
visible surface colors to the current UV tile, previews a new **Vertex bake**
Paint layer, and pads its chart edges by one texel. The bake uses the current
stack resolution or starts a 1024 × 1024 map. Overlapping UVs share the
first visible face's color at each texel.

**Apply bake** adds the layer over the existing stack in one Undo step.
You can paint or mask the new layer, save it in the project, or export the
composited base color PNG. The original colors are still editable in
**Vertex color** mode. While the stack includes a baked layer, texture
preview and path-traced Presentation use the stack for color without
adding the source vertex tint. Removing the last baked layer restores the tint.

## Roughness and metallic

In **Paint > Texture paint**, select **Roughness** or **Metallic** beside
**Texture layers**. Set a brush **Value** from 0 to 1. Paint on a visible
Paint layer, or use **Add fill** to cover the UV tile with that value.
On a selected Fill layer, **Use brush value** sets the current channel.
One layer can contain all three channels with independent paint coverage
and shared visibility, opacity, order, and mask. Stack a low-roughness,
high-metallic Fill over matte paint and use **Mask from > Peaks** to reveal
it on raised details.

The Paint viewport lights the active material with the viewport light rig
or the default studio rig. Path-traced Presentation uses the flattened
roughness and metallic values. In **Texture layers**, **Export metallic-roughness PNG…** writes a
linear RGB map with roughness in green and metallic in blue.

The first material channel captures the piece’s roughness and metallic
sliders and any imported factor map as the layer stack’s base. Removing
the last material channel restores the original map. A versioned optional
project section stores the editable channels and shared masks. Previous
Beta builds can open the project and read flattened maps, with the older
factor-map interpretation for roughness and metallic. Stencil and retouch
tools operate on base color.

Workflow references include [TextureCraft’s paint and stencil guide](https://craft.wiki/apps/texturecraft/workflows/)
and [UvCraft’s linked view and UV quality controls](https://github.com/RafaelMendes1407/UvCraft/blob/main/docs/user-guide.md).

### Live Unwrap

In **UV view > Inspect**, enable **Live Unwrap** to reshape existing UVs
while moving, scaling or rotating points, edges or faces. The option starts
off. Unpinned selected points follow the gizmo exactly. Other points within
four triangle rings can relax to reduce directional stretch. Pins, unselected
shell borders, marked seams and the outer edge of the neighborhood constrain
the solve. Whole shells retain rigid transform behavior, with pinned shells
protected while the option is enabled.

Always solve from the committed layout. Show the result in the UV pane and
on the model without rewriting the mesh during the drag. Skip superseded
pointer positions. Escape cancels. On release, check connectivity, winding
and overlap against the complete piece before recording one undo step.
No automatic cuts, packing or project format changes.

### Constrain to Image Bounds

The constraint starts off for multi-tile layouts. Clamp a Move as a unit after
snapping, including numeric moves. Reject rotations or scales that leave
the tile. Return the pointer to a valid position to resume. Keep selected
pins fixed by blocking a constrained transform that includes them. Live
Unwrap still filters pins before moving a mixed selection. Validate every
changed coordinate, including relaxed neighbors, again before committing.
Unchanged corners in other tiles are exempt.

### Flip UVs

Flip U reflects left to right and Flip V reflects bottom to top around the
transform pivot. The initial pivot is the selection center. Flip is an
explicit reflection, so inverted UV winding is expected and reported.
Pins block the operation. Check for overlap after mirroring. Reject a
collapse or unintended seam weld and respect Constrain to Image Bounds.
One Undo restores the entire selection. Live Unwrap is for dragging and
does not relax a reflection.

### UV transform pivots

Scale, Rotate and Flip use the chosen origin. Right-click the UV pane to
position the cursor. Active uses the most recent single pick still selected,
falling back to the selection center after ambiguous picks. Individual
origins use a separate bounding-box center for the selected part of each
UV shell. The common gizmo controls the amount. Translation keeps the whole
selection together. Individual rotation and scale use rigid transforms
without Live Unwrap relaxation. Check bounds on the resulting coordinates.

### Round UVs to pixels

Width and height share settings with Move snapping. Round each welded
point independently, including negative tiles. At a pixel boundary,
choose the center in the positive direction. With bounds enabled, use
the nearest center inside the base tile. Preserve unrelated UVs. Reject
collapsed triangles, flipped winding, unintended welds and pinned
selections. This is a single undoable edit and never repacks shells.

### Grow and shrink UV selection

Grow includes neighboring components. Shrink removes selected components
adjacent to unselected ones. Points follow polygon edges, edges meet at
a welded UV point and faces share a UV edge. Stop at UV cuts. Coincident
coordinates alone never connect shells. Whole shells have no further UV
neighbors. Selection commands do not edit geometry, pins or history.

### UV shell visibility

Act on the complete UV shells touched by the selection, even in point,
edge or face mode. Hidden shells are excluded from UV picking, snapping,
Select all and overlays in the UV pane. The model stays visible for context.
Visibility is temporary, separate from mesh visibility and selection history.
Whole-piece operations and diagnostics still cover the entire layout.
Reveal hidden shells when UV connectivity changes or the layout reloads.

### Proportional UV editing

Move, Scale or Rotate UV points, edges and faces using a radius of 1–24
connected edge rings. Smooth, Linear and Sharp profiles reach zero just
beyond the chosen ring count. Propagate along polygon edges, stopping at
pins and UV cuts. Hidden and unrelated shells stay unchanged. Preview
against the original layout in both views, then commit once or cancel.
Reject flipped or collapsed triangles and accidental welds. Check for
overlap after the edit. Live Unwrap and proportional editing are alternate
neighbor treatments. Shell transforms and individual-origin rotation or
scaling remain rigid.

### Compact UV toolbar

Edit keeps component selection, pins, transforms and tools for the
current component together. Layout shows projection, packing and unwrap
commands. Seams shows marking, waypoints and region preview. Return to
Inspect and close the seam region preview before changing groups.
Expand restores the full toolbar. Layout previews always expose Apply
and Cancel. The choice is temporary view state. Changing tool groups
does not modify the piece or its history.

### Inspect UV winding

Open **UV checks → Winding** to review orientation on the model and in the UV view. Orange triangles run opposite the dominant winding within their shell. Blue triangles follow a clockwise shell. Mirroring a whole shell can be deliberate. Use **Select opposite** or **Select mirrored** to select the matching polygons. Shift adds and Ctrl/Cmd removes.

Determine the dominant winding by summing signed UV areas per connected shell. Equal opposing areas use counterclockwise as the reference. Skip unmapped and zero-area triangles. Counts describe triangles, while selection expands to whole faces. The check leaves pins, UV coordinates and seams unchanged. Use Overlap separately to find intersections with consistent winding.
