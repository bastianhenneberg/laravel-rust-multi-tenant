//! Stand-in for wish F8, a context of its own for work in another tenant's database.
//!
//! What the framework remembers for the length of a request, a command or a job, it keeps in that work's context: the
//! values of feature flags, by flag and scope, what `laravel::once` computed, and what `laravel::context::add`
//! attached. None of it knows which database it came from. Work for a tenant inside a central request, such as the
//! console reading a tenant's modules, would see the values the request read centrally, and leave the tenant's behind
//! for the request to read afterwards. So [`crate::run`] runs the work in a fresh context of the same application, as a
//! job run at once gets one, in the caller's database transaction.
//!
//! Only what the work names reaches it: the tenant, which `run` notes again, and the language `lang::set_locale` chose,
//! which [`fresh`] hands on, as a job that is dispatched gets it. Not the request's signed-in account, its session or
//! its token: an account of the application's own hosts is nobody in the tenant's database.
//!
//! A context's `on_finish` callbacks run only for the one that owns its work, which `Context::scope` doesn't: they
//! would be dropped without a word. So the work runs with [`to_its_end`], as a job's does.
//!
//! laravel-rust 0.5 makes such a context only for its own crates, through `laravel_core::context::Internals`, which the
//! `laravel` crate doesn't export; this package reaches it through a dependency on the core crate, `laravel-rust-core`,
//! of the very version the framework pins. Once laravel-rust offers it, such as `Context::fresh()` or an
//! `Application::scope` that needs no `Application`, call that here and drop the dependency.

use laravel::context::Context;
use laravel_core::context::Internals;

/// A fresh context of the application whose work runs now, in its database transaction and its language.
pub(crate) fn fresh() -> laravel::Result<Context> {
    let here = here()?;
    let fresh = here.fresh();
    if let Some(locale) = here.locale() {
        fresh.set_locale(locale);
    }
    Ok(fresh)
}

/// Runs `work` as what the context it is in was made for, then the callbacks `work` registered with
/// `laravel::context::on_finish`. They run where this is called: on the default connection of that moment, so call it
/// inside the tenant's, or a callback would write to the central database.
pub(crate) async fn to_its_end<T>(work: impl Future<Output = T>) -> laravel::Result<T> {
    Ok(here()?.run_work(work).await)
}

/// The context of the work that runs now, with its default connection.
fn here() -> laravel::Result<Context> {
    Context::current().ok_or_else(|| laravel::Error::msg("tenancy: a tenant's work runs inside the application"))
}
