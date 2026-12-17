//! Stand-in for wish F8, a context of its own for work in another tenant's database.
//!
//! What the framework remembers for the length of a request, a command or a job, it keeps in that work's context: the
//! values of feature flags, by flag and scope, what `laravel::once` computed, and what `laravel::context::add`
//! attached. None of it knows which database it came from. Work for a tenant inside a central request, such as the
//! console reading a tenant's modules, would see the values the request read centrally, and leave the tenant's behind
//! for the request to read afterwards. So [`crate::run`] runs the work in a fresh context of the same application, as a
//! job run at once gets one, in the caller's database transaction.
//!
//! Only what the work names reaches it: the tenant, which `run` notes again, and what lives outside the context, such
//! as the language a request chose, which is the task's own. Not the request's signed-in account, its session or its
//! token: an account of the application's own hosts is nobody in the tenant's database.
//!
//! laravel-rust 0.4 makes such a context only for its own crates, through `laravel_core::context::Internals`, which the
//! `laravel` crate doesn't export; this package reaches it through a dependency on the core crate, `laravel-rust-core`,
//! of the very version the framework pins. Once laravel-rust offers it, such as `Context::fresh()` or an
//! `Application::scope` that needs no `Application`, call that here and drop the dependency.

use laravel::context::Context;
use laravel_core::context::Internals;

/// A fresh context of the application whose work runs now, in its database transaction.
pub(crate) fn fresh() -> laravel::Result<Context> {
    Context::current()
        .map(|context| context.fresh())
        .ok_or_else(|| laravel::Error::msg("tenancy: a tenant's work runs inside the application"))
}
