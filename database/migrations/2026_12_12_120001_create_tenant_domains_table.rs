use laravel::db::{Transaction, col};

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("tenant_domains", |table| {
            table.id();
            table.foreign_id("tenant_id").constrained().cascade_on_delete();
            // Lowercase, without a port, a name outside ASCII in Punycode: as a request names it.
            table.string("host").length(253);
            table.string("kind").length(16);
            table.boolean("is_primary").default(false);
            // A host answers only once it is verified: a subdomain when it is made, a customer's own domain once its
            // DNS shows the token.
            table.string("verification_token").length(64).nullable();
            table.timestamp("verified_at").nullable();
            table.timestamp("last_checked_at").nullable();
            // Since when a proven domain's record is gone: after a while the domain no longer answers.
            table.timestamp("missing_since").nullable();
            // When a proven domain stopped answering: as long again later its claim is dropped, unless its record
            // shows.
            table.timestamp("lapsed_at").nullable();
            table.timestamps();

            table.check(
                "tenant_domains_kind_check",
                col("kind").eq("subdomain") | col("kind").eq("custom"),
            );
            // One row per host and tenant: its subdomain, or its claim to a customer's domain.
            table.unique(["tenant_id", "host"]);
            // Every claim to a host, proven or not.
            table.index(["host"]);
        })
        .await?;
    // A host answers for one tenant at most: several may claim it, the first to prove it gets it.
    tx.query("CREATE UNIQUE INDEX tenant_domains_proven_host ON tenant_domains (host) WHERE verified_at IS NOT NULL")
        .statement()
        .await?;
    // The customers' domains a run of `tenants:domains:check` finds due.
    tx.query("CREATE INDEX tenant_domains_custom_checked ON tenant_domains (last_checked_at) WHERE kind = 'custom'")
        .statement()
        .await?;
    // A tenant has one primary host at most.
    tx.query("CREATE UNIQUE INDEX tenant_domains_one_primary ON tenant_domains (tenant_id) WHERE is_primary")
        .statement()
        .await?;
    Ok(())
}
