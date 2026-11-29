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

## Workspace pages

An add-on can split its docked tools into pages using the starting parameter
ID for each page. Commands stay above the tabs, and **Reset page** restores
only the selected page's controls. Page selection is kept for the session.
Floating panels and workspaces without pages continue to show the full list.

## Character workspace

The separately packaged **Character** workspace runs OxyCharacter's pinned Rust
morph, rig, and wardrobe engines in the existing WebAssembly sandbox. The package
prepares a CC0 starter catalog and the default rig at build time. Eight morph
sliders shape the body and refit the rig. Five pose presets and local offsets for
one selected bone drive the pose. Four built-in wardrobe items use OxyCharacter's
fit bindings and skin weights on the morphed, posed body.

Choose **Body**, **Pose**, or **Wardrobe** in the Character dock. **Create
character** adds a sculptable body plus the selected wardrobe meshes
in one undo step. The result is ordinary geometry, so it can be sculpted, saved,
or exported with the existing OxyBrush project tools. The generated pose and fit
are baked into the inserted mesh positions. Input values remain add-on settings.

### Persistent character editing

For live character editing, store a versioned character recipe alongside the
project. It needs the topology fingerprint, stable body and wardrobe piece IDs,
the pinned asset revision, the full morph values, bone rotations, and garment
fit settings. Apply one recipe edit to its owned pieces as a scene transaction.
Use original vertex order to maintain morph correspondence and stop applying a
recipe to a body whose topology has changed. Save and undo those edits with the
project, and carry the rig and skin weights through a separate rigged export
path. Imported clothing, garment visibility masking, expression controls, and
skinned export build on that persistent model.
