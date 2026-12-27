//! The central registry: who the tenants are, and at which hosts they answer.

use laravel::crypt::Encrypted;
use laravel::db;
use laravel::model::{BelongsTo, HasMany, model};
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::scope::central;

/// A tenant: one PostgreSQL database of its own, reached with a role of its own, at the hosts of its [`TenantDomain`]s.
///
/// The table lives in the central database. Read tenants through the functions here, which go there even inside a
/// tenant's scope; `Tenant::query()` itself runs on whichever connection is the default where it is called.
#[model]
pub struct Tenant {
    /// Its id, which names its connection.
    pub id: i64,
    /// A DNS label: the tenant's subdomain, and the stem of its database's and role's names.
    pub slug: String,
    /// Its name, as people see it.
    pub name: String,
    /// Whether its hosts answer.
    pub status: TenantStatus,
    /// The tenant's database on the central connection's server.
    pub database: String,
    /// The role the tenant's connection signs in as: no other tenant's role may open its database, and it may open no
    /// other tenant's.
    pub db_username: String,
    /// The role's password, encrypted with the application's key.
    #[serde(skip)]
    pub db_password: Encrypted<String>,
    /// Since when a job waits in its database for a worker, as `tenants:work` reads it; a stand-in, see
    /// `framework_gaps::tenant_processes`.
    pub work_requested_at: Option<Timestamp>,
    /// Why the last making or deleting of the tenant on the central worker failed; none once one succeeds.
    pub failure: Option<String>,
    /// When it was made.
    pub created_at: Option<Timestamp>,
    /// When it last changed.
    pub updated_at: Option<Timestamp>,
    /// The hosts it answers at.
    #[has_many]
    pub domains: HasMany<TenantDomain>,
}

/// Whether a tenant's hosts answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum TenantStatus {
    /// Its hosts answer.
    Active,
    /// Its hosts answer `503`; its database stays as it is.
    Suspended,
    /// It is being made: its hosts answer `404`, and no command looks at it.
    Provisioning,
    /// It is being deleted: its hosts answer `404`, and no command looks at it.
    Deleting,
}

impl TenantStatus {
    /// Its name, as the `status` column stores it.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Suspended => "suspended",
            Self::Provisioning => "provisioning",
            Self::Deleting => "deleting",
        }
    }
}

/// A host a tenant answers at.
#[model]
pub struct TenantDomain {
    /// Its id.
    pub id: i64,
    /// The tenant that answers here.
    pub tenant_id: i64,
    /// Lowercase, without a port, a name outside ASCII in Punycode: as a request names it.
    pub host: String,
    /// Where the host comes from.
    pub kind: DomainKind,
    /// The host the tenant's links point to.
    pub is_primary: bool,
    /// The value a customer's domain shows in DNS to prove it is theirs.
    #[serde(skip)]
    pub verification_token: Option<String>,
    /// Since when the host answers; a host never verified doesn't.
    pub verified_at: Option<Timestamp>,
    /// When its DNS was last checked.
    pub last_checked_at: Option<Timestamp>,
    /// Since when a proven domain's record is gone; after a while the domain no longer answers.
    pub missing_since: Option<Timestamp>,
    /// When a proven domain stopped answering, since its record was gone too long; its claim is dropped
    /// [`DomainChecks::lapse_after`](crate::DomainChecks::lapse_after) later, unless the record shows again.
    pub lapsed_at: Option<Timestamp>,
    /// When it was added.
    pub created_at: Option<Timestamp>,
    /// When it last changed.
    pub updated_at: Option<Timestamp>,
    /// The tenant that answers here.
    #[belongs_to]
    pub tenant: BelongsTo<Tenant>,
}

/// Where a host comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS), ts(rename = "TenantDomainKind"))]
#[serde(rename_all = "snake_case")]
pub enum DomainKind {
    /// A subdomain of the application's own domain, verified when it is made.
    Subdomain,
    /// A customer's own domain, verified once its DNS shows the token.
    Custom,
}

impl DomainKind {
    /// Its name, as the `kind` column stores it.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Subdomain => "subdomain",
            Self::Custom => "custom",
        }
    }
}

impl Tenant {
    /// The tenant that answers at `host`: one of its verified hosts, whatever its status. One query.
    ///
    /// # Errors
    ///
    /// When the central database can't be read.
    pub async fn serving(host: &str) -> laravel::Result<Option<Self>> {
        Ok(Self::answering(host).await?.map(|(tenant, _)| tenant))
    }

    /// The tenant that answers at `host`, as [`serving`](Self::serving) finds it, with its primary verified host, if
    /// it has one. One query.
    pub(crate) async fn answering(host: &str) -> laravel::Result<Option<(Self, Option<String>)>> {
        let host = host.to_ascii_lowercase();
        let tenant = central(async move {
            Self::query()
                .has_where(
                    Self::domains,
                    TenantDomain::host.eq(host) & !TenantDomain::verified_at.is_null(),
                )
                // No aggregate at heart: a tenant has one primary host at most, so the largest of them is that one.
                .with_max(
                    Self::domains.query(|domains| {
                        domains.filter(TenantDomain::is_primary.eq(true) & !TenantDomain::verified_at.is_null())
                    }),
                    TenantDomain::host,
                )
                .first()
                .await
        })
        .await?;
        Ok(tenant.map(|tenant| {
            let primary = tenant.domains.max(TenantDomain::host);
            (tenant, primary)
        }))
    }

    /// The host the tenant's links point to: its primary verified host, or another verified one.
    ///
    /// # Errors
    ///
    /// When the central database can't be read.
    pub async fn primary_host(&self) -> laravel::Result<Option<String>> {
        let id = self.id;
        central(async move {
            Ok(TenantDomain::query()
                .filter(TenantDomain::tenant_id.eq(id) & !TenantDomain::verified_at.is_null())
                .order_by(TenantDomain::is_primary.desc())
                .order_by(TenantDomain::id.asc())
                .first()
                .await?
                .map(|domain| domain.host))
        })
        .await
    }

    /// Waits until no other transaction changes the primary host or, through the console, a setting of the tenant `id`,
    /// and keeps others waiting until the caller's transaction on the central connection ends: what it reads now is
    /// what it replaces. Not the lock of the tenant's row, which an application may write to on another connection
    /// while it sets a setting, and would wait for this transaction forever.
    pub(crate) async fn take_turn(id: i64) -> laravel::Result<()> {
        let key = format!("laravel-rust-multi-tenant change {id}");
        db::query!("SELECT pg_advisory_xact_lock(hashtextextended({key}, 0))")
            .statement()
            .await?;
        Ok(())
    }

    /// The tenant with this id, from the central database.
    ///
    /// # Errors
    ///
    /// When the central database can't be read.
    pub async fn find_central(id: i64) -> laravel::Result<Option<Self>> {
        central(Self::find(id)).await
    }
}
