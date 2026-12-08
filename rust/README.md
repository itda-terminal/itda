# Itda source

This directory contains the Rust application, its embedded assets and its tests.
See the [project README](../README.md) for dependencies, usage and validation.

From the repository root:

```bash
./run.sh
./run.sh --build
cargo test --locked --manifest-path rust/Cargo.toml
```

`run.sh` is the default launcher. `run-rust.sh` is a compatibility alias.
The application does not require Python. The independent SFTP test server
in `tests/fixtures/sftp_server.py` uses Python and Paramiko; the optional Debian
package build also uses Python 3 to collect third-party license notices.
