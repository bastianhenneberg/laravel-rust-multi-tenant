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

/// The tenant's connection: the central one's with the tenant's database, role and pool.
pub(crate) fn config_for(tenant: &Tenant, settings: &Settings) -> laravel::Result<ConnectionConfig> {
    let base = settings
        .base
        .as_ref()
        .ok_or_else(|| laravel::abort_with(500, "the tenancy package has no central connection"))?;
    tenant_config(
        base,
        settings.pool_size,
        &tenant.database,
        &tenant.db_username,
        &tenant.db_password,
    )
}

/// The central connection's configuration with the tenant's database, role and pool.
fn tenant_config(
    base: &ConnectionConfig,
    pool_size: u32,
    database: &str,
    username: &str,
    password: &str,
) -> laravel::Result<ConnectionConfig> {
    let mut config = base.clone();
    config.source = source_for(&base.source, database, username, password)?;
    config.max_connections = pool_size;
    config.idle_timeout = Some(IDLE.into());
    // A tenant has one database; replicas of the central one aren't its.
    config.write = None;
    config.read = None;
    config.sticky = false;
    // What the central connection runs first, such as a `SET ROLE`, could act as the central role.
    config.init_sql = Vec::new();
    Ok(config)
}

/// The parameters a central URL's query may carry: how to reach the server safely. The framework's PostgreSQL driver
/// reads the query after the rest of the URL, so every other one it reads, `user`, `password`, `dbname`, `options` or a
/// client certificate, would override the tenant's role or database. `host` and `port` name the server, the central
/// one's and so the tenants': `?host=/run/postgresql` is how a URL reaches it over its Unix socket.
const KEPT_PARAMETERS: [&str; 8] = [
    "host",
    "port",
    "sslmode",
    "ssl-mode",
    "sslrootcert",
    "application_name",
    "statement_cache_capacity",
    "statement-cache-capacity",
];

/// Why a tenant's connection can't be made from the central connection's source, if it can't.
pub(crate) fn central_fault(central: &Source) -> Option<String> {
    match central {
        Source::Url(url) => {
            let Ok(url) = url::Url::parse(url) else {
                return Some("the default connection's URL can't be read".to_owned());
            };
            if !matches!(url.scheme(), "postgres" | "postgresql") {
                return Some("tenants need the default connection on PostgreSQL".to_owned());
            }
            url.query_pairs()
                .find(|(name, _)| !KEPT_PARAMETERS.contains(&name.as_ref()))
                .map(|(name, _)| {
                    format!(
                        "the default connection's URL names `{name}` in its query, which would override a tenant's role \
                         or database; only {} may be there",
                        KEPT_PARAMETERS.join(", ")
                    )
                })
        }
        Source::Postgres(options) => (options.options.is_some()
            || options.ssl_client_cert.is_some()
            || options.ssl_client_key.is_some())
        .then(|| {
            "the default connection names server options or a client certificate, which a tenant's role would sign in \
             with; leave them out"
                .to_owned()
        }),
        _ => Some("tenants need the default connection on PostgreSQL".to_owned()),
    }
}

/// The central connection's source with the tenant's database, role and password; its query holds only
/// [`KEPT_PARAMETERS`], or [`central_fault`] refuses it.
fn source_for(central: &Source, database: &str, username: &str, password: &str) -> laravel::Result<Source> {
    if let Some(fault) = central_fault(central) {
        return Err(unsupported().context(fault));
    }
    match central {
        Source::Url(url) => {
            let mut url = url::Url::parse(url).map_err(|error| unsupported().context(error.to_string()))?;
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

fn unsupported() -> laravel::Error {
    laravel::abort_with(
        500,
        "the central connection isn't a PostgreSQL URL a tenant's connection can be made from",
    )
}

#[cfg(test)]
mod tests {
    use laravel::config::database::PostgresOptions;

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
    fn a_tenant_reaches_the_central_server_over_its_socket_too() {
        let central = Source::Url("postgres://app@localhost/central?host=/run/postgresql&port=5433".to_owned());

        let source = source_for(&central, "central_acme", "central_acme", "pw").unwrap();

        assert_eq!(
            url_of(&source),
            "postgres://central_acme:pw@localhost/central_acme?host=/run/postgresql&port=5433"
        );
    }

    #[test]
    fn only_postgres_can_hold_tenants() {
        for url in ["mysql://app@db/central", "sqlite::memory:", "not a url"] {
            let central = Source::Url(url.to_owned());
            assert!(central_fault(&central).is_some(), "{url}");
            assert!(source_for(&central, "t", "t", "pw").is_err(), "{url}");
        }
        assert_eq!(
            central_fault(&Source::Url("postgresql://app@db/central".to_owned())),
            None
        );
    }

    #[test]
    fn a_query_that_would_override_the_tenants_role_is_refused() {
        for parameter in [
            "user=postgres",
            "password=x",
            "dbname=central",
            "options=-c%20role%3Dpostgres",
            "sslcert=/c",
            "sslkey=/k",
        ] {
            let central = Source::Url(format!("postgres://app:secret@db/central?sslmode=require&{parameter}"));
            let fault = central_fault(&central).unwrap_or_else(|| panic!("{parameter} should be refused"));
            assert!(fault.contains("would override a tenant's role or database;"), "{fault}");
            assert!(source_for(&central, "t", "t", "pw").is_err(), "{parameter}");
        }
    }

    #[test]
    fn typed_options_get_the_tenants_database_and_role() {
        let mut central = PostgresOptions::new();
        central.username = "app".to_owned();
        central.password = Some("secret".to_owned());
        central.database = Some("central".to_owned());

        let Source::Postgres(tenant) =
            source_for(&Source::Postgres(central), "tenant_acme", "tenant_acme", "pw").unwrap()
        else {
            panic!("expected typed options");
        };

        assert_eq!(tenant.database.as_deref(), Some("tenant_acme"));
        assert_eq!(tenant.username, "tenant_acme");
        assert_eq!(tenant.password.as_deref(), Some("pw"));
    }

    #[test]
    fn typed_options_that_would_sign_in_as_the_central_role_are_refused() {
        let refused: [fn(&mut PostgresOptions); 3] = [
            |options| options.options = Some("-c role=postgres".to_owned()),
            |options| options.ssl_client_cert = Some("/client.crt".into()),
            |options| options.ssl_client_key = Some("/client.key".into()),
        ];
        assert_eq!(central_fault(&Source::Postgres(PostgresOptions::new())), None);
        for set in refused {
            let mut options = PostgresOptions::new();
            set(&mut options);
            let central = Source::Postgres(options);
            assert!(central_fault(&central).is_some_and(|fault| fault.contains("leave them out")));
            let error = source_for(&central, "t", "t", "pw").unwrap_err();
            assert_eq!(error.status().as_u16(), 500);
        }
    }

    #[test]
    fn a_tenants_pool_is_its_own() {
        let mut base = ConnectionConfig::new("postgres://app:secret@db/central");
        base.init_sql = vec![laravel::db::SqlStr::from_static("SET ROLE postgres")];
        base.sticky = true;

        let config = tenant_config(&base, 2, "tenant_acme", "tenant_acme", "pw").unwrap();

        assert_eq!(config.max_connections, 2);
        assert_eq!(config.idle_timeout.map(Duration::from), Some(IDLE));
        assert!(config.write.is_none() && config.read.is_none() && !config.sticky);
        assert!(
            config.init_sql.is_empty(),
            "the central connection's first statements stay with it"
        );
    }
}
