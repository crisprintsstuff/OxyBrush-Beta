# RFC 0044 — OxyRemesh (field-aligned automatic retopology)

- **Status:** Flow guides and preview available in Beta; Phase 4 extraction improvements in progress
- **Issue:** [#529](https://github.com/crisprintsstuff/OxyBrush/issues/529) (Autoremesher request)
- **Name in UI:** **OxyRemesh** (OxyBrush product name for field-aligned remesh)

## Problem

Voxel remesh and quadric decimation rebuild density, but they do not
produce clean, feature-aligned quads for animation, UVs or subdivision.
Manual retopology ([RFC 0012](0012-retopology.md)) is the right tool for
eyes and joints; artists also want a one-shot automatic pass that turns a
dense sculpt into a lighter, mostly-quad mesh that follows the form.

The roadmap names the Instant Meshes and QuadriFlow research line. The
[Autoremesher request](https://github.com/crisprintsstuff/OxyBrush/issues/529)
references an MIT-licensed desktop tool built on C++ libraries such as
Geogram and libigl. OxyRemesh implements the pipeline in Rust and follows
the workspace's rules for compatible source licenses and dependencies.
The original field-aligned implementation drew on the published Instant
Meshes paper. [Clean-room log](../CLEAN_ROOM.md)

## Decision

Add **Mesh > OxyRemesh** (command palette too): a background job that
replaces the active piece with a field-aligned remesh, one undo step.

### Algorithm (Phase 1)

Implement the **Instant Field-Aligned Meshes** pipeline
(Jakob, Tarini, Panozzo, Sorkine-Hornung, SIGGRAPH Asia 2015) in
`oxy-topo`, from the paper’s local smoothing description:

1. **Graph** from the input triangle mesh (vertex positions, normals, 1-ring).
2. **Orientation field** (4-RoSy for quads): extrinsic Gauss–Seidel with
   nested brute-force integer rotations (paper §3.2).
3. **Position field** (4-PoSy): extrinsic GS with integer translations and
   lattice rounding to target edge length ρ (paper §3.3).
4. **Multiresolution hierarchy** by area-weighted vertex clustering
   (paper §3.5) so GS escapes poor local minima.
5. **Extraction**: collapse zero-jump clusters, keep unit-jump edges as the
   output graph, walk faces (paper §3.8).
6. **Phase 2 post-pass**: Catmull–Clark *topology* (face + edge midpoints,
   no smoothing) so every polygon becomes quads; snap vertices onto the
   source; `transfer_attributes` for color / mask / groups; crease edges
   get higher weight and orientation pull during GS.

Controls:

| Control | Meaning |
|---|---|
| Target faces | Approximate face count (sets ρ from surface area; accounts for pure-quad split) |
| Sharp angle | Dihedral threshold for crease normals (degrees) |
| Extrinsic | Prefer embedding-space smoothness (default on) |
| Pure quad | Split every extracted polygon into quads (default on) |
| Transfer attributes | Carry paint, mask and face groups (default on) |
| Snap to surface | Project result onto the source mesh (default on) |
| Adaptivity | 0..1 denser quads at tight bends and around thin parts of closed meshes |
| Use mask for density | Use the sculpt mask as a local density request |
| Anisotropy | 0..1 stretch cells along the orientation field (Phase 3) |
| Guide from last stroke | Soft orientation constraints from the last freehand stroke |
| Attract poles to mask | Soft singularity attractor at the mask centroid |

### Flow guides and quad preview

Open **Mesh > OxyRemesh flow guides…** and select **Draw guides**.
Draw several strokes where the quad edges should follow the form. With
**Edit points** selected, drag the visible control points along the
surface. Select a guide in the list to highlight it or delete it.
A draft supports 16 guides with up to 64 points each. Guides live in the
open draft and are discarded when it closes.

Each segment contributes a soft tangent constraint to the same
orientation solve used by the last-stroke guide. Capturing a guide raycasts
the active source and stores the path in the draft. Drawing stops at a gap
in the picked surface.
Guides and the last-stroke shortcut have separate workflows.

Set the target face count and choose **Preview**. The background job
uses the current guides and the source mesh. Switch between **Original**
and **Quad flow**, and orbit to check the result. The preview displays
quad edges. If an independent seam fit fails, a closed shell that can
be sampled from its center can use **Radial guide charts**. Six charts
share the same integer grid vertices at every seam. The guides fit one
orientation together before the grid is sampled on the original surface.
This path requires consistent guides on one side of the shell and checks
sampled surface coverage. For other closed surfaces OxyRemesh can simplify
the source and pair neighboring triangles along the guides. Hints spread over connected edges and stop at sharp creases.
When projection would flip a face near a sharp rim, OxyRemesh shortens the
projection steps at its corners and checks the result again. The paired
mesh must retain its orientation and sampled surface coverage. On closed,
connected pieces with guides, every candidate must preserve the Euler
characteristic, which fixes the number of through-holes.
The preview labels this route **Paired faces along guides**. When a standalone
all-quad rebuild asks for more faces than the source has triangles, a first
paired cage that misses the target by more than five percent can try an
adjusted cage size. Keep the closer valid result. A **Voxel
fallback** result follows the voxel grid and skips the guides. Hover over
a recovery label for the field extractor's reason. Changes to the guides or
target invalidate the preview.

The result shows the actual quad and triangle counts alongside the requested
face count. The guide list reports the sampled percentage of each guide with
a nearby output edge pointing along it. Sharp edge coverage samples interior
creases at the **Sharp angle** setting and looks for nearby sharp output edges.
**Show missed sharp edges** highlights missed sections on the **Original**
view. The comparison uses polygon edges, including the edges of standalone
triangles. The samples estimate local alignment.

Turn on **Show junctions** in **Quad flow** to see where polygon rows
branch or end. Circles mark interior vertices with three polygon edges.
Diamonds mark vertices with five or more. The percentage is the share of
preview vertices with either kind of interior junction. Compare the percentage
across face targets alongside the method label and guide alignment. Dense
results show a sample of the markers.

With two open guides on the same curved area, enable **Fit grid between
guides** to try a shared quad grid. OxyRemesh fits a four-sided boundary
around the guides, using the guide ends to start the two connecting sides.
Opposite sides need matching edge counts. The grid shares its perimeter
with the surrounding cage and projects its interior points onto the source.
The preview checks face count, surface coverage, orientation, and topology.
If the grid cannot be fitted, the preview reports that and keeps the regular
remesh available.

**Apply** replaces the piece with the displayed result and creates one
Undo step. **Cancel** discards the draft. The existing **OxyRemesh**
command still runs a remesh directly. In SDF Modeling, **Bake + flow
guides…** opens the guide draft on a separate baked piece. The remesher
can fit guides to that contour first when its triangle count is within
eight times the face target. This avoids another voxel resampling pass
when the first fit succeeds and limits the extra solve on dense bakes.

### Planar box charts

At even density, a closed rectangular solid can be charted directly. Verify
six outward-facing planes and complete coverage of each side in the
solid's local frame. Choose one spacing across the three dimensions,
then share integer grid vertices along adjoining sides. This keeps flat
faces and straight creases on rotated boxes and thin slabs. Flow guides,
painted density, and deformed or beveled boxes use the general solver.

### Lock edge loops

Draw a guide around an area and finish near its starting point. Select that
guide and choose **Lock as edge loop**. Repeat on another area of the same
mesh, such as the other eyelid. Each guide keeps its own lock as you select
and edit the others. The remaining guides steer the overall flow.

**Preview** highlights each fitted edge row in **Quad flow** and reports the
result for each locked guide. A guide that crosses or overlaps another
locked guide needs to be moved or unlocked. For a missed loop, edit its
shape, raise the face target, or choose **Unlock edge loop**, then preview
again. **Apply** requires a separate closed row for every locked guide and
commits the whole cage in one Undo step.

The fitter searches existing polygon edges near each guide in arc-length
order. The rows use distinct vertices. The worker projects the vertices
onto the source and checks coverage and neighboring triangle orientations.
If a nearby guide has already claimed a suitable row, the worker retries
with missed guides first. The overlap tolerance is capped by the requested
face spacing so a coarse first cage can still be rebuilt around separate guides.

If the first cage misses, OxyRemesh can rebuild a closed, connected source
of up to 120,000 triangles around all the reserved rows at the same face
target. Before fixing the rows, it contracts short consecutive edges
when the replacement still follows the guide. It also keeps samples of nearby sharp source creases
and their corners during cage reduction. After splitting the cage into
quads, it redistributes nearby vertices along the source, aligns creases
with sharp source edges and chooses the diagonal of warped quads to reduce
shading pinches. Each fitted row stays fixed. When coarsening fails the
geometry checks, OxyRemesh can still try the original denser row.
The result must stay near the face target, cover the source surface, and
keep the same number of through-holes. Very small loops or tightly spaced
guides may need a denser result.

### Size around thin parts

Raise **Adaptivity** in the flow-guide window or in **Topology > OxyRemesh
options** to give tight bends and narrow parts more faces. For painted
density, paint a sculpt mask before opening the window and enable **Use mask
for density**. Higher mask weights request smaller quads. The mask remains
editable on the source and transfers with other attributes when applying.
Either setting invalidates an existing preview.

With Adaptivity on, sample inward rays on the original closed surface.
The closest opposing wall gives a local thickness estimate before any
voxel resampling. Try a source fit when the input is small enough and a
thin feature or painted density needs it. Increase the voxel sampling
resolution within the existing limits when the thin parts need more cells.
Use the distance, curvature, and painted weights to normalize local
lattice frequencies to the face budget. Recoveries that simplify a mesh
prioritize retaining triangles in the same regions, then check that
connected closed sources keep their opening count. Radial chart recovery
can still supply an evenly spaced result when these attempts fail.

### Placement

- Algorithm in **`oxy-topo`** (`auto_retopo` module): GPU-free, pure Rust,
  same crate as voxel remesh / decimate.
- App: `Editor::oxyremesh_active` via `start_job`, like remesh.
- Do **not** link Autoremesher, Geogram, libigl, Instant Meshes binaries, or
  any GPL solver.

### Naming

UI and docs say **OxyRemesh**. The algorithm module is `oxy_topo::auto_retopo`
(Instant Meshes paper). Autoremesher may be named only when identifying the
issue request or comparing features (same rule as ZBrush format mentions).

## Non-goals (through Phase 3)

- Full interactive field-paint brush tool (Phase 3 uses last-stroke guide + mask attractor)
- Point-cloud input
- Matching Autoremesher’s CLI flag set 1:1
- Full Catmull–Clark *smoothing* (Phase 2 only uses CC connectivity)
- QuadriFlow solver (still a research option)

## Phases

| Phase | Ships |
|---|---|
| **1** | Background OxyRemesh job; field pipeline; quad-dominant extraction; unit tests; CLEAN_ROOM + ROADMAP |
| **2** | Pure-quad post-pass; attribute projection + surface snap; crease-weighted GS; `oxyremesh_timing` example |
| **3** | Orientation stroke constraints (guide from last stroke); singularity attractor (mask centroid); adaptivity / anisotropy knobs under Topology > OxyRemesh |
| **3b** | Extraction hardening (#551): face-walk edge commit, paper §3.8 low-support filter, keep-largest floater strip |
| **4** | Autoremesher-standard path (MIT): isotropic resample (default on), dual-extract hole fill / non-manifold / short-edge cleanup + seal fallback, isoline quad extract (gated until coverage is good), global UV/frame parameterization (pure-Rust MIQP, no Eigen — still open). Refuse open surfaces on closed inputs when seal cannot close. |

The isoline extractor accepts per-corner UVs and splits each isoline at
interior integer crossings before welding the graph. For independent charts,
both endpoints of every shared edge must agree under a single quarter turn
and integer translation. That gives future solvers an extraction contract
to test on open and closed fixtures. The first field fit combs equivalent
quarter turns along the vertex graph. It rejects any edge that still needs a
different quarter turn after combing and relaxes a least-squares fit of UV
edge differences. Triangle charts use integer offsets of those shared
coordinates. This uncut fit applies to open inputs when the charts are
unfolded and pass the face-count and boundary checks. The cut-chart path below
also tests closed inputs.

The cut-topology builder splits triangle corner fans at designated interior
edges and pairs the resulting UV endpoints by source vertex. This gives the
next solver separate variables on either side of a cut without changing the
sculpt mesh. The preparation stage seeds these cuts from residual quarter turns on
interior edges after combing. A spanning forest of the remaining face adjacencies keeps each chart a
disk. This can add more cuts than a shortest-cut method. A seam fit now enforces supplied integer translations and quarter turns
on the cut vertices. It projects an initial UV estimate onto the shared
constraints and rejects inconsistent cycles. An automatic first pass now chooses the quarter turn and rounded offset
with the least squared error at the two seam endpoints. When independent rounding disagrees around a loop, a second pass
starts with the closest transitions and adjusts a closing offset by up
to one grid cell to agree with the joins already made. The same shift
has to serve both endpoints. When neighboring loops disagree, a bounded
search can route a cell of translation across their shared seams. Each shift
changes both endpoints in their own quarter-turn frame. The exact fit checks
every cycle after routing, including cycles that pin a pole. The cut mesh
gets its initial coordinates from the orientation field. Fitted
charts enter isoline extraction when seam constraints agree and the UVs
are unfolded. Closed inputs require a boundary-free candidate. On the 32-cell SDF
sphere, independently rounded offsets add up to a one-cell translation
around a seam loop, which is incompatible with the original chart fit.
Radial guide charts avoid that disagreement by sharing one grid at
every boundary. The same path preserves a sampled V-groove on the sphere.
General joint integer optimization and coverage on curved sculpts remain
open. Radial guide charts use uniform density and fixed cube corners.
A torus and a baked SDF handle use guided pairing when field extraction
fails. Tests rotate the guides independently and raycast through the
opening after remeshing.

The voxel resample supplies geometry for the field solve. When a denser
resample yields no usable field mesh, the solver retries on the lighter
original mesh. After selecting and repairing the result, OxyRemesh snaps it
to the original surface and transfers paint, mask, and face groups directly
from that surface. If the field, radial charts, and guided pairing fail on a closed,
connected source, voxelize the original at a resolution estimated from
the face target. Accept
the fallback only if it is closed, connected, and within the face budget.
Check that a closed, connected candidate reaches both ends of each axis
of the source bounds before and after projection. An extraction that closes
around only part of the original sculpt can fall back to voxels. Try a bounded
range of voxel resolutions. When a candidate exceeds the requested face count,
try reducing its triangles before quad conversion and check that the reduction
keeps the raw candidate's topology. Prefer the closest count among valid
candidates, and stop early within one closed-surface reduction step. Check
source bounds and guard against face flips during projection of the selected
candidate.
In pure-quad mode, first try pairing neighboring triangles on a suitably
sized voxel cage. Pairing skips sharp creases and concave quads. A short
reassignment can join two triangles left over after the first matching pass,
including on the guided route. Use the paired result if it preserves the
surface and is within five percent of the requested count. The regular
triangle split is still available when that candidate fails. Save explicit quad boundaries with the
existing OXB polygon section.

When the standard paths fail on a closed piece without flow guides or pole
attractors, OxyRemesh can reduce the source triangles and pair neighboring
faces directly. It checks the face budget, coverage in both directions,
enclosed volume, and the number of openings before accepting the new cage.
If two closed face fans touch at one vertex, the topology check treats them
as separate fans at the same position. The preview labels a result built
by pairing faces from the source mesh.

If reconstruction fails on a source with non-manifold edges, inconsistent
winding, or duplicate triangles, OxyRemesh reports those findings. OxyRemesh
can still attempt a rebuild on a surface with clean open borders. Try
repairing the input or running Voxel Remesh on a copy for a closed rebuild.

At a target that can be reached by splitting the authored faces once,
OxyRemesh can refine a closed quad mesh directly when field and voxel
recovery fail. It can also refine separate closed islands in the same
piece before a single-cage solve drops them. This route is available
without flow guides or pole attractors.

### Refine closed strips

Start with a 2×2 grid per authored quad and three quads per standalone
triangle. Where the target allows, first split the two triangles of a
folded quad separately if their normals differ by at least 90°. This
keeps the bend on an exposed edge.

Trace each row through opposite edges of the remaining quads. Prefer
closed strips with higher average demand, measured by area and local
density. Adding a row makes a 3×2 or 2×3 grid, with a 3×3 grid where
strips cross. Charge every crossing against the face target. Skip a
strip if it ends at a triangle, needs to divide a marked edge into
thirds, passes through a quad with a marked diagonal, or leaves a
negative or odd budget. Spend any remaining pairs of faces on individual
splits in the areas of highest demand. A mesh with few complete strips
can still show three-way junctions from these splits.

Share edge points across the strip. On a rectangular grid the original
diagonal passes through the two interior points and follows the edge
between them. This can leave a slight zigzag in a row. It keeps each
new triangle on one source triangle even across a warped quad. Sample
corner UVs on each side independently to preserve discontinuities.
Marked seams retain their midpoint splits.

When a piece has several closed islands and needs a new cage, OxyRemesh
shares the target across the islands by surface area, with a minimum for
each island. It assigns guide samples and pole attractors to the nearest
source island. Each rebuild projects onto that island and checks that it
stays closed and retains its through-holes. If the field misses, pairing
faces on a reduced source cage can recover an island directly. If adaptive
sizing fails, retry that island at Adaptivity 0 and report the retry in Quad
flow. An island that still fails stops the preview. The cages stay separate within one piece and apply in
one step. Rebuilding creates new topology, so the remesh preview reports
when applying will remove the old UV layout.

### Shared chart grid preview

Enable **Try shared chart grid** in **OxyRemesh flow guides…** to try
extracting quad rows over chart seams. Transfer the field between hierarchy
levels through the mesh-neighbor pairs used to build each level. Keep the
neighbor order stable when fitting the field. Relax the field by averaging equivalent
quarter turns together while retaining guide and crease directions. Transport
the field between adjacent triangles, joining smooth edges with well-aligned
directions before less certain ones. Cut where the transported direction
still disagrees by a quarter turn. Use that turn during fitting, and round one
integer translation for an entire seam chain with the same transition. At the
seam, fit both charts to the same grid nodes and refit their interiors together
against the surface direction field.
During extraction, join matching seam crossings and omit intermediate
seam samples along nearly straight edges so a quad can span the cut.

Before extraction, try to unfold inverted chart triangles by moving their
shared grid vertices in the seam's coordinate frame. Rotational pins stay
fixed throughout the repair. Use the repaired coordinates only when every
chart triangle has positive area and the cage passes the existing topology,
coverage, and projection checks.

The preview can use this grid for the coarse cage in **Refine coarse flow**.
It reports how many islands used the grid when another method title covers
the whole result. The option defaults to off. Try the original cut layouts
if the sparse layout fails fitting, extraction, or the surface checks. The
preview uses regular OxyRemesh if all shared-grid candidates fail. When a
shared grid supplies the refined cage, compare with regular refinement and
keep the regular cage if the grid loses guide or crease coverage or shortens
any connected row.

The rotated-seam strip and cut-plane tests produce connected quads. An
open ring with a quarter turn in its field uses one five-edge cut and
reconstructs a connected surface with both rims open. On the repaired Ork,
the sparse cut layout used about one third as many cuts as the previous
compact candidate. Relaxing the field and repairing folded triangles reduced
folds in some fits. The Ork still fell back at both 25,000 and 100,000
requested faces. The regular refined cage preserved the baseline
crease coverage of 54% and 71%, respectively. None of the three
shoulder-to-arm guides formed a full connected row at either target.

The later locked-row workflow connects the selected shoulder-to-arm guide
at both targets through regular refinement. A nonzero rotational seam cycle
fixes the vertex at its center of rotation. A triangle with all three
corners fixed cannot be unfolded by moving free chart vertices.

Before fitting the interiors, try quarter- and half-cell grid phases and
prefer a consistent set of integer offsets that keeps every fixed triangle
positively oriented. If a few folds remain, try nearby seam offsets and
route the resulting corrections through adjacent fans to keep translation
cycles closed. Recompute the affected rotational centers and score the
fixed triangles before accepting an edit. Keep the seam rotations exact.
Then run the existing unfolding, extraction, projection, and coverage
checks. The regular fallback still applies if any check fails.

When offset search stalls with coincident fixed corners, try joining a
nearby cut by rotating one of its incident face frames. Recompute the
affected cut turns and fit the integer offsets again. Try both sides of
the cut, preferring cuts away from creases for the join. Reject trials
that introduce cuts at the guide constraints.

The repaired Ork still uses regular refinement at the 25,000- and
100,000-face targets. At 25,000, reframing the faces incident to both
blocked cuts clears the fixed folds on the main island. The continuous
fit then leaves 13,193 of 38,682 triangles below the minimum signed
area, and the unfolding check rejects the chart. Both outputs keep
the full locked shoulder-to-arm row and the previous 55% and 72%
crease coverage.

### Refine coarse flow

In **OxyRemesh flow guides**, choose **One pass** or **Two passes** under
**Refine coarse flow** to build a lower-density cage and subdivide its quads.
One pass gives four times the cage's quad count. Two passes give sixteen times
that count. The face target is approximate. Use the regular preview for locked
loops and the fitted guide grid.

For a curved span that departs from its chord at the coarse scale, sample
positions and directions along the source trace at coarse quad spacing.
These samples steer the field and face pairing. Before subdividing, try
aligning nearby coarse rows to the guide frame with sharp and matched
crease faces held fixed. Compare the refined result with and without that
adjustment. Keep the adjustment when guide coverage improves and crease
coverage holds. Retry with a smaller move if the first fit falls short.

Build and project each closed island against its own source, including a
bake from [SDF modeling](0082-sdf-modeling.md). Hold existing cage vertices
during subdivision
to retain the coarse rows. During projection, shorten only the moves involved
in a triangle that would flip or lose almost all of its oriented area. Check
coverage against the source at the coarse cage spacing before displaying the
result. **Apply** uses the existing undoable remesh action. A new coarse cage
requires a new UV layout.

The sharp-angle setting identifies source creases. A coarse quad edge is
eligible when it stays close and aligned to the same crease at both ends
and its midpoint. Fit those rows before subdividing, then project their
descendants back to the matched crease. The winding and coverage checks
also apply to crease fitting. Preview falls back to ordinary refinement
if the featured cage fails those checks.

After projecting the dense cage, trace curved guide spans on the source at the
fine face spacing. Subdivide each chord and project its midpoints within a local
distance limit. Use the trace when its samples stay on the same island and
follow a short, continuous route between the handles. Uncertain spans keep
their ordinary local edge fit. The preview measures guide coverage along the
surface traces.

Nudge nearby quad edges into gaps in guide coverage where
their directions already agree with the guide. Preserve the faces incident
to sharp edges and tracked crease rows. Accept the adjustment only when
at least one stroke gains coverage, every stroke retains its existing
coverage, and the mesh still passes projection and surface coverage checks.

After guide fitting, make a second pass over source creases missed by
the dense mesh. Match them to nearby polygon edges whose endpoints can
reach the same source crease chain. Keep the faces beside existing sharp
edges fixed. Shorten moves that would reverse a triangle or leave too
little oriented area relative to either the projected mesh or the
original subdivided cage. Accept the pass only when crease coverage
increases and source coverage and guide alignment are preserved.

Balance short and long edges along the two rows through regular quad
vertices. Move the vertices on the source while holding guide matches,
sharp-edge faces, and junctions in place. Keep the adjustment only when
row spacing improves, guide and crease coverage hold, and the mesh
passes the winding and source coverage checks.

For an unguided rounded box with six broad planar sides and even density,
seed the coarse cage with one shared grid across the six sides. Sample
the grid radially on the closed source. The usual subdivision and
projection checks apply. Shapes without a suitable radial surface or
with sharp creases use the regular cage solve.

### Lock an open edge row

Select an open guide and choose **Lock as edge row**. Preview searches for a
connected row of existing polygon edges from the start to the end of the
surface trace. It fits that row onto the source and holds open rim vertices
and previously locked rows in place. Fitting keeps the face count and
rejects steps that flip triangles, collapse their area, or reduce measured
sharp edge coverage.

On a closed mesh with one open lock, **Refine coarse flow** first tries to
build a quad strip around the guide in the coarse cage. The strip shares
its boundary with the surrounding quads. If the projected rails cannot
fit, the preview can use the boundary of the surrounding cage directly.
It inserts the guide inside that boundary and uses transition triangles
where the two sides have different spacing. Subdivision turns those
triangles into quads and keeps the center row on the surface trace.
If all supported triangulations fail, split the patch boundary at the
vertices nearest the guide ends. On each side a dynamic program advances
one boundary edge or one guide edge at a time. It minimizes the sum of
squared longest edge divided by oriented double area weighted by vertex
normals. Each step must preserve winding in the flat chart and on the
surface, and span at most four coarse edge lengths. The search uses at
most 129 guide points and work proportional to the boundary length times
the guide point count. Pair compatible steps into convex quads, keeping
the boundary and guide edges visible. Reject an incomplete side or a
patch that fails the face budget, topology or source coverage checks.

Before subdivision, match the source creases and try pairing remaining
triangles across unprotected edges. Each triangle would otherwise create
a three-way junction at its center. Prefer convex pairs with even corners
and similar normals. Keep the guide, matched creases and face budget.
Skip pairs that would create two new junctions or drop either endpoint
below three neighbors.

For each remaining transition triangle, consider the other diagonals
of the patch it forms with a neighboring triangle or quad. Keep the
boundary and all vertex positions fixed. Skip the guide, sharp edges,
face group boundaries and diagonals that already exist. Require convex
faces with consistent winding and limit the change in surface normal
across the shared edge to the sharp threshold or 45°, whichever is lower.

Prefer splits that return more vertices to four neighbors. For ties,
reduce the sum of squared deviations from four. Neither measure may
worsen. Apply disjoint changes in each of at most five rounds, then
retry triangle pairing within the same budget. If projection fails,
retry the previous pairing and finally the original cage.

Dense projection shares the center row's movement with adjacent vertices
and recovers the surrounding cage and creases in separate passes. Every
pass checks triangle orientation and keeps the locked row in place.
If the two triangles of a quad meet at 90 degrees or more across the
hidden diagonal, try moving one corner toward the mean of its neighbors
or the fourth corner of a parallelogram. Project each trial onto the
source and limit total motion to three quarters of the target edge
spacing. Hold the row and both triangles of matched sharp edges fixed.
Reject moves that fold a neighbor or lose triangle orientation relative
to the subdivided cage. Some folds can remain around protected features.

The preview keeps the strip when it spans the full guide and preserves measured alignment,
continuity, and crease coverage. If the strip cannot fit, the preview
tries to fit a row in the ordinary refined cage.

**Longest connected row** estimates how much of the selected guide one
ordered edge row follows. The local alignment score can also count pieces
of separate rows. The overlay highlights a fitted open row between its
endpoints. If the current mesh has no safe edge route, adjust the guide,
try a shorter section, or unlock the row. An unmet lock blocks **Apply**
and leaves the source unchanged.

### Open rims

A connected shell with clean open rims goes directly into field fitting.
Check that the field result covers the source and keeps the same number
of rims. For shells with flow guides or multiple rims, trace each output
rim through the original boundary vertices in order. The path between
each pair of vertices must follow the original rim segment. This check
distinguishes nearby openings.

If field fitting fails, pair triangles on a source cage and split them
into quads at the requested density. Edge reduction fixes the rim vertices,
and quad conversion can add points along the original rim segments. When
the shell has flow guides, favor triangle pairs whose quad edges align
with the nearby directions. Adjust interior edges toward the guide frame
and project them onto the source surface. Hold the rim fixed during both
this adjustment and locked-guide fitting. Check every rim and the coverage
of the shell before applying.

Regression tests run at a 1,000-face target on sparse and dense hemispheres,
tubes with open ends at different distances from each other, and a curved
sheet with two cutouts and an outer rim. The tests check the rims and cast
rays through the openings. Guide tests compare the edge directions
produced by two guide angles on the tube and beside both cutouts.

### SculptForge Quad Remesh comparison

SculptForge documents a solve that couples chart seams into an integer grid
and extracts at the requested density. It smooths curvature directions at
the scale of a quad and can put an open guide on a specific grid line. Its
report includes poles by valence, quad corner angles, and distance to the
source. The guide documents separate recovery paths for some closed guides,
symmetry cases, and thin horns. The published timings and quality figures
use SculptForge's own models and settings. [SculptForge retopology guide](https://sculptforge.app/guide/retopology.html#quad-remesh)

Beta already has adjustable sizing, editable surface guides, locked closed
loops, open rims, and a non-destructive preview. Its field extraction fits
cut charts when it can and recovers with other methods when it cannot.
The preview reports the selected method, actual count, interior
junctions, guide coverage, and sharp edge coverage. Transferred face
group labels can still cross rows of quads because transfer happens
after solving the topology.

In the earlier guided Ork runs, coarse flow produced 25,088 and 99,136
quads at the 25k and 100k targets. At 100k, two guides had 87% and 94%
local alignment while their longest connected runs covered about 15% and
10% of those same guides. A low overall pole rate and good local alignment
can therefore coexist with visibly interrupted edge rows.

1. Add continuous guide-row coverage to the existing preview measurements.
   Use the longest connected output row that follows each surface trace in
   order. Keep local alignment as a separate diagnostic. Record corner-angle
   error and sampled surface deviation in the benchmark so improvements in
   continuity can be checked against shape and quad quality.
2. Prototype an optional locked open guide on the Ork shoulder and arm.
   Fit a connected row between the surface endpoints, allow nearby rows to
   respond to the guide, and report a missed constraint when it cannot fit.
   Verify that the 25k and 100k runs retain crease coverage and avoid flipped
   triangles. Keep the existing checks for both eyelids, the rounded box, and
   the tube and two-cutout sheet with open rims.
3. Evaluate a seam-coupled integer-grid prototype independently of the
   guide control. Start from the existing cut charts and isoline extractor.
   Fit consistent quarter turns and integer offsets across corresponding
   sides of each chart cut, using curvature estimates at the target quad
   scale. Compare direct extraction and coarse refinement on identical input
   and settings. Record the actual count and extraction path for each run.
4. Extend validated feature constraints to face-group borders and symmetry
   seams. Start with opt-in face-group borders because the current attribute
   transfer already supplies the labels. Check a rounded box with marked
   groups and a symmetrical head for border continuity, the centreline pole
   count, and surface drift.

The direct-grid research references are Bommes, Zimmer, and Kobbelt,
[*Mixed-Integer Quadrangulation*](https://doi.org/10.1145/1531326.1531383),
and Bommes et al.,
[*Integer-Grid Maps for Reliable Quad Meshing*](https://doi.org/10.1145/2461912.2462014).
Any implementation uses OxyBrush's clean-room and pure Rust rules.
[SculptForge's algorithm overview](https://sculptforge.app/guide/retopology.html#how-it-works)

## Verification

- `cargo test -p oxy-topo auto_retopo`
- Background job + undo in `oxy-app` editor tests
- AGENTS checks before push
- Visual check on a dense sculpt (headless screenshot when practical)
- Compare low and high face targets on the same shapes with guides and
  slider settings fixed. Tester reports suggest that hexagonal-looking
  patterns are rarer at lower targets and vary by shape. Record the
  output method and actual face count, check the polygon edges where the
  pattern recurs, and measure guide alignment and feature coverage there.
  Include the Ork shoulder and arm alongside a simple rounded shape.

## Sources (clean-room)

- Jakob et al., *Instant Field-Aligned Meshes*, SIGGRAPH Asia 2015
  ([project page / PDF](https://igl.ethz.ch/projects/instant-meshes/))
- The Instant Meshes reference implementation at commit `7b316086` uses
  BSD 3-Clause–style terms with an additional grant for enhancements shared
  publicly or directly with the authors without a separate written license
  agreement. The terms permit source and binary redistribution, including
  modifications, subject to the notice, disclaimer, and endorsement
  conditions. Check the terms of the specific files and any bundled
  dependencies before reuse, and retain the applicable notices.
  [License at the reviewed revision](https://github.com/wjakob/instant-meshes/blob/7b3160864a2e1025af498c84cfed91cbfb613698/LICENSE.txt)
- Issue [#529](https://github.com/crisprintsstuff/OxyBrush/issues/529) and
  Autoremesher ([huxingyi/autoremesher](https://github.com/huxingyi/autoremesher),
  MIT since 1.0.0). Phases 1–3 used the README. Phase 4 studies the MIT
  algorithm sources for isoline extraction, hole filling, and cleanup.
  Any MIQP solver in OxyRemesh follows the pure Rust requirement.
- QuadriFlow remains a research option alongside Phase 4

### Balance triangle pairs on closed cages

After matching triangles, look for a leftover triangle next to a quad.
Changing which two triangles form the quad exchanges one hidden diagonal
for another. Both diagonals share a vertex. Restore the other endpoint of
the old diagonal only when it has three neighbors and the corresponding
endpoint of the new diagonal has five. This gives both vertices four
neighbors without moving cage vertices or changing the number of faces.

Visit the existing candidates once in descending quality order. Both
pairings must pass the convexity and crease checks, neither can carry
a guide, and the replacement may lose at most 0.04 on the combined
shape and flatness score. Update the two degrees immediately so later
exchanges see the current cage. Skip open cages because a rim vertex can
have three neighbors in a regular grid.

### Inspect junction clusters

In the OxyRemesh result preview, enable **Show junctions → Clusters only** to hide isolated irregular vertices. A cluster contains at least two interior three-way or five-plus junctions. Link them across a polygon edge or along a row through one regular interior midpoint when the direction changes by at most 30°. This accounts for edge subdivision. Do not cross an open border or a triangulation diagonal.

The final preview worker counts components before sampling up to 2,048 markers separately for each display mode. The cluster count, member total and largest cluster size cover the whole preview. Connected chains can span a large area. These counts help compare targets and do not score shape quality. Solver candidates skip the extra traversal. Filtering never moves vertices or changes which result applies.
