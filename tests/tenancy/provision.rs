//! Making a tenant: a role and a database of its own, migrated and set up in the tenant's process, all of it or none
//! of it, by a provisioning role that is no superuser.

use laravel::console::command;
use laravel::db::{self, AssertSqlSafe, Connection};
use laravel::process::Process;
use laravel::testing::prelude::*;

use laravel_rust_tenancy::{NewTenant, ProvisionTenant, Tenant, TenantDomain, TenantStatus, run};

use crate::common::{self, PROVISIONER_PASSWORD};
use crate::processes::Central;

/// What the application sets up in a new tenant's process: notes who it ran as, for whom, and what it could see.
#[command("tenant:setup")]
async fn setup(
    /// The first administrator.
    #[arg(long)]
    admin: Option<String>,
) -> laravel::Result<u8> {
    let slug = laravel_rust_tenancy::current().map_or_default(|tenant| tenant.slug);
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
    Ok(u8::from(admin.as_deref() == Some("fail@example.test")))
}

/// The central database of [`common::with_provisioning`] and its provisioning role, which may create databases and
/// roles and is no superuser.
struct Provisioning {
    central: Central,
    role: String,
}

impl Provisioning {
    async fn make(app: &Application) -> Self {
        let central = Central::make(app).await;
        let role = common::provisioner(&central.0);
        common::sql(
            &common::server("postgres"),
            format!("CREATE ROLE {role} LOGIN CREATEDB CREATEROLE PASSWORD '{PROVISIONER_PASSWORD}'"),
        )
        .await;
        let own = connect(&common::provisioning_url(&role));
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
    fn name(&self, slug: &str) -> String {
        format!("{}_{slug}", self.central.0)
    }

    async fn drop(self) {
        for tenant in Tenant::query().get().await.unwrap_or_default() {
            laravel_rust_tenancy::forget(tenant.id);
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
        common::sql(&admin, format!("DROP ROLE {}", self.role)).await;
        self.central.drop().await;
    }

    async fn databases(&self) -> i64 {
        self.count("pg_database", "datname").await
    }

    async fn roles(&self) -> i64 {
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

fn connect(url: &str) -> Connection {
    db::manager()
        .connect(laravel::config::database::ConnectionConfig::new(url.to_owned()).max_connections(1))
        .unwrap()
}

/// Whether `role` with `password` can open `database`.
async fn opens(database: &str, role: &str, password: &str) -> bool {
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

async fn tenant(slug: &str) -> Tenant {
    Tenant::query()
        .filter(Tenant::slug.eq(slug.to_owned()))
        .first()
        .await
        .unwrap()
        .expect("the tenant is there")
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

    let made = app
        .command("tenants:create acme --name \"Acme GmbH\" --admin chef@acme.test")
        .await;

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
async fn a_tenants_role_opens_its_own_database_and_no_other(app: Application) {
    let provisioning = Provisioning::make(&app).await;
    laravel_rust_tenancy::create(NewTenant::new("acme", "Acme"))
        .await
        .unwrap();
    laravel_rust_tenancy::create(NewTenant::new("globex", "Globex"))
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
    provisioning.drop().await;
}

#[laravel::test(app = common::with_provisioning)]
async fn a_slug_that_cannot_be_taken_makes_nothing(app: Application) {
    let provisioning = Provisioning::make(&app).await;

    app.command("tenants:create www --name Www")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("reserved");
    app.command("tenants:create Acme_GmbH --name Acme")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("a to z");
    app.command("tenants:create acme --name \" \"")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("needs a name");

    assert_nothing_made(&provisioning).await;
    provisioning.drop().await;
}

#[laravel::test(app = common::with_provisioning)]
async fn a_slug_that_is_taken_leaves_its_tenant_as_it_is(app: Application) {
    let provisioning = Provisioning::make(&app).await;
    app.command("tenants:create acme --name Acme").await.assert_successful();

    app.command("tenants:create acme --name Other")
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

    let first = laravel::task::spawn(laravel_rust_tenancy::create(NewTenant::new("acme", "First")));
    let second = laravel::task::spawn(laravel_rust_tenancy::create(NewTenant::new("acme", "Second")));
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

    app.command("tenants:create acme --name Acme")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("its migrations failed");

    assert_nothing_made(&provisioning).await;
    provisioning.drop().await;
}

#[laravel::test(app = common::with_provisioning)]
async fn a_tenant_whose_setup_fails_leaves_nothing_behind(app: Application) {
    let provisioning = Provisioning::make(&app).await;

    app.command("tenants:create acme --name Acme --admin fail@example.test")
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

    app.command("tenants:create acme --name Acme")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("its database couldn't be made");

    assert_eq!(tenants().await, 0);
    assert_eq!((provisioning.databases().await, provisioning.roles().await), (1, 0));
    provisioning.drop().await;
}

#[laravel::test(app = common::with_provisioning)]
async fn a_role_of_the_name_that_exists_already_is_left_as_it_is(app: Application) {
    let provisioning = Provisioning::make(&app).await;
    let name = provisioning.name("acme");
    common::sql(&common::server("postgres"), format!("CREATE ROLE {name}")).await;

    app.command("tenants:create acme --name Acme")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("its role couldn't be made")
        .assert_error_output_contains("already exists")
        .assert_error_output_missing("SCRAM-SHA-256")
        .assert_error_output_missing("CREATE ROLE");

    assert_eq!(tenants().await, 0);
    assert_eq!((provisioning.databases().await, provisioning.roles().await), (0, 1));
    provisioning.drop().await;
}

#[laravel::test(app = common::with_processes)]
async fn a_first_administrator_needs_a_setup_command(app: Application) {
    let central = Central::make(&app).await;

    let made = laravel_rust_tenancy::create(NewTenant::new("acme", "Acme").admin("chef@acme.test")).await;

    assert!(made.unwrap_err().to_string().contains("setup command"));
    assert_eq!(tenants().await, 0);
    central.drop().await;
}

#[laravel::test(app = without_provisioning)]
async fn without_the_provisioning_connection_nothing_is_made(app: Application) {
    let provisioning = Provisioning::make(&app).await;

    app.command("tenants:create acme --name Acme")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("needs `TENANCY_PROVISION_DATABASE_URL`");

    assert_nothing_made(&provisioning).await;
    provisioning.drop().await;
}

#[laravel::test(app = provisioning_elsewhere)]
async fn a_provisioning_connection_to_another_server_makes_nothing(app: Application) {
    let provisioning = Provisioning::make(&app).await;

    app.command("tenants:create acme --name Acme")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("the central connection's server");

    assert_nothing_made(&provisioning).await;
    provisioning.drop().await;
}

#[laravel::test(app = common::with_provisioning)]
async fn a_tenants_slug_database_and_role_never_change(app: Application) {
    let provisioning = Provisioning::make(&app).await;
    laravel_rust_tenancy::create(NewTenant::new("acme", "Acme"))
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
async fn a_tenant_is_made_by_a_job_too(app: Application) {
    let provisioning = Provisioning::make(&app).await;

    laravel::queue::dispatch_sync(ProvisionTenant::new(
        NewTenant::new("acme", "Acme").admin("chef@acme.test"),
    ))
    .await
    .unwrap();
    let refused = laravel::queue::dispatch_sync(ProvisionTenant::new(NewTenant::new("www", "Www"))).await;

    let acme = tenant("acme").await;
    assert_eq!(acme.status, TenantStatus::Active);
    assert_eq!(setup_notes(&acme).await.len(), 1);
    assert!(refused.is_err());
    assert_eq!(tenants().await, 1);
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

    laravel_rust_tenancy::create(NewTenant::new("acme", "Acme"))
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
    let done = std::env::temp_dir().join(format!("tenancy-test-{}-provisioned", std::process::id()));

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
    std::fs::remove_file(done).unwrap();
}

#[laravel::test(app = common::create)]
async fn a_tenant_is_suspended_listed_and_activated_again(app: Application) {
    let acme = crate::common::TestTenant::at("acme", "acme.example.test", true).await;

    app.command("tenants:suspend acme")
        .await
        .assert_successful()
        .assert_error_output_contains("Tenant `acme` is suspended.");
    let suspended = tenant("acme").await.status;
    app.command("tenants:list")
        .await
        .assert_successful()
        .assert_output_contains("acme.example.test")
        .assert_output_contains("suspended");
    app.command("tenants:activate acme").await.assert_successful();
    let active = tenant("acme").await.status;
    app.command("tenants:suspend nobody")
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

    app.command("tenants:activate acme").await.assert_exit_code(1);
    app.command("tenants:list").await.assert_output_contains("provisioning");

    assert_eq!(tenant("acme").await.status, TenantStatus::Provisioning);
    acme.drop().await;
}
