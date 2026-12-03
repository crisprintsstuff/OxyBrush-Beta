# RFC 0068 · Smooth brush strength and surface smoothing

The Smooth brush levels bumps by moving vertices toward their neighbors.
At full strength, one pass can only move a vertex as far as that average.
Artists need a stronger pass for dense surfaces and a way to smooth curved
areas with less shrinkage.

## Controls

Click the Smooth **Strength** number to enter a value from 0.01 to 4.00.
This also works on the **Smooth Strength** control when holding Shift.
Select Smooth and choose **Standard** or **Surface** in the brush settings.
Shift uses the same mode and strength. Both settings save in brush presets.

## Implementation

Standard keeps the existing polygon-neighbor average at strengths up
to 1. Above 1, it adds bounded averaging passes over the brush footprint.
Use intermediate positions from the previous pass so vertex order has no
effect on the result.

Surface alternates a smoothing pass and an expansion pass following
[Taubin's mesh fairing paper](https://research.ibm.com/publications/signal-processing-approach-to-fair-surface-design).
The pair damps short-scale bumps while limiting the shrinkage of broader
forms. The brush still uses its falloff, pressure and mask. Only affected
vertices move and neighboring vertices outside the footprint anchor the
solve. Fit the entire update into one undoable brush dab.

New Smooth recordings carry the mode and strength behavior in the stroke
recipe. Older recipes keep their recorded behavior.

## Acceptance

- Enter 2.5 through the Smooth number, then switch brushes and hold Shift.
- Save a Surface preset and reload it. Repeat a living stroke with it.
- Check that strength above 1 reduces relief more in Standard mode.
- Smooth a bumped sphere with both modes and compare radius drift and
  remaining bumps. Check that fully masked vertices stay pinned.
