"""Build the Character workspace from pinned OxyCharacter code and CC0 data."""

import argparse
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
from tempfile import TemporaryDirectory
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo


ROOT = Path(__file__).resolve().parent
REVISION = "a8bc2d54ff0ac92e78ff71431b1023eda42bf482"
CORE_REVISION = "5e0a08b734de77ea99274f7c3fc15169a133c7de"
ASSET_URL = f"https://github.com/makehumancommunity/makehuman/tree/{REVISION}/makehuman/data"


def read_asset(path, digest):
    data = path.read_bytes()
    if hashlib.sha256(data).hexdigest() != digest:
        raise ValueError(f"{path} does not match the pinned CC0 asset at {ASSET_URL}")
    return data


def prepare_inputs(assets, license_path, destination):
    for row in (ROOT / "asset-sha256.txt").read_text().splitlines():
        digest, relative = row.split()
        path = license_path if relative == "LICENSE.ASSETS.md" else assets / relative
        target = destination / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(read_asset(path, digest))


def mesh_abi(module, output):
    """Keep the numeric imports. The JavaScript reference table is unused."""
    text = subprocess.run(
        ["wasm-tools", "print", "--name-unnamed", module],
        check=True,
        capture_output=True,
        text=True,
    ).stdout

    lines = []
    for line in text.splitlines():
        if line.startswith('  (export "') and not line.startswith(('  (export "run"', '  (export "memory"')):
            continue
        if '"__wbindgen_init_externref_table"' in line and line.startswith("  (import "):
            continue
        if line.startswith("  (import ") and not line.startswith('  (import "oxybrush" '):
            raise ValueError(f"unexpected import in the numeric mesh ABI: {line}")
        lines.append(line)
    # Named references make parsing fail if any retained code needs the removed import.
    subprocess.run(["wasm-tools", "parse", "-", "-o", output], input="\n".join(lines), text=True, check=True)
    subprocess.run(["wasm-tools", "validate", output], check=True)


def build(assets, license_path, output):
    with TemporaryDirectory(prefix="oxycharacter-addon-") as temporary:
        build_dir = Path(temporary)
        data = build_dir / "data"
        prepared = build_dir / "prepared"
        prepared.mkdir()
        prepare_inputs(assets, license_path, data)
        cargo = ["cargo", "--manifest-path", str(ROOT / "engine/Cargo.toml"), "--locked", "--release"]
        target = build_dir / "target"
        env = {**os.environ, "CARGO_TARGET_DIR": str(target), "OXY_CHARACTER_ASSET_DIR": str(prepared)}
        subprocess.run([cargo[0], "run", *cargo[1:], "--bin", "prepare", "--", data, prepared], env=env, check=True)
        subprocess.run(
            [cargo[0], "build", *cargo[1:], "--lib", "--target", "wasm32-unknown-unknown"], env=env, check=True
        )
        guest = target / "wasm32-unknown-unknown/release/oxy_character_workspace.wasm"
        subprocess.run(
            [
                "wasm-bindgen", "--target", "web", "--out-dir", build_dir, "--out-name", "character",
                "--no-typescript", "--remove-name-section", "--remove-producers-section", guest,
            ],
            check=True,
        )
        module = build_dir / "plugin.wasm"
        mesh_abi(build_dir / "character_bg.wasm", module)

        notice = (
            "Body, starter targets and default rig derived from MakeHuman's CC0 data.\n"
            "Original base-body credits: Data Collection AB, Joel Palmius, Jonas Hauquier.\n"
            f"Source: {ASSET_URL}\n"
            f"Morph evaluation, pose and wardrobe generation: OxyCharacter {CORE_REVISION}\n"
            "Dependency versions are recorded in engine/Cargo.lock.\n"
        )
        with ZipFile(output, "w") as addon:
            for name, contents in [
                ("plugin.json", (prepared / "plugin.json").read_bytes()),
                ("plugin.wasm", module.read_bytes()),
                ("ASSET-NOTICE.txt", notice),
                ("LICENSE.ASSETS.md", (data / "LICENSE.ASSETS.md").read_bytes()),
                ("LICENSE-OXYCHARACTER-MIT", (ROOT / "engine/LICENSE-OXYCHARACTER-MIT").read_bytes()),
                *((name, (ROOT.parents[2] / name).read_bytes()) for name in ("LICENSE-APACHE", "LICENSE-MIT")),
            ]:
                addon.writestr(ZipInfo(name), contents, compress_type=ZIP_DEFLATED)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--assets", type=Path, required=True, help="Pinned MakeHuman data directory")
    parser.add_argument("--asset-license", type=Path, required=True, help="Pinned MakeHuman LICENSE.ASSETS.md")
    parser.add_argument("output", type=Path, help="Path to the generated .oxyaddon")
    args = parser.parse_args()
    build(args.assets, args.asset_license, args.output)
