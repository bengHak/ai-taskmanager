"""Place the pinned, verified Tokscale executable next to the AITM binaries."""

import argparse
import base64
import hashlib
import io
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tarfile
import tempfile
from urllib.request import urlopen

VERSION = "4.23.1"
INTEGRITY = {
    "darwin-arm64": "gbhilXteeyeCl0yDu2VrLtt6F1TAu8pquIsIngcXXcBJ245y2GW8kUkbvMku1MABN3R/HorcWA6XUhMXVyhN6Q==",
    "darwin-x64": "btgeCxV+H3tUaz5nsgmTnE0mNtQQQsaGdEUP4pfAshmLN/5Yi2BpuMYydKhccxoVayTShuScjrRujxq/sa38qg==",
    "win32-x64-msvc": "EhHOtkx8QgEN4RGee3xfgTAc+uKWUuXjmfo9sLRkVQpHJR1QSwUbU5OjnqdiBdky/qEpdlNtNKa8swXHcPZi/g==",
}
CACHE = Path(__file__).resolve().parents[1] / "target/helper/tokscale"


def native_platform():
    machine = platform.machine().lower()
    if sys.platform == "darwin":
        return macos_platform(machine)
    if sys.platform == "win32" and machine in {"amd64", "x86_64"}:
        return "win32-x64-msvc"
    raise ValueError(f"Unsupported Tokscale platform {sys.platform} {machine}")


def macos_platform(machine):
    return {"arm64": "darwin-arm64", "x86_64": "darwin-x64"}[machine]


def verify(archive, target):
    return hashlib.sha512(archive).digest() == base64.b64decode(INTEGRITY[target])


def install(bin_dir, target):
    filename = f"cli-{target}-{VERSION}.tgz"
    cached = CACHE / filename
    archive = cached.read_bytes() if cached.is_file() else b""
    if not verify(archive, target):
        url = f"https://registry.npmjs.org/@tokscale/cli-{target}/-/{filename}"
        with urlopen(url, timeout=30) as response:
            archive = response.read(32 * 1024 * 1024 + 1)
        if not verify(archive, target):
            raise ValueError(f"Tokscale integrity mismatch for {filename}")
        CACHE.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=CACHE) as tmp:
            tmp_archive = Path(tmp) / filename
            tmp_archive.write_bytes(archive)
            tmp_archive.replace(cached)

    exe = "tokscale.exe" if target.startswith("win32-") else "tokscale"
    bin_dir.mkdir(parents=True, exist_ok=True)
    with tarfile.open(fileobj=io.BytesIO(archive), mode="r:gz") as package:
        member = package.getmember(f"package/bin/{exe}")
        if not member.isfile():
            raise ValueError(f"Expected a regular Tokscale executable in {filename}")
        with tempfile.TemporaryDirectory(dir=bin_dir) as tmp:
            tmp_exe = Path(tmp) / exe
            with package.extractfile(member) as src, tmp_exe.open("wb") as dst:
                shutil.copyfileobj(src, dst)
            if os.name != "nt":
                tmp_exe.chmod(0o755)
            tmp_exe.replace(bin_dir / exe)
    return bin_dir / exe


def install_events(bin_dir, target, triple=None):
    triples = {"darwin-arm64": "aarch64-apple-darwin", "darwin-x64": "x86_64-apple-darwin",
               "win32-x64-msvc": "x86_64-pc-windows-msvc"}
    triple = triple or triples[target]
    manifest = Path(__file__).resolve().parents[1] / "adapters/tokscale/events/Cargo.toml"
    build = CACHE.parent / "usage-events"
    # An archived checkout can have older mtimes than the previous helper in
    # this target directory. Make the helper's own inputs part of Cargo's
    # fingerprint without invalidating the pinned Tokscale dependencies.
    fingerprint = hashlib.sha256()
    for source in [manifest, manifest.with_name("Cargo.lock"), *sorted((manifest.parent/"src").rglob("*.rs"))]:
        fingerprint.update(source.relative_to(manifest.parent).as_posix().encode() + b"\0")
        fingerprint.update(hashlib.sha256(source.read_bytes()).digest())
    subprocess.run(["cargo", "rustc", "--release", "--locked", "--manifest-path", manifest,
                    "--target", triple, "--target-dir", build, "--bin", "aitm-usage-events",
                    "--", f"-Cmetadata={fingerprint.hexdigest()}"], check=True)
    name = "aitm-usage-events" + (".exe" if target.startswith("win32") else "")
    bin_dir.mkdir(parents=True, exist_ok=True)
    shutil.copy2(build / triple / "release" / name, bin_dir / name)
    return bin_dir / name


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bin_dir", type=Path)
    parser.add_argument("--platform", choices=INTEGRITY)
    args = parser.parse_args()
    target = args.platform or native_platform()
    print(install(args.bin_dir, target).resolve())
    print(install_events(args.bin_dir, target).resolve())
