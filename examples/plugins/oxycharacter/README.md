# OxyCharacter workspace add-on

Shape, pose, and dress a character in OxyBrush Beta.

1. Download [OxyCharacter.oxyaddon](OxyCharacter.oxyaddon?raw=true) and install
   it from **Plugins > Install add-on…**. Installing again replaces the
   previous copy. Check the version in **Settings > Plugins** and open the
   **Character** workspace.
2. Click **Start character**. The viewport frames a draft using the current
   controls. On first use it starts with the default adult body.
3. In **Body**, adjust the height and body and face sliders. In **Pose**,
   pick a pose or rotate one bone. In **Wardrobe**, choose clothing and hair
   or adjust their tightness. Watch the same draft update as you edit.
4. Click **Apply** to add the body and outfit as sculptable pieces in one
   Undo step. The pose and bone rotations reset for the next draft. **Cancel** dismisses the draft. Press **F** to frame the draft
   or the applied character.

**Reset page** restores just the controls on the open page. The live draft
requires a Beta build with additive previews. Older Beta builds expose
**Create character** for direct creation.

Morphs use an adult starter catalog. Apply bakes the pose and fit into regular
OxyBrush meshes. To get the smoother T-pose and Wave in 0.3.2, install the updated
add-on and start a new draft. Hair comes in as sculptable cards, and close-fitting
clothing can intersect the body in some poses. Reopening a character for live rig and
morph editing, the full morph catalog, imported garments, and rigged glTF
export are still pending. [Character workspace RFC](../../../docs/rfcs/0063-addon-workspaces.md)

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
