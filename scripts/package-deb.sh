#!/usr/bin/env bash
# Build a native Ubuntu/Debian package without installing it or requiring root.
set -euo pipefail
project_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd -- "$project_root"

build=true
cargo_args=()
for arg in "$@"; do
    case "$arg" in
        --offline) cargo_args+=(--offline) ;;
        --skip-build) build=false ;;
        --help|-h)
            echo "Usage: ./scripts/package-deb.sh [--offline] [--skip-build]"
            echo "Builds a native .deb in output/packages; does not install or publish it."
            exit 0
            ;;
        *) echo "Unknown argument: $arg" >&2; exit 1 ;;
    esac
done

for tool in dpkg dpkg-deb dpkg-shlibdeps desktop-file-validate python3; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "Missing $tool. Install dpkg-dev, desktop-file-utils and python3." >&2
        exit 1
    fi
done

cargo_bin="$(command -v cargo || true)"
if [[ -z "$cargo_bin" && -x "${CARGO_HOME:-$HOME/.cargo}/bin/cargo" ]]; then
    cargo_bin="${CARGO_HOME:-$HOME/.cargo}/bin/cargo"
fi
if [[ -z "$cargo_bin" ]]; then
    echo "Install Rust and Cargo to build Itda and collect dependency notices; see README.md." >&2
    exit 1
fi
export PATH="$(dirname -- "$cargo_bin"):$PATH"

if "$build"; then
    if [[ -n "${CARGO_BUILD_TARGET:-}" ]]; then
        echo "This script packages native builds; unset CARGO_BUILD_TARGET first." >&2
        exit 1
    fi
    "$cargo_bin" build --locked --release --manifest-path rust/Cargo.toml \
        --target-dir rust/target "${cargo_args[@]}"
fi

binary="$project_root/rust/target/release/itda"
if [[ ! -x "$binary" ]]; then
    echo "Missing release executable. Run ./scripts/package-deb.sh to build it." >&2
    exit 1
fi
version="$(sed -n 's/^version = "\([^"]*\)"$/\1/p' rust/Cargo.toml)"
if [[ -z "$version" || "$("$binary" --version)" != "Itda $version" ]]; then
    echo "The release executable does not match the manifest version; rebuild first." >&2
    exit 1
fi
desktop-file-validate packaging/itda.desktop
architecture="$(dpkg --print-architecture)"
output_dir="$project_root/output/packages"
mkdir -p -- "$output_dir"
staging="$(mktemp -d "${TMPDIR:-/tmp}/itda-package.XXXXXX")"
trap 'rm -rf -- "$staging"' EXIT
package_root="$staging/debian/itda"
install -Dm755 "$binary" "$package_root/usr/bin/itda"
install -Dm644 packaging/itda.desktop "$package_root/usr/share/applications/itda.desktop"
install -Dm644 docs/assets/itda-mark.svg "$package_root/usr/share/icons/hicolor/scalable/apps/itda.svg"
install -Dm644 README.md "$package_root/usr/share/doc/itda/README.md"
cp -R docs "$package_root/usr/share/doc/itda/"
python3 scripts/package-notices.py "$package_root/usr/share/doc/itda"
mkdir -p -- "$staging/debian" "$package_root/DEBIAN"

# dpkg-shlibdeps derives runtime package names and minimum versions from ELF symbols.
# Use the maintainer's public GitHub noreply address for project packages.
cat > "$staging/debian/control" <<'CONTROL'
Source: itda
Section: utils
Priority: optional
Maintainer: Itda contributors <34788458+benthebear93@users.noreply.github.com>
Homepage: https://github.com/itda-terminal/itda

Package: itda
Architecture: any
Description: Native SSH terminal workspace
CONTROL
dependencies="$(cd -- "$staging" && dpkg-shlibdeps -O -e "$package_root/usr/bin/itda")"
dependencies="${dependencies#shlibs:Depends=}"
installed_size="$(du -sk "$package_root/usr" | cut -f1)"
cat > "$package_root/DEBIAN/control" <<CONTROL
Package: itda
Version: $version
Architecture: $architecture
Section: utils
Priority: optional
Maintainer: Itda contributors <34788458+benthebear93@users.noreply.github.com>
Homepage: https://github.com/itda-terminal/itda
Installed-Size: $installed_size
Depends: $dependencies, openssh-client, gstreamer1.0-gtk3, gstreamer1.0-plugins-base, gstreamer1.0-plugins-good
Recommends: gstreamer1.0-plugins-bad, gstreamer1.0-libav
Description: Native SSH terminal workspace
 Itda (잇다) connects remote terminals, file previews, GPU monitoring
 and SSH port forwarding in a native GTK desktop workspace.
CONTROL

package_name="itda_${version}_${architecture}.deb"
dpkg-deb --root-owner-group --build "$package_root" "$staging/$package_name"
mv -- "$staging/$package_name" "$output_dir/$package_name"
(cd -- "$output_dir" && sha256sum "$package_name" > "$package_name.sha256")
echo "Package: $output_dir/$package_name"
echo "Checksum: $output_dir/$package_name.sha256"
