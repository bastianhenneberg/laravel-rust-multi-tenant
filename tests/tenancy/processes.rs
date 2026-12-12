//! A tenant's jobs, scheduled tasks and migrations, each in a process of the tenant's own.

use laravel::config::database::Source;
use laravel::db;
use laravel::prelude::*;
use laravel::queue::{Queueable, job};
use laravel::testing::prelude::*;
use laravel::time::Timestamp;

use laravel::model::update;

use laravel_rust_tenancy::{Tenant, connection_name, run};

use crate::common::{self, TestTenant};

/// Notes who it ran as, and the link it would put in a mail.
#[derive(Queueable)]
pub struct WriteNote {
    pub body: String,
}

#[job]
impl WriteNote {
    async fn handle(self) -> laravel::Result<()> {
        let slug = laravel_rust_tenancy::current().map_or_default(|tenant| tenant.slug);
        let pool = laravel::config()
            .database
            .connections
            .get(&laravel::config().database.default)
            .map_or_default(|connection| connection.max_connections);
        let body = format!("{} for {slug} at {} with {pool}", self.body, laravel::url::to("/notes"));
        db::query!("INSERT INTO notes (body) VALUES ({body})").insert().await?;
        Ok(())
    }
}

/// What a tenant's process runs: the command `tenants:work` started this test program with. Does nothing in a test run.
#[laravel::test(app = common::tenant_process)]
async fn child(app: Application) {
    if let Ok(command) = std::env::var("TENANCY_TEST_COMMAND") {
        app.command(&command).await.assert_successful();
    }
}

/// The central database of [`common::with_processes`], made before the test and dropped after it.
struct Central(String);

impl Central {
    async fn make(app: &Application) -> Self {
        let config = laravel::config();
        let Some(Source::Url(url)) = config
            .database
            .connections
            .get(&config.database.default)
            .map(|connection| connection.source.clone())
        else {
            panic!("the central connection is a URL");
        };
        let name = url.rsplit_once('/').unwrap().1.to_owned();
        common::sql(&common::server("postgres"), format!("CREATE DATABASE {name}")).await;
        app.command("migrate --force").await.assert_successful();
        Self(name)
    }

    async fn drop(self) {
        db::manager().disconnect(&laravel::config().database.default);
        common::sql(
            &common::server("postgres"),
            format!("DROP DATABASE {} WITH (FORCE)", self.0),
        )
        .await;
    }
}

async fn notes(tenant: &TestTenant) -> Vec<String> {
    run(&tenant.tenant, async {
        db::query!("SELECT body FROM notes ORDER BY body")
            .select_as::<String>()
            .await
    })
    .await
    .unwrap()
    .unwrap()
}

async fn requested_at(tenant: &TestTenant) -> Option<Timestamp> {
    Tenant::find_or_fail(tenant.tenant.id).await.unwrap().work_requested_at
}

/// The marker is written in the background after the job was queued.
async fn wait_for_request(tenant: &TestTenant) -> Option<Timestamp> {
    for _ in 0..50 {
        if let Some(at) = requested_at(tenant).await {
            return Some(at);
        }
        laravel::task::sleep(std::time::Duration::from_millis(20)).await;
    }
    None
}

#[laravel::test(app = common::with_processes)]
async fn a_tenants_database_gets_the_applications_tables_but_not_the_central_ones(app: Application) {
    let central = Central::make(&app).await;
    let acme = TestTenant::at("acme", "acme.example.test", true).await;

    app.command("tenants:migrate")
        .await
        .assert_successful()
        .assert_error_output_contains("acme");

    let tables = run(&acme.tenant, async {
        db::query!(
            "SELECT format('jobs %s, tenants %s', to_regclass('jobs') IS NOT NULL, to_regclass('tenants') IS NOT NULL)"
        )
        .scalar::<String>()
        .await
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(tables.as_deref(), Some("jobs t, tenants f"));
    acme.drop().await;
    central.drop().await;
}

#[laravel::test(app = common::with_processes)]
async fn a_job_queued_as_a_tenant_runs_in_the_tenants_process(app: Application) {
    let central = Central::make(&app).await;
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    let globex = TestTenant::at("globex", "shop.globex.test", true).await;
    app.command("tenants:migrate").await.assert_successful();

    run(&acme.tenant, async {
        WriteNote { body: "queued".into() }.dispatch().await
    })
    .await
    .unwrap()
    .unwrap();

    assert!(wait_for_request(&acme).await.is_some(), "queueing marks the tenant");
    assert_eq!(requested_at(&globex).await, None);
    app.command("tenants:work --stop-when-empty").await.assert_successful();
    assert_eq!(
        notes(&acme).await,
        [
            "note of acme",
            "queued for acme at http://acme.example.test/notes with 1"
        ]
    );
    assert_eq!(notes(&globex).await, ["note of globex"]);
    assert_eq!(requested_at(&acme).await, None);
    acme.drop().await;
    globex.drop().await;
    central.drop().await;
}

#[laravel::test(app = common::with_processes)]
async fn without_queued_jobs_no_tenant_is_asked(app: Application) {
    let central = Central::make(&app).await;
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    assert_eq!(notes(&acme).await, ["note of acme"]);
    laravel_rust_tenancy::forget(acme.tenant.id);
    laravel::task::sleep(std::time::Duration::from_millis(200)).await;

    app.command("tenants:work --stop-when-empty")
        .await
        .assert_successful()
        .assert_no_output();

    assert!(
        db::manager().connection(&connection_name(acme.tenant.id)).is_err(),
        "no connection to the tenant's database was made"
    );
    assert_eq!(requested_at(&acme).await, None, "only queueing a job asks for a worker");
    acme.drop().await;
    central.drop().await;
}

#[laravel::test(app = common::with_processes)]
async fn migrating_stops_at_the_first_tenant_that_fails(app: Application) {
    let central = Central::make(&app).await;
    let mut acme = TestTenant::at("acme", "acme.example.test", true).await;
    let globex = TestTenant::at("globex", "shop.globex.test", true).await;
    update!(acme.tenant { db_password: "not its password" }).await.unwrap();

    app.command("tenants:migrate")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("tenant `acme` failed; the tenants after it weren't migrated");

    let migrated = run(&globex.tenant, async {
        db::query!("SELECT to_regclass('jobs') IS NOT NULL")
            .scalar::<bool>()
            .await
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(migrated, Some(false));
    acme.drop().await;
    globex.drop().await;
    central.drop().await;
}

#[laravel::test(app = common::with_processes)]
async fn a_delayed_job_has_its_tenant_looked_at_when_it_is_due(app: Application) {
    let central = Central::make(&app).await;
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    app.command("tenants:migrate").await.assert_successful();

    run(&acme.tenant, async {
        WriteNote { body: "later".into() }.dispatch().delay(1.hours()).await
    })
    .await
    .unwrap()
    .unwrap();
    wait_for_request(&acme).await;
    app.command("tenants:work --stop-when-empty").await.assert_successful();

    let due = requested_at(&acme).await.expect("the delayed job's time is noted");
    let in_an_hour = Timestamp::now() + 1.hours();
    assert!(due > in_an_hour - 1.minutes() && due <= in_an_hour, "{due}");
    assert_eq!(notes(&acme).await, ["note of acme"]);
    acme.drop().await;
    central.drop().await;
}

#[laravel::test(app = common::with_processes)]
async fn each_tenants_scheduler_runs_as_that_tenant(app: Application) {
    let central = Central::make(&app).await;
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    let globex = TestTenant::at("globex", "shop.globex.test", true).await;
    app.command("tenants:migrate").await.assert_successful();

    app.command("tenants:schedule --once").await.assert_successful();

    assert_eq!(notes(&acme).await, ["note of acme", "scheduled for acme"]);
    assert_eq!(notes(&globex).await, ["note of globex", "scheduled for globex"]);
    acme.drop().await;
    globex.drop().await;
    central.drop().await;
}

#[laravel::test(app = common::create)]
async fn a_tenants_process_has_no_commands_for_tenants(_app: Application) {
    let app = common::configure_with(laravel_rust_tenancy::TenancyServiceProvider::new)
        .with_envs([("TENANCY_TENANT", "7"), ("TENANCY_TENANT_SLUG", "acme")])
        .create();

    app.command("tenants:work").await.assert_failed();
}
