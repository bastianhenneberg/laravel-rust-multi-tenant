//! What the application chose, and what the package read from its configuration at start.

use laravel::config::database::ConnectionConfig;

/// The package's settings, an instance in the container.
#[derive(Debug, Clone)]
pub(crate) struct Settings {
    /// The hosts of the application itself, which answer outside every tenant: the host in `APP_URL` unless set.
    pub(crate) central_hosts: Vec<String>,
    /// The connections each tenant's pool keeps open at most.
    pub(crate) pool_size: u32,
    /// The connection the central tables live on: the application's default.
    pub(crate) central: String,
    /// The central connection's configuration, which a tenant's connection copies with its own database and role.
    pub(crate) base: Option<ConnectionConfig>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            central_hosts: Vec::new(),
            pool_size: 3,
            central: String::new(),
            base: None,
        }
    }
}

impl Settings {
    /// Whether `host`, lowercase and without a port, is one of the application's own.
    pub(crate) fn is_central(&self, host: &str) -> bool {
        self.central_hosts.iter().any(|central| central == host)
    }
}
