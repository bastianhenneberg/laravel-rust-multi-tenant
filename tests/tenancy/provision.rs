//! Making a tenant: a role and a database of its own, migrated and set up in the tenant's process, all of it or none
//! of it, by a provisioning role that is no superuser.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use laravel::console::command;
use laravel::db::{self, AssertSqlSafe, Connection};
use laravel::process::Process;
use laravel::testing::prelude::*;

use laravel_rust_multi_tenant::{NewTenant, Tenant, TenantDomain, TenantStatus, run};

use crate::common::{self, Markers, PROVISIONER_PASSWORD, bounded};
use crate::processes::{Central, WriteNote};

/// What the application sets up in a new tenant's process: notes who it ran as, for whom, and what it could see.
#[command("tenant:setup")]
async fn setup(
    /// The first administrator.
    #[arg(long)]
    admin: Option<String>,
) -> laravel::Result<u8> {
    let slug = laravel_rust_multi_tenant::current().map_or_default(|tenant| tenant.slug);
    let url = std::env::var("DATABASE_URL").unwrap_or_default();
    let password = url::Url::parse(&url)
        .ok()
        .and_then(|url| url.password().map(str::to_owned))
        .unwrap_or_default();
    let arguments = std::env::args().collect::<Vec<_>>().join(" ");
    let body = format!(
        "setup of {slug} for {} at {}, provisioning seen: {}, password in arguments: {}",
        admin.as_deref().unwrap_or("nobody"),
        laravel::config().app.url,
        std::env::var("TENANCY_PROVISION_DATABASE_URL").is_ok(),
        !password.is_empty() && arguments.contains(&password),
    );
    db::default_connection()?
        .query("CREATE TABLE IF NOT EXISTS setup_notes (body text NOT NULL)")
        .unprepared()
        .await?;
    db::query!("INSERT INTO setup_notes (body) VALUES ({body})")
        .insert()
        .await?;
    if admin.as_deref() == Some("mail@example.test") {
        db::default_connection()?
            .query("CREATE TABLE notes (body text NOT NULL)")
            .unprepared()
            .await?;
        WriteNote {
            body: "mail to the first admin".into(),
        }
        .dispatch()
        .await?;
    }
    Ok(u8::from(admin.as_deref() == Some("fail@example.test")))
}

/// The central database of [`common::with_provisioning`] and its provisioning role, which may create databases and
/// roles and is no superuser.
pub(crate) struct Provisioning {
    central: Central,
    role: String,
}

impl Provisioning {
    pub(crate) async fn make(app: &Application) -> Self {
        let central = Central::make(app).await;
        let role = common::provisioner(&central.0);
        let admin = common::server("postgres");
        common::sql(
            &admin,
            format!("CREATE ROLE {role} LOGIN CREATEDB CREATEROLE PASSWORD '{PROVISIONER_PASSWORD}'"),
        )
        .await;
        common::sql(
            &admin,
            format!(
                "GRANT CONNECT ON DATABASE {0} TO {role}; REVOKE CONNECT, TEMPORARY ON DATABASE {0} FROM PUBLIC",
                central.0
            ),
        )
        .await;
        close_the_servers_databases(&admin).await;
        let own = connect(&common::provisioning_url(&role, &central.0));
        let superuser = own
            .query("SELECT rolsuper FROM pg_roles WHERE rolname = current_user")
            .scalar::<bool>()
            .await
            .unwrap();
        assert_eq!(superuser, Some(false), "the provisioning role is no superuser");
        own.disconnect();
        Self { central, role }
    }

    /// The tenant's database's and role's name for `slug`.
    pub(crate) fn name(&self, slug: &str) -> String {
        format!("{}_{slug}", self.central.0)
    }

    pub(crate) async fn drop(self) {
        for tenant in Tenant::query().get().await.unwrap_or_default() {
            laravel_rust_multi_tenant::forget(tenant.id);
        }
        let admin = common::server("postgres");
        let pattern = format!("{}\\_%", self.central.0);
        let names: Vec<String> = admin
            .query(AssertSqlSafe(format!(
                "SELECT datname FROM pg_database WHERE datname LIKE '{pattern}' \
                 UNION SELECT rolname FROM pg_roles WHERE rolname LIKE '{pattern}'"
            )))
            .select_as::<String>()
            .await
            .unwrap();
        for name in names {
            common::sql(&admin, format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)")).await;
            common::sql(&admin, format!("DROP ROLE IF EXISTS {name}")).await;
        }
        // Its privilege on the central database goes with that database.
        self.central.drop().await;
        common::sql(&admin, format!("DROP ROLE {}", self.role)).await;
    }

    /// Whether the provisioning role may act as `role`, as it does while it is the role's owner; having made the role,
    /// it is always a member that may only administer it.
    pub(crate) async fn acts_as(&self, role: &str) -> bool {
        common::server("postgres")
            .query(AssertSqlSafe(format!(
                "SELECT pg_has_role('{}', '{role}', 'SET')",
                self.role
            )))
            .scalar::<bool>()
            .await
            .unwrap()
            .unwrap_or_default()
    }

    pub(crate) async fn databases(&self) -> i64 {
        self.count("pg_database", "datname").await
    }

    pub(crate) async fn roles(&self) -> i64 {
        self.count("pg_roles", "rolname").await
    }

    async fn count(&self, catalog: &str, column: &str) -> i64 {
        common::server("postgres")
            .query(AssertSqlSafe(format!(
                "SELECT COUNT(*) FROM {catalog} WHERE {column} LIKE '{}\\_%'",
                self.central.0
            )))
            .scalar::<i64>()
            .await
            .unwrap()
            .unwrap_or_default()
    }
}

/// Closes `postgres` and `template1` to every role, as a server set up for tenants has them, once and one program at a
/// time: two changes to one database's privileges at once fail. So can one while the server itself updates the
/// database's row, such as autovacuum does, with `tuple concurrently updated`, which a few tries outlast. The tests'
/// server is a throwaway one.
async fn close_the_servers_databases(admin: &Connection) {
    static CLOSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if CLOSED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    common::sql(
        admin,
        "DO $$ BEGIN \
             PERFORM pg_advisory_xact_lock(7310); \
             FOR attempt IN 1..9 LOOP \
                 BEGIN \
                     REVOKE CONNECT, TEMPORARY ON DATABASE postgres, template1 FROM PUBLIC; \
                     RETURN; \
                 EXCEPTION WHEN internal_error THEN \
                     PERFORM pg_sleep(0.05 * attempt); \
                 END; \
             END LOOP; \
             REVOKE CONNECT, TEMPORARY ON DATABASE postgres, template1 FROM PUBLIC; \
         END $$"
            .to_owned(),
    )
    .await;
}

fn connect(url: &str) -> Connection {
    db::manager()
        .connect(laravel::config::database::ConnectionConfig::new(url.to_owned()).max_connections(1))
        .unwrap()
}

/// Whether `role` with `password` can open `database`.
pub(crate) async fn opens(database: &str, role: &str, password: &str) -> bool {
    let connection = common::as_role(database, role, password);
    let opened = connection.query("SELECT 1").scalar::<i32>().await.is_ok();
    connection.disconnect();
    opened
}

async fn setup_notes(tenant: &Tenant) -> Vec<String> {
    run(tenant, async {
        db::query!("SELECT body FROM setup_notes").select_as::<String>().await
    })
    .await
    .unwrap()
    .unwrap()
}

pub(crate) async fn tenant(slug: &str) -> Tenant {
    Tenant::query()
        .filter(Tenant::slug.eq(slug.to_owned()))
        .first()
        .await
        .unwrap()
        .expect("the tenant is there")
}

/// What the server answers to `sql` about its catalog, as its superuser.
async fn server_says(sql: String) -> Option<bool> {
    common::server("postgres")
        .query(AssertSqlSafe(sql))
        .scalar::<bool>()
        .await
        .unwrap()
}

async fn tenants() -> i64 {
    db::query!("SELECT COUNT(*) FROM tenants")
        .scalar::<i64>()
        .await
        .unwrap()
        .unwrap_or_default()
}

fn failing_migrations() -> Application {
    common::with_provisioning_through(r#"[ "$1" = migrate ] && exit 1"#)
}

fn without_provisioning() -> Application {
    common::with_provisioning_at("")
}

fn provisioning_elsewhere() -> Application {
    common::with_provisioning_at("postgres://someone:secret@elsewhere.test:5432/postgres")
}

/// A tenant made with nothing of it left: no row, no database, no role.
async fn assert_nothing_made(provisioning: &Provisioning) {
    assert_eq!(tenants().await, 0, "no tenant");
    assert_eq!(
        db::query!("SELECT COUNT(*) FROM tenant_domains")
            .scalar::<i64>()
            .await
            .unwrap(),
        Some(0),
        "no domain"
    );
    assert_eq!(provisioning.databases().await, 0, "no database");
    assert_eq!(provisioning.roles().await, 0, "no role");
}

#[laravel::test(app = common::with_provisioning)]
async fn a_new_tenant_gets_a_database_and_role_of_its_own_migrated_and_set_up(app: Application) {
    let provisioning = Provisioning::make(&app).await;

    let made = bounded(app.command("tenants:create acme --name \"Acme GmbH\" --admin chef@acme.test")).await;

    let acme = tenant("acme").await;
    made.assert_successful()
        .assert_error_output_contains("acme.tenants.test")
        .assert_output_missing(&acme.db_password)
        .assert_error_output_missing(&acme.db_password);
    assert_eq!(acme.status, TenantStatus::Active);
    assert_eq!(acme.name, "Acme GmbH");
    assert_eq!(acme.database, provisioning.name("acme"));
    assert_eq!(acme.db_username, provisioning.name("acme"));
    assert_eq!(acme.db_password.len(), 32);
    let domain = TenantDomain::query()
        .filter(TenantDomain::tenant_id.eq(acme.id))
        .first()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(domain.host, "acme.tenants.test");
    assert!(domain.is_primary);
    assert!(domain.verified_at.is_some());
    let role = common::server("postgres")
        .query(AssertSqlSafe(format!(
            "SELECT format('%s %s %s %s %s %s', rolcanlogin, rolsuper, rolcreatedb, rolcreaterole, rolinherit, \
             rolreplication) FROM pg_roles WHERE rolname = '{}'",
            acme.db_username
        )))
        .scalar::<String>()
        .await
        .unwrap();
    assert_eq!(role.as_deref(), Some("t f f f f f"), "login, and nothing else");
    let migrated = run(&acme, async {
        db::query!("SELECT to_regclass('jobs') IS NOT NULL")
            .scalar::<bool>()
            .await
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(migrated, Some(true));
    assert_eq!(
        setup_notes(&acme).await,
        [
            "setup of acme for chef@acme.test at http://acme.tenants.test, provisioning seen: false, password in \
          arguments: false"
        ]
    );
    provisioning.drop().await;
}

#[laravel::test(app = common::with_provisioning)]
async fn a_job_queued_while_a_tenant_is_made_runs_without_waiting_for_the_look_at_every_tenant(app: Application) {
    let provisioning = Provisioning::make(&app).await;

    bounded(app.command("tenants:create acme --name Acme --admin mail@example.test"))
        .await
        .assert_successful();

    let acme = tenant("acme").await;
    assert!(acme.work_requested_at.is_some(), "the job of the setup is noted");
    bounded(app.command("tenants:work --stop-when-empty --recheck 0"))
        .await
        .assert_successful();
    let sent = run(&acme, async {
        db::query!("SELECT body FROM notes").scalar::<String>().await
    })
    .await
    .unwrap()
    .unwrap();
    assert!(
        sent.as_deref()
            .is_some_and(|sent| sent.starts_with("mail to the first admin for acme at http://acme.tenants.test/")),
        "{sent:?}"
    );
    provisioning.drop().await;
}

#[laravel::test(app = common::with_provisioning)]
async fn a_tenants_role_opens_its_own_database_and_no_other(app: Application) {
    let provisioning = Provisioning::make(&app).await;
    laravel_rust_multi_tenant::create(NewTenant::new("acme", "Acme"))
        .await
        .unwrap();
    laravel_rust_multi_tenant::create(NewTenant::new("globex", "Globex"))
        .await
        .unwrap();
    let acme = tenant("acme").await;
    let globex = tenant("globex").await;

    assert!(opens(&acme.database, &acme.db_username, &acme.db_password).await);
    assert!(!opens(&acme.database, &globex.db_username, &globex.db_password).await);
    assert!(!opens(&globex.database, &acme.db_username, &acme.db_password).await);
    assert!(
        !opens(&acme.database, &provisioning.role, PROVISIONER_PASSWORD).await,
        "the provisioning role gave the tenant's up"
    );
    for closed in [provisioning.central.0.as_str(), "postgres", "template1"] {
        assert!(!opens(closed, &acme.db_username, &acme.db_password).await, "{closed}");
    }
    provisioning.drop().await;
}

#[laravel::test(app = common::with_provisioning)]
async fn a_slug_that_cannot_be_taken_makes_nothing(app: Application) {
    let provisioning = Provisioning::make(&app).await;

    bounded(app.command("tenants:create www --name Www"))
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("reserved");
    bounded(app.command("tenants:create Acme_GmbH --name Acme"))
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("a to z");
    bounded(app.command("tenants:create acme --name \" \""))
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("needs a name");

    assert_nothing_made(&provisioning).await;
    provisioning.drop().await;
}

#[laravel::test(app = common::with_provisioning)]
async fn a_slug_that_is_taken_leaves_its_tenant_as_it_is(app: Application) {
    let provisioning = Provisioning::make(&app).await;
    bounded(app.command("tenants:create acme --name Acme"))
        .await
        .assert_successful();

    bounded(app.command("tenants:create acme --name Other"))
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("exists already");

    let acme = tenant("acme").await;
    assert_eq!((tenants().await, acme.name.as_str()), (1, "Acme"));
    assert!(opens(&acme.database, &acme.db_username, &acme.db_password).await);
    provisioning.drop().await;
}

#[laravel::test(app = common::with_provisioning)]
async fn two_tenants_with_one_slug_at_once_make_one(app: Application) {
    let provisioning = Provisioning::make(&app).await;

    let first = laravel::task::spawn(laravel_rust_multi_tenant::create(NewTenant::new("acme", "First")));
    let second = laravel::task::spawn(laravel_rust_multi_tenant::create(NewTenant::new("acme", "Second")));
    let (first, second) = (first.await.unwrap(), second.await.unwrap());

    assert!(first.is_ok() != second.is_ok(), "one of them is made");
    let acme = tenant("acme").await;
    assert_eq!(acme.status, TenantStatus::Active);
    assert!(opens(&acme.database, &acme.db_username, &acme.db_password).await);
    assert_eq!((provisioning.databases().await, provisioning.roles().await), (1, 1));
    provisioning.drop().await;
}

#[laravel::test(app = failing_migrations)]
async fn a_tenant_whose_migrations_fail_leaves_nothing_behind(app: Application) {
    let provisioning = Provisioning::make(&app).await;

    bounded(app.command("tenants:create acme --name Acme"))
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("its migrations failed");

    assert_nothing_made(&provisioning).await;
    provisioning.drop().await;
}

#[laravel::test(app = common::with_provisioning)]
async fn a_tenant_whose_setup_fails_leaves_nothing_behind(app: Application) {
    let provisioning = Provisioning::make(&app).await;

    bounded(app.command("tenants:create acme --name Acme --admin fail@example.test"))
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("the setup command `tenant:setup` failed");

    assert_nothing_made(&provisioning).await;
    provisioning.drop().await;
}

#[laravel::test(app = common::with_provisioning)]
async fn a_database_of_the_name_that_exists_already_is_left_as_it_is(app: Application) {
    let provisioning = Provisioning::make(&app).await;
    let name = provisioning.name("acme");
    common::sql(&common::server("postgres"), format!("CREATE DATABASE {name}")).await;

    bounded(app.command("tenants:create acme --name Acme"))
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("its database couldn't be made");

    assert_eq!(tenants().await, 0);
    assert_eq!((provisioning.databases().await, provisioning.roles().await), (1, 0));
    let owner = format!("SELECT pg_get_userbyid(datdba) = current_user FROM pg_database WHERE datname = '{name}'");
    assert_eq!(server_says(owner).await, Some(true), "still the server's own");
    provisioning.drop().await;
}

#[laravel::test(app = common::with_provisioning)]
async fn a_role_of_the_name_that_exists_already_is_left_as_it_is(app: Application) {
    let provisioning = Provisioning::make(&app).await;
    let name = provisioning.name("acme");
    common::sql(&common::server("postgres"), format!("CREATE ROLE {name}")).await;

    bounded(app.command("tenants:create acme --name Acme"))
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("its role couldn't be made")
        .assert_error_output_contains("already exists")
        .assert_error_output_missing("SCRAM-SHA-256")
        .assert_error_output_missing("CREATE ROLE");

    assert_eq!(tenants().await, 0);
    assert_eq!((provisioning.databases().await, provisioning.roles().await), (0, 1));
    let login = format!("SELECT rolcanlogin FROM pg_roles WHERE rolname = '{name}'");
    assert_eq!(
        server_says(login).await,
        Some(false),
        "still without a login, as it was made"
    );
    provisioning.drop().await;
}

#[laravel::test(app = common::with_processes)]
async fn a_first_administrator_needs_a_setup_command(app: Application) {
    let central = Central::make(&app).await;

    let made = laravel_rust_multi_tenant::create(NewTenant::new("acme", "Acme").admin("chef@acme.test")).await;

    assert!(made.unwrap_err().to_string().contains("setup command"));
    assert_eq!(tenants().await, 0);
    central.drop().await;
}

#[laravel::test(app = without_provisioning)]
async fn without_the_provisioning_connection_nothing_is_made(app: Application) {
    let provisioning = Provisioning::make(&app).await;

    bounded(app.command("tenants:create acme --name Acme"))
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("needs `TENANCY_PROVISION_DATABASE_URL`");

    assert_nothing_made(&provisioning).await;
    provisioning.drop().await;
}

#[laravel::test(app = provisioning_elsewhere)]
async fn a_provisioning_connection_to_another_server_makes_nothing(app: Application) {
    let provisioning = Provisioning::make(&app).await;

    bounded(app.command("tenants:create acme --name Acme"))
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("the central connection's server");

    assert_nothing_made(&provisioning).await;
    provisioning.drop().await;
}

#[laravel::test(app = common::with_provisioning)]
async fn a_tenants_slug_database_and_role_never_change(app: Application) {
    let provisioning = Provisioning::make(&app).await;
    laravel_rust_multi_tenant::create(NewTenant::new("acme", "Acme"))
        .await
        .unwrap();

    for column in ["slug", "database", "db_username"] {
        let renamed = db::default_connection()
            .unwrap()
            .query(AssertSqlSafe(format!(
                "UPDATE tenants SET {column} = 'other' WHERE slug = 'acme'"
            )))
            .statement()
            .await;
        assert!(renamed.is_err(), "{column}");
    }
    let renamed_name = db::query!("UPDATE tenants SET name = 'Acme AG' WHERE slug = 'acme'")
        .update()
        .await;
    assert_eq!(renamed_name.unwrap(), 1, "its name may change");
    provisioning.drop().await;
}

#[laravel::test(app = common::with_provisioning)]
async fn a_queued_tenant_is_listed_while_it_is_made_and_made_by_the_central_worker(app: Application) {
    let provisioning = Provisioning::make(&app).await;

    let queued = laravel_rust_multi_tenant::create_queued(NewTenant::new("acme", "Acme").admin("chef@acme.test"))
        .await
        .unwrap();
    let refused = laravel_rust_multi_tenant::create_queued(NewTenant::new("www", "Www")).await;

    assert_eq!(queued.status, TenantStatus::Provisioning);
    assert_eq!(tenant("acme").await.status, TenantStatus::Provisioning);
    assert_eq!(provisioning.databases().await, 0, "nothing made before the worker");
    assert_eq!(refused.unwrap_err().status(), 422);
    bounded(app.command("queue:work --queue=default --stop-when-empty"))
        .await
        .assert_successful();
    assert_eq!(
        tenant("acme").await.status,
        TenantStatus::Provisioning,
        "not on the default queue"
    );

    bounded(app.command("queue:work --queue=tenancy --stop-when-empty"))
        .await
        .assert_successful();

    let acme = tenant("acme").await;
    assert_eq!(acme.status, TenantStatus::Active);
    assert_eq!(acme.failure, None);
    assert_eq!(setup_notes(&acme).await.len(), 1);
    assert!(setup_notes(&acme).await[0].contains("for chef@acme.test"));
    assert_eq!(tenants().await, 1);
    provisioning.drop().await;
}

#[laravel::test(app = failing_migrations)]
async fn a_queued_tenant_that_fails_keeps_its_row_with_why_until_it_is_discarded(app: Application) {
    let provisioning = Provisioning::make(&app).await;
    laravel_rust_multi_tenant::create_queued(NewTenant::new("acme", "Acme"))
        .await
        .unwrap();

    bounded(app.command("queue:work --queue=tenancy --stop-when-empty")).await;

    let acme = tenant("acme").await;
    assert_eq!(acme.status, TenantStatus::Provisioning);
    let failure = acme.failure.expect("why it failed");
    assert!(failure.contains("its migrations failed"), "{failure}");
    assert!(!failure.contains(&*acme.db_password));
    assert_eq!((provisioning.databases().await, provisioning.roles().await), (0, 0));
    laravel_rust_multi_tenant::discard("acme").await.unwrap();
    assert_nothing_made(&provisioning).await;
    provisioning.drop().await;
}

/// What [`a_tenants_process_never_sees_the_provisioning_connection`] runs in a program of its own, whose environment
/// has `TENANCY_PROVISION_DATABASE_URL`. Does nothing in a test run.
#[laravel::test(app = common::with_provisioning)]
async fn provisioning_from_the_environment(app: Application) {
    let Ok(done) = std::env::var("TENANCY_TEST_PROVISION_FROM_ENVIRONMENT") else {
        return;
    };
    std::env::var("TENANCY_PROVISION_DATABASE_URL").unwrap();
    let provisioning = Provisioning::make(&app).await;

    laravel_rust_multi_tenant::create(NewTenant::new("acme", "Acme"))
        .await
        .unwrap();

    let notes = setup_notes(&tenant("acme").await).await;
    provisioning.drop().await;
    assert!(notes[0].contains("provisioning seen: false"), "{notes:?}");
    std::fs::write(done, "done").unwrap();
}

#[laravel::test(app = common::create)]
async fn a_tenants_process_never_sees_the_provisioning_connection(_app: Application) {
    let program = std::env::current_exe().unwrap();
    let markers = Markers::new();
    let done = markers.file("provisioned");

    let result = Process::new([
        program.into_os_string(),
        "--exact".into(),
        "provision::provisioning_from_the_environment".into(),
        "--nocapture".into(),
        "--test-threads=1".into(),
    ])
    .env("TENANCY_TEST_PROVISION_FROM_ENVIRONMENT", &done)
    .env(
        "TENANCY_PROVISION_DATABASE_URL",
        "postgres://seen@nowhere.test/postgres",
    )
    .forever()
    .run()
    .await
    .unwrap();

    assert!(result.successful(), "{}{}", result.output(), result.error_output());
    assert_eq!(
        std::fs::read_to_string(&done).ok().as_deref(),
        Some("done"),
        "the provisioning ran"
    );
}

#[laravel::test(app = common::create)]
async fn a_tenant_is_suspended_listed_and_activated_again(app: Application) {
    let acme = crate::common::TestTenant::at("acme", "acme.example.test", true).await;

    bounded(app.command("tenants:suspend acme"))
        .await
        .assert_successful()
        .assert_error_output_contains("Tenant `acme` is suspended.");
    let suspended = tenant("acme").await.status;
    bounded(app.command("tenants:list"))
        .await
        .assert_successful()
        .assert_output_contains("acme.example.test")
        .assert_output_contains("suspended");
    bounded(app.command("tenants:activate acme")).await.assert_successful();
    let active = tenant("acme").await.status;
    bounded(app.command("tenants:suspend nobody"))
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("`nobody`");

    assert_eq!((suspended, active), (TenantStatus::Suspended, TenantStatus::Active));
    acme.drop().await;
}

#[laravel::test(app = common::create)]
async fn a_tenant_still_being_made_is_neither_suspended_nor_activated(app: Application) {
    let acme = crate::common::TestTenant::at("acme", "acme.example.test", true).await;
    db::query!("UPDATE tenants SET status = 'provisioning' WHERE slug = 'acme'")
        .update()
        .await
        .unwrap();

    bounded(app.command("tenants:activate acme")).await.assert_exit_code(1);
    bounded(app.command("tenants:list"))
        .await
        .assert_output_contains("provisioning");

    assert_eq!(tenant("acme").await.status, TenantStatus::Provisioning);
    acme.drop().await;
}

/// Waits up to `seconds` for `check`.
pub(crate) async fn until(seconds: u64, check: impl AsyncFn() -> bool) -> bool {
    for _ in 0..seconds * 10 {
        if check().await {
            return true;
        }
        laravel::task::sleep(std::time::Duration::from_millis(100)).await;
    }
    false
}

async fn status(slug: &str) -> Option<TenantStatus> {
    Tenant::query()
        .filter(Tenant::slug.eq(slug.to_owned()))
        .first()
        .await
        .unwrap()
        .map(|tenant| tenant.status)
}

#[laravel::test(app = common::with_provisioning)]
async fn a_database_open_to_every_role_is_refused_first(app: Application) {
    let provisioning = Provisioning::make(&app).await;
    common::sql(
        &common::server("postgres"),
        format!("GRANT CONNECT ON DATABASE {} TO PUBLIC", provisioning.central.0),
    )
    .await;

    bounded(app.command("tenants:create acme --name Acme"))
        .await
        .assert_exit_code(1)
        .assert_error_output_contains(&format!(
            "the databases {} are open to every role",
            provisioning.central.0
        ))
        .assert_error_output_contains("REVOKE CONNECT, TEMPORARY ON DATABASE");

    assert_nothing_made(&provisioning).await;
    provisioning.drop().await;
}

#[laravel::test(app = common::with_provisioning)]
async fn a_long_name_or_an_odd_administrator_is_refused_before_anything_is_made(app: Application) {
    let provisioning = Provisioning::make(&app).await;

    let long = laravel_rust_multi_tenant::create(NewTenant::new("acme", "n".repeat(256))).await;
    let odd = laravel_rust_multi_tenant::create(NewTenant::new("acme", "Acme").admin("--no-interaction")).await;
    let not_one = laravel_rust_multi_tenant::create(NewTenant::new("acme", "Acme").admin("not an address")).await;

    for refused in [long, odd, not_one] {
        assert_eq!(refused.unwrap_err().status().as_u16(), 422);
    }
    assert_nothing_made(&provisioning).await;
    provisioning.drop().await;
}

fn slow_setup() -> Application {
    let started = Markers::prepare("slow").join("started").display().to_string();
    common::with_provisioning_through(&format!(
        r#"[ "$1" = tenant:setup ] && {{ : > '{started}'; sleep 3; }}"#
    ))
}

#[laravel::test(app = slow_setup)]
async fn a_caller_that_stops_waiting_doesnt_stop_the_making(app: Application) {
    use laravel::time::ToSpan;
    let provisioning = Provisioning::make(&app).await;
    let markers = Markers::take("slow");
    let started = markers.file("started");

    // The caller stops waiting once the setup runs, not after a fixed time a busy machine may not get that far in.
    let mut creating = Box::pin(laravel_rust_multi_tenant::create(NewTenant::new("acme", "Acme")));
    let mut waited = 0;
    while !started.exists() && waited < 600 {
        let ended = laravel::task::timeout(100.milliseconds(), creating.as_mut()).await;
        assert!(ended.is_err(), "the making ended before its setup ran");
        waited += 1;
    }
    drop(creating);
    let discard_meanwhile = bounded(app.command("tenants:discard acme")).await;
    let made = until(30, async || status("acme").await == Some(TenantStatus::Active)).await;

    assert!(started.exists(), "the setup started");
    discard_meanwhile
        .assert_exit_code(1)
        .assert_error_output_contains("is being made right now");
    assert!(made, "the making went on to the end");
    bounded(app.command("tenants:discard acme"))
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("isn't half made: it is active");
    provisioning.drop().await;
}

fn setup_that_fails_while_held() -> Application {
    let held = Markers::prepare("held").join("held").display().to_string();
    common::with_provisioning_through(&format!(
        r#"[ "$1" = tenant:setup ] && {{ : > '{held}'; sleep 3; exit 1; }}"#
    ))
}

#[laravel::test(app = setup_that_fails_while_held)]
async fn a_way_back_that_fails_keeps_the_row_until_it_is_discarded(app: Application) {
    let provisioning = Provisioning::make(&app).await;
    let markers = Markers::take("held");
    let held = markers.file("held");
    let making = laravel::task::spawn(laravel_rust_multi_tenant::create(NewTenant::new("acme", "Acme")));
    assert!(until(60, async || held.exists()).await, "the setup started");
    // A superuser's connection, which the provisioning role can't end, keeps the database from being dropped.
    let holding = common::server(&provisioning.name("acme"));
    holding.query("SELECT 1").scalar::<i32>().await.unwrap();

    let failed = making.await.unwrap().unwrap_err().to_string();

    assert!(failed.contains("the setup command `tenant:setup` failed"), "{failed}");
    assert!(failed.contains("could not be removed"), "{failed}");
    assert!(failed.contains("`tenants:discard acme`"), "{failed}");
    assert_eq!(status("acme").await, Some(TenantStatus::Provisioning));
    assert_eq!((provisioning.databases().await, provisioning.roles().await), (1, 1));
    holding.disconnect();
    bounded(app.command("tenants:discard acme"))
        .await
        .assert_successful()
        .assert_error_output_contains("Tenant `acme` was discarded.");
    assert_nothing_made(&provisioning).await;
    provisioning.drop().await;
}

#[laravel::test(app = common::with_provisioning)]
async fn a_database_of_the_tenants_name_that_isnt_its_stays_when_it_is_discarded(app: Application) {
    let provisioning = Provisioning::make(&app).await;
    let name = provisioning.name("acme");
    laravel_rust_multi_tenant::create(NewTenant::new("acme", "Acme"))
        .await
        .unwrap();
    // As a run killed before it made its database, and someone else's database of that name.
    let admin = common::server("postgres");
    laravel_rust_multi_tenant::forget(tenant("acme").await.id);
    common::sql(&admin, format!("DROP DATABASE {name} WITH (FORCE)")).await;
    common::sql(&admin, format!("CREATE DATABASE {name}")).await;
    db::query!("UPDATE tenants SET status = 'provisioning' WHERE slug = 'acme'")
        .update()
        .await
        .unwrap();

    bounded(app.command("tenants:discard acme")).await.assert_successful();

    assert_eq!(tenants().await, 0);
    assert_eq!(
        (provisioning.databases().await, provisioning.roles().await),
        (1, 0),
        "the other database stays"
    );
    common::sql(&admin, format!("DROP DATABASE {name}")).await;
    provisioning.drop().await;
}

/// As a run killed before it made the tenant's role, while someone else made one of that name with a database.
#[laravel::test(app = common::with_provisioning)]
async fn a_role_of_the_tenants_name_that_isnt_its_stays_with_its_database_when_it_is_discarded(app: Application) {
    let provisioning = Provisioning::make(&app).await;
    let name = provisioning.name("acme");
    laravel_rust_multi_tenant::create(NewTenant::new("acme", "Acme"))
        .await
        .unwrap();
    let admin = common::server("postgres");
    laravel_rust_multi_tenant::forget(tenant("acme").await.id);
    common::sql(&admin, format!("DROP DATABASE {name} WITH (FORCE)")).await;
    common::sql(&admin, format!("DROP ROLE {name}")).await;
    // Made by the provisioning role itself, which therefore could drop both.
    let provisioner = connect(&common::provisioning_url(&provisioning.role, &provisioning.central.0));
    common::sql(&provisioner, format!("CREATE ROLE {name} LOGIN")).await;
    common::sql(
        &provisioner,
        format!("COMMENT ON ROLE {name} IS 'Made for something else'"),
    )
    .await;
    common::sql(&provisioner, format!("GRANT {name} TO CURRENT_USER")).await;
    common::sql(&provisioner, format!("CREATE DATABASE {name} OWNER {name}")).await;
    provisioner.disconnect();
    db::query!("UPDATE tenants SET status = 'provisioning' WHERE slug = 'acme'")
        .update()
        .await
        .unwrap();

    bounded(app.command("tenants:discard acme")).await.assert_successful();

    assert_eq!(tenants().await, 0);
    assert_eq!(
        (provisioning.databases().await, provisioning.roles().await),
        (1, 1),
        "the other role stays with its database"
    );
    provisioning.drop().await;
}

/// A tenant made again has another password, so a role left of the first isn't its.
#[laravel::test(app = common::with_provisioning)]
async fn a_role_made_for_another_tenant_of_the_name_is_not_this_ones(app: Application) {
    let provisioning = Provisioning::make(&app).await;
    laravel_rust_multi_tenant::create(NewTenant::new("acme", "Acme"))
        .await
        .unwrap();
    laravel_rust_multi_tenant::forget(tenant("acme").await.id);
    // As a central database made anew, whose tenant of the name is half made.
    Tenant::query().delete().await.unwrap();
    laravel_rust_multi_tenant::create_queued(NewTenant::new("acme", "Again"))
        .await
        .unwrap();
    assert_eq!(status("acme").await, Some(TenantStatus::Provisioning));

    bounded(app.command("tenants:discard acme")).await.assert_successful();

    assert_eq!(tenants().await, 0);
    assert_eq!((provisioning.databases().await, provisioning.roles().await), (1, 1));
    provisioning.drop().await;
}

#[laravel::test(app = common::with_provisioning)]
async fn only_a_half_made_tenant_is_discarded(app: Application) {
    let provisioning = Provisioning::make(&app).await;
    laravel_rust_multi_tenant::create(NewTenant::new("acme", "Acme"))
        .await
        .unwrap();

    bounded(app.command("tenants:discard acme"))
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("isn't half made");
    bounded(app.command("tenants:discard nobody"))
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("no tenant has the slug `nobody`");

    assert_eq!(status("acme").await, Some(TenantStatus::Active));
    provisioning.drop().await;
}

fn setup_that_hangs() -> Application {
    common::with_provisioning_through(r#"[ "$1" = tenant:setup ] && { : > "$TENANCY_TEST_MARKER"; exec sleep 20; }"#)
}

/// What [`a_killed_run_leaves_a_half_made_tenant_to_discard`] runs in a program of its own, which it kills while the
/// setup runs. Does nothing in a test run.
#[laravel::test(app = setup_that_hangs)]
async fn a_run_that_is_killed(_app: Application) {
    if std::env::var("TENANCY_TEST_KILLED_RUN").is_err() {
        return;
    }
    let _ = laravel_rust_multi_tenant::create(NewTenant::new("acme", "Acme")).await;
}

#[laravel::test(app = common::with_provisioning)]
async fn a_killed_run_leaves_a_half_made_tenant_to_discard(app: Application) {
    let provisioning = Provisioning::make(&app).await;
    let markers = Markers::new();
    let started = markers.file("killed-run");
    let run = Process::new([
        std::env::current_exe().unwrap().into_os_string(),
        "--exact".into(),
        "provision::a_run_that_is_killed".into(),
        "--test-threads=1".into(),
    ])
    .env("TENANCY_TEST_KILLED_RUN", "1")
    .env("TENANCY_TEST_CENTRAL", &provisioning.central.0)
    .env("TENANCY_TEST_MARKER", &started)
    .forever()
    .quietly()
    .start()
    .unwrap();
    assert!(until(90, async || started.exists()).await, "the setup started");

    Process::new(["kill", "-9", &run.id().unwrap().to_string()])
        .run()
        .await
        .unwrap();
    run.wait().await.unwrap();

    assert_eq!(status("acme").await, Some(TenantStatus::Provisioning));
    let again = laravel_rust_multi_tenant::create(NewTenant::new("acme", "Acme"))
        .await
        .unwrap_err()
        .to_string();
    assert!(again.contains("`tenants:discard acme` removes it"), "{again}");
    bounded(app.command("tenants:discard acme")).await.assert_successful();
    assert_nothing_made(&provisioning).await;
    laravel_rust_multi_tenant::create(NewTenant::new("acme", "Acme"))
        .await
        .unwrap();
    assert_eq!(status("acme").await, Some(TenantStatus::Active));
    provisioning.drop().await;
}

#[laravel::test(app = common::with_provisioning)]
async fn a_tenants_lock_is_free_right_after_a_run_that_refused_under_it(app: Application) {
    const ROUNDS: i64 = 100;
    let provisioning = Provisioning::make(&app).await;
    laravel_rust_multi_tenant::create(NewTenant::new("acme", "Acme"))
        .await
        .unwrap();
    let key = format!("laravel-rust-multi-tenant {}", provisioning.name("acme"));
    let asker = common::server(&provisioning.central.0);
    let central = provisioning.central.0.clone();
    let sessions = async || {
        asker
            .query(AssertSqlSafe(format!(
                "SELECT sessions FROM pg_stat_database WHERE datname = '{central}'"
            )))
            .scalar::<i64>()
            .await
            .unwrap()
            .unwrap()
    };

    let before = sessions().await;
    for round in 0..ROUNDS {
        let refused = laravel_rust_multi_tenant::create(NewTenant::new("acme", "Acme"))
            .await
            .unwrap_err()
            .to_string();
        let free = asker
            .query(AssertSqlSafe(format!(
                "SELECT pg_try_advisory_lock(hashtextextended('{key}', 0))"
            )))
            .scalar::<bool>()
            .await
            .unwrap();
        asker
            .query("SELECT pg_advisory_unlock_all()")
            .statement()
            .await
            .unwrap();

        assert!(refused.contains("exists already"), "round {round}: {refused}");
        assert_eq!(
            free,
            Some(true),
            "round {round}: the lock is still held after the refusal"
        );
    }
    // The server counts a session once it ends. A lock that was ended goes back to the pool with its connection; one
    // only dropped closes it, which the server notices a moment later than the run returns, and the next run opens
    // another: one session a round more than the provisioning connection's.
    laravel::task::sleep(std::time::Duration::from_secs(1)).await;
    let opened = sessions().await - before;
    assert!(
        opened <= ROUNDS + 2,
        "{opened} sessions for {ROUNDS} runs: their locks were dropped, not ended"
    );
    asker.disconnect();
    provisioning.drop().await;
}

#[laravel::test(app = common::with_provisioning)]
async fn a_lock_its_holder_just_gave_up_doesnt_refuse_the_next_caller(app: Application) {
    let provisioning = Provisioning::make(&app).await;
    let key = format!("laravel-rust-multi-tenant {}", provisioning.name("acme"));
    let holder = common::server(&provisioning.central.0);
    let mut held = holder.begin().await.unwrap();
    held.query(AssertSqlSafe(format!(
        "SELECT pg_advisory_xact_lock(hashtextextended('{key}', 0))"
    )))
    .statement()
    .await
    .unwrap();

    let asks = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&asks);
    db::manager().listen(move |query: &db::QueryInfo| {
        if query.sql.contains("pg_try_advisory_xact_lock") {
            counted.fetch_add(1, Ordering::SeqCst);
        }
    });

    // The lock ends once the caller was refused it and asks again, as one does whose holder was killed or dropped it.
    let (made, refused) = tokio::join!(
        laravel_rust_multi_tenant::create(NewTenant::new("acme", "Acme")),
        async {
            let mut refused = false;
            for _ in 0..500 {
                if asks.load(Ordering::SeqCst) >= 2 {
                    refused = true;
                    break;
                }
                laravel::task::sleep(std::time::Duration::from_millis(10)).await;
            }
            held.rollback().await.unwrap();
            refused
        }
    );

    assert!(refused, "the caller asked for the lock while it was held");
    assert!(made.is_ok(), "{made:?}");
    assert_eq!(status("acme").await, Some(TenantStatus::Active));
    holder.disconnect();
    provisioning.drop().await;
}

#[laravel::test(app = common::with_provisioning)]
async fn a_run_that_finishes_while_discard_waits_for_the_lock_keeps_its_tenant(app: Application) {
    let provisioning = Provisioning::make(&app).await;
    laravel_rust_multi_tenant::create(NewTenant::new("acme", "Acme"))
        .await
        .unwrap();
    let key = format!("laravel-rust-multi-tenant {}", provisioning.name("acme"));
    let run = common::server(&provisioning.central.0);

    // A run holds the lock, and finishes at a different moment of discard's each time: between its first look at the
    // tenant and its taking of the lock is one of them.
    for round in 0..200_u64 {
        db::query!("UPDATE tenants SET status = 'provisioning' WHERE slug = 'acme'")
            .update()
            .await
            .unwrap();
        let mut held = run.begin().await.unwrap();
        held.query(AssertSqlSafe(format!(
            "SELECT pg_advisory_xact_lock(hashtextextended('{key}', 0))"
        )))
        .statement()
        .await
        .unwrap();
        let discard = laravel::task::spawn(laravel_rust_multi_tenant::discard("acme"));
        let start = std::time::Instant::now();
        while start.elapsed() < std::time::Duration::from_micros((round % 40) * 100) {
            std::hint::spin_loop();
        }
        held.query("UPDATE tenants SET status = 'active' WHERE slug = 'acme'")
            .statement()
            .await
            .unwrap();
        held.commit().await.unwrap();

        let refused = discard.await.unwrap().unwrap_err().to_string();
        assert!(
            refused.contains("is being made right now") || refused.contains("isn't half made"),
            "{refused}"
        );
    }

    assert_eq!(status("acme").await, Some(TenantStatus::Active));
    assert_eq!((provisioning.databases().await, provisioning.roles().await), (1, 1));
    run.disconnect();
    provisioning.drop().await;
}
