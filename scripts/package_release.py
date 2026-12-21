#!/usr/bin/env python3
"""Create a native macOS ZIP and Turan release metadata; never publish it."""
import hashlib
import json
import platform
import stat
import struct
import zipfile
from pathlib import Path

root = Path(__file__).resolve().parents[1]
package = root / "target/plugin-packages/brew"
manifest = json.loads((package / "turan-plugin.json").read_text())
arch = {"arm64": "aarch64", "x86_64": "x86_64"}[platform.machine()]
target = f"{arch}-apple-darwin"
executable = package / "turan-brew"
header = executable.read_bytes()[:8]
assert len(header) == 8 and header[:4] == b"\xcf\xfa\xed\xfe", "Expected a native 64-bit Mach-O executable"
cpu = struct.unpack("<I", header[4:])[0]
assert cpu == {"aarch64": 0x100000C, "x86_64": 0x1000007}[arch], "Binary architecture does not match this machine"
output = root / "target/release-assets"
output.mkdir(parents=True, exist_ok=True)
asset = output / f"brew-{manifest['version']}-{target}.zip"
with zipfile.ZipFile(asset, "w", zipfile.ZIP_DEFLATED) as archive:
    for name in ["turan-plugin.json", "turan-brew", "README.md", "LICENSE"]:
        path = package / name
        assert path.is_file() and not path.is_symlink()
        info = zipfile.ZipInfo(name)
        info.create_system = 3
        info.compress_type = zipfile.ZIP_DEFLATED
        info.external_attr = (stat.S_IFREG | (0o755 if name == "turan-brew" else 0o644)) << 16
        archive.writestr(info, path.read_bytes())
metadata = {
    "schema_version": 1,
    "manifest": manifest,
    "targets": {target: {"asset": asset.name, "sha256": hashlib.sha256(asset.read_bytes()).hexdigest(), "size": asset.stat().st_size}},
}
(output / "turan-release.json").write_text(json.dumps(metadata, indent=2) + "\n")
print(f"Release assets: {output}")
print(f"Publish the ZIP and turan-release.json together with tag v{manifest['version']}.")
