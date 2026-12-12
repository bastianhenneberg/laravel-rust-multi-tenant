//! Stand-ins for what laravel-rust 0.3 doesn't offer yet. Each file stands in for one wish, says what replaces it once
//! the framework offers it, and is used from one place only, so swapping it back touches that file and that place.
//!
//! | Wish | Stand-in | Used from |
//! | --- | --- | --- |
//! | F1 Global job middleware | one worker per tenant (next step) | `tenants:work` |
//! | F2 Migration sets per connection | central migrations only outside a tenant (next step) | the provider |
//! | F3 Scheduled tasks once per scope | one scheduler per tenant (next step) | `tenants:work` |
//! | F4 Scoped URL root outside a request | the tenant's worker runs with its `APP_URL` (next step) | `tenants:work` |
//! | F5 `refresh_database` for more connections | tenant databases migrated before the tests (next step) | `testing` |
//! | F6 Trusted hosts decided at run time | [`trusted_hosts`] | the provider |
//! | F7 Scoped key prefix for Redis stores | [`redis_prefix`] | the store checks |

pub(crate) mod redis_prefix;
pub(crate) mod trusted_hosts;
