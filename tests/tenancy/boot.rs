//! What would let tenants share data keeps the application from starting.

use laravel_rust_multi_tenant::TenancyServiceProvider;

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
        (
            &[("DB_CACHE_LOCK_CONNECTION", "postgres")],
            "the cache store `database` names a connection",
        ),
        (
            &[("DB_QUEUE_FAILED_CONNECTION", "postgres")],
            "the failed jobs' table names a connection",
        ),
        (
            &[("FEATURE_STORE", "memory")],
            "the feature store has to be on the database",
        ),
        (
            &[("DB_FEATURE_CONNECTION", "postgres")],
            "the feature store names a connection",
        ),
        (
            &[("WORKFLOW_STORE", "memory")],
            "the workflow store `memory` has to be on the database",
        ),
        (
            &[("DB_WORKFLOW_CONNECTION", "postgres")],
            "the workflow store `database` names a connection",
        ),
        (&[("SESSION_DOMAIN", ".example.test")], "leave `SESSION_DOMAIN` unset"),
        (&[("DB_READ_HOSTS", "replica:5432")], "tenants have no replicas"),
        (
            &[("DB_WRITE_URL", "postgres://primary/app")],
            "tenants have no replicas",
        ),
        (
            &[
                ("BROADCAST_CONNECTION", "reverb"),
                ("REVERB_APP_ID", "app"),
                ("REVERB_APP_KEY", "key"),
                ("REVERB_APP_SECRET", "secret"),
            ],
            "tenants can't broadcast yet",
        ),
        (
            &[("BROADCAST_QUEUE_CONNECTION", "redis")],
            "the queue connection `redis` is on Redis",
        ),
        (
            &[(
                "DATABASE_URL",
                "postgres://central.test/laravel?user=postgres&password=x",
            )],
            "would override a tenant's role",
        ),
    ] {
        let error = boot_fault(envs)
            .await
            .unwrap_or_else(|| panic!("{envs:?} should stop the boot"));
        assert!(error.contains(fault), "{envs:?}: {error}");
    }
}

#[laravel::test]
async fn an_ipv6_address_is_a_host_of_the_applications_own() {
    assert_eq!(boot_fault(&[("APP_URL", "http://[::1]:8000")]).await, None);

    let error = common::configure_with(|| TenancyServiceProvider::new().central_hosts(["[::1]:8080"]))
        .create()
        .boot()
        .await
        .expect_err("an IPv6 central host with a port should stop the boot")
        .to_string();
    assert!(error.contains("has a port or a trailing dot"), "{error}");
}

#[laravel::test]
async fn a_domain_for_subdomains_with_a_port_or_a_trailing_dot_stops_the_boot_and_names_where_it_comes_from() {
    let from_app_url = common::configure_with(|| TenancyServiceProvider::new().central_hosts([common::CENTRAL]))
        .with_envs([("APP_URL", "http://example.test.")])
        .create()
        .boot()
        .await
        .expect_err("an APP_URL with a trailing dot should stop the boot")
        .to_string();
    let from_subdomains_of = common::configure_with(|| TenancyServiceProvider::new().subdomains_of("example.test."))
        .create()
        .boot()
        .await
        .expect_err("a domain for subdomains with a trailing dot should stop the boot")
        .to_string();
    let with_a_port = common::configure_with(|| TenancyServiceProvider::new().subdomains_of("example.test:8080"))
        .create()
        .boot()
        .await
        .expect_err("a domain for subdomains with a port should stop the boot")
        .to_string();

    assert!(
        from_app_url.contains("subdomains `example.test.`, from `APP_URL`, has a port or a trailing dot"),
        "{from_app_url}"
    );
    assert!(
        from_subdomains_of.contains("subdomains `example.test.`, from `subdomains_of`, has a port or a trailing dot"),
        "{from_subdomains_of}"
    );
    assert!(
        with_a_port.contains("subdomains `example.test:8080`, from `subdomains_of`, has a port or a trailing dot"),
        "{with_a_port}"
    );
}

#[laravel::test]
async fn batches_on_a_connection_of_their_own_stop_the_boot() {
    let error = common::configure_with(TenancyServiceProvider::new)
        .with_config(|config, _| config.queue.batches.connection = Some("postgres".to_owned()))
        .create()
        .boot()
        .await
        .expect_err("batches on a connection of their own should stop the boot")
        .to_string();
    assert!(error.contains("the job batches' table names a connection"), "{error}");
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

    let error = common::configure_with(|| TenancyServiceProvider::new().central_hosts(["admin.example.test:8080"]))
        .create()
        .boot()
        .await
        .expect_err("a central host with a port should stop the boot")
        .to_string();
    assert!(error.contains("has a port or a trailing dot"), "{error}");

    let error = common::configure_with(|| TenancyServiceProvider::new().central_hosts(["admin.example.test."]))
        .create()
        .boot()
        .await
        .expect_err("a central host with a trailing dot should stop the boot")
        .to_string();
    assert!(error.contains("has a port or a trailing dot"), "{error}");

    let error = boot_fault(&[("APP_URL", "/relative")])
        .await
        .expect("no own host should stop the boot");
    assert!(error.contains("no host of the application's own"), "{error}");
}
