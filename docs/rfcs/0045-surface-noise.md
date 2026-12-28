# RFC 0045 — Surface Noise

- **Status:** Procedural and alpha displacement implemented
- **Issue:** [#541](https://github.com/crisprintsstuff/OxyBrush/issues/541)
- **Name in UI:** **Surface Noise** (generic; not a third-party product name)

## Problem

Artists want whole-piece procedural surface detail — pores, grit, soft
undulation — with scale and strength they can dial in, then bake to
geometry. OxyBrush already has:

- a **Noise brush** (stroke-local),
- **Deform > Noise** (whole piece, fixed frequency, amount bar only).

Neither is a dedicated surface-noise panel with scale, strength, pattern
choice and a clear Apply step.

## Decision

Add **Tools > Surface detail > Surface Noise…**, also available in the command palette. The window
displaces the active piece along its normals using 3D procedural noise.

### Phase 1 controls

| Control | Meaning |
|---|---|
| Scale | Feature size relative to the piece (larger = broader bumps) |
| Strength | Displacement amplitude relative to the piece size |
| Octaves | 1–8; higher adds finer detail (FBM) |
| Seed | Changes the pattern |
| Pattern | Smooth (value), Turbulent (abs FBM), Cellular (Worley) |
| Use mask | Masked points stay put (default on) |
| Apply | Bake the current preview as one undo step |

Live preview while parameters change (from a snapshot of the piece when
the window opened or after the last Apply). Closing without Apply restores
the snapshot.

### Placement

- Math in **`oxy-mesh`** (`surface_noise` module): GPU-free, pure Rust.
- App: `surface_noise_ui` window, same preview/undo patterns as Deform /
  Color Filter.
- Do **not** copy other products' UI layouts, icons or noise presets.
  Behavior informed only by the public Maxon Surface Noise help page and
  Discord request (#541) — see [CLEAN_ROOM.md](../CLEAN_ROOM.md).

### Naming

UI says **Surface Noise**. Do not use proprietary product names for the
feature. Naming ZBrush only when identifying the issue request is fine.

## Non-goals (Phase 1)

- Non-destructive viewport-only bump (always bake on Apply)
- Mix stacks of several noises
- Noise-as-brush-setting for every brush
- Curve editor for remapping the noise response (later)

## Phases

| Phase | Ships |
|---|---|
| **1** | Window; scale / strength / octaves / seed / pattern; mask; live preview; Apply undo |
| **2** | Response curve; offset gizmo; optional color blend from noise |
| **3** | Mix layers; noise as optional brush modulation |

## Verification

- Unit tests for noise apply (masked verts unchanged, strength 0 = identity)
- Editor-level open / apply / undo test
- AGENTS checks before push

## Alpha displacement

**Load alpha** uses an image in place of the procedural pattern. The source
is scoped to the open Surface Noise operation. Choose a projection plane
and adjust the tile size, offsets, rotation, and strength. The tiles are
centered on the piece. Black pixels leave vertices in place and white pixels
use the full displacement. **Invert** reverses both image and procedural
displacement. Masking, preview, Apply, and Undo use the same path for both
sources. [Stable #707](https://github.com/crisprintsstuff/OxyBrush/issues/707)

## UV mapping (#429)

**Piece** keeps 3D procedural noise and planar alpha mapping. **UV** uses
the active piece's existing layout for either source. Scale 1 maps one
alpha tile to 0–1. Rotate around the tile center and offset in tile units.
Sample the individual corners of each shared vertex and average their
heights so the sculpt stays welded across seams. Never average the UVs
themselves, split the mesh or change the layout. Without UVs, explain how
to unwrap the piece and leave the UV option disabled.
