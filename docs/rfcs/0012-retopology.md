# RFC 0012: Retopology tool (draw quads on a sculpt)

- **Status:** Complete
- **Requested by:** a tester, who described Autodesk Maya's Quad Draw tool
  and asked for a tool that works like it. Only that description and the
  generally known, publicly documented controls of such tools were used
  (see [CLEAN_ROOM.md](../CLEAN_ROOM.md)). No code, UI layout, icons or
  assets of Maya were used, and the feature has a generic name.

## Problem

A sculpt is millions of triangles in no useful order. To animate it, UV it,
or use it in a game, artists rebuild it as a light mesh of quads that
follow the form ("retopology"), and project the sculpted detail back as
maps. OxyBrush can remesh and decimate, but those can't give clean, hand
placed edge loops around eyes, mouths and joints. Artists have to export
and retopologize in another app.

## Decision

**Mesh > Retopology (draw quads)…** (and the command palette) opens the
tool over the active piece, the **live surface**. A small window lists the
controls, counts quads, triangles and loose points, sets the relax brush,
and has **Done** (Esc).

| Input | Does |
|---|---|
| Click on the surface | place a point (it snaps to the surface) |
| Drag a point, edge or face | move it along the surface; a point dropped on another **welds** them |
| Shift (hover) | preview the quad the 4 nearest open points make (green), or a triangle from 3 (purple) |
| Shift+click | make that face |
| Shift+drag | **relax** the points under the cursor (they stay on the surface) |
| Tab+drag a border edge | pull a **new quad** out of it |
| Ctrl+click an edge | **insert an edge loop** across its ring of quads |
| Ctrl+Shift+click | **delete** the point (and its faces) or face under the cursor |
| Alt+click a point, edge or face | **pin** its points so relax leaves them (Alt+click again to unpin; added in 4.0.0-beta.2) |
| Drag empty space, right/middle drag | navigate as usual |
| Ctrl+Z / Ctrl+Shift+Z | undo / redo, one step per action |

"Open" points are loose points and points on the border of the mesh, which
is what a new face can use. Points and faces hidden behind the surface are
not drawn and can't be picked.

The new mesh is an ordinary piece named **Retopo**, created with the first
face. Closing and reopening the tool (with the sculpt or the Retopo piece
active) continues it. It can be exported like any piece; its quads export as
quads.

## How it works

- **The cage** (`oxy_mesh::retopo::Cage`): positions, and faces that are
  quads or triangles (a fourth corner of `NONE`), counter-clockwise from
  outside. A new face takes its winding from the faces it shares edges with,
  or else faces along the surface normal. Operations: add face, weld, remove
  vertex or face, insert loop (walks the quad ring; a triangle at the end of
  the ring is split, so no T-junction is left), extend a border edge, relax
  (inner points move toward the middle of their neighbours; borders stay).
- **The piece's mesh is built from the cage**: two triangles per quad, with
  the quads' diagonals recorded on the mesh (`Mesh::set_quad_diagonals`), so
  quad counts and quad OBJ export are exact rather than guessed. After each
  build the cage is renumbered so that cage vertex `i` is mesh vertex `i`.
  Brushes, undo or anything else that moves the mesh's vertices without
  changing its topology are copied back into the cage
  (`Cage::sync_from`, checked with `Mesh::topology_version`). If another
  tool changes the piece’s topology, Retopology rebuilds the cage from the
  displayed mesh up to 100,000 editable faces. **Edit active mesh** opens an
  independent low-poly piece directly and uses its starting surface for
  snapping. Projected subdivision levels allow point edits. **Keep this
  level only** is an explicit, undoable step before changing connectivity.
- **Undo:** each action is one step that swaps the piece's mesh and cage
  together (`History::record_cage`, a new `Cage` change). Moves and relaxes
  are recorded once, on release. Before the first face, loose points live
  only in the tool; Ctrl+Z removes them one by one.
- **Saving:** a new optional `CAGE` section after the piece
  (`vcount, positions, fcount, faces`), indexed like the piece's vertices,
  written only while the cage matches the mesh. Older versions skip it and
  load the Retopo piece as a plain mesh (architecture invariant 7).
  Pinned points (since 4.0.0-beta.2) go in a separate optional `PINS`
  section after the `CAGE` (`count, vertex indices`); older versions skip
  it and nothing is pinned.
- **Snapping:** placing and moving cast the camera ray onto the live
  surface; relaxed and inserted points are moved to the nearest surface
  point along their normal.
- **Drawing:** the cage is drawn as an overlay (faces, edges, points) and
  the Retopo piece itself is left out of the viewport while the tool is
  open, so it never fights the sculpt for depth. Which points are hidden
  is found by casting a ray from the camera to each point (in parallel).
  That costs about 25 ms for 2,500 points on a 330k-triangle sculpt, so it
  runs when the view settles and after each edit. While orbiting or
  dragging, points facing away are hidden and the rest keep the last result
  (0.15 ms). Measured with `cargo test -p oxy-app --release
  retopo_view_timing -- --ignored --nocapture`.
- **Nothing on the per-dab path changes;** the tool only runs while open.

## Symmetry

**Mirror across X** (in the window; on when X symmetry is on) applies every
action to its mirror image across the surface piece's X symmetry plane:
points, faces, moves, relax, extend, loops, welds and deletes. Mirror
pairs are found by position (mirrored points are placed at exactly
mirrored positions, and snapped points are made exact again afterwards),
so nothing extra is stored or saved. A point placed within a few pixels of
the plane goes onto it and is shared by both sides; points on the plane
slide along it.

## Projecting detail

**Subdivide and project** (in the window, 1–5 levels) gives the retopology
piece subdivision levels in a background job: each new level is Loop
subdivided from the one below and every vertex moved to the closest point
of the surface (the attribute-transfer grid: nearest surface vertex, then
its triangles). Its detail is stored against the level below without
touching the lower levels (`Multires::set_active_positions`,
`prepare_attributes`), so level 1 stays exactly the drawn quads. One undo
step (a topology change); the quads can be edited again after undoing.

## Follow-ups

- Beta can preview and apply a row of quads along a drawn stroke. [RFC 0055](0055-retopology-contours.md#surface-drawn-strips-beta)
- Sliding an edge loop, extruding by the loop, and filling a hole with a quad patch remain open.
- Snapping loose points onto edges while dragging, and auto-welding nearby
  points.
- Automatic retopology (still on the roadmap as its own item).


### Draft undo

Undo and Redo in the Retopology window cover loose-point edits and the
first contour before a face exists. Undoing the first face restores the
loose points so drawing can continue. The tool uses scene history for
cage edits, including when per-piece Undo is enabled in Preferences.

### Cage visibility

Drawing and picking use the same current-camera visibility check, including
during orbit. Back-facing cage faces and points behind a visible scene
piece are excluded. Loose points are tested against the visible pieces.
[Beta #102](https://github.com/crisprintsstuff/OxyBrush-Beta/issues/102)

## Follow-up · Cage visibility at silhouettes

[Request #102](https://github.com/crisprintsstuff/OxyBrush-Beta/issues/102)
reports front-facing cage sections disappearing early while orbiting.
Beta clips a partly covered edge when one endpoint is visible, and can
fill a face with one continuous visible run around its boundary. That
leaves cases where both endpoints are covered but the middle is exposed,
or the face has several visible regions.

Treat the drawn wires and fill as visible fragments, and use the same
visibility for picking and editing. Reject back-facing faces and test
nearer scene geometry at the visible fragment. Keep a cage that follows a
curved live surface legible at grazing angles, where its straight edges
can run below the surface between snapped vertices. Visible marks should
recover as soon as the camera returns to the front.

Acceptance scenes include a strip around a sphere, a narrow object crossing
the middle of a cage edge with both ends exposed, two foreground objects
covering the ends of an edge, and a fully occluded patch. Verify face, edge,
and vertex picking while orbiting. Compare frame time on a modest cage over
a dense source and keep the visibility results cached while the view and
geometry stay fixed.
