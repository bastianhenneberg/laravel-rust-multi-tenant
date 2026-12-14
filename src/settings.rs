//! What the application chose, and what the package read from its configuration at start.

use std::ffi::OsString;
use std::net::SocketAddr;
use std::path::PathBuf;

use laravel::config::database::ConnectionConfig;

use crate::CurrentTenant;
use crate::domains::DomainChecks;

/// The package's settings, an instance in the container.
#[derive(Debug, Clone)]
pub(crate) struct Settings {
    /// The hosts of the application itself, which answer outside every tenant: the host in `APP_URL` unless set.
    pub(crate) central_hosts: Vec<String>,
    /// The scheme in `APP_URL`, which a redirect to a tenant's primary host keeps.
    pub(crate) scheme: String,
    /// The connections each tenant's pool keeps open at most.
    pub(crate) pool_size: u32,
    /// The connection the central tables live on: the application's default.
    pub(crate) central: String,
    /// The central connection's configuration, which a tenant's connection copies with its own database and role.
    pub(crate) base: Option<ConnectionConfig>,
    /// The tenant this process runs for, when `tenants:work` started it; then the default connection is the tenant's.
    pub(crate) process_tenant: Option<CurrentTenant>,
    /// The program and its first arguments that a tenant's process runs; this program itself unless set.
    pub(crate) program: Vec<OsString>,
    /// The domain a new tenant's subdomain is made under: the host in `APP_URL` unless set.
    pub(crate) subdomain_base: Option<String>,
    /// Labels no tenant may have, besides the package's own.
    pub(crate) reserved: Vec<String>,
    /// The application's command a new tenant's process runs after its migrations.
    pub(crate) setup_command: Option<String>,
    /// How often the tenants' own domains are checked.
    pub(crate) domain_checks: DomainChecks,
    /// The DNS servers the checks ask; the system's unless set.
    pub(crate) nameservers: Vec<SocketAddr>,
    /// The questions `/tenancy/tls-ask` answers each second at most.
    pub(crate) tls_asks_per_second: u32,
    /// The folder a deleted tenant's database is dumped to before it is dropped.
    pub(crate) deleted_dumps: PathBuf,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            central_hosts: Vec::new(),
            scheme: "https".to_owned(),
            pool_size: 3,
            central: String::new(),
            base: None,
            process_tenant: None,
            program: Vec::new(),
            subdomain_base: None,
            reserved: Vec::new(),
            setup_command: None,
            domain_checks: DomainChecks::default(),
            nameservers: Vec::new(),
            tls_asks_per_second: 20,
            deleted_dumps: PathBuf::new(),
        }
    }
}

impl Settings {
    /// Whether `host`, lowercase and without a port, is one of the application's own.
    pub(crate) fn is_central(&self, host: &str) -> bool {
        self.central_hosts.iter().any(|central| central == host)
    }
}
