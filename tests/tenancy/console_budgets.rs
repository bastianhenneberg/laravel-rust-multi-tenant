//! The console's list and a tenant's page read the same number of times however many tenants and domains there are,
//! as a page and as JSON.

use std::sync::atomic::Ordering;

use laravel::testing::TestRequest;
use laravel::testing::prelude::*;

use laravel_rust_multi_tenant::TenantStatus;

use crate::common::{self, TestTenant, tenant_row};
use crate::console::{User, create, custom_domain, json_client};

/// What the list reads: the operator, how many tenants there are, and the page of them with their primary hosts.
const BUDGET_LIST: usize = 3;
/// What a tenant's page reads: the operator, the tenant, its domains, and its settings in its own database.
const BUDGET_SHOW: usize = 4;

/// How many queries `request` makes; it has to succeed.
async fn queries_of(request: TestRequest) -> usize {
    let queries = common::count_queries();
    request.await.assert_ok();
    queries.load(Ordering::SeqCst)
}

/// Three more tenants, each with a proven primary domain and one to prove, for the queries to grow with if they would.
async fn more_tenants() {
    for slug in ["globex", "initech", "umbrella"] {
        let tenant = tenant_row(slug, TenantStatus::Active).await;
        custom_domain(&tenant, &format!("www.{slug}.test"), true).await;
        custom_domain(&tenant, &format!("new.{slug}.test"), false).await;
    }
}

#[laravel::test(app = create)]
async fn the_list_reads_as_often_for_four_tenants_as_for_one(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;
    let acme = tenant_row("acme", TenantStatus::Active).await;
    custom_domain(&acme, "www.acme.test", true).await;
    let list = || json_client(app.get("/admin/tenants").acting_as(&ada));
    list().await.assert_ok();

    let one = queries_of(list()).await;
    more_tenants().await;
    let four = queries_of(list()).await;

    assert_eq!((one, four), (BUDGET_LIST, BUDGET_LIST));
    Ok(())
}

#[laravel::test(app = create)]
async fn a_tenants_page_reads_as_often_for_three_domains_as_for_one(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;
    let acme = TestTenant::at("acme", "www.acme.test", true).await;
    let path = format!("/admin/tenants/{}", acme.tenant.id);
    let shown = || json_client(app.get(&path).acting_as(&ada));
    shown().await.assert_ok();

    let one = queries_of(shown()).await;
    custom_domain(&acme.tenant, "shop.acme.test", true).await;
    custom_domain(&acme.tenant, "new.acme.test", false).await;
    let three = queries_of(shown()).await;

    assert_eq!((one, three), (BUDGET_SHOW, BUDGET_SHOW));
    acme.drop().await;
    Ok(())
}

#[cfg(feature = "ui")]
#[laravel::test(app = create)]
async fn as_pages_they_read_as_often_as_their_json(app: Application) -> laravel::Result<()> {
    let ada = User::operator().await?;
    let acme = TestTenant::at("acme", "www.acme.test", true).await;
    let list = || app.get("/admin/tenants").acting_as(&ada);
    let path = format!("/admin/tenants/{}", acme.tenant.id);
    let shown = || app.get(&path).acting_as(&ada);
    list().await.assert_ok();
    shown().await.assert_ok();

    let list_of_one = queries_of(list()).await;
    let page_of_one = queries_of(shown()).await;
    more_tenants().await;
    custom_domain(&acme.tenant, "shop.acme.test", true).await;
    let list_of_four = queries_of(list()).await;
    let page_of_two = queries_of(shown()).await;

    assert_eq!((list_of_one, list_of_four), (BUDGET_LIST, BUDGET_LIST));
    assert_eq!((page_of_one, page_of_two), (BUDGET_SHOW, BUDGET_SHOW));
    acme.drop().await;
    Ok(())
}
