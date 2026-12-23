"""Build the native CLI and its Desktop Extension with only Python's standard library."""
import argparse
import io
import json
import math
import os
from pathlib import Path
import platform
import struct
import subprocess
import tarfile
import zipfile
import zlib


def coin():
    """A monochrome coin with a recessed I and 72 radial reeds."""
    def chunk(tag, data):
        return (struct.pack(">I", len(data)) + tag + data +
                struct.pack(">I", zlib.crc32(tag + data)))

    pixels = bytearray()
    for y in range(-256, 256):
        pixels.append(0)
        for x in range(-256, 256):
            radius = math.hypot(x, y)
            reed = math.cos(72 * math.atan2(y, x)) > 0
            mark = abs(x) < 26 and abs(y) <= 107 or abs(x) < 74 and 83 <= abs(y) < 118
            white = mark or 178 <= radius < 188 or (reed and 204 < radius <= 227)
            pixels.extend((255 if white else 27, 255 if radius <= 234 else 0))
    header = struct.pack(">IIBBBBB", 512, 512, 8, 4, 0, 0, 0)
    return (bytes.fromhex("89504e470d0a1a0a") + chunk(b"IHDR", header) +
            chunk(b"IDAT", zlib.compress(bytes(pixels), 9)) + chunk(b"IEND", b""))


def package(path, files):
    if path.name.endswith(".tar.gz"):
        with tarfile.open(path, "w:gz") as archive:
            for name, (payload, mode) in files.items():
                entry = tarfile.TarInfo(name)
                entry.mode, entry.size = mode, len(payload)
                archive.addfile(entry, io.BytesIO(payload))
    else:
        with zipfile.ZipFile(path, "w") as archive:
            for name, (payload, mode) in files.items():
                entry = zipfile.ZipInfo(name)
                entry.create_system = 3
                entry.external_attr = (0o100000 | mode) << 16
                archive.writestr(entry, payload, compress_type=zipfile.ZIP_DEFLATED)
    print(path)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--target")
    parser.add_argument("--archives", action="store_true")
    args = parser.parse_args()
    system = platform.system().lower().replace("darwin", "macos")
    cpu = platform.machine().lower().replace("amd64", "x86_64").replace("aarch64", "arm64")
    build = ["cargo", "build", "--release", "--locked"]
    target = Path(os.environ.get("CARGO_TARGET_DIR", "target"))
    if args.target:
        build += ["--target", args.target]
        target /= args.target
        cpu = args.target.split("-")[0].replace("aarch64", "arm64")
    env = os.environ.copy()
    remaps = [f"--remap-path-prefix={Path.home()}=/builder",
              f"--remap-path-prefix={Path.cwd()}=/src"]
    env["CARGO_ENCODED_RUSTFLAGS"] = chr(31).join(remaps)
    subprocess.run(build, env=env, check=True)
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"]))
    project = metadata["packages"][0]
    name = project["name"]
    base = Path("dist") / f"{name}-{system}-{cpu}"
    base.parent.mkdir(exist_ok=True)
    exe = name + (".exe" if system == "windows" else "")
    entry = "server/" + exe
    binary = ((target / "release" / exe).read_bytes(), 0o755)
    manifest = {
        "manifest_version": "0.3", "name": name, "display_name": "Incuse",
        "description": project["description"], "version": project["version"],
        "author": {"name": "Incuse contributors"}, "license": project["license"],
        "icon": "icon.png",
        "server": {"type": "binary", "entry_point": entry,
                   "mcp_config": {"command": "${__dirname}/" + entry, "args": ["mcp"]}},
    }
    docs = {p: (Path(p).read_bytes(), 0o644) for p in ["LICENSE", "README.md"]}
    package(base.with_suffix(".mcpb"), {
        **docs, "manifest.json": (json.dumps(manifest, indent=2).encode(), 0o644),
        "icon.png": (coin(), 0o644), entry: binary,
    })
    if args.archives:
        package(base.with_suffix(".zip" if system == "windows" else ".tar.gz"),
                {**docs, exe: binary})


if __name__ == "__main__":
    main()
