//! The console's tools for MCP clients, on laravel-rust-mcp-access: the same as the pages, through the same functions,
//! for the same people.
//!
//! Each tool first asks whether the token's holder looks after the tenants, at one of the application's own hosts, and
//! answers "not found" to anyone who may not before it reads its arguments; then it finds the tenant, and only then
//! reads what to change. In a tenant's process and at a tenant's host the tools are switched off, so a tenant's own
//! tokens never list them.

use std::marker::PhantomData;
use std::sync::Arc;

use laravel::lang;
use laravel::prelude::*;
use laravel::validation::InvalidInput;
use laravel_rust_mcp_access::{
    Called, Effect, McpHolder, McpRequest, SwitchedOn, Tool, arguments, refuse_unknown_arguments,
};
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::operation::{self, NewTenantInput, TenantFilter};
use crate::operator::{TenantOperator, allowed, is_central};
use crate::refusal::Refused;
use crate::{Tenant, TenantStatus};

/// A holder of MCP tokens who may be someone the console asks: the application's user behind a token.
///
/// ```no_run
/// # mod user { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/doctests/operator.rs")); }
/// # use user::User;
/// # #[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum Area { Admin }
/// # impl laravel_rust_mcp_access::McpArea for Area {
/// #     const ALL: &'static [Self] = &[Area::Admin];
/// #     fn ability(self) -> laravel_rust_api_tokens::Ability {
/// #         laravel_rust_api_tokens::Ability::new("admin", laravel_rust_api_tokens::text!("Administration"))
/// #     }
/// # }
/// # pub enum Actor { Person(User), Service(i64) }
/// # impl Actor {
/// #     fn user(&self) -> Option<&User> { if let Actor::Person(user) = self { Some(user) } else { None } }
/// # }
/// # impl laravel_rust_api_tokens::HasApiTokens for Actor {
/// #     type Key = i64;
/// #     async fn find_token_holder(_: &str, _: i64) -> laravel::Result<Option<Self>> { Ok(None) }
/// #     fn token_holder_id(&self) -> i64 { match self { Actor::Person(user) => user.id, Actor::Service(id) => *id } }
/// #     async fn may_use_tokens(&self) -> laravel::Result<bool> { Ok(true) }
/// #     async fn may_grant(&self, _: &laravel_rust_api_tokens::Ability) -> laravel::Result<bool> { Ok(true) }
/// # }
/// # impl laravel_rust_mcp_access::McpHolder for Actor {
/// #     type Area = Area;
/// #     fn holder_name(&self) -> String { String::new() }
/// #     async fn may_use_mcp(&self) -> laravel::Result<bool> { Ok(true) }
/// #     async fn may_reach(&self, _: Area, _: laravel_rust_mcp_access::Reach<'_>) -> laravel::Result<bool> {
/// #         Ok(true)
/// #     }
/// # }
/// use laravel_rust_multi_tenant::mcp::TenantHolder;
///
/// impl TenantHolder for Actor {
///     type Operator = User;
///
///     fn tenant_operator(&self) -> Option<&User> {
///         self.user()
///     }
/// }
/// # fn main() {}
/// ```
pub trait TenantHolder: McpHolder {
    /// The application's user, whom the console asks whether they look after the tenants.
    type Operator: TenantOperator;

    /// The person behind the call; none for a holder who is no person, such as a service account, whom the tools
    /// answer "not found".
    fn tenant_operator(&self) -> Option<&Self::Operator>;
}

/// The console's tools, in `area` of the application.
///
/// `tenants_list`, `tenant_show`, `tenant_create`, `tenant_suspend`, `tenant_activate`, `tenant_delete`,
/// `tenant_domain_add`, `tenant_domain_remove`, `tenant_domain_primary`, `tenant_domain_check` and
/// `tenant_setting_change`. Put them in an area only the people who look after the tenants reach, so that nobody else
/// sees them listed.
#[must_use]
pub fn tools<H: TenantHolder>(area: H::Area) -> Vec<Arc<dyn Tool<H>>> {
    Action::ALL
        .into_iter()
        .map(|action| {
            Arc::new(TenantTool::<H> {
                action,
                area,
                holder: PhantomData,
            }) as Arc<dyn Tool<H>>
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    List,
    Show,
    Create,
    Suspend,
    Activate,
    Delete,
    DomainAdd,
    DomainRemove,
    DomainPrimary,
    DomainCheck,
    SettingChange,
}

impl Action {
    const ALL: [Self; 11] = [
        Self::List,
        Self::Show,
        Self::Create,
        Self::Suspend,
        Self::Activate,
        Self::Delete,
        Self::DomainAdd,
        Self::DomainRemove,
        Self::DomainPrimary,
        Self::DomainCheck,
        Self::SettingChange,
    ];

    const fn name(self) -> &'static str {
        match self {
            Self::List => "tenants_list",
            Self::Show => "tenant_show",
            Self::Create => "tenant_create",
            Self::Suspend => "tenant_suspend",
            Self::Activate => "tenant_activate",
            Self::Delete => "tenant_delete",
            Self::DomainAdd => "tenant_domain_add",
            Self::DomainRemove => "tenant_domain_remove",
            Self::DomainPrimary => "tenant_domain_primary",
            Self::DomainCheck => "tenant_domain_check",
            Self::SettingChange => "tenant_setting_change",
        }
    }

    const fn effect(self) -> Effect {
        match self {
            Self::List | Self::Show => Effect::Reads,
            Self::Create | Self::DomainAdd | Self::DomainCheck => Effect::Creates,
            Self::Suspend | Self::Activate | Self::DomainPrimary | Self::SettingChange => Effect::Updates,
            Self::Delete | Self::DomainRemove => Effect::Deletes,
        }
    }

    /// What it does, in English, which is the key of its translation.
    const fn description(self) -> &'static str {
        match self {
            Self::List => {
                "The tenants, newest first, 25 to a page: each with its slug, name, status (active, suspended, \
                 provisioning while it is made, deleting), why making or deleting it failed, and its primary host. \
                 Narrow it with `search` (a part of the slug or name) and `status`; `page` from 1."
            }
            Self::Show => {
                "One tenant with its domains, the TXT record that proves each customer's domain, and its settings \
                 (`null` while its database doesn't answer)."
            }
            Self::Create => {
                "Starts making a tenant: its subdomain `<slug>.<domain>` now, its database, role, migrations and setup \
                 on the central worker; `tenant_show` says when it is active, or why it failed. `admin` gets the link \
                 to a first password."
            }
            Self::Suspend => "Suspends an active tenant: its hosts answer 503, its database stays as it is.",
            Self::Activate => "Lets a suspended tenant answer again.",
            Self::Delete => {
                "Deletes a suspended tenant, `confirmation` being its slug again: its database is dumped on the \
                 server, then dropped with its role and rows. For a tenant whose making failed, removes what is left."
            }
            Self::DomainAdd => {
                "Adds a customer's own domain to a tenant. It answers once its TXT record, which `tenant_show` names, \
                 proves it."
            }
            Self::DomainRemove => "Removes a customer's domain that isn't the tenant's primary host.",
            Self::DomainPrimary => "Makes a proven domain the tenant's primary host, which its other hosts lead to.",
            Self::DomainCheck => "Looks at a customer's domain's TXT record soon, rather than when it is due.",
            Self::SettingChange => {
                "Sets one of a tenant's settings, as `tenant_show` lists them, to one of its choices."
            }
        }
    }

    fn schema(self) -> Value {
        let tenant = json!({ "type": "integer", "minimum": 1 });
        let domain = json!({ "type": "integer", "minimum": 1 });
        match self {
            Self::List => json!({
                "type": "object",
                "properties": {
                    "search": { "type": "string" },
                    "status": { "type": "string", "enum": ["active", "suspended", "provisioning", "deleting"] },
                    "page": { "type": "integer", "minimum": 1 },
                },
            }),
            Self::Show | Self::Suspend | Self::Activate => json!({
                "type": "object",
                "properties": { "tenant": tenant },
                "required": ["tenant"],
            }),
            Self::Create => json!({
                "type": "object",
                "properties": {
                    "slug": {
                        "type": "string",
                        "maxLength": 30,
                        "description": "a to z, 0 to 9 and `-`; names its subdomain and database, and never changes",
                    },
                    "name": { "type": "string", "maxLength": 255 },
                    "admin": { "type": "string", "format": "email" },
                },
                "required": ["slug", "name"],
            }),
            Self::Delete => json!({
                "type": "object",
                "properties": {
                    "tenant": tenant,
                    "confirmation": { "type": "string", "description": "the tenant's slug" },
                },
                "required": ["tenant", "confirmation"],
            }),
            Self::DomainAdd => json!({
                "type": "object",
                "properties": { "tenant": tenant, "host": { "type": "string", "maxLength": 253 } },
                "required": ["tenant", "host"],
            }),
            Self::DomainRemove | Self::DomainPrimary | Self::DomainCheck => json!({
                "type": "object",
                "properties": { "tenant": tenant, "domain": domain },
                "required": ["tenant", "domain"],
            }),
            Self::SettingChange => json!({
                "type": "object",
                "properties": { "tenant": tenant, "setting": { "type": "string" }, "value": { "type": "string" } },
                "required": ["tenant", "setting", "value"],
            }),
        }
    }

    /// Asks for the right first, then finds the tenant, then reads what to change, then does what the page does.
    async fn run<H: TenantHolder>(self, holder: &H, input: Value) -> laravel::Result<Value> {
        let operator = holder.tenant_operator().or_abort(404)?;
        allowed(operator).await?;
        match self {
            Self::List => {
                let filter: TenantFilter = arguments(input).await?;
                answer(&operation::list(&filter).await?)
            }
            Self::Create => {
                let new: NewTenantInput = arguments(input).await?;
                let tenant = operation::create(operator, new).await?.map_err(Refused::into_invalid)?;
                answer(&operation::show(operator, tenant).await?)
            }
            _ => {
                let tenant = chosen(&input).await?;
                self.on(operator, tenant, input)
                    .await
                    .map_err(|error| self.not_possible(error))
            }
        }
    }

    /// A change the tenant isn't in a state for, such as deleting one that is active: named by the field it is about,
    /// with the reason, rather than answered as a failure of the server.
    fn not_possible(self, error: laravel::Error) -> laravel::Error {
        if error.status() != StatusCode::UNPROCESSABLE_ENTITY || error.downcast_ref::<InvalidInput>().is_some() {
            return error;
        }
        let field = match self {
            Self::DomainAdd => "host",
            Self::DomainRemove | Self::DomainPrimary | Self::DomainCheck => "domain",
            Self::SettingChange => "value",
            _ => "tenant",
        };
        let mut errors = InvalidInput::new();
        errors.add(field, error.to_string());
        errors.into()
    }

    /// What the tool does to `tenant`.
    async fn on<U: TenantOperator>(self, operator: &U, tenant: Tenant, input: Value) -> laravel::Result<Value> {
        match self {
            Self::Show => answer(&Box::pin(operation::show(operator, tenant)).await?),
            Self::Suspend => {
                Box::pin(operation::change_status(
                    operator,
                    &tenant,
                    TenantStatus::Active,
                    TenantStatus::Suspended,
                ))
                .await?;
                answer(&Box::pin(operation::show(operator, operation::find(tenant.id).await?)).await?)
            }
            Self::Activate => {
                Box::pin(operation::change_status(
                    operator,
                    &tenant,
                    TenantStatus::Suspended,
                    TenantStatus::Active,
                ))
                .await?;
                answer(&Box::pin(operation::show(operator, operation::find(tenant.id).await?)).await?)
            }
            Self::Delete => {
                let confirmed: Confirmed = arguments(input).await?;
                Box::pin(operation::destroy(
                    operator,
                    &tenant,
                    confirmed.confirmation.as_deref().unwrap_or_default(),
                ))
                .await?
                .map_err(Refused::into_invalid)?;
                answer(&json!({ "queued": true }))
            }
            Self::DomainAdd => {
                let added: Host = arguments(input).await?;
                let domain = Box::pin(operation::add_domain(
                    operator,
                    &tenant,
                    added.host.as_deref().unwrap_or_default(),
                ))
                .await?
                .map_err(Refused::into_invalid)?;
                answer(&operation::ShownDomain::of(domain))
            }
            Self::DomainRemove | Self::DomainPrimary | Self::DomainCheck => {
                let chosen: Domain = arguments(input).await?;
                let domain = operation::domain_of(&tenant, chosen.domain.unwrap_or_default()).await?;
                match self {
                    Self::DomainRemove => Box::pin(operation::remove_domain(operator, &tenant, &domain)).await?,
                    Self::DomainPrimary => Box::pin(operation::make_primary(operator, &tenant, &domain)).await?,
                    _ => Box::pin(operation::check_domain(&domain)).await?,
                }
                answer(&Box::pin(operation::show(operator, operation::find(tenant.id).await?)).await?)
            }
            Self::SettingChange => {
                let changed: Setting = arguments(input).await?;
                // The setting lives in the tenant's database, which the call's transaction doesn't roll back.
                refuse_unknown_arguments()?;
                Box::pin(operation::change_setting(
                    operator,
                    &tenant,
                    changed.setting.as_deref().unwrap_or_default(),
                    changed.value.as_deref().unwrap_or_default(),
                ))
                .await?;
                answer(&Box::pin(operation::show(operator, operation::find(tenant.id).await?)).await?)
            }
            Self::List | Self::Create => Err(laravel::abort(404)),
        }
    }
}

struct TenantTool<H: McpHolder> {
    action: Action,
    area: H::Area,
    holder: PhantomData<fn() -> H>,
}

impl<H: TenantHolder> Tool<H> for TenantTool<H> {
    fn name(&self) -> &'static str {
        self.action.name()
    }

    fn area(&self) -> H::Area {
        self.area
    }

    fn effect(&self) -> Effect {
        self.action.effect()
    }

    fn description(&self, _: &H) -> String {
        lang::get!(self.action.description())
    }

    fn input_schema(&self) -> Map<String, Value> {
        match self.action.schema() {
            // It names every field the tool takes, and the server refuses a call with any other.
            Value::Object(mut schema) => {
                schema.insert("additionalProperties".to_owned(), Value::Bool(false));
                schema
            }
            _ => Map::new(),
        }
    }

    fn call<'a>(&'a self, user: &'a H, arguments: Value, _: &'a McpRequest) -> Called<'a> {
        Box::pin(self.action.run(user, arguments))
    }

    fn is_switched_on(&self) -> SwitchedOn<'_> {
        Box::pin(is_central())
    }
}

/// The tenant a tool works on, found before what to change is read: an unknown one is not found, whatever came with
/// it.
async fn chosen(input: &Value) -> laravel::Result<Tenant> {
    let chosen: Chosen = arguments(input.clone()).await?;
    operation::find(chosen.tenant.unwrap_or_default()).await
}

/// Which tenant.
#[laravel::input]
struct Chosen {
    #[validate(required, min_value(1), label = "tenant's id")]
    tenant: Option<i64>,
}

/// Which of the tenant's domains.
#[laravel::input]
struct Domain {
    #[validate(required, min_value(1), label = "domain's id")]
    domain: Option<i64>,
}

/// A customer's domain to add.
#[laravel::input]
struct Host {
    #[validate(required, max_length(253), label = "customer's domain")]
    host: Option<String>,
}

/// The slug again, to delete.
#[laravel::input]
struct Confirmed {
    #[validate(required, max_length(63), label = "slug to confirm")]
    confirmation: Option<String>,
}

/// A setting and its new value.
#[laravel::input]
struct Setting {
    #[validate(required, max_length(255), label = "tenant setting")]
    setting: Option<String>,
    #[validate(required, max_length(255), label = "setting's value")]
    value: Option<String>,
}

fn answer(value: &impl Serialize) -> laravel::Result<Value> {
    Ok(serde_json::to_value(value)?)
}
