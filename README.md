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

## Jobs, the scheduler and migrations

A tenant's queued jobs, scheduled tasks and migrations run in a process of their own: the application, started again with the tenant's database as `DATABASE_URL`, its primary host in `APP_URL` and its id in `TENANCY_TENANT`. Inside, the default connection is the tenant's, links point to its host, and `current()` names it. Three commands start these processes; run the first two as services next to the application's own `queue:work` and `schedule:work`, which keep doing the central work:

| Command | Does |
| --- | --- |
| `tenants:work [--processes 4] [--queue high,default] [--max-time 60] [--backoff 60]` | Starts `queue:work --stop-when-empty` on these queues for each tenant with jobs due, at most `--processes` at once, one per tenant; without `--queue`, the default queue connection's queue. After `--max-time` seconds a worker finishes its job and makes way for the tenants that waited longer; 0 for no limit |
| `tenants:schedule [--processes 4] [--timeout 600] [--backoff 60]` | Once a minute, `schedule:run` for each active tenant, spread over the first 50 seconds; a run longer than `--timeout` seconds is stopped (0 for no limit), and while a tenant's run lasts, its next ones are left out |
| `tenants:migrate [--tenant acme]` | `migrate --force` for each tenant, suspended ones too, one after the other; stops at the first that fails. A tenant without a verified host has the application's own in `APP_URL` |

No process and no connection waits per tenant. A job queued as a tenant notes the time in the tenant's central row, and `tenants:work` reads that column, once a second, with one query. After each process of a tenant the time its next job is due goes back into the column, so a job queued in a tenant's scheduler or migration runs as well. As a net for jobs nothing noted, `tenants:work` also looks at every tenant's next job, spread over an hour (`--recheck`): one connection to one tenant's database at a time, a few tenants each second. A tenant whose process can't start or fails, or whose database can't be read, is reported to the application's error handler and tried again after `--backoff` seconds, a minute unless set, then twice that, four times, up to half an hour, until it succeeds; jobs queued meanwhile wait for that, and the other tenants go on. A worker's job keeps to the framework's job timeout.

A tenant's process refuses to start unless its default connection signs in as the tenant's role on the tenant's database: an application that builds its default connection without `DATABASE_URL` stops there instead of running a tenant's work centrally. The check runs when the provider boots: register `TenancyServiceProvider` before providers that use the database when they boot.

Connections at most, with `T` tenants busy in the last minute: `T × pool_size` for requests (3 each unless set, closed after a minute unused), plus one for each process of `tenants:work` and of `tenants:schedule` and one for the look at every tenant, plus the central pools. With the defaults and 30 busy tenants that is 99 next to the central pools, about PostgreSQL's default `max_connections` of 100: raise it, or put PgBouncer in front, before that.

A tenant's database gets the application's migrations and not the package's central tables. The tenant's process reads the role's password from `DATABASE_URL` in its environment, which only the same user can read, as it can read `APP_KEY`.

## Framework gaps

Some of what tenants need, Laravel for Rust 0.3 doesn't offer yet. The package stands in for each in one file under `src/framework_gaps/`, which says what replaces it once the framework does:

| Gap | Stand-in today |
| --- | --- |
| Trusted hosts decided at run time | `TrustHosts` replaced by the package's own check |
| A key prefix per tenant for Redis | Redis stores refused with tenants |
| Jobs run with their tenant's connection and host | `tenants:work` starts a worker per tenant |
| Scheduled tasks once per tenant | `tenants:schedule` starts the scheduler per tenant |
| The URL root outside a request | a tenant's process runs with its host in `APP_URL` |
| Migrations for one connection | the central tables are left out in a tenant's process |

## Limitations

- Files: the package has no disk per tenant yet. A disk on the local file system or one bucket is shared by all tenants; keep each tenant's files under a path of its own.
- A store the application picks by name in code, such as `cache::store("memory")`, isn't checked; only the defaults are.
- A tenant's connection keeps from the central URL only how to reach the server safely (`sslmode`, `sslrootcert`, `application_name`, `statement_cache_capacity`), and none of the central connection's first statements (`init_sql`).
- The role's password is encrypted with the application's key. After a new key, keep the old one in `APP_PREVIOUS_KEYS` until every tenant was saved again.
- PostgreSQL only: a tenant is a database and a role on the central connection's server.
- `tenants:work` works the queues named with `--queue` on the default queue connection. A job on another queue, or on another connection, doesn't run in a tenant's process.
- A tenant's process needs the central connection as `DATABASE_URL`, not as typed options. Other connections the application names stay as configured, also in a tenant's process.
- `Tenant::query()` itself runs on the connection that is the default where it is called; `Tenant::serving` and `Tenant::find_central` always read the central database.

## Developing

- `cargo test` needs PostgreSQL at `DATABASE_URL` as a user that may create databases and roles; the tests make a database and a role per tenant and drop them.
- `scripts/rust-like-ci.sh` runs CI's Rust job in Docker, `scripts/deny-like-ci.sh` its dependency check.

## License

MIT, see [LICENSE](LICENSE).
