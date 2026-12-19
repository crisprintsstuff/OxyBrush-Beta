# RFC 0089 — Matcap color selector

**Status** · Implemented in Beta

Open **Materials > Matcaps > Matcap color…**. Use the hue wheel and the
saturation and value square, type a hex color, or select a swatch. Use
**Brightness** to adjust the Matcap intensity independently. The viewport
updates while editing. **Apply** commits one undoable change, **Cancel**
returns to the saved appearance, and **Reset** previews white at 100%.

The existing **For** control selects the scene Matcap or an individual piece.
A piece showing its own Matcap starts with neutral color. A piece inheriting
the scene Matcap follows the scene color until it has its own adjustment.
**Use the scene's material** clears both piece overrides.

The viewport adjusts the sampled Matcap in linear color before lighting
adds specular highlights. The tint uses the sample's luminance for
shading and fades out near baked highlights. Brightening eases the upper
range to avoid flattening bright detail. Neutral settings reproduce the
existing sample. The same adjustment applies to the Matcap on analytic
SDF previews.

Projects save the scene and piece adjustments in the optional `MCOL`
section. Existing material keys and viewport appearance records remain
readable. Projects without the section load with neutral color and the
existing material assignments.
