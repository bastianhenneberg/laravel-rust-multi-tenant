# Changelog

All notable changes to this crate are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows [Semantic Versioning](https://semver.org).

## Unreleased

### Added

- `TenancyServiceProvider`: the `tenants` and `tenant_domains` tables, the tenant found by the request's host, and the
  checks that keep an application from starting where tenants would share a store.
- `run` and `current`: work run as a tenant, on its database with its role.
- `Tenant`, `TenantDomain`, `TenantStatus` and `DomainKind`; `connection_name` and `forget`.
