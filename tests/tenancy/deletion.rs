//! Deleting a tenant: only a suspended one, named twice, dumped before its database, role and rows are dropped; and
//! a process that holds the provisioning connection keeps it from the processes it starts.

use laravel::process::Process;
use laravel::testing::prelude::*;

use laravel_rust_tenants::{NewTenant, Tenant, TenantDomain, TenantStatus};

use crate::common::{self, Markers};
use crate::provision::{Provisioning, opens, tenant};

/// Makes an active tenant `slug`, then suspends it.
async fn suspended(app: &Application, slug: &str) {
    laravel_rust_tenants::create(NewTenant::new(slug, slug)).await.unwrap();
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
    let provisioning = Provisioning::make(&app).await;
    suspended(&app, "gone").await;
    let gone = tenant("gone").await;
    laravel_rust_tenants::run(&gone, async {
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
    provisioning.drop().await;
}

#[laravel::test(app = common::with_deleting)]
async fn an_active_tenant_or_a_wrong_confirmation_deletes_nothing(app: Application) {
    let provisioning = Provisioning::make(&app).await;
    laravel_rust_tenants::create(NewTenant::new("kept", "Kept"))
        .await
        .unwrap();

    let active = laravel_rust_tenants::delete("kept", "kept").await;
    app.command("tenants:suspend kept").await.assert_successful();
    let misnamed = laravel_rust_tenants::delete("kept", "Kept").await;
    let console = app
        .command("tenants:delete kept")
        .expects_question("Type `kept` to delete the tenant and its database", "")
        .await;
    let unknown = laravel_rust_tenants::delete("nobody", "nobody").await;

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
    provisioning.drop().await;
}

#[laravel::test(app = common::with_deleting)]
async fn a_tenant_whose_dump_fails_is_suspended_again_with_why_and_nothing_dropped(app: Application) {
    let provisioning = Provisioning::make(&app).await;
    suspended(&app, "undumped").await;
    let undumped = tenant("undumped").await;
    // Its role may no longer open its database, so pg_dump can't.
    common::sql(
        &common::server("postgres"),
        format!("ALTER ROLE {} NOLOGIN", undumped.db_username),
    )
    .await;

    let refused = laravel_rust_tenants::delete("undumped", "undumped").await;

    assert_eq!(refused.unwrap_err().status(), 500);
    let undumped = tenant("undumped").await;
    assert_eq!(undumped.status, TenantStatus::Suspended);
    let failure = undumped.failure.expect("why it failed");
    assert!(failure.contains("couldn't be dumped"), "{failure}");
    assert_eq!((provisioning.databases().await, provisioning.roles().await), (1, 1));
    assert!(dumps_of("undumped").is_empty(), "no half dump is left");
    provisioning.drop().await;
}

#[laravel::test(app = common::with_deleting)]
async fn a_queued_delete_answers_404_at_once_and_is_done_by_the_central_worker(app: Application) {
    let provisioning = Provisioning::make(&app).await;
    suspended(&app, "queued").await;
    let queued = tenant("queued").await;

    laravel_rust_tenants::delete_queued(&queued, "queued").await.unwrap();

    assert_eq!(tenant("queued").await.status, TenantStatus::Deleting);
    app.get("/whoami")
        .header("host", "queued.tenants.test")
        .await
        .assert_not_found();
    app.command("queue:work --queue=tenancy --stop-when-empty")
        .await
        .assert_successful();
    assert_eq!(dumps_of("queued").len(), 1);
    assert_eq!((provisioning.databases().await, provisioning.roles().await), (0, 0));
    assert_eq!(Tenant::query().count().await.unwrap(), 0);
    provisioning.drop().await;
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
