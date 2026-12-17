//! Looking after tenants from the console: list them, suspend them, let them answer again, and their own domains.

use laravel::console::{Console, command};
use laravel::db;

use crate::domains::{self, Verification};
use crate::scope::central;
use crate::settings::Settings;
use crate::{DomainKind, Tenant, TenantDomain, TenantStatus};

/// Lists the tenants: id, slug, name, status, primary host and database; one being made shows as `provisioning`.
#[command("tenants:list")]
async fn list(console: &mut Console) -> laravel::Result<u8> {
    let tenants = central(async { Tenant::query().order_by(Tenant::id.asc()).get().await }).await?;
    let mut rows = Vec::with_capacity(tenants.len());
    for tenant in tenants {
        let host = tenant.primary_host().await?.unwrap_or_default();
        rows.push([
            tenant.id.to_string(),
            tenant.slug,
            tenant.name,
            tenant.status.name().to_owned(),
            host,
            tenant.database,
        ]);
    }
    console.table(["Id", "Slug", "Name", "Status", "Host", "Database"], rows);
    Ok(0)
}

/// Suspends a tenant: its hosts answer `503`, and no worker or scheduler runs for it; its database stays as it is.
#[command("tenants:suspend")]
async fn suspend(
    /// The tenant's slug.
    slug: String,
    console: &mut Console,
) -> laravel::Result<u8> {
    set_status(console, &slug, TenantStatus::Suspended).await
}

/// Lets a suspended tenant answer again.
#[command("tenants:activate")]
async fn activate(
    /// The tenant's slug.
    slug: String,
    console: &mut Console,
) -> laravel::Result<u8> {
    set_status(console, &slug, TenantStatus::Active).await
}

/// Moves the tenant between active and suspended; one being made stays as it is.
async fn set_status(console: &mut Console, slug: &str, status: TenantStatus) -> laravel::Result<u8> {
    let name = status.name();
    let slug = slug.to_owned();
    let changed = central({
        let slug = slug.clone();
        async move {
            db::query!(
                "UPDATE tenants SET status = {name}, updated_at = now() \
                 WHERE slug = {slug} AND status IN ('active', 'suspended')"
            )
            .update()
            .await
        }
    })
    .await?;
    if changed == 0 {
        console.error(format!("No active or suspended tenant has the slug `{slug}`."));
        return Ok(1);
    }
    console.success(format!("Tenant `{slug}` is {name}."));
    Ok(0)
}

/// Lists a tenant's hosts: whether each answers, which is primary, and the TXT record a customer's domain needs.
#[command("tenants:domains")]
async fn list_domains(
    /// The tenant's slug.
    slug: String,
    console: &mut Console,
) -> laravel::Result<u8> {
    let Some(tenant) = by_slug(&slug).await? else {
        console.error(format!("No tenant has the slug `{slug}`."));
        return Ok(1);
    };
    let id = tenant.id;
    let domains = central(async move {
        TenantDomain::query()
            .filter(TenantDomain::tenant_id.eq(id))
            .order_by(TenantDomain::is_primary.desc())
            .order_by(TenantDomain::id.asc())
            .get()
            .await
    })
    .await?;
    let rows = domains.into_iter().map(|domain| {
        let state = match (domain.verified_at, domain.missing_since, domain.lapsed_at) {
            (Some(_), None, _) => "answers".to_owned(),
            (Some(_), Some(since), _) => format!("answers, record missing since {since}"),
            (None, _, Some(lapsed)) => format!("no longer answers since {lapsed}, its record missing"),
            (None, _, None) => "waiting for its record".to_owned(),
        };
        let record = match (&domain.kind, &domain.verification_token) {
            (DomainKind::Custom, Some(token)) => format!("{} TXT {token}", domain.proof_name()),
            _ => String::new(),
        };
        [
            domain.host,
            if domain.is_primary { "yes" } else { "" }.to_owned(),
            state,
            record,
        ]
    });
    console.table(["Host", "Primary", "State", "Record"], rows.collect::<Vec<_>>());
    Ok(0)
}

/// Adds a domain of the customer's own to a tenant; it answers once its DNS shows the TXT record this prints.
#[command("tenants:domains:add")]
async fn add_domain(
    /// The tenant's slug.
    slug: String,
    /// The customer's domain, such as `shop.example.com`.
    host: String,
    console: &mut Console,
) -> laravel::Result<u8> {
    let Some(tenant) = by_slug(&slug).await? else {
        console.error(format!("No tenant has the slug `{slug}`."));
        return Ok(1);
    };
    match tenant.add_domain(&host).await {
        Ok(domain) => {
            console.success(format!("`{}` was added to tenant `{slug}`.", domain.host));
            console.line(format!(
                "Its DNS needs the TXT record `{}` with the value `{}`, and a CNAME or A record that points at this \
                 application. `tenants:domains:check` then finds it within minutes.",
                domain.proof_name(),
                domain.verification_token.unwrap_or_default()
            ));
            Ok(0)
        }
        Err(error) => {
            console.error(error.to_string());
            Ok(1)
        }
    }
}

/// Makes a proven domain its tenant's primary host, the one every other host of the tenant leads to.
#[command("tenants:domains:primary")]
async fn primary_domain(
    /// The domain.
    host: String,
    console: &mut Console,
) -> laravel::Result<u8> {
    let made = match TenantDomain::find_by_host(&host).await? {
        Some(domain) => domain.make_primary().await,
        None if !TenantDomain::all_at(&host).await?.is_empty() => {
            Err(laravel::abort_with(422, format!("`{host}` isn't proven yet")))
        }
        None => Err(laravel::abort_with(404, format!("`{host}` is no tenant's domain"))),
    };
    Ok(finish(console, made, format!("`{host}` is its tenant's primary host.")))
}

/// Removes a domain of the customer's own; the tenant's subdomain and its primary host stay.
#[command("tenants:domains:remove")]
async fn remove_domain(
    /// The domain.
    host: String,
    /// The tenant whose claim it is, when several tenants claim a domain no one proved yet.
    #[arg(long)]
    tenant: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let domain = if let Some(slug) = tenant {
        let Some(tenant) = by_slug(&slug).await? else {
            console.error(format!("No tenant has the slug `{slug}`."));
            return Ok(1);
        };
        tenant.domain(&host).await?
    } else {
        let mut claims = TenantDomain::all_at(&host).await?;
        if claims.len() > 1 {
            console.error(format!(
                "Several tenants claim `{host}`: name one with --tenant <slug>."
            ));
            return Ok(1);
        }
        claims.pop()
    };
    let removed = match domain {
        Some(domain) => domain.remove().await,
        None => Err(laravel::abort_with(404, format!("`{host}` is no tenant's domain"))),
    };
    Ok(finish(console, removed, format!("`{host}` was removed.")))
}

/// Looks at the DNS of the customers' domains that are due: new ones until they show their record, proven ones again
/// each day. One whose record stays gone stops answering after a while; claims whose time ran out are dropped.
/// The provider schedules it every minute, centrally; it checks only what is due.
#[command("tenants:domains:check")]
async fn check_domains(
    /// Checks only this domain now, each tenant's claim to it.
    #[arg(long)]
    host: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let checked = if let Some(host) = host {
        let Some(checked) = in_own_task({
            let host = host.clone();
            move || check_claims_to(host)
        })
        .await?
        else {
            console.error(format!("`{host}` is no customer's domain."));
            return Ok(1);
        };
        checked
    } else {
        let run = in_own_task(check_due).await?;
        if run.dropped > 0 {
            console.info(format!("{} claims whose time ran out were dropped.", run.dropped));
        }
        run.checked
    };
    for (domain, found) in checked {
        match found {
            Verification::Verified => console.success(format!("`{}` shows its record.", domain.host)),
            Verification::Missing => console.warn(format!("`{}` doesn't show its record.", domain.host)),
            Verification::Lapsed => console.error(format!("`{}` no longer answers.", domain.host)),
            Verification::Taken => console.warn(format!(
                "`{}` was proven by another tenant first: the claim of tenant {} is gone.",
                domain.host, domain.tenant_id
            )),
            Verification::Unknown(reason) => console.warn(format!("`{}` unchanged: {reason}", domain.host)),
        }
    }
    Ok(0)
}

/// Checks each tenant's claim to `host` now; `None` when no tenant claims it as its own domain.
async fn check_claims_to(host: String) -> laravel::Result<Option<Vec<(TenantDomain, Verification)>>> {
    let claims: Vec<_> = TenantDomain::all_at(&host)
        .await?
        .into_iter()
        .filter(|domain| domain.kind == DomainKind::Custom)
        .collect();
    if claims.is_empty() {
        return Ok(None);
    }
    let settings = laravel::resolve::<Settings>().await?;
    Ok(Some(domains::check_all(claims, &settings).await?))
}

/// Checks the domains that are due.
async fn check_due() -> laravel::Result<domains::Run> {
    domains::check_due(&*laravel::resolve::<Settings>().await?).await
}

/// Starts `work` in a task of its own, which begins at the foot of a thread's stack, and waits for it. The scheduler
/// runs a command deep in its own frames, which in a debug build of laravel-rust 0.4 take most of the 2 MiB of a
/// runtime's or a test's thread. The work's future is made and boxed only in the new task: made here, it would take a
/// frame of its size on the deep stack first.
async fn in_own_task<T, Work>(work: impl FnOnce() -> Work + Send + 'static) -> laravel::Result<T>
where
    T: Send + 'static,
    Work: Future<Output = laravel::Result<T>> + Send + 'static,
{
    laravel::task::spawn(async move { Box::pin(work()).await }).await?
}

/// The tenant with this slug, from the central database.
async fn by_slug(slug: &str) -> laravel::Result<Option<Tenant>> {
    let slug = slug.to_owned();
    central(async move { Tenant::query().filter(Tenant::slug.eq(slug)).first().await }).await
}

/// Prints what happened, and the command's exit code: `0` after `done`, `1` after the error.
fn finish(console: &mut Console, result: laravel::Result<()>, done: String) -> u8 {
    match result {
        Ok(()) => {
            console.success(done);
            0
        }
        Err(error) => {
            console.error(error.to_string());
            1
        }
    }
}
