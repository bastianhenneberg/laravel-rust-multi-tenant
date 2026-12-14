//! Making a tenant: its central row and subdomain, a role and a database of its own, the application's schema in it,
//! and what the application sets up there. All of it, or none of it.
//!
//! Making roles and databases takes rights the application must not have while it serves requests. They come with a
//! connection of their own, `TENANCY_PROVISION_DATABASE_URL`, which only the console and the central worker are given.
//! A tenant's process is started without it, and refuses to start when it sees it anyway, from its environment or the
//! application's `.env`.

use laravel::config::Section;
use laravel::config::database::{ConnectionConfig, Source};
use laravel::console::{Console, command};
use laravel::db::{self, AssertSqlSafe, Connection, Transaction};
use laravel::queue::{Queueable, job};

use crate::framework_gaps::tenant_processes::tenant_process;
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
    let seen = laravel::config()
        .section::<Provisioning>()
        .url
        .as_ref()
        .is_some_and(|url| !url.is_empty());
    if seen {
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
    let settings = laravel::resolve::<Settings>().await?;
    let plan = Plan::check(&new, &settings)?;
    let provisioner = Provisioner::connect(&settings)?;
    provisioner.refuse_open_databases(&plan.central).await?;
    let Some(lock) = lock(&settings, &plan.name).await? else {
        return Err(laravel::abort_with(
            422,
            format!("tenant `{}` is being made right now", plan.slug),
        ));
    };
    let tenant = Box::pin(plan.insert(&new)).await?;
    let made = laravel::task::spawn(async move {
        let mut made = Made::default();
        let built = Box::pin(plan.build(&provisioner, &tenant, &settings, &new, &mut made)).await;
        match built {
            Ok(()) => {
                lock.activate(tenant.id).await.map_err(|error| {
                    laravel::abort_with(
                        500,
                        format!(
                            "tenant `{0}` was made but couldn't be marked active: {error}; `tenants:discard {0}` \
                             removes it",
                            plan.slug
                        ),
                    )
                })?;
                let id = tenant.id;
                Box::pin(central(async move { Tenant::find_or_fail(id).await })).await
            }
            Err(error) => Err(laravel::abort_with(
                500,
                match remove(&provisioner, lock, &plan.name, &plan.slug, tenant.id, &made).await {
                    Ok(()) => format!("tenant `{}` wasn't made: {error}", plan.slug),
                    Err(left) => format!(
                        "tenant `{0}` wasn't made: {error}; {left}: once that is fixed, `tenants:discard {0}` removes \
                         the rest",
                        plan.slug
                    ),
                },
            )),
        }
    });
    made.await?
}

/// Removes a tenant a stopped run left half made.
///
/// A run is stopped as when its process is killed. This removes the tenant's database if its role owns it, its role,
/// and its row. A tenant that is active or suspended, or being made right now, stays as it is.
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
    let Some(mut lock) = lock(&settings, &tenant.database).await? else {
        return Err(laravel::abort_with(
            422,
            format!("tenant `{slug}` is being made right now"),
        ));
    };
    // What was read before the lock may be out of date: a run can have finished in between. `remove` checks again,
    // as it does for a run's own way back; this check answers `422` before anything is looked at.
    if !lock.still_half_made(tenant.id).await? {
        lock.release().await;
        return Err(laravel::abort_with(
            422,
            format!("tenant `{slug}` isn't half made any more"),
        ));
    }
    let made = Made {
        role: provisioner.role_exists(&tenant.db_username).await?,
        database: provisioner.owns(&tenant.database, &tenant.db_username).await?,
    };
    remove(&provisioner, lock, &tenant.database, &slug, tenant.id, &made)
        .await
        .map_err(|left| laravel::abort_with(500, format!("tenant `{slug}` wasn't discarded: {left}")))
}

/// A lock on the tenant named `name` while it is made or discarded, held by a transaction on the central connection:
/// it ends with the transaction, or with the connection when its process is killed. `None` while another holds it.
async fn lock(settings: &Settings, name: &str) -> laravel::Result<Option<Lock>> {
    let mut transaction = db::connection(&settings.central)?.begin().await?;
    let key = literal(&format!("laravel-rust-tenants {name}"));
    let locked = transaction
        .query(AssertSqlSafe(format!(
            "SELECT pg_try_advisory_xact_lock(hashtextextended({key}, 0))"
        )))
        .scalar::<bool>()
        .await?;
    Ok((locked == Some(true)).then_some(Lock(transaction)))
}

/// The lock on a tenant, and the transaction that holds it. What a destructive step decides on is read in it, with the
/// tenant's row locked as well, so nothing changes the tenant between the reading and the step.
struct Lock(Transaction<'static>);

impl Lock {
    /// Whether the tenant is still `provisioning`; its row stays locked until the lock ends.
    async fn still_half_made(&mut self, id: i64) -> laravel::Result<bool> {
        let status = self
            .0
            .query(AssertSqlSafe(format!(
                "SELECT status FROM tenants WHERE id = {id} FOR UPDATE"
            )))
            .scalar::<String>()
            .await?;
        Ok(status.as_deref() == Some(TenantStatus::Provisioning.name()))
    }

    /// Makes the tenant active, and ends the lock with it.
    async fn activate(mut self, id: i64) -> laravel::Result<()> {
        self.0
            .query(AssertSqlSafe(format!(
                "UPDATE tenants SET status = 'active', updated_at = now() WHERE id = {id}"
            )))
            .statement()
            .await?;
        self.0.commit().await
    }

    /// Deletes the tenant's rows, and ends the lock with it.
    async fn delete(mut self, id: i64) -> laravel::Result<()> {
        self.0
            .query(AssertSqlSafe(format!(
                "DELETE FROM tenant_domains WHERE tenant_id = {id}; DELETE FROM tenants WHERE id = {id}"
            )))
            .unprepared()
            .await?;
        self.0.commit().await
    }

    async fn release(self) {
        let _ = self.0.rollback().await;
    }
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
    fn check(new: &NewTenant, settings: &Settings) -> laravel::Result<Self> {
        let slug = new.slug.trim().to_ascii_lowercase();
        if let Some(fault) = slug_fault(&slug, settings) {
            return Err(laravel::abort_with(422, format!("the slug `{slug}` {fault}")));
        }
        let name = new.name.trim();
        if name.is_empty() || name.chars().count() > NAME_AT_MOST {
            return Err(laravel::abort_with(
                422,
                format!("a tenant needs a name of 1 to {NAME_AT_MOST} characters"),
            ));
        }
        if let Some(admin) = &new.admin {
            if settings.setup_command.is_none() {
                return Err(laravel::abort_with(
                    422,
                    "a first administrator needs the application's setup command: name it with `setup_command`",
                ));
            }
            if !is_address(admin) {
                return Err(laravel::abort_with(
                    422,
                    format!("`{admin}` isn't an email address for the first administrator"),
                ));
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
            return Err(laravel::abort_with(
                422,
                format!(
                    "the database `{database}` would be longer than PostgreSQL's {IDENTIFIER_AT_MOST} bytes: choose \
                     a shorter slug"
                ),
            ));
        }
        Ok(Self {
            host: format!("{slug}.{base}"),
            slug,
            central,
            name: database,
            setup: settings.setup_command.clone(),
        })
    }

    /// The tenant's row and subdomain, still being made. A tenant with the same slug, host, database or role stops it
    /// here, before anything else is made.
    async fn insert(&self, new: &NewTenant) -> laravel::Result<Tenant> {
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
            Ok(tenant) => Ok(tenant),
            Err(error) if db::is_unique_violation(&error) => Err(self.taken().await),
            Err(error) => Err(error),
        }
    }

    /// Why the slug is taken: by a tenant, or by one a stopped run left half made.
    async fn taken(&self) -> laravel::Error {
        let slug = self.slug.clone();
        let existing = central(async move { Tenant::query().filter(Tenant::slug.eq(slug)).first().await }).await;
        match existing {
            Ok(Some(tenant)) if tenant.status == TenantStatus::Provisioning => laravel::abort_with(
                422,
                format!(
                    "tenant `{0}` was left half made by a run that stopped: `tenants:discard {0}` removes it",
                    self.slug
                ),
            ),
            _ => laravel::abort_with(422, format!("a tenant with the slug `{}` exists already", self.slug)),
        }
    }

    /// Everything after the row; `made` notes each thing made, for the way back.
    async fn build(
        &self,
        provisioner: &Provisioner,
        tenant: &Tenant,
        settings: &Settings,
        new: &NewTenant,
        made: &mut Made,
    ) -> laravel::Result<()> {
        let role = quote(&self.name);
        let verifier = postgres_protocol::password::scram_sha_256(tenant.db_password.as_bytes());
        provisioner
            .step(format!(
                "CREATE ROLE {role} LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION NOBYPASSRLS \
                 PASSWORD '{verifier}'"
            ))
            .await
            .map_err(|reason| laravel::abort_with(500, format!("its role couldn't be made: {reason}")))?;
        made.role = true;
        // The provisioning role acts as the tenant's while it makes the database the role's and closes it to others.
        provisioner
            .step(format!("GRANT {role} TO CURRENT_USER"))
            .await
            .map_err(|reason| laravel::abort_with(500, format!("its role couldn't be taken on: {reason}")))?;
        let database = make_database(provisioner, &role, made).await;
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
            if let Some(email) = &new.admin {
                arguments.extend(["--admin", email.as_str()]);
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

/// The tenant's database, owned by its role and closed to every other.
async fn make_database(provisioner: &Provisioner, role: &str, made: &mut Made) -> laravel::Result<()> {
    provisioner
        .step(format!("CREATE DATABASE {role} OWNER {role}"))
        .await
        .map_err(|reason| laravel::abort_with(500, format!("its database couldn't be made: {reason}")))?;
    made.database = true;
    provisioner
        .step(format!("REVOKE CONNECT, TEMPORARY ON DATABASE {role} FROM PUBLIC"))
        .await
        .map_err(|reason| laravel::abort_with(500, format!("its database couldn't be closed to others: {reason}")))
}

/// What a run made, so the way back removes that and nothing else.
#[derive(Debug, Default)]
struct Made {
    role: bool,
    database: bool,
}

/// Removes what was made of the tenant `name`, its rows last and only when nothing else is left: a row that names a
/// database or role still there keeps them in `tenants:list`. Decides on the tenant as read under `lock`, and only
/// while it is still `provisioning`; what was left, if anything.
async fn remove(
    provisioner: &Provisioner,
    mut lock: Lock,
    name: &str,
    slug: &str,
    id: i64,
    made: &Made,
) -> Result<(), String> {
    match lock.still_half_made(id).await {
        Ok(true) => {}
        Ok(false) => {
            lock.release().await;
            return Err(format!(
                "nothing was removed, as tenant `{slug}` isn't half made any more"
            ));
        }
        Err(error) => {
            lock.release().await;
            return Err(format!(
                "nothing was removed, as tenant `{slug}` couldn't be read: {error}"
            ));
        }
    }
    let quoted = quote(name);
    let mut left = Vec::new();
    if made.database {
        // Dropping it takes acting as its owner again.
        let _ = provisioner.step(format!("GRANT {quoted} TO CURRENT_USER")).await;
        if provisioner
            .step(format!("DROP DATABASE IF EXISTS {quoted} WITH (FORCE)"))
            .await
            .is_err()
        {
            left.push(format!("the database `{name}`"));
        }
    }
    if made.role && provisioner.step(format!("DROP ROLE IF EXISTS {quoted}")).await.is_err() {
        left.push(format!("the role `{name}`"));
    }
    if !left.is_empty() {
        lock.release().await;
        return Err(format!("{} could not be removed", left.join(" and ")));
    }
    lock.delete(id)
        .await
        .map_err(|error| format!("the row of tenant `{slug}` could not be removed: {error}"))
}

/// Why `slug` can't be a tenant's subdomain label, if it can't.
fn slug_fault(slug: &str, settings: &Settings) -> Option<String> {
    if slug.is_empty() || slug.len() > SLUG_AT_MOST {
        return Some(format!("needs 1 to {SLUG_AT_MOST} characters"));
    }
    if !slug
        .bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        return Some("may hold only a to z, 0 to 9 and `-`".to_owned());
    }
    if slug.starts_with('-') || slug.ends_with('-') || slug.get(2..4) == Some("--") {
        return Some("can't start or end with `-`, or have `--` as its third and fourth characters".to_owned());
    }
    let central_labels = settings.central_hosts.iter().filter_map(|host| host.split('.').next());
    if RESERVED.contains(&slug)
        || settings.reserved.iter().any(|reserved| reserved == slug)
        || central_labels.into_iter().any(|label| label == slug)
    {
        return Some("is reserved".to_owned());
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
struct Provisioner(Connection);

impl Drop for Provisioner {
    fn drop(&mut self) {
        self.0.disconnect();
    }
}

impl Provisioner {
    /// The provisioning connection, on the central connection's server.
    fn connect(settings: &Settings) -> laravel::Result<Self> {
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
                literal(central)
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
                literal(role)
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
                literal(database),
                literal(role)
            )))
            .scalar::<bool>()
            .await?;
        Ok(owned == Some(true))
    }

    /// Runs one statement that can't run in a transaction, as `CREATE DATABASE`; why it failed, in the database's
    /// words only: the framework's message names the statement, and one holds the role's password verifier.
    async fn step(&self, statement: String) -> Result<(), String> {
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
            let mut host = url.host_str()?.to_ascii_lowercase();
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
                database: url.path().trim_start_matches('/').to_owned(),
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

/// `name` as a quoted PostgreSQL identifier.
fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// `text` as a PostgreSQL string literal.
fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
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

/// Makes a tenant on the central worker, as [`create`] does; for a page that shouldn't wait for it.
#[derive(Debug, Queueable)]
#[non_exhaustive]
pub struct ProvisionTenant {
    /// Its subdomain label.
    pub slug: String,
    /// Its name.
    pub name: String,
    /// The address of its first administrator.
    pub admin: Option<String>,
}

impl ProvisionTenant {
    /// The job for `tenant`.
    #[must_use]
    pub fn new(tenant: NewTenant) -> Self {
        Self {
            slug: tenant.slug,
            name: tenant.name,
            admin: tenant.admin,
        }
    }
}

// Once: a failure removed what it made, and the next try would only fail the same way. Long enough for an
// application's migrations and setup; past it the worker stops waiting, and the steps still end on their own.
#[job(tries = 1, timeout = 30.minutes())]
impl ProvisionTenant {
    async fn handle(self) -> laravel::Result<()> {
        Box::pin(create(NewTenant {
            slug: self.slug,
            name: self.name,
            admin: self.admin,
        }))
        .await?;
        Ok(())
    }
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

/// Removes a tenant a stopped run left half made (`provisioning`): its database if its role owns it, its role, and
/// its row.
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

        let fits = Plan::check(&NewTenant::new("a".repeat(22), "Fits"), &settings).unwrap();
        let refused = Plan::check(&NewTenant::new("a".repeat(23), "Too long"), &settings).unwrap_err();

        assert_eq!(fits.name.len(), 63);
        assert_eq!(fits.host, format!("{}.example.com", "a".repeat(22)));
        assert!(refused.to_string().contains("63 bytes"), "{refused}");
    }

    #[test]
    fn the_first_label_of_a_central_host_is_reserved() {
        let settings = Settings {
            central_hosts: vec!["app.example.com".to_owned()],
            ..Settings::default()
        };

        assert_eq!(slug_fault("app", &settings).as_deref(), Some("is reserved"));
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

    #[test]
    fn a_literal_has_its_quotes_doubled() {
        assert_eq!(literal("it's"), "'it''s'");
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
