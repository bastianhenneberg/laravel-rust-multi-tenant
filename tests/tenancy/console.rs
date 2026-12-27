//! The console: only for someone who looks after the tenants, only at the application's own hosts, as JSON and as
//! pages, with each change noted to the application.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

use laravel::auth::{Authenticatable, RememberToken};
use laravel::db::{self, AssertSqlSafe, values};
use laravel::foundation::ApplicationBuilder;
use laravel::hash::PasswordHash;
use laravel::http::{Next, middleware};
#[cfg(feature = "ui")]
use laravel::inertia;
use laravel::lang;
use laravel::model::{self, create, model, update};
use laravel::queue;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
#[cfg(feature = "ui")]
use laravel::view::Html;

use laravel_rust_multi_tenant::{
    CheckDomain, DeleteTenant, DiscardTenant, DomainKind, ProvisionTenant, TenancyServiceProvider, Tenant,
    TenantChange, TenantDomain, TenantOperator, TenantSetting, TenantStatus, Verification, current, text,
};

use crate::common::{self, CENTRAL, TestTenant, as_role, sql, tenant_row};
use crate::processes::Central;

#[model]
#[derive(Authenticatable)]
pub struct User {
    pub id: i64,
    pub name: String,
    pub email: String,
    #[serde(skip)]
    pub password: PasswordHash,
    #[serde(skip)]
    pub remember_token: Option<RememberToken>,
    #[default]
    pub is_operator: bool,
}

/// The tenants whose switch `beta` is on, by slug; each test names its tenants for itself.
static BETA: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// Whether the work that last changed a setting of a tenant, by slug, saw the token its request came in with. One entry
/// per tenant, so the tests that change settings at once each read their own.
static SAW_A_TOKEN: Mutex<Option<HashMap<String, bool>>> = Mutex::new(None);

#[cfg(feature = "mcp")]
pub fn saw_a_token(slug: &str) -> Option<bool> {
    SAW_A_TOKEN.lock().unwrap().as_ref()?.get(slug).copied()
}

/// A tenant whose settings say they weren't changed.
pub const REFUSING: &str = "refusing";

/// A tenant whose settings fail to be changed.
pub const FAILING: &str = "failing";

/// A tenant whose first setting changed ends its call for a conflict with another, as a commit after it can.
#[cfg(feature = "mcp")]
pub const CONFLICTING: &str = "conflicting";

#[cfg(feature = "mcp")]
static CONFLICTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn beta_of(slug: &str) -> bool {
    BETA.lock().unwrap().as_ref().is_some_and(|on| on.contains(slug))
}

impl TenantOperator for User {
    fn may_operate_tenants(&self) -> impl Future<Output = laravel::Result<bool>> + Send {
        std::future::ready(Ok(self.is_operator))
    }

    async fn noted(&self, change: TenantChange) -> laravel::Result<()> {
        end_for_a_conflict_if_asked().await?;
        fail_if_notes_are_refused().await?;
        db::table("noted_changes")
            .insert(values! {
                action: change.action.name(),
                tenant_id: change.tenant_id,
                field: change.field,
                old: change.old,
                new: change.new,
            })
            .await?;
        Ok(())
    }

    // Read and set in the tenant's scope: the switch is the current tenant's, and reading it asks the tenant's
    // database, as an application's settings do.
    fn tenant_settings(&self) -> impl Future<Output = laravel::Result<Vec<TenantSetting>>> + Send {
        let slug = current().map_or_else(String::new, |tenant| tenant.slug);
        async move {
            db::query!("SELECT 1").scalar::<i32>().await?;
            Ok(vec![TenantSetting::switch("beta", text!("Beta"), beta_of(&slug))])
        }
    }

    async fn change_tenant_setting(&self, name: &str, value: &str) -> laravel::Result<bool> {
        let saw = laravel_rust_api_tokens::current_token().await.is_some();
        if let Some(tenant) = current() {
            SAW_A_TOKEN
                .lock()
                .unwrap()
                .get_or_insert_with(HashMap::new)
                .insert(tenant.slug, saw);
        }
        let changed = match current() {
            Some(tenant) if tenant.slug == REFUSING => false,
            Some(tenant) if tenant.slug == FAILING => {
                return Err(laravel::abort(500).context("the tenant's setting can't be set"));
            }
            Some(tenant) if name == "beta" => {
                let slug = tenant.slug;
                {
                    let mut on = BETA.lock().unwrap();
                    let on = on.get_or_insert_with(HashSet::new);
                    if value == "on" {
                        on.insert(slug.clone());
                    } else {
                        on.remove(&slug);
                    }
                }
                #[cfg(feature = "mcp")]
                if slug == CONFLICTING && !CONFLICTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    db::query!("DO $$ BEGIN RAISE EXCEPTION 'a conflict with another' USING ERRCODE = '40001'; END $$")
                        .unprepared()
                        .await?;
                }
                true
            }
            _ => false,
        };
        Ok(changed)
    }
}

impl User {
    pub async fn operator() -> laravel::Result<Self> {
        create!(User {
            name: "Ada",
            email: "ada@example.com",
            password: "secret",
            is_operator: true
        })
        .await
    }

    pub async fn member() -> laravel::Result<Self> {
        create!(User {
            name: "Bob",
            email: "bob@example.com",
            password: "secret"
        })
        .await
    }
}

pub fn configure() -> ApplicationBuilder {
    with_console(common::configure_with(|| {
        common::provisioning(TenancyServiceProvider::new())
    }))
    .refresh_database()
}

/// The console on a central database of the test's own, whose writes commit: a second connection sees them.
fn committing() -> Application {
    with_console(common::processes_app("", common::provisioning)).create()
}

fn with_console(builder: ApplicationBuilder) -> ApplicationBuilder {
    builder
        .with_auth(|auth, _| {
            auth.session::<model::Users<User>>();
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.prefix("/admin").group(laravel_rust_multi_tenant::routes::<User>);
            });
        })
        .with_middleware(|middleware, _| {
            middleware.web(|web| {
                web.append(in_the_language_asked_for);
                #[cfg(feature = "ui")]
                web.append(inertia::middleware(Pages));
            });
        })
}

pub fn create() -> Application {
    configure().create()
}

/// Answers in the language the request names, as an application's language middleware does.
#[middleware]
async fn in_the_language_asked_for(request: Request, next: Next) -> laravel::Result<Response> {
    if let Some(language) = request.header("accept-language") {
        lang::set_locale(language);
    }
    Ok(next.run(request).await)
}

/// The page around the console's pages, as small as Inertia lets it be.
#[cfg(feature = "ui")]
pub struct Pages;

#[cfg(feature = "ui")]
impl inertia::Middleware for Pages {
    fn root_view(&self, page: &inertia::RootPage<'_>) -> laravel::Result<Html> {
        Ok(Html::raw(format!(
            "<html><head>{}</head><body>{}</body></html>",
            page.head(),
            page.body()
        )))
    }
}

/// Fails with PostgreSQL's serialization failure when `console_mcp::conflict_once` asked for one. A sequence, as its
/// count stays when the transaction that drew from it is rolled back.
async fn end_for_a_conflict_if_asked() -> laravel::Result<()> {
    let asked = db::query!("SELECT to_regclass('conflicts') IS NOT NULL")
        .scalar::<bool>()
        .await?;
    if asked == Some(true) {
        db::query!(
            "DO $$ BEGIN IF nextval('conflicts') = 1 THEN \
             RAISE EXCEPTION 'a conflict with another' USING ERRCODE = '40001'; END IF; END $$"
        )
        .unprepared()
        .await?;
    }
    Ok(())
}

/// Has every change noted from now on fail, as an application's log that can't be written.
pub async fn refuse_notes() {
    db::query!("CREATE TABLE refused_notes ()").unprepared().await.unwrap();
}

async fn fail_if_notes_are_refused() -> laravel::Result<()> {
    let refused = db::query!("SELECT to_regclass('refused_notes') IS NOT NULL")
        .scalar::<bool>()
        .await?;
    laravel::abort_if(refused == Some(true), 500)
}

/// What the console told the application, oldest first: action, field, old, new.
pub async fn noted() -> Vec<(String, String, Option<String>, Option<String>)> {
    db::table("noted_changes")
        .select(["action", "field", "old", "new"])
        .order_by("id")
        .get()
        .await
        .unwrap()
}

pub async fn status_of(id: i64) -> TenantStatus {
    Tenant::query().find(id).await.unwrap().unwrap().status
}

/// A customer's domain of `tenant`, proven or not.
pub async fn custom_domain(tenant: &Tenant, host: &str, verified: bool) -> TenantDomain {
    create!(TenantDomain {
        tenant_id: tenant.id,
        host: host,
        kind: DomainKind::Custom,
        is_primary: false,
        verified_at: verified.then(Timestamp::now),
        verification_token: Some("proof".to_owned()),
    })
    .await
    .unwrap()
}

pub fn json_client(request: laravel::testing::TestRequest) -> laravel::testing::TestRequest {
    request.header("accept", "application/json")
}

#[laravel::test(app = create)]
async fn a_guest_is_turned_away(app: Application) -> laravel::Result<()> {
    let acme = tenant_row("acme", TenantStatus::Suspended).await;

    // The test application has no login page to send a guest to.
    app.get("/admin/tenants").await.assert_unauthorized();
    json_client(app.post("/admin/tenants"))
        .json(json!({ "slug": "globex", "name": "Globex" }))
        .await
        .assert_unauthorized();
    json_client(app.delete(format!("/admin/tenants/{}", acme.id)))
        .json(json!({ "confirmation": "acme" }))
        .await
        .assert_unauthorized();

    assert_eq!(Tenant::query().count().await?, 1);
    assert_eq!(status_of(acme.id).await, TenantStatus::Suspended);
    Ok(())
}

#[laravel::test(app = create)]
async fn someone_who_doesnt_look_after_the_tenants_finds_nothing_before_their_input_is_read(
    app: Application,
) -> laravel::Result<()> {
    let bob = User::member().await?;
    let acme = tenant_row("acme", TenantStatus::Suspended).await;
    let id = acme.id;

    for (method, path, body) in [
        ("GET", "/admin/tenants".to_owned(), json!({})),
        ("GET", "/admin/tenants/create".to_owned(), json!({})),
        ("GET", format!("/admin/tenants/{id}"), json!({})),
        (
            "POST",
            "/admin/tenants".to_owned(),
            json!({ "slug": "globex", "name": "Globex" }),
        ),
        // Input that would be refused tells no more: the right comes first.
        ("POST", "/admin/tenants".to_owned(), json!({})),
        (
            "DELETE",
            format!("/admin/tenants/{id}"),
            json!({ "confirmation": "acme" }),
        ),
        ("DELETE", format!("/admin/tenants/{id}"), json!({})),
        ("POST", format!("/admin/tenants/{id}/suspension"), json!({})),
        ("DELETE", format!("/admin/tenants/{id}/suspension"), json!({})),
        (
            "POST",
            format!("/admin/tenants/{id}/domains"),
            json!({ "host": "shop.acme.test" }),
        ),
        (
            "PUT",
            format!("/admin/tenants/{id}/settings/beta"),
            json!({ "value": "on" }),
        ),
        ("GET", "/admin/tenants/x".to_owned(), json!({})),
    ] {
        let request = match method {
            "GET" => app.get(&path),
            "POST" => app.post(&path),
            "PUT" => app.put(&path),
            _ => app.delete(&path),
        };
        json_client(request.acting_as(&bob)).json(body).await.assert_not_found();
    }

    assert_eq!(Tenant::query().count().await?, 1);
    assert_eq!(status_of(id).await, TenantStatus::Suspended);
    assert_eq!(noted().await, []);
    Ok(())
}

#[laravel::test(app = create)]
async fn at_a_tenants_host_the_console_isnt_there(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;
    // A tenant with a database of its own, whose sessions the host's requests keep.
    let acme = TestTenant::at("acme", &format!("acme.{CENTRAL}"), true).await;
    let own = as_role(&acme.database, &acme.database, &acme.tenant.db_password);
    sql(
        &own,
        "CREATE TABLE sessions (id varchar PRIMARY KEY, user_id bigint, ip_address varchar(45), user_agent text, \
         payload text NOT NULL, last_activity timestamp NOT NULL)"
            .to_owned(),
    )
    .await;
    own.disconnect();

    for (method, path) in [
        ("GET", "/admin/tenants".to_owned()),
        ("POST", format!("/admin/tenants/{}/suspension", acme.tenant.id)),
    ] {
        let request = if method == "GET" {
            app.get(&path)
        } else {
            app.post(&path)
        };
        json_client(request.header("host", format!("acme.{CENTRAL}")).acting_as(&ada))
            .await
            .assert_not_found();
    }

    assert_eq!(status_of(acme.tenant.id).await, TenantStatus::Active);
    acme.drop().await;
    Ok(())
}

#[laravel::test(app = create)]
async fn the_tenants_are_listed_newest_first_and_narrowed(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;
    let acme = tenant_row("acme", TenantStatus::Active).await;
    let globex = tenant_row("globex", TenantStatus::Suspended).await;

    let response = json_client(app.get("/admin/tenants").acting_as(&ada)).await;
    response.assert_ok();
    let page = response.json();
    assert_eq!(page["data"][0]["slug"], json!("globex"));
    assert_eq!(page["data"][0]["status"], json!("suspended"));
    assert_eq!(page["data"][1]["slug"], json!("acme"));
    assert_eq!(page["data"][1]["host"], json!(format!("acme.{CENTRAL}")));
    assert_eq!(page["total"], json!(2));

    let narrowed = json_client(app.get("/admin/tenants?search=ACM").acting_as(&ada))
        .await
        .json();
    assert_eq!(narrowed["data"].as_array().map(Vec::len), Some(1));
    assert_eq!(narrowed["data"][0]["id"], json!(acme.id));
    let suspended = json_client(app.get("/admin/tenants?status=suspended").acting_as(&ada))
        .await
        .json();
    assert_eq!(suspended["data"][0]["id"], json!(globex.id));
    assert_eq!(suspended["total"], json!(1));

    // A status there is none of is left out, as if it weren't asked for.
    let unknown = json_client(app.get("/admin/tenants?status=gone").acting_as(&ada))
        .await
        .json();
    assert_eq!(unknown["total"], json!(2));
    Ok(())
}

#[laravel::test(app = create)]
async fn a_new_tenant_is_queued_for_the_central_worker_and_noted(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;
    let queue = queue::fake();

    let response = json_client(app.post("/admin/tenants").acting_as(&ada))
        .json(json!({ "slug": "globex", "name": "Globex Corp", "admin": "hank@globex.test" }))
        .await;
    response.assert_created();
    assert_eq!(response.json()["tenant"]["status"], json!("provisioning"));

    let globex = Tenant::query()
        .filter(Tenant::slug.eq("globex"))
        .first_or_fail()
        .await?;
    assert_eq!(globex.status, TenantStatus::Provisioning);
    assert_eq!(globex.name, "Globex Corp");
    let id = globex.id;
    queue.assert_pushed_where::<ProvisionTenant>(|job| {
        job.tenant_id == id && job.admin.as_deref() == Some("hank@globex.test") && job.queue() == "tenancy"
    });
    assert_eq!(
        noted().await,
        [(
            "tenants.created".to_owned(),
            "status".to_owned(),
            None,
            Some("provisioning".to_owned())
        )]
    );
    Ok(())
}

/// The console in an application whose language is German.
fn in_german() -> Application {
    configure().with_env("APP_LOCALE", "de").create()
}

#[laravel::test(app = in_german)]
async fn a_refusal_is_in_the_language_of_the_application(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;

    let refused = json_client(app.post("/admin/tenants").acting_as(&ada))
        .json(json!({ "slug": "admin", "name": "Admin" }))
        .await;

    refused.assert_unprocessable();
    assert_eq!(
        refused.json()["errors"]["slug"][0],
        json!("Dieses Kürzel ist reserviert.")
    );
    Ok(())
}

#[laravel::test(app = create)]
async fn a_tenants_settings_are_named_in_the_language_of_the_request(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;
    let acme = TestTenant::at("acme", "acme.example.test", true).await;

    // The label's German is the application's, `tests/lang/de.json`; a switch's choices are the package's.
    for (language, label, on, off) in [("de", "Vorschau", "An", "Aus"), ("en", "Beta", "On", "Off")] {
        let shown = json_client(app.get(format!("/admin/tenants/{}", acme.tenant.id)).acting_as(&ada))
            .header("accept-language", language)
            .await;
        shown.assert_ok();
        let setting = &shown.json()["settings"][0];
        assert_eq!(setting["label"], json!(label), "{language}");
        assert_eq!(
            setting["choices"],
            json!([{ "value": "on", "label": on }, { "value": "off", "label": off }]),
            "{language}"
        );
    }

    acme.drop().await;
    Ok(())
}

#[laravel::test(app = create)]
async fn a_field_is_named_in_the_language_of_the_request(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;

    // The sentence around the name is the framework's, which an application translates for all its forms.
    for (language, slug, name) in [
        (
            "de",
            "The Kürzel field is required.",
            "The Name des Mandanten field is required.",
        ),
        (
            "en",
            "The tenant slug field is required.",
            "The tenant name field is required.",
        ),
    ] {
        let refused = json_client(app.post("/admin/tenants").acting_as(&ada))
            .header("accept-language", language)
            .json(json!({}))
            .await;
        refused.assert_unprocessable();
        let errors = &refused.json()["errors"];
        assert_eq!(errors["slug"][0], json!(slug), "{language}");
        assert_eq!(errors["name"][0], json!(name), "{language}");
    }
    Ok(())
}

#[laravel::test(app = create)]
async fn what_cant_be_taken_is_named_by_its_field_and_nothing_is_made(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;
    tenant_row("acme", TenantStatus::Active).await;
    let queue = queue::fake();

    for (body, field, message) in [
        (json!({ "name": "Globex" }), "slug", None),
        (json!({ "slug": "globex" }), "name", None),
        (
            json!({ "slug": "admin", "name": "Admin" }),
            "slug",
            Some("This slug is reserved."),
        ),
        (
            json!({ "slug": "Glo bex", "name": "Globex" }),
            "slug",
            Some("The slug may hold only a to z, 0 to 9 and -."),
        ),
        (
            json!({ "slug": "acme", "name": "Acme again" }),
            "slug",
            Some("A tenant with this slug exists already."),
        ),
        (
            json!({ "slug": "globex", "name": "Glo\u{0}bex" }),
            "name",
            Some(
                "The name can't hold characters that aren't shown as text, such as control characters, line breaks or ones that turn the direction of the text.",
            ),
        ),
        (
            json!({ "slug": "globex", "name": "Globex \u{202E}HbmG" }),
            "name",
            Some(
                "The name can't hold characters that aren't shown as text, such as control characters, line breaks or ones that turn the direction of the text.",
            ),
        ),
        (
            json!({ "slug": "globex", "name": "Globex\u{2028}GmbH" }),
            "name",
            Some(
                "The name can't hold characters that aren't shown as text, such as control characters, line breaks or ones that turn the direction of the text.",
            ),
        ),
        (
            json!({ "slug": "globex", "name": "\u{3164}" }),
            "name",
            Some(
                "The name can't hold characters that aren't shown as text, such as control characters, line breaks or ones that turn the direction of the text.",
            ),
        ),
        (
            json!({ "slug": "globex", "name": "\u{2800}" }),
            "name",
            Some("The name needs 1 to 255 characters."),
        ),
        (
            json!({ "slug": "globex", "name": "\u{2800} \u{2800}" }),
            "name",
            Some("The name needs 1 to 255 characters."),
        ),
        (
            json!({ "slug": "globex", "name": "\u{3000}\u{2003}\t\u{A0}" }),
            "name",
            None,
        ),
        (
            json!({ "slug": "globex", "name": "Globex", "admin": "not an address" }),
            "admin",
            Some("This isn't an email address."),
        ),
    ] {
        let response = json_client(app.post("/admin/tenants").acting_as(&ada)).json(body).await;
        response.assert_unprocessable();
        let errors = &response.json()["errors"][field];
        assert!(errors.is_array(), "{field}: {}", response.json());
        if let Some(message) = message {
            assert_eq!(errors[0], json!(message));
        }
    }

    assert_eq!(Tenant::query().count().await?, 1);
    queue.assert_nothing_pushed();
    assert_eq!(noted().await, []);
    Ok(())
}

#[laravel::test(app = create)]
async fn a_tenant_is_suspended_and_activated_once_each(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;
    let acme = tenant_row("acme", TenantStatus::Active).await;
    let suspension = format!("/admin/tenants/{}/suspension", acme.id);

    json_client(app.post(&suspension).acting_as(&ada))
        .await
        .assert_no_content();
    assert_eq!(status_of(acme.id).await, TenantStatus::Suspended);
    // Suspended already: nothing changes, and nothing is noted.
    json_client(app.post(&suspension).acting_as(&ada))
        .await
        .assert_unprocessable();

    json_client(app.delete(&suspension).acting_as(&ada))
        .await
        .assert_no_content();
    assert_eq!(status_of(acme.id).await, TenantStatus::Active);
    json_client(app.delete(&suspension).acting_as(&ada))
        .await
        .assert_unprocessable();

    assert_eq!(
        noted().await,
        [
            (
                "tenants.suspended".to_owned(),
                "status".to_owned(),
                Some("active".to_owned()),
                Some("suspended".to_owned())
            ),
            (
                "tenants.activated".to_owned(),
                "status".to_owned(),
                Some("suspended".to_owned()),
                Some("active".to_owned())
            ),
        ]
    );
    Ok(())
}

#[laravel::test(app = create)]
async fn an_active_tenant_isnt_deleted(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;
    let acme = tenant_row("acme", TenantStatus::Active).await;
    let queue = queue::fake();

    json_client(app.delete(format!("/admin/tenants/{}", acme.id)).acting_as(&ada))
        .json(json!({ "confirmation": "acme" }))
        .await
        .assert_unprocessable();

    assert_eq!(status_of(acme.id).await, TenantStatus::Active);
    queue.assert_nothing_pushed();
    assert_eq!(noted().await, []);
    Ok(())
}

#[laravel::test(app = create)]
async fn a_suspended_tenant_is_deleted_on_the_central_worker_once_its_slug_confirms_it(
    app: Application,
) -> laravel::Result<()> {
    let ada = User::operator().await?;
    let acme = tenant_row("acme", TenantStatus::Suspended).await;
    let queue = queue::fake();
    let path = format!("/admin/tenants/{}", acme.id);

    for (confirmation, error) in [
        (json!({}), None),
        (
            json!({ "confirmation": "acm" }),
            Some("Type the tenant's slug exactly."),
        ),
    ] {
        let refused = json_client(app.delete(&path).acting_as(&ada)).json(confirmation).await;
        refused.assert_unprocessable();
        if let Some(error) = error {
            assert_eq!(refused.json()["errors"]["confirmation"][0], json!(error));
        }
    }
    assert_eq!(status_of(acme.id).await, TenantStatus::Suspended);
    queue.assert_nothing_pushed();

    json_client(app.delete(&path).acting_as(&ada))
        .json(json!({ "confirmation": "acme" }))
        .await
        .assert_accepted();

    assert_eq!(status_of(acme.id).await, TenantStatus::Deleting);
    let id = acme.id;
    queue.assert_pushed_where::<DeleteTenant>(|job| job.tenant_id == id && job.queue() == "tenancy");
    assert_eq!(
        noted().await,
        [(
            "tenants.deleted".to_owned(),
            "status".to_owned(),
            Some("suspended".to_owned()),
            None
        )]
    );
    Ok(())
}

#[laravel::test(app = create)]
async fn what_a_failed_making_left_is_removed_on_the_central_worker(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;
    let mut failed = tenant_row("failed", TenantStatus::Provisioning).await;
    update!(failed {
        failure: Some("the setup failed".to_owned())
    })
    .await?;
    let making = tenant_row("making", TenantStatus::Provisioning).await;
    let queue = queue::fake();

    // Still being made: there is nothing to remove yet.
    json_client(app.delete(format!("/admin/tenants/{}", making.id)).acting_as(&ada))
        .json(json!({ "confirmation": "making" }))
        .await
        .assert_unprocessable();
    queue.assert_nothing_pushed();

    json_client(app.delete(format!("/admin/tenants/{}", failed.id)).acting_as(&ada))
        .json(json!({ "confirmation": "failed" }))
        .await
        .assert_accepted();
    let id = failed.id;
    queue.assert_pushed_where::<DiscardTenant>(|job| job.tenant_id == id && job.queue() == "tenancy");
    assert_eq!(
        noted().await,
        [(
            "tenants.discarded".to_owned(),
            "status".to_owned(),
            Some("provisioning".to_owned()),
            None
        )]
    );
    Ok(())
}

/// A failed making that another run finished while the console read it is neither discarded nor noted: the console
/// decides on the tenant's row as it is once it holds it.
#[laravel::test(app = committing)]
async fn a_tenant_made_meanwhile_isnt_discarded_on_what_was_read_before(app: Application) -> laravel::Result<()> {
    let central = Central::make(&app).await;
    let ada = User::operator().await?;
    let mut made = tenant_row("made", TenantStatus::Provisioning).await;
    update!(made {
        failure: Some("the setup failed".to_owned())
    })
    .await?;
    let id = made.id;
    let other = common::server(&central.0);
    let mut finishing = other.begin().await?;
    finishing
        .query(AssertSqlSafe(format!(
            "UPDATE tenants SET status = 'active', failure = NULL WHERE id = {id}"
        )))
        .update()
        .await?;

    let request = json_client(app.delete(format!("/admin/tenants/{id}")).acting_as(&ada))
        .json(json!({ "confirmation": "made" }))
        .into_future();
    let (response, (waited, committed)) = tokio::join!(request, async {
        let waited = until_queries_wait_for_a_lock(&central.0, 1).await;
        (waited, finishing.commit().await)
    });

    assert!(waited?, "the console reads the tenant only once it holds its row");
    committed?;
    response.assert_unprocessable();
    assert_eq!(status_of(id).await, TenantStatus::Active);
    assert_eq!(noted().await, []);
    let queued = db::query!("SELECT count(*) FROM jobs").scalar::<i64>().await?;
    assert_eq!(queued, Some(0), "nothing is queued");
    other.disconnect();
    central.drop().await;
    Ok(())
}

/// Two changes through the console at once: `first` is made and waits to be noted when `second` comes. Whether both
/// waited so.
async fn at_once(
    central: &Central,
    first: laravel::testing::TestRequest,
    second: laravel::testing::TestRequest,
) -> laravel::Result<bool> {
    let other = common::server(&central.0);
    let mut log = other.begin().await?;
    log.query(AssertSqlSafe(
        "LOCK TABLE noted_changes IN ACCESS EXCLUSIVE MODE".to_owned(),
    ))
    .statement()
    .await?;

    let (first, second, waited) = tokio::join!(
        first.into_future(),
        async {
            let waited = until_queries_wait_for_a_lock(&central.0, 1).await;
            (second.await, waited)
        },
        async {
            let waited = until_queries_wait_for_a_lock(&central.0, 2).await;
            log.commit().await?;
            waited
        }
    );
    other.disconnect();
    first.assert_no_content();
    second.0.assert_no_content();
    Ok(second.1? && waited?)
}

/// The second of two people who make a domain primary at once replaces the first one's, and its note says so.
#[laravel::test(app = committing)]
async fn a_primary_host_replaced_at_once_is_noted_as_the_one_it_replaced(app: Application) -> laravel::Result<()> {
    let central = Central::make(&app).await;
    let ada = User::operator().await?;
    let acme = tenant_row("acme", TenantStatus::Active).await;
    let first = custom_domain(&acme, "first.acme.test", true).await;
    let second = custom_domain(&acme, "second.acme.test", true).await;
    let make_primary = |domain: &TenantDomain| {
        json_client(app.put(format!("/admin/tenants/{}/domains/{}/primary", acme.id, domain.id))).acting_as(&ada)
    };

    let met = at_once(&central, make_primary(&first), make_primary(&second)).await?;

    assert!(met, "the second change waits for the first");
    let hosts: Vec<_> = noted().await.into_iter().map(|(_, _, old, new)| (old, new)).collect();
    let (subdomain, first, second) = (Some(format!("acme.{CENTRAL}")), Some(first.host), Some(second.host));
    assert_eq!(hosts, [(subdomain, first.clone()), (first, second)]);
    central.drop().await;
    Ok(())
}

/// The second of two people who set a setting at once replaces the first one's value, and its note says so.
#[laravel::test(app = committing)]
async fn a_setting_replaced_at_once_is_noted_with_the_value_it_replaced(app: Application) -> laravel::Result<()> {
    let central = Central::make(&app).await;
    let ada = User::operator().await?;
    let settings_tenant = TestTenant::at("twice", "twice.example.test", true).await;
    let set = |value: &str| {
        json_client(app.put(format!("/admin/tenants/{}/settings/beta", settings_tenant.tenant.id)))
            .acting_as(&ada)
            .json(json!({ "value": value }))
    };

    let met = at_once(&central, set("on"), set("off")).await?;

    assert!(met, "the second change waits for the first");
    let values: Vec<_> = noted().await.into_iter().map(|(_, _, old, new)| (old, new)).collect();
    let (on, off) = (Some("on".to_owned()), Some("off".to_owned()));
    assert_eq!(values, [(off.clone(), on.clone()), (on, off)]);
    settings_tenant.drop().await;
    central.drop().await;
    Ok(())
}

/// Whether `count` queries on `database` came to wait for locks other transactions hold, within 10 seconds.
async fn until_queries_wait_for_a_lock(database: &str, count: i64) -> laravel::Result<bool> {
    let watcher = common::server(database);
    let mut waits = false;
    for _ in 0..500 {
        let waiting = watcher
            .query(AssertSqlSafe(
                "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'",
            ))
            .scalar::<i64>()
            .await?;
        if waiting.is_some_and(|waiting| waiting >= count) {
            waits = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    watcher.disconnect();
    Ok(waits)
}

#[laravel::test(app = create)]
async fn a_customers_domain_is_added_proven_made_primary_and_removed(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;
    let acme = tenant_row("acme", TenantStatus::Active).await;
    let globex = tenant_row("globex", TenantStatus::Active).await;
    let queue = queue::fake();
    let domains = format!("/admin/tenants/{}/domains", acme.id);

    for (host, error) in [
        (json!({}), None),
        (
            json!({ "host": "10.0.0.1" }),
            Some("This is an IP address, not a host name."),
        ),
        (
            json!({ "host": "central.test" }),
            Some("This is one of the application's own hosts."),
        ),
        (
            json!({ "host": "globex.central.test" }),
            Some("This domain belongs to a tenant already."),
        ),
    ] {
        let refused = json_client(app.post(&domains).acting_as(&ada)).json(host).await;
        refused.assert_unprocessable();
        if let Some(error) = error {
            assert_eq!(refused.json()["errors"]["host"][0], json!(error));
        }
    }

    let added = json_client(app.post(&domains).acting_as(&ada))
        .json(json!({ "host": "Shop.Acme.test" }))
        .await;
    added.assert_created();
    assert_eq!(added.json()["host"], json!("shop.acme.test"));
    assert_eq!(added.json()["proof"]["name"], json!("_tenancy.shop.acme.test"));
    let shop = TenantDomain::query()
        .filter(TenantDomain::host.eq("shop.acme.test"))
        .first_or_fail()
        .await?;
    let path = format!("{domains}/{}", shop.id);

    // Not proven yet: it can't be the primary host.
    json_client(app.put(format!("{path}/primary")).acting_as(&ada))
        .await
        .assert_unprocessable();
    json_client(app.post(format!("{path}/checks")).acting_as(&ada))
        .await
        .assert_no_content();
    let shop_id = shop.id;
    queue.assert_pushed_where::<CheckDomain>(|job| job.domain_id == shop_id);

    let mut shop = shop;
    update!(shop {
        verified_at: Some(Timestamp::now())
    })
    .await?;
    json_client(app.put(format!("{path}/primary")).acting_as(&ada))
        .await
        .assert_no_content();
    assert_eq!(acme.primary_host().await?.as_deref(), Some("shop.acme.test"));

    // Neither the primary host nor the subdomain goes; a domain of another tenant isn't found below this one.
    json_client(app.delete(&path).acting_as(&ada))
        .await
        .assert_unprocessable();
    let subdomain = TenantDomain::query()
        .filter(TenantDomain::host.eq(format!("acme.{CENTRAL}")))
        .first_or_fail()
        .await?;
    json_client(app.delete(format!("{domains}/{}", subdomain.id)).acting_as(&ada))
        .await
        .assert_unprocessable();
    json_client(app.post(format!("{domains}/{}/checks", subdomain.id)).acting_as(&ada))
        .await
        .assert_unprocessable();
    let other = custom_domain(&globex, "shop.globex.test", false).await;
    json_client(app.delete(format!("{domains}/{}", other.id)).acting_as(&ada))
        .await
        .assert_not_found();

    let old = custom_domain(&acme, "old.acme.test", false).await;
    json_client(app.delete(format!("{domains}/{}", old.id)).acting_as(&ada))
        .await
        .assert_no_content();
    assert!(TenantDomain::query().find(old.id).await?.is_none());
    assert!(TenantDomain::query().find(subdomain.id).await?.is_some());
    assert!(TenantDomain::query().find(other.id).await?.is_some());

    let actions: Vec<_> = noted().await.into_iter().map(|(action, ..)| action).collect();
    assert_eq!(
        actions,
        [
            "tenants.domain_added",
            "tenants.domain_made_primary",
            "tenants.domain_removed"
        ]
    );
    Ok(())
}

#[laravel::test(app = create)]
async fn a_setting_is_set_in_the_tenants_scope_to_one_of_its_choices(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;
    let settings_tenant = TestTenant::at("settings", "settings.example.test", true).await;
    let tenant = &settings_tenant.tenant;
    let path = format!("/admin/tenants/{}/settings", tenant.id);

    for (setting, value) in [("beta", "maybe"), ("gamma", "on")] {
        json_client(app.put(format!("{path}/{setting}")).acting_as(&ada))
            .json(json!({ "value": value }))
            .await
            .assert_unprocessable();
    }
    json_client(app.put(format!("{path}/beta")).acting_as(&ada))
        .json(json!({}))
        .await
        .assert_unprocessable();
    assert!(!beta_of("settings"));

    json_client(app.put(format!("{path}/beta")).acting_as(&ada))
        .json(json!({ "value": "on" }))
        .await
        .assert_no_content();
    assert!(beta_of("settings"));

    let shown = json_client(app.get(format!("/admin/tenants/{}", tenant.id)).acting_as(&ada))
        .await
        .json();
    assert_eq!(shown["settings"][0]["name"], json!("beta"));
    assert_eq!(shown["settings"][0]["value"], json!("on"));
    assert_eq!(
        noted().await,
        [(
            "tenants.setting_changed".to_owned(),
            "beta".to_owned(),
            Some("off".to_owned()),
            Some("on".to_owned())
        )]
    );
    settings_tenant.drop().await;
    Ok(())
}

#[laravel::test(app = create)]
async fn a_tenant_whose_database_doesnt_answer_still_shows(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;
    let gone = tenant_row("gone", TenantStatus::Suspended).await;

    let shown = json_client(app.get(format!("/admin/tenants/{}", gone.id)).acting_as(&ada)).await;

    shown.assert_ok();
    let shown = shown.json();
    assert_eq!(shown["tenant"]["slug"], json!("gone"));
    assert_eq!(shown["settings"], json!(null));
    Ok(())
}

fn committing_with_dns() -> Application {
    with_console(common::processes_app("", |provider| {
        common::provisioning(provider).nameservers([crate::dns::dns().address()])
    }))
    .create()
}

/// A primary domain lapses while another is made primary: neither fails, and the one made primary stays it.
#[laravel::test(app = committing_with_dns)]
async fn a_domain_made_primary_while_the_primary_one_lapses_waits_for_it(app: Application) -> laravel::Result<()> {
    let central = Central::make(&app).await;
    let acme = tenant_row("acme", TenantStatus::Active).await;
    let other = custom_domain(&acme, "other.gleich.example", true).await;
    let shop = custom_domain(&acme, "shop.gleich.example", true).await;
    shop.make_primary().await?;
    db::query!("UPDATE tenant_domains SET missing_since = now() - interval '9 days' WHERE id = {shop.id}")
        .update()
        .await?;
    // The lapse hands the primary host back to the subdomain, whose row is held until both changes wait.
    let holder = common::server(&central.0);
    let mut held = holder.begin().await?;
    held.query("SELECT id FROM tenant_domains WHERE kind = 'subdomain' FOR UPDATE")
        .statement()
        .await?;

    let (lapsed, made, met) = tokio::join!(
        shop.verify(),
        async {
            let lapsing = until_queries_wait_for_a_lock(&central.0, 1).await;
            (other.make_primary().await, lapsing)
        },
        async {
            let both = until_queries_wait_for_a_lock(&central.0, 2).await;
            held.commit().await?;
            both
        }
    );
    holder.disconnect();

    assert!(made.1? && met?, "the second change waits for the first");
    assert_eq!(lapsed?, Verification::Lapsed);
    made.0?;
    assert_eq!(acme.primary_host().await?.as_deref(), Some("other.gleich.example"));
    central.drop().await;
    Ok(())
}

#[cfg(feature = "ui")]
mod pages {
    use std::fs;
    use std::path::{Path, PathBuf};

    use laravel_rust_multi_tenant::assert_ui_current;

    use super::*;

    /// The TypeScript the pages read their props from, as `wayfinder:generate` writes it into an application: checked
    /// in at `resources/js/wayfinder`, so the pages are type-checked here. `TENANCY_BLESS=1` writes it anew.
    #[laravel::test(app = in_the_package)]
    async fn the_types_of_the_pages_are_current(app: Application) {
        let command = if std::env::var_os("TENANCY_BLESS").is_some() {
            "wayfinder:generate"
        } else {
            "wayfinder:generate --check"
        };

        app.command(command).await.assert_successful();
    }

    /// An application with the console alone in the crate's own directory, where the generated types are checked in.
    fn in_the_package() -> Application {
        Application::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            .with_providers(|providers| {
                providers.add(laravel_rust_wayfinder::WayfinderServiceProvider::new());
            })
            .create()
    }

    #[laravel::test(app = create)]
    async fn the_list_shows_the_tenants_with_their_pages(app: Application) -> laravel::Result<()> {
        let ada = User::operator().await?;
        let acme = tenant_row("acme", TenantStatus::Active).await;

        app.get("/admin/tenants?status=active")
            .acting_as(&ada)
            .await
            .assert_inertia()
            .component("vendor/multi-tenant/Index")
            .has_count("tenants", 1)
            .equals("tenants.0.slug", "acme")
            .equals("tenants.0.host", format!("acme.{CENTRAL}"))
            .satisfies("tenants.0.href", |href: String| {
                href.ends_with(&format!("/admin/tenants/{}", acme.id))
            })
            .equals("query.status", "active")
            .equals("pages.total", 1)
            .equals("statuses.3", "deleting")
            .satisfies("create", |create: String| create.ends_with("/admin/tenants/create"));

        app.get("/admin/tenants/create")
            .acting_as(&ada)
            .await
            .assert_inertia()
            .component("vendor/multi-tenant/Create")
            .satisfies("store", |store: String| store.ends_with("/admin/tenants"));
        Ok(())
    }

    #[laravel::test(app = create)]
    async fn a_change_leads_back_with_a_toast(app: Application) -> laravel::Result<()> {
        let ada = User::operator().await?;
        let acme = tenant_row("acme", TenantStatus::Active).await;
        let show = format!("/admin/tenants/{}", acme.id);
        let queue = queue::fake();

        app.post(format!("{show}/suspension"))
            .acting_as(&ada)
            .header("referer", format!("http://{CENTRAL}{show}"))
            .follow_redirects()
            .await
            .assert_inertia()
            .component("vendor/multi-tenant/Show")
            .equals("shown.tenant.status", "suspended")
            .flash(
                "toast",
                json!({ "type": "success", "message": "tenants.toasts.suspended" }),
            );

        // Another change moved the tenant on meanwhile: an error toast, and nothing changes.
        app.post(format!("{show}/suspension"))
            .acting_as(&ada)
            .header("referer", format!("http://{CENTRAL}{show}"))
            .follow_redirects()
            .await
            .assert_inertia()
            .component("vendor/multi-tenant/Show")
            .flash(
                "toast",
                json!({ "type": "error", "message": "tenants.toasts.not_possible" }),
            );

        app.post("/admin/tenants")
            .acting_as(&ada)
            .form([("slug", "globex"), ("name", "Globex")])
            .follow_redirects()
            .await
            .assert_inertia()
            .component("vendor/multi-tenant/Show")
            .equals("shown.tenant.slug", "globex")
            .equals("shown.settings", json!([]))
            .flash(
                "toast",
                json!({ "type": "success", "message": "tenants.toasts.created" }),
            );
        queue.assert_pushed::<ProvisionTenant>();

        app.delete(&show)
            .acting_as(&ada)
            .form([("confirmation", "acme")])
            .follow_redirects()
            .await
            .assert_inertia()
            .component("vendor/multi-tenant/Index")
            .flash(
                "toast",
                json!({ "type": "success", "message": "tenants.toasts.deleting" }),
            );
        assert_eq!(status_of(acme.id).await, TenantStatus::Deleting);
        Ok(())
    }

    #[laravel::test(app = create)]
    async fn a_refused_field_comes_back_to_the_form_in_words(app: Application) -> laravel::Result<()> {
        let ada = User::operator().await?;

        app.post("/admin/tenants")
            .acting_as(&ada)
            .header("referer", format!("http://{CENTRAL}/admin/tenants/create"))
            .form([("slug", "admin"), ("name", "Admin")])
            .follow_redirects()
            .await
            .assert_inertia()
            .component("vendor/multi-tenant/Create")
            .equals("errors.slug", "This slug is reserved.");
        assert_eq!(Tenant::query().count().await?, 0);
        Ok(())
    }

    /// The shadcn/ui components the pages use, as an application that has them keeps them.
    const SHADCN: [&str; 6] = ["badge", "button", "dialog", "field", "input", "select"];

    fn base_path(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name)
    }

    fn with_shadcn() -> Application {
        let _ = fs::remove_dir_all(base_path("tenants-ui"));
        configure()
            .with_envs([("APP_BASE_PATH", base_path("tenants-ui").to_string_lossy().into_owned())])
            .create()
    }

    fn shadcn_components(js: &Path, names: &[&str]) -> std::io::Result<()> {
        fs::create_dir_all(js.join("components/ui"))?;
        for name in names {
            fs::write(js.join(format!("components/ui/{name}.tsx")), "export {};")?;
        }
        Ok(())
    }

    #[laravel::test(app = with_shadcn)]
    async fn the_command_writes_the_pages_into_the_application(app: Application) -> laravel::Result<()> {
        let js = base_path("tenants-ui").join("resources/js");
        shadcn_components(&js, &SHADCN)?;

        app.command("multi-tenant:ui").await.assert_successful();

        let page = fs::read_to_string(js.join("pages/vendor/multi-tenant/Index.tsx"))?;
        assert!(page.starts_with("// Generated by laravel-rust-multi-tenant "), "{page}");
        assert_ui_current(&js);

        fs::write(js.join("vendor/multi-tenant/i18n.ts"), "// changed by hand")?;
        let outdated = std::panic::catch_unwind(|| assert_ui_current(&js)).unwrap_err();
        let message = outdated.downcast_ref::<String>().cloned().unwrap_or_default();
        assert!(message.ends_with("Run `laravel multi-tenant:ui`."), "{message}");
        Ok(())
    }
}
