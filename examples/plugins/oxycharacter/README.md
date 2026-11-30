# OxyCharacter workspace add-on

Shape, pose, and dress a character in OxyBrush Beta.

1. Download [OxyCharacter 0.5.1](OxyCharacter.oxyaddon?raw=true) for a Beta build with plugin API 7.
   Install it from **Plugins > Install add-on…**. Installing again replaces
   the previous copy. Check **Settings > Plugins**, then open **Character**.
2. Click **Start character**. The viewport frames a draft using the current
   controls, starting with the default adult body on first use.
3. In **Body**, adjust the height and morph sliders. In **Pose**, choose a
   preset or rotate a bone. In **Wardrobe**, choose clothing and hair or
   adjust their tightness. The same draft updates as you edit.
4. Click **Apply** to add the body and outfit as sculptable pieces in one
   Undo step. **Cancel** discards the draft. Press **F** to frame the draft
   or the applied character.
   If you switch workspaces or projects with a draft open, choose
   **Apply** to add it to the current project, **Discard** to leave without
   it, or **Stay** to keep editing.
5. After sculpting or reopening a project, select the body in **Pieces**.
   In **Character → Applied rig**, select a bone, adjust its local
   offsets, and click **Apply pose**. Undo restores both the previous pose
   and the exact sculpted positions of the body and attached outfit.
   **Reset offsets** returns the controls to the pose chosen at creation.

The shirt, trousers, skirt, and hair follow their body, including after
saving and reopening. Select the body to pose the outfit in one step. You
can **Unparent** an outfit piece in **Pieces** to detach it.

Re-posing uses the original topology of the body and each attached piece.
Bake editable strokes from **Layers** before changing the pose. If you
remesh or subdivide an outfit piece, undo the edit or detach it to continue
posing the body. Draft morph and wardrobe controls remain available when
creating a character. Post-Apply morph editing and rigged glTF export are
future work. [Character workspace RFC](../../../docs/rfcs/0063-addon-workspaces.md)

OxyCharacter 0.5.1 declares its rig tools and draft-only pose controls in
`plugin.json`. Its body, wardrobe, and WebAssembly engine come from 0.5.0.

- For Beta builds with plugin API 6, use the
  [OxyCharacter 0.4.0 package](https://raw.githubusercontent.com/crisprintsstuff/OxyBrush-Beta/a212bf9db5e0f45b70a0c1d24e37d891b440abb5/examples/plugins/oxycharacter/OxyCharacter.oxyaddon)
  for persistent body rigs. Existing body rigs still work. Start a new
  character in 0.5.0 to attach its fitted outfit.
- For Beta.4 and earlier workspace builds, use the
  [OxyCharacter 0.3.2 package](https://raw.githubusercontent.com/crisprintsstuff/OxyBrush-Beta/v5.0.0-beta.4/examples/plugins/oxycharacter/OxyCharacter.oxyaddon)
  for sculptable meshes applied from the preview.

## Build the package

The engine uses [pinned OxyCharacter Rust crates](engine/Cargo.toml) and
[MakeHuman CC0 asset data](asset-sha256.txt). Supply the MakeHuman data directory
and asset license from revision `a8bc2d54ff0ac92e78ff71431b1023eda42bf482`.
The [pinned OxyCharacter asset tool](https://github.com/crisprintsstuff/OxyCharacter/blob/5e0a08b734de77ea99274f7c3fc15169a133c7de/tools/fetch-assets.sh)
can fetch that data with `MAKEHUMAN_REV` set to this revision. The builder checks
each required asset hash and packs only the starter subset.

Building needs the pinned Rust toolchain with the `wasm32-unknown-unknown`
target, Python 3, `wasm-bindgen` 0.2.130, and `wasm-tools` 1.263.0 on PATH.

```sh
rustup target add wasm32-unknown-unknown
python3 build.py --assets /path/to/makehuman/data \
  --asset-license /path/to/MakeHuman-LICENSE.ASSETS.md OxyCharacter.oxyaddon
```

The resulting add-on uses OxyBrush's existing mesh plug-in API and includes
the asset license and credits.
