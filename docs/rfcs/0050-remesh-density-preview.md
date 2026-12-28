# RFC 0050 — Remesh density preview

- **Status:** Interactive density preview implemented
- **Issue:** [#552](https://github.com/crisprintsstuff/OxyBrush/issues/552)
- **Name in UI:** **Show remesh density**

## Problem

Before Remesh or OxyRemesh, artists want to see how large the rebuild cells
will be on the model (similar to a voxel-size overlay in other sculpt
apps). Only public feature ideas were consulted; no proprietary UI was
copied ([CLEAN_ROOM.md](../CLEAN_ROOM.md)).

## Decision

### Phase 1

- Topology checkbox **Show remesh density**.
- Viewport overlay: a translucent grid on the active piece’s bounds, with
  relative spacing from the selected Voxel resolution or OxyRemesh face budget.
  Changing either target selects its preview. Grid line counts are logarithmically
  compressed so differences remain visible at high density.
- Session-only (not saved in settings yet).

### Phase 2

- Surface-hugging cells (project the grid onto the mesh).
- Separate Remesh vs OxyRemesh colours; remember the toggle in settings.

## Out of scope

Copying another product’s overlay look, icons, or trademarked names.

## Fixed voxel spacing (#365)

The **Resolution** slider sets the voxel count across the piece's reference
length. Remember that length per piece in this document session, before a
gizmo changes the mesh or on first use of Voxel Remesh. A duplicate inherits
its source's reference. **Fit to piece** takes the current longest dimension
as the new reference. Changing the resolution still adjusts detail.

Use the same model-space spacing for all three preview axes, the triangle
estimate, shell guidance and both remesh engines. Subsample the grid by an
integer stride for readability. Show the effective count across the current
piece. Refuse settings outside the engine's range before launching a job
and explain how to fit again. Keep the previous resolution behavior for
multi-piece fusion, Booleans, OxyRemesh and scripted explicit resolutions.
