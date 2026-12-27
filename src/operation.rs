//! What the console does, the same for its pages and its MCP tools: each asks
//! [`allowed`](crate::operator::allowed) first, where it is called.

use laravel::db;
use laravel::pagination::Paginator;
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::Serialize;

use crate::deletion::delete_queued;
use crate::domains::{CheckDomain, PROOF_LABEL};
use crate::operator::{TenantAction, TenantChange, TenantOperator, TenantSetting};
use crate::provision::{discard_queued, queue};
use crate::refusal::{Refusal, Refused};
use crate::scope::central;
use crate::{DomainKind, NewTenant, Tenant, TenantDomain, TenantStatus, run};

/// Tenants on one page of the list.
pub(crate) const PER_PAGE: u64 = 25;

/// What the console's list of tenants is narrowed to, as the URL's query or a tool's arguments ask.
#[laravel::query]
#[derive(Debug, Default, Clone)]
pub struct TenantFilter {
    /// Only the tenants whose slug or name holds this.
    #[validate(max_length(100))]
    pub search: Option<String>,
    /// Only the tenants with this status.
    pub status: Option<TenantStatus>,
    /// The page, from 1.
    #[validate(min_value(1))]
    pub page: Option<u64>,
}

/// The filters of the list as the server understood them, for the page to show.
#[cfg(feature = "ui")]
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS), ts(rename = "TenantFilterShown"))]
pub(crate) struct Understood {
    pub(crate) search: Option<String>,
    pub(crate) status: Option<TenantStatus>,
}

#[cfg(feature = "ui")]
impl TenantFilter {
    pub(crate) fn understood(&self) -> Understood {
        Understood {
            search: self.search.clone(),
            status: self.status,
        }
    }
}

/// A tenant as the list shows it.
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS), ts(rename = "TenantListed"))]
pub(crate) struct Listed {
    pub(crate) id: i64,
    pub(crate) slug: String,
    pub(crate) name: String,
    pub(crate) status: TenantStatus,
    /// Why making or deleting it failed.
    pub(crate) failure: Option<String>,
    /// Its primary verified host.
    pub(crate) host: Option<String>,
    #[cfg_attr(feature = "typescript", ts(type = "string | null"))]
    pub(crate) created_at: Option<Timestamp>,
}

impl Listed {
    fn of(tenant: Tenant, host: Option<String>) -> Self {
        Self {
            id: tenant.id,
            slug: tenant.slug,
            name: tenant.name,
            status: tenant.status,
            failure: tenant.failure,
            host,
            created_at: tenant.created_at,
        }
    }
}

/// One page of the tenants, newest first, as `filter` narrows them; one query for the page and one for the count.
pub(crate) async fn list(filter: &TenantFilter) -> laravel::Result<Paginator<Listed>> {
    let filter = filter.clone();
    central(async move {
        let mut query = Tenant::query()
            .with_max(
                Tenant::domains.query(|domains| {
                    domains.filter(TenantDomain::is_primary.eq(true) & !TenantDomain::verified_at.is_null())
                }),
                TenantDomain::host,
            )
            .order_by(Tenant::id.desc());
        if let Some(search) = filter
            .search
            .as_deref()
            .map(str::trim)
            .filter(|search| !search.is_empty())
        {
            query = query.filter(Tenant::slug.contains(search) | Tenant::name.contains(search));
        }
        if let Some(status) = filter.status {
            query = query.filter(Tenant::status.eq(status));
        }
        let page = query.paginate(PER_PAGE).page(filter.page.unwrap_or(1).max(1)).await?;
        Ok(page.map(|tenant| {
            let host = tenant.domains.max(TenantDomain::host);
            Listed::of(tenant, host)
        }))
    })
    .await
}

/// A domain as the console shows it, with the record that proves a customer's own.
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS), ts(rename = "TenantDomainShown"))]
pub(crate) struct ShownDomain {
    pub(crate) id: i64,
    pub(crate) host: String,
    pub(crate) kind: DomainKind,
    pub(crate) is_primary: bool,
    #[cfg_attr(feature = "typescript", ts(type = "string | null"))]
    pub(crate) verified_at: Option<Timestamp>,
    #[cfg_attr(feature = "typescript", ts(type = "string | null"))]
    pub(crate) last_checked_at: Option<Timestamp>,
    #[cfg_attr(feature = "typescript", ts(type = "string | null"))]
    pub(crate) missing_since: Option<Timestamp>,
    #[cfg_attr(feature = "typescript", ts(type = "string | null"))]
    pub(crate) lapsed_at: Option<Timestamp>,
    /// The TXT record a customer's domain shows to prove it is the tenant's: its name and value.
    pub(crate) proof: Option<Proof>,
}

/// A TXT record: where it goes, and what it holds.
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS), ts(rename = "TenantDomainProof"))]
pub(crate) struct Proof {
    pub(crate) name: String,
    pub(crate) value: String,
}

impl ShownDomain {
    pub(crate) fn of(domain: TenantDomain) -> Self {
        let proof = domain.verification_token.clone().map(|value| Proof {
            name: format!("{PROOF_LABEL}.{}", domain.host),
            value,
        });
        Self {
            id: domain.id,
            host: domain.host,
            kind: domain.kind,
            is_primary: domain.is_primary,
            verified_at: domain.verified_at,
            last_checked_at: domain.last_checked_at,
            missing_since: domain.missing_since,
            lapsed_at: domain.lapsed_at,
            proof,
        }
    }
}

/// A tenant with its domains and settings.
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS), ts(rename = "TenantShown"))]
pub(crate) struct Shown {
    pub(crate) tenant: Listed,
    /// Its database, and the role that opens it.
    pub(crate) database: String,
    pub(crate) domains: Vec<ShownDomain>,
    /// Its settings, read in its scope; none while it is made or deleted, and `null` while its database doesn't
    /// answer, so the rest of the page still shows, such as to suspend or delete it.
    pub(crate) settings: Option<Vec<TenantSetting>>,
}

/// The tenant `id`, from the central database; `404` when there is none.
pub(crate) async fn find(id: i64) -> laravel::Result<Tenant> {
    Tenant::find_central(id).await?.ok_or_else(|| laravel::abort(404))
}

/// The tenant's domain `id`; `404` when it isn't one of the tenant's.
pub(crate) async fn domain_of(tenant: &Tenant, id: i64) -> laravel::Result<TenantDomain> {
    let tenant_id = tenant.id;
    central(async move {
        TenantDomain::query()
            .filter(TenantDomain::id.eq(id) & TenantDomain::tenant_id.eq(tenant_id))
            .first()
            .await
    })
    .await?
    .ok_or_else(|| laravel::abort(404))
}

/// The tenant with its domains, primary first, and its settings.
pub(crate) async fn show<U: TenantOperator>(operator: &U, tenant: Tenant) -> laravel::Result<Shown> {
    let tenant_id = tenant.id;
    let domains = central(async move {
        TenantDomain::query()
            .filter(TenantDomain::tenant_id.eq(tenant_id))
            .order_by(TenantDomain::is_primary.desc())
            .order_by(TenantDomain::id.asc())
            .get()
            .await
    })
    .await?;
    let settings = match settings_of(operator, &tenant).await {
        Ok(settings) => Some(settings),
        Err(error) => {
            laravel::report(error.context(format!("the settings of tenant `{}` can't be read", tenant.slug)));
            None
        }
    };
    let host = domains
        .iter()
        .find(|domain| domain.is_primary && domain.verified_at.is_some())
        .map(|domain| domain.host.clone());
    Ok(Shown {
        database: tenant.database.clone(),
        tenant: Listed::of(tenant, host),
        domains: domains.into_iter().map(ShownDomain::of).collect(),
        settings,
    })
}

/// The tenant's settings, read in its scope while it has a database to read them from.
async fn settings_of<U: TenantOperator>(operator: &U, tenant: &Tenant) -> laravel::Result<Vec<TenantSetting>> {
    match tenant.status {
        // Called, not only awaited, in the tenant's scope: what the application reads before its first `.await` is the
        // tenant's too.
        TenantStatus::Active | TenantStatus::Suspended => {
            run(tenant, async { operator.tenant_settings().await }).await?
        }
        TenantStatus::Provisioning | TenantStatus::Deleting => Ok(Vec::new()),
    }
}

/// What a new tenant is made from, as a form or a client sends it.
#[laravel::input]
#[derive(Debug)]
#[validate(authenticated)]
pub struct NewTenantInput {
    #[validate(required, max_length(63), label = "tenant slug")]
    slug: Option<String>,
    #[validate(required, max_length(255), label = "tenant name")]
    name: Option<String>,
    #[validate(max_length(254), label = "administrator's address")]
    admin: Option<String>,
}

/// Makes a change on the central connection and has it noted in the same transaction: when either fails, neither is
/// kept, and the jobs the change queued are never pushed.
async fn noting<T: Send>(change: impl Future<Output = laravel::Result<T>> + Send) -> laravel::Result<T> {
    // Boxed at each layer, as the calls inside: a debug build's request stays within the 2 MiB of a thread's stack.
    Box::pin(central(Box::pin(db::transaction(async |_| Box::pin(change).await)))).await
}

/// Starts making a tenant; why something entered can't be taken, for the form.
pub(crate) async fn create<U: TenantOperator>(
    operator: &U,
    input: NewTenantInput,
) -> laravel::Result<Result<Tenant, Refused>> {
    let mut new = NewTenant::new(input.slug.unwrap_or_default(), input.name.unwrap_or_default());
    if let Some(admin) = input.admin.filter(|admin| !admin.trim().is_empty()) {
        new = new.admin(admin.trim());
    }
    Box::pin(noting(async {
        let queued = Box::pin(queue(new)).await?;
        if let Ok(tenant) = &queued {
            operator
                .noted(TenantChange::of(
                    tenant,
                    TenantAction::Created,
                    "status",
                    None,
                    Some("provisioning"),
                ))
                .await?;
        }
        Ok(queued)
    }))
    .await
}

/// Moves the tenant from `from` to `to`; `422` when it isn't `from`.
pub(crate) async fn change_status<U: TenantOperator>(
    operator: &U,
    tenant: &Tenant,
    from: TenantStatus,
    to: TenantStatus,
) -> laravel::Result<()> {
    let (id, was, now) = (tenant.id, from.name(), to.name());
    let action = match to {
        TenantStatus::Suspended => TenantAction::Suspended,
        _ => TenantAction::Activated,
    };
    noting(async {
        let changed =
            db::query!("UPDATE tenants SET status = {now}, updated_at = now() WHERE id = {id} AND status = {was}")
                .update()
                .await?;
        laravel::abort_unless(changed == 1, 422)?;
        operator
            .noted(TenantChange::of(tenant, action, "status", Some(was), Some(now)))
            .await
    })
    .await
}

/// Starts deleting a suspended tenant, or removing what a failed making left of one; `confirmation` is its slug. What
/// it started, by the tenant's status as it is now: its row stays locked until the change and its note commit, so
/// neither is decided on a status that changed since the tenant was read.
pub(crate) async fn destroy<U: TenantOperator>(
    operator: &U,
    tenant: &Tenant,
    confirmation: &str,
) -> laravel::Result<Result<TenantAction, Refused>> {
    if confirmation.trim() != tenant.slug {
        return Ok(Err(Refused::new(Refusal::Confirmation, tenant.slug.as_str())));
    }
    let id = tenant.id;
    let action = noting(async {
        let tenant = Tenant::query()
            .filter(Tenant::id.eq(id))
            .lock_for_update()
            .first()
            .await?
            .ok_or_else(|| laravel::abort(404))?;
        let action = match tenant.status {
            TenantStatus::Active => {
                return Err(laravel::abort_with(
                    422,
                    format!("tenant `{}` is deleted only once it is suspended", tenant.slug),
                ));
            }
            TenantStatus::Provisioning => {
                discard_queued(&tenant).await?;
                TenantAction::Discarded
            }
            TenantStatus::Suspended | TenantStatus::Deleting => {
                delete_queued(&tenant, &tenant.slug).await?;
                TenantAction::Deleted
            }
        };
        operator
            .noted(TenantChange::of(
                &tenant,
                action,
                "status",
                Some(tenant.status.name()),
                None,
            ))
            .await?;
        Ok(action)
    })
    .await?;
    Ok(Ok(action))
}

/// Adds a customer's domain to prove; why the name can't be taken, for the form.
pub(crate) async fn add_domain<U: TenantOperator>(
    operator: &U,
    tenant: &Tenant,
    host: &str,
) -> laravel::Result<Result<TenantDomain, Refused>> {
    noting(async {
        let claimed = Box::pin(tenant.claim(host)).await?;
        if let Ok(domain) = &claimed {
            operator
                .noted(TenantChange::of(
                    tenant,
                    TenantAction::DomainAdded,
                    "domain",
                    None,
                    Some(&domain.host),
                ))
                .await?;
        }
        Ok(claimed)
    })
    .await
}

/// Removes a customer's domain.
pub(crate) async fn remove_domain<U: TenantOperator>(
    operator: &U,
    tenant: &Tenant,
    domain: &TenantDomain,
) -> laravel::Result<()> {
    noting(async {
        Box::pin(domain.remove()).await?;
        operator
            .noted(TenantChange::of(
                tenant,
                TenantAction::DomainRemoved,
                "domain",
                Some(&domain.host),
                None,
            ))
            .await
    })
    .await
}

/// Makes a proven domain the tenant's primary host. The host it takes over from is read in the tenant's turn, so the
/// note names the one it replaced, also when two people change it at once.
pub(crate) async fn make_primary<U: TenantOperator>(
    operator: &U,
    tenant: &Tenant,
    domain: &TenantDomain,
) -> laravel::Result<()> {
    noting(async {
        Tenant::take_turn(tenant.id).await?;
        let was = Box::pin(tenant.primary_host()).await?;
        Box::pin(domain.make_primary()).await?;
        operator
            .noted(TenantChange::of(
                tenant,
                TenantAction::DomainMadePrimary,
                "primary_domain",
                was.as_deref(),
                Some(&domain.host),
            ))
            .await
    })
    .await
}

/// Looks at a customer's domain's record soon, on the central worker; `422` for a subdomain.
pub(crate) async fn check_domain(domain: &TenantDomain) -> laravel::Result<()> {
    laravel::abort_if(domain.kind == DomainKind::Subdomain, 422)?;
    CheckDomain { domain_id: domain.id }.dispatch().await?;
    Ok(())
}

/// Sets one of the tenant's settings, in its scope; `422` when it has no such setting or choice.
///
/// The setting lives in the tenant's database, which no transaction on the central connection reaches: it is noted
/// first, and the note is undone when setting it fails. It is set and noted even when it has the value already: a call
/// that runs again, as an MCP tool's after a conflict, finds the value its first run set, whose note was undone. The
/// value it had is read in the tenant's turn, so two changes through the console at once note what each replaced.
pub(crate) async fn change_setting<U: TenantOperator>(
    operator: &U,
    tenant: &Tenant,
    name: &str,
    value: &str,
) -> laravel::Result<()> {
    noting(async {
        Tenant::take_turn(tenant.id).await?;
        let settings = Box::pin(settings_of(operator, tenant)).await?;
        let setting = settings
            .iter()
            .find(|setting| setting.name == name && setting.choices.iter().any(|choice| choice.value == value))
            .ok_or_else(|| laravel::abort(422))?;
        operator
            .noted(TenantChange::of(
                tenant,
                TenantAction::SettingChanged,
                name,
                Some(&setting.value),
                Some(value),
            ))
            .await?;
        let changed = run(tenant, async { operator.change_tenant_setting(name, value).await }).await??;
        laravel::abort_unless(changed, 422)
    })
    .await
}
