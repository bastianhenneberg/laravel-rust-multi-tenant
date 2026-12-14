# Changelog

All notable changes to this crate are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows [Semantic Versioning](https://semver.org).

## Unreleased

### Added

- `TenancyServiceProvider`: the `tenants` and `tenant_domains` tables, the tenant found by the request's host before any
  other middleware, and the checks that keep an application from starting where tenants would share a store, a session
  cookie or broadcast channels, where the central URL would override a tenant's role, or where a tenant's process sees
  the provisioning connection.
- `run` and `current`: work run as a tenant, on its database with its role.
- `Tenant`, `TenantDomain`, `TenantStatus` and `DomainKind`; `connection_name` and `forget`.
- `tenants:work`, `tenants:schedule` and `tenants:migrate`: a tenant's jobs, scheduled tasks and migrations, each in a
  process of the application started for the tenant. A job queued as a tenant marks it in the central database, so no
  process or connection waits per tenant; after each process of a tenant, and hourly for all, the time of its next job
  is noted again. A tenant whose process fails is reported and tried again later each time (`--backoff`), also while new
  jobs come in, without holding up the others; a worker makes way for waiting tenants after `--max-time`, and a
  scheduler still running is not started again. A tenant's process refuses to start unless it runs as the tenant's role
  on the tenant's database. `TenancyServiceProvider::program` names the program they start.
- `Tenant::primary_host`, and `current` in a tenant's process.
- `tenants:create`, `create`, `NewTenant` and the job `ProvisionTenant`: a tenant with its subdomain, a role and a
  database of its own, the application's migrations and its setup command (`TenancyServiceProvider::setup_command`),
  all of it or none of it, through `TENANCY_PROVISION_DATABASE_URL`, which a tenant's process never sees.
  `TenancyServiceProvider::subdomains_of` and `reserved`; `TenantStatus::Provisioning`. A tenant's slug, database and
  role never change.
- `tenants:list`, `tenants:suspend` and `tenants:activate`.
- `tenants:discard` and `discard`: a tenant a killed run left half made is removed, its database only if its role
  owns it. Making a tenant runs to its end, or back, in a task of its own, so a caller that stops waiting doesn't stop
  it halfway; `ProvisionTenant` waits up to 30 minutes. Two runs for one tenant never overlap.
- `create` refuses while the central database, `postgres` or `template1` is open to every role, which a tenant's
  role could then open too.
- A customer's own domain: `Tenant::add_domain`, `Tenant::domain`, `TenantDomain::verify`, `make_primary`, `remove`,
  `find_by_host` and `proof_name`, and the commands `tenants:domains`, `tenants:domains:add`, `tenants:domains:primary`
  and `tenants:domains:remove`. A domain answers once a TXT record at `_tenancy.<host>` shows its token; a name outside
  ASCII is kept in Punycode. Until proven, a domain is a claim: several tenants may claim one host, the first to prove
  it gets it and the other claims are dropped (`Verification::Taken`), so a claim no one proves blocks no one. Only
  records of `_tenancy.<host>` or of its CNAME's target count. One proven row per host and one primary host per tenant,
  which the table enforces.
- `tenants:domains:check`, which the provider schedules every minute in the central scheduler only: claims every 10
  minutes, dropped after 72 hours unproven; proven and lapsed ones daily, at most 1000 a run; one whose record is gone
  for 7 days no longer answers (`TenantDomain::lapsed_at`), is dropped 7 days after that unless its record shows again,
  its tenant's subdomain becomes primary again if it was, and `DomainLapsed` is dispatched. A name server that gives no
  answer changes nothing. `DomainChecks`, `TenancyServiceProvider::domain_checks` and `nameservers`.
- A tenant's other hosts answer `308` to its primary host, with the same path and query.
- `GET /tenancy/tls-ask?domain=<host>` for a web server that gets certificates on demand: `200` for the application's
  own hosts and the proven hosts of active tenants, asked only by the web server on the same machine, at most 20 times
  a second (`TenancyServiceProvider::tls_asks_per_second`).
- Dependency `hickory-resolver` 0.26 (MIT/Apache-2.0), without its default features: the framework has no DNS client,
  and the standard library can't ask for TXT records.
