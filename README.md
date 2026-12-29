# Laravel Rust Multi-Tenant

Tenants for [Laravel for Rust](https://github.com/laravel/rust-framework) applications: a PostgreSQL database and a
role per tenant, found by the host a request is made to.

This is a community package. It is not made, maintained or endorsed by Laravel.

[![crates.io](https://img.shields.io/crates/v/laravel-rust-multi-tenant.svg)](https://crates.io/crates/laravel-rust-multi-tenant)
[![docs.rs](https://img.shields.io/docsrs/laravel-rust-multi-tenant)](https://docs.rs/laravel-rust-multi-tenant)
[![CI](https://github.com/bastianhenneberg/laravel-rust-multi-tenant/actions/workflows/ci.yml/badge.svg)](https://github.com/bastianhenneberg/laravel-rust-multi-tenant/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/crates/l/laravel-rust-multi-tenant.svg)](LICENSE)

[Deutsch](README.de.md)

- **A database per tenant, no `tenant_id` anywhere.** A request to a tenant's host runs every query, the session, the
  cache and the queue on the tenant's database; your models and migrations stay as they are.
- **A role per tenant**, which opens its own database and no other tenant's.
- **Found by host, checked first.** An unknown host answers `404` before anything else runs, a suspended tenant `503`.
- **Refuses what tenants would share.** The application doesn't start with a session, cache or queue in memory, in
  files or on Redis, or with a session cookie for a parent domain.
- **A customer's own domain**, proven by a DNS record, with an answer for a web server that gets certificates on
  demand, such as Caddy.
- **Tenants made, suspended and deleted** from the console, from pages with the `ui` feature and from MCP tools with
  `mcp`; a deleted tenant's database is dumped first.
- **Workers and schedulers per tenant.** `tenants:work` starts a worker for each tenant with jobs due,
  `tenants:schedule` runs each tenant's schedule, `tenants:migrate` migrates them all.

PostgreSQL only.

## Quick start

Laravel for Rust 0.7 · Rust 1.99. You need PostgreSQL 16 or later, with the session, the cache, the queue and the other
stores the guide lists on the database, and, to make tenants, a second role that may create databases and roles: its
URL, `TENANCY_PROVISION_DATABASE_URL`, goes only to the processes that make tenants, never into `.env`.

```sh
cargo add laravel-rust-multi-tenant
```

```rust
use laravel_rust_multi_tenant::TenancyServiceProvider;

providers.add(TenancyServiceProvider::new().central_hosts(["admin.example.com"]));
```

```sh
laravel migrate
```

Before the first tenant, create that role and close the central database (here `app`, used by the role `app`),
`postgres` and `template1` to `PUBLIC`: `tenants:create` refuses while they are open.

```sql
CREATE ROLE tenancy_provisioner LOGIN CREATEDB CREATEROLE PASSWORD '...';
GRANT CONNECT ON DATABASE app TO app, tenancy_provisioner;
REVOKE CONNECT, TEMPORARY ON DATABASE app, postgres, template1 FROM PUBLIC;
```

```sh
TENANCY_PROVISION_DATABASE_URL=postgres://tenancy_provisioner:...@db.example.com/app \
    laravel tenants:create acme --name "Acme Corp"
```

The [guide on docs.rs](https://docs.rs/laravel-rust-multi-tenant) sets the server up step by step and says how tenants
run, their own domains, deletion, workers and what the framework doesn't offer yet.

## Why this and not laravel-rust-tenancy

Other tenancy crates for Laravel for Rust are on crates.io. Closest to this one is
[`laravel-rust-tenancy`](https://crates.io/crates/laravel-rust-tenancy), in beta at the end of 2026: a database per
tenant too, on PostgreSQL and MySQL with a role of its own if you turn that on. It also runs on SQLite, finds the
tenant by path or header as well, keeps files and broadcasts per tenant, and brings backups, impersonation and stored
settings per tenant. [`laravel-tenanted`](https://crates.io/crates/laravel-tenanted) starts from SQLite files and
picks the tenant from the session, for one login that switches between organizations. Take one of them if you need any
of that: this package has none of it.

This package does less and is stricter about it. It runs on PostgreSQL only, and every tenant always has its own role,
so a query that slipped past the scope still can't read another tenant. It refuses to start while tenants would share
the store of sessions, the cache, the queue or the feature flags; files are up to the application. And it brings what
running tenants for customers takes: their own domains, proven by a DNS record and with on-demand certificates, and
making, suspending and deleting tenants from pages and MCP tools as well as the console.

Some of what tenants need, Laravel for Rust 0.7 doesn't offer yet. The package stands in for each gap in one file under
`src/framework_gaps/`, and one of them uses a type of the framework's core crate, `laravel-rust-core`, that the
`laravel` crate doesn't export. An update of the framework can break it until the gap closes.

## Status

Early and moving with Laravel for Rust (0.x). A minor version can break your code; every break is listed in the
[CHANGELOG](CHANGELOG.md) with the steps to upgrade. Security fixes go to the latest minor version: report a
vulnerability privately as described in [SECURITY.md](SECURITY.md).

## License

MIT, see [LICENSE](LICENSE).
