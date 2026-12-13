#!/usr/bin/env bash
# A transitive normal dependency still requests the legacy Cargo feature.
# Neither edge may require a Loom runtime outside a model build.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
mkdir -p "$tmp"/{src,helper/src}
cp "$root/Cargo.lock" "$tmp/"
cat > "$tmp/Cargo.toml" <<EOF
[package]
name = "consumer"
version = "0.0.0"
edition = "2024"

[dependencies]
helper = { path = "helper" }
swmr-barrier = { path = "$root" }
EOF
cat > "$tmp/helper/Cargo.toml" <<EOF
[package]
name = "helper"
version = "0.0.0"
edition = "2024"

[dependencies]
swmr-barrier = { path = "$root", features = ["loom"] }
EOF
cat > "$tmp/helper/src/lib.rs" <<'RS'
use swmr_barrier::{Backend, Portable};

pub fn reader() -> Portable {
    Portable.light();
    Portable
}
RS
cat > "$tmp/src/main.rs" <<'RS'
use swmr_barrier::{Backend, Portable};

fn main() {
    let backend: Portable = helper::reader();
    backend.try_heavy().unwrap();
}
RS
cargo run --manifest-path "$tmp/Cargo.toml"
