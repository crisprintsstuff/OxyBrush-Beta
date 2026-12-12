# RFC 0070 · Sculpt patches

**Status** · Checkpoint review, conflict painting, surface replay, CLI diff and merge, and local-agent proposals are implemented in Beta. The checkpoint review first shipped in OxyBrush 6.0.0-beta.1.

A sculpt patch is a small file of edits to one piece since a checkpoint. A mentor can send a 3D paintover, an artist can try a variation in a fork, and two artists can review their changes to a shared sculpt without exchanging a complete project each time. OxyBrush imports and exports the file locally. People can share it over Discord, email, a shared folder, or Git.

## First milestone · Fork and review

1. Choose **Create sculpt checkpoint** on a piece with Living Strokes enabled. Save the project so both people can start from copies containing the same checkpoint. The checkpoint records which strokes were already present and identifies the piece, subdivision level, and ordered vertices and faces.
2. Sculpt in either copy. Choose **Export sculpt patch** to write the eligible strokes added after the checkpoint. Show the included and skipped edits before saving. If an edit changed vertex correspondence or baked the required records, report that the affected strokes are unavailable.
3. Open the patch on the matching piece. Show its name, optional author, stroke count, and overlap with local edits. Preview it as a group with a display color. Fade it from 0–150%, or solo it against the checkpoint shape. Cancel leaves the recipient’s sculpt and history intact.
4. Apply the preview to add a named Living Strokes group in one Undo step. The group stays editable after reopening. The recipient can adjust its strength, hide it, or remove strokes later.

Use a visible, editable piece with up to 500,000 vertices at the level where you review the patch. Enable Living Strokes and saving strokes with projects before creating or opening a shared checkpoint. Review highlights shared vertices in orange. Solo returns to the checkpoint shape for preview, and Apply adds the patch to the current sculpt.

## Checkpoint and patch data

A checkpoint needs a persistent identifier and a canonical fingerprint of the starting piece, including the active level, ordered topology, and vertex positions. Imported deltas require the shared checkpoint and valid vertex correspondence. The recipient may have added Living Strokes since the checkpoint. For the first milestone, both copies must retain the checkpoint stroke boundary and a reconstructable starting shape. Report untracked edits that prevent recovering that shape before enabling review. A mesh with the same vertex count or a similar silhouette can still have different vertex identities.

The standalone, versioned patch file stores a patch ID, checkpoint reference, group name, optional author, and the ordered eligible strokes. Store sparse per-vertex displacement and any supported paint changes, along with portable recipes where available. Vertex indices are relative to the checkpoint. Export stroke assets that are required to interpret the patch within the format’s size limits. Do not include local paths, account details, or unrelated project content. The optional `SKPT` project section stores the checkpoint positions, vertex correspondence, initial stroke fingerprint, and applied patch receipts. The loader remaps the correspondence when it reorders a saved mesh. The standalone `.oxypatch` file uses the `OXP1` format and is capped at 32 MiB. Older OxyBrush readers can open the mesh and skip the checkpoint section.

Import validates versions, declared sizes, finite values, stroke references, and vertex bounds before creating a preview. Imported data is never executed. Detect a previously applied patch ID and let the user know before it could be applied twice. Apply the group atomically, with no change to the document when an import fails or is canceled.

## Selective review and drafts

Select the incoming strokes to include in the Living Strokes group. **Solo**
previews one row, and **Pick in viewport** finds a nearby incoming stroke.
The selection controls Apply and the overlap map. The preview never changes
the project geometry. Projected patches use the same controls for the
strokes that could be placed, and list the skipped strokes separately.

**Save draft and close** stores the incoming patch, selection, strength and
painted conflict choices in the checkpoint. Save the project, then use
**Resume review draft** to continue without the original file. If the local
strokes changed, review and repaint the overlap. Each checkpoint holds one
draft. The remaining strokes of a partially applied patch are available as a
draft when the checkpoint has room for it.

The optional `SACC` project section records accepted stroke indices by file
fingerprint and stroke group. Review and CLI merge offer the remaining
strokes. Undoing a group's Apply makes its strokes available again. The
optional `SDRF` section stores the draft. Older builds read the receipt as
a whole-file acceptance so they do not apply accepted strokes twice.

## Named checkpoints and follow-up patches

Open **Named checkpoints** in Sculpt Patches to capture an editable copy of
the selected piece with a name. The catalogue shows which checkpoint each
version came from. **Fork piece here** opens that snapshot and its ancestry
in a new project. Save the fork to share it. Your working project stays open.
A named snapshot holds one piece and its stroke assets.

For a follow-up review, first export the initial edits from the shared
checkpoint. Capture a second named checkpoint to mark the end of that pass.
After sculpting more, choose **Export follow-up…** and select the earlier
shared checkpoint. The patch includes only the strokes after the active
checkpoint, addressed to the earlier shared copy. Take another checkpoint
after each export if the next pass should start from that point. Follow-up
export requires the same topology and intact checkpoint strokes.

The optional `SVRS` section holds the catalogue and local fork snapshots.
Named checkpoints have a per-piece limit of 64 entries and 128 MiB total.

## Overlap and conflict resolution

The exact-match preview can highlight vertices changed by both sides since the same checkpoint. Treat that overlap as information. Local and imported deltas compose like layers, so overlapping strokes can add together and are not re-evaluated in the order that either artist originally sculpted them.

Enable **Compare and paint** to see Mine, Merged, and Theirs with a shared camera. Brush the positional overlap in Merged. **Keep mine** fades the incoming displacement, **Keep theirs** fades the local displacement, and **Blend** shares the two contributions by the selected ratio. **Erase** restores the additive merge in the brushed area. The orange overlap map colors painted decisions as they change. Vertex color deltas retain their existing layer behavior.

Apply records the incoming strokes and their resolution as one Living Strokes group and one Undo step. Group visibility and strength affect both together. The optional `SRES` project section stores the painted decisions and the locally recorded contribution. Exact transfers store them in checkpoint order. Replayed resolutions use the rebuilt piece’s vertex order and follow its vertex remapping on load. Use **Edit patch resolution** in Sculpt Patches after reopening to revise an applied resolution. The brush changes only vertices with positional edits on both sides. The comparison and all draft brush strokes leave the document untouched until Apply.

## Subdivision levels

Create a checkpoint at the subdivision level where you want to exchange
strokes. In the recipient’s copy, switch to the same level to review and
apply the patch. A low-level patch transfers through the subdivision stack
using the same level displacement rules as Living Strokes. Fine sculpt
detail stays on its own levels. The applied group remains editable when
you switch levels, and Undo restores the stack.

The optional `SLVL` section records which level owns the checkpoint, even
when you save while viewing a different level. Multiresolution review is
available in the desktop app on matching topology. The initial Compare
and paint can be applied as part of a multiresolution patch. Reopening an
applied conflict resolution for editing is available on single-level pieces.

## Replay on rebuilt surfaces

VDM stamps recorded with Living Strokes include their signed displacement map and stamp orientation in the recipe. Replay carries that orientation onto the rebuilt surface, so the recipient can preview and apply the stamp with the patch alone. Matching meshes use the saved point deltas. [RFC 0084](0084-vdm-stamps.md)

Remesh, decimation, and other topology changes can invalidate the exact vertex mapping. When the selected piece still has the shared checkpoint, **Review patch…** offers **Replay on current surface**. The checkpoint remains in the project through a save and reopen after a rebuild. A skippable `SKPR` section carries the checkpoint and patch receipts when the rebuilt vertex count differs from the checkpoint.

Replay projects each recorded brush sample near its original position along the saved normal. It skips the entire stroke when a sample misses or has an ambiguous hit, so a gap does not turn into a new connecting stroke. Supported dab brushes and vertex Paint run in order on a background copy of the current mesh using the same stroke replay engine as the Recipe Box. The resulting group keeps editable strengths and can be applied or canceled as one operation. **Show projected coverage** highlights affected vertices, and **Skipped strokes** lists each omitted stroke and its reason.

Placement is approximate and assumes the sculpt is still near the original shape and location. The first pass supports single-level pieces and same-checkpoint forks. Grab-style brushes and topology-editing tools remain future work. Projects saved by an earlier version after losing their checkpoint need a fresh copy of the shared project.

Use **Place** beside an incoming or skipped stroke to choose a new starting
point on the rebuilt mesh. Replay moves the recorded path onto that surface
and keeps the manual placement in saved review drafts. Recipes still report
a miss if part of the repositioned path cannot be projected.

On a rebuilt piece, **Compare and paint** lets you blend overlapping edits
made after the rebuild. Earlier changes that were baked into the mesh
remain part of the base shape. Apply the patch to save the painted
decisions with its Living Strokes group. After saving and reopening the
project, choose the group under **Edit patch resolution** to revise the
painting on the same single-level piece. Keep the shared checkpoint and the
editable strokes on the rebuilt surface. **Apply resolution** commits the
revision as its own undoable edit.

Some edits, such as dynamic-detail strokes, Curve Move, and whole-piece deformers, may have no portable recipe or no retained delta record. A delta-only stroke can transfer when the recorded correspondence still matches. An edit without either record is skipped. Remesh and similar topology changes can bake existing strokes, so artists may need to export before rebuilding the source.

## Command-line workflow

Save a copy of the project right after creating the checkpoint. Save later edits to a separate project with Living Strokes saved. Run these commands with the saved projects.

```sh
oxybrush-cli diff checkpoint.oxb edited.oxb critique.oxypatch --piece "Head" --name "Critique"
oxybrush-cli merge recipient.oxb critique.oxypatch --preview
oxybrush-cli merge recipient.oxb critique.oxypatch merged.oxb --strength 75
```

`diff` checks the common checkpoint and exports each eligible stroke made after it. Include `--piece` when more than one piece matches. The selected piece can have a different name in the other project because the CLI matches checkpoint IDs. Use `--author` to add attribution.

`merge --preview` reports the number of strokes and overlapping vertices. `merge` applies the incoming changes additively as an editable Living Strokes group in a separate project. `--strength` ranges from 0 to 150 percent and defaults to 100 percent. On rebuilt copies, use the desktop replay preview. For per-area overlap decisions, open the patch with **Compare and paint** in the desktop app.

## Local-agent proposals

With the desktop agent enabled, create a checkpoint on the active single-level piece. Use `propose_sculpt_patch` with a name and a batch of supported dab strokes. The agent supplies a world-space brush radius and a world- or screen-space path per stroke. OxyBrush records the batch on a background copy of the current mesh and returns a path to an `.oxypatch` under local application data.

Use **Tools > Sculpt patches (Beta)… > Review patch…** to open the proposal. The same review, overlap painting, and Apply flow works for proposals and patches from another artist. The live sculpt and its Undo history stay untouched until the artist applies the patch.

## Follow-up phases

| Phase | Scope |
| --- | --- |
| 1 · Checkpoint and review | Export a patch from one piece, review on a matching checkpoint, and apply as an undoable Living Strokes group. Add overlap display when both sides’ deltas are available. |
| 2 · Conflict painter | Compare both sides and paint how much of each contribution to keep. Verify resolution survives save and reopen. |
| 3 · Surface replay | Preview recorded dab strokes on rebuilt checkpoint forks, show projected coverage, and report which strokes could not be placed. |
| 4 · Local agent and CLI | CLI diff, merge preview, and merge support matching checkpoints. The desktop local agent can stage a batch of sculpt strokes on an isolated copy and return a patch for review. Git merge-driver integration follows explicit CLI operations. |
| 5 · Selective review | Preview and accept individual strokes, save a draft with the project, and reopen a patch to review what remains. |
| 6 · Named checkpoints and forks | Keep named points in the sculpt’s history, fork from them, and send follow-up edits from a shared checkpoint. |
| 7 · Multiresolution | Review at a shared subdivision level, then carry a base-level shape change through the finer sculpt detail. |
| 8 · Rebuilt-surface review | Let reviewers reposition projected strokes and paint conflicts after a rebuild. |

## Acceptance for the first Beta

- Export a patch after several supported strokes and confirm it contains only changes after the checkpoint.
- Import onto the untouched fork and compare the resulting vertex changes with the sender’s. Import onto a fork with local edits and confirm that fading, soloing, and canceling preserve those edits.
- Reject an unrelated piece with the same vertex count, a different level, reordered vertices, truncated files, and unsupported revisions without editing the project.
- Apply, undo, redo, save, and reopen the group. Check duplicate import handling and confirm previewing and exporting do not transmit anything.
- Have a tester use the workflow for a real critique or variation and report whether the preview made the change easy to understand.

## Open questions

- Should creating a checkpoint turn on Living Strokes for that piece automatically, or should the artist confirm first?
- Which context would be the best first tester exercise: mentor feedback, a personal variation, or two artists sharing one piece?
- Which patch metadata should be visible to reviewers? Author attribution should be optional.

## Related work

- [Editable and portable strokes](0025-editable-and-portable-strokes.md) covers Living Strokes, deltas, and recipes.
- [Recipe Box and shared details](0026-parts-bin.md) covers portable stroke placement.
- [Sculpt variants](0056-sculpt-variants.md) covers OxyMorph comparison and blend painting.
- [Local agent](0003-mcp.md) covers the existing opt-in local interface.
