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

## Host tools and draft settings

Add-on authors can request **Applied rig** with
`"workspace_panels": ["rig_pose"]` alongside the workspace label in
`plugin.json`. The editor owns the panel and its Undo operations. The
panel shows for a compatible selection while the workspace is open and
its draft is closed. The declaration grants no new WebAssembly access.
The manifest rejects repeated or unknown panels.

A value parameter marked `"draft_only": true` starts at its manifest
default when the add-on loads. **Apply** on a new-pieces draft resets the
marked controls after committing the displayed result. **Cancel** keeps
the values available for another attempt in the current session. Parameters
without the flag retain the usual remembered settings. The flag requires
a new-pieces preview command.

These fields are optional, and the WebAssembly API version stays at 7.
OxyCharacter 0.5.1 declares its rig panel and pose controls in the manifest.
The editor supplies the equivalent metadata when loading released
OxyCharacter 0.3.2, 0.4.0, and 0.5.0 installations.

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
Switching workspaces or project tabs with a draft open asks whether to apply
it to the current project, discard it, or stay. Apply becomes available once
the worker has finished the latest draft.
The scene and Pieces list contain only applied meshes.

A command declaring `"preview": "new_pieces"` can provide that workflow.
The host draws only the pieces returned by `add_piece`, including in an empty
project. Drafts belong to the project and history revision where they started.
The host keeps the manifest's regular command label for direct creation in
hosts that offer classic panels. The applied body keeps its rig alongside
the posed mesh. Draft inputs remain add-on settings.

### Persistent body posing

OxyCharacter 0.4.0 attaches the fitted bind skeleton, creation pose, and full
skin weights to the new body with plugin API 6. The mesh builder maps those
weights to its vertex order. The optional `RIGG` project section stores the
rig, current local offsets, and the source mesh signature. Loading remaps the
weights again to match the mesh. Older readers can skip this section and open
the sculpt as a regular mesh.

Select the body and open **Applied rig** in the Character workspace.
Adjust the local rotation offsets for one or more bones and click **Apply
pose**. Each vertex moves from its previous blended skin frame into the new
one, carrying sculpt edits with it. The operation runs in the background.
Undo and Redo restore the exact surface and corresponding pose. Whole-piece
gizmo transforms also move the skeleton. Changed topology or additional
subdivision levels suspend posing. Bake editable strokes before re-posing so
the current sculpt is carried as geometry.

### Persistent outfit posing

OxyCharacter 0.5.0 attaches each fitted wardrobe piece to its new body
through plugin API 7. Clothing and hair reuse the body's bind skeleton and
keep the original per-vertex weights used by the draft. The outfit appears
as children of the body in Pieces. The optional `RIGF` section marks an
outfit piece as following its parent pose. The existing `PARN` section
records which body it follows.

Posing the body moves its attached outfit in one Undo step, even while an
outfit piece is hidden. Sculpted offsets follow the skin frames. Detach a
piece using **Unparent** to leave it in its current pose. Every attached
piece must retain compatible rig data and its original topology. A changed
or invalid attachment blocks the entire pose until the edit is undone or
the piece is detached.

A future character recipe can retain morph inputs, pinned asset revision,
body and wardrobe identities, and fit settings. That would let morphing and
garment adjustments update their pieces together after Apply. Imported
clothing, facial expressions, and skinned export build on that recipe.
