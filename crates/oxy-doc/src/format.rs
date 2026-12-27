//! The `.oxb` project file format (version 1).
//!
//! ```text
//! file    := magic:"OXYBRUSH" version:u32 flags:u32 count:u32 section*count
//! section := tag:[u8;4] raw_len:u64 packed_len:u64 crc32(raw):u32 lz4_block(raw)
//! ```
//!
//! All integers are little-endian. Sections:
//! - `META`: UTF-8 `key=value` lines (`app`, `active`).
//! - `VIEW` (optional): working viewport cameras and split layout.
//! - `VAPP` (optional): working viewport material, light rig, and shading.
//! - `MCOL` (optional): scene and piece Matcap tint and brightness.
//! - `CAMR` (optional): saved presentation cameras. See `encode_cameras`.
//! - `PLIT` (optional): IDs of saved cameras using viewport lights.
//! - `RIGG` (optional): a posed skeleton and weights, bound to the saved mesh order.
//! - `RIGM` (optional): a posed skeleton weighted in subdivision base order.
//! - `RPOS` (optional): named saved poses for the preceding scene armature.
//! - `RPSG` (optional): named saved poses for the preceding standalone weighted rig.
//! - `RIGA` (optional): an unweighted scene armature on a meshless piece.
//! - `JPAR` (optional): little-endian u32 joint index on the `PARN` armature.
//! - `RIGF` (optional): marks a piece that follows the pose of its parent.
//! - `PMAT` (optional): render material of the most recent piece, separate
//!   from its viewport material. See `encode_render_material`.
//! - `PTEX` (optional): UV texture for the most recent piece.
//! - `PLAY` (optional): Editable source layers of the PTEX base color composite.
//! - `PIEC`: one piece: `name_len:u32 name:utf8 visible:u8 vcount:u32
//!   tcount:u32 positions:f32*3v triangles:u32*3t mask:f32*v groups:u32*t
//!   hidden:u8*t`.
//! - `MRES` (optional, since 0.2): subdivision levels of the **preceding**
//!   `PIEC`: `levels:u32 active:u32 base_tcount:u32 base_triangles:u32*3t`
//!   then per level `vcount:u32 positions:f32*3v`. Finer levels' topology
//!   is derived by subdividing the base. When present, the preceding
//!   `PIEC` stores the active level in level order. Older readers skip it
//!   and simply load the active level as a plain mesh.
//! - `MRCC` (optional, since 4.0.0-beta.9): quad (Catmull–Clark)
//!   subdivision levels of the **preceding** `PIEC`, written instead of
//!   `MRES` for such levels. It starts with exactly `MRES`'s layout (base
//!   triangles, then every level's positions), followed by the base
//!   polygons: `faces:u32` then per face `n:u32 corner:u32*n m:u32
//!   triangle:u32*m` (its corners, and which base triangles make it up),
//!   then `creases:u32` and per crease `a:u32 b:u32 weight:f32`. Finer
//!   levels' topology is derived by Catmull–Clark subdivision of the base
//!   polygons. Older readers skip it and load the active level as a plain
//!   mesh.
//! - `MRLN` (optional, since 4.0.0-beta.9): which subdivision levels in the
//!   **preceding** `MRES` or `MRCC` were made without smoothing:
//!   `count:u32 smooth:u8*count` (one per level, level 0 first; 1 smoothed,
//!   0 split in place). Written only when some level isn't smoothed. Older
//!   readers skip it: the levels' points are the same, only edits on a
//!   lower level then carry the finer levels along as if they were smooth.
//! - `MATL` (optional, since 4.0.0-beta.10): the viewport material of the
//!   **preceding** `PIEC` when it isn't the scene's, as UTF-8 text:
//!   `preset:KEY`, `custom:NAME`, or
//!   `glass:1:R:G:B:ROUGHNESS:IOR:SEED` for uniform tint or
//!   `glass:2:R:G:B:ROUGHNESS:IOR:SEED:ABSORPTION` for thickness-based tint.
//!   Version 3 has the same fields as version 2 and enables exit refraction.
//!   Glass RGB channels are sRGB bytes, and SEED is zero for smooth glass
//!   or the frost seed plus one.
//!   Readers fall back to the scene's matcap for unfamiliar keys.
//! - `FUR1` (optional): a piece's viewport fur settings and roots in saved
//!   triangle order, up to 20,000 roots.
//! - `FUR2` (optional): the same layout as `FUR1`, for coats with up to 60,000 roots.
//!   Readers that do not know the tag can still open the sculpt.
//! - `FGR1` (optional, follows `FUR1` or `FUR2`): guide roots and tangent headings,
//!   followed by three weighted guide indices for each coat root.
//! - `FTR1` (optional, follows the coat): the topology signature and an edited length per root.
//! - `FLK1` (optional, follows the coat): member roots and guide directions of fur locks.
//! - `FLK2` (optional, follows `FLK1`): `topology:u64 locks:u32`, then one
//!   `anchor:u32 points:u32` and `height:f32 bend:f32` per point for each lock.
//!   Zero points use the standard ribbon. Older readers keep the `FLK1` locks.
//! - `FST1` (optional, follows the locks): `topology:u64 count:u32`, then
//!   `kind:u8` and either `anchor:u32 turns:f32` (0) or
//!   `anchors:u32*3 spacing:f32 tightness:f32` (1). The sign of turns sets
//!   twist direction. Older readers keep the editable guides.
//! - `FCL1` (optional): color settings for any coat grown on the most recent piece.
//! - `FCG1` (optional): gradient center and spread for that coat color.
//! - `FRB1` (optional, follows the coat): the prior surface point, normal,
//!   and world guide heading of each paused coat root.
//! - `INST` (optional, since 4.0.0-beta.12): surface instances on the
//!   **preceding** `PIEC` (RFC 0022): `count:u32` then per instancer
//!   `source:u32` (the source piece's place among the file's pieces, from
//!   0; not this piece) `place:u8` (0 faces, 1 points, 2 one face group)
//!   `group:u32` (for 2) `orient:u8` (0 a world direction, 1 longest edge,
//!   2 first edge, 3 random) `direction:f32*3` `size_mode:u8` (0 scene
//!   units, 1 times the face size) `size:f32 offset:f32 spin:f32
//!   vary_size:f32 vary_spin:f32 seed:u32`. Older readers skip it: the host
//!   and the (hidden) source open as ordinary pieces, without the copies.
//! - `INS2` (optional): the full surface-instance list when it uses mask or
//!   scatter placement. Layout as `INST`, with place 3 (mask threshold) or
//!   4 (scatter spacing), reusing `group` as f32 bits; orient 4 is Flow
//!   (body grain, same transform math as world direction). Replaces `INST`
//!   on read; earlier readers still get legacy modes through `INST`.
//! - `INS3` (optional): like `INS2`, but each record is 51 bytes — the usual
//!   47 plus a trailing `spacing:f32` — for place 5 (scatter on mask:
//!   `group` holds the threshold bits, spacing in the trailer) and place 6
//!   (scatter on face group: `group` is the group id, spacing in the
//!   trailer). Written when any instancer needs those modes; replaces
//!   `INS2`/`INST` on read. Older readers skip `INS3` and still get
//!   legacy modes through `INST`.
//! - `ISGR` (optional): scale gradients for the preceding piece's instance
//!   list. `count:u32` followed by `instancer:u32`, `axis:u8` (X, Y, Z),
//!   three `size:f32`, and three `spacing:f32` multipliers per record.
//!   Indices are unique and ascending. Older readers keep uniform instances.
//! - `PARN` (optional, since 4.0.0-beta.20): parent piece index of the
//!   **preceding** `PIEC`: `parent:u32`, the parent piece's place among the
//!   file's pieces (from 0; not this piece). Transforming the parent transforms
//!   this piece with it. Older readers skip it and keep pieces independent.
//! - `LINK` (optional, since 4.0.0-beta.23): the **preceding** `PIEC` is
//!   a linked copy of another piece (#327): `source:u32 transform:f32*16`,
//!   the original's place among the file's pieces (from 0; never this
//!   piece, nor a piece that is itself a copy) and the transform from the
//!   original to the copy, column by column. The `PIEC` holds the copy's
//!   mesh as it was, so older readers skip this and open an ordinary piece.
//! - `LITE` (optional, since 4.0.0-beta.23.2): the **preceding** `PIEC`
//!   was saved shown lighter (Lighter inactive pieces): its `MRES` is at a
//!   lower level than the one it was being worked at, `level:u32` (from 0).
//!   The app shows that level again. Older readers skip it and open the
//!   piece at the saved level, with every level still there.
//! - `ARMS` (optional, since 4.0.0-beta.23.3): OxySpheres (RFC 0034).
//! - `ARQD` (optional): u8 subdivision level for quad OxySpheres output.
//! - `ARML` (optional): u64 index of the mesh last made by the preceding `ARMS` recipe.
//!   `version:u32 resolution:u32 blend:f32 triangles:u32 fingerprint:f32*3
//!   mirrored:u8 mirror_x:f32 count:u32`, then per sphere `center:f32*3
//!   radius:f32 parent:u32 twin:u32` (`u32::MAX`: none); sphere 0 is the
//!   root. Version 2 (since 4.0.0-beta.24): the **preceding** `PIEC` is an
//!   OxySpheres piece, the spheres themselves (its mesh only draws them;
//!   triangles and fingerprint are those of the mesh they made last, 0
//!   before any, so Make mesh can update it while it is unchanged). Version 1 (4.0.0-beta.23.3 only):
//!   the spheres the preceding piece's mesh was made from, valid while the
//!   mesh is unchanged; readers add them back as an OxySpheres piece at the
//!   end of the list. Older readers skip the section, and 4.0.0-beta.23.3
//!   skips version 2: both open the piece as an ordinary mesh. A damaged
//!   or unknown-version section is ignored.
//! - `POLY` (optional, since 4.0.0-beta.22): the polygons of the
//!   **preceding** `PIEC` when it was imported from (or built from) quads
//!   and n-gons, as the edges inside them: `dcount:u32 diagonal:u32*2d
//!   ncount:u32 ngon_edge:u32*2n`, point pairs (low first) in the `PIEC`'s
//!   point order. A diagonal splits a quad into two triangles; an n-gon
//!   edge lies inside a polygon of five or more corners. Not written for a
//!   piece with subdivision levels (the `MRES` keeps its polygons) or whose
//!   quads are guessed from its shape. Older readers skip it and guess the
//!   quads, so quads that aren't flat open as two triangles.
//! - `REFI` (optional): reference image planes with embedded RGBA8 and placement.
//!   The axis byte indexes `ReferenceAxis::ALL` (0 Front, 1 Right, 2 Top,
//!   3 Back, 4 Left, 5 Bottom). Older readers that only know 0–2 skip images
//!   with a newer axis. Placement flag bits 3–4 hold clockwise quarter-turns
//!   and bits 5–6 hold horizontal and vertical flips. Earlier readers ignore
//!   those bits.
//! - `RROT` (optional): f32 fine rotation in radians for the immediately preceding REFI.
//! - `LBOL` (optional): a Live Boolean setup and its ordered tool references.
//! - `OMPH` (optional): OxyMorph source indices, saved vertex correspondence,
//!   keep weights, paint settings, and comparison view. Version 2 adds
//!   appearance blending flags and projected triangle correspondence.
//! - `ALPH` (optional, since 4.0.0-beta.1): a brush alpha kept with the project,
//!   one section each, after the pieces: `name_len:u32 name:utf8 size:u32
//!   value:u16*size²` (row-major, row 0 at the top, 65535 = full strength).
//!   Not tied to a piece. Older readers skip it and lose only the alpha.
//! - `VCOL` (optional, since 0.4): vertex color of the **preceding** `PIEC`:
//!   `vcount:u32 rgb:f32*3v` (sRGB, 0..=1), indexed like its positions.
//!   Only written for painted pieces; older readers skip it and show the
//!   piece unpainted.
//! - `UVCO` (optional, since 4.0.0-beta.11): texture coordinates of the
//!   **preceding** `PIEC`, per triangle corner (RFC 0020): `tcount:u32
//!   uv:f32*6t` (u, v for each of a triangle's three corners, in the
//!   `PIEC`'s triangle order; v points up, UDIM tiles count up from 0..1).
//!   Older readers skip it and open the piece without UVs.
//! - `UVSM` (optional): edges marked for a future unwrap on the preceding
//!   single-level `PIEC`: `count:u32 (a:u32 b:u32)*count` in piece vertex
//!   order. Older readers skip it. This section is independent of `UVCO`.
//! - `UVPN` (optional): pinned UV corners on the preceding piece as a u32
//!   count and u32 corner indices (triangle index times three plus corner).
//!   Older readers skip it and retain the `UVCO` coordinates.
//! - `MRPC` (optional): unclamped active-level RGB for additive painted
//!   layers, `count:u32 (vertex:u32 rgb:f32*3)*count`, for clipped vertices
//!   in active-level order.
//!   The visible colors are also stored in `VCOL` for older readers.
//! - `MRUV` (optional): base-level UVs of the preceding `MRCC` or `MRES`,
//!   using the `UVCO` layout in base triangle order. Higher levels are
//!   derived from the base. Older readers still show the active UVs in `UVCO`.
//! - `MRPT` (optional, since 4.0.0-beta.23): vertex color each level of
//!   the preceding `MRCC` or `MRES` has beyond what carrying the level
//!   below up gives, so paint finer than a lower level comes back when the
//!   project is reopened at that level and stepped up: `count:u32` (the
//!   number of levels), then per level `n:u32 rgb:f32*3n`, `n` 0 or the
//!   level's point count, in level point order. Written only when a level
//!   has some. Older readers skip it and lose that finer paint above the
//!   saved level; the saved level's own colors are in `VCOL`.
//! - `VMAP` (optional, since 2.5.8): vertex origin of the **preceding**
//!   `PIEC`: `vcount:u32 source:u32*vcount`. `source[i]` is the index of
//!   vertex `i` in the vertex array of the `PIEC` the piece was originally
//!   loaded from (OxyBrush reorders vertices when it loads a mesh), so a
//!   program that wrote the original file can match vertices exactly.
//!   Written only while the piece's topology is unchanged since it was
//!   loaded and it has no `MRES`; a file saved again keeps pointing at the
//!   first file. Older readers skip it.
//! - `SYMC` (optional, since 2.5.8): symmetry centre of the **preceding**
//!   `PIEC`: `x:f32 y:f32 z:f32`, the point mirror and radial symmetry act
//!   about. Without it (and in older readers) symmetry uses the world origin.
//! - `CAGE` (optional, since 3.0.5): retopology cage of the **preceding**
//!   `PIEC` (RFC 0012): `vcount:u32 positions:f32*3v fcount:u32
//!   faces:u32*4f`. Faces are quads, or triangles with `0xFFFFFFFF` as the
//!   fourth corner. Its first vertices are the `PIEC`'s vertices in the same
//!   order; any after them are loose points not yet used by a face. Written
//!   only while the piece's mesh is still the one built from the cage.
//!   Older readers skip it and load the piece as an ordinary mesh.
//! - `PINS` (optional, since 4.0.0-beta.2): pinned points of the cage in
//!   the **preceding** `CAGE`: `count:u32 vertex:u32*count`, cage vertex
//!   indices. Pinned points stay put when the cage is relaxed. Written only
//!   when something is pinned. Older readers skip it and nothing is pinned.
//! - `TUBE` (optional, since 3.0.6): how the tubes in the **preceding**
//!   `PIEC` were made (RFC 0009), so they can be edited again:
//!   `count:u32` then per tube `n:u32 points:f32*3n radii:f32*n sides:u32
//!   caps:u8 mirror:u8 mirror_x:f32 group:u32 triangles:u32
//!   fingerprint:f32*3`. Older readers skip it; the tubes stay ordinary
//!   triangles.
//! - `GNMR` (optional): the preceding piece’s GNM shape controls.
//!   V1 stores archive hash, translation and weights. Before the weights,
//!   v2 inserts the gaze link flag and four head XYZ triples, or v3 inserts
//!   the mirror flag and 64 Body rotation vectors in degrees.
//! - `SDFM` (optional): the preceding piece's editable SDF model.
//!   Version 2 appends XYZ rotation in degrees to each primitive record.
//!   Version 3 uses the version 2 primitive records, then a u32 stroke count.
//!   Each stroke stores a u8 operation (0 add, 1 subtract), f32 radius, u32
//!   point count and that many XYZ f32 points, all little-endian.
//!   `version:u32 resolution:u32 count:u32 vertices:u32 triangles:u32
//!   surface_digest:u8*32`, then
//!   `shape:u8 operation:u8 center:f32*3 size:f32*3` for each primitive.
//!   Shape 0 uses `size.x` for the sphere radius, 1 is a box. Operation
//!   0 adds, 1 subtracts. The digest covers the ordered `PIEC` geometry.
//!   Version 15 adds shape 5, a tapered cylinder with bottom radius, top
//!   radius and height in its three size fields, and permits an empty group list.
//!   Version 16 adds chamfered boxes and filleted or chamfered cylinders.
//!   Version 17 uses bit 2 of the operation byte for chamfer blends.
//!   Version 18 adds spline sweeps with a radius and a counted list of XYZ controls.
//!   Version 19 adds operation 3 for emboss and 8 for engrave. Each
//!   primitive and group stores a model-unit f32 relief amount after the
//!   primitive operation byte or group enabled byte. Bit 2 still selects chamfer.
//!   Version 20 adds operation 9 for Push and uses the same f32 field for
//!   clearance. Version 21 adds operation 10 for Shell, with its wall
//!   thickness in that field. Version 25 adds operand symmetry after the
//!   primitive's local scale or the group's blend width. Its record is
//!   `mode:u8 axis:u8 parameter:u8 width:f32`. Version 26 appends a style
//!   record `flags:u8 rgb:u8*3` for every primitive and group. Flag 1
//!   enables the sRGB swatch and flag 2 selects color-only behavior. A
//!   final flag precedes the optional 32-byte baked-color digest. The
//!   generated surface can be read without this section.
//!   Version 27 appends one array tag per primitive, then per group.
//!   0 = absent, 1 = disabled, 2 = enabled. Each nonzero tag is followed
//!   by count:u8, space:u8 (0 world, 1 local), spacing:f32*3 in XYZ order.
//!   Version 28 uses the same records when expansion needs 17–64 slots.
//!   Version 29 appends a parent byte per group in preorder. Zero means
//!   root, otherwise the value is one plus the enclosing group index.
//!   Version 30 appends one relief edge tag per primitive, then per
//!   group. 0 = absent, 1 = smooth, 2 = chamfer. A nonzero tag is
//!   followed by the requested secondary width as a little-endian f32.
//!   Version 31 appends the mesh smoothing pass count (u8, 1–4).
//!   Version 32 permits zero smoothing passes and appends the continuous
//!   color mode tag (u8, 1). Earlier versions always use legacy weights.
//! - `VDMB` (optional): the captured VDM plane and its target's topology/UV signature.
//! - `TUBX` (optional, since 4.0.0-beta.11): the shape of the tubes in the
//!   **preceding** `TUBE`, in the same order: `count:u32` then per tube
//!   `style:u8` (0 tube, 1 braid) `twist:f32 coil_size:f32 coil_turns:f32
//!   spread:f32 braid_turns:f32 triangles:u32`. Written only when some tube
//!   is twisted, coiled or braided. Such a tube's `TUBE` entry has
//!   `triangles` 0 and its real count is here, so an older reader, which
//!   skips `TUBX`, never matches it and keeps it as ordinary triangles
//!   instead of reopening it as a plain tube.
//! - `TUBC` (optional, since 4.0.0-beta.14): which points of the tubes in
//!   the **preceding** `TUBE` are sharp corners (#258), in the same order:
//!   `count:u32` then per tube `n:u32 sharp:u8*n triangles:u32`, `n` the
//!   tube's point count (0 for a tube without corners). Written only when
//!   some tube has a corner. Such a tube's entries in `TUBE` and `TUBX`
//!   have `triangles` 0 and its real count is here, so an older reader
//!   never reopens it with its corners rounded off.
//! - `TUBP` (optional, since 4.0.0-beta.14): the cross-section shapes of
//!   the tubes in the **preceding** `TUBE`, in the same order: `count:u32`
//!   then per tube `n:u32` (0 for a round tube) `smooth:u8
//!   points:f32*2n triangles:u32`, points in units of the tube's radius.
//!   Written only when some tube has a profile. Such a tube's entries in
//!   `TUBE`, `TUBX` and `TUBC` have `triangles` 0 and its real count is
//!   here, so an older reader never reopens it round.
//! - `TPRC` (optional, since 4.0.0-beta.15): which points of the tubes'
//!   profiles in the **preceding** `TUBP` are sharp corners of a smooth
//!   outline, in the same order and laid out as `TUBC`: `count:u32` then
//!   per tube `n:u32 sharp:u8*n triangles:u32`, `n` the profile's point
//!   count (0 for a tube without such corners). Written only when some
//!   profile has one. Such a tube's entries in the older tube sections have
//!   `triangles` 0, so an older reader never reopens it with the corners
//!   rounded off.
//! - `CURV` (optional, since 3.0.6): a Curve Move curve (RFC 0005) that was
//!   open on the **preceding** `PIEC` when it was saved; the piece itself is
//!   saved without the curve's bend. `n:u32` then `points:f32*6n` (position
//!   and normal), `rest:f32*6n`, `weights:f32*2n` (reach, strength), then
//!   `closed:u8 radius_pt:f32 world_per_pt:f32 strength:f32 falloff:u8
//!   pressure:f32 vertices:u32 triangles:u32`. Older readers skip it, and
//!   the open curve is lost, as it always was.
//! - `SRES` (optional): conflict paint for a preceding STRK group, in checkpoint or saved mesh order.
//! - `SKPT` (optional): the preceding piece’s sculpt checkpoint and imported patch receipts (RFC 0070).
//! - `SACC` (optional): per-stroke indices for a checkpoint’s selective patch receipts.
//! - `SDRF` (optional): a checkpoint’s saved sculpt patch review draft.
//! - `SVRS` (optional): named sculpt checkpoints and their fork snapshots.
//! - `SLVL` (optional): the subdivision level where the checkpoint was captured.
//! - `SKPR` (optional): the same checkpoint data for a piece rebuilt with a different vertex count. Its order is retained for ancestry, not for indexing the rebuilt mesh.
//! - `STRK` (optional, since 4.0.0-beta.9): editable strokes (Living
//!   strokes, RFC 0017) of the **preceding** `PIEC`, each stored as what it
//!   changed, so it can still be faded or removed after reopening. See
//!   `encode_strokes` for the layout. The piece's surface already includes
//!   every stroke, so older readers skip it and open the project as it
//!   looks, with the strokes fixed in place.
//! - `STLV` (optional): native subdivision deltas for the preceding `STRK`,
//!   in stroke order. Each record is `level:u32` (MAX means absent), then
//!   `points:u32 count:u32 (vertex:u32 delta:f32*3)*count` in native-level
//!   order. Earlier readers use the active-level projection in `STRK`.
//! - `STCL` (optional): native signed RGB deltas for the preceding
//!   `STRK`, with the same sparse layout as `STLV`. Earlier readers can
//!   still display the visible paint and read the active-level projection.
//! - `STRI` (optional, since 4.0.0-beta.16): what was drawn for the strokes
//!   of the **preceding** `STRK` (their recipes, RFC 0025), in the same
//!   order: `count:u32` then per stroke `len:u32 bytes:u8*len`, `len` 0 for
//!   a stroke without one. The bytes are an `oxy_sculpt::StrokeRecipe`,
//!   opaque to this crate. Each recipe starts with `OXSR` and its own
//!   version byte (1: an alpha is named and a sample of its raw sample
//!   bits; 2: an alpha is a hash of every pixel quantized to the 16-bit
//!   values `ALPH` stores, and the name is not an identity). A blob that
//!   starts with `OXNR` and one tag byte is not a recipe: it says why the
//!   stroke can't be edited (1 dynamic detail, 2 a mirrored copy or a split
//!   side, 3 a whole-piece tool, 4 a recorded gizmo transform, 5 a patch resolution). Older readers
//!   of `STRI` treat that blob
//!   as a recipe they can't read and keep the stroke without one. The
//!   section layout is unchanged, so a reader that skips unknown sections
//!   still skips `STRI`, and a reader of version 1 recipes still reads them.
//!   A newer recipe version drops that stroke's recipe and keeps the stroke.
//!   Written when some stroke has a recipe or a reason.
//!
//! Readers skip unknown sections, so new data can be added without breaking
//! older versions. A project may contain no `PIEC` sections at all: an empty
//! scene. Older readers reject that file as damaged ("no pieces"). The
//! layout of every existing section is unchanged, so a project that has
//! pieces still opens in older versions. Files are written to a temporary
//! file and renamed into place, so a crash never leaves a half-written project.

mod sculpt_patch;
pub use sculpt_patch::{decode_patch, encode_patch};

use crate::{PieceData, SceneData};
use glam::{Vec2, Vec3};
use oxy_mesh::MeshData;
use oxy_mesh::multires::Multires;
use std::fmt;
use std::io::{self, Write};
use std::path::Path;

pub const MAGIC: &[u8; 8] = b"OXYBRUSH";
pub const VERSION: u32 = 1;
pub const EXTENSION: &str = "oxb";

/// Refuse sections that would decompress to more than this.
const MAX_SECTION_BYTES: u64 = 4 << 30;

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    NotOxb,
    UnsupportedVersion(u32),
    Corrupt(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "I/O error: {e}"),
            Error::NotOxb => write!(f, "not an OxyBrush project file"),
            Error::UnsupportedVersion(v) => {
                write!(f, "project format version {v} is newer than this OxyBrush supports ({VERSION})")
            }
            Error::Corrupt(m) => write!(f, "project file is damaged: {m}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

pub fn encode(scene: &SceneData) -> Vec<u8> {
    let mut sections: Vec<([u8; 4], Vec<u8>)> = Vec::new();
    let meta = format!("app=oxybrush {}\nactive={}\n", env!("CARGO_PKG_VERSION"), scene.active);
    sections.push((*b"META", meta.into_bytes()));
    for p in &scene.pieces {
        sections.push((*b"PIEC", encode_piece(p)));
        if let Some(mr) = &p.multires {
            match mr.base_polygons() {
                Some(base) => {
                    let mut b = encode_multires(mr);
                    encode_base_polygons(&mut b, &base);
                    sections.push((*b"MRCC", b));
                }
                None => sections.push((*b"MRES", encode_multires(mr))),
            }
            if !mr.base_uvs().is_empty() {
                sections.push((*b"MRUV", encode_uvs(mr.base_uvs())));
            }
            let paint = mr.level_paint();
            if paint.iter().any(|p| !p.is_empty()) {
                let mut b = (paint.len() as u32).to_le_bytes().to_vec();
                for level in paint {
                    b.extend_from_slice(&(level.len() as u32).to_le_bytes());
                    for c in level {
                        for x in c.to_array() {
                            b.extend_from_slice(&x.to_le_bytes());
                        }
                    }
                }
                sections.push((*b"MRPT", b));
            }
            let unclamped = mr.unclamped_paint();
            if !unclamped.is_empty() {
                let mut b = (unclamped.len() as u32).to_le_bytes().to_vec();
                for &(vertex, color) in unclamped {
                    b.extend_from_slice(&vertex.to_le_bytes());
                    for c in color.to_array() {
                        b.extend_from_slice(&c.to_le_bytes());
                    }
                }
                sections.push((*b"MRPC", b));
            }
            let smooth = mr.level_smooth();
            if smooth.iter().any(|s| !s) {
                let mut b = (smooth.len() as u32).to_le_bytes().to_vec();
                b.extend(smooth.iter().map(|&s| u8::from(s)));
                sections.push((*b"MRLN", b));
            }
        }
        if let Some(c) = p.symmetry_center {
            let mut b = Vec::with_capacity(12);
            for x in c.to_array() {
                b.extend_from_slice(&x.to_le_bytes());
            }
            sections.push((*b"SYMC", b));
        }
        if let Some(s) = p.symmetry {
            use oxy_mesh::symmetry::Axis;
            let flags = u8::from(s.x) | (u8::from(s.y) << 1) | (u8::from(s.z) << 2);
            let axis = match s.radial_axis {
                Axis::X => 0,
                Axis::Y => 1,
                Axis::Z => 2,
            };
            sections.push((*b"SYMS", vec![flags, s.radial.min(64) as u8, axis]));
        }
        if let Some(map) = &p.vertex_map {
            let mut b = Vec::with_capacity(4 + map.len() * 4);
            b.extend_from_slice(&(map.len() as u32).to_le_bytes());
            for i in map {
                b.extend_from_slice(&i.to_le_bytes());
            }
            sections.push((*b"VMAP", b));
        }
        if let Some(cage) = &p.cage {
            sections.push((*b"CAGE", encode_cage(cage)));
            // Polygons with more than four corners, and face groups, which
            // `CAGE` can't hold (it keeps n-gons as triangles for older
            // versions). Only written when there are any.
            if cage.ngon_count() > 0 || cage.faces.iter().any(|f| f.group != 0) {
                sections.push((*b"PLYC", encode_poly_faces(cage)));
            }
            let pinned: Vec<u32> = (0..cage.positions.len() as u32).filter(|&v| cage.is_pinned(v)).collect();
            if !pinned.is_empty() {
                let mut b = Vec::with_capacity(4 + pinned.len() * 4);
                b.extend_from_slice(&(pinned.len() as u32).to_le_bytes());
                for v in pinned {
                    b.extend_from_slice(&v.to_le_bytes());
                }
                sections.push((*b"PINS", b));
            }
            // Crease weights for smooth subdivision (Poly Edit), if any.
            let creases = cage.live_creases();
            if !creases.is_empty() {
                sections.push((*b"CRSE", encode_creases(&creases)));
            }
        }
        if !p.tubes.is_empty() {
            sections.push((*b"TUBE", encode_tubes(&p.tubes)));
            if p.tubes.iter().any(|t| !t.shape.is_plain()) {
                sections.push((*b"TUBX", encode_tube_shapes(&p.tubes)));
            }
            if p.tubes.iter().any(crate::TubeRecipe::has_corners) {
                sections.push((*b"TUBC", encode_tube_corners(&p.tubes)));
            }
            if p.tubes.iter().any(|t| t.profile.is_some()) {
                sections.push((*b"TUBP", encode_tube_profiles(&p.tubes)));
            }
            if p.tubes.iter().any(|t| t.profile.as_ref().is_some_and(|p| p.has_corners())) {
                sections.push((*b"TPRC", encode_profile_corners(&p.tubes)));
            }
        }
        if let Some(recipe) = p.gnm_recipe.as_ref().filter(|r| r.valid()) {
            sections.push((*b"GNMR", recipe.encode()));
        }
        if let Some(model) = &p.sdf_model {
            sections.push((*b"SDFM", encode_sdf_model(model)));
        }
        if let Some(c) = &p.curve {
            sections.push((*b"CURV", encode_curve(c)));
        }
        if let Some(m) = &p.material {
            sections.push((*b"MATL", m.as_bytes().to_vec()));
        }
        if p.render_material.valid() && p.render_material != Default::default() {
            sections.push((*b"PMAT", encode_render_material(p.render_material)));
        }
        for (slot, texture) in
            [&p.render_textures.base_color, &p.render_textures.metallic_roughness].into_iter().enumerate()
        {
            if let Some(texture) = texture.as_ref().filter(|texture| texture.valid()) {
                let mut raw = Vec::with_capacity(10 + texture.rgb.len());
                raw.extend([1, slot as u8]);
                for side in texture.size {
                    raw.extend(side.to_le_bytes());
                }
                raw.extend(&*texture.rgb);
                sections.push((*b"PTEX", raw));
            }
        }
        if let Some(layers) = p.render_textures.base_color_layers.as_ref().filter(|layers| layers.valid()) {
            sections.push((*b"PLAY", encode_base_color_layers(layers)));
        }
        if p.follows_parent_pose {
            sections.push((*b"RIGF", vec![1]));
        }
        if let Some(rig) = &p.rig {
            let entry = if let Some(stack) = &p.multires {
                rig.encode_levels(stack).map(|data| (*b"RIGM", data))
            } else if p.mesh.positions.is_empty() {
                Some((*b"RIGA", rig.encode()))
            } else {
                let mut raw =
                    oxy_mesh::fur::topology_signature(p.mesh.positions.len(), &p.mesh.triangles).to_le_bytes().to_vec();
                raw.extend(rig.encode());
                Some((*b"RIGG", raw))
            };
            if let Some((tag, data)) = entry {
                sections.push((tag, data));
                if !p.follows_parent_pose
                    && let Some(poses) = rig.encode_pose_library()
                {
                    sections.push((if &tag == b"RIGA" { *b"RPOS" } else { *b"RPSG" }, poses));
                }
            }
        }
        if let Some(coat) = &p.fur {
            let tag = if coat.roots.len() > FUR1_MAX_ROOTS { *b"FUR2" } else { *b"FUR1" };
            sections.push((tag, encode_fur(coat)));
            if let Some(groom) = coat.groom.as_ref().filter(|groom| groom.is_combed()) {
                sections.push((*b"FGR1", encode_groom(groom)));
            }
            if !coat.locks.is_empty() {
                sections.push((*b"FLK1", encode_fur_locks(coat)));
                if coat.locks.iter().any(|lock| !lock.points.is_empty()) {
                    sections.push((*b"FLK2", encode_fur_lock_points(coat)));
                }
                if !coat.styles.is_empty() {
                    sections.push((*b"FST1", encode_fur_styles(coat)));
                }
            }
            if let Some(lengths) = &coat.lengths {
                let mut edited = Vec::with_capacity(8 + lengths.len() * 4);
                edited.extend_from_slice(&coat.topology.to_le_bytes());
                for &length in lengths.iter() {
                    edited.extend_from_slice(&length.to_le_bytes());
                }
                sections.push((*b"FTR1", edited));
            }
            if let Some(source) = &coat.rebind_source {
                sections.push((*b"FRB1", encode_fur_rebind(coat.topology, source)));
            }
        }
        if let Some(colors) = p.fur_colors {
            let mut raw = vec![1];
            raw.extend_from_slice(&colors.root);
            if let Some(tip) = colors.tip {
                raw.extend_from_slice(&tip);
            }
            sections.push((*b"FCL1", raw));
            if colors.center != 50 || colors.spread != 100 {
                sections.push((*b"FCG1", vec![1, colors.center, colors.spread]));
            }
        }
        if p.instancers.iter().any(|ins| ins.settings.place.needs_ins3()) {
            let legacy: Vec<_> = p.instancers.iter().filter(|ins| !ins.settings.place.extended()).cloned().collect();
            if !legacy.is_empty() {
                sections.push((*b"INST", encode_instancers(&legacy)));
            }
            sections.push((*b"INS3", encode_instancers_v3(&p.instancers)));
        } else if p.instancers.iter().any(|ins| ins.settings.place.extended()) {
            let legacy: Vec<_> = p.instancers.iter().filter(|ins| !ins.settings.place.extended()).cloned().collect();
            if !legacy.is_empty() {
                sections.push((*b"INST", encode_instancers(&legacy)));
            }
            sections.push((*b"INS2", encode_instancers(&p.instancers)));
        } else if !p.instancers.is_empty() {
            sections.push((*b"INST", encode_instancers(&p.instancers)));
        }
        if p.instancers.iter().any(|ins| ins.settings.gradient.is_some()) {
            sections.push((*b"ISGR", encode_instance_gradients(&p.instancers)));
        }
        if let Some(parent) = p.parent {
            sections.push((*b"PARN", parent.to_le_bytes().to_vec()));
            if let Some(joint) = p.parent_joint {
                sections.push((*b"JPAR", joint.to_le_bytes().to_vec()));
            }
        }
        if let Some(level) = p.own_level {
            sections.push((*b"LITE", level.to_le_bytes().to_vec()));
        }
        if let Some(a) = &p.spheres {
            sections.push((*b"ARMS", encode_armature(a, 2)));
            if let Some(level) = a.quad_subdivision {
                sections.push((*b"ARQD", vec![level]));
            }
            if let Some(index) = a.generated_mesh {
                sections.push((*b"ARML", index.to_le_bytes().to_vec()));
            }
        }
        if let Some((source, transform)) = p.link {
            let mut b = source.to_le_bytes().to_vec();
            for x in transform.to_cols_array() {
                b.extend(x.to_le_bytes());
            }
            sections.push((*b"LINK", b));
        }
        if let Some(checkpoint) = &p.sculpt_checkpoint
            && checkpoint.valid()
        {
            let tag = if checkpoint.order.len() == p.mesh.positions.len() { *b"SKPT" } else { *b"SKPR" };
            sections.push((tag, sculpt_patch::encode_checkpoint(checkpoint)));
            if let Some(level) = checkpoint.level {
                sections.push((*b"SLVL", level.to_le_bytes().to_vec()));
            }
            if let Some(accepted) = sculpt_patch::encode_accepted(checkpoint) {
                sections.push((*b"SACC", accepted));
            }
            if let Some(draft) = &checkpoint.draft {
                sections.push((*b"SDRF", sculpt_patch::encode_draft(draft)));
            }
            if !checkpoint.versions.is_empty() {
                sections.push((*b"SVRS", sculpt_patch::encode_versions(&checkpoint.versions)));
            }
        }
        if let Some(st) = p.strokes.as_ref().filter(|st| !st.strokes.is_empty() || !st.parts.is_empty()) {
            if !st.strokes.is_empty() {
                sections.push((*b"STRK", encode_strokes(st)));
                for group in &st.groups {
                    if let Some(resolution) = &group.resolution {
                        sections.push((*b"SRES", sculpt_patch::encode_resolution(group.id, resolution)));
                    }
                }
                if st.strokes.iter().any(|s| s.native.is_some()) {
                    sections.push((*b"STLV", encode_native_strokes(st.strokes.iter().map(|s| s.native.as_ref()))));
                }
                if st.strokes.iter().any(|s| s.native_color.is_some()) {
                    sections
                        .push((*b"STCL", encode_native_strokes(st.strokes.iter().map(|s| s.native_color.as_ref()))));
                }
                if st.strokes.iter().any(|s| !s.recipe.is_empty()) {
                    sections.push((*b"STRI", encode_stroke_recipes(st)));
                }
            }
            if !st.parts.is_empty() {
                sections.push((*b"PART", encode_placed_parts(&st.parts)));
            }
        }
        if !p.mesh.uv.is_empty() && p.mesh.uv.len() == p.mesh.triangles.len() {
            sections.push((*b"UVCO", encode_uvs(&p.mesh.uv)));
            if !p.mesh.uv_pins.is_empty() {
                sections.push((*b"UVPN", encode_uv_pins(&p.mesh.uv_pins)));
            }
        }
        if p.multires.is_none() && !p.mesh.uv_seams.is_empty() {
            sections.push((*b"UVSM", encode_uv_seams(&p.mesh.uv_seams)));
        }
        if let Some(polys) = p.polygons.as_ref().filter(|_| p.multires.is_none()) {
            sections.push((*b"POLY", encode_polygons(polys)));
        }
        if !p.mesh.color.is_empty() {
            let mut b = Vec::with_capacity(4 + p.mesh.color.len() * 12);
            b.extend_from_slice(&(p.mesh.color.len() as u32).to_le_bytes());
            for c in &p.mesh.color {
                for x in c.to_array() {
                    b.extend_from_slice(&x.to_le_bytes());
                }
            }
            sections.push((*b"VCOL", b));
        }
    }

    for a in &scene.alphas {
        let mut b = Vec::with_capacity(12 + a.name.len() + a.data.len() * 2);
        b.extend_from_slice(&(a.name.len() as u32).to_le_bytes());
        b.extend_from_slice(a.name.as_bytes());
        b.extend_from_slice(&a.size.to_le_bytes());
        for v in &a.data {
            b.extend_from_slice(&v.to_le_bytes());
        }
        sections.push((*b"ALPH", b));
    }

    for reference in &scene.references {
        let p = &reference.placement;
        let name: String = p.name.chars().take(256).collect();
        let mut raw = Vec::new();
        raw.push(1);
        raw.push(crate::ReferenceAxis::ALL.iter().position(|&a| a == p.axis).unwrap_or(0) as u8);
        raw.push(
            u8::from(p.visible)
                | u8::from(p.all_views) << 1
                | u8::from(p.overlay) << 2
                | (p.quarter_turns & 3) << 3
                | u8::from(p.flip_horizontal) << 5
                | u8::from(p.flip_vertical) << 6,
        );
        raw.extend_from_slice(&(name.len() as u32).to_le_bytes());
        raw.extend_from_slice(name.as_bytes());
        for dim in reference.size {
            raw.extend_from_slice(&dim.to_le_bytes());
        }
        for value in [p.center.x, p.center.y, p.center.z, p.width, p.opacity] {
            raw.extend_from_slice(&value.to_le_bytes());
        }
        raw.extend_from_slice(&reference.pixels);
        sections.push((*b"REFI", raw));
        if p.fine_rotation.is_finite() && p.fine_rotation != 0.0 {
            sections.push((*b"RROT", p.fine_rotation.to_le_bytes().to_vec()));
        }
    }

    if let Some(splat) = &scene.splat_reference {
        sections.push((*b"SPLT", encode_splat(splat)));
        if let Some(binding) = &splat.binding {
            sections.push((*b"SPBD", encode_splat_binding(binding)));
        }
    }
    if let Some(base) = &scene.vdm_base
        && scene.pieces.get(base.piece as usize).is_some_and(|piece| base.matches(&piece.mesh))
    {
        sections.push((*b"VDMB", encode_vdm_base(base)));
    }
    if let Some(raw) = scene.live_boolean.as_ref().and_then(|setup| setup.encode(scene.pieces.len())) {
        sections.push((*b"LBOL", raw));
    }
    if let Some(morph) = &scene.oxymorph {
        sections.push((*b"OMPH", encode_morph(morph)));
    }
    if let Some(viewport) = scene.viewport.filter(|viewport| viewport.valid()) {
        sections.push((*b"VIEW", encode_viewport(viewport)));
    }
    if let Some(colors) = encode_matcap_colors(scene) {
        sections.push((*b"MCOL", colors));
    }
    if let Some(appearance) = scene.viewport_appearance.as_ref().filter(|appearance| appearance.valid()) {
        sections.push((*b"VAPP", encode_viewport_appearance(appearance)));
    }
    if !scene.cameras.shots.is_empty() {
        sections.push((*b"CAMR", encode_cameras(&scene.cameras)));
        let viewport_lit: Vec<_> = scene
            .cameras
            .shots
            .iter()
            .filter(|shot| shot.use_viewport_lights)
            .flat_map(|shot| shot.id.to_le_bytes())
            .collect();
        if !viewport_lit.is_empty() {
            sections.push((*b"PLIT", viewport_lit));
        }
    }

    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(sections.len() as u32).to_le_bytes());
    for (tag, raw) in sections {
        let packed = lz4_flex::block::compress(&raw);
        out.extend_from_slice(&tag);
        out.extend_from_slice(&(raw.len() as u64).to_le_bytes());
        out.extend_from_slice(&(packed.len() as u64).to_le_bytes());
        out.extend_from_slice(&crc32fast::hash(&raw).to_le_bytes());
        out.extend_from_slice(&packed);
    }
    out
}

fn encode_piece(p: &PieceData) -> Vec<u8> {
    let m = &p.mesh;
    let (v, t) = (m.positions.len(), m.triangles.len());
    let mut b = Vec::with_capacity(16 + p.name.len() + v * 16 + t * 17);
    b.extend_from_slice(&(p.name.len() as u32).to_le_bytes());
    b.extend_from_slice(p.name.as_bytes());
    b.push(u8::from(p.visible));
    b.extend_from_slice(&(v as u32).to_le_bytes());
    b.extend_from_slice(&(t as u32).to_le_bytes());
    for q in &m.positions {
        for c in q.to_array() {
            b.extend_from_slice(&c.to_le_bytes());
        }
    }
    for tri in &m.triangles {
        for i in tri {
            b.extend_from_slice(&i.to_le_bytes());
        }
    }
    for i in 0..v {
        b.extend_from_slice(&m.mask.get(i).copied().unwrap_or(0.0).to_le_bytes());
    }
    for i in 0..t {
        b.extend_from_slice(&m.groups.get(i).copied().unwrap_or(0).to_le_bytes());
    }
    for i in 0..t {
        b.push(u8::from(m.hidden.get(i).copied().unwrap_or(false)));
    }
    b
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).filter(|&e| e <= self.data.len()).ok_or_else(truncated)?;
        let s = &self.data[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().expect("4 bytes")))
    }

    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().expect("8 bytes")))
    }

    fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_le_bytes(self.take(4)?.try_into().expect("4 bytes")))
    }

    fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    /// Ensure `count` items of `size` bytes can exist before allocating.
    fn check(&self, count: usize, size: usize) -> Result<()> {
        if count.checked_mul(size).is_none_or(|n| n > self.remaining()) { Err(truncated()) } else { Ok(()) }
    }
}

const RENDER_MATERIAL_BYTES: usize = 17;

/// PMAT v1: version byte, three sRGB bytes, and little-endian f32
/// roughness, metallic and emission, then flags (bit 0: use viewport glass).
fn encode_render_material(material: oxy_mesh::render_material::RenderMaterial) -> Vec<u8> {
    let mut raw = Vec::with_capacity(RENDER_MATERIAL_BYTES);
    raw.push(1);
    raw.extend(material.base_color);
    for value in [material.roughness, material.metallic, material.emission] {
        raw.extend(value.to_le_bytes());
    }
    raw.push(u8::from(material.use_viewport_glass));
    raw
}

fn decode_render_material(data: &[u8]) -> Option<oxy_mesh::render_material::RenderMaterial> {
    if data.len() != RENDER_MATERIAL_BYTES || data[0] != 1 || data[16] & !1 != 0 {
        return None;
    }
    let mut r = Reader { data, pos: 4 };
    let material = oxy_mesh::render_material::RenderMaterial {
        base_color: data[1..4].try_into().ok()?,
        roughness: r.f32().ok()?,
        metallic: r.f32().ok()?,
        emission: r.f32().ok()?,
        use_viewport_glass: data[16] & 1 != 0,
    };
    material.valid().then_some(material)
}

/// PTEX v1: version, slot (0 sRGB color or 1 linear metallic-roughness),
/// then LE width and height and tightly packed top-left RGB8.
fn decode_render_texture(data: &[u8]) -> Option<(u8, oxy_mesh::render_material::RenderTexture)> {
    use oxy_mesh::render_material::RenderTexture;
    let mut r = Reader { data, pos: 0 };
    if r.u8().ok()? != 1 {
        return None;
    }
    let slot = r.u8().ok()?;
    let size = [r.u32().ok()?, r.u32().ok()?];
    if slot > 1 || r.remaining() != RenderTexture::byte_count(size)? {
        return None;
    }
    let rgb = r.take(r.remaining()).ok()?.into();
    Some((slot, RenderTexture { size, rgb }))
}

/// PLAY v1: version, width/height LE u32, base flag, selected layer index,
/// count, optional base RGB8, then each layer's kind, visibility, opacity
/// percent and RGB8 fill or top-left RGBA8 paint pixels.
/// PLAY v2 adds a mask presence byte after each layer's source, followed
/// by top-left coverage bytes when present.
/// PLAY v3 also recognizes kind 2, a Paint source baked from vertex color.
/// PLAY v4 adds the material base (two linear values, optional factor map)
/// before the layers, then a color flag and optional linear channels after each mask.
/// PTEX retains the flattened maps for readers without editable layer support.
fn encode_base_color_layers(stack: &oxy_mesh::render_material::BaseColorLayers) -> Vec<u8> {
    use oxy_mesh::render_material::{BaseColorLayerSource, MaterialLayerSource};
    let version = if stack.material_base.is_some() || stack.layers.iter().any(|layer| !layer.color_enabled) {
        4
    } else if stack.has_vertex_color_bake() {
        3
    } else if stack.layers.iter().any(|layer| layer.mask.is_some()) {
        2
    } else {
        1
    };
    let layer_header = if version >= 2 { 4 } else { 3 };
    let mut raw = Vec::with_capacity(12 + stack.layers.len() * layer_header + stack.bytes());
    raw.push(version);
    for side in stack.size {
        raw.extend(side.to_le_bytes());
    }
    raw.extend([u8::from(stack.base.is_some()), stack.selected as u8, stack.layers.len() as u8]);
    if let Some(base) = &stack.base {
        raw.extend_from_slice(&base.rgb);
    }
    if version >= 4 {
        raw.push(u8::from(stack.material_base.is_some()));
        if let Some(base) = &stack.material_base {
            raw.extend(base.values);
            raw.push(u8::from(base.map.is_some()));
            if let Some(map) = &base.map {
                for side in map.size {
                    raw.extend(side.to_le_bytes());
                }
                raw.extend_from_slice(&map.rgb);
            }
        }
    }
    for layer in &stack.layers {
        let visible = u8::from(layer.visible);
        match &layer.source {
            BaseColorLayerSource::Paint(rgba) => {
                raw.extend([if layer.from_vertex_color { 2 } else { 0 }, visible, layer.opacity]);
                raw.extend_from_slice(rgba);
            }
            BaseColorLayerSource::Fill(rgb) => {
                raw.extend([1, visible, layer.opacity]);
                raw.extend(rgb);
            }
        }
        if version >= 2 {
            raw.push(u8::from(layer.mask.is_some()));
            if let Some(mask) = &layer.mask {
                raw.extend_from_slice(mask);
            }
        }
        if version >= 4 {
            raw.push(u8::from(layer.color_enabled));
            for source in &layer.material {
                raw.push(u8::from(source.is_some()));
                match source {
                    None => {}
                    Some(MaterialLayerSource::Paint(pixels)) => raw.extend_from_slice(pixels),
                    Some(MaterialLayerSource::Fill(value)) => raw.push(*value),
                }
            }
        }
    }
    raw
}

fn decode_base_color_layers(data: &[u8]) -> Option<oxy_mesh::render_material::BaseColorLayers> {
    use oxy_mesh::render_material::{
        BaseColorLayer, BaseColorLayerSource, BaseColorLayers, MAX_BASE_COLOR_LAYERS, MaterialLayerBase,
        MaterialLayerSource, RenderTexture,
    };
    let mut r = Reader { data, pos: 0 };
    let version = r.u8().ok()?;
    if !(1..=4).contains(&version) {
        return None;
    }
    let size = [r.u32().ok()?, r.u32().ok()?];
    let len = RenderTexture::byte_count(size)?;
    let has_base = r.u8().ok()?;
    let selected = r.u8().ok()? as usize;
    let count = r.u8().ok()? as usize;
    if has_base > 1 || count > MAX_BASE_COLOR_LAYERS || selected >= count {
        return None;
    }
    let base = if has_base == 1 { Some(RenderTexture { size, rgb: r.take(len).ok()?.into() }) } else { None };
    let mut stack = BaseColorLayers::new(size, base);
    if version >= 4 {
        stack.material_base = match r.u8().ok()? {
            0 => None,
            1 => {
                let values = r.take(2).ok()?.try_into().ok()?;
                let map = match r.u8().ok()? {
                    0 => None,
                    1 => {
                        let size = [r.u32().ok()?, r.u32().ok()?];
                        Some(RenderTexture { size, rgb: r.take(RenderTexture::byte_count(size)?).ok()?.into() })
                    }
                    _ => return None,
                };
                Some(MaterialLayerBase { values, map })
            }
            _ => return None,
        };
    }
    for _ in 0..count {
        let kind = r.u8().ok()?;
        let visible = r.u8().ok()?;
        let opacity = r.u8().ok()?;
        if visible > 1 || opacity > 100 {
            return None;
        }
        let from_vertex_color = kind == 2 && version >= 3;
        let source = match kind {
            0 | 2 if kind == 0 || from_vertex_color => BaseColorLayerSource::Paint(r.take(len / 3 * 4).ok()?.into()),
            1 => BaseColorLayerSource::Fill(r.take(3).ok()?.try_into().ok()?),
            _ => return None,
        };
        let mask = if version >= 2 {
            match r.u8().ok()? {
                0 => None,
                1 => Some(r.take(len / 3).ok()?.into()),
                _ => return None,
            }
        } else {
            None
        };
        let mut material = [None, None];
        let mut color_enabled = true;
        if version >= 4 {
            color_enabled = match r.u8().ok()? {
                0 => false,
                1 => true,
                _ => return None,
            };
            for channel in &mut material {
                *channel = match r.u8().ok()? {
                    0 => None,
                    1 => Some(match source {
                        BaseColorLayerSource::Paint(_) => MaterialLayerSource::Paint(r.take(len / 3 * 2).ok()?.into()),
                        BaseColorLayerSource::Fill(_) => MaterialLayerSource::Fill(r.u8().ok()?),
                    }),
                    _ => return None,
                };
            }
        }
        stack.layers.push(BaseColorLayer {
            visible: visible == 1,
            opacity,
            source,
            from_vertex_color,
            mask,
            color_enabled,
            material,
        });
    }
    stack.selected = selected;
    (r.remaining() == 0 && stack.valid()).then_some(stack)
}

/// VIEW v1: u32 version, u8 layout (off/left-right/top-bottom), u8 active
/// pane, f32 divider, then two cameras in pane order. Each camera is eight
/// f32 values (target xyz, distance, yaw, pitch, roll, vertical field of
/// view), followed by a u8 orthographic flag. Angles are in radians.
fn encode_viewport(viewport: crate::viewport::SavedViewport) -> Vec<u8> {
    use crate::viewport::SplitLayout;
    let mut b = Vec::with_capacity(crate::viewport::SavedViewport::BYTES);
    b.extend_from_slice(&1u32.to_le_bytes());
    b.push(match viewport.split {
        SplitLayout::Off => 0,
        SplitLayout::LeftRight => 1,
        SplitLayout::TopBottom => 2,
    });
    b.push(viewport.active_pane);
    b.extend_from_slice(&viewport.divider.to_le_bytes());
    for camera in viewport.cameras {
        for value in camera.target.to_array().into_iter().chain([
            camera.distance,
            camera.yaw,
            camera.pitch,
            camera.roll,
            camera.fov_y,
        ]) {
            b.extend_from_slice(&value.to_le_bytes());
        }
        b.push(u8::from(camera.orthographic));
    }
    b
}

fn decode_viewport(raw: &[u8]) -> Result<Option<crate::viewport::SavedViewport>> {
    use crate::viewport::{SavedViewport, SplitLayout, ViewportCamera};

    let mut r = Reader { data: raw, pos: 0 };
    if r.u32()? != 1 {
        return Ok(None);
    }
    let split = match r.u8()? {
        0 => SplitLayout::Off,
        1 => SplitLayout::LeftRight,
        2 => SplitLayout::TopBottom,
        _ => return Ok(None),
    };
    let active_pane = r.u8()?;
    let divider = r.f32()?;
    let mut read_camera = || -> Result<ViewportCamera> {
        Ok(ViewportCamera {
            target: Vec3::new(r.f32()?, r.f32()?, r.f32()?),
            distance: r.f32()?,
            yaw: r.f32()?,
            pitch: r.f32()?,
            roll: r.f32()?,
            fov_y: r.f32()?,
            orthographic: match r.u8()? {
                0 => false,
                1 => true,
                _ => return Err(Error::Corrupt("invalid viewport camera projection".into())),
            },
        })
    };
    let viewport = SavedViewport { cameras: [read_camera()?, read_camera()?], split, divider, active_pane };
    Ok((r.remaining() == 0 && viewport.valid()).then_some(viewport))
}

const MATCAP_COLOR_HEADER: usize = 4 + 5 + 4;
const MATCAP_COLOR_PIECE: usize = 4 + 5;

/// MCOL v1: version, scene RGB and u16 brightness, count, then indexed piece colors.
fn encode_matcap_colors(scene: &SceneData) -> Option<Vec<u8>> {
    use crate::viewport::MatcapColor;
    let scene_color = if scene.matcap_color.valid() { scene.matcap_color } else { MatcapColor::default() };
    let pieces: Vec<_> = scene
        .pieces
        .iter()
        .enumerate()
        .filter_map(|(index, piece)| {
            let color = piece.matcap_color.filter(|color| color.valid())?;
            Some((index as u32, color))
        })
        .collect();
    if scene_color == MatcapColor::default() && pieces.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(MATCAP_COLOR_HEADER + MATCAP_COLOR_PIECE * pieces.len());
    let write_color = |out: &mut Vec<u8>, color: MatcapColor| {
        out.extend_from_slice(&color.tint);
        out.extend_from_slice(&color.brightness.to_le_bytes());
    };
    out.extend_from_slice(&1u32.to_le_bytes());
    write_color(&mut out, scene_color);
    out.extend_from_slice(&(pieces.len() as u32).to_le_bytes());
    for (index, color) in pieces {
        out.extend_from_slice(&index.to_le_bytes());
        write_color(&mut out, color);
    }
    Some(out)
}

fn decode_matcap_colors(raw: &[u8], scene: &mut SceneData) -> Result<()> {
    use crate::viewport::MatcapColor;
    let read_color = |r: &mut Reader<'_>| -> Result<MatcapColor> {
        let tint = [r.u8()?, r.u8()?, r.u8()?];
        let brightness = u16::from_le_bytes([r.u8()?, r.u8()?]);
        let color = MatcapColor { tint, brightness };
        if !color.valid() {
            return Err(Error::Corrupt("invalid Matcap brightness".into()));
        }
        Ok(color)
    };
    let mut r = Reader { data: raw, pos: 0 };
    if r.u32()? != 1 {
        return Err(Error::Corrupt("unsupported Matcap color version".into()));
    }
    let scene_color = read_color(&mut r)?;
    let count = r.u32()? as usize;
    if count > scene.pieces.len() || r.remaining() != count * MATCAP_COLOR_PIECE {
        return Err(Error::Corrupt("invalid Matcap color count".into()));
    }
    let mut colors = Vec::with_capacity(count);
    for _ in 0..count {
        let index = r.u32()? as usize;
        if index >= scene.pieces.len() || colors.last().is_some_and(|&(last, _)| index <= last) {
            return Err(Error::Corrupt("invalid Matcap color piece index".into()));
        }
        colors.push((index, read_color(&mut r)?));
    }
    scene.matcap_color = scene_color;
    for (index, color) in colors {
        scene.pieces[index].matcap_color = Some(color);
    }
    Ok(())
}

/// VAPP v1: u32 version and u32 display flags, followed by the colors,
/// shading scalars, and length-prefixed UTF-8 keys and light rig below.
fn encode_viewport_appearance(look: &crate::viewport::SavedAppearance) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&1u32.to_le_bytes());
    let flags = [
        look.anti_aliasing,
        look.flat_shading,
        look.backface_culling,
        look.wireframe,
        look.xray,
        look.floor_grid,
        look.show_vertex_color,
        look.show_mask,
        look.show_groups,
    ]
    .into_iter()
    .enumerate()
    .fold(0u32, |flags, (bit, on)| flags | (u32::from(on) << bit));
    b.extend_from_slice(&flags.to_le_bytes());
    for value in look.background.into_iter().chain(look.background_center).chain(look.wireframe_color) {
        b.extend_from_slice(&value.to_le_bytes());
    }
    for value in look.inactive_color.into_iter().chain(look.shading_restore).chain([
        look.ambient_occlusion,
        look.cavity,
        look.hard_edge_angle,
        look.wireframe_opacity,
        look.xray_opacity,
        look.inactive_strength,
    ]) {
        b.extend_from_slice(&value.to_le_bytes());
    }
    for text in
        [&look.matcap, &look.custom_matcap, &look.background_style, &look.inactive_look, &look.xray_scope, &look.lights]
    {
        b.extend_from_slice(&(text.len() as u32).to_le_bytes());
        b.extend_from_slice(text.as_bytes());
    }
    b
}

fn decode_viewport_appearance(raw: &[u8]) -> Result<Option<crate::viewport::SavedAppearance>> {
    use crate::viewport::SavedAppearance;
    let mut r = Reader { data: raw, pos: 0 };
    if r.u32()? != 1 {
        return Ok(None);
    }
    let flags = r.u32()?;
    if flags >= (1 << 9) {
        return Ok(None);
    }
    let on = |bit: u32| flags & (1 << bit) != 0;
    let mut rgb = || -> Result<[f64; 3]> {
        let mut color = [0.0; 3];
        for value in &mut color {
            *value = f64::from_bits(r.u64()?);
        }
        Ok(color)
    };
    let background = rgb()?;
    let background_center = rgb()?;
    let wireframe_color = rgb()?;
    let inactive_color = [r.f32()?, r.f32()?, r.f32()?];
    let shading_restore = [r.f32()?, r.f32()?];
    let ambient_occlusion = r.f32()?;
    let cavity = r.f32()?;
    let hard_edge_angle = r.f32()?;
    let wireframe_opacity = r.f32()?;
    let xray_opacity = r.f32()?;
    let inactive_strength = r.f32()?;
    let mut string = |limit: usize| -> Result<String> {
        let len = r.u32()? as usize;
        if len > limit {
            return Err(Error::Corrupt("viewport appearance text too large".into()));
        }
        std::str::from_utf8(r.take(len)?)
            .map(str::to_owned)
            .map_err(|_| Error::Corrupt("invalid viewport appearance text".into()))
    };
    let look = SavedAppearance {
        matcap: string(SavedAppearance::MAX_KEY_BYTES)?,
        custom_matcap: string(SavedAppearance::MAX_KEY_BYTES)?,
        background_style: string(SavedAppearance::MAX_KEY_BYTES)?,
        inactive_look: string(SavedAppearance::MAX_KEY_BYTES)?,
        xray_scope: string(SavedAppearance::MAX_KEY_BYTES)?,
        lights: string(SavedAppearance::MAX_LIGHT_BYTES)?,
        background,
        background_center,
        wireframe_color,
        inactive_color,
        ambient_occlusion,
        cavity,
        shading_restore,
        hard_edge_angle,
        wireframe_opacity,
        xray_opacity,
        inactive_strength,
        anti_aliasing: on(0),
        flat_shading: on(1),
        backface_culling: on(2),
        wireframe: on(3),
        xray: on(4),
        floor_grid: on(5),
        show_vertex_color: on(6),
        show_mask: on(7),
        show_groups: on(8),
    };
    Ok((r.remaining() == 0 && look.valid()).then_some(look))
}

/// CAMR v1: version, selected id (0 for none), and camera count as u32.
/// Each record has id, UTF-8 name length/name, output width/height, and a
/// flag byte (bit 0 orthographic, bit 1 depth of field). The remaining
/// fields are f32 in the order below, with angles in radians.
fn encode_cameras(cameras: &crate::cameras::ShotCameras) -> Vec<u8> {
    let mut b = Vec::new();
    for v in [1, cameras.selected.unwrap_or(0), cameras.shots.len() as u32] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    for shot in &cameras.shots {
        b.extend_from_slice(&shot.id.to_le_bytes());
        b.extend_from_slice(&(shot.name.len() as u32).to_le_bytes());
        b.extend_from_slice(shot.name.as_bytes());
        for side in shot.output {
            b.extend_from_slice(&side.to_le_bytes());
        }
        b.push(u8::from(shot.orthographic) | (u8::from(shot.depth_of_field) << 1));
        for v in [
            shot.target.x,
            shot.target.y,
            shot.target.z,
            shot.distance,
            shot.yaw,
            shot.pitch,
            shot.roll,
            shot.focal_mm,
            shot.ortho_height,
            shot.focus_depth,
            shot.f_number,
            shot.exposure,
            shot.scene_unit_mm,
        ] {
            b.extend_from_slice(&v.to_le_bytes());
        }
    }
    b
}

fn decode_cameras(data: &[u8]) -> Option<crate::cameras::ShotCameras> {
    use crate::cameras::{MAX_SHOT_NAME, MAX_SHOTS, Shot, ShotCameras};

    let mut r = Reader { data, pos: 0 };
    if r.u32().ok()? != 1 {
        return None;
    }
    let selected = r.u32().ok()?;
    let count = r.u32().ok()? as usize;
    if count > MAX_SHOTS {
        return None;
    }
    let mut shots = Vec::with_capacity(count);
    for _ in 0..count {
        let id = r.u32().ok()?;
        let len = r.u32().ok()? as usize;
        if len > MAX_SHOT_NAME {
            return None;
        }
        let name = std::str::from_utf8(r.take(len).ok()?).ok()?.to_owned();
        let output = [r.u32().ok()?, r.u32().ok()?];
        let flags = r.u8().ok()?;
        if flags & !3 != 0 {
            return None;
        }
        shots.push(Shot {
            id,
            name,
            output,
            orthographic: flags & 1 != 0,
            depth_of_field: flags & 2 != 0,
            target: Vec3::new(r.f32().ok()?, r.f32().ok()?, r.f32().ok()?),
            distance: r.f32().ok()?,
            yaw: r.f32().ok()?,
            pitch: r.f32().ok()?,
            roll: r.f32().ok()?,
            focal_mm: r.f32().ok()?,
            ortho_height: r.f32().ok()?,
            focus_depth: r.f32().ok()?,
            f_number: r.f32().ok()?,
            exposure: r.f32().ok()?,
            scene_unit_mm: r.f32().ok()?,
            use_viewport_lights: false,
        });
    }
    let cameras = ShotCameras { shots, selected: (selected != 0).then_some(selected) };
    (r.remaining() == 0 && cameras.valid()).then_some(cameras)
}

/// The `ARMS` section (see the module docs).
fn encode_armature(a: &crate::ArmatureRecipe, version: u32) -> Vec<u8> {
    let spheres = &a.armature.spheres;
    let mut b = Vec::with_capacity(41 + spheres.len() * 24);
    let u = |b: &mut Vec<u8>, x: u32| b.extend_from_slice(&x.to_le_bytes());
    let f = |b: &mut Vec<u8>, x: f32| b.extend_from_slice(&x.to_le_bytes());
    u(&mut b, version);
    u(&mut b, a.resolution);
    f(&mut b, a.blend);
    u(&mut b, a.triangles);
    for x in a.fingerprint.to_array() {
        f(&mut b, x);
    }
    b.push(a.armature.mirror.is_some() as u8);
    f(&mut b, a.armature.mirror.unwrap_or(0.0));
    u(&mut b, spheres.len() as u32);
    for s in spheres {
        for x in s.center.to_array() {
            f(&mut b, x);
        }
        f(&mut b, s.radius);
        u(&mut b, s.parent.unwrap_or(u32::MAX));
        u(&mut b, s.twin.unwrap_or(u32::MAX));
    }
    b
}

/// RETURNS: the version (1: the spheres a piece's mesh was made from; 2:
/// the piece is the spheres) and the recipe; None for a version this
/// reader doesn't know.
/// A malformed tree (see [`oxy_mesh::armature::Armature::is_valid`]) is an
/// error.
fn decode_armature(raw: &[u8]) -> Result<Option<(u32, crate::ArmatureRecipe)>> {
    use oxy_mesh::armature::{Armature, Sphere};
    let mut r = Reader { data: raw, pos: 0 };
    let version = r.u32()?;
    if !(1..=2).contains(&version) {
        return Ok(None);
    }
    let resolution = r.u32()?;
    let blend = r.f32()?;
    let triangles = r.u32()?;
    let fingerprint = Vec3::new(r.f32()?, r.f32()?, r.f32()?);
    let mirrored = r.u8()? != 0;
    let mirror_x = r.f32()?;
    let count = r.u32()? as usize;
    r.check(count, 24)?;
    let opt = |x: u32| (x != u32::MAX).then_some(x);
    let mut spheres = Vec::with_capacity(count);
    for _ in 0..count {
        let center = Vec3::new(r.f32()?, r.f32()?, r.f32()?);
        let radius = r.f32()?;
        let parent = opt(r.u32()?);
        let twin = opt(r.u32()?);
        spheres.push(Sphere { center, radius, parent, twin });
    }
    let armature = Armature { spheres, mirror: (mirrored && mirror_x.is_finite()).then_some(mirror_x) };
    if !armature.is_valid() || !blend.is_finite() {
        return Err(Error::Corrupt("malformed OxySpheres armature".into()));
    }
    Ok(Some((
        version,
        crate::ArmatureRecipe {
            armature,
            resolution,
            blend,
            triangles,
            fingerprint,
            generated_mesh: None,
            quad_subdivision: None,
        },
    )))
}

fn truncated() -> Error {
    Error::Corrupt("unexpected end of data".into())
}

// OMPH v1: version, view, paint-map flag, brush (u8 each); A and B
// piece indices (u32); mix, radius, strength (f32); target xyz, distance,
// yaw, pitch, fov (f32); orthographic (u8); vertex count (u32)
// followed by B's vertex index and two f32 pins per saved vertex of A.
// OMPH v2 adds a flags byte after the vertex count (paint=1, material=2,
// projected=4). Projected entries hold three u32 face vertices and three
// f32 barycentric weights in place of the single u32 B vertex index.
const MORPH_HEADER_BYTES: usize = 57;
const MORPH_VERTEX_BYTES: usize = 12;
const MORPH_PROJECTED_BYTES: usize = 32;
const MAX_MORPH_VERTICES: usize = crate::MORPH_MAX_TRIANGLES * 3;

// Version 1: version:u32, saved piece index:u32, signature:u64,
// point count:u32, followed by the plane positions (XYZ f32).
const VDM_HEADER_BYTES: usize = 20;

fn encode_vdm_base(base: &crate::vdm::SavedVdmBase) -> Vec<u8> {
    let mut out = Vec::with_capacity(VDM_HEADER_BYTES + 12 * base.positions.len());
    out.extend(1u32.to_le_bytes());
    out.extend(base.piece.to_le_bytes());
    out.extend(base.signature.to_le_bytes());
    out.extend((base.positions.len() as u32).to_le_bytes());
    for position in &base.positions {
        for value in position.to_array() {
            out.extend(value.to_le_bytes());
        }
    }
    out
}

fn decode_vdm_base(raw: &[u8]) -> Option<crate::vdm::SavedVdmBase> {
    let mut r = Reader { data: raw, pos: 0 };
    if r.u32().ok()? != 1 {
        return None;
    }
    let piece = r.u32().ok()?;
    let signature = r.u64().ok()?;
    let count = r.u32().ok()? as usize;
    if count == 0 || count > crate::vdm::MAX_VDM_PLANE_SIZE || raw.len() != VDM_HEADER_BYTES + count * 12 {
        return None;
    }
    let mut positions = Vec::with_capacity(count);
    for _ in 0..count {
        let p = Vec3::new(r.f32().ok()?, r.f32().ok()?, r.f32().ok()?);
        if !p.is_finite() {
            return None;
        }
        positions.push(p);
    }
    Some(crate::vdm::SavedVdmBase { piece, signature, positions })
}

fn encode_morph(morph: &crate::SavedMorph) -> Vec<u8> {
    use crate::{MorphBinding, MorphView};
    use oxy_mesh::morph::MixBrush;
    let view = match morph.view {
        MorphView::Sources => 0,
        MorphView::Preview => 1,
        MorphView::CompareA => 2,
        MorphView::CompareMix => 3,
        MorphView::CompareB => 4,
    };
    let brush = match morph.brush {
        None => 0,
        Some(MixBrush::KeepA) => 1,
        Some(MixBrush::KeepB) => 2,
        Some(MixBrush::Erase) => 3,
    };
    let projected = matches!(morph.binding, MorphBinding::Projected(_));
    let flags = u8::from(morph.blend_paint) | u8::from(morph.blend_material) << 1 | u8::from(projected) << 2;
    let version = if flags == 0 && morph.weights.len() <= 600_000 { 1 } else { 2 };
    let mut raw = vec![version, view, u8::from(morph.show_map), brush];
    raw.extend_from_slice(&morph.a.to_le_bytes());
    raw.extend_from_slice(&morph.b.to_le_bytes());
    for value in [morph.mix, morph.radius, morph.strength] {
        raw.extend_from_slice(&value.to_le_bytes());
    }
    let c = morph.camera;
    for value in c.target.to_array().into_iter().chain([c.distance, c.yaw, c.pitch, c.fov_y]) {
        raw.extend_from_slice(&value.to_le_bytes());
    }
    raw.push(u8::from(c.orthographic));
    raw.extend_from_slice(&(morph.weights.len() as u32).to_le_bytes());
    if version == 2 {
        raw.push(flags);
    }
    for (i, &weight) in morph.weights.iter().enumerate() {
        match &morph.binding {
            MorphBinding::Exact(indices) => raw.extend_from_slice(&indices[i].to_le_bytes()),
            MorphBinding::Projected(samples) => {
                for v in samples[i].vertices {
                    raw.extend_from_slice(&v.to_le_bytes());
                }
                for v in samples[i].bary.to_array() {
                    raw.extend_from_slice(&v.to_le_bytes());
                }
            }
        }
        for pin in weight.pins() {
            raw.extend_from_slice(&pin.to_le_bytes());
        }
    }
    raw
}

fn decode_morph(raw: &[u8]) -> Option<crate::SavedMorph> {
    use crate::{MorphBinding, MorphView};
    use oxy_mesh::morph::{MixBrush, MixWeight, SurfacePoint};
    let mut r = Reader { data: raw, pos: 0 };
    let version = r.u8().ok()?;
    if !matches!(version, 1 | 2) {
        return None;
    }
    let view = match r.u8().ok()? {
        0 => MorphView::Sources,
        1 => MorphView::Preview,
        2 => MorphView::CompareA,
        3 => MorphView::CompareMix,
        4 => MorphView::CompareB,
        _ => return None,
    };
    let show_map = match r.u8().ok()? {
        0 => false,
        1 => true,
        _ => return None,
    };
    let brush = match r.u8().ok()? {
        0 => None,
        1 => Some(MixBrush::KeepA),
        2 => Some(MixBrush::KeepB),
        3 => Some(MixBrush::Erase),
        _ => return None,
    };
    let (a, b) = (r.u32().ok()?, r.u32().ok()?);
    let (mix, radius, strength) = (r.f32().ok()?, r.f32().ok()?, r.f32().ok()?);
    let camera = crate::MorphCamera {
        target: Vec3::new(r.f32().ok()?, r.f32().ok()?, r.f32().ok()?),
        distance: r.f32().ok()?,
        yaw: r.f32().ok()?,
        pitch: r.f32().ok()?,
        fov_y: r.f32().ok()?,
        orthographic: match r.u8().ok()? {
            0 => false,
            1 => true,
            _ => return None,
        },
    };
    let n = r.u32().ok()? as usize;
    let flags = if version == 2 { r.u8().ok()? } else { 0 };
    let projected = flags & 4 != 0;
    let bytes = if projected { MORPH_PROJECTED_BYTES } else { MORPH_VERTEX_BYTES };
    if flags & !7 != 0
        || a == b
        || !(0.0..=1.0).contains(&mix)
        || !(6.0..=240.0).contains(&radius)
        || !(0.0..=1.0).contains(&strength)
        || !camera.target.is_finite()
        || !camera.distance.is_finite()
        || camera.distance <= 0.0
        || !camera.yaw.is_finite()
        || !camera.pitch.is_finite()
        || !(0.01..3.13).contains(&camera.fov_y)
        || n == 0
        || n > MAX_MORPH_VERTICES
        || r.remaining() != n * bytes
    {
        return None;
    }
    fn read_weights(r: &mut Reader<'_>) -> Option<MixWeight> {
        MixWeight::from_pins([r.f32().ok()?, r.f32().ok()?])
    }
    let (binding, weights) = if projected {
        let (points, weights) = (0..n)
            .map(|_| {
                let point = SurfacePoint {
                    vertices: [r.u32().ok()?, r.u32().ok()?, r.u32().ok()?],
                    bary: Vec3::new(r.f32().ok()?, r.f32().ok()?, r.f32().ok()?),
                };
                point.is_valid(MAX_MORPH_VERTICES).then_some((point, read_weights(&mut r)?))
            })
            .collect::<Option<(Vec<_>, Vec<_>)>>()?;
        (MorphBinding::Projected(points), weights)
    } else {
        let (indices, weights) =
            (0..n).map(|_| Some((r.u32().ok()?, read_weights(&mut r)?))).collect::<Option<(Vec<_>, Vec<_>)>>()?;
        (MorphBinding::Exact(indices), weights)
    };
    Some(crate::SavedMorph {
        a,
        b,
        mix,
        view,
        show_map,
        brush,
        radius,
        strength,
        camera,
        weights,
        binding,
        blend_paint: flags & 1 != 0,
        blend_material: flags & 2 != 0,
    })
}

const MAX_SPLAT_BYTES: usize = oxy_mesh::splat::MAX_SPLATS * 56 + 1024;

fn encode_splat(splat: &crate::splats::SplatReference) -> Vec<u8> {
    let p = splat.placement;
    let mut raw = Vec::with_capacity(splat.points.len() * 56 + 128);
    let version = if p.crop_offset == Vec3::ZERO { 1 } else { 2 };
    raw.extend([version, u8::from(p.visible)]);
    raw.extend((splat.name.len() as u32).to_le_bytes());
    raw.extend(splat.name.as_bytes());
    raw.extend((splat.points.len() as u32).to_le_bytes());
    for value in p
        .offset
        .to_array()
        .into_iter()
        .chain(p.rotation_degrees.to_array())
        .chain([p.scale, p.opacity])
        .chain(p.crop.to_array())
    {
        raw.extend(value.to_le_bytes());
    }
    if version == 2 {
        for value in p.crop_offset.to_array() {
            raw.extend(value.to_le_bytes());
        }
    }
    for point in splat.points.iter() {
        for value in point
            .center
            .to_array()
            .into_iter()
            .chain(point.radius.to_array())
            .chain(point.rotation.to_array())
            .chain(point.color.to_array())
            .chain([point.opacity])
        {
            raw.extend(value.to_le_bytes());
        }
    }
    raw
}

fn decode_splat(raw: &[u8]) -> Option<crate::splats::SplatReference> {
    use crate::splats::{SplatPlacement, SplatReference};
    use oxy_mesh::splat::{Gaussian, MAX_SPLATS};
    let mut r = Reader { data: raw, pos: 0 };
    let version = r.u8().ok()?;
    let placement_bytes = match version {
        1 => 44,
        2 => 56,
        _ => return None,
    };
    let visible = r.u8().ok()? != 0;
    let length = r.u32().ok()? as usize;
    if length > 512 {
        return None;
    }
    let name = std::str::from_utf8(r.take(length).ok()?).ok()?.to_owned();
    let count = r.u32().ok()? as usize;
    if !(1..=MAX_SPLATS).contains(&count) || r.remaining() != placement_bytes + count * 56 {
        return None;
    }
    let vec3 = |r: &mut Reader<'_>| Some(Vec3::new(r.f32().ok()?, r.f32().ok()?, r.f32().ok()?));
    let placement = SplatPlacement {
        visible,
        offset: vec3(&mut r)?,
        rotation_degrees: vec3(&mut r)?,
        scale: r.f32().ok()?,
        opacity: r.f32().ok()?,
        crop: vec3(&mut r)?,
        crop_offset: if version == 2 { vec3(&mut r)? } else { Vec3::ZERO },
    };
    if !placement.valid() {
        return None;
    }
    let points: Vec<_> = (0..count)
        .map(|_| {
            Some(Gaussian {
                center: vec3(&mut r)?,
                radius: vec3(&mut r)?,
                rotation: glam::Quat::from_xyzw(r.f32().ok()?, r.f32().ok()?, r.f32().ok()?, r.f32().ok()?),
                color: vec3(&mut r)?,
                opacity: r.f32().ok()?,
            })
        })
        .collect::<Option<_>>()?;
    let mut splat = SplatReference::new(name, points)?;
    splat.placement = placement;
    Some(splat)
}

// Optional SPBD v1: version, target piece index, ordered topology signature,
// rest position count, anchor count, rest positions and scan/triangle indices.
// v2 appends the posed center and three axes for each anchor after a remesh.
const MAX_SPLAT_BIND_BYTES: usize = 25 + oxy_mesh::splat::MAX_BIND_VERTICES * 12 + oxy_mesh::splat::MAX_SPLATS * 64;

fn encode_splat_binding(binding: &crate::splats::SplatBinding) -> Vec<u8> {
    let data = &binding.data;
    let pose_bytes = data.baseline.as_ref().map_or(0, |shapes| shapes.len() * 48);
    let mut raw = Vec::with_capacity(25 + data.rest.len() * 12 + data.anchors.len() * 16 + pose_bytes);
    raw.push(if data.baseline.is_some() { 2 } else { 1 });
    raw.extend(binding.target.to_le_bytes());
    raw.extend(binding.signature.to_le_bytes());
    raw.extend((data.rest.len() as u32).to_le_bytes());
    raw.extend((data.anchors.len() as u32).to_le_bytes());
    for point in &data.rest {
        for value in point.to_array() {
            raw.extend(value.to_le_bytes());
        }
    }
    for anchor in &data.anchors {
        raw.extend(anchor.point.to_le_bytes());
        for vertex in anchor.triangle {
            raw.extend(vertex.to_le_bytes());
        }
    }
    if let Some(baseline) = &data.baseline {
        for shape in baseline {
            for value in std::iter::once(shape.center).chain(shape.axes).flat_map(|v| v.to_array()) {
                raw.extend(value.to_le_bytes());
            }
        }
    }
    raw
}

fn decode_splat_binding(raw: &[u8], points: usize) -> Option<crate::splats::SplatBinding> {
    use oxy_mesh::splat::{Anchor, BindingData, MAX_BIND_VERTICES, SplatShape};
    let mut r = Reader { data: raw, pos: 0 };
    let posed = match r.u8().ok()? {
        1 => false,
        2 => true,
        _ => return None,
    };
    let target = r.u64().ok()?;
    let signature = r.u64().ok()?;
    let vertices = r.u32().ok()? as usize;
    let count = r.u32().ok()? as usize;
    let stride = if posed { 64 } else { 16 };
    if vertices > MAX_BIND_VERTICES || count > points || r.remaining() != vertices * 12 + count * stride {
        return None;
    }
    let rest =
        (0..vertices).map(|_| Some(Vec3::new(r.f32().ok()?, r.f32().ok()?, r.f32().ok()?))).collect::<Option<_>>()?;
    let anchors = (0..count)
        .map(|_| Some(Anchor { point: r.u32().ok()?, triangle: [r.u32().ok()?, r.u32().ok()?, r.u32().ok()?] }))
        .collect::<Option<_>>()?;
    let baseline = if posed {
        let vec3 = |r: &mut Reader<'_>| Some(Vec3::new(r.f32().ok()?, r.f32().ok()?, r.f32().ok()?));
        Some(
            (0..count)
                .map(|_| {
                    Some(SplatShape { center: vec3(&mut r)?, axes: [vec3(&mut r)?, vec3(&mut r)?, vec3(&mut r)?] })
                })
                .collect::<Option<_>>()?,
        )
    } else {
        None
    };
    let data = BindingData { rest, anchors, baseline };
    data.valid(points).then(|| crate::splats::SplatBinding { target, signature, topology: 0, data: data.into() })
}

pub fn decode(data: &[u8]) -> Result<SceneData> {
    decode_with_budget(data, u64::MAX)
}

/// Read a project using a cumulative budget for its decompressed sections.
/// Smaller clients can bound the allocations made by the project decoder.
pub fn decode_with_budget(data: &[u8], mut remaining: u64) -> Result<SceneData> {
    let mut r = Reader { data, pos: 0 };
    if data.len() < 8 || r.take(8)? != MAGIC {
        return Err(Error::NotOxb);
    }
    let version = r.u32()?;
    if version > VERSION {
        return Err(Error::UnsupportedVersion(version));
    }
    let _flags = r.u32()?;
    let count = r.u32()?;
    let mut scene = SceneData::default();
    let mut reference_bytes = 0;
    let mut rotation_target = None;
    let mut live_boolean = None;
    let mut has_matcap_colors = false;
    for _ in 0..count {
        let tag: [u8; 4] = r.take(4)?.try_into().expect("4 bytes");
        let target = rotation_target.take();
        let raw_len = r.u64()?;
        let packed_len = r.u64()?;
        let crc = r.u32()?;
        let morph = &tag == b"OMPH";
        let boolean = &tag == b"LBOL";
        let vdm_base = &tag == b"VDMB";
        let cameras = &tag == b"CAMR";
        let viewport = &tag == b"VIEW";
        let viewport_appearance = &tag == b"VAPP";
        let matcap_colors = &tag == b"MCOL";
        let render_material = &tag == b"PMAT";
        let shot_lights = &tag == b"PLIT";
        let render_texture = &tag == b"PTEX";
        let paint_layers = &tag == b"PLAY";
        let splats = &tag == b"SPLT";
        let splat_binding = &tag == b"SPBD";
        let rig = matches!(&tag, b"RIGG" | b"RIGA" | b"RIGM");
        let rig_follower = &tag == b"RIGF";
        let pose_library = matches!(&tag, b"RPOS" | b"RPSG");
        let joint_parent = &tag == b"JPAR";
        let fur_colors = &tag == b"FCL1";
        let fur_gradient = &tag == b"FCG1";
        let fur_locks = &tag == b"FLK1";
        let fur_lock_points = &tag == b"FLK2";
        let fur_styles = &tag == b"FST1";
        let checkpoint = matches!(&tag, b"SKPT" | b"SKPR");
        let acceptance = &tag == b"SACC";
        let review_draft = &tag == b"SDRF";
        let named_versions = &tag == b"SVRS";
        let sculpt_level = &tag == b"SLVL";
        let resolution = &tag == b"SRES";
        let gnm = &tag == b"GNMR";
        let sdf_model = &tag == b"SDFM";
        let optional = resolution
            || acceptance
            || review_draft
            || named_versions
            || sculpt_level
            || gnm
            || sdf_model
            || checkpoint
            || morph
            || boolean
            || vdm_base
            || cameras
            || viewport
            || viewport_appearance
            || matcap_colors
            || splats
            || splat_binding
            || render_material
            || shot_lights
            || render_texture
            || paint_layers
            || rig
            || joint_parent
            || pose_library
            || rig_follower
            || fur_colors
            || fur_gradient
            || fur_locks
            || fur_lock_points
            || fur_styles;
        if !optional && raw_len > MAX_SECTION_BYTES {
            return Err(Error::Corrupt("section too large".into()));
        }
        let packed = r.take(usize::try_from(packed_len).map_err(|_| truncated())?)?;
        if gnm
            && (raw_len > crate::gnm::GnmRecipe::MAX_BYTES as u64
                || !scene.pieces.last().is_some_and(|p| p.gnm_recipe.is_none()))
        {
            continue;
        }
        if sdf_model
            && (raw_len > MAX_SDF_MODEL_BYTES as u64 || !scene.pieces.last().is_some_and(|p| p.sdf_model.is_none()))
        {
            log::warn!("ignoring oversized, repeated or orphaned SDF model");
            continue;
        }
        if checkpoint && (raw_len > sculpt_patch::MAX_CHECKPOINT as u64 || scene.pieces.is_empty()) {
            continue;
        }
        if (acceptance || review_draft || named_versions)
            && scene.pieces.last().is_none_or(|p| p.sculpt_checkpoint.is_none())
        {
            continue;
        }
        if (acceptance && raw_len > sculpt_patch::MAX_ACCEPTED as u64)
            || (review_draft && raw_len > sculpt_patch::MAX_DRAFT as u64)
            || (named_versions && raw_len > crate::sculpt_patch::MAX_VERSION_BYTES as u64)
        {
            continue;
        }
        if sculpt_level && (raw_len != 4 || scene.pieces.last().is_none_or(|p| p.sculpt_checkpoint.is_none())) {
            continue;
        }
        if resolution && (raw_len > sculpt_patch::MAX_RESOLUTION as u64 || scene.pieces.is_empty()) {
            continue;
        }
        if splats && (raw_len > MAX_SPLAT_BYTES as u64 || scene.splat_reference.is_some()) {
            log::warn!("ignoring oversized or repeated splat reference");
            continue;
        }
        if splat_binding
            && (raw_len > MAX_SPLAT_BIND_BYTES as u64
                || !scene.splat_reference.as_ref().is_some_and(|s| s.binding.is_none()))
        {
            log::warn!("ignoring oversized, repeated or orphaned Gaussian binding");
            continue;
        }
        if vdm_base
            && (raw_len > (VDM_HEADER_BYTES + 12 * crate::vdm::MAX_VDM_PLANE_SIZE) as u64 || scene.vdm_base.is_some())
        {
            log::warn!("ignoring oversized or repeated VDM bake reference");
            continue;
        }
        if boolean && (raw_len > crate::live_boolean::MAX_BYTES as u64 || live_boolean.is_some()) {
            log::warn!("ignoring oversized or repeated Live Boolean setup");
            continue;
        }
        if morph && raw_len > (MORPH_HEADER_BYTES + 1 + MAX_MORPH_VERTICES * MORPH_PROJECTED_BYTES) as u64 {
            log::warn!("ignoring oversized OxyMorph session");
            continue;
        }
        if matcap_colors
            && (has_matcap_colors || raw_len > (MATCAP_COLOR_HEADER + MATCAP_COLOR_PIECE * scene.pieces.len()) as u64)
        {
            log::warn!("ignoring oversized or repeated Matcap colors");
            continue;
        }
        if viewport_appearance
            && (raw_len > crate::viewport::SavedAppearance::MAX_BYTES as u64 || scene.viewport_appearance.is_some())
        {
            log::warn!("ignoring oversized or repeated viewport appearance");
            continue;
        }
        if viewport && (raw_len != crate::viewport::SavedViewport::BYTES as u64 || scene.viewport.is_some()) {
            log::warn!("ignoring unsupported or repeated viewport");
            continue;
        }
        if cameras && raw_len > (12 + crate::cameras::MAX_SHOTS * (69 + crate::cameras::MAX_SHOT_NAME)) as u64 {
            log::warn!("ignoring oversized presentation camera section");
            continue;
        }
        if shot_lights && (raw_len > 4 * crate::cameras::MAX_SHOTS as u64 || raw_len % 4 != 0) {
            log::warn!("ignoring damaged camera light selection");
            continue;
        }
        if render_material && (raw_len != RENDER_MATERIAL_BYTES as u64 || scene.pieces.is_empty()) {
            log::warn!("ignoring oversized or orphaned render material");
            continue;
        }
        if fur_locks && (raw_len > MAX_FUR_LOCK_BYTES || scene.pieces.last().is_none_or(|p| p.fur.is_none())) {
            continue;
        }
        if fur_lock_points
            && (raw_len > MAX_FUR_LOCK_POINT_BYTES
                || !scene.pieces.last().and_then(|p| p.fur.as_ref()).is_some_and(|coat| !coat.locks.is_empty()))
        {
            continue;
        }
        if fur_styles
            && (raw_len > MAX_FUR_STYLE_BYTES
                || !scene
                    .pieces
                    .last()
                    .and_then(|p| p.fur.as_ref())
                    .is_some_and(|coat| !coat.locks.is_empty() && coat.styles.is_empty()))
        {
            continue;
        }
        if fur_colors && (!matches!(raw_len, 4 | 7) || scene.pieces.is_empty()) {
            continue;
        }
        if fur_gradient && (raw_len != 3 || scene.pieces.last().is_none_or(|p| p.fur_colors.is_none())) {
            continue;
        }
        if joint_parent && (raw_len != 4 || scene.pieces.is_empty()) {
            continue;
        }
        if pose_library && (raw_len > oxy_mesh::rig::MAX_POSE_LIBRARY_BYTES as u64 || scene.pieces.is_empty()) {
            continue;
        }
        if rig_follower && (raw_len != 1 || scene.pieces.is_empty()) {
            continue;
        }
        if rig && (raw_len > (8 + oxy_mesh::rig::MAX_BYTES) as u64 || scene.pieces.is_empty()) {
            log::warn!("ignoring oversized or orphaned rig");
            continue;
        }
        if render_texture {
            let side = oxy_mesh::render_material::MAX_RENDER_TEXTURE_SIDE as u64;
            if raw_len > 10 + side * side * 3 || scene.pieces.is_empty() {
                log::warn!("ignoring oversized or orphaned render texture");
                continue;
            }
        }
        if paint_layers {
            use oxy_mesh::render_material::{MAX_BASE_COLOR_LAYER_BYTES, MAX_BASE_COLOR_LAYERS};
            if raw_len > (24 + MAX_BASE_COLOR_LAYERS * 7 + MAX_BASE_COLOR_LAYER_BYTES) as u64
                || !scene.pieces.last().is_some_and(|piece| piece.render_textures.base_color_layers.is_none())
            {
                log::warn!("ignoring oversized, repeated or orphaned base color layers");
                continue;
            }
        }
        if &tag == b"REFI"
            && (scene.references.len() >= crate::MAX_REFERENCE_IMAGES
                || raw_len > (crate::MAX_REFERENCE_BYTES - reference_bytes + 2048) as u64)
        {
            log::warn!("skipping reference image beyond the project image budget");
            continue;
        }
        remaining = remaining
            .checked_sub(raw_len)
            .ok_or_else(|| Error::Corrupt("project exceeds the decoded size limit".into()))?;
        let raw = match lz4_flex::block::decompress(packed, raw_len as usize) {
            Ok(raw) => raw,
            Err(_) if optional => {
                log::warn!("ignoring damaged {} section", String::from_utf8_lossy(&tag));
                continue;
            }
            Err(e) => return Err(Error::Corrupt(format!("decompression failed: {e}"))),
        };
        if crc32fast::hash(&raw) != crc {
            if optional {
                log::warn!("ignoring {} section with a bad checksum", String::from_utf8_lossy(&tag));
                continue;
            }
            return Err(Error::Corrupt(format!("checksum mismatch in {} section", String::from_utf8_lossy(&tag))));
        }
        match &tag {
            b"META" => {
                for line in String::from_utf8_lossy(&raw).lines() {
                    if let Some(v) = line.strip_prefix("active=") {
                        scene.active = v.trim().parse().unwrap_or(0);
                    }
                }
            }
            b"PIEC" => scene.pieces.push(decode_piece(&raw)?),
            b"GNMR" => {
                let piece = scene.pieces.last_mut().expect("piece checked above");
                piece.gnm_recipe = crate::gnm::GnmRecipe::decode(&raw).map(Box::new);
                if piece.gnm_recipe.is_none() {
                    log::warn!("ignoring damaged GNM controls on piece {:?}", piece.name);
                }
            }
            b"SDFM" => {
                let piece = scene.pieces.last_mut().expect("piece checked above");
                match decode_sdf_model(&raw) {
                    Ok(model) => piece.sdf_model = Some(Box::new(model)),
                    Err(e) => log::warn!("ignoring damaged SDF model on piece {:?}: {e}", piece.name),
                }
            }
            b"MRCC" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("MRCC before any piece".into()))?;
                match decode_multires_cc(&raw) {
                    Ok(mr)
                        if mr.active_triangles() == piece.mesh.triangles.as_slice()
                            && mr.level_vertex_count(mr.active()) == piece.mesh.positions.len() =>
                    {
                        piece.multires = Some(mr)
                    }
                    Ok(_) => log::warn!("ignoring subdivision levels that don't match piece {:?}", piece.name),
                    Err(e) => log::warn!("ignoring damaged subdivision levels on piece {:?}: {e}", piece.name),
                }
            }
            b"MRLN" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("MRLN before any piece".into()))?;
                let mut r = Reader { data: &raw, pos: 0 };
                let n = r.u32()? as usize;
                let flags: Vec<bool> = r.take(n)?.iter().map(|&b| b != 0).collect();
                if !piece.multires.as_mut().is_some_and(|mr| mr.set_level_smooth(&flags)) {
                    log::warn!("ignoring level smoothing that doesn't match piece {:?}", piece.name);
                }
            }
            b"MRES" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("MRES before any piece".into()))?;
                let mr = decode_multires(&raw)?;
                // The stack must describe exactly the saved active mesh; if
                // not, keep the mesh and drop the levels rather than fail.
                let tris_match = mr.active_triangles() == piece.mesh.triangles.as_slice();
                let verts_match = mr.level_vertex_count(mr.active()) == piece.mesh.positions.len();
                if tris_match && verts_match {
                    piece.multires = Some(mr);
                } else {
                    log::warn!("ignoring subdivision levels that don't match piece {:?}", piece.name);
                }
            }
            b"UVCO" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("UVCO before any piece".into()))?;
                if let Some(uv) = decode_uvs(&raw, piece.mesh.triangles.len())? {
                    piece.mesh.uv = uv;
                } else {
                    log::warn!("ignoring UVs that don't match piece {:?}", piece.name);
                }
            }
            b"UVSM" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("UVSM before any piece".into()))?;
                match decode_uv_seams(&raw) {
                    Ok(seams) => piece.mesh.uv_seams = seams,
                    Err(e) => log::warn!("ignoring UV seams on piece {:?}: {e}", piece.name),
                }
            }
            b"UVPN" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("UVPN before any piece".into()))?;
                match decode_uv_pins(&raw) {
                    Ok(pins) => piece.mesh.uv_pins = pins,
                    Err(e) => log::warn!("ignoring UV pins on piece {:?}: {e}", piece.name),
                }
            }
            b"POLY" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("POLY before any piece".into()))?;
                match decode_polygons(&raw, piece.mesh.positions.len()) {
                    Ok(p) => piece.polygons = Some(p),
                    Err(e) => log::warn!("ignoring polygons that don't match piece {:?}: {e}", piece.name),
                }
            }
            b"MRPT" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("MRPT before any piece".into()))?;
                let mut r = Reader { data: &raw, pos: 0 };
                let mut read = || -> Result<Vec<Vec<Vec3>>> {
                    let count = r.u32()? as usize;
                    r.check(count, 4)?;
                    (0..count)
                        .map(|_| {
                            let n = r.u32()? as usize;
                            r.check(n, 12)?;
                            (0..n).map(|_| Ok(Vec3::new(r.f32()?, r.f32()?, r.f32()?))).collect()
                        })
                        .collect()
                };
                let restored = match read() {
                    Ok(paint) => piece.multires.as_mut().is_some_and(|mr| mr.restore_level_paint(paint)),
                    Err(_) => false,
                };
                if !restored {
                    log::warn!("ignoring level paint that doesn't match subdivision levels on piece {:?}", piece.name);
                }
            }
            b"MRPC" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("MRPC before any piece".into()))?;
                let mut r = Reader { data: &raw, pos: 0 };
                let mut read = || -> Result<Vec<(u32, Vec3)>> {
                    let count = r.u32()? as usize;
                    r.check(count, 16)?;
                    (0..count).map(|_| Ok((r.u32()?, Vec3::new(r.f32()?, r.f32()?, r.f32()?)))).collect()
                };
                let restored = read().ok().is_some_and(|paint| {
                    piece.multires.as_mut().is_some_and(|mr| mr.restore_unclamped_paint_data(paint))
                });
                if !restored {
                    log::warn!(
                        "ignoring unclamped paint that doesn't match the active level on piece {:?}",
                        piece.name
                    );
                }
            }
            b"MRUV" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("MRUV before any piece".into()))?;
                let restored = piece.multires.as_mut().is_some_and(|mr| {
                    decode_uvs(&raw, mr.triangle_count(0)).ok().flatten().is_some_and(|uv| mr.restore_base_uvs(uv))
                });
                if !restored {
                    log::warn!("ignoring base UVs that don't match subdivision levels on piece {:?}", piece.name);
                }
            }
            b"VCOL" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("VCOL before any piece".into()))?;
                let mut r = Reader { data: &raw, pos: 0 };
                let n = r.u32()? as usize;
                if n == piece.mesh.positions.len() {
                    piece.mesh.color =
                        (0..n).map(|_| Ok(Vec3::new(r.f32()?, r.f32()?, r.f32()?))).collect::<Result<_>>()?;
                } else {
                    log::warn!("ignoring vertex color that doesn't match piece {:?}", piece.name);
                }
            }
            b"SYMC" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("SYMC before any piece".into()))?;
                let mut r = Reader { data: &raw, pos: 0 };
                let c = Vec3::new(r.f32()?, r.f32()?, r.f32()?);
                piece.symmetry_center = c.is_finite().then_some(c);
            }
            b"SYMS" => {
                use oxy_mesh::symmetry::{Axis, Symmetry};
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("SYMS before any piece".into()))?;
                if let [flags @ 0..=7, radial @ 0..=64, axis @ 0..=2] = raw.as_slice() {
                    piece.symmetry = Some(Symmetry {
                        x: flags & 1 != 0,
                        y: flags & 2 != 0,
                        z: flags & 4 != 0,
                        radial: u32::from(*radial),
                        radial_axis: [Axis::X, Axis::Y, Axis::Z][usize::from(*axis)],
                    });
                } else {
                    log::warn!("ignoring invalid symmetry settings for piece {:?}", piece.name);
                }
            }
            b"VMAP" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("VMAP before any piece".into()))?;
                let mut r = Reader { data: &raw, pos: 0 };
                let n = r.u32()? as usize;
                r.check(n, 4)?;
                if n == piece.mesh.positions.len() && piece.multires.is_none() {
                    piece.vertex_map = Some((0..n).map(|_| r.u32()).collect::<Result<_>>()?);
                } else {
                    log::warn!("ignoring vertex map that doesn't match piece {:?}", piece.name);
                }
            }
            b"TUBE" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("TUBE before any piece".into()))?;
                match decode_tubes(&raw) {
                    Ok(t) => piece.tubes = t,
                    Err(e) => log::warn!("ignoring damaged tube recipes on piece {:?}: {e}", piece.name),
                }
            }
            b"TUBX" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("TUBX before any piece".into()))?;
                match decode_tube_shapes(&raw) {
                    Ok(shapes) if shapes.len() == piece.tubes.len() => {
                        for (t, (shape, triangles)) in piece.tubes.iter_mut().zip(shapes) {
                            if !shape.is_plain() {
                                t.shape = shape;
                                t.triangles = triangles;
                            }
                        }
                    }
                    Ok(_) => log::warn!("ignoring tube shapes that don't match the tubes of piece {:?}", piece.name),
                    Err(e) => log::warn!("ignoring damaged tube shapes on piece {:?}: {e}", piece.name),
                }
            }
            b"TUBC" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("TUBC before any piece".into()))?;
                match decode_tube_corners(&raw) {
                    Ok(corners)
                        if corners.len() == piece.tubes.len()
                            && corners
                                .iter()
                                .zip(&piece.tubes)
                                .all(|((s, _), t)| s.is_empty() || s.len() == t.points.len()) =>
                    {
                        for (t, (sharp, triangles)) in piece.tubes.iter_mut().zip(corners) {
                            if sharp.iter().any(|&s| s) {
                                t.sharp = sharp;
                                t.triangles = triangles;
                            }
                        }
                    }
                    Ok(_) => log::warn!("ignoring tube corners that don't match the tubes of piece {:?}", piece.name),
                    Err(e) => log::warn!("ignoring damaged tube corners on piece {:?}: {e}", piece.name),
                }
            }
            b"TUBP" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("TUBP before any piece".into()))?;
                match decode_tube_profiles(&raw) {
                    Ok(list) if list.len() == piece.tubes.len() => {
                        for (t, (profile, triangles)) in piece.tubes.iter_mut().zip(list) {
                            if profile.is_some() {
                                t.profile = profile;
                                t.triangles = triangles;
                            }
                        }
                    }
                    Ok(_) => log::warn!("ignoring tube profiles that don't match the tubes of piece {:?}", piece.name),
                    Err(e) => log::warn!("ignoring damaged tube profiles on piece {:?}: {e}", piece.name),
                }
            }
            b"TPRC" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("TPRC before any piece".into()))?;
                // Same layout as TUBC, with the profile's points.
                match decode_tube_corners(&raw) {
                    Ok(list)
                        if list.len() == piece.tubes.len()
                            && list.iter().zip(&piece.tubes).all(|((s, _), t)| {
                                s.is_empty() || t.profile.as_ref().is_some_and(|p| p.points.len() == s.len())
                            }) =>
                    {
                        for (t, (sharp, triangles)) in piece.tubes.iter_mut().zip(list) {
                            if let Some(p) = &mut t.profile
                                && p.smooth
                                && sharp.iter().any(|&s| s)
                            {
                                p.sharp = sharp;
                                t.triangles = triangles;
                            }
                        }
                    }
                    Ok(_) => {
                        log::warn!("ignoring profile corners that don't match the tubes of piece {:?}", piece.name)
                    }
                    Err(e) => log::warn!("ignoring damaged profile corners on piece {:?}: {e}", piece.name),
                }
            }
            b"CURV" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("CURV before any piece".into()))?;
                match decode_curve(&raw) {
                    Ok(c) => piece.curve = Some(Box::new(c)),
                    Err(e) => log::warn!("ignoring a damaged Curve Move curve on piece {:?}: {e}", piece.name),
                }
            }
            b"CAGE" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("CAGE before any piece".into()))?;
                match decode_cage(&raw) {
                    Ok(c) if piece.multires.is_none() => piece.cage = Some(c),
                    Ok(_) => log::warn!("ignoring a retopology cage on a piece with subdivision levels"),
                    Err(e) => log::warn!("ignoring a damaged retopology cage on piece {:?}: {e}", piece.name),
                }
            }
            b"PLYC" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("PLYC before any piece".into()))?;
                match piece.cage.as_mut() {
                    Some(cage) => match decode_poly_faces(&raw, cage.positions.len()) {
                        Ok(faces) => cage.faces = faces,
                        Err(e) => log::warn!("ignoring damaged cage polygons on piece {:?}: {e}", piece.name),
                    },
                    None => log::warn!("ignoring cage polygons without a cage"),
                }
            }
            b"PINS" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("PINS before any piece".into()))?;
                let mut r = Reader { data: &raw, pos: 0 };
                let pins = r.u32().and_then(|n| {
                    r.check(n as usize, 4)?;
                    (0..n).map(|_| r.u32()).collect::<Result<Vec<u32>>>()
                });
                match (pins, piece.cage.as_mut()) {
                    (Ok(pins), Some(cage)) => pins.into_iter().for_each(|v| cage.set_pinned(v, true)),
                    (Ok(_), None) => log::warn!("ignoring pinned points without a retopology cage"),
                    (Err(e), _) => log::warn!("ignoring damaged pinned points on piece {:?}: {e}", piece.name),
                }
            }
            b"CRSE" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("CRSE before any piece".into()))?;
                match piece.cage.as_mut() {
                    Some(cage) => match decode_creases(&raw, cage.positions.len()) {
                        Ok(list) => list.into_iter().for_each(|([a, b], w)| cage.set_crease(a, b, w)),
                        Err(e) => log::warn!("ignoring damaged creases on piece {:?}: {e}", piece.name),
                    },
                    None => log::warn!("ignoring creases without a cage"),
                }
            }
            b"MATL" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("MATL before any piece".into()))?;
                match String::from_utf8(raw.clone()) {
                    Ok(m) if !m.is_empty() && m.len() <= 512 => piece.material = Some(m),
                    _ => log::warn!("ignoring a damaged material on piece {:?}", piece.name),
                }
            }
            b"PMAT" => {
                if let (Some(piece), Some(material)) = (scene.pieces.last_mut(), decode_render_material(&raw)) {
                    piece.render_material = material;
                } else {
                    log::warn!("ignoring unsupported or damaged render material");
                }
            }
            b"PTEX" => {
                if let (Some(piece), Some((slot, texture))) = (scene.pieces.last_mut(), decode_render_texture(&raw)) {
                    if slot == 0 {
                        if piece.render_textures.base_color_layers.is_none() {
                            piece.render_textures.base_color = Some(texture);
                        }
                    } else {
                        piece.render_textures.metallic_roughness = Some(texture);
                    }
                } else {
                    log::warn!("ignoring unsupported or damaged render texture");
                }
            }
            b"PLAY" => {
                if let (Some(piece), Some(stack)) = (scene.pieces.last_mut(), decode_base_color_layers(&raw)) {
                    piece.render_textures.base_color = stack.has_color().then(|| stack.composite());
                    if stack.material_base.is_some() {
                        piece.render_textures.metallic_roughness = stack.composite_material();
                    }
                    piece.render_textures.base_color_layers = Some(Box::new(stack));
                } else {
                    log::warn!("ignoring unsupported or damaged base color layers");
                }
            }
            b"JPAR" => {
                if let Some(piece) = scene.pieces.last_mut() {
                    piece.parent_joint = Some(u32::from_le_bytes(raw.try_into().expect("validated joint index")));
                }
            }
            b"RIGF" => {
                if raw == [1]
                    && let Some(piece) = scene.pieces.last_mut()
                {
                    piece.follows_parent_pose = true;
                }
            }
            b"RIGA" => {
                if let Some(piece) = scene.pieces.last_mut()
                    && piece.rig.is_none()
                    && piece.multires.is_none()
                    && piece.mesh.positions.is_empty()
                {
                    piece.rig = oxy_mesh::rig::Rig::decode_armature(&raw);
                }
            }
            b"RPOS" | b"RPSG" => {
                if scene
                    .pieces
                    .last_mut()
                    .and_then(|piece| piece.rig.as_mut())
                    .filter(|rig| rig.is_unweighted() == (&tag == b"RPOS"))
                    .and_then(|rig| rig.decode_pose_library(&raw))
                    .is_none()
                {
                    log::warn!("ignoring a damaged or incompatible pose library");
                }
            }
            b"RIGM" => {
                if let Some(piece) = scene.pieces.last_mut()
                    && piece.rig.is_none()
                    && let Some(stack) = &piece.multires
                {
                    piece.rig = oxy_mesh::rig::Rig::decode_levels(&raw, stack);
                }
            }
            b"RIGG" => {
                if let Some(piece) = scene.pieces.last_mut()
                    && piece.rig.is_none()
                    && piece.multires.is_none()
                    && let Some((signature, payload)) = raw.split_first_chunk()
                    && u64::from_le_bytes(*signature)
                        == oxy_mesh::fur::topology_signature(piece.mesh.positions.len(), &piece.mesh.triangles)
                {
                    piece.rig = oxy_mesh::rig::Rig::decode(payload, piece.mesh.positions.len());
                }
            }
            b"FUR1" | b"FUR2" => {
                let piece =
                    scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("fur coat before any piece".into()))?;
                let limit = if &tag == b"FUR1" { FUR1_MAX_ROOTS } else { oxy_mesh::fur::MAX_ROOTS };
                match decode_fur(&raw, limit) {
                    Ok(coat) => piece.fur = Some(coat.into()),
                    Err(e) => log::warn!("ignoring a damaged fur coat on piece {:?}: {e}", piece.name),
                }
            }
            b"FGR1" => {
                if let Some(coat) = scene.pieces.last_mut().and_then(|piece| piece.fur.as_mut()) {
                    match decode_groom(&raw, coat.roots.len()) {
                        Ok(groom) => std::sync::Arc::make_mut(coat).groom = Some(groom),
                        Err(e) => log::warn!("ignoring a damaged fur groom: {e}"),
                    }
                }
            }
            b"FTR1" => {
                if let Some(coat) = scene.pieces.last_mut().and_then(|piece| piece.fur.as_mut()) {
                    match decode_fur_lengths(&raw, coat) {
                        Ok(lengths) => std::sync::Arc::make_mut(coat).lengths = Some(lengths.into()),
                        Err(e) => log::warn!("ignoring damaged fur lengths: {e}"),
                    }
                }
            }
            b"FLK1" => {
                if let Some(coat) = scene.pieces.last_mut().and_then(|piece| piece.fur.as_mut())
                    && let Some(locks) = decode_fur_locks(&raw, coat)
                {
                    std::sync::Arc::make_mut(coat).locks = locks.into();
                }
            }
            b"FLK2" => {
                if let Some(coat) = scene.pieces.last_mut().and_then(|piece| piece.fur.as_mut())
                    && let Some(locks) = decode_fur_lock_points(&raw, coat)
                {
                    std::sync::Arc::make_mut(coat).locks = locks.into();
                }
            }
            b"FST1" => {
                if let Some(coat) = scene.pieces.last_mut().and_then(|piece| piece.fur.as_mut())
                    && let Some(styles) = decode_fur_styles(&raw, coat)
                {
                    std::sync::Arc::make_mut(coat).styles = styles.into();
                }
            }
            b"FCL1" => {
                // FCL1 v1: version, sRGB8 root, and optional sRGB8 tip.
                let colors = match raw.as_slice() {
                    [1, r, g, b] => Some(oxy_mesh::fur::Colors::new([*r, *g, *b], None)),
                    [1, r, g, b, tr, tg, tb] => Some(oxy_mesh::fur::Colors::new([*r, *g, *b], Some([*tr, *tg, *tb]))),
                    _ => None,
                };
                if let (Some(piece), Some(colors)) = (scene.pieces.last_mut(), colors) {
                    piece.fur_colors = Some(colors);
                }
            }
            b"FCG1" => {
                if let [1, center @ 0..=100, spread @ 1..=100] = raw.as_slice()
                    && let Some(colors) = scene.pieces.last_mut().and_then(|piece| piece.fur_colors.as_mut())
                {
                    colors.center = *center;
                    colors.spread = *spread;
                }
            }
            b"FRB1" => {
                if let Some(coat) = scene.pieces.last_mut().and_then(|piece| piece.fur.as_mut()) {
                    match decode_fur_rebind(&raw, coat) {
                        Ok(source) => std::sync::Arc::make_mut(coat).rebind_source = Some(source.into()),
                        Err(e) => log::warn!("ignoring damaged fur rebind samples: {e}"),
                    }
                }
            }
            b"INST" | b"INS2" | b"INS3" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("INST before any piece".into()))?;
                let decoded =
                    if &tag == b"INS3" { decode_instancers_v3(&raw) } else { decode_instancers(&raw, &tag == b"INS2") };
                match decoded {
                    Ok(list) => piece.instancers = list,
                    Err(e) => log::warn!("ignoring damaged surface instances on piece {:?}: {e}", piece.name),
                }
            }
            b"ISGR" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("ISGR before any piece".into()))?;
                if let Err(error) = decode_instance_gradients(&raw, &mut piece.instancers) {
                    log::warn!("ignoring damaged instance gradients on piece {:?}: {error}", piece.name);
                }
            }
            b"PARN" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("PARN before any piece".into()))?;
                let mut r = Reader { data: &raw, pos: 0 };
                piece.parent = Some(r.u32()?);
            }
            b"ARMS" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("ARMS before any piece".into()))?;
                match decode_armature(&raw) {
                    Ok(Some((2, a))) => piece.spheres = Some(Box::new(a)),
                    Ok(Some((_, a))) => piece.skin_of = Some(Box::new(a)),
                    Ok(None) => log::warn!("ignoring an OxySpheres armature of a newer version on {:?}", piece.name),
                    Err(e) => log::warn!("ignoring a damaged OxySpheres armature on piece {:?}: {e}", piece.name),
                }
            }
            b"ARQD" => {
                if let [level] = raw.as_slice()
                    && let Some(recipe) = scene.pieces.last_mut().and_then(|p| p.spheres.as_deref_mut())
                {
                    recipe.quad_subdivision = Some(*level);
                }
            }
            b"ARML" => {
                if let Some(recipe) = scene.pieces.last_mut().and_then(|p| p.spheres.as_deref_mut()) {
                    let mut r = Reader { data: &raw, pos: 0 };
                    recipe.generated_mesh = r.u64().ok();
                }
            }
            b"LITE" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("LITE before any piece".into()))?;
                let mut r = Reader { data: &raw, pos: 0 };
                piece.own_level = Some(r.u32()?);
            }
            b"LINK" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("LINK before any piece".into()))?;
                let mut r = Reader { data: &raw, pos: 0 };
                let source = r.u32()?;
                let mut cols = [0.0f32; 16];
                for c in &mut cols {
                    *c = r.f32()?;
                }
                let transform = glam::Mat4::from_cols_array(&cols);
                if transform.is_finite() && transform.determinant().abs() > 1e-12 {
                    piece.link = Some((source, transform));
                } else {
                    log::warn!("ignoring a damaged link on piece {:?}", piece.name);
                }
            }
            b"SKPT" | b"SKPR" => {
                if let Some(piece) = scene.pieces.last_mut()
                    && piece.sculpt_checkpoint.is_none()
                {
                    let vertices = (&tag == b"SKPT").then_some(piece.mesh.positions.len());
                    match sculpt_patch::decode_checkpoint(&raw, vertices) {
                        Ok(checkpoint) => piece.sculpt_checkpoint = Some(checkpoint.into()),
                        Err(e) => log::warn!("ignoring damaged sculpt checkpoint: {e}"),
                    }
                }
            }
            b"SACC" => {
                if let Some(checkpoint) = scene.pieces.last_mut().and_then(|p| p.sculpt_checkpoint.as_mut())
                    && let Err(err) = sculpt_patch::decode_accepted(std::sync::Arc::make_mut(checkpoint), &raw)
                {
                    log::warn!("ignoring damaged selective sculpt patch receipts: {err}");
                }
            }
            b"SDRF" => {
                if let Some(checkpoint) = scene.pieces.last_mut().and_then(|p| p.sculpt_checkpoint.as_mut())
                    && checkpoint.draft.is_none()
                {
                    match sculpt_patch::decode_draft(checkpoint, &raw) {
                        Ok(draft) => std::sync::Arc::make_mut(checkpoint).draft = Some(draft.into()),
                        Err(err) => log::warn!("ignoring damaged sculpt patch draft: {err}"),
                    }
                }
            }
            b"SVRS" => {
                if let Some(checkpoint) = scene.pieces.last_mut().and_then(|p| p.sculpt_checkpoint.as_mut())
                    && checkpoint.versions.is_empty()
                {
                    match sculpt_patch::decode_versions(&raw) {
                        Ok(versions) => std::sync::Arc::make_mut(checkpoint).versions = versions,
                        Err(err) => log::warn!("ignoring damaged named sculpt checkpoints: {err}"),
                    }
                }
            }
            b"SLVL" => {
                if let Some(checkpoint) = scene.pieces.last_mut().and_then(|p| p.sculpt_checkpoint.as_mut())
                    && let Ok(bytes) = raw.as_slice().try_into()
                {
                    std::sync::Arc::make_mut(checkpoint).level = Some(u32::from_le_bytes(bytes));
                }
            }
            b"SRES" => {
                if let Some(piece) = scene.pieces.last_mut()
                    && let (Some(strokes), Some(checkpoint)) = (&mut piece.strokes, &piece.sculpt_checkpoint)
                    && let Ok((group_id, resolution)) =
                        sculpt_patch::decode_resolution(&raw, checkpoint, piece.mesh.positions.len())
                    && strokes.strokes.get(resolution.stroke as usize).is_some_and(|s| s.group == Some(group_id))
                    && let Some(group) = strokes.groups.iter_mut().find(|group| group.id == group_id)
                    && group.resolution.is_none()
                {
                    group.resolution = Some(resolution);
                }
            }
            b"STRK" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("STRK before any piece".into()))?;
                match decode_strokes(&raw, piece.mesh.positions.len()) {
                    Ok(st) => piece.strokes = Some(st),
                    Err(e) => log::warn!("ignoring damaged strokes on piece {:?}: {e}", piece.name),
                }
            }
            b"STLV" | b"STCL" => {
                let piece = scene
                    .pieces
                    .last_mut()
                    .ok_or_else(|| Error::Corrupt("native stroke deltas before any piece".into()))?;
                if let Some(strokes) = &mut piece.strokes {
                    match decode_native_strokes(&raw, strokes.strokes.len()) {
                        Ok(records) => {
                            for (stroke, native) in strokes.strokes.iter_mut().zip(records) {
                                if &tag == b"STCL" {
                                    stroke.native_color = native;
                                } else {
                                    stroke.native = native;
                                }
                            }
                        }
                        Err(err) => log::warn!("ignoring damaged subdivision stroke deltas: {err}"),
                    }
                }
            }
            b"STRI" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("STRI before any piece".into()))?;
                match (decode_stroke_recipes(&raw), &mut piece.strokes) {
                    (Ok(list), Some(st)) if list.len() == st.strokes.len() => {
                        for (s, recipe) in st.strokes.iter_mut().zip(list) {
                            s.recipe = recipe;
                        }
                    }
                    (Ok(_), _) => {
                        log::warn!("ignoring stroke recipes that don't match the strokes of piece {:?}", piece.name)
                    }
                    (Err(e), _) => log::warn!("ignoring damaged stroke recipes on piece {:?}: {e}", piece.name),
                }
            }
            b"PART" => {
                let piece = scene.pieces.last_mut().ok_or_else(|| Error::Corrupt("PART before any piece".into()))?;
                match (decode_placed_parts(&raw), &mut piece.strokes) {
                    (Ok(parts), Some(st)) => {
                        st.parts = parts;
                    }
                    (Ok(parts), None) => {
                        piece.strokes = Some(crate::SavedStrokes { parts, ..Default::default() });
                    }
                    (Err(e), _) => log::warn!("ignoring damaged placed parts on piece {:?}: {e}", piece.name),
                }
            }
            b"SPLT" => scene.splat_reference = decode_splat(&raw),
            b"SPBD" => {
                if let Some(scan) = &mut scene.splat_reference {
                    scan.binding = decode_splat_binding(&raw, scan.points.len());
                }
            }
            b"REFI" => match decode_reference(&raw) {
                Ok(reference) if reference.pixels.len() <= crate::MAX_REFERENCE_BYTES - reference_bytes => {
                    reference_bytes += reference.pixels.len();
                    rotation_target = Some(scene.references.len());
                    scene.references.push(reference);
                }
                Ok(_) => log::warn!("skipping reference image beyond the project image budget"),
                Err(e) => log::warn!("skipping reference image: {e}"),
            },
            b"RROT" => {
                if let (Some(index), Ok(bytes)) = (target, <[u8; 4]>::try_from(raw.as_slice())) {
                    let angle = f32::from_le_bytes(bytes);
                    if angle.is_finite() && angle.abs() <= std::f32::consts::PI {
                        scene.references[index].placement.fine_rotation = angle;
                    }
                }
            }
            b"ALPH" => match decode_alpha(&raw) {
                Ok(a) => scene.alphas.push(a),
                Err(e) => log::warn!("ignoring a damaged brush alpha: {e}"),
            },
            b"VDMB" => {
                if let Some(base) = decode_vdm_base(&raw) {
                    scene.vdm_base = Some(base);
                } else {
                    log::warn!("ignoring unsupported or damaged VDM bake reference");
                }
            }
            b"LBOL" => live_boolean = Some(raw),
            b"OMPH" => match decode_morph(&raw) {
                Some(saved) => scene.oxymorph = Some(saved),
                None => log::warn!("ignoring unsupported or damaged OxyMorph session"),
            },
            b"PLIT" => {
                for id in raw.as_chunks::<4>().0.iter().copied().map(u32::from_le_bytes) {
                    if let Some(shot) = scene.cameras.shots.iter_mut().find(|shot| shot.id == id) {
                        shot.use_viewport_lights = true;
                    }
                }
            }
            b"MCOL" => match decode_matcap_colors(&raw, &mut scene) {
                Ok(()) => has_matcap_colors = true,
                Err(err) => log::warn!("ignoring Matcap colors: {err}"),
            },
            b"VAPP" => match decode_viewport_appearance(&raw) {
                Ok(Some(saved)) => scene.viewport_appearance = Some(saved),
                _ => log::warn!("ignoring unsupported or damaged viewport appearance"),
            },
            b"VIEW" => match decode_viewport(&raw) {
                Ok(Some(saved)) => scene.viewport = Some(saved),
                _ => log::warn!("ignoring unsupported or damaged viewport"),
            },
            b"CAMR" => match decode_cameras(&raw) {
                Some(saved) => scene.cameras = saved,
                None => log::warn!("ignoring unsupported or damaged presentation cameras"),
            },
            _ => log::warn!("skipping unknown section {:?}", String::from_utf8_lossy(&tag)),
        }
    }
    if scene
        .vdm_base
        .as_ref()
        .is_some_and(|base| !scene.pieces.get(base.piece as usize).is_some_and(|piece| base.matches(&piece.mesh)))
    {
        log::warn!("ignoring VDM bake reference that does not match its saved target");
        scene.vdm_base = None;
    }
    if let Some(raw) = live_boolean {
        scene.live_boolean = crate::live_boolean::Setup::decode(&raw, scene.pieces.len());
        if scene.live_boolean.is_none() {
            log::warn!("ignoring unsupported or damaged Live Boolean setup");
        }
    }
    // No `PIEC` sections is an empty scene, not a damaged file.
    Ok(scene)
}

/// `STRK`: a piece's editable strokes. Point numbers are the preceding
/// `PIEC`'s, sorted within each stroke.
///
/// ```text
/// vcount:u32                         the piece's point count
/// groups:u32  then per group:  id:u32  name_len:u32  name:utf8  strength:f32  visible:u8
/// strokes:u32 then per stroke (oldest first):
///   brush_len:u32  brush:utf8        settings key, e.g. "draw"
///   made:u64                         seconds since 1970, UTC
///   strength:f32
///   flags:u8                         1 = in a group, 2 = has color changes
///   group:u32                        group id (0 when not in a group)
///   n:u32  vertex:u32*n  delta:f32*3n  [color:f32*3n]
/// ```
fn encode_strokes(st: &crate::SavedStrokes) -> Vec<u8> {
    let mut b = Vec::new();
    let u = |b: &mut Vec<u8>, x: u32| b.extend_from_slice(&x.to_le_bytes());
    let f = |b: &mut Vec<u8>, x: f32| b.extend_from_slice(&x.to_le_bytes());
    u(&mut b, st.vertices);
    u(&mut b, st.groups.len() as u32);
    for g in &st.groups {
        u(&mut b, g.id);
        u(&mut b, g.name.len() as u32);
        b.extend_from_slice(g.name.as_bytes());
        f(&mut b, g.strength);
        b.push(u8::from(g.visible));
    }
    u(&mut b, st.strokes.len() as u32);
    for s in &st.strokes {
        u(&mut b, s.brush.len() as u32);
        b.extend_from_slice(s.brush.as_bytes());
        b.extend_from_slice(&s.made.to_le_bytes());
        f(&mut b, s.strength);
        let colored = !s.colors.is_empty();
        b.push(u8::from(s.group.is_some()) | (u8::from(colored) << 1));
        u(&mut b, s.group.unwrap_or(0));
        u(&mut b, s.vertices.len() as u32);
        for &v in &s.vertices {
            u(&mut b, v);
        }
        for d in &s.deltas {
            d.to_array().into_iter().for_each(|x| f(&mut b, x));
        }
        if colored {
            for c in &s.colors {
                c.to_array().into_iter().for_each(|x| f(&mut b, x));
            }
        }
    }
    b
}

/// `STLV`: optional native-level records in STRK order. Older readers use
/// the active-level projection already stored in STRK.
fn encode_native_strokes<'a>(
    records: impl Iterator<Item = Option<&'a oxy_mesh::multires::LevelDisplacements>>,
) -> Vec<u8> {
    let mut bytes = Vec::new();
    for record in records {
        let Some(record) = record else {
            bytes.extend_from_slice(&u32::MAX.to_le_bytes());
            continue;
        };
        let (level, points, deltas) = record.parts();
        for value in [level, points, deltas.len()] {
            bytes.extend_from_slice(&(value as u32).to_le_bytes());
        }
        for &(v, d) in deltas {
            bytes.extend_from_slice(&v.to_le_bytes());
            for x in d.to_array() {
                bytes.extend_from_slice(&x.to_le_bytes());
            }
        }
    }
    bytes
}

fn decode_native_strokes(bytes: &[u8], count: usize) -> Result<Vec<Option<oxy_mesh::multires::LevelDisplacements>>> {
    let mut r = Reader { data: bytes, pos: 0 };
    r.check(count, 4)?;
    (0..count)
        .map(|_| {
            let level = r.u32()?;
            if level == u32::MAX {
                return Ok(None);
            }
            let points = r.u32()? as usize;
            let n = r.u32()? as usize;
            r.check(n, 16)?;
            let deltas =
                (0..n).map(|_| Ok((r.u32()?, Vec3::new(r.f32()?, r.f32()?, r.f32()?)))).collect::<Result<_>>()?;
            oxy_mesh::multires::LevelDisplacements::from_parts(level as usize, points, deltas)
                .map(Some)
                .ok_or_else(|| Error::Corrupt("invalid native stroke deltas".into()))
        })
        .collect()
}

fn encode_stroke_recipes(st: &crate::SavedStrokes) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&(st.strokes.len() as u32).to_le_bytes());
    for s in &st.strokes {
        b.extend_from_slice(&(s.recipe.len() as u32).to_le_bytes());
        b.extend_from_slice(&s.recipe);
    }
    b
}

/// RETURNS: per stroke, its recipe's bytes (empty: none).
fn decode_stroke_recipes(raw: &[u8]) -> Result<Vec<Vec<u8>>> {
    let mut r = Reader { data: raw, pos: 0 };
    let count = r.u32()? as usize;
    r.check(count, 4)?;
    (0..count)
        .map(|_| {
            let n = r.u32()? as usize;
            Ok(r.take(n)?.to_vec())
        })
        .collect()
}

/// `PART`: placed recipes from the Recipe Box (RFC 0026) on the preceding
/// `PIEC`, written after its `STRK`/`STRI`.
///
/// ```text
/// version:u8                       2 (1: stroke ids were session ids)
/// count:u32 then per placement:
///   id:u64  name_len:u32 name:utf8  group:u32
///   n:u32  stroke:u64*n            version 2: indices into this piece's STRK list
///   anchor:f32*3 normal:f32*3 tangent:f32*3  scale:f32  detail_size:f32
///   content:u8*32                  SHA-256 of the library file at the drop
///   flags:u8                       1 linked, 2 source side, 4 mirrored frame
///   mirror_axis:u8                 0 none, 1 X, 2 Y, 3 Z
///   partner:u64                    the other side's id, 0 for none
/// ```
/// A reader skips a version it doesn't know, keeping the strokes.
fn encode_placed_parts(parts: &[crate::SavedPlacedPart]) -> Vec<u8> {
    let mut b = Vec::new();
    b.push(2u8);
    b.extend_from_slice(&(parts.len() as u32).to_le_bytes());
    for p in parts {
        b.extend_from_slice(&p.id.to_le_bytes());
        let name_bytes = p.name.as_bytes();
        b.extend_from_slice(&(name_bytes.len() as u32).to_le_bytes());
        b.extend_from_slice(name_bytes);
        b.extend_from_slice(&p.group.to_le_bytes());
        b.extend_from_slice(&(p.stroke_ids.len() as u32).to_le_bytes());
        for &sid in &p.stroke_ids {
            b.extend_from_slice(&sid.to_le_bytes());
        }
        for v in [p.anchor, p.normal, p.tangent] {
            for x in v.to_array() {
                b.extend_from_slice(&x.to_le_bytes());
            }
        }
        b.extend_from_slice(&p.scale.to_le_bytes());
        b.extend_from_slice(&p.detail_size.to_le_bytes());
        b.extend_from_slice(&p.content);
        b.push(p.flags);
        b.push(p.mirror_axis);
        b.extend_from_slice(&p.partner.to_le_bytes());
    }
    b
}

fn decode_placed_parts(raw: &[u8]) -> Result<Vec<crate::SavedPlacedPart>> {
    let mut r = Reader { data: raw, pos: 0 };
    let version = r.u8()?;
    if version != 1 && version != 2 {
        return Ok(Vec::new());
    }
    let count = r.u32()? as usize;
    let mut parts = Vec::with_capacity(count);
    for _ in 0..count {
        let id = r.u64()?;
        let name_len = r.u32()? as usize;
        let name = String::from_utf8(r.take(name_len)?.to_vec())
            .map_err(|_| Error::Corrupt("part name is not UTF-8".into()))?;
        let group = r.u32()?;
        let n = r.u32()? as usize;
        let mut stroke_ids = Vec::with_capacity(n);
        for _ in 0..n {
            stroke_ids.push(r.u64()?);
        }
        let anchor = Vec3::new(r.f32()?, r.f32()?, r.f32()?);
        let normal = Vec3::new(r.f32()?, r.f32()?, r.f32()?);
        let tangent = Vec3::new(r.f32()?, r.f32()?, r.f32()?);
        let scale = r.f32()?;
        let detail_size = r.f32()?;
        let content: [u8; 32] = r.take(32)?.try_into().map_err(|_| Error::Corrupt("part content hash short".into()))?;
        let flags = r.u8()?;
        let mirror_axis = r.u8()?;
        let partner = r.u64()?;
        parts.push(crate::SavedPlacedPart {
            id,
            name,
            group,
            stroke_ids,
            anchor,
            normal,
            tangent,
            scale,
            detail_size,
            content,
            flags,
            mirror_axis,
            partner,
            legacy_ids: version == 1,
        });
    }
    Ok(parts)
}

fn decode_strokes(raw: &[u8], vertex_count: usize) -> Result<crate::SavedStrokes> {
    let mut r = Reader { data: raw, pos: 0 };
    let vertices = r.u32()?;
    if vertices as usize != vertex_count {
        return Err(Error::Corrupt("strokes saved for a different point count".into()));
    }
    let text = |r: &mut Reader| -> Result<String> {
        let n = r.u32()? as usize;
        String::from_utf8(r.take(n)?.to_vec()).map_err(|_| Error::Corrupt("text is not UTF-8".into()))
    };
    let ng = r.u32()? as usize;
    r.check(ng, 13)?;
    let mut groups = Vec::with_capacity(ng);
    for _ in 0..ng {
        let id = r.u32()?;
        let name = text(&mut r)?;
        let strength = r.f32()?;
        let visible = r.u8()? != 0;
        if !strength.is_finite() {
            return Err(Error::Corrupt("stroke group strength is not a number".into()));
        }
        groups.push(crate::SavedStrokeGroup { id, name, strength, visible, resolution: None });
    }
    let ns = r.u32()? as usize;
    r.check(ns, 25)?;
    let mut strokes = Vec::with_capacity(ns);
    let vec3 = |r: &mut Reader| -> Result<Vec3> {
        let v = Vec3::new(r.f32()?, r.f32()?, r.f32()?);
        if v.is_finite() { Ok(v) } else { Err(Error::Corrupt("stroke change is not a number".into())) }
    };
    for _ in 0..ns {
        let brush = text(&mut r)?;
        let made = r.u64()?;
        let strength = r.f32()?;
        let flags = r.u8()?;
        let group = r.u32()?;
        let n = r.u32()? as usize;
        r.check(n, 16)?;
        let vs: Vec<u32> = (0..n).map(|_| r.u32()).collect::<Result<_>>()?;
        if vs.iter().any(|&v| v as usize >= vertex_count) || vs.windows(2).any(|w| w[0] >= w[1]) {
            return Err(Error::Corrupt("stroke refers to a missing point".into()));
        }
        let deltas: Vec<Vec3> = (0..n).map(|_| vec3(&mut r)).collect::<Result<_>>()?;
        let colors: Vec<Vec3> = if flags & 2 != 0 {
            r.check(n, 12)?;
            (0..n).map(|_| vec3(&mut r)).collect::<Result<_>>()?
        } else {
            Vec::new()
        };
        if !strength.is_finite() {
            return Err(Error::Corrupt("stroke strength is not a number".into()));
        }
        let group = (flags & 1 != 0).then_some(group).filter(|g| groups.iter().any(|x| x.id == *g));
        strokes.push(crate::SavedStroke {
            brush,
            made,
            strength,
            group,
            vertices: vs,
            deltas,
            colors,
            recipe: Vec::new(),
            native: None,
            native_color: None,
        });
    }
    Ok(crate::SavedStrokes { vertices, groups, strokes, parts: Vec::new() })
}

fn encode_curve(c: &crate::SavedCurve) -> Vec<u8> {
    let mut b = Vec::new();
    let f = |b: &mut Vec<u8>, x: f32| b.extend_from_slice(&x.to_le_bytes());
    let u = |b: &mut Vec<u8>, x: u32| b.extend_from_slice(&x.to_le_bytes());
    u(&mut b, c.points.len() as u32);
    for list in [&c.points, &c.rest] {
        for (p, n) in list {
            for x in p.to_array().into_iter().chain(n.to_array()) {
                f(&mut b, x);
            }
        }
    }
    for &(r, s) in &c.weights {
        f(&mut b, r);
        f(&mut b, s);
    }
    b.push(c.closed as u8);
    f(&mut b, c.radius_pt);
    f(&mut b, c.world_per_pt);
    f(&mut b, c.strength);
    b.push(c.falloff);
    f(&mut b, c.pressure);
    u(&mut b, c.vertices);
    u(&mut b, c.triangles);
    b
}

fn decode_reference(raw: &[u8]) -> Result<crate::ReferenceImage> {
    let invalid = || Error::Corrupt("invalid reference image".into());
    let mut r = Reader { data: raw, pos: 0 };
    if r.u8()? != 1 {
        return Err(invalid());
    }
    let axis = *crate::ReferenceAxis::ALL.get(r.u8()? as usize).ok_or_else(invalid)?;
    let flags = r.u8()?;
    let name_len = r.u32()? as usize;
    if name_len > 1024 {
        return Err(invalid());
    }
    let name = String::from_utf8_lossy(r.take(name_len)?).into_owned();
    let size = [r.u32()?, r.u32()?];
    let center = Vec3::new(r.f32()?, r.f32()?, r.f32()?);
    let width = r.f32()?;
    let opacity = r.f32()?;
    let len = crate::ReferenceImage::pixel_bytes(size).ok_or_else(invalid)?;
    if r.remaining() != len
        || !center.is_finite()
        || !width.is_finite()
        || width <= 0.0
        || !opacity.is_finite()
        || !(0.0..=1.0).contains(&opacity)
    {
        return Err(invalid());
    }
    Ok(crate::ReferenceImage {
        size,
        pixels: r.take(len)?.into(),
        placement: crate::ReferencePlacement {
            name,
            axis,
            center,
            width,
            opacity,
            visible: flags & 1 != 0,
            all_views: flags & 2 != 0,
            overlay: flags & 4 != 0,
            quarter_turns: (flags >> 3) & 3,
            fine_rotation: 0.0,
            flip_horizontal: flags & 32 != 0,
            flip_vertical: flags & 64 != 0,
        },
    })
}

fn decode_alpha(raw: &[u8]) -> Result<crate::AlphaData> {
    let mut r = Reader { data: raw, pos: 0 };
    let name_len = r.u32()? as usize;
    let name = String::from_utf8_lossy(r.take(name_len)?).into_owned();
    let size = r.u32()?;
    let n = (size as usize).checked_mul(size as usize).ok_or_else(truncated)?;
    if size == 0 {
        return Err(Error::Corrupt("empty alpha".into()));
    }
    r.check(n, 2)?;
    let data =
        (0..n).map(|_| Ok(u16::from_le_bytes(r.take(2)?.try_into().expect("2 bytes")))).collect::<Result<_>>()?;
    Ok(crate::AlphaData { name, size, data })
}

fn decode_curve(raw: &[u8]) -> Result<crate::SavedCurve> {
    let mut r = Reader { data: raw, pos: 0 };
    let n = r.u32()? as usize;
    r.check(n, 56)?;
    let pairs = |r: &mut Reader| -> Result<Vec<(Vec3, Vec3)>> {
        (0..n)
            .map(|_| {
                let p = Vec3::new(r.f32()?, r.f32()?, r.f32()?);
                let q = Vec3::new(r.f32()?, r.f32()?, r.f32()?);
                Ok((p, q))
            })
            .collect()
    };
    let points = pairs(&mut r)?;
    let rest = pairs(&mut r)?;
    let weights: Vec<(f32, f32)> = (0..n).map(|_| Ok((r.f32()?, r.f32()?))).collect::<Result<_>>()?;
    let c = crate::SavedCurve {
        points,
        rest,
        weights,
        closed: r.u8()? != 0,
        radius_pt: r.f32()?,
        world_per_pt: r.f32()?,
        strength: r.f32()?,
        falloff: r.u8()?,
        pressure: r.f32()?,
        vertices: r.u32()?,
        triangles: r.u32()?,
    };
    let finite = |v: &[(Vec3, Vec3)]| v.iter().all(|(p, q)| p.is_finite() && q.is_finite());
    let ok = n >= 2
        && finite(&c.points)
        && finite(&c.rest)
        && c.weights.iter().all(|(a, b)| a.is_finite() && b.is_finite())
        && [c.radius_pt, c.world_per_pt, c.strength, c.pressure].iter().all(|x| x.is_finite() && *x >= 0.0)
        && c.radius_pt > 0.0
        && c.world_per_pt > 0.0;
    if !ok {
        return Err(Error::Corrupt("bad Curve Move curve".into()));
    }
    Ok(c)
}

const SDF_HEADER_BYTES: usize = 52;
const SDF_PRIMITIVE_BYTES: usize = 26;
const SDF_ROTATED_PRIMITIVE_BYTES: usize = SDF_PRIMITIVE_BYTES + 12;
const SDF_EDITABLE_PRIMITIVE_BYTES: usize = SDF_ROTATED_PRIMITIVE_BYTES + 9;
const SDF_GROUP_BYTES: usize = 48;
const SDF_OPERATION_AMOUNT_BYTES: usize = 4;
const SDF_STROKE_HEADER_BYTES: usize = 13;
const SDF_POINT_BYTES: usize = 12;
const SDF_LOCAL_SCALE_VERSION: u32 = 22;
const SDF_RETAINED_PUSH_VERSION: u32 = 23;
const SDF_SPLINE_RADII_VERSION: u32 = 24;
const SDF_OPERAND_SYMMETRY_VERSION: u32 = 25;
const SDF_OPERAND_STYLES_VERSION: u32 = 26;
const SDF_ARRAY_VERSION: u32 = 27;
// Same records as v27, but older readers only support 16 expanded slots.
const SDF_LARGE_STACK_VERSION: u32 = 28;
const SDF_NESTED_VERSION: u32 = 29;
const SDF_RELIEF_EDGE_VERSION: u32 = 30;
const SDF_SMOOTHING_VERSION: u32 = 31;
const SDF_COLOR_MODE_VERSION: u32 = 32;
const LEGACY_SDF_SLOTS: usize = 16;
const SDF_SYMMETRY_BYTES: usize = 7;
const SDF_STYLE_BYTES: usize = 4;
const MAX_SDF_MODEL_BYTES: usize = SDF_HEADER_BYTES
    + SDF_EDITABLE_PRIMITIVE_BYTES * oxy_mesh::sdf::MAX_SHAPES
    + 4
    + SDF_STROKE_HEADER_BYTES * oxy_mesh::sdf::MAX_BRUSH_STROKES
    + 2 * SDF_POINT_BYTES * oxy_mesh::sdf::MAX_BRUSH_POINTS
    + 1 // SDFM v8 detail flag
    + 8 + 24 * oxy_mesh::sdf::MAX_SOURCE_ELEMENTS // SDFM v11 mesh counts and records
    + 1 // SDFM v12 source flag
    + 4 + SDF_GROUP_BYTES * oxy_mesh::sdf::MAX_SHAPES // SDFM v14 groups
    + (1 + SDF_POINT_BYTES * oxy_mesh::sdf::MAX_SPLINE_CONTROLS) * oxy_mesh::sdf::MAX_SHAPES // SDFM v18 controls
    + 2 * SDF_OPERATION_AMOUNT_BYTES * oxy_mesh::sdf::MAX_SHAPES // SDFM v19+ operation amounts
    + SDF_POINT_BYTES * oxy_mesh::sdf::MAX_SHAPES // SDFM v22 local scale
    + 4 * oxy_mesh::sdf::MAX_SPLINE_CONTROLS * oxy_mesh::sdf::MAX_SHAPES // SDFM v24 control radii
    + 2 * SDF_SYMMETRY_BYTES * oxy_mesh::sdf::MAX_SHAPES // SDFM v25 operand symmetry
    + 2 * SDF_STYLE_BYTES * oxy_mesh::sdf::MAX_SHAPES + 33 // SDFM v26 styles and color digest
    + 2 * (3 + SDF_POINT_BYTES) * oxy_mesh::sdf::MAX_SHAPES // SDFM v27 arrays
    + oxy_mesh::sdf::MAX_SHAPES // SDFM v29 parents
    + 2 * 5 * oxy_mesh::sdf::MAX_SHAPES // SDFM v30 secondary edges
    + 1 // SDFM v31 mesh smoothing
    + 1; // SDFM v32 continuous colors

fn encode_sdf_boolean(operation: oxy_mesh::sdf::Operation, profile: oxy_mesh::sdf::BlendProfile) -> u8 {
    use oxy_mesh::sdf::{BlendProfile, Operation};
    let op = match operation {
        Operation::Add => 0,
        Operation::Subtract => 1,
        Operation::Intersect => 2,
        Operation::Emboss { .. } => 3,
        Operation::Engrave { .. } => 8,
        Operation::Push { .. } => 9,
        Operation::Shell { .. } => 10,
        Operation::RetainedPush { .. } => 11,
    };
    op | (u8::from(profile == BlendProfile::Chamfer) << 2)
}

fn decode_sdf_boolean(
    code: u8,
    version: u32,
    amount: f32,
) -> Option<(oxy_mesh::sdf::Operation, oxy_mesh::sdf::BlendProfile)> {
    use oxy_mesh::sdf::{BlendProfile, Operation};
    let (operation, profile) =
        if version >= 17 && code & 4 != 0 { (code & !4, BlendProfile::Chamfer) } else { (code, BlendProfile::Smooth) };
    let operation = match operation {
        0 if amount == 0.0 => Operation::Add,
        1 if amount == 0.0 => Operation::Subtract,
        2 if version >= 13 && amount == 0.0 => Operation::Intersect,
        3 if version >= 19 => Operation::Emboss { height: amount },
        8 if version >= 19 => Operation::Engrave { depth: amount },
        9 if version >= 20 => Operation::Push { clearance: amount },
        10 if version >= 21 => Operation::Shell { thickness: amount },
        11 if version >= SDF_RETAINED_PUSH_VERSION => Operation::RetainedPush { gap: amount },
        _ => return None,
    };
    operation.valid().then_some((operation, profile))
}

fn encode_sdf_symmetry(raw: &mut Vec<u8>, symmetry: oxy_mesh::sdf::OperandSymmetry) {
    use oxy_mesh::sdf::{BlendProfile, OperandSymmetry};
    use oxy_mesh::symmetry::Axis;
    let axis_code = |axis| match axis {
        Axis::X => 0,
        Axis::Y => 1,
        Axis::Z => 2,
    };
    let (header, width) = match symmetry {
        OperandSymmetry::None => ([0, 0, 0], 0.0),
        OperandSymmetry::Mirror { axis, width, profile } => {
            ([1, axis_code(axis), u8::from(profile == BlendProfile::Chamfer)], width)
        }
        OperandSymmetry::Radial { axis, repetitions } => ([2, axis_code(axis), repetitions], 0.0),
    };
    raw.extend_from_slice(&header);
    raw.extend_from_slice(&width.to_le_bytes());
}

fn decode_sdf_symmetry(r: &mut Reader<'_>, version: u32) -> Result<oxy_mesh::sdf::OperandSymmetry> {
    use oxy_mesh::sdf::{BlendProfile, OperandSymmetry};
    use oxy_mesh::symmetry::Axis;
    if version < SDF_OPERAND_SYMMETRY_VERSION {
        return Ok(OperandSymmetry::None);
    }
    let invalid = || Error::Corrupt("invalid SDF operand symmetry".into());
    let mode = r.u8()?;
    let axis_code = r.u8()?;
    let parameter = r.u8()?;
    let width = r.f32()?;
    let axis = match axis_code {
        0 => Axis::X,
        1 => Axis::Y,
        2 => Axis::Z,
        _ => return Err(invalid()),
    };
    let symmetry = match mode {
        0 if axis_code == 0 && parameter == 0 && width == 0.0 => OperandSymmetry::None,
        1 if parameter <= 1 => {
            let profile = if parameter == 0 { BlendProfile::Smooth } else { BlendProfile::Chamfer };
            OperandSymmetry::Mirror { axis, width, profile }
        }
        2 if width == 0.0 => OperandSymmetry::Radial { axis, repetitions: parameter },
        _ => return Err(invalid()),
    };
    symmetry.valid().then_some(symmetry).ok_or_else(invalid)
}

fn encode_sdf_model(model: &crate::sdf::SdfModel) -> Vec<u8> {
    use oxy_mesh::sdf::{BlendProfile, BrushOperation, ChiselProfile, EdgeProfile, OperandSymmetry, Operation, Shape};

    let extended = model.triangles == 0
        || model.primitives.iter().any(|p| {
            !matches!(p.shape, Shape::Sphere { .. } | Shape::Box { .. })
                || p.operation == Operation::Intersect
                || p.blend != 0.0
                || !p.enabled
        });
    let mut operations = model.primitives.iter().map(|p| p.operation).chain(model.groups.iter().map(|g| g.operation));
    let styles = model
        .styles
        .shapes
        .iter()
        .take(model.primitives.len())
        .chain(model.styles.groups.iter().take(model.groups.len()));
    let arrays = model.primitives.iter().map(|p| p.array).chain(model.groups.iter().map(|g| g.array));
    let stack = oxy_mesh::sdf::Stack { primitives: &model.primitives, groups: &model.groups };
    let edges = model.primitives.iter().map(|p| p.relief_edge).chain(model.groups.iter().map(|g| g.relief_edge));
    let version = if model.color_blend_mode == oxy_mesh::sdf::ColorBlendMode::Continuous {
        SDF_COLOR_MODE_VERSION
    } else if model.bake_options.smooth_passes != 0 {
        SDF_SMOOTHING_VERSION
    } else if edges.clone().any(|edge| edge.is_some()) {
        SDF_RELIEF_EDGE_VERSION
    } else if stack.has_nested_groups() {
        SDF_NESTED_VERSION
    } else if stack.expanded_len().is_ok_and(|n| n > LEGACY_SDF_SLOTS) {
        SDF_LARGE_STACK_VERSION
    } else if arrays.clone().any(|a| a.is_some()) {
        SDF_ARRAY_VERSION
    } else if styles.clone().any(|style| *style != Default::default()) {
        SDF_OPERAND_STYLES_VERSION
    } else if model.primitives.iter().any(|p| p.symmetry != OperandSymmetry::None)
        || model.groups.iter().any(|g| g.symmetry != OperandSymmetry::None)
    {
        SDF_OPERAND_SYMMETRY_VERSION
    } else if model
        .primitives
        .iter()
        .any(|p| matches!(p.shape, Shape::Spline { controls, .. } if controls.radii().is_some()))
    {
        SDF_SPLINE_RADII_VERSION
    } else if operations.clone().any(|op| matches!(op, Operation::RetainedPush { .. })) {
        SDF_RETAINED_PUSH_VERSION
    } else if model.primitives.iter().any(|p| p.local_scale != Vec3::ONE) {
        SDF_LOCAL_SCALE_VERSION
    } else if operations.clone().any(|op| matches!(op, Operation::Shell { .. })) {
        21
    } else if operations.clone().any(|op| matches!(op, Operation::Push { .. })) {
        20
    } else if operations.any(Operation::is_relief) {
        19
    } else if model.primitives.iter().any(|p| matches!(p.shape, Shape::Spline { .. })) {
        18
    } else if model.primitives.iter().any(|p| p.blend_profile == BlendProfile::Chamfer)
        || model.groups.iter().any(|g| g.blend_profile == BlendProfile::Chamfer)
    {
        17
    } else if model
        .primitives
        .iter()
        .any(|p| matches!(p.shape, Shape::ChamferedBox { .. } | Shape::ProfiledCylinder { .. }))
    {
        16
    } else if model.primitives.iter().any(|p| matches!(p.shape, Shape::TaperedCylinder { .. })) {
        15
    } else if !model.groups.is_empty() {
        14
    } else if extended {
        13
    } else if model.brush_strokes.iter().any(|s| s.operation == BrushOperation::AddClay) {
        12
    } else if model.source.is_some() {
        11
    } else if model.brush_strokes.iter().any(|s| s.operation == BrushOperation::Grab) {
        10
    } else if model.brush_strokes.iter().any(|s| s.operation == BrushOperation::HeightAdd) {
        9
    } else if model.adaptive_detail {
        8_u32
    } else if model.brush_strokes.iter().any(|s| matches!(s.operation, BrushOperation::Chisel(_))) {
        7
    } else if model.brush_strokes.iter().any(|s| s.operation.is_mask()) {
        6
    } else if model.brush_strokes.iter().any(|s| s.operation == BrushOperation::DepthCarve) {
        5
    } else if model.brush_strokes.iter().any(|s| s.amount != 0.0 || s.operation == BrushOperation::Smooth) {
        4
    } else if !model.brush_strokes.is_empty() {
        3
    } else if model.primitives.iter().any(|p| p.shape.degrees() != Vec3::ZERO) {
        2
    } else {
        1
    };
    let record_bytes = match version {
        1 => SDF_PRIMITIVE_BYTES,
        13..=18 => SDF_EDITABLE_PRIMITIVE_BYTES,
        19..=21 => SDF_EDITABLE_PRIMITIVE_BYTES + SDF_OPERATION_AMOUNT_BYTES,
        SDF_LOCAL_SCALE_VERSION..=SDF_SPLINE_RADII_VERSION => {
            SDF_EDITABLE_PRIMITIVE_BYTES + SDF_OPERATION_AMOUNT_BYTES + SDF_POINT_BYTES
        }
        SDF_OPERAND_SYMMETRY_VERSION..=SDF_COLOR_MODE_VERSION => {
            SDF_EDITABLE_PRIMITIVE_BYTES + SDF_OPERATION_AMOUNT_BYTES + SDF_POINT_BYTES + SDF_SYMMETRY_BYTES
        }
        _ => SDF_ROTATED_PRIMITIVE_BYTES,
    };
    let mut raw = Vec::with_capacity(SDF_HEADER_BYTES + record_bytes * model.primitives.len());
    raw.extend_from_slice(&version.to_le_bytes());
    raw.extend_from_slice(&model.resolution.to_le_bytes());
    raw.extend_from_slice(&(model.primitives.len() as u32).to_le_bytes());
    raw.extend_from_slice(&model.vertices.to_le_bytes());
    raw.extend_from_slice(&model.triangles.to_le_bytes());
    raw.extend_from_slice(&model.surface);
    for primitive in &model.primitives {
        let (kind, size, rounding) = match primitive.shape {
            Shape::Spline { controls, radius, .. } => {
                (if controls.radii().is_some() { 10 } else { 9 }, Vec3::new(radius, 0.0, 0.0), 0.0)
            }
            Shape::Sphere { radius } => (0, Vec3::new(radius, 0.0, 0.0), 0.0),
            Shape::Box { size, .. } => (1, size, 0.0),
            Shape::Cylinder { radius, height, .. } => (2, Vec3::new(radius, height, 0.0), 0.0),
            Shape::ChamferedBox { size, width, .. } => (6, size, width),
            Shape::ProfiledCylinder { radius, height, profile, width, .. } => {
                let kind = match profile {
                    EdgeProfile::Fillet => 7,
                    EdgeProfile::Chamfer => 8,
                };
                (kind, Vec3::new(radius, height, 0.0), width)
            }
            Shape::TaperedCylinder { bottom_radius, top_radius, height, .. } => {
                (5, Vec3::new(bottom_radius, top_radius, height), 0.0)
            }
            Shape::Capsule { radius, length, .. } => (3, Vec3::new(radius, length, 0.0), 0.0),
            Shape::RoundedBox { size, rounding, .. } => (4, size, rounding),
        };
        raw.push(kind);
        raw.push(encode_sdf_boolean(primitive.operation, primitive.blend_profile));
        if version >= 19 {
            raw.extend_from_slice(&primitive.operation.distance_parameter().to_le_bytes());
        }
        for value in primitive.center.to_array().into_iter().chain(size.to_array()) {
            raw.extend_from_slice(&value.to_le_bytes());
        }
        if version >= 2 {
            for value in primitive.shape.degrees().to_array() {
                raw.extend_from_slice(&value.to_le_bytes());
            }
        }
        if version >= 13 {
            raw.extend_from_slice(&rounding.to_le_bytes());
            raw.extend_from_slice(&primitive.blend.to_le_bytes());
            raw.push(u8::from(primitive.enabled));
        }
        if version >= SDF_LOCAL_SCALE_VERSION {
            for factor in primitive.local_scale.to_array() {
                raw.extend_from_slice(&factor.to_le_bytes());
            }
        }
        if version >= SDF_OPERAND_SYMMETRY_VERSION {
            encode_sdf_symmetry(&mut raw, primitive.symmetry);
        }
        if let Shape::Spline { controls, .. } = primitive.shape {
            raw.push(controls.as_slice().len() as u8);
            for value in controls.as_slice().iter().flat_map(|point| point.to_array()) {
                raw.extend_from_slice(&value.to_le_bytes());
            }
            if let Some(radii) = controls.radii() {
                for radius in radii {
                    raw.extend_from_slice(&radius.to_le_bytes());
                }
            }
        }
    }
    if version >= 3 {
        raw.extend_from_slice(&(model.brush_strokes.len() as u32).to_le_bytes());
        for stroke in &model.brush_strokes {
            raw.push(match stroke.operation {
                BrushOperation::Add => 0,
                BrushOperation::Subtract => 1,
                BrushOperation::Smooth => 2,
                BrushOperation::DepthCarve => 3,
                BrushOperation::PaintMask => 4,
                BrushOperation::EraseMask => 5,
                BrushOperation::ClearMask => 6,
                BrushOperation::Chisel(ChiselProfile::Flat) => 7,
                BrushOperation::Chisel(ChiselProfile::VGroove) => 8,
                BrushOperation::HeightAdd => 9,
                BrushOperation::Grab => 10,
                BrushOperation::AddClay => 11,
            });
            raw.extend_from_slice(&stroke.radius.to_le_bytes());
            if version >= 4 {
                raw.extend_from_slice(&stroke.amount.to_le_bytes());
            }
            raw.extend_from_slice(&(stroke.points.len() as u32).to_le_bytes());
            for value in stroke.points.iter().chain(&stroke.normals).flat_map(|point| point.to_array()) {
                raw.extend_from_slice(&value.to_le_bytes());
            }
        }
    }
    if version >= 8 {
        raw.push(u8::from(model.adaptive_detail));
    }
    if version >= 12 {
        raw.push(u8::from(model.source.is_some()));
    }
    if let Some(source) = &model.source {
        raw.extend_from_slice(&(source.positions().len() as u32).to_le_bytes());
        raw.extend_from_slice(&(source.triangles().len() as u32).to_le_bytes());
        for value in source.positions().iter().flat_map(|p| p.to_array()) {
            raw.extend_from_slice(&value.to_le_bytes());
        }
        for index in source.triangles().iter().flatten() {
            raw.extend_from_slice(&index.to_le_bytes());
        }
    }
    if version >= 14 {
        raw.extend_from_slice(&(model.groups.len() as u32).to_le_bytes());
        for g in &model.groups {
            raw.extend_from_slice(&[
                g.start as u8,
                g.count as u8,
                encode_sdf_boolean(g.operation, g.blend_profile),
                u8::from(g.enabled),
            ]);
            if version >= 19 {
                raw.extend_from_slice(&g.operation.distance_parameter().to_le_bytes());
            }
            for value in g
                .pivot
                .to_array()
                .into_iter()
                .chain(g.center.to_array())
                .chain(g.degrees.to_array())
                .chain([g.scale, g.blend])
            {
                raw.extend_from_slice(&value.to_le_bytes());
            }
            if version >= SDF_OPERAND_SYMMETRY_VERSION {
                encode_sdf_symmetry(&mut raw, g.symmetry);
            }
        }
    }
    if version >= SDF_OPERAND_STYLES_VERSION {
        for style in styles {
            raw.push(u8::from(style.color.is_some()) | (u8::from(style.paint_only) << 1));
            raw.extend_from_slice(&style.color.unwrap_or([0; 3]));
        }
        raw.push(u8::from(model.baked_colors.is_some()));
        if let Some(color_digest) = model.baked_colors {
            raw.extend_from_slice(&color_digest);
        }
    }
    if version >= SDF_ARRAY_VERSION {
        for array in arrays {
            let Some(array) = array else {
                raw.push(0);
                continue;
            };
            raw.push(1 + u8::from(array.enabled));
            raw.push(array.count);
            raw.push(u8::from(array.space == oxy_mesh::sdf::ArraySpace::Local));
            for value in array.spacing.to_array() {
                raw.extend_from_slice(&value.to_le_bytes());
            }
        }
    }
    if version >= SDF_NESTED_VERSION {
        for i in 0..stack.groups.len() {
            raw.push(stack.group_parent(i).map_or(0, |j| u8::try_from(j.saturating_add(1)).unwrap_or(u8::MAX)));
        }
    }
    if version >= SDF_RELIEF_EDGE_VERSION {
        for edge in edges {
            if let Some(edge) = edge {
                raw.push(match edge.profile {
                    BlendProfile::Smooth => 1,
                    BlendProfile::Chamfer => 2,
                });
                raw.extend_from_slice(&edge.width.to_le_bytes());
            } else {
                raw.push(0);
            }
        }
    }
    if version >= SDF_SMOOTHING_VERSION {
        raw.push(model.bake_options.smooth_passes);
    }
    if version >= SDF_COLOR_MODE_VERSION {
        raw.push(1);
    }
    raw
}

fn decode_sdf_model(raw: &[u8]) -> Result<crate::sdf::SdfModel> {
    use oxy_mesh::sdf::{
        BrushOperation, BrushStroke, ChiselProfile, EdgeProfile, Group, MAX_BRUSH_POINTS, MAX_BRUSH_STROKES,
        MAX_RESOLUTION, MAX_SHAPES, MAX_SOURCE_ELEMENTS, MAX_SPLINE_CONTROLS, MAX_STROKE_POINTS, MIN_RESOLUTION,
        MeshSource, OperandStyle, OperandStyles, Primitive, Shape, SplinePoints, Stack,
    };

    let invalid = || Error::Corrupt("invalid SDF recipe".into());
    let mut r = Reader { data: raw, pos: 0 };
    let version = r.u32()?;
    let record_bytes = match version {
        1 => SDF_PRIMITIVE_BYTES,
        2..=12 => SDF_ROTATED_PRIMITIVE_BYTES,
        13..=18 => SDF_EDITABLE_PRIMITIVE_BYTES,
        19..=21 => SDF_EDITABLE_PRIMITIVE_BYTES + SDF_OPERATION_AMOUNT_BYTES,
        SDF_LOCAL_SCALE_VERSION..=SDF_SPLINE_RADII_VERSION => {
            SDF_EDITABLE_PRIMITIVE_BYTES + SDF_OPERATION_AMOUNT_BYTES + SDF_POINT_BYTES
        }
        SDF_OPERAND_SYMMETRY_VERSION..=SDF_COLOR_MODE_VERSION => {
            SDF_EDITABLE_PRIMITIVE_BYTES + SDF_OPERATION_AMOUNT_BYTES + SDF_POINT_BYTES + SDF_SYMMETRY_BYTES
        }
        _ => return Err(invalid()),
    };
    let resolution = r.u32()?;
    let count = r.u32()? as usize;
    if count > MAX_SHAPES
        || !(MIN_RESOLUTION..=MAX_RESOLUTION).contains(&resolution)
        || (version < 3 && (count == 0 || raw.len() != SDF_HEADER_BYTES + record_bytes * count))
    {
        return Err(invalid());
    }
    let vertices = r.u32()?;
    let triangles = r.u32()?;
    let surface = r.take(32)?.try_into().expect("32 bytes");
    r.check(count, record_bytes)?;
    let mut primitives = Vec::with_capacity(count);
    for _ in 0..count {
        let kind = r.u8()?;
        let code = r.u8()?;
        let amount = if version >= 19 { r.f32()? } else { 0.0 };
        let (operation, blend_profile) = decode_sdf_boolean(code, version, amount).ok_or_else(invalid)?;
        let center = Vec3::new(r.f32()?, r.f32()?, r.f32()?);
        let size = Vec3::new(r.f32()?, r.f32()?, r.f32()?);
        let degrees = if version >= 2 { Vec3::new(r.f32()?, r.f32()?, r.f32()?) } else { Vec3::ZERO };
        let (rounding, blend, enabled) = if version >= 13 {
            let rounding = r.f32()?;
            let blend = r.f32()?;
            let enabled = match r.u8()? {
                0 => false,
                1 => true,
                _ => return Err(invalid()),
            };
            (rounding, blend, enabled)
        } else {
            (0.0, 0.0, true)
        };
        let local_scale =
            if version >= SDF_LOCAL_SCALE_VERSION { Vec3::new(r.f32()?, r.f32()?, r.f32()?) } else { Vec3::ONE };
        let symmetry = decode_sdf_symmetry(&mut r, version)?;
        let shape = match kind {
            0 if size.y == 0.0 && size.z == 0.0 && degrees == Vec3::ZERO && rounding == 0.0 => {
                Shape::Sphere { radius: size.x }
            }
            1 if rounding == 0.0 => Shape::Box { size, degrees },
            2 if version >= 13 && size.z == 0.0 && rounding == 0.0 => {
                Shape::Cylinder { radius: size.x, height: size.y, degrees }
            }
            3 if version >= 13 && size.z == 0.0 && rounding == 0.0 => {
                Shape::Capsule { radius: size.x, length: size.y, degrees }
            }
            4 if version >= 13 => Shape::RoundedBox { size, rounding, degrees },
            5 if version >= 15 && rounding == 0.0 => {
                Shape::TaperedCylinder { bottom_radius: size.x, top_radius: size.y, height: size.z, degrees }
            }
            6 if version >= 16 => Shape::ChamferedBox { size, width: rounding, degrees },
            7 | 8 if version >= 16 && size.z == 0.0 => Shape::ProfiledCylinder {
                radius: size.x,
                height: size.y,
                width: rounding,
                degrees,
                profile: if kind == 7 { EdgeProfile::Fillet } else { EdgeProfile::Chamfer },
            },
            9 | 10
                if (kind == 9 && version >= 18 || kind == 10 && version >= SDF_SPLINE_RADII_VERSION)
                    && size.y == 0.0
                    && size.z == 0.0
                    && rounding == 0.0 =>
            {
                let count = r.u8()? as usize;
                if !(2..=MAX_SPLINE_CONTROLS).contains(&count) {
                    return Err(invalid());
                }
                let mut controls = [Vec3::ZERO; MAX_SPLINE_CONTROLS];
                for point in &mut controls[..count] {
                    *point = Vec3::new(r.f32()?, r.f32()?, r.f32()?);
                }
                let mut controls = SplinePoints::new(&controls[..count]).ok_or_else(invalid)?;
                if kind == 10 {
                    let mut radii = [0.0; MAX_SPLINE_CONTROLS];
                    for radius in &mut radii[..count] {
                        *radius = r.f32()?;
                    }
                    controls = controls.with_radii(&radii[..count]).ok_or_else(invalid)?;
                }
                Shape::Spline { controls, radius: size.x, degrees }
            }
            _ => return Err(invalid()),
        };
        let primitive = Primitive {
            shape,
            center,
            local_scale,
            operation,
            blend,
            blend_profile,
            relief_edge: None,
            symmetry,
            array: None,
            enabled,
        };
        if !primitive.valid() {
            return Err(invalid());
        }
        primitives.push(primitive);
    }
    let mut brush_strokes = Vec::new();
    if version >= 3 {
        let count = r.u32()? as usize;
        if count > MAX_BRUSH_STROKES || (count == 0 && version < 8) {
            return Err(invalid());
        }
        let mut total = 0;
        for _ in 0..count {
            let operation = match r.u8()? {
                0 => BrushOperation::Add,
                1 => BrushOperation::Subtract,
                2 if version >= 4 => BrushOperation::Smooth,
                3 if version >= 5 => BrushOperation::DepthCarve,
                4 if version >= 6 => BrushOperation::PaintMask,
                5 if version >= 6 => BrushOperation::EraseMask,
                6 if version >= 6 => BrushOperation::ClearMask,
                7 if version >= 7 => BrushOperation::Chisel(ChiselProfile::Flat),
                8 if version >= 7 => BrushOperation::Chisel(ChiselProfile::VGroove),
                9 if version >= 9 => BrushOperation::HeightAdd,
                10 if version >= 10 => BrushOperation::Grab,
                11 if version >= 12 => BrushOperation::AddClay,
                _ => return Err(invalid()),
            };
            let radius = r.f32()?;
            let amount = if version >= 4 { r.f32()? } else { 0.0 };
            let points = r.u32()? as usize;
            if points > MAX_STROKE_POINTS || total + points > MAX_BRUSH_POINTS {
                return Err(invalid());
            }
            total += points;
            let oriented = matches!(operation, BrushOperation::Chisel(_));
            r.check(points, SDF_POINT_BYTES * if oriented { 2 } else { 1 })?;
            let mut read_path =
                || (0..points).map(|_| Ok(Vec3::new(r.f32()?, r.f32()?, r.f32()?))).collect::<Result<_>>();
            let positions = read_path()?;
            let normals = if oriented { read_path()? } else { Vec::new() };
            let stroke = BrushStroke { operation, radius, amount, points: positions, normals };
            if !stroke.valid() {
                return Err(invalid());
            }
            brush_strokes.push(stroke);
        }
    }
    let adaptive_detail = if version >= 8 {
        match r.u8()? {
            0 => false,
            1 => true,
            _ => return Err(invalid()),
        }
    } else {
        false
    };
    let has_source = if version >= 12 {
        match r.u8()? {
            0 => false,
            1 => true,
            _ => return Err(invalid()),
        }
    } else {
        version == 11
    };
    let source = if has_source {
        let positions = r.u32()? as usize;
        let faces = r.u32()? as usize;
        if positions > MAX_SOURCE_ELEMENTS || faces > MAX_SOURCE_ELEMENTS {
            return Err(invalid());
        }
        r.check(positions + faces, 12)?;
        let positions = (0..positions).map(|_| Ok(Vec3::new(r.f32()?, r.f32()?, r.f32()?))).collect::<Result<_>>()?;
        let triangles = (0..faces).map(|_| Ok([r.u32()?, r.u32()?, r.u32()?])).collect::<Result<_>>()?;
        Some(std::sync::Arc::new(MeshSource::new(positions, triangles).map_err(|_| invalid())?))
    } else {
        None
    };
    let mut groups = Vec::new();
    if version >= 14 {
        let count = r.u32()? as usize;
        if (version == 14 && count == 0)
            || count > MAX_SHAPES
            || (version < SDF_NESTED_VERSION && count > primitives.len())
        {
            return Err(invalid());
        }
        let extra = SDF_OPERATION_AMOUNT_BYTES * usize::from(version >= 19)
            + SDF_SYMMETRY_BYTES * usize::from(version >= SDF_OPERAND_SYMMETRY_VERSION);
        r.check(count, SDF_GROUP_BYTES + extra)?;
        for _ in 0..count {
            let start = r.u8()? as usize;
            let count = r.u8()? as usize;
            let code = r.u8()?;
            let enabled = match r.u8()? {
                0 => false,
                1 => true,
                _ => return Err(invalid()),
            };
            let amount = if version >= 19 { r.f32()? } else { 0.0 };
            let (operation, blend_profile) = decode_sdf_boolean(code, version, amount).ok_or_else(invalid)?;
            let mut xyz = || -> Result<Vec3> { Ok(Vec3::new(r.f32()?, r.f32()?, r.f32()?)) };
            let pivot = xyz()?;
            let center = xyz()?;
            let degrees = xyz()?;
            let scale = r.f32()?;
            let blend = r.f32()?;
            let symmetry = decode_sdf_symmetry(&mut r, version)?;
            groups.push(Group {
                parent: None,
                start,
                count,
                pivot,
                center,
                degrees,
                scale,
                operation,
                blend,
                blend_profile,
                relief_edge: None,
                symmetry,
                array: None,
                enabled,
            });
        }
    }
    let mut styles = OperandStyles::default();
    let mut baked_colors = None;
    if version >= SDF_OPERAND_STYLES_VERSION {
        for style in styles.shapes[..primitives.len()].iter_mut().chain(&mut styles.groups[..groups.len()]) {
            let flags = r.u8()?;
            let rgb = [r.u8()?, r.u8()?, r.u8()?];
            if flags & !3 != 0 || (flags & 1 == 0 && rgb != [0; 3]) {
                return Err(invalid());
            }
            *style = OperandStyle { color: (flags & 1 != 0).then_some(rgb), paint_only: flags & 2 != 0 };
        }
        match r.u8()? {
            0 => {}
            1 => baked_colors = Some(r.take(32)?.try_into().expect("32 bytes")),
            _ => return Err(invalid()),
        }
    }
    if version >= SDF_ARRAY_VERSION {
        use oxy_mesh::sdf::{ArraySpace, LinearArray};
        for slot in primitives.iter_mut().map(|p| &mut p.array).chain(groups.iter_mut().map(|g| &mut g.array)) {
            let enabled = match r.u8()? {
                0 => continue,
                1 => false,
                2 => true,
                _ => return Err(invalid()),
            };
            let count = r.u8()?;
            let space = match r.u8()? {
                0 => ArraySpace::World,
                1 => ArraySpace::Local,
                _ => return Err(invalid()),
            };
            let spacing = Vec3::new(r.f32()?, r.f32()?, r.f32()?);
            *slot = Some(LinearArray { enabled, count, spacing, space });
        }
    }
    if version >= SDF_NESTED_VERSION {
        for group in &mut groups {
            group.parent = usize::from(r.u8()?).checked_sub(1);
        }
    }
    if version >= SDF_RELIEF_EDGE_VERSION {
        use oxy_mesh::sdf::{BlendProfile, ReliefEdge};
        let mut found = false;
        for slot in
            primitives.iter_mut().map(|p| &mut p.relief_edge).chain(groups.iter_mut().map(|g| &mut g.relief_edge))
        {
            let profile = match r.u8()? {
                0 => continue,
                1 => BlendProfile::Smooth,
                2 => BlendProfile::Chamfer,
                _ => return Err(invalid()),
            };
            let edge = ReliefEdge { width: r.f32()?, profile };
            if !edge.valid() {
                return Err(invalid());
            }
            *slot = Some(edge);
            found = true;
        }
        if version == SDF_RELIEF_EDGE_VERSION && !found {
            return Err(invalid());
        }
    }
    let mut bake_options = oxy_mesh::sdf::BakeOptions::default();
    if version >= SDF_SMOOTHING_VERSION {
        bake_options.smooth_passes = r.u8()?;
        if !bake_options.valid() || (version == SDF_SMOOTHING_VERSION && bake_options.smooth_passes == 0) {
            return Err(invalid());
        }
    }
    let stack = Stack { primitives: &primitives, groups: &groups };
    let color_blend_mode = if version >= SDF_COLOR_MODE_VERSION {
        if r.u8()? != 1 {
            return Err(invalid());
        }
        oxy_mesh::sdf::ColorBlendMode::Continuous
    } else {
        oxy_mesh::sdf::ColorBlendMode::Legacy
    };
    let slots = stack.expanded_len().map_err(|_| invalid())?;
    if version == SDF_NESTED_VERSION && !stack.has_nested_groups()
        || (version < SDF_NESTED_VERSION && (version == SDF_LARGE_STACK_VERSION) != (slots > LEGACY_SDF_SLOTS))
        || (version == SDF_ARRAY_VERSION && !stack.has_arrays())
    {
        return Err(invalid());
    }
    if r.pos != raw.len()
        || !(source.is_some()
            || primitives.iter().any(|p| p.enabled && p.operation.seeds_surface())
            || (version >= 13 && triangles == 0 && !primitives.is_empty())
            || brush_strokes.iter().any(|s| s.operation.is_additive()))
    {
        return Err(invalid());
    }
    Ok(crate::sdf::SdfModel {
        source,
        primitives,
        groups,
        styles,
        brush_strokes,
        resolution,
        adaptive_detail,
        bake_options,
        color_blend_mode,
        vertices,
        triangles,
        surface,
        baked_colors,
    })
}

fn encode_tubes(tubes: &[crate::TubeRecipe]) -> Vec<u8> {
    let mut b = Vec::new();
    let f = |b: &mut Vec<u8>, x: f32| b.extend_from_slice(&x.to_le_bytes());
    let u = |b: &mut Vec<u8>, x: u32| b.extend_from_slice(&x.to_le_bytes());
    u(&mut b, tubes.len() as u32);
    for t in tubes {
        u(&mut b, t.points.len() as u32);
        for p in &t.points {
            for x in p.to_array() {
                f(&mut b, x);
            }
        }
        for &r in &t.radii {
            f(&mut b, r);
        }
        u(&mut b, t.sides);
        b.push(t.caps as u8);
        b.push(t.mirror as u8);
        f(&mut b, t.mirror_x);
        u(&mut b, t.group);
        // Shaped tubes: the real count is in TUBX; tubes with corners: in
        // TUBC (see the header).
        u(&mut b, t.triangles_in(0));
        for x in t.fingerprint.to_array() {
            f(&mut b, x);
        }
    }
    b
}

fn decode_tubes(raw: &[u8]) -> Result<Vec<crate::TubeRecipe>> {
    let mut r = Reader { data: raw, pos: 0 };
    let count = r.u32()? as usize;
    r.check(count, 30)?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let n = r.u32()? as usize;
        r.check(n, 16)?;
        let points: Vec<Vec3> = (0..n).map(|_| Ok(Vec3::new(r.f32()?, r.f32()?, r.f32()?))).collect::<Result<_>>()?;
        let radii: Vec<f32> = (0..n).map(|_| r.f32()).collect::<Result<_>>()?;
        let sides = r.u32()?;
        let caps = r.u8()? != 0;
        let mirror = r.u8()? != 0;
        let mirror_x = r.f32()?;
        let group = r.u32()?;
        let triangles = r.u32()?;
        let fingerprint = Vec3::new(r.f32()?, r.f32()?, r.f32()?);
        let ok = n >= 2
            && (3..=256).contains(&sides)
            && points.iter().all(|p| p.is_finite())
            && radii.iter().all(|x| x.is_finite() && *x > 0.0)
            && mirror_x.is_finite();
        if !ok {
            return Err(Error::Corrupt("invalid tube recipe".into()));
        }
        out.push(crate::TubeRecipe {
            points,
            radii,
            sides,
            caps,
            mirror,
            mirror_x,
            shape: Default::default(),
            sharp: Vec::new(),
            profile: None,
            group,
            triangles,
            fingerprint,
        });
    }
    Ok(out)
}

fn encode_tube_shapes(tubes: &[crate::TubeRecipe]) -> Vec<u8> {
    let mut b = Vec::with_capacity(4 + tubes.len() * 25);
    b.extend_from_slice(&(tubes.len() as u32).to_le_bytes());
    for t in tubes {
        let s = &t.shape;
        b.push(s.braid as u8);
        for x in [s.twist, s.coil_size, s.coil_turns, s.spread, s.braid_turns] {
            b.extend_from_slice(&x.to_le_bytes());
        }
        // The real count is only in the newest section the tube needs.
        b.extend_from_slice(&t.triangles_in(1).to_le_bytes());
    }
    b
}

fn encode_tube_corners(tubes: &[crate::TubeRecipe]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&(tubes.len() as u32).to_le_bytes());
    for t in tubes {
        let sharp: &[bool] = if t.has_corners() { &t.sharp } else { &[] };
        b.extend_from_slice(&(sharp.len() as u32).to_le_bytes());
        b.extend(sharp.iter().map(|&s| s as u8));
        b.extend_from_slice(&t.triangles_in(2).to_le_bytes());
    }
    b
}

fn encode_tube_profiles(tubes: &[crate::TubeRecipe]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&(tubes.len() as u32).to_le_bytes());
    for t in tubes {
        match &t.profile {
            Some(p) => {
                b.extend_from_slice(&(p.points.len() as u32).to_le_bytes());
                b.push(p.smooth as u8);
                for q in &p.points {
                    b.extend_from_slice(&q.x.to_le_bytes());
                    b.extend_from_slice(&q.y.to_le_bytes());
                }
            }
            None => {
                b.extend_from_slice(&0u32.to_le_bytes());
                b.push(0);
            }
        }
        b.extend_from_slice(&t.triangles_in(3).to_le_bytes());
    }
    b
}

fn encode_profile_corners(tubes: &[crate::TubeRecipe]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&(tubes.len() as u32).to_le_bytes());
    for t in tubes {
        let sharp: Vec<bool> = match &t.profile {
            Some(p) if p.has_corners() => (0..p.points.len()).map(|i| p.is_sharp(i)).collect(),
            _ => Vec::new(),
        };
        b.extend_from_slice(&(sharp.len() as u32).to_le_bytes());
        b.extend(sharp.iter().map(|&s| s as u8));
        b.extend_from_slice(&t.triangles_in(4).to_le_bytes());
    }
    b
}

/// Most points a profile may have (the Tube window caps it lower).
const MAX_PROFILE_POINTS: usize = 256;

/// RETURNS: per tube, its profile (None: round) and real triangle count.
fn decode_tube_profiles(raw: &[u8]) -> Result<Vec<(Option<oxy_mesh::primitives::TubeProfile>, u32)>> {
    let mut r = Reader { data: raw, pos: 0 };
    let count = r.u32()? as usize;
    r.check(count, 9)?;
    (0..count)
        .map(|_| {
            let n = r.u32()? as usize;
            if n > MAX_PROFILE_POINTS || n == 1 || n == 2 {
                return Err(Error::Corrupt("invalid tube profile".into()));
            }
            let smooth = match r.u8()? {
                0 => false,
                1 => true,
                _ => return Err(Error::Corrupt("invalid tube profile".into())),
            };
            r.check(n, 8)?;
            let points: Vec<glam::Vec2> =
                (0..n).map(|_| Ok(glam::Vec2::new(r.f32()?, r.f32()?))).collect::<Result<_>>()?;
            if points.iter().any(|p| !p.is_finite() || p.abs().max_element() > 100.0) {
                return Err(Error::Corrupt("invalid tube profile point".into()));
            }
            let triangles = r.u32()?;
            let profile = (n > 0).then_some(oxy_mesh::primitives::TubeProfile { points, smooth, sharp: Vec::new() });
            Ok((profile, triangles))
        })
        .collect()
}

/// RETURNS: per tube, its corner flags (empty: none) and real triangle count.
fn decode_tube_corners(raw: &[u8]) -> Result<Vec<(Vec<bool>, u32)>> {
    let mut r = Reader { data: raw, pos: 0 };
    let count = r.u32()? as usize;
    r.check(count, 8)?;
    (0..count)
        .map(|_| {
            let n = r.u32()? as usize;
            r.check(n, 1)?;
            let sharp = (0..n)
                .map(|_| match r.u8()? {
                    0 => Ok(false),
                    1 => Ok(true),
                    _ => Err(Error::Corrupt("invalid tube corner flag".into())),
                })
                .collect::<Result<Vec<bool>>>()?;
            Ok((sharp, r.u32()?))
        })
        .collect()
}

fn decode_tube_shapes(raw: &[u8]) -> Result<Vec<(oxy_mesh::primitives::TubeShape, u32)>> {
    let mut r = Reader { data: raw, pos: 0 };
    let count = r.u32()? as usize;
    r.check(count, 25)?;
    (0..count)
        .map(|_| {
            let style = r.u8()?;
            let [twist, coil_size, coil_turns, spread, braid_turns] =
                [r.f32()?, r.f32()?, r.f32()?, r.f32()?, r.f32()?];
            let triangles = r.u32()?;
            let shape = oxy_mesh::primitives::TubeShape {
                twist,
                coil_size,
                coil_turns,
                braid: style == 1,
                spread,
                braid_turns,
            };
            let ok = style <= 1
                && [twist, coil_size, coil_turns, spread, braid_turns].iter().all(|x| x.is_finite())
                && (0.0..=MAX_TUBE_SHAPE).contains(&coil_size)
                && (0.0..=1.0).contains(&spread)
                && [twist, coil_turns, braid_turns].iter().all(|x| x.abs() <= MAX_TUBE_SHAPE);
            if ok { Ok((shape, triangles)) } else { Err(Error::Corrupt("invalid tube shape".into())) }
        })
        .collect()
}

const FUR1_MAX_ROOTS: usize = 20_000;

/// A saved coat is the topology signature, region and settings, then a
/// counted array of (face, three barycentric weights, random key).
fn encode_fur(coat: &oxy_mesh::fur::Coat) -> Vec<u8> {
    use oxy_mesh::fur::Region;
    let mut bytes = Vec::with_capacity(33 + coat.roots.len() * 20);
    bytes.extend_from_slice(&coat.topology.to_le_bytes());
    let settings = coat.settings;
    let (region, group) = match settings.region {
        Region::Whole => (0, 0u32),
        Region::Masked => (1, 0),
        Region::Group(group) => (2, group),
    };
    bytes.push(region);
    bytes.extend_from_slice(&group.to_le_bytes());
    for dimension in [settings.spacing, settings.length, settings.width] {
        bytes.extend_from_slice(&dimension.to_le_bytes());
    }
    bytes.extend_from_slice(&settings.seed.to_le_bytes());
    bytes.extend_from_slice(&(coat.roots.len() as u32).to_le_bytes());
    for root in coat.roots.iter() {
        bytes.extend_from_slice(&root.triangle.to_le_bytes());
        for weight in root.weights {
            bytes.extend_from_slice(&weight.to_le_bytes());
        }
        bytes.extend_from_slice(&root.key.to_le_bytes());
    }
    bytes
}

fn decode_fur(raw: &[u8], max_roots: usize) -> Result<oxy_mesh::fur::Coat> {
    use oxy_mesh::fur::{Coat, Region, Root, Settings};
    let mut r = Reader { data: raw, pos: 0 };
    let topology = r.u64()?;
    let region = match (r.u8()?, r.u32()?) {
        (0, 0) => Region::Whole,
        (1, 0) => Region::Masked,
        (2, group) => Region::Group(group),
        _ => return Err(Error::Corrupt("unknown fur region".into())),
    };
    let settings = Settings { region, spacing: r.f32()?, length: r.f32()?, width: r.f32()?, seed: r.u32()? };
    let count = r.u32()? as usize;
    if !settings.valid() || count == 0 || count > max_roots || r.remaining() != count * 20 {
        return Err(Error::Corrupt("invalid fur settings or root count".into()));
    }
    let mut roots = Vec::with_capacity(count);
    for _ in 0..count {
        let triangle = r.u32()?;
        let weights = [r.f32()?, r.f32()?, r.f32()?];
        if !weights.iter().all(|v| (0.0..=1.0).contains(v)) || (weights.iter().sum::<f32>() - 1.0).abs() > 0.001 {
            return Err(Error::Corrupt("invalid fur root weights".into()));
        }
        roots.push(Root { triangle, weights, key: r.u32()? });
    }
    Ok(Coat {
        settings,
        topology,
        roots: roots.into(),
        groom: None,
        locks: Default::default(),
        styles: Default::default(),
        lengths: None,
        rebind_source: None,
    })
}

const MAX_FUR_LOCK_BYTES: u64 = (12 + 28 * oxy_mesh::fur::MAX_LOCKS + 4 * oxy_mesh::fur::MAX_ROOTS) as u64;

/// FLK1: LE topology signature and lock count, then for each lock the
/// u32 anchor and member count, two tangent and three rebind f32 values,
/// followed by the member indices as u32 values.
fn encode_fur_locks(coat: &oxy_mesh::fur::Coat) -> Vec<u8> {
    let mut raw = coat.topology.to_le_bytes().to_vec();
    raw.extend((coat.locks.len() as u32).to_le_bytes());
    for lock in &*coat.locks {
        raw.extend(lock.anchor.to_le_bytes());
        raw.extend((lock.roots.len() as u32).to_le_bytes());
        for value in lock.direction.to_array().into_iter().chain(lock.rebind_heading.to_array()) {
            raw.extend(value.to_le_bytes());
        }
        for root in &*lock.roots {
            raw.extend(root.to_le_bytes());
        }
    }
    raw
}

fn decode_fur_locks(raw: &[u8], coat: &oxy_mesh::fur::Coat) -> Option<Vec<oxy_mesh::fur::Lock>> {
    use oxy_mesh::fur::{Lock, MAX_LOCKS, valid_locks};
    let mut r = Reader { data: raw, pos: 0 };
    let topology = r.u64().ok()?;
    let count = r.u32().ok()? as usize;
    if topology != coat.topology || count > MAX_LOCKS {
        return None;
    }
    let mut locks = Vec::with_capacity(count);
    let mut remaining_roots = coat.roots.len();
    for _ in 0..count {
        let anchor = r.u32().ok()?;
        let roots = r.u32().ok()? as usize;
        remaining_roots = remaining_roots.checked_sub(roots)?;
        let direction = glam::Vec2::new(r.f32().ok()?, r.f32().ok()?);
        let rebind_heading = glam::Vec3::new(r.f32().ok()?, r.f32().ok()?, r.f32().ok()?);
        let roots = (0..roots).map(|_| r.u32().ok()).collect::<Option<_>>()?;
        locks.push(Lock { anchor, roots, direction, rebind_heading, points: Vec::new() });
    }
    (r.remaining() == 0 && valid_locks(&locks, coat.roots.len())).then_some(locks)
}

const MAX_FUR_LOCK_POINT_BYTES: u64 = (12 + oxy_mesh::fur::MAX_LOCKS * (8 + 8 * oxy_mesh::fur::MAX_LOCK_POINTS)) as u64;

fn encode_fur_lock_points(coat: &oxy_mesh::fur::Coat) -> Vec<u8> {
    let mut raw = coat.topology.to_le_bytes().to_vec();
    raw.extend((coat.locks.len() as u32).to_le_bytes());
    for lock in &*coat.locks {
        raw.extend(lock.anchor.to_le_bytes());
        raw.extend((lock.points.len() as u32).to_le_bytes());
        for point in &lock.points {
            raw.extend(point.x.to_le_bytes());
            raw.extend(point.y.to_le_bytes());
        }
    }
    raw
}

fn decode_fur_lock_points(raw: &[u8], coat: &oxy_mesh::fur::Coat) -> Option<Vec<oxy_mesh::fur::Lock>> {
    use oxy_mesh::fur::{MAX_LOCK_POINTS, valid_lock_points};
    let mut r = Reader { data: raw, pos: 0 };
    if r.u64().ok()? != coat.topology || r.u32().ok()? as usize != coat.locks.len() {
        return None;
    }
    let mut locks = (*coat.locks).clone();
    for lock in &mut locks {
        let anchor = r.u32().ok()?;
        let count = r.u32().ok()? as usize;
        if anchor != lock.anchor || count > MAX_LOCK_POINTS {
            return None;
        }
        let points = (0..count).map(|_| Some(Vec2::new(r.f32().ok()?, r.f32().ok()?))).collect::<Option<Vec<_>>>()?;
        if !valid_lock_points(&points) {
            return None;
        }
        lock.points = points;
    }
    (r.remaining() == 0).then_some(locks)
}

const MAX_FUR_STYLE_BYTES: u64 = (12 + 21 * oxy_mesh::fur::MAX_LOCKS) as u64;

fn encode_fur_styles(coat: &oxy_mesh::fur::Coat) -> Vec<u8> {
    use oxy_mesh::fur::LockStyle;
    let mut raw = coat.topology.to_le_bytes().to_vec();
    raw.extend((coat.styles.len() as u32).to_le_bytes());
    for style in &*coat.styles {
        match *style {
            LockStyle::Twist { anchor, turns } => {
                raw.push(0);
                raw.extend(anchor.to_le_bytes());
                raw.extend(turns.to_le_bytes());
            }
            LockStyle::Braid { anchors, spacing, tightness } => {
                raw.push(1);
                for anchor in anchors {
                    raw.extend(anchor.to_le_bytes());
                }
                raw.extend(spacing.to_le_bytes());
                raw.extend(tightness.to_le_bytes());
            }
        }
    }
    raw
}

fn decode_fur_styles(raw: &[u8], coat: &oxy_mesh::fur::Coat) -> Option<Vec<oxy_mesh::fur::LockStyle>> {
    use oxy_mesh::fur::{LockStyle, MAX_LOCKS, valid_styles};
    let mut r = Reader { data: raw, pos: 0 };
    let topology = r.u64().ok()?;
    let count = r.u32().ok()? as usize;
    if topology != coat.topology || count > MAX_LOCKS || count > coat.locks.len() {
        return None;
    }
    let mut styles = Vec::with_capacity(count);
    for _ in 0..count {
        styles.push(match r.u8().ok()? {
            0 => LockStyle::Twist { anchor: r.u32().ok()?, turns: r.f32().ok()? },
            1 => LockStyle::Braid {
                anchors: [r.u32().ok()?, r.u32().ok()?, r.u32().ok()?],
                spacing: r.f32().ok()?,
                tightness: r.f32().ok()?,
            },
            _ => return None,
        });
    }
    (r.remaining() == 0 && valid_styles(&styles, &coat.locks)).then_some(styles)
}

fn decode_fur_lengths(raw: &[u8], coat: &oxy_mesh::fur::Coat) -> Result<Vec<f32>> {
    let mut r = Reader { data: raw, pos: 0 };
    if r.u64()? != coat.topology || r.remaining() != coat.roots.len() * 4 {
        return Err(Error::Corrupt("fur lengths do not match the saved roots".into()));
    }
    (0..coat.roots.len())
        .map(|_| {
            let length = r.f32()?;
            if !length.is_finite() || length < 0.0 {
                return Err(Error::Corrupt("invalid fur length".into()));
            }
            Ok(length)
        })
        .collect()
}

/// The coat's topology signature followed by three f32 vectors per root.
fn encode_fur_rebind(topology: u64, source: &[oxy_mesh::fur::RebindSample]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(8 + source.len() * 36);
    bytes.extend_from_slice(&topology.to_le_bytes());
    for sample in source {
        for v in [sample.point, sample.normal, sample.heading] {
            for component in v.to_array() {
                bytes.extend_from_slice(&component.to_le_bytes());
            }
        }
    }
    bytes
}

fn decode_fur_rebind(raw: &[u8], coat: &oxy_mesh::fur::Coat) -> Result<Vec<oxy_mesh::fur::RebindSample>> {
    let mut r = Reader { data: raw, pos: 0 };
    if r.u64()? != coat.topology || r.remaining() != coat.roots.len() * 36 {
        return Err(Error::Corrupt("invalid fur rebind sample count or topology".into()));
    }
    (0..coat.roots.len())
        .map(|_| {
            let mut vec = || Ok::<_, Error>(glam::Vec3::new(r.f32()?, r.f32()?, r.f32()?));
            let sample = oxy_mesh::fur::RebindSample { point: vec()?, normal: vec()?, heading: vec()? };
            if sample.valid() { Ok(sample) } else { Err(Error::Corrupt("invalid fur rebind sample".into())) }
        })
        .collect()
}

fn encode_groom(groom: &oxy_mesh::fur::Groom) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(4 + groom.guide_roots.len() * 12 + groom.influences.len() * 18);
    bytes.extend_from_slice(&(groom.guide_roots.len() as u32).to_le_bytes());
    for (&root, direction) in groom.guide_roots.iter().zip(&groom.directions) {
        bytes.extend_from_slice(&root.to_le_bytes());
        bytes.extend_from_slice(&direction.x.to_le_bytes());
        bytes.extend_from_slice(&direction.y.to_le_bytes());
    }
    for influence in groom.influences.iter() {
        for guide in influence.guides {
            bytes.extend_from_slice(&guide.to_le_bytes());
        }
        for weight in influence.weights {
            bytes.extend_from_slice(&weight.to_le_bytes());
        }
    }
    bytes
}

fn decode_groom(raw: &[u8], roots: usize) -> Result<oxy_mesh::fur::Groom> {
    use oxy_mesh::fur::{Groom, Influence};
    let mut r = Reader { data: raw, pos: 0 };
    let guides = r.u32()? as usize;
    if guides == 0 || guides > roots || r.remaining() != guides * 12 + roots * 18 {
        return Err(Error::Corrupt("invalid fur guide count".into()));
    }
    let mut seen = vec![false; roots];
    let mut guide_roots = Vec::with_capacity(guides);
    let mut directions = Vec::with_capacity(guides);
    for _ in 0..guides {
        let root = r.u32()?;
        let direction = glam::Vec2::new(r.f32()?, r.f32()?);
        if root as usize >= roots || seen[root as usize] || !direction.is_finite() || direction.length_squared() > 1.001
        {
            return Err(Error::Corrupt("invalid fur guide".into()));
        }
        seen[root as usize] = true;
        guide_roots.push(root);
        directions.push(direction);
    }
    let mut influences = Vec::with_capacity(roots);
    for _ in 0..roots {
        let mut links = [0u16; 3];
        for link in &mut links {
            *link = u16::from_le_bytes(r.take(2)?.try_into().expect("2 bytes"));
        }
        let weights = [r.f32()?, r.f32()?, r.f32()?];
        let total = weights.iter().sum::<f32>();
        if links.iter().any(|&index| index as usize >= guides)
            || !weights.iter().all(|w| (0.0..=1.0).contains(w))
            || (total != 0.0 && (total - 1.0).abs() > 0.001)
        {
            return Err(Error::Corrupt("invalid fur guide weights".into()));
        }
        influences.push(Influence { guides: links, weights });
    }
    Ok(Groom { guide_roots: guide_roots.into(), influences: influences.into(), directions })
}

/// One instancer's bytes in `INST` / `INS2` (see the header).
const INSTANCER_BYTES: usize = 47;
/// `INS3` adds a trailing spacing float for scatter-on-mask / scatter-on-group.
const INSTANCER_BYTES_V3: usize = 51;

fn encode_orient(orient: oxy_mesh::instances::Orient) -> u8 {
    use oxy_mesh::instances::Orient;
    match orient {
        Orient::World => 0,
        Orient::LongestEdge => 1,
        Orient::FirstEdge => 2,
        Orient::Random => 3,
        Orient::Flow => 4,
    }
}

fn decode_orient(v: u8) -> Result<oxy_mesh::instances::Orient> {
    use oxy_mesh::instances::Orient;
    match v {
        0 => Ok(Orient::World),
        1 => Ok(Orient::LongestEdge),
        2 => Ok(Orient::FirstEdge),
        3 => Ok(Orient::Random),
        4 => Ok(Orient::Flow),
        _ => Err(Error::Corrupt("unknown instance orientation".into())),
    }
}

fn encode_instancer_body(b: &mut Vec<u8>, ins: &crate::SavedInstancer, v3: bool) {
    use oxy_mesh::instances::{Place, SizeMode};
    let s = &ins.settings;
    b.extend_from_slice(&ins.source.to_le_bytes());
    let (place, group, spacing) = match s.place {
        Place::Faces => (0u8, 0u32, 0.0f32),
        Place::Points => (1, 0, 0.0),
        Place::Group(g) => (2, g, 0.0),
        Place::Mask(threshold) => (3, threshold.to_bits(), 0.0),
        Place::Scatter(spacing) => (4, spacing.to_bits(), 0.0),
        Place::ScatterMask { spacing, threshold } => (5, threshold.to_bits(), spacing),
        Place::ScatterGroup { spacing, group } => (6, group, spacing),
    };
    b.push(place);
    b.extend_from_slice(&group.to_le_bytes());
    b.push(encode_orient(s.orient));
    for x in s.direction.to_array() {
        b.extend_from_slice(&x.to_le_bytes());
    }
    b.push(match s.size_mode {
        SizeMode::Absolute => 0,
        SizeMode::Face => 1,
    });
    for x in [s.size, s.offset, s.spin, s.vary_size, s.vary_spin] {
        b.extend_from_slice(&x.to_le_bytes());
    }
    b.extend_from_slice(&s.seed.to_le_bytes());
    if v3 {
        b.extend_from_slice(&spacing.to_bits().to_le_bytes());
    }
}

fn encode_instancers(list: &[crate::SavedInstancer]) -> Vec<u8> {
    let mut b = Vec::with_capacity(4 + list.len() * INSTANCER_BYTES);
    b.extend_from_slice(&(list.len() as u32).to_le_bytes());
    for ins in list {
        // INS2 must not emit place 5/6; callers only pass lists without them.
        encode_instancer_body(&mut b, ins, false);
    }
    b
}

fn encode_instancers_v3(list: &[crate::SavedInstancer]) -> Vec<u8> {
    let mut b = Vec::with_capacity(4 + list.len() * INSTANCER_BYTES_V3);
    b.extend_from_slice(&(list.len() as u32).to_le_bytes());
    for ins in list {
        encode_instancer_body(&mut b, ins, true);
    }
    b
}

fn decode_instancer_record(r: &mut Reader<'_>, extended: bool, v3: bool) -> Result<crate::SavedInstancer> {
    use oxy_mesh::instances::{Place, Settings, SizeMode};
    let source = r.u32()?;
    let place_byte = r.u8()?;
    let group_bits = r.u32()?;
    let orient = decode_orient(r.u8()?)?;
    let direction = Vec3::new(r.f32()?, r.f32()?, r.f32()?);
    let size_mode = match r.u8()? {
        0 => SizeMode::Absolute,
        1 => SizeMode::Face,
        _ => return Err(Error::Corrupt("unknown instance size".into())),
    };
    let [size, offset, spin, vary_size, vary_spin] = [r.f32()?, r.f32()?, r.f32()?, r.f32()?, r.f32()?];
    let seed = r.u32()?;
    let trailer_spacing = if v3 {
        let bits = r.u32()?;
        f32::from_bits(bits)
    } else {
        0.0
    };
    let place = match place_byte {
        0 => Place::Faces,
        1 => Place::Points,
        2 => Place::Group(group_bits),
        3 if extended && (0.01..=1.0).contains(&f32::from_bits(group_bits)) => Place::Mask(f32::from_bits(group_bits)),
        4 if extended && f32::from_bits(group_bits).is_finite() && f32::from_bits(group_bits) > 0.0 => {
            Place::Scatter(f32::from_bits(group_bits))
        }
        5 if v3
            && trailer_spacing.is_finite()
            && trailer_spacing > 0.0
            && (0.01..=1.0).contains(&f32::from_bits(group_bits)) =>
        {
            Place::ScatterMask { spacing: trailer_spacing, threshold: f32::from_bits(group_bits) }
        }
        6 if v3 && trailer_spacing.is_finite() && trailer_spacing > 0.0 => {
            Place::ScatterGroup { spacing: trailer_spacing, group: group_bits }
        }
        _ => return Err(Error::Corrupt("unknown or invalid instance placement".into())),
    };
    let finite = direction.is_finite() && [size, offset, spin, vary_size, vary_spin].iter().all(|x| x.is_finite());
    if !finite || size <= 0.0 {
        return Err(Error::Corrupt("invalid instance settings".into()));
    }
    Ok(crate::SavedInstancer {
        source,
        settings: Settings {
            place,
            orient,
            direction,
            size_mode,
            size,
            offset,
            spin,
            vary_size: vary_size.clamp(0.0, 1.0),
            vary_spin: vary_spin.clamp(0.0, 1.0),
            seed,
            gradient: None,
        },
    })
}

fn decode_instancers(raw: &[u8], extended: bool) -> Result<Vec<crate::SavedInstancer>> {
    let mut r = Reader { data: raw, pos: 0 };
    let count = r.u32()? as usize;
    r.check(count, INSTANCER_BYTES)?;
    (0..count).map(|_| decode_instancer_record(&mut r, extended, false)).collect()
}

fn decode_instancers_v3(raw: &[u8]) -> Result<Vec<crate::SavedInstancer>> {
    let mut r = Reader { data: raw, pos: 0 };
    let count = r.u32()? as usize;
    r.check(count, INSTANCER_BYTES_V3)?;
    (0..count).map(|_| decode_instancer_record(&mut r, true, true)).collect()
}

fn encode_instance_gradients(instancers: &[crate::SavedInstancer]) -> Vec<u8> {
    let count = instancers.iter().filter(|ins| ins.settings.gradient.is_some()).count();
    let mut bytes = Vec::with_capacity(4 + count * 29);
    bytes.extend_from_slice(&(count as u32).to_le_bytes());
    for (index, ins) in instancers.iter().enumerate() {
        let Some(g) = ins.settings.gradient else { continue };
        bytes.extend_from_slice(&(index as u32).to_le_bytes());
        bytes.push(g.axis as u8);
        for value in g.size.into_iter().chain(g.spacing) {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
    }
    bytes
}

fn decode_instance_gradients(raw: &[u8], instancers: &mut [crate::SavedInstancer]) -> Result<()> {
    use oxy_mesh::instances::{GradientAxis, ScaleGradient};
    let mut r = Reader { data: raw, pos: 0 };
    let count = r.u32()? as usize;
    r.check(count, 29)?;
    if count > instancers.len() {
        return Err(Error::Corrupt("too many instance gradients".into()));
    }
    let mut profiles = Vec::with_capacity(count);
    for _ in 0..count {
        let index = r.u32()? as usize;
        let axis = *GradientAxis::ALL
            .get(r.u8()? as usize)
            .ok_or_else(|| Error::Corrupt("invalid instance gradient axis".into()))?;
        let size = [r.f32()?, r.f32()?, r.f32()?];
        let spacing = [r.f32()?, r.f32()?, r.f32()?];
        let gradient = ScaleGradient { axis, size, spacing };
        if index >= instancers.len() || profiles.last().is_some_and(|(prev, _)| index <= *prev) || !gradient.is_valid()
        {
            return Err(Error::Corrupt("invalid instance gradient".into()));
        }
        profiles.push((index, gradient));
    }
    for (index, gradient) in profiles {
        instancers[index].settings.gradient = Some(gradient);
    }
    Ok(())
}

/// Bound on a tube's twist, coil and braid numbers in a file: far past
/// what the Tube window offers, but keeps a damaged file from asking for a
/// mesh too fine to build.
const MAX_TUBE_SHAPE: f32 = 1000.0;

fn encode_cage(c: &oxy_mesh::retopo::Cage) -> Vec<u8> {
    let mut b = Vec::with_capacity(8 + c.positions.len() * 12 + c.faces.len() * 16);
    b.extend_from_slice(&(c.positions.len() as u32).to_le_bytes());
    for p in &c.positions {
        for x in p.to_array() {
            b.extend_from_slice(&x.to_le_bytes());
        }
    }
    // Every face as four corners: triangles end in NONE, n-gons are split
    // into triangles (a reader that knows `PLYC` gets them back from it).
    let mut quads: Vec<[u32; 4]> = Vec::with_capacity(c.faces.len());
    for f in &c.faces {
        match f.as_quad() {
            Some(q) => quads.push(q),
            None => quads.extend(
                oxy_mesh::retopo::ear_clip(&c.positions, &f.corners)
                    .into_iter()
                    .map(|[a, b, c]| [a, b, c, oxy_mesh::retopo::NONE]),
            ),
        }
    }
    b.extend_from_slice(&(quads.len() as u32).to_le_bytes());
    for f in &quads {
        for i in f {
            b.extend_from_slice(&i.to_le_bytes());
        }
    }
    b
}

/// `PLYC`: the cage's faces with any number of corners, and their face
/// groups. When present it replaces the faces read from `CAGE` (the
/// positions still come from there).
///
/// ```text
/// count:u32  then per face: corners:u32  index:u32 * corners  group:u32
/// ```
fn encode_poly_faces(c: &oxy_mesh::retopo::Cage) -> Vec<u8> {
    let mut b = Vec::with_capacity(4 + c.faces.iter().map(|f| 8 + f.len() * 4).sum::<usize>());
    b.extend_from_slice(&(c.faces.len() as u32).to_le_bytes());
    for f in &c.faces {
        b.extend_from_slice(&(f.len() as u32).to_le_bytes());
        for i in &f.corners {
            b.extend_from_slice(&i.to_le_bytes());
        }
        b.extend_from_slice(&f.group.to_le_bytes());
    }
    b
}

/// `CRSE`: crease weights of cage edges, for smooth subdivision. Point
/// numbers are the cage's (as in `CAGE`); weights run from 0 (smooth) to 1
/// (sharp). Versions without it read the cage without creases.
///
/// ```text
/// count:u32  then per crease: a:u32  b:u32  weight:f32
/// ```
fn encode_creases(list: &[([u32; 2], f32)]) -> Vec<u8> {
    let mut b = Vec::with_capacity(4 + list.len() * 12);
    b.extend_from_slice(&(list.len() as u32).to_le_bytes());
    for ([x, y], w) in list {
        b.extend_from_slice(&x.to_le_bytes());
        b.extend_from_slice(&y.to_le_bytes());
        b.extend_from_slice(&w.to_le_bytes());
    }
    b
}

fn decode_creases(raw: &[u8], vertex_count: usize) -> Result<Vec<([u32; 2], f32)>> {
    let mut r = Reader { data: raw, pos: 0 };
    let n = r.u32()? as usize;
    r.check(n, 12)?;
    (0..n)
        .map(|_| {
            let (a, b, w) = (r.u32()?, r.u32()?, r.f32()?);
            if a as usize >= vertex_count || b as usize >= vertex_count || !w.is_finite() {
                return Err(Error::Corrupt("crease refers to a missing point".into()));
            }
            Ok(([a, b], w))
        })
        .collect()
}

fn decode_poly_faces(raw: &[u8], vertex_count: usize) -> Result<Vec<oxy_mesh::retopo::Face>> {
    let mut r = Reader { data: raw, pos: 0 };
    let n = r.u32()? as usize;
    r.check(n, 20)?;
    let mut faces = Vec::with_capacity(n);
    for _ in 0..n {
        let k = r.u32()? as usize;
        if k < 3 {
            return Err(Error::Corrupt("cage polygon with fewer than three corners".into()));
        }
        r.check(k, 4)?;
        let corners: Vec<u32> = (0..k).map(|_| r.u32()).collect::<Result<_>>()?;
        if corners.iter().any(|&i| i as usize >= vertex_count) {
            return Err(Error::Corrupt("cage polygon refers to a missing vertex".into()));
        }
        let group = r.u32()?;
        faces.push(oxy_mesh::retopo::Face::with_group(corners, group));
    }
    Ok(faces)
}

fn decode_cage(raw: &[u8]) -> Result<oxy_mesh::retopo::Cage> {
    use oxy_mesh::retopo::NONE;
    let mut r = Reader { data: raw, pos: 0 };
    let n = r.u32()? as usize;
    r.check(n, 12)?;
    let positions: Vec<Vec3> = (0..n).map(|_| Ok(Vec3::new(r.f32()?, r.f32()?, r.f32()?))).collect::<Result<_>>()?;
    let f = r.u32()? as usize;
    r.check(f, 16)?;
    let mut faces = Vec::with_capacity(f);
    for _ in 0..f {
        let face = [r.u32()?, r.u32()?, r.u32()?, r.u32()?];
        let ok = face[..3].iter().all(|&i| (i as usize) < n) && (face[3] == NONE || (face[3] as usize) < n);
        if !ok {
            return Err(Error::Corrupt("cage face refers to a missing vertex".into()));
        }
        faces.push(oxy_mesh::retopo::Face::new(if face[3] == NONE { face[..3].to_vec() } else { face.to_vec() }));
    }
    if !positions.iter().all(|p| p.is_finite()) {
        return Err(Error::Corrupt("cage has non-finite positions".into()));
    }
    Ok(oxy_mesh::retopo::Cage { positions, faces, ..Default::default() })
}

fn decode_piece(raw: &[u8]) -> Result<PieceData> {
    let mut r = Reader { data: raw, pos: 0 };
    let name_len = r.u32()? as usize;
    let name = String::from_utf8_lossy(r.take(name_len)?).into_owned();
    let visible = r.u8()? != 0;
    let v = r.u32()? as usize;
    let t = r.u32()? as usize;
    r.check(v, 16)?;
    r.check(t, 17)?;
    let mut m = MeshData::default();
    m.positions.reserve(v);
    for _ in 0..v {
        m.positions.push(Vec3::new(r.f32()?, r.f32()?, r.f32()?));
    }
    m.triangles.reserve(t);
    for _ in 0..t {
        let tri = [r.u32()?, r.u32()?, r.u32()?];
        if tri.iter().any(|&i| i as usize >= v) {
            return Err(Error::Corrupt("triangle index out of range".into()));
        }
        m.triangles.push(tri);
    }
    m.mask = (0..v).map(|_| r.f32()).collect::<Result<_>>()?;
    m.groups = (0..t).map(|_| r.u32()).collect::<Result<_>>()?;
    m.hidden = (0..t).map(|_| r.u8().map(|b| b != 0)).collect::<Result<_>>()?;
    Ok(PieceData {
        name,
        visible,
        mesh: m,
        multires: None,
        vertex_map: None,
        symmetry_center: None,
        symmetry: None,
        cage: None,
        tubes: Vec::new(),
        gnm_recipe: None,
        sdf_model: None,
        curve: None,
        strokes: None,
        sculpt_checkpoint: None,
        material: None,
        matcap_color: None,
        render_material: Default::default(),
        render_textures: Default::default(),
        rig: None,
        follows_parent_pose: false,
        parent_joint: None,
        instancers: Vec::new(),
        fur: None,
        fur_colors: None,
        parent: None,
        link: None,
        own_level: None,
        spheres: None,
        skin_of: None,
        polygons: None,
    })
}

/// The `POLY` section (see the table at the top).
fn encode_polygons(p: &crate::SavedPolygons) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(8 + (p.diagonals.len() + p.ngon_edges.len()) * 8);
    for list in [&p.diagonals, &p.ngon_edges] {
        bytes.extend_from_slice(&(list.len() as u32).to_le_bytes());
        for v in list.iter().flatten() {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
    }
    bytes
}

/// Read a `POLY` section for a piece of `points` points.
/// RETURNS: an error when it's cut short or names a missing point.
fn decode_polygons(raw: &[u8], points: usize) -> Result<crate::SavedPolygons> {
    let mut r = Reader { data: raw, pos: 0 };
    let mut list = || -> Result<Vec<[u32; 2]>> {
        let n = r.u32()? as usize;
        r.check(n, 8)?;
        (0..n)
            .map(|_| {
                let e = [r.u32()?, r.u32()?];
                if e.iter().any(|&v| v as usize >= points) {
                    return Err(Error::Corrupt("polygon edge point out of range".into()));
                }
                Ok(e)
            })
            .collect()
    };
    let diagonals = list()?;
    let ngon_edges = list()?;
    Ok(crate::SavedPolygons { diagonals, ngon_edges })
}

fn encode_uv_seams(seams: &[[u32; 2]]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(4 + seams.len() * 8);
    bytes.extend_from_slice(&(seams.len() as u32).to_le_bytes());
    for v in seams.iter().flatten() {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    bytes
}

fn decode_uv_seams(raw: &[u8]) -> Result<Vec<[u32; 2]>> {
    let mut r = Reader { data: raw, pos: 0 };
    let count = r.u32()? as usize;
    r.check(count, 8)?;
    (0..count).map(|_| Ok([r.u32()?, r.u32()?])).collect()
}

fn encode_uv_pins(pins: &[u32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(4 + pins.len() * 4);
    bytes.extend_from_slice(&(pins.len() as u32).to_le_bytes());
    for pin in pins {
        bytes.extend_from_slice(&pin.to_le_bytes());
    }
    bytes
}

fn decode_uv_pins(raw: &[u8]) -> Result<Vec<u32>> {
    let mut r = Reader { data: raw, pos: 0 };
    let count = r.u32()? as usize;
    r.check(count, 4)?;
    (0..count).map(|_| r.u32()).collect()
}

fn encode_uvs(uv: &[[oxy_mesh::Vec2; 3]]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(4 + uv.len() * 24);
    bytes.extend_from_slice(&(uv.len() as u32).to_le_bytes());
    for corner in uv.iter().flatten() {
        bytes.extend_from_slice(&corner.x.to_le_bytes());
        bytes.extend_from_slice(&corner.y.to_le_bytes());
    }
    bytes
}

fn decode_uvs(raw: &[u8], triangles: usize) -> Result<Option<Vec<[oxy_mesh::Vec2; 3]>>> {
    let mut r = Reader { data: raw, pos: 0 };
    let n = r.u32()? as usize;
    if n != triangles {
        return Ok(None);
    }
    (0..n)
        .map(|_| {
            let mut uv = || -> Result<oxy_mesh::Vec2> { Ok(oxy_mesh::Vec2::new(r.f32()?, r.f32()?)) };
            Ok([uv()?, uv()?, uv()?])
        })
        .collect::<Result<_>>()
        .map(Some)
}

fn encode_multires(mr: &Multires) -> Vec<u8> {
    let (tris, levels, active) = mr.parts();
    let mut b = Vec::new();
    b.extend_from_slice(&(levels.len() as u32).to_le_bytes());
    b.extend_from_slice(&(active as u32).to_le_bytes());
    b.extend_from_slice(&(tris.len() as u32).to_le_bytes());
    for t in tris {
        for i in t {
            b.extend_from_slice(&i.to_le_bytes());
        }
    }
    for pos in levels {
        b.extend_from_slice(&(pos.len() as u32).to_le_bytes());
        for p in pos {
            for c in p.to_array() {
                b.extend_from_slice(&c.to_le_bytes());
            }
        }
    }
    b
}

/// The polygons that follow the `MRES` layout in `MRCC`.
fn encode_base_polygons(b: &mut Vec<u8>, base: &oxy_mesh::multires::BasePolygons) {
    let u = |b: &mut Vec<u8>, x: u32| b.extend_from_slice(&x.to_le_bytes());
    let faces = base.offsets.len() - 1;
    u(b, faces as u32);
    for f in 0..faces {
        let k = &base.corners[base.offsets[f] as usize..base.offsets[f + 1] as usize];
        u(b, k.len() as u32);
        k.iter().for_each(|&c| u(b, c));
        let t = &base.tris[base.tri_offsets[f] as usize..base.tri_offsets[f + 1] as usize];
        u(b, t.len() as u32);
        t.iter().for_each(|&c| u(b, c));
    }
    u(b, base.creases.len() as u32);
    for ([x, y], w) in base.creases {
        u(b, *x);
        u(b, *y);
        b.extend_from_slice(&w.to_le_bytes());
    }
}

fn decode_multires_cc(raw: &[u8]) -> Result<Multires> {
    let mut r = Reader { data: raw, pos: 0 };
    let (tris, levels, active) = decode_multires_parts(&mut r)?;
    let faces = r.u32()? as usize;
    r.check(faces, 16)?;
    let (mut offsets, mut corners, mut tri_offsets, mut face_tris) = (vec![0u32], Vec::new(), vec![0u32], Vec::new());
    for _ in 0..faces {
        let n = r.u32()? as usize;
        r.check(n, 4)?;
        for _ in 0..n {
            corners.push(r.u32()?);
        }
        offsets.push(corners.len() as u32);
        let m = r.u32()? as usize;
        r.check(m, 4)?;
        for _ in 0..m {
            face_tris.push(r.u32()?);
        }
        tri_offsets.push(face_tris.len() as u32);
    }
    let nc = r.u32()? as usize;
    r.check(nc, 12)?;
    let creases = (0..nc).map(|_| Ok(([r.u32()?, r.u32()?], r.f32()?))).collect::<Result<Vec<_>>>()?;
    let base = oxy_mesh::multires::OwnedBasePolygons { offsets, corners, tri_offsets, tris: face_tris, creases };
    Multires::from_catmull_clark_parts(tris, base, levels, active)
        .ok_or_else(|| Error::Corrupt("quad subdivision levels don't match".into()))
}

/// Base triangles, every level's positions and the active level: the
/// `MRES` layout, which `MRCC` starts with.
type MultiresParts = (Vec<[u32; 3]>, Vec<Vec<Vec3>>, usize);

fn decode_multires(raw: &[u8]) -> Result<Multires> {
    let mut r = Reader { data: raw, pos: 0 };
    let (tris, levels, active) = decode_multires_parts(&mut r)?;
    Multires::from_parts(tris, levels, active).ok_or_else(|| Error::Corrupt("subdivision levels don't match".into()))
}

fn decode_multires_parts(r: &mut Reader) -> Result<MultiresParts> {
    let level_count = r.u32()? as usize;
    let active = r.u32()? as usize;
    if level_count == 0 || level_count > 16 || active >= level_count {
        return Err(Error::Corrupt("bad subdivision level header".into()));
    }
    let t = r.u32()? as usize;
    r.check(t, 12)?;
    let tris = (0..t).map(|_| Ok([r.u32()?, r.u32()?, r.u32()?])).collect::<Result<Vec<_>>>()?;
    let mut levels = Vec::with_capacity(level_count);
    for _ in 0..level_count {
        let v = r.u32()? as usize;
        r.check(v, 12)?;
        levels.push((0..v).map(|_| Ok(Vec3::new(r.f32()?, r.f32()?, r.f32()?))).collect::<Result<Vec<_>>>()?);
    }
    Ok((tris, levels, active))
}

/// Write atomically: temp file in the same directory, flush, then rename.
pub fn save(scene: &SceneData, path: &Path) -> Result<()> {
    if scene.pieces.iter().filter_map(|p| p.gnm_recipe.as_ref()).any(|r| !r.valid()) {
        return Err(Error::Corrupt("invalid GNM controls".into()));
    }
    for model in scene.pieces.iter().filter_map(|piece| piece.sdf_model.as_ref()) {
        let stack = oxy_mesh::sdf::Stack { primitives: &model.primitives, groups: &model.groups };
        if !model.bake_options.valid() || !stack.valid() {
            return Err(Error::Corrupt("invalid SDF stack".into()));
        }
    }
    write_atomic(&RealFs, path, &encode(scene)).map_err(Error::Io)
}

/// The file operations [`write_atomic`] uses, so tests can make them fail
/// the way network drives do.
trait SaveFs {
    fn create(&self, path: &Path) -> io::Result<std::fs::File> {
        std::fs::File::create(path)
    }
    fn sync(&self, f: &std::fs::File) -> io::Result<()> {
        f.sync_all()
    }
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        std::fs::rename(from, to)
    }
}

struct RealFs;
impl SaveFs for RealFs {}

/// Write `bytes` to `path` without ever leaving it half-written: write a
/// temporary file next to it, then rename it over `path` (architecture
/// invariant 6).
///
/// Network drives (SMB in particular, issue #117) refuse some of the steps
/// a local disk allows, so each has a fallback that keeps the guarantee:
/// - a hidden (dot) temporary file may be refused: use a visible name;
/// - the full flush to disk (`F_FULLFSYNC` on macOS) may be unsupported:
///   log it and go on, since the data is written and closing the file
///   hands it to the server;
/// - renaming over an existing file may be refused: move the old file
///   aside first and put it back if the new one can't take its place.
///
/// Afterwards the file must exist with the right size, or it's an error.
fn write_atomic(fs: &impl SaveFs, path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let file_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "project".into());
    let pid = std::process::id();
    let context = |what: String| move |e: io::Error| io::Error::new(e.kind(), format!("{what}: {e}"));
    let hidden = dir.join(format!(".{file_name}.{pid}.tmp"));
    let visible = dir.join(format!("{file_name}.{pid}.tmp"));
    let (tmp, mut f) = match fs.create(&hidden) {
        Ok(f) => (hidden, f),
        Err(first) => {
            log::warn!("could not create {} ({first}); trying a visible temporary file", hidden.display());
            let f = fs.create(&visible).map_err(context(format!("could not create a file in {}", dir.display())))?;
            (visible, f)
        }
    };
    let cleanup = |e: io::Error| {
        let _ = std::fs::remove_file(&tmp);
        e
    };
    f.write_all(bytes).map_err(context(format!("could not write {}", tmp.display()))).map_err(cleanup)?;
    if let Err(e) = fs.sync(&f) {
        // Not a reason to fail: the bytes are written; this drive just
        // can't promise they're on its disk yet.
        log::warn!("the drive holding {} doesn't support a full flush ({e}); saving without it", dir.display());
    }
    drop(f);
    // On Windows, `rename` replaces an existing file as well.
    if let Err(e) = fs.rename(&tmp, path) {
        if !path.exists() {
            let _ = std::fs::remove_file(&tmp);
            return Err(context(format!("could not move the saved file into place as {}", path.display()))(e));
        }
        log::warn!("could not replace {} directly ({e}); moving the old file aside first", path.display());
        let aside = dir.join(format!("{file_name}.{pid}.old"));
        fs.rename(path, &aside).map_err(context(format!("could not replace {}", path.display()))).map_err(cleanup)?;
        if let Err(e) = fs.rename(&tmp, path) {
            // Put the old file back; it was never modified.
            let _ = fs.rename(&aside, path);
            let _ = std::fs::remove_file(&tmp);
            return Err(context(format!("could not replace {}", path.display()))(e));
        }
        let _ = std::fs::remove_file(&aside);
    }
    match std::fs::metadata(path) {
        Ok(m) if m.len() == bytes.len() as u64 => Ok(()),
        Ok(m) => Err(io::Error::other(format!(
            "{} has {} bytes after saving, not {}; the drive didn't keep the file",
            path.display(),
            m.len(),
            bytes.len()
        ))),
        Err(e) => Err(context(format!("{} isn't there after saving", path.display()))(e)),
    }
}

pub fn load(path: &Path) -> Result<SceneData> {
    decode(&std::fs::read(path)?)
}

#[cfg(test)]
mod tests {
    #[test]
    fn matcap_colors_round_trip_with_the_existing_material_keys() {
        use crate::viewport::MatcapColor;

        let mut data = sample();
        data.matcap_color = MatcapColor { tint: [90, 134, 211], brightness: 126 };
        data.pieces[0].material = Some("preset:jade".into());
        data.pieces[0].matcap_color = Some(MatcapColor { tint: [204, 64, 92], brightness: 68 });
        data.pieces[1].matcap_color = Some(MatcapColor::default());
        let encoded = encode(&data);
        let decoded = decode(&encoded).unwrap();
        assert_eq!(decoded.matcap_color, data.matcap_color);
        for (old, new) in data.pieces.iter().zip(&decoded.pieces) {
            assert_eq!(new.matcap_color, old.matcap_color);
            assert_eq!(new.material, old.material);
        }

        data.matcap_color = MatcapColor::default();
        for piece in &mut data.pieces {
            piece.matcap_color = None;
        }
        let old = encode(&data);
        let decoded = decode(&old).unwrap();
        assert_eq!(decoded.matcap_color, MatcapColor::default());
        assert!(decoded.pieces.iter().all(|piece| piece.matcap_color.is_none()));
        assert_eq!(decoded.pieces[0].material.as_deref(), Some("preset:jade"));
    }

    #[test]
    fn fur_effects_save_curves_and_skip_damaged_effects() {
        use oxy_mesh::fur::{Coat, Lock, LockStyle, Settings};
        let mut scene = sample();
        let mut coat = Coat::generate(&scene.pieces[0].mesh, Settings::for_span(2.0));
        assert!(coat.roots.len() >= 4);
        coat.locks = (0..4)
            .map(|anchor| Lock {
                anchor,
                roots: [anchor].into(),
                direction: Vec2::ZERO,
                rebind_heading: Vec3::ZERO,
                points: vec![Vec2::ZERO, Vec2::new(0.4, 0.17), Vec2::new(1.0, 0.3)],
            })
            .collect::<Vec<_>>()
            .into();
        assert!(coat.set_lock_style(0, LockStyle::Twist { anchor: 0, turns: -1.5 }));
        assert!(coat.set_lock_style(1, LockStyle::Braid { anchors: [1, 2, 3], spacing: 0.21, tightness: 0.42 }));
        scene.pieces[0].fur = Some(coat.clone().into());
        let mut bytes = encode(&scene);
        assert_eq!(decode(&bytes).unwrap().pieces[0].fur.as_deref(), Some(&coat));
        let tag = bytes.windows(4).position(|w| w == b"FST1").unwrap();
        bytes[tag + 20] ^= 1;
        let fallback = decode(&bytes).unwrap();
        let fallback = fallback.pieces[0].fur.as_ref().unwrap();
        assert_eq!(fallback.locks, coat.locks);
        assert!(fallback.styles.is_empty());
        let mut raw = encode_fur_styles(&coat);
        raw[26..30].copy_from_slice(&1_u32.to_le_bytes());
        assert!(decode_fur_styles(&raw, &coat).is_none());
    }

    #[test]
    fn sdf_relief_recipes_round_trip_and_validate_model_units() {
        use oxy_mesh::sdf::{BlendProfile, Group, Operation, Primitive, Shape};

        let shape = Shape::Sphere { radius: 1.0 };
        let solid = Primitive::new(shape, Vec3::ZERO, Operation::Add);
        let stamp = Primitive {
            blend: 0.07,
            blend_profile: BlendProfile::Chamfer,
            ..Primitive::new(shape, Vec3::X, Operation::Emboss { height: 0.28 })
        };
        let mut piece = crate::Piece::new("Relief", oxy_mesh::primitives::icosphere(1, 1.0));
        let mut model = crate::sdf::SdfModel::new(vec![solid, stamp, solid], 72, &piece.mesh);
        model.groups.push(Group {
            operation: Operation::Engrave { depth: 0.43 },
            center: Vec3::X,
            scale: 1.3,
            ..Group::new(2, 1, Vec3::ZERO)
        });
        let raw = encode_sdf_model(&model);
        assert_eq!(&raw[..4], &19_u32.to_le_bytes());
        assert_eq!(decode_sdf_model(&raw).unwrap(), model);

        let mut rounded = model.clone();
        rounded.primitives[1].relief_edge =
            Some(oxy_mesh::sdf::ReliefEdge { width: 0.1, profile: BlendProfile::Smooth });
        rounded.groups[0].relief_edge = Some(oxy_mesh::sdf::ReliefEdge { width: 0., profile: BlendProfile::Chamfer });
        let bytes = encode_sdf_model(&rounded);
        assert_eq!(&bytes[..4], &30u32.to_le_bytes());
        let restored = decode_sdf_model(&bytes).unwrap();
        assert_eq!(restored, rounded);
        assert_eq!(encode_sdf_model(&restored), bytes);
        let n = bytes.len();
        assert!(decode_sdf_model(&bytes[..n - 1]).is_err());
        for width in [f32::NAN, f32::INFINITY, -0.1, oxy_mesh::sdf::MAX_SIZE + 1.] {
            let mut bad = bytes.clone();
            bad[n - 4..].copy_from_slice(&width.to_le_bytes());
            assert!(decode_sdf_model(&bad).is_err());
        }
        let mut bad = bytes;
        bad[n - 5] = 3;
        assert!(decode_sdf_model(&bad).is_err());

        let mut invalid_amount = raw;
        let offset = SDF_HEADER_BYTES + SDF_EDITABLE_PRIMITIVE_BYTES + SDF_OPERATION_AMOUNT_BYTES + 2;
        invalid_amount[offset..offset + 4].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(decode_sdf_model(&invalid_amount).is_err());

        piece.sdf_model = Some(Box::new(model.clone()));
        let scene = crate::Scene::new(piece);
        let loaded = decode(&encode(&scene.to_data())).unwrap();
        assert_eq!(loaded.pieces[0].sdf_model.as_deref(), Some(&model));

        model.primitives[1].operation = Operation::Add;
        model.groups[0].operation = Operation::Subtract;
        let old = encode_sdf_model(&model);
        assert_eq!(&old[..4], &17_u32.to_le_bytes());
        assert_eq!(decode_sdf_model(&old).unwrap(), model);
        assert!(decode_sdf_boolean(3, 18, 0.0).is_none());
    }

    #[test]
    fn sdf_push_recipes_round_trip_primitive_and_group_clearance() {
        use oxy_mesh::sdf::{BlendProfile, Group, Operation, Primitive, Shape};

        let sphere = Shape::Sphere { radius: 1.0 };
        let solid = Primitive::new(sphere, Vec3::ZERO, Operation::Add);
        let cutter = Primitive {
            blend: 0.12,
            blend_profile: BlendProfile::Chamfer,
            ..Primitive::new(sphere, Vec3::X, Operation::Push { clearance: 0.22 })
        };
        let mut piece = crate::Piece::new("Clearance", oxy_mesh::primitives::icosphere(1, 1.0));
        let mut model = crate::sdf::SdfModel::new(vec![solid, solid, cutter], 72, &piece.mesh);
        model.groups.push(Group {
            operation: Operation::Push { clearance: 0.0 },
            degrees: Vec3::Y * 35.0,
            scale: 1.5,
            ..Group::new(1, 2, Vec3::ZERO)
        });

        let raw = encode_sdf_model(&model);
        assert_eq!(&raw[..4], &20_u32.to_le_bytes());
        assert_eq!(decode_sdf_model(&raw).unwrap(), model);
        let mut corrupt = raw;
        let offset = SDF_HEADER_BYTES + 2 * (SDF_EDITABLE_PRIMITIVE_BYTES + SDF_OPERATION_AMOUNT_BYTES) + 2;
        corrupt[offset..offset + 4].copy_from_slice(&(-0.01_f32).to_le_bytes());
        assert!(decode_sdf_model(&corrupt).is_err());
        assert!(decode_sdf_boolean(9, 19, 0.0).is_none());

        piece.sdf_model = Some(Box::new(model.clone()));
        let loaded = decode(&encode(&crate::Scene::new(piece).to_data())).unwrap();
        assert_eq!(loaded.pieces[0].sdf_model.as_deref(), Some(&model));
    }

    #[test]
    fn sdf_retained_push_has_a_distinct_recipe_code_and_preserves_clearance_cuts() {
        use oxy_mesh::sdf::{BlendProfile, Group, Operation, Primitive, Shape};

        let shape = Shape::Sphere { radius: 0.6 };
        let old = Operation::Push { clearance: 0.22 };
        let retained = Operation::RetainedPush { gap: 0.12 };
        let mut piece = crate::Piece::new("Retained insert", oxy_mesh::primitives::icosphere(1, 1.0));
        let primitives = vec![
            Primitive::new(shape, Vec3::ZERO, Operation::Add),
            Primitive::new(shape, Vec3::X, old),
            Primitive { enabled: false, ..Primitive::new(shape, Vec3::Y, retained) },
        ];
        let mut model = crate::sdf::SdfModel::new(primitives, 72, &piece.mesh);
        assert_eq!(&encode_sdf_model(&model)[..4], &23_u32.to_le_bytes());
        model.groups.push(Group {
            operation: Operation::RetainedPush { gap: 0.0 },
            degrees: Vec3::Y * 35.0,
            scale: 1.5,
            blend_profile: BlendProfile::Chamfer,
            ..Group::new(2, 1, Vec3::ZERO)
        });
        model.primitives[2].local_scale = Vec3::new(1.1, 0.6, 0.93);
        let raw = encode_sdf_model(&model);
        assert_eq!(&raw[..4], &23_u32.to_le_bytes());
        assert_eq!(decode_sdf_model(&raw).unwrap(), model);
        assert_eq!(encode_sdf_boolean(old, BlendProfile::Smooth), 9);
        assert_eq!(encode_sdf_boolean(retained, BlendProfile::Smooth), 11);
        for v in [20, 22, 23] {
            assert_eq!(decode_sdf_boolean(9, v, 0.22), Some((old, BlendProfile::Smooth)));
        }
        assert!(decode_sdf_boolean(11, 22, 0.12).is_none());
        assert!(decode_sdf_boolean(11, 23, -0.1).is_none());
        assert!(decode_sdf_boolean(15, 23, f32::INFINITY).is_none());

        piece.sdf_model = Some(Box::new(model.clone()));
        let loaded = decode(&encode(&crate::Scene::new(piece).to_data())).unwrap();
        assert_eq!(loaded.pieces[0].sdf_model.as_deref(), Some(&model));
    }

    #[test]
    fn sdf_shell_round_trips_wall_thickness_for_shapes_and_groups() {
        use oxy_mesh::sdf::{Group, Operation, Primitive, Shape};

        let shape = Shape::Sphere { radius: 1.0 };
        let body = Primitive::new(shape, Vec3::ZERO, Operation::Add);
        let shell = Primitive { operation: Operation::Shell { thickness: 0.28 }, ..body };
        let mut piece = crate::Piece::new("Shell", oxy_mesh::primitives::icosphere(1, 1.0));
        let mut model = crate::sdf::SdfModel::new(vec![body, shell, body], 72, &piece.mesh);
        model.groups.push(Group {
            operation: Operation::Shell { thickness: 0.43 },
            scale: 1.5,
            ..Group::new(2, 1, Vec3::ZERO)
        });
        let raw = encode_sdf_model(&model);
        assert_eq!(&raw[..4], &21_u32.to_le_bytes());
        assert_eq!(decode_sdf_model(&raw).unwrap(), model);
        assert!(decode_sdf_boolean(10, 20, 0.28).is_none());

        let mut invalid = raw;
        let offset = SDF_HEADER_BYTES + SDF_EDITABLE_PRIMITIVE_BYTES + SDF_OPERATION_AMOUNT_BYTES + 2;
        invalid[offset..offset + 4].copy_from_slice(&(-0.01_f32).to_le_bytes());
        assert!(decode_sdf_model(&invalid).is_err());

        piece.sdf_model = Some(Box::new(model.clone()));
        let loaded = decode(&encode(&crate::Scene::new(piece).to_data())).unwrap();
        assert_eq!(loaded.pieces[0].sdf_model.as_deref(), Some(&model));
    }

    #[test]
    fn sdf_operand_symmetry_round_trips_with_scaled_splines_and_retained_push() {
        use oxy_mesh::sdf::{BlendProfile, Group, OperandSymmetry, Operation, Primitive, Shape, SplinePoints};
        use oxy_mesh::symmetry::Axis;

        let mut piece = crate::Piece::new("Symmetric stack", oxy_mesh::primitives::icosphere(1, 1.0));
        let spline = Primitive::new(
            Shape::Spline {
                controls: SplinePoints::new(&[Vec3::ZERO, Vec3::Y]).unwrap().with_radii(&[0.2, 0.45]).unwrap(),
                radius: 0.3,
                degrees: Vec3::Z * 25.0,
            },
            Vec3::X,
            Operation::Add,
        )
        .with_local_scale(Vec3::new(1.0, 0.85, 1.5));
        let group = Group { operation: Operation::RetainedPush { gap: 0.1 }, ..Group::new(0, 1, Vec3::ZERO) };
        let mut model = crate::sdf::SdfModel::new(vec![spline], 64, &piece.mesh);
        model.groups.push(group);
        let previous = encode_sdf_model(&model);
        assert_eq!(previous[..4], 24_u32.to_le_bytes());
        assert_eq!(decode_sdf_model(&previous).unwrap(), model);

        model.primitives[0].symmetry = OperandSymmetry::Radial { axis: Axis::Z, repetitions: 6 };
        model.groups[0].symmetry =
            OperandSymmetry::Mirror { axis: Axis::Y, width: 0.3, profile: BlendProfile::Chamfer };
        let raw = encode_sdf_model(&model);
        assert_eq!(raw[..4], 25_u32.to_le_bytes());
        assert_eq!(decode_sdf_model(&raw).unwrap(), model);
        let symmetry_offset =
            SDF_HEADER_BYTES + SDF_EDITABLE_PRIMITIVE_BYTES + SDF_OPERATION_AMOUNT_BYTES + SDF_POINT_BYTES;
        for (field, value) in [(0, 3), (1, 3), (2, 0), (2, 13)] {
            let mut invalid = raw.clone();
            invalid[symmetry_offset + field] = value;
            assert!(decode_sdf_model(&invalid).is_err());
        }
        let mut invalid = raw;
        let width = invalid.len() - SDF_OPERATION_AMOUNT_BYTES;
        invalid[width..].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(decode_sdf_model(&invalid).is_err());

        piece.sdf_model = Some(Box::new(model.clone()));
        let loaded = decode(&encode(&crate::Scene::new(piece).to_data())).unwrap();
        assert_eq!(loaded.pieces[0].sdf_model.as_deref(), Some(&model));
    }

    #[test]
    fn sdf_large_stack_versions_follow_expanded_slots() {
        use oxy_mesh::sdf::{ArraySpace, LinearArray, Operation, Primitive, Shape};
        let mesh = oxy_mesh::primitives::icosphere(0, 1.);
        let p = Primitive::new(Shape::Sphere { radius: 0.25 }, Vec3::ZERO, Operation::Add);
        let array = LinearArray { enabled: true, count: 16, space: ArraySpace::World, spacing: Vec3::X };
        for rows in [vec![p; 64], vec![p.with_array(array); 4], vec![p.with_array(array), p]] {
            let mut model = crate::sdf::SdfModel::new(rows, 32, &mesh);
            let last = model.primitives.len() - 1;
            model.styles.shapes[last].color = Some([42, 54, 212]);
            let mut raw = encode_sdf_model(&model);
            assert_eq!(raw[..4], 28_u32.to_le_bytes());
            assert_eq!(decode_sdf_model(&raw).unwrap(), model);
            raw[0] = 27;
            assert!(decode_sdf_model(&raw).is_err());
        }
        let mut small = crate::sdf::SdfModel::new(vec![p.with_array(array)], 32, &mesh);
        assert_eq!(encode_sdf_model(&small)[0], 27);
        small.primitives = vec![p; 16];
        assert_eq!(encode_sdf_model(&small)[0], 1);
    }

    #[test]
    fn sdf_array_recipe_preserves_source_strokes_and_all_modifier_states() {
        use oxy_mesh::sdf::{
            ArraySpace, BrushOperation, BrushStroke, Group, LinearArray, MeshSource, OperandStyle, OperandSymmetry,
            Operation, Primitive, Shape, SplinePoints,
        };
        use oxy_mesh::symmetry::Axis;

        let mesh = oxy_mesh::primitives::icosphere(1, 1.0);
        let controls = SplinePoints::new(&[Vec3::ZERO, Vec3::Y]).unwrap().with_radii(&[0.2, 0.45]).unwrap();
        let p =
            Primitive::new(Shape::Spline { controls, radius: 0.2, degrees: Vec3::X * 25.0 }, Vec3::X, Operation::Add)
                .with_symmetry(OperandSymmetry::Radial { axis: Axis::Z, repetitions: 3 });
        let mut model = crate::sdf::SdfModel::new(vec![p, Primitive { enabled: false, ..p }, p], 64, &mesh);
        model.groups.push(Group::new(0, 2, Vec3::Y));
        model.styles.shapes[2] = OperandStyle { color: Some([18, 54, 180]), paint_only: true };
        model.source = Some(std::sync::Arc::new(MeshSource::new(mesh.positions, mesh.triangles).unwrap()));
        model.brush_strokes.push(BrushStroke::new(BrushOperation::PaintMask, 0.25, 0.0, vec![Vec3::X]));
        let old = encode_sdf_model(&model);
        assert_eq!(old[..4], 26_u32.to_le_bytes());
        assert_eq!(decode_sdf_model(&old).unwrap(), model);

        let a = LinearArray { enabled: true, count: 2, spacing: Vec3::new(-0.5, 0.0, 0.2), space: ArraySpace::Local };
        model.primitives[1].array = Some(LinearArray { enabled: false, count: 16, ..a });
        model.primitives[2].array = Some(LinearArray { count: 1, space: ArraySpace::World, ..a });
        model.groups[0].array = Some(a);
        let raw = encode_sdf_model(&model);
        assert_eq!(raw[..4], 27_u32.to_le_bytes());
        let decoded = decode_sdf_model(&raw).unwrap();
        assert_eq!(decoded, model);
        assert_eq!(encode_sdf_model(&decoded), raw);
        let group = raw.len() - 15;
        let axis = SDF_HEADER_BYTES + SDF_EDITABLE_PRIMITIVE_BYTES + SDF_OPERATION_AMOUNT_BYTES + SDF_POINT_BYTES + 1;
        for (i, b) in
            [(axis, 9), (group, 3), (group + 1, 0), (group + 1, 17), (group + 1, 8), (group + 2, 2), (old.len() + 2, 0)]
        {
            let mut bad = raw.clone();
            bad[i] = b;
            assert!(decode_sdf_model(&bad).is_err(), "accepted byte {i} = {b}");
        }
        for value in [f32::NAN, f32::INFINITY, 40_000.0] {
            let mut bad = raw.clone();
            bad[group + 3..group + 7].copy_from_slice(&value.to_le_bytes());
            assert!(decode_sdf_model(&bad).is_err());
        }
        assert!(decode_sdf_model(&raw[..raw.len() - 1]).is_err());
    }

    #[test]
    fn sdf_operand_styles_round_trip_including_disabled_operands() {
        use oxy_mesh::sdf::{Group, OperandStyle, OperandStyles, OperandSymmetry, Operation, Primitive, Shape};
        use oxy_mesh::symmetry::Axis;

        let mut piece = crate::Piece::new("Styled stack", oxy_mesh::primitives::icosphere(1, 1.0));
        let mut body = Primitive::new(Shape::Sphere { radius: 1.0 }, Vec3::X * 0.2, Operation::Add);
        body.symmetry = OperandSymmetry::Radial { axis: Axis::Y, repetitions: 3 };
        let disabled = Primitive { enabled: false, ..body };
        let mut model = crate::sdf::SdfModel::new(vec![body, disabled, body], 64, &piece.mesh);
        model.groups.push(Group { enabled: false, ..Group::new(2, 1, Vec3::ZERO) });
        let previous = encode_sdf_model(&model);
        assert_eq!(previous[..4], 25_u32.to_le_bytes());
        assert_eq!(decode_sdf_model(&previous).unwrap().styles, OperandStyles::default());

        let mut styles = OperandStyles::default();
        styles.shapes[0].color = Some([0; 3]);
        styles.shapes[1] = OperandStyle { color: Some([20, 180, 32]), paint_only: true };
        styles.shapes[2].paint_only = true;
        styles.groups[0] = OperandStyle { color: Some([8, 120, 232]), paint_only: true };
        for (i, color) in piece.mesh.color.iter_mut().enumerate() {
            *color = Vec3::new(0.8, i as f32 / 50.0, 0.4);
        }
        model = model.with_styles(styles, &piece.mesh);
        let raw = encode_sdf_model(&model);
        assert_eq!(raw[..4], 26_u32.to_le_bytes());
        assert_eq!(decode_sdf_model(&raw).unwrap(), model);
        let tail = previous.len();
        for (offset, value) in [(tail, 128), (tail + 9, 1), (tail + 16, 2)] {
            let mut invalid = raw.clone();
            invalid[offset] = value;
            assert!(decode_sdf_model(&invalid).is_err());
        }
        assert!(decode_sdf_model(&raw[..raw.len() - 1]).is_err());

        piece.sdf_model = Some(Box::new(model));
        let scene = crate::Scene::new(piece);
        let reopen =
            |scene: &crate::Scene| crate::Scene::from_data(decode(&encode(&scene.to_data())).unwrap()).unwrap();
        let mut opened = reopen(&scene);
        let loaded = opened.active();
        let model = loaded.sdf_model.as_ref().unwrap();
        assert_eq!(model.styles, styles);
        assert!(model.matches(&loaded.mesh));
        assert!(model.matches_baked_colors(&loaded.mesh));

        opened.active_mut().mesh.color[0] = Vec3::Y;
        let reopened = reopen(&opened);
        let loaded = reopened.active();
        let model = loaded.sdf_model.as_ref().unwrap();
        assert!(model.matches(&loaded.mesh));
        assert!(!model.matches_baked_colors(&loaded.mesh));
    }

    #[test]
    fn sdf_local_scale_round_trips_and_older_primitives_use_identity() {
        use oxy_mesh::sdf::{Group, Operation, Primitive, Shape, SplinePoints};

        let mut piece = crate::Piece::new("Scaled stack", oxy_mesh::primitives::icosphere(1, 1.0));
        let cylinder = Primitive::new(
            Shape::Cylinder { radius: 0.55, height: 1.4, degrees: Vec3::new(14.0, -31.0, 8.0) },
            Vec3::ZERO,
            Operation::Add,
        );
        let spline = Primitive::new(
            Shape::Spline {
                controls: SplinePoints::new(&[Vec3::NEG_X, Vec3::Y, Vec3::X]).unwrap(),
                radius: 0.22,
                degrees: Vec3::X * 30.0,
            },
            Vec3::Z,
            Operation::Push { clearance: 0.12 },
        );
        let mut model = crate::sdf::SdfModel::new(vec![cylinder, spline], 72, &piece.mesh);
        model.groups.push(Group { scale: 1.4, degrees: Vec3::Y * 25.0, ..Group::new(0, 2, Vec3::ZERO) });
        let old = encode_sdf_model(&model);
        assert_eq!(&old[..4], &20_u32.to_le_bytes());
        assert_eq!(decode_sdf_model(&old).unwrap(), model);

        model.primitives[0].local_scale = Vec3::new(1.65, 0.8, 0.45);
        model.primitives[1].local_scale = Vec3::new(0.7, 1.1, 1.3);
        let raw = encode_sdf_model(&model);
        assert_eq!(&raw[..4], &22_u32.to_le_bytes());
        assert_eq!(decode_sdf_model(&raw).unwrap(), model);
        for factor in [f32::NAN, f32::INFINITY, 0.0, -1.0, 21.0] {
            let mut corrupt = raw.clone();
            let offset = SDF_HEADER_BYTES + SDF_EDITABLE_PRIMITIVE_BYTES + SDF_OPERATION_AMOUNT_BYTES;
            corrupt[offset..offset + 4].copy_from_slice(&factor.to_le_bytes());
            assert!(decode_sdf_model(&corrupt).is_err());
        }

        piece.sdf_model = Some(Box::new(model.clone()));
        let loaded = decode(&encode(&crate::Scene::new(piece).to_data())).unwrap();
        assert_eq!(loaded.pieces[0].sdf_model.as_deref(), Some(&model));
    }

    #[test]
    fn gnm_controls_are_optional_and_damage_keeps_the_applied_mesh() {
        let piece = crate::Piece::new("Shape", oxy_mesh::primitives::icosphere(1, 1.0));
        let mut data = crate::Scene::new(piece).to_data();
        let plain = encode(&data);
        assert!(!plain.windows(4).any(|t| t == b"GNMR"));
        assert!(decode(&plain).unwrap().pieces[0].gnm_recipe.is_none());
        data.pieces[0].gnm_recipe = Some(Box::new(crate::gnm::GnmRecipe {
            archive: [8; 32],
            pose: Default::default(),
            body: Default::default(),
            translation: Vec3::X,
            weights: vec![0., -0.5, 1.],
        }));
        let bytes = encode(&data);
        assert_eq!(decode(&bytes).unwrap().pieces[0].gnm_recipe, data.pieces[0].gnm_recipe);
        let section = bytes.windows(4).position(|t| t == b"GNMR").unwrap();
        let mut bad = bytes.clone();
        bad[section + 20] ^= 1;
        let mut unknown = bytes;
        unknown[section..section + 4].copy_from_slice(b"GNMX");
        for raw in [bad, unknown] {
            let restored = decode(&raw).unwrap();
            assert!(restored.pieces[0].gnm_recipe.is_none());
            assert_eq!(restored.pieces[0].mesh, data.pieces[0].mesh);
        }
    }

    #[test]
    fn sdf_model_round_trips_and_an_unreadable_section_leaves_the_surface() {
        use oxy_mesh::sdf::{Operation, Primitive, Shape};

        let mut piece = crate::Piece::new("Volume", oxy_mesh::primitives::icosphere(1, 1.0));
        let primitives = vec![
            Primitive::new(Shape::Sphere { radius: 1.0 }, Vec3::ZERO, Operation::Add),
            Primitive::new(Shape::Box { size: Vec3::splat(0.5), degrees: Vec3::ZERO }, Vec3::Y, Operation::Subtract),
        ];
        piece.sdf_model = Some(Box::new(crate::sdf::SdfModel::new(primitives.clone(), 72, &piece.mesh)));
        let scene = crate::Scene::new(piece);
        let data = scene.to_data();
        let bytes = encode(&data);
        let loaded = decode(&bytes).unwrap();
        assert_eq!(loaded.pieces[0].sdf_model, data.pieces[0].sdf_model);
        let mut restored = crate::Scene::from_data(loaded).unwrap();
        let piece = restored.active_mut();
        let model = piece.sdf_model.as_ref().unwrap();
        assert!(model.matches(&piece.mesh));
        piece.mesh.positions[0] += Vec3::Y;
        let changed = crate::Scene::from_data(decode(&encode(&restored.to_data())).unwrap()).unwrap();
        let piece = changed.active();
        let model = piece.sdf_model.as_ref().unwrap();
        assert_eq!(model.primitives, primitives);
        assert!(!model.matches(&piece.mesh));

        let section = bytes.windows(4).position(|tag| tag == b"SDFM").unwrap();
        let mut damaged = bytes.clone();
        damaged[section + 20] ^= 1;
        let mut skipped = bytes;
        skipped[section..section + 4].copy_from_slice(b"SDFX");
        for bytes in [damaged, skipped] {
            let loaded = decode(&bytes).unwrap();
            assert!(loaded.pieces[0].sdf_model.is_none());
            assert_eq!(loaded.pieces[0].mesh, data.pieces[0].mesh);
        }

        let mut raw = encode_sdf_model(data.pieces[0].sdf_model.as_ref().unwrap());
        assert_eq!(raw.len(), SDF_HEADER_BYTES + SDF_PRIMITIVE_BYTES * 2);
        assert_eq!(&raw[..4], &1_u32.to_le_bytes());
        raw[SDF_HEADER_BYTES + 2..SDF_HEADER_BYTES + 6].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(decode_sdf_model(&raw).is_err());
    }

    #[test]
    fn rotated_sdf_stack_round_trips_and_rejects_invalid_angles() {
        use oxy_mesh::sdf::{Operation, Primitive, Shape};

        let mut piece = crate::Piece::new("Volume", oxy_mesh::primitives::icosphere(1, 1.0));
        let primitives = vec![
            Primitive::new(Shape::Sphere { radius: 1.0 }, Vec3::ZERO, Operation::Add),
            Primitive::new(
                Shape::Box { size: Vec3::new(0.8, 0.5, 2.0), degrees: Vec3::new(-32.0, 26.0, 12.0) },
                Vec3::Y,
                Operation::Subtract,
            ),
        ];
        let model = crate::sdf::SdfModel::new(primitives, 64, &piece.mesh);
        let mut raw = encode_sdf_model(&model);
        assert_eq!(&raw[..4], &2_u32.to_le_bytes());
        piece.sdf_model = Some(Box::new(model.clone()));
        let data = crate::Scene::new(piece).to_data();
        let loaded = decode(&encode(&data)).unwrap();
        assert_eq!(loaded.pieces[0].sdf_model.as_deref(), Some(&model));
        assert_eq!(loaded.pieces[0].mesh, data.pieces[0].mesh);
        for invalid in [f32::NAN, 181.0] {
            let rotation = SDF_HEADER_BYTES + SDF_ROTATED_PRIMITIVE_BYTES + SDF_PRIMITIVE_BYTES;
            raw[rotation..rotation + 4].copy_from_slice(&invalid.to_le_bytes());
            assert!(decode_sdf_model(&raw).is_err());
        }
    }

    #[test]
    fn sdf_nested_v29_checks_parent_bytes_and_preserves_earlier_layouts() {
        use oxy_mesh::sdf::{Group, Operation, Primitive, Shape};
        let piece = crate::Piece::new("Nested", oxy_mesh::primitives::icosphere(1, 1.0));
        let sphere = Primitive::new(Shape::Sphere { radius: 0.4 }, Vec3::ZERO, Operation::Add);
        let mut model = crate::sdf::SdfModel::new(vec![sphere], 64, &piece.mesh);
        let g = Group::new(0, 1, Vec3::ZERO);
        model.groups = vec![g, g.with_parent(0), Group { enabled: false, ..g.with_parent(1) }];
        model.styles.groups[2].color = Some([34, 126, 197]);
        let raw = encode_sdf_model(&model);
        assert_eq!(&raw[..4], &29_u32.to_le_bytes());
        let end = raw.len();
        assert_eq!(&raw[end - 3..], &[0, 1, 2]);
        assert_eq!(decode_sdf_model(&raw).unwrap(), model);
        for parents in [[1, 1, 2], [0, 3, 2], [0, 0, 2], [0, 1, 1], [0, 1, 255]] {
            let mut invalid = raw.clone();
            invalid[end - 3..].copy_from_slice(&parents);
            assert!(decode_sdf_model(&invalid).is_err());
        }
        assert!(decode_sdf_model(&raw[..end - 1]).is_err());
        model.groups.truncate(1);
        let old = encode_sdf_model(&model);
        assert_eq!(&old[..4], &14_u32.to_le_bytes());
        assert_eq!(encode_sdf_model(&decode_sdf_model(&old).unwrap()), old);
        model.primitives = vec![sphere; 20];
        model.groups.push(g.with_parent(0));
        assert_eq!(encode_sdf_model(&decode_sdf_model(&encode_sdf_model(&model)).unwrap()), encode_sdf_model(&model));
        let mut downgraded = encode_sdf_model(&model);
        downgraded.truncate(downgraded.len() - 2);
        downgraded[..4].copy_from_slice(&28_u32.to_le_bytes());
        assert!(decode_sdf_model(&downgraded).is_err());
    }

    #[test]
    fn sdf_groups_round_trip_and_reject_overlapping_spans() {
        use oxy_mesh::sdf::{Group, Operation, Primitive, Shape};

        let mut piece = crate::Piece::new("Grouped volume", oxy_mesh::primitives::icosphere(1, 1.0));
        let sphere = Primitive::new(Shape::Sphere { radius: 0.4 }, Vec3::ZERO, Operation::Add);
        let mut model = crate::sdf::SdfModel::new(vec![sphere; 4], 64, &piece.mesh);
        model.groups = vec![
            Group {
                operation: Operation::Subtract,
                scale: 1.25,
                center: Vec3::Y,
                blend: 0.22,
                degrees: Vec3::Z * 90.0,
                ..Group::new(0, 2, Vec3::X)
            },
            Group { operation: Operation::Intersect, enabled: false, ..Group::new(2, 2, Vec3::ZERO) },
        ];
        let mut raw = encode_sdf_model(&model);
        assert_eq!(&raw[..4], &14_u32.to_le_bytes());
        piece.sdf_model = Some(Box::new(model.clone()));
        let data = crate::Scene::new(piece).to_data();
        let loaded = decode(&encode(&data)).unwrap();
        assert_eq!(loaded.pieces[0].sdf_model.as_deref(), Some(&model));
        assert_eq!(loaded.pieces[0].mesh, data.pieces[0].mesh);

        let second_group = raw.len() - SDF_GROUP_BYTES;
        raw[second_group] = 1;
        assert!(decode_sdf_model(&raw).is_err());
        raw[second_group] = 2;
        raw[second_group + 40..second_group + 44].copy_from_slice(&0.0_f32.to_le_bytes());
        assert!(decode_sdf_model(&raw).is_err());
    }

    #[test]
    fn tapered_sdf_cylinders_round_trip_with_and_without_groups() {
        use oxy_mesh::sdf::{Group, Operation, Primitive, Shape};

        let mesh = oxy_mesh::primitives::icosphere(1, 1.0);
        let cone = Primitive::new(
            Shape::TaperedCylinder { bottom_radius: 0.7, top_radius: 0.0, height: 1.8, degrees: Vec3::Z * 27.0 },
            Vec3::X,
            Operation::Add,
        );
        let mut model = crate::sdf::SdfModel::new(vec![cone], 64, &mesh);
        for groups in [vec![], vec![Group::new(0, 1, Vec3::X)]] {
            model.groups = groups;
            let raw = encode_sdf_model(&model);
            assert_eq!(&raw[..4], &15_u32.to_le_bytes());
            assert_eq!(decode_sdf_model(&raw).unwrap(), model);
        }
    }

    #[test]
    fn sdf_edge_profiles_round_trip_in_a_group() {
        use oxy_mesh::sdf::{EdgeProfile, Group, Operation, Primitive, Shape};

        let degrees = Vec3::new(12.0, 30.0, 0.0);
        let mesh = oxy_mesh::primitives::icosphere(1, 1.0);
        let mut model = crate::sdf::SdfModel::new(
            [
                Shape::ChamferedBox { size: Vec3::ONE, width: 0.15, degrees },
                Shape::ProfiledCylinder {
                    radius: 0.5,
                    height: 1.2,
                    profile: EdgeProfile::Fillet,
                    width: 0.12,
                    degrees,
                },
                Shape::ProfiledCylinder {
                    radius: 0.5,
                    height: 1.2,
                    profile: EdgeProfile::Chamfer,
                    width: 0.2,
                    degrees,
                },
            ]
            .map(|shape| Primitive::new(shape, Vec3::X, Operation::Add))
            .to_vec(),
            64,
            &mesh,
        );
        model.groups.push(Group::new(0, 3, Vec3::X));
        let bytes = encode_sdf_model(&model);
        assert_eq!(&bytes[..4], &16_u32.to_le_bytes());
        assert_eq!(decode_sdf_model(&bytes).unwrap(), model);
    }

    #[test]
    fn sdf_chamfer_blends_round_trip_on_primitives_and_groups() {
        use oxy_mesh::sdf::{BlendProfile, Group, Operation, Primitive, Shape};

        let mesh = oxy_mesh::primitives::icosphere(1, 1.0);
        let solid = Primitive::new(Shape::Sphere { radius: 0.5 }, Vec3::ZERO, Operation::Add);
        let cutter =
            Primitive { operation: Operation::Subtract, blend: 0.2, blend_profile: BlendProfile::Chamfer, ..solid };
        let mut model = crate::sdf::SdfModel::new(vec![solid, cutter], 64, &mesh);
        model.groups.push(Group {
            operation: Operation::Intersect,
            blend: 0.16,
            blend_profile: BlendProfile::Chamfer,
            ..Group::new(0, 2, Vec3::ZERO)
        });
        let mut raw = encode_sdf_model(&model);
        assert_eq!(&raw[..4], &17_u32.to_le_bytes());
        assert_eq!(decode_sdf_model(&raw).unwrap(), model);
        raw[SDF_HEADER_BYTES + SDF_EDITABLE_PRIMITIVE_BYTES + 1] |= 8;
        assert!(decode_sdf_model(&raw).is_err());
    }

    #[test]
    fn sdf_spline_controls_round_trip_before_other_records() {
        use oxy_mesh::sdf::{MAX_SPLINE_CONTROLS, Operation, Primitive, Shape, SplinePoints};

        let mesh = oxy_mesh::primitives::icosphere(1, 1.0);
        let points = [Vec3::ZERO, Vec3::Y, Vec3::X, Vec3::Z];
        let spline = Primitive::new(
            Shape::Spline { controls: SplinePoints::new(&points).unwrap(), radius: 0.2, degrees: 35.0 * Vec3::Y },
            Vec3::X,
            Operation::Add,
        );
        let cutter = Primitive::new(Shape::Sphere { radius: 0.5 }, Vec3::X, Operation::Subtract);
        let model = crate::sdf::SdfModel::new(vec![spline, cutter], 64, &mesh);
        let mut raw = encode_sdf_model(&model);
        assert_eq!(&raw[..4], &18_u32.to_le_bytes());
        assert_eq!(decode_sdf_model(&raw).unwrap(), model);

        raw[SDF_HEADER_BYTES + SDF_EDITABLE_PRIMITIVE_BYTES] = (MAX_SPLINE_CONTROLS + 1) as u8;
        assert!(decode_sdf_model(&raw).is_err());
    }

    #[test]
    fn sdf_spline_radii_round_trip_with_uniform_splines_and_retained_push() {
        use oxy_mesh::sdf::{BlendProfile, Group, Operation, Primitive, Shape, SplinePoints};

        let points = [Vec3::NEG_X, Vec3::ZERO, Vec3::ZERO, Vec3::Y];
        let controls = SplinePoints::new(&points).unwrap();
        let uniform = Shape::Spline { controls, radius: 0.22, degrees: 35.0 * Vec3::Y };
        let body = Primitive::new(uniform, Vec3::ZERO, Operation::Add);
        let push = Operation::RetainedPush { gap: 0.17 };
        let mut cutter = Primitive::new(uniform, Vec3::X, push);
        cutter.blend_profile = BlendProfile::Chamfer;
        cutter.enabled = false;
        cutter.local_scale = Vec3::new(1.1, 0.8, 1.2);
        let mut piece = crate::Piece::new("Spline radii", oxy_mesh::primitives::icosphere(1, 1.0));
        let mut model = crate::sdf::SdfModel::new(vec![body, cutter], 64, &piece.mesh);
        model.groups.push(Group { operation: push, scale: 1.2, ..Group::new(0, 2, Vec3::ZERO) });
        let old = encode_sdf_model(&model);
        assert_eq!(&old[..4], &23_u32.to_le_bytes());
        assert_eq!(decode_sdf_model(&old).unwrap(), model);

        let controls = controls.with_radii(&[0.07, 0.14, 0.4, 0.26]).unwrap();
        model.primitives[1].shape = Shape::Spline { controls, radius: 0.22, degrees: 35.0 * Vec3::Y };
        let raw = encode_sdf_model(&model);
        assert_eq!(&raw[..4], &24_u32.to_le_bytes());
        assert_eq!(decode_sdf_model(&raw).unwrap(), model);
        let record_size = SDF_EDITABLE_PRIMITIVE_BYTES + SDF_OPERATION_AMOUNT_BYTES + SDF_POINT_BYTES;
        let controls_size = 1 + points.len() * SDF_POINT_BYTES;
        let variable_start = SDF_HEADER_BYTES + record_size + controls_size;
        assert_eq!(raw[SDF_HEADER_BYTES], 9);
        assert_eq!(raw[variable_start], 10);
        assert_eq!(raw[variable_start + 1], 11 | 4);
        let first_radius = variable_start + record_size + controls_size;
        for radius in [f32::NAN, f32::INFINITY, 0.0, -0.1, 1001.0] {
            let mut corrupt = raw.clone();
            corrupt[first_radius..first_radius + 4].copy_from_slice(&radius.to_le_bytes());
            assert!(decode_sdf_model(&corrupt).is_err());
        }
        let mut old_version = raw.clone();
        old_version[..4].copy_from_slice(&23_u32.to_le_bytes());
        assert!(decode_sdf_model(&old_version).is_err());

        piece.sdf_model = Some(Box::new(model.clone()));
        let loaded = decode(&encode(&crate::Scene::new(piece).to_data())).unwrap();
        assert_eq!(loaded.pieces[0].sdf_model.as_deref(), Some(&model));
    }

    #[test]
    fn extended_sdf_recipes_keep_order_operations_and_disabled_parameters() {
        use oxy_mesh::sdf::{Operation, Primitive, Shape};

        let mesh = oxy_mesh::primitives::icosphere(1, 1.0);
        let degrees = Vec3::Z * 34.0;
        let primitives = vec![
            Primitive::new(Shape::Cylinder { radius: 0.5, height: 2.0, degrees }, Vec3::ZERO, Operation::Add),
            Primitive {
                blend: 0.2,
                ..Primitive::new(
                    Shape::RoundedBox { size: Vec3::ONE, rounding: 0.1, degrees },
                    Vec3::X,
                    Operation::Intersect,
                )
            },
            Primitive {
                blend: 0.4,
                enabled: false,
                ..Primitive::new(Shape::Capsule { radius: 0.3, length: 1.5, degrees }, Vec3::Y, Operation::Subtract)
            },
        ];
        let mut piece = crate::Piece::new("Editable stack", mesh);
        let model = crate::sdf::SdfModel::new(primitives, 48, &piece.mesh);
        piece.sdf_model = Some(Box::new(model.clone()));
        let data = crate::Scene::new(piece).to_data();
        let loaded = decode(&encode(&data)).unwrap();
        assert_eq!(loaded.pieces[0].sdf_model.as_deref(), Some(&model));
        assert_eq!(loaded.pieces[0].mesh, data.pieces[0].mesh);

        let raw = encode_sdf_model(&model);
        assert_eq!(&raw[..4], &13_u32.to_le_bytes());
        assert_eq!(raw.len(), SDF_HEADER_BYTES + SDF_EDITABLE_PRIMITIVE_BYTES * 3 + 6);
        let record_end = SDF_HEADER_BYTES + SDF_EDITABLE_PRIMITIVE_BYTES;
        let mut damaged = raw.clone();
        damaged[record_end - 1] = 2;
        assert!(decode_sdf_model(&damaged).is_err());
        damaged.copy_from_slice(&raw);
        damaged[record_end - 5..record_end - 1].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(decode_sdf_model(&damaged).is_err());
    }

    #[test]
    fn sdf_volume_strokes_round_trip_in_order_and_reject_oversized_paths() {
        use oxy_mesh::sdf::{BrushOperation, BrushStroke, MAX_STROKE_POINTS};

        let mut piece = crate::Piece::new("Volume", oxy_mesh::primitives::icosphere(1, 1.0));
        let mut model = crate::sdf::SdfModel::new(Vec::new(), 64, &piece.mesh);
        model.brush_strokes = vec![
            BrushStroke {
                normals: Vec::new(),
                operation: BrushOperation::Add,
                radius: 1.0,
                amount: 0.0,
                points: vec![Vec3::ZERO, Vec3::X],
            },
            BrushStroke {
                normals: Vec::new(),
                operation: BrushOperation::Subtract,
                radius: 0.2,
                amount: 0.0,
                points: vec![Vec3::Z],
            },
        ];
        let mut raw = encode_sdf_model(&model);
        assert_eq!(&raw[..4], &3_u32.to_le_bytes());
        let count = SDF_HEADER_BYTES + 4 + 5;
        raw[count..count + 4].copy_from_slice(&((MAX_STROKE_POINTS + 1) as u32).to_le_bytes());
        assert!(decode_sdf_model(&raw).is_err());
        assert!(decode_sdf_model(&encode_sdf_model(&model)[..SDF_HEADER_BYTES + 10]).is_err());
        assert_eq!(decode_sdf_model(&encode_sdf_model(&model)).unwrap(), model);

        model.brush_strokes[0].amount = 0.35;
        model.brush_strokes.push(BrushStroke {
            normals: Vec::new(),
            operation: BrushOperation::Smooth,
            radius: 0.3,
            amount: 0.7,
            points: vec![Vec3::X],
        });
        let mut raw = encode_sdf_model(&model);
        assert_eq!(&raw[..4], &4_u32.to_le_bytes());
        let amount = SDF_HEADER_BYTES + 4 + 5;
        raw[amount..amount + 4].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(decode_sdf_model(&raw).is_err());

        assert_eq!(decode_sdf_model(&encode_sdf_model(&model)).unwrap(), model);
        let mut limited = BrushStroke {
            normals: Vec::new(),
            operation: BrushOperation::DepthCarve,
            radius: 0.25,
            amount: 0.32,
            points: vec![Vec3::Y, Vec3::Y + Vec3::X * 0.1],
        };
        model.brush_strokes.push(limited.clone());
        let mut raw = encode_sdf_model(&model);
        assert_eq!(&raw[..4], &5_u32.to_le_bytes());
        assert_eq!(decode_sdf_model(&raw).unwrap(), model);
        raw[..4].copy_from_slice(&4_u32.to_le_bytes());
        assert!(decode_sdf_model(&raw).is_err());
        limited.amount = 0.0;
        assert!(!limited.valid());

        let mut raised = BrushStroke::new(BrushOperation::HeightAdd, 0.32, 0.4, vec![Vec3::Y]);
        model.brush_strokes.push(raised.clone());
        for adaptive_detail in [false, true] {
            model.adaptive_detail = adaptive_detail;
            let mut raw = encode_sdf_model(&model);
            assert_eq!(&raw[..4], &9_u32.to_le_bytes());
            assert_eq!(decode_sdf_model(&raw).unwrap(), model);
            raw[..4].copy_from_slice(&8_u32.to_le_bytes());
            assert!(decode_sdf_model(&raw).is_err());
        }
        raised.amount = 0.0;
        assert!(!raised.valid());

        piece.sdf_model = Some(Box::new(model.clone()));
        let data = crate::Scene::new(piece).to_data();
        let loaded = decode(&encode(&data)).unwrap();
        assert_eq!(loaded.pieces[0].sdf_model.as_deref(), Some(&model));
        assert_eq!(loaded.pieces[0].mesh, data.pieces[0].mesh);
    }

    #[test]
    fn sdf_embedded_mesh_round_trips_and_rejects_invalid_indices() {
        let mesh = oxy_mesh::primitives::icosphere(1, 1.0);
        let mut model = crate::sdf::SdfModel::new(Vec::new(), 64, &mesh);
        model.source = Some(std::sync::Arc::new(
            oxy_mesh::sdf::MeshSource::new(mesh.positions.clone(), mesh.triangles.clone()).unwrap(),
        ));
        let mut raw = encode_sdf_model(&model);
        assert_eq!(&raw[..4], &11_u32.to_le_bytes());
        assert_eq!(decode_sdf_model(&raw).unwrap(), model);
        assert!(decode_sdf_model(&raw[..raw.len() - 1]).is_err());
        let last_corner = raw.len() - 4;
        raw[last_corner..].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode_sdf_model(&raw).is_err());
    }

    #[test]
    fn sdf_add_clay_keeps_an_optional_source_in_the_recipe() {
        use oxy_mesh::sdf::{BrushOperation, BrushStroke, MeshSource, Operation, Primitive, Shape};

        let mesh = oxy_mesh::primitives::icosphere(1, 1.0);
        let sphere = Primitive::new(Shape::Sphere { radius: 1.0 }, Vec3::ZERO, Operation::Add);
        let mut model = crate::sdf::SdfModel::new(vec![sphere], 64, &mesh);
        model.brush_strokes.push(BrushStroke::new(BrushOperation::AddClay, 0.25, 0.0, vec![Vec3::X, Vec3::X * 1.4]));
        let raw = encode_sdf_model(&model);
        assert_eq!(&raw[..4], &12_u32.to_le_bytes());
        assert_eq!(decode_sdf_model(&raw).unwrap(), model);
        assert!(decode_sdf_model(&raw[..raw.len() - 1]).is_err());
        model.primitives.clear();
        model.source = Some(std::sync::Arc::new(MeshSource::new(mesh.positions, mesh.triangles).unwrap()));
        assert_eq!(decode_sdf_model(&encode_sdf_model(&model)).unwrap(), model);
    }

    #[test]
    fn sdf_grab_round_trips_and_rejects_out_of_range_targets() {
        use oxy_mesh::sdf::{BrushOperation, BrushStroke, Operation, Primitive, Shape};

        let mesh = oxy_mesh::primitives::icosphere(1, 1.0);
        let sphere = Primitive::new(Shape::Sphere { radius: 1.0 }, Vec3::ZERO, Operation::Add);
        let mut model = crate::sdf::SdfModel::new(vec![sphere], 64, &mesh);
        model.brush_strokes.push(BrushStroke::new(
            BrushOperation::Grab,
            0.4,
            0.0,
            vec![Vec3::Y, Vec3::Y + Vec3::X * 0.125],
        ));
        let mut raw = encode_sdf_model(&model);
        assert_eq!(&raw[..4], &10_u32.to_le_bytes());
        assert_eq!(decode_sdf_model(&raw).unwrap(), model);
        raw[..4].copy_from_slice(&9_u32.to_le_bytes());
        assert!(decode_sdf_model(&raw).is_err());
        model.brush_strokes[0].points[1] = Vec3::Y + Vec3::X;
        assert!(decode_sdf_model(&encode_sdf_model(&model)).is_err());
    }

    #[test]
    fn sdf_mask_strokes_round_trip_and_validate_the_empty_clear_record() {
        use oxy_mesh::sdf::{BrushOperation, BrushStroke, Operation, Primitive, Shape};

        let mesh = oxy_mesh::primitives::icosphere(1, 1.0);
        let solid = Primitive::new(Shape::Sphere { radius: 1.0 }, Vec3::ZERO, Operation::Add);
        let mut model = crate::sdf::SdfModel::new(vec![solid], 64, &mesh);
        let paint = BrushStroke {
            normals: Vec::new(),
            operation: BrushOperation::PaintMask,
            radius: 0.3,
            amount: 0.0,
            points: vec![Vec3::X],
        };
        let erase = BrushStroke { operation: BrushOperation::EraseMask, ..paint.clone() };
        model.brush_strokes = vec![paint, erase, BrushStroke::clear_mask()];
        let mut raw = encode_sdf_model(&model);
        assert_eq!(&raw[..4], &6_u32.to_le_bytes());
        assert_eq!(decode_sdf_model(&raw).unwrap(), model);

        let clear = raw.len() - SDF_STROKE_HEADER_BYTES;
        raw[clear] = 4;
        assert!(decode_sdf_model(&raw).is_err(), "an empty paint path is invalid");
        raw[clear] = 6;
        raw[..4].copy_from_slice(&5_u32.to_le_bytes());
        assert!(decode_sdf_model(&raw).is_err());
    }

    #[test]
    fn sdf_chisel_round_trips_surface_frames_and_rejects_invalid_data() {
        use oxy_mesh::sdf::{BrushOperation, BrushStroke, ChiselProfile, Operation, Primitive, Shape};

        let mesh = oxy_mesh::primitives::icosphere(1, 1.0);
        let solid = Primitive::new(Shape::Sphere { radius: 1.0 }, Vec3::ZERO, Operation::Add);
        let mut model = crate::sdf::SdfModel::new(vec![solid], 64, &mesh);
        let mut flat = BrushStroke::new(
            BrushOperation::Chisel(ChiselProfile::Flat),
            0.3,
            0.5,
            vec![Vec3::Y, Vec3::new(0.3, 0.95, 0.0)],
        );
        flat.normals = vec![Vec3::Y, Vec3::new(0.3, 0.95, 0.0).normalize()];
        let groove = BrushStroke { operation: BrushOperation::Chisel(ChiselProfile::VGroove), ..flat.clone() };
        model.brush_strokes = vec![flat, BrushStroke::clear_mask(), groove];
        let mut raw = encode_sdf_model(&model);
        assert_eq!(&raw[..4], &7_u32.to_le_bytes());
        assert_eq!(decode_sdf_model(&raw).unwrap(), model);
        assert!(decode_sdf_model(&raw[..raw.len() - 1]).is_err());

        let normal = raw.len() - 4;
        raw[normal..].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(decode_sdf_model(&raw).is_err());
    }

    #[test]
    fn sdf_color_mode_is_independent_of_smoothing_and_reversible() {
        use oxy_mesh::sdf::{ColorBlendMode, Operation, Primitive, Shape};
        let mesh = oxy_mesh::primitives::icosphere(1, 1.);
        let shape = Primitive::new(Shape::Sphere { radius: 1. }, Vec3::ZERO, Operation::Add);
        let mut model = crate::sdf::SdfModel::new(vec![shape], 32, &mesh);
        model.styles.shapes[0].color = Some([230, 60, 90]);
        for (passes, version) in [(0, 26u32), (2, 31)] {
            model.bake_options.smooth_passes = passes;
            let old = encode_sdf_model(&model);
            assert_eq!(&old[..4], &version.to_le_bytes());
            let mut decoded = decode_sdf_model(&old).unwrap();
            assert_eq!(decoded.color_blend_mode, ColorBlendMode::Legacy);
            decoded.color_blend_mode = ColorBlendMode::Continuous;
            let mut raw = encode_sdf_model(&decoded);
            assert_eq!(&raw[..4], &32u32.to_le_bytes());
            assert_eq!(decode_sdf_model(&raw).unwrap(), decoded);
            for invalid in [0, 2, 255] {
                *raw.last_mut().unwrap() = invalid;
                assert!(decode_sdf_model(&raw).is_err());
            }
            raw.pop();
            assert!(decode_sdf_model(&raw).is_err());
            decoded.color_blend_mode = ColorBlendMode::Legacy;
            assert_eq!(encode_sdf_model(&decoded), old);
        }
    }

    #[test]
    fn sdf_smoothing_is_opt_in_and_bounded() {
        use oxy_mesh::sdf::{Operation, Primitive, Shape};
        let mesh = oxy_mesh::primitives::icosphere(1, 1.);
        let shape = Primitive::new(Shape::Sphere { radius: 1. }, Vec3::ZERO, Operation::Add);
        let mut model = crate::sdf::SdfModel::new(vec![shape], 32, &mesh);
        let old = encode_sdf_model(&model);
        assert_eq!(decode_sdf_model(&old).unwrap(), model);
        for passes in 1..=4 {
            model.bake_options.smooth_passes = passes;
            let mut raw = encode_sdf_model(&model);
            assert_eq!(&raw[..4], &31u32.to_le_bytes());
            assert_eq!(decode_sdf_model(&raw).unwrap(), model);
            for invalid in [0, 5, 255] {
                *raw.last_mut().unwrap() = invalid;
                assert!(decode_sdf_model(&raw).is_err());
            }
            raw.pop();
            assert!(decode_sdf_model(&raw).is_err());
        }
        model.bake_options.smooth_passes = 0;
        assert_eq!(encode_sdf_model(&model), old);
    }

    #[test]
    fn sdf_adaptive_detail_round_trips_a_primitive_only_model() {
        use oxy_mesh::sdf::{Operation, Primitive, Shape};

        let mesh = oxy_mesh::primitives::icosphere(1, 1.0);
        let solid = Primitive::new(Shape::Sphere { radius: 1.0 }, Vec3::ZERO, Operation::Add);
        let mut model = crate::sdf::SdfModel::new(vec![solid], 64, &mesh);
        let old_recipe = encode_sdf_model(&model);
        assert!(!decode_sdf_model(&old_recipe).unwrap().adaptive_detail);

        model.adaptive_detail = true;
        let mut raw = encode_sdf_model(&model);
        assert_eq!(&raw[..4], &8_u32.to_le_bytes());
        assert_eq!(decode_sdf_model(&raw).unwrap(), model);
        *raw.last_mut().unwrap() = 2;
        assert!(decode_sdf_model(&raw).is_err());
    }

    #[test]
    fn render_material_round_trips_and_corruption_keeps_the_piece_readable() {
        use oxy_mesh::render_material::RenderMaterial;
        let mut piece = crate::Piece::new("Metal", oxy_mesh::primitives::icosphere(1, 1.0));
        piece.material = Some("preset:terracotta".into());
        piece.render_material = RenderMaterial {
            base_color: [200, 80, 126],
            metallic: 0.9,
            roughness: 0.17,
            emission: 1.5,
            use_viewport_glass: true,
        };
        piece.render_textures.base_color =
            Some(oxy_mesh::render_material::RenderTexture { size: [2, 1], rgb: [255, 0, 0, 0, 0, 255].into() });
        let scene = crate::Scene::new(piece);
        let mut bytes = encode(&scene.to_data());
        let loaded = crate::Scene::from_data(decode(&bytes).unwrap()).unwrap();
        assert_eq!(loaded.active().render_material, scene.active().render_material);
        assert_eq!(loaded.active().render_textures, scene.active().render_textures);
        assert_eq!(loaded.active().material, scene.active().material);

        let section = bytes.windows(4).position(|tag| tag == b"PMAT").unwrap();
        bytes[section + 20] ^= 1; // Damage the section CRC.
        let loaded = crate::Scene::from_data(decode(&bytes).unwrap()).unwrap();
        assert_eq!(loaded.active().render_material, RenderMaterial::default());
        assert_eq!(loaded.active().material, scene.active().material);
    }

    #[test]
    fn base_color_layers_round_trip_and_a_damaged_stack_leaves_the_composite() {
        use oxy_mesh::render_material::{BaseColorLayerSource, BaseColorLayers, RenderTexture};

        for (masked, baked, version) in [(false, false, 1), (true, false, 2), (false, true, 3), (true, true, 3)] {
            let mut piece = crate::Piece::new("Layered", oxy_mesh::primitives::icosphere(1, 1.0));
            let base = RenderTexture { size: [2, 1], rgb: [10, 20, 30, 40, 50, 60].into() };
            let mut layers = BaseColorLayers::new(base.size, Some(base));
            assert!(layers.add(Some([30, 60, 90])));
            assert!(layers.add(None));
            layers.layers[0].opacity = 55;
            layers.layers[1].source = BaseColorLayerSource::Paint([100, 20, 30, 128, 0, 0, 0, 0].into());
            if masked {
                layers.layers[0].mask = Some([175, 255].into());
                layers.layers[1].mask = Some([0, 255].into());
            }
            layers.layers[1].from_vertex_color = baked;
            assert_eq!(encode_base_color_layers(&layers)[0], version);
            piece.render_textures.base_color = Some(layers.composite());
            piece.render_textures.base_color_layers = Some(Box::new(layers));
            let scene = crate::Scene::new(piece);
            let mut bytes = encode(&scene.to_data());
            let loaded = decode(&bytes).unwrap();
            assert_eq!(loaded.pieces[0].render_textures, scene.active().render_textures);

            let section = bytes.windows(4).position(|tag| tag == b"PLAY").unwrap();
            bytes[section + 20] ^= 1;
            let loaded = decode(&bytes).unwrap();
            assert!(loaded.pieces[0].render_textures.base_color_layers.is_none());
            assert_eq!(loaded.pieces[0].render_textures.base_color, scene.active().render_textures.base_color);
        }
    }

    #[test]
    fn camera_setup_round_trips_and_a_damaged_camera_section_leaves_the_sculpt_readable() {
        use crate::cameras::Shot;

        let mut scene = sample();
        scene.cameras.shots = vec![
            Shot { id: 3, name: "Front study".into(), use_viewport_lights: true, ..Shot::default() },
            Shot {
                id: 7,
                name: "Portrait".into(),
                output: [1080, 1920],
                roll: 0.1,
                focus_depth: 2.5,
                f_number: 2.8,
                exposure: 1.5,
                depth_of_field: true,
                ..Shot::default()
            },
        ];
        scene.cameras.selected = Some(7);
        let mut bytes = encode(&scene);
        let decoded = decode(&bytes).unwrap();
        assert_eq!(decoded.cameras, scene.cameras);
        assert_eq!(crate::Scene::from_data(decoded).unwrap().cameras, scene.cameras);
        let at = bytes.windows(4).rposition(|w| w == b"CAMR").unwrap();
        bytes[at + 28] ^= 0xff;
        let recovered = decode(&bytes).unwrap();
        assert!(recovered.cameras.shots.is_empty());
        assert_eq!(recovered.pieces, scene.pieces);
    }

    #[test]
    fn an_oxymorph_section_is_optional_and_damage_leaves_pieces_readable() {
        use crate::{MorphBinding, MorphCamera, MorphView, SavedMorph};
        use oxy_mesh::morph::{MixBrush, MixWeight};

        let mut scene = sample();
        scene.pieces.push(scene.pieces[0].clone());
        let n = scene.pieces[0].mesh.positions.len();
        scene.oxymorph = Some(SavedMorph {
            a: 0,
            b: 1,
            mix: 0.25,
            view: MorphView::CompareB,
            show_map: true,
            blend_paint: false,
            blend_material: false,
            brush: Some(MixBrush::KeepB),
            radius: 63.0,
            strength: 0.8,
            camera: MorphCamera {
                target: Vec3::Y,
                distance: 4.0,
                yaw: 0.3,
                pitch: 0.2,
                fov_y: 0.75,
                orthographic: true,
            },
            weights: vec![MixWeight::from_pins([0.5, 0.25]).unwrap(); n],
            binding: MorphBinding::Exact((0..n as u32).collect()),
        });
        let bytes = encode(&scene);
        let good = decode(&bytes).unwrap();
        assert_eq!(good.oxymorph, scene.oxymorph);
        let offset = bytes.windows(4).rposition(|bytes| bytes == b"OMPH").unwrap();
        let mut damage = bytes.clone();
        damage[offset + 20] ^= 0x80; // checksum
        let recovered = decode(&damage).unwrap();
        assert!(recovered.oxymorph.is_none());
        assert_eq!(recovered.pieces, good.pieces);
        let mut old = bytes;
        old[offset..offset + 4].copy_from_slice(b"SKIP");
        assert!(decode(&old).unwrap().oxymorph.is_none());
    }

    use super::*;
    use oxy_mesh::primitives;

    #[test]
    fn project_references_round_trip_without_meshes() {
        use crate::{ReferenceAxis, ReferenceImage, ReferencePlacement};
        let image = ReferenceImage {
            placement: ReferencePlacement {
                name: "Front drawing".into(),
                axis: ReferenceAxis::Front,
                center: Vec3::X,
                width: 2.5,
                opacity: 0.4,
                visible: true,
                all_views: true,
                overlay: true,
                quarter_turns: 3,
                fine_rotation: 0.35,
                flip_horizontal: true,
                flip_vertical: true,
            },
            size: [2, 1],
            pixels: [255, 0, 0, 0, 0, 255, 0, 200].into(),
        };
        let scene = SceneData { references: vec![image], ..Default::default() };
        let decoded = decode(&encode(&scene)).unwrap();
        assert_eq!(decoded, scene);
        assert_eq!(crate::Scene::from_data(decoded).unwrap().references, scene.references);
    }

    #[test]
    fn every_reference_axis_round_trips_and_keeps_legacy_side_index() {
        use crate::{ReferenceAxis, ReferenceImage, ReferencePlacement};
        assert_eq!(ReferenceAxis::ALL[0], ReferenceAxis::Front);
        assert_eq!(ReferenceAxis::ALL[1], ReferenceAxis::Right);
        assert_eq!(ReferenceAxis::ALL[2], ReferenceAxis::Top);
        assert_eq!(ReferenceAxis::ALL[3], ReferenceAxis::Back);
        assert_eq!(ReferenceAxis::ALL[4], ReferenceAxis::Left);
        assert_eq!(ReferenceAxis::ALL[5], ReferenceAxis::Bottom);

        let references: Vec<_> = ReferenceAxis::ALL
            .into_iter()
            .enumerate()
            .map(|(i, axis)| ReferenceImage {
                placement: ReferencePlacement {
                    name: axis.label().into(),
                    axis,
                    center: Vec3::ZERO,
                    width: 1.0 + i as f32,
                    opacity: 0.5,
                    visible: true,
                    all_views: false,
                    overlay: false,
                    quarter_turns: 0,
                    fine_rotation: 0.0,
                    flip_horizontal: false,
                    flip_vertical: false,
                },
                size: [1, 1],
                pixels: [255, 0, 0, 255].into(),
            })
            .collect();
        let scene = SceneData { references: references.clone(), ..Default::default() };
        assert_eq!(decode(&encode(&scene)).unwrap().references, references);

        // Index 1 stays the right/side plane so older "Side" projects keep their axis.
        let right_only = SceneData {
            references: vec![ReferenceImage {
                placement: ReferencePlacement {
                    name: "Side".into(),
                    axis: ReferenceAxis::Right,
                    center: Vec3::ZERO,
                    width: 1.0,
                    opacity: 1.0,
                    visible: true,
                    all_views: false,
                    overlay: false,
                    quarter_turns: 0,
                    fine_rotation: 0.0,
                    flip_horizontal: false,
                    flip_vertical: false,
                },
                size: [1, 1],
                pixels: [0, 255, 0, 255].into(),
            }],
            ..Default::default()
        };
        assert_eq!(decode(&encode(&right_only)).unwrap().references[0].placement.axis, ReferenceAxis::Right);
        assert_eq!(ReferenceAxis::ALL.iter().position(|&a| a == ReferenceAxis::Right), Some(1));
    }

    #[test]
    fn fur_locks_round_trip_and_invalid_members_leave_the_coat_readable() {
        use oxy_mesh::fur::{Coat, Lock, Settings};
        let mut scene = sample();
        let mut coat = Coat::generate(&scene.pieces[0].mesh, Settings::for_span(2.0));
        coat.locks = vec![Lock {
            anchor: 0,
            roots: [0, 1, 2].into(),
            direction: glam::Vec2::new(0.5, 0.25),
            rebind_heading: glam::Vec3::X * 0.25,
            points: vec![Vec2::ZERO, Vec2::new(0.4, -0.25), Vec2::new(1.0, 0.5)],
        }]
        .into();
        scene.pieces[0].fur = Some(coat.clone().into());
        let mut bytes = encode(&scene);
        let loaded = decode(&bytes).unwrap();
        assert_eq!(loaded.pieces[0].fur.as_deref(), Some(&coat));

        let tag = bytes.windows(4).position(|w| w == b"FLK2").unwrap();
        let mut damaged_points = bytes.clone();
        damaged_points[tag + 20] ^= 1;
        let fallback = decode(&damaged_points).unwrap();
        let fallback = fallback.pieces[0].fur.as_ref().unwrap();
        assert_eq!(fallback.locks[0].roots, coat.locks[0].roots);
        assert_eq!(fallback.locks[0].direction, coat.locks[0].direction);
        assert!(fallback.locks[0].points.is_empty());

        let mut invalid_points = encode_fur_lock_points(&coat);
        invalid_points[20..24].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(decode_fur_lock_points(&invalid_points, &coat).is_none());

        let mut invalid = encode_fur_locks(&coat);
        invalid[44..48].copy_from_slice(&0u32.to_le_bytes()); // A repeated member.
        assert!(decode_fur_locks(&invalid, &coat).is_none());
        let tag = bytes.windows(4).position(|w| w == b"FLK1").unwrap();
        bytes[tag + 20] ^= 1;
        let loaded = decode(&bytes).unwrap();
        assert_eq!(loaded.pieces[0].fur.as_ref().unwrap().roots, coat.roots);
        assert!(loaded.pieces[0].fur.as_ref().unwrap().locks.is_empty());
    }

    #[test]
    fn fur_colors_round_trip_and_a_bad_color_section_keeps_the_coat() {
        use oxy_mesh::fur::{Coat, Colors, Settings};

        let mut scene = sample();
        let piece = &mut scene.pieces[0];
        let coat = Coat::generate(&piece.mesh, Settings::for_span(2.0));
        piece.fur = Some(coat.clone().into());
        for tip in [None, Some([223, 180, 162])] {
            let colors = Colors::new([62, 24, 37], tip);
            scene.pieces[0].fur_colors = Some(colors);
            let mut bytes = encode(&scene);
            let decoded = decode(&bytes).unwrap();
            assert_eq!(decoded.pieces[0].fur_colors, Some(colors));
            assert_eq!(decoded.pieces[0].fur.as_deref(), Some(&coat));

            let tag = bytes.windows(4).position(|w| w == b"FCL1").unwrap();
            bytes[tag + 20] ^= 1; // Damage only the color section's checksum.
            let decoded = decode(&bytes).unwrap();
            assert_eq!(decoded.pieces[0].fur_colors, None);
            assert_eq!(decoded.pieces[0].fur.as_deref(), Some(&coat));
        }
    }

    #[test]
    fn a_damaged_fur_gradient_keeps_legacy_root_and_tip_colors() {
        use oxy_mesh::fur::Colors;
        let mut scene = sample();
        let defaults = Colors::new([60, 25, 10], Some([225, 188, 165]));
        let adjusted = Colors { center: 20, spread: 70, ..defaults };
        scene.pieces[0].fur_colors = Some(adjusted);
        let mut bytes = encode(&scene);
        assert_eq!(decode(&bytes).unwrap().pieces[0].fur_colors, Some(adjusted));

        let tag = bytes.windows(4).position(|w| w == b"FCG1").unwrap();
        bytes[tag + 20] ^= 1;
        assert_eq!(decode(&bytes).unwrap().pieces[0].fur_colors, Some(defaults));
    }

    #[test]
    fn combed_fur_round_trips_and_a_damaged_groom_keeps_the_coat() {
        use oxy_mesh::Mesh;
        use oxy_mesh::fur::{Coat, Settings};
        let mut scene = sample();
        let mesh = Mesh::from_data(scene.pieces[0].mesh.clone());
        let mut coat = Coat::generate(&mesh.to_data(), Settings::for_span(2.0));
        let mut groom = coat.bind_groom(&mesh.positions, &mesh.normals, &mesh.triangles).unwrap();
        groom.directions[0] = glam::Vec2::new(0.4, -0.1);
        coat.groom = Some(groom);
        scene.pieces[0].mesh = mesh.to_data();
        scene.pieces[0].fur = Some(coat.clone().into());
        let mut bytes = encode(&scene);
        assert_eq!(decode(&bytes).unwrap().pieces[0].fur.as_deref(), Some(&coat));
        let i = bytes.windows(4).position(|w| w == b"FGR1").unwrap();
        bytes[i..i + 4].copy_from_slice(b"OLD!");
        let old = decode(&bytes).unwrap();
        let old_coat = old.pieces[0].fur.as_ref().unwrap();
        assert_eq!(old_coat.roots, coat.roots);
        assert!(old_coat.groom.is_none());

        let mut record = encode_groom(coat.groom.as_ref().unwrap());
        record[8..12].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(decode_groom(&record, coat.roots.len()).is_err());
    }

    #[test]
    fn edited_fur_lengths_round_trip_and_missing_lengths_keep_the_coat() {
        use oxy_mesh::fur::{Coat, Settings};
        let mut scene = sample();
        let mut coat = Coat::generate(&scene.pieces[0].mesh, Settings::for_span(2.0));
        let mut edited = vec![coat.settings.length * 1.25; coat.roots.len()];
        edited[0] = 0.0;
        coat.lengths = Some(edited.into());
        scene.pieces[0].fur = Some(coat.clone().into());
        let mut bytes = encode(&scene);
        assert_eq!(decode(&bytes).unwrap().pieces[0].fur.as_deref(), Some(&coat));
        let i = bytes.windows(4).position(|w| w == b"FTR1").unwrap();
        bytes[i..i + 4].copy_from_slice(b"OLD!");
        let old = decode(&bytes).unwrap();
        let old_coat = old.pieces[0].fur.as_ref().unwrap();
        assert_eq!(old_coat.roots, coat.roots);
        assert!(old_coat.lengths.is_none());

        let mut damaged = coat.topology.to_le_bytes().to_vec();
        damaged.extend(std::iter::repeat_n(0, coat.roots.len() * 4));
        damaged[8..12].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(decode_fur_lengths(&damaged, &coat).is_err());
        damaged.truncate(8);
        assert!(decode_fur_lengths(&damaged, &coat).is_err());
    }

    #[test]
    fn fur_section_round_trips_and_rejects_damaged_roots() {
        use oxy_mesh::fur::{Coat, Settings};
        let mut scene = sample();
        let coat = Coat::generate(&scene.pieces[0].mesh, Settings::for_span(2.0));
        assert!(!coat.roots.is_empty());
        scene.pieces[0].fur = Some(coat.clone().into());
        let bytes = encode(&scene);
        assert!(bytes.windows(4).any(|w| w == b"FUR1"));
        assert_eq!(decode(&bytes).unwrap().pieces[0].fur.as_deref(), Some(&coat));

        let mut section = encode_fur(&coat);
        section[37..41].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(decode_fur(&section, FUR1_MAX_ROOTS).is_err());
        section.truncate(33);
        assert!(decode_fur(&section, FUR1_MAX_ROOTS).is_err());
    }

    #[test]
    fn denser_fur_round_trips_with_the_new_section() {
        use oxy_mesh::fur::{Coat, MAX_ROOTS, Settings};
        let mut scene = sample();
        let mesh = oxy_mesh::primitives::plane(1, 1.0);
        scene.pieces[0].mesh = mesh.to_data();
        let mut coat = Coat::generate(&scene.pieces[0].mesh, Settings { spacing: 0.001, ..Settings::for_span(1.0) });
        assert_eq!(coat.roots.len(), MAX_ROOTS);
        coat.groom = coat.bind_groom(&mesh.positions, &mesh.normals, &mesh.triangles);
        coat.groom.as_mut().unwrap().directions[0] = glam::Vec2::X;
        coat.lengths = Some(vec![0.03; MAX_ROOTS].into());
        scene.pieces[0].fur = Some(coat.clone().into());
        let mut bytes = encode(&scene);
        assert_eq!(decode(&bytes).unwrap().pieces[0].fur.as_deref(), Some(&coat));

        // Readers without the dense-coat tag can skip it and keep the sculpt.
        let tag = bytes.windows(4).position(|w| w == b"FUR2").unwrap();
        bytes[tag..tag + 4].copy_from_slice(b"FUR?");
        let back = decode(&bytes).unwrap();
        assert_eq!(back.pieces[0].mesh, scene.pieces[0].mesh);
        assert!(back.pieces[0].fur.is_none());
        assert!(decode_fur(&encode_fur(&coat), FUR1_MAX_ROOTS).is_err());
    }

    #[test]
    fn brush_alphas_round_trip_and_a_damaged_one_is_skipped() {
        let mut scene = sample();
        let n = 4u32;
        scene.alphas = vec![
            crate::AlphaData {
                name: "Capture 1".into(),
                size: n,
                data: (0..n * n).map(|k| (k * 4000) as u16).collect(),
            },
            crate::AlphaData { name: "rivet".into(), size: 2, data: vec![0, 65535, 32768, 1] },
        ];
        let bytes = encode(&scene);
        assert_eq!(bytes.windows(4).filter(|w| w == b"ALPH").count(), 2);
        assert_eq!(decode(&bytes).unwrap(), scene);
        // A section claiming more pixels than it holds is skipped; the rest loads.
        let mut broken = scene.clone();
        broken.alphas[1].size = 3;
        let back = decode(&encode(&broken)).unwrap();
        assert_eq!(back.alphas, scene.alphas[..1]);
        assert_eq!(back.pieces, scene.pieces);
    }

    #[test]
    fn project_viewport_section_round_trips_and_is_optional() {
        use crate::viewport::{SavedViewport, SplitLayout, ViewportCamera};

        let camera = ViewportCamera {
            target: Vec3::new(0.4, 0.2, -0.5),
            distance: 5.0,
            yaw: 0.4,
            pitch: 0.3,
            roll: -0.2,
            fov_y: 0.7,
            orthographic: false,
        };
        let viewport = SavedViewport {
            cameras: [camera, ViewportCamera { yaw: -1.0, orthographic: true, ..camera }],
            split: SplitLayout::TopBottom,
            divider: 0.61,
            active_pane: 1,
        };
        let mut data = sample();
        data.viewport = Some(viewport);
        let bytes = encode(&data);
        assert_eq!(decode(&bytes).unwrap(), data);

        let index = bytes.windows(4).rposition(|tag| tag == b"VIEW").unwrap();
        let mut unknown = bytes.clone();
        unknown[index..index + 4].copy_from_slice(b"VXXX");
        let mut damaged = bytes;
        damaged[index + 20] ^= 0x40;
        data.viewport = None;
        assert_eq!(decode(&unknown).unwrap(), data);
        assert_eq!(decode(&damaged).unwrap(), data);

        let mut raw = encode_viewport(viewport);
        raw[5] = 2;
        assert!(decode_viewport(&raw).unwrap().is_none());
    }

    fn sample() -> SceneData {
        let mut a = primitives::icosphere(3, 1.0).to_data();
        a.mask = (0..a.positions.len()).map(|i| (i % 7) as f32 / 7.0).collect();
        a.groups = (0..a.triangles.len() as u32).map(|i| i % 3).collect();
        a.hidden = (0..a.triangles.len()).map(|i| i % 5 == 0).collect();
        a.color = (0..a.positions.len()).map(|i| Vec3::new((i % 3) as f32 / 2.0, 0.25, 1.0)).collect();
        let b = primitives::cube(4, 1.0).to_data();
        SceneData {
            pieces: vec![
                PieceData {
                    name: "Head".into(),
                    visible: true,
                    mesh: a,
                    multires: None,
                    vertex_map: None,
                    symmetry_center: None,
                    symmetry: None,
                    cage: None,
                    tubes: Vec::new(),
                    gnm_recipe: None,
                    sdf_model: None,
                    curve: None,
                    strokes: None,
                    sculpt_checkpoint: None,
                    material: None,
                    matcap_color: None,
                    render_material: Default::default(),
                    render_textures: Default::default(),
                    rig: None,
                    follows_parent_pose: false,
                    parent_joint: None,
                    instancers: Vec::new(),
                    fur: None,
                    fur_colors: None,
                    parent: None,
                    link: None,
                    own_level: None,
                    spheres: None,
                    skin_of: None,
                    polygons: None,
                },
                PieceData {
                    name: "Böx ✓".into(),
                    visible: false,
                    mesh: b,
                    multires: None,
                    vertex_map: None,
                    symmetry_center: None,
                    symmetry: None,
                    cage: None,
                    tubes: Vec::new(),
                    gnm_recipe: None,
                    sdf_model: None,
                    curve: None,
                    strokes: None,
                    sculpt_checkpoint: None,
                    material: None,
                    matcap_color: None,
                    render_material: Default::default(),
                    render_textures: Default::default(),
                    rig: None,
                    follows_parent_pose: false,
                    parent_joint: None,
                    instancers: Vec::new(),
                    fur: None,
                    fur_colors: None,
                    parent: None,
                    link: None,
                    own_level: None,
                    spheres: None,
                    skin_of: None,
                    polygons: None,
                },
            ],
            active: 1,
            alphas: Vec::new(),
            references: Vec::new(),
            splat_reference: None,
            cameras: Default::default(),
            oxymorph: None,
            vdm_base: None,
            live_boolean: None,
            viewport: None,
            viewport_appearance: None,
            matcap_color: Default::default(),
        }
    }

    #[test]
    fn uvs_roundtrip_per_corner_and_are_optional() {
        let mut s = sample();
        assert_eq!(encode(&s).windows(4).filter(|w| w == b"UVCO").count(), 0, "no UVs, no section");
        let m = &mut s.pieces[0].mesh;
        m.uv = (0..m.triangles.len())
            .map(|t| std::array::from_fn(|k| oxy_mesh::Vec2::new(t as f32 + 0.25 * k as f32, 1.5 - k as f32)))
            .collect();
        let bytes = encode(&s);
        assert_eq!(bytes.windows(4).filter(|w| w == b"UVCO").count(), 1);
        let d = decode(&bytes).unwrap();
        assert_eq!(d.pieces[0].mesh.uv, s.pieces[0].mesh.uv);
        assert!(d.pieces[1].mesh.uv.is_empty());
        // UVs that don't cover every triangle aren't written.
        s.pieces[0].mesh.uv.pop();
        assert_eq!(encode(&s).windows(4).filter(|w| w == b"UVCO").count(), 0);
    }

    #[test]
    fn uv_pins_roundtrip_and_are_optional() {
        let mut s = sample();
        assert!(!encode(&s).windows(4).any(|tag| tag == b"UVPN"));
        let m = &mut s.pieces[0].mesh;
        m.uv = vec![[oxy_mesh::Vec2::ZERO, oxy_mesh::Vec2::X, oxy_mesh::Vec2::Y]; m.triangles.len()];
        m.uv_pins = vec![1, 2];
        let bytes = encode(&s);
        assert!(bytes.windows(4).any(|tag| tag == b"UVPN"));
        let d = decode(&bytes).unwrap();
        assert_eq!(d.pieces[0].mesh.uv_pins, [1, 2]);
        assert_eq!(d.pieces[0].mesh.uv, s.pieces[0].mesh.uv);
        s.pieces[0].mesh.uv.clear();
        assert!(!encode(&s).windows(4).any(|tag| tag == b"UVPN"));
    }

    #[test]
    fn color_is_optional_and_checked() {
        // Unpainted pieces write no VCOL section.
        let s = sample();
        let bytes = encode(&s);
        assert_eq!(bytes.windows(4).filter(|w| w == b"VCOL").count(), 1);
        // A color section that doesn't match its piece is ignored, not fatal.
        let mut bad = s.clone();
        bad.pieces[0].mesh.color.pop();
        let back = decode(&encode(&bad)).unwrap();
        assert!(back.pieces[0].mesh.color.is_empty());
        assert_eq!(back.pieces[0].mesh.positions, s.pieces[0].mesh.positions);
    }

    #[test]
    fn retopology_cage_roundtrips_and_older_readers_skip_it() {
        use crate::Piece;
        use oxy_mesh::retopo::Cage;
        // A 2-quad strip and a loose point.
        let mut cage = Cage::default();
        for y in 0..2 {
            for x in 0..3 {
                cage.add_vertex(Vec3::new(x as f32, y as f32, 0.0));
            }
        }
        cage.add_face(&[0, 1, 4, 3], Vec3::Z).unwrap();
        cage.add_face(&[1, 2, 5, 4], Vec3::Z).unwrap();
        cage.add_vertex(Vec3::new(7.0, 7.0, 7.0));
        let mesh = cage.build_mesh().unwrap();
        let mut piece = Piece::new("Retopo", mesh);
        piece.cage = Some(cage);
        // A brush moved a vertex after the last cage edit: the saved cage has it.
        piece.mesh.positions[0].z = 0.25;
        let data = SceneData {
            pieces: vec![piece.to_data()],
            active: 0,
            alphas: Vec::new(),
            references: Vec::new(),
            splat_reference: None,
            cameras: Default::default(),
            oxymorph: None,
            vdm_base: None,
            live_boolean: None,
            viewport: None,
            viewport_appearance: None,
            matcap_color: Default::default(),
        };
        let bytes = encode(&data);
        assert_eq!(bytes.windows(4).filter(|w| w == b"CAGE").count(), 1);
        let loaded = decode(&bytes).unwrap().pieces.remove(0).into_piece();
        let c = loaded.cage.as_ref().expect("cage loaded and linked");
        assert!(c.is_linked_to(&loaded.mesh));
        assert_eq!(loaded.mesh.quad_count(), 2);
        assert_eq!(c.quad_count(), 2);
        assert_eq!(c.dot_count(), 1);
        assert!(loaded.mesh.positions.iter().any(|p| p.z == 0.25));
        for i in 0..loaded.mesh.vertex_count() {
            assert_eq!(c.positions[i], loaded.mesh.positions[i]);
        }
        // A piece whose topology changed since (e.g. remeshed) saves no cage.
        let mut changed = loaded;
        changed.mesh = primitives::cube(1, 1.0);
        assert!(changed.to_data().cage.is_none());
        // An older reader skips CAGE like any unknown section.
        let mut old = bytes.clone();
        let at = old.windows(4).position(|w| w == b"CAGE").unwrap();
        old[at..at + 4].copy_from_slice(b"ZZZZ");
        let plain = decode(&old).unwrap().pieces.remove(0).into_piece();
        assert!(plain.cage.is_none());
        assert_eq!(plain.mesh.triangle_count(), 4);
    }

    #[test]
    fn polygons_and_face_groups_roundtrip_and_older_readers_get_triangles() {
        use crate::Piece;
        use oxy_mesh::retopo::{Cage, Face};
        // An L-shaped hexagon (group 4) next to a quad (group 2).
        let mut cage = Cage::default();
        for (x, y) in [(0., 0.), (2., 0.), (2., 1.), (1., 1.), (1., 2.), (0., 2.), (3., 0.), (3., 1.)] {
            cage.add_vertex(Vec3::new(x, y, 0.0));
        }
        cage.faces.push(Face::with_group(vec![0, 1, 2, 3, 4, 5], 4));
        cage.faces.push(Face::with_group(vec![1, 6, 7, 2], 2));
        let mesh = cage.build_mesh().unwrap();
        assert_eq!(mesh.triangle_count(), 6);
        let mut piece = Piece::new("Block", mesh);
        piece.cage = Some(cage);
        let bytes = encode(&SceneData {
            pieces: vec![piece.to_data()],
            active: 0,
            alphas: Vec::new(),
            references: Vec::new(),
            splat_reference: None,
            cameras: Default::default(),
            oxymorph: None,
            vdm_base: None,
            live_boolean: None,
            viewport: None,
            viewport_appearance: None,
            matcap_color: Default::default(),
        });
        assert_eq!(bytes.windows(4).filter(|w| w == b"PLYC").count(), 1);
        let loaded = decode(&bytes).unwrap().pieces.remove(0).into_piece();
        let c = loaded.cage.as_ref().expect("cage loaded and linked");
        assert!(c.is_linked_to(&loaded.mesh));
        assert_eq!(c.ngon_count(), 1);
        let mut groups: Vec<u32> = c.faces.iter().map(|f| f.group).collect();
        groups.sort_unstable();
        assert_eq!(groups, vec![2, 4]);
        // A version without PLYC reads CAGE: the hexagon as triangles, still
        // a usable cage of the same mesh.
        let mut old = bytes.clone();
        let at = old.windows(4).position(|w| w == b"PLYC").unwrap();
        old[at..at + 4].copy_from_slice(b"ZZZZ");
        let plain = decode(&old).unwrap().pieces.remove(0).into_piece();
        let c = plain.cage.as_ref().expect("still a cage");
        assert!(c.is_linked_to(&plain.mesh));
        assert_eq!((c.ngon_count(), c.triangle_count(), c.quad_count()), (0, 4, 1));
        // A plain quad cage writes no PLYC at all (files stay as they were).
        let mut q = Cage::default();
        for (x, y) in [(0., 0.), (1., 0.), (1., 1.), (0., 1.)] {
            q.add_vertex(Vec3::new(x, y, 0.0));
        }
        q.add_face(&[0, 1, 2, 3], Vec3::Z).unwrap();
        let mut p = Piece::new("Quad", q.build_mesh().unwrap());
        p.cage = Some(q);
        let bytes = encode(&SceneData {
            pieces: vec![p.to_data()],
            active: 0,
            alphas: Vec::new(),
            references: Vec::new(),
            splat_reference: None,
            cameras: Default::default(),
            oxymorph: None,
            vdm_base: None,
            live_boolean: None,
            viewport: None,
            viewport_appearance: None,
            matcap_color: Default::default(),
        });
        assert_eq!(bytes.windows(4).filter(|w| w == b"PLYC").count(), 0);
    }

    #[test]
    fn strokes_roundtrip_renumbered_and_older_readers_skip_them() {
        use crate::{SavedStroke, SavedStrokeGroup, SavedStrokes};
        // A mesh as another app would write it: loading reorders its points.
        let data = primitives::icosphere(3, 1.0).to_data();
        let n = data.positions.len();
        let picks: Vec<u32> = vec![0, 5, 17, 300, (n - 1) as u32];
        let stroke = SavedStroke {
            brush: "clay".into(),
            made: 1_700_000_000,
            strength: 0.5,
            group: Some(7),
            vertices: picks.clone(),
            deltas: picks.iter().map(|&v| Vec3::splat(v as f32)).collect(),
            colors: Vec::new(),
            // Any bytes: this crate keeps a recipe as it is.
            recipe: vec![1, 2, 3, 250],
            native: None,
            native_color: None,
        };
        let painted = SavedStroke {
            brush: "paint".into(),
            group: None,
            colors: picks.iter().map(|&v| Vec3::new(v as f32, 0.0, 1.0)).collect(),
            recipe: Vec::new(),
            ..stroke.clone()
        };
        let group =
            SavedStrokeGroup { id: 7, name: "Wrinkles".into(), strength: 1.25, visible: false, resolution: None };
        let piece = PieceData {
            name: "S".into(),
            visible: true,
            mesh: data.clone(),
            multires: None,
            vertex_map: None,
            symmetry_center: None,
            symmetry: None,
            cage: None,
            tubes: Vec::new(),
            gnm_recipe: None,
            sdf_model: None,
            curve: None,
            sculpt_checkpoint: None,
            strokes: Some(SavedStrokes {
                vertices: n as u32,
                groups: vec![group.clone()],
                strokes: vec![stroke, painted],
                parts: Vec::new(),
            }),
            material: None,
            matcap_color: None,
            render_material: Default::default(),
            render_textures: Default::default(),
            rig: None,
            follows_parent_pose: false,
            parent_joint: None,
            instancers: Vec::new(),
            fur: None,
            fur_colors: None,
            parent: None,
            link: None,
            own_level: None,
            spheres: None,
            skin_of: None,
            polygons: None,
        };
        let bytes = encode(&SceneData {
            pieces: vec![piece],
            active: 0,
            alphas: Vec::new(),
            references: Vec::new(),
            splat_reference: None,
            cameras: Default::default(),
            oxymorph: None,
            vdm_base: None,
            live_boolean: None,
            viewport: None,
            viewport_appearance: None,
            matcap_color: Default::default(),
        });
        assert_eq!(bytes.windows(4).filter(|w| w == b"STRK").count(), 1);
        let decoded = decode(&bytes).unwrap().pieces.remove(0);
        assert_eq!(decoded.strokes.as_ref().unwrap().groups, vec![group]);
        let loaded = decoded.into_piece();
        let st = loaded.strokes.as_ref().expect("strokes loaded");
        assert_eq!(st.vertices as usize, loaded.mesh.vertex_count());
        assert_eq!(st.strokes.len(), 2);
        assert_eq!(st.strokes[0].group, Some(7));
        assert_eq!(st.strokes[1].group, None);
        // Recipes come back with their strokes (STRI), one of them empty.
        assert_eq!(bytes.windows(4).filter(|w| w == b"STRI").count(), 1);
        assert_eq!(st.strokes[0].recipe, vec![1, 2, 3, 250]);
        assert!(st.strokes[1].recipe.is_empty());
        // A reader without STRI (4.0.0-beta.15) keeps the strokes, without recipes.
        let mut older = bytes.clone();
        let i = older.windows(4).position(|w| w == b"STRI").unwrap();
        older[i..i + 4].copy_from_slice(b"ZZZZ");
        let kept = decode(&older).unwrap().pieces.remove(0).into_piece();
        let kept = kept.strokes.as_ref().expect("strokes still load");
        assert!(kept.strokes.len() == 2 && kept.strokes.iter().all(|s| s.recipe.is_empty()));
        for s in &st.strokes {
            assert!(s.vertices.windows(2).all(|w| w[0] < w[1]), "sorted");
            assert_eq!(s.vertices.len(), picks.len());
            // Each renumbered point is the same point as before, and keeps its change.
            for (j, &v) in s.vertices.iter().enumerate() {
                let old = s.deltas[j].x as usize;
                assert!(loaded.mesh.positions[v as usize].distance(data.positions[old]) < 1e-6);
                if !s.colors.is_empty() {
                    assert_eq!(s.colors[j].x, s.deltas[j].x);
                }
            }
        }
        // Older readers skip the section and keep the surface.
        let mut old = bytes.clone();
        let i = old.windows(4).position(|w| w == b"STRK").unwrap();
        old[i..i + 4].copy_from_slice(b"ZZZZ");
        assert!(decode(&old).unwrap().pieces.remove(0).into_piece().strokes.is_none());
        // Strokes made for another point count are dropped, not trusted.
        let mut bad = decode(&bytes).unwrap().pieces.remove(0);
        bad.strokes.as_mut().unwrap().vertices += 1;
        assert!(bad.into_piece().strokes.is_none());
    }

    #[test]
    fn creases_roundtrip_and_older_readers_skip_them() {
        use crate::Piece;
        use oxy_mesh::retopo::Cage;
        let mut q = Cage::default();
        for (x, y) in [(0., 0.), (1., 0.), (1., 1.), (0., 1.), (2., 0.), (2., 1.)] {
            q.add_vertex(Vec3::new(x, y, 0.0));
        }
        q.add_face(&[0, 1, 2, 3], Vec3::Z).unwrap();
        q.add_face(&[1, 4, 5, 2], Vec3::Z).unwrap();
        q.set_crease(1, 2, 0.75);
        // A crease on an edge that's gone isn't saved.
        q.creases.insert([0, 5], 1.0);
        let mut p = Piece::new("Two", q.build_mesh().unwrap());
        let at = |c: &Cage, x: f32, y: f32| {
            (0..c.positions.len() as u32)
                .find(|&v| c.positions[v as usize].distance(Vec3::new(x, y, 0.0)) < 1e-6)
                .unwrap()
        };
        p.cage = Some(q);
        let bytes = encode(&SceneData {
            pieces: vec![p.to_data()],
            active: 0,
            alphas: Vec::new(),
            references: Vec::new(),
            splat_reference: None,
            cameras: Default::default(),
            oxymorph: None,
            vdm_base: None,
            live_boolean: None,
            viewport: None,
            viewport_appearance: None,
            matcap_color: Default::default(),
        });
        assert_eq!(bytes.windows(4).filter(|w| w == b"CRSE").count(), 1);
        let loaded = decode(&bytes).unwrap().pieces.remove(0).into_piece();
        let c = loaded.cage.as_ref().unwrap();
        assert!(c.is_linked_to(&loaded.mesh));
        assert_eq!(c.live_creases().len(), 1);
        assert_eq!(c.crease(at(c, 1.0, 0.0), at(c, 1.0, 1.0)), 0.75);
        let mut old = bytes.clone();
        let i = old.windows(4).position(|w| w == b"CRSE").unwrap();
        old[i..i + 4].copy_from_slice(b"ZZZZ");
        let plain = decode(&old).unwrap().pieces.remove(0).into_piece();
        assert!(plain.cage.unwrap().creases.is_empty());
    }

    #[test]
    fn pinned_cage_points_roundtrip() {
        use crate::Piece;
        use oxy_mesh::retopo::Cage;
        let mut cage = Cage::default();
        for y in 0..2 {
            for x in 0..3 {
                cage.add_vertex(Vec3::new(x as f32, y as f32, 0.0));
            }
        }
        cage.add_face(&[0, 1, 4, 3], Vec3::Z).unwrap();
        cage.add_face(&[1, 2, 5, 4], Vec3::Z).unwrap();
        let loose = cage.add_vertex(Vec3::new(7.0, 7.0, 7.0));
        cage.set_pinned(2, true);
        cage.set_pinned(loose, true);
        let pinned_points = |c: &Cage| -> Vec<Vec3> {
            let mut p: Vec<Vec3> =
                (0..c.positions.len() as u32).filter(|&v| c.is_pinned(v)).map(|v| c.positions[v as usize]).collect();
            p.sort_by(|a, b| a.x.total_cmp(&b.x));
            p
        };
        let mesh = cage.build_mesh().unwrap();
        let expect = pinned_points(&cage);
        assert_eq!(expect, [Vec3::new(2.0, 0.0, 0.0), Vec3::new(7.0, 7.0, 7.0)]);
        let mut piece = Piece::new("Retopo", mesh);
        piece.cage = Some(cage);
        let bytes = encode(&SceneData {
            pieces: vec![piece.to_data()],
            active: 0,
            alphas: Vec::new(),
            references: Vec::new(),
            splat_reference: None,
            cameras: Default::default(),
            oxymorph: None,
            vdm_base: None,
            live_boolean: None,
            viewport: None,
            viewport_appearance: None,
            matcap_color: Default::default(),
        });
        assert_eq!(bytes.windows(4).filter(|w| w == b"PINS").count(), 1);
        let loaded = decode(&bytes).unwrap().pieces.remove(0).into_piece();
        assert_eq!(pinned_points(loaded.cage.as_ref().unwrap()), expect, "the same points, after relinking");
        // An older reader skips PINS: the cage loads with nothing pinned.
        let mut old = bytes.clone();
        let at = old.windows(4).position(|w| w == b"PINS").unwrap();
        old[at..at + 4].copy_from_slice(b"ZZZZ");
        let plain = decode(&old).unwrap().pieces.remove(0).into_piece();
        assert_eq!(plain.cage.as_ref().unwrap().pinned_count(), 0);
        // Nothing pinned: no section.
        let mut none = loaded;
        none.cage.as_mut().unwrap().pinned.clear();
        let bytes = encode(&SceneData {
            pieces: vec![none.to_data()],
            active: 0,
            alphas: Vec::new(),
            references: Vec::new(),
            splat_reference: None,
            cameras: Default::default(),
            oxymorph: None,
            vdm_base: None,
            live_boolean: None,
            viewport: None,
            viewport_appearance: None,
            matcap_color: Default::default(),
        });
        assert_eq!(bytes.windows(4).filter(|w| w == b"PINS").count(), 0);
    }

    /// A drive that refuses some operations, like the SMB share in issue #117.
    #[derive(Default)]
    struct Picky {
        no_hidden_files: bool,
        no_full_flush: bool,
        /// Renaming onto an existing file fails.
        no_replace: bool,
        /// Every rename fails.
        no_rename: bool,
    }

    impl SaveFs for Picky {
        fn create(&self, path: &Path) -> io::Result<std::fs::File> {
            let hidden = path.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'));
            if self.no_hidden_files && hidden {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, "vetoed"));
            }
            std::fs::File::create(path)
        }
        fn sync(&self, f: &std::fs::File) -> io::Result<()> {
            if self.no_full_flush {
                return Err(io::Error::new(io::ErrorKind::Unsupported, "F_FULLFSYNC not supported"));
            }
            f.sync_all()
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            if self.no_rename || (self.no_replace && to.exists()) {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, "refused"));
            }
            std::fs::rename(from, to)
        }
    }

    fn scratch_dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("oxy-save-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn files_in(d: &Path) -> Vec<String> {
        let mut v: Vec<String> =
            std::fs::read_dir(d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    #[test]
    fn saving_works_on_drives_that_refuse_some_steps() {
        let cases = [
            ("hidden", Picky { no_hidden_files: true, ..Default::default() }),
            ("flush", Picky { no_full_flush: true, ..Default::default() }),
            ("replace", Picky { no_replace: true, ..Default::default() }),
            ("all", Picky { no_hidden_files: true, no_full_flush: true, no_replace: true, no_rename: false }),
        ];
        for (name, fs) in cases {
            let d = scratch_dir(name);
            let path = d.join("head.oxb");
            // A new file, then replacing it.
            write_atomic(&fs, &path, b"first version").unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(std::fs::read(&path).unwrap(), b"first version");
            write_atomic(&fs, &path, b"second, longer version").unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(std::fs::read(&path).unwrap(), b"second, longer version");
            assert_eq!(files_in(&d), vec!["head.oxb".to_string()], "{name}: nothing left behind");
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    #[test]
    fn a_failed_save_reports_an_error_and_keeps_the_old_file() {
        let d = scratch_dir("fail");
        let path = d.join("head.oxb");
        std::fs::write(&path, b"what was saved before").unwrap();
        let fs = Picky { no_rename: true, ..Default::default() };
        let e = write_atomic(&fs, &path, b"new").unwrap_err();
        assert!(e.to_string().contains("head.oxb"), "the message names the file: {e}");
        assert_eq!(std::fs::read(&path).unwrap(), b"what was saved before", "old file untouched");
        assert_eq!(files_in(&d), vec!["head.oxb".to_string()], "no temporary file left");
        // Saving somewhere new that can't be finished: an error, no stray file.
        let fresh = d.join("new.oxb");
        assert!(write_atomic(&fs, &fresh, b"new").is_err());
        assert!(!fresh.exists());
        assert_eq!(files_in(&d), vec!["head.oxb".to_string()]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn tube_recipes_roundtrip_and_older_readers_skip_them() {
        use crate::{Piece, TubeRecipe, group_fingerprint};
        let points = vec![Vec3::ZERO, Vec3::new(0.5, 1.0, 0.0), Vec3::new(1.0, 2.0, 0.5)];
        let radii = vec![0.2, 0.1, 0.05];
        let mesh = primitives::tube(&points, &radii, 12, true);
        let (triangles, fingerprint) = group_fingerprint(&mesh, 0);
        let mut piece = Piece::new("Tube", mesh);
        let recipe = TubeRecipe {
            points,
            radii,
            sides: 12,
            caps: true,
            mirror: true,
            mirror_x: 0.25,
            shape: Default::default(),
            sharp: Vec::new(),
            profile: None,
            group: 0,
            triangles,
            fingerprint,
        };
        piece.tubes.push(recipe.clone());
        assert_eq!(piece.tube_recipe(), Some(&recipe));
        let bytes = encode(&SceneData {
            pieces: vec![piece.to_data()],
            active: 0,
            alphas: Vec::new(),
            references: Vec::new(),
            splat_reference: None,
            cameras: Default::default(),
            oxymorph: None,
            vdm_base: None,
            live_boolean: None,
            viewport: None,
            viewport_appearance: None,
            matcap_color: Default::default(),
        });
        assert_eq!(bytes.windows(4).filter(|w| w == b"TUBE").count(), 1);
        let loaded = decode(&bytes).unwrap().pieces.remove(0).into_piece();
        assert_eq!(loaded.tubes, vec![recipe]);
        assert!(loaded.tube_recipe().is_some(), "still matches the loaded mesh");
        // Moving a vertex (a brush) makes it an ordinary mesh again.
        let mut sculpted = loaded;
        sculpted.mesh.positions[3].x += 0.1;
        assert!(sculpted.tube_recipe().is_none());
        // An older reader skips TUBE like any unknown section.
        let mut old = bytes.clone();
        let at = old.windows(4).position(|w| w == b"TUBE").unwrap();
        old[at..at + 4].copy_from_slice(b"ZZZZ");
        assert!(decode(&old).unwrap().pieces[0].tubes.is_empty());
        assert!(!bytes.windows(4).any(|w| w == b"TUBX"), "plain tubes need no TUBX");
    }

    #[test]
    fn tube_shapes_roundtrip_and_older_readers_dont_reopen_them_plain() {
        use crate::{Piece, TubeRecipe, group_fingerprint};
        use oxy_mesh::primitives::TubeShape;
        let points = vec![Vec3::ZERO, Vec3::new(0.0, 2.0, 0.0)];
        let radii = vec![0.3, 0.3];
        let shape =
            TubeShape { twist: 0.5, coil_size: 1.5, coil_turns: 2.0, braid: true, spread: 0.4, braid_turns: 3.0 };
        let mesh = primitives::tube_shaped(&points, &radii, 12, true, shape);
        let (triangles, fingerprint) = group_fingerprint(&mesh, 0);
        let mut piece = Piece::new("Braid", mesh);
        let recipe = TubeRecipe {
            points,
            radii,
            sides: 12,
            caps: true,
            mirror: false,
            mirror_x: 0.0,
            shape,
            sharp: Vec::new(),
            profile: None,
            group: 0,
            triangles,
            fingerprint,
        };
        piece.tubes.push(recipe.clone());
        let bytes = encode(&SceneData {
            pieces: vec![piece.to_data()],
            active: 0,
            alphas: Vec::new(),
            references: Vec::new(),
            splat_reference: None,
            cameras: Default::default(),
            oxymorph: None,
            vdm_base: None,
            live_boolean: None,
            viewport: None,
            viewport_appearance: None,
            matcap_color: Default::default(),
        });
        assert_eq!(bytes.windows(4).filter(|w| w == b"TUBX").count(), 1);
        let loaded = decode(&bytes).unwrap().pieces.remove(0).into_piece();
        assert_eq!(loaded.tubes, vec![recipe]);
        assert!(loaded.tube_recipe().is_some());
        // A reader without TUBX gets the plain recipe, which doesn't match
        // the braid's triangles: the braid stays ordinary triangles.
        let mut old = bytes.clone();
        let at = old.windows(4).position(|w| w == b"TUBX").unwrap();
        old[at..at + 4].copy_from_slice(b"ZZZZ");
        let piece = decode(&old).unwrap().pieces.remove(0).into_piece();
        assert!(piece.tubes[0].shape.is_plain());
        assert!(piece.tube_recipe().is_none(), "an older reader must not reopen a braid as a plain tube");
        // Damaged numbers are refused rather than built.
        let mut bad = encode_tube_shapes(&[TubeRecipe {
            shape: TubeShape { coil_turns: f32::NAN, ..shape },
            ..piece.tubes[0].clone()
        }]);
        assert!(decode_tube_shapes(&bad).is_err());
        bad.truncate(10);
        assert!(decode_tube_shapes(&bad).is_err());
    }

    #[test]
    fn tube_corners_roundtrip_and_older_readers_dont_reopen_them_rounded() {
        use crate::{Piece, TubeRecipe, group_fingerprint};
        use oxy_mesh::primitives::TubeShape;
        let points = vec![Vec3::ZERO, Vec3::X, Vec3::new(1.0, 1.0, 0.0)];
        let radii = vec![0.1; 3];
        let sharp = vec![false, true, false];
        // Twisted as well, so both TUBE and TUBX must hide the real count.
        let shape = TubeShape { twist: 0.5, ..Default::default() };
        let mesh = primitives::tube_cornered(&points, &radii, &sharp, 12, true, shape);
        let (triangles, fingerprint) = group_fingerprint(&mesh, 0);
        let mut piece = Piece::new("Bent", mesh);
        let recipe = TubeRecipe {
            points,
            radii,
            sides: 12,
            caps: true,
            mirror: false,
            mirror_x: 0.0,
            shape,
            sharp,
            profile: None,
            group: 0,
            triangles,
            fingerprint,
        };
        piece.tubes.push(recipe.clone());
        let bytes = encode(&SceneData {
            pieces: vec![piece.to_data()],
            active: 0,
            alphas: Vec::new(),
            references: Vec::new(),
            splat_reference: None,
            cameras: Default::default(),
            oxymorph: None,
            vdm_base: None,
            live_boolean: None,
            viewport: None,
            viewport_appearance: None,
            matcap_color: Default::default(),
        });
        assert_eq!(bytes.windows(4).filter(|w| w == b"TUBC").count(), 1);
        let loaded = decode(&bytes).unwrap().pieces.remove(0).into_piece();
        assert_eq!(loaded.tubes, vec![recipe]);
        assert!(loaded.tube_recipe().is_some());
        // A reader without TUBC (4.0.0-beta.13) has the tube with no corners
        // and a count of 0, so it keeps the tube as ordinary triangles.
        let mut old = bytes.clone();
        let at = old.windows(4).position(|w| w == b"TUBC").unwrap();
        old[at..at + 4].copy_from_slice(b"ZZZZ");
        let piece = decode(&old).unwrap().pieces.remove(0).into_piece();
        assert!(!piece.tubes[0].has_corners());
        assert!(piece.tube_recipe().is_none(), "an older reader must not reopen it with rounded corners");
        // Damaged flags are refused.
        let mut bad = encode_tube_corners(&[loaded.tubes[0].clone()]);
        bad[8] = 7;
        assert!(decode_tube_corners(&bad).is_err());
        // Tubes without corners write no TUBC.
        let mut plain = loaded.tubes[0].clone();
        plain.sharp = vec![false; 3];
        let mut p2 = Piece::new("Plain", primitives::cube(1, 1.0));
        p2.tubes.push(plain);
        let bytes = encode(&SceneData {
            pieces: vec![p2.to_data()],
            active: 0,
            alphas: Vec::new(),
            references: Vec::new(),
            splat_reference: None,
            cameras: Default::default(),
            oxymorph: None,
            vdm_base: None,
            live_boolean: None,
            viewport: None,
            viewport_appearance: None,
            matcap_color: Default::default(),
        });
        assert!(!bytes.windows(4).any(|w| w == b"TUBC"));
    }

    #[test]
    fn tube_profiles_roundtrip_and_older_readers_dont_reopen_them_round() {
        use crate::{Piece, TubeRecipe, group_fingerprint};
        use glam::Vec2;
        use oxy_mesh::primitives::{TubeProfile, TubeShape};
        let points = vec![Vec3::ZERO, Vec3::new(0.0, 2.0, 0.0)];
        let radii = vec![0.3, 0.3];
        let profile = TubeProfile {
            points: vec![Vec2::new(-1.0, -0.5), Vec2::new(1.0, -0.5), Vec2::new(0.0, 1.0)],
            smooth: false,
            sharp: Vec::new(),
        };
        // Twisted too, so TUBE and TUBX must both hide the real count.
        let shape = TubeShape { twist: 0.25, ..Default::default() };
        let mesh = primitives::tube_profiled(&points, &radii, &[], 12, true, shape, Some(&profile));
        let (triangles, fingerprint) = group_fingerprint(&mesh, 0);
        let mut piece = Piece::new("Ridge", mesh);
        let recipe = TubeRecipe {
            points,
            radii,
            sides: 12,
            caps: true,
            mirror: false,
            mirror_x: 0.0,
            shape,
            sharp: Vec::new(),
            profile: Some(profile),
            group: 0,
            triangles,
            fingerprint,
        };
        assert_eq!(recipe.count_section(), 3);
        piece.tubes.push(recipe.clone());
        let bytes = encode(&SceneData {
            pieces: vec![piece.to_data()],
            active: 0,
            alphas: Vec::new(),
            references: Vec::new(),
            splat_reference: None,
            cameras: Default::default(),
            oxymorph: None,
            vdm_base: None,
            live_boolean: None,
            viewport: None,
            viewport_appearance: None,
            matcap_color: Default::default(),
        });
        assert_eq!(bytes.windows(4).filter(|w| w == b"TUBP").count(), 1);
        let loaded = decode(&bytes).unwrap().pieces.remove(0).into_piece();
        assert_eq!(loaded.tubes, vec![recipe]);
        assert!(loaded.tube_recipe().is_some());
        // Without TUBP (4.0.0-beta.13 and the first beta.14 builds) the tube
        // has no profile and a count of 0: it stays ordinary triangles.
        let mut old = bytes.clone();
        let at = old.windows(4).position(|w| w == b"TUBP").unwrap();
        old[at..at + 4].copy_from_slice(b"ZZZZ");
        let piece = decode(&old).unwrap().pieces.remove(0).into_piece();
        assert!(piece.tubes[0].profile.is_none());
        assert!(piece.tube_recipe().is_none(), "an older reader must not reopen it round");
        // Damaged profiles are refused.
        let mut bad = encode_tube_profiles(&loaded.tubes);
        bad[8] = 9; // the smooth flag
        assert!(decode_tube_profiles(&bad).is_err());
        let mut two = loaded.tubes[0].clone();
        two.profile.as_mut().unwrap().points.truncate(2);
        assert!(decode_tube_profiles(&encode_tube_profiles(&[two])).is_err(), "a profile needs three points");
    }

    #[test]
    fn profile_corners_roundtrip_and_older_readers_dont_reopen_them_smooth() {
        use crate::{Piece, TubeRecipe, group_fingerprint};
        use glam::Vec2;
        use oxy_mesh::primitives::{TubeProfile, TubeShape};
        let points = vec![Vec3::ZERO, Vec3::new(0.0, 2.0, 0.0)];
        let radii = vec![0.3, 0.3];
        let profile = TubeProfile {
            points: vec![Vec2::new(-1.0, -0.4), Vec2::new(1.0, -0.4), Vec2::new(0.6, 0.6), Vec2::new(-0.6, 0.6)],
            smooth: true,
            sharp: vec![true, true, false, false],
        };
        let mesh = primitives::tube_profiled(&points, &radii, &[], 16, true, TubeShape::default(), Some(&profile));
        let (triangles, fingerprint) = group_fingerprint(&mesh, 0);
        let mut piece = Piece::new("D", mesh);
        let recipe = TubeRecipe {
            points,
            radii,
            sides: 16,
            caps: true,
            mirror: false,
            mirror_x: 0.0,
            shape: TubeShape::default(),
            sharp: Vec::new(),
            profile: Some(profile),
            group: 0,
            triangles,
            fingerprint,
        };
        assert_eq!(recipe.count_section(), 4);
        // A second, round tube in the same piece has no entry.
        let mut round = recipe.clone();
        round.profile = None;
        piece.tubes.push(recipe.clone());
        piece.tubes.push(round.clone());
        let bytes = encode(&SceneData {
            pieces: vec![piece.to_data()],
            active: 0,
            alphas: Vec::new(),
            references: Vec::new(),
            splat_reference: None,
            cameras: Default::default(),
            oxymorph: None,
            vdm_base: None,
            live_boolean: None,
            viewport: None,
            viewport_appearance: None,
            matcap_color: Default::default(),
        });
        assert_eq!(bytes.windows(4).filter(|w| w == b"TPRC").count(), 1);
        let loaded = decode(&bytes).unwrap().pieces.remove(0).into_piece();
        assert_eq!(loaded.tubes, vec![recipe, round]);
        assert!(loaded.tube_recipe().is_some());
        // Without TPRC (4.0.0-beta.14) the profile is smooth all round and
        // the count is 0: it stays ordinary triangles.
        let mut old = bytes.clone();
        let at = old.windows(4).position(|w| w == b"TPRC").unwrap();
        old[at..at + 4].copy_from_slice(b"ZZZZ");
        let piece = decode(&old).unwrap().pieces.remove(0).into_piece();
        assert!(!piece.tubes[0].profile.as_ref().unwrap().has_corners());
        assert_eq!(piece.tubes[0].triangles, 0, "an older reader must not reopen it without its corners");
        // A profile without corners writes no section.
        let mut plain = loaded;
        plain.tubes[0].profile.as_mut().unwrap().sharp.clear();
        let bytes = encode(&SceneData {
            pieces: vec![plain.to_data()],
            active: 0,
            alphas: Vec::new(),
            references: Vec::new(),
            splat_reference: None,
            cameras: Default::default(),
            oxymorph: None,
            vdm_base: None,
            live_boolean: None,
            viewport: None,
            viewport_appearance: None,
            matcap_color: Default::default(),
        });
        assert!(!bytes.windows(4).any(|w| w == b"TPRC"));
    }

    #[test]
    fn open_curve_roundtrips_and_older_readers_skip_it() {
        use crate::SavedCurve;
        let mut s = sample();
        let mesh = &s.pieces[1].mesh;
        let curve = SavedCurve {
            points: vec![(Vec3::ZERO, Vec3::Y), (Vec3::new(1.0, 0.5, 0.0), Vec3::Z)],
            rest: vec![(Vec3::ZERO, Vec3::Y), (Vec3::X, Vec3::Z)],
            weights: vec![(1.0, 1.0), (1.5, 0.5)],
            closed: false,
            radius_pt: 60.0,
            world_per_pt: 0.004,
            strength: 1.0,
            falloff: 2,
            pressure: 1.0,
            vertices: mesh.positions.len() as u32,
            triangles: mesh.triangles.len() as u32,
        };
        s.pieces[1].curve = Some(Box::new(curve.clone()));
        let bytes = encode(&s);
        assert_eq!(bytes.windows(4).filter(|w| w == b"CURV").count(), 1);
        let d = decode(&bytes).unwrap();
        assert_eq!(d.pieces[0].curve, None);
        assert_eq!(d.pieces[1].curve.as_deref(), Some(&curve));
        let piece = d.pieces.into_iter().nth(1).unwrap().into_piece();
        assert!(piece.curve.as_ref().unwrap().fits(&piece.mesh));
        let mut old = bytes.clone();
        let at = old.windows(4).position(|w| w == b"CURV").unwrap();
        old[at..at + 4].copy_from_slice(b"ZZZZ");
        assert!(decode(&old).unwrap().pieces.iter().all(|p| p.curve.is_none()));
    }

    #[test]
    fn piece_symmetry_section_roundtrips_and_can_be_skipped() {
        use oxy_mesh::symmetry::{Axis, Symmetry};
        let mut scene = sample();
        let symmetry = Symmetry { y: true, radial: 12, radial_axis: Axis::X, ..Default::default() };
        scene.pieces[1].symmetry = Some(symmetry);
        let mut bytes = encode(&scene);
        let decoded = decode(&bytes).unwrap();
        assert_eq!(decoded.pieces[0].symmetry, None);
        assert_eq!(decoded.pieces[1].symmetry, Some(symmetry));
        let at = bytes.windows(4).position(|tag| tag == b"SYMS").unwrap();
        bytes[at..at + 4].copy_from_slice(b"ZZZZ");
        let decoded = decode(&bytes).unwrap();
        assert_eq!(decoded.pieces[1].symmetry, None);
        assert_eq!(decoded.pieces[1].clone().into_piece().brush_symmetry(), crate::DEFAULT_PIECE_SYMMETRY);
    }

    #[test]
    fn symmetry_center_roundtrips_per_piece() {
        // Only pieces with their own centre write a SYMC section, and each
        // centre lands on the piece it follows.
        let mut s = sample();
        s.pieces[1].symmetry_center = Some(Vec3::new(0.4, -1.25, 3.0));
        let bytes = encode(&s);
        assert_eq!(bytes.windows(4).filter(|w| w == b"SYMC").count(), 1);
        let d = decode(&bytes).unwrap();
        assert_eq!(d.pieces[0].symmetry_center, None);
        assert_eq!(d.pieces[1].symmetry_center, Some(Vec3::new(0.4, -1.25, 3.0)));
        // A non-finite centre is dropped rather than poisoning every stroke.
        s.pieces[1].symmetry_center = Some(Vec3::new(f32::NAN, 0.0, 0.0));
        assert_eq!(decode(&encode(&s)).unwrap().pieces[1].symmetry_center, None);
    }

    #[test]
    fn roundtrip_is_exact() {
        let s = sample();
        let d = decode(&encode(&s)).unwrap();
        assert_eq!(d, s);
    }

    #[test]
    fn detects_corruption_and_truncation() {
        let mut bytes = encode(&sample());
        let n = bytes.len();
        assert!(decode(&bytes[..n / 2]).is_err());
        bytes[n - 10] ^= 0xff;
        assert!(matches!(decode(&bytes), Err(Error::Corrupt(_))));
        assert!(matches!(decode(b"not a file at all"), Err(Error::NotOxb)));
    }

    #[test]
    fn rejects_newer_versions_and_skips_unknown_sections() {
        let mut bytes = encode(&sample());
        bytes[8..12].copy_from_slice(&99u32.to_le_bytes());
        assert!(matches!(decode(&bytes), Err(Error::UnsupportedVersion(99))));

        // Append an unknown section and bump the count.
        let mut bytes = encode(&sample());
        let count = u32::from_le_bytes(bytes[16..20].try_into().unwrap()) + 1;
        bytes[16..20].copy_from_slice(&count.to_le_bytes());
        let raw = b"future data";
        bytes.extend_from_slice(b"XTRA");
        bytes.extend_from_slice(&(raw.len() as u64).to_le_bytes());
        let packed = lz4_flex::block::compress(raw);
        bytes.extend_from_slice(&(packed.len() as u64).to_le_bytes());
        bytes.extend_from_slice(&crc32fast::hash(raw).to_le_bytes());
        bytes.extend_from_slice(&packed);
        assert_eq!(decode(&bytes).unwrap(), sample());
    }

    #[test]
    fn multires_roundtrip_and_old_reader_compatibility() {
        use crate::Piece;
        // A piece with two subdivision levels, sculpted at the top, viewed at level 1.
        let base = primitives::icosphere(1, 1.0);
        let mut mr = Multires::new(&base);
        let d = mr.add_level(&base);
        let mut m = oxy_mesh::Mesh::from_data(d);
        mr.bind(&m);
        let d = mr.add_level(&m);
        m = oxy_mesh::Mesh::from_data(d);
        mr.bind(&m);
        m.positions[5] += Vec3::Y * 0.3;
        let d = mr.set_level(&m, 1);
        m = oxy_mesh::Mesh::from_data(d);
        mr.bind(&m);
        let piece = Piece { multires: Some(mr), ..Piece::new("Head", m) };
        let scene = SceneData {
            pieces: vec![piece.to_data()],
            active: 0,
            alphas: Vec::new(),
            references: Vec::new(),
            splat_reference: None,
            cameras: Default::default(),
            oxymorph: None,
            vdm_base: None,
            live_boolean: None,
            viewport: None,
            viewport_appearance: None,
            matcap_color: Default::default(),
        };
        let bytes = encode(&scene);
        let back = decode(&bytes).unwrap();
        assert_eq!(back, scene);
        let restored = back.pieces[0].clone().into_piece();
        let mr = restored.multires.as_ref().unwrap();
        assert_eq!((mr.level_count(), mr.active()), (3, 1));
        assert!(mr.is_bound_to(&restored.mesh));

        // Without the MRES section (as an older reader sees it) the active level loads as a plain mesh.
        let mut plain = scene.clone();
        plain.pieces[0].multires = None;
        let old = decode(&encode(&plain)).unwrap();
        assert_eq!(old.pieces[0].mesh.triangles.len(), mr.triangle_count(1));
    }

    #[test]
    fn unclamped_active_paint_survives_save_and_reopen() {
        use crate::Piece;
        use oxy_mesh::Mesh;

        let mut mesh = primitives::cube(1, 2.0);
        let mut stack = Multires::new(&mesh);
        let data = stack.add_level(&mesh);
        mesh = Mesh::from_data(data);
        stack.bind(&mesh);
        let layer = stack.capture_displacements(&mesh, &[(0, Vec3::new(-0.75, 0.0, 0.0))]).unwrap();
        stack.apply_level_color_deltas(&mut mesh, &layer, 2.0).unwrap();
        let active = stack.export_active(&mesh);
        assert_eq!(active.color[mesh.source_vertices()[0] as usize].x, 0.0);
        let bytes = encode(&SceneData {
            pieces: vec![Piece { multires: Some(stack), ..Piece::new("Paint", mesh) }.to_data()],
            active: 0,
            alphas: Vec::new(),
            references: Vec::new(),
            splat_reference: None,
            cameras: Default::default(),
            oxymorph: None,
            vdm_base: None,
            live_boolean: None,
            viewport: None,
            viewport_appearance: None,
            matcap_color: Default::default(),
        });
        let mut reopened = decode(&bytes).unwrap().pieces.remove(0).into_piece();
        let stack = reopened.multires.as_mut().unwrap();
        assert_eq!(stack.unclamped_paint(), &[(layer.parts().2[0].0, Vec3::new(-0.5, 1.0, 1.0))]);
        stack.apply_level_color_deltas(&mut reopened.mesh, &layer, -1.0).unwrap();
        let active = stack.export_active(&reopened.mesh);
        assert_eq!(active.color[layer.parts().2[0].0 as usize].x, 0.25);
    }

    #[test]
    fn level_paint_survives_save_and_reopen_at_a_lower_level() {
        use crate::Piece;
        // Paint at the top of two levels, step down to the base, save.
        let base = primitives::icosphere(1, 1.0);
        let mut mr = Multires::new(&base);
        let mut m = oxy_mesh::Mesh::from_data(mr.add_level(&base));
        mr.bind(&m);
        m = oxy_mesh::Mesh::from_data(mr.add_level(&m));
        mr.bind(&m);
        m.color = m.positions.iter().map(|p| Vec3::new((p.x * 9.0).sin() * 0.5 + 0.5, 0.2, 0.7)).collect();
        m.refresh_all();
        let level_colors = |m: &oxy_mesh::Mesh| {
            let mut out = vec![Vec3::ZERO; m.vertex_count()];
            for (v, &s) in m.source_vertices().iter().enumerate() {
                out[s as usize] = m.color[v];
            }
            out
        };
        let painted = level_colors(&m);
        m = oxy_mesh::Mesh::from_data(mr.set_level(&m, 0));
        mr.bind(&m);
        let scene = SceneData {
            pieces: vec![Piece { multires: Some(mr), ..Piece::new("Head", m) }.to_data()],
            active: 0,
            alphas: Vec::new(),
            references: Vec::new(),
            splat_reference: None,
            cameras: Default::default(),
            oxymorph: None,
            vdm_base: None,
            live_boolean: None,
            viewport: None,
            viewport_appearance: None,
            matcap_color: Default::default(),
        };
        let bytes = encode(&scene);
        assert_eq!(bytes.windows(4).filter(|w| w == b"MRPT").count(), 1);
        // Reopen and step back up: the fine paint is there.
        let mut piece = decode(&bytes).unwrap().pieces.remove(0).into_piece();
        let mr = piece.multires.as_mut().unwrap();
        let top = oxy_mesh::Mesh::from_data(mr.set_level(&piece.mesh, 2));
        let worst =
            level_colors(&top).iter().zip(&painted).map(|(a, b)| (*a - *b).abs().max_element()).fold(0.0, f32::max);
        assert!(worst < 1e-4, "paint changed by {worst}");
        // An older reader (without MRPT) still opens the project.
        let mut skipped = bytes.clone();
        let at = skipped.windows(4).position(|w| w == b"MRPT").unwrap();
        skipped[at..at + 4].copy_from_slice(b"NOPE");
        assert!(decode(&skipped).is_ok());
    }

    #[test]
    fn quad_levels_roundtrip_in_mrcc_and_old_readers_skip_them() {
        use crate::Piece;
        use oxy_mesh::multires::Scheme;
        let base = primitives::plane(4, 1.0);
        assert_eq!(base.quad_and_triangle_counts(), (16, 0));
        let mut mr = Multires::new_catmull_clark(&base, None);
        let d = mr.add_level(&base);
        let mut m = oxy_mesh::Mesh::from_data(d);
        mr.bind(&m);
        let d = mr.add_level(&m);
        m = oxy_mesh::Mesh::from_data(d);
        mr.bind(&m);
        m.positions[7] += Vec3::Y * 0.2;
        let d = mr.set_level(&m, 1);
        m = oxy_mesh::Mesh::from_data(d);
        mr.bind(&m);
        let piece = Piece { multires: Some(mr), ..Piece::new("Sheet", m) };
        let scene = SceneData {
            pieces: vec![piece.to_data()],
            active: 0,
            alphas: Vec::new(),
            references: Vec::new(),
            splat_reference: None,
            cameras: Default::default(),
            oxymorph: None,
            vdm_base: None,
            live_boolean: None,
            viewport: None,
            viewport_appearance: None,
            matcap_color: Default::default(),
        };
        let bytes = encode(&scene);
        assert_eq!(bytes.windows(4).filter(|w| w == b"MRCC").count(), 1);
        assert_eq!(bytes.windows(4).filter(|w| w == b"MRES").count(), 0);
        let back = decode(&bytes).unwrap();
        assert_eq!(back, scene);
        let restored = back.pieces[0].clone().into_piece();
        let mr = restored.multires.as_ref().unwrap();
        assert_eq!((mr.scheme(), mr.level_count(), mr.active()), (Scheme::CatmullClark, 3, 1));
        assert!(mr.is_bound_to(&restored.mesh));
        assert_eq!(restored.mesh.quad_and_triangle_counts(), (64, 0), "level 1 is all quads");
        // An older reader skips MRCC and gets the active level as a plain mesh.
        let mut old = bytes.clone();
        let i = old.windows(4).position(|w| w == b"MRCC").unwrap();
        old[i..i + 4].copy_from_slice(b"ZZZZ");
        let plain = decode(&old).unwrap();
        assert!(plain.pieces[0].multires.is_none());
        assert_eq!(plain.pieces[0].mesh.triangles.len(), 128);
    }

    #[test]
    fn vertex_map_roundtrips_composes_and_old_readers_skip_it() {
        use crate::Piece;
        // A mesh written by another program, with its vertices in an order
        // OxyBrush will change when it loads it (reversed here).
        let mut theirs = primitives::icosphere(2, 1.0).to_data();
        let n = theirs.positions.len() as u32;
        theirs.positions.reverse();
        for t in &mut theirs.triangles {
            *t = t.map(|v| n - 1 - v);
        }
        let file = SceneData {
            pieces: vec![PieceData {
                name: "OxyCharacter Body".into(),
                visible: true,
                mesh: theirs.clone(),
                multires: None,
                vertex_map: None,
                symmetry_center: None,
                symmetry: None,
                cage: None,
                tubes: Vec::new(),
                gnm_recipe: None,
                sdf_model: None,
                curve: None,
                strokes: None,
                sculpt_checkpoint: None,
                material: None,
                matcap_color: None,
                render_material: Default::default(),
                render_textures: Default::default(),
                rig: None,
                follows_parent_pose: false,
                parent_joint: None,
                instancers: Vec::new(),
                fur: None,
                fur_colors: None,
                parent: None,
                link: None,
                own_level: None,
                spheres: None,
                skin_of: None,
                polygons: None,
            }],
            active: 0,
            alphas: Vec::new(),
            references: Vec::new(),
            splat_reference: None,
            cameras: Default::default(),
            oxymorph: None,
            vdm_base: None,
            live_boolean: None,
            viewport: None,
            viewport_appearance: None,
            matcap_color: Default::default(),
        };
        let points_at_theirs = |p: &Piece| {
            let map = p.current_origin().expect("origin while topology is unchanged");
            p.mesh.positions.iter().zip(map).all(|(q, &i)| *q == theirs.positions[i as usize])
        };

        // Loaded: every vertex knows its index in their file.
        let piece = decode(&encode(&file)).unwrap().pieces.remove(0).into_piece();
        assert!(points_at_theirs(&piece));

        // Saved: VMAP is written and round-trips exactly.
        let saved = SceneData {
            pieces: vec![piece.to_data()],
            active: 0,
            alphas: Vec::new(),
            references: Vec::new(),
            splat_reference: None,
            cameras: Default::default(),
            oxymorph: None,
            vdm_base: None,
            live_boolean: None,
            viewport: None,
            viewport_appearance: None,
            matcap_color: Default::default(),
        };
        let bytes = encode(&saved);
        assert_eq!(bytes.windows(4).filter(|w| w == b"VMAP").count(), 1);
        let back = decode(&bytes).unwrap();
        assert_eq!(back, saved);
        assert_eq!(back.pieces[0].vertex_map.as_ref().unwrap().len(), n as usize);

        // Loaded and saved again: still points at their original file.
        let again = back.pieces[0].clone().into_piece();
        assert!(points_at_theirs(&again));

        // An older reader doesn't know VMAP and skips it like any unknown
        // section (tags aren't checksummed, so renaming it simulates that).
        let mut old = bytes.clone();
        let at = old.windows(4).position(|w| w == b"VMAP").unwrap();
        old[at..at + 4].copy_from_slice(b"ZZZZ");
        let skipped = decode(&old).unwrap();
        assert_eq!(skipped.pieces[0].vertex_map, None);
        assert_eq!(skipped.pieces[0].mesh, saved.pieces[0].mesh);

        // After a topology change the map no longer applies and isn't written.
        let mut changed = again;
        changed.mesh = oxy_mesh::Mesh::from_data(primitives::icosphere(3, 1.0).to_data());
        assert!(changed.current_origin().is_none());
        assert_eq!(changed.to_data().vertex_map, None);
        // Pieces made in the session have none either.
        assert_eq!(Piece::new("New", primitives::cube(2, 1.0)).to_data().vertex_map, None);
    }

    #[test]
    fn save_and_load_file_atomically() {
        let dir = std::env::temp_dir().join(format!("oxb-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("scene.oxb");
        save(&sample(), &p).unwrap();
        save(&sample(), &p).unwrap(); // overwrite works
        assert_eq!(load(&p).unwrap(), sample());
        let leftovers: Vec<_> =
            std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).filter(|e| e.file_name() != "scene.oxb").collect();
        assert!(leftovers.is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn piece_material_roundtrips_and_older_readers_skip_it() {
        use crate::Piece;
        let mut p = Piece::new("Jade", primitives::icosphere(1, 1.0));
        p.material = Some("preset:jade".into());
        let q = Piece::new("Plain", primitives::icosphere(1, 1.0));
        let bytes = encode(&SceneData {
            pieces: vec![p.to_data(), q.to_data()],
            active: 0,
            alphas: Vec::new(),
            references: Vec::new(),
            splat_reference: None,
            cameras: Default::default(),
            oxymorph: None,
            vdm_base: None,
            live_boolean: None,
            viewport: None,
            viewport_appearance: None,
            matcap_color: Default::default(),
        });
        assert_eq!(bytes.windows(4).filter(|w| w == b"MATL").count(), 1);
        let back = decode(&bytes).unwrap();
        assert_eq!(back.pieces[0].material.as_deref(), Some("preset:jade"));
        assert_eq!(back.pieces[1].material, None);
        assert_eq!(back.pieces[0].clone().into_piece().material.as_deref(), Some("preset:jade"));
        let mut old = bytes.clone();
        let i = old.windows(4).position(|w| w == b"MATL").unwrap();
        old[i..i + 4].copy_from_slice(b"ZZZZ");
        assert_eq!(decode(&old).unwrap().pieces[0].material, None);
    }

    #[test]
    fn surface_instances_roundtrip_and_older_readers_skip_them() {
        use crate::{Instancer, Piece, Scene};
        use oxy_mesh::instances::{Orient, Place, Settings, SizeMode};
        let mut host = Piece::new("Host", primitives::icosphere(1, 1.0));
        let mut source = Piece::new("Rivet", primitives::icosphere(0, 0.1));
        source.visible = false;
        let settings = Settings {
            place: Place::Group(3),
            orient: Orient::LongestEdge,
            direction: Vec3::new(0.0, 0.6, 0.8),
            size_mode: SizeMode::Absolute,
            size: 0.25,
            offset: -0.1,
            spin: 30.0,
            vary_size: 0.5,
            vary_spin: 1.0,
            seed: 77,
            gradient: None,
        };
        host.instancers.push(Instancer { source: source.id, settings });
        // The source comes after the host in the list: sources are found by
        // place, forwards or backwards.
        let mut scene = Scene::new(host);
        scene.pieces.push(source);
        let bytes = encode(&scene.to_data());
        assert_eq!(bytes.windows(4).filter(|w| w == b"INST").count(), 1);
        let back = Scene::from_data(decode(&bytes).unwrap()).unwrap();
        let ins = &back.pieces[0].instancers;
        assert_eq!(ins.len(), 1);
        assert_eq!(ins[0].source, back.pieces[1].id);
        assert_eq!(ins[0].settings, settings);
        assert!(!back.pieces[1].visible);
        // An older reader skips INST and keeps both pieces as they are.
        let mut old = bytes.clone();
        let i = old.windows(4).position(|w| w == b"INST").unwrap();
        old[i..i + 4].copy_from_slice(b"ZZZZ");
        let back = Scene::from_data(decode(&old).unwrap()).unwrap();
        assert_eq!(back.pieces.len(), 2);
        assert!(back.pieces[0].instancers.is_empty());
    }

    #[test]
    fn extended_instance_placements_preserve_legacy_modes() {
        use oxy_mesh::instances::{Place, Settings};
        let mut s = sample();
        let places = [Place::Mask(0.65), Place::Group(3), Place::Scatter(0.125)];
        s.pieces[0].instancers = places
            .into_iter()
            .map(|place| crate::SavedInstancer {
                source: 1,
                settings: Settings { place, seed: 42, ..Settings::default() },
            })
            .collect();
        let mut bytes = encode(&s);
        let back = decode(&bytes).unwrap();
        assert_eq!(back.pieces[0].instancers, s.pieces[0].instancers);
        let tag = bytes.windows(4).position(|w| w == b"INS2").unwrap();
        bytes[tag..tag + 4].copy_from_slice(b"ZZZZ");
        let legacy = decode(&bytes).unwrap();
        assert_eq!(legacy.pieces[0].instancers, s.pieces[0].instancers[1..2]);
    }

    #[test]
    fn ins3_scatter_mask_and_group_round_trip() {
        use oxy_mesh::instances::{Orient, Place, Settings};
        let mut s = sample();
        s.pieces[0].instancers = vec![
            crate::SavedInstancer {
                source: 1,
                settings: Settings {
                    place: Place::ScatterMask { spacing: 0.2, threshold: 0.4 },
                    orient: Orient::Flow,
                    seed: 9,
                    ..Settings::default()
                },
            },
            crate::SavedInstancer {
                source: 1,
                settings: Settings {
                    place: Place::ScatterGroup { spacing: 0.15, group: 2 },
                    orient: Orient::Flow,
                    seed: 9,
                    ..Settings::default()
                },
            },
            crate::SavedInstancer {
                source: 1,
                settings: Settings { place: Place::Group(1), seed: 9, ..Settings::default() },
            },
        ];
        let mut bytes = encode(&s);
        assert!(bytes.windows(4).any(|w| w == b"INS3"));
        assert!(!bytes.windows(4).any(|w| w == b"INS2"));
        let back = decode(&bytes).unwrap();
        assert_eq!(back.pieces[0].instancers, s.pieces[0].instancers);
        // Without INS3, only the legacy Group mode remains via INST.
        let tag = bytes.windows(4).position(|w| w == b"INS3").unwrap();
        bytes[tag..tag + 4].copy_from_slice(b"ZZZZ");
        let legacy = decode(&bytes).unwrap();
        assert_eq!(legacy.pieces[0].instancers.len(), 1);
        assert!(matches!(legacy.pieces[0].instancers[0].settings.place, Place::Group(1)));
    }

    #[test]
    fn instance_gradient_round_trips_and_falls_back_to_uniform() {
        use oxy_mesh::instances::{GradientAxis, Place, ScaleGradient, Settings};
        let mut s = sample();
        let gradient = ScaleGradient { axis: GradientAxis::Z, size: [0.5, 2.0, 4.0], spacing: [2.0, 0.5, 1.0] };
        let uniform = Settings { place: Place::ScatterGroup { spacing: 0.09, group: 2 }, ..Default::default() };
        s.pieces[0].instancers = vec![
            crate::SavedInstancer { source: 1, settings: uniform },
            crate::SavedInstancer { source: 1, settings: Settings { gradient: Some(gradient), ..uniform } },
        ];
        let mut bytes = encode(&s);
        assert_eq!(decode(&bytes).unwrap().pieces[0].instancers, s.pieces[0].instancers);
        let tag = bytes.windows(4).position(|w| w == b"ISGR").unwrap();
        bytes[tag..tag + 4].copy_from_slice(b"ZZZZ");
        let legacy = decode(&bytes).unwrap();
        assert_eq!(legacy.pieces[0].instancers.len(), 2);
        assert!(legacy.pieces[0].instancers.iter().all(|ins| ins.settings == uniform));
    }

    #[test]
    fn instances_pointing_at_themselves_or_nowhere_are_dropped() {
        use crate::{Instancer, Piece, Scene};
        let mut host = Piece::new("Host", primitives::icosphere(1, 1.0));
        host.instancers.push(Instancer { source: host.id, settings: Default::default() });
        let scene = Scene::new(host);
        // to_data keeps it (index 0 is found); from_data drops a self-source.
        let back = Scene::from_data(decode(&encode(&scene.to_data())).unwrap()).unwrap();
        assert!(back.pieces[0].instancers.is_empty());
    }

    #[test]
    fn an_empty_scene_saves_and_opens() {
        let scene = SceneData {
            pieces: Vec::new(),
            active: 0,
            alphas: Vec::new(),
            references: Vec::new(),
            splat_reference: None,
            cameras: Default::default(),
            oxymorph: None,
            vdm_base: None,
            live_boolean: None,
            viewport: None,
            viewport_appearance: None,
            matcap_color: Default::default(),
        };
        let bytes = encode(&scene);
        let back = decode(&bytes).unwrap();
        assert!(back.pieces.is_empty());
        assert_eq!(back.active, 0);
        // A project that has pieces still reads, including one saved before
        // empty scenes were allowed.
        let with = sample();
        assert_eq!(decode(&encode(&with)).unwrap().pieces.len(), with.pieces.len());
    }

    #[test]
    fn known_polygons_round_trip_in_oxb() {
        // Two quads, each folded too far to be guessed from its shape, in a
        // point order `Mesh::from_data` changes.
        let positions = vec![
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 1.0),
            Vec3::new(1.0, 1.0, 0.0),
            Vec3::new(0.0, 1.0, 1.0),
            Vec3::new(2.0, 0.0, 0.0),
            Vec3::new(2.0, 1.0, 1.0),
        ];
        let triangles = vec![[0, 1, 2], [0, 2, 3], [1, 4, 5], [1, 5, 2]];
        let mesh = oxy_mesh::Mesh::new(positions, triangles);
        assert_eq!(mesh.quad_count(), 0, "not guessed from the shape");
        let mesh = oxy_mesh::Mesh::from_data(mesh.to_data());
        let at = |v: u32| mesh.source_vertices().iter().position(|&s| s == v).unwrap() as u32;
        let key = |a: u32, b: u32| [at(a).min(at(b)), at(a).max(at(b))];
        mesh.set_quad_diagonals([key(0, 2), key(1, 5)].into());
        mesh.set_ngon_edges(Default::default());
        let scene = crate::Scene::new(crate::Piece::new("Folded", mesh));
        let bytes = encode(&scene.to_data());
        assert_eq!(bytes.windows(4).filter(|w| w == b"POLY").count(), 1);
        let back = crate::Scene::from_data(decode(&bytes).unwrap()).unwrap();
        assert_eq!(back.pieces[0].mesh.quad_and_triangle_counts(), (2, 0));
        // Older readers skip it and guess, finding no quads.
        let mut skipped = bytes.clone();
        let at = skipped.windows(4).position(|w| w == b"POLY").unwrap();
        skipped[at..at + 4].copy_from_slice(b"NOPE");
        let old = crate::Scene::from_data(decode(&skipped).unwrap()).unwrap();
        assert_eq!(old.pieces[0].mesh.quad_count(), 0);
        // A piece whose quads are guessed writes no section.
        let guessed =
            crate::Scene::new(crate::Piece::new("Cube", oxy_mesh::Mesh::from_data(sample().pieces[0].mesh.clone())));
        assert_eq!(encode(&guessed.to_data()).windows(4).filter(|w| w == b"POLY").count(), 0);
        // Points out of range are refused, not trusted.
        assert!(decode_polygons(&[1, 0, 0, 0, 9, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 6).is_err());
    }

    #[test]
    fn parent_piece_index_round_trips_in_oxb() {
        let mut scene = sample();
        scene.pieces[1].parent = Some(0); // piece 1 is child of piece 0
        let bytes = encode(&scene);
        assert_eq!(bytes.windows(4).filter(|w| w == b"PARN").count(), 1);
        let back = decode(&bytes).unwrap();
        assert_eq!(back.pieces[0].parent, None);
        assert_eq!(back.pieces[1].parent, Some(0));

        // Unknown section skip keeps older readers happy:
        let mut skipped = bytes.clone();
        let at = skipped.windows(4).position(|w| w == b"PARN").unwrap();
        skipped[at..at + 4].copy_from_slice(b"NOPE");
        let decoded = decode(&skipped).unwrap();
        assert_eq!(decoded.pieces[1].parent, None);
    }

    #[test]
    fn pose_library_is_optional_and_round_trips_with_the_owning_armature() {
        use crate::{Piece, Scene};
        use oxy_mesh::{Mesh, MeshData, armature::Armature, rig::Rig};

        let mut guide = Armature::new(Vec3::ZERO, 0.1, None);
        guide.add_child(0, Vec3::Y, 0.1);
        let mut armature = Piece::new("Armature", Mesh::from_data(MeshData::default()));
        let surface = oxy_mesh::primitives::icosphere(0, 1.0);
        let mut rig = Rig::from_armature(&guide, &surface).unwrap().unweighted().bind(&armature.mesh).unwrap();
        let saved = vec![Vec3::ZERO, Vec3::Z * 45.0];
        assert!(rig.set_angles(saved.clone()));
        rig.save_pose("Reach").unwrap();
        let applied = vec![Vec3::ZERO; 2];
        assert!(rig.set_angles(applied.clone()));
        armature.rig = Some(rig);
        let bytes = encode(&Scene::new(armature).to_data());
        let scene = Scene::from_data(decode(&bytes).unwrap()).unwrap();
        let rig = scene.active().rig.as_ref().unwrap();
        assert_eq!(rig.angles(), applied);
        assert_eq!(rig.saved_poses()[0].name, "Reach");
        assert_eq!(rig.saved_poses()[0].pose.joint_angles.as_slice(), saved.as_slice());
        let offset = bytes.windows(4).position(|w| w == b"RPOS").unwrap();

        let mut skipped = bytes.clone();
        skipped[offset..offset + 4].copy_from_slice(b"NOPE");
        let old = Scene::from_data(decode(&skipped).unwrap()).unwrap();
        let rig = old.active().rig.as_ref().unwrap();
        assert_eq!(rig.angles(), applied);
        assert!(rig.saved_poses().is_empty());

        let mut damaged = bytes;
        damaged[offset + 20] ^= 1; // CRC field of this optional section.
        let open = Scene::from_data(decode(&damaged).unwrap()).unwrap();
        let rig = open.active().rig.as_ref().unwrap();
        assert_eq!(rig.angles(), applied);
        assert!(rig.saved_poses().is_empty());
    }

    #[test]
    fn joint_parent_round_trips_and_a_missing_joint_keeps_the_saved_placement() {
        use crate::{Piece, Scene};
        use oxy_mesh::{Mesh, MeshData, armature::Armature, rig::Rig};

        let mut guide = Armature::new(Vec3::ZERO, 0.1, None);
        guide.add_child(0, Vec3::Y, 0.1);
        let mut owner = Piece::new("Armature", Mesh::from_data(MeshData::default()));
        let skin = oxy_mesh::primitives::icosphere(0, 1.0);
        owner.rig = Some(Rig::from_armature(&guide, &skin).unwrap().unweighted().bind(&owner.mesh).unwrap());
        let owner_id = owner.id;
        let mut scene = Scene::new(Piece::new("Prop", skin));
        let prop_id = scene.active().id;
        scene.pieces.push(owner);
        assert!(scene.set_parent(owner_id, Some(prop_id)));
        assert!(!scene.set_joint_parent(prop_id, owner_id, 1));
        assert_eq!(scene.parent_of(prop_id), None);
        assert!(scene.set_parent(owner_id, None));
        assert!(scene.set_joint_parent(prop_id, owner_id, 1));

        let mut data = scene.to_data();
        let positions = data.pieces[0].mesh.positions.clone();
        let bytes = encode(&data);
        let mut skipped = bytes.clone();
        let at = skipped.windows(4).position(|w| w == b"JPAR").unwrap();
        skipped[at..at + 4].copy_from_slice(b"NOPE");
        let plain = decode(&skipped).unwrap();
        assert_eq!(plain.pieces[0].parent, Some(1));
        assert_eq!(plain.pieces[0].parent_joint, None);
        assert_eq!(plain.pieces[0].mesh.positions, positions);

        let round_trip = Scene::from_data(decode(&bytes).unwrap()).unwrap();
        assert_eq!(
            round_trip.joint_parent_of(round_trip.active().id).map(|(p, j)| (p.id, j)),
            Some((round_trip.pieces[1].id, 1))
        );
        assert_eq!(round_trip.to_data().pieces[0].mesh.positions, positions);

        data.pieces[0].parent_joint = Some(99);
        let invalid = Scene::from_data(decode(&encode(&data)).unwrap()).unwrap();
        assert!(invalid.active().parent.is_none());
        assert!(invalid.active().parent_joint.is_none());
        assert_eq!(invalid.to_data().pieces[0].mesh.positions, positions);
    }

    #[test]
    fn linked_copies_round_trip_in_oxb_and_older_readers_get_plain_pieces() {
        // #327: piece 1 is a mirrored copy of piece 0.
        let mut scene = sample();
        let mirror = glam::Mat4::from_scale(glam::Vec3::new(-1.0, 1.0, 1.0));
        scene.pieces[1].link = Some((0, mirror));
        let bytes = encode(&scene);
        assert_eq!(bytes.windows(4).filter(|w| w == b"LINK").count(), 1);
        let back = decode(&bytes).unwrap();
        assert_eq!(back.pieces[0].link, None);
        assert_eq!(back.pieces[1].link, Some((0, mirror)));
        let opened = crate::Scene::from_data(back).unwrap();
        let link = opened.pieces[1].link.expect("linked");
        assert_eq!((link.source, link.transform), (opened.pieces[0].id, mirror));

        // An older reader skips it: both open as ordinary pieces.
        let mut skipped = bytes.clone();
        let at = skipped.windows(4).position(|w| w == b"LINK").unwrap();
        skipped[at..at + 4].copy_from_slice(b"NOPE");
        assert_eq!(decode(&skipped).unwrap().pieces[1].link, None);

        // A copy of itself, or a broken transform, isn't trusted.
        scene.pieces[1].link = Some((1, mirror));
        let opened = crate::Scene::from_data(decode(&encode(&scene)).unwrap()).unwrap();
        assert!(opened.pieces[1].link.is_none());
        scene.pieces[1].link = Some((0, glam::Mat4::ZERO));
        assert_eq!(decode(&encode(&scene)).unwrap().pieces[1].link, None);
    }

    #[test]
    fn a_saved_own_level_round_trips_and_older_readers_skip_it() {
        let mut scene = sample();
        scene.pieces[1].own_level = Some(3);
        let bytes = encode(&scene);
        assert_eq!(bytes.windows(4).filter(|w| w == b"LITE").count(), 1);
        let back = decode(&bytes).unwrap();
        assert_eq!((back.pieces[0].own_level, back.pieces[1].own_level), (None, Some(3)));
        assert_eq!(crate::Scene::from_data(back).unwrap().pieces[1].own_level, Some(3));
        let mut skipped = bytes.clone();
        let at = skipped.windows(4).position(|w| w == b"LITE").unwrap();
        skipped[at..at + 4].copy_from_slice(b"NOPE");
        assert_eq!(decode(&skipped).unwrap().pieces[1].own_level, None);
    }

    #[test]
    fn quad_subdivision_is_optional_and_skippable() {
        let arm = oxy_mesh::armature::Armature::new(Vec3::ZERO, 0.5, None);
        let mut recipe = crate::ArmatureRecipe::spheres(arm, 120, 0.3);
        recipe.quad_subdivision = Some(2);
        let mut scene = crate::Scene::from_data(sample()).unwrap();
        scene.pieces.push(crate::Piece::spheres_piece("OxySpheres", recipe.clone()));
        let mut bytes = encode(&scene.to_data());
        assert_eq!(decode(&bytes).unwrap().pieces[2].spheres.as_deref(), Some(&recipe));
        let at = bytes.windows(4).position(|w| w == b"ARQD").unwrap();
        bytes[at..at + 4].copy_from_slice(b"NOPE");
        recipe.quad_subdivision = None;
        assert_eq!(decode(&bytes).unwrap().pieces[2].spheres.as_deref(), Some(&recipe));
    }

    #[test]
    fn an_oxyspheres_piece_round_trips_and_older_readers_skip_it() {
        use oxy_mesh::armature::Armature;
        let mut arm = Armature::new(Vec3::ZERO, 0.5, Some(0.0));
        let a = arm.add_child(0, Vec3::new(1.0, 0.0, 0.0), 0.3);
        arm.add_child(a, Vec3::new(1.5, 0.5, 0.0), 0.2);
        let recipe = crate::ArmatureRecipe::spheres(arm, 120, 0.3);
        let mut scene = crate::Scene::from_data(sample()).unwrap();
        scene.pieces.push(crate::Piece::spheres_piece("OxySpheres", recipe.clone()));
        let bytes = encode(&scene.to_data());
        assert_eq!(bytes.windows(4).filter(|w| w == b"ARMS").count(), 1);
        let back = decode(&bytes).unwrap();
        assert_eq!(back.pieces[2].spheres.as_deref(), Some(&recipe));
        assert!(back.pieces[..2].iter().all(|p| p.spheres.is_none()));
        let opened = crate::Scene::from_data(back).unwrap();
        assert_eq!(opened.pieces.len(), 3);
        assert!(opened.pieces[2].is_spheres());
        let mut skipped = bytes.clone();
        let at = skipped.windows(4).position(|w| w == b"ARMS").unwrap();
        skipped[at..at + 4].copy_from_slice(b"NOPE");
        assert!(decode(&skipped).unwrap().pieces[2].spheres.is_none());
        // A broken tree is ignored, not trusted.
        let mut bad = recipe;
        bad.armature.spheres[1].parent = Some(2);
        bad.armature.spheres[2].parent = Some(1);
        scene.pieces[2].spheres = Some(Box::new(bad));
        assert!(decode(&encode(&scene.to_data())).unwrap().pieces[2].spheres.is_none());
    }

    #[test]
    fn an_oxyspheres_mesh_reference_is_optional_and_must_point_to_a_mesh() {
        let mut scene = crate::Scene::from_data(sample()).unwrap();
        let arm = oxy_mesh::armature::Armature::new(Vec3::ZERO, 0.5, None);
        let mut recipe = crate::ArmatureRecipe::spheres(arm, 100, 0.2);
        recipe.generated_mesh = Some(scene.pieces[1].id);
        scene.pieces.push(crate::Piece::spheres_piece("OxySpheres", recipe));
        let mut data = scene.to_data();
        let bytes = encode(&data);
        let opened = crate::Scene::from_data(decode(&bytes).unwrap()).unwrap();
        assert_eq!(opened.pieces[2].spheres.as_ref().unwrap().generated_mesh, Some(opened.pieces[1].id));

        let mut old = bytes;
        let tag = old.windows(4).position(|w| w == b"ARML").unwrap();
        old[tag..tag + 4].copy_from_slice(b"NOPE");
        let opened = crate::Scene::from_data(decode(&old).unwrap()).unwrap();
        assert_eq!(opened.pieces[2].spheres.as_ref().unwrap().generated_mesh, None);

        for invalid_index in [2, u64::MAX] {
            data.pieces[2].spheres.as_mut().unwrap().generated_mesh = Some(invalid_index);
            let opened = crate::Scene::from_data(decode(&encode(&data)).unwrap()).unwrap();
            assert_eq!(opened.pieces[2].spheres.as_ref().unwrap().generated_mesh, None);
        }
    }

    #[test]
    fn a_beta_23_3_mesh_with_its_spheres_gets_them_back_as_a_piece() {
        // Version 1: the spheres were kept on the mesh made from them.
        use oxy_mesh::armature::Armature;
        let arm = Armature::new(Vec3::ZERO, 0.5, None);
        let mut data = sample();
        let mesh = crate::Scene::from_data(data.clone()).unwrap().pieces[1].mesh.clone();
        let recipe = crate::ArmatureRecipe::new(arm, 100, 0.2, &mesh);
        // The section as 4.0.0-beta.23.3 wrote it reads as version 1.
        let (version, read) = decode_armature(&encode_armature(&recipe, 1)).unwrap().unwrap();
        assert_eq!((version, &read), (1, &recipe));
        data.pieces[1].skin_of = Some(Box::new(read));
        let back = data;
        let opened = crate::Scene::from_data(back).unwrap();
        assert_eq!(opened.pieces.len(), 3, "the spheres come back as a piece");
        let s = &opened.pieces[2];
        assert!(s.is_spheres() && !s.visible);
        assert_eq!(s.spheres.as_ref().unwrap().generated_mesh, Some(opened.pieces[1].id));
        assert!(!opened.pieces[1].is_spheres(), "the mesh stays a mesh");
    }

    #[test]
    fn placed_part_round_trips_in_oxb() {
        let mut scene = sample();
        let part = crate::SavedPlacedPart {
            id: 42,
            name: "DragonHorn".into(),
            group: 1,
            stroke_ids: vec![101, 102],
            anchor: Vec3::new(1.0, 2.0, 3.0),
            normal: Vec3::Y,
            tangent: Vec3::X,
            scale: 1.5,
            detail_size: 0.25,
            content: [7u8; 32],
            flags: 3,
            mirror_axis: 1,
            partner: 43,
            legacy_ids: false,
        };
        let strokes = crate::SavedStrokes {
            vertices: scene.pieces[0].mesh.positions.len() as u32,
            parts: vec![part.clone()],
            ..Default::default()
        };
        scene.pieces[0].strokes = Some(strokes);

        let bytes = encode(&scene);
        assert_eq!(bytes.windows(4).filter(|w| w == b"PART").count(), 1);
        let back = decode(&bytes).unwrap();
        let loaded = &back.pieces[0].strokes.as_ref().unwrap().parts;
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0], part);
        // A version 1 PART (beta.21) still reads, marked as having session ids.
        let mut raw = encode_placed_parts(std::slice::from_ref(&part));
        assert_eq!(raw[0], 2);
        raw[0] = 1;
        let old = decode_placed_parts(&raw).unwrap();
        assert!(old.len() == 1 && old[0].legacy_ids && old[0].stroke_ids == part.stroke_ids);
        // A newer version is skipped, not misread.
        raw[0] = 9;
        assert!(decode_placed_parts(&raw).unwrap().is_empty());

        // An older reader (where PART is renamed/unknown) skips PART gracefully
        let mut skipped = bytes.clone();
        let at = skipped.windows(4).position(|w| w == b"PART").unwrap();
        skipped[at..at + 4].copy_from_slice(b"NOPE");
        let decoded = decode(&skipped).unwrap();
        assert!(decoded.pieces[0].strokes.as_ref().is_none_or(|st| st.parts.is_empty()));
    }
}
