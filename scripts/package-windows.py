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
import urllib.request
import zipfile


ROOT = Path(__file__).resolve().parents[1]
TARGET = ROOT / "target"
GST_VERSION = "1.28.10"
GST_SOURCE_SHA256 = "d1f977b31a955f2e4056bf76e4140aedb6514dd4ac6cf827677053b6778b37ae"
GST_PACKAGE = f"gst-plugins-bad-{GST_VERSION}"
GST_PATCH = ROOT / "vendor" / "servo-mse" / f"gstreamer-{GST_VERSION}.patch"


def run(*args, **options):
    return subprocess.run(args, check=True, **options)


def build_native_mse(sdk):
    archive = TARGET / f"{GST_PACKAGE}.tar.xz"
    if not archive.exists():
        download = archive.with_suffix(".download")
        try:
            with urllib.request.urlopen(
                f"https://gstreamer.freedesktop.org/src/gst-plugins-bad/{archive.name}", timeout=60
            ) as response, download.open("wb") as output:
                shutil.copyfileobj(response, output)
            download.replace(archive)
        finally:
            download.unlink(missing_ok=True)
    with archive.open("rb") as source:
        if hashlib.file_digest(source, "sha256").hexdigest() != GST_SOURCE_SHA256:
            raise SystemExit(f"Unexpected source checksum for {archive}")

    relative = f"{GST_PACKAGE}/gst-libs/gst/mse"
    run("tar.exe", "-xf", str(archive), "-C", str(TARGET), relative)
    run("git", "apply", str(GST_PATCH), cwd=TARGET / relative)
    run(sys.executable, str(ROOT / "scripts" / "build-gstreamer-mse.py"), str(sdk), cwd=ROOT)
    return archive


def copy_notices(sdk, destination, source_archive):
    destination.mkdir()
    shutil.copy2(source_archive, destination)
    shutil.copy2(GST_PATCH, destination)
    shutil.copy2(ROOT / "scripts" / "build-gstreamer-mse.py", destination)
    shutil.copy2(ROOT / "vendor" / "servo-mse" / "README.md", destination / "MediaSource.md")
    summary = []
    for record in sorted((sdk.parent / "conda-meta").glob("*.json")):
        package = json.loads(record.read_text(encoding="utf-8"))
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


def package(executable, sdk, destination, source_archive):
    destination.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="wooble-win64-", dir=destination.parent) as temporary:
        staging = Path(temporary)
        shutil.copy2(executable, staging / "wooble.exe")
        for name in ("wooble.wbl", "docs/WINDOWS.md", "docs/WOOBLE-LANG.md", "docs/BENCHMARKS.md"):
            shutil.copy2(ROOT / name, staging)
        for library in (sdk / "bin").glob("*.dll"):
            shutil.copy2(library, staging)
        shutil.copy2(TARGET / "gstmse-1.0-0.dll", staging)
        shutil.copy2(sdk / "libexec" / "gstreamer-1.0" / "gst-plugin-scanner.exe", staging)
        plugins = staging / "gstreamer-plugins"
        plugins.mkdir()
        for plugin in (sdk / "lib" / "gstreamer-1.0").glob("*.dll"):
            shutil.copy2(plugin, plugins)
        copy_notices(sdk, staging / "third-party", source_archive)
        for required in (
            staging / "gstreamer-1.0-0.dll", plugins / "gstmse.dll", plugins / "gstplayback.dll",
            plugins / "gsttypefindfunctions.dll", plugins / "gstcoreelements.dll",
        ):
            if not required.is_file():
                raise SystemExit(f"Missing GStreamer runtime file {required.name}")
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
    parser.add_argument("--destination", type=Path, default=ROOT / "dist" / "Wooble-v0.1.0-win64.zip")
    parser.add_argument("--executable", type=Path, help="Use an existing release executable")
    args = parser.parse_args()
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
    package(executable.resolve(strict=True), sdk, args.destination.resolve(), build_native_mse(sdk))
    print(args.destination.resolve())


if __name__ == "__main__":
    main()
