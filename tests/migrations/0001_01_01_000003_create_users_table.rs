use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("users", |table| {
            table.id();
            table.text("name");
            table.string("email");
            table.string("password");
            table.remember_token();
            table.boolean("is_operator").default(false);
        })
        .await?;
    // What the console told the application it changed, as an audit log would keep it.
    tx.schema()
        .create("noted_changes", |table| {
            table.id();
            table.string("action");
            table.big_integer("tenant_id");
            table.string("field");
            table.text("old").nullable();
            table.text("new").nullable();
        })
        .await
}
