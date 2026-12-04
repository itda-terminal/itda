# Itda · 잇다

**Your remote workspace, connected.**

Itda is a native Linux desktop workspace for SSH terminals, remote files, and GPU monitoring, written in Rust. Its name comes from the Korean word **잇다**, meaning **to connect**.

- **Remote terminals:** OpenSSH authentication, nested splits, pane zoom, and reusable connections.
- **Files beside your terminal:** SFTP browsing, image and video previews, read-only source previews, and downloads.
- **Clickable terminal output:** Open file references and source locations directly in a resizable preview panel.
- **Remote web apps:** Forward loopback URLs from tools such as Viser, Jupyter, and TensorBoard to your local browser.
- **GPU status:** Monitor remote NVIDIA GPU utilization, VRAM, temperature, and compute mode.

Built with GTK 3, VTE, system OpenSSH, and GStreamer. The application does not require Python or a remote helper agent.

## Build and run

Run Itda on your **local Linux desktop**. A graphical session is required.

### Requirements

- Rust 1.92 or newer with Cargo; the current build has been validated with Rust 1.100.1.
- GTK 3, VTE 0.60 or newer, GStreamer, and OpenSSH.
- A remote SSH server with an SFTP subsystem for file browsing and transfers.

Install Rust using [rustup](https://rust-lang.org/tools/install/). On Ubuntu / Debian, install native development libraries and playback plugins:

```bash
sudo apt update
sudo apt install build-essential pkg-config libgtk-3-dev libvte-2.91-dev \
  libgstreamer1.0-dev gstreamer1.0-gtk3 gstreamer1.0-plugins-base \
  gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-libav openssh-client
```

Clone, build, and launch:

```bash
git clone https://github.com/itda-terminal/itda.git
cd itda
./run.sh --build
```

After the first build, use `./run.sh` to launch without rebuilding. The launcher prefers `rust/target/release/itda` and falls back to the debug binary. It can find a standard rustup installation in `~/.cargo/bin` even when it is not on your shell's PATH.

```bash
./run.sh --version
./run.sh --ssh-config /path/to/ssh_config
```

To build without opening a window:

```bash
cargo build --locked --release --manifest-path rust/Cargo.toml
```

The executable dynamically links system libraries. It is not a standalone binary for arbitrary Linux distributions. The VTE binding targets GTK 3 and supports the VTE 0.68 shipped with Ubuntu 22.04.

## Getting started

1. Select an SSH alias discovered from your SSH configuration, or add a connection.
2. Authenticate at the OpenSSH prompt inside the terminal.
3. Split terminals with `Ctrl+Shift+E` or `Ctrl+Shift+O`.
4. Open **Files & Preview**, or click a file reference in terminal output to preview it beside your terminal.
5. Use **Ports** to forward a remote web application, or click its loopback URL.

The **Run Codex** button types `codex` and Enter into the active terminal. Use it at a shell prompt; Codex must already be installed on the remote host.

See the [user guide](docs/usage.md) for all shortcuts, preview behavior, video codecs, GPU status, and port-forwarding details.

## Build a Debian package

The packaging script creates a local `.deb` and checksum. Prebuilt binary releases are not published yet.

From the repository root:

```bash
sudo apt install dpkg-dev desktop-file-utils
./scripts/package-deb.sh
```

Use `--offline` when Cargo dependencies are already cached, or `--skip-build` to package an existing release executable. Packages are written to `output/packages/` and contain `/usr/bin/itda` plus an application-menu entry. Native runtime dependencies are derived from the executable with `dpkg-shlibdeps`.

For version 0.1.0 on amd64:

```bash
sudo apt install ./output/packages/itda_0.1.0_amd64.deb
itda
```

The application menu shows **Itda** (**잇다** in Korean). Packages target the build machine's architecture and native libraries. Packaging has been checked on Ubuntu 22.04 amd64 through extraction, CLI checks, and an installation simulation; installation on other distributions has not been validated. Public binary releases still need maintainer metadata and dependency license notices.

## Development and validation

Only the independent SFTP test server requires Python and Paramiko. It imports no application code and does not connect to your saved hosts.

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

The current suite has **34 passing tests** covering host settings, terminal layout, file-link parsing, SFTP transfers and cancellation, GPU output parsing, forwarding lifecycle, diagnostics, video sizing, and native VTE regex compilation. The release build, Clippy, and formatting checks pass.

One additional GTK test requires a graphical desktop and is ignored by default:

```bash
cargo test --locked --manifest-path rust/Cargo.toml --bin itda -- --ignored --test-threads=1
```

That test could not initialize GTK in the automated validation environment. Real SSH authentication, mouse interaction, video playback, remote GPU readings, and browser/WebSocket forwarding still require desktop validation. Forward lifecycle tests use a simulated backend rather than a live tunnel.

## Settings and compatibility

Itda reads SSH aliases from `~/.ssh/config`, `/etc/ssh/ssh_config`, and included files. OpenSSH handles authentication, keys, `ssh-agent`, jump hosts, and host-key checks.

Saved connections retain the original SSH Deck location, `$XDG_CONFIG_HOME/ssh-deck/hosts.json` or `~/.config/ssh-deck/hosts.json`, so existing profiles continue to work. SSH configuration files are not modified.

`run-rust.sh` remains a compatibility alias for `run.sh`. Existing SSH Deck checkouts can temporarily use their old executable until Itda is rebuilt.

## Current scope

Linux desktops only. Remote editing, uploads, whole-directory downloads, session restoration, and AMD/Intel GPU telemetry are not implemented. Previews download the complete file before displaying it; limits are 32 MiB / 80 megapixels for images, 512 MiB for videos, and 2 MiB for text. Ordinary downloads do not use those preview limits.

Closing a workspace ends its SSH connections. Use remote tmux sessions for jobs that need to survive disconnection.

## License

A project license has not been selected yet. Dependencies retain their respective licenses.
