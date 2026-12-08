<p align="center">
  <img src="docs/assets/itda-mark.svg" alt="Itda — two connected terminal panes" width="180">
</p>

<h1 align="center">Itda · 잇다</h1>

<p align="center"><strong>Your remote workspace, connected.</strong></p>
<p align="center">SSH terminals. Remote files. GPU status. One native Linux workspace.</p>

<p align="center">
  <a href="https://github.com/itda-terminal/itda/actions/workflows/ci.yml"><img src="https://github.com/itda-terminal/itda/actions/workflows/ci.yml/badge.svg" alt="CI status"></a>
</p>

<p align="center">
  <a href="https://github.com/itda-terminal/itda/releases">Download</a> ·
  <a href="#quick-start">Quick start</a> ·
  <a href="docs/usage.md">User guide</a> ·
  <a href="docs/development.md">Development</a> ·
  <a href="https://github.com/itda-terminal/itda/issues">Issues</a>
</p>

---

Itda brings the things you use around an SSH session into the same window: split terminals, file previews, port forwarding, and remote GPU monitoring. Its name comes from the Korean **잇다**, meaning **to connect**.

Written in **Rust**, with GTK 3, VTE, OpenSSH, and GStreamer. Authentication stays with your system's OpenSSH. The app needs no Python runtime or remote helper agent.

## A workspace around your terminal

| | What you can do |
| --- | --- |
| **Connect & split** | Use your SSH aliases, keys, agent, and jump hosts. Split terminals, zoom a pane, and reuse authenticated connections. |
| **Browse & transfer** | Browse remote files over SFTP. Preview images, videos, and source files; upload with a file picker or drag and drop, and download with progress and cancellation. |
| **Follow file links** | Click a file path or source location in terminal output to open a resizable preview without leaving your terminal. |
| **Open remote web apps** | Forward loopback URLs from tools such as Viser, Jupyter, and TensorBoard to your local browser. |
| **Watch your GPUs** | Check remote NVIDIA GPU utilization, VRAM, temperature, and compute mode while you work. |

## Quick start

Run Itda on your **local Linux desktop** with a graphical session. The current build has been checked on **Ubuntu 22.04 amd64**.

### Install the Debian package

Download the `.deb` and its `.sha256` file from [GitHub Releases](https://github.com/itda-terminal/itda/releases). From the directory containing both files, for version 0.1.0:

```bash
sha256sum -c itda_0.1.0_amd64.deb.sha256
sudo apt install ./itda_0.1.0_amd64.deb
```

Launch **Itda** (**잇다**) from your application menu, or run `itda`. The installer includes the runtime dependency declarations; you do not need Rust or a shell launcher to use the installed app. Packages currently target Ubuntu 22.04 amd64.

### Build from source

You need **Rust 1.92+** and Cargo ([install with rustup](https://rust-lang.org/tools/install/)), plus native development libraries. On Ubuntu / Debian:

```bash
sudo apt update
sudo apt install build-essential pkg-config libgtk-3-dev libvte-2.91-dev \
  libgstreamer1.0-dev gstreamer1.0-gtk3 gstreamer1.0-plugins-base \
  gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-libav openssh-client
```

```bash
git clone https://github.com/itda-terminal/itda.git
cd itda
./run.sh --build
```

After the first build, launch with `./run.sh`. The remote host needs an SSH server and an SFTP subsystem for file browsing and transfers.

```bash
./run.sh --version
./run.sh --ssh-config /path/to/ssh_config
```

To build your own `.deb`, see [building a Debian package](docs/development.md#build-a-debian-package).

## Your first connection

1. Pick an alias from your SSH configuration, or add a connection.
2. Authenticate at the OpenSSH prompt inside the terminal.
3. Split your terminal with `Ctrl+Shift+E` or `Ctrl+Shift+O`.
4. Open **Files & Preview**, or click a file reference in terminal output.
5. Click a remote loopback URL, or use **Ports**, to open a remote web app locally.

The **Run Codex** button types `codex` and Enter into the active terminal. Use it at a shell prompt with Codex already installed on the remote host.

See the [user guide](docs/usage.md) for all shortcuts, video codecs, preview limits, and forwarding behavior.

## Current scope

Itda is an early Linux desktop project. File previews are read-only; remote editing, whole-directory transfers, session restoration, and AMD/Intel GPU telemetry are not implemented.

Closing a workspace ends its SSH connections. Use remote `tmux` sessions for jobs that need to survive disconnection.

Itda reads your SSH configuration without modifying it. Existing connections keep using `$XDG_CONFIG_HOME/ssh-deck/hosts.json` or `~/.config/ssh-deck/hosts.json` for compatibility with the earlier SSH Deck name.

## Development

The application lives in [`rust/`](rust/). Build instructions, test commands, package creation, and the limits of automated validation are in the [development guide](docs/development.md).

GitHub Actions runs formatting, Clippy, tests, a GTK check under Xvfb, and package installation checks on branch pushes and pull requests. Numeric version tags publish a verified installer to Releases; see [CI and releases](docs/development.md#ci-and-releases).

Bug reports are welcome in [Issues](https://github.com/itda-terminal/itda/issues). Include your Linux distribution, Itda version, and steps to reproduce; remove hostnames, tokens, and other private connection details before sharing logs.

Logo and GitHub profile assets are in [`docs/assets/`](docs/assets/). See the [brand guide](docs/brand.md) for filenames and usage.

## License

A project license has not been selected yet. Dependencies retain their respective licenses.
