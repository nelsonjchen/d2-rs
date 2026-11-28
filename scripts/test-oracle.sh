#!/bin/sh
# Oracle test tier (docs/FIXTURES.md): regenerate stale Go-oracle fixtures
# into oracle-cache/fixtures, then run the workspace tests with every crate's
# `oracle-fixtures` feature enabled. Arguments are passed to `cargo test`.
#
#   scripts/test-oracle.sh                      # all oracle-tier tests
#   scripts/test-oracle.sh -p d2-rs-text        # one crate (still regenerates all)
#   D2RS_REGEN_ARGS="--only 'goldmark-*' --jobs 4" scripts/test-oracle.sh -p d2-rs-text
set -eu
repo_root=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo_root"

# Cargo runs native tests by default, so select captures for the same CPU.
if [ -z "${D2RS_GOARCH:-}" ]; then
    case "$(uname -m)" in
        x86_64|amd64) export D2RS_GOARCH=amd64 ;;
        aarch64|arm64) export D2RS_GOARCH=arm64 ;;
    esac
fi

# shellcheck disable=SC2086 # D2RS_REGEN_ARGS is intentionally word-split.
eval "uv run --no-project python scripts/regen-fixtures.py ${D2RS_REGEN_ARGS:---jobs 4}"

if [ "$#" -eq 0 ]; then
    set -- --workspace
fi
# Cargo enables the feature on the packages selected by --workspace or -p.
exec cargo test --features oracle-fixtures "$@"
