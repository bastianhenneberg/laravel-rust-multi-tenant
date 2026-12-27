//! A request runs as the tenant whose verified host it is made to; the application's own host runs as nobody; every
//! other host answers `404`.

use std::sync::atomic::Ordering;

use laravel::testing::prelude::*;
use serde_json::json;

use laravel::http::{Next, middleware};
use laravel::model::update;
use laravel_rust_multi_tenant::{Tenant, TenantStatus};

use crate::common::{self, CENTRAL, TestTenant, as_role, sql};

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

/// The application whose own hosts are its `APP_URL`'s and `localhost`.
fn with_localhost_as_its_own() -> Application {
    common::configure_with(|| {
        laravel_rust_multi_tenant::TenancyServiceProvider::new().central_hosts([CENTRAL, "localhost"])
    })
    .refresh_database()
    .create()
}

#[laravel::test(app = with_localhost_as_its_own)]
async fn a_request_that_names_no_host_is_for_none_of_the_applications_own_even_when_localhost_is_one(app: Application) {
    for host in [
        "",
        "evil example.test",
        "x:abc",
        "[central.test]",
        "localhost:abc",
        "localhost:",
        "localhost:@evil.test",
    ] {
        app.get("/api/whoami").header("host", host).await.assert_status(404);
    }

    for host in ["localhost", "LOCALHOST:8000", "localhost."] {
        app.get("/api/whoami")
            .header("host", host)
            .await
            .assert_ok()
            .assert_json(json!({ "tenant": null }));
    }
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

#[laravel::test(app = common::create)]
async fn a_tenants_other_hosts_lead_to_its_primary_one(app: Application) {
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    let id = acme.tenant.id;
    laravel::db::query!(
        "INSERT INTO tenant_domains (tenant_id, host, kind, is_primary, verification_token, verified_at) \
         VALUES ({id}, 'www.acme-shop.test', 'custom', false, 'token', now())"
    )
    .insert()
    .await
    .unwrap();

    let at_primary = app.get("/api/whoami").header("host", "acme.example.test").await;
    let posted = app
        .post("/api/whoami?a=1&b=%2F")
        .header("host", "WWW.acme-shop.test:8443")
        .await;
    let central = app.get("/api/whoami").header("host", CENTRAL).await;

    at_primary
        .assert_ok()
        .assert_json(json!({ "tenant": "acme", "note": "note of acme" }));
    posted
        .assert_status(308)
        .assert_header("location", "http://acme.example.test/api/whoami?a=1&b=%2F");
    central.assert_ok().assert_json(json!({ "tenant": null }));
    acme.drop().await;
}

#[laravel::test(app = common::create)]
async fn a_host_with_the_dot_that_ends_a_fully_qualified_name_is_the_host_without_it(app: Application) {
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    let id = acme.tenant.id;
    laravel::db::query!(
        "INSERT INTO tenant_domains (tenant_id, host, kind, is_primary, verification_token, verified_at) \
         VALUES ({id}, 'www.acme-shop.test', 'custom', false, 'token', now())"
    )
    .insert()
    .await
    .unwrap();

    let at_primary = app.get("/api/whoami").header("host", "ACME.example.test.:8443").await;
    let at_other = app.get("/api/whoami").header("host", "www.acme-shop.test.").await;
    let central = app.get("/api/whoami").header("host", format!("{CENTRAL}.")).await;
    let two_dots = app.get("/api/whoami").header("host", "acme.example.test..").await;

    at_primary
        .assert_ok()
        .assert_json(json!({ "tenant": "acme", "note": "note of acme" }));
    at_other
        .assert_status(308)
        .assert_header("location", "http://acme.example.test/api/whoami");
    central.assert_ok().assert_json(json!({ "tenant": null }));
    two_dots.assert_status(404);
    acme.drop().await;
}

#[laravel::test(app = common::create)]
async fn the_web_server_may_get_certificates_only_for_hosts_that_answer(app: Application) {
    let active = common::tenant_row("acme", TenantStatus::Active).await;
    let suspended = common::tenant_row("halt", TenantStatus::Suspended).await;
    let making = common::tenant_row("neu", TenantStatus::Provisioning).await;
    let pending = active.add_domain("pending.zertifikat.test").await.unwrap();
    drop((suspended, making, pending));

    assert_eq!(common::tls_asked(&app, "acme.central.test").await, 200);
    assert_eq!(common::tls_asked(&app, "ACME.central.test.").await, 200);
    assert_eq!(common::tls_asked(&app, CENTRAL).await, 200);
    assert_eq!(common::tls_asked(&app, "pending.zertifikat.test").await, 404);
    assert_eq!(common::tls_asked(&app, "halt.central.test").await, 404);
    assert_eq!(common::tls_asked(&app, "neu.central.test").await, 404);
    assert_eq!(common::tls_asked(&app, "evil.test").await, 404);
    assert_eq!(common::tls_asked(&app, "127.0.0.1").await, 404);
    assert_eq!(common::tls_asked(&app, "").await, 404);
}

#[laravel::test(app = common::create)]
async fn the_web_server_gets_no_certificate_for_a_host_with_two_dots_at_the_end_which_no_one_answers(app: Application) {
    common::tenant_row("acme", TenantStatus::Active).await;

    let answered = app.get("/api/whoami").header("host", "acme.central.test..").await;

    answered.assert_status(404);
    assert_eq!(common::tls_asked(&app, "acme.central.test..").await, 404);
    assert_eq!(common::tls_asked(&app, &format!("{CENTRAL}..")).await, 404);
    assert_eq!(common::tls_asked(&app, "acme.central.test.").await, 200);
}

#[laravel::test(app = common::behind_web_server)]
async fn only_the_web_server_itself_may_ask(app: Application) {
    common::tenant_row("acme", TenantStatus::Active).await;
    let ask = "/tenancy/tls-ask?domain=acme.central.test";

    let ipv6 = app.get(ask).header("host", "[::1]:8000").await;
    let from_outside = app
        .get(ask)
        .header("host", "127.0.0.1:8000")
        .with_ip([203, 0, 113, 5])
        .await;
    let central_host = app.get(ask).header("host", CENTRAL).await;
    let tenant_host = app.get(ask).header("host", "acme.central.test").await;
    let forwarded = app
        .get(ask)
        .header("host", "127.0.0.1:8000")
        .header("forwarded", "for=203.0.113.5")
        .await;
    let forwarded_for = app
        .get(ask)
        .header("host", "127.0.0.1:8000")
        .header("x-forwarded-for", "203.0.113.5")
        .await;
    let posted = app.post(ask).header("host", "127.0.0.1:8000").await;

    ipv6.assert_ok();
    from_outside.assert_status(404);
    central_host.assert_status(404);
    tenant_host.assert_status(404);
    forwarded.assert_status(404);
    forwarded_for.assert_status(404);
    posted.assert_status(404);
}

/// Gives a refusal nothing has rendered yet a page of its own, as one in the visitor's language would be.
#[middleware]
async fn renders_a_refusal(request: Request, next: Next) -> Response {
    let response = next.run(request).await;
    if response.headers().contains_key("content-type") {
        return response;
    }
    (
        response.status(),
        format!("refused with {}", response.status().as_u16()),
    )
        .into_response()
}

fn with_a_middleware_placed_first() -> Application {
    common::configure_with(laravel_rust_multi_tenant::TenancyServiceProvider::new)
        .with_middleware(|middleware, _| {
            middleware.prepend(renders_a_refusal);
        })
        .refresh_database()
        .create()
}

#[laravel::test(app = with_a_middleware_placed_first)]
async fn a_middleware_the_application_places_first_renders_the_refusal_of_a_host(app: Application) {
    common::tenant_row("halt", TenantStatus::Suspended).await;

    let unknown = app.get("/api/whoami").header("host", "evil.test").await;
    let suspended = app.get("/api/whoami").header("host", "halt.central.test").await;

    unknown.assert_status(404).assert_see("refused with 404");
    suspended.assert_status(503).assert_see("refused with 503");
}

#[laravel::test(app = common::with_few_tls_asks)]
async fn the_web_servers_questions_are_limited(app: Application) {
    // One ask a second: with the clock held still, the second comes in the same second however busy the machine.
    app.freeze_second();
    let answers = [
        common::tls_asked(&app, "evil-1.test").await,
        common::tls_asked(&app, "evil-2.test").await,
    ];

    assert_eq!(answers, [404, 429]);
}

#[laravel::test(app = common::with_few_tls_asks)]
async fn a_flood_of_made_up_names_holds_up_no_certificate_of_a_tenant(app: Application) {
    common::tenant_row("acme", TenantStatus::Active).await;
    app.freeze_second();
    let mut flood = Vec::new();
    for name in 1..=5 {
        flood.push(common::tls_asked(&app, &format!("evil-{name}.test")).await);
    }

    assert_eq!(flood, [404, 429, 429, 429, 429]);
    assert_eq!(common::tls_asked(&app, "acme.central.test").await, 200);
    assert_eq!(common::tls_asked(&app, CENTRAL).await, 200);
    assert_eq!(common::tls_asked(&app, "evil-6.test").await, 429);
}

#[laravel::test(app = common::with_few_tls_asks)]
async fn past_the_limit_no_made_up_name_costs_a_query_of_its_own(app: Application) {
    common::tenant_row("acme", TenantStatus::Active).await;
    app.freeze_second();
    let queries = common::count_queries();
    let mut flood = Vec::new();
    for name in 1..=20 {
        flood.push(common::tls_asked(&app, &format!("evil-{name}.test")).await);
    }
    let after_the_flood = queries.load(Ordering::SeqCst);
    let acme = common::tls_asked(&app, "acme.central.test").await;

    assert_eq!(flood[0], 404);
    assert!(flood[1..].iter().all(|&status| status == 429));
    // The first name's lookup, then the hosts that answer, read once for the second.
    assert_eq!(after_the_flood, 2);
    assert_eq!(acme, 200);
    assert_eq!(queries.load(Ordering::SeqCst), 2);
}

#[laravel::test(app = common::with_few_tls_asks)]
async fn in_a_flood_only_a_host_that_answers_gets_a_certificate_and_a_new_one_counts_the_next_second(app: Application) {
    let acme = common::tenant_row("acme", TenantStatus::Active).await;
    common::tenant_row("halt", TenantStatus::Suspended).await;
    common::tenant_row("neu", TenantStatus::Provisioning).await;
    acme.add_domain("pending.zertifikat.test").await.unwrap();
    app.freeze_second();
    assert_eq!(common::tls_asked(&app, "evil.test").await, 404);

    let in_the_flood = [
        common::tls_asked(&app, "acme.central.test").await,
        common::tls_asked(&app, "ACME.central.test.").await,
        common::tls_asked(&app, "halt.central.test").await,
        common::tls_asked(&app, "neu.central.test").await,
        common::tls_asked(&app, "pending.zertifikat.test").await,
        common::tls_asked(&app, "").await,
    ];
    common::tenant_row("later", TenantStatus::Active).await;
    let later_this_second = common::tls_asked(&app, "later.central.test").await;
    app.travel(1.second());
    let next_second = common::tls_asked(&app, "later.central.test").await;

    assert_eq!(in_the_flood, [200, 200, 429, 429, 429, 429]);
    assert_eq!(later_this_second, 429);
    assert_eq!(next_second, 200);
}

#[laravel::test(app = common::with_few_tls_asks)]
async fn names_asked_at_the_same_time_in_a_flood_wait_for_one_reading_of_the_hosts(app: Application) {
    common::tenant_row("acme", TenantStatus::Active).await;
    app.freeze_second();
    assert_eq!(common::tls_asked(&app, "evil-0.test").await, 404);
    let queries = common::count_queries();

    let mut names: Vec<String> = (1..=50).map(|n| format!("evil-{n}.test")).collect();
    names.push("acme.central.test".to_owned());
    let answers = common::all_at_once(names.iter().map(|name| common::tls_asked(&app, name)).collect()).await;

    assert_eq!(answers.iter().filter(|&&status| status == 429).count(), 50);
    assert_eq!(answers.last(), Some(&200));
    assert_eq!(queries.load(Ordering::SeqCst), 1);
}

#[laravel::test(app = common::with_few_tls_asks)]
async fn in_a_lasting_flood_a_tenant_suspended_meanwhile_gets_no_certificate_the_next_second(app: Application) {
    let mut acme = common::tenant_row("acme", TenantStatus::Active).await;
    app.freeze_second();
    assert_eq!(common::tls_asked(&app, "evil-1.test").await, 404);
    let before = common::tls_asked(&app, "acme.central.test").await;

    update!(acme {
        status: TenantStatus::Suspended
    })
    .await
    .unwrap();
    common::tenant_row("later", TenantStatus::Active).await;
    app.travel(1.second());
    assert_eq!(common::tls_asked(&app, "evil-2.test").await, 404);
    let suspended = common::tls_asked(&app, "acme.central.test").await;
    let later = common::tls_asked(&app, "later.central.test").await;

    assert_eq!([before, suspended, later], [200, 429, 200]);
}

/// The application with a page that keeps a count in the visitor's session and, with the console's pages, an
/// Inertia page.
fn with_a_page() -> Application {
    common::configure_with(laravel_rust_multi_tenant::TenancyServiceProvider::new)
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/visits", visits);
                #[cfg(feature = "ui")]
                route.inertia("/welcome", "Welcome");
            });
        })
        .with_middleware(|middleware, _| {
            #[cfg(feature = "ui")]
            middleware.web(|web| {
                web.append(laravel::inertia::middleware(crate::console::Pages));
            });
            #[cfg(not(feature = "ui"))]
            let _ = middleware;
        })
        .refresh_database()
        .create()
}

/// How often this visitor has been here, counted in the session, and as whom the page runs.
async fn visits(session: Session) -> Json<serde_json::Value> {
    let visits = session.get::<u32>("visits").unwrap_or(0) + 1;
    session.put("visits", visits);
    let tenant = laravel_rust_multi_tenant::current().map(|tenant| tenant.slug);
    Json(json!({ "tenant": tenant, "visits": visits }))
}

#[laravel::test(app = with_a_page)]
async fn a_page_at_a_tenants_host_keeps_what_its_request_set_up(app: Application) {
    let acme = TestTenant::at("acme", "acme.example.test", true).await;
    let own = as_role(&acme.database, &acme.database, &acme.tenant.db_password);
    sql(
        &own,
        "CREATE TABLE sessions (id varchar PRIMARY KEY, user_id bigint, ip_address varchar(45), user_agent text, \
         payload text NOT NULL, last_activity timestamp NOT NULL)"
            .to_owned(),
    )
    .await;
    own.disconnect();

    let first = app.get("/visits").header("host", "acme.example.test").await;
    let second = app
        .get("/visits")
        .header("host", "acme.example.test")
        .with_cookies_from(&first)
        .await;

    first.assert_ok().assert_json(json!({ "tenant": "acme", "visits": 1 }));
    second.assert_ok().assert_json(json!({ "tenant": "acme", "visits": 2 }));
    // Inertia keeps what its middleware set up for the request; a context of its own would lose it.
    #[cfg(feature = "ui")]
    app.get("/welcome")
        .header("host", "acme.example.test")
        .await
        .assert_ok();
    acme.drop().await;
}

#[laravel::test(app = common::create)]
async fn the_web_server_gets_no_certificate_for_another_spelling_of_a_tenants_host(app: Application) {
    common::tenant_row("acme", TenantStatus::Active).await;
    let asked = |name: &str| url::form_urlencoded::byte_serialize(name.as_bytes()).collect::<String>();

    for spelling in [
        "\u{ff41}\u{ff43}\u{ff4d}\u{ff45}.central.test",
        "acme\u{3002}central\u{3002}test",
        "acme%2Ecentral.test",
    ] {
        assert_eq!(common::tls_asked(&app, &asked(spelling)).await, 404, "{spelling}");
    }
    app.get("/api/whoami")
        .header("host", "acme%2Ecentral.test")
        .await
        .assert_status(404);
    assert_eq!(common::tls_asked(&app, "ACME.CENTRAL.TEST.").await, 200);
    assert_eq!(common::tls_asked(&app, "CENTRAL.TEST.").await, 200);
}

/// The middleware of the guide's "Error pages in the visitor's language".
#[middleware]
async fn in_the_visitors_language(request: Request, next: Next) -> laravel::Result<Response> {
    let detector = laravel::resolve::<laravel_rust_localization::Detector>().await?;
    laravel::lang::set_locale(detector.detect(&request).locale.tag());

    Ok(next.run(request).await)
}

fn with_error_pages_in_two_languages() -> Application {
    use laravel_rust_localization::LocalizationExt;

    common::configure_with(laravel_rust_multi_tenant::TenancyServiceProvider::new)
        .with_localization()
        .with_env("APP_LOCALES", "en,de")
        .with_middleware(|middleware, _| {
            middleware.prepend(in_the_visitors_language);
        })
        // In place of the application's `errors/404.html`: the crate builds without the framework's templates.
        .with_errors(|errors, _| {
            errors.respond(|response, _, _| (response.status(), laravel::lang::get!("Page not found")).into_response());
        })
        .refresh_database()
        .create()
}

#[laravel::test(app = with_error_pages_in_two_languages)]
async fn the_error_page_of_a_host_no_tenant_has_is_in_the_visitors_language(app: Application) {
    for (language, title) in [("de", "Seite nicht gefunden"), ("en", "Page not found")] {
        app.get("/")
            .header("host", "nobody.example.test")
            .header("accept", "text/html")
            .header("accept-language", language)
            .await
            .assert_status(404)
            .assert_see(title);
    }
}
