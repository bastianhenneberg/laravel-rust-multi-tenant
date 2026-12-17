//! A change the application can't note isn't made: the console's change and its note are kept or undone together.

use laravel::db;
use laravel::model::update;
use laravel::queue;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;

use laravel_rust_multi_tenant::TenantStatus;

use crate::common::{TestTenant, tenant_row};
use crate::console::{FAILING, REFUSING, User, beta_of, create, custom_domain, json_client, noted, refuse_notes};

/// Every row of the central tables the console changes, as JSON, to compare before and after.
async fn central_rows() -> Option<String> {
    db::query!(
        "SELECT json_build_array(\
         (SELECT json_agg(tenants ORDER BY id) FROM tenants), \
         (SELECT json_agg(tenant_domains ORDER BY id) FROM tenant_domains))::text"
    )
    .scalar::<String>()
    .await
    .unwrap()
}

/// Asserts that `request` fails as the note fails, and leaves the central database, the queue and the log as they were.
async fn assert_nothing_changes(request: laravel::testing::TestRequest) {
    let queue = queue::fake();
    let before = central_rows().await;
    refuse_notes().await;

    json_client(request).await.assert_server_error();

    assert_eq!(central_rows().await, before);
    queue.assert_nothing_pushed();
    assert_eq!(noted().await, []);
}

#[laravel::test(app = create)]
async fn a_tenant_isnt_made_when_its_making_cant_be_noted(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;

    assert_nothing_changes(
        app.post("/admin/tenants")
            .acting_as(&ada)
            .json(json!({ "slug": "globex", "name": "Globex" })),
    )
    .await;
    Ok(())
}

#[laravel::test(app = create)]
async fn a_tenant_isnt_suspended_when_its_suspension_cant_be_noted(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;
    let acme = tenant_row("acme", TenantStatus::Active).await;

    assert_nothing_changes(
        app.post(format!("/admin/tenants/{}/suspension", acme.id))
            .acting_as(&ada),
    )
    .await;
    Ok(())
}

#[laravel::test(app = create)]
async fn a_tenant_isnt_activated_when_its_activation_cant_be_noted(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;
    let acme = tenant_row("acme", TenantStatus::Suspended).await;

    assert_nothing_changes(
        app.delete(format!("/admin/tenants/{}/suspension", acme.id))
            .acting_as(&ada),
    )
    .await;
    Ok(())
}

#[laravel::test(app = create)]
async fn a_tenant_isnt_deleted_when_its_deletion_cant_be_noted(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;
    let acme = tenant_row("acme", TenantStatus::Suspended).await;

    assert_nothing_changes(
        app.delete(format!("/admin/tenants/{}", acme.id))
            .acting_as(&ada)
            .json(json!({ "confirmation": "acme" })),
    )
    .await;
    Ok(())
}

#[laravel::test(app = create)]
async fn a_failed_making_isnt_discarded_when_it_cant_be_noted(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;
    let mut failed = tenant_row("failed", TenantStatus::Provisioning).await;
    update!(failed {
        failure: Some("the setup failed".to_owned())
    })
    .await?;

    assert_nothing_changes(
        app.delete(format!("/admin/tenants/{}", failed.id))
            .acting_as(&ada)
            .json(json!({ "confirmation": "failed" })),
    )
    .await;
    Ok(())
}

#[laravel::test(app = create)]
async fn a_domain_isnt_added_when_it_cant_be_noted(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;
    let acme = tenant_row("acme", TenantStatus::Active).await;

    assert_nothing_changes(
        app.post(format!("/admin/tenants/{}/domains", acme.id))
            .acting_as(&ada)
            .json(json!({ "host": "shop.acme.test" })),
    )
    .await;
    Ok(())
}

#[laravel::test(app = create)]
async fn a_domain_isnt_removed_when_it_cant_be_noted(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;
    let acme = tenant_row("acme", TenantStatus::Active).await;
    let shop = custom_domain(&acme, "shop.acme.test", false).await;

    assert_nothing_changes(
        app.delete(format!("/admin/tenants/{}/domains/{}", acme.id, shop.id))
            .acting_as(&ada),
    )
    .await;
    Ok(())
}

#[laravel::test(app = create)]
async fn a_domain_isnt_made_primary_when_it_cant_be_noted(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;
    let acme = tenant_row("acme", TenantStatus::Active).await;
    let mut shop = custom_domain(&acme, "shop.acme.test", false).await;
    update!(shop {
        verified_at: Some(Timestamp::now())
    })
    .await?;

    assert_nothing_changes(
        app.put(format!("/admin/tenants/{}/domains/{}/primary", acme.id, shop.id))
            .acting_as(&ada),
    )
    .await;
    Ok(())
}

#[laravel::test(app = create)]
async fn a_setting_isnt_set_when_it_cant_be_noted(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;
    let unnoted = TestTenant::at("unnoted", "unnoted.example.test", true).await;

    assert_nothing_changes(
        app.put(format!("/admin/tenants/{}/settings/beta", unnoted.tenant.id))
            .acting_as(&ada)
            .json(json!({ "value": "on" })),
    )
    .await;
    assert!(!beta_of("unnoted"));
    unnoted.drop().await;
    Ok(())
}

#[laravel::test(app = create)]
async fn a_settings_note_is_undone_when_the_setting_cant_be_set(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;

    for (slug, status) in [(REFUSING, 422), (FAILING, 500)] {
        let tenant = TestTenant::at(slug, &format!("{slug}.example.test"), true).await;

        let answer = json_client(
            app.put(format!("/admin/tenants/{}/settings/beta", tenant.tenant.id))
                .acting_as(&ada)
                .json(json!({ "value": "on" })),
        )
        .await;

        assert_eq!(answer.status().as_u16(), status, "{slug}");
        assert_eq!(noted().await, [], "{slug}");
        assert!(!beta_of(slug), "{slug}");
        tenant.drop().await;
    }
    Ok(())
}
