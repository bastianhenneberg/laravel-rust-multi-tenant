# Changelog

All notable changes to this crate are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows [Semantic Versioning](https://semver.org).

## Unreleased

### Added

- `TenancyServiceProvider`: the `tenants` and `tenant_domains` tables, the tenant found by the request's host before any
  other middleware, and the checks that keep an application from starting where tenants would share a store, a session
  cookie or broadcast channels, or where the central URL would override a tenant's role.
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
