use laravel::db::{AssertSqlSafe, Transaction, col};

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("tenants", |table| {
            table.id();
            // A DNS label: the tenant's subdomain and the stem of its database's and role's names.
            table.string("slug").length(63).unique();
            table.string("name");
            table.string("status").length(16).default("active");
            table.string("database").length(63).unique();
            table.string("db_username").length(63).unique();
            // Encrypted with the application's key, so a copy of the central database alone opens no tenant's.
            table.text("db_password");
            // A stand-in, see `framework_gaps::tenant_processes`: set when a job was queued in the tenant's database,
            // so `tenants:work` starts a worker for it without asking every tenant's database.
            table.timestamp("work_requested_at").nullable();
            table.timestamps();

            table.check(
                "tenants_status_check",
                col("status").eq("active") | col("status").eq("suspended") | col("status").eq("provisioning"),
            );
        })
        .await?;
    // A tenant's slug names its subdomain, database and role, which nothing renames with it.
    tx.query(AssertSqlSafe(
        "CREATE FUNCTION tenants_keep_names() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN \
             IF NEW.slug IS DISTINCT FROM OLD.slug OR NEW.database IS DISTINCT FROM OLD.database \
                 OR NEW.db_username IS DISTINCT FROM OLD.db_username THEN \
                 RAISE EXCEPTION 'a tenant''s slug, database and role never change'; \
             END IF; \
             RETURN NEW; \
         END $$; \
         CREATE TRIGGER tenants_keep_names BEFORE UPDATE ON tenants \
             FOR EACH ROW EXECUTE FUNCTION tenants_keep_names();",
    ))
    .unprepared()
    .await?;
    Ok(())
}
