//! What would let tenants share data keeps the application from starting.

use std::path::PathBuf;

use laravel::config::filesystems::LocalDisk;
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

#[laravel::test]
async fn a_folder_for_dumps_that_is_the_applications_own_or_served_stops_the_boot() {
    for (provider, fault) in [
        (
            (|| TenancyServiceProvider::new().keep_deleted_in("")) as fn() -> TenancyServiceProvider,
            "the application's base path or a folder above it",
        ),
        (
            || TenancyServiceProvider::new().keep_deleted_in("."),
            "the application's base path or a folder above it",
        ),
        (
            || TenancyServiceProvider::new().keep_deleted_in("storage/.."),
            "the application's base path or a folder above it",
        ),
        (
            || TenancyServiceProvider::new().keep_deleted_in(".."),
            "the application's base path or a folder above it",
        ),
        (
            || TenancyServiceProvider::new().keep_deleted_in("/"),
            "the application's base path or a folder above it",
        ),
        (
            || TenancyServiceProvider::new().keep_deleted_in(env!("CARGO_MANIFEST_DIR")),
            "the application's base path or a folder above it",
        ),
        (
            || TenancyServiceProvider::new().keep_deleted_in("storage"),
            "is `storage` itself",
        ),
        (
            || TenancyServiceProvider::new().keep_deleted_in("./storage/app/../"),
            "is `storage` itself",
        ),
        (
            || TenancyServiceProvider::new().keep_deleted_in("public"),
            "which the application serves over HTTP",
        ),
        (
            || TenancyServiceProvider::new().keep_deleted_in("public/deleted"),
            "which the application serves over HTTP",
        ),
        (
            || TenancyServiceProvider::new().keep_deleted_in("storage/app/public/deleted"),
            "which the application serves over HTTP",
        ),
    ] {
        let error = common::configure_with(provider)
            .create()
            .boot()
            .await
            .expect_err("the folder should stop the boot")
            .to_string();
        assert!(error.contains(fault), "{error}");
        assert!(error.contains("keep_deleted_in"), "{error}");
    }
}

/// Why the application doesn't boot with a disk `images` and the dumps on it.
async fn fault_with_images_on(disk: LocalDisk) -> Option<String> {
    common::configure_with(|| TenancyServiceProvider::new().keep_deleted_in("storage/app/images/deleted"))
        .with_config(move |config, _| {
            config.filesystems.add_disk("images", disk);
        })
        .create()
        .boot()
        .await
        .err()
        .map(|error| error.to_string())
}

#[laravel::test]
async fn a_folder_for_dumps_on_a_disk_the_application_serves_stops_the_boot() {
    for disk in [
        LocalDisk::new("storage/app/images").mount("/images").public(),
        LocalDisk::new("storage/app/images").mount("/images"),
    ] {
        let error = fault_with_images_on(disk)
            .await
            .expect("a folder on a served disk should stop the boot");
        assert!(
            error.contains(
                "/storage/app/images`, which the application serves over HTTP as the disk `images` at `/images`, so a \
                 deleted tenant's data would be served by the application"
            ),
            "{error}"
        );
    }
    assert_eq!(fault_with_images_on(LocalDisk::new("storage/app/images")).await, None);
}

/// A folder outside the application, a link to it, and a disk served from it.
#[cfg(unix)]
fn outside() -> PathBuf {
    std::env::temp_dir().join(format!("tenancy-test-{}-served", std::process::id()))
}

#[cfg(unix)]
#[laravel::test]
async fn a_folder_for_dumps_reached_through_a_link_is_checked_where_the_link_leads() {
    let served = outside().join("served");
    let link = outside().join("link");
    std::fs::create_dir_all(&served).unwrap();
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(&served, &link).unwrap();

    let booted =
        common::configure_with(|| TenancyServiceProvider::new().keep_deleted_in(outside().join("link/deleted")))
            .with_config(|config, _| {
                config.filesystems.add_disk(
                    "outside",
                    LocalDisk::new(outside().join("served")).mount("/outside").public(),
                );
            })
            .create()
            .boot()
            .await;
    std::fs::remove_dir_all(outside()).unwrap();

    let error = booted
        .expect_err("a link into a served disk should stop the boot")
        .to_string();
    assert!(
        error.contains("which the application serves over HTTP as the disk `outside`"),
        "{error}"
    );
}

#[laravel::test]
async fn a_router_that_boots_at_its_first_request_keeps_the_fault_out_of_the_answer() {
    use laravel::axum::body::{Body, to_bytes};
    use laravel::axum::http::{Request, StatusCode};
    use tower::ServiceExt as _;

    let router = common::configure_with(|| TenancyServiceProvider::new().keep_deleted_in("public/deleted"))
        .with_env("APP_DEBUG", "false")
        .create()
        .into_router();
    let request = Request::get(format!("http://{}/api/whoami", common::CENTRAL))
        .header("host", common::CENTRAL)
        .header("accept", "application/json")
        .body(Body::empty())
        .unwrap();
    let response = router.oneshot(request).await.unwrap();

    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body = String::from_utf8_lossy(&body);
    assert!(!body.contains("tenancy") && !body.contains("keep_deleted_in"), "{body}");
}

/// A link into a folder below a served disk, so that `..` behind it is the disk itself.
#[cfg(unix)]
fn behind() -> PathBuf {
    std::env::temp_dir().join(format!("tenancy-test-{}-behind", std::process::id()))
}

#[cfg(unix)]
#[laravel::test]
async fn a_folder_for_dumps_reached_through_dot_dot_behind_a_link_is_checked_where_the_kernel_leads() {
    let link = behind().join("link");
    std::fs::create_dir_all(behind().join("served/below")).unwrap();
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(behind().join("served/below"), &link).unwrap();

    let booted =
        common::configure_with(|| TenancyServiceProvider::new().keep_deleted_in(behind().join("link/../deleted")))
            .with_config(|config, _| {
                config.filesystems.add_disk(
                    "behind",
                    LocalDisk::new(behind().join("served")).mount("/behind").public(),
                );
            })
            .create()
            .boot()
            .await;
    std::fs::remove_dir_all(behind()).unwrap();

    let error = booted
        .expect_err("`..` behind a link into a served disk should stop the boot")
        .to_string();
    assert!(
        error.contains("which the application serves over HTTP as the disk `behind`"),
        "{error}"
    );
}

#[laravel::test]
async fn a_folder_for_dumps_of_its_own_boots() {
    for provider in [
        TenancyServiceProvider::new as fn() -> TenancyServiceProvider,
        || TenancyServiceProvider::new().keep_deleted_in("storage/app/tenants/deleted"),
        || TenancyServiceProvider::new().keep_deleted_in("storage/app"),
        || TenancyServiceProvider::new().keep_deleted_in("../tenant-dumps"),
        || TenancyServiceProvider::new().keep_deleted_in("/var/backups/tenants"),
    ] {
        let booted = common::configure_with(provider).create().boot().await;
        assert!(booted.is_ok(), "{booted:?}");
    }
}

/// An application deployed as releases: `current` links to the release, whose `storage` links to a shared one, and
/// `public/storage` to the public disk in it.
#[cfg(unix)]
fn deployed() -> PathBuf {
    std::env::temp_dir().join(format!("tenancy-test-{}-deployed", std::process::id()))
}

#[cfg(unix)]
fn deploy() {
    use std::os::unix::fs::symlink;
    let root = deployed();
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("releases/1/public")).unwrap();
    std::fs::create_dir_all(root.join("shared/storage/app/public")).unwrap();
    symlink("../../shared/storage", root.join("releases/1/storage")).unwrap();
    symlink("../storage/app/public", root.join("releases/1/public/storage")).unwrap();
    symlink("releases/1", root.join("current")).unwrap();
}

/// Why the deployed application doesn't boot with `provider`.
#[cfg(unix)]
async fn deployed_fault(provider: fn() -> TenancyServiceProvider) -> Option<String> {
    common::configure_with(provider)
        .with_env("APP_BASE_PATH", deployed().join("current").display().to_string())
        .create()
        .boot()
        .await
        .err()
        .map(|error| error.to_string())
}

#[cfg(unix)]
#[laravel::test]
async fn an_application_deployed_through_links_boots_and_its_served_folders_are_found_through_them() {
    deploy();

    let default = deployed_fault(TenancyServiceProvider::new).await;
    let through_public =
        deployed_fault(|| TenancyServiceProvider::new().keep_deleted_in("public/storage/deleted")).await;
    let shared = deployed_fault(|| {
        TenancyServiceProvider::new().keep_deleted_in(deployed().join("shared/storage/app/public/deleted"))
    })
    .await;
    std::fs::remove_dir_all(deployed()).unwrap();

    assert_eq!(default, None);
    for error in [through_public, shared] {
        let error = error.expect("a folder on the public disk should stop the boot");
        assert!(
            error.contains("serves over HTTP as the disk `public` at `/storage`"),
            "{error}"
        );
    }
}
