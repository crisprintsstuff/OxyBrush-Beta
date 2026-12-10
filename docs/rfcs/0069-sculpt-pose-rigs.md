# RFC 0069 · Pose rigs for sculpting in Beta

OxyBrush already saves [character rigs](0063-addon-workspaces.md#persistent-body-posing) and carries sculpt edits through a change of pose. Use the same rig for a sculpt or imported mesh with a joint layout made in [OxySpheres](0034-oxyspheres.md).

## Bind and pose

1. Place OxySpheres inside the mesh at the root and the joints you want to turn. Build the parent and child links in OxySpheres, then choose **Keep spheres**.
2. Select the mesh and open **Tools > OxyPose (Beta)…**. Choose the OxySpheres guide and click **Bind mesh**. This creates a separate **Armature** in Pieces and parents the mesh to it. The guide remains available for editing and can be hidden.
3. Select the armature in Pieces and click a joint in the viewport. Drag a rotation ring to preview the skeleton and release to apply the pose to the skin. Each drag is one Undo step. **Tools > OxyPose (Beta)…** also has numeric local rotations, reset, and joint visibility. Expand parent branches in the **Joint** picker to find a named joint. Select a joint and choose **Rename…** to edit its label on the armature and bound skins in one Undo step.

Binding runs in a worker and snapshots the chosen layout. The mesh remains in place and receives automatic skin weights from the nearest joint links. The armature stores its rest skeleton and pose in an optional `RIGA` section. Single-level skins use the existing `RIGG` section. The mesh uses the normal scene parent link. Older files with a rig on the mesh can still be posed. The armature and mesh can be selected separately, and dragging a joint rotates it about its pivot. Edit joint positions and links in the OxySpheres guide before binding. Sphere radii still set the guide's volume when generating a mesh. Moving the armature as a piece moves its visible descendants with it.

Bind an editable mesh with up to 100,000 base vertices and 2 to 256 joints. With subdivision levels, bind from any active level. The rig stores weights on the base. The saved `RIGM` section identifies the subdivision base. Posing skins the base cage first, subdivides that shape, and rotates stored fine detail with the local surface. This smooths the transition between joint influences and carries fine sculpt features along with the bend. The active level, paint, and visibility stay as they were.

**Add subdivision level** works after binding and after FBX rig import. The first level stores the existing mesh-order skin weights on the base, keeping the pose and armature. Additional levels use that same weighted base. Removing every level above the base returns its weights to the standalone mesh. Each level edit and its weight conversion share one Undo step.

Artists can sculpt in a T- or A-pose before binding. Living Strokes stay editable for layer strength, visibility, and deletion through a pose change. The pose transports each stroke at the level it was made and updates its contribution across the stack. Brush paths from the previous pose retain their changes as deltas. Undo restores the earlier pose and brush paths.

The binder finds the nearest bone segment and blends its endpoint joints near the pivot. Where adjacent vertices choose different links, it blends across one ring of mesh edges and keeps the four strongest influences. This softens transitions such as the armpit and avoids smoothing across a gap between surface islands. Small finger joints stay part of the hand when the hand lies beside the hips. To update an existing rig affected by the old bind, return it to its rest pose, select the mesh, and choose **Rebind mesh**. Select a joint and choose **Preview joint weights** to see its influence on the skin. After rebuilding the base topology, select the mesh and choose **Rebind mesh**. This recalculates weights in the current pose and keeps the armature and visible shape in place. Rebind is one Undo step. Animation stays in OxyCharacter.

## Suggest a humanoid guide

Open **OxyPose (Beta)** on an upright humanoid mesh in an A-pose or T-pose
facing along Z. **Suggest humanoid guide** adds an OxySpheres piece for the
pelvis, spine, head, arms and legs and selects it in the binding panel.
Choose **Edit guide** to check and adjust the joints with the existing
OxySpheres tools. Keep the guide, select the original mesh again, and
choose **Bind mesh**. Suggesting and binding are separate Undo steps.

The optional [Humanoid Rig Guide add-on](../../examples/plugins/humanoid-guide/README.md)
opens the same fitter from Plugins.

The worker fits a front silhouette using the visible surface, locates the
two leg and arm branches, then samples depth at each proposed joint.
Separated limbs and a closed surface give the fit enough information.
The proposal uses the displayed mesh. For a dense sculpt, switch to a
lower subdivision level before fitting and retain the full stack for
binding and posing. If the mesh or selection changes while the fit runs,
the proposal is discarded. The saved guide uses the existing OxySpheres
project format.

## Subdivision pose caching

While dragging a joint, the viewport previews the skeleton. On release the
pose worker rebuilds the displayed level from the posed base and carries
editable stroke deltas. The visible mesh refresh uses a whole-mesh normal
and bounds pass so it can avoid visiting every vertex as a local edit.
In a Linux run with two Rayon threads and the optimized development profile,
the median of seven refreshes dropped from 43 to 12 ms on a 1M-triangle
sphere, and from 446 to 148 ms on a 10M-triangle sphere. This measured normals
and bounds, after positions had already moved.

### Shared subdivision snapshots

Pose workers, level changes, saves, and Undo share each level's position,
detail, paint, UV, and topology buffers. Writing a buffer detaches it from
the earlier snapshot. A pose can therefore reuse the same triangles,
refinement tables, and paint while storing its own deformed positions.
Syncing an unedited active mesh keeps its position buffer shared.

In an optimized Linux development build, a five-level Catmull–Clark sphere
with 38,988 active triangles and 9,980,928 triangles at the finest level
took a median of 106.6 ms to clone the subdivision stack before sharing and
under 1 microsecond after sharing, across nine snapshots. The measurement
covers creating the stack snapshot.

### Deferred deformation

A pose rebuilds through the displayed level. Finer levels keep their last
materialized positions. A run of unmasked poses without applied strokes
carries detail from the original parent surface. With **Use mask**, the
displayed mask is captured at the time of the pose and interpolated to
finer levels when needed. Each deferred blend uses the preceding shape,
preserving full protection and partial movement even when the mask later
changes or is cleared. Applied Living Strokes keep their native-level
offsets with the pose snapshot and carry them to finer levels on demand.
Up to four dependent poses can be pending at once. If another pose would
exceed that limit, the worker resolves the pending levels before staging
the next pose.

Switching up realizes only the levels needed for the new display. A level
with uncached pose work uses the level worker even below the usual
triangle threshold. Already resolved levels follow the usual threshold.
Project serialization resolves every level before writing the usual
positions to disk. A coarse geometry edit or a change to layer strength
resolves the pending pose before propagating the edit. A level switch
that needs this sync runs it on the level worker. Undo and Redo keep the
matching cache with each pose snapshot.

The deferred path is tested against eager bending on a two-level detail
fixture for both subdivision schemes, with a project round trip and an
edit made below the deferred levels. Masked-pose tests compare successive
soft and full masks, including a later unmasked pose, with the eager result.

In an optimized Linux development build with two Rayon threads, a
4,800-triangle base with a 1,228,800-triangle finest level took a median
of 0.03 ms to pose the base and 25.6 ms when the same pose also resolved
all levels, over seven measured runs. This measures the subdivision
geometry work. Mesh refresh and viewport timing are measured separately.

On the same size synthetic stack, a later Linux run with two Rayon threads
measured a median of 0.043 ms to capture the mask and pose the base, then
31.7 ms to resolve all fine levels. Four successive masked poses took
0.115 ms total to stage and 144 ms to resolve. These are medians of seven
runs and cover geometry only.

### Editable stroke transfer

The pose worker builds skin transforms through the finest level used by an
editable stroke. A stroke from an older file without a stored level uses the
displayed level. The worker carries stroke offsets through the displayed
level in native level order. Each finer level projects those offsets when
it is rebuilt.
The same mask applies to both the layer-free surface and the final posed
mesh, so finer levels carry detail from the right shape.

A Linux optimized development build with two Rayon threads measured the
skin transform calculation on a 4,800-triangle base with a 1,228,800-triangle
finest level. The median of seven runs was 187.3 ms through the finest level,
0.16 ms through the base, and 1.00 ms through the first subdivision. This
measures the transform calculation alone. The frame test compares the
retained frames with the matching prefix of the full stack. The offset
tests cover both Loop and Catmull–Clark subdivision.

A masked pose with applied strokes on the same synthetic stack took
94.1 ms to rebuild all geometry and refresh the displayed base. With
deferral, the pose and base refresh took 0.35 ms. Switching from the base
to the finest level, including mesh construction, took 160.3 ms after
the full rebuild and 256.5 ms with deferred reconstruction. These are
medians of seven runs on Linux with two Rayon threads in the optimized
development profile. The regression tests compare the resulting levels
with a full rebuild and cover undo, save and reopen, and edits to a
fine stroke's strength from a lower level.

The dense release smoke test poses a 1,484,160-triangle mesh with a mask
and applied Living Strokes. It starts at the base, switches to the finest
level, exercises Undo and Redo, and compares the geometry after saving
and reopening.

```sh
cargo test -p oxy-app --bin oxybrush dense_masked_layered_pose_release_smoke -- --ignored
```

## Klay references

Klay's public notes show a distinct approach to building and posing armatures. They also report faster brush stroke deposition on dense polygon models. Its brush manual describes the performance cost of denser sampling and elastic warp updates, and its clay guide explains that a stroke rebuilds the SDF surface where it edits the field. The release notes do not specify the implementation behind the speedup. [Armature and stroke release notes](https://klaysculpt.com/releases/0.0.52) · [Brush panel](https://klaysculpt.com/wiki/brush-panel) · [Clay and Poly](https://klaysculpt.com/wiki/clay-and-poly)

Three ideas to evaluate in OxyBrush:

- **Separate joint placement from posing.** This pass uses the existing OxySpheres editor for placement and a small posing panel. The posed joints can be picked directly in the viewport, with a separate weight preview to inspect the bind.
- **Measure the whole interactive stroke.** Replay the same tablet input on 1M and 10M triangle meshes. Measure dab work, normal updates, dirty chunk uploads, and frame latency together. This shows whether the next bottleneck is compute, transfers, or drawing.
- **Try one GPU path at a time.** Prototype a local fixed-topology Draw brush on wgpu storage buffers, starting with the existing dirty-chunk layout. Compare geometry, masking, symmetry, Undo, and save output against the CPU path. Use this experiment to decide whether to extend GPU sculpting or try a separate dirty-volume SDF prototype.

One Linux cloud run of the existing `oxy-sculpt` `dab_timing` example used
1,310,720 triangles and two Rayon threads. It measured about 2.2 ms per
wide Draw dab and 7.0 ms per wide Smooth dab. Updating normals and bounds
for roughly 14,600 vertices in isolation took about 1.1 ms. These are CPU
measurements from an optimized development build. The offscreen stroke
profiler now measures the pipeline through frame completion. Physical GPU
and display measurements remain open.

### Draw compute experiment

The `gpu_draw_timing` example runs a fixed-topology Draw stamp on wgpu
storage buffers. It packs only vertices from chunks intersecting the brush.
Compute evaluates smooth falloff, mask and facing, reduces the weighted area
normal, and displaces the candidates. Each symmetry copy runs in stroke order.
The CPU applies the readback through the usual mesh update and Undo paths.
The benchmark is standalone and covers a fixed Draw configuration.

On Linux with Mesa llvmpipe (software Vulkan), two Rayon threads and the
optimized development profile, 48 timed mirrored stamps produced these
results. Mesh positions matched the CPU brush within 0.0000064 units on the
radius-one sphere. The smoke case also verified exact Undo, Redo, and
project round-trip positions.

| Triangles | CPU median / p95 | Compute with transfers median / p95 |
| --- | --- | --- |
| 1,002,252 | 1.31 / 3.25 ms | 3.69 / 15.81 ms |
| 10,002,828 | 10.01 / 13.04 ms | 20.66 / 29.10 ms |

The compute path includes candidate packing, upload, dispatch, readback,
and CPU mesh updates. Its transfer-and-compute phase took 11.43 ms median
in the 10M run. Before integrating a brush, test on hardware and compare
a GPU-resident preview that reads positions back once per stroke against this
per-dab baseline. Use the [profiling guide](../TESTING_GUIDE.md#experimental-draw-compute)
to repeat the comparison.

### Direct staging for viewport uploads

The viewport packs small runs of changed vertices directly into wgpu's
write-only staging memory. This removes a CPU allocation and copy for each
such run. Longer runs still use parallel CPU packing. Runs that touch split
normals keep their packed vertices in CPU memory to build the hard-edge
copies. The brush continues to edit the CPU mesh and the renderer uploads
the same dirty chunks.

The existing offscreen Draw benchmark ran on Linux with Mesa llvmpipe
25.0.7, two Rayon threads, and optimized development builds. Each run used
the same mesh, brush settings, and 48 timed samples. These are CPU staging
times in milliseconds.

| Triangles | Before median / p95 | Direct staging median / p95 |
| --- | --- | --- |
| 1,002,252 | 0.355 / 0.584 | 0.338 / 0.525 |
| 10,002,828 | 2.043 / 6.968 | 1.567 / 2.434 |

The 10M case spent about 0.48 ms less per sample on staging at the median.
Viewport rasterization on the software adapter dominated the full frame time.
Physical GPU and display measurements remain open.

### Initial viewport uploads

The first upload of a dense piece writes packed vertices directly into
mapped upload memory. When face visibility or hard edges require remapping,
only one partition's indices are held in temporary CPU storage. Exact face
colors use one bounded buffer per partition. Pieces with one face group
share a single color entry across all draws.

The [upload benchmark](../TESTING_GUIDE.md#profiling-initial-viewport-uploads)
measures this path separately from mesh construction and subsequent dabs.

Linux software Vulkan (Mesa llvmpipe 25.0.7) used two Rayon threads and
optimized development builds. Medians are from three paired runs on each
of two single-group quad spheres. The memory columns show the rise from
resident memory immediately before upload to the peak during upload.

| Triangles | Group colors | Memory rise before → after | Upload before → after |
| --- | --- | --- | --- |
| 10,002,828 | Exact | 652.9 → 572.8 MiB | 1506 → 733 ms |
| 20,000,172 | Exact | 1301.1 → 1144.9 MiB | 1553 → 1851 ms |
| 10,002,828 | Per vertex | 572.8 → 572.8 MiB | 834 → 678 ms |
| 20,000,172 | Per vertex | 1144.9 → 1144.9 MiB | 1593 → 1360 ms |

The exact path reduced upload memory at both sizes. Upload time varied on
the software adapter. Testing the maximum scene size on a physical GPU
remains open.

### Viewport buffers for editable duplicates

Duplicate Object lets an identical copy reuse the existing vertex, index,
and face-color buffers, with separate display uniforms for each piece.
The first vertex edit gives the edited piece its own vertex buffer through a
GPU-to-GPU copy, then uploads the affected chunks. Index and face-color
buffers stay shared through vertex edits. A changed topology, visibility, or
face group rebuilds the affected draw data.

The Vulkan regression test checks both copies' vertex bytes after an edit.
On its 1,310,720-triangle sphere, the duplicate shared 23,593,032 bytes of
vertex buffers and 15,728,640 bytes of index buffers. This measures buffer
allocations on software Vulkan. The total viewport memory and maximum scene
size still need the original hardware test. The
[dense mesh lifecycle profiler](../TESTING_GUIDE.md#profiling-dense-mesh-open-duplication-and-editing)
separates project decode, mesh build, viewport upload, duplication, and the
first edit, with process memory and deduplicated viewport buffer totals. The
[desktop performance report](../TESTING_GUIDE.md#copying-a-performance-report-from-the-app)
uses the same counters for a snapshot after a tester action. It gathers
platform memory once per copy request, outside the drawing loop.

### Dense wireframe builds

Fully visible meshes with at least 32,768 triangles build their line indices in
parallel. Each triangle writes three slots in order. The renderer compacts
the result to omit subdivision diagonals and n-gon interior edges. Meshes
with hidden faces use the compact serial path so temporary storage follows
the number of visible edges. The GPU buffer contains the same line indices
as before. Pieces that produce zero lines leave the buffer unallocated.

On Linux with two Rayon threads and optimized development builds, the
existing loop and parallel path produced identical indices for both quad
spheres. The median of seven alternating builds measured CPU index
construction after warming the quad cache.

| Triangles | Previous loop | Parallel build |
| --- | --- | --- |
| 1,002,252 | 122.91 ms | 68.51 ms |
| 4,915,200 | 1131.73 ms | 588.71 ms |

The benchmark excludes mesh creation, quad detection, GPU upload, and
display time.

### Piece settings during navigation

Each GPU mesh remembers the last per-piece settings uploaded for it.
The renderer compares the packed shader values and uploads again after
a change in material, active state, wireframe opacity, or other piece
settings. Rebuilding a GPU mesh gives its new buffer a fresh upload.
Camera uniforms still update for every pane.

The offscreen orbit comparison used Linux Mesa llvmpipe 25.0.7, two Rayon
threads, optimized development builds, and a 720 × 540 render target.
Each case measured the median and p95 of 48 camera moves after eight
warmup frames. All times below are in milliseconds.

| Scene | Wireframe | Encode and submit before → after | Frame completion before → after |
| --- | --- | --- | --- |
| 1,002,252 triangles, one piece | Off | 0.179 / 0.245 → 0.179 / 0.308 | 218.967 / 243.553 → 229.501 / 256.728 |
| 1,002,252 triangles, one piece | On | 0.183 / 0.262 → 0.180 / 0.382 | 364.079 / 410.869 → 356.696 / 398.494 |
| 3,072 triangles, 256 pieces | Off | 3.619 / 3.975 → 0.621 / 0.791 | 11.383 / 13.520 → 7.818 / 8.752 |
| 3,072 triangles, 256 pieces | On | 5.318 / 5.954 → 0.924 / 1.136 | 16.280 / 18.753 → 11.425 / 14.089 |

The many-piece scene benefits from avoiding repeated writes. Dense
single-piece frames are dominated by software rasterization. Physical
GPU and display measurements remain open.
