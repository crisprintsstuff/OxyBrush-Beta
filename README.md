<p align="center">
  <img src="docs/images/beta-banner.jpg" alt="OxyBrush — Open-Source 3D Digital Sculpting App" width="100%">
</p>
<h1 align="center">OxyBrush Beta</h1>


<p align="center">
  <a href="https://github.com/crisprintsstuff/OxyBrush-Beta/releases"><img alt="release" src="https://img.shields.io/github/v/release/crisprintsstuff/OxyBrush-Beta?include_prereleases&logo=github&label=release"></a>
  <a href="https://github.com/crisprintsstuff/OxyBrush-Beta/actions/workflows/ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/crisprintsstuff/OxyBrush-Beta/ci.yml?branch=main&label=CI&logo=githubactions&logoColor=white"></a>
  <img alt="stage" src="https://img.shields.io/badge/stage-beta-orange">
  <a href="rust-toolchain.toml"><img alt="language" src="https://img.shields.io/badge/language-Rust%201.99-dea584?logo=rust"></a>
  <img alt="platform" src="https://img.shields.io/badge/platform-Windows%20%7C%20Linux%20%7C%20macOS-0078d4">
  <a href="#license"><img alt="license" src="https://img.shields.io/badge/license-MIT%2FApache--2.0-4c1"></a>
  <a href="https://github.com/crisprintsstuff/OxyBrush-Beta/releases"><img alt="downloads" src="https://img.shields.io/github/downloads/crisprintsstuff/OxyBrush-Beta/total?label=downloads"></a>
</p>


<p align="center">
  <a href="https://github.com/crisprintsstuff/OxyBrush-Beta/releases/tag/v6.0.0-beta.15"><b>Download</b></a> ·
  <a href="https://crisprintsstuff.github.io/OxyBrush-Beta/"><b>Try in browser</b></a> ·
  <a href="https://github.com/crisprintsstuff/OxyBrush/wiki"><b>Wiki & Docs</b></a> ·
  <a href="https://discord.gg/Vfm7Km7xvG"><b>Discord</b></a> ·
  <a href="#whats-in-beta">What's in Beta</a> ·
  <a href="docs/TESTING_GUIDE.md">Testing guide</a> ·
  <a href="CHANGELOG.md">Changelog</a> ·
  <a href="docs/ROADMAP.md">Roadmap</a> ·
  <a href="docs/PLANNED_FEATURES.md">Coming next</a> ·
  <a href="https://github.com/crisprintsstuff/OxyBrush-Beta/issues/new?template=bug_report.yml">Report a bug</a>
</p>

<p align="center">
  <a href="https://cash.app/$CrisPrintsStuff">
    <img src="https://img.shields.io/badge/Cash%20App-00C244?style=for-the-badge&logo=cashapp&logoColor=white" alt="Cash App" />
  </a>
  <a href="https://venmo.com/CrisPrintsStuff">
    <img src="https://img.shields.io/badge/Venmo-3D95CE?style=for-the-badge&logo=venmo&logoColor=white" alt="Venmo" />
  </a>
  <a href="https://paypal.me/CrisPrintsStuff">
    <img src="https://img.shields.io/badge/PayPal-00457C?style=for-the-badge&logo=paypal&logoColor=white" alt="PayPal" />
  </a>
</p>

![OxyBrush Beta with separate project tabs and the Presentation workspace selected](docs/images/beta2-workspaces.png)

OxyBrush is a free, open-source sculpting app for concept artists, character artists, miniature and 3D-print makers, and students. You shape 3D models like digital clay. The model fills the screen, tools show up when you call for them, and brushes respond immediately, even on dense meshes.

> **OxyBrush Beta 6.0.0-beta.15** · Guide UV cuts with seams and face groups, edit selected regions and pack existing shells. Expand editable SDF stacks and reduce idle viewport redraws. [Release notes](docs/releases/v6.0.0-beta.15.md)
>
> **View > Shading…** opens a movable panel. The browser build includes masking, OBJ exchange, and local project recovery.

## What's in Beta

Try these workflows in desktop Beta. Stable 5.6.0 also includes Live Boolean and its own custom menus, shortcuts, and toolbar. [Stable releases](https://github.com/crisprintsstuff/OxyBrush/releases)

| Feature | What to try in Beta |
| --- | --- |
| **Live Boolean stacks** | In **Mesh > Live Boolean…**, combine pieces with ordered Subtract, Union, and Intersect operations. Move or sculpt the source pieces, save and reopen the editable stack, or bake a separate result. [Live Boolean guide](docs/rfcs/0086-live-boolean-preview.md) |
| **SDF modeling and Voxel Sculpt** | In **Tools > SDF modeling…**, build shapes from editable volumes or use **Convert mesh to SDF…** on a closed mesh. Open **Voxel Sculpt…** to bore tunnels, add clay into empty space, and smooth the volume. [SDF modeling](docs/rfcs/0082-sdf-modeling.md) · [Voxel Sculpt](docs/rfcs/0085-voxel-sculpt.md) |
| **OxyRemesh flow guides** | In **Mesh > OxyRemesh flow guides…**, draw several direction guides and lock each closed guide to its own row of edges. Inspect both eyelids or other curved features together before applying. Preview can retry the fit when close guides compete for the same row. Raise **Adaptivity** for thin parts or enable **Use mask for density** after painting a sculpt mask. Use **Show junctions** to inspect where rows end or branch. Select an open stroke and choose **Lock as edge row** to require a connected row between its ends. **Longest connected row** measures its continuity in the preview. With two open paths, try **Fit grid between guides**. For closed pieces, **Refine coarse flow** can stitch one locked open row into the coarse cage, carry it through subdivision, and recover missed creases. [Flow guide workflow](docs/rfcs/0044-auto-retopology.md#flow-guides-and-quad-preview) **Refine coarse flow** evens out dense quad spacing while preserving matched guide edges and sharp creases. |
| **Shared chart grid (experimental)** | In **OxyRemesh flow guides…**, enable **Try shared chart grid** to let quad rows cross compatible chart seams. The preview reports when it uses the grid and can fall back to the regular solve. |
| **Open shells** | Use **Mesh > OxyRemesh** on a connected shell with clean open rims, such as a half sphere, a tube, or a sheet with cutouts. Use **OxyRemesh flow guides…** to steer quad edges on the shell while keeping each rim in place. |
| **Text, SVG, and primitive previews** | In **Pieces > Add**, extrude text or SVG paths, curve them along a baseline, or fit them to a sculpt. Turn off **Preview tint** to see the material while shaping a primitive. [Text and SVG guide](docs/rfcs/0074-text-and-svg-geometry.md) |
| **VDM stamps and Space strokes** | Import a signed RGB EXR with **Stroke > Load VDM EXR…** or bake a stamp from a sculpted UV-mapped plane. Try **Stroke > Mode > Space** for evenly spaced dabs. [VDM guide](docs/rfcs/0084-vdm-stamps.md) · [Space stroke test](docs/TESTING_GUIDE.md#freehand-and-space-stroke-smoke-test) |
| **OxyPose rigging** | In **Tools > OxyPose (Beta)…**, bind a sculpt with subdivision levels, paint joint weights, attach props, and save poses in the Pose library. FBX supports rig exchange. [Rigging guide](docs/rfcs/0069-sculpt-pose-rigs.md) · [Pose authoring](docs/rfcs/0071-pose-authoring.md) |
| **Sculpt Patches** | In **Tools > Sculpt versions > Sculpt patches (Beta)…**, export strokes since a checkpoint as an `.oxypatch`. Review incoming edits, blend overlaps, or replay supported strokes onto a rebuilt surface. [Sculpt Patches guide](docs/rfcs/0070-sculpt-patches.md) |
| **UV and texture painting** | In the **Paint** workspace, mark UV seams and unwrap, then use editable paint and fill layers for base color, roughness, and metallic. Try layer masks, projected stencils, and baking vertex color to a paint layer. Auto Unwrap can use existing UV seams to keep more of a hand together around nail rims. It retries thin triangles on dense remeshes by adjusting shell orientation within the tile padding. [Texture paint guide](docs/rfcs/0067-texture-paint.md) |
| **Presentation** | Save camera shots, set per-piece render materials, and export a viewport image or a rendered PNG or HDR. [Presentation guide](docs/rfcs/0066-path-traced-presentation.md) |
| **Workspaces and custom menus** | Save and switch named profiles under **Layout > Workspace profiles**. Drag Size, Strength, or Focal shift by its label to dock it independently. In **Custom > Edit custom menus…**, assign a shortcut to open a menu at the pointer, and move commands between custom menus and the toolbar. [Workspaces guide](docs/rfcs/0062-desktop-workspaces.md) |
| **Dense sculpt viewport** | Test a dense piece by orbiting, editing, and duplicating it. Beta can share GPU mesh pages between duplicates and reload off-screen pages as needed under memory pressure. [Performance testing guide](docs/TESTING_GUIDE.md#profiling-dense-mesh-open-duplication-and-editing) |
| **Fur grooming beyond the silhouette** | In **Materials > Fur**, comb, grab, smooth, pinch, trim, shave, or extend free strands even when the pointer is outside the mesh. [Fur guide](docs/rfcs/0059-surface-fur.md) |
| **Gaussian scan references** | In **View > References > Import Gaussian PLY**, place and crop a scan in the viewport, then convert it to a mesh or bind it to a piece to follow sculpt edits. [Gaussian scan guide](docs/rfcs/0021-gaussian-splats.md) |
| **Viewport Measure** | In **Tools > Measure…**, pick surface points to read a distance or angle in project units. [Measure guide](docs/rfcs/0080-viewport-measure.md) |

You can also try sculpting and masking in the [Web Preview](#try-in-browser). For changes in a specific build, see the [Beta release notes](https://github.com/crisprintsstuff/OxyBrush-Beta/releases).

### Highlights

- **21 sculpting brushes** plus masking, painting, cutting and primitive tools, with stroke stabilizer, editable curve strokes, alphas and pen pressure. Use **Manage brush shelves…** in the brush picker to save named sets of brushes and presets.
- **Smooth:** click the strength number to enter values up to 4.00. Choose **Surface** in the Smooth brush settings to limit shrinkage on curved surfaces. Hold Shift to use the same Smooth strength and mode with other sculpt brushes.
- **Subdivision levels and dynamic detail:** sculpt broad shapes low and fine detail high, or build up a plain sphere as you go. **Project detail** preserves the subdivision stack while projecting its active level.
- **Pieces:** many objects per scene, with voxel remesh, booleans, Join, Split, Symmetrize and decimation.
- **Retopology:** draw a clean quad mesh over a sculpt and project the detail onto it, or use **Edit active mesh** on an existing piece with up to 100,000 editable faces. Contour bridges successive cross-section rings with quads. In Beta, **Draw strip** previews a row of quads along a stroke with adjustable width and segment count. Start on an open cage edge and drag outward to attach the strip there. **Edge slide** moves an edge or loop along the cage while keeping it on the reference surface. **Strokes** bridges successive freehand boundaries. Turn on **Mirror across X** and draw on one side to build both halves and share vertices at the centerline. For **Contour**, cut one side of a centered limb to build both halves of the ring. After subdivision, move points at the displayed level or choose **Keep this level only** before changing connectivity.
- **Poly Edit:** model a low-polygon piece by its faces, edges and points: extrude, inset, bevel, bridge, insert and slide edge loops, close holes, weld points, round picked geometry with **To Circle**, and cut new edges across faces with the **Knife**. Pick with click/paint or **Box** / **Lasso** / **Ellipse** area tools. Area tools select through the piece. Enable **Front only** for visible elements. Close a Knife loop inside a face to create an inset surrounded by quads or larger polygons.
- **3D printing:** real-world size, volume and weight estimates, a wall-thickness check, hollowing with drain holes, and split-with-pins.
- **Vertex color and posing:** paint with masks and symmetry; pose with a mask and the transform gizmo or the Curve Move brush.
- **Your way of working:** six layouts, themes, a full keymap editor, tablet and touch support, and plugins in WebAssembly or Python.
- **Open files:** projects in `.oxb`; import glTF/GLB, OBJ, STL, PLY, FBX and ZBrush `.ztl`/`.zpr` (OBJ, PLY and glTF/GLB with their vertex colors, shown in the viewport over the material; **Show vertex color** in **View > Shading…** hides them); export glTF/GLB (optionally compressed, quantized or meshopt, down to about a quarter of the size: File > glTF compression), FBX, OBJ, STL, PLY and 3MF (separate pieces in millimetres for slicers). UVs from OBJ and glTF/GLB are kept through subdivision levels and exported with the active level.

On Beta desktop, use **Custom > Edit custom menus…** to group your most-used commands and save them with a workspace layout. Drag a command or submenu by its grip onto another menu’s name to move it inside. Set a shortcut in **Menu contents** to open a custom menu at the pointer. In Workspaces, commands can also move between custom menus and the toolbar below the project tabs. Drag a menu command to the toolbar or drag a pinned command onto a menu’s name. [RFC 0062](docs/rfcs/0062-desktop-workspaces.md)

## Try in browser

The [Web Preview](https://crisprintsstuff.github.io/OxyBrush-Beta/)
runs on your device in a browser with WebGL 2. Drop in an OBJ or OxyBrush
project, sculpt and paint masks, then export OBJ or download an `.oxb` for
desktop Beta. The browser keeps a local recovery draft after edits and uses
the desktop default of 40° for the adjustable hard-edge angle. The
preview edits ordinary mesh pieces in projects up to 250,000 triangles.
[Build and test](docs/rfcs/0077-browser-sculpt-preview.md)

## Download and install

Get **[OxyBrush Beta v6.0.0-beta.15](https://github.com/crisprintsstuff/OxyBrush-Beta/releases/tag/v6.0.0-beta.15)** or browse [Beta releases](https://github.com/crisprintsstuff/OxyBrush-Beta/releases). This edition defaults to Beta in **Preferences > Updates**. Use **Check now** to check on demand.

| Platform | File | How |
|---|---|---|
| **macOS 11+** (Apple Silicon and Intel) | `…-macos-universal.dmg` | Open it and drag OxyBrush to Applications. The app isn't notarized yet, so the first launch is blocked: open **System Settings > Privacy & Security** and click **Open Anyway** (macOS 14 or older: right-click the app > **Open**). |
| **Windows 10/11** (64-bit) | `…-windows-x86_64-setup.exe` | Choose the install folder in Setup. Installs for your user without admin rights and adds **OxyBrush Beta** to Start and Installed apps. You can opt in to opening `.oxb` files with Beta. Windows warns about an unknown publisher (not code-signed yet): **More info → Run anyway**. |
| Windows, portable | `…-windows-x86_64-portable.zip` | Unzip and run `oxybrush.exe`. |
| **Linux** (Flatpak) | `…-linux-x86_64.flatpak` | `flatpak install --user OxyBrush-*.flatpak`, then launch from your app menu. Needs the Flathub remote for the runtime. |
| Linux, portable | `…-linux-x86_64.tar.gz` | Unpack and run `./oxybrush`. Needs a Vulkan or OpenGL driver and glibc ≥ 2.35. |

Each release has `SHA256SUMS.txt` for verifying downloads. On Windows, Stable and Beta use separate folders and uninstallers. If you used an older Beta installer, install the new Beta to its own folder, then run the current Stable installer to restore the original OxyBrush entry. For older Windows releases and on Linux, use the Beta portable archive in a separate folder. On macOS, copy the Beta app to a separate folder. Beta keeps its preferences in a separate file.

## Getting started

On Windows, Intel UHD Graphics 600 devices matching the startup crash in
[#577](https://github.com/crisprintsstuff/OxyBrush/issues/577) use Direct3D 12 by default.
For driver troubleshooting, start OxyBrush with the environment variable `WGPU_BACKEND=dx12` to select Direct3D 12 explicitly.

The first time OxyBrush starts, a welcome window helps you pick a starting shape (sphere, cube, plane, a female or male human base mesh, or an empty scene), open a project or import a mesh, and choose a layout. **File > Close project** brings it back, after asking to save unsaved work, and **File > Revert** reloads the project as you last saved it. Hover over any brush or control for a short explanation and its shortcut; on a touch screen, press and hold it.

![The welcome window with starter shapes and the basic controls](docs/images/welcome.png)

1. **Orbit** by dragging on empty space, **zoom** with the wheel, **pan** with the right mouse button. **F** frames the model. Orbiting turns around the point of the model under the pointer where you start it (from empty space, the nearest part of the model), which stays put on screen, so you can turn around any spot you point at. Preferences > **Orbit around** can make it the last stroke or the centre of the view instead.
2. **Sculpt** by dragging on the model. Pick brushes with **1–9, 0** or the brush shelf; hold **Shift** to smooth, **Ctrl** to mask, **Alt** to invert; **[** / **]** resize the brush.
3. **Need more detail?** **Ctrl+D** adds a subdivision level (quads, keeping your edge loops), and **D** / **Shift+D** step between levels, keeping your detail. **Ctrl+R** remeshes to even triangles.
4. **Save** with **Ctrl+S** (an `.oxb` project). **Ctrl+E** exports glTF/GLB, OBJ, STL, PLY or 3MF for game engines, other 3D apps or 3D printing.
5. **Find anything:** **Ctrl+K** finds any command by typing part of its name, **Space** finds a brush, **F1** lists every shortcut and **F2** opens the built-in guide (searchable, works offline). **Ctrl+,** opens Preferences.

Search the guide for **UV editing**, **Texture painting**, or **Surface Noise** for tool locations and steps. [Painting and UVs](https://github.com/crisprintsstuff/OxyBrush-Beta/wiki/Painting-and-UVs) · [Surface Noise](https://github.com/crisprintsstuff/OxyBrush-Beta/wiki/Cloth-Fur-and-Surface-Details#add-detail-with-surface-noise)

### Make it yours

**Layouts** (Preferences > General, or in the welcome window):

| Layout | For |
|---|---|
| **Standard** | Mouse and keyboard: brush list with names and icons |
| **Compact** | Small screens: tighter spacing and an icon-only brush grid |
| **Touch friendly** | Touch screens and pen tablets: large buttons, a brush tile grid, on-screen **Smooth / Mask / Invert** toggles instead of modifier keys, and undo/redo beside the viewport |
| **Workstation** | Dense layout: a two-column brush shelf and the main controls in the top bar |

![The touch-friendly layout: brush tiles, on-screen Smooth / Mask / Invert, and larger controls](docs/images/layout-touch.png)

- **Freehand and Space strokes (Beta).** Freehand uses a per-update dab budget to follow the pointer on dense meshes and spreads those dabs over long pointer moves when it hits the cap. Choose **Stroke > Mode > Space** to fill fast sweeps with evenly spaced dabs and sampled pen pressure. Space can complete queued dabs after pen-up. Both modes commit one Undo step.
- **Dense sculpts (Beta).** A single piece can span multiple GPU vertex buffers. Duplicates share those buffers until edited, and an edit copies only the affected pages. The viewport can release off-screen pages under memory pressure and reload them as you move. [Performance testing guide](docs/TESTING_GUIDE.md#profiling-dense-mesh-open-duplication-and-editing)
- **Desktop workspaces (Beta).** Choose **Workspaces** in **Preferences > Appearance > Layout & Scale** for workflow tabs with tool icons, a compact tool strip, and a narrow viewport toolbar. A workspace switcher keeps the workflows within reach on smaller windows. Mirror axes stay next to Undo and Redo. Sculpt keeps levels, Scene, Brushes, and Layout beside the brush controls when they fit, with full-width slider tracks. Reach the current brush, favorites, and selection shapes from Sculpt or Paint. The brush picker and keyboard finder use the available window height before scrolling. Use **Brushes** for the full shelf. Switch between Pieces, Layers, and Instances or between Brush, Stroke, Alpha, and Symmetry using inspector tabs. Drag any panel heading, tab, or grip to rearrange it. Each workspace saves its arrangement. **Layout > Open panel** reveals panels in their saved docks. Use **Save workspace layout…** and **Load workspace layout…** in **Layout** to share the panel arrangement of a built-in workspace as an `.oxlayout` file. **Layout > Appearance…** opens theme presets, color pickers, tint and brightness, and interface scale. **Find command** is at the right of the menu bar. Its results show the menu path below commands. Type part of the path, such as **Mesh Repair**, to browse related tools. Project tabs appear beside Undo and Redo on the same row as the right-aligned workflow tabs. The active tab stays in view when the row narrows. Use the scrollable **Projects** menu to switch between open files and hover a project to see its full path. [RFC 0062](docs/rfcs/0062-desktop-workspaces.md)
- **Pose a finished sculpt (Beta).** Bind an OxySpheres guide to a sculpt with subdivision levels. Pose with viewport joints. OxyPose bends the base cage first and carries the finer sculpt detail through the bend, with editable layer strengths. Enable **Use mask** to protect part of the sculpt. For poses without applied sculpt-layer displacements, finer levels are usually rebuilt when you open them or save the project. [RFC 0069](docs/rfcs/0069-sculpt-pose-rigs.md)
- **Sculpt patches (Beta).** In **Tools > Sculpt versions > Sculpt patches (Beta)…**, create a checkpoint with Living Strokes enabled and save a copy of the project. Export later strokes as an `.oxypatch` file and review it on the matching piece in the other copy. Fade or solo incoming strokes and show overlap, then apply the selected strokes as one undoable Living Strokes group. Save a review draft to continue later, or open the same patch again to review its remaining strokes. Use **Named checkpoints** to save a point in the piece’s history and fork it into a new project. **Export follow-up…** sends the newest strokes to an earlier shared checkpoint. For a subdivided piece, switch to the shared checkpoint level to review and apply the patch. A base-level patch carries through to the finer sculpted levels. On a rebuilt piece, use **Place** to reposition a recorded stroke and **Compare and paint** to blend overlaps with edits made since the rebuild. Use **Compare and paint** to resolve positional overlap with **Keep mine**, **Keep theirs**, or **Blend**. On single-level pieces, use **Edit patch resolution** to revise saved conflict painting, including for a replayed patch. If you remeshed the shared copy, choose **Replay on current surface** to preview supported brush strokes and see which ones were skipped. Sculpt Patches supports single-level pieces with up to 500,000 vertices. Use the CLI from scripts, or have the local agent return a patch for you to review in the app. [RFC 0070](docs/rfcs/0070-sculpt-patches.md)
- **Texture paint (Beta).** In **Paint > Texture paint**, brush color onto the active piece’s UVs. Add paint and solid fill layers, reorder them, and set their visibility and opacity. Select a layer and click **Add mask**, then brush with **Hide** or **Reveal** to edit its coverage. A loaded base map stays under the layers. The editable stack saves with the project, and the same composited map appears in the viewport, in Presentation, and in exported RGB PNGs. In **Paint > UV view**, drag the divider for more room, zoom or pan the UVs independently of the model, and use **Fit UVs** to see the entire layout. Mark or clear seams on single-level pieces to prepare for unwrapping. Choose **Auto Unwrap…** in the UV pane to preview connected islands, proposed seams, and a checker on the model. Auto Unwrap can join nearby curved charts and use an existing UV map’s seams to keep large regions such as a face and scalp together when the result has limited stretch and no overlap. Highlight stretch and overlaps in the UV pane before applying. Use **Pack all** to fit existing shells into the 0–1 tile, or choose **UV shells** and **Pack selected** to arrange just the selection around fixed UVs. Packing moves pins with their shells and records one Undo step. Choose **Relax UVs** on a mapped piece to reduce stretch while holding island borders in place. Select an island and choose **Re-unwrap island** to rebuild just its UVs. Use **UV pins** to hold individual points during Relax and unwrap. Select points, edges, or shells and use **Move (W)**, **Scale (E)** or **Rotate (R)** in Inspect. Drag the arrows, boxes or ring to transform. Drag elsewhere to select. [UV handles](docs/rfcs/0067-texture-paint.md#transform-uv-components) Release to commit a drag as one Undo step while keeping the UV view in place. The status bar reports triangles flipped by manual edits. [RFC 0067](docs/rfcs/0067-texture-paint.md)
- **Roughness and metallic paint (Beta).** In **Paint > Texture paint**, select a channel and add a Fill for a uniform value. Choose **Add paint** above the Fill to brush local changes. Both channels share the layer’s mask with base color. Check the surface under viewport lights and export a packed metallic-roughness PNG. [RFC 0067](docs/rfcs/0067-texture-paint.md#roughness-and-metallic)
- **Vertex paint image stamps (Beta).** In **Paint > Vertex color**, choose **Load paint image…** for a PNG or JPEG. Drag on the mesh to size and rotate the stamp. The colors save on the vertices and work on meshes without UVs.
- **Vertex color bake (Beta).** In **Paint > Texture paint > Texture layers**, use **Bake vertex color…** after unwrapping. Preview and apply a new editable Paint layer, then paint it, mask it, or export the base color PNG. [RFC 0067](docs/rfcs/0067-texture-paint.md#bake-vertex-color-to-a-paint-layer)
- **Layer masks from sculpt detail (Beta).** Choose **Mask from…** on a Paint or Fill layer to preview coverage from the sculpt mask, a face group, cavities, or peaks. Apply and refine it with **Hide** and **Reveal**. [RFC 0067](docs/rfcs/0067-texture-paint.md#layer-masks-from-sculpt-detail)
- **Texture retouching (Beta).** In **Paint > Texture paint > Texture layers**, sample color from the model with **Eyedropper**, copy a sampled area with **Clone**, or soften painted colors with **Blur**. [RFC 0067](docs/rfcs/0067-texture-paint.md#texture-retouching)
- **Projection paint (Beta).** In **Paint > Texture paint > Projection paint**, brush base color, roughness, or metallic across UV seams. Switch channels or orbit to another side and keep painting in the same draft. **Apply** writes all views and channels to an editable Paint layer in one Undo step. [RFC 0067](docs/rfcs/0067-texture-paint.md#projection-paint)
- **Projected stencils (Beta).** In **Paint > Texture paint > Stencil**, load and position a PNG or JPEG. Use **Preview stamp** and **Apply** to transfer the image onto a Paint layer, or **Brush through** to paint selected areas. For **Roughness** or **Metallic**, choose **Brightness**, **Red**, **Green**, or **Blue** under **Image channel**. [RFC 0067](docs/rfcs/0067-texture-paint.md#projected-stencils)
- **UV selection (Beta).** In **Paint > UV view > Inspect**, click or drag to replace, hold Shift to add or Ctrl/Cmd to remove. With the pointer over the UV pane, use **Ctrl/Cmd+A** for all components or **L** to expand to connected UVs. Switch between points, edges and shells to inspect the same selection. [Selection rules](docs/rfcs/0067-texture-paint.md#linked-uv-inspection)
- **Mark seam loops (Beta).** In **Paint > UV view**, choose **Mark seam** or **Clear seam**. Hold **Ctrl** (**Cmd** on macOS) over an interior edge on the model to preview the loop, then click to edit it in one Undo step. The path stops at borders, hidden faces and irregular junctions. Click without the modifier to edit one edge.
- **Mirror UV seams (Beta).** In **Paint > UV view**, choose **Mark seam**, **Clear seam** or **Waypoints**, then set **Mirror seams** to X, Y or Z. Preview both sides around the active piece’s symmetry centre and undo them together. A red hover means the other side could not be matched safely.
- **Relax selected UVs (Beta).** In **Paint > UV view > Preview seam regions**, click a region on the model and choose **Relax selected region…**. With region preview off, select UV shells and choose **Relax selected shells…**. Review stretch before applying. Borders, pins, marked seams and all other UVs stay fixed.
- **Merge UV points (Beta).** In **Paint > UV view > Inspect > UV points**, pick a seam vertex on the model to select its UV copies. Choose **At center**, **At cursor** or **By distance**. Right-click in the UV pane or enter U and V to place the cursor. [Selection, pins and distance](docs/rfcs/0067-texture-paint.md#merge-uv-points)
- **Stitch a UV chain (Beta).** In **Paint > UV view > UV edges**, pick one border edge to follow the matching border, or Shift-click a connected run to limit the join. **Stitch chain…** tries to hold the selected side fixed. If another shell blocks the join, review the proposed move of both shells together before applying. Pins and other shells stay fixed. [Stitch preview](docs/rfcs/0067-texture-paint.md#stitch-a-uv-chain)
- **Unwrap a seam region (Beta).** In **Paint > UV view > Preview seam regions**, use **Inspect** and click the part to rebuild. Choose **Unwrap selected region…** to review it while keeping other UVs fixed. For an unmapped model, use **Unwrap all regions…** first.
- **Preview seam regions (Beta).** In **Paint > UV view**, see which faces stay connected as you mark or clear seams, even before the mesh has UVs. Red crosses flag loose ends. Enable **Face group borders** to see regions that cannot flatten in pink. Use **Next problem** in Inspect to locate each one. **All regions** restores the usual colors.
- **Guide a seam (Beta).** In **Paint > UV view > Waypoints**, click vertices along the route you want. Use **Back** to revise a segment and **Close loop** to preview the return to the first vertex. **Finish** marks the open or closed path in one Undo step. Esc cancels.
- **Bridge a seam gap (Beta).** With **Mark seam** active, Shift+click the first vertex, hold Shift over the other end to preview the shortest path in cyan, then Shift+click to mark it. **Clear seam** follows existing marks. Esc cancels the start point.
- **Unwrap by face groups (Beta).** In **Paint > UV view > Unwrap by…**, choose **Face groups** to cut along painted group borders or **Face groups + marked seams** to open additional edges inside groups. Turn on **Allow extra cuts** only if you want automatic splits. Otherwise add seams where the surface cannot flatten. Check stretch and overlap, then **Apply UV layout** or **Cancel**. Both modes preserve your group labels and seam marks. [RFC 0067](docs/rfcs/0067-texture-paint.md#unwrap-by-face-groups)
- **UV inspection and editing (Beta).** In **Paint > UV view > Inspect**, click a vertex, edge or face on the model in **UV points**, **UV edges** or **UV shells** mode. A seam pick highlights all matching UV copies. In the UV pane, click a single copy or drag with Box, Lasso, Ellipse or Circle. Enable **Paint on model** to use the brush with UV view open. Use **Checker** to see where UVs stretch. Selected components and shell borders are highlighted in orange on the model. Use **UV edges** to cut islands or stitch matching borders. Scroll to zoom and middle-drag to pan. Dense layouts keep all visible borders, interior edges, points and diagnostic highlights as you navigate. [RFC 0067](docs/rfcs/0067-texture-paint.md#cut-and-stitch-a-uv-layout)
- **Presentation (Beta).** Save named cameras, set the lens and output size, and pick focus or move a saved shot in camera view. **Export viewport PNG…** uses the saved camera and output size with real-time viewport materials and lighting. **Materials > Render** sets per-piece base color, roughness, metallic, emission, UV maps, and optional glass transmission. Choose Studio or viewport lights, preview on CPU or GPU, and export a full-size PNG or Radiance HDR. The GPU preview uses CPU fallback for glass and UV maps. [RFC 0066](docs/rfcs/0066-path-traced-presentation.md)
- **OxyPose (Beta).** Build a joint layout in OxySpheres and choose **Keep spheres**. Select a sculpt or imported mesh, then use **Tools > OxyPose (Beta)…** to bind it under a new **Armature** in Pieces. Select the armature and drag a joint marker in the viewport to pull the limb. Click a joint marker to rotate around that joint, or click a bone to rotate its branch around the parent pivot. Use **Local** or **World** beside the rotation rings to set their axes. Select an ankle or hand and choose **Pin joint** to hold that point in place while posing. **Unpin** leaves the current pose in place. Choose **Rename…** beside the joint picker to label a joint. To attach a solid prop, right-click it in Pieces and choose **Joint attachment…**, then pick the armature and joint. The prop follows the joint from its current position. Use the piece gizmo to adjust its offset or **Detach from joint** to keep its current placement. In **Pose library**, save an applied pose by name and recall it later with **Apply saved pose**. The library works on a separate Armature and on older rigs saved directly on a mesh. Select a skinned piece and choose **Paint weights** to add, subtract, or smooth a joint’s influence on the base subdivision level. The project keeps the painted weights, library, joint names, attachments, and current pose. Enable **Use mask** to hold masked skin in place when posing. **Shape** in the weight-paint controls offers Brush, Rectangle, Lasso, Circle, and Ellipse. **Hide fur** reveals the weight overlay on a coated mesh. [RFC 0069](docs/rfcs/0069-sculpt-pose-rigs.md) · [RFC 0071](docs/rfcs/0071-pose-authoring.md)
- **OxyPose humanoid guide (Beta).** Select an upright A-pose or T-pose sculpt and choose **Suggest humanoid guide** in OxyPose. Review or move the proposed OxySpheres joints before binding. [RFC 0069](docs/rfcs/0069-sculpt-pose-rigs.md#suggest-a-humanoid-guide)
- **Optional add-ons.** Install [Humanoid Rig Guide](examples/plugins/humanoid-guide/README.md) for the Plugins menu entry to the OxyPose fitter, or [Voxelize Piece](examples/plugins/voxelize/README.md) to preview a block-shaped copy using just the selected mesh.
- **Add-on workspaces (Beta).** Install a compatible `.oxyaddon` from **Plugins > Install add-on…** to add its own workflow tab. Choose **Open workspace** in the add-on’s Plugins submenu to reach it from any layout. The [OxyCharacter starter](examples/plugins/oxycharacter/README.md) shapes a live body for sculpting. **Continue in OxyCharacter…** saves the draft as an editable standalone character project.
- **Weight transfer (Beta).** In OxyPose weight paint, choose **Transfer to** under **Subtract** to send removed weight to a specific joint.
- **Arrange the panels** (Preferences > General, or right-click the brush shelf or the size/strength bar): put the brush shelf left, bottom or right; the settings panel left or right; and size, strength, focal shift and Raise/Carve floating at the top or bottom of the viewport, or in the toolbar. **Drag brushes** in the shelf to reorder them; the number keys follow your order. **Right-click a brush > Set hotkey** gives it a key of its own.
- **Fit more in the shelf:** turn off **Show brush names** (Preferences > Interface) for an icon grid, or use **Narrow brush shelf** for a single column.
- **Dock a menu** by dragging its heading to the left or right side of the window. **Dock left** and **Dock right** also work by click or keyboard. Materials, Pieces, Mesh, Tools, Groups, Mask, and View can stay open beside the viewport. Move or undock them from their own sections.
- **Selection shapes** are in a dedicated picker on the brush shelf. Pick a shape before holding **Ctrl** or **Ctrl+Shift**, or select **Paint Groups** to assign face groups with a shape.
- **Change the look** in **Preferences > Appearance**: themes (including Sculptor and Midnight), a **Mix** that takes the colors, the controls (sliders and tiles) and the shadows each from any theme, accent and button colors, brush icon colors, UI tint hue and intensity, chrome brightness, the viewport background, interface scale, corners and slider thickness.

![Brushes in a strip along the bottom, with size and strength centered at the top of the viewport](docs/images/arrange-bottom.png)

OxyBrush remembers your window, layout, arrangement, brush order, theme, material and other preferences between sessions. Turn on **Remember brush settings between sessions** (Preferences > General) to keep the current brush and every brush's own settings too. **Lighter inactive pieces** (same place) shows pieces with subdivision levels at a lower level while you work on another, to save memory on big scenes. **Progressive preview for dense sculpts** shows a coarse view of the active subdivided piece during camera movement, then brings full detail back in batches. To compare navigation with the preview on and off, use the [desktop timing report](docs/TESTING_GUIDE.md#timing-the-return-to-full-detail-in-the-desktop-app).

### Working with other apps

- **Blender:** Send selected mesh objects to the running OxyBrush window and sculpt them upright. Send Back converts them to Blender’s axes. Turn off **Preferences > General > Listen for Blender sends** to stop background inbox checks. You can still open link files manually. See the [Blender bridge installation and workflow](integrations/blender/README.md).
- **OxyCharacter round trip.** In standalone [OxyCharacter 0.0.2-alpha](https://github.com/crisprintsstuff/OxyCharacter/releases/tag/v0.0.2-alpha), choose **File → Send to OxyBrush Beta**. Sculpt the linked body or add pieces, then choose **File → Send back to OxyCharacter** in OxyBrush. Keep the sending document open to review the sculpt as a morph and new pieces as accessories. Use subdivision levels to preserve the body topology for morph transfer.
- **An AI agent on your computer** (off unless you turn it on): **Preferences > AI agent** lets a program on this computer sculpt in the same scene as you. It listens only on this machine, shows **Agent connected** while one is here, and its edits undo like yours. Setup for common agents is in [docs/mcp.md](docs/mcp.md).

## Help test OxyBrush

Testers are the most useful contribution right now, especially with **pen tablets**, **varied GPUs** and **3D printing workflows**.

1. Follow the [testing guide](docs/TESTING_GUIDE.md) (about 20 minutes).
2. Report Beta-specific problems in [OxyBrush-Beta issues](https://github.com/crisprintsstuff/OxyBrush-Beta/issues). Include **Help > Copy system info** and attach the log from **Help > Open log folder**. For a slow or dense sculpt, use **Help > Copy performance report** after reproducing the operation. The in-app **Help > Report a bug…** opens a prefilled form in the shared OxyBrush tracker.
3. See what's coming in [Coming next](docs/PLANNED_FEATURES.md) and tell us what you'd want first.
4. Share impressions with **Help > Send feedback…**, or chat with other testers on [Discord](https://discord.gg/Vfm7Km7xvG): what felt good, what was frustrating, what you missed.

## Features

### Sculpting

- **21 sculpting brushes, plus 8 tools in the same shelf:**
  - **Shape:** Draw, Clay, Clay Strips, Smooth, Inflate, Flatten, Amplify (exaggerates existing bumps and recesses; Alt reduces that contrast), Scene Project (projects onto other visible pieces; Alt along the surface normal; large Stamp previews update in the background), Pinch, Crease (with a Pinch setting for how tight the groove is), Sharp Crease (a crisp V along the stroke, for hard folds and panel lines), Layer, Polish, Planar Trim, Noise.
  - **Move:** Grab, Snake Hook, Topological Move, Curve Move, and the elastic brushes Kelvin Grab, Kelvin Twist (drag sideways), and Kelvin Scale (drag vertically). Kelvin Grab defaults to Adaptive and broadens the response on long pulls. In its brush settings, **Grab mode** also offers **Grab** (single scale), **Bi-Scale Grab**, and **Tri-Scale Grab**, in order of increasing locality. Alt constrains Kelvin Grab to the surface normal and reverses Kelvin Twist or Kelvin Scale.
  - **Tools:** Mask, Paint (vertex color), Paint Groups (face groups), Insert Primitives (sphere, quad sphere, UV sphere, cube, cylinder, cone, torus or plane that grows as you drag), Tube, and the cutting tools Plane Clip, Line Split and Cut Away (straight Line, multi-point Curve, rectangle, lasso, circle or ellipse cutters, with Alt to choose the other side), which follow symmetry. Plane Clip moves vertices to the drawn Curve or closed outline at their original view depth.

  Each sculpting brush has falloff curves, spacing, auto-smooth and pen-pressure options. **Shift** smooths, and holding it while dragging changes the smoothing strength on the fly. Smoothing follows the polygon edges on OBJ, modern FBX, and linked Blender meshes that retain their quads or n-gons.
- **Strokes:** a stabilizer for smooth lines, Freehand, Line, Stamp and **Curve** stroke modes, spray, and pressure curves for strength and size. In **Stroke**, customize either curve for the current brush or use the defaults from **Preferences > Pen & tablet**. With **Settings per brush** enabled, each brush starts with its own defaults and remembers its falloff, alpha, and other settings. Size stays shared unless **Size per brush** is on in Preferences > General. A Curve stroke stays editable after you draw it: drag, add or remove points, change size and strength per point, close it into a loop, and see the result live before you Accept ([RFC 0004](docs/rfcs/0004-curve-stroke.md)). **Stamp** grows one stamp under the pointer as you drag (size and rotation), at the same strength as a short freehand stroke. With pen pressure enabled, the stamp keeps its strongest measured pressure through pen-up. In Freehand mode, hold still mid-stroke to turn it into a curve. **Edit > Last stroke** can Replay that Freehand stroke in place, reopen it as an editable curve, or use its path for a Curve Move curve or a tube.
- **Living strokes** (an option, off by default; the **Layers** section of the right panel, with **Strokes…** for the full list): every stroke stays editable. Fade a past stroke from 0 to 150%, delete it, take away the part of it you've masked, or see it on its own, without undoing what you did after it. **Edit…** (or double-click a stroke) changes its brush, Raise or Carve, size, strength, falloff, alpha or spacing, and the stroke is sculpted again; later strokes stay as they were. Esc cancels the edit. Put strokes in named **groups** to use them like sculpt layers, each with its own strength and show/hide box, or pick a layer with **Sculpt into** before you sculpt or pose unmasked geometry with the gizmo. Each change is an undo step, and strokes are saved with the project ([RFC 0017](docs/rfcs/0017-living-strokes.md), [RFC 0025](docs/rfcs/0025-editable-and-portable-strokes.md)). Sculpt and paint layers keep their strength and visibility controls when you switch or add subdivision levels. Duplicate Object keeps an independent copy of the sculpt layers when they fit within the Living Strokes budget. Remeshing bakes the strokes into the surface. Mirror copy puts a stroke on the other side, Split by side splits a symmetric one, and glTF/GLB exports carry each group as a shape key. Plugins and agents can read and edit strokes and groups too.
- **Duplicate Object** shares the viewport geometry of identical copies. Sculpting or painting a copy gives it its own vertex buffer while the matching draw indices stay shared.
- **Deform window** (Tools > Deform…): whole-piece deformers that respect the mask: move, rotate, scale, bend, S-bend, skew, S-skew, three kinds of flatten, twist, taper, squeeze, perspective and sag; noise, inflate and spherize; and smooth, polish (plain, keeping detail, group edges or sharp edges) and relax. Drag a bar to see the result live and let go to apply it (on very large pieces the model catches up in the background while the bar follows the pointer, and a quick flick still applies); repeat it on this piece or on all others. Also Fit to standard size, Mirror and Symmetrize ([RFC 0016](docs/rfcs/0016-deform-window.md)).
- **Cloth sculpting (Beta).** Mask the part you want to pin, then open **Tools > Cloth Filter…** to preview Gravity, Inflate, Expand, Scale, and Pinch with adjustable stretch and bend resistance. Each mode keeps its settings and contributes to the same ordered preview. **Apply** commits the combined result and keeps the window open. Use **Repeat** to apply the selected effect again to the new shape. Each pass is one undo step. Negative values reverse each effect. For Pinch, click the cloth to pick the point. Choose multiple visible **Colliders**, enable **Ground plane**, and use **Preserve size** to better resist stretching and area changes and target the starting volume of each closed, consistently wound shell. Mesh contacts check cloth vertices, edge midpoints, and triangle centers. Choose **Use base levels for colliders** to use coarse collision surfaces on subdivided pieces. The panel warns at 100,000 combined collision triangles. Turn on **Tools > Cloth Brush** to pull local folds with the current brush radius. Cloth accepts visible meshes with up to 24,000 triangles at a single subdivision level. **Tools > Allow dense cloth meshes** raises the Beta limit to 250,000 for the current session. [RFC 0065](docs/rfcs/0065-cloth-sculpting.md)
- **Surface Noise** (Tools > Surface detail > Surface Noise…): displace the whole piece along its normals with procedural noise — scale, strength, octaves, seed, and Smooth / Turbulent / Cellular patterns. Preview updates live; Apply bakes one undo step. Masked parts stay put unless Use mask is off ([RFC 0045](docs/rfcs/0045-surface-noise.md)). Import a tiled alpha and adjust the projection plane, scale, offset, or rotation. **Invert** reverses either source.
- **Scale cover** (Tools > Surface detail > Scale cover…, “Dino mode”): place overlapping scale plates on the active piece with surface instances — built-in teardrop, diamond, round, plate, ridge and spike, or any piece as the source; scatter, mask or face-group placement. Adjust plate size and spacing down to 0.05% of the piece’s longest dimension. **Vary along axis** lets you set separate size and scatter-spacing multipliers at the low end, middle and high end of X, Y or Z. Edit source and Make real as with Instances ([RFC 0046](docs/rfcs/0046-scale-cover.md)).
- **Fur coat.** In **Materials > Fur**, grow short viewport strands on **Visible faces**, a masked region, or a face group. Each region respects hidden faces. Adjust spacing, length, width, and seed under **Growth settings**, then click **Grow fur**. Beta supports up to 60,000 strands per coat and marks the count when it reaches the limit. Coats above 20,000 strands require a Beta with the higher limit to display. **Comb** the coat by dragging on the surface or across free strands beyond its silhouette. The brush follows the current symmetry settings. In Beta, **Sculpt fur** targets the coat with Grab, Smooth, and Pinch on the sculpt or free strands. Pinch draws strand tips toward the stroke. Under **Length tools**, choose **Scissors** to trim, **Razor** to shave, or **Extend** to lengthen or regrow a patch, then drag over the sculpt or strands. **Coat color** lets you set a solid color or a separate tip color. Colors update in the viewport and save with the project. In **Locks**, click **New lock**, then click the sculpt to group the roots inside the brush circle. Select a lock to show its guide and drag on the surface to lay the grouped strands. Roots and grooming follow sculpt edits and save with the piece. After remeshing, use **Rebind coat** to transfer the saved groom to nearby faces. Distant previews draw fewer strands and show full detail up close. Use **Print bake > Bake for print** to fuse thick tufts into a separate solid piece for STL or 3MF export. Under **Locks**, select a lock and choose **Edit points** to bend its guide or insert and remove guide points. **Twist** winds one lock around its guide. **Braid** interleaves three nearby locks with a live preview. [RFC 0059](docs/rfcs/0059-surface-fur.md) Separate tip colors support adjustable **Gradient center** and **Gradient spread**.
- **OxyMorph (Beta)** (Tools > Sculpt versions > OxyMorph (Beta)): fork an editable B variant from the active piece A. Choose **Compare A / Mix / B** to sculpt either variant while the center mix updates. Orbit, pan and zoom in any pane to move all three views together. Paint **Keep A** or **Keep B** in the center to retain parts of either sculpt. **Erase** returns those areas to the mix slider. **Preview mix** also works in a single view, and **Create piece from mix** adds a result with one Undo step. Choose **Project B onto A** for aligned pieces with different topology or after a subdivision change. **Blend vertex paint** follows the pins, and **Blend materials** follows the global slider. Save with the panel open to resume the mix or use **Export animated mix** to write a GLB that animates from A to B with pins retained. Each source can have up to one million triangles at the displayed level. [RFC 0056](docs/rfcs/0056-sculpt-variants.md)
- **Curve Move:** draw a curve along an arm or a tail, then drag its points. The part bends and stretches to follow, like a simple rig; masks protect what shouldn't move, and symmetry moves both sides ([RFC 0005](docs/rfcs/0005-curve-move.md)).
- **OxySpheres:** block out a figure or creature with a tree of spheres (Pieces > + Add > OxySpheres…), then make it one smooth mesh to sculpt ([RFC 0034](docs/rfcs/0034-oxyspheres.md)). Drag from a sphere to pull out a new one, Shift+drag to move one, Ctrl+drag to resize it, click a link to add a sphere on it, and Alt+click or Delete to remove one with the spheres below it. Mirror across X keeps both sides in step. **Resolution** and **Blend** set how fine the mesh is and how round the joins are. The spheres are a piece of their own: **Make mesh** (Enter) adds a new piece made from them and keeps them, so you can change them and make another mesh any time (it updates the last piece it generated, even after you save and reopen, while that piece is unchanged, and adds a new one after you edit it); Voxel skin makes thin limbs finer automatically. **Keep spheres** saves them without making a mesh. Click the spheres piece (or Pieces > Edit OxySpheres…) to open it again.
  In **Rotate** mode, drag left or right from a sphere or link to pose the entire branch around its parent. Choose **Link** as the axis to twist along the branch, or choose View, X, Y, or Z to turn it. The root rotates around its center, and mirrored branches move as a pair.
  Choose **Output > Quad base mesh** for an experimental low-density mesh with edge loops along chains and through joints with up to six links. Connect an incoming forearm or ankle and five fingers or toes to one joint. **Resolution** adds rings on long links; **Blend** softens the joins; **Subdivision** (0–2) smooths the cage when you Make mesh. Projects remember the quad output and level. Junctions pair neighboring triangles where possible to reduce pinch points. Crowded three-way joints can use narrower sockets while keeping the armature intact. The preview shows the spheres in this mode. If **Make mesh** reports an unsupported arrangement in the OxySpheres window, adjust the spheres or choose **Voxel skin**. To inspect the cage with smooth viewport shading, set **View > Shading > Hard edge angle** to 180° and turn off **Flat shading**.
- **Tubes:** drag a path from the model or empty space to get a tube along it, shape its points and thickness, double-click a point for a **sharp corner**, merge or delete points, give it any **cross-section** (draw it in the Profile editor, or start from a square, triangle, star, D-shape or ribbon, with smooth or sharp corners point by point), and edit it again later ([RFC 0009](docs/rfcs/0009-tube-tool.md)). **Twist** turns it along its length, **Spin** coils it around the path like a spring (coil size and turns), and **Braid** makes three round strands woven along the path, from tight to loose (**Spread**) with as many weaves as you like (**Turn**).
- **Alphas:** grayscale images shape each dab: eleven built-in procedural alphas (overlapping **Scales**, **Snake scales**, **Diamond scales**, **Scale plate**, tileable **Scale strip**, and the older Noise/Bumps/…) plus your own images, with a live rotation preview, follow-stroke, **Tile**, **Roll** (path-length scroll along the stroke) and rotate jitter. **Mid Value** in the Alpha panel sets the neutral gray for height maps. Draw and Inflate can raise and carve in the same dab. Set it to 0 for the usual black-to-white mask. **Load image…** imports PNG, JPEG, TIFF, WebP or a PSD composite into the alpha library for any project, including after a restart. **Capture from view** turns what the viewport shows into an alpha (up to 4096 px) with antialiased silhouettes, saved with the project; **Export alpha…** saves one as a 16-bit PNG to edit in a 2D app.
- **Accumulate** in brush settings controls whether overlapping dabs build on one another in Draw, Inflate, Clay, and Clay Strips. It starts **on** for those brushes (and Soft clay buildup). With it off, buildup is capped at the strongest dab per point until you lift the brush (flat-topped strokes).
- **Gravity:** give any brush a Gravity setting (each brush keeps its own) and the surface sags downward as you sculpt, for drapery and hanging folds.
- **Brush presets:** save any brush (kind, size, strength, falloff, stroke, alpha, gravity) as a preset, and share it as a one-line code (`oxyb1:…`) or an `.oxbrush` file. Five starter presets are included.
- **Brush defaults:** choose **Reset Current Brush** or **Reset All Brushes…** from **Brush > Reset**, or search for either in **Find Command**. Resetting all brushes applies across open projects. The current-brush reset keeps your radius when size is shared. If **Settings per brush** is off, shared stroke and alpha settings reset too. Saved presets and tablet calibration are kept.
- **Symmetry:** X, Y and Z mirroring that blends smoothly across the middle, plus radial symmetry (up to 64 copies around any axis). Open **Tools > Radial symmetry…** or search for **Radial symmetry** in the command palette to set the count and axis. The project saves each piece’s mirror axes, radial count, and radial axis. A piece mirrors about its own centre, chosen from its shape when it's opened, with **Recentre** and **World origin** buttons to change it.
- **Quick menu at the cursor:** right-click or hold **Q** on the viewport for Raise/Carve, size, strength and the brush's own settings.

### Detail and topology

- **Modeling previews.** Turn off **Preview tint** to see the viewport material while editing an Add Primitive, Tube, OxySpheres, Text, SVG, SDF modeling, or Voxel Sculpt draft. Insert Primitive uses the target piece’s material when the tint is off. These tools share one saved preference.
- **Subdivision levels:** add levels, sculpt broad shapes on a low level and fine detail on a high one; edits on a low level carry the higher-level detail along. For more resolution in one area only, mask it and use **Subdivide masked** (Mask and Mesh menus; step by step in [Adding detail to one part of a model](docs/guides/detail-on-one-part.md)). Levels are **quads** by default (Catmull–Clark, so a quad base mesh keeps its edge loops and exports as quads at every level, with Poly Edit creases kept sharp), or triangles (Loop) if you choose ([RFC 0019](docs/rfcs/0019-quad-subdivision.md)). Turn **Smooth** off to split faces without rounding the shape (linear subdivision), per level. **Rebuild lower level** recovers another Catmull–Clark level beneath the base of a compatible closed quad mesh or stack, keeping the viewed level and sculpted detail ([RFC 0036](docs/rfcs/0036-rebuild-lower-subdivision-level.md)). Levels are saved in the project and covered by undo, with a configurable triangle limit (`max_triangles`).
- **Smooth preview:** in Topology (and in Poly Edit), show the Catmull–Clark smooth surface of a low-polygon cage without applying it yet; **Subdivide (smooth)** bakes it when ready ([RFC 0048](docs/rfcs/0048-dynamic-smooth.md)).
- **Favorites:** star brushes for a Favorites strip on the shelf; star, rename and duplicate presets; find `Preset: …` in Ctrl+K / Space ([RFC 0049](docs/rfcs/0049-custom-brush-shelves.md)).
- **Edge loop at mask border** (Mask and Mesh menus): adds support loops along the edge of the mask, on one or both sides, at a width you choose, in a face group of their own, so a hard edge stays crisp when you subdivide or smooth. **Group the masked area** (on by default) also gives the triangles inside the mask a face group, so that area can be isolated; the outside keeps its groups and hidden faces stay out. Mask a face group (Ctrl+M) to put the loop exactly around it.
- **Dynamic detail:** turn it on in the Topology section and brushes add triangles where they need more detail and remove ones that became too small, so you can build a shape from a plain sphere without remeshing. Works best up to a few hundred thousand triangles ([RFC 0006](docs/rfcs/0006-dynamic-detail.md)). It is off on pieces with subdivision levels; **Keep this level only** turns the level you see into the piece's mesh so it works again.
- **Voxel remesh:** rebuilds a piece with even triangles, on a sparse voxel grid that reaches 1024+ voxels across with little memory. Parts that overlap, or a surface sculpted through itself, come out as one solid, and holes are patched first. **Shell** makes a wall of a chosen thickness instead (outward, both sides or inward): a sheet gets a thickness, a closed model comes out hollow. An **Adaptivity** slider uses fewer triangles on flat areas, and quad output exports as quads in OBJ. Topology **Show remesh density** draws a reference grid on the active piece. Choose **Voxel** or **OxyRemesh** to compare densities, or change the corresponding Resolution or Faces slider to switch the preview automatically. The grid keeps high densities readable by drawing fewer lines than the actual rebuild has cells ([RFC 0050](docs/rfcs/0050-remesh-density-preview.md)).
- **OxyRemesh:** Mesh > OxyRemesh rebuilds the active piece into a lighter field-aligned mesh (Instant Meshes research, pure Rust). The field path produces quads by default. Closed rectangular solids with even density get a regular quad grid along their sharp edges. OxyRemesh snaps to the original sculpt and carries its paint, mask and face groups. Adaptivity / anisotropy, optional guide from the last freehand stroke, and optional poles toward the mask. Runs in the background; one undo. The fitted-chart path uses isolines when it passes coverage and topology checks. Closed inputs require closed output. A piece with several closed islands divides the face target among them and rebuilds each island separately. If field extraction fails, a closed piece that has one surface point in each direction from its center can use **Radial guide charts**. Other pieces can use guided face pairing, voxel recovery, or pair faces from a reduced closed source mesh. A failed rebuild can report problems on the source, such as non-manifold edges or duplicate triangles. At a compatible high face target, a closed mesh can be refined along its existing polygons to preserve the original surface, separate islands and UVs. Guided remesh checks that closed connected pieces keep the same number of through-holes. Face pairing can keep the guides around a sharp opening by shortening local projection steps. In Quad flow, compare the remesh method and the percentage of irregular junctions across face targets. In Beta, **Mesh > OxyRemesh flow guides…** lets you draw several non-destructive guides, move their points on the surface, and preview the quad edges before applying. Manual Retopology (below) is still available when you want to draw quads by hand ([RFC 0044](docs/rfcs/0044-auto-retopology.md)).
- **Project detail:** Use Mesh > Project detail or the command palette to project the active piece onto the other visible pieces. Mesh > Project onto… picks one source. Mask areas to hold them in place. Enable Mesh > Transfer vertex color to pick up paint from the source surface. Projection keeps the topology and all subdivision levels. Use **Mesh > Subdivide and project…** to add one to five projected levels to an unrigged piece. These tools run in the background and each can be undone in one step. [RFC 0051](docs/rfcs/0051-detail-reproject.md)
- **Recipe Box:** View > Recipe Box opens a movable window of reusable sculpted details (close with ×; remembered). Drag a recipe onto a model; click a slot to rename it, assign a category, choose a variation, or change its order.
- **Surface instances** (the right panel's **Instances** section): copy a piece onto faces, points, a face group, or the masked surface, or scatter copies with a minimum spacing. Copies follow the surface as you sculpt. **Edit source** changes all of them at once; choose which way they face, their size, lift and random variation; **Make real** turns them into ordinary mesh ([RFC 0022](docs/rfcs/0022-surface-instances.md)).
- **Booleans** (the Pieces panel's Boolean row, or Mesh > Boolean): subtract another piece from the active one, add it, or keep only the overlap, on voxel volumes, robust to self-intersecting or non-manifold input. **Seam blend** rounds the seam over a few voxels so it comes out smooth, and the rest of the piece keeps its shape.
- **Live Boolean (Beta).** Choose **Mesh > Live Boolean…** to preview **Subtract**, **Union**, or **Intersect**. Use **Add operation** to build a stack and the arrows to change its order. Select the base or a cutter in Pieces and choose **Sculpt operand** to brush the source while the result updates. Modest changes in the combined bounds can reuse cached fields for the other operands. **Operands** shows all the original pieces. Save the project to resume the editable stack later. **Bake result** creates a separate mesh and hides the operands in one Undo step. [RFC 0086](docs/rfcs/0086-live-boolean-preview.md)
- **Decimate:** open **Mesh > Decimate…**, enter a target triangle count or reduction percentage, and preview the actual count. Compare Original and Reduced in the viewport before applying in one Undo step. The decimator preserves open borders, face-group borders, and surviving vertex color. Applying removes UVs and subdivision levels. [RFC 0075](docs/rfcs/0075-dedicated-decimate.md)
- **Symmetrize** (Tools > Symmetrize): makes a piece symmetric after the fact. It keeps one half, replaces the other with its mirror image and welds the seam (any axis, either side).
- **Retopology** (Mesh > Retopology): draw a clean quad mesh over a sculpt. Click to place points on the surface, Shift+click to make quads, Tab+drag a border edge to extend, Ctrl+click an edge to add a loop, Shift+drag to relax (Alt+click pins points so relax leaves them). For limbs, turn on **Contour** and drag two cuts to bridge their rings with quads. Use **New strip** to start another set. The result is a new piece that exports as quads; **Subdivide and project** gives it levels that carry the sculpt's detail ([RFC 0012](docs/rfcs/0012-retopology.md)). Cage visibility updates as you orbit. Exposed parts of edges and faces remain visible and pickable around foreground pieces.
- **Poly Edit** (Mesh > Poly Edit, [RFC 0018](docs/rfcs/0018-poly-edit.md), first steps): model a low-polygon piece (a primitive, a retopology mesh, anything up to 400,000 triangles) by pointing at a face, an edge or a point; what its action would change lights up. Each kind has its own action, so there is no mode to switch. **Faces:** drag to **extrude** or **inset**, drag to **move** along the normal, click to **delete**; **Reach** spreads it to the face loop, the face group, the flat region or the island. Press **1**, **2**, **3** to work on **faces**, **edges** or **points** (or **4** for Auto, where what's under the pointer decides); the window then shows only those actions. Ctrl/Cmd+click picks several of them to act on at once (Ctrl/Cmd+drag paints the pick, or unpaints it when started on a picked one; Ctrl/Cmd+double-click: a whole edge or face loop; Esc clears the pick), and the pick turns into the new kind when you switch ([RFC 0023](docs/rfcs/0023-poly-edit-element-modes.md)). The **transform gizmo** (T) works on what's picked: move, turn or scale it, and **Shift+drag** to extrude faces or border edges first (or inset faces, on a scale handle). **Soft selection** moves the points around the pick too, fading with distance, for smooth bulges. The Faces, Edges, Points and Auto buttons are also at the top of the brush shelf. **Edges:** click to **insert an edge loop** (drag to slide it, Shift+click for the middle, or **Two loops** for a pair even from both ends), **dissolve** edges or a whole loop to merge adjacent faces, **delete** edges to remove their incident faces, drag a border edge to **extrude** it, click one to **close the hole**, or **bridge** two border edges with a quad by clicking one of each (picked rows of edges make a strip, two picked hole borders a tube). **Points:** drag to **move** one (drop it on another to **weld** them), or **delete** it. Mirror across X does the other side too. Each change is one undo step; Escape cancels a drag. Polygons with more than four corners are kept and saved. **Shaping:** **bevel** faces (a chamfered extrude) or edges (with corner faces where three meet), flat or rounded over several rows, **bridge** two faces with a tube (rows and twist), **slide** an edge or loop along its neighbours, **spin** an edge, **split** a face between two points, and **equalize** the spacing of points along the surface. **Y** repeats the last action, with the same amount, on what's under the pointer. **Smooth:** crease edges or points (with a weight), preview the smooth subdivided surface live under the polygons, then **Subdivide (smooth)** to keep modeling on it or **Smooth and sculpt** to hand it to the brushes (Catmull–Clark with semi-sharp creases).
- **Flip Normals:** in Poly Edit, Ctrl/Cmd+click the polygons to pick them, then click **Faces → Flip Normals**. The picked faces reverse in one Undo step.
- **Mesh repair:** Close holes, Delete hidden, and a Topology diagnostics window (Mesh > Topology diagnostics…) that finds open edges, non-manifold edges and degenerate triangles.
- **VDM stamps (Beta).** Open **Stroke > Load VDM EXR…** to import a signed floating-point RGB displacement map. Click to stamp or drag to size and rotate. The map controls sideways and outward movement while brush strength, pressure, and masks control the effect. To make your own map, open **Stroke > Bake VDM**, capture the flat base, sculpt the plane, and choose **Bake EXR…**. [RFC 0084](docs/rfcs/0084-vdm-stamps.md) The project keeps the captured bake reference when the plane’s topology and UVs still match. Save the active VDM stamp in **Presets…** to reuse its map and settings from the library or a named shelf. Export the **.oxbrush** to share both in one file. With Living Strokes on, a Sculpt Patch carries the map and orientation for replay on a remeshed copy of the shared checkpoint.
- **Convert mesh to SDF (Beta).** Select a closed mesh and choose **Tools > Convert mesh to SDF…** to sculpt an editable volume copy. **Save model** embeds the starting mesh in the `.oxb` and hides the original in the same Undo step.
- **SDF modeling (Beta).** Open **Tools > SDF modeling…** to use **Add shape** to build an editable stack of spheres, boxes, cylinders, capsules, and rounded boxes. Each shape can Add, Subtract, or Intersect with its own **Blend**. Use **Move earlier**, **Move later**, or **Enabled** to change the result while keeping the shapes editable. Use **Group through** to work with several shapes as a single Add, Subtract, or Intersect. Transform the group together or edit its indented members. Use **Color** on a shape or group to tint its surface. **Paint only** replaces the Boolean with a color pass, and **Feather** softens its edge. Select a shape to edit its dimensions or use the viewport gizmo. Turn on **Ray-marched preview** for a GPU preview of a primitive-only stack. It automatically reduces sampling while moving and restores full detail when you pause. The app builds the mesh for saving and baking when a drag finishes. Use **Add Volume** and **Carve Volume** with adjustable blend, or **Smooth Volume** to soften the surface within the brush radius. Enable **Limit height** in Add Volume to build rounded ridges up to a chosen height above the starting surface. Enable **Limit depth** in Carve Volume for a round cutter that follows the starting surface at a set depth. Choose **Flat** or **V groove** in Carve Volume to cut a groove with its own half width and depth. Enable **Draw curve** to reshape an Add or Carve path before applying it as one stroke. Use **Grab Volume** to pull a soft region in the view plane. Each drag can move up to half the brush radius. Paint a **Volume Mask** to protect an area from later volume brushes, then use **Erase** or **Clear mask** to remove protection. Enable **Adaptive detail** to keep fine triangles around volume strokes and use larger triangles on smooth regions. Each stroke supports Undo and Redo. Choose **Save model** to keep the editable stack in your project. Select the saved piece and reopen the tool to update it. **Bake mesh** creates a separate sculptable piece. **Bake + flow guides…** creates that copy and opens OxyRemesh flow guides on it for quad review. Finished strokes reuse unaffected field and contour tiles when the sampling grid stays the same. Smooth Volume stores saturated field tiles compactly. With Adaptive detail at 64 cells or more, smooth regions can use coarse samples, including eligible areas shaped by earlier strokes. Editing a coarse tile brings it back to fine resolution. [RFC 0082](docs/rfcs/0082-sdf-modeling.md)
- **[Nested SDF groups](docs/rfcs/0082-sdf-modeling.md#nested-groups).** Select a shape or group and choose **Group through** to wrap adjacent rows. Nest up to three levels including the outer group. Select an indented group to move it as a unit or edit its members. **Update model** keeps the hierarchy editable in SDFM v29.
- **SDF stack capacity.** Use up to 64 expanded shapes, including disabled rows and Color only masks. Each linear array still allows 16 copies. Non-nested editable stacks above 16 slots require [SDFM v28](docs/rfcs/0082-sdf-modeling.md#expanded-stack-capacity).
- **OxyShape linear arrays.** Open an editable model in **SDF modeling** and edit the source shape or group. **Update model** keeps the array spacing, count, colors and disabled settings when you save the project. Array controls belong to OxyShape. [File compatibility and example](docs/rfcs/0082-sdf-modeling.md#linear-arrays)
- **High-resolution volume bakes (Beta).** Choose **Bake resolution** up to 512 cells in SDF modeling, Voxel Sculpt, or Live Boolean. The separate preview resolution stays at up to 128. [SDF modeling](docs/rfcs/0082-sdf-modeling.md#editable-pieces-and-project-data) · [Live Boolean](docs/rfcs/0086-live-boolean-preview.md#workflow)
- **Voxel Sculpt (Beta).** Open **Tools > Voxel Sculpt…** to start a solid sphere or reopen the selected editable volume. **Bore** cuts along the view ray. **Carve Path** lets you turn a cut inside the volume, and **Add Clay** builds into empty space at the starting voxel resolution. With either path tool, start on the surface, then hold **Shift** while dragging up to push deeper or down to pull closer. Release **Shift** to keep drawing at the new depth. Use **Smooth Volume** to soften clay joins or tunnel rims with adjustable radius and strength. Save the volume as an editable piece or bake it as a mesh. [RFC 0085](docs/rfcs/0085-voxel-sculpt.md)
- **Text and SVG extrusion (Beta).** Choose **Pieces > Add > Text…** or **SVG…**. Type or paste text, load a plain-text file, and choose Inter or a local TTF/OTF. Set text to Fill or Outline with adjustable stroke width and alignment. SVG fills and strokes can be extruded together, with stroke width and closed-path alignment controls. Set size and depth, use a straight, circular, or editable curve path, and place the draft against a mesh with **Pick tangent** or **Pick conformed**. The draft also supports a transform gizmo and independent front and back chamfers or fillets. Apply adds the preview as a separate piece in one Undo step. Convert embedded SVG text to vector paths before importing. [RFC 0074](docs/rfcs/0074-text-and-svg-geometry.md)
- **Import inspection.** When an imported piece has topology findings, **Inspect import** in the status bar lists the affected pieces, open and non-manifold edges, inconsistent winding, duplicate triangles, and zero-area faces. The report describes the mesh at import or after the latest repair. Open edges can be intentional on a sheet. Use **Repair faces** to remove duplicates and zero-area triangles and correct winding. Choose **Close holes** separately to fill open boundaries on a suitable piece. Each action updates the report and has one Undo step.

### Pieces, masks and groups

- **Pieces:** many meshes per scene: add (parametric sphere, with even quads, UV rings or triangles; cube, plane, cylinder, cone, torus, and a **disc**: a flat round plate, a ring with a hole or a slice of either, made of quads), duplicate and mirror-duplicate (with every subdivision level), **linked copies** (plain or mirrored: they follow the original as you sculpt it; move them with the gizmo, Unlink to free one), delete, rename, show/hide, solo; Alt+click the frontmost piece under the pointer to make it active. In the Pieces menu, **Mirror duplicate** and **Mirror duplicate linked** each offer X, Y and Z. **Join** combines the visible pieces exactly as they are (each keeps its face groups), and **Merge down** the active piece with the one below it; Ctrl/Cmd+click pieces in the list to move, turn and scale them together with the transform gizmo; **Merge + remesh** fuses them into one closed surface. Split a piece by face groups, into loose parts, by its hidden faces or by its mask (**Split masked**). Right-click a piece for its hierarchy: **Select**, **Join** or **Merge hierarchy** (the piece and everything under it).
- **Masking and selection:** paint a mask with Ctrl, or box or lasso it (following symmetry); mask by cavity, peaks or face group, or mask the border of the visible surface or the lines where face groups meet; blur, sharpen, grow, shrink or invert it. **Extract mask…** turns the masked area into a shell piece with live preview of its thickness.
- **Face groups and hiding:** the **Paint Groups** brush (each stroke a new group; Alt grows the one you start on; Shift smooths jagged group borders), group visible, group from mask, group by islands, Ctrl+Shift+click to isolate a group (Ctrl+Shift+Alt+click to hide it), invert visibility, and a group color overlay.
- **Transform gizmo (T):** move, rotate or scale a piece. With a mask, only the unmasked part moves and a soft mask edge bends smoothly, which makes it a quick posing tool. It snaps with Shift and has pivot choices (the pivot follows the mask edge by default; untick **Follow the mask** to keep it in place) and operators (mirror, put on the ground, centre at origin). Its fields show the move, turn or scale live while you drag; type a value and press Enter to land exactly on it. A second row shows the actual **size** and **centre** of what it moves (along the world axes), also live; type a size or a position to set it exactly (with Even on, the other sides follow in proportion). **Apply** keeps the changes and counts from zero again; **Cancel** puts them back (Redo brings them back); **Done** closes the gizmo and keeps them, unless Preferences > General > *Closing the gizmo puts back changes not applied* is on.
- **Skin weights (Beta).** **Copy weights** and **Paste weights** transfer a skin's weights to a mesh with the same ordered base topology and compatible armature. **Bind with empty weights** starts a paintable skin under an existing armature. [RFC 0071](docs/rfcs/0071-pose-authoring.md#copy-weights-and-bind-an-empty-skin)

### Color and viewport

- **Screenshot export:** choose **File > Export screenshot…** to save the viewport or the full OxyBrush window as PNG, JPEG, or WebP. Viewport capture includes both panes in split view. [RFC 0060](docs/rfcs/0060-screenshot-export.md)
- **Split view:** View > Split view shows two viewports side by side or stacked, each with its own camera. Click a pane to sculpt or orbit there and drag the divider to resize. Saving the project keeps the working cameras, split layout, divider, scene matcap, lights, and shading. [RFC 0088](docs/rfcs/0088-project-viewport.md)
- **Vertex color:** a Paint brush (Shift blends vertex colors; Alt erases; works with alphas and symmetry). Strength sets how opaque each stroke is, without overlapping dabs stacking past that value. Soft passes of the same paint stroke build coverage where they overlap. Open **Color Jitter** in the Paint settings to vary hue, saturation, and value per stroke or per dab. Sculpt brushes can turn on **Also paint** to lay that color under each dab while they move the surface. **RGB Strength** sets the color opacity independently ([RFC 0052](docs/rfcs/0052-also-paint.md)). There are also fills for the whole piece, its cavities or its peaks, all respecting the mask. **Color Filter…** (Tools > Vertex color) adjusts Fill, Hue, Saturation, Value, Brightness, Contrast, Smooth and RGB across the piece with live drag bars. Color is kept through subdivision, remesh, booleans and decimate, and exported in glTF/GLB, PLY and OBJ.
- **Glass viewport materials.** Open **Materials > Glass** in the inspector and pick Clear Glass or Frosted Glass for the active piece. Adjust tint, roughness, and refraction, or reseed the procedural frost. Raise Absorption with a colored tint for deeper color in thicker areas of closed pieces. Enable Exit refraction on closed pieces to bend light at both surfaces. Settings are saved with the piece. [Glass materials guide](docs/guides/viewport-glass.md) · [RFC 0058](docs/rfcs/0058-transmissive-materials.md)
- Open **View > Materials panel…** for Matcaps, Glass, and Fur. In **Matcaps**, hover to preview the six built-in options, or load your own PNG or JPEG. Assign a matcap to the scene or just the active piece and save it with the project. **Matcap color…** previews tint and brightness live, with a hue wheel, hex entry, and swatches. **Apply** saves the appearance as one undoable edit ([RFC 0089](docs/rfcs/0089-matcap-color-selector.md)). **Anti-aliasing** in **View > Shading…** smooths diagonal viewport edges. **Ambient occlusion and cavity shading** make folds and pores read clearly, and **flat shading** shows every polygon. **Hard edge angle** in the Shading panel sets how sharp a corner must be before those faces shade flat. The default is 40°. Choose Off (180°) to keep every edge smooth. The app remembers this viewport setting.
- **Pieces:** focus a row and press Up or Down to step through the list. **Show Only** follows the active piece and restores the prior visibility when switched off. The Keymap editor can bind **Grow visible** and **Shrink visible**.
- **Grid:** the viewport grid faces the camera in snapped front, side, and top orthographic views.
- **X-ray:** click the X-ray button on the viewport toolbar or open **View > X-ray**. Right-click the toolbar button to change mesh opacity or fade only the active piece, inactive pieces, or all visible pieces. The scope defaults to inactive pieces and is remembered across launches. Sculpting, selection and retopology still pick the same mesh surfaces.
- **Gaussian scan reference (Beta).** Open **View > References > Import Gaussian PLY**. Place, rotate, crop, or fade the scan and sculpt in front of it. **Apply** keeps the placement, and the scan saves with the project. Supports one PLY scan of up to one million splats. Use **Crop size** and **Crop offset** to isolate the subject, then **Apply**. Open **Make Mesh** to generate a new piece with vertex colors. With the mesh selected, **Bind scan to active piece** makes nearby splats follow after each sculpt stroke. Voxel Remesh and OxyRemesh carry the binding to the rebuilt piece. **Bake posed crop** turns the visible crop into an unbound scan, and **Restore original scan** returns to the import. **Export Gaussian PLY** writes the current crop and pose as a standalone scan with base color and per-splat opacity. [RFC 0021](docs/rfcs/0021-gaussian-splats.md)
- **Reference images:** open **View > References** to import a PNG or JPEG. Choose Front, Back, Right, Left, Top, or Bottom, preview the position, width, opacity, quarter-turns, and flips as you adjust them, then click Apply. Use the matching view button to line up the image. Enable X-ray to see an image through the sculpt, or choose Draw over mesh. Use **Align to landmarks** to match two image points to two sculpt points. Review the fit and repick any landmark before choosing **Use fit**. The project embeds the images and their placements.
- **Selection shapes:** click the shape tile beside the current brush, alpha, and material to pick Rectangle, Lasso, Circle, Ellipse, or Curve. Hold Ctrl to mask or Ctrl+Shift to change visibility. With Plane Clip, Line Split, or Cut Away selected, the tile shows the cutter shape and offers a straight Line option. With **Paint Groups**, pick Freehand or draw a shape to assign its faces to one group. **L** cycles the active tool’s shapes. Line Split adds edges along the outline and turns on face group colors so you can see the new group. The cut is one Undo step. **G** toggles group colors. For Line and Curve cutters, turn on **Limit to Segment** in the shape picker to bound the cut by its endpoints.
- Open **View > Shading…** for viewport shading settings. Drag the panel by its title bar to move it. **Backface culling**, below **Flat shading**, hides faces that point away from the camera and is off by default.
- **Lights and shadows:** switch the viewport to up to four lights (sun, point, spot or **area**) with soft shadows, in **Light the viewport** and **Lights…** in the Shading panel ([RFC 0008](docs/rfcs/0008-viewport-lights.md)). An **area** light has a size: its shadows are sharp where things touch and softer further away. With viewport lights on, **Materials > Lit surface** lets you choose **Matcap** or a scene-wide **Custom** color and adjust roughness and specular. Picking a matcap switches the lit surface to Matcap. In the **Lights** window, **Softness** makes each light fade gently where the surface turns away ([RFC 0024](docs/rfcs/0024-area-lights-and-lit-matcap.md)).
- **Wireframe and floor grid.** Toggle polygon edges with Shift+W. Right-click the viewport's Wireframe icon to set line opacity or color. The floor grid follows the model's size and position.
- **Inactive pieces** (View > Inactive pieces): greyed out, darkened, tinted with a color you choose, or shown in their true materials.
- **Camera:** a focal length from 15 to 200 mm (35 mm equivalent), orthographic view, numpad side views, and an axis gizmo you click to snap to a side or drag to orbit.
- **Viewport Measure:** open **Tools > Measure…** to pick two surface points for distance or three for an angle. Snap to vertices, read X/Y/Z offsets, and copy results in millimeters or inches using the scene scale. Points stay in the open project tab until you clear them or close the tool. [RFC 0080](docs/rfcs/0080-viewport-measure.md)

### 3D printing

**Mesh > 3D print…** shows real-world size in millimetres, surface area and volume, checks that the mesh is closed, and estimates resin and filament weight. It also has:
- **Wall thickness:** finds walls that are too thin and paints them red/orange on the model.
- **Hollowing:** hollows a piece with a chosen wall thickness and adds drain holes.
- **Split for printing:** cuts a piece along X, Y or Z into parts with registration pins and matching sockets (0.2 mm clearance).

### Input and tablets

- **Pen pressure** for graphics tablets (Wacom, Huion, XP-Pen and others; Windows Ink; Linux X11 and Wayland), with adjustable pressure curves for strength and size, presets and a live readout in **Preferences > Pen & tablet**. The pen's side button works too.
- **Pen gestures:** drag with the pen in a panel to scroll it, and hold the pen still on a control to open its menu or read its tip. The **Pen side buttons** navigation preset orbits and pans with the side buttons ([RFC 0015](docs/rfcs/0015-pen-gestures.md)).
- **Touch:** pinch to zoom, two-finger orbit and pan, and two-finger tap to undo; trackpad pinch and rotate.
- **Keymap editor** (Preferences > Keymap): rebind every command, brush, view key and mouse button, with conflict warnings. Navigation presets: **OxyBrush**, **MMB orbit**, **Right-drag orbit** and **Pen side buttons**; shortcut presets **Default** and **Single-key tools**.

### Files and pipeline

- **Projects & tabs:** work across multiple open `.oxb` projects in **tabs** (session restore on launch can be toggled in **Preferences > General**), with **Copy piece / Paste piece** (`Ctrl+C` / `Ctrl+V`) across tabs including living strokes. `.oxb` files are versioned, checksummed, compressed and saved safely (a crash mid-save never damages the old file). Open one by double-clicking it or dropping it on the window. **Per-tab autosave** every 2 minutes (adjustable) and **multi-tab crash recovery** on the next launch.
- **UVs** from OBJ and glTF files are kept per face corner through sculpting, saving, and subdivision levels. OBJ and glTF exports use the active level’s UVs. Changes such as voxel remesh and decimation can remove UVs.
- **FBX rigs (Beta).** Import an FBX 7.x character through **File > Import mesh as piece…** and pose its named joints in **OxyPose**. Choose **File > Export type > FBX (editable bind pose)**, then **Export visible…** to exchange one armature with its visible skinned meshes. **Add subdivision level** retains the skin's existing weights and current pose on the new stack. Subdivided skins export their base level. OxySpheres exports include a bone for each distinct guide link. In Blender’s FBX import options, enable **Armature > Ignore Leaf Bones** to use the final spheres as bone endpoints. In OxyPose, expand branches in the **Joint** picker to find a joint. [RFC 0076](docs/rfcs/0076-fbx-rig-interchange.md)
- **Import:** glTF (`.glb`, `.gltf`; each mesh in the scene becomes a piece where the scene places it, including meshopt- and quantization-compressed files; not Draco), OBJ, STL, PLY and Autodesk FBX (`.fbx`; both 7.x binary/ASCII and legacy 5.8/6.x ASCII/binary, with transforms, UVs and material face groups preserved; each mesh becomes its own piece; broken material files don't stop an import). The Import dialog and a drop onto the window can take several files at once (Shift-click or Ctrl/Cmd-click): each file's objects become pieces, in one undo step, in name order, and a file that can't be read is skipped and named. Vertex colors come in too: OBJ colors after each vertex (`v x y z r g b`, 0–1 or 0–255) or in `#MRGB` comment blocks, and PLY `red green blue`; and ZBrush `.ztl` and `.zpr` files (each object becomes a piece, its groups become face groups). An import far larger or smaller than the scene, such as one in millimetres, is scaled to fit; several files imported together share that one factor so their relative sizes stay. One Undo keeps the original size.
- **Export:** all visible pieces to glTF 2.0 (`.glb`/`.gltf`), OBJ, binary STL, binary PLY or 3MF (`.3mf`, millimetres from the scene unit size), one object per piece.
- **Pipeline helpers:** make an LOD chain (1/2, 1/4 and 1/8 of the triangles), and the `oxybrush-cli` command-line tool for batch conversion, remeshing, decimation, LODs and splitting.

### Interface

- **Menus:** File, Edit, Pieces, Mesh (resolution and repair), Tools (Deform, Surface Noise, Scale cover, Transform, Symmetrize, Poly Edit, Retopology, vertex color), Groups, Mask, View, Plugins and Help, a toolbar with Raise/Carve, size, strength, symmetry and subdivision levels, and a view strip beside the viewport with a button that hides the settings panel and toggles for the mask, face groups, shading, wireframe and floor grid.
- **Discord Rich Presence (Beta).** Turn it on under **Settings > General** to show “Sculpting in OxyBrush Beta” through the running Discord desktop client. [RFC 0083](docs/rfcs/0083-discord-rich-presence.md)
- **Command palette (Ctrl+K)** for any command, brush, recent file or guide topic; a **brush finder (Space)**; and a searchable **offline guide (F2)**.
- **Accessibility:** interface scale from 75 to 300%, a high-contrast theme, a full mouse-only workflow, and screen-reader labels.
- **Undo/redo** covers strokes, topology changes, face groups, visibility and pieces, within a memory budget. **Undo on this piece** (Ctrl+Alt+Z) takes back the active piece's last change even if you changed other pieces since; turn on **Preferences > General > Undo works on the active piece** to make that what Ctrl+Z does. The History section can show just the active piece's changes.
- **Optional updates.** In **Preferences > Updates**, choose **Stable** for production releases or **Beta** for public test builds. This edition defaults to the Beta channel. Automatic checks are off by default. **Check now** uses the selected channel, and installing waits for you. Downloads are verified against the release checksums. Flatpak installs update through Flatpak. [RFC 0002](docs/rfcs/0002-updates.md)

### Plugins

- **Built-in plugins** in the **Plugins** menu, nothing to install: Displace, Mask by Height, Color Ramp, Array, Measure, Group by Height, Group by Angle, Hide Faces by Angle, Color by Group, Fill Holes, Simplify Mesh, Flip Faces and Squash. Some preview their result live before you Accept, long ones can be stopped, and their settings are remembered.
- **Your own plugins:** WebAssembly plugins run sandboxed inside OxyBrush, written in Rust, WebAssembly text or any language that compiles to WebAssembly. **Plugins > Install add-on…** adds an `.oxyaddon`. API 6 lets in-app plugins display their own rendered image in the viewport. See the [plugin guide](docs/plugins/README.md) and [API reference](docs/plugins/api-reference.md).
- **Python scripts:** a zero-dependency Python SDK (`python/oxybrush`) talks to OxyBrush over the local AI-agent connection to inspect the scene, run strokes, remesh and more. Scripts can patch selected vertices, group repeated writes in one Undo step, read lights and show temporary rendered images in the single viewport with the [MCP geometry and viewport tools](docs/rfcs/0053-mcp-geometry-write.md). Run a script with **File > Run Python script…** or manage scripts in **Preferences > Plugins**; examples are in `examples/plugins/`.

## Controls

| Input | Action |
|---|---|
| LMB on model | Sculpt the active piece |
| Alt+LMB on another piece | Make it the active piece |
| Ctrl+Shift+LMB | Isolate the face group under the cursor (on empty space: show all) |
| LMB on empty space | Orbit |
| Alt+LMB on empty space / RMB | Pan |
| Wheel | Zoom |
| Shift / Ctrl / Alt (hold) | Smooth / Mask / Invert |
| Ctrl+drag on empty space | Mask a rectangle, mirrored when symmetry is on (Ctrl+Alt: unmask; a box around nothing clears the mask; Ctrl+click: invert the mask) |
| Ctrl+drag with Lasso selected | Draw a mask from anywhere in the view (Ctrl+Alt: unmask) |
| Ctrl+Shift+drag | Show only the selection (Ctrl+Shift+Alt: hide it; a box around none of the model inverts visibility) |
| Space (hold, while drawing a box or lasso) | Move the box or lasso |
| `L` | Cycle the active tool’s selection shape: freehand (Paint Groups), rectangle, lasso, circle (drag from the centre), ellipse (corner to corner) or curve (drag and release, or click points and press Enter; tap Alt while drawing for a curve point, twice for a corner; it takes the side on your right, Alt held the other) |
| Ctrl+click on the model with Rectangle selected | Blur the mask (Ctrl+Alt+click: sharpen it). Drag to paint the mask. |
| Ctrl+M | Mask the face group under the cursor |
| Ctrl+Shift+W | Group from mask: the masked faces become a new face group (with nothing masked, the visible faces do) |
| `1`–`9`, `0` | Select the first ten brushes in the shelf (drag brushes to rearrange) |
| `[` `]` and `-` `=` | Radius and strength (the radius is on screen, or on the model with Brush settings > Size > On the model) |
| `S` / `U` / `I` / Shift+`O` | Slider under the pointer for size / strength / paint strength / focal shift (Single-key tools scheme: `O` for focal shift, `P` for orthographic) |
| `X` | Toggle X symmetry |
| `F` (or Ctrl+`0`) / Alt+`F` | Frame the active piece / all pieces |
| Ctrl+`+` / Ctrl+`-` | Zoom the view in / out (Ctrl+`=` works too); the interface size is Preferences > Appearance > Size |
| Ctrl+D | Add subdivision level |
| `D` / Shift+D | Subdivision level up / down |
| Ctrl+R | Voxel remesh |
| `G` | Face group colors |
| Shift+drag on empty space | Orbit in 45° steps |
| `T` | Transform gizmo (move, turn and scale in one) on / off |
| `Shift`+drag a gizmo handle | Snap to steps (0.1, 15°, 10 %) |
| Ctrl+S / Ctrl+O | Save / open project |
| Ctrl+T / Ctrl+W / Ctrl+Tab / Ctrl+1–9 | New project / close this project / switch projects (Ctrl+Shift+T: reopen closed project) |
| Ctrl+C / Ctrl+V | Copy piece / paste piece (across tabs, preserving hierarchy and living strokes) |
| Ctrl+Z, Ctrl+Shift+Z | Undo, redo |
| Ctrl+Alt+Z, Ctrl+Alt+Shift+Z | Undo, redo on the active piece only |
| Right click / hold `Q` | Quick menu at the cursor (size, strength, Raise/Carve) |
| Alt with Grab / Snake Hook | Move along the surface normal |
| Middle-drag on a panel | Scroll the panel |
| Ctrl+K | Command palette |
| Space | Find a brush by name |
| Tab / Shift+Tab | Hide or show every panel / just the settings panel (also the view strip's top button) |
| `Ctrl+,` | Preferences window (General, Pen & tablet, Interface, Plugins, Keymap, AI agent, Updates) |
| `F1` / `F2` | Full shortcut list / built-in guide |

These are the OxyBrush preset. **Preferences > Keymap** can change any of them, including the numpad view keys, and can switch the mouse to the MMB orbit or Right-drag orbit preset. On macOS, **Cmd** works wherever Ctrl is listed and **Option** is Alt. On macOS the menus are in the menu bar at the top of the screen, and **Settings…** and **Quit** are under **OxyBrush**.

## Roadmap

Full plan and status: **[docs/ROADMAP.md](docs/ROADMAP.md)**.

| Phase | Goal | State |
|---|---|---|
| 0 | Foundations: workspace, CI, renderer, mesh core | ✅ |
| 1 | Sculpt core: brushes, symmetry, undo, pressure | ✅ (tablet pressure still being verified) |
| 2 | Pieces, voxel remesh, decimation, face groups, `.oxb` projects, autosave | ✅ first pass |
| — | Release packaging: Windows installer, Flatpak, macOS universal app | ✅ v0.0.1-alpha – v6.0.0-beta.15 |
| 3 | **Sculpting depth and iPad:** stabilizer & stroke types ✅, masking/selection ✅, alphas ✅, more brushes & Kelvinlets ✅, subdivision levels ✅, rebuild lower level ✅, touch layout ✅, performance first pass ✅ · 10M-triangle performance, iPad app with Apple Pencil ⏳ | 🚧 |
| 4 | Workflow: dynamic topology (first version ✅), vertex color ✅, symmetrize ✅, retopology ✅, posing ✅, deform window ✅, wireframe & lights ✅, themes ✅, command palette ✅, keymap editor ✅, plugins ✅, local AI agent (MCP) ✅, sculpt and paint layers ✅ | 🚧 |
| 5 | Hardening → **1.0** | ⏳ |
| Parallel | 3D-print tools · tablet input · ZBrush file research ([rules](docs/formats/zbrush/README.md)) | ✅ · 🚧 · ✅ `.ztl`/`.zpr` import |
| Advanced modeling | Available in Beta: OxyRemesh, OxySpheres, Poly Edit, Live Boolean stacks, OxyPose armature binding, and UV editing. | 🚧 |

## For developers

### Building from source

You need [rustup](https://rustup.rs); it installs the Rust version pinned in `rust-toolchain.toml` (currently 1.99.1) the first time you build.

```bash
git clone https://github.com/crisprintsstuff/OxyBrush
```

```bash
cd OxyBrush
```

```bash
cargo run --release
```

Open a project or mesh on launch:

```bash
cargo run --release -- path/to/model.oxb
```

**Windows:** install Rust with the MSVC toolchain (the rustup default). The Visual Studio Build Tools "Desktop development with C++" workload provides the linker; no other dependencies are needed.

**Linux packages:** X11 or Wayland development libraries and a Vulkan driver. On Debian or Ubuntu:

```bash
sudo apt install libxkbcommon-x11-0 libwayland-dev mesa-vulkan-drivers
```

**macOS and Windows:** nothing extra (Metal and DX12/Vulkan are used automatically).

### Architecture

```
crates/
  oxy-mesh     chunked triangle mesh, face groups/visibility, raycast, subdivision  (no GPU)
  oxy-vdb      sparse voxel grid: remesh, booleans, level set filters            (no GPU)
  oxy-topo     voxel remesh, quadric decimation, 3D-print tools                   (no GPU)
  oxy-doc      scenes of pieces, .oxb project format, autosave/recovery           (no GPU)
  oxy-sculpt   stroke engine, brush kernels, symmetry, falloff                     (no GPU)
  oxy-history  scene-wide undo/redo (chunk snapshots, topology, pieces)           (no GPU)
  oxy-io       glTF/GLB, OBJ, STL, PLY and ZBrush import; glTF/GLB, OBJ, STL, PLY, 3MF export (no GPU)
  oxy-ztl      clean-room ZBrush (.ztl/.zpr) file reader                          (no GPU)
  oxy-cli      headless command-line tool (binary: `oxybrush-cli`)                (no GPU)
  oxy-mcp      local MCP server for an on-machine AI agent                        (no GPU)
  oxy-plugin   sandboxed WebAssembly plugins: manifest, runtime, host API         (no GPU)
  oxy-update   opt-in update checks: release choice, verification, HTTPS          (no GPU)
  oxy-render   wgpu matcap renderer, wireframe overlay, and orbit camera
  oxy-app      winit + egui desktop app (binary: `oxybrush`)
```

Every crate except `oxy-render` and `oxy-app` runs headless and is unit-tested. The full design is in [RFC-0001](docs/rfcs/0001-oxybrush.md).

### Python SDK

The `python/` directory contains the zero-dependency pure-Python `oxybrush` client library:

```bash
cd python
pip install -e .
```

Or run scripts directly against OxyBrush without installing:

```bash
PYTHONPATH=python python3 examples/plugins/mesh_stats.py
```

### Performance status

Measured on a 4-core cloud VM (CPU only; numbers vary ±10–20% between runs there). Brushes (`cargo run --release -p oxy-sculpt --example dab_timing`, 1.3M-triangle sphere):

| Dab | Time |
|---|---|
| Small (~1k vertices) | ~0.6 ms |
| Large (~15k vertices) | ~2–2.4 ms |

Subdivision levels (`cargo run --release -p oxy-mesh --example multires_timing`):

| Operation | Time |
|---|---|
| Switch to a 5.2M-triangle level | ~0.7 s, in the background |
| Add a level up to 5.2M triangles | ~2–4 s, in the background |
| UI-thread work for either | ~60 ms |

Topology (`cargo run --release -p oxy-topo --example topo_timing`):

| Operation | Time |
|---|---|
| Voxel remesh, 330k triangles in, 154k out (resolution 128) | ~0.3 s |
| Voxel remesh, 330k triangles in, 2.5M out (resolution 512) | ~2.4 s |
| Decimate 1.3M → 130k triangles | ~0.7 s |

Viewport passes on your own GPU: `cargo run --release -p oxy-render --example shading_timing`.

Still to do for 1.0: dab cost at ~100k vertices (target ≤8 ms), SIMD brush kernels, chunk frustum culling, and measurement on the reference hardware at 10M triangles.

## Contributing

Everyone is welcome, whether you write code, make art, write docs, translate, or test. Read [CONTRIBUTING.md](CONTRIBUTING.md) first. In particular, every commit needs a DCO sign-off (`git commit -s`), and there is a **clean-room policy**.

## License

Code is dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option. Bundled assets are CC0 (the human base meshes come from Blender's [Human Base Meshes](https://www.blender.org/download/demo/asset-bundles/human-base-meshes/) bundle, CC0 1.0), except the interface font, [Inter](https://rsms.me/inter/), which is under the [SIL Open Font License 1.1](crates/oxy-app/assets/fonts/OFL.txt).

*OxyBrush is an independent project, not affiliated with any commercial sculpting software vendor. ZBrush is a registered trademark of Maxon Computer GmbH; it is mentioned only to identify a file format OxyBrush aims to interoperate with.*
