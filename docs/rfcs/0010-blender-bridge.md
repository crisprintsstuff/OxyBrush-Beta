# RFC 0010: Blender bridge

- **Status:** OBJ bridge and Blender add-on implemented; tab-aware since RFC 0027. The release workflow packages the extension ZIP. The bridge converts Blender’s Z-up coordinates and hands new sends to the running OxyBrush window. The interactive OBJ round trip was verified on Linux. Extension-directory publication and optional glTF exchange are pending.
- **Requested by:** testers, who want to send a model from Blender to OxyBrush,
  sculpt it, and get it back without exporting and importing by hand.

## Problem

Today a Blender user exports an OBJ, imports it into OxyBrush, sculpts,
exports again, re-imports in Blender, and then fixes up the object: its
name, location, modifiers, materials, UVs and shape keys are not on the
re-imported copy. Every round trip costs a minute and loses work.

## Goals

- **One click each way:** "Send to OxyBrush" in Blender; **Send back** in
  OxyBrush (the button that already exists for OxyCharacter documents).
- **Keep the Blender object:** when the vertex count is unchanged (posing,
  sculpting detail without dynamic detail or remesh), Blender updates the
  vertex positions of the same mesh, so UVs, materials, modifiers, vertex
  groups and shape keys survive. When the topology changed, the mesh data
  is replaced on the same object, with a message saying what was lost.
- **Several objects at once,** each a piece named after its object.
- **No new network access** in OxyBrush and no change to its rules.

## Decision

### Transport: files and the existing document link

OxyBrush already round-trips with OxyCharacter: a document opened next to a
`<file>.oxylink.json` sidecar shows **Linked to OxyCharacter**, and **Send
back** saves it where the other app is watching. The bridge generalizes
that link instead of adding a new channel:

1. **Send to OxyBrush (Blender):** the add-on exports the selected mesh
   objects, with modifiers off and in object space, to a folder of its own
   (`<temp>/oxybrush-bridge/<session>/`): one OBJ per object, written to a
   temporary name and renamed. It writes a manifest
   `bridge.oxylink.json` naming the app (`"app": "Blender"`), each object's
   name, OBJ path and world transform, and where OxyBrush should write
   results. It launches `oxybrush --link <manifest>`. The launcher
   hands off to the receiver in the same OxyBrush profile, or starts a
   window if no receiver is running.
2. **OxyBrush** opens one piece per object and keeps the OBJ vertex order.
   It applies each object's Blender world transform, then rotates
   `(x, y, z)` to `(x, z, -y)` for OxyBrush. The badge reads
   **Linked to Blender**. A send uses an untouched active tab immediately.
   An occupied tab offers **Open in this tab** or **Open in new tab**,
   with a save option for unsaved changes. A manifest already open in
   another tab focuses that tab.
3. **Send back (OxyBrush):** coordinates rotate back to Blender's
   world axes. Linked objects also apply the inverse of their original
   object-to-world matrix, so Blender receives object-space positions in
   the original vertex order when topology is unchanged. New pieces are
   returned in Blender world space. OBJ and `returned.json` files are
   written atomically.
4. **Blender** watches the result folder with a timer (a second or so) and
   applies what arrived: same vertex count → update positions in place;
   otherwise replace the mesh data and report it. Each update is one
   Blender undo step.

OxyBrush never reads anything from Blender but the manifest and the OBJs it
names, never writes outside the result paths the manifest gives (which must
be inside the manifest's folder), and never deletes Blender's files.

The per-profile bridge inbox stores manifest paths in atomically written
request files. The first regular window to acquire the OS file lock handles
requests. Automated demo and screenshot runs leave the inbox alone. The
handoff uses the local filesystem and keeps the manifest format unchanged.

**Preferences > General > Listen for Blender sends** defaults to on. Turning
it off releases the receiver lock, removes the inbox timer and saves the
preference immediately. Turning it back on tries to acquire the lock once.
Only one window per profile can receive sends at a time. A disabled
listener still allows manual opens, Send Back, and explicit `--link`
launches in a new window. Empty inbox checks never require a GPU frame.

### Why not MCP

The local MCP server ([RFC 0003](0003-mcp.md)) could carry the same data,
but it is off by default, needs a per-session token pasted into the add-on,
and would put whole meshes through JSON. Files need nothing switched on,
work when OxyBrush isn't running yet, and reuse a mechanism that is already
tested. MCP stays the route for automation and agents.

### Licence, where the add-on lives, how it ships

Blender add-ons import Blender's Python API, and Blender treats add-ons as
covered by its GPL; extensions on
[extensions.blender.org](https://extensions.blender.org/add-ons/) are open
source under GPL-compatible terms. So:

- The add-on lives **in this repository**, in `integrations/blender/`, with
  its **own licence file: GPL-3.0-or-later**. It is the only GPL-licensed
  directory; nothing else in OxyBrush imports or links it, and OxyBrush
  itself stays MIT OR Apache-2.0. It is written from scratch from Blender's
  public API documentation; no other bridge add-on's source is read (see
  [CLEAN_ROOM.md](../CLEAN_ROOM.md)). The rule against copying GPL code is
  about code from other projects and is unchanged.
- It is **published on extensions.blender.org** as an extension (with the
  `blender_manifest.toml` the platform requires), so Blender users install
  and update it from inside Blender. A zip is also attached to OxyBrush
  releases.
- The manifest format is the contract between the two, documented here, so
  other apps can use it too.

## Work in OxyBrush

- Generalize `Link` from OxyCharacter to any app named in the sidecar
  (badge text, Send back target), keeping OxyCharacter's files working
  unchanged.
- `--link <manifest>`: open the OBJs as pieces, with transforms and names.
- Send back for linked OBJ pieces: per-piece export in object space, in
  the original vertex order, atomic writes, `returned.json`.
- A fresh send opens a new link. Reloading edited source OBJs in an
  existing link remains a follow-up.
- Tests: a manifest round trip in `oxy-io`/`oxy-app` (names, transforms,
  vertex order kept, new pieces listed, writes refused outside the folder).

## Decisions

- **OBJ first.** It keeps vertex order and is simple; glTF (vertex colors,
  UVs) may follow.
- **Send back and close** is offered next to Send back: it sends, then
  closes the linked document (asking about anything unsaved that isn't part
  of the link).
- **Released on extensions.blender.org**, from `integrations/blender/` in
  this repository (licence above).
