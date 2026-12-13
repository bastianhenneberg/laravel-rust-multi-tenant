//! A request runs as the tenant whose verified host it is made to; the application's own host runs as nobody; every
//! other host answers `404`.

use laravel::testing::prelude::*;
use serde_json::json;

use laravel::model::update;
use laravel_rust_tenancy::{Tenant, TenantStatus};

use crate::common::{self, CENTRAL, TestTenant};

#[laravel::test(app = common::create)]
async fn a_request_runs_as_the_tenant_at_its_host(app: Application) {
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    let globex = TestTenant::at("globex", "shop.globex.test", true).await;

    let at_acme = app.get("/api/whoami").header("host", "acme.example.test").await;
    let at_globex = app.get("/api/whoami").header("host", "SHOP.Globex.test:8443").await;

    at_acme
        .assert_ok()
        .assert_json(json!({ "tenant": "acme", "note": "note of acme" }));
    at_globex
        .assert_ok()
        .assert_json(json!({ "tenant": "globex", "note": "note of globex" }));
    acme.drop().await;
    globex.drop().await;
}

#[laravel::test(app = common::create)]
async fn the_applications_own_host_runs_as_nobody(app: Application) {
    let acme = TestTenant::at("acme", "acme.example.test", true).await;

    app.get("/api/whoami")
        .header("host", CENTRAL)
        .await
        .assert_ok()
        .assert_json(json!({ "tenant": null }));
    acme.drop().await;
}

#[laravel::test(app = common::create)]
async fn an_unknown_or_unverified_host_answers_not_found(app: Application) {
    let pending = TestTenant::at("pending", "pending.example.test", false).await;

    for host in ["evil.test", "pending.example.test", "acme.example.test.evil.test"] {
        app.get("/api/whoami").header("host", host).await.assert_status(404);
    }
    pending.drop().await;
}

#[laravel::test(app = common::create)]
async fn an_unknown_host_is_turned_away_before_cors_answers(app: Application) {
    let preflight = app
        .request(laravel::http::Method::OPTIONS, "/api/whoami")
        .header("host", "evil.test")
        .header("origin", "https://evil.test")
        .header("access-control-request-method", "POST")
        .await;

    preflight.assert_status(404);
    assert_eq!(preflight.header("access-control-allow-origin"), None);
}

#[laravel::test(app = common::create)]
async fn a_suspended_tenant_answers_unavailable(app: Application) {
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    let mut tenant: Tenant = acme.tenant.clone();
    update!(tenant {
        status: TenantStatus::Suspended
    })
    .await
    .unwrap();

    app.get("/api/whoami")
        .header("host", "acme.example.test")
        .await
        .assert_status(503);
    acme.drop().await;
}

#[laravel::test(app = common::create)]
async fn a_tenant_still_being_made_answers_not_found(app: Application) {
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    let mut tenant: Tenant = acme.tenant.clone();
    update!(tenant {
        status: TenantStatus::Provisioning
    })
    .await
    .unwrap();

    app.get("/api/whoami")
        .header("host", "acme.example.test")
        .await
        .assert_status(404);
    acme.drop().await;
}

#[laravel::test(app = common::in_production)]
async fn a_customers_own_domain_gets_past_the_frameworks_host_check(app: Application) {
    let admin = common::server("postgres");
    let central = common::production_database();
    common::sql(&admin, format!("CREATE DATABASE {central}")).await;
    app.command("migrate --force").await.assert_successful();
    let globex = TestTenant::at("globex", "shop.globex.test", true).await;

    let own_domain = app.get("/api/whoami").header("host", "shop.globex.test").await;
    let elsewhere = app.get("/api/whoami").header("host", "evil.test").await;

    own_domain
        .assert_ok()
        .assert_json(json!({ "tenant": "globex", "note": "note of globex" }));
    elsewhere.assert_status(404);
    globex.drop().await;
    laravel::db::manager().disconnect("postgres");
    common::sql(&admin, format!("DROP DATABASE {central} WITH (FORCE)")).await;
}
