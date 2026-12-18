# Laravel Rust Multi-Tenant

This is a community package. It is not made, maintained or endorsed by Laravel. Deutsch: [README.de.md](https://github.com/bastianhenneberg/laravel-rust-multi-tenant/blob/main/README.de.md).

Tenants for applications built with [Laravel for Rust](https://laravel.com/rust/docs): each tenant keeps a PostgreSQL database of its own, and a request runs as the tenant whose host it is made to, at a subdomain or at the customer's own domain.

**Early release.** This package is young, and its API may still change before 1.0. Versions follow semver: a change that breaks your code comes with a new minor version (0.x) and a note in CHANGELOG.md. Report vulnerabilities privately as described in [SECURITY.md](https://github.com/bastianhenneberg/laravel-rust-multi-tenant/blob/main/SECURITY.md).

```rust
use laravel_rust_multi_tenant::TenancyServiceProvider;

providers.add(TenancyServiceProvider::new().central_hosts(["admin.example.com"]));
```

- **A database per tenant, no `tenant_id` anywhere.** Your models, your migrations and every package stay as they are for one customer. A request to a tenant's host runs inside `db::using_connection`, so every query, the session, the cache and the queue go to the tenant's database.
- **A role per tenant.** A tenant's connection signs in with a role that may open its own database and no other tenant's: a query that slipped past the scope still couldn't read another tenant. The central database is closed to it too, once the server is set up as in 4.
- **Found by host, checked before anything else.** The application's own hosts run as nobody; a tenant's verified host runs as the tenant; every other host answers `404` before anything builds a URL from it. A suspended tenant answers `503`.
- **Refuses what would be shared.** A session, cache, queue, feature store or workflow store in memory, in files, in a cookie, on Redis or pinned to a connection of its own would be shared by all tenants, and so would failed jobs and batches on a connection of their own, a session cookie for a parent domain, and broadcasting, whose channel names repeat in every tenant. The application doesn't start with any of them, and a central URL whose query names a user, password, database or options doesn't either: it would override the tenant's role.
- **One query per request.** Finding the tenant is one query on the central database; the tenant's pool opens with its first query and closes its connections after a minute without one.

## Requirements

- Laravel for Rust 0.4 with PostgreSQL. `DATABASE_URL` names the central database, a URL with the `postgres` scheme.
- The session, the default cache store, the default queue connection (or `sync`), the feature store and the default workflow store on the database, none of them on a connection of its own; `SESSION_DOMAIN` unset; broadcasting `log` or off.
- To make tenants: a role that may create databases and roles, no superuser (see 4.).

## 1. Install

```shell
cargo add laravel-rust-multi-tenant
```

## 2. Register the provider

```rust
// src/app.rs
.with_providers(|providers| {
    providers.add(TenancyServiceProvider::new());
})
```

- `central_hosts([...])`: the hosts of the application itself, which run as nobody. The host in `APP_URL` unless set.
- `pool_size(n)`: the connections each tenant keeps open at most; 3 unless set.

The provider replaces the framework's host check (`TrustHosts`, see [Framework gaps](#framework-gaps)) with its own middleware at the start of the global middleware, so an unknown host is turned away before CORS or anything else answers it. Global middleware your application adds runs inside the tenant's scope, unless it prepends it: then it runs before the tenant is known.

### Error pages in the visitor's language

The tenant is found by the first global middleware, so an unknown host (`404`) or a suspended tenant (`503`) is turned away before the application's language middleware runs. The framework renders that refusal's page, `errors/404.html` or `errors/503.html`, after all middleware, outside of any language, so the page shows the bare keys of its texts. Place a middleware first that renders the refusal itself, in the visitor's language, such as with laravel-rust-localization:

```rust
use laravel::http::{Next, middleware};
use laravel::prelude::*;
use laravel_rust_localization::{Detector, Scope, Translator};

/// The refusal of a host, rendered in the visitor's language.
#[middleware]
async fn refusals_in_the_visitors_language(request: Request, next: Next) -> laravel::Result<Response> {
    let translator = laravel::resolve::<Translator>().await?;
    let detector = laravel::resolve::<Detector>().await?;
    let scope = Scope::new((*translator).clone(), detector.detect(&request).locale)
        .with_supported(detector.supported().to_vec());
    let page = !request.expects_json();
    let response = next.run(request).await;

    let status = response.status();
    let page_name = match status {
        StatusCode::NOT_FOUND => "errors.404",
        StatusCode::SERVICE_UNAVAILABLE => "errors.503",
        _ => return Ok(response),
    };
    if !page || response.headers().contains_key("content-type") {
        return Ok(response);
    }

    Ok(scope.run(async move { (status, view(page_name, ())).into_response() }).await)
}

// In `with_middleware`, which runs after the providers: before the package's check.
middleware.prepend(refusals_in_the_visitors_language);
```

The application's `with_middleware` runs after the providers, so `prepend` there puts it before the package's check. A refusal comes to it not yet rendered, without a `Content-Type`; a page a route rendered has one and passes. A JSON client keeps the framework's answer. The middleware runs for every host, also one that no tenant answers at, so it reads no database.

## 3. Migrate

```shell
laravel migrate
```

The central database gets `tenants` and `tenant_domains` next to your own tables.

## 4. A tenant

```sh
laravel tenants:create acme --name "Acme GmbH" --admin boss@acme.example
```

This makes the tenant `acme`, ready at `acme.<host of APP_URL>`, in order:

1. its row and its subdomain, verified and primary, in the central database, still `provisioning`: its host answers `404`, and no command looks at it;
2. a role `<central database>_acme` that may sign in and do nothing else, with a password of 32 random characters, encrypted in the row and given to PostgreSQL only as a SCRAM verifier;
3. a database of the same name, owned by the role and closed to every other (`REVOKE CONNECT, TEMPORARY … FROM PUBLIC`);
4. the application's migrations, in the tenant's process;
5. the application's setup command, if it named one, in the tenant's process;
6. the status `active`.

When a step fails, what this run made is dropped again, and the error names the step; nothing a run didn't make is touched. The steps run in a task of their own, so a caller that stops waiting, as a job past its timeout, doesn't stop them halfway; two runs for one tenant never overlap. A process that is killed does stop them: its tenant stays `provisioning`, a new `tenants:create` for it says so, and `tenants:discard` removes it. A run holds a connection of the central pool for its lock and uses a second one, so the pool needs at least two (`DB_MAX_CONNECTIONS`). The lock is a transaction open for the whole run, migrations and setup command included: give the central connection a direct connection to PostgreSQL, not PgBouncer in transaction mode, and no `idle_in_transaction_session_timeout` for the application's role that a run could outlast. The slug is a DNS label of 1 to 30 characters, a to z, 0 to 9 and `-`, and the database's name has to stay within PostgreSQL's 63 bytes; `www`, `admin`, `api`, the usual mail and name server labels and the first label of each central host are reserved. The slug, the database and the role never change, which the table enforces.

Making roles and databases takes rights the application must not have while it serves requests. They come with a connection of their own, on the central connection's server, which only the console and a worker of its own for the queue `tenancy` get (see 6.):

```sql
CREATE ROLE tenancy_provisioner LOGIN CREATEDB CREATEROLE PASSWORD '...';
```

```sh
TENANCY_PROVISION_DATABASE_URL=postgres://tenancy_provisioner:...@db.example.com/app
```

No superuser, but keep its URL as secret as a superuser's: from PostgreSQL 16 on, a role with `CREATEROLE` keeps the `ADMIN OPTION` on every role it made, and only a superuser can take it away. The provisioning role needs it to remove what a failed run made, and it means the role can take any tenant's role on again, or give it a new password, and so open every tenant's database. It gives a tenant's role up after making its database, which only keeps it from opening one by accident. Give the variable only to the processes that make tenants, in their environment, never in the application's `.env`: every process of the application reads that file, a web server or a tenant's worker as well. A tenant's process is started without the variable and refuses to start when it sees it anyway, from its environment or from `.env`.

A role can open every database whose `CONNECT` is left to `PUBLIC`, as PostgreSQL leaves it on a new server. `create` refuses to make a tenant while the central database, `postgres` or `template1` is open like that: close them first, and any other database on the server that tenants mustn't open, after granting `CONNECT` to the roles that use them:

```sql
GRANT CONNECT ON DATABASE app TO app, tenancy_provisioner;
REVOKE CONNECT, TEMPORARY ON DATABASE app, postgres, template1 FROM PUBLIC;
```

```rust
TenancyServiceProvider::new()
    .subdomains_of("example.com")       // acme.example.com instead of a subdomain of APP_URL's host
    .reserved(["billing", "status"])    // more labels no tenant gets
    .setup_command("tenant:setup")      // run in the new tenant's process, with --admin <email>
```

The setup command is the application's: in the tenant's process it can make the first administrator's account without a password and mail them the link to their first password, which then points to the tenant's own host. Without a setup command, `--admin` is refused. A page that shouldn't wait calls `create_queued(NewTenant::new("acme", "Acme GmbH").admin(email))`: the row and the subdomain come at once, still `provisioning`, and the rest in the job `ProvisionTenant` on the queue `tenancy`, which waits up to 30 minutes for it. A run of the job that fails keeps the row, with why in `Tenant::failure`, until `tenants:discard` or the console removes it.

| Command | Does |
| --- | --- |
| `tenants:create <slug> --name <name> [--admin <email>]` | Makes a tenant, as above; prints its host, never its password |
| `tenants:list` | Id, slug, name, status, primary host and database of each tenant, one left `provisioning` too |
| `tenants:discard <slug>` | Removes a tenant left `provisioning`: its database if its role owns it, its role, and its row |
| `tenants:suspend <slug>` / `tenants:activate <slug>` | Its hosts answer `503`, and no worker or scheduler runs for it / it answers again |
| `tenants:delete <slug>` | Dumps a suspended tenant's database, then drops it with its role and rows (see 6.) |

## 5. A customer's own domain

```sh
laravel tenants:domains:add acme shop.acme.example
```

The domain answers only once its DNS proves it is the customer's: the command prints a TXT record, `_tenancy.shop.acme.example` with a token of 32 random characters, to create next to the CNAME or A record that points at the application. Until the record shows, the host answers `404`, and the web server gets no certificate for it. A name outside ASCII is kept in Punycode; an IP address, a name with a port, one of the application's own hosts, a name under the tenants' subdomains and a host a tenant proved already are refused.

Until it is proven, adding a domain is only a claim. Several tenants may claim the same host, each with a token of its own, so a claim nobody proves keeps no one out: the first tenant whose record shows gets the host, and the other claims to it are dropped. A claim never proven is dropped after 72 hours; adding the domain again gives it a new token. Only TXT records of `_tenancy.<host>` count, or of the name its CNAME leads to; DNSSEC isn't checked, the system's resolver is trusted.

`tenants:domains:check` looks at the DNS of the domains that are due. The provider schedules it every minute in the central scheduler, the application's own `schedule:work`, and each run checks only what is due; the tenants' schedulers don't run it.

| Domain | Checked | Then |
| --- | --- | --- |
| claimed, not proven yet | every 10 minutes | dropped after 72 hours |
| proven | again each day | – |
| proven, record gone | again each day | still answers for 7 days; then it no longer does, and if it was primary, the tenant's subdomain is again |
| lapsed | again each day | answers again when its record shows within another 7 days; dropped after that |

A lapsed domain is reported to the application's error handler, and the event `DomainLapsed` lets the application tell the tenant. When its record shows again within 7 days, the domain answers again, but it doesn't take the primary host back. A name server that gives no answer (a timeout, `SERVFAIL`) changes nothing, so an outage of DNS never takes a domain away. The checks ask the system's name servers, at most 8 at a time, with nothing remembered from one run to the next; the rhythm is the provider's:

```rust
TenancyServiceProvider::new()
    .domain_checks(
        DomainChecks::new()
            .new_every(Duration::from_mins(10))       // a new domain, until it shows its record
            .new_for(Duration::from_hours(72))        // how long a claim may wait for its proof
            .recheck_every(Duration::from_hours(24))  // a proven one
            .lapse_after(Duration::from_hours(7 * 24)),
    )
    .nameservers(["10.0.0.53:53".parse()?])           // instead of the system's, as for a split DNS
```

A tenant answers at one primary host: a request to any other host of the tenant, its subdomain included, answers `308` to the same path and query there, before the session or anything else reads it; the method and the body stay. The target comes from the database, never from the request's own host.

| Command | Does |
| --- | --- |
| `tenants:domains <slug>` | The tenant's hosts: which is primary, whether each answers, and the TXT record each customer's domain needs |
| `tenants:domains:add <slug> <host>` | Adds a customer's domain and prints its TXT record |
| `tenants:domains:primary <host>` | Makes a proven domain the primary host |
| `tenants:domains:remove <host> [--tenant <slug>]` | Removes a customer's domain that isn't primary; `--tenant` names whose claim, when several tenants claim it |
| `tenants:domains:check [--host <host>]` | Drops the claims whose time ran out and checks the domains that are due, or each claim to this one now |

### Certificates on demand

A web server that gets certificates when a host is first asked for, as Caddy's `on_demand_tls`, asks the application first: `GET /tenancy/tls-ask?domain=<host>` answers `200` for an application's own host and a proven host of an active tenant, and `404` for every other name. Caddy then gets certificates only for hosts that answer:

```caddy
{
	on_demand_tls {
		ask http://127.0.0.1:8000/tenancy/tls-ask
	}
}
```

The application answers the question only when the web server itself asks: at a loopback address, from a loopback address, without forwarded headers. From anywhere else the path answers `404` as an unknown one does. The framework drops forwarded headers from a proxy it doesn't trust, so the application has to trust its web server on the same machine (`TRUSTED_PROXIES` with `127.0.0.1` and `::1`), as it does anyway to know its visitors' addresses. An application's own host and an active tenant's are answered every time. Only the names it turns down count: past 20 of them a second in a process of the application (`.tls_asks_per_second(n)`) it answers `429`, which Caddy takes as no. Up to that, each name is one lookup of the host; past it, no name is looked up on its own: the application reads the hosts that answer once a second and finds the name among them. While one question reads them, a host among those read last is answered at once, and any other name waits for the reading, up to a second, instead of reading them too; one still waiting then is answered `429`. So a tenant suspended meanwhile may still get a certificate until that reading ends, a second at most after it began plus the time it takes, which opens nothing: each request to its host is checked as it comes. Only in the first flood after the process started, while a database that answers slowly reads the hosts for the first time, can an active tenant's host be turned down too; Caddy asks again with the next handshake. So a client that tries made-up names at the web server holds up no tenant's certificate and costs the database one query a second, and a host that only now answers is known within a second. `ask` is a global option of Caddy: on one server, one application with tenants can get its certificates on demand.

## 6. Deleting a tenant, and the worker that makes and deletes them

```sh
laravel tenants:suspend acme
laravel tenants:delete acme        # asks for the slug again
```

Only a suspended tenant is deleted, and only once its slug is typed again. Its status becomes `deleting`, its hosts answer `404`, and then, in order: its database is dumped with `pg_dump --format=custom` into `storage/app/tenants/deleted/<slug>-<time>.dump` (`TenancyServiceProvider::keep_deleted_in` names another folder; a relative one is under the application's base path), then the database is dropped with its role, then its rows. The folder belongs to the package: it is set to `0700` on every dump, also when it was there before, so only the application's user may open it, and keep nothing else in it. Each dump is `0600`, written under a hidden name (`.<slug>-<time>.<pid>.dump.tmp`) and named only once it is whole; another dump of the slug in the same second is `<slug>-<time>-2.dump`. The package removes no file there but the hidden one of its own run; one that a stopped run left behind is yours to remove. When the dump fails, nothing is dropped: the tenant is suspended again, with why in `Tenant::failure`. Restore a dump with `pg_restore --create`; remove old dumps as your backups allow. `pg_dump` has to be on the `PATH`, of the server's major version or newer.

What the application keeps of a tenant outside its database, such as its files, the package doesn't know. Once the database and the role are dropped, and before the rows go, it dispatches `TenantDeleted { tenant_id, slug }`; a listener removes the rest, best by queueing a job:

```rust
#[listener]
async fn delete_its_files(deleted: Event<TenantDeleted>) -> laravel::Result<()> {
    DeleteTenantFiles { tenant_id: deleted.tenant_id }.dispatch().await?;
    Ok(())
}
```

When a listener fails, the tenant stays `deleting`, with why in `Tenant::failure`, and deleting it again dispatches the event again: a listener has to do no harm the second time, as deleting a folder that is gone already doesn't. The event comes where the deletion runs, on the worker of the queue `tenancy` below, so a job does the work on the application's own queue.

Making and deleting a tenant from a page runs in the jobs `ProvisionTenant`, `DeleteTenant` and `DiscardTenant` on the queue `tenancy` (`QUEUE`). Give it a worker of its own, the only process besides the console with `TENANCY_PROVISION_DATABASE_URL`:

```sh
TENANCY_PROVISION_DATABASE_URL=... laravel queue:work --queue tenancy
```

The application's other workers leave that queue alone, and this one works no other: a tenant's job never runs where the provisioning URL is. A process that holds the URL marks itself not dumpable when it boots (`PR_SET_DUMPABLE`), so no process of the same user can read its environment from `/proc/<pid>/environ`; a program it starts is readable again, so none gets the URL: a tenant's process starts without it, and `pg_dump`, which dumps a tenant before it is deleted, with nothing of the environment but `PATH`, `HOME` and the language; run the worker as a service in a PID namespace of its own (systemd's `PrivatePIDs=yes`), so the application's other processes don't even see it.

## 7. The console

Pages and MCP tools to look after the tenants: list and find them, make one, suspend, activate and delete it, add a customer's domain, prove it, make it primary or remove it, and set what the application lets the console set for a tenant. Every change is noted to the application, such as for its audit log, in the transaction on the central connection that makes it: when `noted` fails, the change is undone and the caller gets the error, and a job the change queued is never pushed. `noted` runs inside that transaction, so it stays short and sends no mail; what has to follow the change goes into a job or `db::after_commit`. A setting lives in the tenant's database, out of that transaction's reach: it is noted first, and the note is undone when setting it fails.

```rust
use laravel_rust_multi_tenant::{TenantAction, TenantChange, TenantOperator, TenantSetting};

impl TenantOperator for User {
    async fn may_operate_tenants(&self) -> laravel::Result<bool> {
        Ok(self.is_super_admin)
    }

    async fn noted(&self, change: TenantChange) -> laravel::Result<()> {
        // `change.action.name()` is `tenants.created`, `tenants.suspended` and so on; `TenantAction::ALL` lists them.
        Ok(())
    }

    // Optional: read and set in the tenant's scope, as on its own pages.
    async fn tenant_settings(&self) -> laravel::Result<Vec<TenantSetting>> {
        Ok(vec![TenantSetting::switch("billing", "app.modules.billing", Billing::is_on().await?)])
    }
}

routing.web(|route| {
    route.prefix("/super-admin").group(laravel_rust_multi_tenant::routes::<User>);
});
```

`routes` mounts `/tenants` and what changes a tenant below it. At a tenant's host and in a tenant's process they answer `404` before anything else runs, the login too; to someone `may_operate_tenants` says no to, `404` as well, before their input is read. A client that asks for JSON gets JSON. With the feature `ui` a browser gets the pages, built from the application's shadcn/ui components, which `laravel multi-tenant:ui` writes into `resources/js` (`assert_ui_current` in a test of the application keeps them current), and after each change a toast in `flash.toast` whose message is a key of the package's wording, German and English. Making and deleting run on the worker of 6.; the pages follow it until it is done, and show why when it failed.

With the feature `mcp`, `mcp::tools::<Holder>(area)` hands the same actions to laravel-rust-mcp-access as tools (`tenants_list`, `tenant_show`, `tenant_create`, `tenant_suspend`, `tenant_activate`, `tenant_delete`, `tenant_domain_add`, `tenant_domain_remove`, `tenant_domain_primary`, `tenant_domain_check`, `tenant_setting_change`), through the same functions, for the same people (`mcp::TenantHolder`): each asks `may_operate_tenants` before it reads its arguments, and in a tenant's scope the tools are switched off. It runs on laravel-rust-mcp-access 0.11, which runs a writing call again when the database ends it for a conflict with another: what a tool does is written to the central database in the call's transaction, so a call run again does nothing twice, and `tenant_setting_change`, which writes to the tenant's database, sets the same value again.

## No switch at run time

Other packages of this family switch on and off while the application runs. This one doesn't: an application is built with tenants or without them, for example behind a Cargo feature of its own. Switching tenants off while it runs would change which database a request writes to, and a tenant's data would land in the central database.

## Running as a tenant

```rust
use laravel_rust_multi_tenant::{current, run};

let users = run(&tenant, async { User::query().count().await }).await??;

if let Some(tenant) = current() {
    // a request to one of the tenant's hosts, or code inside `run`
}
```

`current()` names the tenant only while its connection is the default one: code that left the scope sees none. Work run as one tenant inside another's returns to the outer tenant when it ends. `run` gives the work a context of its own, as a job gets: what the caller remembered for its request or command, such as a feature flag's value or a `laravel::once` value, the work neither sees nor changes, and no account is signed in inside it; the language the caller chose stays. After a tenant's password changed, `forget(tenant.id)` drops its connection, and the next request makes it again.

What belongs to the whole installation rather than to one tenant, such as a switch of the process all tenants' requests run in, asks `is_central().await?` first: `true` only in the application's own process, for one of its own hosts. The console does the same.

## Jobs, the scheduler and migrations

A tenant's queued jobs, scheduled tasks and migrations run in a process of their own: the application, started again with the tenant's database as `DATABASE_URL`, its primary host in `APP_URL`, its name in `APP_NAME` and its id in `TENANCY_TENANT`. Inside, the default connection is the tenant's, links point to its host, `current()` names it, and mails carry its name: `app_name` in a view, and the sender's name too, unless `MAIL_FROM_NAME` names one other than the application. The cache's prefix and the session's cookie stay the application's, so a job sees what the tenant's requests cached. A mail sent at once in a request to a tenant's host, rather than queued, still carries `APP_NAME`: the framework reads the name once per process, so queue the mails a tenant's visitors get. Three commands start these processes; run the first two as services next to the application's own `queue:work` and `schedule:work`, which keep doing the central work:

| Command | Does |
| --- | --- |
| `tenants:work [--processes 4] [--queue high,default] [--max-time 60] [--backoff 60]` | Starts `queue:work --stop-when-empty` on these queues for each tenant with jobs due, at most `--processes` at once, one per tenant; without `--queue`, the default queue connection's queue. After `--max-time` seconds a worker finishes its job and makes way for the tenants that waited longer; 0 for no limit |
| `tenants:schedule [--processes 4] [--timeout 600] [--backoff 60]` | Once a minute, `schedule:run` for each active tenant, spread over the first 50 seconds; a run longer than `--timeout` seconds is stopped (0 for no limit), and while a tenant's run lasts, its next ones are left out |
| `tenants:migrate [--tenant acme]` | `migrate --force` for each tenant, suspended ones too, one after the other; stops at the first that fails. A tenant without a verified host has the application's own in `APP_URL` |

No process and no connection waits per tenant. A job queued as a tenant notes the time in the tenant's central row, and `tenants:work` reads that column, once a second, with one query. After each process of a tenant the time its next job is due goes back into the column, so a job queued in a tenant's scheduler or migration runs as well, and so does one queued while a tenant is made, as the mail to its first administrator. As a net for jobs nothing noted, `tenants:work` also looks at every tenant's next job, spread over an hour (`--recheck`): one connection to one tenant's database at a time, a few tenants each second. A tenant whose process can't start or fails, or whose database can't be read, is reported to the application's error handler and tried again after `--backoff` seconds, a minute unless set, then twice that, four times, up to half an hour, until it succeeds; jobs queued meanwhile wait for that, and the other tenants go on. The waits last as long as `tenants:work` runs: one started again, as by cron with `--stop-when-empty`, tries a failing tenant with jobs at once, and its waits start over at `--backoff`. `--backoff` is at least 1. A worker's job keeps to the framework's job timeout.

A tenant's process refuses to start unless its default connection signs in as the tenant's role on the tenant's database: an application that builds its default connection without `DATABASE_URL` stops there instead of running a tenant's work centrally. The check runs when the provider boots: register `TenancyServiceProvider` before providers that use the database when they boot.

Connections at most, with `T` tenants busy in the last minute: `T × pool_size` for requests (3 each unless set, closed after a minute unused), plus one for each process of `tenants:work` and of `tenants:schedule` and one for the look at every tenant, plus the central pools. With the defaults and 30 busy tenants that is 99 next to the central pools, about PostgreSQL's default `max_connections` of 100: raise it, or put PgBouncer in front, before that.

A tenant's database gets the application's migrations and not the package's central tables. The tenant's process reads the role's password from `DATABASE_URL` in its environment, which only the same user can read, as it can read `APP_KEY`.

## Framework gaps

Some of what tenants need, Laravel for Rust 0.4 doesn't offer yet. The package stands in for each in one file under `src/framework_gaps/`, which says what replaces it once the framework does:

| Gap | Stand-in today |
| --- | --- |
| Trusted hosts decided at run time | `TrustHosts` replaced by the package's own check |
| A key prefix per tenant for Redis | Redis stores refused with tenants |
| Jobs run with their tenant's connection and host | `tenants:work` starts a worker per tenant |
| Scheduled tasks once per tenant | `tenants:schedule` starts the scheduler per tenant |
| The URL root outside a request | a tenant's process runs with its host in `APP_URL` |
| The application's name per scope | a tenant's process runs with its name in `APP_NAME`; a mail sent at once in a tenant's request carries the application's |
| Migrations for one connection | the central tables are left out in a tenant's process |
| A fresh context for work in another database | `run` makes one through the framework's core crate, which the `laravel` crate doesn't export |

## Limitations

- Files: the package has no disk per tenant yet. A disk on the local file system or one bucket is shared by all tenants; keep each tenant's files under a path of its own.
- A store the application picks by name in code, such as `cache::store("memory")`, isn't checked; only the defaults are.
- A tenant's connection keeps from the central URL only how to reach the server safely (`host`, `port`, `sslmode`, `sslrootcert`, `application_name`, `statement_cache_capacity`; `?host=/run/postgresql` reaches it over its Unix socket), and none of the central connection's first statements (`init_sql`).
- The role's password is encrypted with the application's key. After a new key, keep the old one in `APP_PREVIOUS_KEYS` until every tenant was saved again.
- PostgreSQL only: a tenant is a database and a role on the central connection's server.
- `tenants:work` works the queues named with `--queue` on the default queue connection. A job on another queue, or on another connection, doesn't run in a tenant's process.
- A tenant's process needs the central connection as `DATABASE_URL`, not as typed options. Other connections the application names stay as configured, also in a tenant's process.
- `Tenant::query()` itself runs on the connection that is the default where it is called; `Tenant::serving`, `Tenant::find_central` and `TenantDomain::find_by_host` always read the central database.

## Developing

- `cargo test` needs PostgreSQL at `DATABASE_URL` as a user that may create databases and roles; the tests make a database and a role per tenant and drop them. `pg_dump` and `pg_restore` of the server's major version have to be on the `PATH`. `cargo test --all-features` tests the pages and the MCP tools too.
- `scripts/rust-like-ci.sh` runs CI's Rust job in Docker, `scripts/deny-like-ci.sh` its dependency check.

## License

MIT, see [LICENSE](LICENSE).
