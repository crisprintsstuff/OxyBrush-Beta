# Testing guide

Thanks for helping test OxyBrush! Reports from different systems and workflows help us find regressions. Twenty minutes of trying it
and one honest report is a real contribution.

## 1. Install

Download [OxyBrush 6.5.0-beta.3 Renaissance](https://github.com/crisprintsstuff/OxyBrush-Beta/releases/tag/v6.5.0-beta.3).

**macOS 11 or newer (Apple Silicon or Intel)**
- Open `OxyBrush-…-macos-universal.dmg` and drag **OxyBrush** onto **Applications**.
- The app isn't notarized by Apple yet, so the first launch is blocked. Open it once, then go to **System Settings > Privacy & Security**, scroll down and click **Open Anyway**. On macOS 14 or older you can instead right-click the app in Applications and choose **Open**.
- On macOS, use **Cmd** wherever this guide says Ctrl, and **Option** for Alt.

**Windows 10/11 (64-bit)**
- Run `OxyBrush-…-windows-x86_64-setup.exe`. It installs for your user only and doesn't need admin rights.
- Windows will warn that the installer is from an unknown publisher, because it isn't code-signed yet. Click **More info**, then **Run anyway**.
- Prefer no installer? Unzip `…-windows-x86_64-portable.zip` and run `oxybrush.exe`.

**Linux**
- Flatpak (recommended):
  ```bash
  flatpak install --user OxyBrush-6.5.0-beta.3-linux-x86_64.flatpak
  flatpak run io.github.crisprintsstuff.OxyBrush
  ```
  The first install downloads the freedesktop runtime from Flathub, so you need the Flathub remote (`flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo`).
- Or unpack `…-linux-x86_64.tar.gz` and run `./oxybrush`. Needs a Vulkan or OpenGL driver and glibc 2.35 or newer.

Optional: check your download against `SHA256SUMS.txt` (`sha256sum -c SHA256SUMS.txt` on Linux, `Get-FileHash` on Windows).

## 2. First ten minutes

1. **Welcome window.** Click **Sphere** (or **Start sculpting**). Pick a **Layout** there too; on a touchscreen or tablet, try **Touch friendly**. The window only appears on the first start; reopen it from **Help > Welcome screen**, and switch layouts any time in **Settings > Layout**. Try **Settings > Arrange panels** (e.g. brushes at the bottom) and drag a brush in the shelf to a new position. Tell us if anything in it is confusing. If you'd like to hear about new test builds, turn on **Settings > Updates > Tell me about new versions** (it's off by default; only GitHub is contacted).
2. **Look around.** Drag on empty space to orbit (hold **Shift** for 45° steps), scroll to zoom, right-drag to pan. Press **F** to frame the model, **F1** for all shortcuts. **Settings > Keymap** rebinds any key or the mouse (the **MMB orbit** preset, and **Ctrl carves, Alt masks**). Try **View > Focal length** (or the lens button beside the viewport): the model should stay about the same size while the perspective changes, and orthographic view (O) should ignore it. Try **View > Flat shading** and **View > Align cursor to surface** (the brush ring then lies on the clay; until you turn that on, and whenever the pointer is off the model, the ring stays flat to the screen). Load a matcap image of your own from the material picker (top left). **View > Background** (also under Settings) switches the viewport between the soft gradient and one flat color; Colors… sets those colors, and Reset to default puts the original gradient back. If you prefer starting strokes beside the model, turn on **Settings > Strokes can start on empty space** and orbit with the middle mouse button.
3. **Sculpt.** Drag on the sphere. Try brushes **1–9** and **0** (see the left shelf). Hold **Shift** to smooth, **Ctrl** to mask, **Alt** to invert (or switch **Raise / Carve** in the size/strength bar). Resize the brush with **[** and **]**. Click the brush, alpha or material preview at the top left to pick from thumbnails, and try the axis gizmo (top right of the viewport) and the drag buttons in the strip beside it. The ball-shaped button in that strip switches **shading** (ambient occlusion and cavity) on and off; tell us if it looks wrong or slows your computer down.
4. **Undo** with **Ctrl+Z**, redo with **Ctrl+Shift+Z**. Press **Ctrl+K** and type a few letters of a command (try "top view" or "remesh"), or press **Space** and type part of a brush name; Enter runs it. **F2** opens the built-in guide; search it for anything you got stuck on and tell us what was missing. Right-click the model (or hold **Q**) for a quick size/strength menu at the cursor. With **Grab** (key 0), hold **Alt** to pull the surface along its normal, and try **Grab through** in the brush settings.
5. **More resolution:** press **Ctrl+D** to add a subdivision level (a few times), sculpt some fine detail, then press **Shift+D** to go down a level and make a broad change; press **D** to go back up and check that the fine detail followed. **Remesh** in the right panel rebuilds even topology (it removes the levels).
6. **Color and posing:** pick the **Paint** brush (last in the shelf), choose a color and paint; try **Fill cavities** with a dark color. Switch the material to **Pearl** to see true colors. Then mask the lower half (Ctrl+drag on empty space), press **T** and drag the handles: only the unmasked half moves. Press **T** again for rotate and scale; **Esc** during a drag cancels it.
7. **Pieces:** in the right panel, **+ Add > Sphere** adds a piece. Sculpt one, Alt+click the other to switch, then **Merge** to fuse them.
8. **Save** with **Ctrl+S** (a `.oxb` project), and **Export** with **Ctrl+E** (glTF/GLB, OBJ, STL or PLY). Try a `.glb` in another 3D tool or game engine: each piece should arrive as its own object. In the **Pieces** menu, try **Make LOD chain** and **Split into loose parts** (on a model made of separate parts, e.g. an imported OBJ).
9. **Brush presets:** in the right panel, click **Presets…**, try a starter preset, then save your own brush and right-click it > **Copy brush code**. Paste that code into the **Paste a brush code** field on another computer (or after deleting the preset) to get the brush back.
10. **Alphas and selection:** pick an alpha (right panel > Alpha, e.g. Scales), set Stroke mode to **Stamp** and drag on the model. Try the **Stabilizer** slider for smooth lines. **Ctrl+drag** on empty space to mask a rectangle (press **L** for lasso), **Ctrl+Shift+drag** to show only part of the model.

## Seams from Islands

1. Pin a UV point. In **Paint > UV view > Inspect > UV shells**, select a mapped shell. Mark an interior edge on that shell and another on a different shell.
2. Preview **Seams from Islands… > Selected shells**. Check new cuts in cyan on the model and both sides in the UV pane. Existing marks stay orange. Turn off **Preserve existing seams**. Only the redundant interior mark on the selected shell should disappear. Cancel and check both marks return.
3. Apply, undo, redo and reopen a saved copy. Check UVs and pins stay fixed. Repeat with **All islands**, then preview **Face groups + marked seams** to check the recovered cuts.


## Sphere Projection

Preview a UV sphere with the Y axis. Check both polar caps, turn the seam and tilt the pole. Cancel, then preview again and apply. Undo and redo. Repeat on selected head faces with a pin and check unchanged coordinates outside the patch. Try Allow extra cuts around the ears.

## Cube Projection

Project a cube and check for six separate sides, no overlap and a readable checker on the back and bottom. Rotate the box, cancel, and try a single selected side. Verify pins and surrounding corners before and after undo.

## UV snapping

1. In **Paint > UV view > Inspect**, select a point and press W. Check that snapping starts off. In **Snap…**, choose **Pixel corners**, set a 2048 × 1024 texture and use **Snap now**. Check alignment at high zoom. Repeat with **Pixel centers** and with a point outside the base tile.
2. Select a shell and choose **Grid** with 10 divisions. Drag an arrow across a grid line with some sideways drift. Only the chosen axis should change. The ring shows the snapped pivot. Check that release matches the preview, Escape cancels a drag and Undo and Redo each take one step.
3. In **Cursor** mode, right-click to position the cursor. Try a nearby drag and a distant **Snap now**. In **UV point** mode, try a seam copy on another shell. Check that a moving point never targets itself. Verify ordinary selection gestures still work away from the gizmo.
4. Pin the target point. Snap another selection to it. Verify the target and unrelated coordinates stay fixed. Select a pinned shell and check the move is blocked. Try a point move that would collapse or flip a triangle. Verify the rejection leaves no undo step. Save and reopen after a successful move and check UVs and pins.

## Advanced UV packing

1. In **Paint > UV view**, open an existing multi-shell layout. Pin one point and select that shell and two others in **UV shells**. Leave at least one unselected.
2. In **Advanced pack…**, set **Texture size** to 2048 and **Spacing** to 8. Use **Preview selected**. Check the tile margin and gaps at high zoom. Pinned and unselected shells must stay in place. Check stretch and overlap. Cancel and verify the selection and UVs are unchanged.
3. Set 4096 and 4 px. Enable **Lock orientation** and check that **Preview all** shows no turns. Enable **Keep scale** too. A successful preview must preserve edge lengths. If the tile is too full, expect an explanation and no edit. Repeat with small shells and free space.
4. Apply a preview. Compare the result with the preview, undo once, redo and reopen the saved project. Verify pins and shell connectivity. Check that quick **Pack all** and **Pack selected** still apply directly and carry pins with their shells.

## Frame selected UVs

1. In Paint > UV view > Inspect, select a point. Click **Frame selected**. Confirm it is centered in each view with room around it. Press **F** with an edge, face and shell selected. Repeat with Move active.
2. Pick a seam on the model. Check that both UV copies fit. Pick just one side in the UV pane and confirm only that side determines the UV framing.
3. In **UV checks** select stretched faces, then frame them in a narrow viewport. Repeat in orthographic and perspective views. Keep the camera angle and projection unchanged.
4. Orbit the model, then pan the UV pane. Each action should move just one view. **Fit UVs** should leave the camera alone. Clear the selection and confirm F frames the active piece again.
5. Confirm the selection, pins and UV coordinates survived framing and Undo still targets the last edit.

## UV checks

1. In **Paint > UV view > Inspect**, open **UV checks** beside the island count. Switch between **Stretch**, **Overlap** and **Density**. Compare both panes with the checker on and off.
2. In **UV shells**, pick one shell and choose **Use shell** in Density. Compare the result with **All**. Blue marks low density, orange marks high density.
3. Try stacked UVs and borders that only touch. **Select overlaps** should pick both stacked faces and skip touching borders. Try Shift to add and Ctrl/Cmd to remove. Close the checks and verify the selection remains.
4. Move a shell, undo and redo. Check that the flags update. Opening and closing checks should leave pins, seam marks and history untouched.

## Smart UV Project

Project a bent strip at 10° and 70°. Check for more cuts at 10°. Mark the fold and check that it stays split at 70°. Change the margin, preview, apply and undo. Check pins and unselected corners.

## Seam unwrap methods

Try Conformal, Angle Based and Minimum Stretch on a curved patch. Confirm Preview keeps the border connected and pins fixed. On a closed box without marks, confirm a warning with Allow extra cuts off, then turn it on, preview six shells, apply and undo.

On a curved ring, mark one edge and allow extra cuts. Check that the mark stays open and the proposed cuts match the final shell borders. Repeat on a dense head selection with a pin inside and another outside. Compare shell counts, stretch warnings and overlap with the previous build. Verify both pins and every unselected UV corner are unchanged after applying. The projection tests in `oxy-topo` also check stored float bits.

## Lightmap Pack

Pack a cube at 256 px with a four-pixel gutter. Verify six shells with at least eight pixels between movable neighbors. Compare with 512 px and an eight-pixel gutter. Confirm identical UVs, apply and undo.

## Viewport quick menu

1. Right-click the background and check that the quick menu opens. In **Preferences > Keymap**, turn off **Right-click empty space for the quick menu**.
2. Right-click the background again. The menu should stay closed. Right-click any visible piece or hold the quick menu key (default **Q**) over the background to open it. Check right-drag navigation and the brush shelf context menu.
3. Restart and check that the choice persists. Export the keymap, enable the checkbox and import the saved keymap. The checkbox should be off again. Restore your original setting.

## Mask gestures

1. Mask half a sphere. Try Rectangle, Lasso, Circle, Ellipse and Curve. For each shape, Ctrl/Cmd-click the model to blur, then add Alt/Option and click to sharpen. Undo each edit separately.
2. Ctrl/Cmd-click empty space to invert. Undo and drag a selection entirely off the model with Ctrl/Cmd held. For Curve, drag right to left above the sphere so the selected side is empty. The mask should clear. Undo and redo.
3. With Curve and a mask present, hold Ctrl/Cmd and press the first point. Tap Alt/Option before releasing the pointer, then click the next point. Check that the mask stays unchanged until Enter. Repeat with Esc to cancel.
4. Enable **Mask key on empty space** in the keymap. Verify that a Ctrl/Cmd-drag from empty space onto the model clears the mask and a click still inverts it. Restore the original setting.

## 6.5.0-beta.3 Renaissance workflow

### OxyForm templates, portraits and export

1. Open **OxyForm → Template manager**. Download and install the Head and Body templates. Try reinstalling Head with a different file. Check that OxyBrush rejects it and that **Open** still loads the original Head.
2. For photo testing, install GMR Head and follow the [local setup](rfcs/0090-gnm-shape.md#local-setup). Choose **Head from photo…** with one centered portrait. Adjust **Nose projection** by 1 mm. Check that the other three Face readings and the expression stay steady.
3. Apply, undo, redo and save. Reopen the project without the photo. Use **Reopen controls…** with the original Head NPZ and compare the face and expression to the saved result.
4. On Body, change **Arm balance** and **Finger length**. Bend an elbow. After the preview settles, choose **Export rigged FBX…**. Reset the pose and export a second file. Reimport both and compare their bind poses, UVs and 64 joints. Repeat with Head and check for four joints. Report which application you used for import.

### UV winding and junction clusters

- Use a mesh with one mirrored UV shell. Pin a point and open **UV checks → Winding**. Check that the mirrored shell is blue. Try **Select mirrored**, then close the check and verify that the selection remains and the pin has stayed put. On a folded shell, use **Select opposite** to pick the orange faces.
- In OxyRemesh, preview a character at 25,000 and 100,000 faces. Toggle **Show junctions → Clusters only** on each result. Confirm that the filter changes only the markers. Apply one result and undo. Check that the original mesh and UVs return.

## 6.5.0-beta.2 Renaissance workflow

### OxyForm · Powered by Google GNM

Use [Google’s local v4.0 templates](https://huggingface.co/google/gnm-v4/tree/main/v4_0). Keep the files separate from your test project.

1. In the Workspaces layout, open **OxyForm > Choose template…** and select `gnm_body.npz`. Set Height to 180 cm, adjust Leg balance and Build, then reset just Build. Check that the height and leg balance stay put. Switch to **Identity** and save a preset.
2. In **Pose**, turn on **Mirror edits** and **Viewport joints**. Rotate an elbow and verify both arms move. Turn mirroring off and reset one joint. Save an upper-body pose. Change a knee and the expression, then blend the saved pose back in. Check the knee and expression stay as you left them.
3. **Apply as piece**, undo, redo and save an `.oxb`. Reopen without loading the NPZ. Check the posed mesh and UVs. Choose **Reopen controls…**, supply the same file and verify the values. Change a proportion, choose **Update shape**, then undo, redo, save and reopen again.
4. Sculpt the piece and reopen its controls. Check that **Add as copy** leaves the sculpt intact. Try a different template and check that it cannot replace the saved controls.
5. Open `gnm_head.npz` and `gnm_openxr_head.npz` through **Pieces > Add > OxyForm shape…**. Check that the Body tab is absent, try independent gaze and an expression, then cancel. Check the original project is unchanged.

### UVs and SDF models

- In **Paint > UV view > Inspect**, isolate a shell and select a seam. Reveal all shells and check the matching edge appears in violet without changing the selection. Pin a point, enable **Live Unwrap** and move a nearby point. Check that the pin and unrelated shells stay fixed. Undo and compare the original layout.
- Open the [smoothing example](../crates/oxy-app/tests/data/smoothing-v31.oxb). Compare zero and two **Mesh smoothing passes** after the preview settles. Check the baked edges and gaps, then save and reopen the editable model.
- Compare [Legacy](../crates/oxy-app/tests/data/boolean-colors-legacy-v29.oxb) and [Continuous](../crates/oxy-app/tests/data/boolean-colors-continuous-v32.oxb) color blending. Switch modes on the same model, update, save and reopen. Check that joining colors change without moving the surface.

## 6.5.0-beta.1 Renaissance workflow

1. In **Paint > UV view > Inspect**, pick a seam on the model. Check both sides in the UV pane. Double-click a row, Shift-add, then Ctrl/Cmd-remove. Switch between points, edges, faces and shells and back. Check the original selection returns.
2. Try **Face groups + marked seams** on a closed region with **Allow extra cuts** off. Use **Next problem**, review a suggested opening and mark it. Undo and confirm the problem returns.
3. Pin a UV outside a forearm patch. Select just the forearm faces and try **Cylinder Projection**. Rotate the opening and compare stretch, overlap and checker size. Apply, undo and redo. Check the pin and all surrounding UVs stay fixed.
4. Try **Follow Active Quads** on a strip with a reference quad picked last. Check the grid stops at a seam. Stitch a border and compare **Hold A** and **Hold B**. Enable **Relax join** and check one Undo reverses the whole join.
5. Open the [nested groups](../crates/oxy-app/tests/data/nested-groups-v29.oxb) and [relief edges](../crates/oxy-app/tests/data/relief-edges-v30.oxb) projects. Move a parent in the first. In the second, change the Emboss top and Engrave floor independently. Update each model, save a copy and reopen. Check the hierarchy, colors and edge profiles.

## 6.0.0-beta.15 workflow

- In **Paint > UV view**, mark a loop on a grouped mesh, leave a gap and check **Preview seam regions**. Close the gap with a shortest path. Try **Face groups + marked seams** and compare the preview to the cuts.
- Unwrap one region, stitch a border and relax a selection with a pin. Undo each change. Move a shell and use **Pack selected**. Check surrounding UVs stay fixed as you zoom and pan.
- Reopen an editable SDF project with linear arrays. Change one source shape, update, save and reopen twice. Confirm array counts and colors stay the same.
- Leave an empty window and then a populated project untouched for 30 seconds each. Watch GPU activity settle. Move the pointer, run a subdivision and check that the result appears without extra input. Confirm an edited project autosaves.
- With a single window listening, send a model from Blender. Turn off **Preferences > General > Listen for Blender sends**, restart, and check that the option stays off. Open a link file manually, then re-enable listening and try sending again.

## 6.0.0-beta.14 workflow

1. Open **Tools > SDF modeling…**. Set **Color** on the base shape. Add a shape that crosses the surface, give it a second color, and turn on **Paint only**. Adjust **Feather** and compare the ray-marched preview and baked colors. Save the editable model, reopen the `.oxb`, change the paint color, and update the model in place.
2. In a compatible OxyShape build, export a colored SDF stack as an editable `.oxb`. Open it in OxyBrush, change a swatch, save, and import the project back into OxyShape. Check that disabled rows retain their colors and paint flags.
3. On a sculpt with a locked guide, enable **Refine coarse flow** and compare previews with **Try shared chart grid** off and on. Check the reported method, guide continuity, and creases in the wireframe.

## 6.0.0-beta.13 workflow

1. Remesh a copy of a dense sculpt at 25k or 100k faces. In **Paint > UV view**, choose **Auto Unwrap…**. Check the proposed seams, **Stretch**, and **Overlap**, especially around the shoulders, thumbs, and toes. Choose **Apply UV layout**, turn on **Checker**, and move one shell. Undo the move to restore its placement.
2. On a sculpt with one locked open guide, enable **Refine coarse flow** and **Try shared chart grid**. Compare the preview method, connected guide length, and creases with the shared grid off and on. Inspect the wireframe across the guide.
3. In an OxyShape build that exposes these shared features, scale a cylinder along one local axis, fit an insert with a visible gap, or give a spline different radii at its controls. Compare the preview with the bake, then save and reopen the editable project.

## 6.0.0-beta.12 workflow

1. On a closed sculpt, open **Mesh > OxyRemesh flow guides…** and draw an open guide across a curved area. Select it and choose **Lock as edge row**. Enable **Refine coarse flow** and preview at 25k and 100k. Compare the longest connected row, crease coverage, and wireframe around the guide.
2. Add nearby guides and preview again. Check alignment and continuity on each guide as well as the locked row. Turn on **Try shared chart grid** to compare the preview method. Apply a successful preview and undo once to recover the source mesh.
3. In an OxyShape build that exposes the new shared SDF operations, try Emboss or Engrave across a solid, Push with visible clearance, and Shell followed by a cut that exposes the inner wall. Compare the live preview and bake, then save and reopen the editable project.

## 6.0.0-beta.11 workflow

1. On a closed sculpt, open **Mesh > OxyRemesh flow guides…** and draw a guide across a crease. Try **Refine coarse flow** at 25k and 100k. Compare guide continuity and crease coverage, and inspect the wireframe for sudden gaps or crowding. Repeat with **Try shared chart grid** and check which method supplied the preview. Use **Lock as edge row** to see whether a full connected row fits. Apply and undo once.
2. In **Paint > UV view**, select UVs, edges, and shells with box, ellipse, or lasso selection. The corresponding selection should highlight on the model. Move or rotate a shell, then undo once to restore it. Pan and zoom to confirm that the UVs stay visible as the pane moves.
3. In Materials, tint a Matcap and adjust brightness. Try a per-piece override and reopen the project to verify it. Save a named workspace profile with a custom menu shortcut, a toolbar pin, and separate brush control docks. Switch profiles and test layout export and import.

## 6.0.0-beta.10 workflow

1. Group a cylinder and capsule in **Tools > SDF modeling…**. Use the group to subtract from a rounded box, turn on **Ray-marched preview**, and compare the moving preview, settled mesh, and baked copy. Save and reopen the editable stack.
2. Run **OxyRemesh** on an open half sphere and a tube. Add flow guides on the tube and check that both rims stay open and in place after applying.
3. In **Paint > UV view**, resize the pane and zoom in on a head. Run Auto Unwrap and compare island count, stretch, and overlap. Check the UV pane zoom leaves the model camera in place.
4. Save a project with side-by-side or stacked split view, different camera angles, and a different scene matcap and light. Reopen it and compare both views. Open a second project with different settings and switch between them.

## 6.0.0-beta.6 workflow

1. Use a copy of a mapped, single-level piece. Open **Mesh > OxyRemesh flow guides…** and preview a remesh. Try a cube for edge flow or a baked SDF handle for a locked rim. Compare the face target, inspect the preview method, and check that the rim forms a closed loop and the hole stays open.
2. On the mapped piece, open **Paint > UV view**. Turn on **Checker**, then cut and stitch a border, pin a UV point, relax an island, re-unwrap an island, or move a selection. Check the stretch and overlap overlays before applying. Try Undo, then save and reopen the project to check the edited layout and pins.
3. With the UV layout applied, use **Paint > Texture paint > Projection paint** and stroke across a seam. Orbit, switch to **Roughness** or **Metallic**, and paint again. Apply the draft and export a PNG from **Texture layers**. Check that the exported image contains the applied strokes.

UV edits leave the texture pixels in place. Moving or rebuilding islands changes where existing paint appears on the model, so finish arranging the layout before painting.

## High-resolution volume bake smoke test

1. In **SDF modeling**, keep the preview at 64 cells and add a small cutter. Save the editable model, reopen it, set **Bake resolution** to 512, and choose **Bake mesh**. Check the finer cut and confirm that Undo removes the baked copy.
2. In **Mesh > Live Boolean…**, build a stack with two visible operands. Keep **Preview resolution** at 64 and select **Bake resolution** 512. Bake and check that the result has more triangles than the preview. Undo should restore the setup and show both operands.
3. Repeat with **Match preview** to bake at the interactive resolution.

## Editable SDF stack smoke test

1. Open **Tools > SDF modeling…**. In **Add shape**, add a cylinder, capsule, and rounded box. Edit their dimensions, then move and rotate them in the viewport.
2. Use the capsule to subtract and the rounded box to intersect. Increase **Blend** from zero and inspect the transition. Toggle **Enabled** on the cutter and use **Move earlier** or **Move later** to change the order.
3. Save, reopen the project, and open the saved SDF piece. Check that the order, blend widths, and disabled rows survived. Update the model, then Undo and Redo. Bake a separate copy and undo the bake.
4. Disable all shapes, save, and reopen the empty editable piece. Enable a shape to restore a surface. On a closed mesh converted to SDF, use a blended primitive and compare the join at a higher bake resolution.

## Ray-marched SDF preview smoke test

1. Open **Tools > SDF modeling…**. Add and blend a rounded box and capsule. Subtract a thin cylinder, then turn on **Ray-marched preview** and drag a shape. Check that it follows the gizmo and that Save and Bake become available once the mesh settles.
2. Orbit and zoom in perspective and orthographic views. Stop moving and check that fine details sharpen without another input. Zoom inside a solid and compare the thin cut and outer silhouette with the checkbox off. Move a polygon piece through the draft and check occlusion while orbiting and at rest.
3. Turn on wireframe to check the mesh fallback, then return to shaded view. Change to a volume brush and verify that the preview uses the mesh and the brush can hit it. Save and reopen the model, and bake a separate copy.
4. Add more boxes, cylinders, or capsules around the blended draft. Move a wide-blend Add and Subtract through the visible join, then move an Intersect completely outside the stack. Check the soft joins while moving and confirm that the disjoint intersection removes the earlier shapes.

## Editable SDF groups smoke test

1. In **SDF modeling**, select a standalone shape and choose **Group through** to include the next shape. Edit a member in the indented list, then select the group and move, rotate, and uniformly scale it with its gizmo.
2. Use the group to subtract from an earlier solid. Turn on **Ray-marched preview**, drag the cutter across the surface, and verify the same cut in the settled mesh preview. Switch the group to **Intersect** and check that it keeps the overlap.
3. Save the model, reopen the project, and check the group parameters and member order. Set a higher bake resolution, bake a copy, and compare the opening on the baked mesh to the preview.

## Curved Auto Unwrap smoke test

1. Open a single-level character head with visible curvature around the eyes, ears, and mouth. In **Paint > UV view**, preview **Auto Unwrap**. Compare the island boundaries and checker on the head, and read the **Stretch** and **Overlap** counts.
2. Cancel and mark a seam along an edge path. Preview again. Check that the seam remains a border and that the automatic joins keep separate openings in the chart.
3. Try a mapped character whose face and scalp already have a shared seam boundary. Preview Auto Unwrap and check that the main chart keeps most of that shell together. Check the stretch and overlap counts, then apply and undo to restore the imported UVs.

## UV pane inspection smoke test

1. Preview **Auto Unwrap** on a dense mapped piece. Compare **Proposed seams** on and off. Island outlines should remain visible with the seam overlay hidden.
2. Move the pointer over a UV island and scroll to inspect its edges. Check that the 3D model keeps the same framing. Middle-drag to pan the UVs and choose **Fit UVs** to frame the whole layout again.
3. Drag the divider both ways. Check that the UV pane resizes and that each view still accepts its own input.

## UV Cut and Stitch smoke test

1. In **Paint > UV view**, apply a layout on a single-level piece. Choose **UV edges**, scroll to zoom, and middle-drag to pan.
2. Shift-click an interior edge path connecting two borders. Choose **Cut**. Check that the detached UVs are visible and that **Cancel** restores the starting layout.
3. Preview and apply the cut again. Select one matching border edge on the island you want to hold in place, then choose **Stitch**. Check that its counterpart rotates or moves into place and that a single Undo restores the cut.

## UV Relax smoke test

1. Open a mapped piece with visible checker distortion in **Paint > UV view**. Click **Relax UVs**.
2. Compare the before and after counts next to **Stretch**. Check that the island outlines stay in place and that isolated areas with no interior UV points stay unchanged.
3. Cancel and check the original checker. Repeat, choose **Apply UV layout**, then use Undo to restore the original UV coordinates.

## Re-unwrap island smoke test

1. In **Paint > UV view**, select an island with a distorted checker. Click in the UV pane, or enable **Pick islands** and click the region on the model.
2. Click **Re-unwrap island**. Compare the selected region's stretch counts, watch for proposed seams, and verify the surrounding islands stay in place.
3. Cancel and verify the original layout. Repeat, apply, and use Undo to restore the starting UVs. Try an atlas with little free space and check that any placement outside the base tile is shown in the preview.

## UV pins smoke test

1. In **Paint > UV view**, choose **UV pins** and click a point to pin it. The point gets a green marker. Test a seam where the copy across the seam has its own UV coordinates.
2. Preview Relax or Re-unwrap island and check that the marker stays on the same UV coordinates. Apply and undo the edit. Pinning incompatible points should report a conflict while keeping the saved layout.
3. Save and reopen the project. Confirm the markers remain, then choose **Clear pins** and check that Undo restores them.

## Live Unwrap

1. Open **Paint > UV view > Inspect** on an unwrapped mesh. Turn on **Checker**. Pin a point on the current shell and a point on another shell. Select an adjacent unpinned point.
2. With **Live Unwrap** off, use Move to pull the point toward a nearby edge. Check stretch and overlap with **UV checks**, then undo. Turn on **Live Unwrap** and repeat the move. Confirm nearby interior points respond in the UV pane and the checker changes on the model during the drag.
3. Press Esc before releasing and check that the original layout remains. Drag again and release. Check that the preview matches the saved result, pins and unrelated shells stay fixed and one Undo restores the entire edit. Redo, save and reopen.
4. Repeat with edges, faces, mixed pinned and unpinned selections, snapping, Scale and Rotate. Try dragging across a neighboring triangle or into another shell. Check that unsafe placements leave the layout unchanged. In shell mode verify that a pinned shell cannot be moved while Live Unwrap is enabled.

## Advanced UV pinning

1. In **Paint > UV view > Inspect**, select the edge on just one side of a seam. With the pointer in the UV pane, press **P** twice. Check that only the selected endpoints have green markers. One Undo should remove both pins. Redo should restore both.
2. Choose a shell with interior points. Use **Pins… > Pin borders**. Check that only the outline is pinned. **Invert pins** should release those border points and pin the interior. Verify any pins outside the shell remain unchanged.
3. Choose **Hide pin markers**, then turn it off. Check that no pins were lost. Press **Shift+P** over the UV pane. The pinned points should be selected on the layout and model, with a green ring around the selected point in the UV pane.
4. Repeat with a face picked on the model. Save and reopen the project, check the same points are pinned, then select the face again and press **Alt+P** over the UV pane. Verify that unrelated pins and all UV coordinates are unchanged.

## UV island transforms smoke test

1. In **Paint > UV view**, select an island and Shift-click a second. Drag using **Move**, then **Cancel** and check that the original layout and selection return.
2. Choose **Rotate**, enter 90°, and click **Preview**. Repeat with **Scale** at 0.5×. Check the shared pivot, pinned points, and surrounding islands in each preview.
3. Apply one transform, then Undo and Redo. Check that the transformed islands' UVs and their pin markers move together. Drag outside the base tile to see the placement notice.

## Projection paint smoke test

1. In **Paint > Texture paint**, select an unwrapped piece with a visible UV seam. Choose **Projection paint** and sweep across the seam.
2. Drag empty space to orbit. The first stroke should stay visible while the projection refreshes. Choose **Roughness**, set a value, and paint the newly exposed side. Choose **Metallic** and paint over a different part of the seam.
3. Click **Apply**. One Undo should remove the strokes from all channels. Redo, save and reopen the project, then verify that the three channels are editable on the same Paint layer. Export a packed metallic-roughness PNG from **Texture layers**.
4. Start another draft with a sculpt mask or a second piece blocking part of the target. The covered texels should stay untouched. Orbit and press Escape while the brush refreshes to check that the committed paint is restored.
5. Open **Stencil** and load a PNG with different green and blue values. Select **Roughness** and **Image channel > Green**, then **Preview stamp** and **Apply**. Reopen **Stencil**, switch to **Metallic** and **Image channel > Blue**, and use **Brush through** over part of the stamp. Export the packed PNG and check both channels. Undo once to remove the metallic stroke and again to remove the roughness stamp.

## Retopology strip smoke test

### OxyRemesh flow guides

1. Open **Mesh > OxyRemesh flow guides…** on a cube. With no guides and even density, enter a face target of 1,200. Check **Planar box charts** and 1,176 quads. Orbit to check that the rows meet along straight edges and that three rows meet only at the eight corners. Repeat on a rotated rectangular box.
2. On a thin torus or a baked SDF handle, draw a guide near the opening and choose **Preview**. Check the guide's alignment in the list and inspect the opening. Move a guide point and verify the old diagnostics clear. Preview again, apply, and Undo to restore the source.
3. On a piece with a narrow tube, compare **Adaptivity** at 0 and 1 using the same target. Check the thin region in **Quad flow**. On a separate cube, paint a mask over one side before opening Flow guides. Enable **Use mask for density** and check that more of the faces land under that mask. Apply and Undo to check that the sculpt mask remains available.
4. Draw a guide that returns to its start and choose **Lock as edge loop**. In **Quad flow**, check that the highlighted edges meet in one cycle. Try a much smaller loop or lower the target. If the loop is missed, Apply should be disabled. Edit or unlock the guide and check that the preview clears.
5. On a closed head, draw and lock a guide around each eyelid. Preview both at the same face target and check that two separate closed edge rows appear. Select one guide in **Original**, move a point and verify the old result clears and the other guide keeps its lock. Move one guide across the other and preview to check the warning and disabled Apply. Separate the guides, Preview again, Apply once, and Undo once to restore the source.
6. On a baked SDF handle, lock a guide just outside one rim. Check for an even edge row, a face count near the target, and a clear opening. Inspect the shading around the rim after applying, then undo to restore the source.
7. On a closed head, repeat the two-eyelid preview with the inner corners of the guides close together. Keep the face target fixed. Check whether the preview can fit two closed rows, and confirm that crossing the guides still reports an overlap.
8. On a curved shoulder, draw several guides along the upper arm and preview. Enable **Show junctions** in **Quad flow**. Look for circles at three-way junctions and diamonds at vertices with five or more edges. Orbit to verify the markers follow the surface. Switch to **Original** to inspect the guides and back to **Quad flow** to compare.
9. Draw two open guides along the same curved area, with their ends roughly opposite each other. Enable **Fit grid between guides** and preview. Check for a joined grid and examine its four boundaries. Try guides that cross or face opposite sides and check that an unsuccessful grid fit is reported.
10. Import a UV-mapped closed quad mesh with several disconnected islands in one piece. Request roughly five times its current quad count and run **OxyRemesh** without guides. Check the refinement status, count, silhouette, and each island. Compare the UV checker, including at a seam, before and after refining. Undo once to restore the original mesh and UV layout.
11. On that same source, request fewer faces than it has. In **Quad flow**, check the rebuilt island count, inspect small islands and openings, and verify the source is intact in **Original**. Repeat with Adaptivity 1. If Quad flow reports that an island used Adaptivity 0, check that it still has a closed cage. Apply once and undo once to check that every island changes together.

### Manual retopology

Start Retopology over a sphere. Choose **Draw strip** and drag a curved stroke along its visible side. Release to preview a row of quads. Enter a narrower **Width** and a different **Segments** count. Check that the preview updates and **Apply strip** adds the requested quads to the cage. Undo once, then Redo. Draw another strip and cancel it. Draw toward the edge of the source and check that a preview that leaves the surface cannot be applied.

Enable **Mirror across X** and draw a strip with one rail close to the centerline. Check that both rows preview and apply together, with shared vertices at the seam. Switch to **Strokes** and draw three successive boundaries from the centerline to the same side. Undo and Redo the last bridge and check that both sides extend from the previous boundary.

## 6.0.0-beta.4.2 smoke test

1. Open the same dense project in beta.4.1 and beta.4.2. Record peak system RAM during the load, then time **Duplicate Object** and record the additional RAM and VRAM once the viewport settles. Include your OS, GPU, and the mesh's triangle or quad count.
2. Sculpt or paint the copy and verify the original stays unchanged. Repeat with a piece that has subdivision levels and editable sculpt layers. Compare memory before and after the first edit.
3. Follow the tool locations checks below on the layout you use. On macOS, compare the native menu paths with the docked menus.

## SVG extrusion smoke test

Open **Pieces > Add > SVG…** and choose a file containing a filled shape
with an inner cutout and overlapping transformed shapes. Change **Size**,
**Depth**, **Offset**, and **Rotation**. Orbit the preview to inspect the
cutout and side walls, then click **Apply**. Show face groups to check
the caps and walls. Undo and redo once each, then save and reopen the
project. Try **Cancel** on a second draft, and load a malformed SVG while
a valid draft is open to check that the earlier preview is kept.

Repeat with a stroke-only SVG containing an open line and a closed
outline. Check that round caps and dash gaps carry through to the mesh.
Adjust **Stroke width** and switch between **Centered**, **Inside**, and
**Outside**. The open line stays centered. The closed stroke stays hollow,
and its thickness moves to the selected side. Apply the latest preview
and use one Undo step to remove the piece.

## Freehand and Space stroke smoke test

Use **Draw**, **No alpha**, and **Spacing 0.15** on a dense mesh. In
**Freehand**, compare a slow stroke and a fast flick. The busy end of the
stroke should stop sculpting at release. Switch **Stroke > Mode** to
**Space** and repeat with varying pressure. The fast stroke should fill
its path, including any dabs that complete after pen-up. Undo once to
remove the whole stroke and Redo once to restore it. If you use Living
Strokes, replay each stroke and check that it matches what was applied.
Use **Help > Copy performance report** when reporting gaps or lag.

## Stamp pressure smoke test

Use **Draw > Stamp** with **Pen pressure sets strength** and **Pen pressure
sets radius** enabled in the brush's Stroke settings. Drag out a stamp,
press harder while holding still, then ease off and lift the pen. The ring
and the stamp should grow under pressure and keep the previewed size and
strength on release. Repeat with a light tap, a firm tap, and a mouse drag.
One Undo should remove each stamp.

## Tool locations smoke test

In **Find command**, search for **Pieces > Split > Masked geometry**. Check that **Split masked** shows the same path as the menu. Search for **Mesh Repair** to find the repair tools, and use Enter to open **Sculpt patches** from **Tools Sculpt versions**.

1. In **Retopology**, start **Poly Edit…** on a low-polygon piece and use **Done modeling** to return to **Draw quads**. The **Mesh** menu also opens each modeling tool directly.
2. In **Paint**, use **Color Filter…** from the vertex paint strip. Narrow the window and check that the brush slider tracks stay usable.
3. Dock **Pieces** and **Mesh**. Check that **Pieces > Split** contains masked and hidden geometry and that **Mesh > Repair** contains Close holes. In **Tools**, open a surface detail action and a sculpt version action from their groups.

## 6.0.0-beta.4.1 smoke test

1. Enable Living Strokes, sculpt into a layer, and adjust its strength or hide it. Duplicate the piece with **Duplicate Object**. Toggle the layer on the copy and check that the source is unchanged. Undo and Redo the duplication, then save and reopen the project. Repeat on a piece with subdivision levels.
2. In Retopology, rotate a cage across a silhouette or place another piece in front of half of a cage face. Check that you can still pick and edit the exposed edges and face area, and orbit back to reveal the rest of the cage.
3. On a copy of a dense project, compare opening and first display with beta.4. Try the same mesh with a single face group and with several. If it hits a limit, report the triangle count, RAM, GPU and VRAM, and where it stalled or crashed.

## 6.0.0-beta.4 smoke test

1. In Sculpt, open several projects and add a brush favorite. Narrow the window, then widen it again. The active tab should stay visible, and the Size, Strength, and Focal Shift sliders should retain their full tracks as the scene controls wrap. Open **Projects** and hover over a saved project's name to see its full path.
2. Right-click **Wireframe** in the viewport tools. Set the color and opacity without reopening the popup. Try it on a dense mesh and confirm the overlay follows face visibility.
3. Orbit, pan, and zoom a scene with many pieces. Switch selected pieces, change a material, and adjust wireframe opacity to check that the viewport updates promptly. Make a Draw stroke on a dense piece and check Undo.

## 6.0.0-beta.3.1 smoke test

1. Open an older project with a rig saved directly on the mesh. Select the mesh and open **Tools > OxyPose (Beta)… > Pose library**. Save two poses, reopen the project, apply both, and check Undo.
2. Repeat with a subdivided mesh and check that the saved pose restores the sculpt at both low and high levels.
3. In **Paint weights**, choose **Subtract > Transfer to** and select the joint that should move the area. Clear two other joints from the same area, then choose **Done painting** and reopen the tool. Check that both cleared weights stay at zero.
4. Try **Limit to Segment** on a short Line cut, then orbit a sculpt with a visible Retopology cage.
5. Load an alpha in **Surface Noise** and invert the displacement. On a fur coat, choose separate tip color and change **Gradient center** and **Gradient spread**.

## 6.0.0-beta.3 smoke test

1. **Plant a contact.** Open a bound, subdivided sculpt and select an ankle in **OxyPose**. Choose **Pin joint**, then turn the root with a rotation ring. Check that the pinned marker stays in place during preview and after applying. Select a hand and choose **Move pin**. Check Undo and Redo on the posed skin.
2. **Pose branches independently.** Click a clavicle, hip link, or finger base to rotate that branch. Toggle **Local** and **World**. On a figure with a prop attached to one hand, check that the other arm and the prop move only as their joints dictate.
3. **Use masks and weight gestures.** Mask an area, enable **Use mask**, and apply a pose. At the base subdivision level, use Lasso with Subtract and Rectangle with Add. Try Escape and Undo. A coated piece can hide the fur during weight painting.
4. **Check the saved figure.** Grow fur on a single-level prop attached to the rig. Pose the subdivided sculpt and undo and redo the result. Save a named pose and reopen the project. Verify the coated prop and fine sculpt detail with the saved pose recalled.

## 6.0.0-beta.2 smoke test

1. **Drag and save a pose.** Bind an OxySpheres layout to a sculpt with two subdivision levels and an editable sculpt layer. Rename a wrist, attach a rigid prop with **Pieces > Joint attachment…**, then drag the wrist marker on the selected armature. Check that the skeleton previews and releasing poses both the skin and prop. Try Escape to cancel a pull, then Undo and Redo an applied pull. Save a named pose in **Pose library**, reopen the project, and apply it at both subdivision levels.
2. **Paint out unwanted influence.** Select the bound mesh at its base level. In **OxyPose (Beta) > Paint weights**, select a joint and try **Add**, **Subtract**, and **Smooth** on a posed figure. Check the overlay on a higher level, pose again, and confirm that Undo and reopening preserve the expected sculpt and weights.
3. **Review two overlapping edits.** Save two projects from the same Sculpt Patches checkpoint. Edit the same area in both, export one as a patch, and review it on the other. Turn on **Compare and paint**, brush the overlap using **Keep mine**, **Keep theirs**, or **Blend**, and apply. Save and reopen, then use **Edit patch resolution**.
4. **Replay a patch on a rebuild.** Remesh a separate copy of the checkpoint project, then review a patch with supported dab strokes using **Replay on current surface**. Inspect projected coverage and skipped strokes before applying. Undo the applied group.

## 6.0.0-beta.1 smoke test

1. **Sculpt patches.** Follow the [Sculpt Patches smoke test](#sculpt-patches-smoke-test) with two copies of a checkpoint project. Check preview strength, solo, overlap, and Undo after applying.
2. **OxyPose.** Sculpt a mesh with at least two subdivision levels in a T- or A-pose with Living Strokes enabled. Bind it to an OxySpheres layout in **Tools > OxyPose (Beta)…**, rotate a joint in the viewport, then fade or hide a sculpt layer. Check the coarse and fine levels, Undo and Redo, and save and reopen before posing again. For an A-pose with fingers close to the hips, bend a spine joint without posing the arms or fingers. The hands should follow the chest without warping toward the pelvis. For an older bind, choose **Reset offsets**, then **Apply pose**. Select the mesh, choose **Rebind mesh**, and try the same bend. Rename a joint from the picker and check the viewport gizmo label, Undo, Redo, and reopening the project. Right-click a separate piece in Pieces and choose **Joint attachment…**. Attach it to a named wrist while the rig is already posed. Adjust the prop with the piece gizmo, then rotate the wrist and spine. Check that the prop keeps its shape, moves with the wrist, and follows Undo, Redo, and save and reopen. Detach it and pose again to check that it stays in place. Reattach it and save two applied poses from **Pose library**. Rename a joint, reopen the project, and find each pose by name. Apply both and check the sculpt detail and prop placement. Rename, update, and remove a preset, then use Undo to restore the library. Select the skinned mesh and choose **Paint weights**. On the base level, subtract stray pelvis weight from a hand, smooth the transition, and try a spine bend. Check the mask and hidden faces, Undo and Redo, the finer-level overlay, and reopening the project. Drag a wrist marker while the armature is selected. Check a wrist prop, a pull inward from a straight arm, a pull beyond reach, Escape, and Undo. Click a joint without moving the pointer and use its rotation rings again.
3. **Workspace header.** Open one project and check that its tab is visible. Toggle Mirror X/Y/Z beside Undo and Redo. Drag Size, Strength, and Focal Shift, then narrow the window and check that the controls remain reachable.
4. **Fill and Paint.** Select a Fill layer, then use **Add paint** for a local roughness or metallic adjustment. Add a mask to the Fill layer and brush on the mask to reveal the layers below.

## 5.0.0-beta.11 smoke test

1. **Unwrap a piece.** In **Paint > UV view**, mark or clear seams on a single-level piece. Choose **Auto Unwrap…** directly from Paint to open the UV preview on a closed curved piece. In UV view, use the same action after editing seams. Check for cyan proposed seams and orange marked seams in the model and UV pane. Toggle **Stretch** and **Overlap** independently. Cancel, edit a seam, preview again, and apply. Undo and Redo the UV layout.
2. **Build a texture stack.** In **Paint > Texture paint**, bake vertex color to a Paint layer. Project a stencil, then try Eyedropper, Clone, and Blur on base color. Add a mask by hand and generate another from **Mask from… > Peaks**. Check Undo and save/reopen.
3. **Paint a material.** Add a low-Roughness, high-Metallic Fill layer. Paint its shared mask to reveal a matte base. Orbit under the viewport lights, check the material in Presentation, and export the metallic-roughness PNG. Verify green carries roughness and blue carries metallic.
4. **Sculpt and retopologize.** Try Smooth above 1.00 and compare Standard with Surface. In Retopology, mirror a contour, extend an open cage with Draw Strip, and slide an edge loop. Check that shared centerline vertices and pinned points stay in place.
5. **Check the header and Cloth Filter.** Open two projects and switch workflows in the shared header. In Cloth Filter, adjust Gravity to 0.07 and check that the slider stays in place as the effect activates.

## 5.0.0-beta.10 smoke test

1. **Repeat a cloth effect.** Open **Tools > Cloth Filter…** on a sheet above a sphere. Enable that collider, set Gravity, and Apply. With the filter still open, use **Repeat** twice at the same strength. Close the filter and Undo each pass separately.
2. **Drape against a sphere and ground.** With the sphere selected as a collider, vary **Ground plane Height** on a dense sheet. Return to the same height and compare the preview. Check that the sheet stays over the sphere and that its edges remain smooth while it contacts the ground.
3. **Preserve size.** Compare the same gravity pass with the setting on and off. A pinned sheet should stretch less with the option on. Try a closed mesh as well and compare how much it compresses on contact.

## 5.0.0-beta.9 smoke test

1. **Cloth stack.** Mask one edge of a sheet and add Gravity. Switch to Inflate, adjust it, then switch back to Gravity. Check that both effects stay visible. Apply and Undo the combined edit.
2. **Mesh contact.** Drape cloth across a narrow support that crosses an edge or face between vertices. Repeat with a subdivided support and **Use base levels for colliders**.
3. **OxyCharacter.** In standalone [OxyCharacter 0.0.2-alpha](https://github.com/crisprintsstuff/OxyCharacter/releases/tag/v0.0.2-alpha), choose **File → Send to OxyBrush Beta**. Sculpt the linked body or add pieces, then choose **File → Send back to OxyCharacter** in OxyBrush. Keep the sending document open to review the sculpt as a morph and new pieces as accessories. Use subdivision levels to preserve the body topology for morph transfer. Repeat after saving the OxyBrush project to another path.

## 5.0.0-beta.8 smoke test

- **Cloth modes.** Mask one edge of a sheet. Open **Tools > Cloth Filter…** and set Gravity to a negative value. The free edge lifts. Try positive and negative Inflate, Expand, Scale, and Pinch. Click the cloth to set the Pinch point, then Apply and Undo.
- **Dense and base-level colliders.** Use a subdivided support with more than 100,000 displayed triangles. Toggle **Use base levels for colliders** and check that the preview and triangle count update while the detailed support stays visible.
- **Fur.** Grow a coat in **Materials > Fur**. Set a custom root and tip color, create a lock, and drag its guide. Save and reopen the project and check that the coat color and guide return.
- **Texture layers.** On a UV-mapped piece, enable **Paint > Base color texture**, add a paint layer and fill layer, adjust opacity and reorder them. Check that reopening the project preserves the layers and that the PNG matches the visible composite.
- **Workspaces appearance.** Open **Layout > Appearance…**, check that Graphite is neutral, and adjust a color picker and tint slider. Restart and verify the appearance settings persisted.

## 5.0.0-beta.7 smoke test

1. **Workspaces.** Open the brush thumbnail picker and the Space brush finder. Resize the application. Check that each picker grows to the window edge when it needs to scroll. Toggle mirror axes and add or change a subdivision level with the controls beside the workflow tabs or in the row below.
2. **Cloth.** Drop a sheet over two edited colliders and enable **Ground plane**. Compare **Preserve size** off and on with the same settings. Repeat with a closed shell. Check pins, Apply, and Undo. Try the dense-mesh toggle above 24,000 triangles in the same session.
3. **Retopology.** In **Strokes**, sketch two boundaries to make a row of quads. Draw the second in reverse, extend the patch with a third, and undo and redo the draft and bridges. Switch to **Draw strip** and check Width, Segments, Apply, and Cancel.
4. **Fur.** Grow a coat and lower Spacing. Check that denser coats can exceed 20,000 roots and the panel shows when it hits the 60,000-strand cap.

## 5.0.0-beta.6 smoke test

1. **Texture paint and UVs.** Import an OBJ or glTF with multiple UV islands in one tile. Open **Paint > UV view** and turn on Checker. Pick one island in the pane, then enable Pick islands and select another on the model. Check that both views highlight the same island. Turn off Pick islands and Checker, paint with **Base color texture**, save and reopen, then export and inspect the PNG.
2. **Fur.** Grow a coat in **Materials > Fur**. Try Grab, Smooth, and Pinch with **Sculpt fur**, then shorten a patch with Scissors, shave it with Razor, and regrow it with Extend. Check Undo and save/reopen. Where the surface supports Print bake, verify that shaved patches contribute no tufts.
3. **Retopology and normals.** Draw a strip across a curved surface, adjust Width and Segments, then apply it and Undo. On a flat mesh, pick a polygon in Poly Edit and use **Flip Normals**. Open **View > Shading…**, drag the panel by its title bar, then enable **Backface culling** and check that the picked surface disappears from the original side. Undo to restore it.
4. **Character starter.** Install the OxyCharacter add-on, start a draft, and adjust the body sliders. Use **Continue in OxyCharacter…** and check that the saved `.oxyc` opens with the chosen body values. Return to OxyBrush and Apply the draft to make a sculptable piece.
5. **Cloth.** Open Cloth Filter and Cloth Brush from Tools. On an eligible cloth mesh above 24,000 triangles, check the selected-mesh warning, then enable **Allow dense cloth meshes** and verify the filter can start.

## 5.0.0-beta.5 smoke test

1. **Camera PNG.** Set a portrait output such as 900 × 1200 in Presentation. Turn Camera view off, change the sculpt view, and click **Export viewport PNG…**. Open the PNG and check that it has the saved camera’s frame, dimensions, and viewport materials.
2. **Path tracing.** Run the [Presentation render smoke test](#presentation-render-smoke-test) for lights, UV maps, glass, CPU and GPU previews, PNG, and HDR.
3. **OxyCharacter.** Install 0.5.1 from the release notes, start a character with an outfit, and switch workspaces. Try **Stay**, then **Apply**. Sculpt a mark on a shoulder and follow the [persistent rig smoke test](#persistent-character-rig-smoke-test).
4. **Stable fixes.** Check Scale Cover size and Scatter spacing along an axis, Undo and Redo in Retopology, and **Anti-aliasing** in **View > Shading…**.

## 5.0.0-beta.4 smoke test

1. **Gaussian scans.** Import a Gaussian PLY from **View > References**. Adjust the crop and click **Apply**. Choose **Make Mesh**, select the new piece, and bind the scan to it. Sculpt a small area and check that nearby splats follow while distant splats stay in place. Remesh, check the pose, then bake the posed crop. Export it with **Export Gaussian PLY** and import the file in a fresh project. Confirm that it contains the crop and preserves the pose and color. A public test capture is available in the [Voxel51 dataset](https://huggingface.co/datasets/Voxel51/gaussian_splatting).
2. **Cloth.** On a single-level sheet with up to 24,000 triangles, mask the top edge and open **Tools > Cloth Filter…**. Change gravity and bend resistance. Confirm that the masked edge holds steady and the rest drapes. Try a separate collider, then apply and undo. Enable **Cloth Brush** from the same menu and drag to pull a local fold, then undo the stroke. Toggle **Tools > Allow dense cloth meshes** and repeat on a sheet with 256 divisions. Restart to check that the default limit is restored.

## 5.0.0-beta.3 smoke test

1. **Windows installers.** Install the two editions to different folders. Check Start and Installed apps for separate entries. Run either installer again and check that it starts in the previous folder.
2. **OxyMorph.** Project between aligned pieces with different tessellation. Paint pins, change A’s subdivision level, and project again. Turn on the appearance blends, save and reopen the project, then check that the GLB animation follows the pins.
3. **Sculpting fixes.** Start a Lasso mask on the sculpt and in empty space. Alt+click overlapping pieces. Comb fur with mirror or radial symmetry, and try a small Scale Cover size and spacing.
4. **Character.** Install OxyCharacter 0.3.2, test T-pose and Wave, then apply the draft. Start another and check that it opens in A-pose with the same body and wardrobe.

## 5.0.0-beta.2 smoke test

1. **Workspaces.** Choose **Workspaces** in the welcome window or **Preferences > Appearance > Layout & Scale**. Open a second project and switch between projects and workflows. Narrow the window and use the workspace switcher to select another workflow. Drag the brush shelf to the bottom and move **Masking** to the other side. Switch between Sculpt and Retopology to check that each workspace remembers its docks.
2. **Add-ons.** Install the packaged [OxyCharacter example](../examples/plugins/oxycharacter/README.md) from **Plugins > Install add-on…**. Install version 0.3.2, then open Character and click **Start character** in an empty project. Change a morph, pose, and outfit. Check that the viewport updates and the Pieces list stays empty. Apply once, undo the body and outfit together, then test **Cancel** on a new draft.
3. **Presentation.** Add a camera from the viewport, lock its frame, and pick focus on the sculpt. Adjust exposure and depth of field, render a preview, and export PNG. Save and reopen the project to check the named camera, framing, and focus.
4. **Updates.** In **Preferences > Updates**, verify that Beta is selected on a fresh install. Use **Check now** on each channel and confirm the status identifies the selected feed. Automatic checks start off.

## Persistent Character rig smoke test

In OxyBrush Beta 5.0.0-beta.5, install OxyCharacter 0.5.1 and apply a character with a T-shirt and trousers.
Sculpt a mark on a shoulder, save and reopen, and select the body. In
**Applied rig**, rotate an upper arm and click **Apply pose**. Check
that the sleeve follows the arm and that Undo and Redo update the body
and outfit together. Save and reopen to check the offsets and attachment.
Remesh the shirt and check that posing is blocked. Undo the remesh or
unparent the shirt, then pose again.

## Presentation render smoke test

1. Set a portrait output in **Presentation**. Enable **Move camera** and orbit or pan, then Undo. Return to the sculpt view and check that its framing stayed in place.
2. Under **Materials > Render**, give three pieces rough clay, polished metal, and vertex-painted surfaces. Render them with **Studio** lights and then with a viewport area light. Check that the light size changes shadow softness. Compare CPU and GPU previews of the opaque scene.
3. On a textured UV mesh, assign a base color map and a metallic-roughness map. Save, reopen, and render. For glass, choose Clear Glass or Frosted Glass, enable **Use viewport glass**, and compare thin and thick parts with Absorption and Exit refraction enabled.
4. Render and save both PNG and HDR. Change exposure or switch projects mid-render and confirm the completed image uses the shot captured at launch. Cancel a render and check that it produces no saveable image.

## Sculpt Patches smoke test

1. Enable Living Strokes and saving strokes with projects. Open **Tools > Sculpt versions > Sculpt patches (Beta)…**, create a checkpoint on a sphere, and save a copy.
2. Sculpt two strokes in your copy and export a patch. Open the checkpoint copy, sculpt another stroke, then **Review patch…**. Change strength, solo the patch, and turn on overlap if the two edits touched the same place.
3. Cancel and verify your local stroke is unchanged. Review again, apply, and check Undo, Redo, and reopening. The patch should appear as a named Living Strokes group. Opening the same patch again should report it is already applied.
4. Try the patch on an unrelated project. Verify the import is rejected and the sculpt stays intact.
5. **Conflict painting.** Make overlapping Draw strokes in both copies and an unrelated stroke in the recipient. Use **Compare and paint** and brush **Keep mine**, **Keep theirs**, and **Blend** in the middle pane. Check that the unrelated stroke stays put. Apply, undo, redo, and reopen the project. Use **Edit patch resolution** to revise the same group.
6. **Surface replay.** Voxel remesh a fresh copy of the checkpoint sphere and save and reopen it. Review the same patch and choose **Replay on current surface**. Use **Show projected coverage** to confirm the strokes land where expected and expand **Skipped strokes** if any. Cancel once, then repeat and apply. Undo should restore the rebuilt sculpt in one step. Redo, save, and reopen. Opening the same patch again should report it is already applied.
7. **CLI.** Export from the checkpoint and edited files with `oxybrush-cli diff`. Run `merge --preview` on a recipient copy with an overlapping stroke. Check the overlap count, write a different project with `merge`, and open the output in OxyBrush. The incoming group should be editable in Layers and reviewing the same patch again should report it is already applied.

## Line Split smoke test

On a low-poly piece, use the Selection tile to pick Rectangle, Lasso, Circle, Ellipse, or Curve with Line Split active. Draw across a few faces. Turn on Wireframe and turn off face group colors with **G** to check that new edges follow the drawn outline. Try a small closed outline inside one large face, then Undo to restore the original edges.

## 4.2.2 smoke test

1. **Kelvin Grab.** Compare the same pull with **Grab**, **Bi-Scale Grab**, and **Tri-Scale Grab** in the brush inspector. Check that deformation is progressively more localized. Save a preset and switch brushes to check the setting is remembered.
2. **OxyRemesh and Project Detail.** Remesh a painted, masked sculpt at a low face target. Check that the whole connected shape and its attributes come across. Try **Mesh > Transfer vertex color** with **Project onto…** and check that the destination mask protects the sculpt.
3. **Poly Edit.** Paint Groups across several connected polygons, extend the starting group with Alt, and Undo. Toggle **Smooth Preview** and orbit to check that occluded creases stay hidden. Try the Paint Groups selection shapes and the Line Split smoke test above.
4. **Fur.** Try the rebind, split-view preview density, and **Bake for print** steps in the fur smoke test below.

## 4.2.1 smoke test

1. **Fur.** On a single-level sculpt, grow a coat on the masked area or a face group. Comb it, Undo and Redo, then save and reopen to check that the groom returns.
2. **Materials and docking.** Switch between Clear Glass and Frosted Glass in one shelf picker. Open **Glass settings…**, adjust IOR, and apply the preview. Drag the Materials heading to a sidebar, move it to the other side, and undock it.
3. **Screenshot export.** Export a viewport PNG and a full-window WebP from **File > Export screenshot…**. Open both files and check which includes the interface.
4. **Selection and Line Split.** Pick shapes from the Selection tile. Verify that Ctrl and Ctrl+Shift leave the brushes in place on the side and bottom shelves. With Wireframe on and face group colors off, apply a shaped Line Split and check that the new group is visible.

## Fur preview density smoke test

Grow a dense coat, comb a section, and zoom out and back in. Verify the same
groom returns at the original zoom and the count in **Materials > Fur** stays
steady. In split view, zoom one pane out while the other stays close.

Remesh the groomed piece and save and reopen it while the coat is paused.
Click **Rebind coat** and check the comb direction. Undo should pause the
coat again, and Redo should restore it.

On a closed sculpt, open **Print bake** and click **Bake for print**. Check
that the new piece has solid tufts and the source is hidden. Export STL and
confirm the result in a slicer, then Undo to restore the editable groom.

## 4.2.0 smoke test

1. **OxyMorph (Beta).** Fork B from a piece and open **Compare A / Mix / B**. Sculpt in each outer pane and paint **Keep A** and **Keep B** in the center. Move the mix slider and check that pinned areas stay with their variant. Save with the panel open and reopen to check that the session resumes.
2. **Viewport glass.** Apply Clear Glass to a closed piece in front of a reference image. Try a colored tint with **Absorption** and turn on **Exit refraction**. Try Frosted Glass, Undo, and save and reopen. In split view, orbit near the divider and check that the other pane stays unchanged. [Glass materials guide](guides/viewport-glass.md)
3. **Topology and selection.** Generate a quad base mesh from an armature with a tight three-way fork. Try an angled Plane Clip with a closed shape. In Poly Edit, check area selection from the front with **Front only** both on and off.

## 4.1.4 smoke test

1. **OxySpheres quad hands and feet.** Attach five digits to the wrist or ankle of an armature, with room between adjacent links. Choose **Quad base mesh**, make the mesh, and inspect the loops around the joint. Try the same with X mirroring.
2. **Import repair.** Import a mesh with duplicate faces and a separate piece with an open boundary. Open **Inspect import** from the status bar, frame the affected pieces, and run **Repair faces** on the first piece. Use **Close holes** on the second piece and check that Undo brings back its earlier report. Open sheets can have intentional boundaries.

## 4.1.3 smoke test

1. **OxySpheres.** Make a mirrored armature with two linked three-way junctions. Choose **Rotate** and drag on a limb. Its descendants and mirror should follow. Try the **Link** axis, undo the drag, then generate **Quad base mesh** and inspect the loops between junctions.
2. **Retopology Contour.** Drag two cuts across a closed limb and look for a quad strip. Choose **New strip** before cutting a second limb.
3. **Layers and subdivision.** Add sculpt and paint strokes at a fine level. Switch to a lower level and adjust the layer strength. Go back up and check that the detail follows. Save and reopen before checking the controls again.
4. **Alphas and Stamp.** Load a JPEG, TIFF, WebP, or PSD composite into Alpha and rotate its preview. Try a directional alpha and Roll with changing pressure. Drag a large Scene Project stamp over a busy scene to check preview responsiveness.
5. **Viewport and selection.** Sculpt and orbit in both panes of Split view. In Poly Edit, check Box, Lasso, and Ellipse outlines. Pick shapes from the Selection tile on the brush shelf. Verify that Ctrl and Ctrl+Shift leave the brushes in place on the side and bottom shelves. With Wireframe on and face group colors off, apply a shaped Line Split and check that the new group is visible.

## OxySpheres regeneration and earlier regressions

1. **OxySpheres.** Make a mesh from a sphere with a thin branch. Edit the
   spheres and make the mesh again. The original generated piece should
   update. Sculpt on that piece, then make the mesh again. The sculpted
   piece should stay and a new piece should appear. Save, reopen, and check
   that a subsequent update still targets the latest generated piece.
2. **Poly Edit Knife.** Close a square cut entirely inside one face of a
   cube. Look for a new inner face surrounded by a polygon rim. Undo once
   to restore the original face and redo once to restore the cut.
3. **Lighter inactive pieces.** Enable it in Preferences > General. With
   two visible pieces at higher subdivision levels, sculpt on one. The
   other should draw at its lowest level during the stroke and return to
   its original display as soon as the stroke ends. Save and reopen to
   check that both pieces retained their levels.

## 3. What we most want to know

Each of these is something we couldn't check without you:

- **Does it start?** If it fails, which GPU and driver do you have? (Help > Copy system info.)
- **Pen tablets:** does pressure change brush strength (it's on by default), and does pressure → radius work when enabled? Tell us your tablet model, driver and OS (Windows Ink on or off, OpenTabletDriver, Wayland or X11).
- **Performance:** the status bar shows the triangle count and milliseconds per frame. At what triangle count does sculpting stop feeling smooth on your machine?
- **Crash recovery:** sculpt something, wait 2 minutes, then force-close OxyBrush (Task Manager / `kill`). Does it offer to recover your work on the next start?
- **Installers:** do the Start-menu entry, uninstaller and `.oxb` double-click work on Windows? Does the Flatpak show up in your app menu with its icon? On macOS, does the app start after "Open Anyway", and does it run natively (Activity Monitor > Kind: "Apple" on Apple Silicon)?
- **macOS hardware:** report the Mac model, macOS version, GPU, and tablet if you encounter startup or input problems.
- **New in 4.0.0-beta.18:** mask part of a model, then Ctrl+click it: does the mask blur, and does Ctrl+Alt+click sharpen it? With nothing masked, does a click still paint a dab? Drag a mask box or lasso and press Alt just before letting go: is everything outside it masked? Use **Visibility > Hide masked**: are the masked faces hidden, and does Undo bring them back? In an empty scene, add a primitive or start from Empty: do the brush size slider and `[` `]` work, and does the Floor grid toggle show a grid at the origin? Arrange > Sort brushes A–Z should list the brush selector alphabetically.
- **Poly Edit gizmo pivot and axes:** in Poly Edit, pick some faces, edges or points. Does the gizmo bar's **Pivot & axes** menu align to World, View or Normal? Alt+click a point, edge or face: does the pivot snap there? Alt+drag a handle: does only the gizmo move?
- **From 4.0.0-beta.17:** start with **Empty** from the welcome window, add a primitive, save, reopen, and check that the scene stays empty after removing its last piece. Import several mesh files at once (also try dropping a batch onto the window): do the pieces arrive together, with their relative sizes intact, and does one Undo remove the batch? Turn on **Group the masked area** with Edge loop at mask border, then isolate the new group; do hidden faces stay out? On macOS, select an export format from File > Export type; on other platforms, does the chosen type appear first in the dialog, and does a typed extension still win? Also check that resizing the window no longer warps the UI, that default movement brush strength is 0.5 and Front faces only starts off, that a plain click on empty space clears a Poly Edit pick but an orbit drag doesn't, that crease brushes don't leave a ridge on the mirror plane, Kelvin Grab keeps its elasticity, and hidden faces don't join visible islands in Group by islands.
- **From 4.0.0-beta.16:** turn on Living strokes (Preferences > General), make a few strokes including a curve, a stamp and a line, capture an alpha and use it, then save and reopen: are those strokes still editable, with the same alpha? In Strokes…, **Edit…** a stroke (or double-click it) and change its brush, Raise or Carve, size, strength, falloff, alpha or spacing: does that stroke change, do strokes made after it stay as they were, and does Esc put it back? In **View > Shading**, is **Hard edge angle** 40° on a new start, do the long edges of a six-sided cylinder shade flat, and does 180° (shown as Off) keep every edge smooth?
- **From 4.0.0-beta.15:** press T on a sphere: can you move, turn and scale with the one gizmo without switching modes, and does each drag undo in one step? Insert a box, open Poly Edit, pick its top face and Shift+drag the gizmo's up arrow: does it extrude, and can you keep extruding? Turn on **Soft selection** and drag a point of a denser plane: do its neighbours follow smoothly? Ctrl/Cmd+click a second piece in the Pieces list and drag the gizmo: do both move, and does one Undo put both back? In a tube's Profile editor, choose D-shape and double-click a top point: does it become a sharp corner?
- **From 4.0.0-beta.14:** in View > Shading > Lights…, make light 3 an **Area** light with shadows and drag it above a model: are its shadows sharp where the model touches another piece and softer further away? Tick **Light the matcap**: does your matcap stay, with the lights' brightness and shadows on top? Insert a low-poly box (Insert Primitive): are its faces flat and even, not blotchy? Draw a tube, open **Profile** in the Tube window, pick **Star** and drag a point: does the tube follow live? Double-click a tube point: does it become a sharp corner? In Poly Edit press **2** and **3**: does the window show only edge or point actions, and do clicks pick that kind? Right-click a brush in the shelf, **Set hotkey…**, press a key: does it pick that brush? Press **Shift+Tab**: does only the settings panel hide?
- **From 4.0.0-beta.13:** insert two spheres with Insert Primitive and Mirror X, press T, put the gizmo on one (Alt+drag the pivot) and move it: does the other move mirrored? Give Draw a Gravity of 0.5 and stroke back and forth over a sphere: does it drape clearly? Try **Stroke > Stamp** with Draw at full strength: is it as strong as a short stroke, and does it grow while you drag? Pull a long horn with **Kelvin Grab**: is it smooth, with no slit along it? In **Poly Edit**, Ctrl/Cmd+click two faces and drag one; Shift+click an edge with Insert loop; try **Two loops**.
- **From 4.0.0-beta.12:** add a small piece (a cone) and a sphere, make the sphere active and in the right panel's **Instances** section copy the cone onto it: do the copies sit on the surface, follow it when you sculpt the sphere, and change when you use **Edit source** on the cone? Try **Make real**. Paint face groups with the **Paint Groups** brush (after Paint), with Mirror X on. Mask a face group (Ctrl+M) on a low-polygon cube, use **Mask > Edge loop at mask border**, then subdivide: does that edge stay crisp? Give Clay some **Gravity** and drape a fold. In Preferences, set **Units** to Imperial and run **Plugins > Measure**: does it show inches? In **Poly Edit**, extrude a face: are the edges behind it hidden?
- **From 4.0.0-beta.11:** start an orbit with the pointer on an ear or a finger: does the view turn around that spot, keeping it under the pointer, and does starting from empty space next to the model turn around the nearest part? (Preferences > **Orbit around** switches to the last stroke or the centre.) **With a pen on Windows:** does the brush circle follow the pen while it hovers above the tablet? Draw a tube (Tube brush) and try **Twist**, **Spin** and **Style: Braid** with Spread and Turn: are the strands clean, and does **Pieces > Edit tube…** bring the shape back after saving and reopening? Open a `.glb` or `.gltf` from another app, and an OBJ with UVs: export it again and check the texture still lines up in Blender. Try the **Sharp Crease** brush for a hard fold.
- **From 4.0.0-beta.10:** with two pieces, open the material picker, choose **For: *piece* only** and pick a different matcap: does only that piece change, and is it still there after saving and reopening? Turn on Living strokes, make a stroke on one side of a symmetric model with symmetry off, then **Mirror copy** it in **Strokes…** (right panel, Layers section): does the copy land in the mirror spot, and can you fade it on its own? Make a stroke with X symmetry on and **Split by side**: can you now delete just one side? Put some strokes in two groups and export to **GLB**, then import it into Blender: do the groups show up as shape keys you can dial? Remesh a posed character's feet: do the toes stay whole?
- **From 4.0.0-beta.9:** open a human base mesh (File > New) and press **Ctrl+D**: is the new level all quads (status bar), with the edge loops intact in the wireframe (Shift+W)? Untick **Smooth** under Topology > Subdivision levels and add a level on a cube: does it keep its exact shape? Import a model with many separate parts, run **Groups > Group by islands**, **Ctrl+M** one part and **Mask > Subdivide masked** (the step-by-step is in [Adding detail to one part of a model](guides/detail-on-one-part.md)): is only that part finer, with no cracks? Remesh a model with close fingers or toes: are they still apart, and does smoothing them stay clean? Try **+ Add > Disc** with an inner radius and a slice. With Living strokes on, group a few strokes, fade the group, save, close and reopen the project: are the strokes still editable?
- **From 4.0.0-beta.8:** turn on **Preferences > General > Living strokes: keep strokes editable** (or the button in **Strokes…** (right panel, Layers section)), make a few strokes, then fade one with the Strength slider, solo it and delete it: do the later strokes stay as they were? In **Mesh > Poly Edit** on a low-polygon cube, try edge **Bevel** with 3 or 4 **Bevel rows**, **Bridge** two faces, **Crease** a few edges and **Smooth > Preview** 2: does the preview follow while you drag, and does **Smooth and sculpt** give the surface you saw? Start from **File > New > Human (female)** or **(male)** and from a **Quads** sphere (+ Add > Sphere). Remesh a piece whose parts overlap, and one with holes: is the result solid, with no inner walls? Try **Topology > Rebuild > Shell** on an open sheet.
- **From 4.0.0-beta.7:** add a low-polygon cube (**+ Add > Cube**, Divisions 1) and open **Mesh > Poly Edit**: drag a face to extrude it, click an edge to insert a loop, drag a point onto another to weld them. Does what lights up match what changes, and does each drag undo in one step? Turn on **Brush settings > Size > On the model**, then zoom in and out: does the brush keep its size on the model? Import an OBJ or PLY with vertex colors from another app: do the colors come in? In the transform gizmo, are the live Size and Centre fields right, and does typing an exact size work? Try **Ctrl+plus / Ctrl+minus** (view zoom) and **Ctrl+W** with and without a mask.
- **From 4.0.0-beta.6:** with two or more pieces, sculpt on one, then another, then press **Ctrl+Alt+Z** on the first: does only that piece's stroke come back off, and does **Ctrl+Alt+Shift+Z** put it back? Try **Preferences > General > Undo works on the active piece** so plain Ctrl+Z does it. Make a Freehand stroke, then **Edit > Last stroke > Edit as curve**: does the curve sit where you drew, can you reshape it and press Enter to apply? Also try **Use as Curve Move curve** and **Use as tube path**.
- **From 4.0.0-beta.5:** open **Tools > Deform…** and drag a few bars (Bend, Twist, Taper, Inflate, Polish) on your own model: does the preview feel smooth, and does letting go apply it as one Undo step? Mask part of the model first: does the masked part stay put? Try **Repeat on other pieces** with two or more pieces. In the **Mask** menu, try **Mask border** on an open mesh (or after hiding part of one) and **Mask group borders** on a model with face groups. Is the new interface font easier to read, and is the text too dim or about right on your screen?
- **From 4.0.0-beta.4:** in **View > Theme… > Colors**, try a **Custom button color** and **Brush icons > Match accent**: do the colors look right in every theme, and is button text still readable? sculpt one side of a model with X symmetry off, then try **Tools > Symmetrize > +X onto −X**: is the other side an exact copy, with no seam? Mask part of a piece and use **Mask > Split masked**: does the masked part become its own piece? Select two or more pieces, keep them visible and press **Join** in the Pieces panel: are they one piece now, looking exactly the same, and does one Undo bring them back? In the retopology tool, hold **Tab** and drag a border edge: does a new quad come out? Try the new bundled plugins in the **Plugins** menu (Group by Angle, Hide Faces by Angle, Color by Group, Fill Holes, Simplify Mesh).
- **From 4.0.0-beta.3:** open **View > Theme…**: can you find everything that used to be under Preferences > Appearance and View > Background? Try **Slider thickness > Thick**. **With a pen or tablet:** drag over empty space in the brush list or the right panel: does it scroll, while sliders still move as usual? Hold the pen still on a button for about a second: does its tooltip or menu appear? Try **Preferences > Keymap > Pen side buttons** and orbit or pan with the pen's side buttons. Please say which tablet and operating system you used.
- **From 4.0.0-beta.2:** in the retopology tool, Alt+click points to pin them, then Shift+drag to relax: do the pins stay put, and are they still pinned after saving and reopening? Drag on the axis gizmo at the top right: does it orbit, and does a click on an axis end still snap? With **Show at startup** on, double-click a `.oxb`: does it open without the Home window on top? On macOS, open OxyBrush once from Applications: do `.oxb` files then show the OxyBrush icon in Finder?
- **From 4.0.0-beta.1:** start a project with **File > New > Cube** and sculpt along its edges: is it smooth now? Capture an alpha at **2048** or **4096 px** (the size picker next to **Capture from view**): are the edges smooth, and how long does it take on your model? Save the project, reopen it: is the capture still there? Try **Export alpha…**, edit the PNG in a 2D app and load it back with **Load image…**.
- **From 3.0.8:** does an OBJ that failed with "material parse error" import now? Try **File > Close project** with and without unsaved changes. Import an STL or OBJ that used to come in huge: is it now a sensible size next to the sphere, and does one Undo give back the original size? Turn on **Mirror X** and Ctrl+drag a mask box over one side: is the other side masked too? Open a window such as **Preferences** or **Keymap**: is the title bar a sensible height now, at your interface scale? In **Preferences > Appearance > Studio**, do the solid slider handles, slightly squarer corners and lighter window shadow look right? Hover and drag a slider: the handle should turn to the accent color.
- **From 3.0.7:** on Linux with a tablet, does pen pressure change the stroke now (the log says "pen pressure is coming in" once it does)? On macOS, does double-clicking a `.oxb` file open it, and does dropping a file on the window open it? Does the window reopen where you left it? Try **Preferences > Appearance > Studio** and **Show brush names**, and an in-app plugin with a live preview (**Plugins > Group by Height**, **Group by Angle**, **Hide Faces by Angle** or **Color by Group**). **Fill Holes** and **Simplify Mesh** change triangles and can be stopped.
- **From 3.0.6:** turn on **Add detail as you sculpt** (Topology) and build a shape from a sphere: do the new triangles look even and stay under the brush, and how big can the mesh get before it lags? If you use a network drive, save a project there: does it save, or does a **Couldn't save** dialog tell you why (please send us the log either way)? Does the **Interface scale** slider behave? In the Retopology window, try **Subdivide and project** on a real sculpt.
- **From 3.0.5:** try **Mesh > Retopology (draw quads)…** on a real sculpt (a head is ideal): does drawing quads feel right, and what do you miss?
- **Anything confusing:** if you had to guess how something works, that's a bug in the interface.

## Sculpt navigation smoke test

1. In **Workspaces > Sculpt**, open several projects and star two brushes.
   Resize the window through wide, medium, and narrow widths. Check that
   the active project tab, Levels, Scene, Brushes, and Layout stay in
   reach. Drag Size, Strength, and Focal Shift across their full tracks.
2. Orbit, pan, and zoom a scene with several visible pieces with wireframe
   off and again with it on. After navigating, switch the active piece,
   change its material, and adjust wireframe opacity. Check each change in
   the viewport as you make it.
3. Make a Draw stroke immediately after orbiting and undo it. If you have
   two viewport panes open, check the result in both.

## Profiling dense sculpt strokes

From a source checkout, run these on the machine you want to measure. Use
`smoke` in place of the mesh size for a quick check, or change `draw` to
`smooth` to profile the Smooth brush.

```sh
cargo run --release -p oxy-render --features stroke-profile --example stroke_timing -- 1m draw
cargo run --release -p oxy-render --features stroke-profile --example stroke_timing -- 10m draw
```

Each run uses the same path and pressure ramp across a sphere. It discards
five warmup frames, then reports median and p95 times over 48 samples. It uses
the mesh raycast, brush, Undo chunk capture, and viewport renderer. It reports
normals and bounds separately from the rest of the brush work and shows how
many dabs, vertex moves, and dirty chunk updates the run made. The 10-million
triangle case needs more RAM and GPU memory than the 1-million triangle case.

**Dirty buffer staging** measures CPU work that packs changed vertices and
queues uploads. **Wait for submission** measures the remaining time for the
queued copies and rendering to finish. Uploads and rendering share a
submission. The total is for an offscreen frame and includes the explicit
wait. Desktop input dispatch, UI drawing, monitor presentation, and work at
the end of a stroke are outside this measurement.

Compare runs with the same adapter, driver, thread count, brush, mesh size,
and build profile. Include those details and the whole timing table when
sharing results. Software adapters are useful for checking the benchmark runs.

### Profiling initial viewport uploads

```sh
cargo run -p oxy-render --features stroke-profile --example stroke_timing -- 10m upload
cargo run -p oxy-render --features stroke-profile --example stroke_timing -- 20m upload
```

This mode measures the first upload through GPU queue completion after
building a single-group quad sphere. On Linux it also measures how much
the process's resident memory rises during the upload when the kernel
allows resetting the peak counter. Use `upload-vertex-groups` to time an
adapter's per-vertex group-color path. Compare on the same adapter and
build profile.

The uploader writes the first vertex copy into mapped upload memory. It builds
indices and exact face colors per draw partition and shares one GPU color
entry for pieces with a single face group. Pieces beyond the adapter's
per-buffer limit use draw-local vertex pages. The desktop viewport can
release off-screen vertex and index pages when the cache fills. All pages
needed for the current view still need to fit available GPU memory.

### Copying a performance report from the app

Choose **Help > Copy performance report** after opening a dense sculpt, orbiting,
making a stroke, duplicating the piece, or undoing. Paste the report into your
tester message. It includes the current scene and active mesh counts, the last
tracked action in this tab, the time to open or duplicate before viewport upload,
process RAM counters available on the platform, and cached viewport mesh buffer
sizes and the device buffer limit. The brush information reflects current
settings. Viewport buffer sizes count shared allocations once. The page cache line
shows how many tracked pages are currently resident. Actual dedicated
and shared GPU memory can be recorded separately in the system monitor.

For the 325-million-quad capacity test, copy a report after open, orbit, the
first stroke, and Undo. Zoom in, orbit to a distant part, and return to the
original area. Record resident page counts and any pause when it reappears.
Visible pages take priority over the cache target, so repeat the test with
both the whole sculpt and only a small region in view. Use the 25-million-quad project for the duplicate and
first edit on its copy. Note the last completed action if the app closes before
you can copy the next report. The report leaves out project, piece, and log paths.

### Profiling dense mesh open, duplication and editing

Start with the small case, then use the original project or work up to the
25-million-quad synthetic sphere on the machine you are measuring.

```sh
cargo run --release -p oxy-render --features stroke-profile --example stroke_timing -- lifecycle smoke
cargo run --release -p oxy-render --features stroke-profile --example stroke_timing -- lifecycle "Dense sphere.oxb"
cargo run --release -p oxy-render --features stroke-profile --example stroke_timing -- lifecycle 25m-quads
```

Use `1m` or `10m` for intermediate triangle counts. The project path is
read-only. It measures file read and decode, building the editable project,
the first offscreen frame for the active visible piece, the editable mesh
clone, the first frame with both copies, and a Draw stroke with Undo capture
on the copy. Other scene pieces contribute to project load but are outside
the viewport measurement. This measures the active mesh operations used by
the desktop app. Desktop UI, other subdivision levels, and editable layer
and attachment copying are outside the timed clone and stroke.

- **Process RAM** reports resident memory after each stage. Linux reports the
  stage peak when the kernel accepts the reset, and the process peak
  otherwise. Windows reports working set, process peak and private commit
  through PowerShell. macOS reports resident memory through `ps`.
- **Viewport mesh buffers** counts each live wgpu buffer once. The duplicate
  initially shares geometry, then allocates its own vertex buffer or touched
  vertex pages on edit.
  The largest buffer can be compared to the device limit printed at startup.
- **GPU allocator** reports the device's allocated and reserved memory when
  wgpu exposes it. These are allocator totals at stage boundaries. For actual
  GPU residency or peaks, track dedicated and shared GPU memory separately
  on the test machine. Software Vulkan uses system memory.

For a packaged beta comparison, open the same saved project, duplicate the
active piece and make the first stroke in each build. Record elapsed time,
peak RAM or commit and dedicated or shared GPU memory if available. Include
the driver, mesh count and the last completed stage if either run stops.

### Checking the single-piece triangle ceiling

The capacity presets build a smooth quad sphere, draw it, zoom into a surface
region, orbit, make a Draw stroke, then undo it. Mesh paging uses the same
camera-dependent residency path as the desktop viewport. The report shows
memory usage and how many pages stay resident as the view changes.

On Windows, extract the `OxyBrush-capacity-probe-windows-x64` artifact from
**Build capacity probe** in GitHub Actions. Run the probe from
PowerShell in the extracted folder.

```powershell
.\stroke_timing.exe lifecycle capacity-20m *>&1 | Tee-Object capacity-20m.txt
```

This uses a 20-million-triangle sphere. Once a preset completes through Undo
with memory headroom, repeat with the next preset. The probe reports Windows
system commit and its limit as well as the application's memory use.

| Preset | Approximate triangles |
| --- | ---: |
| `capacity-20m` | 20 million |
| `325m` | 325 million |
| `650m` | 650 million |
| `900m` | 900 million |
| `1b` | 1 billion |

The same presets can also run from a source checkout.

```sh
cargo run --release -p oxy-render --features stroke-profile --example stroke_timing -- lifecycle capacity-20m
```

To reproduce the male base mesh with subdivision levels, run
`.\stroke_timing.exe lifecycle human-l5` on Windows, or use the same
`human-l5` argument with the source command. The probe keeps the lower
levels and subdivision Undo history. It reports the quad and triangle
counts after each build. The number is the displayed OxyBrush level,
with the base at Level 1. The 173.42-million-quad case takes seven
subdivisions from the base (`human-l8`). Increase the level only after the
previous run completes. If the displayed level differs from the original
scene, compare the reported counts.

For a renderer comparison, run `human-l7` on the same GPU, driver and
backend before and after the change. Compare **Redraw the unchanged
viewport**, **Orbit and draw the same piece**, and the buffer memory at
full view. A pull request with a branch ending in `-level7` also runs
the base and candidate through Level 7 on the same software Vulkan
runner. The workflow can run this comparison manually using the Level 7
option and an optional baseline ref.

`human-l7-preview` also tries an incremental return from the same close-up.
It preloads the Level 3 surface, then draws that complete preview while it
uploads at most eight detailed pages per frame. Compare time to the first
preview, the 95th-percentile preview frame time, and total time until the
full-resolution frame with the eager **Orbit and draw the same piece**
stage. The eager stage reports CPU selection and staging, time spent in
upload submissions and queue waits, and the redraw after the uploads.
GPU copies can overlap CPU staging, so the upload number is elapsed time
spent submitting and waiting. Use the workflow's progressive option or a
pull request branch ending in `-preview-level7` to run the prototype there.
That branch compares both modes in the candidate binary, using one Level 7
mesh build.

In the desktop app, enable **Progressive preview for dense sculpts** in
**Preferences > General**. On the Level 7 male base, zoom in, then zoom out
and orbit. The coarse surface should cover the whole piece. Stop moving so
detail can return, then change direction during another reload and check
that the new view gets its detail. Start a stroke or take a screenshot
during reload to check that the detailed view is restored. Repeat after an
edit, Undo, and a project-tab switch to check for stale previews. Turn on
face groups or shadows to exercise the detailed path.

### Timing the return to full detail in the desktop app

On Windows, extract **OxyBrush-desktop-timing-windows-x64** from the
**Build capacity probe** workflow. Choose the desktop option for a manual
workflow run. Start from PowerShell in the extracted folder.

```powershell
.\oxybrush.exe --profile-navigation --set progressive_viewport=false "Human Level 7.oxb"
```

Use the same saved scene, viewport size, shading, and camera movement for both
runs. Use one viewport with normal shading. For the bundled male base,
Level 7 is **86,712,320 triangles** after subdividing six times. Wait for
the initial view to finish, zoom into a small region, and pause. Zoom
back out and orbit, then let the view settle. Copy the result with
**Help > Copy performance report**. Quit, open the same project again with
`progressive_viewport=true`, and repeat. A fresh process per run keeps the
process peak RAM readings separate. If you also run both settings in the
same session, the report keeps the latest completed navigation for each
setting on the current mesh revision.

The report measures from the redraw that saw the camera change until the
desktop submits and presents the frame. It gives the first coarse and final
full-detail latencies, frame time and present intervals, and the peak resident
detail page count. The report also breaks out time spent in active mesh
synchronization and its page upload submissions and waits after the final
camera change. Present intervals include gaps
between inputs and redraws. These are CPU-side timings and do not measure
GPU execution time or when the monitor displays a frame. The report includes
process memory and, where supported, a GPU allocator snapshot when copied.
For peak dedicated or shared GPU memory, use Windows Task Manager alongside
the test. Copy the report before navigating again to keep the intended
measurement.

Use the original test machine for comparisons. Framing the entire piece may
require GPU buffers for every page. Keep the console log and the last stage
it printed, and record the GPU model, VRAM, and installed RAM. The 1B preset
requests 1,000,063,692 triangles. The probe tests live editing. The current
file reader limits each uncompressed project section to 4 GiB.

### Experimental Draw compute

Run the fixed-topology Draw comparison on the adapter you want to measure.
The `smoke` case checks CPU geometry parity, masks, hidden faces, mirrored
stamps, exact Undo and Redo, and project encoding and decoding.

```sh
cargo run --release -p oxy-render --example gpu_draw_timing -- smoke
cargo run --release -p oxy-render --example gpu_draw_timing -- 1m
cargo run --release -p oxy-render --example gpu_draw_timing -- 10m
```

Both paths apply the same Draw stamps, including overlapping X mirror copies.
The compute path measures candidate packing, transfer and dispatch through
readback, then CPU Undo capture and mesh updates. Each timing sample includes
both mirror copies. The benchmark excludes raycasting, stroke interpolation,
rendering, and presentation. Use `stroke_timing` above for offscreen frame
measurements. Include the adapter, profile, and timing table when sharing
results. Mesa llvmpipe validates the compute path on a CPU.

## 4. Reporting

- **Bugs:** in the app, **Help > Report a bug…** opens a GitHub issue form with your version, OS and GPU filled in. Please include steps to reproduce and attach the log file (**Help > Open log folder**; after a crash use `oxybrush.previous.log`).
- **Impressions:** **Help > Send feedback…** — what felt good, what was frustrating, what you missed.
- Don't attach files you don't have the right to share (and never ZBrush or other proprietary project files).

Log locations if the app won't start:

| Install | Log folder |
|---|---|
| Windows | `%LOCALAPPDATA%\OxyBrush\logs` |
| macOS | `~/Library/Application Support/oxybrush/logs` |
| Linux (tarball / source) | `~/.local/share/oxybrush/logs` |
| Linux (Flatpak) | `~/.var/app/io.github.crisprintsstuff.OxyBrush/data/oxybrush/logs` |

## 5. Known limitations

See the [changelog](../CHANGELOG.md) and [roadmap](ROADMAP.md). Highlights: macOS is untested on real Macs, tablet pressure is unverified, and retopology is new and tried only on simple shapes.

## Uninstalling

- **Windows:** Settings > Apps > OxyBrush > Uninstall (or delete the portable folder).
- **macOS:** drag OxyBrush from Applications to the Trash.
- **Flatpak:** `flatpak uninstall --user io.github.crisprintsstuff.OxyBrush`
- Autosaves and logs live in the folders above; delete them if you want a clean slate.
