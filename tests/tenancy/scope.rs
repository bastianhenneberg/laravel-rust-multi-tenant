//! Work run as a tenant reaches its database and no other; outside, no tenant is current.

use std::sync::Mutex;

use laravel::db;
use laravel::feature::{self, flag};
use laravel::lang;
use laravel::testing::prelude::*;

use laravel_rust_multi_tenant::{connection_name, current, run};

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
async fn canceled_work_of_another_tenant_inside_returns_to_the_first(_app: Application) {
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

#[laravel::test(app = common::create)]
async fn what_work_registers_for_its_end_runs_as_the_tenant_before_run_returns(_app: Application) {
    static ENDED: Mutex<Vec<(Option<String>, String)>> = Mutex::new(Vec::new());
    let acme = TestTenant::at("acme", "acme.example.test", true).await;

    let answer = run(&acme.tenant, async {
        laravel::context::on_finish(async || Err(laravel::Error::msg("a callback that fails is reported")));
        laravel::context::on_finish(async || {
            let database = first_database_now().await;
            ENDED
                .lock()
                .unwrap()
                .push((current().map(|tenant| tenant.slug), database));
            Ok(())
        });
        assert!(ENDED.lock().unwrap().is_empty(), "not before the work's end");
        7
    })
    .await
    .unwrap();

    assert_eq!(answer, 7);
    assert_eq!(
        *ENDED.lock().unwrap(),
        [(Some("acme".to_owned()), acme.database.clone())]
    );
    acme.drop().await;
}

/// Off unless a tenant, or the application, switches it on.
#[flag(name = "tenancy_test.beta")]
fn beta() -> bool {
    false
}

/// The database this work reads.
async fn first_database_now() -> String {
    db::query!("SELECT current_database()")
        .scalar::<String>()
        .await
        .unwrap()
        .unwrap()
}

/// The database whose work asks first, remembered for the rest of that work.
#[laravel::once]
async fn first_database() -> String {
    db::query!("SELECT current_database()")
        .scalar::<String>()
        .await
        .unwrap()
        .unwrap()
}

/// `tenant`'s `database` feature store, as `laravel::feature::table!` makes it, which the other tests leave to the
/// tenant's migrations.
async fn with_features(tenant: &TestTenant) {
    run(&tenant.tenant, async {
        db::query!(
            "CREATE TABLE features (id bigserial PRIMARY KEY, name varchar(255) NOT NULL, \
             scope varchar(255) NOT NULL, value text NOT NULL, created_at timestamp(0), updated_at timestamp(0), \
             UNIQUE (name, scope))"
        )
        .unprepared()
        .await
        .unwrap();
    })
    .await
    .unwrap();
}

/// `tenant`'s cache table, made as the central one is.
async fn with_cache(tenant: &TestTenant) {
    let columns: Vec<(String, String)> = db::query!(
        "SELECT column_name::text, data_type::text FROM information_schema.columns \
         WHERE table_name = 'cache' AND table_schema = 'public' ORDER BY ordinal_position"
    )
    .select_as()
    .await
    .unwrap();
    let columns: Vec<String> = columns
        .into_iter()
        .map(|(name, kind)| format!("\"{name}\" {kind}"))
        .collect();
    let create = format!("CREATE TABLE cache ({}, PRIMARY KEY (key))", columns.join(", "));
    run(&tenant.tenant, async move {
        let connection = db::manager()
            .connection(&db::manager().default_connection_name())
            .unwrap();
        connection
            .query(laravel::db::AssertSqlSafe(create))
            .unprepared()
            .await
            .unwrap();
    })
    .await
    .unwrap();
}

/// A flag's value and a remembered value, in the work this runs in.
async fn remembered() -> (bool, String) {
    (feature::active(beta).await.unwrap(), first_database().await)
}

#[laravel::test(app = common::create)]
async fn a_tenants_work_neither_sees_nor_leaves_what_the_caller_remembered(_app: Application) {
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    let globex = TestTenant::at("globex", "shop.globex.test", true).await;
    with_features(&acme).await;
    with_features(&globex).await;
    let central = db::query!("SELECT current_database()")
        .scalar::<String>()
        .await
        .unwrap()
        .unwrap();

    // Read by the caller first: the tenant's work reads its own.
    let before = remembered().await;
    let switched = run(&acme.tenant, async {
        feature::activate(beta).await.unwrap();
        remembered().await
    })
    .await
    .unwrap();
    let after = remembered().await;
    // Read by a tenant first, then another tenant and the first again.
    let at_globex = run(&globex.tenant, remembered()).await.unwrap();
    let at_acme_again = run(&acme.tenant, remembered()).await.unwrap();

    assert_eq!(before, (false, central.clone()));
    assert_eq!(switched, (true, acme.database.clone()));
    assert_eq!(after, (false, central), "the caller keeps what it read");
    assert_eq!(at_globex, (false, globex.database.clone()));
    assert_eq!(at_acme_again, (true, acme.database.clone()));
    acme.drop().await;
    globex.drop().await;
}

#[laravel::test(app = common::create)]
async fn what_a_tenants_work_read_first_stays_out_of_the_caller(_app: Application) {
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    with_features(&acme).await;
    let central = db::query!("SELECT current_database()")
        .scalar::<String>()
        .await
        .unwrap()
        .unwrap();

    let inside = run(&acme.tenant, async {
        feature::activate(beta).await.unwrap();
        remembered().await
    })
    .await
    .unwrap();
    let outside = remembered().await;

    assert_eq!(inside, (true, acme.database.clone()));
    assert_eq!(outside, (false, central));
    acme.drop().await;
}

#[laravel::test(app = common::create)]
async fn a_tenants_work_speaks_the_callers_language_and_keeps_its_own_to_itself(_app: Application) {
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    let unchosen = run(&acme.tenant, async { lang::locale() }).await.unwrap();
    lang::set_locale("de");

    let (inside, chosen) = run(&acme.tenant, async {
        let inside = lang::locale();
        lang::set_locale("fr");
        (inside, lang::locale())
    })
    .await
    .unwrap();

    assert_eq!(unchosen, "en", "the application's, when the caller chose none");
    assert_eq!((inside.as_str(), chosen.as_str()), ("de", "fr"));
    assert_eq!(lang::locale(), "de");
    acme.drop().await;
}

#[laravel::test(app = common::create)]
async fn a_tenants_work_reads_its_own_cache_and_its_own_remembered_records(_app: Application) {
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    with_cache(&acme).await;
    laravel::cache::put("shown", "the operator's", 1.hours()).await.unwrap();
    run(&acme.tenant, async {
        laravel::cache::put("shown", "acme's", 1.hours()).await.unwrap();
    })
    .await
    .unwrap();
    // What a route binds is remembered under its parameters, the same in both databases.
    let bound = || laravel::once_for("record 1", |_| async { first_database_now().await });

    let central = (
        laravel::cache::memo().unwrap().get::<String>("shown").await.unwrap(),
        bound().await,
    );
    let at_acme = run(&acme.tenant, async {
        (
            laravel::cache::memo().unwrap().get::<String>("shown").await.unwrap(),
            bound().await,
        )
    })
    .await
    .unwrap();
    let central_again = (
        laravel::cache::memo().unwrap().get::<String>("shown").await.unwrap(),
        bound().await,
    );

    assert_eq!(central.0.as_deref(), Some("the operator's"));
    assert_eq!(at_acme.0.as_deref(), Some("acme's"));
    assert_eq!(at_acme.1, acme.tenant.database);
    assert_eq!(central_again, central);
    assert_ne!(central.1, acme.tenant.database);
    acme.drop().await;
}
