# OxyCharacter workspace add-on

Shape, pose, and dress a character in OxyBrush Beta. **Create character** adds
the body and outfit as sculptable meshes in the open project.

1. Download [OxyCharacter.oxyaddon](OxyCharacter.oxyaddon?raw=true) and install it
   from **Plugins > Install add-on…**. Installing again replaces the previous
   copy. Check the installed version in **Settings > Plugins**. Choose the
   Character tab, or use **Plugins > OxyCharacter > Open workspace**.
2. In **Body**, set the standing height and the body and face morph sliders.
   In **Pose**, pick Rest, T-pose, Relaxed, Wave, or Stride. Choose a bone
   and set its local X, Y, and Z offsets to adjust that pose.
3. In **Wardrobe**, pick a T-shirt, trousers, skirt, or hair, or combine items.
   **Outfit tightness** adjusts their fit. The wardrobe fits the morphed body
   and follows the pose.
4. Click **Create character** from any page. The body becomes active.
   Press **F** to frame it and switch to **Sculpt** to work on it. Undo removes
   the whole character created by that click. Removing the add-on leaves the
   generated meshes in the project.

**Reset page** restores just the controls on the open page. On older Beta
builds the same add-on shows its controls in one panel.

Morphs use an adult starter catalog. Create bakes the pose and fit into regular
OxyBrush meshes. Hair comes in as sculptable cards, and close-fitting clothing
can intersect the body in some poses. Reopening a character for live rig and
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
