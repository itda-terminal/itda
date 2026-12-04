#!/usr/bin/env bash
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")"

# Compatibility entry point; run.sh is the canonical launcher.
exec ./run.sh "$@"
