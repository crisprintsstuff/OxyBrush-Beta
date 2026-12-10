# Voxelize Piece

[Download Voxelize-Piece.oxyaddon](Voxelize-Piece.oxyaddon) and install it
from **Plugins > Install add-on…** in OxyBrush Beta with plugin API 9.
The [0.1 package](https://raw.githubusercontent.com/crisprintsstuff/OxyBrush-Beta/f7b734d6dca5a5910cce6d1ad80cbcd90af6baea/examples/plugins/voxelize/Voxelize-Piece.oxyaddon) works with API 7 or 8.

1. Select the piece to convert and open **Plugins > Voxelize Piece**.
2. Choose **Preview voxel copy**. Set **Cells along longest side** to 32, 64,
   or 128. Higher values produce smaller blocks.
3. Enable **Fill enclosed spaces** for a solid result. This can also fill
   sealed cavities. With it off, the add-on keeps the surface voxels.
4. **Apply** creates a new piece. **Cancel** discards the preview. Undo
   removes the new piece.

The copy uses the source's visible faces and the scene axes. Apply generates new topology. The original retains its UVs, colors, masks,
and subdivision levels. The add-on works
offline.

Version 0.2 reads only the selected piece, including in a large scene. It accepts up to 160,000
vertices and 160,000 triangles on the source. The command stops if the
estimated work or output grows too large. Reduce the resolution or work
from a lower subdivision level if you reach a limit.

## Build and test

Use the repository's Rust toolchain with the `wasm32-unknown-unknown`
target, plus `wasm-bindgen-cli` 0.2.130 and `wasm-tools`.

```sh
cargo test --locked --manifest-path examples/plugins/voxelize/engine/Cargo.toml
python3 examples/plugins/voxelize/build.py examples/plugins/voxelize/Voxelize-Piece.oxyaddon
cargo test --locked -p oxy-app voxelize_addon
```

[Design and sources](../../../docs/rfcs/0081-voxelize-piece-addon.md)
