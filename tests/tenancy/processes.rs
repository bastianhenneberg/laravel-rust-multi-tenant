//! A tenant's jobs, scheduled tasks and migrations, each in a process of the tenant's own.

use laravel::config::database::Source;
use laravel::console::Signal;
use laravel::db;
use laravel::model::update;
use laravel::prelude::*;
use laravel::queue::{Queueable, job};
use laravel::testing::prelude::*;
use laravel::time::Timestamp;

use laravel_rust_multi_tenant::{Tenant, connection_name, run};

use crate::common::{self, Markers, TestTenant, bounded};

/// Notes who it ran as, and the link it would put in a mail.
#[derive(Queueable)]
pub struct WriteNote {
    pub body: String,
}

#[job]
impl WriteNote {
    async fn handle(self) -> laravel::Result<()> {
        let slug = laravel_rust_multi_tenant::current().map_or_default(|tenant| tenant.slug);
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

/// Notes the names a mail of the tenant's process would carry: the application's, the sender's, and the cache prefix
/// its requests share.
#[derive(Queueable)]
pub struct NoteNames;

#[job]
impl NoteNames {
    async fn handle(self) -> laravel::Result<()> {
        let config = laravel::config();
        let body = format!(
            "mail as {} from {} cached under {}",
            config.app.name,
            config.mail.from.name().unwrap_or_default(),
            config.cache.prefix
        );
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
pub(crate) struct Central(pub(crate) String);

impl Central {
    pub(crate) async fn make(app: &Application) -> Self {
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

    pub(crate) async fn drop(self) {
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
async fn wait_for_request(tenant: &TestTenant) -> Timestamp {
    wait_for(|| requested_at(tenant), "queueing marks the tenant").await
}

/// What `check` finds within a second; fails the test with `goal` when it finds nothing.
async fn wait_for<T, F: Future<Output = Option<T>>>(check: impl Fn() -> F, goal: &str) -> T {
    for _ in 0..50 {
        if let Some(found) = check().await {
            return found;
        }
        laravel::task::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("waited a second in vain: {goal}")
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

    bounded(app.command("tenants:migrate"))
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
    bounded(app.command("tenants:migrate")).await.assert_successful();

    run(&acme.tenant, async {
        WriteNote { body: "queued".into() }.dispatch().await
    })
    .await
    .unwrap()
    .unwrap();

    wait_for_request(&acme).await;
    assert_eq!(requested_at(&globex).await, None);
    bounded(app.command("tenants:work --stop-when-empty"))
        .await
        .assert_successful();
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
async fn a_tenants_job_sends_mail_under_the_tenants_name(app: Application) {
    let central = Central::make(&app).await;
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    bounded(app.command("tenants:migrate")).await.assert_successful();

    run(&acme.tenant, async { NoteNames.dispatch().await })
        .await
        .unwrap()
        .unwrap();
    bounded(app.command("tenants:work --stop-when-empty"))
        .await
        .assert_successful();

    let central_prefix = &laravel::config().cache.prefix;
    assert_eq!(
        notes(&acme).await,
        [
            "mail as Tenant acme from Tenant acme cached under ".to_owned() + central_prefix,
            "note of acme".to_owned()
        ]
    );
    acme.drop().await;
    central.drop().await;
}

#[laravel::test(app = common::with_processes)]
async fn without_queued_jobs_no_tenant_is_asked(app: Application) {
    let central = Central::make(&app).await;
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    assert_eq!(notes(&acme).await, ["note of acme"]);
    laravel_rust_multi_tenant::forget(acme.tenant.id);
    laravel::task::sleep(std::time::Duration::from_millis(200)).await;

    bounded(app.command("tenants:work --stop-when-empty --recheck 0"))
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

    bounded(app.command("tenants:migrate"))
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
    bounded(app.command("tenants:migrate")).await.assert_successful();

    run(&acme.tenant, async {
        WriteNote { body: "later".into() }.dispatch().delay(1.hours()).await
    })
    .await
    .unwrap()
    .unwrap();
    wait_for_request(&acme).await;
    bounded(app.command("tenants:work --stop-when-empty"))
        .await
        .assert_successful();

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
    wait_for(
        || async { requested_at(&acme).await.filter(|at| *at <= Timestamp::now()) },
        "a job due now moves the noted time forward",
    )
    .await;
    acme.drop().await;
    central.drop().await;
}

#[laravel::test(app = common::with_processes)]
async fn each_tenants_scheduler_runs_as_that_tenant(app: Application) {
    let central = Central::make(&app).await;
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    let globex = TestTenant::at("globex", "shop.globex.test", true).await;
    bounded(app.command("tenants:migrate")).await.assert_successful();

    bounded(app.command("tenants:schedule --once"))
        .await
        .assert_successful();

    assert_eq!(notes(&acme).await, ["note of acme", "scheduled for acme"]);
    assert_eq!(notes(&globex).await, ["note of globex", "scheduled for globex"]);
    assert!(
        requested_at(&acme).await.is_some(),
        "the job the scheduler queued is noted"
    );
    bounded(app.command("tenants:work --stop-when-empty --recheck 0"))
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
    bounded(app.command("tenants:migrate")).await.assert_successful();
    dispatch(&acme, "unmarked", 0).await;
    wait_for_request(&acme).await;
    set_request(&acme, None).await;
    bounded(app.command("tenants:migrate")).await.assert_successful();
    assert!(
        requested_at(&acme).await.is_some(),
        "migrating a tenant notes its next job"
    );
    set_request(&acme, None).await;

    bounded(app.command("tenants:work --stop-when-empty --recheck 0"))
        .await
        .assert_successful();
    assert_eq!(jobs(&acme).await, 1, "without the look, nothing asks for a worker");
    bounded(app.command("tenants:work --stop-when-empty"))
        .await
        .assert_successful();

    assert_eq!(jobs(&acme).await, 0);
    acme.drop().await;
    central.drop().await;
}

#[laravel::test(app = common::with_processes)]
async fn a_tenant_without_a_host_holds_up_no_other(app: Application) {
    let central = Central::make(&app).await;
    let acme = TestTenant::at("acme", "acme.example.test", false).await;
    let globex = TestTenant::at("globex", "shop.globex.test", true).await;
    bounded(app.command("tenants:migrate")).await.assert_successful();
    dispatch(&globex, "waiting", 0).await;
    wait_for_request(&globex).await;
    set_request(&acme, Some(Timestamp::now() - 1.minutes())).await;

    bounded(app.command("tenants:work --stop-when-empty --recheck 0"))
        .await
        .assert_successful()
        .assert_error_output_contains("The worker of tenant `acme` couldn't start: tenant `acme` has no verified host");
    assert_eq!(jobs(&globex).await, 0);
    bounded(app.command("tenants:schedule --once"))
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
    bounded(app.command("tenants:migrate")).await.assert_successful();
    dispatch(&acme, "lost", 0).await;
    dispatch(&globex, "waiting", 0).await;
    wait_for_request(&acme).await;
    wait_for_request(&globex).await;
    update!(acme.tenant { db_password: "not its password" }).await.unwrap();
    laravel_rust_multi_tenant::forget(acme.tenant.id);

    bounded(app.command("tenants:work --stop-when-empty --recheck 0"))
        .await
        .assert_successful()
        .assert_error_output_contains("The worker of tenant `acme` failed.");
    assert_eq!(jobs(&globex).await, 0);
    let again = requested_at(&acme).await.expect("acme is tried again");
    assert!(again > Timestamp::now() + 30.seconds(), "{again}");

    set_request(&acme, None).await;
    bounded(app.command("tenants:work --stop-when-empty"))
        .await
        .assert_successful()
        .assert_error_output_contains("The jobs of tenant `acme` couldn't be read");
    let again = requested_at(&acme).await.expect("acme is looked at again");
    assert!(again > Timestamp::now() + 30.seconds(), "{again}");
    acme.drop().await;
    globex.drop().await;
    central.drop().await;
}

#[laravel::test(app = common::with_processes)]
async fn jobs_run_on_the_queues_the_worker_is_given(app: Application) {
    let central = Central::make(&app).await;
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    bounded(app.command("tenants:migrate")).await.assert_successful();
    run(&acme.tenant, async {
        WriteNote { body: "mail".into() }.dispatch().on_queue("mail").await
    })
    .await
    .unwrap()
    .unwrap();
    wait_for_request(&acme).await;

    bounded(app.command("tenants:work --stop-when-empty --recheck 0"))
        .await
        .assert_successful();
    assert_eq!(jobs(&acme).await, 1);
    assert_eq!(requested_at(&acme).await, None, "a queue no worker takes asks for none");
    bounded(app.command("tenants:work --stop-when-empty --queue mail,default"))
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
    bounded(app.command("tenants:migrate")).await.assert_successful();
    dispatch(&acme, "taken", 0).await;
    wait_for_request(&acme).await;
    run(&acme.tenant, async {
        db::query!("UPDATE jobs SET reserved_at = now()").update().await
    })
    .await
    .unwrap()
    .unwrap();

    bounded(app.command("tenants:work --stop-when-empty --recheck 0"))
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
    bounded(app.command("tenants:migrate")).await.assert_successful();
    dispatch(&acme, "slow", 700).await;
    dispatch(&globex, "slow", 700).await;
    wait_for_request(&acme).await;
    wait_for_request(&globex).await;

    bounded(app.command("tenants:work --stop-when-empty --recheck 0 --processes 1"))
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
    bounded(app.command("tenants:migrate")).await.assert_successful();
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

    bounded(app.command("tenants:work --stop-when-empty --recheck 0"))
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
    bounded(app.command("tenants:migrate")).await.assert_successful();
    dispatch(&acme, "stopped", 3000).await;
    wait_for_request(&acme).await;

    bounded(app.command("tenants:work --recheck 0").sends_signal(Signal::Terminate))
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

#[laravel::test(app = common::create)]
async fn a_tenants_process_that_sees_the_provisioning_connection_doesnt_start(_app: Application) {
    let fault = common::as_tenant_process("postgres")
        .with_env(
            "TENANCY_PROVISION_DATABASE_URL",
            "postgres://maker:secret@localhost/central",
        )
        .create()
        .boot()
        .await
        .err()
        .map_or_default(|error| error.to_string());

    assert!(
        fault.contains("a tenant's process sees `TENANCY_PROVISION_DATABASE_URL`"),
        "{fault}"
    );
    assert!(!fault.contains("secret"), "{fault}");
}

#[laravel::test(app = common::tenant_seven)]
async fn a_tenants_process_is_the_tenant_on_its_own_connection_only(app: Application) {
    let elsewhere = db::using_connection("elsewhere", async { laravel_rust_multi_tenant::current() }).await;

    assert_eq!(
        laravel_rust_multi_tenant::current()
            .map(|tenant| tenant.slug)
            .as_deref(),
        Some("acme")
    );
    assert_eq!(elsewhere, None);
    bounded(app.command("tenants:work"))
        .await
        .assert_failed()
        .assert_error_output_contains("tenants:work");
}

/// The starts the tenants' processes noted in the test's [`Markers`] so far, one line each.
fn starts(markers: &Markers) -> Vec<String> {
    noted(markers, STARTS)
}

/// The lines the tenants' processes noted in the file `name` of the test's [`Markers`] so far.
fn noted(markers: &Markers, name: &str) -> Vec<String> {
    std::fs::read_to_string(markers.file(name))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// The file in a test's [`Markers`] its tenants' processes note their starts in.
const STARTS: &str = "starts";

/// The file in a test's [`Markers`] its tenants' processes note their ends in.
const ENDS: &str = "ends";

/// The second a start noted as `<n> <seconds>` was made in.
fn started_at(start: &str) -> Timestamp {
    let seconds = start
        .split_once(' ')
        .and_then(|(_, seconds)| seconds.parse().ok())
        .unwrap();
    Timestamp::from_second(seconds).unwrap()
}

/// Tenants' processes whose worker fails at once, before it takes a job.
fn failing_worker() -> Application {
    worker_failing_into("failing-worker")
}

/// [`failing_worker`] for a third test, with a file of its own.
fn worker_failing_for_the_look() -> Application {
    worker_failing_into("failing-for-the-look")
}

/// [`failing_worker`] for a second test, with a file of its own.
fn failing_worker_with_traffic() -> Application {
    worker_failing_into("failing-worker-with-traffic")
}

fn worker_failing_into(test: &'static str) -> Application {
    let file = Markers::prepare(test).join(STARTS);
    common::with_processes_through(&format!(
        r#"if [ "$1" = queue:work ]; then echo "$TENANCY_TENANT_SLUG" >> '{}'; exit 1; fi"#,
        file.display()
    ))
}

/// Tenants' processes whose worker fails at every start but the third, which notes when it ended. Each start is
/// noted with its second.
fn worker_that_recovers_once() -> Application {
    let markers = Markers::prepare("recovers-once");
    common::with_processes_through(&format!(
        r#"if [ "$1" = queue:work ]; then
            n=$(( $(wc -l 2>/dev/null < '{starts}' || echo 0) + 1 ))
            echo "$n $(date +%s)" >> '{starts}'
            [ "$n" = 3 ] || exit 1
            TENANCY_TEST_COMMAND="$*" {child}
            ended=$?
            echo "$n" >> '{ends}'
            exit $ended
        fi"#,
        starts = markers.join(STARTS).display(),
        ends = markers.join(ENDS).display(),
        child = common::CHILD,
    ))
}

/// Tenants' processes whose scheduler fails at once.
fn failing_scheduler() -> Application {
    let file = Markers::prepare("failing-scheduler").join(STARTS);
    common::with_processes_through(&format!(
        r#"if [ "$1" = schedule:run ]; then echo "$TENANCY_TENANT_SLUG" >> '{}'; exit 1; fi"#,
        file.display()
    ))
}

/// Polls `check` every 100 ms, for at most `seconds`.
async fn until(seconds: u64, check: impl AsyncFn() -> bool) -> bool {
    for _ in 0..seconds * 10 {
        if check().await {
            return true;
        }
        laravel::task::sleep(std::time::Duration::from_millis(100)).await;
    }
    false
}

/// Tenants' processes whose scheduler hangs for acme.
fn hanging_scheduler() -> Application {
    let file = Markers::prepare("hanging-scheduler").join(STARTS);
    common::with_processes_through(&format!(
        r#"if [ "$1" = schedule:run ]; then
            echo "$TENANCY_TENANT_SLUG" >> '{}'
            [ "$TENANCY_TENANT_SLUG" = acme ] && exec sleep 600
        fi"#,
        file.display()
    ))
}

/// Tenants' processes whose scheduler hangs, for every tenant.
fn every_scheduler_hangs() -> Application {
    common::with_processes_through(r#"[ "$1" = schedule:run ] && exec sleep 600"#)
}

/// Runs `command` for at most `seconds`; whether it ended by then.
async fn ends_within(app: &Application, command: &str, seconds: u64) -> bool {
    let run = app.command(command).into_future();
    laravel::task::select! {
        _ = run => true,
        () = laravel::task::sleep(std::time::Duration::from_secs(seconds)) => false,
    }
}

#[laravel::test(app = failing_worker)]
async fn a_worker_that_fails_at_once_waits_before_it_is_started_again(app: Application) {
    let markers = Markers::take("failing-worker");
    let central = Central::make(&app).await;
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    bounded(app.command("tenants:migrate")).await.assert_successful();
    dispatch(&acme, "stuck", 0).await;
    wait_for_request(&acme).await;

    let ended = ends_within(&app, "tenants:work --stop-when-empty --recheck 0", 10).await;

    assert!(ended, "the failed worker was started again and again");
    assert_eq!(starts(&markers), ["acme"]);
    let again = requested_at(&acme).await.expect("acme is tried again");
    assert!(again > Timestamp::now() + 30.seconds(), "{again}");
    assert_eq!(jobs(&acme).await, 1);
    acme.drop().await;
    central.drop().await;
}

#[laravel::test(app = hanging_scheduler)]
async fn a_scheduler_that_still_runs_is_not_started_again(app: Application) {
    let markers = Markers::take("hanging-scheduler");
    let central = Central::make(&app).await;
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    let globex = TestTenant::at("globex", "shop.globex.test", true).await;
    bounded(app.command("tenants:migrate")).await.assert_successful();
    let into_next_minute = 63 - Timestamp::now().as_second().rem_euclid(60);

    let ended = ends_within(
        &app,
        "tenants:schedule --processes 2",
        u64::try_from(into_next_minute).unwrap(),
    )
    .await;

    assert!(!ended);
    let started = starts(&markers);
    assert_eq!(started.iter().filter(|slug| *slug == "acme").count(), 1, "{started:?}");
    assert!(started.contains(&"globex".to_owned()), "{started:?}");
    acme.drop().await;
    globex.drop().await;
    central.drop().await;
}

#[laravel::test(app = every_scheduler_hangs)]
async fn a_scheduler_past_its_time_is_stopped(app: Application) {
    let central = Central::make(&app).await;
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    bounded(app.command("tenants:migrate")).await.assert_successful();

    let started = std::time::Instant::now();
    bounded(app.command("tenants:schedule --once --timeout 1"))
        .await
        .assert_successful()
        .assert_error_output_contains("The scheduler of tenant `acme` ran too long and was stopped.");

    assert!(
        started.elapsed() < std::time::Duration::from_secs(30),
        "the limit is in seconds"
    );

    acme.drop().await;
    central.drop().await;
}

#[laravel::test(app = common::with_processes)]
async fn a_suspended_tenant_without_a_host_is_migrated_too(app: Application) {
    let central = Central::make(&app).await;
    let mut gone = TestTenant::at("gone", "gone.example.test", false).await;
    update!(gone.tenant { status: laravel_rust_multi_tenant::TenantStatus::Suspended })
        .await
        .unwrap();
    let acme = TestTenant::at("acme", "acme.example.test", true).await;

    bounded(app.command("tenants:migrate"))
        .await
        .assert_successful()
        .assert_error_output_contains("Tenant `gone` migrated.")
        .assert_error_output_contains("Tenant `acme` migrated.");

    for tenant in [&gone, &acme] {
        assert_eq!(jobs(tenant).await, 0, "{} has the jobs table", tenant.tenant.slug);
    }
    gone.drop().await;
    acme.drop().await;
    central.drop().await;
}

#[laravel::test(app = common::with_processes)]
async fn a_tenant_still_being_made_is_left_to_its_making(app: Application) {
    let central = Central::make(&app).await;
    let mut half = TestTenant::at("half", "half.example.test", true).await;
    update!(half.tenant { status: laravel_rust_multi_tenant::TenantStatus::Provisioning })
        .await
        .unwrap();

    bounded(app.command("tenants:migrate"))
        .await
        .assert_successful()
        .assert_error_output_missing("half");

    half.drop().await;
    central.drop().await;
}

#[laravel::test(app = common::with_processes)]
async fn the_look_at_every_tenant_takes_a_few_at_a_time(app: Application) {
    let central = Central::make(&app).await;
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    let globex = TestTenant::at("globex", "shop.globex.test", true).await;
    let initech = TestTenant::at("initech", "initech.example.test", true).await;
    bounded(app.command("tenants:migrate")).await.assert_successful();
    for tenant in [&acme, &globex, &initech] {
        dispatch(tenant, "unmarked", 0).await;
        wait_for_request(tenant).await;
        set_request(tenant, None).await;
    }

    bounded(app.command("tenants:work").sends_signal(Signal::Terminate))
        .await
        .assert_exit_code(130);

    assert_eq!(requested_at(&globex).await, None, "globex waits for a later round");
    assert_eq!(requested_at(&initech).await, None, "initech waits for a later round");
    acme.drop().await;
    globex.drop().await;
    initech.drop().await;
    central.drop().await;
}

#[laravel::test(app = common::with_processes)]
async fn jobs_queued_by_migrations_on_any_queue_are_noted(app: Application) {
    let central = Central::make(&app).await;
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    bounded(app.command("tenants:migrate")).await.assert_successful();
    run(&acme.tenant, async {
        WriteNote { body: "mail".into() }.dispatch().on_queue("mail").await
    })
    .await
    .unwrap()
    .unwrap();
    wait_for_request(&acme).await;
    set_request(&acme, None).await;

    bounded(app.command("tenants:migrate")).await.assert_successful();
    assert!(requested_at(&acme).await.is_some(), "the job on `mail` is noted");
    bounded(app.command("tenants:work --stop-when-empty --recheck 0 --queue mail"))
        .await
        .assert_successful();

    assert_eq!(jobs(&acme).await, 0);
    acme.drop().await;
    central.drop().await;
}

#[laravel::test(app = common::with_processes)]
async fn a_later_job_keeps_the_earlier_request(app: Application) {
    let central = Central::make(&app).await;
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    bounded(app.command("tenants:migrate")).await.assert_successful();
    let asked = Timestamp::now() - 1.minutes();
    set_request(&acme, Some(asked)).await;
    run(&acme.tenant, async {
        WriteNote { body: "later".into() }.dispatch().delay(1.hours()).await
    })
    .await
    .unwrap()
    .unwrap();

    bounded(app.command("tenants:migrate")).await.assert_successful();

    let kept = requested_at(&acme).await.expect("the request stays");
    assert!(kept <= Timestamp::now(), "{kept}");
    acme.drop().await;
    central.drop().await;
}

#[laravel::test(app = common::with_processes)]
async fn a_busy_tenant_makes_way_for_the_others(app: Application) {
    let central = Central::make(&app).await;
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    let globex = TestTenant::at("globex", "shop.globex.test", true).await;
    bounded(app.command("tenants:migrate")).await.assert_successful();
    for _ in 0..20 {
        dispatch(&acme, "busy", 100).await;
    }
    run(&acme.tenant, async {
        db::query!("UPDATE jobs SET available_at = available_at - interval '1 hour'")
            .update()
            .await
    })
    .await
    .unwrap()
    .unwrap();
    wait_for_request(&acme).await;
    dispatch(&globex, "waiting", 0).await;
    wait_for_request(&globex).await;

    bounded(app.command("tenants:work --stop-when-empty --recheck 0 --processes 1 --max-time 1"))
        .await
        .assert_successful();

    let acme_end = slow_notes(&acme)
        .await
        .iter()
        .map(|note| note.3)
        .max()
        .expect("acme's jobs ran");
    let globex_start = slow_notes(&globex).await[0].2;
    assert!(
        globex_start < acme_end,
        "globex waited until acme's long waiting jobs were done"
    );
    acme.drop().await;
    globex.drop().await;
    central.drop().await;
}

#[laravel::test(app = common::create)]
async fn a_tenants_process_without_its_role_and_database_does_not_start(_app: Application) {
    let fault = common::configure_with(laravel_rust_multi_tenant::TenancyServiceProvider::new)
        .with_envs([("TENANCY_TENANT", "7"), ("TENANCY_TENANT_SLUG", "acme")])
        .create()
        .boot()
        .await
        .err()
        .map_or_else(String::new, |error| error.to_string());

    assert!(
        fault.contains("needs `TENANCY_TENANT_ROLE` and `TENANCY_TENANT_DATABASE`"),
        "{fault}"
    );
}

#[laravel::test(app = failing_worker_with_traffic)]
async fn new_jobs_do_not_cut_a_failing_workers_wait_short(app: Application) {
    let markers = Markers::take("failing-worker-with-traffic");
    let central = Central::make(&app).await;
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    bounded(app.command("tenants:migrate")).await.assert_successful();
    dispatch(&acme, "first", 0).await;
    wait_for_request(&acme).await;
    let tenant = acme.tenant.clone();
    let traffic = laravel::task::spawn(async move {
        for index in 0..10 {
            laravel::task::sleep(std::time::Duration::from_millis(500)).await;
            let body = format!("traffic {index}");
            run(&tenant, async { SlowNote { body, millis: 0 }.dispatch().await })
                .await
                .unwrap()
                .unwrap();
        }
        // As a scheduler's or migration's look at the tenant would.
        let id = tenant.id;
        db::query!("UPDATE tenants SET work_requested_at = now() - interval '1 minute' WHERE id = {id}")
            .update()
            .await
            .unwrap();
        laravel::task::sleep(std::time::Duration::from_secs(1)).await;
    });

    let ended = ends_within(&app, "tenants:work --recheck 0", 7).await;
    traffic.await.unwrap();

    assert!(!ended);
    assert_eq!(starts(&markers), ["acme"], "the failed worker waits its minute");
    acme.drop().await;
    central.drop().await;
}

#[laravel::test(app = worker_that_recovers_once)]
async fn a_worker_that_succeeds_starts_its_waits_over(app: Application) {
    let markers = Markers::take("recovers-once");
    let central = Central::make(&app).await;
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    bounded(app.command("tenants:migrate")).await.assert_successful();
    dispatch(&acme, "first", 0).await;
    wait_for_request(&acme).await;
    let check = async {
        // Fails after 1 s and after 2 s more, then runs the job.
        assert!(until(15, async || starts(&markers).len() == 3 && jobs(&acme).await == 0).await);
        assert!(until(10, async || noted(&markers, ENDS) == ["3"]).await);
        dispatch(&acme, "second", 0).await;
        assert!(until(10, async || starts(&markers).len() == 4).await);
        let fourth = started_at(&starts(&markers)[3]);
        // Its second, and the time asked before it started, are earlier than a wait after it.
        until(10, async || {
            requested_at(&acme).await.is_some_and(|at| at >= fourth + 1.seconds())
        })
        .await;
        requested_at(&acme).await.map(|again| (fourth, again))
    };

    let waited = laravel::task::select! {
        _ = app.command("tenants:work --recheck 0 --backoff 1").into_future() => None,
        waited = check => waited,
    };

    let (fourth, again) = waited.expect("the fourth failure asks again later");
    assert!(
        again >= fourth + 1.seconds(),
        "the fourth failure asks again later: {again}"
    );
    assert!(
        again < fourth + 4.seconds(),
        "after a success the wait starts again at one second: started {fourth}, asks again {again}"
    );
    assert_eq!(starts(&markers).len(), 4);
    acme.drop().await;
    central.drop().await;
}

#[laravel::test(app = failing_scheduler)]
async fn a_failing_scheduler_waits_before_it_runs_again(app: Application) {
    let markers = Markers::take("failing-scheduler");
    let central = Central::make(&app).await;
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    bounded(app.command("tenants:migrate")).await.assert_successful();
    let into_next_minute = 63 - Timestamp::now().as_second().rem_euclid(60);

    let ended = ends_within(&app, "tenants:schedule", u64::try_from(into_next_minute).unwrap()).await;

    assert!(!ended);
    assert_eq!(
        starts(&markers),
        ["acme"],
        "the next minute leaves the failed scheduler out"
    );
    acme.drop().await;
    central.drop().await;
}

#[laravel::test(app = common::with_processes)]
async fn a_scheduler_that_cannot_start_waits_before_it_is_tried_again(app: Application) {
    let central = Central::make(&app).await;
    let unhosted = TestTenant::at("unhosted", "unhosted.example.test", false).await;
    bounded(app.command("tenants:migrate")).await.assert_successful();
    let into_next_minute = 63 - Timestamp::now().as_second().rem_euclid(60);

    let ended = ends_within(&app, "tenants:schedule", u64::try_from(into_next_minute).unwrap()).await;

    assert!(!ended);
    assert_eq!(
        common::reported("The scheduler of tenant `unhosted` couldn't start"),
        1,
        "the failure goes to the error handler, and the next minute leaves the tenant out"
    );
    unhosted.drop().await;
    central.drop().await;
}

#[laravel::test(app = worker_failing_for_the_look)]
async fn a_failing_worker_lets_tenants_work_stop_when_empty(app: Application) {
    let markers = Markers::take("failing-for-the-look");
    let central = Central::make(&app).await;
    // globex first, so the look at every tenant comes to acme after its worker failed.
    let globex = TestTenant::at("globex", "shop.globex.test", true).await;
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    bounded(app.command("tenants:migrate")).await.assert_successful();
    dispatch(&acme, "stuck", 0).await;
    wait_for_request(&acme).await;

    let ended = ends_within(&app, "tenants:work --stop-when-empty", 15).await;

    assert!(ended, "the waiting tenant kept the worker command from stopping");
    assert_eq!(starts(&markers), ["acme"]);
    acme.drop().await;
    globex.drop().await;
    central.drop().await;
}

#[laravel::test(app = common::with_processes)]
async fn a_scheduler_without_a_timeout_runs_until_it_ends(app: Application) {
    let central = Central::make(&app).await;
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    bounded(app.command("tenants:migrate")).await.assert_successful();

    bounded(app.command("tenants:schedule --once --timeout 0"))
        .await
        .assert_successful()
        .assert_error_output_missing("ran too long");

    assert!(notes(&acme).await.contains(&"scheduled for acme".to_owned()));
    acme.drop().await;
    central.drop().await;
}

#[laravel::test(app = common::with_processes)]
async fn no_wait_after_a_failure_is_refused(app: Application) {
    let central = Central::make(&app).await;

    bounded(app.command("tenants:work --backoff 0 --stop-when-empty"))
        .await
        .assert_exit_code(2)
        .assert_error_output_contains("--backoff needs at least 1 second");
    bounded(app.command("tenants:schedule --backoff 0 --once"))
        .await
        .assert_exit_code(2)
        .assert_error_output_contains("--backoff needs at least 1 second");

    central.drop().await;
}
