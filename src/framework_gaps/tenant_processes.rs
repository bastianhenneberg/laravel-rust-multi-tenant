//! F1 (a job middleware that sets the connection), F3 (a scheduler per scope) and F4 (the URL base per scope): a
//! tenant's queued jobs, scheduled tasks and migrations run in processes of their own.
//!
//! Such a process is the application itself, started with the tenant's database as `DATABASE_URL`, its host in
//! `APP_URL` and its id in `TENANCY_TENANT`. Inside, nothing needs to know about tenants: jobs, the scheduler and the
//! migrations use the default connection, and links point to the tenant's host.
//!
//! No process waits per tenant. `tenants:work` reads one column of the central database, `work_requested_at`, which
//! queueing a job in a tenant's scope sets, and starts `queue:work --stop-when-empty` for the tenants it names. When the
//! worker ends, the time of the tenant's next delayed job goes back into that column. `tenants:schedule` starts
//! `schedule:run` for each tenant once a minute. Both keep to a number of processes at once.
//!
//! Swap back once the framework runs jobs, schedules and URLs per scope: a job middleware that runs each job with its
//! tenant's connection and host, `schedule().each_scope(..)`, and the plain `queue:work` and `schedule:work`; this file,
//! the column and the marking listener go.

use std::ffi::OsString;
use std::io::Write;
use std::time::Duration;

use laravel::config::Section;
use laravel::config::queue::ConnectionConfig as QueueConnection;
use laravel::console::{Console, Signal, command};
use laravel::db::{self, QueryInfo};
use laravel::process::{Output, Process, RunningProcess};
use laravel::time::Timestamp;

use crate::connection;
use crate::scope::{CurrentTenant, central};
use crate::settings::Settings;
use crate::{Tenant, TenantStatus};

/// How long after a worker ended its tenant is looked at again when a job is due but was left alone, as one reserved
/// by a worker that died.
const RETRY: Duration = Duration::from_secs(60);

/// The tenant a process runs for, from the environment `tenants:work` gives it.
#[derive(Clone, Section)]
pub(crate) struct TenantProcess {
    /// The tenant's id.
    #[env("TENANCY_TENANT")]
    pub(crate) id: Option<i64>,
    /// Its subdomain label.
    #[env("TENANCY_TENANT_SLUG")]
    pub(crate) slug: Option<String>,
    /// Its name.
    #[env("TENANCY_TENANT_NAME")]
    pub(crate) name: Option<String>,
}

impl TenantProcess {
    /// The tenant this process runs for, if it runs for one.
    pub(crate) fn tenant(&self) -> Option<CurrentTenant> {
        Some(CurrentTenant {
            id: self.id?,
            slug: self.slug.clone().unwrap_or_default(),
            name: self.name.clone().unwrap_or_default(),
        })
    }
}

/// Notes in the central database that a job was queued in a tenant's database, so `tenants:work` starts a worker.
pub(crate) fn mark_queued_jobs() {
    let Some(table) = jobs_table() else {
        return;
    };
    let insert = format!("insert into \"{table}\"");
    db::manager().listen(move |query: &QueryInfo| {
        let Some(id) = query
            .connection
            .strip_prefix("tenant_")
            .and_then(|id| id.parse::<i64>().ok())
        else {
            return;
        };
        if query
            .sql
            .get(..insert.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(&insert))
        {
            let _ = laravel::task::background(central(request_work(id)));
        }
    });
}

/// The table of the default queue's jobs, when they are on the database.
fn jobs_table() -> Option<String> {
    let queue = &laravel::config().queue;
    match queue.connections.get(&queue.default)? {
        QueueConnection::Database(database) => Some(database.table.clone()),
        _ => None,
    }
}

/// A worker for the tenant should start now.
async fn request_work(id: i64) -> laravel::Result<()> {
    db::query!(
        "UPDATE tenants SET work_requested_at = now() \
         WHERE id = {id} AND (work_requested_at IS NULL OR work_requested_at > now())"
    )
    .update()
    .await?;
    Ok(())
}

/// A worker for the tenant should start at `at`, or sooner if that was asked already.
async fn request_work_at(id: i64, at: Timestamp) -> laravel::Result<()> {
    db::query!("UPDATE tenants SET work_requested_at = LEAST(COALESCE(work_requested_at, {at}), {at}) WHERE id = {id}")
        .update()
        .await?;
    Ok(())
}

/// Runs the queued jobs of every tenant: a `queue:work` process for each tenant with jobs due, which ends once the
/// tenant's queue is empty.
#[command("tenants:work", long_running)]
async fn work(
    /// The most tenants whose jobs run at once, one process each.
    #[arg(long, default_value_t = 4)]
    processes: usize,
    /// Seconds between two looks at which tenants have jobs due.
    #[arg(long, default_value_t = 1)]
    sleep: u64,
    /// Stop once no tenant has jobs due and no worker runs.
    #[arg(long)]
    stop_when_empty: bool,
    console: &mut Console,
) -> laravel::Result<u8> {
    let settings = central_settings().await?;
    let shutdown = console.trap_shutdown()?;
    let mut workers = Children::default();
    loop {
        for (tenant, result) in workers.reap().await {
            if !result {
                console.warn(format!("The worker of tenant `{}` failed.", tenant.slug));
            }
            schedule_next_job(&tenant).await?;
        }
        let free = processes.saturating_sub(workers.len());
        let due = if free == 0 {
            Vec::new()
        } else {
            due_tenants(free, &workers.tenants()).await?
        };
        for tenant in due {
            central(async {
                let id = tenant.id;
                db::query!("UPDATE tenants SET work_requested_at = NULL WHERE id = {id}")
                    .update()
                    .await?;
                Ok(())
            })
            .await?;
            let process = tenant_process(&tenant, &settings, ["queue:work", "--stop-when-empty"]).await?;
            workers.start(tenant, process)?;
        }
        if stop_when_empty && workers.len() == 0 && due_tenants(1, &[]).await?.is_empty() {
            return Ok(0);
        }
        laravel::task::select! {
            () = laravel::task::sleep(Duration::from_secs(sleep)) => {}
            () = shutdown.wait() => {
                workers.stop().await;
                return Ok(130);
            }
        }
    }
}

/// Runs the scheduler of every tenant: once a minute, `schedule:run` for each active tenant, spread over the minute.
#[command("tenants:schedule", long_running)]
async fn schedule(
    /// The most tenants whose scheduler runs at once, one process each.
    #[arg(long, default_value_t = 4)]
    processes: usize,
    /// Run each tenant's scheduler once and stop.
    #[arg(long)]
    once: bool,
    console: &mut Console,
) -> laravel::Result<u8> {
    let settings = central_settings().await?;
    let shutdown = console.trap_shutdown()?;
    let mut runs = Children::default();
    loop {
        let minute = Timestamp::now();
        let tenants = active_tenants().await?;
        // Spread over the minute, so the tenants' processes don't all start at once; `--once` runs them right away.
        let spacing = if once {
            Duration::ZERO
        } else {
            Duration::from_secs(50) / u32::try_from(tenants.len().max(1)).unwrap_or(u32::MAX)
        };
        for tenant in tenants {
            while runs.len() >= processes.max(1) {
                runs.reap().await;
                laravel::task::sleep(Duration::from_millis(100)).await;
            }
            let process = tenant_process(
                &tenant,
                &settings,
                ["schedule:run", "--no-interaction", "--silent-when-idle"],
            )
            .await?;
            runs.start(tenant, process)?;
            laravel::task::select! {
                () = laravel::task::sleep(spacing) => {}
                () = shutdown.wait() => {
                    runs.stop().await;
                    return Ok(130);
                }
            }
        }
        if once {
            while runs.len() > 0 {
                runs.reap().await;
                laravel::task::sleep(Duration::from_millis(100)).await;
            }
            return Ok(0);
        }
        let next_minute = 60 - minute.as_second().rem_euclid(60).unsigned_abs();
        laravel::task::select! {
            () = laravel::task::sleep(Duration::from_secs(next_minute)) => {}
            () = shutdown.wait() => {
                runs.stop().await;
                return Ok(130);
            }
        }
        runs.reap().await;
    }
}

/// Migrates every tenant's database, or one tenant's, each with the application's migrations in a process of its own.
#[command("tenants:migrate")]
async fn migrate(
    /// Only the tenant with this subdomain label.
    #[arg(long)]
    tenant: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let settings = central_settings().await?;
    let tenants = match tenant {
        Some(slug) => {
            let found = central(async move { Tenant::query().filter(Tenant::slug.eq(&slug)).first().await }).await?;
            let Some(found) = found else {
                console.error("No tenant has this label.");
                return Ok(1);
            };
            vec![found]
        }
        None => active_tenants().await?,
    };
    for tenant in tenants {
        let result = tenant_process(&tenant, &settings, ["migrate", "--force", "--no-interaction"])
            .await?
            .run()
            .await?;
        if !result.successful() {
            console.error(format!(
                "The migrations of tenant `{}` failed; the tenants after it weren't migrated.",
                tenant.slug
            ));
            return Ok(1);
        }
        console.info(format!("Tenant `{}` migrated.", tenant.slug));
    }
    Ok(0)
}

/// The settings, in a process of the application's own: a tenant's process has no central database to read.
async fn central_settings() -> laravel::Result<Settings> {
    let settings = laravel::resolve::<Settings>().await?;
    if settings.process_tenant.is_some() {
        return Err(laravel::abort_with(
            500,
            "a tenant's process can't start the processes of tenants",
        ));
    }
    Ok((*settings).clone())
}

/// The active tenants, by id.
async fn active_tenants() -> laravel::Result<Vec<Tenant>> {
    central(async {
        Tenant::query()
            .filter(Tenant::status.eq(TenantStatus::Active))
            .order_by(Tenant::id.asc())
            .get()
            .await
    })
    .await
}

/// At most `limit` active tenants with jobs due, longest waiting first, leaving out those whose worker runs.
async fn due_tenants(limit: usize, running: &[i64]) -> laravel::Result<Vec<Tenant>> {
    let running = running.to_vec();
    central(async move {
        let mut query = Tenant::query()
            .filter(Tenant::status.eq(TenantStatus::Active) & Tenant::work_requested_at.le(Timestamp::now()));
        if !running.is_empty() {
            query = query.filter(!Tenant::id.is_in(running));
        }
        query
            .order_by(Tenant::work_requested_at.asc())
            .limit(u64::try_from(limit).unwrap_or(u64::MAX))
            .get()
            .await
    })
    .await
}

/// After a tenant's worker ended: the time its next job is due, from its database, goes into the central column.
async fn schedule_next_job(tenant: &Tenant) -> laravel::Result<()> {
    let Some(table) = jobs_table() else {
        return Ok(());
    };
    let next = crate::run(tenant, async move {
        db::table(table.as_str())
            .order_by("available_at")
            .value::<Timestamp>("available_at")
            .await
    })
    .await?;
    connection::forget(tenant.id);
    let Some(next) = next? else {
        return Ok(());
    };
    // A job that is due already was left alone by the worker that just ended, as one another worker reserved.
    let at = if next <= Timestamp::now() {
        Timestamp::now() + RETRY
    } else {
        next
    };
    central(request_work_at(tenant.id, at)).await
}

/// The application, started again for `tenant` with `arguments`.
async fn tenant_process<const N: usize>(
    tenant: &Tenant,
    settings: &Settings,
    arguments: [&str; N],
) -> laravel::Result<Process> {
    let config = laravel::config();
    let url = connection::url_for(tenant, settings)?;
    let host = tenant
        .primary_host()
        .await?
        .ok_or_else(|| laravel::abort_with(500, format!("tenant `{}` has no verified host", tenant.slug)))?;
    let mut app_url = url::Url::parse(&config.app.url).map_err(|error| laravel::abort_with(500, error.to_string()))?;
    app_url
        .set_host(Some(&host))
        .map_err(|error| laravel::abort_with(500, error.to_string()))?;

    let mut command: Vec<OsString> = if settings.program.is_empty() {
        vec![std::env::current_exe()?.into_os_string()]
    } else {
        settings.program.clone()
    };
    command.extend(arguments.into_iter().map(OsString::from));
    let label = format!("[{}] ", tenant.slug);
    Ok(Process::new(command)
        .path(&config.app.base_path)
        .forever()
        .quietly()
        .env("DATABASE_URL", url)
        .env("DB_MAX_CONNECTIONS", "1")
        .env("APP_URL", app_url.as_str().trim_end_matches('/'))
        .env("TENANCY_TENANT", tenant.id.to_string())
        .env("TENANCY_TENANT_SLUG", &tenant.slug)
        .env("TENANCY_TENANT_NAME", &tenant.name)
        .on_output(move |output: &Output| {
            let _ = write!(std::io::stderr(), "{label}{}", output.text());
        }))
}

/// The processes a command started, by tenant.
#[derive(Default)]
struct Children(Vec<(Tenant, RunningProcess)>);

impl Children {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn tenants(&self) -> Vec<i64> {
        self.0.iter().map(|(tenant, _)| tenant.id).collect()
    }

    fn start(&mut self, tenant: Tenant, process: Process) -> laravel::Result<()> {
        self.0.push((tenant, process.start()?));
        Ok(())
    }

    /// The tenants whose process ended, each with whether it succeeded.
    async fn reap(&mut self) -> Vec<(Tenant, bool)> {
        let (ended, running): (Vec<_>, Vec<_>) = std::mem::take(&mut self.0)
            .into_iter()
            .partition(|(_, process)| !process.running());
        self.0 = running;
        let mut results = Vec::with_capacity(ended.len());
        for (tenant, process) in ended {
            let succeeded = process.wait().await.is_ok_and(|result| result.successful());
            results.push((tenant, succeeded));
        }
        results
    }

    /// Asks every process to finish the work it is on, then waits for them.
    async fn stop(&mut self) {
        let processes = std::mem::take(&mut self.0);
        for (_, process) in &processes {
            let _ = process.signal(Signal::Terminate);
        }
        for (_, process) in processes {
            let _ = process.wait().await;
        }
    }
}
