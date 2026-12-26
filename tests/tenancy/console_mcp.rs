//! The console's tools for MCP clients: for the same people as the pages, through the same functions, and asking for
//! the right before they read a single argument.

use std::sync::Arc;

use laravel::db;
use laravel::foundation::ApplicationBuilder;
use laravel::model::update;
use laravel::queue;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use laravel_rust_api_tokens::{Abilities, Ability, ApiTokensServiceProvider, HasApiTokens, USER, text};
use laravel_rust_mcp_access::{
    ARGUMENT_UNKNOWN, Access, Agent, Caller, McpAccessServiceProvider, McpArea, McpEntrance, McpHolder, NewToken,
    Notice, Reach, Tool, issue,
};
use laravel_rust_multi_tenant::mcp::{TenantHolder, tools};
use laravel_rust_multi_tenant::{DeleteTenant, ProvisionTenant, Tenant, TenantDomain, TenantStatus, run};
use serde_json::Value;

use crate::common::{CENTRAL, TestTenant, tenant_row};
use crate::console::{self, CONFLICTING, User, beta_of, noted, saw_a_token, status_of};

const NOT_FOUND: &str = "[mcp-access.not_found] Not found.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Operations;

impl McpArea for Operations {
    const ALL: &'static [Self] = &[Operations];

    fn ability(self) -> Ability {
        const OPERATIONS: Ability = Ability::new("operations", text!("Operations")).preselected();
        OPERATIONS
    }
}

impl HasApiTokens for User {
    type Key = i64;

    async fn find_token_holder(kind: &str, id: i64) -> laravel::Result<Option<Self>> {
        if kind != USER {
            return Ok(None);
        }
        User::query().find(id).await
    }

    fn token_holder_id(&self) -> i64 {
        self.id
    }

    fn may_use_tokens(&self) -> impl Future<Output = laravel::Result<bool>> + Send {
        std::future::ready(Ok(true))
    }

    fn may_grant(&self, _: &Ability) -> impl Future<Output = laravel::Result<bool>> + Send {
        std::future::ready(Ok(true))
    }
}

impl McpHolder for User {
    type Area = Operations;

    fn holder_name(&self) -> String {
        self.name.clone()
    }

    fn may_use_mcp(&self) -> impl Future<Output = laravel::Result<bool>> + Send {
        std::future::ready(Ok(true))
    }

    // Every token holder reaches the area, so that the tools alone keep out whoever may not use them.
    fn may_reach(&self, _: Operations, _: Reach<'_>) -> impl Future<Output = laravel::Result<bool>> + Send {
        std::future::ready(Ok(true))
    }

    fn translate(&self, notice: Notice) -> String {
        format!("[{}] {}", notice.key(), notice.english())
    }
}

/// Robot stands for a holder who is no person, such as a service account.
impl TenantHolder for User {
    type Operator = User;

    fn tenant_operator(&self) -> Option<&User> {
        (self.name != "Robot").then_some(self)
    }
}

fn configure() -> ApplicationBuilder {
    console::configure()
        .with_providers(|providers| {
            providers.add(
                ApiTokensServiceProvider::new::<User>()
                    .prefix("ten")
                    .abilities(Abilities::new(laravel_rust_mcp_access::abilities::<Operations>())),
            );
            providers.add(McpAccessServiceProvider::new(tools::<User>(Operations)));
        })
        .with_routing(|routing, _| {
            routing.api(laravel_rust_mcp_access::routes::<User>).api_prefix("");
        })
}

fn create() -> Application {
    configure().create()
}

async fn token(user: &User) -> laravel::Result<String> {
    let new = NewToken {
        name: "Laptop".to_owned(),
        access: Access::ReadWrite,
        areas: vec![Operations],
        expires_in_days: None,
    };
    Ok(issue(user, new).await?.plain_text_token.expose().to_owned())
}

async fn rpc(app: &Application, token: &str, method: &str, params: Value) -> TestResponse {
    app.post("/mcp")
        .header("authorization", format!("Bearer {token}"))
        .header("mcp-protocol-version", "2025-11-25")
        .json(json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }))
        .await
}

/// The result of calling `tool` with `arguments`.
async fn call(app: &Application, token: &str, tool: &str, arguments: Value) -> Value {
    let response = rpc(
        app,
        token,
        "tools/call",
        json!({ "name": tool, "arguments": arguments }),
    )
    .await;
    response.assert_ok();
    response.json()["result"].take()
}

/// Every tool, with arguments it would act on and with arguments it would refuse.
fn every_tool(tenant: i64, domain: i64) -> Vec<(&'static str, Value)> {
    vec![
        ("tenants_list", json!({})),
        ("tenants_list", json!({ "status": "gone", "page": 0 })),
        ("tenant_show", json!({ "tenant": tenant })),
        ("tenant_show", json!({})),
        ("tenant_create", json!({ "slug": "globex", "name": "Globex" })),
        ("tenant_create", json!({})),
        ("tenant_suspend", json!({ "tenant": tenant })),
        ("tenant_suspend", json!({ "tenant": "x" })),
        ("tenant_activate", json!({ "tenant": tenant })),
        ("tenant_delete", json!({ "tenant": tenant, "confirmation": "acme" })),
        ("tenant_delete", json!({ "tenant": tenant })),
        (
            "tenant_domain_add",
            json!({ "tenant": tenant, "host": "shop.acme.test" }),
        ),
        ("tenant_domain_add", json!({ "tenant": tenant, "host": "10.0.0.1" })),
        ("tenant_domain_remove", json!({ "tenant": tenant, "domain": domain })),
        ("tenant_domain_primary", json!({ "tenant": tenant, "domain": domain })),
        ("tenant_domain_check", json!({ "tenant": tenant, "domain": domain })),
        ("tenant_domain_check", json!({ "tenant": tenant })),
        (
            "tenant_setting_change",
            json!({ "tenant": tenant, "setting": "beta", "value": "on" }),
        ),
        ("tenant_setting_change", json!({ "tenant": tenant })),
    ]
}

/// The console in an application whose language is German.
fn in_german() -> Application {
    configure().with_env("APP_LOCALE", "de").create()
}

#[laravel::test(app = in_german)]
async fn the_tools_speak_the_language_of_the_application(app: Application) -> laravel::Result<()> {
    let token = token(&User::operator().await?).await?;

    let listed = rpc(&app, &token, "tools/list", json!({})).await.json();
    let tools = listed["result"]["tools"].as_array().cloned().unwrap_or_default();
    let activate = tools.iter().find(|tool| tool["name"] == json!("tenant_activate"));
    assert_eq!(
        activate.map(|tool| &tool["description"]),
        Some(&json!("Lässt einen gesperrten Mandanten wieder antworten."))
    );

    let refused = call(
        &app,
        &token,
        "tenant_create",
        json!({ "slug": "admin", "name": "Admin" }),
    )
    .await;
    assert_eq!(
        refused["structuredContent"]["errors"]["slug"][0],
        json!("Dieses Kürzel ist reserviert.")
    );

    // The sentence around the name is the framework's, which an application translates for all its forms.
    let acme = tenant_row("acme", TenantStatus::Suspended).await;
    let unnamed = call(&app, &token, "tenant_setting_change", json!({ "tenant": acme.id })).await;
    assert_eq!(
        unnamed["structuredContent"]["errors"]["setting"][0],
        json!("The Einstellung field is required.")
    );

    let unknown = call(
        &app,
        &token,
        "tenant_show",
        json!({ "tenant": acme.id, "surplus": true }),
    )
    .await;
    assert_eq!(
        unknown["structuredContent"]["errors"]["surplus"][0],
        json!("Dieses Feld kennt das Werkzeug nicht.")
    );
    Ok(())
}

#[laravel::test(app = create)]
async fn someone_who_doesnt_look_after_the_tenants_finds_nothing_before_their_arguments_are_read(
    app: Application,
) -> laravel::Result<()> {
    let bob = User::member().await?;
    let mut robot = User::operator().await?;
    update!(robot {
        name: "Robot",
        email: "robot@example.com"
    })
    .await?;
    let acme = tenant_row("acme", TenantStatus::Suspended).await;
    let domain = crate::console::custom_domain(&acme, "www.acme.test", false).await;
    let queue = queue::fake();

    for holder in [&bob, &robot] {
        let token = token(holder).await?;
        for (tool, mut arguments) in every_tool(acme.id, domain.id) {
            let refused = call(&app, &token, tool, arguments.clone()).await;
            assert_eq!(refused["isError"], json!(true), "{tool} {arguments}");
            assert_eq!(refused["content"][0]["text"], json!(NOT_FOUND), "{tool} {arguments}");

            arguments["surplus"] = json!(true);
            let refused = call(&app, &token, tool, arguments.clone()).await;
            assert_eq!(refused["content"][0]["text"], json!(NOT_FOUND), "{tool} {arguments}");
        }
    }

    assert_eq!(Tenant::query().count().await?, 1);
    assert_eq!(status_of(acme.id).await, TenantStatus::Suspended);
    queue.assert_nothing_pushed();
    assert_eq!(noted().await, []);
    assert!(!beta_of("acme"));
    Ok(())
}

#[laravel::test(app = create)]
async fn a_tenant_that_isnt_there_is_not_found_whatever_came_with_it(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;
    let token = token(&ada).await?;

    for (tool, arguments) in every_tool(999_999, 1) {
        if tool == "tenants_list" || tool == "tenant_create" || arguments.get("tenant").is_none_or(|id| !id.is_i64()) {
            continue;
        }
        let missing = call(&app, &token, tool, arguments.clone()).await;
        assert_eq!(missing["content"][0]["text"], json!(NOT_FOUND), "{tool} {arguments}");
    }
    Ok(())
}

#[laravel::test(app = create)]
async fn invalid_arguments_are_named_by_their_field(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;
    let token = token(&ada).await?;
    let acme = tenant_row("acme", TenantStatus::Active).await;
    let tenant = acme.id;

    for (tool, arguments, field) in [
        ("tenant_show", json!({}), "tenant"),
        ("tenant_suspend", json!({ "tenant": 0 }), "tenant"),
        ("tenant_create", json!({ "name": "Globex" }), "slug"),
        ("tenant_create", json!({ "slug": "admin", "name": "Admin" }), "slug"),
        (
            "tenant_create",
            json!({ "slug": "globex", "name": "Glo\u{0}bex" }),
            "name",
        ),
        (
            "tenant_create",
            json!({ "slug": "globex", "name": "Globex \u{202E}HbmG" }),
            "name",
        ),
        (
            "tenant_create",
            json!({ "slug": "globex", "name": "Globex\u{E0049}\u{E0047}" }),
            "name",
        ),
        (
            "tenant_create",
            json!({ "slug": "globex", "name": "\u{845B}\u{E0100}\u{57CE}" }),
            "name",
        ),
        ("tenant_delete", json!({ "tenant": tenant }), "confirmation"),
        (
            "tenant_domain_add",
            json!({ "tenant": tenant, "host": "10.0.0.1" }),
            "host",
        ),
        ("tenant_domain_check", json!({ "tenant": tenant }), "domain"),
        (
            "tenant_setting_change",
            json!({ "tenant": tenant, "setting": "beta" }),
            "value",
        ),
        ("tenants_list", json!({ "search": "x".repeat(101) }), "search"),
    ] {
        let invalid = call(&app, &token, tool, arguments).await;
        assert_eq!(invalid["isError"], json!(true), "{tool}");
        assert!(
            invalid["structuredContent"]["errors"][field][0].is_string(),
            "{tool}: {invalid}"
        );
    }

    assert_eq!(Tenant::query().count().await?, 1);
    assert_eq!(noted().await, []);
    Ok(())
}

#[laravel::test(app = create)]
async fn a_field_no_tool_takes_is_refused_by_name_and_changes_nothing(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;
    let token = token(&ada).await?;
    // Each tool would do its work without the field: acme may be activated or deleted, its proven domain made primary
    // or removed, and initech suspended. What they did is rolled back.
    let acme = tenant_row("acme", TenantStatus::Suspended).await;
    let initech = tenant_row("initech", TenantStatus::Active).await;
    let domain = crate::console::custom_domain(&acme, "www.acme.test", true).await;
    let domains = TenantDomain::query().count().await?;
    let queue = queue::fake();

    let mut called = Vec::new();
    for (tool, mut arguments) in every_tool(acme.id, domain.id) {
        if called.contains(&tool) {
            continue;
        }
        called.push(tool);
        if tool == "tenant_suspend" {
            arguments["tenant"] = json!(initech.id);
        }
        arguments["surplus"] = json!(true);
        let refused = call(&app, &token, tool, arguments.clone()).await;
        assert_eq!(refused["isError"], json!(true), "{tool} {arguments}");
        assert_eq!(
            refused["structuredContent"]["errors"],
            json!({ "surplus": [ARGUMENT_UNKNOWN] }),
            "{tool}: {refused}"
        );
    }
    let listed = rpc(&app, &token, "tools/list", json!({})).await.json();
    let tools = listed["result"]["tools"].as_array().cloned().unwrap_or_default();
    assert_eq!(called.len(), tools.len(), "every tool was called");
    assert!(
        tools
            .iter()
            .all(|tool| tool["inputSchema"]["additionalProperties"] == json!(false)),
        "{listed}"
    );

    assert_eq!(Tenant::query().count().await?, 2);
    assert_eq!(status_of(acme.id).await, TenantStatus::Suspended);
    assert_eq!(status_of(initech.id).await, TenantStatus::Active);
    assert_eq!(TenantDomain::query().count().await?, domains);
    assert!(
        !TenantDomain::find_or_fail(domain.id).await?.is_primary,
        "the proven domain isn't made primary"
    );
    queue.assert_nothing_pushed();
    assert_eq!(noted().await, []);

    // Without the field, the same calls do their work.
    let made_primary = call(
        &app,
        &token,
        "tenant_domain_primary",
        json!({ "tenant": acme.id, "domain": domain.id }),
    )
    .await;
    assert_eq!(made_primary["isError"], json!(false), "{made_primary}");
    assert!(TenantDomain::find_or_fail(domain.id).await?.is_primary);
    let activated = call(&app, &token, "tenant_activate", json!({ "tenant": acme.id })).await;
    assert_eq!(activated["isError"], json!(false), "{activated}");
    assert_eq!(status_of(acme.id).await, TenantStatus::Active);

    Ok(())
}

#[laravel::test(app = create)]
async fn the_tools_do_what_the_pages_do(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;
    let token = token(&ada).await?;
    let acme = tenant_row("acme", TenantStatus::Active).await;
    let queue = queue::fake();

    let listed = call(&app, &token, "tenants_list", json!({ "search": "acm" })).await;
    assert_eq!(listed["isError"], json!(false), "{listed}");
    assert_eq!(listed["structuredContent"]["data"][0]["slug"], json!("acme"));

    let created = call(
        &app,
        &token,
        "tenant_create",
        json!({ "slug": "globex", "name": "Globex" }),
    )
    .await;
    assert_eq!(
        created["structuredContent"]["tenant"]["status"],
        json!("provisioning"),
        "{created}"
    );
    queue.assert_pushed::<ProvisionTenant>();

    // An active tenant isn't deleted, through the tools no more than through the pages.
    let refused = call(
        &app,
        &token,
        "tenant_delete",
        json!({ "tenant": acme.id, "confirmation": "acme" }),
    )
    .await;
    assert_eq!(
        refused["structuredContent"]["errors"]["tenant"][0],
        json!("tenant `acme` is deleted only once it is suspended"),
        "{refused}"
    );
    assert_eq!(status_of(acme.id).await, TenantStatus::Active);
    queue.assert_not_pushed::<DeleteTenant>();

    let suspended = call(&app, &token, "tenant_suspend", json!({ "tenant": acme.id })).await;
    assert_eq!(suspended["structuredContent"]["tenant"]["status"], json!("suspended"));

    let wrong = call(
        &app,
        &token,
        "tenant_delete",
        json!({ "tenant": acme.id, "confirmation": "acm" }),
    )
    .await;
    assert!(
        wrong["structuredContent"]["errors"]["confirmation"][0].is_string(),
        "{wrong}"
    );
    assert_eq!(status_of(acme.id).await, TenantStatus::Suspended);

    let deleted = call(
        &app,
        &token,
        "tenant_delete",
        json!({ "tenant": acme.id, "confirmation": "acme" }),
    )
    .await;
    assert_eq!(deleted["structuredContent"], json!({ "queued": true }));
    assert_eq!(status_of(acme.id).await, TenantStatus::Deleting);
    let id = acme.id;
    queue.assert_pushed_where::<DeleteTenant>(|job| job.tenant_id == id && job.queue() == "tenancy");

    let actions: Vec<_> = noted().await.into_iter().map(|(action, ..)| action).collect();
    assert_eq!(actions, ["tenants.created", "tenants.suspended", "tenants.deleted"]);
    Ok(())
}

/// Has the next change noted fail as the database ends a transaction for a conflict with another, once.
async fn conflict_once() {
    db::query!("CREATE SEQUENCE IF NOT EXISTS conflicts")
        .unprepared()
        .await
        .unwrap();
    db::query!("SELECT setval('conflicts', 1, false)")
        .unprepared()
        .await
        .unwrap();
}

#[laravel::test(app = create)]
async fn a_call_the_database_ends_for_a_conflict_runs_again_without_doing_anything_twice(
    app: Application,
) -> laravel::Result<()> {
    let ada = User::operator().await?;
    let token = token(&ada).await?;
    let acme = tenant_row("acme", TenantStatus::Suspended).await;
    let queue = queue::fake();

    conflict_once().await;
    let created = call(
        &app,
        &token,
        "tenant_create",
        json!({ "slug": "globex", "name": "Globex" }),
    )
    .await;
    conflict_once().await;
    let added = call(
        &app,
        &token,
        "tenant_domain_add",
        json!({ "tenant": acme.id, "host": "shop.acme.example" }),
    )
    .await;
    conflict_once().await;
    let deleted = call(
        &app,
        &token,
        "tenant_delete",
        json!({ "tenant": acme.id, "confirmation": "acme" }),
    )
    .await;

    assert_eq!(created["isError"], json!(false), "{created}");
    assert_eq!(added["isError"], json!(false), "{added}");
    assert_eq!(deleted["structuredContent"], json!({ "queued": true }), "{deleted}");
    assert_eq!(Tenant::query().filter(Tenant::slug.eq("globex")).count().await?, 1);
    assert_eq!(
        laravel_rust_multi_tenant::TenantDomain::query()
            .filter(laravel_rust_multi_tenant::TenantDomain::host.eq("shop.acme.example"))
            .count()
            .await?,
        1
    );
    assert_eq!(status_of(acme.id).await, TenantStatus::Deleting);
    queue.assert_pushed_times::<ProvisionTenant>(1);
    queue.assert_pushed_times::<DeleteTenant>(1);
    let actions: Vec<_> = noted().await.into_iter().map(|(action, ..)| action).collect();
    assert_eq!(actions, ["tenants.created", "tenants.domain_added", "tenants.deleted"]);
    Ok(())
}

#[laravel::test(app = create)]
async fn the_tools_add_domains_and_set_settings_as_the_pages_do(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;
    let token = token(&ada).await?;
    // Still being made: it gets no domain yet.
    let globex = tenant_row("globex", TenantStatus::Provisioning).await;
    let early = call(
        &app,
        &token,
        "tenant_domain_add",
        json!({ "tenant": globex.id, "host": "shop.globex.test" }),
    )
    .await;
    assert!(early["structuredContent"]["errors"]["host"][0].is_string(), "{early}");

    let initech_tenant = TestTenant::at("initech", "initech.example.test", true).await;
    let initech = &initech_tenant.tenant;
    let added = call(
        &app,
        &token,
        "tenant_domain_add",
        json!({ "tenant": initech.id, "host": "shop.initech.test" }),
    )
    .await;
    assert_eq!(
        added["structuredContent"]["proof"]["name"],
        json!("_tenancy.shop.initech.test"),
        "{added}"
    );

    // With a field the tool doesn't take, the tenant's own database, which no rollback reaches, keeps its setting.
    let refused = call(
        &app,
        &token,
        "tenant_setting_change",
        json!({ "tenant": initech.id, "setting": "beta", "value": "on", "surplus": true }),
    )
    .await;
    assert_eq!(
        refused["structuredContent"]["errors"],
        json!({ "surplus": [ARGUMENT_UNKNOWN] }),
        "{refused}"
    );
    assert!(!beta_of("initech"));

    let changed = call(
        &app,
        &token,
        "tenant_setting_change",
        json!({ "tenant": initech.id, "setting": "beta", "value": "on" }),
    )
    .await;
    assert_eq!(
        changed["structuredContent"]["settings"][0]["value"],
        json!("on"),
        "{changed}"
    );
    assert!(beta_of("initech"));
    assert_eq!(
        saw_a_token("initech"),
        Some(false),
        "the work in the tenant's scope doesn't see the token the operator's request came in with"
    );

    let actions: Vec<_> = noted().await.into_iter().map(|(action, ..)| action).collect();
    assert_eq!(actions, ["tenants.domain_added", "tenants.setting_changed"]);
    initech_tenant.drop().await;
    Ok(())
}

/// Each change the pages refuse for the state the tenant or its domain is in, the tools refuse too, named by its field.
#[laravel::test(app = create)]
async fn the_tools_refuse_what_the_state_doesnt_allow_as_the_pages_do(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;
    let token = token(&ada).await?;
    let active = tenant_row("acme", TenantStatus::Active).await;
    let suspended = tenant_row("globex", TenantStatus::Suspended).await;
    let unproven = console::custom_domain(&active, "new.acme.test", false).await;
    let proven = console::custom_domain(&active, "shop.acme.test", true).await;
    let subdomain = TenantDomain::query()
        .filter(TenantDomain::host.eq(format!("acme.{CENTRAL}")))
        .first_or_fail()
        .await?;
    let made_primary = call(
        &app,
        &token,
        "tenant_domain_primary",
        json!({ "tenant": active.id, "domain": proven.id }),
    )
    .await;
    assert_eq!(made_primary["isError"], json!(false), "{made_primary}");
    let settings_tenant = TestTenant::at("hooli", "hooli.example.test", true).await;
    let with_settings = settings_tenant.tenant.id;
    let queue = queue::fake();
    let noted_before = noted().await.len();

    for (tool, arguments, field) in [
        ("tenant_suspend", json!({ "tenant": suspended.id }), "tenant"),
        ("tenant_activate", json!({ "tenant": active.id }), "tenant"),
        (
            "tenant_delete",
            json!({ "tenant": active.id, "confirmation": "acme" }),
            "tenant",
        ),
        (
            "tenant_domain_primary",
            json!({ "tenant": active.id, "domain": unproven.id }),
            "domain",
        ),
        (
            "tenant_domain_remove",
            json!({ "tenant": active.id, "domain": proven.id }),
            "domain",
        ),
        (
            "tenant_domain_remove",
            json!({ "tenant": active.id, "domain": subdomain.id }),
            "domain",
        ),
        (
            "tenant_domain_check",
            json!({ "tenant": active.id, "domain": subdomain.id }),
            "domain",
        ),
        (
            "tenant_setting_change",
            json!({ "tenant": with_settings, "setting": "beta", "value": "maybe" }),
            "value",
        ),
        (
            "tenant_setting_change",
            json!({ "tenant": with_settings, "setting": "gamma", "value": "on" }),
            "value",
        ),
    ] {
        let refused = call(&app, &token, tool, arguments.clone()).await;
        assert_eq!(refused["isError"], json!(true), "{tool} {arguments}");
        assert!(
            refused["structuredContent"]["errors"][field][0].is_string(),
            "{tool} {arguments}: {refused}"
        );
    }

    assert_eq!(status_of(active.id).await, TenantStatus::Active);
    assert_eq!(status_of(suspended.id).await, TenantStatus::Suspended);
    for domain in [&unproven, &proven, &subdomain] {
        assert!(
            TenantDomain::query().find(domain.id).await?.is_some(),
            "{} stays",
            domain.host
        );
    }
    assert_eq!(active.primary_host().await?.as_deref(), Some("shop.acme.test"));
    assert!(!beta_of("hooli"));
    queue.assert_nothing_pushed();
    assert_eq!(noted().await.len(), noted_before, "nothing refused is noted");
    settings_tenant.drop().await;
    Ok(())
}

/// The setting lives in the tenant's database, which the call's transaction doesn't reach: a call that runs again after
/// its tenant's setting was set still notes it.
#[laravel::test(app = create)]
async fn a_setting_set_before_its_call_ran_again_is_still_noted(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;
    let token = token(&ada).await?;
    let conflicting = TestTenant::at(CONFLICTING, "conflicting.example.test", true).await;

    let changed = call(
        &app,
        &token,
        "tenant_setting_change",
        json!({ "tenant": conflicting.tenant.id, "setting": "beta", "value": "on" }),
    )
    .await;

    assert_eq!(changed["isError"], json!(false), "{changed}");
    assert!(beta_of(CONFLICTING));
    let notes: Vec<_> = noted()
        .await
        .into_iter()
        .map(|(action, field, _, new)| (action, field, new))
        .collect();
    assert_eq!(
        notes,
        [(
            "tenants.setting_changed".to_owned(),
            "beta".to_owned(),
            Some("on".to_owned())
        )]
    );
    conflicting.drop().await;
    Ok(())
}

#[laravel::test(app = create)]
async fn the_tools_are_switched_off_in_a_tenants_scope(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;
    let token = token(&ada).await?;
    let acme = tenant_row("acme", TenantStatus::Active).await;

    let listed = rpc(&app, &token, "tools/list", json!({})).await.json();
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert_eq!(names.len(), 11, "{names:?}");
    assert!(names.contains(&"tenant_delete"), "{names:?}");

    for tool in tools::<User>(Operations) {
        assert!(tool.is_switched_on().await?, "{}", tool.name());
        let in_tenant = run(&acme, tool.is_switched_on()).await??;
        assert!(!in_tenant, "{}", tool.name());
    }
    Ok(())
}

/// Agents of a server the application trusts: the `x-agent` header names the account, `read` or `write` the access.
struct Agents;

impl McpEntrance for Agents {
    type Holder = User;

    const NAME: &'static str = "agents";

    fn tools() -> Vec<Arc<dyn Tool<User>>> {
        tools::<User>(Operations)
    }

    async fn caller(request: &Request) -> laravel::Result<Option<Caller<User>>> {
        let header = request.header("x-agent").unwrap_or_default().to_owned();
        let (name, access) = header.split_once(';').unwrap_or((header.as_str(), "write"));
        let access = if access == "read" {
            Access::Read
        } else {
            Access::ReadWrite
        };
        let user = User::query().filter(User::name.eq(name)).first().await?;
        Ok(user.map(|user| Caller::new(user, Agent::new("person"), access)))
    }
}

fn create_with_agents() -> Application {
    console::configure()
        .with_providers(|providers| {
            providers.add(
                ApiTokensServiceProvider::new::<User>()
                    .prefix("ten")
                    .abilities(Abilities::new(laravel_rust_mcp_access::abilities::<Operations>())),
            );
            providers.add(McpAccessServiceProvider::new(tools::<User>(Operations)).entrance::<Agents>());
        })
        .with_routing(|routing, _| {
            routing
                .api(|route| laravel_rust_mcp_access::entrance_routes::<Agents>(route, "/agents/mcp"))
                .api_prefix("");
        })
        .create()
}

async fn call_as_agent(app: &Application, agent: &str, tool: &str, arguments: Value) -> Value {
    let response = app
        .post("/agents/mcp")
        .header("x-agent", agent)
        .header("mcp-protocol-version", "2025-11-25")
        .json(json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": tool, "arguments": arguments },
        }))
        .await;
    response.assert_ok();
    response.json()
}

#[laravel::test(app = create_with_agents)]
async fn an_agent_operates_the_tenants_only_as_far_as_its_person_and_its_entrance_may(
    app: Application,
) -> laravel::Result<()> {
    User::operator().await?;
    User::member().await?;
    let acme = tenant_row("acme", TenantStatus::Active).await;
    let domain = crate::console::custom_domain(&acme, "www.acme.test", false).await;
    let _queue = queue::fake();

    for (tool, arguments) in every_tool(acme.id, domain.id) {
        let refused = call_as_agent(&app, "Bob", tool, arguments.clone()).await;
        assert_eq!(
            refused["result"]["content"][0]["text"],
            json!(NOT_FOUND),
            "{tool} {arguments}"
        );
    }
    let read_only = call_as_agent(&app, "Ada;read", "tenant_suspend", json!({ "tenant": acme.id })).await;
    assert_eq!(
        read_only["error"]["message"],
        json!("Unknown tool: tenant_suspend"),
        "{read_only}"
    );
    assert_eq!(status_of(acme.id).await, TenantStatus::Active);
    assert_eq!(noted().await.len(), 0);

    let done = call_as_agent(&app, "Ada", "tenant_suspend", json!({ "tenant": acme.id })).await;
    assert_eq!(done["result"]["isError"], json!(false), "{done}");
    assert_eq!(status_of(acme.id).await, TenantStatus::Suspended);
    assert_eq!(noted().await.len(), 1);

    Ok(())
}
