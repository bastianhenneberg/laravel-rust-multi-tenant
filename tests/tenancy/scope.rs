//! Work run as a tenant reaches its database and no other; outside, no tenant is current.

use laravel::db;
use laravel::testing::prelude::*;

use laravel_rust_tenancy::{connection_name, current, run};

use crate::common::{self, TestTenant};

#[laravel::test(app = common::create)]
async fn work_run_as_a_tenant_reads_its_database(_app: Application) {
    let acme = TestTenant::at("acme", "acme.example.test", true).await;

    let (note, inside, left) = run(&acme.tenant, async {
        let note = db::query!("SELECT body FROM notes").scalar::<String>().await.unwrap();
        let left = db::using_connection("postgres", async { current() }).await;
        (note, current(), left)
    })
    .await
    .unwrap();

    assert_eq!(note.as_deref(), Some("note of acme"));
    let inside = inside.expect("the tenant is current inside");
    assert_eq!((inside.id, inside.slug.as_str()), (acme.tenant.id, "acme"));
    assert_eq!(left, None, "no tenant where its connection isn't the default");
    assert_eq!(current(), None, "no tenant once the work is done");
    assert_ne!(db::manager().default_connection_name(), connection_name(acme.tenant.id));
    acme.drop().await;
}

#[laravel::test(app = common::create)]
async fn a_tenants_role_opens_no_other_database(_app: Application) {
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    let globex = TestTenant::at("globex", "shop.globex.test", true).await;

    let reached = common::as_role(&globex.database, &acme.tenant.db_username, &acme.tenant.db_password)
        .query("SELECT 1")
        .scalar::<i32>()
        .await;

    let error = format!("{:?}", reached.expect_err("acme's role may not open globex's database"));
    assert!(error.contains("permission denied for database"), "{error}");
    acme.drop().await;
    globex.drop().await;
}
