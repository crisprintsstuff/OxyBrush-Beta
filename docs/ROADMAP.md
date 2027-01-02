# OxyBrush roadmap and status

> Living document: the current plan and what is done. The original design
> and reasoning are in [RFC-0001](rfcs/0001-oxybrush.md); this file
> supersedes its schedule (§6) and 1.0 scope (§2–3) where they differ.
> Effort is part-time weeks for one experienced contributor and is an
> estimate, not a promise.
>
> [6.5.0-beta.3 Renaissance](releases/v6.5.0-beta.3.md) Create an editable head from a portrait, refine facial proportions and export a rigged FBX. Inspect UV winding and OxyRemesh junction clusters.
>
> [6.5.0-beta.2 Renaissance](releases/v6.5.0-beta.2.md) Shape and pose characters in OxyForm, refine UVs with Live Unwrap, and control mesh smoothing and color blending in SDF models.
>
> [6.5.0-beta.1 Renaissance](releases/v6.5.0-beta.1.md) Pick UVs directly on the model, stitch and relax borders, and project cylindrical parts. Nest SDF groups and shape both edges of raised and engraved details.
>
> [6.0.0-beta.15](releases/v6.0.0-beta.15.md) Guide UV cuts with seams and face groups, edit selected regions and pack existing shells. Expand editable SDF stacks and reduce idle viewport redraws.
>
> [6.0.0-beta.14](releases/v6.0.0-beta.14.md) Editable SDF colors round-trip through OxyBrush projects. The shared SDF engine gains radial repetition and mirror blending for OxyShape, and OxyRemesh can retry nearby chart cuts.
>
> [6.0.0-beta.13](releases/v6.0.0-beta.13.md) Auto Unwrap packs dense remeshes and keeps more arm and hand faces together. OxyRemesh checks chart seam orientation. The shared SDF engine adds local XYZ scale, retained-insert Push, and per-control spline radii for OxyShape.
>
> [6.0.0-beta.12](releases/v6.0.0-beta.12.md) Keep locked OxyRemesh guide rows connected through dense projection and add Emboss, Engrave, Push, and Shell to the shared SDF engine for OxyShape.
>
> [6.0.0-beta.11](releases/v6.0.0-beta.11.md) Refine dense OxyRemesh flow and creases, edit UV components directly, and tint Matcaps live.
>
> [6.0.0-beta.10](releases/v6.0.0-beta.10.md) Group and blend editable SDF shapes, keep open OxyRemesh rims, and reopen the project viewport.
>
> [6.0.0-beta.6](releases/v6.0.0-beta.6.md) Guide quad remeshing, edit UV islands, and project paint across seams.
>
> [6.0.0-beta.5.9](releases/v6.0.0-beta.5.9.md) Save and reorder Live Boolean stacks, move commands between custom menus and the toolbar, and preview primitives with their material.
>
> [6.0.0-beta.5.8](releases/v6.0.0-beta.5.8.md) Convert closed meshes to editable volumes, sculpt with live Voxel Sculpt, and reset brush settings.
>
> [6.0.0-beta.5.7](releases/v6.0.0-beta.5.7.md) Guide and preview quad remeshing, review Sculpt Patches stroke by stroke, and set a neutral gray for brush alphas.
>
> [6.0.0-beta.5.6](releases/v6.0.0-beta.5.6.md) Share VDM brush presets, customize workspace menus and toolbars, and project sculpt detail onto new subdivision levels.
>
> [6.0.0-beta.5.5](releases/v6.0.0-beta.5.5.md) Carve and mask editable SDF models, import and bake VDM stamps, and save workspace layouts.
>
> [6.0.0-beta.5.1](releases/v6.0.0-beta.5.1.md) Smooth editable SDF models, preview volume brush strokes faster, and groom fur beyond the mesh.
>
> [6.0.0-beta.5](releases/v6.0.0-beta.5.md) Build editable SDF models, shape fur with multi-point guides, and fit and refine OxyPose rigs.
>
> [6.0.0-beta.4.8](releases/v6.0.0-beta.4.8.md) Measure distances and angles, reload dense viewport pages faster, and export FBX rigs with clearer guide bones.
>
> [6.0.0-beta.4.7](releases/v6.0.0-beta.4.7.md) Reduce RAM and viewport memory for dense sculpts, batch layer updates after posing, and restore per-brush startup defaults.
>
> [6.0.0-beta.4.6](releases/v6.0.0-beta.4.6.md) Pose subdivided sculpts with masks and Living Strokes, show the OxyPose joint hierarchy, align exported FBX bones, and package the Web Preview.
>
> [6.0.0-beta.4.5](releases/v6.0.0-beta.4.5.md) Exchange editable FBX rigs, stamp RGB images onto vertex colors, pick exposed retopology fragments, and improve fast Freehand coverage.
>
> [6.0.0-beta.4.4](releases/v6.0.0-beta.4.4.md) Restore responsive Freehand, add Space for full stroke coverage, retain Stamp pressure, extrude Text and SVG, and preview Decimate.
>
> [6.0.0-beta.4.3](releases/v6.0.0-beta.4.3.md) Keep fast freehand strokes continuous, copy performance reports from Help, and find commands by menu path.
>
> [6.0.0-beta.4.2](releases/v6.0.0-beta.4.2.md) Lower RAM use for dense mesh construction and duplication, share viewport geometry between identical copies, and organize menus around the workspaces.
>
> [6.0.0-beta.4.1](releases/v6.0.0-beta.4.1.md) Reduce peak memory for dense viewport uploads, keep sculpt layers on Duplicate Object, and keep partly covered cage edges editable. Beta uses the orange split O and a new README banner.
>
> [6.0.0-beta.4](releases/v6.0.0-beta.4.md) Keep project tabs visible and brush sliders wide. Adjust wireframe settings in the viewport and reduce upload work while sculpting and navigating.
>
> [6.0.0-beta.3.1](releases/v6.0.0-beta.3.1.md) Save poses on older mesh rigs and transfer subtracted weights to a chosen joint.
>
> [6.0.0-beta.2](releases/v6.0.0-beta.2.md) Drag and paint OxyPose rigs on subdivided sculpts, save poses, attach props to joints, and review or replay offline Sculpt Patches.
>
> 4.0.0-beta.24.5 adds Paint Color Jitter, puts lit surface controls in Materials, and reports rejected OxySpheres quad builds inline. 4.0.0-beta.24.4 updates Accumulate defaults, separates edge Delete and Dissolve, mirrors Knife cuts, and smooths captured alpha silhouettes. 4.0.0-beta.24.3 adds per-brush Accumulate, an experimental OxySpheres quad base mesh, and reliable OxySpheres regeneration after duplicating pieces. 4.0.0-beta.24.2 draws inactive pieces at their lowest level only while you edit another (Lighter inactive pieces) and keeps a polygon rim around Knife loops inside a face. 4.0.0-beta.24 kept OxySpheres as a piece of their own that makes new meshes any time, let the Knife cut a face out of a face and follow cuts over edges, drew curve selections like a pen path, painted the Poly Edit pick with Ctrl/Cmd+drag, and smoothed jagged group borders with Paint Groups.
>
> **Last updated:** 2027-01-02 (OxyRemesh transition edges, OxyRemesh quad cleanup, OxyRemesh locked rows, OxyRemesh closed strips, Difficult UV borders, Align and merge UV borders, Merge matching UVs, Select matching seam, UV merge preview, Continue Stitch, Relax join within one UV shell, Same-shell UV stitching, Partial UV stitches, Morph UV sculpting and painting, Sculpt layer filters and brushes across subdivision levels, 6.5.0-beta.3 Renaissance, OxyRemesh junction clusters, UV winding check, Rigged OxyForm export, OxyForm proportions, OxyForm template manager, Head from photo, 6.5.0-beta.2 Renaissance, OxyForm anatomy, GNM pose presets, GNM presets, GNM viewport posing, GNM Body posing, GNM workspace, GNM head pose, Editable GNM shapes, GNM identity and expression controls, Google GNM Shape templates, Highlight matching seam, Compact UV toolbar, Proportional UV editing, UV shell visibility, Grow and shrink UV selection, Round UVs to pixels, UV transform pivots, Flip UVs, Constrain to Image Bounds, Live Unwrap, Advanced UV pinning, UV snapping, Advanced UV packing, Frame selected UVs, UV checks, Seams from Islands, Average Island Scale, fewer small shells after seam unwrap, Lightmap Pack, seam unwrap methods, Smart UV Project, Cube Projection, Sphere Projection, empty-space quick menu preference, v6.5.0-beta.1 Renaissance, Cylinder Projection, Follow Active Quads, Align and Straighten, Relax after Stitch, curved UV border stitching, partial UV splits, stitch direction preview, viewport seam stitching, Split Selected Faces, UV component highlights, Auto Unwrap Selected Faces, UV face selection, UV row and border selection, UV point merging, UV transform handles, UV picking on the model, UV component selection, v6.0.0-beta.15, idle viewport and Blender listener preference, mirrored seam editing, selected UV relaxation, UV chain stitching, selected seam region unwrap, seam region preview, seam waypoints, shortest seam paths, UV seam loops, face group unwrapping, UV transforms, shell packing and dense UV display, RFC 0067, and editable SDF linear arrays, RFC 0082)



## Status at a glance

UV stitch diagnostics last updated 2026-12-29 for [locating a rejected join](rfcs/0067-texture-paint.md#stitch-failure-diagnostics).

Tablet input last updated 2026-12-29 for [native Wayland pens and X11 pressure timing](rfcs/0015-pen-gestures.md#linux-pen-delivery-480).

UV editing last updated 2027-01-01 for difficult UV borders, Align and merge UV borders, Merge matching UVs, Select matching seam, UV merge preview, Continue Stitch, Relax join within one shell, Morph UV sculpting and painting, Highlight matching seam, Compact UV toolbar, Proportional UV editing, UV shell visibility, Grow and shrink UV selection, Round UVs to pixels, UV transform pivots, Flip UVs, Constrain to Image Bounds, Live Unwrap, Advanced UV pinning, UV snapping, Advanced UV packing, Frame selected UVs, UV checks, Seams from Islands, Average Island Scale, fewer small shells after seam unwrap, Lightmap Pack, seam unwrap methods, Smart UV Project, Cube Projection, Sphere Projection, Cylinder Projection, Follow Active Quads, [Align and Straighten](rfcs/0067-texture-paint.md#align-and-straighten-uvs) and optional relaxation in the stitch preview.

OxyRemesh last updated 2027-01-02 for [transition edges and quad cleanup around locked open rows](rfcs/0044-auto-retopology.md#lock-an-open-edge-row), [closed strip refinement](rfcs/0044-auto-retopology.md#refine-closed-strips) and [closed cage pairing](rfcs/0044-auto-retopology.md#balance-triangle-pairs-on-closed-cages).

Shared SDF API last updated 2026-12-25 for [mesh smoothing](rfcs/0082-sdf-modeling.md#mesh-smoothing) and [Boolean color blending](rfcs/0082-sdf-modeling.md#boolean-color-blending) through SDFM v32.

| | |
|---|---|
| **Head from photo** | ✅ [Details](rfcs/0090-gnm-shape.md#head-from-photo) Start an editable OxyForm Head from one centered portrait. Photo prediction requires the Google v4.0 Head template, GMR Head and a local Python environment with LiteRT. |
| **OxyForm template manager** | ✅ [Details](rfcs/0090-gnm-shape.md#template-manager) Open official downloads in the browser, verify and install them locally, then open a template from the workspace. |
| **OxyForm proportions** | ✅ [Details](rfcs/0090-gnm-shape.md#face-and-limb-proportions) Adjust cheek width, eye spacing, nose projection and chin length on supported templates. Body also gains arm balance and finger length. |
| **Rigged OxyForm export** | ✅ [Details](rfcs/0090-gnm-shape.md#rigged-fbx-export) Save the current pose as a skinned FBX with UVs and four Head or 64 Body joints. |
| **Sculpt layer filters** | ✅ [Clear, Magnify and Reduce](rfcs/0017-living-strokes.md#whole-layer-filters-428) in Tools → Deform act on the Sculpt into layer across subdivision levels. |
| **Sculpt layer brushes** | ✅ [RFC 0017](rfcs/0017-living-strokes.md#local-sculpt-layer-brushes-428) Erase, Magnify and Reduce detail on the active layer [across subdivision levels](rfcs/0017-living-strokes.md#brushing-across-subdivision-levels). |
| **UV Surface Noise** | ✅ [RFC 0045](rfcs/0045-surface-noise.md#uv-mapping-429) Map procedural detail and tiled alphas along an existing unwrap with scale, offsets and rotation. |
| **Morph UV** | ✅ [Flatten, sculpt relief, paint vertex colors and return to 3D](rfcs/0067-texture-paint.md#morph-uv) with undo and project persistence (#450). |
| **UV winding check** | ✅ [Details](rfcs/0067-texture-paint.md#inspect-uv-winding) Find local changes in UV orientation separately from mirrored shells and select matching faces on the model and in UV view. |
| **Voxel Remesh spacing** | ✅ [RFC 0050](rfcs/0050-remesh-density-preview.md#fixed-voxel-spacing-365) Keep cubic voxel spacing when a piece is scaled. **Fit to piece** resets the reference. |
| **OxyRemesh quad cleanup** | ✅ [Details](rfcs/0044-auto-retopology.md#lock-an-open-edge-row) Reroute edges beside transition triangles to reduce isolated junctions and repair folded quads while fitting a locked open row. |
| **OxyRemesh locked rows** | ✅ [Details](rfcs/0044-auto-retopology.md#lock-an-open-edge-row) Connect each side of a locked guide in order when local triangle repair fails. |
| **OxyRemesh dense refinement** | ✅ [Details](rfcs/0044-auto-retopology.md#refine-closed-strips) Add whole rows to closed quad strips while preserving the original surface and UVs. |
| **OxyRemesh junction clusters** | ✅ [Details](rfcs/0044-auto-retopology.md#inspect-junction-clusters) Compare cluster counts and sizes across preview targets. Closed cage pairing can now remove adjacent three-way and five-way junctions. |
| **OxyForm anatomy** | ✅ [RFC 0090](rfcs/0090-gnm-shape.md#oxyform-and-anatomical-controls) Adjust standing height, limb proportions, shoulder and hip width and build on the Google GNM Body template. Reopen the saved identity with the same archive. |
| **GNM pose presets** | ✅ [RFC 0090](rfcs/0090-gnm-shape.md#pose-presets) Recall full or partial poses, mirror in either direction and blend without changing identity or expression. |
| **GNM presets** | ✅ [RFC 0090](rfcs/0090-gnm-shape.md#identity-and-expression-presets) Save and blend local identity and expression presets independently or randomize a few controls without changing the pose. |
| **GNM viewport posing** | ✅ [RFC 0090](rfcs/0090-gnm-shape.md#viewport-posing) Pick joints and rotate Body, Head and OpenXR Head directly in the viewport with snapping and drag cancellation. |
| **GNM Body posing** | ✅ [RFC 0090](rfcs/0090-gnm-shape.md#body-posing) Bone-local controls, mirrored edits, joint resets, limb twist and editable Body poses. |
| **GNM workspace** | ✅ [RFC 0090](rfcs/0090-gnm-shape.md#gnm-workspace) Adjust a local template beside the viewport, reopen saved controls and continue in Sculpt. |
| **GNM head pose** | ✅ [RFC 0090](rfcs/0090-gnm-shape.md#head-and-eye-pose) Neck and head rotations, linked or independent gaze and editable pose recipes for the two Head variants. |
| **Editable GNM shapes** | ✅ [RFC 0090](rfcs/0090-gnm-shape.md#reopening-an-applied-shape) Reopen saved controls with the original archive, update in place or make a new piece to protect an edited sculpt. |
| **GNM identity and expression** | ✅ [RFC 0090](rfcs/0090-gnm-shape.md#adjustable-template-before-sculpting) Search and adjust local GNM v4 controls in a viewport preview, then apply the mesh in one undo step. |
| **Google GNM Shape templates** | ✅ [RFC 0090](rfcs/0090-gnm-shape.md) Import local Head, OpenXR Head and Body v4.0 NPZs as neutral sculptable meshes with authored quads, seven face groups and tiled UVs. |
| **Difficult UV borders** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#stitch-a-uv-chain) Try opening two unpinned shells around a paired seam edge when ordinary fits overlap. Keep the original stretch count or improve it. |
| **Align and merge UV borders** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#merge-uv-points) Fit shells from matching UV points and preview the selected border with Stitch. |
| **Merge UV points** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#merge-uv-points) Preview a merge by matching mesh vertex, at the center, at the UV cursor or by distance. Compare stretch and overlap, preserve pins and undo the edit in one step. |
| **Sphere Projection** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#sphere-projection) Project selected faces or a whole piece with a movable seam, adjustable poles and fixed pins. |
| **Cube Projection** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#cube-projection) Map selected faces or a whole piece onto six box sides. Rotate the projection frame without rotating the model. |
| **Smart UV Project** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#smart-uv-project) Group adjacent faces into projections with an adjustable angle limit and island margin. |
| **Seam unwrap methods** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#seam-unwrap-methods) Choose Conformal, Angle Based or Minimum Stretch for selected faces or a whole piece. Marked seams stay open and extra cuts require permission. The solver rejoins small patches where the fit allows. |
| **Seams from Islands** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#seams-from-islands) Preview and mark existing UV splits across all islands or selected shells in one Undo step. |
| **Average Island Scale** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#average-island-scale) Match texel density across unpinned shells, with optional packing and a before/after preview. |
| **Lightmap Pack** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#lightmap-pack) Pack flat patches into one tile with per-side gutters measured in pixels at a chosen texture size. |
| **Cylinder Projection** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#cylinder-projection) Choose an axis and seam angle for selected tubular patches or a whole piece. Keep pins and surrounding UVs fixed. |
| **Follow Active Quads** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#follow-active-quads) Preview the reference grid on connected UV faces while holding pins and surrounding faces fixed. |
| **Align and Straighten** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#align-and-straighten-uvs) Align selected UV points or edges along either axis and straighten open rows between fixed endpoints and pins. |
| **UV transform handles** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#transform-uv-components) Move, scale and rotate in Inspect with W/E/R. Drag a handle to transform or drag elsewhere to select. |
| **UV picking on the model** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#pick-uvs-on-the-model) Select points, edges, faces and shells in the viewport. Match UV copies across seams and draw selected vertices as orange dots. |
| **Partial UV splits** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#split-uv-points-and-partial-seams) Preview separate polygon corners and short openings within a shell. Keep pins and unrelated UVs fixed. |
| **Split Selected Faces** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#split-selected-faces) Detach face patches without moving neighboring UVs or changing the UV scale. |
| **Auto Unwrap Selected Faces** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#auto-unwrap-selected-faces) Rebuild selected faces while keeping unselected UVs fixed, even across a shared edge. |
| **UV faces** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#select-uv-faces) Both views highlight selected faces and lightly shade polygons with every point or perimeter edge selected. Keep the original selection when switching modes. |
| **Double-click UV rows** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#double-click-uv-rows-and-borders) Follow a point or edge row or a matching border run in either view. |
| **Constrain to Image Bounds** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#constrain-to-image-bounds) In UV view, choose **Transform… → Constrain to Image Bounds** to keep edits in the 0–1 tile. |
| **Flip UVs** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#flip-uvs) Use **Transform… → Flip U** or **Flip V** to mirror selected UVs horizontally or vertically. |
| **UV transform pivots** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#uv-transform-pivots) In **Transform…**, choose Selection center, Active component, UV cursor or Individual origins. |
| **Round UVs to pixels** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#round-uvs-to-pixels) Use **Transform… → Round to pixels** to round each selected UV to pixel corners or centers at a chosen texture size. |
| **Grow and shrink UV selection** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#grow-and-shrink-uv-selection) Choose **Select… → Grow** or **Shrink** to adjust the current UV point, edge or face selection by one connected step. |
| **UV shell visibility** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#uv-shell-visibility) Use **Select… → Hide selected**, **Isolate selected** or **Reveal all** to focus on specific shells in UV view. |
| **Proportional UV editing** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#proportional-uv-editing) Turn on **Transform… → Proportional editing** and adjust Rings and falloff to move nearby points with the selection. |
| **Select matching seam** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#highlight-matching-seam) Add visible UV copies of selected points or border edges before previewing a merge or stitch. |
| **Highlight matching seam** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#highlight-matching-seam) Find corresponding UV points and borders without changing the selection or stitch direction. |
| **Compact UV toolbar** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#compact-uv-toolbar) In **UV view → Inspect**, choose **Compact** to switch between Edit, Layout and Seams while keeping the selection and UV framing. |
| **Live Unwrap** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#live-unwrap) Relax nearby UVs during point, edge and face transforms. Protect pins and check for overlap before committing. |
| **Advanced UV pinning** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#advanced-uv-pinning) Pin, unpin or invert pins on a selection. Pin selected borders and select pinned points. |
| **UV snapping** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#uv-snapping) Snap Move to pixels, grid, cursor or stationary UV points. Protect pins and preserve selection spacing. |
| **Advanced UV packing** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#pack-existing-uv-islands) Preview pixel spacing, orientation and scale for all or selected shells. Pinned shells stay fixed. |
| **Frame selected UVs** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#frame-selected-uvs) Frame UV components in both views with F. Navigate each view independently afterward. |
| **UV checks** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#check-a-committed-uv-layout) Review stretch, overlap and relative texel density in both views and select flagged faces. |
| **UV selection** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#linked-uv-inspection) Add, subtract, select all or expand to connected UVs. Keep the selection across component modes. |
| **Mirror seams** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#mirrored-seam-editing) Reflect UV seam edits about the piece’s symmetry centre and undo both sides together. |
| **Relax selected UVs** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#relax-a-selected-region) Preview and relax a focused seam region or selected shells while holding borders and pins fixed. |
| **Relax after Stitch** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#relax-after-stitch) Relax a narrow band on the moving side or both sides of a join. Compare stretch and overlap, preserve pins and undo the stitch and relaxation together. |
| **Stitch within one shell** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#stitch-within-one-shell) Close a split edge or slit and optionally relax one or both sides. Keep pins and unrelated UVs fixed. |
| **Continue Stitch** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#continue-stitch) Select the remaining open edges after a partial stitch. Preview each run independently and undo one join at a time. |
| **Partial UV stitches** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#partial-stitch-suggestions) After a chain fails, look for a shorter continuous join. Preview the edge count, inspect the fit and apply or cancel. |
| **Stitch failure diagnostics** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#stitch-failure-diagnostics) Inspect the pin or faces blocking a join and zoom to each one. Keep the selection and the last valid preview. |
| **Stitch chain** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#stitch-a-uv-chain) Pick both sides on the model or one side in UVs. Preview a single edge, a matching border or a selected run. Hold A or B fixed and compare stretch before applying. Retry folded or stretched curves, open free ends and find room for a blocked pair without moving pins or unrelated shells. |
| **Unwrap selected region** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#unwrap-a-selected-seam-region) Unwrap the focused faces across old island boundaries or create a first layout from all previewed regions. |
| **Preview seam regions** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#preview-seam-regions) Check connected faces and loose ends. Highlight failing regions, suggest short openings and mark the reviewed edges in one Undo step. Updated 2026-12-22. |
| **UV seam waypoints** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#seam-waypoints) Steer a seam through several points, revise the path or close a loop, then mark it in one Undo step. |
| **Shortest seam paths** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#shortest-seam-paths) Shift+click two vertices to bridge a gap across irregular junctions or clear a marked path. |
| **UV seam loops** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#seam-marking) Hold Ctrl/Cmd to preview an edge loop, then click to mark or clear it in one Undo step. |
| **Unwrap by face groups** | ✅ [RFC 0067](rfcs/0067-texture-paint.md#unwrap-by-face-groups) uses group borders alone or with marked seams, holds UV pins and adds automatic cuts only with **Allow extra cuts**. Updated 2026-12-22. |
| **Auto Unwrap** | [RFC 0067](rfcs/0067-texture-paint.md#keep-automatic-islands-connected) recovers thin faces on dense remeshes by retrying shell orientation inside the packing margin. |
| **Project viewport** | [RFC 0088](rfcs/0088-project-viewport.md) saves working cameras, split layout, scene matcap, lights, and shading in `.oxb` projects. |
| **Live Boolean** | [RFC 0086](rfcs/0086-live-boolean-preview.md) supports saved, ordered Boolean operations, bakes up to 512 cells, and sculpting an operand while the result updates. Previews reuse unchanged fields through modest changes in bounds. A Linux probe with four 480,000-triangle operands reduced the median bounds-growing move at resolution 128 from 1.77 s to 0.66 s. |
| **In development** | [OxyMorph](rfcs/0056-sculpt-variants.md) Beta includes linked A / Mix / B views, paintable pins, projected pairs, paint and material mixing, saving and resuming unfinished mixes, and animated GLB export. OxySpheres quad base mesh supports up to six links per joint for hands and feet ([RFC 0038](rfcs/0038-oxyspheres-quad-base-mesh.md)). |
| **Latest Beta release** | [v6.5.0-beta.3 Renaissance](releases/v6.5.0-beta.3.md) (2026-12-28). OxyForm portraits and rigged FBX, UV winding and OxyRemesh cluster inspection. [Downloads](https://github.com/crisprintsstuff/OxyBrush-Beta/releases/tag/v6.5.0-beta.3) |
| **Browser preview** | The static [Web Preview](https://crisprintsstuff.github.io/OxyBrush-Beta/) runs the shared sculpt engine locally with masking, drag-and-drop OBJ and OxyBrush projects, OBJ export, and local recovery. Published Beta releases build a matching WebAssembly package. [RFC 0077](rfcs/0077-browser-sculpt-preview.md) |
| **Viewport materials** | [RFC 0058](rfcs/0058-transmissive-materials.md) adds per-piece Clear Glass and procedural Frosted Glass with optional thickness-based tint and exit refraction. [Glass materials guide](guides/viewport-glass.md) |
| **Cloth sculpting (Beta)** | [RFC 0065](rfcs/0065-cloth-sculpting.md) adds pinned draping, a local Cloth Brush, multiple mesh colliders with edge and face sampling, optional base subdivision geometry, and a warning at 100,000 combined collision triangles, an adjustable ground plane, and optional area and volume retention. Both tools are in **Tools**, with an optional 250,000-triangle limit for the session. Gravity, Inflate, Expand, Scale, and Pinch keep their own settings and combine in one preview and Undo step. |
| **Sculpt patches (Beta)** | [RFC 0070](rfcs/0070-sculpt-patches.md) supports checkpoint-based offline export and review as a Living Strokes group. Select individual incoming strokes, save a review draft, and resume the remaining edits after partial apply. Capture named checkpoints, fork a saved piece into a new project, and send follow-up edits to an earlier shared checkpoint. Review on matching subdivision levels and carry a low-level shape change through the fine detail. Compare both sides and paint the resolution on matching checkpoints. Replay supported strokes after remeshing a shared checkpoint copy, reposition projected strokes, and paint overlap against new editable strokes. Reopen and revise applied conflict painting on single-level pieces, including after replay onto a rebuilt surface. The CLI exports and merges matching checkpoint copies. The desktop local agent can propose editable patches. |
| **Surface fur** | [RFC 0059](rfcs/0059-surface-fur.md) has short surface-bound coats with undoable combing on the sculpt or on free strands and saved grooming. In Beta, Grab, Smooth, Pinch, Scissors, Razor, and Extend work on free strands as well as the sculpt. Each piece can use its material or a custom solid or root-to-tip coat color. Fur locks have saved multi-point guides shared by the viewport and Print bake. Twist winds a lock around its guide. Braid interleaves three nearby locks. Both preview and save their settings. Beta also supports up to 60,000 strands per coat and shows when that limit is reached. Adjustable gradient center and spread for root and tip colors. |
| **Viewport quick menu** | ✅ [#361](https://github.com/crisprintsstuff/OxyBrush-Beta/issues/361) Preferences > Keymap can disable the right-click menu on empty space while keeping it available on visible pieces and by shortcut. |
| **Custom menus** | [RFC 0062](rfcs/0062-desktop-workspaces.md) supports nested command menus, assigned shortcuts, custom toolbar pins, and dragging commands between custom menus and the toolbar. Named workspace profiles preserve menus, shortcuts, pins, and panel placement. |
| **Done** | Phases 0, 1 and 2 (first pass), release packaging, Phase 3 items 3.1–3.4, subdivision levels (3.5, first part), touch layout (3.7, first part), performance passes (3.6: stroke coalescing, dab budgeting, Rayon GPU & geometry acceleration), interface pass, Phase 4 items (Python plugin system, local MCP agent, keymap editor & presets, vertex color, transform gizmo & posing, Kelvinlet brushes, mask extract, themes & appearance, wireframe overlay, viewport background, focal length, autosave control), pipeline basics (glTF/GLB, PLY, LOD chains, CLI), OxyCharacter round trip (linked documents, Send back, `VMAP` exact vertex mapping), and native ZBrush (.ztl, .zpr) multi-subtool import |
| **Next** | Phase 3 leftovers — stencils (3.3), SIMD kernels and culling for 10M triangles (3.6), iPad (3.8–3.10). Phase 4 — incremental dynamic detail, materials per region, and more projection options |
| **Open from earlier phases** | Pen pressure verification on Windows Ink and Linux tablets |
| **Viewport screenshots** | [RFC 0060](rfcs/0060-screenshot-export.md) adds viewport and full-window capture in PNG, JPEG, and WebP. |
| **Desktop workspaces (Beta)** | [RFC 0062](rfcs/0062-desktop-workspaces.md) covers icon-led workflow tabs, visible mirror and level controls, a viewport-height brush picker, a compact workspace switcher, a narrow viewport toolbar, movable inspector tabs, a shared project and workflow row, searchable menu paths in Find command, and panel access from Layout. Size, Strength, and Focal shift can dock independently. Workspace layout profiles save and load built-in arrangements as `.oxlayout` files. The **Custom** menu adds named command menus, submenus, and pinned toolbar buttons to each workspace profile. Named menus can open at the pointer with a workspace shortcut. The active project stays visible when the row narrows. The Projects menu scrolls and shows full paths on hover. The Pieces menu groups split and join, Mesh groups subdivision and repair, and Retopology and Paint expose their modeling and vertex color tools in the workspace strip. |
| **Add-on workspaces (Beta)** | [RFC 0063](rfcs/0063-addon-workspaces.md) adds installable workspace tabs you can open from the Plugins menu in any layout. The OxyCharacter starter previews body morphs. Apply creates a sculptable body, and Continue in OxyCharacter saves an editable standalone draft. |
| **Selection and cutting** | Mask clicks blur on the model and invert on empty space across all five shapes. A persistent shelf picker exposes masking, visibility, and cutter shapes. Shaped Line Split strokes reveal their new face group. [#654](https://github.com/crisprintsstuff/OxyBrush/issues/654) Line and Curve cutters support **Limit to Segment**. [RFC 0073](rfcs/0073-cutter-segment-limits.md) |
| **Windows packaging** | Setup offers a folder picker. Stable and Beta have separate installer identities. |
| **Supported platforms** | Windows 10/11, Linux (X11/Wayland), macOS 11+ (Apple Silicon and Intel; new in 0.1.0, untested on real Macs so far). iPadOS planned (Phase 3.7–3.10). |

- **Presentation (Beta).** Named cameras, framing, focus, and camera movement, with CPU metallic-roughness rendering, scene lights, glass, and UV maps. Opaque untextured scenes have a GPU preview. Export a real-time viewport PNG at the camera’s output size or save the path-traced render as PNG or Radiance HDR. [RFC 0066](rfcs/0066-path-traced-presentation.md)

Legend: ✅ done · 🚧 in progress · ⏳ planned · 🔬 research

---

## Completed

### Phase 0 — Foundations ✅
Workspace, CI (Windows/Linux/macOS), wgpu matcap renderer, chunked mesh core, headless screenshot test.

### Phase 1 — Sculpt core ✅ (one item open)
- ✅ Stroke engine with spacing, symmetry, per-chunk undo
- ✅ Per-piece mirror and radial settings with project persistence ([RFC 0087](rfcs/0087-piece-symmetry.md))
- ✅ Brushes: Draw, Clay, Smooth, Inflate, Flatten, Amplify, Scene Project, Grab, Mask
- ✅ Restore default settings for the selected brush or every brush from the Brush panel or Find Command.
- **Tablet input (#480)**. Windows Ink falls back to the mapped screen pixel and distinguishes missing pressure from measured zero. Native Wayland tablet-v2 and X11 deliver pressure before pen movement. Preferences shows the raw pressure range. Ugee UE16 hardware confirmation pending.
- 🚧 **Pen pressure**: wired through winit touch, pen force and tablet events; **not yet verified** with Windows Ink or Linux (libinput/Wayland tablet-v2) tablets. Needs physical pen verification on Wayland and X11.

### Phase 2 — Topology and documents ✅ (first pass)
- ✅ Brushes: Clay Strips, Pinch, Crease, Layer, Snake Hook (12 total); radial symmetry
- ✅ Add Primitive, Insert Primitive, Tube, OxySpheres, Text, SVG, SDF modeling, and Voxel Sculpt previews can show the viewport material with **Preview tint** off.
- ✅ Multiple pieces per document; voxel remesh and merge (union); quadric decimation
- ✅ Face groups, hide/isolate/delete hidden, group color overlay
- ✅ `.oxb` project format, autosave, crash recovery, unsaved-changes prompt
- ✅ Background jobs for remesh/merge/decimate; scene-wide undo

### Release packaging ✅
Inno Setup installer, Flatpak (`io.github.crisprintsstuff.OxyBrush`), macOS universal app + DMG (0.1.0), portable archives, app icon, SHA-256 checksums, release-triggered workflow. *(Originally planned for Phase 3.)*

---

## Phase 3 — Sculpting depth and iPad 🚧 (3.1–3.4 shipped in v0.1.0-alpha; subdivision levels and touch layout in v0.2.0-alpha; performance first pass in v0.3.0-alpha)

The fundamentals that most separate OxyBrush from mature sculpting tools, plus the groundwork for an iPad version. Ordered so each step ships something visible and multiresolution lands before the features that depend on it.

| # | Feature | Details | Status |
|---|---|---|---|
| 3.1 | **Stroke control** | Stabilizer (lazy mouse), Stamp (drag to size), spray, Line, pressure curve; editable Curve strokes ([RFC 0004](rfcs/0004-curve-stroke.md), after 2.5.7) | ✅ 0.1.0 |
| 3.2 | **Masking and selection** | Box/lasso hide and mask (mask box and lasso follow symmetry since 3.0.8); mask by cavity, peaks, face group; blur/sharpen/grow/shrink mask; grow/shrink visible area | ✅ 0.1.0 |
| 3.3 | **Alphas and stencils** | Alphas ✅ (11 procedural CC0 + user PNGs, rotation, follow stroke; [RFC 0047](rfcs/0047-alpha-pack-tile-rotate.md) scale pack, dab **Tile**, **Roll**, rotate jitter, and **Mid Value** for signed height alphas). Stencils (screen-space overlays) ⏳ | 🚧 |
| 3.4 | **More brushes** | Polish, Planar Trim, Topological Move, Noise ✅. A dedicated Dam-style crease ⏳ (Crease covers most uses) | ✅ 0.1.0 |
| 3.5 | **Multiresolution** | Subdivision levels, quads by default (Catmull–Clark with creases, `MRCC` section, [RFC 0019](rfcs/0019-quad-subdivision.md)) or triangles (Loop) ✅, sculpt at any level with detail propagated upward, saved in `.oxb` (MRES section), undoable ✅. Repeatedly rebuild lower Catmull–Clark levels from a compatible closed quad mesh ([RFC 0036](rfcs/0036-rebuild-lower-subdivision-level.md), #366, #455, #611) ✅; tangent-space detail (so detail rotates with large low-level bends) ⏳. Level changes above 1M triangles run in the background (5.2M: ~0.7 s to switch, ~2–4 s to add) | 🚧 |
| 3.6 | **Performance to 10M triangles** | First pass ✅: parallel mesh build (3–4× faster level switches), parallel subdivision, grow-only chunk bounds per dab, level changes off the UI thread, decimation in parallel parts (1.3M→130k: ~0.7 s), narrow-band voxel remesh (330k triangles at resolution 128: ~0.3 s, at 512: ~2.4 s). ⏳ SIMD brush kernels, chunk frustum culling, measurements on real hardware at 10M | 🚧 |
| 3.7 | **Touch and tablet groundwork** (desktop first) | Gesture input layer (two-finger orbit, pinch zoom, two-finger tap undo) ✅; on-screen Smooth/Mask/Invert buttons replacing modifier keys ✅; touch-friendly layout with larger targets ✅; tooltips on a long-press, so they are not hover-only ✅; save when the app is suspended or focus lost ✅; vertical quick menu at cursor ✅. | ✅ 1.6.2 |
| 3.8 | **iPad build** | iPadOS target (wgpu/Metal, winit), small platform crate using `objc2` for iOS APIs, document picker and Files-app integration, generated Xcode project, CI job producing an `.ipa`. (1–2 wk) | ⏳ |
| 3.9 | **iPad and Apple Pencil polish** | Palm rejection (Pencil vs. finger), pressure tuning, simplified panel layout, testing on real iPads. (4–8 wk) | ⏳ |
| 3.10 | **TestFlight beta** | Signing and upload from CI; internal testers, then a public beta link. **Blocked on maintainer:** Apple Developer Program membership and App Store Connect API key (planned for later). (~1 wk once unblocked) | ⏳ blocked |

The [dense sculpt stroke benchmark](TESTING_GUIDE.md#profiling-dense-sculpt-strokes)
measures CPU brush and mesh updates through offscreen frame completion on 1M
and 10M triangle meshes. Dense dabs reuse face normals across neighboring
vertices and grow each incident chunk once per moved vertex. In one 10M Draw
run on Linux with Mesa software Vulkan and two Rayon threads, median CPU
normals-and-bounds time went from 9.64 ms to 9.23 ms and p95 from 49.27 ms to
42.25 ms. Results at 1M triangles varied with the brush.
The [Draw compute prototype](rfcs/0069-sculpt-pose-rigs.md#draw-compute-experiment)
now measures geometry parity and per-dab transfer cost alongside the CPU brush.
Hardware timing and a GPU-resident preview remain open.
The viewport now packs initial vertices directly in mapped upload memory and
bounds visible indices and exact face-group colors per draw partition.
[Initial viewport upload measurements](TESTING_GUIDE.md#profiling-initial-viewport-uploads)
track the upload peak separately from CPU mesh construction.
The CPU mesh builder releases reordered inputs before building adjacency and
normals. On a 5.12M-triangle Linux grid, peak process RSS fell from 427 to
310 MiB with default attributes and from 485 to 310 MiB with supplied mask,
paint, face groups, and visibility. Editable copies share vertex adjacency and
the read-only source and chunk index tables. One copy of the same attributed
grid added 188 MiB of CPU RSS, down from 296 MiB. The full cost of subdivision
and GPU residency depends on the sculpt and system.

Dense meshes store nearby face references as 16-bit offsets. Quad spheres
build directly from two rows per face with seam-only welding and have
exact quad counts from their topology ([RFC 0079](rfcs/0079-compact-face-adjacency.md)).

A piece that exceeds the GPU's per-buffer size now uses draw-local vertex
pages ([RFC 0078](rfcs/0078-paged-viewport-vertices.md)). Editable duplicates
share the vertex buffers until the first edit. On paged meshes, only the
touched pages are copied. Draw indices remain shared through sculpting and
painting.
For dense pieces, the desktop viewport keeps visible pages and evicts
older off-screen pages above its cache target.
The opt-in progressive preview shows a coarse surface of an active
multiresolution piece during navigation, then restores full detail in
bounded batches for the final camera view.
[Duplicate buffer verification](rfcs/0069-sculpt-pose-rigs.md#viewport-buffers-for-editable-duplicates)
measures the saved allocations and checks that the source remains intact.
The [dense mesh lifecycle profiler](TESTING_GUIDE.md#profiling-dense-mesh-open-duplication-and-editing)
breaks out process memory and shared viewport buffers during project open,
duplication, and the first stroke. **Help > Copy performance report** collects scene, memory, and buffer measurements directly from the running app.

**Exit criteria:** sculpt at 60 fps on a 10M-triangle multires mesh on reference hardware; OxyBrush runs on an iPad with Apple Pencil pressure (distributed via TestFlight once 3.10 is unblocked); every item has tests; README and user docs updated.

### iPad notes

- **iPad only.** No iPhone build is planned; the screen is too small for sculpting.
- **Order:** 3.7 needs no Apple account and benefits every platform, so it can start any time. 3.8–3.9 need a Mac or a macOS CI runner; 3.10 needs the paid Apple Developer Program.
- **Decision pending (before 3.8):** calling iOS APIs from Rust needs `unsafe`, which AGENTS.md currently forbids workspace-wide. The proposal is to allow it only in one small, reviewed platform crate.
- **Bonus of the Apple account:** the same membership allows notarizing the macOS app, removing the "Open Anyway" step for Mac users.

## Phase 4 — Workflow and experience 🚧 (items shipped from v0.4.0-alpha to v4.0.0-beta.17)

| Feature | Details | Effort |
|---|---|---|
| **Dynamic topology** | ✅ First version, **Dynamic detail** ([RFC 0006](rfcs/0006-dynamic-detail.md)): sculpting brushes split and collapse edges under the brush, detail relative to brush size, symmetry, masks, one undo step per stroke; smooth up to a few hundred thousand triangles. ✅ Even triangles: edge flips, relaxation along the surface and curved splits, and refining stays at the brush. ⏳ Incremental chunk-local edits (no full rebuild) for large meshes, constant detail and detail flood fill | 3–5 wk left |
| **Vertex color painting** | ✅ Paint brush, fills (all / cavities / peaks) respecting the mask, saved in projects. ✅ Color Filter (hue/sat/value/brightness/contrast/smooth/RGB). ✅ **Also paint** on sculpt brushes ([RFC 0052](rfcs/0052-also-paint.md)). ✅ Kept through remesh, merge, booleans and decimate. ✅ In glTF/GLB, PLY and OBJ exports. ⏳ Materials per region | 1–2 wk left |
| **OxyPose** | Beta. OxySpheres binding creates an armature parent in Pieces. Bind at any subdivision level, add levels to an already bound or imported skin, rename joints, and drag them in the viewport to pull or rotate a limb. Posing deforms the base cage before rebuilding finer levels with their sculpt detail. The project keeps joint labels, the full stack, and editable sculpt layers. Pose workers and Undo share [subdivision buffers](rfcs/0069-sculpt-pose-rigs.md#shared-subdivision-snapshots). [Deferred deformation](rfcs/0069-sculpt-pose-rigs.md#deferred-deformation) rebuilds through the visible level and applies captured masks and sculpt-layer offsets as finer levels are needed. Pending pose reconstruction runs in the background when switching levels. [Editable stroke transfer](rfcs/0069-sculpt-pose-rigs.md#editable-stroke-transfer) builds skin transforms through the finest level that contains a stroke. [RFC 0069](rfcs/0069-sculpt-pose-rigs.md) | Testing |
| **Pose authoring tools** | Joint naming, rigid attachments, the searchable pose library, and skin-weight painting are implemented in Beta. The pose library also works with older standalone mesh rigs. Use a sculpt mask when posing and apply weight edits with a brush or a region gesture. [RFC 0071](rfcs/0071-pose-authoring.md) | Testing |
| **Viewport joint dragging** | Pull a joint marker to pose a short chain in the viewport. Click a bone to rotate its branch independently about the parent pivot. Choose Local or World rotation axes, and hold one joint in place with a pin. The drag previews the skeleton and applies in one Undo step. [RFC 0072](rfcs/0072-viewport-joint-pulls.md) | Testing |
| **Sculpt layers** | ✅ Living strokes groups with strength and visibility controls, editable sculpt and paint across subdivision levels, masked gizmo poses, and glTF shape key export | done |
| **Weight transfer** | In OxyPose, send subtracted skin weight from the painted joint to a chosen destination. Copy all weights between matching base meshes or bind with empty weights for manual painting. [RFC 0071](rfcs/0071-pose-authoring.md) | Testing |
| **Joint hierarchy** | Expand parent branches in the OxyPose Joint picker to select a joint for posing or attachment. [RFC 0069](rfcs/0069-sculpt-pose-rigs.md) | Testing |
| **Symmetry repair and projection** | ✅ Symmetrize (any axis, weld). ✅ Scene Project brush. ✅ **Project detail** Phase 1 ([RFC 0051](rfcs/0051-detail-reproject.md), [#516](https://github.com/crisprintsstuff/OxyBrush/issues/516)): Mesh > Project detail / Project onto… snaps the active piece onto other pieces (closest point; background job). ✅ Mask protection, vertex color transfer, and projection on the active subdivision level. ✅ Subdivide and project from Mesh | 1–2 wk left |
| **Deformers and posing** | ✅ Mask-driven posing with the transform gizmo (pivot on the mask edge, soft falloff). ✅ Curve Move: bend and stretch a part along an editable curve ([RFC 0005](rfcs/0005-curve-move.md)). ✅ An open curve is saved with the project. ✅ Deform window: bend, twist, taper, skew, flatten, squeeze, sag, inflate, spherize, noise, smooth, polish and relax for the whole piece, held back by the mask ([RFC 0016](rfcs/0016-deform-window.md)). ✅ Surface Noise Phase 1: scale / strength / octaves / seed / pattern window with live preview and Apply ([RFC 0045](rfcs/0045-surface-noise.md), [#541](https://github.com/crisprintsstuff/OxyBrush/issues/541)). ✅ Surface Noise alpha images, projection controls, and inverted displacement (RFC 0045). ⏳ Twist and taper along the curve; topological masking from a click; Surface Noise response curve / layers | 4–6 wk |
| **Transform gizmo** | ✅ Move, rotate and scale pieces and masked regions in the viewport. ✅ Plane handles, snapping (Shift), typed values, pivot and axis choices (bounding box, ground, origin, surface, view), mirror, put on the ground, centre at origin. ⏳ Gizmo tools for the local agent | 1–2 wk |
| **Living strokes** | ✅ Phases 1–3 done (exact replay deferred) ([RFC 0017](rfcs/0017-living-strokes.md)): an option (off by default) that keeps every stroke editable. The Strokes panel fades, deletes or solos any past stroke without undoing later work, with undo, a memory budget and baking on topology changes; "Keep only where unmasked" takes part of a stroke away; groups work as sculpt layers (strength, show/hide, rename, merge, ungroup); sculpt and paint layer strengths stay editable across subdivision levels (#599); strokes are saved in `.oxb` (`STRK`); plugins (API 4) and agents read and edit strokes and groups; Mirror copy and Split by side; glTF/GLB exports carry groups as shape keys. Exact replay deferred until testers need it. ✅ **Recipes, phase 1** of editable strokes and portable detail ([RFC 0025](rfcs/0025-editable-and-portable-strokes.md)): with Living strokes on, a stroke also keeps what was drawn (`STRI`), and running it again makes the same stroke. Curve strokes, stamps, lines and a freehand stroke kept instead of edited as a curve are included, and a captured alpha still matches after save and open. Dynamic detail (on, whether or not the mesh was rebuilt), Curve Move and whole-piece tools (Deform, the gizmo) are not. ✅ **Edit settings, phase 2:** Edit… (or double-click) changes a stroke's brush, Raise/Carve, size, strength, falloff, alpha or spacing and sculpts that stroke again; later strokes keep their stored change. Esc cancels. A stroke with no recipe says why. ✅ **Edit path, phase 3:** Edit path opens the stroke's trajectory as an interactive Catmull-Rom curve on the surface. Dragging control points reshapes the curve and re-sculpts the stroke live, with undo support and point editing (add/delete/move). ✅ **Recipe Box (was Parts Bin) & Details, phases 4 & 5:** ([RFC 0026](rfcs/0026-parts-bin.md), [RFC 0025](rfcs/0025-editable-and-portable-strokes.md)): save stroke groups as reusable `.oxydetail` parts with dimensionless coordinates and anchor frames. Viewport bottom drawer strip with category filters, drag-and-drop placement, interactive choice dialog (Place one, Mirror pair, One centered copy, Mirror halves match), and saved placed parts in `.oxb` `PART` sections. Tester-facing summary in [PLANNED_FEATURES.md](PLANNED_FEATURES.md) | done |
| **Freehand and Space strokes** | Freehand spreads dabs across long pointer moves within its per-update budget. Space can finish the remaining spaced dabs after release and records their sampled pressure. | Testing |
| **Brush presets and editor** | ✅ Presets (see below). ✅ Focal shift for every falloff, and S/U/I/O sliders under the pointer. ✅ Favorites strip, starred presets, rename/duplicate, palette `Preset:` entries ([RFC 0049](rfcs/0049-custom-brush-shelves.md) Phase 1). ✅ Named shelves with brushes and preset buttons. ⏳ Dedicated brush editor window | 1–2 wk |
| **Insert-mesh and primitive brushes** | ✅ Insert Primitives brush (v2.0.0-beta): sphere, cube, cylinder, cone, torus and plane, dragged out on the surface, with the existing geometry auto-masked and a new face group per primitive. ✅ Tube tool: a tube along a drawn, editable path ([RFC 0009](rfcs/0009-tube-tool.md)), editable again after Accept, with Twist, Spin (coil) and Braid (three strands, Spread and Turn). ⏳ Tube points snapping to the surface, profiles, joining into the model. ⏳ Stamping your own meshes (eyes, bolts, teeth) | — |
| **Viewport Measure** | Pick points on a visible mesh for distance or angle, with vertex snapping and project units. [RFC 0080](rfcs/0080-viewport-measure.md) | Testing (2026-12-09) |
| **Dedicated Decimate** | Triangle or percentage targets, background calculation, actual counts, and original/reduced viewport comparison. Apply in one Undo step. [RFC 0075](rfcs/0075-dedicated-decimate.md) | Testing |
| **Discord Rich Presence** | Opt-in activity card via the local Discord desktop client. [RFC 0083](rfcs/0083-discord-rich-presence.md) | Beta v6.0.0-beta.5 |
| **VDM stamps** | Signed RGB EXR import, interactive vector displacement stamps, and EXR baking from sculpted UV-mapped planes, with bake references stored in the project. Portable brush presets embed their VDM map. Sculpt Patches can replay recorded VDM stamps on a rebuilt checkpoint. [RFC 0084](rfcs/0084-vdm-stamps.md) | Presets in beta v6.0.0-beta.5.6. Replay in beta v6.0.0-beta.5.7. |
| **Voxel sculpting from an existing mesh** | Convert a closed mesh into an independent SDF draft with volume brushes, masks, and editable project saves. Follow-up work includes handling open shells and larger sources. [RFC 0082](rfcs/0082-sdf-modeling.md) | Closed-mesh conversion in Beta v6.0.0-beta.5.8 |
| **Styled SDF preview pages** | ✅ [RFC 0082](rfcs/0082-sdf-modeling.md#incremental-styled-preview-pages) Incremental geometry and color uploads with reset and removal support. |
| **SDF modeling** | Editable spheres, boxes, cylinders, capsules, and rounded boxes with viewport transforms, ordered Add, Subtract, and Intersect operations, per-shape blend and enable settings, up to three levels of editable groups with uniform scale and group Booleans, opt-in GPU ray marching with adaptive viewport quality and conservative shape skipping for primitive-only drafts, Add and Carve Volume with blend, height-controlled Add Volume, depth-controlled Carve Volume with Flat and V-groove profiles, editable Add and Carve curves, paintable volume masks, local Smooth and Grab Volume, adaptive mesh detail, compact signed field tiles with bounded coarse sampling in smooth edited and unedited regions, checkpoints, and local preview meshing, editable stacks and strokes in `.oxb`, and a one-step mesh bake at up to 512 cells. Brush commits reuse unaffected field and contour tiles when the grid stays the same. Bake a separate piece directly into OxyRemesh flow guides for quad review. [RFC 0082](rfcs/0082-sdf-modeling.md) | Bake handoff in v6.0.0-beta.5.7. Height limit and Grab Volume in v6.0.0-beta.5.8. The shared engine also supports capped Emboss and Engrave, model-unit Push clearance, inward Shell thickness, independent local XYZ scaling and linear arrays for OxyShape. ✅ [Array round trips](rfcs/0082-sdf-modeling.md#linear-arrays) preserve the source rows and modifiers. |
| **SDF color blending** | ✅ Continuous transitions for new models. Older models keep Legacy colors until explicitly changed. |
| **SDF mesh smoothing** | ✅ Bounded post-processing for Dual Contouring, including editable mesh sources, adaptive detail and volume strokes. |
| **Independent relief edges** | ✅ [RFC 0082](rfcs/0082-sdf-modeling.md#independent-relief-edges) Smooth or chamfer each junction on shapes and groups. SDFM v30 stores the optional secondary edge. |
| **Nested SDF groups** | ✅ [RFC 0082](rfcs/0082-sdf-modeling.md#nested-groups) Edit three group levels and retain their transforms, Booleans, arrays and colors through preview, bake and reopen. |
| **SDF stack capacity** | ✅ [64 expanded slots](rfcs/0082-sdf-modeling.md#expanded-stack-capacity). Updated 2026-12-21. |
| **Voxel Sculpt** | Bore through a solid, turn a tunnel with Carve Path, build into empty space with Add Clay, and soften the surface with Smooth Volume. Hold Shift during a path stroke to change depth. Live previews upload changed viewport regions, and field checkpoints accelerate undo. Save and reopen the editable volume. [RFC 0085](rfcs/0085-voxel-sculpt.md) | Desktop Beta v6.0.0-beta.5.8 |
| **Text and SVG geometry** | Text with bundled or local fonts and SVG fill and stroke extrusion are in Beta. Both have a viewport draft, curved baselines, tangent or conformed surface placement, and independent edge finishes. [RFC 0074](rfcs/0074-text-and-svg-geometry.md) | Testing |
| **Hard-surface tools** | ✅ Screen-line cutting tools (v2.5.0-beta): Plane Clip (flatten to a plane), Line Split (new face group along a line), Cut Away (cut and cap watertight). ✅ Cutter shapes (rectangle, lasso, circle, ellipse, curve) for those brushes (#492). ⏳ Edge-preserving polish | — |
| **More masking** | Mask by normal angle or topology; one mask per face group | 1–2 wk |
| **Viewport & lighting** | ✅ **Split view** Phase 1 ([RFC 0054](rfcs/0054-split-view.md)): two panes (left/right or top/bottom) with independent cameras. Screen-space ambient occlusion, cavity shading and optional anti-aliasing ✅, user-imported matcaps ✅, flat shading ✅, 45° view snapping ✅, gradient or flat background with colors ✅, focal length (15–200 mm, remembered) ✅, surface-aligned brush cursor (optional, off by default) ✅, viewport X-ray with active-piece scope ✅, snapped orthographic grids ✅, [reference image planes on all six orthographic views with live placement and editable landmark alignment](rfcs/0042-reference-image-planes.md) ✅. ⏳ Dynamic studio lights (directional, point, spot), atmospheric distance/depth fog, shadows, wireframe overlay, floor grid, turntable/still image export, material per piece | 3–5 wk |
| **Path tracer renderer** | Progressive hardware-accelerated / compute path tracer for photorealistic render previews, realistic contact shadows and ambient lighting | 4–6 wk |
| **Python plugin system** | ✅ Sparse geometry patches, grouped undo, source attribution, desktop light data and temporary viewport images for Python/MCP and in-app WASM ([RFC 0053](rfcs/0053-mcp-geometry-write.md)). ✅ Pure-Python SDK and a Plugins menu that talk to the app over the local MCP server (v0.5.0-alpha), with example plugins. ✅ In-app WebAssembly plugins with panels, commands, mesh edits through undo, and viewport overlays, sandboxed ([RFC 0011](rfcs/0011-wasm-plugins.md)). ✅ Read access for plugins (structured scene and camera, change events, binary geometry; [RFC 0007](rfcs/0007-plugin-api-read-access.md)). ✅ API 2 (mask, vertex color, new pieces), `.oxyaddon` packages, a Plugins menu, built-in plugins (Displace, Mask by Height, Color Ramp, Array, Measure, Squash) and Remove. ✅ API 3 ([RFC 0013](rfcs/0013-plugin-api-3.md)): face groups, hidden faces and topology edits, live preview with Accept, toggles/choices/colors/labels, remembered settings, progress and Stop; [plugin guide and API reference](plugins/README.md). Bundled showcase plugins for that surface: Group by Angle, Hide Faces by Angle, Fill Holes, Simplify Mesh and Color by Group. ✅ MCP/Python `set_geometry` for positions, vertex color and mask ([RFC 0053](rfcs/0053-mcp-geometry-write.md), [#555](https://github.com/crisprintsstuff/OxyBrush/issues/555)). ⏳ partial/sparse writes for large meshes, selection and cursor context, shortcuts for plugin commands, procedural brushes and import/export filters as plugins | — |
| **Blender bridge** | ✅ First version ([RFC 0010](rfcs/0010-blender-bridge.md)): Send to OxyBrush from Blender, Send back (and close), OBJ exchange, objects kept when vertices are unchanged; the add-on in `integrations/blender/` (GPL-3.0-or-later). ✅ Extension validated in Blender 4.3.2 and ZIP added to the release workflow. ✅ Interactive OBJ round trip verified on Blender 4.3.2 for Linux. ⏳ Publishing on extensions.blender.org, glTF exchange | 1–2 wk |
| **Brush presets** | ✅ Save, apply, share as codes and files; starter presets. ✅ Favourite presets (star + palette) and multiple named shelves | — |
| **Interface** | ✅ First friendliness pass (welcome window, brush/alpha/material previews with thumbnail pickers, brush icons and tooltips, toolbar with Raise/Carve, view strip and axis gizmo, gradient background, collapsible sections, status-bar hints). Layouts (Standard, Compact, Touch, Workstation), arrangeable panels (shelf left/bottom/right, panel side, centered size/strength bar), drag-to-reorder brushes and remembered interface settings ✅. Command palette (Ctrl+K), type-to-pick brush finder (Space), recent files and a built-in searchable guide ✅. Quick menu at the cursor (right click / hold Q), middle-drag panel scrolling ✅. Keymap editor, mouse-navigation presets (OxyBrush and MMB orbit) and optional Ctrl-carve / Alt-mask gestures ✅. A tooltip on every control (what it does, plus the shortcut from one shared list), and the same text on a long-press in the Touch layout ✅. ✅ Brush settings remembered between sessions. ✅ Favorites and named shelves for brushes and presets ([RFC 0049](rfcs/0049-custom-brush-shelves.md)) | 1–2 wk |
| **Updates** | ✅ Stable and Beta channels, opt-in checks, and verified downloads ([RFC 0002](rfcs/0002-updates.md)). ⏳ Release signing key (maintainer), smoother macOS install once notarized | — |
| **Local AI agents** | ✅ Opt-in MCP server on `127.0.0.1` (and `oxybrush-cli mcp` over stdio) so an agent on this machine can sculpt alongside you ([RFC 0003](rfcs/0003-mcp.md)). Off by default; edits are ordinary undo steps labeled `Agent:`. ⏳ More tools (gizmo, alphas as brushes, subdivision levels) as those settle | — |
| **Accessibility audit** | Review with disabled artists; fix findings (RFC-0001 §5) | 2 wk + fixes |

- **Matcap color selector** (Beta) · Live tint and brightness for the scene or active piece, with project persistence and undo ([RFC 0089](rfcs/0089-matcap-color-selector.md)).

## Proposed next work

**Beta focus** · [UV editing](rfcs/0067-texture-paint.md#character-unwrap-quality) and
[OxyRemesh](rfcs/0044-auto-retopology.md). Use the repaired Ork to improve hand and finger shells while preserving
the connected head chart. Test texel density, distortion, overlap, and undoable UV edits. On the same Ork, measure
quad spacing, guide alignment, and how closely OxyRemesh hits the face target. Use eyelids, hole rims, the open tube,
and the two-cutout sheet to verify closed loops, preserved openings, and predictable recovery.

- [Delete and dissolve edges in Poly Edit](rfcs/0040-poly-edit-delete-edge.md)
  exposes separate actions for opening a hole and merging faces.

- [Per-brush Accumulate](rfcs/0039-brush-accumulate.md) adds a buildup
  switch for Draw, Inflate, Clay, and Clay Strips.

- [Paint color jitter](rfcs/0041-paint-color-jitter.md) adds hue, saturation, and value
  variation per stroke or per dab, with repeatable editable strokes.

- [OxySpheres quad base mesh](rfcs/0038-oxyspheres-quad-base-mesh.md)
  builds an experimental cage for chains and connected joints with up to
  six links each. Resolution, Blend, and up to two subdivision levels are available.
  Tight three-way junctions can retry with narrower sockets.

- ✅ [Poly Edit box and lasso selection](rfcs/0035-poly-edit-area-selection.md)
  for visible faces, edges, and points (#299).
- [Rebuild lower subdivision levels](rfcs/0036-rebuild-lower-subdivision-level.md)
  for compatible quad meshes with a single dense level.
- [Geometry-only 3MF export](rfcs/0037-3mf-export.md) with physical
  units and separate pieces.

## Phase 5 — Hardening & release polish 🚧

- **Import topology inspection** reports edge and face findings for each piece in the latest mesh import and offers undoable face repairs and hole filling ([RFC 0057](rfcs/0057-import-topology-inspection.md)).
- **Topology Diagnostics & Cleaning**: 2-manifold diagnostics in the UI (`Mesh > Topology diagnostics…`), edge boundary inspection, degenerate triangle cleanup (`clean_degenerate_triangles`) with full undo/redo history.
- **Workstation layout**: optional dense docked layout (`UiLayout::Workstation`) with a two-column brush shelf and the main controls (Raise/Carve, size, strength, focal shift) in the top bar; pairs with the Matte theme.
- **Robustness**: `.oxb` stays readable across versions, undo covers every edit, and the workspace forbids `unsafe`. ⏳ Measured 10M-triangle performance gate on reference hardware (3.6).

## Parallel tracks

| Track | Status | Next step |
|---|---|---|
| **3D-print tools** | ✅ | Wall-thickness check, hollowing with drain holes (sparse voxels), split into parts with alignment keys, real-world units and material weight estimation. |
| **Tablet input** | ✅ | Tablet pressure pipeline (CursorMoved/Touch/AxisMotion/TouchpadPressure), pressure response curves, multi-touch gestures (pinch zoom, orbit, two-finger tap undo). |
| **ZBrush file research** | 🔬 M0 | Tooling done. Blocked on owner-provided `ztl-dump`/`ztl-diff` output from real files. See [docs/formats/zbrush/ROADMAP.md](formats/zbrush/ROADMAP.md). |

## After 1.0 (1.x / 2.x)

- ✅ Manual retopology: draw quads on a sculpt ([RFC 0012](rfcs/0012-retopology.md)), with X symmetry and Subdivide and project. ✅ Contour rings, surface-drawn quad strips, and freehand Strokes in Beta. Contour, Strokes, and Draw strip support Mirror across X and share seam vertices. ✅ Draw strip can extend a cage from an open border edge. ✅ Edge slide adjusts existing edges and loops on the live surface ([RFC 0055](rfcs/0055-retopology-contours.md)) ✅ Current-camera cage visibility and picking for exposed edge and face fragments during orbit ([#102](https://github.com/crisprintsstuff/OxyBrush-Beta/issues/102)).
- 🚧 Poly Edit, polygon modeling by faces, edges and points ([RFC 0018](rfcs/0018-poly-edit.md)): ✅ polygons of any size with face groups (`PLYC`), ✅ face actions extrude, inset, move, delete with reach and X mirror; ✅ Flip Normals on picked polygons; ✅ edge actions insert loop (slide), delete edges/loops, extrude border, close hole; ✅ point actions move (drop to weld), delete; ✅ edge slide, Repeat (Y); ✅ phase B: bevel faces and edges, bridge (rows, twist), split face, spin edge, equalize; ✅ phase C: edge and point creases (`CRSE`), Catmull–Clark with semi-sharp creases, live smooth preview, Subdivide (smooth) and Smooth and sculpt; ✅ element modes Faces, Edges, Points and Auto (1-4), with picks of each kind and conversion between them ([RFC 0023](rfcs/0023-poly-edit-element-modes.md)); ✅ Smooth preview also in Topology outside Poly Edit ([RFC 0048](rfcs/0048-dynamic-smooth.md), #447)
- 🚧 **OxyRemesh** ([RFC 0044](rfcs/0044-auto-retopology.md)): Phase 1–3 Instant Meshes fields ship; Phase 4 partial — Autoremesher-style dual cleanup (hole fill, short-edge / 3-cycle collapse, seal + voxel fallback) and gated isoline extraction with fitted cut charts and integer-aligned seams. Closed inputs require a boundary-free result ([#551](https://github.com/crisprintsstuff/OxyBrush/issues/551)). In Beta, draw and edit multiple flow guides on the source, preview quad edges and check coverage of guides and sharp creases, then apply with one Undo step. Closed rectangular solids get a joined grid on their flat faces. Voxel recovery can pair neighboring triangles to reduce recurring junctions. Closed islands in one piece share the face budget and rebuild separately. Dense targets can use source polygon refinement to preserve the exact surface, separate closed islands and UVs. The preview can mark junctions and fit a shared grid between two open guides. Adaptivity samples thin parts on the original surface, and the sculpt mask can request finer quads. Several closed guides can be locked to separate fitted edge rows on one mesh. If nearby locks compete for a row, the fitter retries with missed guides first. Source-based recovery fits the rows in one cage for curved regions on closed connected meshes. Recovery removes excess edges along the guide and evens out the surrounding quads. Radial guide charts use a shared grid for closed shells that can be sampled from their center. Guided triangle pairing can recover other closed bakes when field extraction fails. Unguided closed pieces can recover by reducing and pairing source faces while preserving openings and checking surface coverage and volume. Failed rebuilds can identify non-manifold edges, winding issues and duplicate triangles on the source. Projection shortens steps around sharp rims, and closed guided pieces keep their opening count. Neighboring seam loops can exchange a one-cell offset correction. General joint integer optimization and coverage on curved sculpts are still open. OxyRemesh can refine a coarse cage into denser quads, keep matched rows along source creases, and use surface-following guides to steer the coarse solve and recover missed creases in the dense result. Refined flow balances dense quad spacing around pinned guides and creases. Rounded boxes with broad planar sides can start from a shared quad grid. ⏳ Full Autoremesher-quality remesh / QuadriFlow research
- 🚧 **Show remesh density** ([RFC 0050](rfcs/0050-remesh-density-preview.md), [#552](https://github.com/crisprintsstuff/OxyBrush/issues/552)): Phase 1 AABB grid of Remesh / OxyRemesh cell size. Phase 2: surface-hugging cells, remembered toggle
- ✅ OxyRemesh previews show the reconstruction method and the share of irregular junctions for comparing face targets. Previews report the longest connected row per guide, and open guides can lock to a safe fitted row in the preview cage.
- 🚧 Refined OxyRemesh can carry one open guide as the center edge row of a fitted coarse quad strip. It can use the cage boundary directly when there is no regular pair of rails. Dense projection fits the locked row and its neighbors in stages and recovers nearby flow and creases. Complex curves can still fall back to the regular cage. See [RFC 0044](rfcs/0044-auto-retopology.md#lock-an-open-edge-row).
- 🚧 The optional shared chart grid in OxyRemesh can carry a row over a fitted cut seam. Field refinement follows the original mesh-neighbor pairs between hierarchy levels, including on thin surfaces. Transporting the field across faces and sharing offsets along seams reduces unnecessary cuts. The solver checks fixed-triangle orientation while choosing integer offsets and repairs remaining local folds with seam transitions held exact. Complex sculpts can still fall back to regular OxyRemesh.
- ✅ OxyRemesh keeps multiple clean rims open on a connected shell. Source recovery can reuse each original rim and steer nearby quad edges along flow guides when field fitting fails.
- Live (non-destructive) booleans
- 🚧 Armature spheres for base meshes, **OxySpheres** ([RFC 0034](rfcs/0034-oxyspheres.md)): ✅ tree of spheres with X mirroring, smooth skin (round cones, blended), the spheres kept as a piece of their own to make meshes any time (`ARMS`); ✅ quad base mesh with loops through joints of up to six links, junction triangle pairing to reduce pinch points, Subdivision, Resolution and Blend ([RFC 0038](rfcs/0038-oxyspheres-quad-base-mesh.md), #477); ✅ branch rotation and link twisting (#626); ⏳ binding a mesh. Curve/tube and insert-mesh brushes
- Polygon modeling (extrude, bevel, inset, edge loops) and creased subdivision preview
- 🚧 Surface instances: copy a piece onto the faces, points, edges, a group or a scatter of another piece as live instances, rigid or fitted into each face, then make them real ([RFC 0022](rfcs/0022-surface-instances.md)). Phase 1 done: rigid copies on faces, points and face groups, orientation, size, lift and random variation, Edit source, Make real, saved in `INST`. Phase 2 now has masked placement, even scatter, scatter on mask/group (`INS3`), and Flow orientation. Next: edge placement, tiling and hand exclusions; then fitted copies and glTF instancing export
- ✅ **Scale cover** Phase 1–2 (“Dino mode”): Tools > Scale cover… with built-in plate library, Flow orientation, scatter / scatter-on-mask / scatter-on-group, multi-type from face groups, size and spacing gradients along an axis, Edit source / Make real ([RFC 0046](rfcs/0046-scale-cover.md)); Phase 3 fitted plates / vertex-color types still open
- 🚧 Gaussian splats: Place and crop a PLY scan in Beta, convert it to a sculptable piece with vertex colors, or bind the scan to follow the sculpt. Bake or export a posed crop and carry bindings through Voxel Remesh and OxyRemesh. Direct editing and Blender round trips are planned. [RFC 0021](rfcs/0021-gaussian-splats.md)
- 🚧 Recipe Box ([RFC 0026](rfcs/0026-parts-bin.md)): save and place editable stroke groups. Library rename, categories, variations, reorder and delete are implemented. Curved-surface placement awaits the surface walk in RFC 0025.
- 🚧 Texture painting ([RFC 0067](rfcs/0067-texture-paint.md)). Beta has editable base color, roughness, and metallic layers with paintable masks, linked UV editing, and composited PNG export. Auto Unwrap joins nearby charts on curved surfaces when the result preserves marked seams and passes stretch and overlap checks. Pan and zoom the UV pane independently with all visible edges and points drawn. Review proposed seams, stretch, and overlaps before applying a layout. Dense OxyRemesh outputs can generate new UVs with overlap checks and tighter packing. Auto Unwrap can rejoin small fragments along unmarked borders while keeping larger shells in shape. Existing UV seams can guide a larger face and scalp chart. For fragmented limb sections, Auto Unwrap can try a lengthwise seam and fit both sides as one chart. A hand-outline cut can extend a shell through the palm and into the fingers while limiting fingertip compression. Covering every finger and automatically placing other anatomical seams remain open. Cut islands, stitch matching borders, relax interiors with borders held in place, or re-unwrap one island in the UV pane. Pins hold individual UV points during Relax and unwrap and save with the project. Select UV points, edges, or shells with Box, Lasso, Ellipse, or Circle and see the selection on the model. Move, rotate, or uniformly scale selected UVs. Pack all existing shells into one tile or pack a selection around stationary UVs. Completed edits are undoable and Auto Unwrap retains its review preview. Project strokes across UV seams, switch channels or orbit to paint another side, and apply the whole draft in one Undo step. Stamp or brush through a stencil into base color, roughness, or metallic using grayscale or packed maps. Retouch with Eyedropper, Clone, and Blur. Generate editable masks from sculpt masks, face groups, cavities, or peaks. Bake vertex color into an editable Paint layer. Stamp a PNG or JPEG into vertex colors on meshes without UVs ([#89](https://github.com/crisprintsstuff/OxyBrush-Beta/issues/89)).
- 🚧 UVs carried through import, subdivision levels and export ([RFC 0020](rfcs/0020-uvs.md): import from OBJ and glTF, subdivision levels, saving and export done; Poly Edit and checker display next); UV unwrap; normal/displacement map baking
- ~~glTF export~~ ✅ (glTF/GLB and PLY export, LOD chain, split pieces, `oxybrush-cli`); FBX geometry import ✅ (7.x binary/ASCII & 5.8/6.x ASCII/binary); ✅ FBX 7.x armature and linear skin exchange in Beta, with a bone along each distinct OxySpheres guide link ([RFC 0076](rfcs/0076-fbx-rig-interchange.md)); USD export; send-to-Blender bridge
- WASM & Python plugin APIs and automation scripting
- Interactive path tracer viewport renderer & turntable rendering
- Multi-light studio setups, environment lighting & atmospheric depth fog
- Hair/fiber and mesh instancing
- ✅ Pack small runs of changed vertices directly into viewport upload memory. [RFC 0069](rfcs/0069-sculpt-pose-rigs.md#direct-staging-for-viewport-uploads)
- ✅ Keep the Sculpt header compact without shortening sliders and skip redundant piece-setting uploads during navigation. [RFC 0062](rfcs/0062-desktop-workspaces.md) · [RFC 0069](rfcs/0069-sculpt-pose-rigs.md#piece-settings-during-navigation)
- ✅ Build dense wireframe indices in parallel and adjust opacity and color in the viewport tools. [RFC 0069](rfcs/0069-sculpt-pose-rigs.md#dense-wireframe-builds)
- Exploratory: [GPU sculpt stroke profiling and prototype](rfcs/0069-sculpt-pose-rigs.md#klay-references), OpenXR, opt-in AI plugins

## Not planned

- A 2.5D "pixel with depth" canvas: a legacy approach modern sculpting tools don't need.
- Bundled AI generation in the core (plugins only, opt-in).

## Known limitations (v5.0.0-beta.2)

- Older OxyBrush betas may treat an empty-scene `.oxb` file as damaged because earlier readers require at least one piece.
- macOS: not notarized (first launch needs "Open Anyway"); opening `.oxb` files by double-click is new and not yet confirmed on a Mac; `.oxb` files could show a generic "?" icon when macOS missed the app's document types; OxyBrush now registers itself at every start from its installed location (since 4.0.0-beta.2), not yet confirmed by testers
- Alphas captured or loaded in a session stay in the list after closing a project and are saved with the next one too
- Import scaling guesses from size alone: an import more than 8× larger or smaller than the scene is scaled by a power of ten (one Undo keeps the original size); several files imported together share that one factor so their relative sizes stay; the box/lasso hide and show tools don't follow symmetry yet
- Last stroke: Replay stamps the most recent Freehand stroke again while its recipe and topology still match; Edit as curve / Curve Move / tube only while that stroke is still the newest change on its piece; per-piece undo can't undo the creation of pieces made by Join, Duplicate or Split (use whole-scene undo)
- Deform window: only Twist has been tried in the running app (the others by tests); axis choices aren't remembered between sessions; heavy smoothing at full strength previews at about 10 frames a second on a million triangles
- Symmetrize welds only points that lie on the middle plane: parts that don't reach the middle (two eyes, say) are mirrored but not joined, and both halves share the same face groups
- Decimation takes about a second for a million triangles (runs in the background)
- Open surfaces remesh to a thin shell; the Regular Grid engine is capped at resolution 320 (the default sparse engine goes to 1024)
- Voxel remesh Preserve volume option prevents shrinkage and loss of silhouette mass over successive remeshes
- Subdivision levels: changes above 1M triangles run in the background (the piece can't be edited or saved until they finish); remesh, decimate and single subdivide remove the levels (undo restores them)
- Saving to network drives: the fallbacks were tested only with simulated failures, not on a real SMB share
- Touch gestures (pinch, two-finger orbit and undo) and pen pressure are implemented but untested on real touchscreens and most tablets; native Wayland requires tablet-v2 and X11 requires an “Abs Pressure” axis
- Windows installer is not code-signed (SmartScreen warning)
- Dynamic detail rebuilds the whole piece on each refine: smooth up to a few hundred thousand triangles, behind the brush around a million; Freehand strokes only; one row of thinner triangles where fine detail meets the untouched mesh
- Curve Move: changing its reach with a curve open is slow on dense meshes (100–200 ms at 1.3M triangles); only one curve at a time, and an applied curve can't be edited again
- Tube tool: points move on the view plane (no surface snapping); the tube stays a separate piece until merged; only a piece's latest tube can be edited again, and not once it's sculpted
- Blender bridge: interactive OBJ round trip verified on Blender 4.3.2 for Linux. Sends use the running receiver window in the same profile. Other platforms still need interactive verification.
- In-app plugins: writes replace a whole piece's attribute (slow on very large meshes); a preview shows only the active piece; add-ons are not signed
- Poly Edit: a rounded bevel's corner where three edges meet is one many-sided face, not a grid; Smooth and sculpt hands over the subdivided mesh, and Ctrl+D then adds (Loop) subdivision levels on top, not more Catmull–Clark ones; the edge and point highlight is drawn through the model; hovering checks every face, so it is meant for low-polygon pieces; the first change to a converted piece's faces drops its mask and vertex color
- Retopology Contour builds strips from closed cross-sections. In Beta, Draw strip adds a row of quads along a viewport stroke and joins it to the cage when the stroke starts on a border edge. Tab+drag extends a border by one quad. Edge slide adjusts an edge or loop without changing connectivity.

---

### Updating this file

