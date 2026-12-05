# RFC 0072 · Drag bound joints in the viewport

**Status** · Testing in Beta.

OxyPose artists can click a joint to select it and rotate it with the rings. Pulling a visible joint marker should also let them place a wrist, ankle, or similar endpoint by eye.

## Interaction

Select the armature and drag a non-root joint marker across the viewport. The marker follows a plane through its starting position, parallel to the screen. A click still selects the joint. The skeleton previews the pull and OxyPose applies the skin and rigid attachments on release. Escape cancels the preview. One Undo step restores the previous pose. Use the piece gizmo to move the whole armature and the rotation rings to set a precise joint angle.

## Boundaries

Solve the pull with rotations at one or two parent joints. The second pivot stops at a fork in the skeleton so pulling an elbow, for example, leaves the opposite arm alone. The solve keeps the link lengths in armature space and starts from the current bend of the limb. A target outside the reach of the chain or the existing angle limits is approached as closely as the solve permits. Other parts follow the normal joint hierarchy.

The result is an ordinary OxyPose rotation state. The same worker handles subdivision levels, editable sculpt layers and rigid attachments. Pose Library, Undo and project saves use the existing rotation format. Use the OxySpheres guide to change the rig's rest layout.

## Acceptance

- Drag a wrist or ankle across the viewport, then Undo and Redo the result with a prop linked to the dragged joint.
- Pull inward from a straight chain and outward past full extension. Check link lengths and a stable bend.
- Click a marker without moving, then cancel a second drag with Escape. Both actions leave the applied pose and Undo history in place.
- Apply a saved pose again after pulling a joint and confirm that the rotation rings still work.
