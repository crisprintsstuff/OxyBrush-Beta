# RFC 0063 — Add-on workspaces

## Workflow

An in-app WebAssembly add-on can declare a workspace label in its manifest.
Install the package using **Plugins > Install add-on…** to add a top-level tab
to the Desktop workspace layout. Its controls use the existing add-on panel,
with the same viewport, pieces, project tabs, and undo history as the built-in
workspaces. Use **Settings > Plugins** to remove the add-on and its tab. Any meshes it
created remain part of the project.

An add-on workspace starts with its tool panel, Pieces, and Viewport tools.
Panel moves and visibility are remembered by installed folder ID. The active
add-on is session-only. The saved built-in workspace is shown at launch or when
the active add-on is removed. Selecting a tab never runs a command.

## First integration

The separately packaged **Character** workspace starts with the CC0 base body
used by OxyCharacter. It creates a body at the chosen height in the current
project. Switch to **Sculpt** to edit it as an ordinary mesh. The standalone
OxyCharacter app remains available for its full morph, rig, and wardrobe tools.
