//! Which tenant a request is for: the one that answers at its host.

use std::net::{IpAddr, SocketAddr};

use laravel::axum::extract::ConnectInfo;
use laravel::http::{Method, Middleware, Next, Redirect, Request, Response};
use laravel::rate_limit::{self, Limit};

use crate::connection::register;
use crate::domains::host_name;
use crate::scope::serve;
use crate::settings::Settings;
use crate::{Tenant, TenantStatus};

/// The path at which the web server asks whether it may get a certificate for a host.
pub(crate) const TLS_ASK: &str = "/tenancy/tls-ask";

/// Finds the tenant at the request's host and runs the rest of the request as that tenant. The application's own hosts
/// pass outside every tenant; any other host answers `404` before anything reads the request, the host check the
/// framework's `TrustHosts` would make (see `framework_gaps::trusted_hosts`). A suspended tenant answers `503`, one
/// still being made or being deleted `404`. A tenant's host that isn't its primary one answers `308` to the same path
/// there.
///
/// The first global middleware, where the framework's host check stood, so an unknown host is turned away before CORS
/// or anything else answers it; the session, the authentication and every handler run inside the tenant's scope. It
/// also answers the web server's question at [`TLS_ASK`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct IdentifyTenant;

impl Middleware for IdentifyTenant {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let settings = laravel::resolve::<Settings>().await?;
        if is_tls_ask(&request) {
            return tls_ask(&request, &settings).await;
        }
        let host = request.host().to_ascii_lowercase();
        if settings.is_central(&host) {
            return Ok(next.run(request).await);
        }
        let Some((tenant, primary)) = Tenant::answering(&host).await? else {
            return Err(laravel::abort(404).context(format!("no tenant answers at `{host}`")));
        };
        match tenant.status {
            TenantStatus::Active => {}
            TenantStatus::Suspended => {
                return Err(laravel::abort(503).context(format!("the tenant `{}` is suspended", tenant.slug)));
            }
            TenantStatus::Provisioning => {
                return Err(laravel::abort(404).context(format!("the tenant `{}` is still being made", tenant.slug)));
            }
            TenantStatus::Deleting => {
                return Err(laravel::abort(404).context(format!("the tenant `{}` is being deleted", tenant.slug)));
            }
        }
        if let Some(primary) = primary.filter(|primary| *primary != host) {
            // The target's host comes from the database, never from the request: no host a client sends is echoed back.
            let path = request.uri().path_and_query().map_or("/", |path| path.as_str());
            return Ok(Response::new(
                Redirect::to(format!("{}://{primary}{path}", settings.scheme)).status(308),
            ));
        }
        let connection = register(&tenant, &settings)?;
        Ok(serve(&tenant, connection, next.run(request)).await)
    }
}

/// Whether the request is the web server's own question: made to [`TLS_ASK`] at a loopback address, from a loopback
/// address, not passed on by a proxy. A web server passes a customer's host on to the application and adds forwarded
/// headers, so no request from outside meets all three. The framework drops the forwarded headers of a peer it doesn't
/// trust before any middleware sees them, so the last check needs the application to trust its web server on the same
/// machine, as it does to know its visitors' addresses.
fn is_tls_ask(request: &Request) -> bool {
    request.method() == Method::GET
        && request.path() == TLS_ASK
        && request.header("host").is_some_and(is_loopback_authority)
        && request
            .extension::<ConnectInfo<SocketAddr>>()
            .is_some_and(|peer| peer.0.ip().to_canonical().is_loopback())
        && request.header("forwarded").is_none()
        && request.header("x-forwarded-for").is_none()
}

/// Whether a `Host` header names a loopback address, such as `127.0.0.1:8000` or `[::1]:8000`.
fn is_loopback_authority(authority: &str) -> bool {
    let address = match authority.strip_prefix('[') {
        Some(rest) => rest.split_once(']').map(|(address, _)| address),
        None => authority.split(':').next(),
    };
    address
        .and_then(|address| address.parse::<IpAddr>().ok())
        .is_some_and(|address| address.is_loopback())
}

/// `200` when the web server may get a certificate for `?domain=`: an application's own host, or a verified host of an
/// active tenant, however many other names are asked at the same time. `404` for every other name, and `429` once too
/// many of those come in a second, so that a client trying made-up names at the web server can't hold up a tenant's
/// certificate, while its flood ends at the limit.
async fn tls_ask(request: &Request, settings: &Settings) -> laravel::Result<Response> {
    let asked = request
        .uri()
        .query()
        .and_then(|query| {
            url::form_urlencoded::parse(query.as_bytes())
                .find(|(name, _)| name == "domain")
                .map(|(_, value)| value.into_owned())
        })
        .unwrap_or_default();
    // An application's own host may be a name no customer's domain may be, such as `localhost`.
    if settings.is_central(&asked.trim().trim_end_matches('.').to_ascii_lowercase()) {
        return Ok(Response::new(()));
    }
    let refusal = match host_name(&asked) {
        Ok(host) => match Tenant::serving(&host).await? {
            Some(tenant) if tenant.status == TenantStatus::Active => return Ok(Response::new(())),
            _ => format!("no active tenant answers at `{host}`"),
        },
        Err(_) => format!("`{asked}` is no host name"),
    };
    rate_limit::attempt("tenancy:tls-ask", Limit::per_second(settings.tls_asks_per_second)).await??;

    Err(laravel::abort(404).context(refusal))
}
