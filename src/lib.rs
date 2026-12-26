//! Tenants for Laravel for Rust applications: one PostgreSQL database per tenant, found by the host a request is made
//! to.
//!
//! This is a community package. It is not made, maintained or endorsed by Laravel.
//!
//! Early and moving with Laravel for Rust (0.x). A minor version can break your code; every break is listed in the
//! [CHANGELOG] with the steps to upgrade. Security fixes go to the latest minor version: report a vulnerability
//! privately as described in [SECURITY.md].
//!
//! [CHANGELOG]: https://github.com/bastianhenneberg/laravel-rust-multi-tenant/blob/main/CHANGELOG.md
//! [SECURITY.md]: https://github.com/bastianhenneberg/laravel-rust-multi-tenant/blob/main/SECURITY.md
//!
//! The application keeps its own database for what is about all tenants: the `tenants` and `tenant_domains` tables, and
//! its own pages under its own hosts. Each tenant has a database of its own on the same server, with a role that no
//! other tenant shares and that opens no other tenant's database. A request to one of a tenant's verified hosts runs as
//! that tenant: every query, the session, the cache and the queue go to its database, without a `tenant_id` column
//! anywhere.
//!
//! ```no_run
//! # use laravel::Application;
//! use laravel_rust_multi_tenant::TenancyServiceProvider;
//!
//! Application::configure().with_providers(|providers| {
//!     providers.add(TenancyServiceProvider::new().central_hosts(["admin.example.com"]));
//! });
//! ```
//!
//! The sections below set tenants up step by step and then say how they run, in detail.
//!
#![doc = include_str!("../docs/guide.md")]
#![warn(
    missing_docs,
    missing_debug_implementations,
    clippy::clone_on_ref_ptr,
    clippy::missing_errors_doc,
    clippy::must_use_candidate
)]

mod commands;
mod connection;
mod deletion;
mod domains;
mod framework_gaps;
pub mod http;
mod identify;
#[cfg(feature = "mcp")]
pub mod mcp;
pub(crate) mod operation;
mod operator;
mod provision;
mod refusal;
mod scope;
mod settings;
mod stores;
mod tenant;
#[cfg(test)]
mod texts;
#[cfg(feature = "ui")]
mod ui;

use std::ffi::OsString;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::OnceLock;

use laravel::auth::Authenticate;
use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;
use laravel::prelude::Router;

pub use connection::{connection_name, forget};
pub use deletion::{DeleteTenant, TenantDeleted, delete, delete_queued};
pub use domains::{CheckDomain, DomainChecks, DomainLapsed, Verification};
pub use laravel_rust_support::{Text, text};
pub use operation::{NewTenantInput, TenantFilter};
pub use operator::{TenantAction, TenantChange, TenantChoice, TenantOperator, TenantSetting, is_central};
pub use provision::{DiscardTenant, NewTenant, ProvisionTenant, QUEUE, create, create_queued, discard};
pub use refusal::Refusal;
pub use scope::{CurrentTenant, current, run};
pub use tenant::{DomainKind, Tenant, TenantDomain, TenantStatus};
#[cfg(feature = "ui")]
pub use ui::assert_ui_current;

use crate::settings::Settings;

laravel::db::migrations!(fn migrations = "database/migrations");

/// Adds tenants to an application: the central tables, the identification of the tenant by host, and the checks that
/// keep the application from starting where tenants would share data.
#[derive(Debug, Default)]
pub struct TenancyServiceProvider {
    central_hosts: Vec<String>,
    pool_size: Option<u32>,
    program: Vec<OsString>,
    subdomains_of: Option<String>,
    reserved: Vec<String>,
    setup_command: Option<String>,
    domain_checks: DomainChecks,
    nameservers: Vec<SocketAddr>,
    tls_asks_per_second: Option<u32>,
    deleted_dumps: Option<PathBuf>,
    fault: OnceLock<String>,
}

impl TenancyServiceProvider {
    /// Tenants with the defaults: the host in `APP_URL` as the application's own, three connections per tenant at
    /// most.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The hosts of the application itself, which answer outside every tenant, instead of the host in `APP_URL`. Each
    /// a name such as `admin.example.com`, without a port, a name outside ASCII in Punycode.
    #[must_use]
    pub fn central_hosts(mut self, hosts: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.central_hosts = hosts.into_iter().map(|host| host.into().to_ascii_lowercase()).collect();
        self
    }

    /// Keep at most `size` connections open per tenant; three unless set. A pool unused for a minute closes them.
    #[must_use]
    pub fn pool_size(mut self, size: u32) -> Self {
        self.pool_size = Some(size);
        self
    }

    /// The program, with its first arguments, that `tenants:work`, `tenants:schedule` and `tenants:migrate` start for a
    /// tenant, followed by the command; the running program itself unless set, as a wrapper or a test needs.
    #[must_use]
    pub fn program(mut self, command: impl IntoIterator<Item = impl Into<OsString>>) -> Self {
        self.program = command.into_iter().map(Into::into).collect();
        self
    }

    /// The domain new tenants get their subdomain under, such as `example.com` for `acme.example.com`, instead of the
    /// host in `APP_URL`. As a request's host, it has no port and no dot at its end: with one, the application doesn't
    /// boot.
    #[must_use]
    pub fn subdomains_of(mut self, domain: impl Into<String>) -> Self {
        self.subdomains_of = Some(domain.into().to_ascii_lowercase());
        self
    }

    /// Subdomain labels no tenant may have, besides `www`, `admin`, `api`, the mail and name server labels, and the
    /// first label of each central host.
    #[must_use]
    pub fn reserved(mut self, labels: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.reserved = labels
            .into_iter()
            .map(|label| label.into().to_ascii_lowercase())
            .collect();
        self
    }

    /// The application's command that [`create`] runs in a new tenant's process after its migrations, as
    /// `<command> --no-interaction`, with `--admin <email>` when the tenant has a first administrator: to make their
    /// account and send them the link to their first password, from the tenant's own host.
    #[must_use]
    pub fn setup_command(mut self, command: impl Into<String>) -> Self {
        self.setup_command = Some(command.into());
        self
    }

    /// How often the tenants' own domains are checked, instead of a new one every 10 minutes for 72 hours, a proven one
    /// daily, and one whose record is gone for 7 days no longer answering.
    #[must_use]
    pub const fn domain_checks(mut self, checks: DomainChecks) -> Self {
        self.domain_checks = checks;
        self
    }

    /// The DNS servers the domain checks ask, such as `"192.0.2.53:53".parse()?`, instead of the system's: for a server
    /// whose own resolver sees a split view of DNS.
    #[must_use]
    pub fn nameservers(mut self, servers: impl IntoIterator<Item = SocketAddr>) -> Self {
        self.nameservers = servers.into_iter().collect();
        self
    }

    /// The names `/tenancy/tls-ask` turns down each second at most, in each process of the application, 20 unless set;
    /// past that it answers `429`, which a web server takes as no, without asking the database about each name. An
    /// application's own host and a tenant's are answered however many names come, except in the first flood after
    /// the process started while a database that answers slowly reads the hosts for the first time.
    #[must_use]
    pub const fn tls_asks_per_second(mut self, asks: u32) -> Self {
        self.tls_asks_per_second = Some(asks);
        self
    }

    /// The folder a deleted tenant's database is dumped to before it is dropped, instead of
    /// `storage/app/tenants/deleted`: one the application's user may write, kept as long as the dumps should be. A
    /// relative folder is under the application's base path (`APP_BASE_PATH`), as `storage` is.
    ///
    /// The folder belongs to the package, which makes it `0700` on every dump, and a dump holds all of a tenant's data.
    /// So the application doesn't start when the folder is its base path or one above it, `storage` itself, or in a
    /// folder it serves over HTTP: `public`, or the root of a local disk with a mount, also of one it serves only with
    /// signed URLs, which its code may hand out.
    #[must_use]
    pub fn keep_deleted_in(mut self, folder: impl Into<PathBuf>) -> Self {
        self.deleted_dumps = Some(folder.into());
        self
    }

    fn settings(&self, app: &Registrar) -> Settings {
        let config = app.config();
        let central = config.database.default.clone();
        let app_url = url::Url::parse(&config.app.url).ok();
        let central_hosts = if self.central_hosts.is_empty() {
            app_url
                .as_ref()
                .and_then(|url| url.host_str().map(str::to_owned))
                .into_iter()
                .collect()
        } else {
            self.central_hosts.clone()
        };
        Settings {
            central_hosts,
            scheme: app_url
                .as_ref()
                .map_or_else(|| Settings::default().scheme, |url| url.scheme().to_owned()),
            pool_size: self.pool_size.unwrap_or(Settings::default().pool_size),
            base: config.database.connections.get(&central).cloned(),
            central,
            process_tenant: config
                .section::<framework_gaps::tenant_processes::TenantProcess>()
                .tenant(),
            program: self.program.clone(),
            subdomain_base: self
                .subdomains_of
                .clone()
                .or_else(|| app_url.as_ref().and_then(|url| url.domain().map(str::to_owned))),
            reserved: self.reserved.clone(),
            setup_command: self.setup_command.clone(),
            domain_checks: self.domain_checks,
            nameservers: self.nameservers.clone(),
            tls_asks_per_second: self
                .tls_asks_per_second
                .unwrap_or(Settings::default().tls_asks_per_second),
            deleted_dumps: self.deleted_dumps.as_ref().map_or_else(
                || config.app.storage_path("app/tenants/deleted"),
                |folder| config.app.base_path.join(folder),
            ),
        }
    }

    /// The first thing that would let tenants share data or keep them from being reached.
    fn fault(&self, settings: &Settings, app: &Registrar) -> Option<String> {
        let Some(base) = &settings.base else {
            return Some(format!(
                "the default connection `{}` isn't configured",
                settings.central
            ));
        };
        if let Some(fault) = connection::central_fault(&base.source) {
            return Some(fault);
        }
        if base.write.is_some() || base.read.is_some() {
            return Some("tenants have no replicas: leave `DB_READ_HOSTS` and `DB_WRITE_URL` unset".to_owned());
        }
        if let Some(host) = settings
            .central_hosts
            .iter()
            .find(|host| has_port(host) || host.ends_with('.'))
        {
            return Some(format!(
                "the central host `{host}` has a port or a trailing dot, which a request's host never has"
            ));
        }
        if let Some(domain) = settings
            .subdomain_base
            .as_ref()
            .filter(|domain| has_port(domain) || domain.ends_with('.'))
        {
            let named_in = if self.subdomains_of.is_some() {
                "`subdomains_of`"
            } else {
                "`APP_URL`"
            };
            return Some(format!(
                "the domain of tenants' subdomains `{domain}`, from {named_in}, has a port or a trailing dot, which a \
                 request's host never has"
            ));
        }
        if settings.central_hosts.is_empty() {
            return Some("no host of the application's own: set `APP_URL`, or name them in `central_hosts`".to_owned());
        }
        if settings.pool_size == 0 {
            return Some("a tenant's pool needs at least one connection".to_owned());
        }
        if let Some(fault) = settings.domain_checks.fault() {
            return Some(fault.to_owned());
        }
        if settings.tls_asks_per_second == 0 {
            return Some("`tls_asks_per_second` needs at least 1".to_owned());
        }
        deletion::folder_fault(app.config(), &settings.deleted_dumps).or_else(|| stores::fault(app.config()))
    }
}

/// Whether `host` names a port; an IPv6 address in brackets has colons of its own.
fn has_port(host: &str) -> bool {
    if host.starts_with('[') {
        host.contains("]:")
    } else {
        host.contains(':')
    }
}

impl ServiceProvider for TenancyServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.translations(laravel::embed!("lang"));
        let settings = self.settings(app);
        if let Some(fault) = self.fault(&settings, app) {
            let _ = self.fault.set(fault);
        }
        // A stand-in, see `framework_gaps::tenant_processes`: a tenant's process has neither the central tables nor the
        // commands and the host check that need them.
        let in_tenant_process = settings.process_tenant.is_some();
        app.instance(settings);
        framework_gaps::migration_sets::add_central(app, in_tenant_process);
        if !in_tenant_process {
            app.discover(env!("CARGO_CRATE_NAME"));
            // Only the central scheduler: `tenants:schedule` runs the application's scheduler in each tenant's process
            // too, which has neither the command nor the domains.
            app.schedule()
                .command("tenants:domains:check")
                .every_minute()
                .without_overlapping();
            framework_gaps::trusted_hosts::replace(app);
            app.middleware().prepend(identify::IdentifyTenant);
            app.instance(identify::TlsAsks::default());
        }
    }

    fn boot(&self, _: &Container) -> impl Future<Output = laravel::Result<()>> + Send {
        let fault = self.fault.get().cloned();
        async move {
            if let Some(fault) = fault {
                return Err(laravel::Error::msg(format!("tenancy: {fault}")));
            }
            if laravel::resolve::<Settings>().await?.process_tenant.is_some() {
                provision::refuse_in_tenant_process()?;
                framework_gaps::tenant_processes::check_connection().await?;
            } else {
                provision::keep_to_this_process()?;
                framework_gaps::tenant_processes::mark_queued_jobs();
            }
            Ok(())
        }
    }
}

/// The console's routes, answered as JSON, and with the `ui` feature as pages to a browser.
///
/// `/tenants` (the list), `/tenants/create`, `/tenants/{tenant}` and what changes a tenant below it. Mount them among
/// the application's web routes under the prefix it chooses. Who may use them, the application answers through
/// [`TenantOperator::may_operate_tenants`]; to anyone else, at a tenant's host and in a tenant's process they answer
/// `404`.
///
/// ```no_run
/// # mod user { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/doctests/operator.rs")); }
/// # use user::User;
/// # laravel::Application::configure().with_routing(|routing, _| {
/// routing.web(|route| {
///     route.prefix("/super-admin").group(laravel_rust_multi_tenant::routes::<User>);
/// });
/// # });
/// ```
pub fn routes<U: TenantOperator>(route: &mut Router) {
    route
        .prefix("/tenants")
        .middleware(http::CentralOnly)
        .middleware(Authenticate)
        .middleware(http::MayOperate::<U>::new())
        .group(|route| {
            route.get("", http::index::<U>);
            route.get("/create", http::create::<U>);
            route.post("", http::store::<U>);
            route.get("/{tenant}", http::show::<U>);
            route.delete("/{tenant}", http::destroy::<U>);
            route.post("/{tenant}/suspension", http::suspend::<U>);
            route.delete("/{tenant}/suspension", http::activate::<U>);
            route.post("/{tenant}/domains", http::add_domain::<U>);
            route.delete("/{tenant}/domains/{domain}", http::remove_domain::<U>);
            route.put("/{tenant}/domains/{domain}/primary", http::make_primary::<U>);
            route.post("/{tenant}/domains/{domain}/checks", http::check_domain::<U>);
            route.put("/{tenant}/settings/{setting}", http::change_setting::<U>);
        });
}

// The README's example needs an application, so it compiles without running.
#[doc = include_str!("../docs/readme-examples.md")]
#[cfg(doctest)]
struct ReadmeExamples;
