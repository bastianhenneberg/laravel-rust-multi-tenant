# Laravel Rust Tenancy

Tenants for applications built with [Laravel for Rust](https://laravel.com/rust/docs): each tenant keeps a PostgreSQL database of its own, and a request runs as the tenant whose host it is made to, at a subdomain or at the customer's own domain.

This is a community package. It is not made, maintained or endorsed by Laravel. Deutsch: [README.de.md](https://github.com/bastianhenneberg/laravel-rust-tenancy/blob/main/README.de.md).

**Unreleased.** This package is being built; its API will change before its first release. Report vulnerabilities privately as described in [SECURITY.md](https://github.com/bastianhenneberg/laravel-rust-tenancy/blob/main/SECURITY.md).

```rust,ignore
use laravel_rust_tenancy::TenancyServiceProvider;

providers.add(TenancyServiceProvider::new().central_hosts(["admin.example.com"]));
```

- **A database per tenant, no `tenant_id` anywhere.** Your models, your migrations and every package stay as they are for one customer. A request to a tenant's host runs inside `db::using_connection`, so every query, the session, the cache and the queue go to the tenant's database.
- **A role per tenant.** A tenant's connection signs in with a role that may open its database and no other: a query that slipped past the scope still couldn't read another tenant.
- **Found by host, checked before anything else.** The application's own hosts run as nobody; a tenant's verified host runs as the tenant; every other host answers `404` before anything builds a URL from it. A suspended tenant answers `503`.
- **Refuses what would be shared.** A session, cache, queue, feature store or workflow store in memory, in files, in a cookie, on Redis or pinned to a connection of its own would be shared by all tenants, and so would failed jobs and batches on a connection of their own, a session cookie for a parent domain, and broadcasting, whose channel names repeat in every tenant. The application doesn't start with any of them, and a central URL whose query names a user, password, database or options doesn't either: it would override the tenant's role.
- **One query per request.** Finding the tenant is one query on the central database; the tenant's pool opens with its first query and closes its connections after a minute without one.

## Requirements

- Laravel for Rust 0.3 with PostgreSQL. `DATABASE_URL` names the central database, a URL with the `postgres` scheme.
- The session, the default cache store, the default queue connection (or `sync`), the feature store and the default workflow store on the database, none of them on a connection of its own; `SESSION_DOMAIN` unset; broadcasting `log` or off.
- To make tenants: a role that may create databases and roles (a later version makes tenants; today you make them yourself).

## 1. Install

```shell
cargo add laravel-rust-tenancy
```

## 2. Register the provider

```rust,ignore
// src/app.rs
.with_providers(|providers| {
    providers.add(TenancyServiceProvider::new());
})
```

- `central_hosts([...])`: the hosts of the application itself, which run as nobody. The host in `APP_URL` unless set.
- `pool_size(n)`: the connections each tenant keeps open at most; 3 unless set.

The provider replaces the framework's host check (`TrustHosts`, see [Framework gaps](#framework-gaps)) with its own middleware at the start of the global middleware, so an unknown host is turned away before CORS or anything else answers it. Global middleware your application adds runs inside the tenant's scope, unless it prepends it: then it runs before the tenant is known.

## 3. Migrate

```shell
laravel migrate
```

The central database gets `tenants` and `tenant_domains` next to your own tables.

## 4. A tenant

A tenant is a row in `tenants` with the name of its database and its role, the role's password encrypted with the application's key, and at least one verified row in `tenant_domains`. Today you make the database and role yourself:

```sql
CREATE ROLE tenant_acme LOGIN PASSWORD '...';
CREATE DATABASE tenant_acme OWNER tenant_acme;
REVOKE CONNECT ON DATABASE tenant_acme FROM PUBLIC;
```

```rust,ignore
let tenant = create!(Tenant {
    slug: "acme",
    name: "Acme",
    status: TenantStatus::Active,
    database: "tenant_acme",
    db_username: "tenant_acme",
    db_password: &password,
})
.await?;
create!(TenantDomain {
    tenant_id: tenant.id,
    host: "acme.example.com",
    kind: DomainKind::Subdomain,
    is_primary: true,
    verified_at: Some(Timestamp::now()),
})
.await?;
```

## No switch at run time

Other packages of this family switch on and off while the application runs. This one doesn't: an application is built with tenants or without them, for example behind a Cargo feature of its own. Switching tenants off while it runs would change which database a request writes to, and a tenant's data would land in the central database.

## Running as a tenant

```rust,ignore
use laravel_rust_tenancy::{current, run};

let users = run(&tenant, async { User::query().count().await }).await??;

if let Some(tenant) = current() {
    // a request to one of the tenant's hosts, or code inside `run`
}
```

`current()` names the tenant only while its connection is the default one: code that left the scope sees none. Work run as one tenant inside another's returns to the outer tenant when it ends. After a tenant's password changed, `forget(tenant.id)` drops its connection, and the next request makes it again.

## Framework gaps

Some of what tenants need, Laravel for Rust 0.3 doesn't offer yet. The package stands in for each in one file under `src/framework_gaps/`, which says what replaces it once the framework does:

| Gap | Stand-in today |
| --- | --- |
| Trusted hosts decided at run time | `TrustHosts` replaced by the package's own check |
| A key prefix per tenant for Redis | Redis stores refused with tenants |

## Limitations

- Files: the package has no disk per tenant yet. A disk on the local file system or one bucket is shared by all tenants; keep each tenant's files under a path of its own.
- A store the application picks by name in code, such as `cache::store("memory")`, isn't checked; only the defaults are.
- A tenant's connection keeps from the central URL only how to reach the server safely (`sslmode`, `sslrootcert`, `application_name`, `statement-cache-capacity`), and none of the central connection's first statements (`init_sql`).
- The role's password is encrypted with the application's key. After a new key, keep the old one in `APP_PREVIOUS_KEYS` until every tenant was saved again.

- PostgreSQL only: a tenant is a database and a role on the central connection's server.
- Queued jobs, scheduled tasks and migrations per tenant come in the next versions. Until then, dispatch nothing from a tenant's request to a queue other than `sync`.
- `Tenant::query()` itself runs on the connection that is the default where it is called; `Tenant::serving` and `Tenant::find_central` always read the central database.

## Developing

- `cargo test` needs PostgreSQL at `DATABASE_URL` as a user that may create databases and roles; the tests make a database and a role per tenant and drop them.
- `scripts/rust-like-ci.sh` runs CI's Rust job in Docker, `scripts/deny-like-ci.sh` its dependency check.

## License

MIT, see [LICENSE](LICENSE).
