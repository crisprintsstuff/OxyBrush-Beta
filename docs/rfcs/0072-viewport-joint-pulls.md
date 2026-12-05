# RFC 0072 · Drag bound joints in the viewport

**Status** · Testing in Beta.

OxyPose artists can click a joint to select it and rotate it with the rings. Pulling a visible joint marker should also let them place a wrist, ankle, or similar endpoint by eye.

## Interaction

Select the armature and drag a non-root joint marker across the viewport. The marker follows a plane through its starting position, parallel to the screen. A click still selects the joint. The skeleton previews the pull and OxyPose applies the skin and rigid attachments on release. Escape cancels the preview. One Undo step restores the previous pose. Use the piece gizmo to move the whole armature and the rotation rings to set a precise joint angle.

## Boundaries

Solve the pull with rotations at one or two parent joints. The second pivot stops at a fork in the skeleton so pulling an elbow, for example, leaves the opposite arm alone. The solve keeps the link lengths in armature space and starts from the current bend of the limb. A target outside the reach of the chain or the existing angle limits is approached as closely as the solve permits. Other parts follow the normal joint hierarchy.

The result is an ordinary OxyPose rotation state. The same worker handles subdivision levels, editable sculpt layers and rigid attachments. Pose Library, Undo and project saves use the existing rotation format. Use the OxySpheres guide to change the rig's rest layout.

## Rotate an individual bone

Click the line between joints and use the rotation rings at the parent end
of that bone. Only the picked bone and its descendants inherit the rotation.
Clicking a joint marker still selects that joint and lets its child bones
move together. Each bone keeps its length. The **Local** gizmo follows the
bone, with Y along its length. **World** uses the scene axes. The numeric
sliders show the selected joint or bone's local offsets in either gizmo mode.

The existing skin weights, subdivision levels, editable strokes, rigid
attachments, and pose Undo use the same pose worker. Bone offsets are stored
in the pose and the pose library, indexed by the child joint. They are applied
between the posed parent frame and the child's bind transform. Existing
projects and saved poses load with zero bone offsets.

A rig payload with a nonzero bone offset uses version 2 and stores three
additional little-endian floats per joint immediately after the joint angles.
RPOS version 2 stores a bone offset for each joint after each entry's array
of joint angles. Versions without bone offsets can still use version 1.
Opening a project with version 2 rig data in an earlier app preserves its
saved mesh geometry. Editing that rig requires a build that supports the new
payload.

## Acceptance

- Drag a wrist or ankle across the viewport, then Undo and Redo the result with a prop linked to the dragged joint.
- Pull inward from a straight chain and outward past full extension. Check link lengths and a stable bend.
- Click a marker without moving, then cancel a second drag with Escape. Both actions leave the applied pose and Undo history in place.
- Apply a saved pose again after pulling a joint and confirm that the rotation rings still work.
- Rotate one clavicle, hip branch, or finger base from its shared pivot. Verify the other branches, parent, and prop on an unselected branch stay in place.
- With the armature turned off the scene axes, switch between Local and World. Verify both ring sets rotate around the same pivot using their displayed axes.
- Undo a bone rotation, save a pose containing it, reopen the project, then recall the saved pose. Compare joint positions and the bound skin.
