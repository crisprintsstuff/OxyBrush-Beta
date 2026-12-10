"""Build the offline Voxelize Piece add-on from its locked Rust source."""

import argparse
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo


ROOT = Path(__file__).resolve().parent
REPO = ROOT.parents[2]


def build(output):
    with TemporaryDirectory(prefix="oxy-voxelize-") as temporary:
        build_dir = Path(temporary)
        target = build_dir / "target"
        subprocess.run(
            [
                "cargo", "build", "--locked", "--release", "--target", "wasm32-unknown-unknown",
                "--manifest-path", ROOT / "engine/Cargo.toml",
            ],
            env={**os.environ, "CARGO_TARGET_DIR": str(target)},
            check=True,
        )
        guest = target / "wasm32-unknown-unknown/release/oxy_voxelize_piece.wasm"
        subprocess.run(
            ["wasm-bindgen", "--target", "web", "--out-dir", build_dir, "--out-name", "voxelize",
             "--no-typescript", "--remove-name-section", "--remove-producers-section", guest],
            check=True,
        )
        # Keep only the numeric OxyBrush ABI, as in the Character add-on.
        text = subprocess.run(
            ["wasm-tools", "print", "--name-unnamed", build_dir / "voxelize_bg.wasm"],
            check=True, capture_output=True, text=True,
        ).stdout
        lines = []
        for line in text.splitlines():
            if line.startswith('  (export "') and not line.startswith(('  (export "run"', '  (export "memory"')):
                continue
            if line.startswith("  (import "):
                if '"__wbindgen_init_externref_table"' in line:
                    continue
                if not line.startswith('  (import "oxybrush" '):
                    raise ValueError(f"Unexpected import in the numeric mesh ABI: {line}")
            lines.append(line)
        module = build_dir / "plugin.wasm"
        subprocess.run(["wasm-tools", "parse", "-", "-o", module], input="\n".join(lines), text=True, check=True)
        subprocess.run(["wasm-tools", "validate", module], check=True)
        files = [ROOT / "plugin.json", module, REPO / "LICENSE-APACHE", REPO / "LICENSE-MIT"]
        with ZipFile(output, "w") as addon:
            for file in files:
                addon.writestr(ZipInfo(file.name), file.read_bytes(), compress_type=ZIP_DEFLATED)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    build(parser.parse_args().output)
