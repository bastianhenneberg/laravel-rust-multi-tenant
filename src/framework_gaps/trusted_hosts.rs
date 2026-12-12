//! Stand-in for wish F6, trusted hosts decided at run time.
//!
//! The framework's `TrustHosts` takes a fixed list, and a customer's domain is added while the application runs. So the
//! package takes it out, and [`IdentifyTenant`](crate::identify::IdentifyTenant) makes its check instead: a request
//! for a host that is neither the application's nor a tenant's verified one answers `404` before anything builds a URL
//! from it.
//!
//! Once laravel-rust lets the application answer the check at run time (`TrustHosts::with(|host| …)`), keep
//! `TrustHosts` in place, answer it with the hosts `Tenant::serving` finds, and delete this file.

use laravel::container::Registrar;
use laravel::http::middleware::TrustHosts;

/// Takes the framework's host check out, so a tenant's host gets as far as the identification.
pub(crate) fn replace(app: &mut Registrar) {
    app.middleware().remove::<TrustHosts>();
}
