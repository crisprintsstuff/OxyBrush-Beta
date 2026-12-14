# RFC 0086 · Live Boolean preview

**Status** · Two-piece preview in desktop Beta development

[Beta request](https://github.com/crisprintsstuff/OxyBrush-Beta/issues/268) · [Stable tracking](https://github.com/crisprintsstuff/OxyBrush/issues/727)

## Workflow

Select a closed mesh and open **Mesh > Live Boolean…**. Pick a second
mesh as the tool. **Subtract** cuts the tool out of the base, **Union**
combines them, and **Intersect** keeps the overlap. **Result** draws the
preview. Select either source in Pieces to move it with the gizmo, or
switch to **Operands** to sculpt the original surface. The preview
updates after changes to either mesh or to the operation and resolution.

**Bake result** creates a new mesh and hides the originals. Undo removes
the result and shows both operands again. Closing the preview leaves the
source geometry and visibility alone. Each source can have up to 500,000
triangles at its displayed level.

## Evaluation and lifetime

Use the existing mesh Boolean engine on a background worker, with one
preview evaluation in flight. Capture each operand's identity and mesh
versions with the operation and resolution, and discard completions that
no longer match the selected pieces, operation, or resolution. While the
same operands move, show the last completed surface and schedule the latest
inputs. Bake requires a result that matches the current geometry. The resulting mesh uses the base material and the existing
Boolean attribute transfer.

The draft lives in the current project tab. Baking stores ordinary
geometry, and reopening a project starts with the Boolean panel closed.

## Follow-up

Support saved stacks of more than two operands. Reuse distance fields
for unchanged operands and measure the cost of moving and sculpting
larger operands before raising the preview limit.
