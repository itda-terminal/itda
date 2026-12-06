#!/usr/bin/env python3
"""Collect notices from the exact Cargo dependencies and Rust toolchain in use."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess


def run(*args):
    return subprocess.check_output(args, text=True).strip()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("destination", type=Path)
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[1]
    rust_version = run("rustc", "--version")
    target = next(
        line.removeprefix("host: ")
        for line in run("rustc", "-vV").splitlines()
        if line.startswith("host: ")
    )
    metadata = json.loads(run(
        "cargo", "metadata", "--locked", "--offline", "--format-version", "1",
        "--filter-platform", target, "--manifest-path", str(root / "rust/Cargo.toml"),
    ))
    selected = {node["id"] for node in metadata["resolve"]["nodes"]}
    packages = sorted(
        (p for p in metadata["packages"] if p["id"] in selected and p.get("source")),
        key=lambda p: (p["name"], p["version"]),
    )
    lock_hash = hashlib.sha256((root / "rust/Cargo.lock").read_bytes()).hexdigest()
    notices = [
        "Third-party notices for Itda",
        f"Build target: {target}\nToolchain: {rust_version}\nCargo.lock SHA-256: {lock_hash}",
        "These notices cover the resolved native Cargo dependency graph, including "
        "build-time dependencies. A package's license expression is recorded as "
        "declared upstream; all supplied top-level license and notice texts are retained.",
        "Rust standard-library notices accompany this file in rust-COPYRIGHT-library.html "
        "and rust-licenses/. Native GTK, VTE, GStreamer and other system libraries "
        "are dynamically linked and supplied by the operating system, not bundled here.",
        "These third-party licenses do not select a license for Itda itself. "
        "The project's own license remains undecided.",
    ]
    for package in packages:
        folder = Path(package["manifest_path"]).parent
        files = {
            path for path in folder.iterdir()
            if path.is_file() and path.name.upper().startswith(
                ("LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "NOTICE")
            )
        }
        if package.get("license_file"):
            files.add(folder / package["license_file"])
        if not files:
            raise RuntimeError(f"Missing license texts: {package['name']} {package['version']}")
        notices.append(
            f"{'=' * 72}\n{package['name']} {package['version']}\n"
            f"License: {package.get('license') or 'See accompanying license file'}\n"
            f"Source: {package.get('repository') or package.get('homepage') or 'https://crates.io/crates/' + package['name']}"
        )
        for path in sorted(files):
            notices.append(f"--- {path.name} ---\n{path.read_text(encoding='utf-8')}")

    rust_docs = Path(run("rustc", "--print", "sysroot")) / "share/doc/rust"
    library_notice = rust_docs / "COPYRIGHT-library.html"
    rust_licenses = rust_docs / "licenses"
    if not library_notice.is_file() or not rust_licenses.is_dir():
        raise RuntimeError("Rust library notices are missing; install the toolchain's rust-docs component.")
    args.destination.mkdir(parents=True, exist_ok=True)
    (args.destination / "THIRD_PARTY_NOTICES.txt").write_text(
        "\n\n".join(notices) + "\n", encoding="utf-8",
    )
    shutil.copyfile(library_notice, args.destination / "rust-COPYRIGHT-library.html")
    shutil.copytree(rust_licenses, args.destination / "rust-licenses", dirs_exist_ok=True)
    print(f"Collected notices for {len(packages)} Cargo packages and the Rust standard library.")


if __name__ == "__main__":
    main()
