//! Stand-in for wish F7, a scoped key prefix for the Redis cache, session and queue.
//!
//! The database stores follow the tenant's connection and are apart for free; Redis keys share one prefix per process,
//! so one tenant would read another's cache and sessions. Until laravel-rust scopes the prefix (`cache::using_prefix`),
//! the application doesn't start with a Redis store. Once it does, let [`run`](crate::run) set the tenant's prefix,
//! allow Redis in [`stores`](crate::stores), and delete this file.

/// Why a store on Redis is refused, for the fault that keeps the application from starting.
pub(crate) fn refused(store: &str) -> String {
    format!(
        "{store} is on Redis, whose keys all tenants would share; with tenants it has to be on the database \
         (laravel-rust has no key prefix per tenant yet)"
    )
}
