# RFC 0071 · Pose authoring tools for Beta

**Status** · Proposed

**Scope** · Joint names, a project pose library, rigid joint attachments, and skin weight painting.

## 1. Concept

[Pose rigs](0069-sculpt-pose-rigs.md) let artists bind an OxySpheres layout to a sculpt and rotate its joints. Artists want to identify the joints, revisit poses, attach solid props, and correct how the skin moves. Keep those actions in **OxyPose (Beta)** and the existing Pieces and viewport workflows.

## 2. First milestone · Name joints

Select a joint in the viewport or the OxyPose joint picker and edit its name. Display the name in both places and use it in the weight and attachment pickers. Existing projects can start with their saved names or the generated **Root** and **Joint 1** labels. Saving and reopening retains edits. Rename is one Undo step.

The armature is the source of joint labels for its attached skins. A reference to a joint uses its armature and a stable joint identifier. Joint order can serve as the identifier while a bound skeleton keeps the same layout. Renaming keeps the identity, current pose, and skin weights. Rebind recalculates weights and keeps the joint identity and current pose. If the artist replaces the skeleton, stored references report an unresolved joint and allow selecting a new one.

## 3. Save and reuse poses

Choose **Save pose**, enter a name, and pick the result from a list on the armature. Save the local joint rotations with the project. Choose **Apply pose** to run the existing pose operation and record one Undo step. Let the artist rename, update, and remove a preset without moving the figure.

Start with a searchable name list. An optional thumbnail can show the sculpt at the saved pose and framing. The list works while thumbnails are generating or when a thumbnail is unavailable. Apply only to the compatible armature and joint layout. Existing projects open with their saved current pose and an empty list.

## 4. Attach a piece to a joint

Select a rigid mesh in Pieces, choose an armature and joint, and attach it while keeping its current placement. Store the piece's transform relative to the joint in that pose. As the joint moves, the piece follows as a rigid body. An artist can adjust that offset or detach the piece and keep its visible placement.

Use the named joint in the Pieces row, with the armature available in the scene hierarchy. Include prop movement in the same Undo step as the pose. Detect an attachment that would create a cycle, and preserve a piece's placement when its joint is missing after an edit or load.

## 5. Paint skin weights

Select a skinned piece and a joint, show its weight overlay, and paint with **Add**, **Subtract**, or **Smooth**. Scale other weights to keep each vertex normalized within the format's supported influence count. Respect hidden faces and the sculpt mask. Each stroke has its own Undo step. The artist can compare the result by posing and return to a saved pose to keep refining.

For a subdivision rig, preview weights on the displayed level and store the editable weights on its base. Start with painting on the base mesh so the brush has a direct mapping. The artist can switch back to a finer level to inspect how the weights carry through. After a topology rebuild, ask for an explicit rebind before editing weights on the new topology.

## 6. Acceptance

- Name the shoulder, wrist, and fingers. Check that the names appear in the viewport and OxyPose and survive Undo, Redo, save, and reopen.
- Save two poses with the same rig, rename a joint, and apply each pose. Check the fine sculpt detail and the attached props in both.
- Attach a gauntlet to a wrist. Rotate the spine and wrist, then reopen and test detach and Undo. The gauntlet should keep its shape and local offset.
- Paint down stray pelvis influence on the hand of a posed sculpt. Check the overlay, a spine bend, normalized weights, both subdivision levels, and a project round trip.
