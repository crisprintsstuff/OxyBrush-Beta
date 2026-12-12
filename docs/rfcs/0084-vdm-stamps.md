# RFC 0084 · Vector displacement stamps

**Status** · Desktop Beta import, stamping, plane bake, and portable presets. [Request #222](https://github.com/crisprintsstuff/OxyBrush-Beta/issues/222)

A vector displacement map (VDM) describes movement along three axes at
each pixel. A stamp can push vertices sideways as well as lift them from
the surface, which allows details with overhangs on a sufficiently dense
mesh.

## First pass

Open **Stroke > Load VDM EXR…**. Import selects Draw and the **VDM stamp**
stroke mode. Click once to stamp at the brush radius, or drag to size and
rotate the preview, then release to commit. Escape cancels the preview.
Switch stroke modes to use other stroke types. The last loaded map is
available for the rest of the app session.

Use a flat RGB or RGBA OpenEXR with half- or full-float channels and a
display size of 2 to 2048 pixels per axis. The first RGB layer is used.
Read signed linear RGB values directly. Zero means no movement and
one means one stamp radius at full strength and weight. Red moves right
along the stamp's tangent, green moves up along its bitangent, and blue
moves out along its normal. Image rows run from top to bottom. Alpha has
no effect. Centering an existing map around 0.5 or changing its axes
requires converting it before importing.

## Geometry and persistence

Orient the stamp to the hit normal using the camera's up vector and the
drag angle. Rotate the sampling axes and displacement together. Fit the
image's diagonal to the stamp radius and preserve its aspect ratio.
Bilinear sampling preserves signed components. Use maps with neutral
borders for details that blend into the surface.

Apply a single displacement per vertex with the current brush strength,
pressure, falloff, mask, visibility, and front-face settings. Reflect or
rotate symmetry copies in the same frame and combine overlaps from the
original surface before moving vertices. Use the existing stamp preview
and chunk undo path. Store the resulting mesh in the project and keep
committed changes as point deltas with Living Strokes. A VDM recipe also
keeps the signed map, stamp orientation, and brush input for Sculpt Patches.

## Acceptance

- Import a signed RGB EXR and stamp a pattern with lateral and normal
  movement. Repeat with a 90-degree drag and confirm both the sample and
  displacement rotate.
- Check the brush on a subdivided plane and a curved surface. Check a mask
  and an X-mirrored stamp.
- Confirm preview cancel restores the mesh and commit is one Undo step.
- Reject invalid input while keeping the previously loaded map.

## Bake a stamp

Select a flat plane and open **Stroke > Bake VDM > Capture flat base**
before sculpting. The built-in Plane supplies temporary bake UVs. An
imported plane can use an existing unmirrored rectangular UV island.
The bake fits the island to the image and keeps the plane's physical
aspect ratio. Capturing a base does not change the piece or its UVs.

Sculpt the plane, keep its topology and UV layout, and choose
**Bake EXR…**. Set the longest image side to 256, 512, 1024, or 2048 pixels.
Capture after any planned subdivision. The project saves the original positions in an optional `VDMB` section. On open, its target’s topology and UV signature must match the saved mesh. The reference follows vertex renumbering on load, so a sculpt can resume baking after reopening the project. Each open document holds one
capture for the session. If your sculpt is already in Undo history, you
can undo to the flat plane, capture it, then redo the sculpt.

Use the original plane's positive U, positive V, and surface normal as
the axes. Subtract each original vertex from its sculpted position,
project the difference onto those axes, and divide by half the plane's
diagonal. Rasterize the signed vectors in the original UV triangles,
so even a sculpt that folds or overhangs its base keeps its correspondence.
The bake fades the outer 5% of the map to zero and rejects gaps or
interior overlaps in the UV raster. Export writes a float RGB OpenEXR
file. For a close match, reimport it, align the stamp with the original
U and V directions, use Constant falloff and full strength, and size the
stamp radius to half the original plane's diagonal.

The initial bake supports up to two million triangles and two million
vertices. A bake runs in the background and writes the EXR atomically.

## Reuse and share

While **VDM stamp** is active, open **Presets…**, name the brush, and save it.
Choose the preset from the library or add it to a named brush shelf. It
restores the map, size, strength, and other brush settings. Use **Export
to a file…** to share a VDM preset and **Import file…** to load it.
The exported .oxbrush contains the map, so the original EXR can be moved
or deleted. VDM presets use the file workflow. Other presets can still
be shared as brush codes.

The portable format starts with the seven ASCII bytes of OXYVDM1 followed
by a line feed. Three little-endian u32 values give the settings byte count,
width, and height. UTF-8 preset settings follow, then signed little-endian
RGB float32 samples in row order. Older text presets still load. The map
has the same dimensions and finite-sample requirements as EXR import.

## Replay in Sculpt Patches

With Living Strokes on, create a Sculpt Patches checkpoint before stamping.
Export a patch, then open it on a remeshed copy of that checkpoint and choose
**Replay on current surface**. The map travels with the recipe, including
signed lateral displacement. Replay projects the saved stamp hit and
rotates the stamp frame onto the new surface. A patch on matching topology
continues to apply its point deltas.

The version 14 stroke recipe stores the map losslessly. It holds the
dimensions, orientation, and little-endian float32 RGB pixels, compressed
when smaller. A patch has a 32 MiB file limit and a 128 MiB decoded VDM
map limit. Each stamp’s map counts toward the Living Strokes storage
budget. Use fewer stamps or smaller maps if a patch exceeds the limit.
Stamps recorded in earlier builds keep their point deltas. Record them
again to include a replay recipe.
