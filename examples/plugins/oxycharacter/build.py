"""Package the OxyCharacter workspace from its pinned CC0 base body."""

import argparse
import hashlib
from pathlib import Path
import re
import struct
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo


ROOT = Path(__file__).resolve().parent
REVISION = "a8bc2d54ff0ac92e78ff71431b1023eda42bf482"
ASSET_URL = f"https://github.com/makehumancommunity/makehuman/tree/{REVISION}/makehuman/data/3dobjs"
ASSET_SHA256 = {
    "base.obj": "8e761e6624b8f54536409135d1636da63b32486a90d4897f84e121d144f6fb4c",
    "LICENSE.ASSETS.md": "f6089cba01cb570a24712b41ab8a586ccd3cc5ef53dc266ca50b95c288956d2c",
}
BODY_NAME = b"OxyCharacter Body"


def read_asset(directory, name):
    data = (directory / name).read_bytes()
    if hashlib.sha256(data).hexdigest() != ASSET_SHA256[name]:
        raise ValueError(f"{name} does not match the pinned CC0 asset at {ASSET_URL}")
    return data


def body_mesh(obj):
    """Keep the body group and compact its vertices in original OBJ order."""
    vertices, faces = [], []
    body = False
    for line in obj.splitlines():
        key, _, args = line.partition(" ")
        if key == "v":
            vertices.append(tuple(map(float, args.split()[:3])))
        elif key == "g":
            body = "body" in args.split()
        elif key == "f" and body:
            faces.append([int(corner.split("/")[0]) - 1 for corner in args.split()])
    used = sorted({index for face in faces for index in face})
    remap = {index: i for i, index in enumerate(used)}
    points = [vertices[index] for index in used]
    bottom = min(y for _, y, _ in points)
    top = max(y for _, y, _ in points)
    center, height = (bottom + top) / 2, top - bottom
    positions = b"".join(struct.pack("<fff", x / height, (y - center) / height, z / height) for x, y, z in points)
    triangles = b"".join(
        struct.pack("<III", remap[face[0]], remap[face[i]], remap[face[i + 1]])
        for face in faces
        for i in range(1, len(face) - 1)
    )
    return positions, triangles


def wat_bytes(data):
    return "".join(f"\\{byte:02x}" for byte in data)


def build(assets, output):
    positions, triangles = body_mesh(read_asset(assets, "base.obj").decode())
    license_text = read_asset(assets, "LICENSE.ASSETS.md")
    positions_offset = (len(BODY_NAME) + 3) // 4 * 4
    triangles_offset = positions_offset + len(positions)
    output_offset = triangles_offset + len(triangles)
    memory_size = output_offset + len(positions)
    values = {
        "PAGES": (memory_size + 65535) // 65536,
        "NAME": wat_bytes(BODY_NAME),
        "NAME_LENGTH": len(BODY_NAME),
        "POSITIONS": wat_bytes(positions),
        "POSITIONS_OFFSET": positions_offset,
        "TRIANGLES": wat_bytes(triangles),
        "TRIANGLES_OFFSET": triangles_offset,
        "OUTPUT_OFFSET": output_offset,
        "VERTEX_COUNT": len(positions) // 12,
        "TRIANGLE_COUNT": len(triangles) // 12,
    }
    wat = re.sub(r"\$\{([A-Z_]+)\}", lambda match: str(values[match[1]]), (ROOT / "body.wat.in").read_text())
    notice = (
        "Base body derived from MakeHuman's CC0 base.obj (2020).\n"
        "Original credits: Data Collection AB, Joel Palmius, Jonas Hauquier.\n"
        f"Source: {ASSET_URL}/base.obj\n"
        "The body group is triangulated and scaled to unit height. Helper geometry is omitted.\n"
    )
    with ZipFile(output, "w") as addon:
        addon.writestr(ZipInfo("plugin.json"), (ROOT / "plugin.json").read_bytes(), compress_type=ZIP_DEFLATED)
        addon.writestr(ZipInfo("plugin.wat"), wat, compress_type=ZIP_DEFLATED)
        addon.writestr(ZipInfo("ASSET-NOTICE.txt"), notice, compress_type=ZIP_DEFLATED)
        addon.writestr(ZipInfo("LICENSE.ASSETS.md"), license_text, compress_type=ZIP_DEFLATED)
        for name in ("LICENSE-APACHE", "LICENSE-MIT"):
            addon.writestr(ZipInfo(name), (ROOT.parents[2] / name).read_bytes(), compress_type=ZIP_DEFLATED)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--assets", type=Path, required=True, help="Directory with the pinned base.obj and license file")
    parser.add_argument("output", type=Path, help="Path to the .oxyaddon file to create")
    args = parser.parse_args()
    build(args.assets, args.output)
