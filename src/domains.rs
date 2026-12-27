//! A tenant's own domains: added, proven theirs by a TXT record in DNS, made primary, checked again now and then, and
//! dropped from answering when the record stays gone.

use std::net::SocketAddr;
use std::time::Duration;

use hickory_resolver::TokioResolver;
use hickory_resolver::config::{ConnectionConfig, NameServerConfig, ResolverConfig};
use hickory_resolver::net::runtime::TokioRuntimeProvider;
use hickory_resolver::proto::rr::{Name, RData};
use laravel::db;
use laravel::event::Event;
use laravel::queue::{Queueable, job};
use laravel::time::Timestamp;

use crate::refusal::{Refusal, Refused};
use crate::scope::central;
use crate::settings::Settings;
use crate::{DomainKind, Tenant, TenantDomain, TenantStatus};

/// The label in front of a host whose TXT record proves the host is the tenant's: `_tenancy.example.com`.
pub(crate) const PROOF_LABEL: &str = "_tenancy";

/// The longest name DNS allows, in bytes, without the trailing dot.
const NAME_AT_MOST: usize = 253;

/// The longest label DNS allows, in bytes.
const LABEL_AT_MOST: usize = 63;

/// How long one lookup waits for an answer before it counts as no answer.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);

/// How often the tenants' domains are checked: new ones until they are proven, proven ones again now and then. Set with
/// [`TenancyServiceProvider::domain_checks`](crate::TenancyServiceProvider::domain_checks).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DomainChecks {
    pub(crate) new_every: Duration,
    pub(crate) new_for: Duration,
    pub(crate) recheck_every: Duration,
    pub(crate) lapse_after: Duration,
}

impl Default for DomainChecks {
    fn default() -> Self {
        Self {
            new_every: Duration::from_mins(10),
            new_for: Duration::from_hours(72),
            recheck_every: Duration::from_hours(24),
            lapse_after: Duration::from_hours(7 * 24),
        }
    }
}

impl DomainChecks {
    /// The defaults: a new domain every 10 minutes for 72 hours, a proven one daily, and one whose record is gone for 7
    /// days no longer answers.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// How often a domain not yet proven is checked; 10 minutes unless set.
    #[must_use]
    pub const fn new_every(mut self, every: Duration) -> Self {
        self.new_every = every;
        self
    }

    /// How long after it was added a domain not yet proven is checked; 72 hours unless set. After that its claim is
    /// dropped, and adding the domain again gives it a new token.
    #[must_use]
    pub const fn new_for(mut self, period: Duration) -> Self {
        self.new_for = period;
        self
    }

    /// How often a proven domain is checked again; daily unless set.
    #[must_use]
    pub const fn recheck_every(mut self, every: Duration) -> Self {
        self.recheck_every = every;
        self
    }

    /// How long a proven domain's record may be gone before the domain no longer answers; 7 days unless set. A lapsed
    /// domain is checked as often as a proven one and answers again when its record shows within as long again;
    /// after that its claim is dropped.
    #[must_use]
    pub const fn lapse_after(mut self, period: Duration) -> Self {
        self.lapse_after = period;
        self
    }

    /// The first value that makes no sense: none may be shorter than a second, or longer than ten years, which the
    /// database's intervals still hold.
    pub(crate) fn fault(self) -> Option<&'static str> {
        [
            (
                self.new_every,
                "domain_checks: `new_every` needs at least a second and at most ten years",
            ),
            (
                self.new_for,
                "domain_checks: `new_for` needs at least a second and at most ten years",
            ),
            (
                self.recheck_every,
                "domain_checks: `recheck_every` needs at least a second and at most ten years",
            ),
            (
                self.lapse_after,
                "domain_checks: `lapse_after` needs at least a second and at most ten years",
            ),
        ]
        .into_iter()
        .find(|(value, _)| value.as_secs() == 0 || *value > AT_MOST)
        .map(|(_, fault)| fault)
    }
}

/// The longest any of the [`DomainChecks`] may be.
const AT_MOST: Duration = Duration::from_hours(10 * 365 * 24);

/// What a look at a domain's DNS found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Verification {
    /// The record shows the domain's token: the domain answers.
    Verified,
    /// No record shows it. A domain that answers keeps answering until the record is gone for
    /// [`DomainChecks::lapse_after`].
    Missing,
    /// The record was gone too long: the domain no longer answers, and if it was primary, the tenant's subdomain is
    /// again.
    Lapsed,
    /// Another tenant proved the host first: this tenant's claim is gone.
    Taken,
    /// Nothing changed: DNS gave no answer, as on a timeout, or the domain was removed meanwhile.
    Unknown(String),
}

/// A proven domain no longer answers, since its record was gone too long.
///
/// Its claim is dropped [`DomainChecks::lapse_after`] later (7 days by default) unless its record shows again first;
/// then it answers again. [`TenantDomain::lapsed_at`] holds when it lapsed.
#[derive(Debug, Clone, Event)]
pub struct DomainLapsed {
    /// The tenant whose domain it was.
    pub tenant_id: i64,
    /// The domain.
    pub host: String,
    /// Whether it was the tenant's primary host; its subdomain is now.
    pub was_primary: bool,
}

impl Tenant {
    /// Adds a claim to a domain of the customer's own, which answers once its DNS shows the token at
    /// [`TenantDomain::proof_name`]. Several tenants may claim a host that no one proved yet, each with a token of its
    /// own: the first to prove it gets it, and the other claims are dropped. A name outside ASCII is kept in Punycode.
    ///
    /// # Errors
    ///
    /// `422` when the name is no host name, one of the application's own or under the tenants' subdomains, a tenant
    /// proved it already, this tenant claims it already, or the tenant is being made or deleted; `500` when the central
    /// database can't be written.
    pub async fn add_domain(&self, name: &str) -> laravel::Result<TenantDomain> {
        self.claim(name).await?.map_err(Refused::into_error)
    }

    /// [`add_domain`](Self::add_domain), with why the name can't be taken apart from the other errors, for a form.
    pub(crate) async fn claim(&self, name: &str) -> laravel::Result<Result<TenantDomain, Refused>> {
        match self.status {
            TenantStatus::Active | TenantStatus::Suspended => {}
            TenantStatus::Provisioning => {
                return Err(laravel::abort_with(
                    422,
                    format!("tenant `{}` is still being made", self.slug),
                ));
            }
            TenantStatus::Deleting => {
                return Err(laravel::abort_with(
                    422,
                    format!("tenant `{}` is being deleted", self.slug),
                ));
            }
        }
        let settings = laravel::resolve::<Settings>().await?;
        let host = match host_name(name) {
            Ok(host) => host,
            Err(refusal) => return Ok(Err(Refused::new(refusal, name.trim()))),
        };
        if let Some(refusal) = not_for_customers(&host, &settings) {
            return Ok(Err(Refused::new(refusal, host)));
        }
        if TenantDomain::find_by_host(&host).await?.is_some() {
            return Ok(Err(Refused::new(Refusal::HostTaken, host)));
        }
        let token = laravel::str::random(32);
        let tenant_id = self.id;
        // In a transaction of its own, a savepoint inside the caller's: a claim refused by the table leaves the
        // caller's transaction able to go on.
        let added = Box::pin(central({
            let host = host.clone();
            async move {
                db::transaction(async |_| {
                    laravel::model::create!(TenantDomain {
                        tenant_id,
                        host: &host,
                        kind: DomainKind::Custom,
                        is_primary: false,
                        verification_token: &token,
                    })
                    .await
                })
                .await
            }
        }))
        .await;
        match added {
            Ok(domain) => Ok(Ok(domain)),
            Err(error) if db::is_unique_violation(&error) => Ok(Err(Refused::new(Refusal::HostClaimed, host))),
            Err(error) => Err(error),
        }
    }

    /// The tenant's row for `host`: its subdomain, or a domain of the customer's own, proven or not.
    ///
    /// # Errors
    ///
    /// When the central database can't be read.
    pub async fn domain(&self, host: &str) -> laravel::Result<Option<TenantDomain>> {
        let (id, host) = (self.id, looked_up(host));
        central(async move {
            TenantDomain::query()
                .filter(TenantDomain::tenant_id.eq(id) & TenantDomain::host.eq(host))
                .first()
                .await
        })
        .await
    }
}

impl TenantDomain {
    /// The domain that answers at this host: the proven one, of whichever tenant. Claims not yet proven aren't found
    /// here, as several tenants may have one; [`Tenant::domain`] finds a tenant's own.
    ///
    /// # Errors
    ///
    /// When the central database can't be read.
    pub async fn find_by_host(host: &str) -> laravel::Result<Option<Self>> {
        let host = looked_up(host);
        central(async move {
            Self::query()
                .filter(Self::host.eq(host) & !Self::verified_at.is_null())
                .first()
                .await
        })
        .await
    }

    /// Every tenant's row for this host: the proven one, or the claims not yet proven.
    pub(crate) async fn all_at(host: &str) -> laravel::Result<Vec<Self>> {
        let host = looked_up(host);
        central(async move {
            Self::query()
                .filter(Self::host.eq(host))
                .order_by(Self::id.asc())
                .get()
                .await
        })
        .await
    }

    /// Where its TXT record goes: `_tenancy.<host>`.
    #[must_use]
    pub fn proof_name(&self) -> String {
        format!("{PROOF_LABEL}.{}", self.host)
    }

    /// Looks for the record at [`proof_name`](Self::proof_name), with a resolver of its own, and notes what it found.
    ///
    /// # Errors
    ///
    /// `422` for the tenant's subdomain, which needs no proof; `500` when the central database can't be written or
    /// the resolver can't be set up.
    pub async fn verify(&self) -> laravel::Result<Verification> {
        if self.kind == DomainKind::Subdomain {
            return Err(laravel::abort_with(
                422,
                format!("`{}` is a subdomain, which needs no proof", self.host),
            ));
        }
        let settings = laravel::resolve::<Settings>().await?;
        let resolver = resolver(&settings.nameservers)?;
        check(self, &resolver, settings.domain_checks.lapse_after).await
    }

    /// Makes this proven domain the tenant's primary host, the one its links and every other host lead to.
    ///
    /// # Errors
    ///
    /// `404` when the domain is gone; `422` when it isn't proven; `409` when a write of the application's own
    /// changed the tenant's primary host at the same moment; `500` when the central database can't be written.
    pub async fn make_primary(&self) -> laravel::Result<()> {
        let (id, tenant_id, host) = (self.id, self.tenant_id, self.host.clone());
        let made = Box::pin(central({
            let host = host.clone();
            async move {
                db::transaction(async |_| {
                    Tenant::take_turn(tenant_id).await?;
                    let proven =
                        db::query!("SELECT verified_at IS NOT NULL FROM tenant_domains WHERE id = {id} FOR UPDATE")
                            .scalar::<bool>()
                            .await?;
                    match proven {
                        None => return Err(laravel::abort_with(404, format!("`{host}` is no tenant's domain"))),
                        Some(false) => return Err(laravel::abort_with(422, format!("`{host}` isn't proven yet"))),
                        Some(true) => {}
                    }
                    db::query!(
                        "UPDATE tenant_domains SET is_primary = false, updated_at = now() \
                         WHERE tenant_id = {tenant_id} AND is_primary AND id <> {id}"
                    )
                    .update()
                    .await?;
                    db::query!("UPDATE tenant_domains SET is_primary = true, updated_at = now() WHERE id = {id}")
                        .update()
                        .await?;
                    Ok(())
                })
                .await
            }
        }))
        .await;
        match made {
            // The table allows one primary host per tenant. The package's own changes take turns, so only a write of
            // the application's own can come at this moment; it wins, and this change is the one to make again.
            Err(error) if db::is_unique_violation(&error) => Err(laravel::abort_with(
                409,
                format!("the primary host of `{host}`'s tenant changed at the same moment: try again"),
            )),
            made => made,
        }
    }

    /// Removes a domain of the customer's own that isn't primary.
    ///
    /// # Errors
    ///
    /// `404` when the domain is gone; `422` for the tenant's subdomain or primary host; `500` when the central
    /// database can't be written.
    pub async fn remove(&self) -> laravel::Result<()> {
        let (id, host) = (self.id, self.host.clone());
        let custom = DomainKind::Custom.name();
        central(async move {
            let removed =
                db::query!("DELETE FROM tenant_domains WHERE id = {id} AND kind = {custom} AND NOT is_primary")
                    .delete()
                    .await?;
            if removed > 0 {
                return Ok(());
            }
            match TenantDomain::find(id).await? {
                None => Err(laravel::abort_with(404, format!("`{host}` is no tenant's domain"))),
                Some(_) => Err(laravel::abort_with(
                    422,
                    format!("`{host}` is the tenant's subdomain or primary host: make another primary first"),
                )),
            }
        })
        .await
    }
}

/// Looks at one customer's domain's record now, on the central worker, as `tenants:domains:check` does when it is due.
#[derive(Debug, Queueable)]
#[non_exhaustive]
pub struct CheckDomain {
    /// The domain.
    pub domain_id: i64,
}

#[job(tries = 1, timeout = 1.minutes())]
impl CheckDomain {
    async fn handle(self) -> laravel::Result<()> {
        let id = self.domain_id;
        let Some(domain) = central(async move { TenantDomain::find(id).await }).await? else {
            return Ok(());
        };
        domain.verify().await?;
        Ok(())
    }
}

/// What one run of `tenants:domains:check` did.
#[derive(Debug)]
pub(crate) struct Run {
    /// How many claims it dropped: never proven within [`DomainChecks::new_for`], or lapsed and not shown again within
    /// [`DomainChecks::lapse_after`].
    pub(crate) dropped: u64,
    /// Each domain it checked, and what it found.
    pub(crate) checked: Vec<(TenantDomain, Verification)>,
}

/// The most domains one run checks; the rest are due in the next.
const CHECKS_PER_RUN: u64 = 1000;

/// One run of `tenants:domains:check`: drops the claims whose time is up, then checks the domains due, a few at a time,
/// with one resolver that remembers nothing past the run.
///
/// | Domain | Checked | Dropped |
/// | --- | --- | --- |
/// | claimed, never proven | every `new_every` | `new_for` after it was added |
/// | proven | every `recheck_every` | – |
/// | lapsed (proven once, record gone) | every `recheck_every` | `lapse_after` after it lapsed |
pub(crate) async fn check_due(settings: &Settings) -> laravel::Result<Run> {
    let checks = settings.domain_checks;
    let now = Timestamp::now();
    let new_since = now.saturating_sub(checks.new_for)?;
    let new_before = now.saturating_sub(checks.new_every)?;
    let proven_before = now.saturating_sub(checks.recheck_every)?;
    let lapsed_before = now.saturating_sub(checks.lapse_after)?;
    let custom = DomainKind::Custom.name();
    let dropped = central(async move {
        db::query!(
            "DELETE FROM tenant_domains WHERE kind = {custom} AND verified_at IS NULL AND ( \
             (lapsed_at IS NULL AND created_at <= {new_since}) OR lapsed_at <= {lapsed_before})"
        )
        .delete()
        .await
    })
    .await?;
    let due = central(async move {
        TenantDomain::query()
            .filter(TenantDomain::kind.eq(DomainKind::Custom))
            .has_where(
                TenantDomain::tenant,
                Tenant::status.eq(TenantStatus::Active) | Tenant::status.eq(TenantStatus::Suspended),
            )
            .filter(
                (TenantDomain::verified_at.is_null()
                    & TenantDomain::lapsed_at.is_null()
                    & TenantDomain::created_at.gt(new_since)
                    & (TenantDomain::last_checked_at.is_null() | TenantDomain::last_checked_at.lt(new_before)))
                    | ((!TenantDomain::verified_at.is_null() | !TenantDomain::lapsed_at.is_null())
                        & (TenantDomain::last_checked_at.is_null() | TenantDomain::last_checked_at.lt(proven_before))),
            )
            // A domain checked drops out of the due ones, so the oldest first leave none waiting for good.
            .order_by(TenantDomain::id.asc())
            .limit(CHECKS_PER_RUN)
            .get()
            .await
    })
    .await?;
    Ok(Run {
        dropped,
        checked: check_all(due, settings).await?,
    })
}

/// Checks `domains`, at most 8 at a time.
pub(crate) async fn check_all(
    domains: Vec<TenantDomain>,
    settings: &Settings,
) -> laravel::Result<Vec<(TenantDomain, Verification)>> {
    let resolver = resolver(&settings.nameservers)?;
    let lapse_after = settings.domain_checks.lapse_after;
    laravel::task::map(domains, 8, async |domain| {
        let found = check(&domain, &resolver, lapse_after).await?;
        Ok((domain, found))
    })
    .await
}

/// Looks at the domain's record and notes what it found.
async fn check(
    domain: &TenantDomain,
    resolver: &TokioResolver,
    lapse_after: Duration,
) -> laravel::Result<Verification> {
    let Some(token) = domain.verification_token.clone() else {
        return Ok(Verification::Unknown(format!(
            "`{}` has no token to look for",
            domain.host
        )));
    };
    match shows(resolver, &domain.proof_name(), &token).await {
        Ok(true) => prove(domain, token).await,
        Ok(false) => miss(domain, lapse_after).await,
        Err(reason) => Ok(Verification::Unknown(reason)),
    }
}

/// The record shows the token: the domain answers from now on, and the other tenants' claims to its host are dropped.
/// When another tenant proved it first, this claim is dropped instead.
async fn prove(domain: &TenantDomain, token: String) -> laravel::Result<Verification> {
    let (id, host) = (domain.id, domain.host.clone());
    let proven = Box::pin(central({
        let host = host.clone();
        async move {
            db::transaction(async |_| {
                let proven = db::query!(
                    "UPDATE tenant_domains SET verified_at = coalesce(verified_at, now()), missing_since = NULL, \
                     lapsed_at = NULL, last_checked_at = now(), updated_at = now() \
                     WHERE id = {id} AND verification_token = {token}"
                )
                .update()
                .await?;
                if proven > 0 {
                    db::query!("DELETE FROM tenant_domains WHERE host = {host} AND id <> {id} AND verified_at IS NULL")
                        .delete()
                        .await?;
                }
                Ok(proven > 0)
            })
            .await
        }
    }))
    .await;
    match proven {
        Ok(true) => Ok(Verification::Verified),
        // Each tenant's claim has a token of its own, so two tenants can show theirs at once; the table lets one host
        // be proven once, and the one that got there first keeps it.
        Err(error) if db::is_unique_violation(&error) => {
            central(async move {
                db::query!("DELETE FROM tenant_domains WHERE id = {id} AND verified_at IS NULL")
                    .delete()
                    .await
            })
            .await?;
            Ok(Verification::Taken)
        }
        Err(error) => Err(error),
        Ok(false) if TenantDomain::find_by_host(&host).await?.is_some() => Ok(Verification::Taken),
        Ok(false) => Ok(Verification::Unknown(format!("`{host}` was removed meanwhile"))),
    }
}

/// The record doesn't show the token. A proven domain notes since when; after `lapse_after` it lapses.
async fn miss(domain: &TenantDomain, lapse_after: Duration) -> laravel::Result<Verification> {
    let id = domain.id;
    let lapse_seconds = i64::try_from(lapse_after.as_secs()).unwrap_or(i64::MAX);
    let due = Box::pin(central(async move {
        db::transaction(async |_| {
            let proven = db::query!("SELECT verified_at IS NOT NULL FROM tenant_domains WHERE id = {id} FOR UPDATE")
                .scalar::<bool>()
                .await?;
            if proven != Some(true) {
                db::query!("UPDATE tenant_domains SET last_checked_at = now() WHERE id = {id}")
                    .update()
                    .await?;
                return Ok(false);
            }
            let due = db::query!(
                "UPDATE tenant_domains SET missing_since = coalesce(missing_since, now()), last_checked_at = now() \
                 WHERE id = {id} \
                 RETURNING missing_since <= now() - make_interval(secs => {lapse_seconds})"
            )
            .scalar::<bool>()
            .await?;
            Ok(due == Some(true))
        })
        .await
    }))
    .await?;
    if !due {
        return Ok(Verification::Missing);
    }
    let Some(was_primary) = lapse(domain).await? else {
        return Ok(Verification::Missing);
    };
    laravel::report(laravel::Error::msg(format!(
        "the domain `{}` of tenant {} no longer answers: its TXT record `{}` was gone for too long",
        domain.host,
        domain.tenant_id,
        domain.proof_name()
    )));
    DomainLapsed {
        tenant_id: domain.tenant_id,
        host: domain.host.clone(),
        was_primary,
    }
    .dispatch()
    .await?;
    Ok(Verification::Lapsed)
}

/// The domain no longer answers, and its tenant's subdomain is primary again if it was. Its claim is dropped
/// `lapse_after` after `lapsed_at`, unless its record shows again. Whether it was primary, or `None`
/// when another check lapsed it first.
async fn lapse(domain: &TenantDomain) -> laravel::Result<Option<bool>> {
    let (id, tenant_id) = (domain.id, domain.tenant_id);
    let subdomain = DomainKind::Subdomain.name();
    Box::pin(central(async move {
        db::transaction(async |_| {
            Tenant::take_turn(tenant_id).await?;
            let was_primary = db::query!(
                "SELECT is_primary FROM tenant_domains WHERE id = {id} AND verified_at IS NOT NULL FOR UPDATE"
            )
            .scalar::<bool>()
            .await?;
            let Some(was_primary) = was_primary else {
                return Ok(None);
            };
            db::query!(
                "UPDATE tenant_domains SET verified_at = NULL, lapsed_at = now(), is_primary = false, \
                 updated_at = now() WHERE id = {id}"
            )
            .update()
            .await?;
            if was_primary {
                db::query!(
                    "UPDATE tenant_domains SET is_primary = true, updated_at = now() \
                     WHERE tenant_id = {tenant_id} AND kind = {subdomain}"
                )
                .update()
                .await?;
            }
            Ok(Some(was_primary))
        })
        .await
    }))
    .await
}

/// Whether a TXT record at `name` shows `token`; `Err` when DNS gave no answer. A name that doesn't exist, or has no
/// TXT record, shows nothing. Only records of `name`, or of the names its CNAME records lead to, count: an answer that
/// has a record of `name` reaches here whole, with whatever else a server put in it. DNSSEC isn't checked; the
/// system's resolver is trusted.
async fn shows(resolver: &TokioResolver, name: &str, token: &str) -> Result<bool, String> {
    let asked = Name::from_ascii(format!("{name}.")).map_err(|error| format!("`{name}` is no DNS name: {error}"))?;
    let lookup = match resolver.txt_lookup(asked.clone()).await {
        Ok(lookup) => lookup,
        Err(error) if error.is_no_records_found() || error.is_nx_domain() => return Ok(false),
        Err(error) => return Err(format!("DNS gave no answer for `{name}`: {error}")),
    };
    let answers = lookup.answers();
    let mut names = vec![asked];
    // A CNAME chain lists each step after the one it leads from, so one pass in order follows it.
    for record in answers {
        if let RData::CNAME(target) = &record.data
            && names.contains(&record.name)
        {
            names.push(target.0.clone());
        }
    }
    Ok(answers.iter().any(|record| match &record.data {
        RData::TXT(txt) if names.contains(&record.name) => txt
            .txt_data
            .iter()
            .flat_map(|part| part.iter().copied())
            .eq(token.bytes()),
        _ => false,
    }))
}

/// A resolver for one run: the system's servers, or `nameservers` when set.
fn resolver(nameservers: &[SocketAddr]) -> laravel::Result<TokioResolver> {
    let mut builder = if nameservers.is_empty() {
        TokioResolver::builder_tokio().map_err(|error| laravel::Error::msg(format!("no DNS resolver: {error}")))?
    } else {
        let servers = nameservers
            .iter()
            .map(|server| {
                let mut udp = ConnectionConfig::udp();
                udp.port = server.port();
                let mut tcp = ConnectionConfig::tcp();
                tcp.port = server.port();
                NameServerConfig::new(server.ip(), true, vec![udp, tcp])
            })
            .collect();
        TokioResolver::builder_with_config(
            ResolverConfig::from_name_servers(servers),
            TokioRuntimeProvider::default(),
        )
    };
    let options = builder.options_mut();
    options.timeout = LOOKUP_TIMEOUT;
    options.attempts = 2;
    builder
        .build()
        .map_err(|error| laravel::Error::msg(format!("no DNS resolver: {error}")))
}

/// `name` as tenants' hosts are kept: in lower case, without the one dot that may end a fully qualified name. A second
/// dot stays, so that a name no host answers to is never taken for one that does.
pub(crate) fn bare_host(name: &str) -> String {
    let name = name.trim();
    name.strip_suffix('.').unwrap_or(name).to_ascii_lowercase()
}

/// `name` as the hosts are looked up: as a request names the host, or, for a name no customer's domain can have, such
/// as an address or `localhost`, as tenants' hosts are kept.
fn looked_up(name: &str) -> String {
    host_name(name).unwrap_or_else(|_| bare_host(name))
}

/// `name` as a request names the host: lowercase, a name outside ASCII in Punycode, without the dot that may end it; or
/// why it is no host name a customer's domain can have.
pub(crate) fn host_name(name: &str) -> Result<String, Refusal> {
    let host = match url::Host::parse(&bare_host(name)) {
        Ok(url::Host::Domain(host)) => host,
        Ok(url::Host::Ipv4(_) | url::Host::Ipv6(_)) => return Err(Refusal::HostAddress),
        Err(_) => return Err(Refusal::HostName),
    };
    // At most what DNS allows, with a dot, each label 1 to 63 letters, digits or inner hyphens.
    let well_formed = host.len() <= NAME_AT_MOST
        && host.contains('.')
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= LABEL_AT_MOST
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        });
    if !well_formed {
        return Err(Refusal::HostName);
    }
    Ok(host)
}

/// Why `host` can't be a customer's domain, if it can't.
fn not_for_customers(host: &str, settings: &Settings) -> Option<Refusal> {
    if settings.is_central(host) {
        return Some(Refusal::HostCentral);
    }
    let base = settings.subdomain_base.as_deref()?;
    let under = host
        .strip_suffix(base)
        .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'));
    under.then_some(Refusal::HostSubdomain)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_name_is_kept_as_a_request_names_it() {
        assert_eq!(host_name(" Kunde.DE. ").as_deref(), Ok("kunde.de"));
        assert_eq!(host_name("bücher.example").as_deref(), Ok("xn--bcher-kva.example"));
    }

    #[test]
    fn a_name_no_customers_domain_can_have_is_looked_up_as_hosts_are_kept() {
        assert_eq!(looked_up(" Shop.Kunde.DE. "), "shop.kunde.de");
        assert_eq!(looked_up("LOCALHOST."), "localhost");
        assert_eq!(looked_up(" 192.0.2.1 "), "192.0.2.1");
    }

    #[test]
    fn what_is_no_host_name_is_refused() {
        host_name("192.0.2.1").unwrap_err();
        host_name("[::1]").unwrap_err();
        host_name("kunde.de:443").unwrap_err();
        host_name("localhost").unwrap_err();
        host_name("-kunde.de").unwrap_err();
        host_name("kun_de.de").unwrap_err();
        host_name("*.kunde.de").unwrap_err();
        host_name("kunde.de..").unwrap_err();
        host_name(&format!("{}.de", "a".repeat(64))).unwrap_err();
        host_name(&format!("{}de", "abcdefghi.".repeat(26))).unwrap_err();
    }

    #[test]
    fn the_applications_hosts_and_the_tenants_subdomains_are_no_customers() {
        let settings = Settings {
            central_hosts: vec!["app.example.com".to_owned(), "admin.betreiber.org".to_owned()],
            subdomain_base: Some("example.com".to_owned()),
            ..Settings::default()
        };

        assert!(not_for_customers("app.example.com", &settings).is_some());
        assert!(not_for_customers("admin.betreiber.org", &settings).is_some());
        assert_eq!(not_for_customers("shop.betreiber.org", &settings), None);
        assert!(not_for_customers("example.com", &settings).is_some());
        assert!(not_for_customers("shop.acme.example.com", &settings).is_some());
        assert_eq!(not_for_customers("myexample.com", &settings), None);
        assert_eq!(not_for_customers("kunde.de", &settings), None);
    }

    #[test]
    fn a_check_needs_some_time_between_and_not_forever() {
        assert_eq!(DomainChecks::new().fault(), None);
        assert_eq!(DomainChecks::new().lapse_after(AT_MOST).fault(), None);
        assert!(DomainChecks::new().lapse_after(Duration::ZERO).fault().is_some());
        assert!(DomainChecks::new().lapse_after(Duration::MAX).fault().is_some());
        assert!(
            DomainChecks::new()
                .new_for(AT_MOST + Duration::from_secs(1))
                .fault()
                .is_some()
        );
    }
}
