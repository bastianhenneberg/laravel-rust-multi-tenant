// The user of `user.rs`, looking after the tenants.
include!("user.rs");

impl laravel_rust_multi_tenant::TenantOperator for User {
    async fn may_operate_tenants(&self) -> laravel::Result<bool> { Ok(self.is_super_admin) }
    async fn noted(&self, _: laravel_rust_multi_tenant::TenantChange) -> laravel::Result<()> { Ok(()) }
}
