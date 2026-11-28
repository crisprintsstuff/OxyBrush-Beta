# RFC 0063 — Add-on workspaces

## Workflow

An in-app WebAssembly add-on can declare a workspace label in its manifest.
**Plugins > Install add-on…** adds a tab and opens it when the Workspaces layout
is active. From any layout, choose **Open workspace** in the add-on's Plugins
submenu or in **Settings > Plugins** to switch directly to its tools.

The tab shares the viewport, pieces, project tabs, and undo history with the
built-in workspaces. Removing the add-on from **Settings > Plugins** removes
its tab. Any meshes it created remain part of the project.

An add-on workspace starts with its tool panel, Pieces, and Viewport tools.
Panel moves and visibility are remembered by installed folder ID. The active
add-on is session-only. The saved built-in workspace is shown at launch or when
the active add-on is removed. Selecting a tab never runs a command.

## First integration

The separately packaged **Character** workspace starts with the CC0 base body
used by OxyCharacter. It creates a body at the chosen height in the current
project. Switch to **Sculpt** to edit it as an ordinary mesh. The standalone
OxyCharacter app remains available for its full morph, rig, and wardrobe tools.
