# laravel-rust-multi-tenant

An open-source Laravel for Rust package for tenants: one PostgreSQL database and one role per tenant, found by the host a
request is made to, with no `tenant_id` column anywhere. The crate is meant to be read and reused by others, so it is
held to library standards, not application standards. It follows the `laravel-rust-packages` pattern of all our
packages, the same layout, CI and README as the others, with one exception: it has no switch at run time. An
application is built with or without tenants; switching them off while it runs could send a tenant's data to the central
database.

## Layout

- The crate is the repository root: `src/`, its central migrations in `database/migrations/`, tests of the public API in
  `tests/tenancy/` (a test application with the migrations in `tests/migrations/`, and tenants with databases and roles
  of their own on the test server), inner workings in the modules' own tests.
- `src/framework_gaps/` — one file per thing laravel-rust doesn't offer yet, each saying what replaces it. Nothing
  outside it works around the framework.
- `.agents/skills/` — agent skills (see Skills below).

## Commands

- Lint: `cargo clippy --all-targets --locked -- -D warnings`
- Test: `cargo test --locked`. The tests need PostgreSQL at `DATABASE_URL` as a user that may create databases and
  roles (CI's `postgres`); they make a database and a role per tenant and drop them, and a later run drops what a failed
  one left behind.
- Format: `cargo fmt --all`
- Docs: `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --features laravel-rust/database-postgres --locked`
- Package: `cargo package --locked --features laravel-rust/database-postgres`
- Features: `scripts/check-features.sh` lints the library and its tests with every combination of them, as CI's job
  Features does.
- Dependencies: `cargo deny check`; `scripts/deny-like-ci.sh` runs it as CI does (needs Docker).
- CI's Rust: `scripts/rust-like-ci.sh` runs the Rust and Features jobs with the Rust CI pins (`.github/rust-version`),
  in Docker, with a PostgreSQL of its own. Run it on a clean checkout: `cargo package` refuses uncommitted changes.

## Skills

Load the relevant skill under `.agents/skills/` (Claude Code finds them through `.claude/skills`; `skills-lock.json`
pins the ones installed with `npx skills add`):

- `writing-laravel-rust-apps` — locating the version-matched framework docs (`scripts/docs-path.mjs`), structure and
  Rust style. Never guess a Laravel for Rust API from Laravel for PHP.
- `database-and-models`, `queues-and-workflows`, `auth-and-authorization`, `inertia-frontend`,
  `testing-laravel-rust-apps` — the framework parts this crate builds on.
- `ai-sdk` — agents and tools with the framework's AI SDK, which this crate doesn't use.
- `rust-best-practices` — general Rust: borrowing, errors, clippy, docs.

When skills disagree, the Laravel for Rust skills win for anything the framework covers.

## Rules for the crate

- Follow the [Rust API Guidelines](https://rust-lang.github.io/api-guidelines/checklist.html) and the
  [Pragmatic Rust Guidelines](https://microsoft.github.io/rust-guidelines/). The public API reads like Laravel's:
  names say the effect, no boolean arguments, every public item documented.
- Lints live in `Cargo.toml` (the Pragmatic Rust Guidelines' set, plus: no `unsafe`, no
  `unwrap`/`expect`/`panic!`/`todo!` outside tests, no `#[allow]`); `lib.rs` adds `missing_docs` and
  `missing_debug_implementations`. Fix a lint rather than silencing it; when silencing is right, use
  `#[expect(.., reason = "..")]`.
- Errors are `laravel::Result`; no panics in library code.
- Fail closed: an unknown host answers `404`, a store tenants would share keeps the application from starting, and
  `current()` names a tenant only while its connection is the default. Every such rule has a test that fails when the
  rule is taken out.
- A stand-in for a missing framework feature lives in `src/framework_gaps/`, one file per wish, used from one place.
- Every new dependency is justified (license, maintenance, why the framework doesn't cover it) in a comment next to
  it; `cargo deny check` stays green.
- No dead code, leftovers or comments that narrate the code; comments only for a non-obvious *why*.
- Every text exists in English and German.
- Semver: anything public (types, functions, tables) changes only in a new minor version while the crate is 0.x, with a
  `CHANGELOG.md` entry.
