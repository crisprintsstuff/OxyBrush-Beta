# RFC 0071 · Pose authoring tools for Beta

**Status** · Implemented in Beta.

**Scope** · Joint names, a project pose library, rigid joint attachments, and skin weight painting.

## 1. Concept

[Pose rigs](0069-sculpt-pose-rigs.md) let artists bind an OxySpheres layout to a sculpt and rotate its joints. Artists want to identify the joints, revisit poses, attach solid props, and correct how the skin moves. Keep those actions in **OxyPose (Beta)** and the existing Pieces and viewport workflows.

## 2. First milestone · Name joints

Select a joint in the viewport or the OxyPose joint picker and edit its name. Display the name in both places and use it in the weight and attachment pickers. Existing projects can start with their saved names or the generated **Root** and **Joint 1** labels. Saving and reopening retains edits. Rename is one Undo step.

The armature is the source of joint labels for its attached skins. A reference to a joint uses its armature and a stable joint identifier. Joint order can serve as the identifier while a bound skeleton keeps the same layout. Renaming keeps the identity, current pose, and skin weights. Rebind recalculates weights and keeps the joint identity and current pose. If the artist replaces the skeleton, stored references report an unresolved joint and allow selecting a new one.

## 3. Save and reuse poses

Apply the current pose, open **Pose library**, and choose **Save pose…** to name it. The library stores the applied local joint angles with the scene armature or the standalone rigged mesh that owns the pose. Find an entry by name and choose **Apply saved pose** to run the existing pose operation. One Undo step covers the rig, its skins, and rigid attachments. Rename, **Update from current**, and **Remove** each have their own Undo step and leave the figure in place.

The optional `RPOS` project section stores a fingerprint of the armature's ordered bind frames and parent indices. A standalone rigged mesh uses the optional `RPSG` section with the same payload. Older apps keep reading the applied pose and can skip `RPSG`. Renaming a joint keeps the poses available. Older projects open with the applied pose and an empty library. The first version uses a searchable list of up to 64 poses per library. Thumbnails are planned as a later enhancement.

## 4. Attach a piece to a joint

Select a rigid mesh in Pieces and choose **Joint attachment…**. Pick an armature and joint, then choose **Attach to joint**. The prop retains its current placement and follows later poses as a rigid body. Move it with the piece gizmo to adjust the offset, or choose **Detach from joint** to keep its visible placement without following the next pose.

Pieces shows the named joint on the prop row beneath the armature. A pose Undo restores both the skin and the props. An attachment that would create a cycle is rejected. If the saved joint is missing on load, the prop stays in place and can be attached again.

The optional `JPAR` section stores the joint index on the armature named by `PARN`. The prop vertices and the saved pose define the offset in world space. A pose change converts the prop geometry between the old and new joint frames, including its subdivision levels.

## 5. Paint skin weights

Select a skinned piece in Pieces and choose **Paint weights** in OxyPose. Pick a joint and use **Add**, **Subtract**, or **Smooth** with the brush size and **Weight strength**. The overlay shows the draft weights as you paint. Dragging respects the sculpt mask and hidden faces. For a coated piece, **Hide fur** starts enabled while painting so the overlay is visible. Toggle it in the weight controls to see the coat during the session. Finishing the session restores the coat. Each completed stroke updates both the weights and the posed surface while preserving the underlying sculpt. Undo reverses the entire stroke.

In **Shape**, choose **Brush** for dabs or **Lasso**, **Rectangle**,
**Circle**, or **Ellipse** to edit a region. Drag the outline and release
to apply the chosen mode and strength once. The outline can start on empty
space. **Front faces only** limits the gesture to vertices facing the view.
Clear it to select through to the far side. Hidden and fully masked vertices
remain protected. Escape cancels before release.

In **Subtract**, use **Transfer to** to send the removed weight to a specific
joint. To remove two unwanted influences from the same area, transfer both
to the joint that should move that area. **Automatic** distributes the removed
weight among existing influences or uses a neighboring joint when the selected
joint is the only influence.

Paint on the base subdivision level. The overlay on finer levels shows how the base weights interpolate. The existing rig sections save painted weights with the project. If the base topology changes, **Rebind mesh** restores a valid weight table before painting can resume.

### Copy weights and bind an empty skin

**Copy weights** captures the selected skin's base weight table. Select a
target skin that has the same ordered base triangulation and compatible
bind skeleton, then choose **Paste weights**. The displayed subdivision
levels may differ. The target keeps its current geometry and pose.

For an unbound piece, choose an existing armature under **Joint attachment**
and click **Bind with empty weights**. This creates a skin with no assigned
joint influences, so it is ready to paint or receive pasted weights.
**Clear weights** does the same for a bound mesh. The first painted joint
owns the previously unweighted vertex. Binding, clearing, and pasting are
each undoable and use the existing rig format.

## 6. Use the sculpt mask when posing

Mask the area to hold on the bound skin, then enable **Use mask** in OxyPose.
Every bound skin uses its own mask captured at pose commit. Fully masked
vertices stay in place and partial masks blend the move. In a subdivision
stack coarse levels inherit mask values on shared vertices and finer levels
interpolate them. The mask also blends how the pose transports editable
sculpt layers. Rigid attachments follow their joints.

The checkbox starts off and applies to the next pose edit. Each applied pose
becomes the starting shape for later edits. Undo restores the previous
geometry and pose together.

## 7. Acceptance

- Name the shoulder, wrist, and fingers. Check that the names appear in the viewport and OxyPose and survive Undo, Redo, save, and reopen.
- Save two poses with the same rig, rename a joint, and apply each pose. Check the fine sculpt detail and the attached props in both.
- Attach a gauntlet to a wrist. Rotate the spine and wrist, then reopen and test detach and Undo. The gauntlet should keep its shape and local offset.
- Paint down stray pelvis influence on the hand of a posed sculpt. Check the overlay, a spine bend, normalized weights, both subdivision levels, and a project round trip.
- Mask the torso and pose an arm. Test a soft mask edge, switch subdivision levels, and Undo and Redo. Reopen the saved project and check the protected shape.
- Use Lasso with **Subtract** and Rectangle with **Add** on the base level. Test Escape, **Front faces only**, and Undo.
