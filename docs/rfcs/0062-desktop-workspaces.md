# RFC 0062 — Rearrangeable desktop workspaces

- **Status** · Experimental in OxyBrush Beta
- **Scope** · Desktop workflow tabs and movable panel groups.

## Workflow

Choose **Workspaces** in Preferences > Appearance > Layout & Scale. Sculpt, Retopology, Paint,
Materials, and Presentation share the current project and undo history.
Each starts with its relevant panels open. Undo, Redo, and the X, Y, and Z
mirror controls sit at the left of the header. Project tabs follow those
controls on the same row as the right-aligned workflows, including when only
one project is open. Long filenames
fit within each tab and show in full on hover. The **Projects** list scrolls
when it has many entries and shows each file's full path on hover. The strip
brings the active tab into view after a switch or when the row narrows.

The workflow strip pairs a tool icon with each workspace name. The current
workspace has an accent marker and a raised surface. On narrow windows,
the current workspace opens a menu of all the workflows, including installed
add-ons. The Graphite theme
uses a blue-charcoal palette in Workspaces and keeps your accent, tint and
brightness settings. **Find command** opens an anchored command palette
from the right side of the menu bar. A narrow window can show a magnifier
in its place, and systems with a native menu bar put it on the workflow row.
The key hint follows the assigned shortcut. Command results display the first
menu path in menu order, using the same labels as native and docked menus.
Search by menu or submenu name, by the command label, or by a copied path.
Paths appear below the result so the assigned shortcut stays on the right.
Subdivision levels, **Scene**, **Brushes**, and **Layout** sit to the right
of the active tools when Stroke Controls is in the top dock and has room.
Sculpt accounts for the displayed picker labels and favorites when deciding
whether the controls fit. A narrower window or a different dock
configuration puts scene controls on their own row below navigation. The
brush sliders keep their full track width.
**Scene** keeps scene status, help, and linked-project actions.

The Sculpt and Paint strips keep the current brush picker, alpha, material,
favorites, selection shape, and the most-used sliders together. The brush
picker opens toward the edge with more room, and scrolls only when its
grid exceeds the available height. The keyboard brush finder also grows
to fill the available height. **Brushes**
shows or hides the full shelf in its saved dock. The shelf starts hidden in
new workspace layouts.

Choose **Draw quads** in Retopology to start. Contour, New strip, Mirror, and
Done are available in the strip. The Retopology panel includes Relax, pins,
and Subdivide and Project. The same workspace offers **Poly Edit** for
editing an existing mesh and **Done modeling** to return to the drawing
tools. In Paint, **Color Filter…** is available beside vertex paint controls.
Materials shortcuts open the matching inspector tab. Presentation provides
shortcuts to References and screenshot export.

## Tool locations

**Pieces > Split** holds all four split operations, and **Pieces > Join and
merge** holds the commands that combine pieces. **Mesh** holds Poly Edit
and Retopology beside remeshing. The **Subdivision** group holds level
management and subdivision settings, and **Repair** holds diagnostics,
Delete hidden, and Close holes. The commonly used level buttons stay visible
in the header. Tools keeps Deform, Cloth Filter, Cloth Brush, and OxyPose
within immediate reach. **Tools > Surface detail** holds Surface Noise and
Scale cover, and **Tools > Sculpt versions** holds OxyMorph and Sculpt
patches. The same command groups appear in native and docked menus.

## Inspector tabs

The default side inspector groups **Pieces**, **Layers**, and **Instances**
in one row. **Brush**, **Stroke**, **Alpha**, and **Symmetry** share another.
Click a tab to see its controls. The arrow collapses the row, and each
workspace remembers the selected tab. **Masking**, **Face Groups**, and
**Visibility** have separate headings.

Adjacent members of a group share tabs in a side dock. Drag a tab to reorder
it in the row, or drop it elsewhere to move it like any panel. It gets a
regular heading on its own or in a top or bottom dock. Older Beta layouts
with the original right dock order upgrade to the new groups. Customized
dock arrangements keep their order.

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

Drag the label for **Size**, **Strength**, or **Focal shift** out of
Stroke controls and drop it in any dock. Each slider can then be moved or
reordered on its own. Right-click a label for **Move to** or **Return to
Stroke controls**. The slider track and value field continue to adjust the
brush. Strength follows the Smooth brush while holding its modifier.

Each workspace stores dock positions, panel order, and expanded sections in
application preferences. **Layout > Open panel** reveals a panel where it
is docked and selects its inspector tab. **Layout > Reset this workspace**
restores the defaults. Layout, Brushes, and Scene stay beside the workflow controls at narrow widths.
Use **Layout > Save workspace layout…** to save the current built-in
workspace's panel order, dock positions, and open sections and tabs to
an `.oxlayout` file. Keep separate files for different arrangements.
**Layout > Load workspace layout…** replaces the arrangement in the
current built-in workspace, including when it differs from the workspace
that saved it. Workspace profiles contain panel arrangements, custom menus,
and toolbar pins. Layouts with separately docked brush controls use version
4 and store their placements in dock order. Earlier layout files open with
the three sliders grouped in Stroke controls.
This covers layout file sharing from
[issue #219](https://github.com/crisprintsstuff/OxyBrush-Beta/issues/219).

### Named workspace profiles

Choose **Layout > Workspace profiles > Save as new profile…** to copy
the current arrangement under a name. Select a profile from the same menu
to switch layouts within the active workspace. Choose **Workspace layout**
to return to its original arrangement. Edits are saved to the selected
layout, and the app remembers the active profile in each workspace at restart.
Rename or delete the selected profile from the menu. Deleting it returns
to **Workspace layout**.

Each profile holds docked sliders, panel order, open tabs, custom menus
and their shortcuts, and toolbar pins. **Save workspace layout…** exports
the selected arrangement. Create or select a destination profile before
using **Load workspace layout…**. The file carries the arrangement and
command bindings. Profile names and the list of saved profiles live in
app preferences.

Beta saves to `settings-beta.txt` and uses existing OxyBrush preferences on
its first launch, so switching editions preserves each edition's preferences.

## Custom menus

Open **Custom > Edit custom menus…** to create and name menus for the
current built-in workspace. Open **Menu contents** to add a command or
submenu. Search by command name or menu path. Drag the grip to reorder
entries within their menu, or use the move buttons. The **Custom** menu
is in the desktop menu bar, including the macOS system menu bar.

Drag the grip beside a command or submenu onto another menu’s name to
move it inside. The destination highlights when it can accept the drop.
A moved submenu keeps its contents and shortcut. Drag over the other
controls in the same list to reorder rows.

Under **Menu contents**, choose **Set shortcut…** and press a key
combination to open that menu or submenu at the pointer. Press Escape
to cancel recording or close the menu. The shortcut belongs to the
menu in the current workspace and is saved with its layout. Built-in
command and brush shortcuts take precedence if the keymap later changes.

A custom entry calls the existing command with the same enabled and
checked state. When a command is unavailable, its entry stays in the
layout so it can appear again when the command returns. Custom commands
are additional entry points for the built-in menus.

Menus persist in preferences and in version 2 layout files. Importing
a version 1 profile changes the panels and retains the current custom
menus. Version 2 replaces both and leaves the toolbar intact.

In the Workspaces layout, open **Custom > Edit custom menus… > Toolbar**.
Search for a command, then click it to pin it or drag it onto the toolbar.
Drag a pinned button to reorder it. The editor also offers move and remove
buttons. The toolbar scrolls horizontally when space runs out, and buttons
follow the enabled and checked states of the original commands.

To move a command out of a custom menu, drag its grip onto the toolbar at
the position you want, or onto the editor’s **Toolbar** heading to append it.
To move a pinned command into a menu, drag the toolbar button or its grip in
the editor onto the destination menu’s name. The destination highlights when
it can accept the move. A full list or an existing copy in the destination
keeps the source in place.

Version 3 layout files also carry the custom toolbar. **Reset this
workspace** restores its default panels and clears its menus and toolbar.

## Acceptance

- Open the brush picker at the top and bottom of the window. The last row
  is clickable without scrolling when it fits.
- Toggle the full brush shelf, drag it to an empty bottom dock, and keep choosing brushes.
- Check that project and workflow tabs share a row at desktop width.
  Check mirror axes and levels beside the tools and in a narrow window.
- Start and finish Retopology from its workflow strip.
- Reorder a panel or tab in its current dock or move it to another edge.
- Switch an inspector tab, change workspaces, and return to the same inspector tab.
- Switching workspaces and restarting restore the corresponding arrangement.
- Save the Sculpt layout, switch to Paint, and load the saved layout.
  Restart and confirm that Paint restored the imported arrangement.
- Drag a menu command to the toolbar, then drag the pin onto another menu’s
  name. Check both locations after saving and loading the layout.
- Save two named profiles in Sculpt with different slider docks, nested
  menu shortcuts, and toolbar pins. Switch between them, restart, and export
  one into a new profile. Check the restored controls and run a shortcut.
- Cancel the file chooser or load an invalid layout file. Confirm the
  current layout stays in place.
- Existing sliders and commands keep their behavior, including Retopology,
  Masking, Face Groups, Visibility, and the Materials glass preview.
- Project tabs can be selected, reordered, and closed independently.
- Choose a project from the overflow list and see its tab scroll into view.
- Open Find command and run a command with the keyboard.
