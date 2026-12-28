//! Deleting a tenant: a suspended one only, named twice, its database dumped before it is dropped with its role and
//! its rows.

use std::path::{Component, Path, PathBuf};

use laravel::config::Config;
use laravel::config::database::Source;
use laravel::config::filesystems::DiskConfig;
use laravel::console::{Console, command};
use laravel::db;
use laravel::event::Event;
use laravel::process::Process;
use laravel::queue::{Queueable, job};
use laravel::time::Dates;

use crate::connection;
use crate::provision::{Lock, Provisioner, locked, note_failure, quote};
use crate::refusal::{Refusal, Refused};
use crate::scope::central;
use crate::settings::Settings;
use crate::{Tenant, TenantStatus};

/// The parameters of a tenant's URL that `pg_dump` reads as the driver does: the server, and how to reach it safely.
/// The others the driver keeps are its own, which `pg_dump` refuses.
const DUMP_PARAMETERS: [&str; 5] = ["host", "port", "sslmode", "sslrootcert", "application_name"];

/// What `pg_dump` gets of the application's environment: where programs are, the home with `~/.postgresql`'s
/// certificates, and the language of its messages.
const DUMP_ENVIRONMENT: [&str; 5] = ["PATH", "HOME", "LANG", "LC_ALL", "LC_MESSAGES"];

/// What every dump's session starts with, over the settings of the tenant's role, which it may set again itself after
/// [`set_back`]: a library to load that isn't there would keep `pg_dump` out. The others are those a restore starts
/// with; each is known to every PostgreSQL still supported, as an unknown one would refuse the session.
const DUMP_OPTIONS: &str = "-c local_preload_libraries= -c role=none -c default_transaction_read_only=off \
     -c statement_timeout=0 -c lock_timeout=0 -c idle_in_transaction_session_timeout=0 -c idle_session_timeout=0";

/// How long the dump waits for a table another session locked, before it fails and the tenant stays suspended with why:
/// whoever has the tenant's password can open a session again after [`set_back`] ended them, and hold a lock forever.
const DUMP_WAITS_FOR_A_LOCK: &str = "--lock-wait-timeout=10s";

/// At most this many dumps of one slug in one second; the next one is refused.
const DUMPS_A_SECOND: u32 = 100;

/// Deletes a suspended tenant: dumps its database into the folder of
/// [`keep_deleted_in`](crate::TenancyServiceProvider::keep_deleted_in), then drops the database and its role, then its
/// rows. `confirmation` is its slug again.
///
/// When the dump fails, nothing is dropped and the tenant is suspended again, with why in [`Tenant::failure`]. When
/// dropping fails after the dump, the tenant stays being deleted, with why; deleting it again goes on from there,
/// without a second dump once the database is gone.
///
/// # Errors
///
/// `404` when no tenant has the slug; `422` when the confirmation isn't the slug, or the tenant isn't suspended or
/// being deleted; `500` when the dump or a drop fails, or the provisioning connection can't be used.
pub async fn delete(slug: &str, confirmation: &str) -> laravel::Result<()> {
    let tenant = by_slug(slug).await?;
    mark_deleting(&tenant, confirmation).await?;
    let erased = Box::pin(erase(tenant.id)).await;
    if let Err(error) = &erased {
        note_failure(tenant.id, TenantStatus::Deleting, &error.to_string()).await?;
    }
    erased
}

/// Starts deleting `tenant`, as [`delete`] does, in [`DeleteTenant`] on [`QUEUE`](crate::QUEUE): it is being deleted
/// from now on, and its hosts answer `404`.
///
/// # Errors
///
/// `422` when the confirmation isn't the slug, or the tenant isn't suspended or being deleted; `500` when the central
/// database can't be written or the job can't be queued.
pub async fn delete_queued(tenant: &Tenant, confirmation: &str) -> laravel::Result<()> {
    mark_deleting(tenant, confirmation).await?;
    DeleteTenant { tenant_id: tenant.id }.dispatch().await?;
    Ok(())
}

/// Deletes the tenant [`delete_queued`] started, on the central worker that works [`QUEUE`](crate::QUEUE).
#[derive(Debug, Queueable)]
#[non_exhaustive]
pub struct DeleteTenant {
    /// The tenant, being deleted.
    pub tenant_id: i64,
}

// Once: a failure leaves the tenant suspended or being deleted with why, for someone to look at before trying again.
#[job(tries = 1, timeout = 30.minutes(), queue = "tenancy")]
impl DeleteTenant {
    async fn handle(self) -> laravel::Result<()> {
        let erased = Box::pin(erase(self.tenant_id)).await;
        if let Err(error) = &erased {
            note_failure(self.tenant_id, TenantStatus::Deleting, &error.to_string()).await?;
        }
        erased
    }
}

async fn by_slug(slug: &str) -> laravel::Result<Tenant> {
    let wanted = slug.to_owned();
    central(async move { Tenant::query().filter(Tenant::slug.eq(wanted)).first().await })
        .await?
        .ok_or_else(|| laravel::abort_with(404, format!("no tenant has the slug `{slug}`")))
}

/// Marks the tenant as being deleted, when it is suspended, or being deleted still after a failure.
async fn mark_deleting(tenant: &Tenant, confirmation: &str) -> laravel::Result<()> {
    if confirmation != tenant.slug {
        return Err(Refused::new(Refusal::Confirmation, tenant.slug.as_str()).into_error());
    }
    let id = tenant.id;
    let marked = central(async move {
        db::query!(
            "UPDATE tenants SET status = 'deleting', failure = NULL, updated_at = now() \
             WHERE id = {id} AND status IN ('suspended', 'deleting')"
        )
        .update()
        .await
    })
    .await?;
    if marked == 0 {
        return Err(laravel::abort_with(
            422,
            format!("tenant `{}` is deleted only once it is suspended", tenant.slug),
        ));
    }
    Ok(())
}

/// Dumps, then drops the tenant `id` that is being deleted; nothing when it is gone or no longer being deleted.
async fn erase(id: i64) -> laravel::Result<()> {
    let settings = laravel::resolve::<Settings>().await?;
    let Some(tenant) = Tenant::find_central(id).await? else {
        return Ok(());
    };
    if tenant.status != TenantStatus::Deleting {
        return Ok(());
    }
    let provisioner = Provisioner::connect(&settings)?;
    locked(&settings, &tenant.database, async |lock| {
        if !lock.still(id, TenantStatus::Deleting).await? {
            return Ok(());
        }
        let dumped = if provisioner.database_exists(&tenant.database).await? {
            let attempt = match set_back(&provisioner, &tenant).await {
                Ok(()) => dump(&tenant, &settings).await,
                Err(reason) => Err(format!("it couldn't be set back as it was made: {reason}")),
            };
            if attempt.is_err() {
                give_up(&provisioner, &tenant).await;
            }
            match attempt {
                Ok(file) => Some(file),
                // An earlier try was stopped while it dropped the database, which the server went on dropping.
                Err(_) if !provisioner.database_exists(&tenant.database).await? => None,
                Err(reason) => {
                    let failure = format!(
                        "tenant `{}` wasn't deleted, as its database couldn't be dumped: {reason}",
                        tenant.slug
                    );
                    lock.suspend_again(id, &failure).await?;
                    return Err(laravel::abort_with(500, failure));
                }
            }
        } else {
            // Dropped by an earlier try that failed after it: what is left are the role and the rows.
            None
        };
        if let Err(left) = drop_all(&provisioner, &tenant).await {
            let dumped = dumped.map_or_else(
                || "its database was dropped before".to_owned(),
                |file| format!("it was dumped to {}", file.display()),
            );
            return Err(laravel::abort_with(
                500,
                format!(
                    "tenant `{}` isn't deleted yet: {dumped}, but {left}; deleting it again goes on from there",
                    tenant.slug
                ),
            ));
        }
        if let Err(error) = (TenantDeleted {
            tenant_id: tenant.id,
            slug: tenant.slug.clone(),
        })
        .dispatch()
        .await
        {
            return Err(error.context(format!(
                "tenant `{}` isn't deleted yet: its database and role are gone, but a listener of `TenantDeleted` \
                 failed; deleting it again dispatches it again",
                tenant.slug
            )));
        }
        finish(lock, &tenant).await
    })
    .await?
    .ok_or_else(|| laravel::abort_with(422, format!("tenant `{}` is being changed right now", tenant.slug)))
}

/// A tenant's database and role are gone; its rows go right after. For what the application keeps of the tenant
/// elsewhere, such as its files: a listener removes them, best by queueing a job.
///
/// When a listener fails, the tenant stays being deleted with why, and deleting it again dispatches the event again:
/// a listener has to do no harm the second time, as deleting a folder that is gone already doesn't.
#[derive(Debug, Clone, Event)]
#[event(at_dispatch)]
#[non_exhaustive]
pub struct TenantDeleted {
    /// The tenant's id, which named its connection.
    pub tenant_id: i64,
    /// Its slug.
    pub slug: String,
}

/// Removes the tenant's rows and forgets its connection.
async fn finish(lock: &mut Lock, tenant: &Tenant) -> laravel::Result<()> {
    lock.delete(tenant.id).await?;
    connection::forget(tenant.id);
    Ok(())
}

/// Sets the tenant's database and role back as they were made. The role owns the database, so it may have changed
/// what keeps a dump out or the database from being dropped: its own password, which the dump signs in with, settings
/// for every session there, a limit of connections, `CONNECT` taken from itself, or making it a template, which can't
/// be dropped. Its sessions end first, before they could change it again.
async fn set_back(provisioner: &Provisioner, tenant: &Tenant) -> Result<(), String> {
    let database = quote(&tenant.database);
    let role = quote(&tenant.db_username);
    act_as_owner(provisioner, &role).await;
    let verifier = postgres_protocol::password::scram_sha_256(tenant.db_password.as_bytes());
    let user = provisioner
        .literal(&tenant.db_username)
        .map_err(|error| error.to_string())?;
    provisioner
        .step(format!(
            "ALTER ROLE {role} PASSWORD '{verifier}'; ALTER ROLE {role} RESET ALL; \
             ALTER ROLE {role} IN DATABASE {database} RESET ALL; \
             SELECT pg_terminate_backend(pid, 5000) FROM pg_stat_activity WHERE usename = {user}"
        ))
        .await?;
    provisioner
        .step(format!(
            "ALTER DATABASE {database} RESET ALL; \
             ALTER DATABASE {database} WITH ALLOW_CONNECTIONS true IS_TEMPLATE false CONNECTION LIMIT -1; \
             GRANT CONNECT ON DATABASE {database} TO {role}"
        ))
        .await
}

/// Changing or dropping a database takes acting as its owner.
async fn act_as_owner(provisioner: &Provisioner, role: &str) {
    let _ = provisioner.step(format!("GRANT {role} TO CURRENT_USER")).await;
}

/// Stops acting as the tenant's role, as making the tenant does, once it stays suspended; dropping it later takes the
/// role on again. Whether that worked changes nothing for the tenant, which stays suspended with why either way.
async fn give_up(provisioner: &Provisioner, tenant: &Tenant) {
    let role = quote(&tenant.db_username);
    let _ = provisioner.step(format!("REVOKE {role} FROM CURRENT_USER")).await;
}

/// Drops the tenant's database, which its connections can't keep open, then its role; what was left, if anything.
async fn drop_all(provisioner: &Provisioner, tenant: &Tenant) -> Result<(), String> {
    let database = quote(&tenant.database);
    let role = quote(&tenant.db_username);
    act_as_owner(provisioner, &role).await;
    provisioner
        .step(format!("DROP DATABASE IF EXISTS {database} WITH (FORCE)"))
        .await
        .map_err(|reason| format!("its database couldn't be dropped: {reason}"))?;
    provisioner
        .step(format!("DROP ROLE IF EXISTS {role}"))
        .await
        .map_err(|reason| format!("its role couldn't be dropped: {reason}"))
}

/// Dumps the tenant's database as its own role, in `pg_dump`'s custom format, to a file only the application's user
/// reads; the file, or why it failed. The role's password reaches `pg_dump` in its environment, never its arguments,
/// and of the application's environment only what [`DUMP_ENVIRONMENT`] names: the provisioning connection, which the
/// process that deletes has, stays out of `pg_dump`'s, which any process of the same user could read.
///
/// `pg_dump` writes under a hidden name of this process's; only a whole dump gets its own name, and never one a dump
/// already has.
async fn dump(tenant: &Tenant, settings: &Settings) -> Result<PathBuf, String> {
    let Source::Url(url) = connection::config_for(tenant, settings)
        .map_err(|error| error.to_string())?
        .source
    else {
        return Err("a tenant's dump needs the default connection as `DATABASE_URL`".to_owned());
    };
    let address = dump_address(&url)?;
    let folder = &settings.deleted_dumps;
    private_folder(folder).map_err(|error| format!("the folder {} couldn't be made: {error}", folder.display()))?;
    let stem = format!("{}-{}", tenant.slug, laravel::now().format("%Y%m%d-%H%M%S"));
    let partial = folder.join(format!(".{stem}.{}.dump.tmp", std::process::id()));
    let arguments: [std::ffi::OsString; 8] = [
        "pg_dump".into(),
        "--format=custom".into(),
        "--no-password".into(),
        DUMP_WAITS_FOR_A_LOCK.into(),
        "--file".into(),
        partial.clone().into_os_string(),
        "--dbname".into(),
        address.into(),
    ];
    let inherited = DUMP_ENVIRONMENT
        .into_iter()
        .filter_map(|name| std::env::var_os(name).map(|value| (name, value)));
    let result = Process::new(arguments)
        .without_inheriting_env()
        .envs(inherited)
        .env("PGPASSWORD", tenant.db_password.as_str())
        .env("PGOPTIONS", DUMP_OPTIONS)
        .forever()
        .run()
        .await;
    let placed = match result {
        Ok(done) if done.successful() => private_file(&partial)
            .map_err(|error| format!("the dump {} couldn't be closed: {error}", partial.display()))
            .and_then(|()| {
                place(&partial, folder, &stem)
                    .map_err(|error| format!("the dump {} couldn't be named: {error}", partial.display()))
            }),
        Ok(done) => Err(format!("pg_dump failed: {}", done.error_output().trim())),
        Err(error) => Err(format!("pg_dump couldn't run: {error}")),
    };
    let _ = std::fs::remove_file(&partial);
    placed
}

/// Gives the whole dump at `partial` the first free name of `{stem}.dump`, `{stem}-2.dump`, …: a link to a name that
/// is taken fails, so a dump made in the same second keeps its file.
fn place(partial: &Path, folder: &Path, stem: &str) -> std::io::Result<PathBuf> {
    for number in 1..=DUMPS_A_SECOND {
        let name = if number == 1 {
            format!("{stem}.dump")
        } else {
            format!("{stem}-{number}.dump")
        };
        let file = folder.join(name);
        match std::fs::hard_link(partial, &file) {
            Ok(()) => return Ok(file),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        format!("{DUMPS_A_SECOND} dumps named {stem} are there already"),
    ))
}

/// The tenant's URL as `pg_dump` reads it: without its password, and of its query only what `pg_dump` reads too.
fn dump_address(url: &str) -> Result<String, String> {
    let mut address = url::Url::parse(url).map_err(|error| format!("the tenant's URL can't be read: {error}"))?;
    address
        .set_password(None)
        .map_err(|()| "the tenant's URL can't leave out its password".to_owned())?;
    let kept: Vec<(String, String)> = address
        .query_pairs()
        .filter(|(name, _)| DUMP_PARAMETERS.contains(&name.as_ref()))
        .map(|(name, value)| (name.into_owned(), value.into_owned()))
        .collect();
    address.set_query(None);
    if !kept.is_empty() {
        address.query_pairs_mut().extend_pairs(kept);
    }
    Ok(address.into())
}

/// Why `folder` can't take the dumps of deleted tenants, which keeps the application from starting. It is set to
/// `0700` on every dump, so it can't be the application's own folder or `storage`; and a dump holds all of a tenant's
/// data, so it can't be in a folder the application serves over HTTP: `public`, or a local disk with a mount.
pub(crate) fn folder_fault(config: &Config, folder: &Path) -> Option<String> {
    let app = &config.app;
    let folder = resolved(folder);
    if resolved(&app.base_path).starts_with(&folder) {
        return Some(format!(
            "the folder for deleted tenants' dumps `{}` is the application's base path or a folder above it, which \
             every dump would make `0700`: name a folder of their own with `keep_deleted_in`",
            folder.display()
        ));
    }
    if folder == resolved(&app.storage_path("")) {
        return Some(format!(
            "the folder for deleted tenants' dumps `{}` is `storage` itself, which every dump would make `0700`: name \
             a folder of their own with `keep_deleted_in`",
            folder.display()
        ));
    }
    let disks = config.filesystems.disks.iter().filter_map(|(name, disk)| match disk {
        DiskConfig::Local(local) => local.mount.as_ref().map(|mount| {
            (
                app.base_path.join(&local.root),
                format!("the disk `{name}` at `{mount}`"),
            )
        }),
        _ => None,
    });
    std::iter::once((app.public_path(""), "`public`".to_owned()))
        .chain(disks)
        .map(|(root, served_as)| (resolved(&root), served_as))
        .find(|(root, _)| folder.starts_with(root))
        .map(|(root, served_as)| {
            format!(
                "the folder for deleted tenants' dumps `{}` is in `{}`, which the application serves over HTTP as \
                 {served_as}, so a deleted tenant's data would be served by the application: name a folder it doesn't \
                 serve with `keep_deleted_in`",
                folder.display(),
                root.display()
            )
        })
}

/// `path` as the file system finds it: from the root, with the part that is there already resolved first, its links
/// and their `..` as the kernel takes them, so a `..` behind a link leaves the folder the link leads to. Only the rest,
/// which needn't be there yet, is folded by name.
fn resolved(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    absolute
        .ancestors()
        .find_map(|there| {
            let rest = absolute.strip_prefix(there).ok()?;
            Some(folded(&there.canonicalize().ok()?.join(rest)))
        })
        .unwrap_or_else(|| folded(&absolute))
}

/// `path` without `.` and with each `..` taking the name before it away.
fn folded(path: &Path) -> PathBuf {
    let mut folded = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                folded.pop();
            }
            other => folded.push(other),
        }
    }
    folded
}

#[cfg(unix)]
fn private_folder(folder: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn private_folder(folder: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)
}

#[cfg(unix)]
fn private_file(file: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn private_file(_: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Deletes a suspended tenant: dumps its database into `storage/app/tenants/deleted` (or the folder the application
/// chose), then drops the database, its role and its rows. Asks for the slug again first.
#[command("tenants:delete")]
async fn delete_command(
    /// The suspended tenant's slug.
    slug: String,
    console: &mut Console,
) -> laravel::Result<u8> {
    let confirmation = console
        .ask(format!("Type `{slug}` to delete the tenant and its database"))
        .default(String::new())
        .await?;
    match Box::pin(delete(&slug, confirmation.trim())).await {
        Ok(()) => {
            console.success(format!("Tenant `{slug}` was deleted."));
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
    use super::dump_address;

    #[test]
    fn a_dumps_address_keeps_the_server_and_leaves_out_the_password_and_the_drivers_own_parameters() {
        let address = dump_address(
            "postgres://acme:secret@localhost/central_acme?host=/run/postgresql\
             &statement_cache_capacity=0&sslmode=disable",
        )
        .unwrap();

        assert_eq!(
            address,
            "postgres://acme@localhost/central_acme?host=%2Frun%2Fpostgresql&sslmode=disable"
        );
    }
}
