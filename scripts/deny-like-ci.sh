#!/usr/bin/env bash
# Runs `cargo deny` the way CI's Dependencies job does: in the image of the pinned
# cargo-deny-action, with its toolchain and a fresh advisory database. A local `cargo deny check`
# uses the local toolchain and a cached advisory database, and can pass where CI fails.
set -euo pipefail

root=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
workflow="$root/.github/workflows/ci.yml"
sha=$(sed -n 's/.*EmbarkStudios\/cargo-deny-action@\([0-9a-f]\{40\}\).*/\1/p' "$workflow")
rust=$(sed -n "/cargo-deny-action@/,/^ *- /s/^ *rust-version: *'\{0,1\}\([0-9.]*\)'\{0,1\}$/\1/p" "$workflow")
image="laravel-rust-multi-tenant-deny:$sha"
context=$(mktemp -d)
trap 'rm -rf "$context"' EXIT

for file in Dockerfile entrypoint.sh; do
    curl -fsSL -o "$context/$file" \
        "https://raw.githubusercontent.com/EmbarkStudios/cargo-deny-action/$sha/$file"
done
chmod +x "$context/entrypoint.sh"
docker build -q -t "$image" "$context" >/dev/null

# The action's defaults: log level warn, ./Cargo.toml, --all-features, check.
docker run --rm -v "$root:/github/workspace:ro" -w /github/workspace "$image" \
    "$rust" "" "" "" --log-level warn --manifest-path ./Cargo.toml --all-features check ""
