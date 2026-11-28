# RFC 0062 — Rearrangeable desktop workspaces

- **Status** · Experimental in OxyBrush Beta
- **Scope** · Desktop workflow tabs and movable panel groups.

## Workflow

Choose **Workspaces** in Preferences > Appearance > Layout & Scale. Sculpt, Retopology, Paint,
Materials, and Presentation share the current project and undo history.
Each starts with its relevant panels open. When multiple projects are open,
the project tabs appear above the workspace row.

Use **Brushes…** for the full brush picker and select favorites beside it.
The brush shelf also provides the current brush, alpha, material, and a
dedicated selection shape picker. **Find command** opens the same palette
as Ctrl+K.

Draw quads in the Retopology workspace. The Retopology panel includes
Relax, pins, and Subdivide and Project. Done and Escape finish the tool.

## Arrange your workspace

Drag a panel's heading. Drop it on a highlighted edge or between panels in
an existing dock. The left and right docks stack panels vertically. The top
and bottom docks place panels beside each other. Escape or releasing over
the middle of the canvas cancels the drag.

Move the brush shelf, stroke controls, viewport tools, Pieces, and each
settings panel independently. Right-click a heading for **Move to**,
**Move earlier**, and **Move later**. Click a heading to collapse or expand
its panel. Resize a dock by dragging the boundary with the viewport.

Each workspace stores dock positions, panel order, and expanded sections in
application preferences. **Layout > Reset this workspace** restores its
defaults. **Layout > Show brush shelf** reopens the shelf in its assigned dock.
Beta saves to `settings-beta.txt` and uses existing OxyBrush preferences on
its first launch, so switching editions preserves each edition's preferences.

## Acceptance

- Drag the brush shelf to an empty bottom dock and keep choosing brushes.
- Reorder a panel in its current dock or move it to another edge.
- Switching workspaces and restarting restore the corresponding arrangement.
- Existing sliders and commands keep their behavior, including Retopology,
  Masking, Face Groups, Visibility, and the Materials glass preview.
- Project tabs can still be selected, reordered, and closed independently.
