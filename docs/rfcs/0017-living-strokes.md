# RFC 0017: Living strokes

Status: Complete (except optional exact replay, deferred to [RFC 0025](0025-editable-and-portable-strokes.md) phase 6). Phases 1–3 landed: recording and panel edits, groups as layers, mask out, saving (`STRK`), plugin API 4 and MCP agent tools, Mirror copy, Split by side, and glTF shape-key export.

## Summary

Every brush stroke stays editable after you make it. A **Strokes** panel
lists the strokes on the active piece; for any of them, without undoing what
came after, you can fade it, delete it, mask part of it out, see it on its
own, or put it in a named group and treat the group like a sculpt layer.

## Why

In sculpting apps today a stroke is final once it's done. To change one you
made twenty minutes ago you either undo everything since, or you had to
expect the change in advance and sculpt on a layer. Layers help, but only if
you planned for them: most strokes end up on the base mesh, and "that one
wrinkle is too deep" means undoing or sculpting over it.

Looking at what other tools publish (public pages only, see
[CLEAN_ROOM.md](../CLEAN_ROOM.md)):

- ZBrush has sculpt layers you create ahead of time, and a linear undo
  history.
- SculptForge (GPL-3.0, so only its public notes were read) keeps undo
  history that branches instead of throwing away later steps.

Neither lets you reach back to one past stroke and change it while keeping
the work after it. Living strokes does that, and gives you layers you didn't
have to create in advance: group the strokes after the fact.

## What the user sees

**Mesh > Strokes…** (also in the command palette, and a button in the
History section) opens the Strokes panel for the active piece.

- **The list:** one row per stroke, newest first: brush icon, brush name,
  how long ago, and how many points it moved. Hovering a row highlights the
  area it touched on the model; clicking selects it (Shift and Ctrl to
  select several).
- **Strength:** a slider from 0 to 150% for the selected strokes. Dragging it
  updates the model live; letting go records one undo step. 0% hides the
  stroke without deleting it.
- **Delete:** removes the selected strokes' change from the surface. Later
  strokes stay.
- **Solo:** shows the model as it would be with only the selected strokes
  on top of the state before the first of them, until you click Solo again.
- **Mask it out:** "Keep only where unmasked" multiplies the selected
  strokes' change by `1 - mask`. Paint a mask over the half of a stroke you
  don't want, press it, clear the mask.
- **Groups:** "Group…" puts the selected strokes into a named group ("Wrinkle
  pass", "Scales"). A group row has its own strength slider and eye toggle,
  which makes it a sculpt layer. Groups can be renamed, merged and
  ungrouped.
- **Bake:** "Bake all" flattens everything into the base mesh and clears the
  list, to save memory or before sharing a file.

The panel names only what a stroke did. It is not a full history browser;
Undo/Redo keep working as they do now, and changes made in the panel are
undo steps too.

## How it works

### Recording a stroke

Strokes already snapshot each chunk they touch into the undo history
**before** changing it (`History::touch`). When the stroke is committed, the
same chunk list tells us exactly which vertices could have moved. For each,
`delta = position_after - position_before`; vertices whose delta is
(nearly) zero are dropped. A stroke becomes:

```text
StrokeRecord {
    id: u64,
    piece: u64,
    brush: BrushKind,            // for the icon and label
    time: Instant,
    vertices: Vec<u32>,          // sorted
    deltas: Vec<Vec3>,           // same length
    color: Option<Vec<[f32; 3]>>,// Paint strokes: color change, same scheme
    strength: f32,               // current factor, 1.0 when recorded
    group: Option<u32>,
}
```

A typical stroke over 5,000 points takes about 5,000 × 16 bytes = 80 KB;
a few hundred strokes fit in tens of MB. Strokes share a memory budget the
way undo does; when it's exceeded, the oldest strokes are baked (they stay
in the mesh, they just can't be edited any more), and the panel says so.

### Editing a stroke: additive model

The surface is treated as **the base plus the sum of every stroke's change
times its strength**. Changing a stroke's strength from `s` to `t` moves
each of its vertices by `delta × (t − s)`; deleting it is `t = 0`. That's a
sparse add over the stroke's own points, so it's as fast as one brush dab:
milliseconds even on million-triangle meshes, and it uses the existing
`Mesh::update_after_move` path with the stroke's vertices.

This is an approximation, and that's deliberate. Brushes are not linear: a
Smooth stroke made after a Draw stroke smoothed the shape the Draw stroke
made. With the additive model, fading the Draw stroke leaves the Smooth
stroke's own change as it was, rather than recomputing it. In practice this
behaves like sculpt layers in other tools, which add changes the same way,
and it's predictable: what you see is the sum of what each stroke did.

### Exact replay (later, optional)

For small meshes a stroke can also be stored as its *input* (the dab
positions, radii, strengths, normals and brush settings already worked out
by the stroke engine), so later strokes can be replayed from the edited one
onward. That gives exact results at a cost proportional to the number of
later strokes, so it would run as a background job and only be offered when
the estimate is short. It's not part of the first version.

### When the list is baked

Anything that changes the triangles makes stored vertex indices
meaningless, so the stroke list is baked first: remesh, decimate,
subdivide (single mesh), dynamic detail, booleans, Close holes, Split,
Join, Symmetrize, retopology, and importing over the piece. These already go
through `record_topology`; that call bakes the piece's strokes and the panel
shows a one-line note ("Strokes baked by Voxel remesh").

**Subdivision levels** ([#599](https://github.com/crisprintsstuff/OxyBrush/issues/599)):
strokes keep signed position and RGB deltas in the order of their source
level. Switching or adding levels projects the deltas into the displayed
mesh. A strength change also updates fine geometry and paint stored in
the stack.

Color deltas use the same linear interpolation as vertex colors.
Inherited points keep their deltas, edge points average their endpoints,
and Catmull–Clark face points average their corners. Moving down retains
the inherited prefix on screen. The native stroke still owns the deltas
for fine-only points. Fine levels store the difference between their
color and the color already inherited from the level below.

The viewport clamps the composed RGB to its display range. The stack can
save unclamped channels so an additive stroke can be faded and restored
even when paint overlaps at full strength. Project files store native
geometry in `STLV`, native color in `STCL`, and unclamped active color in
`MRPC`. The visible colors and active stroke data remain in `VCOL` and
`STRK`.

Gizmo moves, rotations and scales record vertex displacements when
Living strokes is on. They appear as **Transform** in the Strokes list
and can go directly into the **Sculpt into** layer. A drag across
selected pieces records one transform per affected piece with a shared
undo step. Transform records fade like other position-only strokes,
including across subdivision levels. Operations that replace topology
follow the baking rules above.

### Undo and the panel

Panel edits (strength, delete, mask out, grouping, baking) are undo steps
that store the affected strokes' old state. Undoing a stroke removes its
record; redoing it restores it.

### Saving

A new skippable `.oxb` section, `STRK`, holds the stroke records of each
piece (vertex indices, deltas as `f32`, optional colors, strength, group,
brush, and group names), LZ4-compressed like the other sections. Older
versions skip it and open the project as it looks, with everything baked.
A project setting can turn off saving strokes, to keep files small.

### Plugins and agents

The plugin API and the MCP server get read access to the stroke list (id,
brush, size, group) and the panel actions as commands, so a script can, for
example, fade every stroke in a group.

As built: one JSON command language serves both (`oxy_mcp::StrokeOp`),
acting on the active piece and naming strokes and groups by the ids the
list reports. Plugins read with `strokes_state` (`read_scene`) and queue
commands with `stroke_command` (new capability `edit_strokes`, API 4); they
run after the command's mesh writes, each an undo step labelled with the
plugin. The agent uses `list_strokes` and `edit_strokes`, labelled `Agent:`.
The headless `oxybrush-cli mcp` session has no living strokes and says so.

## Performance

- Recording: one subtraction per vertex in the touched chunks at commit,
  about the cost of the undo snapshot that's already taken. Measured target:
  under 2 ms for a 15k-vertex stroke (`dab_timing` scenario), to be reported
  in the PR.
- Strength changes and deletes: proportional to the stroke's own vertex
  count.
- Memory: covered by the budget above; the panel shows how much it uses.

## Phases

1. **Record and edit** (about 2–3 weeks): recording, the Strokes panel with
   strength, delete and solo, baking on topology changes, memory budget,
   undo for panel edits. Not saved yet.
2. **Groups and saving:** groups as layers, mask out, `STRK` section, the
   plugin/MCP surface.
3. **Beyond:** copy a stroke to another place or the mirrored side,
   per-group displacement export, exact replay for small meshes.

As built for phase 3:

- **Mirror copy** adds the mirror image of the selected strokes across the
  piece's symmetry plane (X, Y or Z, through the piece's symmetry centre)
  as new strokes, with the same brush, strength and group. Each point goes
  to the mesh point nearest its mirror position (taken before the stroke
  moved it), within the mean edge length, and its change is mirrored;
  several points landing on one are averaged. Points with no match are
  skipped and counted in the status line, so the piece needs to be roughly
  symmetric where the stroke is. Copying "to another place" (not a mirror)
  is left out: without a surface map between the two places there's no
  good way to say which point goes where.
- **Split by side** answers the open question below: a symmetric stroke
  stays one record, and this action makes it one record per side (by the
  side each point was on before the stroke) when you want to fade one
  side. The whole comes off and the halves go on in the same undo step,
  so nothing moves.
- Both make new records inside a panel undo step: `living_commit` treats a
  record the change adds as starting off the surface, and gives it the
  step's undo entry, so undoing the step hides it like an undone stroke.
- **Per-group export:** glTF/GLB exports write each stroke group as a
  morph target (shape key) named after the group (`extras.targetNames`,
  read by Blender and three.js) on the piece without the groups, with the
  group's strokes at their strengths times the group's. Its weight is 1, or
  0 for a hidden group, so the file shows what the viewport shows. Color
  changes stay in the base. OBJ, STL and PLY get the surface as shown.
- **Sculpt layers made ahead of time** (after phase 3): "Sculpt into"
  picks the group new strokes go into, or "+ New layer" starts one that
  the first stroke creates (empty groups aren't kept). A stroke recorded
  into a layer takes the layer's strength like the rest of it, so the
  surface settles to the stroke times the layer's strength when the
  stroke ends. That move happens inside the stroke's own undo step: undo
  swaps the chunks snapshotted before the stroke with what's there now,
  so redo brings back the settled surface. A hidden layer doesn't take
  strokes (they'd vanish as they're made); the stroke stays out of it and
  a note says why.
- **Exact replay is not built.** It needs every stroke's dab inputs kept,
  and replaying all later strokes through the brush engine after an edit,
  which interacts with undo snapshots, dynamic detail and symmetry. The
  additive model has been enough for the cases reported so far; it stays a
  candidate if testers hit its limits (fading a stroke that later strokes
  smoothed over).
  [RFC 0025](0025-editable-and-portable-strokes.md) proposes keeping each
  stroke's inputs, to edit a stroke afterwards and to place saved strokes
  on other models.

## Open questions

- Should strokes made with symmetry be one record (all sides) or one per
  side? One record is simpler; per side lets you fade just the left wrinkle.
  Proposed: one record, with "split by side" as a later action (built in
  phase 3).
- Should the panel also list mask strokes? Proposed: no; masks are cheap to
  redo and would crowd the list.
- Default memory budget: proposed 256 MB, adjustable in Preferences.

Decided for phase 2: a stroke shows at its own strength times its group's
(0 when the group is hidden). Moving strokes into a group (Group, Add to
group, Merge) makes them take the group's strength, as moving something to
a layer would; taking them out (Ungroup) folds the group's strength into
theirs so they look the same. "Keep only where unmasked" scales the
strokes' stored changes, so fading them later fades only what's left.
Saving is a preference (on by default) rather than a project setting, so
the file doesn't have to carry it. Strokes on a piece with subdivision
levels are saved in the level's point order.

Decided for phase 1: one record per symmetric stroke, mask strokes not
listed, a 256 MB budget adjustable in Preferences. Living strokes is an
option, **off by default** (Preferences > General, or the button in the
Strokes window), so people who don't use it pay no memory for it; turning
it off bakes the list.

## Not included

- A branching undo tree. Living strokes covers the main reason people want
  one (keeping later work while changing something earlier) without the
  complexity of navigating branches.
- Recording strokes on meshes over the triangle limit for subdivision; the
  same limit applies.

## Local sculpt layer brushes (#428)

Use the existing Sculpt into group as the sole target. A drag samples a
round brush on the visible surface and keeps the strongest coverage per
vertex, including symmetry copies. Erase reduces a covered displacement
to zero at full weight, Magnify doubles it and Reduce halves it. Release
commits the weights to the group's contributing geometric stroke deltas
in one panel edit. Cancel restores the original positions. Keep the
stroke and layer strengths, paint and other groups unchanged. The existing
STRK records carry the edited displacements without a new file version.

### Brushing across subdivision levels

Keep each stroke's native subdivision deltas. On release, transfer brush
coverage in subdivision order. Inherited points keep their weight and
new fine points interpolate it like a mask. Scale the stored displacements
at their own level, even for points missing from the coarse view.

A dab on a finer mesh can land between every point of a coarse stroke.
Store that part as an additive **Layer adjustment** at the displayed level
in the same group. Reuse a full-strength adjustment for subsequent edits.
This keeps the original coarse stroke and its paint intact and permits
precise edits at fine resolution. The adjustment follows the group and
can be faded separately. Undo swaps the entire affected level stack and
stroke projections together. Save the active and native data with the
existing STRK, STLV and STCL sections.

### Whole-layer filters (#428)

**Tools → Deform → Layer** shares the **Sculpt into** target with Layers.
Each click affects only contributing sculpt strokes of that visible layer
on the active piece. Never send a layer operation through Repeat on other
pieces. Keep layer and stroke strengths, paint and the mask unchanged.

For Amount A from 1% to 100%, Magnify multiplies displacement by 1 + A
and Reduce by 1 − A/2. Clear always removes all unprotected displacement.
Hidden points stay fixed. With Use mask enabled, scale the effect by the
unmasked fraction.

A uniform factor scales each native record and its displayed projection
together, including any existing fine-level adjustments. This requires no
new strokes. With partial coverage, use the same weight transfer and
fine-level adjustment as a layer brush. Commit the edit once and keep
the existing editable project format.
