//! Stand-ins for what laravel-rust 0.4 doesn't offer yet. Each file stands in for one wish, says what replaces it once
//! the framework offers it, and is used from one place only, so swapping it back touches that file and that place.
//!
//! | Wish | Stand-in | Used from |
//! | --- | --- | --- |
//! | F1 Global job middleware | [`tenant_processes`]: a worker per tenant with jobs due | provider, `tenants:work` |
//! | F2 Migration sets per connection | [`migration_sets`]: central migrations only outside a tenant | the provider |
//! | F3 Scheduled tasks once per scope | [`tenant_processes`]: `schedule:run` per tenant | `tenants:schedule` |
//! | F4 Scoped URL root outside a request | [`tenant_processes`]: a tenant's process has its `APP_URL` | the same |
//! | F5 `refresh_database` for more connections | tenants' databases migrated before the tests (step 7) | `testing` |
//! | F6 Trusted hosts decided at run time | [`trusted_hosts`] | the provider |
//! | F7 Scoped key prefix for Redis stores | [`redis_prefix`] | the store checks |
//! | F8 A fresh context for work in another database | [`own_context`] | [`run`](crate::run) |
//! | F9 A scheduled command within a debug build's stack (#1278) | [`own_task`] | `tenants:domains:check` |

pub(crate) mod migration_sets;
pub(crate) mod own_context;
pub(crate) mod own_task;
pub(crate) mod redis_prefix;
pub(crate) mod tenant_processes;
pub(crate) mod trusted_hosts;
