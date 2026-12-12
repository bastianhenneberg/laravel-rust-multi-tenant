//! Which stores keep tenants apart: those on the database, following the tenant's connection. A store in memory, in
//! files or in a cookie, one pinned to a named connection, or one on Redis would be shared by all tenants; so would a
//! session cookie for a parent domain, and a broadcast channel, whose names repeat in every tenant.

use laravel::config::Config;
use laravel::config::broadcasting::ConnectionConfig as Broadcaster;
use laravel::config::cache::StoreConfig;
use laravel::config::features::Store as FeatureStore;
use laravel::config::queue::{ConnectionConfig as QueueConnection, FailedJobs};
use laravel::config::session::Driver;
use laravel::config::workflow::StoreConfig as WorkflowStore;

use crate::framework_gaps::redis_prefix;

/// The first store that would let tenants share data, which keeps the application from starting.
pub(crate) fn fault(config: &Config) -> Option<String> {
    session_fault(config)
        .or_else(|| cache_fault(config))
        .or_else(|| queue_fault(config, &config.queue.default))
        .or_else(|| jobs_fault(config))
        .or_else(|| features_fault(config))
        .or_else(|| workflow_fault(config))
        .or_else(|| broadcasting_fault(config))
}

fn session_fault(config: &Config) -> Option<String> {
    let session = &config.session;
    match &session.driver {
        Driver::Redis => Some(redis_prefix::refused("the session")),
        Driver::Database if session.connection.is_some() => Some(pinned("the session")),
        Driver::Database if session.domain.is_some() => Some(
            "the session cookie is set for a domain, so all tenants under it would share one; leave `SESSION_DOMAIN` \
             unset"
                .to_owned(),
        ),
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

fn queue_fault(config: &Config, name: &str) -> Option<String> {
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

/// Failed jobs and batches are written where the job ran.
fn jobs_fault(config: &Config) -> Option<String> {
    if let FailedJobs::Database(failed) = &config.queue.failed
        && failed.connection.is_some()
    {
        return Some(pinned("the failed jobs' table"));
    }
    config
        .queue
        .batches
        .connection
        .is_some()
        .then(|| pinned("the job batches' table"))
}

fn features_fault(config: &Config) -> Option<String> {
    let features = &config.features;
    match &features.store {
        FeatureStore::Database if features.connection.is_some() => Some(pinned("the feature store")),
        FeatureStore::Database => None,
        _ => Some("the feature store has to be on the database, where each tenant keeps its own".to_owned()),
    }
}

fn workflow_fault(config: &Config) -> Option<String> {
    let name = &config.workflow.default;
    let what = format!("the workflow store `{name}`");
    match config.workflow.stores.get(name)? {
        WorkflowStore::Database(store) if store.connection.is_some() => Some(pinned(&what)),
        WorkflowStore::Database(_) => None,
        _ => Some(format!(
            "{what} has to be on the database, where each tenant keeps its own"
        )),
    }
}

/// Channel names such as `App.User.1` repeat in every tenant, so a broadcast would reach another tenant's listeners.
fn broadcasting_fault(config: &Config) -> Option<String> {
    let broadcasting = &config.broadcasting;
    match broadcasting.connections.get(&broadcasting.default)? {
        Broadcaster::Log | Broadcaster::Discard => {}
        _ => {
            return Some(format!(
                "the broadcaster `{}` would send every tenant's events to the same channels; tenants can't broadcast \
                 yet",
                broadcasting.default
            ));
        }
    }
    queue_fault(config, broadcasting.queue_connection.as_deref()?)
}

fn pinned(what: &str) -> String {
    format!("{what} names a connection of its own, which all tenants would share; leave it on the default connection")
}
