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
    let later = db::using_connection(connection_name(acme.tenant.id), async { current() }).await;
    assert_eq!(later, None, "the tenant's mark goes with its work");
    assert_eq!(laravel::context::get::<String>("tenant"), None);
    acme.drop().await;
}

#[laravel::test(app = common::create)]
async fn a_tenants_connection_signs_in_as_its_role_to_its_database(_app: Application) {
    let acme = TestTenant::at("acme", "acme.example.test", true).await;

    let who = run(&acme.tenant, async {
        db::query!("SELECT current_user || '@' || current_database()")
            .scalar::<String>()
            .await
    })
    .await
    .unwrap()
    .unwrap();

    assert_eq!(who.as_deref(), Some(format!("{0}@{0}", acme.database).as_str()));
    acme.drop().await;
}

#[laravel::test(app = common::create)]
async fn work_run_as_another_tenant_inside_returns_to_the_first(_app: Application) {
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    let globex = TestTenant::at("globex", "shop.globex.test", true).await;

    let (inner, after) = run(&acme.tenant, async {
        let inner = run(&globex.tenant, async { current().map(|tenant| tenant.slug) })
            .await
            .unwrap();
        let after = current().map(|tenant| tenant.slug);
        let logged = laravel::context::get::<String>("tenant");
        (inner, (after, logged))
    })
    .await
    .unwrap();

    assert_eq!(inner.as_deref(), Some("globex"));
    assert_eq!(after, (Some("acme".to_owned()), Some("acme".to_owned())));
    acme.drop().await;
    globex.drop().await;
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

#[laravel::test(app = common::create)]
async fn cancelled_work_of_another_tenant_inside_returns_to_the_first(_app: Application) {
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    let globex = TestTenant::at("globex", "shop.globex.test", true).await;

    let after = run(&acme.tenant, async {
        let mut inner = Box::pin(run(&globex.tenant, std::future::pending::<()>()));
        // Polled once, so globex is marked current, then dropped, as a timeout drops it.
        std::future::poll_fn(|context| {
            let _ = inner.as_mut().poll(context);
            std::task::Poll::Ready(())
        })
        .await;
        drop(inner);
        (
            current().map(|tenant| tenant.slug),
            laravel::context::get::<String>("tenant"),
        )
    })
    .await
    .unwrap();

    assert_eq!(after, (Some("acme".to_owned()), Some("acme".to_owned())));
    acme.drop().await;
    globex.drop().await;
}
