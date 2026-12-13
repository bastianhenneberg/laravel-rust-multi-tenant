use laravel::db::{Transaction, col};

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("tenant_domains", |table| {
            table.id();
            table.foreign_id("tenant_id").constrained().cascade_on_delete();
            // Lowercase, without a port, a name outside ASCII in Punycode: as a request names it.
            table.string("host").length(253).unique();
            table.string("kind").length(16);
            table.boolean("is_primary").default(false);
            // A host answers only once it is verified: a subdomain when it is made, a customer's own domain once its
            // DNS shows the token.
            table.string("verification_token").length(64).nullable();
            table.timestamp("verified_at").nullable();
            table.timestamp("last_checked_at").nullable();
            // Since when a proven domain's record is gone: after a while the domain no longer answers.
            table.timestamp("missing_since").nullable();
            table.timestamps();

            table.check(
                "tenant_domains_kind_check",
                col("kind").eq("subdomain") | col("kind").eq("custom"),
            );
            table.index(["tenant_id"]);
        })
        .await?;
    // A tenant has one primary host at most.
    tx.query("CREATE UNIQUE INDEX tenant_domains_one_primary ON tenant_domains (tenant_id) WHERE is_primary")
        .statement()
        .await?;
    Ok(())
}
