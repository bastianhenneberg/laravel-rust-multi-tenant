//! Making a tenant: its central row and subdomain, a role and a database of its own, the application's schema in it,
//! and what the application sets up there. All of it, or none of it.
//!
//! Making roles and databases takes rights the application must not have while it serves requests. They come with a
//! connection of their own, `TENANCY_PROVISION_DATABASE_URL`, which only the console and the central worker are given.
//! A tenant's process is started without it, and refuses to start when it sees it anyway, from its environment or the
//! application's `.env`.

use icu_properties::props::{DefaultIgnorableCodePoint, GeneralCategory, NoncharacterCodePoint};
use icu_properties::{CodePointMapData, CodePointSetData};
use laravel::config::Section;
use laravel::config::database::{ConnectionConfig, Source};
use laravel::console::{Console, command};
use laravel::db::{self, AssertSqlSafe, Connection, Transaction};
use laravel::queue::{Queueable, job};
use laravel_rust_support::sha256_hex;

use crate::framework_gaps::tenant_processes::{note_next_job, tenant_process};
use crate::refusal::{Refusal, Refused};
use crate::scope::central;
use crate::settings::Settings;
use crate::{DomainKind, Tenant, TenantDomain, TenantStatus};

/// The variable of the connection that makes tenants' roles and databases.
pub(crate) const PROVISION_URL: &str = "TENANCY_PROVISION_DATABASE_URL";

/// The longest subdomain label a tenant may have.
const SLUG_AT_MOST: usize = 30;

/// The longest name a tenant may have, as the column holds it.
const NAME_AT_MOST: usize = 255;

/// The longest name PostgreSQL keeps for a database or a role, in bytes.
const IDENTIFIER_AT_MOST: usize = 63;

/// Labels no tenant may have, as they name a service of their own in most domains.
const RESERVED: [&str; 10] = [
    "www",
    "admin",
    "api",
    "mail",
    "smtp",
    "imap",
    "ftp",
    "ns1",
    "ns2",
    "localhost",
];

/// The connection that makes tenants' roles and databases.
#[derive(Clone, Section)]
pub(crate) struct Provisioning {
    /// A role with `CREATEDB` and `CREATEROLE` on the central connection's server.
    #[env("TENANCY_PROVISION_DATABASE_URL")]
    url: Option<String>,
}

/// Refuses a tenant's process that sees the provisioning connection: whatever runs as the tenant could make and open
/// every tenant's role and database with it. The process is started without the variable, so it came from the
/// application's `.env`, which every process of the application reads, or from the service it runs in.
pub(crate) fn refuse_in_tenant_process() -> laravel::Result<()> {
    if holds_connection() {
        return Err(laravel::abort_with(
            500,
            format!(
                "tenancy: a tenant's process sees `{PROVISION_URL}`, which could open every tenant's database; give it \
                 only to the processes that make tenants, never in the application's `.env`"
            ),
        ));
    }
    Ok(())
}

/// Keeps the provisioning connection to this process, when it holds one: it makes itself not dumpable, so no other
/// process of the same user may read its environment or memory in `/proc` or trace it, the tenant's processes it starts
/// for a new tenant's migrations and setup included. They run the application's code as the tenant, as the same user,
/// and a service's own PID namespace doesn't part a process from its children. Only root, with `CAP_SYS_PTRACE`, still
/// may. A program a process starts is dumpable again, and gets no provisioning connection.
pub(crate) fn keep_to_this_process() -> laravel::Result<()> {
    if !holds_connection() {
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    rustix::process::set_dumpable_behavior(rustix::process::DumpableBehavior::NotDumpable).map_err(|error| {
        laravel::abort_with(
            500,
            format!("tenancy: the process holds `{PROVISION_URL}` but couldn't keep it from other processes: {error}"),
        )
    })?;
    Ok(())
}

/// Whether this process sees the provisioning connection.
fn holds_connection() -> bool {
    laravel::config()
        .section::<Provisioning>()
        .url
        .as_ref()
        .is_some_and(|url| !url.is_empty())
}

/// What a new tenant is made from.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct NewTenant {
    /// Its subdomain label, which also names its database and role, and never changes.
    pub slug: String,
    /// Its name, as people see it.
    pub name: String,
    /// The address of its first administrator, which the application's setup command is given.
    pub admin: Option<String>,
}

impl NewTenant {
    /// A tenant with `slug` and `name`, without a first administrator.
    #[must_use]
    pub fn new(slug: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            slug: slug.into(),
            name: name.into(),
            admin: None,
        }
    }

    /// The address of its first administrator.
    #[must_use]
    pub fn admin(mut self, email: impl Into<String>) -> Self {
        self.admin = Some(email.into());
        self
    }
}

/// Makes a tenant, active once it is done.
///
/// In order: its row and subdomain in the central database, a role that may only sign in, a database owned by that
/// role and closed to every other role, the application's migrations, and then the application's setup command in the
/// tenant's process, which gets `--admin <email>` when the tenant has a first administrator.
///
/// When a step fails, what this call made is removed again, and the error names the step. The steps run in a task of
/// their own: a caller that stops waiting, as a job past its timeout, doesn't stop them halfway. A process that is
/// killed does; its tenant stays `provisioning`, and [`discard`] removes it.
///
/// # Errors
///
/// `422` when the slug, the name or the administrator can't be taken, the slug or host is taken already, or the tenant
/// is being made or was left half made; `500` when a step fails, `TENANCY_PROVISION_DATABASE_URL` is missing or names
/// another server, or the central database, `postgres` or `template1` is still open to every role.
pub async fn create(new: NewTenant) -> laravel::Result<Tenant> {
    let settings = Settings::clone(&*laravel::resolve::<Settings>().await?);
    let plan = Plan::check(&new, &settings)?.map_err(Refused::into_error)?;
    let provisioner = Provisioner::connect(&settings)?;
    provisioner.refuse_open_databases(&plan.central).await?;
    laravel::task::spawn(async move {
        let (name, slug) = (plan.name.clone(), plan.slug.clone());
        locked(&settings, &name, async |lock| {
            let tenant = Box::pin(plan.insert(&new)).await?.map_err(Refused::into_error)?;
            Box::pin(make(
                &plan,
                &provisioner,
                lock,
                tenant,
                new.admin.as_deref(),
                &settings,
                Failed::Remove,
            ))
            .await
        })
        .await?
        .ok_or_else(|| being_made(&slug))
    })
    .await?
}

/// The queue the central worker that holds `TENANCY_PROVISION_DATABASE_URL` works: [`ProvisionTenant`],
/// [`DiscardTenant`] and [`DeleteTenant`](crate::DeleteTenant) go there, and nothing else of the package.
pub const QUEUE: &str = "tenancy";

/// Starts making a tenant, for a page or tool that doesn't wait for it.
///
/// Its row and subdomain come now, still being made, the rest as [`create`] does in [`ProvisionTenant`] on [`QUEUE`].
/// A run that fails removes what it made but the row, which keeps why it failed in [`Tenant::failure`] until
/// [`discard`] removes it.
///
/// # Errors
///
/// `422` when the slug, the name or the administrator can't be taken, or the slug or host is taken already; `500` when
/// the central database can't be written or the job can't be queued.
pub async fn create_queued(new: NewTenant) -> laravel::Result<Tenant> {
    queue(new).await?.map_err(Refused::into_error)
}

/// [`create_queued`], with why something entered can't be taken apart from the other errors, for a form.
pub(crate) async fn queue(new: NewTenant) -> laravel::Result<Result<Tenant, Refused>> {
    let settings = laravel::resolve::<Settings>().await?;
    let plan = match Plan::check(&new, &settings)? {
        Ok(plan) => plan,
        Err(refused) => return Ok(Err(refused)),
    };
    let tenant = match Box::pin(plan.insert(&new)).await? {
        Ok(tenant) => tenant,
        Err(refused) => return Ok(Err(refused)),
    };
    ProvisionTenant {
        tenant_id: tenant.id,
        admin: new.admin,
    }
    .dispatch()
    .await?;
    Ok(Ok(tenant))
}

/// What a failed run does with the tenant's row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Failed {
    /// Removes it, as nothing else of the tenant is left.
    Remove,
    /// Keeps it, still being made, so a page shows why it failed.
    Keep,
}

/// Makes the tenant whose row `plan` inserted, under `lock`: everything after the row, then active. When a step fails,
/// what was made is removed again, the row as `failed` says. Its callers run it in a task of their own: a caller that
/// stops waiting, as a job past its timeout, doesn't stop it halfway.
async fn make(
    plan: &Plan,
    provisioner: &Provisioner,
    lock: &mut Lock,
    tenant: Tenant,
    admin: Option<&str>,
    settings: &Settings,
    failed: Failed,
) -> laravel::Result<Tenant> {
    let built = Box::pin(plan.build(provisioner, &tenant, settings, admin)).await;
    if let Err(error) = built {
        return Err(laravel::abort_with(
            500,
            match remove(provisioner, lock, &plan.central, &tenant, failed).await {
                Ok(()) => format!("tenant `{}` wasn't made: {error}", plan.slug),
                Err(left) => format!(
                    "tenant `{0}` wasn't made: {error}; {left}: once that is fixed, `tenants:discard {0}` removes the \
                     rest",
                    plan.slug
                ),
            },
        ));
    }
    lock.activate(tenant.id).await.map_err(|error| {
        laravel::abort_with(
            500,
            format!(
                "tenant `{0}` was made but couldn't be marked active: {error}; `tenants:discard {0}` removes it",
                plan.slug
            ),
        )
    })?;
    if let Err(error) = note_next_job(&tenant).await {
        // The hourly look at every tenant still finds the jobs.
        laravel::report(error);
    }
    let id = tenant.id;
    Box::pin(central(async move { Tenant::find_or_fail(id).await })).await
}

/// The refusal while another run holds the tenant's lock.
fn being_made(slug: &str) -> laravel::Error {
    laravel::abort_with(422, format!("tenant `{slug}` is being made right now"))
}

/// Removes a tenant a stopped run left half made.
///
/// A run is stopped as when its process is killed. This removes the tenant's role, the database that role owns, and the
/// tenant's row. A role of the tenant's name that wasn't made for it stays, with every database it owns, and the log
/// says so. A tenant that is active or suspended, or being made right now, stays as it is.
///
/// # Errors
///
/// `404` when no tenant has the slug; `422` when it isn't half made, or is being made right now; `500` when the
/// provisioning connection can't be used or something can't be removed.
pub async fn discard(slug: &str) -> laravel::Result<()> {
    let settings = laravel::resolve::<Settings>().await?;
    let slug = slug.to_owned();
    let tenant = central({
        let slug = slug.clone();
        async move { Tenant::query().filter(Tenant::slug.eq(slug)).first().await }
    })
    .await?
    .ok_or_else(|| laravel::abort_with(404, format!("no tenant has the slug `{slug}`")))?;
    if tenant.status != TenantStatus::Provisioning {
        return Err(laravel::abort_with(
            422,
            format!("tenant `{slug}` isn't half made: it is {}", tenant.status.name()),
        ));
    }
    let provisioner = Provisioner::connect(&settings)?;
    locked(&settings, &tenant.database, async |lock| {
        // What was read before the lock may be out of date: a run can have finished in between. `remove` checks
        // again, as it does for a run's own way back; this check answers `422` before anything is looked at.
        if !lock.still_half_made(tenant.id).await? {
            return Err(laravel::abort_with(
                422,
                format!("tenant `{slug}` isn't half made any more"),
            ));
        }
        let central = central_database(&settings)?;
        remove(&provisioner, lock, &central, &tenant, Failed::Remove)
            .await
            .map_err(|left| laravel::abort_with(500, format!("tenant `{slug}` wasn't discarded: {left}")))
    })
    .await?
    .ok_or_else(|| being_made(&slug))
}

/// A lock on the tenant named `name` while it is made or discarded, held by a transaction on the central connection:
/// it ends with the transaction, or with the connection when its process is killed. `None` while another holds it.
///
/// A lock whose holder ended is free only once the server notices its connection closed, a moment later: a process
/// that was killed ends its lock so, and so does one only dropped on a way that refuses or fails. Every taking of a
/// lock asks again for up to [`LOCK_WAIT`], so a caller right after such an end finds the tenant free; one that is
/// being made or deleted holds its lock far longer.
async fn lock(settings: &Settings, name: &str) -> laravel::Result<Option<Lock>> {
    let connection = db::connection(&settings.central)?;
    let key = connection.escape(format!("laravel-rust-multi-tenant {name}"))?;
    let mut transaction = connection.begin().await?;
    let asks = LOCK_WAIT.as_millis() / LOCK_ASKED_EVERY.as_millis();
    for asked in 0..=asks {
        let locked = transaction
            .query(AssertSqlSafe(format!(
                "SELECT pg_try_advisory_xact_lock(hashtextextended({}, 0))",
                key.as_str()
            )))
            .scalar::<bool>()
            .await?;
        if locked == Some(true) {
            return Ok(Some(Lock {
                transaction: Some(transaction),
                connection,
            }));
        }
        if asked < asks {
            laravel::task::sleep(LOCK_ASKED_EVERY).await;
        }
    }
    rolled_back(transaction).await;
    Ok(None)
}

/// How long the taking of a tenant's lock waits for a holder that ended, whose lock the server hasn't freed yet.
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// How often the taking of a tenant's lock asks again while it waits.
const LOCK_ASKED_EVERY: std::time::Duration = std::time::Duration::from_millis(100);

/// Runs `work` under the lock on the tenant `name`, and ends the lock before it returns, on every way `work` ends:
/// committed by the step of `work` that ended it, or rolled back here. A lock only dropped, as when `work` panics or
/// its caller stops waiting, ends with its connection, a moment later. `None` while another holds the lock.
pub(crate) async fn locked<T>(
    settings: &Settings,
    name: &str,
    work: impl AsyncFnOnce(&mut Lock) -> laravel::Result<T>,
) -> laravel::Result<Option<T>> {
    let Some(mut lock) = lock(settings, name).await? else {
        return Ok(None);
    };
    let done = work(&mut lock).await;
    lock.end().await;
    done.map(Some)
}

/// The lock on a tenant, and the transaction that holds it until a step commits what it changed, or [`locked`] ends it.
/// What a destructive step decides on is read in it, with the tenant's row locked as well, so nothing changes the
/// tenant between the reading and the step.
pub(crate) struct Lock {
    transaction: Option<Transaction<'static>>,
    /// The central connection, which writes the literals of the transaction's statements.
    connection: Connection,
}

impl Lock {
    /// Whether the tenant is still `provisioning`; its row stays locked until the lock ends.
    async fn still_half_made(&mut self, id: i64) -> laravel::Result<bool> {
        self.still(id, TenantStatus::Provisioning).await
    }

    /// Whether the tenant still has `status`; its row stays locked until the lock ends.
    pub(crate) async fn still(&mut self, id: i64, status: TenantStatus) -> laravel::Result<bool> {
        let found = self
            .transaction
            .as_mut()
            .ok_or_else(ended)?
            .query(AssertSqlSafe(format!(
                "SELECT status FROM tenants WHERE id = {id} FOR UPDATE"
            )))
            .scalar::<String>()
            .await?;
        Ok(found.as_deref() == Some(status.name()))
    }

    /// Makes the tenant suspended again, with why its deleting failed, and ends the lock with it.
    pub(crate) async fn suspend_again(&mut self, id: i64, failure: &str) -> laravel::Result<()> {
        let failure = self.connection.escape(failure)?;
        self.commit(&[format!(
            "UPDATE tenants SET status = 'suspended', failure = {}, updated_at = now() WHERE id = {id}",
            failure.as_str()
        )])
        .await
    }

    /// Makes the tenant active, and ends the lock with it.
    async fn activate(&mut self, id: i64) -> laravel::Result<()> {
        self.commit(&[format!(
            "UPDATE tenants SET status = 'active', failure = NULL, updated_at = now() WHERE id = {id}"
        )])
        .await
    }

    /// Deletes the tenant's rows, and ends the lock with it.
    pub(crate) async fn delete(&mut self, id: i64) -> laravel::Result<()> {
        self.commit(&[
            format!("DELETE FROM tenant_domains WHERE tenant_id = {id}"),
            format!("DELETE FROM tenants WHERE id = {id}"),
        ])
        .await
    }

    /// Runs `statements` in the lock's transaction and commits them, which ends the lock; when one fails, none is kept.
    async fn commit(&mut self, statements: &[String]) -> laravel::Result<()> {
        let mut transaction = self.transaction.take().ok_or_else(ended)?;
        for statement in statements {
            if let Err(error) = transaction.query(AssertSqlSafe(statement.clone())).statement().await {
                rolled_back(transaction).await;
                return Err(error);
            }
        }
        transaction.commit().await
    }

    /// Ends the lock, unless a step ended it already.
    async fn end(&mut self) {
        if let Some(transaction) = self.transaction.take() {
            rolled_back(transaction).await;
        }
    }
}

/// Rolls `transaction` back. A rollback that fails is reported, not returned, so it doesn't hide what the work under
/// the lock answered; the lock then ends with the connection.
async fn rolled_back(transaction: Transaction<'static>) {
    if let Err(error) = transaction.rollback().await {
        laravel::report(error);
    }
}

/// The error of a step that needs the lock after another step ended it.
fn ended() -> laravel::Error {
    laravel::abort_with(500, "the tenant's lock has ended already")
}

/// The names a new tenant gets, checked before anything is made.
#[derive(Debug)]
struct Plan {
    slug: String,
    host: String,
    /// The central database.
    central: String,
    /// The tenant's database, and its role.
    name: String,
    setup: Option<String>,
}

impl Plan {
    /// The plan for `new`, or why something entered can't be taken; an error when the application isn't set up for it.
    fn check(new: &NewTenant, settings: &Settings) -> laravel::Result<Result<Self, Refused>> {
        let slug = new.slug.trim().to_ascii_lowercase();
        if let Some(fault) = slug_fault(&slug, settings) {
            return Ok(Err(Refused::new(fault, slug)));
        }
        let name = new.name.trim();
        if looks_empty(name) || name.chars().count() > NAME_AT_MOST {
            return Ok(Err(Refused::new(Refusal::NameLength, name)));
        }
        if !is_shown_as_it_is(name) {
            return Ok(Err(Refused::new(Refusal::NameCharacters, name)));
        }
        if let Some(admin) = &new.admin {
            if settings.setup_command.is_none() {
                return Err(laravel::abort_with(
                    422,
                    "a first administrator needs the application's setup command: name it with `setup_command`",
                ));
            }
            if !is_address(admin) {
                return Ok(Err(Refused::new(Refusal::AdminAddress, admin.as_str())));
            }
        }
        let Some(base) = settings.subdomain_base.as_deref() else {
            return Err(laravel::abort_with(
                422,
                "tenants' subdomains need a domain: `APP_URL` names none, so name it with `subdomains_of`",
            ));
        };
        let central = central_database(settings)?;
        let database = format!("{central}_{}", slug.replace('-', "_"));
        if database.len() > IDENTIFIER_AT_MOST {
            return Ok(Err(Refused::new(Refusal::SlugTooLong, slug)));
        }
        Ok(Ok(Self {
            host: format!("{slug}.{base}"),
            slug,
            central,
            name: database,
            setup: settings.setup_command.clone(),
        }))
    }

    /// The plan of a tenant whose row is there, from its row and subdomain.
    async fn of(tenant: &Tenant, settings: &Settings) -> laravel::Result<Self> {
        let host = tenant
            .primary_host()
            .await?
            .ok_or_else(|| laravel::abort_with(500, format!("tenant `{}` has no subdomain", tenant.slug)))?;
        Ok(Self {
            slug: tenant.slug.clone(),
            host,
            central: central_database(settings)?,
            name: tenant.database.clone(),
            setup: settings.setup_command.clone(),
        })
    }

    /// The tenant's row and subdomain, still being made. A tenant with the same slug, host, database or role stops it
    /// here, before anything else is made.
    async fn insert(&self, new: &NewTenant) -> laravel::Result<Result<Tenant, Refused>> {
        let password = laravel::str::random(32);
        let row = (
            self.slug.clone(),
            new.name.trim().to_owned(),
            self.name.clone(),
            self.host.clone(),
        );
        let inserted = Box::pin(central(async move {
            db::transaction(async |_| {
                let (slug, name, database, host) = row;
                let tenant = laravel::model::create!(Tenant {
                    slug: &slug,
                    name: &name,
                    status: TenantStatus::Provisioning,
                    database: &database,
                    db_username: &database,
                    db_password: &password,
                })
                .await?;
                laravel::model::create!(TenantDomain {
                    tenant_id: tenant.id,
                    host: &host,
                    kind: DomainKind::Subdomain,
                    is_primary: true,
                    verified_at: laravel::time::Timestamp::now(),
                })
                .await?;
                Ok(tenant)
            })
            .await
        }))
        .await;
        match inserted {
            Ok(tenant) => Ok(Ok(tenant)),
            Err(error) if db::is_unique_violation(&error) => Ok(Err(self.taken().await)),
            Err(error) => Err(error),
        }
    }

    /// Why the slug is taken: by a tenant, or by one a stopped run left half made.
    async fn taken(&self) -> Refused {
        let slug = self.slug.clone();
        let existing = central(async move { Tenant::query().filter(Tenant::slug.eq(slug)).first().await }).await;
        match existing {
            Ok(Some(tenant)) if tenant.status == TenantStatus::Provisioning => {
                Refused::new(Refusal::SlugHalfMade, self.slug.as_str())
            }
            _ => Refused::new(Refusal::SlugTaken, self.slug.as_str()),
        }
    }

    /// Everything after the row.
    async fn build(
        &self,
        provisioner: &Provisioner,
        tenant: &Tenant,
        settings: &Settings,
        admin: Option<&str>,
    ) -> laravel::Result<()> {
        let role = quote(&self.name);
        let verifier = postgres_protocol::password::scram_sha_256(tenant.db_password.as_bytes());
        let mark = role_mark(&self.central, tenant);
        // One statement for the server, so the role is never there without its mark.
        let created = provisioner
            .step(format!(
                "CREATE ROLE {role} LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION NOBYPASSRLS \
                 PASSWORD '{verifier}'; COMMENT ON ROLE {role} IS {}",
                provisioner.literal(&mark)?
            ))
            .await;
        // laravel-rust 0.7 runs a statement once more on a new connection when the old one drops: if the role was made
        // before the reply was lost, the second run finds it. The mark tells it from one anyone else made, which is
        // never taken.
        if let Err(reason) = created
            && !provisioner.has_role(&self.name, &mark).await?
        {
            return Err(laravel::abort_with(500, format!("its role couldn't be made: {reason}")));
        }
        // The provisioning role acts as the tenant's while it makes the database the role's and closes it to others.
        provisioner
            .step(format!("GRANT {role} TO CURRENT_USER"))
            .await
            .map_err(|reason| laravel::abort_with(500, format!("its role couldn't be taken on: {reason}")))?;
        let database = make_database(provisioner, &self.name).await;
        let given_up = provisioner.step(format!("REVOKE {role} FROM CURRENT_USER")).await;
        database?;
        given_up.map_err(|reason| laravel::abort_with(500, format!("its role couldn't be given up: {reason}")))?;

        run_in_tenant(
            tenant,
            settings,
            &["migrate", "--force", "--no-interaction"],
            &self.host,
        )
        .await
        .map_err(|reason| laravel::abort_with(500, failed("its migrations failed", reason)))?;
        if let Some(setup) = &self.setup {
            let mut arguments = vec![setup.as_str(), "--no-interaction"];
            if let Some(email) = admin {
                arguments.extend(["--admin", email]);
            }
            run_in_tenant(tenant, settings, &arguments, &self.host)
                .await
                .map_err(|reason| {
                    laravel::abort_with(500, failed(&format!("the setup command `{setup}` failed"), reason))
                })?;
        }

        Ok(())
    }
}

/// `what`, followed by why when that is known.
fn failed(what: &str, reason: Option<String>) -> String {
    match reason {
        Some(reason) => format!("{what}: {reason}"),
        None => what.to_owned(),
    }
}

/// The tenant's database `name`, owned by its role of the same name, which this run made, and closed to every other.
async fn make_database(provisioner: &Provisioner, name: &str) -> laravel::Result<()> {
    let role = quote(name);
    let created = provisioner.step(format!("CREATE DATABASE {role} OWNER {role}")).await;
    // As with the role, a second run finds the database the first made before its reply was lost. Only the role this
    // run made owns it then; a database of that name owned by anyone else is never taken.
    if let Err(reason) = created
        && !provisioner.owns(name, name).await?
    {
        return Err(laravel::abort_with(
            500,
            format!("its database couldn't be made: {reason}"),
        ));
    }
    provisioner
        .step(format!("REVOKE CONNECT, TEMPORARY ON DATABASE {role} FROM PUBLIC"))
        .await
        .map_err(|reason| laravel::abort_with(500, format!("its database couldn't be closed to others: {reason}")))
}

/// What the comment on the role made for `tenant` says, by which it is told from a role of the same name anyone else
/// made. Only a role with `CREATEROLE` can write one, which a tenant's isn't. The hash ties it to the tenant's row: a
/// tenant of the same name, made after a central database was made anew or in a copy of it, has another. Every role on
/// the server can read it, and it gives nothing away: the password it is made from is 32 random characters.
fn role_mark(central: &str, tenant: &Tenant) -> String {
    let made_for = sha256_hex(format!("{central}\0{}\0{}", tenant.db_username, *tenant.db_password));
    format!("Made by laravel-rust-multi-tenant for a tenant of {central}: {made_for}")
}

/// Removes what was made of `tenant`: its role, the database that role owns, and its row last and only when nothing
/// else is left, as a row that names a database or role still there keeps them in `tenants:list`. What bears the
/// tenant's name but wasn't made for it stays. Decides on the tenant as read under `lock`, and only while it is still
/// `provisioning`; what was left, if anything.
async fn remove(
    provisioner: &Provisioner,
    lock: &mut Lock,
    central: &str,
    tenant: &Tenant,
    failed: Failed,
) -> Result<(), String> {
    let (slug, name) = (&tenant.slug, &tenant.database);
    match lock.still_half_made(tenant.id).await {
        Ok(true) => {}
        Ok(false) => {
            return Err(format!(
                "nothing was removed, as tenant `{slug}` isn't half made any more"
            ));
        }
        Err(error) => {
            return Err(format!(
                "nothing was removed, as tenant `{slug}` couldn't be read: {error}"
            ));
        }
    }
    let made = provisioner
        .has_role(&tenant.db_username, &role_mark(central, tenant))
        .await
        .map_err(|error| format!("nothing was removed, as the role `{name}` couldn't be read: {error}"))?;
    if made {
        drop_made(provisioner, tenant).await?;
    } else if provisioner.role_exists(&tenant.db_username).await.unwrap_or_default() {
        tracing::warn!(
            tenant = %slug,
            role = %tenant.db_username,
            "The role of the tenant's name stays, with its databases, as it wasn't made for this tenant"
        );
    }
    if failed == Failed::Keep {
        return Ok(());
    }
    lock.delete(tenant.id)
        .await
        .map_err(|error| format!("the row of tenant `{slug}` could not be removed: {error}"))
}

/// Drops the database the half-made tenant's role owns, then the role; what was left, if anything.
async fn drop_made(provisioner: &Provisioner, tenant: &Tenant) -> Result<(), String> {
    let (database, role) = (quote(&tenant.database), quote(&tenant.db_username));
    let owns = provisioner
        .owns(&tenant.database, &tenant.db_username)
        .await
        .map_err(|error| {
            format!(
                "nothing was removed, as the database `{}` couldn't be read: {error}",
                tenant.database
            )
        })?;
    let mut left = Vec::new();
    if owns {
        // Dropping it takes acting as its owner again.
        let _ = provisioner.step(format!("GRANT {role} TO CURRENT_USER")).await;
        if provisioner
            .step(format!("DROP DATABASE IF EXISTS {database} WITH (FORCE)"))
            .await
            .is_err()
        {
            left.push(format!("the database `{}`", tenant.database));
        }
    }
    if provisioner.step(format!("DROP ROLE IF EXISTS {role}")).await.is_err() {
        left.push(format!("the role `{}`", tenant.db_username));
    }
    if left.is_empty() {
        Ok(())
    } else {
        Err(format!("{} could not be removed", left.join(" and ")))
    }
}

/// Why `slug` can't be a tenant's subdomain label, if it can't.
fn slug_fault(slug: &str, settings: &Settings) -> Option<Refusal> {
    if slug.is_empty() || slug.len() > SLUG_AT_MOST {
        return Some(Refusal::SlugLength);
    }
    if !slug
        .bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        return Some(Refusal::SlugCharacters);
    }
    if slug.starts_with('-') || slug.ends_with('-') || slug.get(2..4) == Some("--") {
        return Some(Refusal::SlugHyphens);
    }
    let central_labels = settings.central_hosts.iter().filter_map(|host| host.split('.').next());
    if RESERVED.contains(&slug)
        || settings.reserved.iter().any(|reserved| reserved == slug)
        || central_labels.into_iter().any(|label| label == slug)
    {
        return Some(Refusal::SlugReserved);
    }
    None
}

/// Whether `address` can be a first administrator's email address: one `@`, a local part without spaces that doesn't
/// read as an option, and a domain name with a dot.
fn is_address(address: &str) -> bool {
    let Some((local, domain)) = address.rsplit_once('@') else {
        return false;
    };
    let domain_ok = matches!(url::Host::parse(domain), Ok(url::Host::Domain(name)) if name.contains('.'));
    !local.is_empty()
        && local.len() <= 64
        && address.len() <= 254
        && !address.starts_with('-')
        && !address.chars().any(|c| c.is_whitespace() || c.is_control())
        && domain_ok
}

/// Whether `name` shows as nothing but blank space: it is empty, or holds only white space and the braille pattern
/// blank, a symbol with no dots that a reader can't tell from a space.
fn looks_empty(name: &str) -> bool {
    name.chars().all(|c| c.is_whitespace() || c == BRAILLE_PATTERN_BLANK)
}

/// Whether `name` is one line a reader sees as it is. None of its characters is one that isn't shown as text: one of
/// the Unicode categories control (Cc), format (Cf), private use (Co), surrogate (Cs), line and paragraph separator
/// (Zl, Zp), a default ignorable code point, which a renderer shows as nothing, such as the Hangul fillers, the
/// combining grapheme joiner and the variation selectors, or a noncharacter. The zero-width space, the byte order mark,
/// the bidi controls and marks and the tag characters are among them.
///
/// Three uses stay, where the character only changes how the characters around it are shown. The two joiners stand
/// between two characters that are shown: Persian and Indic words and emoji sequences such as a family need them. The
/// text and emoji presentation selectors, U+FE0E and U+FE0F, follow a character that is shown, as in an emoji. Every
/// other variation selector is refused, those of Japanese names too, as in the registered spelling of 葛城: the
/// character without its variation is the same word.
///
/// The name comes trimmed of white space, and empty it is refused before: a name this takes holds a character that
/// isn't white space.
fn is_shown_as_it_is(name: &str) -> bool {
    let chars: Vec<char> = name.chars().collect();
    let shown = |at: usize| {
        chars
            .get(at)
            .is_some_and(|&c| !c.is_whitespace() && !is_formatting(c) && !is_hidden(c))
    };
    chars.iter().enumerate().all(|(at, &c)| match c {
        ZERO_WIDTH_NON_JOINER | ZERO_WIDTH_JOINER => {
            let presented = at.checked_sub(1).is_some_and(|before| {
                shown(before)
                    || matches!(chars[before], TEXT_PRESENTATION | EMOJI_PRESENTATION)
                        && before.checked_sub(1).is_some_and(shown)
            });
            presented && shown(at + 1)
        }
        TEXT_PRESENTATION | EMOJI_PRESENTATION => at.checked_sub(1).is_some_and(shown),
        c => !is_hidden(c),
    })
}

/// Whether `c` isn't shown as text, by its category or as a default ignorable code point or a noncharacter.
fn is_hidden(c: char) -> bool {
    matches!(
        CodePointMapData::<GeneralCategory>::new().get(c),
        GeneralCategory::Control
            | GeneralCategory::Format
            | GeneralCategory::PrivateUse
            | GeneralCategory::Surrogate
            | GeneralCategory::LineSeparator
            | GeneralCategory::ParagraphSeparator
    ) || CodePointSetData::new::<DefaultIgnorableCodePoint>().contains(c)
        || CodePointSetData::new::<NoncharacterCodePoint>().contains(c)
}

/// Whether `c` is one of the characters a name may hold only in their place: the joiners and the presentation
/// selectors.
fn is_formatting(c: char) -> bool {
    matches!(
        c,
        ZERO_WIDTH_NON_JOINER | ZERO_WIDTH_JOINER | TEXT_PRESENTATION | EMOJI_PRESENTATION
    )
}

/// The joiners, which keep two characters from joining, or join them, as Persian and Indic words and emoji need.
const ZERO_WIDTH_NON_JOINER: char = '\u{200C}';
const ZERO_WIDTH_JOINER: char = '\u{200D}';

/// A braille cell with no dots: a symbol, shown as a blank as wide as a letter.
const BRAILLE_PATTERN_BLANK: char = '\u{2800}';

/// The selectors that show the character before them as text or as an emoji.
const TEXT_PRESENTATION: char = '\u{FE0E}';
const EMOJI_PRESENTATION: char = '\u{FE0F}';

/// The name of the central database, which names the tenants' databases.
fn central_database(settings: &Settings) -> laravel::Result<String> {
    let database = settings
        .base
        .as_ref()
        .and_then(|base| server_of(&base.source))
        .map(|server| server.database);
    database
        .filter(|database| !database.is_empty())
        .ok_or_else(|| laravel::abort_with(500, "the default connection names no database"))
}

/// The connection that makes roles and databases, `TENANCY_PROVISION_DATABASE_URL`; closed when it is dropped.
pub(crate) struct Provisioner(Connection);

impl Drop for Provisioner {
    fn drop(&mut self) {
        self.0.disconnect();
    }
}

impl Provisioner {
    /// The provisioning connection, on the central connection's server.
    pub(crate) fn connect(settings: &Settings) -> laravel::Result<Self> {
        let Some(url) = laravel::config()
            .section::<Provisioning>()
            .url
            .clone()
            .filter(|url| !url.is_empty())
        else {
            return Err(laravel::abort_with(
                500,
                format!("making a tenant needs `{PROVISION_URL}`, a role that may create databases and roles"),
            ));
        };
        let provision = server_of(&Source::Url(url.clone()));
        let central = settings.base.as_ref().and_then(|base| server_of(&base.source));
        match (provision, central) {
            (Some(provision), Some(central)) if provision.host == central.host && provision.port == central.port => {}
            _ => {
                return Err(laravel::abort_with(
                    500,
                    format!("`{PROVISION_URL}` has to name the central connection's server, where tenants sign in"),
                ));
            }
        }
        Ok(Self(
            db::manager().connect(ConnectionConfig::new(url).max_connections(1))?,
        ))
    }

    /// Refuses while a database every tenant's role could open is still open to every role: the central one, which
    /// lists every tenant, and the two every server has.
    async fn refuse_open_databases(&self, central: &str) -> laravel::Result<()> {
        let open = self
            .0
            .query(AssertSqlSafe(format!(
                "SELECT string_agg(datname, ', ' ORDER BY datname) FROM pg_database \
                 WHERE datname IN ({}, 'postgres', 'template1') AND datallowconn \
                 AND has_database_privilege('public', oid, 'CONNECT')",
                self.literal(central)?
            )))
            .scalar::<Option<String>>()
            .await?;
        match open.flatten() {
            Some(open) => Err(laravel::abort_with(
                500,
                format!(
                    "the databases {open} are open to every role, a tenant's too: run `REVOKE CONNECT, TEMPORARY ON \
                     DATABASE <name> FROM PUBLIC` for each, after `GRANT CONNECT` to the roles that use them, such as \
                     the application's and the provisioning role"
                ),
            )),
            None => Ok(()),
        }
    }

    async fn role_exists(&self, role: &str) -> laravel::Result<bool> {
        let exists = self
            .0
            .query(AssertSqlSafe(format!(
                "SELECT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = {})",
                self.literal(role)?
            )))
            .scalar::<bool>()
            .await?;
        Ok(exists == Some(true))
    }

    /// Whether `role` exists and bears `mark`, the comment it was made with.
    async fn has_role(&self, role: &str, mark: &str) -> laravel::Result<bool> {
        let marked = self
            .0
            .query(AssertSqlSafe(format!(
                "SELECT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = {} \
                 AND shobj_description(oid, 'pg_authid') = {})",
                self.literal(role)?,
                self.literal(mark)?
            )))
            .scalar::<bool>()
            .await?;
        Ok(marked == Some(true))
    }

    /// Whether a database named `database` exists, whoever owns it.
    pub(crate) async fn database_exists(&self, database: &str) -> laravel::Result<bool> {
        let exists = self
            .0
            .query(AssertSqlSafe(format!(
                "SELECT EXISTS (SELECT 1 FROM pg_database WHERE datname = {})",
                self.literal(database)?
            )))
            .scalar::<bool>()
            .await?;
        Ok(exists == Some(true))
    }

    /// Whether `database` exists and `role` owns it: a database of that name made by anyone else isn't the tenant's.
    async fn owns(&self, database: &str, role: &str) -> laravel::Result<bool> {
        let owned = self
            .0
            .query(AssertSqlSafe(format!(
                "SELECT EXISTS (SELECT 1 FROM pg_database WHERE datname = {} AND pg_get_userbyid(datdba) = {})",
                self.literal(database)?,
                self.literal(role)?
            )))
            .scalar::<bool>()
            .await?;
        Ok(owned == Some(true))
    }

    /// `text` as a string literal the server reads as `text`, whatever its `standard_conforming_strings` says.
    pub(crate) fn literal(&self, text: &str) -> laravel::Result<String> {
        Ok(self.0.escape(text)?.as_str().to_owned())
    }

    /// Runs one statement that can't run in a transaction, as `CREATE DATABASE`; why it failed, in the database's
    /// words only: the framework's message names the statement, and one holds the role's password verifier.
    pub(crate) async fn step(&self, statement: String) -> Result<(), String> {
        match self.0.query(AssertSqlSafe(statement)).unprepared().await {
            Ok(_) => Ok(()),
            Err(error) => Err(error
                .downcast_ref::<db::DatabaseError>()
                .map_or_else(|| "the statement failed".to_owned(), ToString::to_string)),
        }
    }
}

/// Where a connection goes.
#[derive(Debug, PartialEq, Eq)]
struct Server {
    host: String,
    port: u16,
    database: String,
}

/// The server and database of a PostgreSQL connection: a URL's `host` and `port` in its query win over the ones before
/// its path, as the driver reads them, and a socket over a host.
fn server_of(source: &Source) -> Option<Server> {
    match source {
        Source::Url(url) => {
            let url = url::Url::parse(url).ok()?;
            let mut host = decoded(url.host_str()?).to_ascii_lowercase();
            let mut port = url.port().unwrap_or(5432);
            for (name, value) in url.query_pairs() {
                match name.as_ref() {
                    "host" if value.starts_with('/') => host = value.into_owned(),
                    "host" if !value.is_empty() => host = value.to_ascii_lowercase(),
                    "port" => port = value.parse().ok()?,
                    _ => {}
                }
            }
            Some(Server {
                host,
                port,
                database: decoded(url.path().trim_start_matches('/')),
            })
        }
        Source::Postgres(options) => Some(Server {
            host: options.socket.as_ref().map_or_else(
                || options.host.to_ascii_lowercase(),
                |socket| socket.display().to_string(),
            ),
            port: options.port,
            database: options.database.clone().unwrap_or_default(),
        }),
        _ => None,
    }
}

/// A part of a URL with its `%xx` decoded, as the framework's driver reads it.
fn decoded(part: &str) -> String {
    percent_encoding::percent_decode_str(part)
        .decode_utf8_lossy()
        .into_owned()
}

/// `name` as a quoted PostgreSQL identifier.
pub(crate) fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Runs the application with `arguments` in the tenant's process; why it failed, when that is known.
async fn run_in_tenant(
    tenant: &Tenant,
    settings: &Settings,
    arguments: &[&str],
    host: &str,
) -> Result<(), Option<String>> {
    let arguments: Vec<String> = arguments.iter().map(|argument| (*argument).to_owned()).collect();
    let process = tenant_process(tenant, settings, &arguments, Some(host)).map_err(|error| Some(error.to_string()))?;
    match process.run().await {
        Ok(result) if result.successful() => Ok(()),
        Ok(_) => Err(None),
        Err(error) => Err(Some(error.to_string())),
    }
}

/// Makes the tenant [`create_queued`] started, on the central worker that works [`QUEUE`].
#[derive(Debug, Queueable)]
#[non_exhaustive]
pub struct ProvisionTenant {
    /// The tenant, still being made.
    pub tenant_id: i64,
    /// The address of its first administrator.
    pub admin: Option<String>,
}

// Once: a failure removed what it made, and the next try would only fail the same way. Long enough for an
// application's migrations and setup; past it the worker stops waiting, and the steps still end on their own.
#[job(tries = 1, timeout = 30.minutes(), queue = "tenancy")]
impl ProvisionTenant {
    async fn handle(self) -> laravel::Result<()> {
        let made = Box::pin(provision(self.tenant_id, self.admin)).await;
        if let Err(error) = &made {
            note_failure(self.tenant_id, TenantStatus::Provisioning, &error.to_string()).await?;
        }
        made
    }
}

/// Makes the tenant `id` whose row is there, still being made; nothing when it is gone or no longer being made.
async fn provision(id: i64, admin: Option<String>) -> laravel::Result<()> {
    let settings = Settings::clone(&*laravel::resolve::<Settings>().await?);
    let Some(tenant) = Tenant::find_central(id).await? else {
        return Ok(());
    };
    if tenant.status != TenantStatus::Provisioning {
        return Ok(());
    }
    let plan = Plan::of(&tenant, &settings).await?;
    let provisioner = Provisioner::connect(&settings)?;
    provisioner.refuse_open_databases(&plan.central).await?;
    laravel::task::spawn(async move {
        let (name, slug) = (plan.name.clone(), plan.slug.clone());
        locked(&settings, &name, async |lock| {
            if !lock.still_half_made(id).await? {
                return Ok(());
            }
            Box::pin(make(
                &plan,
                &provisioner,
                lock,
                tenant,
                admin.as_deref(),
                &settings,
                Failed::Keep,
            ))
            .await?;
            Ok(())
        })
        .await?
        .ok_or_else(|| being_made(&slug))
    })
    .await?
}

/// Starts removing what a failed making left of `tenant`, as [`discard`] does, in [`DiscardTenant`] on [`QUEUE`].
///
/// # Errors
///
/// `422` when the tenant isn't being made, or no making of it failed; `500` when the job can't be queued.
pub(crate) async fn discard_queued(tenant: &Tenant) -> laravel::Result<()> {
    if tenant.status != TenantStatus::Provisioning || tenant.failure.is_none() {
        return Err(laravel::abort_with(
            422,
            format!("tenant `{}` is discarded only once its making failed", tenant.slug),
        ));
    }
    DiscardTenant { tenant_id: tenant.id }.dispatch().await?;
    Ok(())
}

/// Removes what a failed making left of a tenant, on the central worker that works [`QUEUE`].
#[derive(Debug, Queueable)]
#[non_exhaustive]
pub struct DiscardTenant {
    /// The tenant, still being made.
    pub tenant_id: i64,
}

#[job(tries = 1, timeout = 10.minutes(), queue = "tenancy")]
impl DiscardTenant {
    async fn handle(self) -> laravel::Result<()> {
        let Some(tenant) = Tenant::find_central(self.tenant_id).await? else {
            return Ok(());
        };
        if tenant.status != TenantStatus::Provisioning {
            return Ok(());
        }
        let discarded = Box::pin(discard(&tenant.slug)).await;
        if let Err(error) = &discarded {
            note_failure(tenant.id, TenantStatus::Provisioning, &error.to_string()).await?;
        }
        discarded
    }
}

/// Notes on the tenant `id` why the work on it failed, while it still has `status`.
pub(crate) async fn note_failure(id: i64, status: TenantStatus, failure: &str) -> laravel::Result<()> {
    let status = status.name();
    let failure = failure.to_owned();
    central(async move {
        db::query!("UPDATE tenants SET failure = {failure}, updated_at = now() WHERE id = {id} AND status = {status}")
            .update()
            .await
    })
    .await?;
    Ok(())
}

/// Makes a tenant: its subdomain, a role and a database of its own, the application's migrations and its setup.
#[command("tenants:create")]
async fn create_command(
    /// Its subdomain label: a to z, 0 to 9 and `-`; it names the database and never changes.
    slug: String,
    /// Its name, as people see it.
    #[arg(long)]
    name: String,
    /// The address of its first administrator, for the application's setup command.
    #[arg(long)]
    admin: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let new = NewTenant { slug, name, admin };
    match Box::pin(create(new)).await {
        Ok(tenant) => {
            let host = tenant.primary_host().await?.unwrap_or_default();
            console.success(format!("Tenant `{}` is ready at {host}.", tenant.slug));
            Ok(0)
        }
        Err(error) => {
            console.error(error.to_string());
            Ok(1)
        }
    }
}

/// Removes a tenant a stopped run left half made (`provisioning`): its role, the database that role owns, and its row.
#[command("tenants:discard")]
async fn discard_command(
    /// The half-made tenant's slug.
    slug: String,
    console: &mut Console,
) -> laravel::Result<u8> {
    match Box::pin(discard(&slug)).await {
        Ok(()) => {
            console.success(format!("Tenant `{slug}` was discarded."));
            Ok(0)
        }
        Err(error) => {
            console.error(error.to_string());
            Ok(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use laravel::testing::prelude::*;

    use super::*;

    fn settings() -> Settings {
        Settings {
            central_hosts: vec!["admin.example.com".to_owned()],
            reserved: vec!["billing".to_owned()],
            ..Settings::default()
        }
    }

    #[test]
    fn a_slug_is_a_short_dns_label_no_one_else_needs() {
        let settings = settings();
        for good in ["acme", "a", "acme-gmbh", "x1", "a2b"] {
            assert_eq!(slug_fault(good, &settings), None, "{good}");
        }
        for bad in [
            "",
            "Acme",
            "acme_gmbh",
            "acme.de",
            "-acme",
            "acme-",
            "xn--acme",
            "ab--c",
            "www",
            "admin",
            "billing",
            "a234567890123456789012345678901",
        ] {
            assert!(slug_fault(bad, &settings).is_some(), "{bad}");
        }
    }

    #[test]
    fn a_database_name_past_postgres_limit_is_refused_before_anything_is_made() {
        let settings = Settings {
            base: Some(ConnectionConfig::new(format!(
                "postgres://db.example.com/{}",
                "c".repeat(40)
            ))),
            subdomain_base: Some("example.com".to_owned()),
            ..settings()
        };

        let fits = Plan::check(&NewTenant::new("a".repeat(22), "Fits"), &settings)
            .unwrap()
            .unwrap();
        let refused = Plan::check(&NewTenant::new("a".repeat(23), "Too long"), &settings)
            .unwrap()
            .unwrap_err();

        assert_eq!(fits.name.len(), 63);
        assert_eq!(fits.host, format!("{}.example.com", "a".repeat(22)));
        assert_eq!(refused.0, Refusal::SlugTooLong);
        assert!(refused.into_error().to_string().contains("63 bytes"));
    }

    #[test]
    fn the_first_label_of_a_central_host_is_reserved() {
        let settings = Settings {
            central_hosts: vec!["app.example.com".to_owned()],
            ..Settings::default()
        };

        assert_eq!(slug_fault("app", &settings), Some(Refusal::SlugReserved));
        assert_eq!(slug_fault("apps", &settings), None);
    }

    #[test]
    fn a_first_administrator_needs_an_address() {
        for good in [
            "chef@acme.de",
            "a.b+c@sub.acme-gmbh.de",
            "x@xn--bcher-kva.de",
            "chef@bücher.de",
        ] {
            assert!(is_address(good), "{good}");
        }
        for bad in [
            "",
            "not an address",
            "--no-interaction",
            "-x@acme.de",
            "@acme.de",
            "chef@",
            "chef@localhost",
            "chef@127.0.0.1",
            "chef @acme.de",
            "chef@acme.de\n",
        ] {
            assert!(!is_address(bad), "{bad}");
        }
    }

    fn application() -> Application {
        Application::configure()
            // Not the crate's own directory, whose `lang` the application would read as its own.
            .for_testing(concat!(env!("CARGO_MANIFEST_DIR"), "/tests"))
            .create()
    }

    #[laravel::test(app = application)]
    async fn a_name_with_a_quote_and_a_backslash_is_found_however_the_server_reads_strings(_app: Application) {
        let name = r"tenancy_literal_it\'s \\ ''here";
        let mark = r"made for it\'s \\ ''here";
        let quoted = quote(name);
        let server = std::env::var("DATABASE_URL").expect("the tests need DATABASE_URL");
        for conforming in ["on", "off"] {
            let connection = db::manager()
                .connect(ConnectionConfig::new(server.clone()).max_connections(1))
                .unwrap();
            let provisioner = Provisioner(connection);
            for statement in [
                format!("SET standard_conforming_strings = {conforming}"),
                // What a run that failed left behind.
                format!("DROP DATABASE IF EXISTS {quoted}"),
                format!("DROP ROLE IF EXISTS {quoted}"),
                format!("CREATE ROLE {quoted}"),
                format!("COMMENT ON ROLE {quoted} IS {}", provisioner.literal(mark).unwrap()),
                format!("CREATE DATABASE {quoted} OWNER {quoted}"),
            ] {
                provisioner.step(statement).await.unwrap();
            }

            assert!(provisioner.role_exists(name).await.unwrap(), "{conforming}");
            assert!(provisioner.has_role(name, mark).await.unwrap(), "{conforming}");
            assert!(!provisioner.has_role(name, "another's").await.unwrap(), "{conforming}");
            assert!(provisioner.database_exists(name).await.unwrap(), "{conforming}");
            assert!(provisioner.owns(name, name).await.unwrap(), "{conforming}");
            let open = provisioner.refuse_open_databases(name).await.unwrap_err().to_string();
            assert!(open.contains(name), "{conforming}: {open}");

            provisioner.step(format!("DROP DATABASE {quoted}")).await.unwrap();
            provisioner.step(format!("DROP ROLE {quoted}")).await.unwrap();
        }
    }

    #[test]
    fn a_name_is_quoted_with_its_quotes_doubled() {
        assert_eq!(quote("laravel_acme"), "\"laravel_acme\"");
        assert_eq!(quote("a\"b"), "\"a\"\"b\"");
    }

    #[test]
    fn the_server_of_a_url_or_options() {
        let url = Source::Url("postgres://u:p@DB.example.com/app?sslmode=require".to_owned());

        assert_eq!(
            server_of(&url),
            Some(Server {
                host: "db.example.com".to_owned(),
                port: 5432,
                database: "app".to_owned()
            })
        );
    }

    #[test]
    fn a_name_of_blanks_looks_empty_and_one_with_a_blank_between_letters_doesnt() {
        for name in ["", " ", "\u{2800}", "\u{2800} \u{2800}", "\u{3000}\u{2800}"] {
            assert!(looks_empty(name), "{name:?}");
        }
        for name in ["Acme", "Acme\u{2800}GmbH", "\u{2800}A", "\u{2801}"] {
            assert!(!looks_empty(name), "{name:?}");
        }
    }

    #[test]
    fn a_name_is_shown_as_it_is_without_characters_that_arent_shown_as_text() {
        for name in [
            "Acme GmbH",
            "Caf\u{E9} Cafe\u{301}",
            "\u{5E9}\u{5DC}\u{5D5}\u{5DD} Ltd",
            "\u{645}\u{6CC}\u{200C}\u{62E}\u{648}\u{627}\u{647}\u{645}",
            "\u{915}\u{94D}\u{200D}\u{937}",
            "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467} Familie",
            "\u{1F3F3}\u{FE0F}\u{200D}\u{1F308} Pride",
            "\u{2764}\u{FE0F} Herz \u{263A}\u{FE0E}",
            "\u{2800}",
            "\u{845B}\u{57CE}",
        ] {
            assert!(is_shown_as_it_is(name), "{name}");
        }
        for name in [
            "A\u{0}cme",
            "Acme\tGmbH",
            "Ac\nme",
            "Acme\u{85}x",
            "Acme\u{2028}GmbH",
            "Acme\u{2029}x",
            "Acme\u{200B}",
            "\u{FEFF}Acme",
            "A\u{61C}b",
            "A\u{200E}b",
            "Acme\u{E0041}",
            "Acme\u{202E}HbmG",
            "Acme\u{2066}x\u{2069}",
            "Acme\u{E000}",
            "\u{200D}Acme",
            "Acme\u{200C}",
            "Acme \u{200D}GmbH",
            "Ac\u{200C}\u{200D}me",
            "\u{3164}",
            "Acme\u{3164}GmbH",
            "A\u{FFA0}b",
            "\u{115F}Acme",
            "A\u{1160}b",
            "A\u{34F}b",
            "A\u{180B}b",
            "A\u{17B4}b",
            "A\u{2065}b",
            "Acme\u{E0080}",
            "A\u{FE00}b",
            "\u{845B}\u{E0100}\u{57CE}",
            "Acme\u{E0100}\u{E0101}\u{E0102}",
            "Acme\u{FFFF}",
            "Acme\u{FDD0}",
            "\u{FE0F}Acme",
            "Acme \u{FE0F}",
            "A\u{FE0F}\u{FE0F}",
            "\u{2764}\u{FE0F}\u{FE0E}",
        ] {
            assert!(!is_shown_as_it_is(name), "{name:?}");
        }
    }

    #[test]
    fn the_server_of_a_url_is_read_decoded_as_the_driver_reads_it() {
        let url = Source::Url("postgres://u:p@DB%2Dmain.example.com/my%5Fapp%20db".to_owned());

        assert_eq!(
            server_of(&url),
            Some(Server {
                host: "db-main.example.com".to_owned(),
                port: 5432,
                database: "my_app db".to_owned()
            })
        );
    }

    #[test]
    fn the_server_of_a_url_is_the_one_its_query_names() {
        let socket = |url: &str| server_of(&Source::Url(url.to_owned())).map(|server| (server.host, server.port));

        assert_eq!(
            socket("postgres://u@localhost/app?host=/run/postgresql"),
            Some(("/run/postgresql".to_owned(), 5432))
        );
        assert_ne!(
            socket("postgres://u@localhost/app?host=/a"),
            socket("postgres://u@localhost/app?host=/b")
        );
        assert_eq!(
            socket("postgres://u@localhost/app?host=DB.internal&port=5433"),
            Some(("db.internal".to_owned(), 5433))
        );
        let mut options = laravel::config::database::PostgresOptions::new();
        options.socket = Some("/run/postgresql".into());
        assert_eq!(
            server_of(&Source::Postgres(options)).map(|server| server.host),
            Some("/run/postgresql".to_owned())
        );
    }
}
