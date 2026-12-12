//! F1 (a job middleware that sets the connection), F3 (a scheduler per scope) and F4 (the URL base per scope): a
//! tenant's queued jobs, scheduled tasks and migrations run in processes of their own.
//!
//! Such a process is the application itself, started with the tenant's database as `DATABASE_URL`, its host in
//! `APP_URL` and its id in `TENANCY_TENANT`. Inside, nothing needs to know about tenants: jobs, the scheduler and the
//! migrations use the default connection, and links point to the tenant's host. At start, the process checks that it
//! really runs as the tenant's role on the tenant's database, and refuses to start otherwise.
//!
//! No process waits per tenant. `tenants:work` reads one column of the central database, `work_requested_at`, which
//! queueing a job in a tenant's scope sets, and starts `queue:work --stop-when-empty` for the tenants it names. After
//! each process of a tenant, and for every tenant once an hour, the time its next job is due goes back into that
//! column, so jobs queued where nothing marks them, as by a tenant's scheduler, run as well. `tenants:schedule` starts
//! `schedule:run` for each tenant once a minute. Both keep to a number of processes at once, one per tenant, and a
//! tenant whose process can't start or fails is reported and tried again later, without holding up the others.
//!
//! Swap back once the framework runs jobs, schedules and URLs per scope: a job middleware that runs each job with its
//! tenant's connection and host, `schedule().each_scope(..)`, and the plain `queue:work` and `schedule:work`. This
//! file goes, with the places that name it: the process branches in the provider and in `current`, and a new
//! migration that drops the column `work_requested_at`.

use std::ffi::OsString;
use std::io::Write;
use std::time::{Duration, Instant};

use laravel::config::Section;
use laravel::config::database::Source;
use laravel::config::queue::ConnectionConfig as QueueConnection;
use laravel::console::{Console, Signal, command};
use laravel::db::{self, QueryInfo, col};
use laravel::process::{Output, Process, RunningProcess};
use laravel::time::Timestamp;

use crate::connection;
use crate::scope::{CurrentTenant, central};
use crate::settings::Settings;
use crate::{Tenant, TenantStatus};

/// How long until a tenant whose process couldn't start, or whose next job couldn't be read, is tried again.
const RETRY: Duration = Duration::from_secs(60);

/// How long the framework's worker holds a reserved job before another worker may take it.
const LEASE: Duration = Duration::from_secs(60);

/// The part of each minute over which `tenants:schedule` spreads the tenants' starts.
const SPREAD: Duration = Duration::from_secs(50);

/// The tenant a process runs for, from the environment `tenant_process` gives it.
#[derive(Clone, Section)]
pub(crate) struct TenantProcess {
    /// The tenant's id.
    #[env("TENANCY_TENANT")]
    id: Option<i64>,
    /// Its subdomain label.
    #[env("TENANCY_TENANT_SLUG")]
    slug: Option<String>,
    /// Its name.
    #[env("TENANCY_TENANT_NAME")]
    name: Option<String>,
    /// The database the default connection has to reach.
    #[env("TENANCY_TENANT_DATABASE")]
    database: Option<String>,
    /// The role the default connection has to sign in as.
    #[env("TENANCY_TENANT_ROLE")]
    role: Option<String>,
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

/// The tenant this process runs for, when `tenant_process` started it.
pub(crate) fn process_tenant() -> Option<CurrentTenant> {
    laravel::config().section::<TenantProcess>().tenant()
}

/// Refuses to run a tenant's process unless its default connection signs in as the tenant's role on the tenant's
/// database: an application that builds its default connection without `DATABASE_URL` would run it centrally.
pub(crate) async fn check_connection() -> laravel::Result<()> {
    let config = laravel::config();
    let process = config.section::<TenantProcess>();
    let (Some(role), Some(database)) = (&process.role, &process.database) else {
        return Err(laravel::abort_with(
            500,
            "tenancy: a tenant's process needs `TENANCY_TENANT_ROLE` and `TENANCY_TENANT_DATABASE`",
        ));
    };
    let expected = format!("{role}@{database}");
    let actual = db::query!("SELECT current_user || '@' || current_database()")
        .scalar::<String>()
        .await?
        .unwrap_or_default();
    if actual == expected {
        return Ok(());
    }
    Err(laravel::abort_with(
        500,
        format!(
            "tenancy: the tenant's process runs as `{actual}`, not as `{expected}`; its default connection has to \
             come from `DATABASE_URL`"
        ),
    ))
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
            && let Err(error) = laravel::task::background(central(request_work(id)))
        {
            // The hourly look at every tenant still finds the job.
            laravel::report(error);
        }
    });
}

/// The table of the default queue's jobs, when they are on the database.
fn jobs_table() -> Option<String> {
    database_queue().map(|(table, _)| table)
}

/// The table and the default queue of the default queue connection, when it is on the database.
fn database_queue() -> Option<(String, String)> {
    let queue = &laravel::config().queue;
    match queue.connections.get(&queue.default)? {
        QueueConnection::Database(database) => Some((database.table.clone(), database.queue.clone())),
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

/// Something of the tenant failed, so its worker is asked for again in a while, not right away.
async fn retry_later(id: i64) -> laravel::Result<()> {
    let at = Timestamp::now() + RETRY;
    db::query!("UPDATE tenants SET work_requested_at = {at} WHERE id = {id}")
        .update()
        .await?;
    Ok(())
}

/// The tenant's worker started, so its request is done.
async fn take_request(id: i64) -> laravel::Result<()> {
    db::query!("UPDATE tenants SET work_requested_at = NULL WHERE id = {id}")
        .update()
        .await?;
    Ok(())
}

/// Runs the queued jobs of every tenant: a `queue:work` process for each tenant with jobs due, which ends once the
/// tenant's queues are empty.
#[command("tenants:work", long_running)]
async fn work(
    /// The most tenants whose jobs run at once, one process each.
    #[arg(long, default_value_t = 4)]
    processes: usize,
    /// The queues to work, in priority order, as `high,default`; the default queue connection's own unless set.
    #[arg(long, value_delimiter = ',')]
    queue: Vec<String>,
    /// Seconds between two looks at which tenants have jobs due.
    #[arg(long, default_value_t = 1)]
    sleep: u64,
    /// Minutes between two looks at every tenant's next job, for jobs nothing marked; 0 for never.
    #[arg(long, default_value_t = 60)]
    recheck: u64,
    /// Stop once no tenant has jobs due and no worker runs.
    #[arg(long)]
    stop_when_empty: bool,
    console: &mut Console,
) -> laravel::Result<u8> {
    let settings = laravel::resolve::<Settings>().await?;
    let Some((_, default_queue)) = database_queue() else {
        console.error("Tenants' jobs need the default queue connection on the database.");
        return Ok(1);
    };
    let queues = if queue.is_empty() { vec![default_queue] } else { queue };
    let arguments = [
        "queue:work".to_owned(),
        "--stop-when-empty".to_owned(),
        format!("--queue={}", queues.join(",")),
    ];
    let shutdown = console.trap_shutdown()?;
    let mut workers = Children::default();
    let mut recheck_at = (recheck > 0).then(Instant::now);
    loop {
        for ended in workers.reap().await {
            ended.report(console, "worker");
            settle(console, &ended.tenant, &queues).await;
        }
        if let Some(at) = recheck_at.filter(|at| *at <= Instant::now()) {
            for tenant in active_tenants(console).await {
                settle(console, &tenant, &queues).await;
            }
            recheck_at = Some(at + Duration::from_secs(recheck * 60));
        }
        let free = processes.max(1).saturating_sub(workers.len());
        match due_tenants(free, &workers.tenants()).await {
            Ok(due) => {
                for tenant in due {
                    start_worker(console, &mut workers, tenant, &settings, &arguments).await;
                }
            }
            Err(error) => console.warn(format!("The tenants with jobs due couldn't be read: {error}")),
        }
        if stop_when_empty && workers.is_empty() && due_tenants(1, &[]).await.is_ok_and(|due| due.is_empty()) {
            return Ok(0);
        }
        laravel::task::select! {
            () = laravel::task::sleep(Duration::from_secs(sleep)) => {}
            () = shutdown.wait() => {
                for tenant in workers.stop().await {
                    settle(console, &tenant, &queues).await;
                }
                return Ok(130);
            }
        }
    }
}

/// Starts the tenant's worker and takes its request, or asks again later when it can't start.
async fn start_worker(
    console: &mut Console,
    workers: &mut Children,
    tenant: Tenant,
    settings: &Settings,
    arguments: &[String],
) {
    let id = tenant.id;
    let slug = tenant.slug.clone();
    let started = match tenant_process(&tenant, settings, arguments).await {
        Ok(process) => workers.start(tenant, process, None),
        Err(error) => Err(error),
    };
    let noted = match started {
        Ok(()) => central(take_request(id)).await,
        Err(error) => {
            console.warn(format!("The worker of tenant `{slug}` couldn't start: {error}"));
            central(retry_later(id)).await
        }
    };
    if let Err(error) = noted {
        console.warn(format!("The request of tenant `{slug}` couldn't be noted: {error}"));
    }
}

/// After a process of the tenant ended: the time its next job on `queues` is due goes into the central column, or a
/// look again later when its database can't be read.
async fn settle(console: &mut Console, tenant: &Tenant, queues: &[String]) {
    let noted = match next_job(tenant, queues).await {
        Ok(Some(at)) => central(request_work_at(tenant.id, at)).await,
        Ok(None) => Ok(()),
        Err(error) => {
            console.warn(format!(
                "The jobs of tenant `{}` couldn't be read: {error}",
                tenant.slug
            ));
            central(retry_later(tenant.id)).await
        }
    };
    if let Err(error) = noted {
        console.warn(format!(
            "The next job of tenant `{}` couldn't be noted: {error}",
            tenant.slug
        ));
    }
}

/// When the tenant's next job on `queues` is due for a worker: a free one when it becomes available, a reserved one
/// when its worker's lease runs out.
async fn next_job(tenant: &Tenant, queues: &[String]) -> laravel::Result<Option<Timestamp>> {
    let Some(table) = jobs_table() else {
        return Ok(None);
    };
    let queues = queues.to_vec();
    let next = crate::run(tenant, async move {
        let jobs = || db::table(table.as_str()).filter(col("queue").is_in(queues.clone()));
        let free = jobs()
            .filter(col("reserved_at").is_null())
            .order_by("available_at")
            .value::<Timestamp>("available_at")
            .await?;
        let reserved = jobs()
            .filter(!col("reserved_at").is_null())
            .order_by("reserved_at")
            .value::<Timestamp>("reserved_at")
            .await?;
        laravel::Result::Ok(free.into_iter().chain(reserved.map(|at| at + LEASE)).min())
    })
    .await;
    connection::forget(tenant.id);
    next?
}

/// Runs the scheduler of every tenant: once a minute, `schedule:run` for each active tenant, spread over the minute.
#[command("tenants:schedule", long_running)]
async fn schedule(
    /// The most tenants whose scheduler runs at once, one process each.
    #[arg(long, default_value_t = 4)]
    processes: usize,
    /// Minutes a tenant's scheduler may run before it is stopped.
    #[arg(long, default_value_t = 55)]
    timeout: u64,
    /// Run each tenant's scheduler once, right away, and stop.
    #[arg(long)]
    once: bool,
    console: &mut Console,
) -> laravel::Result<u8> {
    let settings = laravel::resolve::<Settings>().await?;
    let queues: Vec<String> = database_queue().map(|(_, queue)| queue).into_iter().collect();
    let arguments = ["schedule:run", "--no-interaction", "--silent-when-idle"].map(str::to_owned);
    let limit = Duration::from_secs(timeout * 60);
    let shutdown = console.trap_shutdown()?;
    let mut runs = Children::default();
    loop {
        let minute = minute_start(Timestamp::now());
        let tenants = active_tenants(console).await;
        let count = tenants.len();
        for (index, tenant) in tenants.into_iter().enumerate() {
            let starts_at = if once {
                Timestamp::now()
            } else {
                minute + start_offset(index, count)
            };
            while runs.len() >= processes.max(1) || Timestamp::now() < starts_at {
                for ended in runs.reap().await {
                    ended.report(console, "scheduler");
                    settle(console, &ended.tenant, &queues).await;
                }
                laravel::task::select! {
                    () = laravel::task::sleep(Duration::from_millis(100)) => {}
                    () = shutdown.wait() => {
                        runs.stop().await;
                        return Ok(130);
                    }
                }
            }
            let slug = tenant.slug.clone();
            let started = match tenant_process(&tenant, &settings, &arguments).await {
                Ok(process) => runs.start(tenant, process, Some(limit)),
                Err(error) => Err(error),
            };
            if let Err(error) = started {
                console.warn(format!("The scheduler of tenant `{slug}` couldn't start: {error}"));
            }
        }
        let next_minute = minute + Duration::from_secs(60);
        if !once && Timestamp::now() >= next_minute {
            console.warn("The tenants' schedulers took more than a minute to start, so a minute was left out.");
        }
        // With `--once`, until every scheduler ended; otherwise until the next minute.
        while if once {
            !runs.is_empty()
        } else {
            Timestamp::now() < next_minute
        } {
            for ended in runs.reap().await {
                ended.report(console, "scheduler");
                settle(console, &ended.tenant, &queues).await;
            }
            laravel::task::select! {
                () = laravel::task::sleep(Duration::from_millis(100)) => {}
                () = shutdown.wait() => {
                    runs.stop().await;
                    return Ok(130);
                }
            }
        }
        if once {
            return Ok(0);
        }
    }
}

/// The start of the minute `at` is in.
fn minute_start(at: Timestamp) -> Timestamp {
    let seconds = at.as_second();
    Timestamp::from_second(seconds - seconds.rem_euclid(60)).unwrap_or(at)
}

/// How long after the start of a minute the scheduler of the `index`th of `count` tenants starts.
fn start_offset(index: usize, count: usize) -> Duration {
    let count = u32::try_from(count.max(1)).unwrap_or(u32::MAX);
    let index = u32::try_from(index).unwrap_or(u32::MAX);
    SPREAD / count * index
}

/// Migrates the database of every tenant, or of one, each with the application's migrations in a process of its own.
#[command("tenants:migrate")]
async fn migrate(
    /// Only the tenant with this subdomain label.
    #[arg(long)]
    tenant: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let settings = laravel::resolve::<Settings>().await?;
    let queues: Vec<String> = database_queue().map(|(_, queue)| queue).into_iter().collect();
    let tenants = match tenant {
        Some(slug) => {
            let found = central(async move { Tenant::query().filter(Tenant::slug.eq(&slug)).first().await }).await?;
            let Some(found) = found else {
                console.error("No tenant has this label.");
                return Ok(1);
            };
            vec![found]
        }
        // A suspended tenant too, so it has the current tables once it's active again.
        None => central(async { Tenant::query().order_by(Tenant::id.asc()).get().await }).await?,
    };
    let arguments = ["migrate", "--force", "--no-interaction"].map(str::to_owned);
    for tenant in tenants {
        let failure = match tenant_process(&tenant, &settings, &arguments).await {
            Ok(process) => match process.run().await {
                Ok(result) if result.successful() => None,
                Ok(_) => Some(String::new()),
                Err(error) => Some(format!(": {error}")),
            },
            Err(error) => Some(format!(": {error}")),
        };
        if let Some(reason) = failure {
            console.error(format!(
                "The migrations of tenant `{}` failed{reason}; the tenants after it weren't migrated.",
                tenant.slug
            ));
            return Ok(1);
        }
        console.info(format!("Tenant `{}` migrated.", tenant.slug));
        settle(console, &tenant, &queues).await;
    }
    Ok(0)
}

/// The active tenants, by id; none, with a warning, when they can't be read.
async fn active_tenants(console: &mut Console) -> Vec<Tenant> {
    let read = central(async {
        Tenant::query()
            .filter(Tenant::status.eq(TenantStatus::Active))
            .order_by(Tenant::id.asc())
            .get()
            .await
    })
    .await;
    read.unwrap_or_else(|error| {
        console.warn(format!("The tenants couldn't be read: {error}"));
        Vec::new()
    })
}

/// At most `limit` active tenants with jobs due, longest waiting first, leaving out those whose worker runs.
async fn due_tenants(limit: usize, running: &[i64]) -> laravel::Result<Vec<Tenant>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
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

/// The application, started again for `tenant` with `arguments`.
async fn tenant_process(tenant: &Tenant, settings: &Settings, arguments: &[String]) -> laravel::Result<Process> {
    let config = laravel::config();
    let Source::Url(url) = connection::config_for(tenant, settings)?.source else {
        return Err(laravel::abort_with(
            500,
            "a tenant's process needs the default connection as `DATABASE_URL`",
        ));
    };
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
    command.extend(arguments.iter().map(OsString::from));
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
        .env("TENANCY_TENANT_DATABASE", &tenant.database)
        .env("TENANCY_TENANT_ROLE", &tenant.db_username)
        .on_output(move |output: &Output| {
            let _ = write!(std::io::stderr(), "{label}{}", output.text());
        }))
}

/// A process a command started for a tenant, and until when it may run.
struct Child {
    tenant: Tenant,
    process: RunningProcess,
    deadline: Option<Instant>,
}

/// A tenant's process that ended.
struct Ended {
    tenant: Tenant,
    succeeded: bool,
    timed_out: bool,
}

impl Ended {
    fn report(&self, console: &mut Console, what: &str) {
        let slug = &self.tenant.slug;
        if self.timed_out {
            console.warn(format!("The {what} of tenant `{slug}` ran too long and was stopped."));
        } else if !self.succeeded {
            console.warn(format!("The {what} of tenant `{slug}` failed."));
        }
    }
}

/// The processes a command started, one per tenant.
#[derive(Default)]
struct Children(Vec<Child>);

impl Children {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn tenants(&self) -> Vec<i64> {
        self.0.iter().map(|child| child.tenant.id).collect()
    }

    fn start(&mut self, tenant: Tenant, process: Process, limit: Option<Duration>) -> laravel::Result<()> {
        self.0.push(Child {
            tenant,
            process: process.start()?,
            deadline: limit.map(|limit| Instant::now() + limit),
        });
        Ok(())
    }

    /// The processes that ended, and those past their deadline, which are stopped.
    async fn reap(&mut self) -> Vec<Ended> {
        let now = Instant::now();
        let mut results = Vec::new();
        for child in std::mem::take(&mut self.0) {
            let timed_out = child.deadline.is_some_and(|deadline| deadline <= now);
            if child.process.running() && !timed_out {
                self.0.push(child);
                continue;
            }
            let result = if timed_out {
                child.process.stop(Duration::from_secs(10)).await
            } else {
                child.process.wait().await
            };
            results.push(Ended {
                tenant: child.tenant,
                succeeded: !timed_out && result.is_ok_and(|result| result.successful()),
                timed_out,
            });
        }
        results
    }

    /// Asks every process to finish the work it is on, waits for them, and returns their tenants.
    async fn stop(&mut self) -> Vec<Tenant> {
        let children = std::mem::take(&mut self.0);
        for child in &children {
            let _ = child.process.signal(Signal::Terminate);
        }
        let mut tenants = Vec::with_capacity(children.len());
        for child in children {
            let _ = child.process.wait().await;
            tenants.push(child.tenant);
        }
        tenants
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tenants_start_spread_over_the_first_fifty_seconds_of_a_minute() {
        let offsets: Vec<u64> = (0..5).map(|index| start_offset(index, 5).as_secs()).collect();

        assert_eq!(offsets, [0, 10, 20, 30, 40]);
        assert_eq!(start_offset(0, 0), Duration::ZERO);
    }

    #[test]
    fn a_round_starts_at_the_full_minute() {
        let at = Timestamp::from_second(1_000_000_037).unwrap();

        assert_eq!(minute_start(at).as_second(), 1_000_000_020);
    }
}
