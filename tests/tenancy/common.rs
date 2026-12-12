//! A small application with tenants, and tenants with databases of their own on the test's PostgreSQL server.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use laravel::config::database::ConnectionConfig;
use laravel::db::{self, AssertSqlSafe, Connection};
use laravel::foundation::ApplicationBuilder;
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Value, json};

use laravel_rust_tenancy::{DomainKind, TenancyServiceProvider, Tenant, TenantDomain, TenantStatus};

laravel::db::migrations!(fn migrations = "tests/migrations");

pub const CENTRAL: &str = "central.test";

pub fn configure_with(provider: fn() -> TenancyServiceProvider) -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_migrations(migrations())
        .with_providers(move |providers| {
            providers.add(provider());
        })
        .with_routing(|routing, _| {
            routing.api(|route| {
                route.get("/whoami", whoami);
            });
        })
        .with_envs([
            ("APP_URL", "http://central.test"),
            ("CACHE_STORE", "database"),
            ("SESSION_DRIVER", "database"),
            ("QUEUE_CONNECTION", "sync"),
            ("FEATURE_STORE", "database"),
            ("WORKFLOW_STORE", "database"),
        ])
}

pub fn create() -> Application {
    configure_with(TenancyServiceProvider::new).refresh_database().create()
}

/// The central database of [`in_production`], made by its test.
pub fn production_database() -> String {
    format!("tenancy_test_{}_production", std::process::id())
}

/// The application in production, where the framework checks hosts, which the tests' environment leaves out.
/// `refresh_database` only runs in tests, so its central database is one of its own, which its test makes.
pub fn in_production() -> Application {
    let url = std::env::var("DATABASE_URL").expect("the tests need DATABASE_URL");
    let base = url.rsplit_once('/').expect("DATABASE_URL names a database").0;
    configure_with(TenancyServiceProvider::new)
        .with_envs([
            ("APP_ENV", "production".to_owned()),
            ("DATABASE_URL", format!("{base}/{}", production_database())),
        ])
        .create()
}

/// Who the request runs as, and the note in the database it reads.
async fn whoami() -> laravel::Result<Json<Value>> {
    let Some(tenant) = laravel_rust_tenancy::current() else {
        return Ok(Json(json!({ "tenant": null })));
    };
    let note = db::query!("SELECT body FROM notes").scalar::<String>().await?;
    Ok(Json(json!({ "tenant": tenant.slug, "note": note })))
}

/// A tenant with a database and a role of its own, made outside the test's transaction, and its note.
#[derive(Debug)]
pub struct TestTenant {
    pub tenant: Tenant,
    pub database: String,
}

impl TestTenant {
    /// A tenant at `host`, verified unless `verified` is false.
    pub async fn at(slug: &str, host: &str, verified: bool) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let database = format!(
            "tenancy_test_{}_{}_{slug}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let password = format!("pw '{slug}' @/:?#");
        let admin = server("postgres");
        sweep_leftovers(&admin).await;
        sql(
            &admin,
            format!(
                "CREATE ROLE {database} LOGIN PASSWORD '{}'",
                password.replace('\'', "''")
            ),
        )
        .await;
        sql(&admin, format!("CREATE DATABASE {database} OWNER {database}")).await;
        sql(&admin, format!("REVOKE CONNECT ON DATABASE {database} FROM PUBLIC")).await;
        let own = as_role(&database, &database, &password);
        sql(&own, "CREATE TABLE notes (body text NOT NULL)".to_owned()).await;
        sql(&own, format!("INSERT INTO notes VALUES ('note of {slug}')")).await;
        own.disconnect();

        let tenant = create!(Tenant {
            slug: slug,
            name: format!("Tenant {slug}"),
            status: TenantStatus::Active,
            database: &database,
            db_username: &database,
            db_password: &password,
        })
        .await
        .unwrap();
        create!(TenantDomain {
            tenant_id: tenant.id,
            host: host,
            kind: DomainKind::Subdomain,
            is_primary: true,
            verified_at: verified.then(Timestamp::now),
        })
        .await
        .unwrap();
        Self { tenant, database }
    }

    pub async fn drop(self) {
        laravel_rust_tenancy::forget(self.tenant.id);
        let admin = server("postgres");
        sql(&admin, format!("DROP DATABASE {} WITH (FORCE)", self.database)).await;
        sql(&admin, format!("DROP ROLE {}", self.database)).await;
    }
}

/// Drops the databases and roles of test runs that ended without dropping them, as a failed test does. Once per run;
/// a run still going, on the same machine, keeps its own.
async fn sweep_leftovers(admin: &Connection) {
    static SWEPT: AtomicBool = AtomicBool::new(false);
    if SWEPT.swap(true, Ordering::Relaxed) {
        return;
    }
    let names: Vec<String> = admin
        .query("SELECT datname FROM pg_database WHERE datname LIKE 'tenancy\\_test\\_%' UNION SELECT rolname FROM pg_roles WHERE rolname LIKE 'tenancy\\_test\\_%'")
        .select_as::<String>()
        .await
        .unwrap();
    for name in names {
        let pid = name.split('_').nth(2).unwrap_or_default();
        if std::path::Path::new(&format!("/proc/{pid}")).exists() {
            continue;
        }
        sql(admin, format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)")).await;
        sql(admin, format!("DROP ROLE IF EXISTS {name}")).await;
    }
}

/// A connection to `database` on the test's server, outside the test's transaction.
pub fn server(database: &str) -> Connection {
    let url = std::env::var("DATABASE_URL").expect("the tests need DATABASE_URL");
    let base = url.rsplit_once('/').expect("DATABASE_URL names a database").0;
    db::manager()
        .connect(ConnectionConfig::new(format!("{base}/{database}")).max_connections(1))
        .unwrap()
}

/// A connection to `database` as `role`, outside the test's transaction.
pub fn as_role(database: &str, role: &str, password: &str) -> Connection {
    let mut url = url::Url::parse(&std::env::var("DATABASE_URL").expect("the tests need DATABASE_URL")).unwrap();
    url.set_path(database);
    url.set_username(role).unwrap();
    url.set_password(Some(password)).unwrap();
    db::manager()
        .connect(ConnectionConfig::new(String::from(url)).max_connections(1))
        .unwrap()
}

pub async fn sql(connection: &Connection, statement: String) {
    connection.query(AssertSqlSafe(statement)).unprepared().await.unwrap();
}
