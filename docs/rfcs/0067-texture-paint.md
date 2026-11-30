# RFC 0067 · Texture painting in Beta

**Status** · First slice for review. Builds on [per-corner UVs](0020-uvs.md),
the [Paint workspace](0062-desktop-workspaces.md), and
[Presentation texture maps](0066-path-traced-presentation.md).

## First slice

In **Paint**, choose **Base color texture**. Paint on the active piece in the
3D viewport using its existing UVs. Create a 1024 × 1024 map or edit the
piece’s loaded base color map. Newly created maps start white. RGB PNG export
writes the current map directly. The same map is saved in the project and
used by Presentation.

Use the Paint brush size, strength, and color. The cursor starts on the front
surface and the dab follows nearby front-facing triangles. UVs are sampled
per corner, so distinct islands receive paint at a geometric seam. The brush
respects the sculpt mask and hidden faces. One drag makes one Undo step.
Escape discards the current stroke.

The first brush uses a single UV tile and pieces with up to 500,000 triangles. Overlapping islands share pixels.
There is no automatic padding or UV reprojection after topology changes.
The viewport preview uses the existing opaque viewport shading. The texture
stays available for PNG export if an edit drops the piece’s UVs.

## Follow-up

Add a linked 2D UV view and checker, then seam marking, unwrap, and pack.
Extend the paint target with separate paint and fill layers, masks, projected
stencils, and additional material channels. Plan for viewport updates from
the resulting composite and a consistent set of maps in Presentation.

Workflow references include [TextureCraft’s paint and stencil guide](https://craft.wiki/apps/texturecraft/workflows/)
and [UvCraft’s linked view and UV quality controls](https://github.com/RafaelMendes1407/UvCraft/blob/main/docs/user-guide.md).
