//! Which tenant a request is for: the one that answers at its host.

use std::collections::HashSet;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use laravel::axum::extract::ConnectInfo;
use laravel::axum::http::uri::Authority;
use laravel::http::{Method, Middleware, Next, Redirect, Request, Response};

use crate::connection::register;
use crate::domains::{bare_host, host_name};
use crate::scope::{central, serve};
use crate::settings::Settings;
use crate::{Tenant, TenantDomain, TenantStatus};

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
        let Some(host) = named_host(&request) else {
            return Err(laravel::abort(404).context("the request names no host"));
        };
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

/// The host the request was made to, as the framework reads it; `None` when the request names no host the framework
/// takes. The framework then reads `localhost`, which may be one of the application's own hosts: a request that names
/// none is for no host of the application's.
fn named_host(request: &Request) -> Option<String> {
    let host = bare_host(&request.host());
    if host != LOCALHOST {
        return Some(host);
    }
    let forwarded = request
        .header("x-forwarded-host")
        .and_then(|hosts| hosts.split(',').next());
    let named = [
        forwarded,
        request.header("host"),
        request.uri().authority().map(Authority::as_str),
    ]
    .into_iter()
    .flatten()
    .any(|authority| {
        authority
            .trim()
            .parse::<Authority>()
            .is_ok_and(|authority| bare_host(authority.host()) == LOCALHOST && has_valid_port(&authority))
    });
    named.then_some(host)
}

/// Whether `authority` has no port or a port the framework takes; `http` keeps `localhost:abc` as an authority.
fn has_valid_port(authority: &Authority) -> bool {
    authority.port_u16().is_some() || authority.as_str() == authority.host()
}

/// The host the framework reads when a request names none it takes.
const LOCALHOST: &str = "localhost";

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
///
/// Up to the limit, each name is one query, so a host verified a moment ago counts at once. Past it, no name costs a
/// query of its own: the names are looked up among the hosts that answer, read once a second at most. While they are
/// being read, a host among those read last is answered at once; any other name waits for the reading.
/// The first flood after the process started, while a database that answers slowly reads the hosts for the first
/// time, is the one in which an active tenant's host can be turned down too.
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
    if settings.is_central(&bare_host(&asked)) {
        return Ok(Response::new(()));
    }
    let asks = laravel::resolve::<TlsAsks>().await?;
    let second = laravel::now().timestamp().as_second();
    // Only the spelling a request's host has: a name in Unicode or with an escaped dot reads as a tenant's host, but no
    // request is ever answered at it.
    let host = host_name(&asked).and_then(|host| {
        if host == bare_host(&asked) {
            Ok(host)
        } else {
            Err(crate::Refusal::HostName)
        }
    });
    if asks.is_flooded(second, settings.tls_asks_per_second) {
        let answers = match &host {
            Ok(host) => asks.answers(second, host).await?,
            Err(_) => false,
        };
        return if answers {
            Ok(Response::new(()))
        } else {
            Err(laravel::abort(429).context(format!("too many names asked: `{asked}` is turned down unread")))
        };
    }
    let refusal = match host {
        Ok(host) => match Tenant::serving(&host).await? {
            Some(tenant) if tenant.status == TenantStatus::Active => return Ok(Response::new(())),
            _ => format!("no active tenant answers at `{host}`"),
        },
        Err(_) => format!("`{asked}` is no host name"),
    };
    asks.refused(second);

    Err(laravel::abort(404).context(refusal))
}

/// The web server's questions this process turned down in the current second, and the hosts that answered when a
/// flood of them last needed to know: an instance in the container, so neither costs the database a query per name.
#[derive(Debug, Default)]
pub(crate) struct TlsAsks {
    state: Mutex<AskState>,
    reading: tokio::sync::Mutex<()>,
}

/// How long a name in a flood that isn't among the hosts read last waits for the hosts another question is reading,
/// before it is turned down: a slow database holds up no question longer, and Caddy asks again with the next
/// handshake.
const READING_WAIT: Duration = Duration::from_secs(1);

#[derive(Debug, Default)]
struct AskState {
    second: i64,
    refused: u32,
    answering: Option<(i64, Arc<HashSet<String>>)>,
}

impl TlsAsks {
    /// Whether this second's refusals reached `limit`.
    fn is_flooded(&self, second: i64, limit: u32) -> bool {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.second == second && state.refused >= limit
    }

    /// Counts a name turned down in `second`.
    fn refused(&self, second: i64) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.second != second {
            state.second = second;
            state.refused = 0;
        }
        state.refused = state.refused.saturating_add(1);
    }

    /// Whether `host` is a verified host of an active tenant, as read in `second`. One question reads the hosts; one
    /// asked meanwhile is answered from the hosts read last when `host` is among them, and otherwise waits for the
    /// reading, `false` when it doesn't come within [`READING_WAIT`].
    async fn answers(&self, second: i64, host: &str) -> laravel::Result<bool> {
        if let Some(hosts) = self.read_in(second) {
            return Ok(hosts.contains(host));
        }
        let _reading = match self.reading.try_lock() {
            Ok(reading) => reading,
            Err(_) if self.read_last().is_some_and(|hosts| hosts.contains(host)) => return Ok(true),
            Err(_) => match tokio::time::timeout(READING_WAIT, self.reading.lock()).await {
                Ok(reading) => reading,
                Err(_) => return Ok(false),
            },
        };
        if let Some(hosts) = self.read_in(second) {
            return Ok(hosts.contains(host));
        }
        let hosts: Arc<HashSet<String>> = Arc::new(
            central(
                TenantDomain::query()
                    .filter(!TenantDomain::verified_at.is_null())
                    .has_where(TenantDomain::tenant, Tenant::status.eq(TenantStatus::Active))
                    .get(),
            )
            .await?
            .into_iter()
            .map(|domain| domain.host)
            .collect(),
        );
        let answers = hosts.contains(host);
        self.state.lock().unwrap_or_else(PoisonError::into_inner).answering = Some((second, hosts));
        Ok(answers)
    }

    /// The hosts read in `second`, if they were.
    fn read_in(&self, second: i64) -> Option<Arc<HashSet<String>>> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state
            .answering
            .as_ref()
            .filter(|(read_at, _)| *read_at == second)
            .map(|(_, hosts)| Arc::clone(hosts))
    }

    /// The hosts read last, in whichever second.
    fn read_last(&self) -> Option<Arc<HashSet<String>>> {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.answering.as_ref().map(|(_, hosts)| Arc::clone(hosts))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_in_second_6(hosts: &[&str]) -> TlsAsks {
        let asks = TlsAsks::default();
        let hosts = hosts.iter().map(|&host| host.to_owned()).collect();
        asks.state.lock().unwrap().answering = Some((6, Arc::new(hosts)));
        asks
    }

    #[tokio::test(start_paused = true)]
    async fn a_name_not_read_last_waits_a_second_at_most_for_the_hosts_another_question_is_reading() {
        let asks = read_in_second_6(&["acme.example.test"]);
        let _another_is_reading = asks.reading.lock().await;
        let started = tokio::time::Instant::now();

        let answers = asks.answers(7, "evil.test").await.unwrap();

        assert!(!answers);
        assert_eq!(started.elapsed(), READING_WAIT);
    }

    #[tokio::test(start_paused = true)]
    async fn a_host_read_last_is_answered_at_once_while_another_question_reads_the_hosts() {
        let asks = read_in_second_6(&["acme.example.test"]);
        let _another_is_reading = asks.reading.lock().await;
        let started = tokio::time::Instant::now();

        let answers = asks.answers(7, "acme.example.test").await.unwrap();

        assert!(answers);
        assert_eq!(started.elapsed(), Duration::ZERO);
    }
}
