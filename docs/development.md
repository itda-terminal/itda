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

The local sandbox cannot initialize GTK; CI supplies a virtual X11 display with Xvfb and runs this test there. The GTK suite checks preview resizing, independent download targets for the list and preview, cancellation, disconnected/folder/unselected states, stale preview events, and the download controls at a 240px panel width. It uses fixture files without connecting to saved hosts. All GTK checks run on one test thread. Set `ITDA_UI_SCREENSHOTS` to a directory to capture the real widgets at narrow and normal widths; CI uploads these as the `itda-ui-preview` artifact. Real SSH authentication, mouse interaction, video playback, remote GPU readings, and browser/WebSocket forwarding still require desktop validation. Forward lifecycle tests use a simulated backend rather than a live tunnel.

## Download discoverability: design rationale

Reviewed December 2026 after a user could not find the remote-file download action. Previously, the preview exposed a small floppy-disk Save icon beside zoom and close, while the file browser used a text Download button in another view.

- **Empirical research:** Wiedenbeck (1999), *The use of icons and labels in an end user application program: an empirical study of learning and retention*, Behaviour & Information Technology 18(2), 68–82, DOI [10.1080/014492999119129](https://doi.org/10.1080/014492999119129). The [available abstract](https://openurl.ebsco.com/contentitem/gcd:3974091?crl=f&id=ebsco:gcd:3974091&jrnl=0144929X&sid=ebsco:plink:crawler-gcd) reports stronger initial performance for text-only and icon-plus-text interfaces than icons alone; participants consistently rated icon-plus-text easier to use. This was an older novice-user study, not a measurement of Itda or modern SSH users.
- **Usability guidance:** [NN/g, Icon Usability](https://www.nngroup.com/articles/icon-usability/) recommends persistent text labels rather than hover-only explanations and discusses the low salience of small icons on dense desktop screens. Both entry points now use the same Download label and download icon. The preview action has its own row below the filename, outside the compact zoom/close controls, with a visible local-destination hint.
- **Desktop conventions:** [GNOME HIG, Buttons](https://developer.gnome.org/hig/patterns/controls/buttons.html) recommends short action verbs, disabling unavailable actions, and a single emphasized action per view. Only the preview download is blue; the list toolbar remains neutral. GNOME also prefers icon-or-label outside header bars. Itda deliberately uses both here for consistency between its two entry points and to address the reported discoverability problem; this is a design tradeoff, not full HIG conformance.
- **Practitioner discussions:** [UX Stack Exchange: indicating downloaded documents](https://ux.stackexchange.com/questions/22181/how-to-indicate-that-a-document-has-already-been-downloaded/22186) describes a small informal test in which a download icon was not understood; an answer proposes descriptive button text. [Download progress versus completed content](https://ux.stackexchange.com/questions/65039/best-way-to-differentiate-downloading-content-and-downloaded-content/65040) discusses separating the item from its transfer status. These are anecdotes and design suggestions, not controlled evidence. Itda now keeps transfer feedback separate from folder/preview-loading messages and shows Cancel only while a transfer is active.

The 240px fit, visible label, and action-target regression checks validate implementation, not user discoverability. For a usability check, ask someone unfamiliar with the app to download a file opened from a terminal link, then download a different selected row, without pointing out the buttons. Observe their first action, time to locate Download, wrong-file attempts, and ability to locate the saved file. No measured improvement is claimed without that test.

## Upload interaction and validation

The upload extension follows the existing compact GTK desktop interface and `docs/brand.md`. Design read: a remote file workspace for SSH users, with native controls and ENERGY 1 / RHYTHM 1 / MOTION 1. Upload and Download share a transfer row so navigation remains usable at narrow widths. A labeled upward arrow distinguishes Upload from Download; the active icon theme must provide it. The destination hint uses the existing muted text color, with the full host and path available in its tooltip. Native focus and drag highlighting identify available actions without introducing animation or new colors.

Uploads reuse the authenticated workspace connection. Filenames are encoded as SFTP strings, including spaces, Unicode and shell metacharacters. The transport follows the [SFTP v3 rename rules](https://www.openssh.org/txt/draft-ietf-secsh-filexfer-02.txt) for new files and the advertised [OpenSSH POSIX rename extension](https://github.com/openssh/openssh-portable/blob/master/PROTOCOL) for confirmed replacements. Drops use the [GTK drag-data-received lifecycle](https://docs.gtk.org/gtk3/signal.Widget.drag-data-received.html), accept local file URIs with COPY, and never request deletion of local files.

The upload regression checks cover binary round trips, empty files, special filenames, permission bits, conflicts, non-file rejection, cancellation, local file growth, concurrent creation of a destination, unsupported atomic replacement, and batch preflight without writes. The GTK suite opens the multi-file chooser, cancels it, accepts and rejects overwrite confirmation, checks active/disconnected/loading states, clicks Cancel, verifies partial-completion reporting and ignores stale progress events. It also checks the registered URI drop targets, icon availability, and layout at 420px and 700px; the original 240px preview checks remain in place. Real file-manager pointer drags and an authenticated transfer to a saved host still require desktop validation.

Scoped UI gate for this extension:

- R-02, R-15, R-16, R-17, R-36, R-38 PASS: labels name upload, download, replacement and cancellation; file counts and byte progress come from transfer events.
- R-03, R-25, R-32, R-39 PASS within the native desktop scope: real GTK controls retain the existing focus, hover and disabled states; narrow layouts are asserted in GTK tests. Existing `#68686e` status text contrasts with `#f5f5f7` at more than 5:1. Touch/mobile HTML requirements do not apply to this desktop-only edit.
- R-23, R-24, R-33, R-37 PASS: existing brand, native icons and navigation are reused; features are implemented in Rust source with no generated assets or source-rewriting scripts.
- R-26, R-27, R-35 PASS for automated coverage: file chooser opens and cancels, overwrite confirmation accepts/cancels, Cancel marks the transfer job, disconnected/loading/busy states disable upload, and failure/completion states remain visible. URI parsing and drop registration are tested; a physical drag from another application is not claimed as tested.
- R-01, R-04, R-05, R-06, R-11, R-19, R-20, R-29, R-30, R-31 and C-1..C-5 PASS for the changed controls: existing layout, typography, spacing and palette are retained; the transfer row separates file actions from navigation; icon direction and destination text identify the operation; no decorative motion is added.
- Untouched blocks: page shells, themes, media, marketing content and web performance are outside this edit.

## Build a Debian package

The packaging script creates a local `.deb` and checksum. Published installers are available from [GitHub Releases](https://github.com/itda-terminal/itda/releases).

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

## CI and releases

Two workflows run on GitHub-hosted Ubuntu 22.04 amd64 runners. CI pins Rust 1.100.1, and external actions are pinned to commit SHAs.

- **CI** (`.github/workflows/ci.yml`) runs on branch pushes, pull requests, and manual dispatch. It checks formatting and Clippy, runs unit/SFTP tests and the otherwise-ignored GTK test under Xvfb, builds the release executable and `.deb`, verifies the checksum, and installs the package on the temporary runner. Successful runs retain the installer as an Actions artifact for seven days.
- **Release** (`.github/workflows/release.yml`) runs on `v*` tag pushes. It accepts numeric `vMAJOR.MINOR.PATCH` tags that match `rust/Cargo.toml` and point to a commit on `main`. It calls the same CI workflow and publishes only the package produced by that successful run. `0.x` versions are marked as GitHub prereleases. Existing releases are never overwritten by a rerun.

Build jobs have read-only repository access. Only the final publish job has `contents: write`, using the built-in `GITHUB_TOKEN`; no personal access token or extra repository secret is required. Pull requests cannot trigger the publish job.

To ship the next version, update `version` in `rust/Cargo.toml` and refresh `rust/Cargo.lock` with Cargo. Commit and push those changes to `main`, and wait for CI to pass. Then create and push the matching tag, for example:

```bash
git tag -a v0.1.1 -m "Itda 0.1.1"
git push origin v0.1.1
```

The example assumes the committed package version is already `0.1.1`. Do not reuse or move an existing release tag. The tag workflow repeats validation before uploading the `.deb` and checksum to GitHub Releases. CI artifacts from branch/PR builds are test downloads; only a tag publishes a release.
