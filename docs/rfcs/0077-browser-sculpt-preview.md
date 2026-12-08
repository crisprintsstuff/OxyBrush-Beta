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

The Browser preview build workflow packages static files as a CI artifact.
Publishing a Beta release also checks that the tag matches the workspace
version, builds its WebAssembly package, and attaches
`OxyBrush-<version>-web-wasm.zip` to the release. Serve the unpacked
package from a static HTTP host to run that release in a browser.

GitHub Pages can also deploy the same package at the site root when a Beta
release is published. Enable **GitHub Actions** as the source under **Settings
> Pages**. If the `github-pages` environment uses selected branches and tags,
allow the default branch and Beta release tags (for example, `v*`). The
workflow also has a **Publish this main branch build to GitHub Pages** option
for testing or updating the site between releases. The deployment keeps the
versioned preview routes from `gh-pages`.

## Preview 2

Drop an `.oxb` or `.obj` onto the viewport or use **Open .oxb or .obj**.
OBJ import keeps named objects as pieces and reads geometry, vertex colors
and UVs. **Export OBJ** writes visible geometry. **Download .oxb** keeps the
project and its mask values.

Select **Mask** and paint on an editable piece. Darker areas show stronger
protection. Alt-drag removes mask, and **Clear mask** clears the active
piece. Both mask painting and clearing participate in Undo and Redo.

Each browser keeps one local recovery draft for the site in IndexedDB.
After a completed edit or OBJ import, the preview saves a snapshot when
input pauses. On reload use **Recover**. Use **Discard** to remove the
stored copy. Browser recovery stores project geometry and settings from
the `.oxb`; it begins a new Undo session.

**Shading > Hard edge angle** uses the same 40° default and split-normal
calculation as desktop. The view updates when you release the slider, and
180° turns splitting off. The browser remembers the setting locally.

[Web Preview 2](https://crisprintsstuff.github.io/OxyBrush-Beta/web-preview-2/)
