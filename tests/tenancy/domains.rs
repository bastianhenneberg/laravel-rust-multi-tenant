//! A tenant's own domains: added quietly, answering once their DNS shows the token, leading to the primary host, and
//! no longer answering once the token is gone for a week.

use laravel::db;
use laravel::event;
use laravel::testing::prelude::*;

use laravel_rust_tenants::{DomainKind, DomainLapsed, TenantDomain, TenantStatus, Verification};

use crate::common::{self, tenant_row};
use crate::dns::dns;

/// The domain with this host, as the database has it now.
async fn domain(host: &str) -> TenantDomain {
    TenantDomain::find_by_host(host).await.unwrap().unwrap()
}

/// Moves a time of the domain `hours` into the past.
async fn hours_ago(host: &str, column: &str, hours: i32) {
    let moved = match column {
        "created_at" => db::query!(
            "UPDATE tenant_domains SET created_at = now() - make_interval(hours => {hours}) WHERE host = {host}"
        ),
        "last_checked_at" => db::query!(
            "UPDATE tenant_domains SET last_checked_at = now() - make_interval(hours => {hours}) WHERE host = {host}"
        ),
        "missing_since" => db::query!(
            "UPDATE tenant_domains SET missing_since = now() - make_interval(hours => {hours}) WHERE host = {host}"
        ),
        _ => panic!("no time `{column}`"),
    };
    assert_eq!(moved.update().await.unwrap(), 1);
}

#[laravel::test(app = common::with_dns)]
async fn a_customers_domain_answers_once_its_record_shows_the_token(app: Application) {
    let tenant = tenant_row("acme", TenantStatus::Active).await;

    app.command("tenants:domains:add acme Shop.Acme-Kunde.Example.")
        .await
        .assert_successful()
        .assert_output_contains("_tenancy.shop.acme-kunde.example");
    let added = domain("shop.acme-kunde.example").await;
    let token = added.verification_token.clone().unwrap();
    let quiet = app.get("/api/whoami").header("host", "shop.acme-kunde.example").await;
    let no_certificate = common::tls_asked(&app, "shop.acme-kunde.example").await;
    dns().show("_tenancy.shop.acme-kunde.example", &token);
    app.command("tenants:domains:check").await.assert_successful();
    let proven = domain("shop.acme-kunde.example").await;

    assert_eq!(added.tenant_id, tenant.id);
    assert_eq!(added.kind, DomainKind::Custom);
    assert!(!added.is_primary);
    assert_eq!(added.verified_at, None);
    assert_eq!(token.len(), 32);
    quiet.assert_status(404);
    assert_eq!(no_certificate, 404);
    assert!(proven.verified_at.is_some());
    assert!(proven.last_checked_at.is_some());
    assert_eq!(common::tls_asked(&app, "shop.acme-kunde.example").await, 200);
    app.get("/api/whoami?page=2&q=a%20b")
        .header("host", "shop.acme-kunde.example")
        .await
        .assert_status(308)
        .assert_header("location", "http://acme.central.test/api/whoami?page=2&q=a%20b");
}

#[laravel::test(app = common::with_dns)]
async fn a_record_counts_only_when_it_shows_exactly_the_token(_app: Application) {
    let tenant = tenant_row("acme", TenantStatus::Active).await;
    let near = tenant.add_domain("near.exact-token.example").await.unwrap();
    let split = tenant.add_domain("split.exact-token.example").await.unwrap();
    let near_token = near.verification_token.clone().unwrap();
    let split_token = split.verification_token.clone().unwrap();
    dns().show_pieces(
        "_tenancy.near.exact-token.example",
        &[&[&format!("{near_token}x")], &[&near_token[1..]], &[&split_token]],
    );
    dns().show_pieces(
        "_tenancy.split.exact-token.example",
        &[&["other"], &[&split_token[..10], &split_token[10..]]],
    );

    assert_eq!(near.verify().await.unwrap(), Verification::Missing);
    assert_eq!(split.verify().await.unwrap(), Verification::Verified);
    assert_eq!(domain("near.exact-token.example").await.verified_at, None);
}

#[laravel::test(app = common::with_dns)]
async fn what_no_customers_domain_can_be_is_refused(app: Application) {
    let acme = tenant_row("acme", TenantStatus::Active).await;
    let globex = tenant_row("globex", TenantStatus::Active).await;
    let making = tenant_row("making", TenantStatus::Provisioning).await;
    acme.add_domain("bücher.example").await.unwrap();

    for name in [
        "central.test",
        "shop.central.test",
        "192.0.2.1",
        "localhost",
        "a_b.example",
        "shop.example:443",
    ] {
        let refused = acme.add_domain(name).await.unwrap_err();
        assert_eq!(refused.status().as_u16(), 422, "{name}");
    }
    let taken = globex.add_domain("XN--BCHER-KVA.example").await.unwrap_err();
    let still_made = making.add_domain("making.example").await.unwrap_err();
    app.command("tenants:domains:add nobody nobody.example")
        .await
        .assert_failed()
        .assert_error_output_contains("No tenant has the slug `nobody`.");

    assert_eq!(domain("bücher.example").await.host, "xn--bcher-kva.example");
    assert_eq!(taken.status().as_u16(), 422);
    assert_eq!(still_made.status().as_u16(), 422);
}

#[laravel::test(app = common::with_dns)]
async fn a_proven_domain_becomes_primary_and_the_subdomain_leads_there(app: Application) {
    let tenant = tenant_row("acme", TenantStatus::Active).await;
    let shop = tenant.add_domain("shop.primary-wechsel.example").await.unwrap();
    let pending = tenant.add_domain("pending.primary-wechsel.example").await.unwrap();
    dns().show(
        "_tenancy.shop.primary-wechsel.example",
        shop.verification_token.as_deref().unwrap(),
    );
    shop.verify().await.unwrap();

    app.command("tenants:domains:primary pending.primary-wechsel.example")
        .await
        .assert_failed()
        .assert_error_output_contains("isn't proven yet");
    app.command("tenants:domains:primary shop.primary-wechsel.example")
        .await
        .assert_successful();
    let posted = app.post("/api/whoami?x=1").header("host", "acme.central.test").await;
    let second_primary = db::query!("UPDATE tenant_domains SET is_primary = true WHERE host = 'acme.central.test'")
        .update()
        .await;

    posted
        .assert_status(308)
        .assert_header("location", "http://shop.primary-wechsel.example/api/whoami?x=1");
    assert!(domain("shop.primary-wechsel.example").await.is_primary);
    assert!(!domain("acme.central.test").await.is_primary);
    assert!(!domain(&pending.host).await.is_primary);
    assert!(db::is_unique_violation(&second_primary.unwrap_err()));
}

#[laravel::test(app = common::with_dns)]
async fn only_a_customers_domain_that_isnt_primary_can_be_removed(app: Application) {
    let tenant = tenant_row("acme", TenantStatus::Active).await;
    tenant.add_domain("old.entfernen.example").await.unwrap();

    app.command("tenants:domains:remove acme.central.test")
        .await
        .assert_failed()
        .assert_error_output_contains("make another primary first");
    app.command("tenants:domains:remove old.entfernen.example")
        .await
        .assert_successful();
    app.command("tenants:domains:remove old.entfernen.example")
        .await
        .assert_failed()
        .assert_error_output_contains("is no tenant's domain");

    assert!(
        TenantDomain::find_by_host("old.entfernen.example")
            .await
            .unwrap()
            .is_none()
    );
    assert!(domain("acme.central.test").await.is_primary);
}

#[laravel::test(app = common::with_dns)]
async fn a_primary_domain_whose_record_is_gone_for_a_week_stops_answering(app: Application) {
    let events = event::fake();
    let tenant = tenant_row("acme", TenantStatus::Active).await;
    let shop = tenant.add_domain("shop.verfall.example").await.unwrap();
    let token = shop.verification_token.clone().unwrap();
    dns().show("_tenancy.shop.verfall.example", &token);
    shop.verify().await.unwrap();
    shop.make_primary().await.unwrap();
    dns().hide("_tenancy.shop.verfall.example");

    let first_miss = shop.verify().await.unwrap();
    let after_a_miss = domain("shop.verfall.example").await;
    hours_ago("shop.verfall.example", "missing_since", 6 * 24 + 23).await;
    let before_the_week = shop.verify().await.unwrap();
    hours_ago("shop.verfall.example", "missing_since", 7 * 24 + 1).await;
    hours_ago("shop.verfall.example", "last_checked_at", 25).await;
    app.command("tenants:domains:check")
        .await
        .assert_successful()
        .assert_error_output_contains("`shop.verfall.example` no longer answers.");
    let lapsed = domain("shop.verfall.example").await;
    dns().show("_tenancy.shop.verfall.example", &token);
    app.command("tenants:domains:check --host shop.verfall.example")
        .await
        .assert_successful();

    assert_eq!(first_miss, Verification::Missing);
    assert!(after_a_miss.verified_at.is_some() && after_a_miss.missing_since.is_some());
    assert_eq!(before_the_week, Verification::Missing);
    assert_eq!(lapsed.verified_at, None);
    assert!(!lapsed.is_primary);
    assert!(domain("acme.central.test").await.is_primary);
    events.assert_dispatched_where::<DomainLapsed>(|lapsed| {
        lapsed.tenant_id == tenant.id && lapsed.host == "shop.verfall.example" && lapsed.was_primary
    });
    assert_eq!(common::reported("the domain `shop.verfall.example`"), 1);
    let back = domain("shop.verfall.example").await;
    assert!(back.verified_at.is_some());
    assert!(
        !back.is_primary,
        "a domain that comes back doesn't take the primary host back"
    );
}

#[laravel::test(app = common::with_dns)]
async fn a_name_server_that_gives_no_answer_changes_nothing(app: Application) {
    let tenant = tenant_row("acme", TenantStatus::Active).await;
    let shop = tenant.add_domain("shop.ausfall.example").await.unwrap();
    dns().show(
        "_tenancy.shop.ausfall.example",
        shop.verification_token.as_deref().unwrap(),
    );
    shop.verify().await.unwrap();
    dns().fail("_tenancy.shop.ausfall.example");

    let found = shop.verify().await.unwrap();
    hours_ago("shop.ausfall.example", "last_checked_at", 25).await;
    app.command("tenants:domains:check")
        .await
        .assert_successful()
        .assert_error_output_contains("`shop.ausfall.example` unchanged");

    assert!(matches!(found, Verification::Unknown(_)), "{found:?}");
    let still = domain("shop.ausfall.example").await;
    assert!(still.verified_at.is_some());
    assert_eq!(still.missing_since, None);
}

#[laravel::test(app = common::with_dns)]
async fn a_run_checks_only_the_domains_that_are_due(app: Application) {
    let tenant = tenant_row("acme", TenantStatus::Active).await;
    let fresh = tenant.add_domain("fresh.faellig.example").await.unwrap();
    let old = tenant.add_domain("old.faellig.example").await.unwrap();
    let checked = tenant.add_domain("checked.faellig.example").await.unwrap();
    for added in [&fresh, &old, &checked] {
        dns().show(&added.proof_name(), added.verification_token.as_deref().unwrap());
    }
    hours_ago("old.faellig.example", "created_at", 73).await;
    checked.verify().await.unwrap();
    dns().hide(&checked.proof_name());

    app.command("tenants:domains:check").await.assert_successful();
    let listed = app.command("tenants:domains acme").await;
    app.command("tenants:domains:check --host old.faellig.example")
        .await
        .assert_successful();

    assert!(domain("fresh.faellig.example").await.verified_at.is_some());
    assert_eq!(domain("checked.faellig.example").await.missing_since, None);
    listed
        .assert_successful()
        .assert_output_contains("expired: check with --host")
        .assert_output_contains(&format!(
            "_tenancy.old.faellig.example TXT {}",
            old.verification_token.as_deref().unwrap()
        ));
    assert!(domain("old.faellig.example").await.verified_at.is_some());
}
