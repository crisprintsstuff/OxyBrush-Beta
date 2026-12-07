# RFC 0077 · Browser sculpting preview

A tester should be able to try OxyBrush by opening a link, then take an edited
project back to desktop Beta. The preview is served as static files. The browser runs the sculpt engine
and handles file selection and download locally.

## First preview

Use the existing Rust mesh, stroke, history, and project format crates from
`oxy-web`. The preview uses a WebGL 2 canvas and shares the brush kernels
with desktop Beta. It opens with a sphere, Draw, Clay, Inflate, and Smooth.
Testers can orbit, pan, zoom, use X mirroring, and undo or redo a stroke.

Open and download `.oxb` files through browser controls. The preview edits
ordinary mesh pieces. Pieces with subdivision stacks, editable sculpt layers,
rigs, links, or other dependent geometry are view-only. Edits to a supported
piece write positions back in the file's original vertex order. Downloading a
project before any edit returns the original file bytes. Each project has a
32 MiB input limit, a 96 MiB decompressed section budget, and a geometry limit
of 250,000 triangles and 300,000 vertices.

The first build processes sculpting on the browser's UI thread. Larger mesh
budgets, background jobs, autosave, and richer desktop workflows will need
separate browser support and measurement.

## Build and test

Use the repository toolchain and matching Wasm bindings.

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130 --locked
scripts/build_web_preview.sh /tmp/oxybrush-web-preview
python3 -m http.server 3000 --bind 127.0.0.1 --directory /tmp/oxybrush-web-preview
```

Open the preview using the served address. Draw a stroke, undo and redo it,
download the project, and open it in desktop Beta. Open a desktop project in
the preview and confirm names, visibility, and geometry with simple pieces.
Try an invalid or oversized file with a project open and verify the open
project survives.

The Browser preview build workflow packages static files as an artifact.
Each tester version can live at its own Pages path and can be published
independently of desktop tags and installers.

The [first public preview](https://oxybrush-web-preview.boldechidna3.chatgpt.site/) runs on Codex Sites.
The Beta repository also has a `gh-pages` branch with the static package.
A repository administrator can enable it in **Settings > Pages** by choosing
**Deploy from a branch**, then `gh-pages` and `/ (root)`.
