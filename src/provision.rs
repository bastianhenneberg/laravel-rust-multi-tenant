//! Making a tenant: its central row and subdomain, a role and a database of its own, the application's schema in it,
//! and what the application sets up there. All of it, or none of it.
//!
//! Making roles and databases takes rights the application must not have while it serves requests. They come with a
//! connection of their own, `TENANCY_PROVISION_DATABASE_URL`, which only the console and the central worker are given,
//! and which a tenant's process never sees.

use laravel::config::Section;
use laravel::config::database::{ConnectionConfig, Source};
use laravel::console::{Console, command};
use laravel::db::{self, AssertSqlSafe, Connection};
use laravel::queue::{Queueable, job};

use crate::framework_gaps::tenant_processes::tenant_process;
use crate::scope::central;
use crate::settings::Settings;
use crate::{DomainKind, Tenant, TenantDomain, TenantStatus};

/// The variable of the connection that makes tenants' roles and databases.
pub(crate) const PROVISION_URL: &str = "TENANCY_PROVISION_DATABASE_URL";

/// The longest subdomain label a tenant may have.
const SLUG_AT_MOST: usize = 30;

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
/// In order: its row and subdomain in the central database, a role that may sign in to its database and no other, the
/// database with the application's migrations, and then the application's setup command in the tenant's process,
/// which gets `--admin <email>` when the tenant has a first administrator.
///
/// When a step fails, what this call made is removed again, and the error names the step.
///
/// # Errors
///
/// `422` when the slug, the name or the administrator can't be taken, or the slug or host is taken already; `500`
/// when a step fails, or `TENANCY_PROVISION_DATABASE_URL` is missing or names another server.
pub async fn create(new: NewTenant) -> laravel::Result<Tenant> {
    let settings = laravel::resolve::<Settings>().await?;
    let plan = Plan::check(&new, &settings)?;
    let admin = provision_connection(&settings)?;
    let tenant = match Box::pin(plan.insert(&new)).await {
        Ok(tenant) => tenant,
        Err(error) => {
            admin.disconnect();
            return Err(error);
        }
    };
    let mut made = Made::default();
    let result = Box::pin(plan.build(&admin, &tenant, &settings, &new, &mut made)).await;
    let tenant = match result {
        Ok(tenant) => tenant,
        Err(error) => {
            let left = made.undo(&admin, &plan, tenant.id).await;
            admin.disconnect();
            return Err(match left {
                None => laravel::abort_with(500, format!("tenant `{}` wasn't made: {error}", new.slug)),
                Some(left) => laravel::abort_with(
                    500,
                    format!(
                        "tenant `{}` wasn't made: {error}; {left} could not be removed, remove it by hand",
                        new.slug
                    ),
                ),
            });
        }
    };
    admin.disconnect();
    Ok(tenant)
}

/// The names a new tenant gets, checked before anything is made.
#[derive(Debug)]
struct Plan {
    slug: String,
    host: String,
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
        if new.name.trim().is_empty() {
            return Err(laravel::abort_with(422, "a tenant needs a name"));
        }
        if new.admin.is_some() && settings.setup_command.is_none() {
            return Err(laravel::abort_with(
                422,
                "a first administrator needs the application's setup command: name it with `setup_command`",
            ));
        }
        let Some(base) = settings.subdomain_base.as_deref() else {
            return Err(laravel::abort_with(
                422,
                "tenants' subdomains need a domain: `APP_URL` names none, so name it with `subdomains_of`",
            ));
        };
        let central = central_database(settings)?;
        let name = format!("{central}_{}", slug.replace('-', "_"));
        if name.len() > IDENTIFIER_AT_MOST {
            return Err(laravel::abort_with(
                422,
                format!(
                    "the database `{name}` would be longer than PostgreSQL's {IDENTIFIER_AT_MOST} bytes: choose a \
                     shorter slug"
                ),
            ));
        }
        Ok(Self {
            host: format!("{slug}.{base}"),
            slug,
            name,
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
        inserted.map_err(|error| {
            if db::is_unique_violation(&error) {
                laravel::abort_with(422, format!("a tenant with the slug `{}` exists already", self.slug))
            } else {
                error
            }
        })
    }

    /// Everything after the row; `made` notes each thing made, for the way back.
    async fn build(
        &self,
        admin: &Connection,
        tenant: &Tenant,
        settings: &Settings,
        new: &NewTenant,
        made: &mut Made,
    ) -> laravel::Result<Tenant> {
        let role = quote(&self.name);
        let verifier = postgres_protocol::password::scram_sha_256(tenant.db_password.as_bytes());
        step(
            admin,
            format!(
                "CREATE ROLE {role} LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION NOBYPASSRLS \
                 PASSWORD '{verifier}'"
            ),
        )
        .await
        .map_err(|error| laravel::abort_with(500, format!("its role couldn't be made: {error}")))?;
        made.role = true;
        // The provisioning role acts as the tenant's while it makes the database the role's and closes it to others.
        step(admin, format!("GRANT {role} TO CURRENT_USER"))
            .await
            .map_err(|error| laravel::abort_with(500, format!("its role couldn't be taken on: {error}")))?;
        let database = make_database(admin, &role, made).await;
        let given_up = step(admin, format!("REVOKE {role} FROM CURRENT_USER")).await;
        database?;
        given_up.map_err(|error| laravel::abort_with(500, format!("its role couldn't be given up: {error}")))?;

        run_in_tenant(
            tenant,
            settings,
            &["migrate", "--force", "--no-interaction"],
            &self.host,
        )
        .await
        .map_err(|error| laravel::abort_with(500, format!("its migrations failed{error}")))?;
        if let Some(setup) = &self.setup {
            let mut arguments = vec![setup.as_str(), "--no-interaction"];
            if let Some(email) = &new.admin {
                arguments.extend(["--admin", email.as_str()]);
            }
            run_in_tenant(tenant, settings, &arguments, &self.host)
                .await
                .map_err(|error| laravel::abort_with(500, format!("the setup command `{setup}` failed{error}")))?;
        }

        let id = tenant.id;
        Box::pin(central(async move {
            db::query!("UPDATE tenants SET status = 'active', updated_at = now() WHERE id = {id}")
                .update()
                .await?;
            Tenant::find_or_fail(id).await
        }))
        .await
    }
}

/// The tenant's database, owned by its role and closed to every other.
async fn make_database(admin: &Connection, role: &str, made: &mut Made) -> laravel::Result<()> {
    step(admin, format!("CREATE DATABASE {role} OWNER {role}"))
        .await
        .map_err(|error| laravel::abort_with(500, format!("its database couldn't be made: {error}")))?;
    made.database = true;
    step(
        admin,
        format!("REVOKE CONNECT, TEMPORARY ON DATABASE {role} FROM PUBLIC"),
    )
    .await
    .map_err(|error| laravel::abort_with(500, format!("its database couldn't be closed to others: {error}")))
}

/// What a call to [`create`] made, so a failure removes that and nothing else.
#[derive(Debug, Default)]
struct Made {
    role: bool,
    database: bool,
}

impl Made {
    /// Removes what was made, the tenant's rows last; what couldn't be removed, if anything.
    async fn undo(&self, admin: &Connection, plan: &Plan, id: i64) -> Option<String> {
        let name = quote(&plan.name);
        let mut left = Vec::new();
        if self.database {
            // Dropping it takes acting as its owner again.
            let _ = step(admin, format!("GRANT {name} TO CURRENT_USER")).await;
            if step(admin, format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"))
                .await
                .is_err()
            {
                left.push(format!("the database `{}`", plan.name));
            }
        }
        if self.role && step(admin, format!("DROP ROLE IF EXISTS {name}")).await.is_err() {
            left.push(format!("the role `{}`", plan.name));
        }
        // With the database or role still there, the row keeps naming them: `tenants:list` shows it.
        if left.is_empty() {
            let removed = central(async move {
                db::query!("DELETE FROM tenant_domains WHERE tenant_id = {id}")
                    .delete()
                    .await?;
                db::query!("DELETE FROM tenants WHERE id = {id}").delete().await
            })
            .await;
            if removed.is_err() {
                left.push(format!("the row of tenant `{}`", plan.slug));
            }
        }
        (!left.is_empty()).then(|| left.join(" and "))
    }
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

/// The connection that makes roles and databases: `TENANCY_PROVISION_DATABASE_URL`, on the central connection's server.
fn provision_connection(settings: &Settings) -> laravel::Result<Connection> {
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
    db::manager().connect(ConnectionConfig::new(url).max_connections(1))
}

/// Where a connection goes.
#[derive(Debug, PartialEq, Eq)]
struct Server {
    host: String,
    port: u16,
    database: String,
}

/// The server and database of a PostgreSQL connection.
fn server_of(source: &Source) -> Option<Server> {
    match source {
        Source::Url(url) => {
            let url = url::Url::parse(url).ok()?;
            Some(Server {
                host: url.host_str()?.to_ascii_lowercase(),
                port: url.port().unwrap_or(5432),
                database: url.path().trim_start_matches('/').to_owned(),
            })
        }
        Source::Postgres(options) => Some(Server {
            host: options.host.to_ascii_lowercase(),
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

/// Runs one statement that can't run in a transaction, as `CREATE DATABASE`; why it failed, in the database's words
/// only: the framework's message names the statement, and one holds the role's password verifier.
async fn step(admin: &Connection, statement: String) -> Result<(), String> {
    match admin.query(AssertSqlSafe(statement)).unprepared().await {
        Ok(_) => Ok(()),
        Err(error) => Err(error
            .downcast_ref::<db::DatabaseError>()
            .map_or_else(|| "the statement failed".to_owned(), ToString::to_string)),
    }
}

/// Runs the application with `arguments` in the tenant's process; what went wrong, as `: …`, if it failed.
async fn run_in_tenant(tenant: &Tenant, settings: &Settings, arguments: &[&str], host: &str) -> Result<(), String> {
    let arguments: Vec<String> = arguments.iter().map(|argument| (*argument).to_owned()).collect();
    let process = tenant_process(tenant, settings, &arguments, Some(host)).map_err(|error| format!(": {error}"))?;
    match process.run().await {
        Ok(result) if result.successful() => Ok(()),
        Ok(_) => Err(String::new()),
        Err(error) => Err(format!(": {error}")),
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

// Once: a failure removed what it made, and the next try would only fail the same way.
#[job(tries = 1)]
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
}
