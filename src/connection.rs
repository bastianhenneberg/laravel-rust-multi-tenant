//! A tenant's connection: the central one's server, with the tenant's database and role.

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use laravel::config::database::{ConnectionConfig, Source};
use laravel::db;

use crate::Tenant;
use crate::settings::Settings;

/// A pool that sat unused this long closes its connections, so a server with many tenants keeps few open.
const IDLE: Duration = Duration::from_secs(60);

/// The name a tenant's connection is registered under.
#[must_use]
pub fn connection_name(tenant_id: i64) -> String {
    format!("tenant_{tenant_id}")
}

/// Registers the tenant's connection unless it is registered already, and returns its name. Lazy: its pool opens with
/// the first query.
pub(crate) fn register(tenant: &Tenant, settings: &Settings) -> laravel::Result<String> {
    // Two requests of a tenant that isn't registered yet would each register it, and the second would replace the
    // first's pool while its queries run.
    static REGISTERING: Mutex<()> = Mutex::new(());

    let name = connection_name(tenant.id);
    let _registering = REGISTERING.lock().unwrap_or_else(PoisonError::into_inner);
    if db::manager().connection(&name).is_err() {
        db::manager().add_connection(name.clone(), config_for(tenant, settings)?);
    }
    Ok(name)
}

/// Drops the tenant's connection, as after its password changed; the next use registers it again.
pub fn forget(tenant_id: i64) {
    db::manager().remove_connection(&connection_name(tenant_id));
}

fn config_for(tenant: &Tenant, settings: &Settings) -> laravel::Result<ConnectionConfig> {
    let base = settings
        .base
        .as_ref()
        .ok_or_else(|| laravel::abort_with(500, "the tenancy package has no central connection"))?;
    let mut config = base.clone();
    config.source = source_for(&base.source, &tenant.database, &tenant.db_username, &tenant.db_password)?;
    config.max_connections = settings.pool_size;
    config.idle_timeout = Some(IDLE.into());
    // A tenant has one database; replicas of the central one aren't its.
    config.write = None;
    config.read = None;
    config.sticky = false;
    Ok(config)
}

/// The central connection's source with the tenant's database, role and password.
fn source_for(central: &Source, database: &str, username: &str, password: &str) -> laravel::Result<Source> {
    match central {
        Source::Url(url) => {
            let mut url = url::Url::parse(url).map_err(|error| unsupported().context(error.to_string()))?;
            if !matches!(url.scheme(), "postgres" | "postgresql") {
                return Err(unsupported());
            }
            url.set_path(database);
            url.set_username(username).map_err(|()| unsupported())?;
            url.set_password(Some(password)).map_err(|()| unsupported())?;
            Ok(Source::Url(url.into()))
        }
        Source::Postgres(options) => {
            let mut options = options.clone();
            options.database = Some(database.to_owned());
            username.clone_into(&mut options.username);
            options.password = Some(password.to_owned());
            Ok(Source::Postgres(options))
        }
        _ => Err(unsupported()),
    }
}

/// Whether the central connection is one a tenant's connection can be made from.
pub(crate) fn is_postgres(central: &Source) -> bool {
    match central {
        Source::Url(url) => url::Url::parse(url).is_ok_and(|url| matches!(url.scheme(), "postgres" | "postgresql")),
        Source::Postgres(_) => true,
        _ => false,
    }
}

fn unsupported() -> laravel::Error {
    laravel::abort_with(
        500,
        "the central connection isn't a PostgreSQL URL a tenant's connection can be made from",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url_of(source: &Source) -> &str {
        match source {
            Source::Url(url) => url,
            other => panic!("expected a URL, got {other:?}"),
        }
    }

    #[test]
    fn a_tenants_url_is_the_central_one_with_its_database_and_role() {
        let central = Source::Url("postgres://app:secret@db.internal:5433/central?sslmode=require".to_owned());

        let source = source_for(&central, "tenant_acme", "tenant_acme", "p@ss/w:rd?#'").unwrap();

        assert_eq!(
            url_of(&source),
            "postgres://tenant_acme:p%40ss%2Fw%3Ard%3F%23'@db.internal:5433/tenant_acme?sslmode=require"
        );
    }

    #[test]
    fn only_postgres_can_hold_tenants() {
        for url in ["mysql://app@db/central", "sqlite::memory:", "not a url"] {
            let central = Source::Url(url.to_owned());
            assert!(!is_postgres(&central), "{url}");
            assert!(source_for(&central, "t", "t", "pw").is_err(), "{url}");
        }
        assert!(is_postgres(&Source::Url("postgresql://app@db/central".to_owned())));
    }
}
