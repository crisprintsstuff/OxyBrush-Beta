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

**Start character** builds and frames a draft using the current controls, with
the default adult body on first use. **Body**, **Pose**, and **Wardrobe** update
the same viewport draft. The worker coalesces slider edits and the viewport
keeps showing the latest completed shape during each update. **Apply** is
available when the draft matches the current settings. It adds the body and
wardrobe as sculptable meshes in one Undo step. **Cancel** discards the draft.
The scene and Pieces list contain only applied meshes.

A command declaring `"preview": "new_pieces"` can provide that workflow.
The host draws only the pieces returned by `add_piece`, including in an empty
project. Drafts belong to the project and history revision where they started.
The host keeps the manifest's regular command label for direct creation in
older beta builds. The generated pose and fit are baked into the applied
mesh positions. Input values remain add-on settings.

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
