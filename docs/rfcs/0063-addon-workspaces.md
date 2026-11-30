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
The editor supplies equivalent metadata when loading earlier packaged
OxyCharacter installations through 0.5.0.

## Character starter and standalone handoff

The official OxyCharacter 0.5.1 package opens **Character** as a body
starter in current Beta. **Start character** shows one editable draft.
The body controls adjust shape, muscle, weight and proportions. **Apply**
makes one sculptable piece. **Cancel** removes the draft and switching an
unapplied draft still offers Apply, Discard, or Stay.

Choose **Continue in OxyCharacter…** from the ready draft. OxyBrush saves
a native `.oxyc` document with the draft’s body morph values and offers it
to the standalone editor. The template comes from OxyCharacter's native
project writer and the same pinned base catalog used by the add-on.
The handoff uses OxyCharacter’s native scale, floor placement, and rest
pose. The draft remains in the current OxyBrush project.

OxyCharacter owns further morphing, posing, expression, wardrobe, and
character export. Its existing linked `.oxb` round trip carries edits from
sculpting sessions started there. The draft handoff transfers slider
values before Apply. Transferring a sculpt already applied in OxyBrush
is a separate extension to the linked round trip.

Launch is user-initiated and local through `--open <file.oxyc>`. The
host checks `OXYCHARACTER_BIN`, the default Windows or macOS install
location, and PATH. The saved project can also be opened manually. OxyStudio
can use the same native project handoff when the launcher is available.

### Existing rigs and workshop compatibility

The original workspace package and saved projects can contain posed body
meshes, clothing, and hair. The format and host rig tools remain available
to compatible projects and add-ons. The official starter workspace
shows the body controls and uses neutral defaults for its generation.

A command declaring `"preview": "new_pieces"` can provide the draft
workflow. The host draws only the pieces returned by `add_piece`,
including in an empty project. Drafts belong to the project and history
revision where they started.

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
