//! A tenant's own domains: claimed quietly, answering for the first tenant whose DNS shows its token, leading to the
//! primary host, and no longer answering once the token is gone for a week.

use laravel::db;
use laravel::event;
use laravel::testing::prelude::*;

use laravel_rust_multi_tenant::{DomainKind, DomainLapsed, TenantDomain, TenantStatus, Verification};

use crate::common::{self, tenant_row};
use crate::dns::dns;

/// Every tenant's row for this host, as the database has it now.
async fn rows(host: &str) -> Vec<TenantDomain> {
    TenantDomain::query()
        .filter(TenantDomain::host.eq(host))
        .order_by(TenantDomain::id.asc())
        .get()
        .await
        .unwrap()
}

/// The one row for this host, as the database has it now.
async fn domain(host: &str) -> TenantDomain {
    let mut rows = rows(host).await;
    assert_eq!(rows.len(), 1, "one row for `{host}`");
    rows.pop().unwrap()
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
        "lapsed_at" => db::query!(
            "UPDATE tenant_domains SET lapsed_at = now() - make_interval(hours => {hours}) WHERE host = {host}"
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
    let books = acme.add_domain("bücher.example").await.unwrap();
    dns().show(&books.proof_name(), books.verification_token.as_deref().unwrap());
    books.verify().await.unwrap();

    for name in [
        "central.test",
        "shop.central.test",
        "192.0.2.1",
        "localhost",
        "a_b.example",
        "shop.example:443",
        "shop.example..",
    ] {
        let refused = acme.add_domain(name).await.unwrap_err();
        assert_eq!(refused.status().as_u16(), 422, "{name}");
    }
    let taken = globex.add_domain("XN--BCHER-KVA.example").await.unwrap_err();
    globex.add_domain("claimed.example").await.unwrap();
    let twice = globex.add_domain("Claimed.example").await.unwrap_err();
    let still_made = making.add_domain("making.example").await.unwrap_err();
    app.command("tenants:domains:add nobody nobody.example")
        .await
        .assert_failed()
        .assert_error_output_contains("No tenant has the slug `nobody`.");

    assert_eq!(domain("xn--bcher-kva.example").await.tenant_id, acme.id);
    assert_eq!(taken.status().as_u16(), 422);
    assert!(taken.to_string().contains("belongs to a tenant already"), "{taken}");
    assert_eq!(twice.status().as_u16(), 422);
    assert!(
        twice.to_string().contains("claims `claimed.example` already"),
        "{twice}"
    );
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
    tenant_row("globex", TenantStatus::Active).await;
    tenant.add_domain("old.entfernen.example").await.unwrap();
    let main = tenant.add_domain("main.entfernen.example").await.unwrap();
    dns().show(&main.proof_name(), main.verification_token.as_deref().unwrap());
    main.verify().await.unwrap();
    main.make_primary().await.unwrap();

    app.command("tenants:domains:remove acme.central.test")
        .await
        .assert_failed()
        .assert_error_output_contains("make another primary first");
    app.command("tenants:domains:remove main.entfernen.example")
        .await
        .assert_failed()
        .assert_error_output_contains("make another primary first");
    app.command("tenants:domains:add globex old.entfernen.example")
        .await
        .assert_successful();
    app.command("tenants:domains:remove old.entfernen.example")
        .await
        .assert_failed()
        .assert_error_output_contains("Several tenants claim `old.entfernen.example`");
    app.command("tenants:domains:remove old.entfernen.example --tenant acme")
        .await
        .assert_successful();
    app.command("tenants:domains:remove old.entfernen.example --tenant acme")
        .await
        .assert_failed()
        .assert_error_output_contains("is no tenant's domain");

    let left = domain("old.entfernen.example").await;
    assert_ne!(left.tenant_id, tenant.id);
    assert!(domain("main.entfernen.example").await.is_primary);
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
    app.command("tenants:domains:check").await.assert_successful();
    let not_yet = domain("shop.verfall.example").await;
    hours_ago("shop.verfall.example", "last_checked_at", 25).await;
    app.command("tenants:domains:check").await.assert_successful();

    assert_eq!(first_miss, Verification::Missing);
    assert!(after_a_miss.verified_at.is_some() && after_a_miss.missing_since.is_some());
    assert_eq!(before_the_week, Verification::Missing);
    assert_eq!(lapsed.verified_at, None);
    assert!(lapsed.missing_since.is_some());
    assert!(lapsed.lapsed_at.is_some());
    assert!(!lapsed.is_primary);
    assert_eq!(
        not_yet.verified_at, None,
        "a lapsed domain is checked as often as a proven one"
    );
    assert!(domain("acme.central.test").await.is_primary);
    events.assert_dispatched_where::<DomainLapsed>(|lapsed| {
        lapsed.tenant_id == tenant.id && lapsed.host == "shop.verfall.example" && lapsed.was_primary
    });
    assert_eq!(common::reported("the domain `shop.verfall.example`"), 1);
    let back = domain("shop.verfall.example").await;
    assert_eq!(back.lapsed_at, None);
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
    let making = tenant_row("neu", TenantStatus::Provisioning).await;
    let fresh = tenant.add_domain("fresh.faellig.example").await.unwrap();
    let checked = tenant.add_domain("checked.faellig.example").await.unwrap();
    let id = making.id;
    db::query!(
        "INSERT INTO tenant_domains (tenant_id, host, kind, is_primary, verification_token, created_at) \
         VALUES ({id}, 'neu.faellig.example', 'custom', false, 'neu-token', now())"
    )
    .insert()
    .await
    .unwrap();
    for added in [&fresh, &checked] {
        dns().show(&added.proof_name(), added.verification_token.as_deref().unwrap());
    }
    dns().show("_tenancy.neu.faellig.example", "neu-token");
    checked.verify().await.unwrap();
    dns().hide(&checked.proof_name());

    app.command("tenants:domains:check").await.assert_successful();

    assert!(domain("fresh.faellig.example").await.verified_at.is_some());
    assert_eq!(domain("checked.faellig.example").await.missing_since, None);
    assert_eq!(
        domain("neu.faellig.example").await.verified_at,
        None,
        "a tenant still being made is left out"
    );
}

#[laravel::test(app = common::with_dns)]
async fn claims_whose_time_ran_out_are_dropped(app: Application) {
    let tenant = tenant_row("acme", TenantStatus::Active).await;
    let late = tenant.add_domain("late.verfallen.example").await.unwrap();
    tenant.add_domain("young.verfallen.example").await.unwrap();
    let gone = tenant.add_domain("gone.verfallen.example").await.unwrap();
    let back = tenant.add_domain("back.verfallen.example").await.unwrap();
    let kept = tenant.add_domain("kept.verfallen.example").await.unwrap();
    dns().show(&kept.proof_name(), kept.verification_token.as_deref().unwrap());
    kept.verify().await.unwrap();
    hours_ago("kept.verfallen.example", "created_at", 73).await;
    for proven in [&gone, &back] {
        dns().show(&proven.proof_name(), proven.verification_token.as_deref().unwrap());
        proven.verify().await.unwrap();
        dns().hide(&proven.proof_name());
    }
    dns().show(&late.proof_name(), late.verification_token.as_deref().unwrap());
    hours_ago("late.verfallen.example", "created_at", 73).await;
    hours_ago("young.verfallen.example", "created_at", 71).await;
    for host in ["gone.verfallen.example", "back.verfallen.example"] {
        db::query!("UPDATE tenant_domains SET verified_at = NULL WHERE host = {host}")
            .update()
            .await
            .unwrap();
        hours_ago(host, "missing_since", 30 * 24).await;
    }
    // The week to come back counts from the lapse, however long the record was gone before it.
    hours_ago("gone.verfallen.example", "lapsed_at", 7 * 24 + 1).await;
    hours_ago("back.verfallen.example", "lapsed_at", 7 * 24 - 1).await;

    app.command("tenants:domains:check")
        .await
        .assert_successful()
        .assert_error_output_contains("2 claims whose time ran out were dropped.");

    assert!(
        rows("late.verfallen.example").await.is_empty(),
        "never proven within 72 hours"
    );
    assert!(
        rows("gone.verfallen.example").await.is_empty(),
        "lapsed and not back within 7 days"
    );
    assert_eq!(rows("young.verfallen.example").await.len(), 1);
    assert_eq!(rows("back.verfallen.example").await.len(), 1);
    assert!(
        domain("kept.verfallen.example").await.verified_at.is_some(),
        "a proven domain stays, however old"
    );
}

#[laravel::test(app = common::with_dns)]
async fn a_claim_without_proof_keeps_no_one_from_proving_the_domain(app: Application) {
    let squatter = tenant_row("squat", TenantStatus::Active).await;
    let owner = tenant_row("owner", TenantStatus::Active).await;
    squatter.add_domain("shop.besitzer.example").await.unwrap();
    hours_ago("shop.besitzer.example", "created_at", 24).await;

    let claim = owner.add_domain("shop.besitzer.example").await.unwrap();
    dns().show(&claim.proof_name(), claim.verification_token.as_deref().unwrap());
    app.command("tenants:domains:check --host shop.besitzer.example")
        .await
        .assert_successful()
        .assert_error_output_contains("`shop.besitzer.example` shows its record.");
    let late = squatter.add_domain("shop.besitzer.example").await.unwrap_err();

    let proven = domain("shop.besitzer.example").await;
    assert_eq!(proven.tenant_id, owner.id);
    assert!(proven.verified_at.is_some());
    assert_eq!(late.status().as_u16(), 422);
    assert!(late.to_string().contains("belongs to a tenant already"), "{late}");
}

#[laravel::test(app = common::with_dns)]
async fn of_two_tenants_proving_a_domain_the_first_keeps_it(_app: Application) {
    let first = tenant_row("first", TenantStatus::Active).await;
    let second = tenant_row("second", TenantStatus::Active).await;
    let third = tenant_row("third", TenantStatus::Active).await;
    let won = first.add_domain("shop.wettlauf.example").await.unwrap();
    let lost = second.add_domain("shop.wettlauf.example").await.unwrap();
    let raced = third.add_domain("shop.wettlauf.example").await.unwrap();
    let tokens = [&won, &lost, &raced].map(|claim| claim.verification_token.clone().unwrap());
    dns().show_pieces(
        "_tenancy.shop.wettlauf.example",
        &[&[&tokens[0]], &[&tokens[1]], &[&tokens[2]]],
    );
    // The third proves at the same moment as the first: its row is still there when the first one's proof lands.
    let (raced_id, third_id, raced_token) = (raced.id, third.id, tokens[2].clone());
    let first_proof = won.verify().await.unwrap();
    db::query!(
        "INSERT INTO tenant_domains (id, tenant_id, host, kind, is_primary, verification_token, created_at) \
         VALUES ({raced_id}, {third_id}, 'shop.wettlauf.example', 'custom', false, {raced_token}, now())"
    )
    .insert()
    .await
    .unwrap();
    let against_the_table = raced.verify().await.unwrap();
    let after = lost.verify().await.unwrap();

    assert_eq!(first_proof, Verification::Verified);
    assert_eq!(against_the_table, Verification::Taken);
    assert_eq!(after, Verification::Taken);
    let left = domain("shop.wettlauf.example").await;
    assert_eq!(left.tenant_id, first.id);
}

#[laravel::test(app = common::with_dns)]
async fn only_records_of_the_name_asked_or_its_alias_count(_app: Application) {
    let tenant = tenant_row("acme", TenantStatus::Active).await;
    let beside = tenant.add_domain("beside.antwort.example").await.unwrap();
    let aliased = tenant.add_domain("aliased.antwort.example").await.unwrap();
    dns().show_under(
        "_tenancy.beside.antwort.example",
        "other.antwort.example",
        beside.verification_token.as_deref().unwrap(),
    );
    dns().show_through(
        "_tenancy.aliased.antwort.example",
        "proofs.dns-anbieter.example",
        aliased.verification_token.as_deref().unwrap(),
    );

    assert_eq!(beside.verify().await.unwrap(), Verification::Missing);
    assert_eq!(aliased.verify().await.unwrap(), Verification::Verified);
}

#[laravel::test(app = common::with_dns)]
async fn a_primary_host_changed_at_the_same_moment_asks_to_try_again(_app: Application) {
    let tenant = tenant_row("acme", TenantStatus::Active).await;
    let shop = tenant.add_domain("shop.zugleich.example").await.unwrap();
    dns().show(&shop.proof_name(), shop.verification_token.as_deref().unwrap());
    shop.verify().await.unwrap();
    // As if a lapse made the subdomain primary again right after this change took it away.
    db::query!(
        "CREATE FUNCTION keep_primary() RETURNS trigger AS $$ BEGIN \
         IF OLD.is_primary AND NOT NEW.is_primary THEN NEW.is_primary := true; END IF; RETURN NEW; \
         END $$ LANGUAGE plpgsql"
    )
    .statement()
    .await
    .unwrap();
    db::query!(
        "CREATE TRIGGER keep_primary BEFORE UPDATE ON tenant_domains FOR EACH ROW EXECUTE FUNCTION keep_primary()"
    )
    .statement()
    .await
    .unwrap();

    let refused = shop.make_primary().await.unwrap_err();

    assert_eq!(refused.status().as_u16(), 409);
    assert!(refused.to_string().contains("try again"), "{refused}");
    assert!(!domain("shop.zugleich.example").await.is_primary);
}

#[laravel::test(app = common::with_dns)]
async fn the_central_scheduler_checks_the_domains(app: Application) {
    app.command("schedule:list")
        .await
        .assert_successful()
        .assert_output_contains("tenants:domains:check");
}

// The scheduler runs a task deep in its own frames, which in a debug build take most of a test thread's 2 MiB: the
// check has to run in a task of its own to prove the domain.
#[laravel::test(app = common::with_dns)]
async fn the_scheduler_proves_a_domain_that_is_due(app: Application) {
    tenant_row("acme", TenantStatus::Active).await;
    app.command("tenants:domains:add acme shop.planmaessig.example")
        .await
        .assert_successful();
    let token = domain("shop.planmaessig.example").await.verification_token.unwrap();
    dns().show("_tenancy.shop.planmaessig.example", &token);

    app.command("schedule:run").await.assert_successful();

    assert!(domain("shop.planmaessig.example").await.verified_at.is_some());
}

#[laravel::test(app = common::tenant_seven)]
async fn a_tenants_scheduler_leaves_the_domains_alone(app: Application) {
    app.command("schedule:list")
        .await
        .assert_successful()
        .assert_output_missing("tenants:domains:check");
}
