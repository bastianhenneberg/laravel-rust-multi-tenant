//! The console's routes: the tenants, one tenant with its domains and settings, and what changes them.
//!
//! Each asks the application through [`TenantOperator::may_operate_tenants`] first, and answers `404` at a tenant's
//! host and to anyone who may not.
//!
//! A client that asks for JSON gets JSON. Without the `ui` feature every client gets JSON. With it, a browser gets the
//! pages, and after a change the page it came from or leads to, with `flash.toast`: `{ "type": "success", "message":
//! "tenants.toasts.suspended" }`, a key of the package's wording.

use std::marker::PhantomData;

use laravel::http::{Middleware, Next};
#[cfg(feature = "ui")]
use laravel::inertia;
#[cfg(feature = "ui")]
use laravel::pagination::Paginator;
use laravel::prelude::*;
use laravel::validation::{InvalidInput, ValidRequest};
#[cfg(feature = "ui")]
use serde::Serialize;

use crate::TenantStatus;
use crate::operation::{self, NewTenantInput, TenantFilter};
#[cfg(feature = "ui")]
use crate::operation::{Listed, Shown, Understood};
use crate::operator::{TenantOperator, allowed, is_central};
use crate::refusal::Refused;

/// Answers `404` at a tenant's host and in a tenant's process before anything else runs, so that not even the login is
/// looked up in a tenant's database.
pub(crate) struct CentralOnly;

impl Middleware for CentralOnly {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        laravel::abort_unless(is_central().await?, 404)?;
        Ok(next.run(request).await)
    }
}

/// Lets only someone who looks after the tenants through, at one of the application's own hosts, before a route reads
/// its input: `404` for everyone else. Behind the framework's `Authenticate`, which sends a guest to the login.
pub(crate) struct MayOperate<U>(PhantomData<fn() -> U>);

impl<U> MayOperate<U> {
    pub(crate) fn new() -> Self {
        Self(PhantomData)
    }
}

impl<U: TenantOperator> Middleware for MayOperate<U> {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let operator = request.user::<U>().await?.or_abort(404)?;
        allowed(&operator).await?;
        Ok(next.run(request).await)
    }
}

/// The links to the pages around this one, as the application's tables read them.
#[cfg(feature = "ui")]
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS), ts(rename = "TenantPages"))]
struct Pages {
    current: u64,
    last: u64,
    total: u64,
    previous: Option<String>,
    next: Option<String>,
}

#[cfg(feature = "ui")]
impl Pages {
    fn of<T>(page: &Paginator<T>) -> Self {
        Self {
            current: page.current_page(),
            last: page.last_page(),
            total: page.total(),
            previous: page.previous_page_url(),
            next: page.next_page_url(),
        }
    }
}

/// Where a tenant's page and its changes go.
#[cfg(feature = "ui")]
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS), ts(rename = "TenantLinks"))]
struct Links {
    show: String,
    suspension: String,
    domains: String,
    settings: String,
}

#[cfg(feature = "ui")]
impl Links {
    fn of<U: TenantOperator>(id: i64) -> laravel::Result<Self> {
        Ok(Self {
            show: route!(show::<U>, id)?,
            suspension: route!(suspend::<U>, id)?,
            domains: route!(add_domain::<U>, id)?,
            settings: format!("{}/settings", route!(show::<U>, id)?),
        })
    }
}

/// `GET /tenants`: the tenants, newest first, 25 to a page, narrowed by `search` and `status`.
///
/// # Errors
///
/// `404` to someone who may not look after the tenants.
pub async fn index<U: TenantOperator>(
    _: Authenticated<U>,
    Query(filter): Query<TenantFilter>,
    request: Request,
) -> laravel::Result<Response> {
    let found = operation::list(&filter).await?.with_query_string();
    #[cfg(feature = "ui")]
    if !request.wants_json() {
        let pages = Pages::of(&found);
        let tenants = found
            .into_items()
            .into_iter()
            .map(|tenant| {
                let href = route!(show::<U>, tenant.id)?;
                Ok(Row { tenant, href })
            })
            .collect::<laravel::Result<_>>()?;
        let page = IndexPage {
            tenants,
            pages,
            query: filter.understood(),
            statuses: &STATUSES,
            create: route!(create::<U>)?,
            index: route!(index::<U>)?,
        };
        return Ok(page.render().into_response());
    }
    #[cfg(not(feature = "ui"))]
    let _ = request;
    Ok(Json(found).into_response())
}

/// `GET /tenants/create`: the form for a new tenant.
///
/// # Errors
///
/// `404` to someone who may not look after the tenants.
pub async fn create<U: TenantOperator>(_: Authenticated<U>) -> laravel::Result<Response> {
    #[cfg(feature = "ui")]
    {
        let page = CreatePage {
            store: route!(store::<U>)?,
            index: route!(index::<U>)?,
        };
        Ok(page.render().into_response())
    }
    #[cfg(not(feature = "ui"))]
    Err(laravel::abort(404))
}

/// `POST /tenants`: starts making a tenant; its page shows how far it got.
///
/// # Errors
///
/// `404` to someone who may not look after the tenants; `422` for what can't be taken.
pub async fn store<U: TenantOperator>(
    operator: Authenticated<U>,
    input: ValidRequest<NewTenantInput>,
) -> laravel::Result<Response> {
    let (input, request) = input.into_parts();
    let tenant = operation::create(&*operator, input)
        .await?
        .map_err(|refused| invalid(&refused))?;
    if wants_page(&request) {
        toast("success", "tenants.toasts.created")?;
        return Ok(Redirect::to(route!(show::<U>, tenant.id)?).into_response());
    }
    let shown = operation::show(&*operator, tenant).await?;
    Ok((StatusCode::CREATED, Json(shown)).into_response())
}

/// `GET /tenants/{tenant}`: the tenant with its domains and settings.
///
/// # Errors
///
/// `404` to someone who may not look after the tenants, and for a tenant that isn't there.
pub async fn show<U: TenantOperator>(
    operator: Authenticated<U>,
    Params(id): Params<i64>,
    request: Request,
) -> laravel::Result<Response> {
    let tenant = operation::find(id).await?;
    let shown = operation::show(&*operator, tenant).await?;
    #[cfg(feature = "ui")]
    if !request.wants_json() {
        let domains = shown
            .domains
            .iter()
            .map(|domain| route!(remove_domain::<U>, id, domain.id))
            .collect::<laravel::Result<_>>()?;
        let page = ShowPage {
            urls: Links::of::<U>(id)?,
            domain_links: domains,
            index: route!(index::<U>)?,
            shown,
        };
        return Ok(page.render().into_response());
    }
    #[cfg(not(feature = "ui"))]
    let _ = request;
    Ok(Json(shown).into_response())
}

/// What confirms deleting a tenant: its slug again.
#[laravel::input]
#[derive(Debug)]
#[validate(authenticated)]
pub struct Confirmation {
    #[validate(required, max_length(63))]
    confirmation: Option<String>,
}

/// `DELETE /tenants/{tenant}`: starts deleting a suspended tenant, after a dump of its database, or removing what a
/// failed making left of one. `confirmation` is its slug.
///
/// # Errors
///
/// `404` to someone who may not look after the tenants, and for a tenant that isn't there; `422` for a wrong
/// confirmation and for a tenant that is active.
pub async fn destroy<U: TenantOperator>(
    operator: Authenticated<U>,
    Params(id): Params<i64>,
    input: ValidRequest<Confirmation>,
) -> laravel::Result<Response> {
    let tenant = operation::find(id).await?;
    let (input, request) = input.into_parts();
    let message = if tenant.status == TenantStatus::Provisioning {
        "tenants.toasts.discarding"
    } else {
        "tenants.toasts.deleting"
    };
    match operation::destroy(&*operator, &tenant, input.confirmation.as_deref().unwrap_or_default()).await {
        Ok(destroyed) => destroyed.map_err(|refused| invalid(&refused))?,
        Err(error) => return not_possible(error, &request),
    }
    if wants_page(&request) {
        toast("success", message)?;
        return Ok(Redirect::to(route!(index::<U>)?).into_response());
    }
    Ok(StatusCode::ACCEPTED.into_response())
}

/// `POST /tenants/{tenant}/suspension`: suspends an active tenant; its hosts answer `503`.
///
/// # Errors
///
/// `404` to someone who may not look after the tenants, and for a tenant that isn't there; `422` when it isn't active.
pub async fn suspend<U: TenantOperator>(
    operator: Authenticated<U>,
    Params(id): Params<i64>,
    request: Request,
) -> laravel::Result<Response> {
    let tenant = operation::find(id).await?;
    let changed = operation::change_status(&*operator, &tenant, TenantStatus::Active, TenantStatus::Suspended).await;
    changed_or_not_possible(changed, &request, "tenants.toasts.suspended")
}

/// `DELETE /tenants/{tenant}/suspension`: lets a suspended tenant answer again.
///
/// # Errors
///
/// `404` to someone who may not look after the tenants, and for a tenant that isn't there; `422` when it isn't
/// suspended.
pub async fn activate<U: TenantOperator>(
    operator: Authenticated<U>,
    Params(id): Params<i64>,
    request: Request,
) -> laravel::Result<Response> {
    let tenant = operation::find(id).await?;
    let changed = operation::change_status(&*operator, &tenant, TenantStatus::Suspended, TenantStatus::Active).await;
    changed_or_not_possible(changed, &request, "tenants.toasts.activated")
}

/// A customer's domain to add.
#[laravel::input]
#[derive(Debug)]
#[validate(authenticated)]
pub struct NewDomain {
    #[validate(required, max_length(253))]
    host: Option<String>,
}

/// `POST /tenants/{tenant}/domains`: adds a customer's domain, which answers once its TXT record proves it.
///
/// # Errors
///
/// `404` to someone who may not look after the tenants, and for a tenant that isn't there; `422` for a name that
/// can't be taken.
pub async fn add_domain<U: TenantOperator>(
    operator: Authenticated<U>,
    Params(id): Params<i64>,
    input: ValidRequest<NewDomain>,
) -> laravel::Result<Response> {
    let tenant = operation::find(id).await?;
    let (input, request) = input.into_parts();
    let added = match operation::add_domain(&*operator, &tenant, input.host.as_deref().unwrap_or_default()).await {
        Ok(added) => added.map_err(|refused| invalid(&refused))?,
        Err(error) => return not_possible(error, &request),
    };
    if wants_page(&request) {
        toast("success", "tenants.toasts.domain_added")?;
        return Ok(Redirect::back().into_response());
    }
    Ok((StatusCode::CREATED, Json(operation::ShownDomain::of(added))).into_response())
}

/// `DELETE /tenants/{tenant}/domains/{domain}`: removes a customer's domain that isn't the primary one.
///
/// # Errors
///
/// `404` to someone who may not look after the tenants, and for a domain that isn't the tenant's; `422` for its
/// subdomain and its primary host.
pub async fn remove_domain<U: TenantOperator>(
    operator: Authenticated<U>,
    Params((id, domain)): Params<(i64, i64)>,
    request: Request,
) -> laravel::Result<Response> {
    let tenant = operation::find(id).await?;
    let domain = operation::domain_of(&tenant, domain).await?;
    let removed = operation::remove_domain(&*operator, &tenant, &domain).await;
    changed_or_not_possible(removed, &request, "tenants.toasts.domain_removed")
}

/// `PUT /tenants/{tenant}/domains/{domain}/primary`: makes a proven domain the tenant's primary host.
///
/// # Errors
///
/// `404` to someone who may not look after the tenants, and for a domain that isn't the tenant's; `422` when it isn't
/// proven.
pub async fn make_primary<U: TenantOperator>(
    operator: Authenticated<U>,
    Params((id, domain)): Params<(i64, i64)>,
    request: Request,
) -> laravel::Result<Response> {
    let tenant = operation::find(id).await?;
    let domain = operation::domain_of(&tenant, domain).await?;
    let made = operation::make_primary(&*operator, &tenant, &domain).await;
    changed_or_not_possible(made, &request, "tenants.toasts.domain_primary")
}

/// `POST /tenants/{tenant}/domains/{domain}/checks`: looks at a customer's domain's record soon, on the worker.
///
/// # Errors
///
/// `404` to someone who may not look after the tenants, and for a domain that isn't the tenant's; `422` for its
/// subdomain.
pub async fn check_domain<U: TenantOperator>(
    _: Authenticated<U>,
    Params((id, domain)): Params<(i64, i64)>,
    request: Request,
) -> laravel::Result<Response> {
    let tenant = operation::find(id).await?;
    let domain = operation::domain_of(&tenant, domain).await?;
    let queued = operation::check_domain(&domain).await;
    changed_or_not_possible(queued, &request, "tenants.toasts.domain_check")
}

/// A setting's new value.
#[laravel::input]
#[derive(Debug)]
#[validate(authenticated)]
pub struct SettingValue {
    #[validate(required, max_length(255))]
    value: Option<String>,
}

/// `PUT /tenants/{tenant}/settings/{setting}`: sets one of the tenant's settings, in its scope.
///
/// # Errors
///
/// `404` to someone who may not look after the tenants, and for a tenant that isn't there; `422` for a setting or a
/// value it doesn't have.
pub async fn change_setting<U: TenantOperator>(
    operator: Authenticated<U>,
    Params((id, setting)): Params<(i64, String)>,
    input: ValidRequest<SettingValue>,
) -> laravel::Result<Response> {
    let tenant = operation::find(id).await?;
    let (input, request) = input.into_parts();
    let changed = operation::change_setting(
        &*operator,
        &tenant,
        &setting,
        input.value.as_deref().unwrap_or_default(),
    )
    .await;
    changed_or_not_possible(changed, &request, "tenants.toasts.setting_changed")
}

/// Whether the client is a browser that gets the pages.
fn wants_page(request: &Request) -> bool {
    cfg!(feature = "ui") && !request.wants_json()
}

/// Flashes a toast for the page a browser sees next.
#[cfg_attr(
    not(feature = "ui"),
    expect(clippy::unnecessary_wraps, reason = "only the pages show toasts")
)]
fn toast(kind: &'static str, message: &'static str) -> laravel::Result<()> {
    #[cfg(feature = "ui")]
    inertia::flash("toast", crate::ui::Toast { r#type: kind, message })?;
    #[cfg(not(feature = "ui"))]
    let _ = (kind, message);
    Ok(())
}

/// The field's error, with the key of its wording as the message.
fn invalid(refused: &Refused) -> laravel::Error {
    let mut errors = InvalidInput::new();
    errors.add(refused.0.field(), refused.0.key());
    errors.into()
}

/// After a change: back to the page with a toast, or `204` for a client. A change that isn't possible, as a tenant
/// that another change moved on meanwhile, answers a browser with an error toast and a client with its `422`.
fn changed_or_not_possible(
    changed: laravel::Result<()>,
    request: &Request,
    message: &'static str,
) -> laravel::Result<Response> {
    if let Err(error) = changed {
        return not_possible(error, request);
    }
    if wants_page(request) {
        toast("success", message)?;
        return Ok(Redirect::back().into_response());
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// A `422` that isn't about a field of the form: for a browser an error toast and back to the page; any other error
/// as it is.
fn not_possible(error: laravel::Error, request: &Request) -> laravel::Result<Response> {
    if error.status() == 422 && wants_page(request) {
        toast("error", "tenants.toasts.not_possible")?;
        return Ok(Redirect::back().into_response());
    }
    Err(error)
}

/// The statuses the list filters by, in the order it offers them.
#[cfg(feature = "ui")]
const STATUSES: [TenantStatus; 4] = [
    TenantStatus::Active,
    TenantStatus::Suspended,
    TenantStatus::Provisioning,
    TenantStatus::Deleting,
];

/// A tenant of the list, with its page.
#[cfg(feature = "ui")]
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(rename = "TenantRow")]
struct Row {
    #[serde(flatten)]
    #[ts(flatten)]
    tenant: Listed,
    href: String,
}

/// The tenants, newest first.
#[cfg(feature = "ui")]
#[derive(laravel_rust_wayfinder::Page)]
#[page("vendor/tenants/Index")]
struct IndexPage {
    tenants: Vec<Row>,
    pages: Pages,
    /// The filters as the server understood them.
    query: Understood,
    /// The statuses to filter by.
    statuses: &'static [TenantStatus],
    /// The form for a new tenant.
    create: String,
    /// The list without filters.
    index: String,
}

/// The form for a new tenant.
#[cfg(feature = "ui")]
#[derive(laravel_rust_wayfinder::Page)]
#[page("vendor/tenants/Create")]
struct CreatePage {
    /// Where the form goes.
    store: String,
    /// The list.
    index: String,
}

/// A tenant with its domains and settings.
#[cfg(feature = "ui")]
#[derive(laravel_rust_wayfinder::Page)]
#[page("vendor/tenants/Show")]
struct ShowPage {
    shown: Shown,
    /// Where the tenant's page and its changes go.
    urls: Links,
    /// Each domain's own path, in the order of `shown.domains`: `DELETE` removes it, `/primary` and `/checks` below it.
    domain_links: Vec<String>,
    /// The list.
    index: String,
}
