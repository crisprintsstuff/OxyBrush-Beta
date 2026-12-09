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

Choose **File > Export type > FBX (editable bind pose)**, then **Export visible…**. The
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
The FBX payload describes the bind-pose skeleton and linear skin weights.

For OxySpheres-style bind skeletons with translation-only frames, each
distinct guide link has a bone aimed along it. At a fork, the original
joint supplies the longest outgoing link, and the remaining links get
named bones at the same pivot. The outgoing bones share their incoming
bone as parent. This preserves each span when an FBX reader infers lengths
from children, and lets the branches rotate independently. Source joints
keep their names, locations, and skin weights. OxyBrush recognizes its
exported branch links when reimporting and restores the source joint
hierarchy. Rigs with authored bind orientations keep their hierarchy and
axes.

In Blender's FBX importer, enable **Armature > Ignore Leaf Bones** for
OxySpheres exports. Blender uses the last sphere as the tail of the
preceding bone and combines the endpoint's skin weights with that bone.
This keeps the top of the head, fingertips, and toes at their guide
endpoints. Leave that option off when you need every joint of an authored
FBX rig.

## Acceptance

Import a Blender-authored character with a rotated joint, blended weights,
and multiple meshes sharing an armature. Pose it in OxyPose, save and
reopen, and verify Undo and Redo. Export to FBX, reopen it in Blender,
and bend the same joint to confirm the hierarchy and skin deform there.
