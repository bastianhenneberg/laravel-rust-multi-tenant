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
  process or connection waits per tenant. `TenancyServiceProvider::program` names the program they start.
- `Tenant::primary_host`, and `current` in a tenant's process.
