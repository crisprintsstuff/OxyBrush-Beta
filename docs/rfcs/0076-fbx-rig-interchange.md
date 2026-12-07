# RFC 0076 · FBX rig interchange

**Status** · Implemented in Beta for an editable bind pose.

**Scope** · OxyBrush Beta import and export of an editable armature with its skinned meshes.

## Workflow

Import an FBX 7.x character through **File > Import mesh as piece…**. Its
armature appears in Pieces with the skinned pieces beneath it. In OxyPose,
select a joint and rotate it to pose the imported mesh. Joint names,
parent relationships, bind transforms, and normalized linear skin weights
come from the file. Import is undoable as a single step, with the usual
separate fit-to-scene step when needed.

Choose **File > Export** and select **FBX (editable bind pose)**. The
binary FBX contains the visible meshes and their shared armature. Export
recovers the bind shape from the current pose on a copy, keeping sculpt
edits and leaving the open document intact. The receiving app opens the
character in its bind pose and can pose it with the same weights.

## Geometry and weights

Apply the same axis and unit conversion to the mesh and joints. Keep the original
control points of a skinned mesh through import, including coincident
points with distinct weights. Remap the weights when the mesh enters
chunk order and again when export removes unused vertices and hidden faces.

The first round trip covers one linear armature and its bound meshes.
Legacy FBX stays available for geometry import. Unsupported or invalid
skins import as geometry with an explanation. A subdivided skin exports
its base mesh with the base weights. FBX scene units are expressed in meters.
Pose libraries, animation curves, and joint attachments are OxyBrush
project data outside this interchange slice.

## Acceptance

Import a Blender-authored character with a rotated joint, blended weights,
and multiple meshes sharing an armature. Pose it in OxyPose, save and
reopen, and verify Undo and Redo. Export to FBX, reopen it in Blender,
and bend the same joint to confirm the hierarchy and skin deform there.
