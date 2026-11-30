# OxyCharacter starter workspace

Start a body in OxyBrush Beta and continue character authoring in OxyCharacter.

1. Download [OxyCharacter 0.5.1](OxyCharacter.oxyaddon?raw=true) and install it
   from **Plugins > Install add-on…**. Open the **Character** workspace.
2. Click **Start character**. Adjust the body shape and proportions while
   the viewport shows the draft.
3. **Apply** adds the body as one sculptable piece in OxyBrush. To continue
   the draft in the standalone editor, click **Continue in OxyCharacter…**
   and choose where to save the `.oxyc` project.

The saved character uses the draft’s body sliders in OxyCharacter’s native
scale and rest pose. OxyBrush checks the default Windows or macOS install
location and searches PATH. For a portable app or a custom install, set
`OXYCHARACTER_BIN` to the standalone executable. You can also open the saved
file from OxyCharacter’s File menu. The existing **Send to OxyBrush**
and **Send back to OxyCharacter** flow carries sculpts from sessions started
in OxyCharacter.

[Character workspace RFC](../../../docs/rfcs/0063-addon-workspaces.md)

Earlier Beta builds can use the archived [0.4.0 add-on for plugin API 6](https://raw.githubusercontent.com/crisprintsstuff/OxyBrush-Beta/a212bf9db5e0f45b70a0c1d24e37d891b440abb5/examples/plugins/oxycharacter/OxyCharacter.oxyaddon) or [0.3.2 add-on for Beta.4 and earlier workspace builds](https://raw.githubusercontent.com/crisprintsstuff/OxyBrush-Beta/v5.0.0-beta.4/examples/plugins/oxycharacter/OxyCharacter.oxyaddon).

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

To regenerate the native starter template, run the `prepare` binary against
the pinned starter assets and copy its `Starter.oxyc` output into this
directory. The writer lives in the pinned standalone OxyCharacter source.
