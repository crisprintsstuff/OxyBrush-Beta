# RFC 0086 · Live Boolean preview

**Status** · Saved, ordered stacks in desktop Beta development

[Beta request](https://github.com/crisprintsstuff/OxyBrush-Beta/issues/268) · [Stable tracking](https://github.com/crisprintsstuff/OxyBrush/issues/727)

## Workflow

Select a closed mesh and open **Mesh > Live Boolean…**. Choose a base and
one or more tools. **Subtract** cuts the tool out of the current result,
**Union** combines them, and **Intersect** keeps the overlap.
**Add operation** appends a row. Use the arrows to move rows up or down.
The stack runs from top to bottom.

**Result** draws the preview. Select any operand in Pieces to transform
it with the gizmo, or switch to **Operands** to sculpt the original
surfaces. The preview updates as you edit the operands, order, operation,
or resolution.

**Bake result** makes a new mesh and hides the originals. Undo removes
the baked result and restores the setup and source visibility. Closing
the window keeps the setup. **Clear setup** removes it in one scene Undo
step. A deleted operand leaves a row you can replace or remove.

## Evaluation

Capture the order, operations, resolution, and each operand's mesh
versions. Run one background evaluation at a time. Keep displaying the
last surface while the same setup's operands move. Bake requires the
result to match current geometry and operation order.

Use a common voxel spacing for all operands in a stack. Apply operations
to the combined field and extract the final surface once. This lets a
later Union add geometry after an empty intermediate result. A single
operation uses the existing two-piece Boolean engine. The result uses
the base material and transfers attributes from its source meshes.

Each setup supports up to eight operations. Each operand can have up to
500,000 triangles at its displayed level.

## Project format

Store one setup per project in the optional `LBOL` section. Save the
base, resolution, and ordered tool references and operations. Map
on-disk piece indices to new scene IDs when opening the file. Retain
missing references as empty selectors. Save the original meshes and
rebuild the live preview after reopening. Older readers can skip
`LBOL` and open the source meshes.

## Follow-up

Reuse the distance fields of unchanged operands across preview updates.
Measure the cost of moving and sculpting larger operands before raising
the preview limit.
