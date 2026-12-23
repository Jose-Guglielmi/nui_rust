#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$repo_root"

cargo check --offline -p ui --no-default-features
cargo build --offline --manifest-path demo20/Cargo.toml -p demo20
cargo build --offline --manifest-path demo20/Cargo.toml -p demo20 --release
cargo test --offline --release -p ui --no-run --test view_release_expansion
cargo build --offline --release --manifest-path demo21/Cargo.toml
