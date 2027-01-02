#!/usr/bin/env bash
# Lints the library and its tests with every combination of the features in Cargo.toml, warnings as errors: an
# application may pick any, and an item used by one feature alone is unused, or missing, in a build without it. The
# library comes first on its own, as the tests may switch on features of its dependencies and hide that it needs one.
# The names come from `cargo metadata`, which reads Cargo.toml as Cargo does. CI's job Features runs it, and so does
# scripts/rust-like-ci.sh.
set -euo pipefail
cd "$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"

names=$(cargo metadata --no-deps --format-version 1 | python3 -c '
import json, os, sys
manifest = os.path.join(os.getcwd(), "Cargo.toml")
package = next(p for p in json.load(sys.stdin)["packages"] if p["manifest_path"] == manifest)
features = [name for name in package["features"] if name != "default"]
if not features:
    sys.exit("Cargo.toml has no features to combine")
print("\n".join(features))
')
mapfile -t features <<<"$names"
combinations=$((1 << ${#features[@]}))

for ((combination = 0; combination < combinations; combination++)); do
    # Without a driver the framework's database crate doesn't build.
    set=laravel-rust/database-postgres
    for index in "${!features[@]}"; do
        if ((combination >> index & 1)); then set+=",${features[index]}"; fi
    done
    echo "$((combination + 1))/$combinations $set"
    for targets in --lib --all-targets; do
        cargo clippy "$targets" --quiet --locked --no-default-features --features "$set" -- -D warnings
    done
done
