//! A tenant's jobs, scheduled tasks and migrations, each in a process of the tenant's own.

use laravel::config::database::Source;
use laravel::console::Signal;
use laravel::db;
use laravel::model::update;
use laravel::prelude::*;
use laravel::queue::{Queueable, job};
use laravel::testing::prelude::*;
use laravel::time::Timestamp;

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

/// Takes a while, and notes its process and when it ran, in milliseconds.
#[derive(Queueable)]
pub struct SlowNote {
    pub body: String,
    pub millis: u64,
}

#[job]
impl SlowNote {
    async fn handle(self) -> laravel::Result<()> {
        let start = Timestamp::now().as_millisecond();
        laravel::task::sleep(std::time::Duration::from_millis(self.millis)).await;
        let body = format!(
            "{} {} {start} {}",
            self.body,
            std::process::id(),
            Timestamp::now().as_millisecond()
        );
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
    wait_for(|| requested_at(tenant)).await
}

async fn wait_for<T, F: Future<Output = Option<T>>>(check: impl Fn() -> F) -> Option<T> {
    for _ in 0..50 {
        if let Some(found) = check().await {
            return Some(found);
        }
        laravel::task::sleep(std::time::Duration::from_millis(20)).await;
    }
    None
}

async fn set_request(tenant: &TestTenant, at: Option<Timestamp>) {
    let id = tenant.tenant.id;
    db::query!("UPDATE tenants SET work_requested_at = {at} WHERE id = {id}")
        .update()
        .await
        .unwrap();
}

async fn jobs(tenant: &TestTenant) -> i64 {
    run(&tenant.tenant, async {
        db::query!("SELECT COUNT(*) FROM jobs").scalar::<i64>().await
    })
    .await
    .unwrap()
    .unwrap()
    .unwrap_or_default()
}

/// The process and the time span of each slow note, in milliseconds.
async fn slow_notes(tenant: &TestTenant) -> Vec<(String, u32, i64, i64)> {
    notes(tenant)
        .await
        .into_iter()
        .filter_map(|note| {
            let parts: Vec<&str> = note.split(' ').collect();
            match parts[..] {
                [body, pid, start, end] => Some((
                    body.to_owned(),
                    pid.parse().ok()?,
                    start.parse().ok()?,
                    end.parse().ok()?,
                )),
                _ => None,
            }
        })
        .collect()
}

async fn dispatch(tenant: &TestTenant, body: &str, millis: u64) {
    let body = body.to_owned();
    run(
        &tenant.tenant,
        async move { SlowNote { body, millis }.dispatch().await },
    )
    .await
    .unwrap()
    .unwrap();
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

    app.command("tenants:work --stop-when-empty --recheck 0")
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

    run(&acme.tenant, async {
        WriteNote { body: "now".into() }.dispatch().await
    })
    .await
    .unwrap()
    .unwrap();
    let asked = wait_for(|| async { requested_at(&acme).await.filter(|at| *at <= Timestamp::now()) }).await;
    assert!(asked.is_some(), "a job due now moves the noted time forward");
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
    assert!(
        requested_at(&acme).await.is_some(),
        "the job the scheduler queued is noted"
    );
    app.command("tenants:work --stop-when-empty --recheck 0")
        .await
        .assert_successful();
    assert_eq!(
        notes(&acme).await,
        [
            "from the scheduler for acme at http://acme.example.test/notes with 1",
            "note of acme",
            "scheduled for acme"
        ]
    );
    acme.drop().await;
    globex.drop().await;
    central.drop().await;
}

#[laravel::test(app = common::with_processes)]
async fn a_job_nothing_marked_is_found_by_the_look_at_every_tenant(app: Application) {
    let central = Central::make(&app).await;
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    app.command("tenants:migrate").await.assert_successful();
    dispatch(&acme, "unmarked", 0).await;
    wait_for_request(&acme).await;
    set_request(&acme, None).await;
    app.command("tenants:migrate").await.assert_successful();
    assert!(
        requested_at(&acme).await.is_some(),
        "migrating a tenant notes its next job"
    );
    set_request(&acme, None).await;

    app.command("tenants:work --stop-when-empty --recheck 0")
        .await
        .assert_successful();
    assert_eq!(jobs(&acme).await, 1, "without the look, nothing asks for a worker");
    app.command("tenants:work --stop-when-empty").await.assert_successful();

    assert_eq!(jobs(&acme).await, 0);
    acme.drop().await;
    central.drop().await;
}

#[laravel::test(app = common::with_processes)]
async fn a_tenant_without_a_host_holds_up_no_other(app: Application) {
    let central = Central::make(&app).await;
    let acme = TestTenant::at("acme", "acme.example.test", false).await;
    let globex = TestTenant::at("globex", "shop.globex.test", true).await;
    app.command("tenants:migrate --tenant globex").await.assert_successful();
    dispatch(&globex, "waiting", 0).await;
    wait_for_request(&globex).await;
    set_request(&acme, Some(Timestamp::now() - 1.minutes())).await;

    app.command("tenants:work --stop-when-empty --recheck 0")
        .await
        .assert_successful()
        .assert_error_output_contains("The worker of tenant `acme` couldn't start: tenant `acme` has no verified host");
    assert_eq!(jobs(&globex).await, 0);
    app.command("tenants:schedule --once")
        .await
        .assert_successful()
        .assert_error_output_contains("The scheduler of tenant `acme` couldn't start");

    assert!(notes(&globex).await.contains(&"scheduled for globex".to_owned()));
    let again = requested_at(&acme).await.expect("acme is tried again");
    assert!(again > Timestamp::now() + 30.seconds(), "{again}");
    acme.drop().await;
    globex.drop().await;
    central.drop().await;
}

#[laravel::test(app = common::with_processes)]
async fn a_tenant_whose_database_fails_holds_up_no_other(app: Application) {
    let central = Central::make(&app).await;
    let mut acme = TestTenant::at("acme", "acme.example.test", true).await;
    let globex = TestTenant::at("globex", "shop.globex.test", true).await;
    app.command("tenants:migrate").await.assert_successful();
    dispatch(&acme, "lost", 0).await;
    dispatch(&globex, "waiting", 0).await;
    wait_for_request(&acme).await;
    wait_for_request(&globex).await;
    update!(acme.tenant { db_password: "not its password" }).await.unwrap();
    laravel_rust_tenancy::forget(acme.tenant.id);

    app.command("tenants:work --stop-when-empty --recheck 0")
        .await
        .assert_successful()
        .assert_error_output_contains("The worker of tenant `acme` failed.")
        .assert_error_output_contains("The jobs of tenant `acme` couldn't be read");

    assert_eq!(jobs(&globex).await, 0);
    let again = requested_at(&acme).await.expect("acme is tried again");
    assert!(again > Timestamp::now() + 30.seconds(), "{again}");
    acme.drop().await;
    globex.drop().await;
    central.drop().await;
}

#[laravel::test(app = common::with_processes)]
async fn jobs_run_on_the_queues_the_worker_is_given(app: Application) {
    let central = Central::make(&app).await;
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    app.command("tenants:migrate").await.assert_successful();
    run(&acme.tenant, async {
        WriteNote { body: "mail".into() }.dispatch().on_queue("mail").await
    })
    .await
    .unwrap()
    .unwrap();
    wait_for_request(&acme).await;

    app.command("tenants:work --stop-when-empty --recheck 0")
        .await
        .assert_successful();
    assert_eq!(jobs(&acme).await, 1);
    assert_eq!(requested_at(&acme).await, None, "a queue no worker takes asks for none");
    app.command("tenants:work --stop-when-empty --queue mail,default")
        .await
        .assert_successful();

    assert_eq!(jobs(&acme).await, 0);
    acme.drop().await;
    central.drop().await;
}

#[laravel::test(app = common::with_processes)]
async fn a_reserved_job_is_looked_at_when_its_lease_ends(app: Application) {
    let central = Central::make(&app).await;
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    app.command("tenants:migrate").await.assert_successful();
    dispatch(&acme, "taken", 0).await;
    wait_for_request(&acme).await;
    run(&acme.tenant, async {
        db::query!("UPDATE jobs SET reserved_at = now()").update().await
    })
    .await
    .unwrap()
    .unwrap();

    app.command("tenants:work --stop-when-empty --recheck 0")
        .await
        .assert_successful();

    let due = requested_at(&acme).await.expect("the lease's end is noted");
    assert!(
        due > Timestamp::now() + 30.seconds() && due <= Timestamp::now() + 1.minutes(),
        "{due}"
    );
    acme.drop().await;
    central.drop().await;
}

#[laravel::test(app = common::with_processes)]
async fn no_more_tenants_than_allowed_run_at_once(app: Application) {
    let central = Central::make(&app).await;
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    let globex = TestTenant::at("globex", "shop.globex.test", true).await;
    app.command("tenants:migrate").await.assert_successful();
    dispatch(&acme, "slow", 700).await;
    dispatch(&globex, "slow", 700).await;
    wait_for_request(&acme).await;
    wait_for_request(&globex).await;

    app.command("tenants:work --stop-when-empty --recheck 0 --processes 1")
        .await
        .assert_successful();

    let [(_, _, a_start, a_end)] = slow_notes(&acme).await[..] else {
        panic!("acme's job ran once")
    };
    let [(_, _, g_start, g_end)] = slow_notes(&globex).await[..] else {
        panic!("globex's job ran once")
    };
    assert!(a_end <= g_start || g_end <= a_start, "the two ran at once");
    acme.drop().await;
    globex.drop().await;
    central.drop().await;
}

#[laravel::test(app = common::with_processes)]
async fn a_tenant_has_one_worker_at_a_time(app: Application) {
    let central = Central::make(&app).await;
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    app.command("tenants:migrate").await.assert_successful();
    dispatch(&acme, "first", 2000).await;
    wait_for_request(&acme).await;
    let tenant = acme.tenant.clone();
    let later = laravel::task::spawn(async move {
        laravel::task::sleep(std::time::Duration::from_millis(600)).await;
        run(&tenant, async {
            SlowNote {
                body: "second".into(),
                millis: 0,
            }
            .dispatch()
            .await
        })
        .await
    });

    app.command("tenants:work --stop-when-empty --recheck 0")
        .await
        .assert_successful();
    later.await.unwrap().unwrap().unwrap();

    let ran = slow_notes(&acme).await;
    assert_eq!(ran.len(), 2, "{ran:?}");
    assert_eq!(ran[0].1, ran[1].1, "both jobs ran in the tenant's one worker");
    acme.drop().await;
    central.drop().await;
}

#[laravel::test(app = common::with_processes)]
async fn stopping_stops_the_tenants_workers_and_keeps_their_jobs(app: Application) {
    let central = Central::make(&app).await;
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    app.command("tenants:migrate").await.assert_successful();
    dispatch(&acme, "stopped", 3000).await;
    wait_for_request(&acme).await;

    app.command("tenants:work --recheck 0")
        .sends_signal(Signal::Terminate)
        .await
        .assert_exit_code(130);

    assert_eq!(jobs(&acme).await, 1, "the worker was stopped before the job");
    assert_eq!(slow_notes(&acme).await, [] as [(std::string::String, u32, i64, i64); 0]);
    assert!(requested_at(&acme).await.is_some(), "the job is asked for again");
    acme.drop().await;
    central.drop().await;
}

#[laravel::test(app = common::create)]
async fn a_tenants_process_runs_only_as_the_tenants_role(_app: Application) {
    let fault = common::as_tenant_process("someone_else")
        .create()
        .boot()
        .await
        .err()
        .map_or_default(|error| error.to_string());

    assert!(fault.contains("runs as `postgres@"), "{fault}");
    assert!(fault.contains("not as `someone_else@"), "{fault}");
}

#[laravel::test(app = common::tenant_seven)]
async fn a_tenants_process_is_the_tenant_on_its_own_connection_only(app: Application) {
    let elsewhere = db::using_connection("elsewhere", async { laravel_rust_tenancy::current() }).await;

    assert_eq!(
        laravel_rust_tenancy::current().map(|tenant| tenant.slug).as_deref(),
        Some("acme")
    );
    assert_eq!(elsewhere, None);
    app.command("tenants:work")
        .await
        .assert_failed()
        .assert_error_output_contains("tenants:work");
}
