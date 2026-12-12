//! Which session, cache and queue stores keep tenants apart: those on the database, following the tenant's connection.
//! A store in memory, in files or in a cookie, one pinned to a named connection, or one on Redis would be shared.

use laravel::config::Config;
use laravel::config::cache::StoreConfig;
use laravel::config::queue::ConnectionConfig as QueueConnection;
use laravel::config::session::Driver;

use crate::framework_gaps::redis_prefix;

/// The first store that would let tenants share data, which keeps the application from starting.
pub(crate) fn fault(config: &Config) -> Option<String> {
    session_fault(config)
        .or_else(|| cache_fault(config))
        .or_else(|| queue_fault(config))
}

fn session_fault(config: &Config) -> Option<String> {
    let session = &config.session;
    match &session.driver {
        Driver::Redis => Some(redis_prefix::refused("the session")),
        Driver::Database if session.connection.is_some() => Some(pinned("the session")),
        Driver::Database => None,
        _ => Some("the session has to be on the database, where each tenant keeps its own".to_owned()),
    }
}

fn cache_fault(config: &Config) -> Option<String> {
    let name = &config.cache.default;
    let what = format!("the cache store `{name}`");
    match config.cache.stores.get(name)? {
        StoreConfig::Redis(_) => Some(redis_prefix::refused(&what)),
        StoreConfig::Database(store) if store.connection.is_some() || store.lock_connection.is_some() => {
            Some(pinned(&what))
        }
        StoreConfig::Database(_) | StoreConfig::Discard => None,
        _ => Some(format!(
            "{what} has to be on the database, where each tenant keeps its own"
        )),
    }
}

fn queue_fault(config: &Config) -> Option<String> {
    let name = &config.queue.default;
    let what = format!("the queue connection `{name}`");
    match config.queue.connections.get(name)? {
        QueueConnection::Redis(_) => Some(redis_prefix::refused(&what)),
        QueueConnection::Database(queue) if queue.connection.is_some() => Some(pinned(&what)),
        QueueConnection::Database(_) | QueueConnection::Sync | QueueConnection::Discard => None,
        _ => Some(format!(
            "{what} has to be on the database, where each tenant keeps its own"
        )),
    }
}

fn pinned(what: &str) -> String {
    format!("{what} names a connection of its own, which all tenants would share; leave it on the default connection")
}
