# RFC 0051 — Detail reproject (Project detail)

- **Status:** Phase 1 and Phase 2 mask protection and vertex color transfer
  and subdivision preservation implemented. Relaxation and Phase 3 are open.
- **Builds on:** Retopology **Subdivide and project**
  (`Editor::retopo_project_detail`), [`oxy_topo::SurfaceProjector`](../../crates/oxy-topo/src/transfer.rs),
  Scene Project brush ([#295](https://github.com/crisprintsstuff/OxyBrush/issues/295))
- **Issue:** [#516](https://github.com/crisprintsstuff/OxyBrush/issues/516)
- **Name in UI:** **Project detail** (and **Project onto…** for one source).
  Do **not** use proprietary product feature names (AGENTS.md trademarks).

## Problem

After voxel remesh, OxyRemesh, or a hand-drawn retopo cage, artists need to
**recover the high-detail sculpt** onto the clean mesh. OxyBrush already
projects in two places:

| Tool | What it does | Gap |
|---|---|---|
| Retopo **Subdivide and project** | Adds subdivision levels and snaps each onto the reference surface | Only inside Retopology; needs a drawn cage |
| **Scene Project** brush | Projects under the brush during a stroke | Local / interactive, not a whole-piece bake |

Testers asked for a **shelf / Mesh** action that reprojects an existing
clean piece onto a sculpt without opening Retopo ([#516](https://github.com/crisprintsstuff/OxyBrush/issues/516)).

## Decision

Expose closest-point projection as **Mesh > Project detail**, reusing
`SurfaceProjector` (the same path Retopo and remesh attribute transfer use).

1. The **active** piece is the target (clean remesh / cage).
2. **Sources** are other pieces whose surface holds the detail.
3. Topology of the active piece stays. Positions and optional vertex color
   follow the sampled surface, weighted by the destination mask.
4. Subdivision levels are removed when projection changes the piece.
5. One background job, one undo step.

### Naming

| Context | Name |
|---|---|
| Mesh menu / palette | **Project detail** |
| One chosen source | **Project onto…** → piece name |
| Code | `project_detail` / `project_detail_onto` |
| Forbidden | Proprietary “project” / “project all” product feature names |

## Design

### Phase 1 (implemented)

- **Project detail:** sources = every other **visible** piece with triangles
  (same default as Scene Project). Status if none: show another piece or use
  Project onto….
- **Project onto…:** submenu / Mesh menu listing every other piece; projects
  onto that piece only (even if hidden).
- UI: Mesh menu and command palette (`Cmd::ProjectDetail`).

### Phase 2 (partial)

- **Implemented**: The destination mask protects positions and paint.
  Full masks hold vertices in place and soft masks reduce the effect.
- **Implemented**: **Mesh > Transfer vertex color** samples paint at the
  same point used for the position. It starts off each session and applies
  to both commands. Unpainted sources leave destination color in place.
  The destination mask, visibility, UVs and face groups are retained.
- Optional **iterations** / light surface relaxation after project.
- Optional source mask transfer.
- **Implemented**: Project the **active subdivision level** in place. Keep
  the coarser levels and rebuild finer levels with their stored detail.
  Undo and Redo restore the mesh and its subdivision stack together.

### Phase 3 (open)

- Optional **subdivide then project** (N levels) outside Retopo, mirroring
  Retopo's Detail slider for an already-existing piece.
- Project onto a **picked face group** or only unmasked surface of the source.

## Workflow

1. Keep the high-detail sculpt as its own piece (or hide everything else).
2. Remesh / OxyRemesh / Retopo-keep a clean piece; make that piece active.
3. Mask the areas to hold still. For a painted sculpt, enable **Mesh >
   Transfer vertex color**.
4. Show the sculpt and run **Project detail**, or select it in **Mesh >
   Project onto…**.
5. Undo once to put the clean mesh back.

## Alternatives considered

- **Only Scene Project:** too slow for whole-mesh recovery; already covered.
- **Only Retopo Subdivide and project:** forces a Retopo session; #516 asked
  for a shelf action on an existing mesh.
- **New remesh mode that always projects:** remesh already snaps; this is for
  meshes that already exist (import, join, keep-level).

## Testing

- Editor test: cube projected onto a visible unit sphere lands near radius 1;
  topology unchanged; one undo; hidden source skipped for Project detail;
  Project onto still works when the source is hidden.
- Test barycentric color sampling, partial and full masks, and mixed
  painted and unpainted sources in `oxy-topo`. Editor coverage verifies the
  opt-in, undo and redo, and a fully masked target with subdivision levels.
