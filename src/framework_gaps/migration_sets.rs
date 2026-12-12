//! F2 (migration sets per connection): the central tables are migrated only outside a tenant's process.
//!
//! `tenants:migrate` runs `migrate` in a process for each tenant, where the default connection is the tenant's. There
//! the package leaves its own migrations out, so a tenant's database gets the application's tables and nothing else,
//! and the central database gets both.
//!
//! Swap back once migrations can be added for one connection: `app.migrations().on(central).add(..)`, and
//! `tenants:migrate` runs `migrate --database` for each tenant in its own process.

use laravel::container::Registrar;

/// Adds the central tables' migrations, unless this process runs for a tenant.
pub(crate) fn add_central(app: &mut Registrar, in_tenant_process: bool) {
    if !in_tenant_process {
        app.migrations().add(crate::migrations());
    }
}
