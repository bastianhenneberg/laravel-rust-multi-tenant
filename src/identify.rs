//! Which tenant a request is for: the one that answers at its host.

use laravel::http::{Middleware, Next, Request, Response};

use crate::settings::Settings;
use crate::{Tenant, TenantStatus, run};

/// Finds the tenant at the request's host and runs the rest of the request as that tenant. The application's own hosts
/// pass outside every tenant; any other host answers `404` before anything reads the request, the host check the
/// framework's `TrustHosts` would make (see `framework_gaps::trusted_hosts`). A suspended tenant answers `503`, one
/// still being made `404`.
///
/// The first global middleware, where the framework's host check stood, so an unknown host is turned away before CORS
/// or anything else answers it; the session, the authentication and every handler run inside the tenant's scope.
#[derive(Debug, Clone, Copy)]
pub(crate) struct IdentifyTenant;

impl Middleware for IdentifyTenant {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let settings = laravel::resolve::<Settings>().await?;
        let host = request.host().to_ascii_lowercase();
        if settings.is_central(&host) {
            return Ok(next.run(request).await);
        }
        let Some(tenant) = Tenant::serving(&host).await? else {
            return Err(laravel::abort(404).context(format!("no tenant answers at `{host}`")));
        };
        match tenant.status {
            TenantStatus::Active => {}
            TenantStatus::Suspended => {
                return Err(laravel::abort(503).context(format!("the tenant `{}` is suspended", tenant.slug)));
            }
            TenantStatus::Provisioning => {
                return Err(laravel::abort(404).context(format!("the tenant `{}` is still being made", tenant.slug)));
            }
        }
        run(&tenant, next.run(request)).await
    }
}
