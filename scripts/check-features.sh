#!/usr/bin/env bash
# Lints the library with every combination of the features in Cargo.toml, warnings as errors: an application may pick
# any, and an item used by one feature alone is unused, or missing, in a build without it. Only the library, as the
# tests bring features of their own along. CI's job Features runs it, and so does scripts/rust-like-ci.sh.
set -euo pipefail
cd "$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"

mapfile -t features < <(sed -n '/^\[features\]/,/^\[/s/^\([a-z-]*\) = .*/\1/p' Cargo.toml | grep -vx default)
combinations=$((1 << ${#features[@]}))
((combinations > 1)) || { echo "Cargo.toml has no features to combine" >&2 && exit 1; }

for ((combination = 0; combination < combinations; combination++)); do
    # Without a driver the framework's database crate doesn't build.
    set=laravel-rust/database-postgres
    for index in "${!features[@]}"; do
        if ((combination >> index & 1)); then set+=",${features[index]}"; fi
    done
    echo "$((combination + 1))/$combinations $set"
    cargo clippy --lib --quiet --locked --no-default-features --features "$set" -- -D warnings
done
