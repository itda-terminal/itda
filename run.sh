#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")"

if [[ "${1:-}" == "--build" ]]; then
    shift
    cargo_bin="$(command -v cargo || true)"
    if [[ -z "$cargo_bin" && -x "${CARGO_HOME:-$HOME/.cargo}/bin/cargo" ]]; then
        cargo_bin="${CARGO_HOME:-$HOME/.cargo}/bin/cargo"
    fi
    if [[ -z "$cargo_bin" ]]; then
        echo "Rust is needed to rebuild. Install Rust and the development packages listed in README.md." >&2
        exit 1
    fi
    export PATH="$(dirname -- "$cargo_bin"):$PATH"
    "$cargo_bin" build --locked --release --manifest-path rust/Cargo.toml --target-dir rust/target
fi

if [[ -x rust/target/release/itda ]]; then
    exec rust/target/release/itda "$@"
elif [[ -x rust/target/debug/itda ]]; then
    exec rust/target/debug/itda "$@"
elif [[ -x rust/target/release/ssh-deck-rust ]]; then
    echo "Itda has not been built yet; launching the previous SSH Deck binary. Rebuild with ./run.sh --build." >&2
    exec rust/target/release/ssh-deck-rust "$@"
elif [[ -x rust/target/debug/ssh-deck-rust ]]; then
    echo "Itda has not been built yet; launching the previous SSH Deck binary. Rebuild with ./run.sh --build." >&2
    exec rust/target/debug/ssh-deck-rust "$@"
else
    echo "Build Itda first: ./run.sh --build" >&2
    echo "See README.md for build dependencies." >&2
    exit 1
fi
