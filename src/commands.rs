//! Looking after tenants from the console: list them, suspend them, let them answer again.

use laravel::console::{Console, command};
use laravel::db;

use crate::scope::central;
use crate::{Tenant, TenantStatus};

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
            status_name(tenant.status).to_owned(),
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
    let name = status_name(status);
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

fn status_name(status: TenantStatus) -> &'static str {
    match status {
        TenantStatus::Active => "active",
        TenantStatus::Suspended => "suspended",
        TenantStatus::Provisioning => "provisioning",
    }
}
