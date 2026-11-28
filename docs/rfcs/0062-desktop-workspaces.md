# RFC 0062 — Rearrangeable desktop workspaces

- **Status** · Experimental in OxyBrush Beta
- **Scope** · Desktop workflow tabs and movable panel groups.

## Workflow

Choose **Workspaces** in Preferences > Appearance > Layout & Scale. Sculpt, Retopology, Paint,
Materials, and Presentation share the current project and undo history.
Each starts with its relevant panels open. When multiple projects are open,
the project tabs appear above the workspace row.

The workflow row underlines the active tab. The Graphite theme uses a
blue-charcoal palette in Workspaces and keeps your accent, tint and
brightness settings. **Find command** opens the same palette as Ctrl+K.
Use **Scene** for mirror axes, subdivision levels, and linked-project actions.

The Sculpt and Paint strips keep the current brush picker, alpha, material,
favorites, selection shape, and the most-used sliders together. **Brushes**
shows or hides the full shelf in its saved dock. The shelf starts hidden in
new workspace layouts.

Choose **Draw quads** in Retopology to start. Contour, New strip, Mirror, and
Done are available in the strip. The Retopology panel includes Relax, pins,
and Subdivide and Project. Materials shortcuts open the matching inspector
tab. Presentation provides shortcuts to References and screenshot export.

## Arrange your workspace

Drag a panel's heading. Drop it on a highlighted edge or between panels in
an existing dock. The left and right docks stack panels vertically. The top
and bottom docks place panels beside each other. Escape or releasing over
the middle of the canvas cancels the drag.

Move the brush shelf, stroke controls, viewport tools, Pieces, and each
settings panel independently. Right-click a heading for **Move to**,
**Move earlier**, and **Move later**. Click a heading to collapse or expand
its panel. The horizontal control strip and narrow viewport rail use a
dotted grip as their heading. When Viewport tools is the first visible panel
on a side, its icons form a narrow rail next to the canvas. Move it into a
stack or a horizontal dock to use the regular panel. Resize a dock by dragging
the boundary with the viewport.

Each workspace stores dock positions, panel order, and expanded sections in
application preferences. **Layout > Reset this workspace** restores its
defaults. **Layout** can also reopen Stroke controls and Viewport tools.
Beta saves to `settings-beta.txt` and uses existing OxyBrush preferences on
its first launch, so switching editions preserves each edition's preferences.

## Acceptance

- Toggle the full brush shelf, drag it to an empty bottom dock, and keep choosing brushes.
- Start and finish Retopology from its workflow strip.
- Reorder a panel in its current dock or move it to another edge.
- Switching workspaces and restarting restore the corresponding arrangement.
- Existing sliders and commands keep their behavior, including Retopology,
  Masking, Face Groups, Visibility, and the Materials glass preview.
- Project tabs can still be selected, reordered, and closed independently.
