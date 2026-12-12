//! What would let tenants share data keeps the application from starting.

use laravel_rust_tenancy::TenancyServiceProvider;

use crate::common;

async fn boot_fault(envs: &[(&'static str, &'static str)]) -> Option<String> {
    common::configure_with(TenancyServiceProvider::new)
        .with_envs(envs.iter().copied())
        .create()
        .boot()
        .await
        .err()
        .map(|error| error.to_string())
}

#[laravel::test]
async fn database_stores_boot() {
    assert_eq!(boot_fault(&[]).await, None);
    assert_eq!(boot_fault(&[("QUEUE_CONNECTION", "database")]).await, None);
}

#[laravel::test]
async fn a_store_tenants_would_share_stops_the_boot() {
    for (envs, fault) in [
        (
            &[("SESSION_DRIVER", "file")][..],
            "the session has to be on the database",
        ),
        (&[("SESSION_DRIVER", "cookie")], "the session has to be on the database"),
        (&[("SESSION_DRIVER", "redis")], "on Redis"),
        (&[("SESSION_CONNECTION", "postgres")], "names a connection of its own"),
        (
            &[("CACHE_STORE", "memory")],
            "the cache store `memory` has to be on the database",
        ),
        (&[("CACHE_STORE", "redis")], "on Redis"),
        (&[("QUEUE_CONNECTION", "redis")], "on Redis"),
        (
            &[("DB_QUEUE_CONNECTION", "postgres"), ("QUEUE_CONNECTION", "database")],
            "names a connection of its own",
        ),
    ] {
        let error = boot_fault(envs)
            .await
            .unwrap_or_else(|| panic!("{envs:?} should stop the boot"));
        assert!(error.contains(fault), "{envs:?}: {error}");
    }
}

#[laravel::test]
async fn tenants_need_postgres_and_a_host_of_the_applications_own() {
    let error = common::configure_with(|| TenancyServiceProvider::new().pool_size(0))
        .create()
        .boot()
        .await
        .expect_err("an empty pool should stop the boot")
        .to_string();
    assert!(error.contains("at least one connection"), "{error}");

    let error = boot_fault(&[("APP_URL", "/relative")])
        .await
        .expect("no own host should stop the boot");
    assert!(error.contains("no host of the application's own"), "{error}");
}
