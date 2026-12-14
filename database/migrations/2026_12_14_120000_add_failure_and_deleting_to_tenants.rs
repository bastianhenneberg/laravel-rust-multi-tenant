use laravel::db::{Transaction, col};

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("tenants", |table| {
            // Why the last making or deleting of the tenant on the central worker failed, for the console to show.
            table.text("failure").nullable();
            table.drop_check("tenants_status_check");
            table.check(
                "tenants_status_check",
                col("status").eq("active")
                    | col("status").eq("suspended")
                    | col("status").eq("provisioning")
                    | col("status").eq("deleting"),
            );
        })
        .await
}
