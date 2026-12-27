//! Who looks after the tenants, what of each tenant they may set, and what the application's log hears of it.

use laravel::auth::Authenticatable;
use laravel::lang;
use serde::Serialize;

use crate::settings::Settings;
use crate::{Tenant, Text, current, text};

/// The application's user, whom the console asks whether they look after the tenants, and who is named for what they
/// change.
///
/// ```no_run
/// # mod user { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/doctests/user.rs")); }
/// # use user::User;
/// use laravel_rust_audit::{Action, Subject, audit};
/// use laravel_rust_multi_tenant::{TenantChange, TenantOperator};
///
/// impl TenantOperator for User {
///     async fn may_operate_tenants(&self) -> laravel::Result<bool> {
///         Ok(self.is_super_admin)
///     }
///
///     async fn noted(&self, change: TenantChange) -> laravel::Result<()> {
///         audit(Action::new(change.action.name()))
///             .on(Subject::named("tenant", change.tenant_id.to_string()).labeled(change.name))
///             .changed(&change.field, change.old, change.new)
///             .await
///     }
/// }
/// # fn main() {}
/// ```
pub trait TenantOperator: Authenticatable<Id = i64> + Send + Sync + 'static {
    /// Whether they look after the tenants. Asked first on every page and tool, so that losing it takes effect at
    /// once; to someone who may not, the console isn't there. Asked only at the application's own hosts: at a tenant's
    /// host, and in a tenant's process, the console isn't there for anyone.
    fn may_operate_tenants(&self) -> impl Future<Output = laravel::Result<bool>> + Send;

    /// Notes a change they made, such as in the application's audit log, once it is made or, for making and deleting a
    /// tenant, queued.
    ///
    /// It runs in the transaction on the central connection that makes the change: what it writes there is kept or
    /// undone with the change, and an error undoes the change, which the caller sees as that error. A setting lives in
    /// the tenant's database, which that transaction doesn't reach: it is noted first, and the note is undone when
    /// setting it fails. Only when the central database fails to commit after the setting was set does the setting
    /// stay without its note; a call that runs again then sets and notes it again, so a setting is noted on every
    /// change asked for, also one to the value it has.
    ///
    /// The transaction holds the tenant's rows while it runs, so it stays short: no mail, no HTTP call. Work that has
    /// to follow the change goes into a job or `db::after_commit`, which wait for the commit. Its own `db::transaction`
    /// is a savepoint in this one; a write through `outside_transaction()` would be kept even when the change is
    /// undone.
    ///
    /// Only the console and its MCP tools call it: the commands, such as `tenants:suspend`, and the package's
    /// functions, such as [`delete`](crate::delete), change a tenant without a note.
    fn noted(&self, change: TenantChange) -> impl Future<Output = laravel::Result<()>> + Send;

    /// The settings of the tenant the console shows, read in the tenant's scope, such as its modules and its theme;
    /// none unless the application says.
    fn tenant_settings(&self) -> impl Future<Output = laravel::Result<Vec<TenantSetting>>> + Send {
        std::future::ready(Ok(Vec::new()))
    }

    /// Sets the setting `name` of the tenant to `value`, in the tenant's scope: `true` when it was one of
    /// [`tenant_settings`](Self::tenant_settings) and `value` one of its choices.
    fn change_tenant_setting(&self, name: &str, value: &str) -> impl Future<Output = laravel::Result<bool>> + Send {
        let _ = (name, value);
        std::future::ready(Ok(false))
    }
}

/// A change to a tenant someone made, as [`TenantOperator::noted`] hears of it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct TenantChange {
    /// What happened.
    pub action: TenantAction,
    /// The tenant's id.
    pub tenant_id: i64,
    /// Its slug.
    pub slug: String,
    /// Its name.
    pub name: String,
    /// What changed, such as `status`, `domain` or a setting's name.
    pub field: String,
    /// What it was; none when it is new.
    pub old: Option<String>,
    /// What it is now; none when it is gone.
    pub new: Option<String>,
}

impl TenantChange {
    pub(crate) fn of(tenant: &Tenant, action: TenantAction, field: &str, old: Option<&str>, new: Option<&str>) -> Self {
        Self {
            action,
            tenant_id: tenant.id,
            slug: tenant.slug.clone(),
            name: tenant.name.clone(),
            field: field.to_owned(),
            old: old.map(str::to_owned),
            new: new.map(str::to_owned),
        }
    }
}

/// What happened to a tenant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum TenantAction {
    /// It is being made, on the central worker.
    Created,
    /// Its hosts answer `503` from now on.
    Suspended,
    /// Its hosts answer again.
    Activated,
    /// It is being deleted, on the central worker, after a dump of its database.
    Deleted,
    /// What a failed making left of it is being removed, on the central worker.
    Discarded,
    /// A customer's domain was added, to prove.
    DomainAdded,
    /// A domain was removed.
    DomainRemoved,
    /// Another host became its primary one.
    DomainMadePrimary,
    /// One of its [settings](TenantOperator::tenant_settings) changed.
    SettingChanged,
}

impl TenantAction {
    /// Every action, such as for the application to declare them to its log.
    pub const ALL: [Self; 9] = [
        Self::Created,
        Self::Suspended,
        Self::Activated,
        Self::Deleted,
        Self::Discarded,
        Self::DomainAdded,
        Self::DomainRemoved,
        Self::DomainMadePrimary,
        Self::SettingChanged,
    ];

    /// Its name, such as `tenants.suspended`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Created => "tenants.created",
            Self::Suspended => "tenants.suspended",
            Self::Activated => "tenants.activated",
            Self::Deleted => "tenants.deleted",
            Self::Discarded => "tenants.discarded",
            Self::DomainAdded => "tenants.domain_added",
            Self::DomainRemoved => "tenants.domain_removed",
            Self::DomainMadePrimary => "tenants.domain_made_primary",
            Self::SettingChanged => "tenants.setting_changed",
        }
    }
}

/// A setting of a tenant the console shows and sets, such as a module's switch or its theme.
///
/// Its label and those of its choices are spelled in English with [`text!`](crate::text!) and said in the language of
/// the request it is made in, so make it in [`TenantOperator::tenant_settings`], never ahead in a `static`.
///
/// ```no_run
/// use laravel_rust_multi_tenant::{TenantChoice, TenantSetting, text};
///
/// let plan = TenantSetting::new(
///     "plan",
///     text!("Plan"),
///     "basic",
///     vec![TenantChoice::new("basic", text!("Basic")), TenantChoice::new("pro", text!("Pro"))],
/// );
/// let billing = TenantSetting::switch("billing", text!("Billing"), true);
/// ```
///
/// A label is a [`Text`](crate::Text): neither a plain string nor a key by name compiles.
///
/// ```compile_fail,E0308
/// use laravel_rust_multi_tenant::TenantSetting;
///
/// let billing = TenantSetting::switch("billing", "Billing", true);
/// ```
///
/// ```compile_fail,E0080
/// use laravel_rust_multi_tenant::{TenantSetting, text};
///
/// let billing = TenantSetting::switch("billing", text!("app.modules.billing"), true);
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS), ts(rename = "TenantSettingShown"))]
#[non_exhaustive]
pub struct TenantSetting {
    /// Its name, which [`TenantOperator::change_tenant_setting`] gets back.
    pub name: String,
    /// What the console calls it, in the language of the request it was made in.
    pub label: String,
    /// The value it has now, one of `choices`.
    pub value: String,
    /// The values it may take.
    pub choices: Vec<TenantChoice>,
}

impl TenantSetting {
    /// The setting `name`, called `label`, now `value`, one of `choices`.
    ///
    /// # Panics
    ///
    /// Outside the application, as `lang::get!` does: make it while a request or a command runs.
    #[must_use]
    pub fn new(name: impl Into<String>, label: Text, value: impl Into<String>, choices: Vec<TenantChoice>) -> Self {
        Self {
            name: name.into(),
            label: lang::get!(label.english()),
            value: value.into(),
            choices,
        }
    }

    /// A switch, `on` or `off`.
    ///
    /// # Panics
    ///
    /// Outside the application, as `lang::get!` does: make it while a request or a command runs.
    #[must_use]
    pub fn switch(name: impl Into<String>, label: Text, on: bool) -> Self {
        Self::new(
            name,
            label,
            if on { "on" } else { "off" },
            vec![
                TenantChoice::new("on", text!("On")),
                TenantChoice::new("off", text!("Off")),
            ],
        )
    }
}

/// A value a [`TenantSetting`] may take.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[non_exhaustive]
pub struct TenantChoice {
    /// The value.
    pub value: String,
    /// What the console calls it, in the language of the request it was made in.
    pub label: String,
}

impl TenantChoice {
    /// The value `value`, called `label`.
    ///
    /// # Panics
    ///
    /// Outside the application, as `lang::get!` does: make it while a request or a command runs.
    #[must_use]
    pub fn new(value: impl Into<String>, label: Text) -> Self {
        Self {
            value: value.into(),
            label: lang::get!(label.english()),
        }
    }
}

/// Goes on when `operator` looks after the tenants, at one of the application's own hosts in its own process; `404`
/// otherwise, as if the console weren't there.
pub(crate) async fn allowed(operator: &impl TenantOperator) -> laravel::Result<()> {
    laravel::abort_unless(is_central().await? && operator.may_operate_tenants().await?, 404)
}

/// Whether this runs outside every tenant: in the application's own process, for one of its own hosts.
///
/// What belongs to the whole installation rather than to one tenant, such as a switch of the process every tenant's
/// requests run in, asks this before it shows or changes anything, as the console does.
///
/// # Errors
///
/// When the package's settings can't be resolved, as before its provider is registered.
pub async fn is_central() -> laravel::Result<bool> {
    Ok(laravel::resolve::<Settings>().await?.process_tenant.is_none() && current().is_none())
}
