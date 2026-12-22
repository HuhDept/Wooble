"""Build and package Wooble with an application-local Windows media runtime."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import tomllib
import urllib.request
import zipfile


ROOT = Path(__file__).resolve().parents[1]
TARGET = ROOT / "target"
GST_VERSION = "1.28.10"
GST_SOURCE_SHA256 = "d1f977b31a955f2e4056bf76e4140aedb6514dd4ac6cf827677053b6778b37ae"
GST_PACKAGE = f"gst-plugins-bad-{GST_VERSION}"
# The SDK from conda-forge links FFmpeg to x264 and x265, which would put the archive under the GPL.
FFMPEG = "ffmpeg-9.1.0-lgpl_h02a2a8d_802"
FFMPEG_SHA256 = "c635131cdbc28b71ab48d475c32bb1421cf1313507a67dadc6a7934ef6a43d6a"
GPL_PACKAGES = {"ffmpeg", "x264", "x265", "libgettextpo", "libgettextpo-devel", "gettext-tools", "pkg-config"}
GST_PATCH = ROOT / "vendor" / "servo-mse" / f"gstreamer-{GST_VERSION}.patch"


def run(*args, **options):
    return subprocess.run(args, check=True, **options)


def fetch(url, archive, sha256):
    if not archive.exists():
        download = archive.with_name(archive.name + ".download")
        try:
            with urllib.request.urlopen(url, timeout=60) as response, download.open("wb") as output:
                shutil.copyfileobj(response, output)
            download.replace(archive)
        finally:
            download.unlink(missing_ok=True)
    with archive.open("rb") as source:
        if hashlib.file_digest(source, "sha256").hexdigest() != sha256:
            raise SystemExit(f"Unexpected checksum for {archive}")
    return archive


def fetch_lgpl_ffmpeg():
    archive = fetch(f"https://conda.anaconda.org/conda-forge/win-64/{FFMPEG}.conda",
                    TARGET / f"{FFMPEG}.conda", FFMPEG_SHA256)
    folder = TARGET / FFMPEG
    shutil.rmtree(folder, ignore_errors=True)
    folder.mkdir()
    with zipfile.ZipFile(archive) as bundle:
        for part in (f"pkg-{FFMPEG}.tar.zst", f"info-{FFMPEG}.tar.zst"):
            bundle.extract(part, folder)
            # The tar of Windows reads zstd, the one of Git does not.
            run(str(Path(os.environ["SystemRoot"]) / "System32" / "tar.exe"), "-xf", part, cwd=folder)
            (folder / part).unlink()
    return folder


def conda_packages(sdk):
    return [json.loads(record.read_text(encoding="utf-8"))
            for record in sorted((sdk.parent / "conda-meta").glob("*.json"))]


def rust_notices():
    """Licenses of every crate in the Windows build, with equal texts written once."""
    metadata = json.loads(run(
        "cargo", "metadata", "--locked", "--format-version", "1",
        "--filter-platform", "x86_64-pc-windows-msvc", cwd=ROOT, capture_output=True,
    ).stdout)
    used = {node["id"] for node in metadata["resolve"]["nodes"]}
    texts = {}
    lines = ["Rust crates in wooble.exe or used to build it. The license texts follow the list.", ""]
    for crate in sorted(metadata["packages"], key=lambda crate: (crate["name"], crate["version"])):
        if crate["id"] not in used:
            continue
        name = f"{crate['name']} {crate['version']}"
        lines.append(f"{name}: {crate['license'] or crate['license_file']} {crate['repository'] or ''}".rstrip())
        for path in sorted(Path(crate["manifest_path"]).parent.iterdir()):
            if path.is_file() and path.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE")):
                texts.setdefault(path.read_text(encoding="utf-8", errors="replace").strip(), []).append(name)
    for text, names in texts.items():
        lines += ["", "=" * 80, ", ".join(names), "=" * 80, "", text]
    return "\n".join(lines) + "\n"


def build_native_mse(sdk):
    name = f"{GST_PACKAGE}.tar.xz"
    archive = fetch(f"https://gstreamer.freedesktop.org/src/gst-plugins-bad/{name}", TARGET / name, GST_SOURCE_SHA256)

    relative = f"{GST_PACKAGE}/gst-libs/gst/mse"
    run("tar.exe", "-xf", str(archive), "-C", str(TARGET), relative)
    run("git", "apply", str(GST_PATCH), cwd=TARGET / relative)
    run(sys.executable, str(ROOT / "scripts" / "build-gstreamer-mse.py"), str(sdk), cwd=ROOT)
    return archive


def copy_notices(sdk, destination, source_archive, ffmpeg):
    destination.mkdir()
    shutil.copy2(source_archive, destination)
    shutil.copy2(GST_PATCH, destination)
    shutil.copy2(ROOT / "scripts" / "build-gstreamer-mse.py", destination)
    shutil.copy2(ROOT / "vendor" / "servo-mse" / "README.md", destination / "MediaSource.md")
    shutil.copy2(ROOT / "docs" / "THIRD-PARTY.md", destination)
    (destination / "rust-crates.txt").write_text(rust_notices(), encoding="utf-8")
    packages = [package for package in conda_packages(sdk) if package["name"] not in GPL_PACKAGES]
    replacement = json.loads((ffmpeg / "info" / "index.json").read_text(encoding="utf-8"))
    packages.append(replacement | {
        "extracted_package_dir": str(ffmpeg),
        "url": f"https://conda.anaconda.org/conda-forge/win-64/{FFMPEG}.conda",
    })
    summary = []
    for package in packages:
        licenses = Path(package.get("extracted_package_dir") or ".") / "info" / "licenses"
        if licenses.is_dir():
            shutil.copytree(licenses, destination / package["name"], dirs_exist_ok=True)
        summary.append({
            field: package[field] for field in ("name", "version", "build", "license", "url")
            if field in package
        })
    (destination / "runtime-packages.json").write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
    installed_licenses = sdk / "share" / "licenses"
    if installed_licenses.is_dir():
        shutil.copytree(installed_licenses, destination / "runtime-licenses")


def pack_velopack(staging, output):
    """Installer, update packages and feed. `vpk` must be of the same version as the velopack crate."""
    version = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
    # The id names the install folder in %LOCALAPPDATA%: `Wooble` is the profile, which uninstalling would erase.
    run("vpk", "pack", "--packId", "WoobleApp", "--packTitle", "Wooble", "--packVersion", version,
        "--packDir", str(staging), "--mainExe", "wooble.exe", "--outputDir", str(output))


def package(executable, sdk, destination, source_archive, ffmpeg, velopack):
    destination.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="wooble-win64-", dir=destination.parent) as temporary:
        staging = Path(temporary)
        shutil.copy2(executable, staging / "wooble.exe")
        for name in ("LICENSE", "wooble.wbl", "docs/WINDOWS.md", "docs/WOOBLE-LANG.md", "docs/BENCHMARKS.md"):
            shutil.copy2(ROOT / name, staging)
        skipped = {Path(file).name.lower() for package in conda_packages(sdk)
                   if package["name"] in GPL_PACKAGES for file in package["files"]}
        for library in (sdk / "bin").glob("*.dll"):
            if library.name.lower() not in skipped:
                shutil.copy2(library, staging)
        for library in (ffmpeg / "Library" / "bin").glob("*.dll"):
            shutil.copy2(library, staging)
        for library in staging.glob("*.dll"):
            if library.name.lower().startswith(("libx264", "libx265")) or b"--enable-gpl" in library.read_bytes():
                raise SystemExit(f"{library.name} is under the GPL")
        shutil.copy2(TARGET / "gstmse-1.0-0.dll", staging)
        shutil.copy2(sdk / "libexec" / "gstreamer-1.0" / "gst-plugin-scanner.exe", staging)
        plugins = staging / "gstreamer-plugins"
        plugins.mkdir()
        for plugin in (sdk / "lib" / "gstreamer-1.0").glob("*.dll"):
            shutil.copy2(plugin, plugins)
        copy_notices(sdk, staging / "third-party", source_archive, ffmpeg)
        for required in (
            staging / "gstreamer-1.0-0.dll", plugins / "gstmse.dll", plugins / "gstplayback.dll",
            plugins / "gsttypefindfunctions.dll", plugins / "gstcoreelements.dll",
        ):
            if not required.is_file():
                raise SystemExit(f"Missing GStreamer runtime file {required.name}")
        if velopack:
            pack_velopack(staging, velopack)
        result = staging / "archive.zip"
        files = sorted(path for path in staging.rglob("*") if path.is_file())
        with zipfile.ZipFile(result, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=5) as bundle:
            for path in files:
                bundle.write(path, path.relative_to(staging))
        with zipfile.ZipFile(result) as bundle:
            corrupt = bundle.testzip()
            if corrupt is not None:
                raise SystemExit(f"Archive verification failed for {corrupt}")
        result.replace(destination)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sdk", type=Path, default=os.environ.get(
        "WOOBLE_GSTREAMER_SDK", TARGET / "gstreamer" / "Library"
    ))
    parser.add_argument("--destination", type=Path, default=ROOT / "dist" / "Wooble-v0.0.3-beta-win64.zip")
    parser.add_argument("--executable", type=Path, help="Use an existing release executable")
    parser.add_argument("--velopack", type=Path, help="Also build the installer and update packages into this folder")
    args = parser.parse_args()
    if args.velopack and not shutil.which("vpk"):
        raise SystemExit("--velopack needs vpk: dotnet tool install -g vpk")
    TARGET.mkdir(exist_ok=True)
    sdk = args.sdk.resolve(strict=True)
    env = os.environ.copy()
    env["PATH"] = str(sdk / "bin") + os.pathsep + env["PATH"]
    env["PKG_CONFIG_PATH"] = str(sdk / "lib" / "pkgconfig")
    pkg_config = shutil.which("pkg-config", path=env["PATH"])
    if not pkg_config:
        raise SystemExit("pkg-config is required in the SDK or PATH")
    version = run(pkg_config, "--modversion", "gstreamer-mse-1.0",
                  env=env, capture_output=True, text=True).stdout.strip()
    if version != GST_VERSION:
        raise SystemExit(f"Expected GStreamer MSE {GST_VERSION}, found {version}")
    executable = args.executable
    if executable is None:
        run("cargo", "build", "--locked", "--release", "-p", "wooble", cwd=ROOT, env=env)
        executable = TARGET / "release" / "wooble.exe"
    package(executable.resolve(strict=True), sdk, args.destination.resolve(), build_native_mse(sdk), fetch_lgpl_ffmpeg(),
            args.velopack and args.velopack.resolve())
    print(args.destination.resolve())


if __name__ == "__main__":
    main()
