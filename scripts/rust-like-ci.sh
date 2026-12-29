#!/usr/bin/env bash
# Runs the steps of CI's Rust and Features jobs with the Rust they use, .github/rust-version, in Docker, against a
# Postgres 18 of its own as CI's service. The local toolchain may be another one, and a newer clippy finds what an
# older one doesn't. `scripts/rust-like-ci.sh 1.102.0` tries another version, as before raising .github/rust-version.
# Run it on a clean checkout: `cargo package` refuses uncommitted changes. The Rust comes from rustup on the image
# rust:1, and the image with it is kept: Docker Hub may get the image of a release only days after it.
#
# Downloads and builds are kept in ~/.cache/laravel-rust-multi-tenant-ci/<version>, owned by you; delete the folder
# to free the space. The database is kept in memory and removed at the end, with its network.
set -euo pipefail

root=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
version=${1:-$(cat "$root/.github/rust-version")}
shear=$(sed -n 's/.*tool: cargo-shear@\([0-9.]*\).*/\1/p' "$root/.github/workflows/ci.yml")
image="laravel-rust-multi-tenant-ci:$version"
cache="${XDG_CACHE_HOME:-$HOME/.cache}/laravel-rust-multi-tenant-ci/$version"
run="laravel-rust-multi-tenant-ci-$$"
mkdir -p "$cache/cargo" "$cache/target"

# The quick checks come first. The spelling needs only Git and Perl, so it runs outside the image.
echo "== scripts/check-spelling.sh"
"$root/scripts/check-spelling.sh"

# With pg_dump and pg_restore of the server's version, from PostgreSQL's own repository: deleting a tenant dumps its
# database.
docker build -q -t "$image" - >/dev/null <<EOF
FROM rust:1
RUN rustup toolchain install $version --profile minimal -c rustfmt,clippy && rustup default $version
RUN cargo install cargo-shear --version $shear --locked --root /usr/local
RUN apt-get update && apt-get install -y --no-install-recommends postgresql-common \\
 && /usr/share/postgresql-common/pgdg/apt.postgresql.org.sh -y \\
 && apt-get install -y --no-install-recommends postgresql-client-18 && rm -rf /var/lib/apt/lists/*
EOF

cleanup() {
    docker rm -fv "$run-postgres" >/dev/null 2>&1 || true
    docker network rm "$run" >/dev/null 2>&1 || true
}
trap cleanup EXIT
docker network create "$run" >/dev/null
docker run -d --name "$run-postgres" --network "$run" --network-alias postgres --tmpfs /var/lib/postgresql \
    -e POSTGRES_PASSWORD=postgres -e POSTGRES_DB=laravel postgres:18-alpine >/dev/null
until docker exec "$run-postgres" pg_isready -U postgres -h 127.0.0.1 >/dev/null 2>&1; do sleep 1; done

# As yourself, so nothing in the repository or the cache belongs to root.
docker run --rm --network "$run" --user "$(id -u):$(id -g)" \
    -v "$root:/work" -w /work \
    -v "$cache/cargo:/cache/cargo" -v "$cache/target:/cache/target" \
    -e CARGO_HOME=/cache/cargo -e CARGO_TARGET_DIR=/cache/target -e CARGO_BUILD_BUILD_DIR=/cache/target \
    -e HOME=/tmp -e CARGO_TERM_COLOR=always -e CARGO_INCREMENTAL=0 \
    -e DATABASE_URL=postgres://postgres:postgres@postgres:5432/laravel \
    "$image" bash -euo pipefail -c '
        step() { echo "== $*"; "$@"; }
        rustc --version
        step cargo shear --deny-warnings --locked
        step cargo fmt --all --check
        step cargo clippy --all-targets --all-features --locked -- -D warnings
        step scripts/check-features.sh
        step cargo test --all-features --locked
        # The crate without its optional features, as an application without Inertia or MCP gets it.
        step cargo clippy --all-targets --locked -- -D warnings
        step cargo test --locked
        RUSTDOCFLAGS="-D warnings" step cargo doc --no-deps --all-features --features laravel-rust/database-postgres --locked
        step cargo package --locked --features laravel-rust/database-postgres
        step cargo package --locked --all-features --features laravel-rust/database-postgres
    '
