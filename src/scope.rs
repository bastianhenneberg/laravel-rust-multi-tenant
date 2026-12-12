//! Running work as a tenant, and finding out whose work runs.

use laravel::db;
use serde::{Deserialize, Serialize};

use crate::Tenant;
use crate::connection::{connection_name, register};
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
        laravel::context::add(TENANT, &current.slug);
        laravel::context::add_hidden(CURRENT, &current);
        let output = work.await;
        laravel::context::forget(TENANT);
        laravel::context::forget_hidden(CURRENT);
        output
    })
    .await)
}

/// The tenant whose work runs here: inside [`run`], or a request to one of its hosts. `None` outside, as in the
/// application's own pages under its central hosts.
///
/// Fails closed: the tenant counts only while its connection is the default one, so code that left the scope, such as
/// a raw Tokio task, sees none.
#[must_use]
pub fn current() -> Option<CurrentTenant> {
    let current: CurrentTenant = laravel::context::get_hidden(CURRENT)?;
    (db::manager().default_connection_name() == connection_name(current.id)).then_some(current)
}

/// Runs `work` on the central connection, also inside a tenant's scope.
pub(crate) async fn central<T>(work: impl Future<Output = laravel::Result<T>> + Send) -> laravel::Result<T> {
    let settings = laravel::resolve::<Settings>().await?;
    db::using_connection(settings.central.clone(), work).await
}
