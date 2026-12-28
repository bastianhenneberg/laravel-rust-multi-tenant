//! Deleting a tenant: only a suspended one, named twice, dumped before its database, role and rows are dropped; and
//! a process that holds the provisioning connection keeps it from the processes it starts.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use laravel::db::{self, AssertSqlSafe};
use laravel::event::{self, Dispatcher, Event};
use laravel::process::Process;
use laravel::testing::prelude::*;

use laravel_rust_multi_tenant::{NewTenant, Tenant, TenantDeleted, TenantDomain, TenantStatus};

use crate::common::{self, Markers, bounded};
use crate::provision::{Provisioning, opens, tenant};

/// Makes an active tenant `slug`, then suspends it.
async fn suspended(app: &Application, slug: &str) {
    laravel_rust_multi_tenant::create(NewTenant::new(slug, slug))
        .await
        .unwrap();
    app.command(&format!("tenants:suspend {slug}"))
        .await
        .assert_successful();
}

/// The dumps of the tenant `slug` in the tests' folder, each removed once found.
fn dumps_of(slug: &str) -> Vec<Vec<u8>> {
    let Ok(entries) = std::fs::read_dir(common::dumps()) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&format!("{slug}-")))
        .map(|entry| {
            let path = entry.path();
            let mode = std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&path).unwrap().permissions());
            assert_eq!(mode & 0o777, 0o600, "only the application's user reads a dump");
            let body = std::fs::read(&path).unwrap();
            std::fs::remove_file(&path).unwrap();
            body
        })
        .collect()
}

#[laravel::test(app = common::with_deleting)]
async fn a_suspended_tenant_is_dumped_then_dropped_with_its_role_and_rows(app: Application) {
    let events = event::fake();
    let provisioning = Provisioning::make(&app).await;
    suspended(&app, "gone").await;
    let gone = tenant("gone").await;
    laravel_rust_multi_tenant::run(&gone, async {
        laravel::db::query!("CREATE TABLE kept (note text); INSERT INTO kept VALUES ('in the dump')")
            .unprepared()
            .await
    })
    .await
    .unwrap()
    .unwrap();

    app.command("tenants:delete gone")
        .expects_question("Type `gone` to delete the tenant and its database", "gone")
        .await
        .assert_successful();

    let dumps = dumps_of("gone");
    assert_eq!(dumps.len(), 1, "one dump");
    assert!(dumps[0].starts_with(b"PGDMP"), "pg_dump's custom format");
    let restored = Process::new(["pg_restore", "--data-only", "--file=-"])
        .input(dumps[0].clone())
        .run()
        .await
        .unwrap();
    assert!(restored.output().contains("in the dump"), "the tenant's rows are in it");
    assert!(!restored.output().contains(&*gone.db_password));
    assert_eq!((provisioning.databases().await, provisioning.roles().await), (0, 0));
    assert_eq!(Tenant::query().count().await.unwrap(), 0);
    assert_eq!(TenantDomain::query().count().await.unwrap(), 0);
    assert!(!opens(&gone.database, &gone.db_username, &gone.db_password).await);
    events.assert_dispatched_where::<TenantDeleted>(|deleted| deleted.tenant_id == gone.id && deleted.slug == "gone");
    events.assert_dispatched_times::<TenantDeleted>(1);
    provisioning.drop().await;
}

#[laravel::test(app = common::with_deleting_relative)]
async fn a_relative_folder_for_dumps_is_under_the_applications_base_path(app: Application) {
    let provisioning = Provisioning::make(&app).await;
    suspended(&app, "based").await;

    laravel_rust_multi_tenant::delete("based", "based").await.unwrap();

    let folder = common::base_path().join("dumps");
    let names: Vec<String> = std::fs::read_dir(&folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    std::fs::remove_dir_all(common::base_path()).unwrap();
    assert_eq!(names.len(), 1, "{names:?}");
    assert!(names[0].starts_with("based-"), "{names:?}");
    provisioning.drop().await;
}

#[laravel::test(app = common::with_deleting)]
async fn an_active_tenant_or_a_wrong_confirmation_deletes_nothing(app: Application) {
    let events = event::fake();
    let provisioning = Provisioning::make(&app).await;
    laravel_rust_multi_tenant::create(NewTenant::new("kept", "Kept"))
        .await
        .unwrap();

    let active = laravel_rust_multi_tenant::delete("kept", "kept").await;
    app.command("tenants:suspend kept").await.assert_successful();
    let misnamed = laravel_rust_multi_tenant::delete("kept", "Kept").await;
    let console = app
        .command("tenants:delete kept")
        .expects_question("Type `kept` to delete the tenant and its database", "")
        .await;
    let unknown = laravel_rust_multi_tenant::delete("nobody", "nobody").await;

    assert_eq!(active.unwrap_err().status(), 422);
    assert_eq!(misnamed.unwrap_err().status(), 422);
    console
        .assert_exit_code(1)
        .assert_error_output_contains("confirm with its slug");
    assert_eq!(unknown.unwrap_err().status(), 404);
    let kept = tenant("kept").await;
    assert_eq!(kept.status, TenantStatus::Suspended);
    assert!(opens(&kept.database, &kept.db_username, &kept.db_password).await);
    assert_eq!(dumps_of("kept").len(), 0);
    events.assert_not_dispatched::<TenantDeleted>();
    provisioning.drop().await;
}

#[laravel::test(app = common::with_deleting)]
async fn a_tenant_whose_dump_fails_is_suspended_again_with_why_and_nothing_dropped(app: Application) {
    let events = event::fake();
    let provisioning = Provisioning::make(&app).await;
    suspended(&app, "undumped").await;
    let undumped = tenant("undumped").await;
    // Its role may no longer open its database, so pg_dump can't.
    common::sql(
        &common::server("postgres"),
        format!("ALTER ROLE {} NOLOGIN", undumped.db_username),
    )
    .await;

    let refused = laravel_rust_multi_tenant::delete("undumped", "undumped").await;

    assert_eq!(refused.unwrap_err().status(), 500);
    let undumped = tenant("undumped").await;
    assert_eq!(undumped.status, TenantStatus::Suspended);
    let failure = undumped.failure.expect("why it failed");
    assert!(failure.contains("couldn't be dumped"), "{failure}");
    assert_eq!((provisioning.databases().await, provisioning.roles().await), (1, 1));
    assert!(dumps_of("undumped").is_empty(), "no half dump is left");
    events.assert_not_dispatched::<TenantDeleted>();
    provisioning.drop().await;
}

/// The central database reads a backslash in a plain string as an escape here, so the failure's own would end it early.
#[laravel::test(app = common::with_deleting_into_no_folder)]
async fn why_a_dump_failed_is_kept_word_for_word_however_the_server_reads_strings(app: Application) {
    let provisioning = Provisioning::make(&app).await;
    // `ALTER DATABASE` counts for the sessions after it.
    let central = db::default_connection().unwrap();
    let set = "DO $$ BEGIN EXECUTE format('ALTER DATABASE %I SET standard_conforming_strings = off', \
               current_database()); END $$";
    common::sql(&central, set.to_owned()).await;
    central.disconnect();
    let setting = central
        .query("SHOW standard_conforming_strings")
        .scalar::<String>()
        .await;
    assert_eq!(setting.unwrap().as_deref(), Some("off"));
    suspended(&app, "worded").await;

    let refused = laravel_rust_multi_tenant::delete("worded", "worded").await;

    assert_eq!(refused.unwrap_err().status(), 500);
    let worded = tenant("worded").await;
    assert_eq!(worded.status, TenantStatus::Suspended);
    let failure = worded.failure.expect("why it failed");
    let folder = common::no_folder();
    assert!(failure.contains(&*folder.to_string_lossy()), "{failure}");
    std::fs::remove_file(folder).unwrap();
    provisioning.drop().await;
}

/// Makes the suspended tenant `slug`, runs `statement` as its role in its database, then deletes it; the tenant as it
/// was before the delete, and whether the delete succeeded.
async fn delete_after_its_own(app: &Application, slug: &str, statement: &str) -> (Tenant, laravel::Result<()>) {
    suspended(app, slug).await;
    let made = tenant(slug).await;
    let as_tenant = common::as_role(&made.database, &made.db_username, &made.db_password);
    common::sql(
        &as_tenant,
        statement.replace("{database}", &format!("\"{}\"", made.database)),
    )
    .await;
    as_tenant.disconnect();

    let deleted = laravel_rust_multi_tenant::delete(slug, slug).await;
    (made, deleted)
}

#[laravel::test(app = common::with_deleting)]
async fn a_tenant_cant_keep_its_dump_out_with_settings_of_its_own(app: Application) {
    let provisioning = Provisioning::make(&app).await;

    let (made, deleted) = delete_after_its_own(
        &app,
        "preloading",
        "ALTER DATABASE {database} SET local_preload_libraries = 'nowhere'; \
         ALTER ROLE CURRENT_USER SET local_preload_libraries = 'nowhere'",
    )
    .await;

    deleted.unwrap();
    assert_eq!(dumps_of("preloading").len(), 1);
    assert_eq!((provisioning.databases().await, provisioning.roles().await), (0, 0));
    assert!(!opens(&made.database, &made.db_username, &made.db_password).await);
    provisioning.drop().await;
}

#[laravel::test(app = common::with_deleting)]
async fn a_tenant_cant_keep_its_dump_out_by_limiting_or_revoking_connections(app: Application) {
    let provisioning = Provisioning::make(&app).await;

    let (_, limited) = delete_after_its_own(&app, "limited", "ALTER DATABASE {database} CONNECTION LIMIT 0").await;
    let (_, revoked) = delete_after_its_own(
        &app,
        "revoked",
        "REVOKE CONNECT ON DATABASE {database} FROM PUBLIC, CURRENT_USER",
    )
    .await;

    limited.unwrap();
    revoked.unwrap();
    assert_eq!((dumps_of("limited").len(), dumps_of("revoked").len()), (1, 1));
    assert_eq!((provisioning.databases().await, provisioning.roles().await), (0, 0));
    provisioning.drop().await;
}

#[laravel::test(app = common::with_deleting)]
async fn deleting_sets_the_settings_of_the_tenants_role_back(app: Application) {
    let provisioning = Provisioning::make(&app).await;

    // The dump fails, so the role is still there to look at.
    let (made, deleted) = delete_after_its_own(
        &app,
        "settings",
        "ALTER ROLE CURRENT_USER SET idle_session_timeout = '1ms'; \
         ALTER ROLE CURRENT_USER IN DATABASE {database} SET idle_session_timeout = '1ms'; \
         CREATE TABLE hidden (note text); ALTER TABLE hidden ENABLE ROW LEVEL SECURITY; \
         ALTER TABLE hidden FORCE ROW LEVEL SECURITY",
    )
    .await;

    assert_eq!(deleted.unwrap_err().status(), 500);
    let settings = common::server("postgres")
        .query(AssertSqlSafe(format!(
            "SELECT COUNT(*) FROM pg_db_role_setting WHERE setrole = '{}'::regrole",
            made.db_username
        )))
        .scalar::<i64>()
        .await
        .unwrap();
    assert_eq!(settings, Some(0));
    assert_eq!(dumps_of("settings").len(), 0);
    provisioning.drop().await;
}

#[laravel::test(app = common::with_deleting)]
async fn a_tenant_cant_keep_its_dump_out_by_changing_its_password(app: Application) {
    let provisioning = Provisioning::make(&app).await;

    let (_, deleted) =
        delete_after_its_own(&app, "repassworded", "ALTER ROLE CURRENT_USER PASSWORD 'its own now'").await;

    assert!(deleted.is_ok(), "{deleted:?}");
    assert_eq!(dumps_of("repassworded").len(), 1);
    assert_eq!((provisioning.databases().await, provisioning.roles().await), (0, 0));
    provisioning.drop().await;
}

#[laravel::test(app = common::with_deleting)]
async fn a_session_the_tenant_keeps_open_cant_hold_its_dump_back(app: Application) {
    let provisioning = Provisioning::make(&app).await;
    suspended(&app, "holding").await;
    let made = tenant("holding").await;
    let as_tenant = common::as_role(&made.database, &made.db_username, &made.db_password);
    common::sql(&as_tenant, "CREATE TABLE held (note text)".to_owned()).await;
    as_tenant.disconnect();
    let mut url = url::Url::parse(&std::env::var("DATABASE_URL").unwrap()).unwrap();
    url.set_path(&made.database);
    url.set_username(&made.db_username).unwrap();
    url.set_password(Some(&made.db_password)).unwrap();
    let mut session = std::process::Command::new("psql")
        .args([url.as_str(), "-X", "-q", "-c"])
        .arg("BEGIN; LOCK TABLE held IN ACCESS EXCLUSIVE MODE; SELECT pg_sleep(120)")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let admin = common::server("postgres");
    let mut held = 0;
    for _ in 0..500 {
        held = admin
            .query(AssertSqlSafe(format!(
                "SELECT COUNT(*) FROM pg_locks JOIN pg_database ON pg_database.oid = pg_locks.database \
                 WHERE datname = '{}' AND locktype = 'relation' AND mode = 'AccessExclusiveLock' AND granted",
                made.database
            )))
            .scalar::<i64>()
            .await
            .unwrap()
            .unwrap_or_default();
        if held > 0 {
            break;
        }
        laravel::task::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(held, 1, "the tenant's session holds its lock");

    let deleted = laravel::task::select! {
        deleted = laravel_rust_multi_tenant::delete("holding", "holding") => deleted,
        () = laravel::task::sleep(std::time::Duration::from_secs(30)) => {
            Err(laravel::abort_with(500, "the dump waited"))
        }
    };

    let _ = session.kill();
    let _ = session.wait();
    assert!(deleted.is_ok(), "{deleted:?}");
    assert_eq!(dumps_of("holding").len(), 1);
    assert_eq!((provisioning.databases().await, provisioning.roles().await), (0, 0));
    provisioning.drop().await;
}

#[laravel::test(app = common::with_deleting)]
async fn a_tenant_cant_keep_its_database_from_being_dropped_by_making_it_a_template(app: Application) {
    let provisioning = Provisioning::make(&app).await;

    let (_, deleted) = delete_after_its_own(&app, "templated", "ALTER DATABASE {database} IS_TEMPLATE true").await;

    deleted.unwrap();
    assert_eq!(dumps_of("templated").len(), 1);
    assert_eq!((provisioning.databases().await, provisioning.roles().await), (0, 0));
    provisioning.drop().await;
}

#[laravel::test(app = common::with_deleting)]
async fn a_lock_no_one_gives_up_fails_the_dump_and_keeps_the_tenant(app: Application) {
    let provisioning = Provisioning::make(&app).await;
    suspended(&app, "locked").await;
    let locked = tenant("locked").await;
    // A superuser's session, which the provisioning role can't end, stands for one opened after the others ended.
    let as_tenant = common::as_role(&locked.database, &locked.db_username, &locked.db_password);
    common::sql(&as_tenant, "CREATE TABLE held (note text)".to_owned()).await;
    as_tenant.disconnect();
    let holding = common::server(&locked.database);
    let mut lock = holding.begin().await.unwrap();
    lock.query("LOCK TABLE held IN ACCESS EXCLUSIVE MODE")
        .statement()
        .await
        .unwrap();

    let deleting = Box::pin(laravel_rust_multi_tenant::delete("locked", "locked"));
    let deleted = laravel::task::timeout(60.seconds(), deleting).await;

    lock.rollback().await.unwrap();
    holding.disconnect();
    assert_eq!(deleted.expect("the dump gave up").unwrap_err().status(), 500);
    let kept = tenant("locked").await;
    assert_eq!(kept.status, TenantStatus::Suspended);
    let failure = kept.failure.expect("why it failed");
    assert!(
        failure.contains("LOCK TABLE") && failure.contains("timeout"),
        "{failure}"
    );
    assert!(dumps_of("locked").is_empty(), "no half dump is left");
    assert_eq!((provisioning.databases().await, provisioning.roles().await), (1, 1));
    provisioning.drop().await;
}

#[laravel::test(app = common::with_deleting)]
async fn a_table_that_forces_row_security_on_its_owner_fails_the_dump_and_keeps_the_tenant(app: Application) {
    let events = event::fake();
    let provisioning = Provisioning::make(&app).await;

    let (made, deleted) = delete_after_its_own(
        &app,
        "forced",
        "CREATE TABLE hidden (note text); ALTER TABLE hidden ENABLE ROW LEVEL SECURITY; \
         ALTER TABLE hidden FORCE ROW LEVEL SECURITY",
    )
    .await;

    assert_eq!(deleted.unwrap_err().status(), 500);
    let forced = tenant("forced").await;
    assert_eq!(forced.status, TenantStatus::Suspended);
    let failure = forced.failure.expect("why it failed");
    assert!(failure.contains("row-level security"), "{failure}");
    assert_eq!((provisioning.databases().await, provisioning.roles().await), (1, 1));
    assert!(opens(&made.database, &made.db_username, &made.db_password).await);
    assert_eq!(dumps_of("forced").len(), 0);
    events.assert_not_dispatched::<TenantDeleted>();
    provisioning.drop().await;
}

#[laravel::test(app = common::with_deleting)]
async fn a_dump_that_fails_leaves_the_provisioning_role_unable_to_act_as_the_tenants(app: Application) {
    let provisioning = Provisioning::make(&app).await;

    let (made, deleted) = delete_after_its_own(
        &app,
        "unshared",
        "CREATE TABLE hidden (note text); ALTER TABLE hidden ENABLE ROW LEVEL SECURITY; \
         ALTER TABLE hidden FORCE ROW LEVEL SECURITY",
    )
    .await;

    assert_eq!(deleted.unwrap_err().status(), 500);
    assert_eq!(tenant("unshared").await.status, TenantStatus::Suspended);
    assert!(!provisioning.acts_as(&made.db_username).await);
    provisioning.drop().await;
}

#[laravel::test(app = common::with_deleting)]
async fn a_queued_delete_answers_404_at_once_and_is_done_by_the_central_worker(app: Application) {
    let provisioning = Provisioning::make(&app).await;
    suspended(&app, "queued").await;
    let queued = tenant("queued").await;

    app.get("/api/whoami")
        .header("host", "queued.tenants.test")
        .await
        .assert_status(503);

    laravel_rust_multi_tenant::delete_queued(&queued, "queued")
        .await
        .unwrap();

    assert_eq!(tenant("queued").await.status, TenantStatus::Deleting);
    app.get("/api/whoami")
        .header("host", "queued.tenants.test")
        .await
        .assert_not_found();
    bounded(app.command("queue:work --queue=tenancy --stop-when-empty"))
        .await
        .assert_successful();
    assert_eq!(dumps_of("queued").len(), 1);
    assert_eq!((provisioning.databases().await, provisioning.roles().await), (0, 0));
    assert_eq!(Tenant::query().count().await.unwrap(), 0);
    provisioning.drop().await;
}

#[laravel::test(app = common::with_deleting)]
async fn a_queued_delete_of_a_tenant_no_longer_being_deleted_drops_nothing(app: Application) {
    let provisioning = Provisioning::make(&app).await;
    suspended(&app, "back").await;
    let back = tenant("back").await;
    laravel_rust_multi_tenant::delete_queued(&back, "back").await.unwrap();
    // Made active again behind the console's back, before the worker comes to the job.
    let id = back.id;
    laravel::db::query!("UPDATE tenants SET status = 'active' WHERE id = {id}")
        .update()
        .await
        .unwrap();

    bounded(app.command("queue:work --queue=tenancy --stop-when-empty"))
        .await
        .assert_successful();

    assert_eq!(tenant("back").await.status, TenantStatus::Active);
    assert!(opens(&back.database, &back.db_username, &back.db_password).await);
    assert_eq!((provisioning.databases().await, provisioning.roles().await), (1, 1));
    assert_eq!(dumps_of("back").len(), 0, "nothing was dumped");
    provisioning.drop().await;
}

#[laravel::test(app = common::with_deleting)]
async fn deleting_again_after_its_role_stayed_goes_on_without_a_second_dump(app: Application) {
    let provisioning = Provisioning::make(&app).await;
    suspended(&app, "half").await;
    let half = tenant("half").await;
    let admin = common::server("postgres");
    let central: String = laravel::db::query!("SELECT current_database()")
        .scalar()
        .await
        .unwrap()
        .unwrap();
    // A right on another database holds the role, so its database is dropped and it isn't.
    let grant = format!("CONNECT ON DATABASE {central}");
    common::sql(&admin, format!("GRANT {grant} TO {}", half.db_username)).await;

    let first = laravel_rust_multi_tenant::delete("half", "half").await;

    let failure = first.unwrap_err().to_string();
    assert!(failure.contains("its role couldn't be dropped"), "{failure}");
    assert_eq!(tenant("half").await.status, TenantStatus::Deleting);
    assert_eq!((provisioning.databases().await, provisioning.roles().await), (0, 1));
    assert_eq!(dumps_of("half").len(), 1);

    common::sql(&admin, format!("REVOKE {grant} FROM {}", half.db_username)).await;
    laravel_rust_multi_tenant::delete("half", "half").await.unwrap();

    assert_eq!(Tenant::query().count().await.unwrap(), 0);
    assert_eq!((provisioning.databases().await, provisioning.roles().await), (0, 0));
    assert!(
        dumps_of("half").is_empty(),
        "a database that is gone isn't dumped again"
    );
    provisioning.drop().await;
}

/// Whether the listener of [`with_a_listener_that_fails_once`] fails the next time.
static LISTENER_FAILS: AtomicBool = AtomicBool::new(true);
/// The deletions that listener heard of.
static HEARD: Mutex<Vec<(i64, String)>> = Mutex::new(Vec::new());

/// Removes what the application keeps of a deleted tenant, and fails the first time, as when its files can't be
/// removed.
async fn removes_its_files(deleted: Event<TenantDeleted>) -> laravel::Result<()> {
    HEARD.lock().unwrap().push((deleted.tenant_id, deleted.slug.clone()));
    if LISTENER_FAILS.swap(false, Ordering::SeqCst) {
        return Err(laravel::Error::msg("its files couldn't be removed"));
    }
    Ok(())
}

fn with_a_listener_that_fails_once() -> Application {
    common::with_deleting_heard_by(|events: &mut Dispatcher| {
        events.listen(removes_its_files);
    })
}

#[laravel::test(app = with_a_listener_that_fails_once)]
async fn a_tenant_whose_listener_fails_stays_being_deleted_and_deleting_it_again_tells_again(app: Application) {
    let provisioning = Provisioning::make(&app).await;
    suspended(&app, "heard").await;
    let heard = tenant("heard").await;

    let first = laravel_rust_multi_tenant::delete("heard", "heard").await;

    let failure = first.unwrap_err().to_string();
    assert!(failure.contains("a listener of `TenantDeleted` failed"), "{failure}");
    let left = tenant("heard").await;
    assert_eq!(left.status, TenantStatus::Deleting);
    assert!(left.failure.is_some_and(|why| why.contains("TenantDeleted")));
    assert_eq!((provisioning.databases().await, provisioning.roles().await), (0, 0));
    assert_eq!(dumps_of("heard").len(), 1);

    laravel_rust_multi_tenant::delete("heard", "heard").await.unwrap();

    assert_eq!(Tenant::query().count().await.unwrap(), 0);
    assert!(
        dumps_of("heard").is_empty(),
        "a database that is gone isn't dumped again"
    );
    assert_eq!(
        *HEARD.lock().unwrap(),
        [(heard.id, "heard".to_owned()), (heard.id, "heard".to_owned())]
    );
    provisioning.drop().await;
}

/// What [`delete_in_a_holder`] runs in a program that holds the provisioning connection, as the worker that deletes
/// does: deletes the suspended tenant `leak`, with the `pg_dump` the test put first in the path. Does nothing in a test
/// run.
#[laravel::test(app = common::with_deleting)]
async fn deleted_by_a_holder(app: Application) {
    let Ok(marker) = std::env::var("TENANCY_TEST_DUMP_ENVIRONMENT") else {
        return;
    };
    let provisioning = Provisioning::make(&app).await;
    suspended(&app, "leak").await;
    let deleted = laravel_rust_multi_tenant::delete("leak", "leak").await;
    let left = (provisioning.databases().await, provisioning.roles().await);
    std::fs::write(format!("{marker}.deleted"), format!("{deleted:?} {left:?}")).unwrap();
    provisioning.drop().await;
}

/// Deletes a tenant in [`deleted_by_a_holder`], on a central database of its own that `name` tells apart, whose
/// `pg_dump` runs `script` with the real one's path in `$1`; what the deleting answered and how many databases and
/// roles of tenants were left.
async fn delete_in_a_holder(markers: &Markers, name: &str, script: &str) -> String {
    let marker = markers.file("environment");
    let bin = markers.file("bin");
    std::fs::create_dir(&bin).unwrap();
    let pg_dump = Process::new(["sh", "-c", "command -v pg_dump"]).run().await.unwrap();
    let fake = bin.join("pg_dump");
    std::fs::write(
        &fake,
        format!(
            "#!/bin/sh
set -- '{}' \"$@\"\n{script}",
            pg_dump.output().trim()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let central = format!("tenancy_test_{}_{name}_processes", std::process::id());

    let holder = Process::new([
        std::env::current_exe().unwrap().into_os_string(),
        "--exact".into(),
        "deletion::deleted_by_a_holder".into(),
        "--test-threads=1".into(),
    ])
    .env("TENANCY_TEST_DUMP_ENVIRONMENT", &marker)
    .env("PATH", format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()))
    .env("TENANCY_TEST_CENTRAL", &central)
    // Its dumps go with the markers.
    .env("TMPDIR", &bin)
    .env(
        "TENANCY_PROVISION_DATABASE_URL",
        common::provisioning_url(&common::provisioner(&central), &central),
    )
    .forever()
    .run()
    .await
    .unwrap();

    assert!(holder.successful(), "{}{}", holder.output(), holder.error_output());
    std::fs::read_to_string(format!("{}.deleted", marker.display())).unwrap()
}

#[laravel::test(app = common::create)]
async fn a_dump_never_sees_the_provisioning_connection(_app: Application) {
    let markers = Markers::new();
    let marker = markers.file("environment");

    // Writes down its environment, then runs the real one.
    let deleted = delete_in_a_holder(
        &markers,
        "dump",
        &format!(
            "real=$1; shift\ntr '\\000' '\\n' < /proc/$$/environ > '{}'\nexec \"$real\" \"$@\"\n",
            marker.display()
        ),
    )
    .await;

    assert_eq!(deleted, "Ok(()) (0, 0)");
    let environment = std::fs::read_to_string(&marker).unwrap();
    let names: Vec<&str> = environment
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(name, _)| name)
        .collect();
    assert!(names.contains(&"PGPASSWORD"), "{names:?}");
    assert!(!names.contains(&"TENANCY_PROVISION_DATABASE_URL"), "{names:?}");
    assert!(!names.contains(&"DATABASE_URL"), "{names:?}");
}

#[laravel::test(app = common::create)]
async fn a_database_an_earlier_try_was_still_dropping_is_deleted_without_a_dump(_app: Application) {
    let markers = Markers::new();
    let url = std::env::var("DATABASE_URL").unwrap();
    let server = url.rsplit_once('/').unwrap().0;

    // The database is there when the deleting looks, and gone when `pg_dump` opens it: an earlier try that was stopped
    // while it dropped the database left the server dropping it.
    let deleted = delete_in_a_holder(
        &markers,
        "dropping",
        &format!(
            "for argument; do database=$argument; done\ndatabase=${{database##*/}}; database=${{database%%\\?*}}\n\
             psql -q '{server}/postgres' -c \"DROP DATABASE \\\"$database\\\" WITH (FORCE)\" >&2\n\
             echo \"pg_dump: error: database \\\"$database\\\" does not exist\" >&2\nexit 1\n"
        ),
    )
    .await;

    assert_eq!(deleted, "Ok(()) (0, 0)");
}

/// The `pg_dump` arguments' `--file`, as a script of [`delete_in_a_holder`] reads it.
const DUMP_FILE: &str = "for argument; do [ \"$previous\" = --file ] && file=$argument; previous=$argument; done\n";

#[laravel::test(app = common::create)]
async fn a_dump_that_fails_halfway_never_has_a_dumps_name_and_leaves_nothing(_app: Application) {
    let markers = Markers::new();
    let marker = markers.file("listed");

    // Writes half a dump, lists its folder, and fails.
    let deleted = delete_in_a_holder(
        &markers,
        "halfway",
        &format!(
            "{DUMP_FILE}printf PGDMP > \"$file\"\nfolder=${{file%/*}}\n\
             {{ echo \"$folder\"; ls -A \"$folder\"; }} > '{}'\nexit 1\n",
            marker.display()
        ),
    )
    .await;

    assert!(deleted.contains("couldn't be dumped"), "{deleted}");
    let listed = std::fs::read_to_string(&marker).unwrap();
    let (folder, names) = listed.split_once('\n').unwrap();
    let names: Vec<&str> = names.lines().collect();
    assert_eq!(names.len(), 1, "{names:?}");
    assert!(
        names[0]
            .strip_suffix(".dump.tmp")
            .is_some_and(|stem| stem.starts_with(".leak-")),
        "{names:?}"
    );
    assert_eq!(std::fs::read_dir(folder).unwrap().count(), 0, "the half dump is gone");
}

#[laravel::test(app = common::create)]
async fn a_dump_made_in_the_same_second_keeps_the_one_before(_app: Application) {
    let markers = Markers::new();
    let marker = markers.file("folder");

    // Another dump of the slug got this second's name first; then the real one runs.
    let deleted = delete_in_a_holder(
        &markers,
        "second",
        &format!(
            "{DUMP_FILE}real=$1; shift\nfolder=${{file%/*}}; name=${{file##*/.}}\n\
             printf earlier > \"$folder/${{name%%.*}}.dump\"\necho \"$folder\" > '{}'\nexec \"$real\" \"$@\"\n",
            marker.display()
        ),
    )
    .await;

    assert_eq!(deleted, "Ok(()) (0, 0)");
    let folder = std::fs::read_to_string(&marker).unwrap();
    let mut dumps: Vec<(String, Vec<u8>)> = std::fs::read_dir(folder.trim())
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (
                entry.file_name().into_string().unwrap(),
                std::fs::read(entry.path()).unwrap(),
            )
        })
        .collect();
    dumps.sort_by_key(|(name, _)| name.len());
    let names: Vec<&str> = dumps.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names.len(), 2, "{names:?}");
    let (earlier, later) = (&dumps[0], &dumps[1]);
    let stem = earlier.0.strip_suffix(".dump").unwrap();
    assert!(stem.starts_with("leak-"), "{stem}");
    assert_eq!(earlier.1, b"earlier");
    assert_eq!(later.0, format!("{stem}-2.dump"));
    assert!(later.1.starts_with(b"PGDMP"), "pg_dump's custom format");
}

/// What [`a_process_that_holds_the_provisioning_connection_keeps_it_from_its_children`] runs in a program of its own:
/// a child it starts, as the same user, tries to read its environment. Does nothing in a test run.
#[laravel::test(app = common::create)]
async fn read_by_a_child(_app: Application) {
    let Ok(marker) = std::env::var("TENANCY_TEST_READ_BY_A_CHILD") else {
        return;
    };
    let read = Process::new([
        "sh",
        "-c",
        r#"cat "/proc/$PPID/environ" >/dev/null 2>&1 && echo read || echo refused"#,
    ])
    .run()
    .await
    .unwrap();
    std::fs::write(marker, read.output().trim()).unwrap();
}

/// What a child of a program of these tests could read, with the provisioning connection or without.
async fn read_by_a_child_of(provisioning: Option<&str>) -> String {
    let markers = Markers::new();
    let marker = markers.file("read");
    let mut program = Process::new([
        std::env::current_exe().unwrap().into_os_string(),
        "--exact".into(),
        "deletion::read_by_a_child".into(),
        "--test-threads=1".into(),
    ])
    .env("TENANCY_TEST_READ_BY_A_CHILD", &marker)
    .forever();
    if let Some(url) = provisioning {
        program = program.env("TENANCY_PROVISION_DATABASE_URL", url);
    }
    let result = program.run().await.unwrap();
    assert!(result.successful(), "{}{}", result.output(), result.error_output());
    std::fs::read_to_string(&marker).unwrap()
}

#[laravel::test(app = common::create)]
async fn a_process_that_holds_the_provisioning_connection_keeps_it_from_its_children(_app: Application) {
    let holding = read_by_a_child_of(Some("postgres://provisioner:secret@localhost/postgres")).await;
    let without = read_by_a_child_of(None).await;

    assert_eq!(
        holding, "refused",
        "a child as the same user reads the holder's environment"
    );
    assert_eq!(
        without, "read",
        "the counter-check: without the connection a child reads it"
    );
}
