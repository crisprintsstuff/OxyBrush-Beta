# 0090 — Local Google GNM Shape templates

Beta [#461](https://github.com/crisprintsstuff/OxyBrush-Beta/issues/461) requests Google GNM integration.
Start with a sculptable base mesh through the ordinary file workflow.
The user supplies a local [GNM v4.0 archive](https://huggingface.co/google/gnm-v4/tree/main/v4_0)
for Head, OpenXR Head or Body. No weights ship with OxyBrush. No Python,
network access, image processing or model runtime is needed.

## Import

Use File → Open or File → Import mesh as piece to add a piece to
the scene. Drag and drop uses the same mesh reader. Read the template
in metres, Y up, before OxyBrush's usual scene fitting. Keep indexed
vertices separate and preserve authored quad diagonals and corner UVs.
Map the seven [GNM UV regions](https://github.com/google/GNM/blob/main/gnm/shape/gnm_udim.py)
to face groups 1–7 and UDIM tiles 1001–1007 in order. These are skin,
left eye interior and exterior, right eye interior and exterior, teeth
and gums, and tongue. This keeps separate regions from stacking on
the skin. View the complete layout with Fit UVs. Painting workflows
that require a single tile still require packing first.

### Open boundaries

**Inspect import** reports open edges on the source templates. Both head
variants have 298 boundary edges. Body has 188. Preserve these boundaries
so the artist can decide how to close them when a watertight mesh is
needed for printing.

## Scope and safety

Read only bounded numeric arrays and fixed Unicode metadata from the
archive on a worker. Reject unrelated NPZ files, malformed geometry,
unknown variants and ambiguous region assignments. Never execute Python,
deserialize objects, extract paths to disk or inflate rig and basis arrays.
The result is an ordinary mesh. Saving an .oxb stores the sculpt and UVs
independently of the original file and requires no format change.
Parametric identity, expressions, posing, textures and photo fitting
remain outside this import. An OpenXR Head imports in its neutral state.

## Verification

The two-card test file is synthetic. Run `python3 crates/oxy-io/tests/data/gnm_card.py`
with NumPy to regenerate it. To exercise the original files, put the three
downloads in one folder with their original names and run the following.

```sh
OXY_GNM_DIR=/path/to/v4_0 cargo test --locked -p oxy-app --bin oxybrush gnm_v4_templates_round_trip -- --ignored --nocapture
```

The importer accepts the published v4.0 NumPy 1.0 header layout, little-endian
32-bit floats and indices, and fixed-width Unicode metadata. It reads up to
65,536 vertices, 65,536 quads and 128 group rows from files up to 128 MiB.
Arbitrary NPZ files and repackaged models with other encodings are unsupported.
