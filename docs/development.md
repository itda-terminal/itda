# Developing Itda

[Back to the README](../README.md) · [User guide](usage.md)

## Build and run

Install the native dependencies listed in the [quick start](../README.md#quick-start). Rust 1.92 or newer is required; the current build has been validated with Rust 1.100.1.

From the repository root:

```bash
./run.sh --build
```

The launcher finds standard rustup installations in `~/.cargo/bin`, even when Cargo is not on your shell's PATH. It prefers `rust/target/release/itda`, then the debug executable. `run-rust.sh` is a compatibility alias. Older SSH Deck checkouts can temporarily use their old executable until Itda is rebuilt.

To build without opening a window:

```bash
cargo build --locked --release --manifest-path rust/Cargo.toml
```

The executable dynamically links system libraries; it is not a standalone binary for arbitrary Linux distributions. The GTK 3 VTE binding requires VTE 0.60+ and supports VTE 0.68 on Ubuntu 22.04.

## Tests and checks

The independent SFTP test server requires Python and Paramiko. It imports no application code and does not connect to your saved hosts. The package-notice collector also uses Python 3's standard library at build time. The installed application does not require Python.

```bash
sudo apt install python3-paramiko
rustup component add rustfmt clippy
cargo test --locked --manifest-path rust/Cargo.toml
cargo clippy --locked --manifest-path rust/Cargo.toml --all-targets -- -D warnings
cargo fmt --manifest-path rust/Cargo.toml --check
```

Core-only tests can run without GTK development libraries:

```bash
cargo test --locked --manifest-path rust/Cargo.toml --no-default-features --lib
```

The initial source release passed **34 tests** covering host settings, terminal layout, file-link parsing, SFTP transfers and cancellation, GPU output parsing, forwarding lifecycle, diagnostics, video sizing, and native VTE regex compilation. Its release build, Clippy, and formatting checks also passed.

One additional GTK test requires a graphical desktop and is ignored by default:

```bash
cargo test --locked --manifest-path rust/Cargo.toml --bin itda -- --ignored --test-threads=1
```

That test could not initialize GTK in the automated validation environment. Real SSH authentication, mouse interaction, video playback, remote GPU readings, and browser/WebSocket forwarding still require desktop validation. Forward lifecycle tests use a simulated backend rather than a live tunnel.

## Build a Debian package

The packaging script creates a local `.deb` and checksum. Prebuilt binary releases are not published yet.

From the repository root:

```bash
sudo apt install dpkg-dev desktop-file-utils python3
./scripts/package-deb.sh
```

Use `--offline` when Cargo dependencies are already cached, or `--skip-build` to package an existing release executable. Keep the executable, Cargo.lock, cached dependencies and active Rust toolchain from the same build when using `--skip-build`; Cargo and rustc are still needed to collect notices. Packages are written to `output/packages/` and contain `/usr/bin/itda`, an application-menu entry, the Itda icon, project documentation, Cargo dependency licenses and Rust standard-library notices. Native runtime dependencies are derived from the executable with `dpkg-shlibdeps`.

For version 0.1.0 on amd64:

```bash
sudo apt install ./output/packages/itda_0.1.0_amd64.deb
itda
```

The application menu shows **Itda** (**잇다** in Korean). Packages target the build machine's architecture and native libraries. Packaging has been checked on Ubuntu 22.04 amd64 through extraction, CLI checks, and an installation simulation; installation on other distributions has not been validated. The notice collector reads the native dependency graph from Cargo.lock and copies the active toolchain's standard-library notices. These notices do not select a license for Itda itself.
