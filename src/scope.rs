//! Running work as a tenant, and finding out whose work runs.

use laravel::db;
use serde::{Deserialize, Serialize};

use crate::Tenant;
use crate::connection::{connection_name, register};
use crate::framework_gaps::tenant_processes;
use crate::settings::Settings;

/// The context key of the tenant whose work runs, visible in the log.
const TENANT: &str = "tenant";
/// The hidden context key of the whole [`CurrentTenant`].
const CURRENT: &str = "tenancy.current";

/// The tenant whose work runs, as [`current`] gives it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurrentTenant {
    /// The tenant's id in the central database.
    pub id: i64,
    /// Its subdomain label.
    pub slug: String,
    /// Its name, as people see it.
    pub name: String,
}

impl From<&Tenant> for CurrentTenant {
    fn from(tenant: &Tenant) -> Self {
        Self {
            id: tenant.id,
            slug: tenant.slug.clone(),
            name: tenant.name.clone(),
        }
    }
}

/// Runs `work` as `tenant`: every query inside goes to the tenant's database.
///
/// So do the database stores of the session, the cache and the queue, and [`current`] names the tenant. The tenant's
/// connection is registered on first use.
///
/// ```ignore
/// let count = tenancy::run(&tenant, async {
///     db::query!("SELECT COUNT(*) FROM users").scalar::<i64>().await
/// })
/// .await??;
/// ```
///
/// # Errors
///
/// When the tenant's connection can't be made from the central one.
pub async fn run<T>(tenant: &Tenant, work: impl Future<Output = T> + Send) -> laravel::Result<T> {
    let settings = laravel::resolve::<Settings>().await?;
    let name = register(tenant, &settings)?;
    let current = CurrentTenant::from(tenant);
    Ok(db::using_connection(name, async move {
        // A tenant's work may run another's inside it; afterwards, also when the inner work is cancelled, the outer
        // one is current again.
        let _restore = Restore(laravel::context::get_hidden(CURRENT));
        mark(Some(&current));
        work.await
    })
    .await)
}

/// Notes the tenant that was current before [`run`] again when its work ends or is dropped.
struct Restore(Option<CurrentTenant>);

impl Drop for Restore {
    fn drop(&mut self) {
        mark(self.0.as_ref());
    }
}

/// Notes `tenant` in the context as the one whose work runs, or that none does.
fn mark(tenant: Option<&CurrentTenant>) {
    if let Some(tenant) = tenant {
        laravel::context::add(TENANT, &tenant.slug);
        laravel::context::add_hidden(CURRENT, tenant);
    } else {
        laravel::context::forget(TENANT);
        laravel::context::forget_hidden(CURRENT);
    }
}

/// The tenant whose work runs here: inside [`run`], or a request to one of its hosts. `None` outside, as in the
/// application's own pages under its central hosts.
///
/// Fails closed: the tenant counts only while its connection is the default one, so code that left the scope, such as
/// a raw Tokio task, sees none.
///
/// In a process `tenants:work`, `tenants:schedule` or `tenants:migrate` started for a tenant, it is that tenant while
/// the default connection is the configured one, which is the tenant's there.
#[must_use]
pub fn current() -> Option<CurrentTenant> {
    let default = db::manager().default_connection_name();
    // A stand-in, see `framework_gaps::tenant_processes`: a job carries the context it was queued in, so in a tenant's
    // process the process's tenant decides.
    if let Some(tenant) = tenant_processes::process_tenant() {
        return (default == laravel::config().database.default).then_some(tenant);
    }
    let current: CurrentTenant = laravel::context::get_hidden(CURRENT)?;
    (default == connection_name(current.id)).then_some(current)
}

/// Runs `work` on the central connection, also inside a tenant's scope.
pub(crate) async fn central<T>(work: impl Future<Output = laravel::Result<T>> + Send) -> laravel::Result<T> {
    let settings = laravel::resolve::<Settings>().await?;
    db::using_connection(settings.central.clone(), work).await
}
