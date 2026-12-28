//! A small application with tenants, and tenants with databases of their own on the test's PostgreSQL server.

use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::task::Poll;

use laravel::config::database::ConnectionConfig;
use laravel::db::{self, AssertSqlSafe, Connection};
use laravel::foundation::ApplicationBuilder;
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::testing::{TestCommand, TestCommandResult};
use laravel::time::Timestamp;
use serde_json::{Value, json};

use laravel_rust_multi_tenant::{DomainKind, TenancyServiceProvider, Tenant, TenantDomain, TenantStatus};

laravel::db::migrations!(fn migrations = "tests/migrations");

pub const CENTRAL: &str = "central.test";

pub fn configure_with(provider: fn() -> TenancyServiceProvider) -> ApplicationBuilder {
    Application::configure()
        // Not the crate's own directory, whose `lang` the application would read as its own.
        .for_testing(concat!(env!("CARGO_MANIFEST_DIR"), "/tests"))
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

/// The application whose domain checks ask the tests' name server, and whose reports [`reported`] counts.
pub fn with_dns() -> Application {
    configure_with(|| TenancyServiceProvider::new().nameservers([crate::dns::dns().address()]))
        .with_errors(|errors, _| {
            errors.report_all(|error| REPORTED.lock().unwrap().push(error.to_string()));
        })
        .refresh_database()
        .create()
}

/// The application as it runs behind its web server on the same machine: it trusts the proxy at the loopback
/// addresses, so the forwarded headers reach it.
pub fn behind_web_server() -> Application {
    configure_with(TenancyServiceProvider::new)
        .with_middleware(|middleware, _| {
            middleware.trust_proxies(["127.0.0.1", "::1"]);
        })
        .refresh_database()
        .create()
}

/// Runs `command`, and fails the test once it hasn't ended in two minutes. A tenant's worker started again and again
/// never lets `--stop-when-empty` end, and the suite would hang instead of failing.
pub async fn bounded(command: TestCommand) -> TestCommandResult {
    laravel::task::select! {
        result = command.into_future() => result,
        () = laravel::task::sleep(std::time::Duration::from_secs(120)) => {
            panic!("the command hadn't ended after two minutes")
        }
    }
}

/// The application whose `tls-ask` answers one question a second.
pub fn with_few_tls_asks() -> Application {
    configure_with(|| TenancyServiceProvider::new().tls_asks_per_second(1))
        .refresh_database()
        .create()
}

/// A tenant's rows only, without a database: enough for what happens before a request runs as the tenant. Its
/// subdomain `<slug>.central.test` is verified and primary.
pub async fn tenant_row(slug: &str, status: TenantStatus) -> Tenant {
    let tenant = create!(Tenant {
        slug: slug,
        name: format!("Tenant {slug}"),
        status: status,
        database: format!("no_database_{slug}"),
        db_username: format!("no_role_{slug}"),
        db_password: "unused",
    })
    .await
    .unwrap();
    create!(TenantDomain {
        tenant_id: tenant.id,
        host: format!("{slug}.{CENTRAL}"),
        kind: DomainKind::Subdomain,
        is_primary: true,
        verified_at: Some(Timestamp::now()),
    })
    .await
    .unwrap();
    tenant
}

/// How many queries the application makes from now on, on any connection, without the sweeps of expired sessions and
/// cache entries, which a request runs by lottery.
pub fn count_queries() -> std::sync::Arc<AtomicUsize> {
    let count = std::sync::Arc::new(AtomicUsize::new(0));
    let counted = std::sync::Arc::clone(&count);
    db::manager().listen(move |query: &db::QueryInfo| {
        let swept = query.sql.contains("\"last_activity\" <")
            || query.sql.contains("\"expiration\" <=")
            || query.sql.contains("cache_locks");
        if !swept {
            counted.fetch_add(1, Ordering::SeqCst);
        }
    });
    count
}

/// What the futures give, polled together as requests that come in at the same time are.
pub async fn all_at_once<F: Future>(futures: Vec<F>) -> Vec<F::Output> {
    let mut pending: Vec<Pin<Box<F>>> = futures.into_iter().map(Box::pin).collect();
    let mut done: Vec<Option<F::Output>> = pending.iter().map(|_| None).collect();
    std::future::poll_fn(|cx| {
        for (future, output) in pending.iter_mut().zip(done.iter_mut()) {
            if output.is_none()
                && let Poll::Ready(value) = future.as_mut().poll(cx)
            {
                *output = Some(value);
            }
        }
        if done.iter().all(Option::is_some) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
    done.into_iter().flatten().collect()
}

/// What `tls-ask` answers about `domain`, asked as the web server asks.
pub async fn tls_asked(app: &Application, domain: &str) -> u16 {
    app.get(format!("/tenancy/tls-ask?domain={domain}"))
        .header("host", "127.0.0.1:8000")
        .await
        .status()
        .as_u16()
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

/// The application of the process tests, on a central database of its own that `processes::Central` makes: their
/// tenants' processes read what the test wrote, so nothing may stay in a test's transaction. Its tenants' processes are
/// this test program again, which runs `processes::child` with the command.
pub fn with_processes() -> Application {
    with_processes_through("")
}

/// [`with_processes`] whose tenants' processes run the shell lines `before` first, with the command in `$1`, as
/// `exit 1` to fail or `exec sleep 600` to hang.
pub fn with_processes_through(before: &str) -> Application {
    processes_app(before, |provider| provider).create()
}

/// [`with_processes`] that makes tenants under `tenants.test`, with the setup command `tenant:setup`.
pub fn with_provisioning() -> Application {
    with_provisioning_through("")
}

/// [`with_provisioning`] whose tenants' processes run the shell lines `before` first, as [`with_processes_through`].
pub fn with_provisioning_through(before: &str) -> Application {
    processes_app(before, provisioning).create()
}

/// [`with_provisioning`] whose provisioning connection is `url`, which an empty one leaves out.
pub fn with_provisioning_at(url: &str) -> Application {
    processes_app("", provisioning)
        .with_env("TENANCY_PROVISION_DATABASE_URL", url)
        .create()
}

/// [`with_provisioning`] whose deleted tenants are dumped into [`dumps`].
pub fn with_deleting() -> Application {
    processes_app("", |provider| provisioning(provider).keep_deleted_in(dumps())).create()
}

/// [`with_deleting`] with the listeners `listen` adds.
pub fn with_deleting_heard_by(listen: fn(&mut laravel::event::Dispatcher)) -> Application {
    processes_app("", |provider| provisioning(provider).keep_deleted_in(dumps()))
        .with_events(move |events, _| listen(events))
        .create()
}

/// [`with_provisioning`] whose deleted tenants are dumped into `dumps` under [`base_path`], named relative to it.
pub fn with_deleting_relative() -> Application {
    std::fs::create_dir_all(base_path()).unwrap();
    processes_app("", |provider| provisioning(provider).keep_deleted_in("dumps"))
        .with_env("APP_BASE_PATH", base_path().to_string_lossy().into_owned())
        .create()
}

/// [`with_provisioning`] whose deleted tenants would be dumped into [`no_folder`].
pub fn with_deleting_into_no_folder() -> Application {
    std::fs::write(no_folder(), "").unwrap();
    processes_app("", |provider| provisioning(provider).keep_deleted_in(no_folder())).create()
}

/// A file where [`with_deleting_into_no_folder`] wants a folder, with a quote and a backslash in its name.
pub fn no_folder() -> PathBuf {
    std::env::temp_dir().join(format!(r"tenancy-test-{}-it\'s no folder", std::process::id()))
}

/// The base path of [`with_deleting_relative`]'s application, one for each test program.
pub fn base_path() -> PathBuf {
    std::env::temp_dir().join(format!("tenancy-test-{}-base", std::process::id()))
}

/// The folder the tenants of [`with_deleting`] are dumped into, one for each test program.
pub fn dumps() -> PathBuf {
    std::env::temp_dir().join(format!("tenancy-test-{}-dumps", std::process::id()))
}

/// `provider` making tenants under `tenants.test`, with the setup command `tenant:setup`.
pub fn provisioning(provider: TenancyServiceProvider) -> TenancyServiceProvider {
    provider.setup_command("tenant:setup").subdomains_of("tenants.test")
}

/// The application of [`with_processes_through`] before it is made, for a test that adds to it.
pub fn processes_app(before: &str, adjust: fn(TenancyServiceProvider) -> TenancyServiceProvider) -> ApplicationBuilder {
    processes_app_at(&database_url(), before, adjust)
}

/// [`processes_app`] on the server of `url`, which may stand in front of the one at `DATABASE_URL`.
pub fn processes_app_at(
    url: &str,
    before: &str,
    adjust: fn(TenancyServiceProvider) -> TenancyServiceProvider,
) -> ApplicationBuilder {
    let base = url.rsplit_once('/').expect("DATABASE_URL names a database").0;
    let program = std::env::current_exe().expect("the test program has a path");
    let script = format!("{before}\nTENANCY_TEST_COMMAND=\"$*\" exec {CHILD}");
    // A test that runs in a program of its own works on the central database its test made.
    let central = std::env::var("TENANCY_TEST_CENTRAL").unwrap_or_else(|_| process_database());
    processes(move || {
        adjust(TenancyServiceProvider::new().program([
            "sh".into(),
            "-c".into(),
            script.clone().into(),
            program.clone().into_os_string(),
        ]))
    })
    .with_env("DATABASE_URL", format!("{base}/{central}"))
    .with_env(
        "TENANCY_PROVISION_DATABASE_URL",
        provisioning_url_at(url, &provisioner(&central), &central),
    )
}

/// The URL of the tests' server.
pub fn database_url() -> String {
    std::env::var("DATABASE_URL").expect("the tests need DATABASE_URL")
}

/// The test program as `processes::child`, the tenant's process, in a shell line that sets `TENANCY_TEST_COMMAND`.
pub const CHILD: &str = r#""$0" --exact processes::child --nocapture --test-threads=1"#;

/// The role that makes the tenants of the central database `central`: no superuser, as on a real server.
pub fn provisioner(central: &str) -> String {
    central.replace("_processes", "_provisioner")
}

/// The provisioning connection as `role`, to the central database `central`.
pub fn provisioning_url(role: &str, central: &str) -> String {
    provisioning_url_at(&database_url(), role, central)
}

/// [`provisioning_url`] on the server of `server`.
fn provisioning_url_at(server: &str, role: &str, central: &str) -> String {
    let mut url = url::Url::parse(server).unwrap();
    url.set_username(role).unwrap();
    url.set_password(Some(PROVISIONER_PASSWORD)).unwrap();
    url.set_path(central);
    String::from(url)
}

pub const PROVISIONER_PASSWORD: &str = "provisioner secret";

/// A central database name of [`with_processes`] for each test, as their tests run at once.
fn process_database() -> String {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    format!(
        "tenancy_test_{}_{}_processes",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// The application in a tenant's process: the environment that `tenants:work` gave it wins over the tests' own.
pub fn tenant_process() -> Application {
    let mut builder = processes(TenancyServiceProvider::new).with_env("QUEUE_CONNECTION", "database");
    for name in [
        "APP_URL",
        "APP_NAME",
        "MAIL_FROM_NAME",
        "CACHE_PREFIX",
        "SESSION_COOKIE",
    ] {
        if let Ok(value) = std::env::var(name) {
            builder = builder.with_env(name, value);
        }
    }
    builder.create()
}

fn processes(provider: impl Fn() -> TenancyServiceProvider + 'static) -> ApplicationBuilder {
    Application::configure()
        // Not the crate's own directory, whose `lang` the application would read as its own.
        .for_testing(concat!(env!("CARGO_MANIFEST_DIR"), "/tests"))
        .with_migrations(migrations())
        .with_providers(move |providers| {
            providers.add(provider());
        })
        .with_schedule(|schedule, _| {
            schedule.call(note_the_minute).every_minute();
        })
        .with_routing(|routing, _| {
            routing.api(|route| {
                route.get("/whoami", whoami);
            });
        })
        .with_commands(|commands, _| {
            commands.discover(env!("CARGO_CRATE_NAME"));
        })
        .with_errors(|errors, _| {
            errors.report_all(|error| REPORTED.lock().unwrap().push(error.to_string()));
        })
        .with_envs([
            // One key for every program of a test, as a tenant's password one encrypted another decrypts.
            ("APP_KEY", "base64:dGVuYW5jeSB0ZXN0cyBzaGFyZSB0aGlzIGtleSEhIUE="),
            ("APP_URL", "http://central.test"),
            ("CACHE_STORE", "database"),
            ("SESSION_DRIVER", "database"),
            ("QUEUE_CONNECTION", "database"),
            ("FEATURE_STORE", "database"),
            ("WORKFLOW_STORE", "database"),
        ])
}

/// What the applications of [`with_processes`] reported, from every test that runs at once.
static REPORTED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The reports so far that contain `text`.
pub fn reported(text: &str) -> usize {
    REPORTED
        .lock()
        .unwrap()
        .iter()
        .filter(|report| report.contains(text))
        .count()
}

/// What a tenant's scheduled task does: notes who it ran as, and queues a job.
async fn note_the_minute() -> laravel::Result<()> {
    let slug = laravel_rust_multi_tenant::current().map_or_default(|tenant| tenant.slug);
    let body = format!("scheduled for {slug}");
    db::query!("INSERT INTO notes (body) VALUES ({body})").insert().await?;
    crate::processes::WriteNote {
        body: "from the scheduler".into(),
    }
    .dispatch()
    .await?;
    Ok(())
}

/// Who the request runs as, and the note in the database it reads.
async fn whoami() -> laravel::Result<Json<Value>> {
    let Some(tenant) = laravel_rust_multi_tenant::current() else {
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
        laravel_rust_multi_tenant::forget(self.tenant.id);
        let admin = server("postgres");
        sql(&admin, format!("DROP DATABASE {} WITH (FORCE)", self.database)).await;
        sql(&admin, format!("DROP ROLE {}", self.database)).await;
    }
}

/// Drops the databases and roles of test runs that ended without dropping them, as a failed test does. Once per run;
/// a run still going, on the same machine, keeps its own: every name a test makes starts with `tenancy_test_<pid>_`.
async fn sweep_leftovers(admin: &Connection) {
    static SWEPT: AtomicBool = AtomicBool::new(false);
    if SWEPT.swap(true, Ordering::Relaxed) {
        return;
    }
    let names: Vec<String> = admin
        .query(
            "SELECT datname FROM pg_database WHERE datname LIKE 'tenancy\\_test\\_%' \
             UNION SELECT rolname FROM pg_roles WHERE rolname LIKE 'tenancy\\_test\\_%'",
        )
        .select_as::<String>()
        .await
        .unwrap();
    for name in names {
        let pid = name.split('_').nth(2).unwrap_or_default();
        if std::path::Path::new(&format!("/proc/{pid}")).exists() {
            continue;
        }
        // A template can't be dropped, as a stopped test of one leaves.
        sql(
            admin,
            format!("UPDATE pg_database SET datistemplate = false WHERE datname = '{name}'"),
        )
        .await;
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

/// A tenant's process on the tests' own database, which its role `postgres` reaches, as `tenants:work` would start it
/// for tenant 7 if that were its database and role.
pub fn as_tenant_process(role: &str) -> ApplicationBuilder {
    let url = std::env::var("DATABASE_URL").expect("the tests need DATABASE_URL");
    let database = url
        .rsplit_once('/')
        .expect("DATABASE_URL names a database")
        .1
        .to_owned();
    configure_with(TenancyServiceProvider::new).with_envs([
        ("TENANCY_TENANT", "7".to_owned()),
        ("TENANCY_TENANT_SLUG", "acme".to_owned()),
        ("TENANCY_TENANT_DATABASE", database),
        ("TENANCY_TENANT_ROLE", role.to_owned()),
    ])
}

/// [`as_tenant_process`] with the role it runs as.
pub fn tenant_seven() -> Application {
    as_tenant_process("postgres").create()
}

/// A folder of one test's own, for the files it and the processes it starts share; it goes when the test ends, failed
/// or not.
pub struct Markers(tempfile::TempDir);

/// The folders made by tests' applications, until their tests take them.
static PREPARED: Mutex<Vec<(&'static str, tempfile::TempDir)>> = Mutex::new(Vec::new());

impl Markers {
    pub fn new() -> Self {
        Self(tempfile::Builder::new().prefix("tenancy-test-").tempdir().unwrap())
    }

    /// The folder of the test `test`, made by its application, which the test takes with [`Markers::take`].
    pub fn prepare(test: &'static str) -> PathBuf {
        let markers = Self::new();
        let path = markers.0.path().to_owned();
        PREPARED.lock().unwrap().push((test, markers.0));
        path
    }

    pub fn take(test: &str) -> Self {
        let mut prepared = PREPARED.lock().unwrap();
        let at = prepared
            .iter()
            .position(|(name, _)| *name == test)
            .expect("the test's application prepared it");
        Self(prepared.swap_remove(at).1)
    }

    pub fn file(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }
}
