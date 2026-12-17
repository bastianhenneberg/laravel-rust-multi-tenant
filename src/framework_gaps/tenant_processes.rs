//! F1 (a job middleware that sets the connection), F3 (a scheduler per scope) and F4 (the URL base per scope): a
//! tenant's queued jobs, scheduled tasks and migrations run in processes of their own.
//!
//! Such a process is the application itself, started with the tenant's database as `DATABASE_URL`, its host in
//! `APP_URL`, its name in `APP_NAME` and its id in `TENANCY_TENANT`. Inside, nothing needs to know about tenants:
//! jobs, the scheduler and the migrations use the default connection, and links point to the tenant's host. At start,
//! the process checks that it really runs as the tenant's role on the tenant's database, and refuses to start
//! otherwise.
//!
//! No process waits per tenant. `tenants:work` reads one column of the central database, `work_requested_at`, which
//! queueing a job in a tenant's scope sets, and starts `queue:work --stop-when-empty` for the tenants it names. After
//! each process of a tenant, and for every tenant once an hour, the time its next job is due goes back into that
//! column, so jobs queued where nothing marks them, as by a tenant's scheduler, run as well. `tenants:schedule` starts
//! `schedule:run` for each tenant once a minute. Both keep to a number of processes at once, one per tenant, and a
//! tenant whose process can't start or fails is reported and tried again later, later each time, without holding up
//! the others.
//!
//! Swap back once the framework runs jobs, schedules and URLs per scope: a job middleware that runs each job with its
//! tenant's connection and host, `schedule().each_scope(..)`, and the plain `queue:work` and `schedule:work`. This
//! file goes, with the places that name it: the process branches in the provider and in `current`, and a new
//! migration that drops the column `work_requested_at`.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Write;
use std::ops::ControlFlow;
use std::time::{Duration, Instant};

use laravel::config::Section;
use laravel::config::database::Source;
use laravel::config::queue::ConnectionConfig as QueueConnection;
use laravel::console::{Console, Shutdown, Signal, command};
use laravel::db::{self, QueryInfo, col};
use laravel::process::{Output, Process, RunningProcess};
use laravel::queue::LEASE;
use laravel::time::Timestamp;

use crate::connection;
use crate::scope::{CurrentTenant, central};
use crate::settings::Settings;
use crate::{Tenant, TenantStatus};

/// The longest wait until a failing tenant is tried again.
const RETRY_AT_MOST: Duration = Duration::from_mins(30);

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
    /// Its name, which is the application's name in the tenant's process.
    #[env("APP_NAME")]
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

/// Something of the tenant failed, so its worker is asked for again after `wait`, not right away.
async fn retry_later(id: i64, wait: Duration) -> laravel::Result<()> {
    let at = Timestamp::now() + wait;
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
/// tenant's queues are empty or its time is up.
#[command("tenants:work", long_running)]
async fn work(
    /// The most tenants whose jobs run at once, one process each.
    #[arg(long, default_value_t = 4)]
    processes: usize,
    /// The queues to work, in priority order, as `high,default`; the default queue connection's own unless set.
    #[arg(long, value_delimiter = ',')]
    queue: Vec<String>,
    /// Seconds a tenant's worker takes jobs before it makes way for the tenants waiting; 0 for until its queues are
    /// empty.
    #[arg(long, default_value_t = 60)]
    max_time: u64,
    /// Seconds until a tenant whose worker failed is tried again, at least 1; each failure in a row doubles it, up
    /// to half an hour.
    #[arg(long, default_value_t = BACKOFF)]
    backoff: u64,
    /// Seconds between two looks at which tenants have jobs due.
    #[arg(long, default_value_t = 1)]
    sleep: u64,
    /// Minutes over which every tenant's next job is looked at, for jobs nothing marked; 0 for never.
    #[arg(long, default_value_t = 60)]
    recheck: u64,
    /// Stop once no tenant has jobs due and no worker runs, leaving out tenants that wait after a failure.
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
    let mut arguments = vec![
        "queue:work".to_owned(),
        "--stop-when-empty".to_owned(),
        format!("--queue={}", queues.join(",")),
    ];
    if max_time > 0 {
        arguments.push(format!("--max-time={max_time}"));
    }
    if backoff == 0 {
        console.error(NO_BACKOFF);
        return Ok(2);
    }
    let shutdown = console.trap_shutdown()?;
    let mut workers = Children::default();
    let mut failures = Failures::new(backoff);
    let mut look = Recheck::new(recheck, sleep);
    loop {
        for ended in workers.reap().await {
            if let Some(wait) = failures.record(console, &ended, "worker") {
                let saved = central(retry_later(ended.tenant.id, wait)).await;
                warn_unless_saved(console, &ended.tenant, saved);
            } else {
                settle(console, &ended.tenant, Some(&queues), &mut failures).await;
            }
        }
        if look.is_due() {
            look.begin(active_tenants(console).await);
        }
        for tenant in look.next_round() {
            settle(console, &tenant, Some(&queues), &mut failures).await;
        }
        // New jobs move the column to now: a tenant that failed waits in `failures`, not in the column.
        let passed_over = [workers.tenants(), failures.waiting()].concat();
        let free = processes.max(1).saturating_sub(workers.len());
        match due_tenants(free, &passed_over).await {
            Ok(due) => {
                for tenant in due {
                    start_worker(console, &mut workers, &mut failures, tenant, &settings, &arguments).await;
                }
            }
            Err(error) => console.warn(format!("The tenants with jobs due couldn't be read: {error}")),
        }
        if stop_when_empty
            && workers.is_empty()
            && look.is_done()
            && due_tenants(1, &failures.waiting())
                .await
                .is_ok_and(|due| due.is_empty())
        {
            return Ok(0);
        }
        laravel::task::select! {
            () = laravel::task::sleep(Duration::from_secs(sleep)) => {}
            () = shutdown.wait() => {
                for tenant in workers.stop().await {
                    settle(console, &tenant, Some(&queues), &mut failures).await;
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
    failures: &mut Failures,
    tenant: Tenant,
    settings: &Settings,
    arguments: &[String],
) {
    let id = tenant.id;
    let slug = tenant.slug.clone();
    let started = match linked_process(&tenant, settings, arguments).await {
        Ok(process) => workers.start(tenant, process, None),
        Err(error) => Err(error),
    };
    let saved = match started {
        Ok(()) => central(take_request(id)).await,
        Err(error) => {
            fail(
                console,
                &format!("The worker of tenant `{slug}` couldn't start: {error}"),
            );
            central(retry_later(id, failures.failed(id))).await
        }
    };
    if let Err(error) = saved {
        console.warn(format!("The request of tenant `{slug}` couldn't be saved: {error}"));
    }
}

/// The time the tenant's next job on `queues`, or on any queue, is due goes into the central column; when its
/// database can't be read, a look again later.
async fn settle(console: &mut Console, tenant: &Tenant, queues: Option<&[String]>, failures: &mut Failures) {
    let saved = match next_job(tenant, queues).await {
        // A job waiting already queues up behind the tenants that waited longer.
        Ok(Some(at)) => central(request_work_at(tenant.id, at.max(Timestamp::now()))).await,
        Ok(None) => Ok(()),
        Err(error) => {
            fail(
                console,
                &format!("The jobs of tenant `{}` couldn't be read: {error}", tenant.slug),
            );
            central(retry_later(tenant.id, failures.failed(tenant.id))).await
        }
    };
    warn_unless_saved(console, tenant, saved);
}

/// The time the tenant's next job on any queue is due goes into the central column, for a tenant just made: its
/// migrations and setup ran in processes of its own, where nothing notes the jobs they queued, as the first
/// administrator's mail.
pub(crate) async fn note_next_job(tenant: &Tenant) -> laravel::Result<()> {
    match next_job(tenant, None).await? {
        Some(at) => central(request_work_at(tenant.id, at.max(Timestamp::now()))).await,
        None => Ok(()),
    }
}

/// Warns when the tenant's next request couldn't be saved in the central column.
fn warn_unless_saved(console: &mut Console, tenant: &Tenant, saved: laravel::Result<()>) {
    if let Err(error) = saved {
        console.warn(format!(
            "The next job of tenant `{}` couldn't be saved: {error}",
            tenant.slug
        ));
    }
}

/// Something of a tenant failed: on the console, and to the application's error handler.
fn fail(console: &mut Console, message: &str) {
    console.warn(message);
    laravel::report(laravel::Error::msg(message));
}

/// When the tenant's next job on `queues`, or on any queue, is due for a worker: a free one when it becomes
/// available, a reserved one when its worker's lease runs out.
async fn next_job(tenant: &Tenant, queues: Option<&[String]>) -> laravel::Result<Option<Timestamp>> {
    let Some(table) = jobs_table() else {
        return Ok(None);
    };
    let queues = queues.map(<[String]>::to_vec);
    let next = crate::run(tenant, async move {
        let jobs = || {
            let jobs = db::table(table.as_str());
            match &queues {
                Some(queues) => jobs.filter(col("queue").is_in(queues.clone())),
                None => jobs,
            }
        };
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
    /// Seconds a tenant's scheduler may run before it is stopped; 0 for no limit.
    #[arg(long, default_value_t = 600)]
    timeout: u64,
    /// Seconds until a tenant whose scheduler failed is run again, at least 1; each failure in a row doubles it, up
    /// to half an hour.
    #[arg(long, default_value_t = BACKOFF)]
    backoff: u64,
    /// Run each tenant's scheduler once, right away, and stop.
    #[arg(long)]
    once: bool,
    console: &mut Console,
) -> laravel::Result<u8> {
    let settings = laravel::resolve::<Settings>().await?;
    if backoff == 0 {
        console.error(NO_BACKOFF);
        return Ok(2);
    }
    let arguments = ["schedule:run", "--no-interaction", "--silent-when-idle"].map(str::to_owned);
    let shutdown = console.trap_shutdown()?;
    let mut schedulers = Schedulers {
        runs: Children::default(),
        failures: Failures::new(backoff),
        limit: (timeout > 0).then(|| Duration::from_secs(timeout)),
    };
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
            if schedulers
                .tend_until(console, &shutdown, |_| Timestamp::now() >= starts_at)
                .await
                .is_break()
            {
                return Ok(130);
            }
            if schedulers.runs.has(tenant.id) {
                console.warn(format!(
                    "The scheduler of tenant `{}` still runs, so this minute's run was left out.",
                    tenant.slug
                ));
                continue;
            }
            if schedulers.failures.is_waiting(tenant.id) {
                continue;
            }
            if schedulers
                .tend_until(console, &shutdown, |schedulers| {
                    schedulers.runs.len() < processes.max(1)
                })
                .await
                .is_break()
            {
                return Ok(130);
            }
            schedulers.start(console, tenant, &settings, &arguments).await;
        }
        if once {
            if schedulers
                .tend_until(console, &shutdown, |schedulers| schedulers.runs.is_empty())
                .await
                .is_break()
            {
                return Ok(130);
            }
            return Ok(0);
        }
        let next_minute = minute + Duration::from_secs(60);
        if Timestamp::now() >= next_minute {
            console.warn("The tenants' schedulers took more than a minute to start, so a minute was left out.");
        }
        if schedulers
            .tend_until(console, &shutdown, |_| Timestamp::now() >= next_minute)
            .await
            .is_break()
        {
            return Ok(130);
        }
    }
}

/// The schedulers `tenants:schedule` runs, and the tenants whose scheduler failed.
struct Schedulers {
    runs: Children,
    failures: Failures,
    limit: Option<Duration>,
}

impl Schedulers {
    async fn start(&mut self, console: &mut Console, tenant: Tenant, settings: &Settings, arguments: &[String]) {
        let id = tenant.id;
        let slug = tenant.slug.clone();
        let started = match linked_process(&tenant, settings, arguments).await {
            Ok(process) => self.runs.start(tenant, process, self.limit),
            Err(error) => Err(error),
        };
        if let Err(error) = started {
            fail(
                console,
                &format!("The scheduler of tenant `{slug}` couldn't start: {error}"),
            );
            self.failures.failed(id);
        }
    }

    /// Tends the schedulers until `done` says so; `Break`, after stopping the rest, once the command is asked to stop.
    async fn tend_until(
        &mut self,
        console: &mut Console,
        shutdown: &Shutdown,
        mut done: impl FnMut(&Self) -> bool,
    ) -> ControlFlow<()> {
        while !done(self) {
            self.tend(console, shutdown).await?;
        }
        ControlFlow::Continue(())
    }

    /// Takes in the schedulers that ended and waits a moment; `Break`, after stopping the rest, once the command is
    /// asked to stop.
    async fn tend(&mut self, console: &mut Console, shutdown: &Shutdown) -> ControlFlow<()> {
        for ended in self.runs.reap().await {
            if self.failures.record(console, &ended, "scheduler").is_none() {
                // Jobs the scheduler queued on any queue: the tenant's worker takes its own.
                settle(console, &ended.tenant, None, &mut self.failures).await;
            }
        }
        laravel::task::select! {
            () = laravel::task::sleep(Duration::from_millis(100)) => ControlFlow::Continue(()),
            () = shutdown.wait() => {
                self.runs.stop().await;
                ControlFlow::Break(())
            }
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
    let tenants = match tenant {
        Some(slug) => {
            let found = central(async move { Tenant::query().filter(Tenant::slug.eq(&slug)).first().await }).await?;
            let Some(found) = found else {
                console.error("No tenant has this label.");
                return Ok(1);
            };
            vec![found]
        }
        // A suspended tenant too, so it has the current tables once it's active again; one being made migrates itself,
        // and one being deleted needs no tables.
        None => {
            central(async {
                Tenant::query()
                    .filter(Tenant::status.eq(TenantStatus::Active) | Tenant::status.eq(TenantStatus::Suspended))
                    .order_by(Tenant::id.asc())
                    .get()
                    .await
            })
            .await?
        }
    };
    let arguments = ["migrate", "--force", "--no-interaction"].map(str::to_owned);
    let mut failures = Failures::new(BACKOFF);
    for tenant in tenants {
        // Migrations need no host: without a verified one, links point to the application's own.
        let process = match tenant.primary_host().await {
            Ok(host) => tenant_process(&tenant, &settings, &arguments, host.as_deref()),
            Err(error) => Err(error),
        };
        let failure = match process {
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
        // Jobs the migrations queued on any queue: the tenant's worker takes its own.
        settle(console, &tenant, None, &mut failures).await;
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

/// The application, started again for `tenant` with `arguments`, its links on the tenant's verified host.
async fn linked_process(tenant: &Tenant, settings: &Settings, arguments: &[String]) -> laravel::Result<Process> {
    let host = tenant
        .primary_host()
        .await?
        .ok_or_else(|| laravel::abort_with(500, format!("tenant `{}` has no verified host", tenant.slug)))?;
    tenant_process(tenant, settings, arguments, Some(&host))
}

/// The application, started again for `tenant` with `arguments`, its links on `host`, or on the application's own
/// without one. The connection that makes tenants stays out of its environment.
pub(crate) fn tenant_process(
    tenant: &Tenant,
    settings: &Settings,
    arguments: &[String],
    host: Option<&str>,
) -> laravel::Result<Process> {
    let config = laravel::config();
    let Source::Url(url) = connection::config_for(tenant, settings)?.source else {
        return Err(laravel::abort_with(
            500,
            "a tenant's process needs the default connection as `DATABASE_URL`",
        ));
    };
    let mut app_url = url::Url::parse(&config.app.url).map_err(|error| laravel::abort_with(500, error.to_string()))?;
    if let Some(host) = host {
        app_url
            .set_host(Some(host))
            .map_err(|error| laravel::abort_with(500, error.to_string()))?;
    }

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
        .remove_env(crate::provision::PROVISION_URL)
        .env("DATABASE_URL", url)
        .env("DB_MAX_CONNECTIONS", "1")
        .env("APP_URL", app_url.as_str().trim_end_matches('/'))
        .env("TENANCY_TENANT", tenant.id.to_string())
        .env("TENANCY_TENANT_SLUG", &tenant.slug)
        .envs(tenant_names(&tenant.name, &config))
        .env("TENANCY_TENANT_DATABASE", &tenant.database)
        .env("TENANCY_TENANT_ROLE", &tenant.db_username)
        .on_output(move |output: &Output| {
            let _ = write!(std::io::stderr(), "{label}{}", output.text());
        }))
}

/// The tenant's `name` as the application's, so its mails and pages carry it: `APP_NAME`, and the sender's name too
/// when it is the application's. What the framework would otherwise take from `APP_NAME` stays the central process's:
/// the cache's prefix, which the tenant's requests share with its jobs, and the session's cookie.
fn tenant_names(name: &str, config: &laravel::config::Config) -> [(&'static str, String); 4] {
    let sender = match config.mail.from.name() {
        Some(name) if name != config.app.name => name.to_owned(),
        _ => name.to_owned(),
    };
    [
        ("APP_NAME", name.to_owned()),
        ("MAIL_FROM_NAME", sender),
        ("CACHE_PREFIX", config.cache.prefix.clone()),
        ("SESSION_COOKIE", config.session.cookie.clone()),
    ]
}

/// The first wait after a tenant's process failed, in seconds, unless `--backoff` says otherwise.
const BACKOFF: u64 = 60;

/// Why `--backoff 0` is refused: every round would start a failing tenant's process again.
const NO_BACKOFF: &str = "--backoff needs at least 1 second: with none, a failing tenant would be started again every \
                          round";

/// How often each tenant's processes failed in a row, and until when it waits before the next try.
struct Failures {
    backoff: Duration,
    tenants: HashMap<i64, (u32, Instant)>,
}

impl Failures {
    /// The first wait `backoff` seconds long.
    fn new(backoff: u64) -> Self {
        Self {
            backoff: Duration::from_secs(backoff),
            tenants: HashMap::new(),
        }
    }

    /// Counts a failure of the tenant, and returns how long it waits before the next try.
    fn failed(&mut self, id: i64) -> Duration {
        let (count, until) = self.tenants.entry(id).or_insert((0, Instant::now()));
        let wait = retry_wait(self.backoff, *count);
        *count = count.saturating_add(1);
        *until = Instant::now() + wait;
        wait
    }

    /// Records how the tenant's `what` ended: a failure is reported and counted, and the wait before the next try
    /// returned; a success forgets the failures before.
    fn record(&mut self, console: &mut Console, ended: &Ended, what: &str) -> Option<Duration> {
        let Some(failure) = ended.failure(what) else {
            self.tenants.remove(&ended.tenant.id);
            return None;
        };
        fail(console, &failure);
        Some(self.failed(ended.tenant.id))
    }

    /// Whether the tenant waits before its next try.
    fn is_waiting(&self, id: i64) -> bool {
        self.tenants.get(&id).is_some_and(|(_, until)| *until > Instant::now())
    }

    /// The tenants that wait before their next try.
    fn waiting(&self) -> Vec<i64> {
        self.tenants.keys().copied().filter(|id| self.is_waiting(*id)).collect()
    }
}

/// The wait after `failed` failures in a row: `backoff`, doubled each time, half an hour at most.
fn retry_wait(backoff: Duration, failed: u32) -> Duration {
    backoff
        .saturating_mul(2_u32.saturating_pow(failed.min(16)))
        .min(RETRY_AT_MOST)
}

/// The look at every tenant's next job, spread over the minutes until the next look, a few tenants each round of
/// `tenants:work`.
struct Recheck<T> {
    every: Option<Duration>,
    at: Instant,
    rounds: usize,
    per_round: usize,
    pending: Vec<T>,
}

impl<T> Recheck<T> {
    /// Every `minutes`, 0 for never, with a round each `sleep` seconds.
    fn new(minutes: u64, sleep: u64) -> Self {
        let seconds = minutes.saturating_mul(60);
        let rounds = seconds.checked_div(sleep).unwrap_or(seconds).max(1);
        Self {
            every: (minutes > 0).then(|| Duration::from_secs(seconds)),
            at: Instant::now(),
            rounds: usize::try_from(rounds).unwrap_or(usize::MAX),
            per_round: 1,
            pending: Vec::new(),
        }
    }

    /// Whether the next look is due: its time came, and the last one got to every tenant.
    fn is_due(&self) -> bool {
        self.every.is_some() && self.at <= Instant::now() && self.pending.is_empty()
    }

    /// Starts a look at `tenants`.
    fn begin(&mut self, mut tenants: Vec<T>) {
        if let Some(every) = self.every {
            self.at = Instant::now() + every;
        }
        self.per_round = per_round(tenants.len(), self.rounds);
        tenants.reverse();
        self.pending = tenants;
    }

    /// The tenants to look at this round.
    fn next_round(&mut self) -> Vec<T> {
        let keep = self.pending.len().saturating_sub(self.per_round);
        let mut round = self.pending.split_off(keep);
        round.reverse();
        round
    }

    fn is_done(&self) -> bool {
        self.pending.is_empty()
    }
}

/// How many of `count` tenants each of `rounds` rounds looks at, to look at all of them.
fn per_round(count: usize, rounds: usize) -> usize {
    count.div_ceil(rounds.max(1)).max(1)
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
    /// What went wrong with the tenant's `what`, if it failed.
    fn failure(&self, what: &str) -> Option<String> {
        let slug = &self.tenant.slug;
        if self.timed_out {
            Some(format!("The {what} of tenant `{slug}` ran too long and was stopped."))
        } else if self.succeeded {
            None
        } else {
            Some(format!("The {what} of tenant `{slug}` failed."))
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

    fn has(&self, id: i64) -> bool {
        self.0.iter().any(|child| child.tenant.id == id)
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

    fn names_in(variables: &[(&str, &str)]) -> [(&'static str, String); 4] {
        let config = laravel::config::Config::from_env(&laravel::config::Env::from_iter(variables.iter().copied()));
        tenant_names("Acme GmbH", &config)
    }

    #[test]
    fn a_tenants_process_carries_the_tenants_name_and_keeps_the_central_cache_prefix_and_cookie() {
        let named = names_in(&[("APP_NAME", "Operator")]);

        assert_eq!(
            named,
            [
                ("APP_NAME", "Acme GmbH"),
                ("MAIL_FROM_NAME", "Acme GmbH"),
                ("CACHE_PREFIX", "operator_cache_"),
                ("SESSION_COOKIE", "operator_session"),
            ]
            .map(|(variable, value)| (variable, value.to_owned()))
        );
    }

    #[test]
    fn a_sender_the_operator_named_stays() {
        let named = names_in(&[
            ("APP_NAME", "Operator"),
            ("MAIL_FROM_NAME", "Operator Support"),
            ("CACHE_PREFIX", "shared:"),
            ("SESSION_COOKIE", "operator"),
        ]);

        assert_eq!(
            named,
            [
                ("APP_NAME", "Acme GmbH"),
                ("MAIL_FROM_NAME", "Operator Support"),
                ("CACHE_PREFIX", "shared:"),
                ("SESSION_COOKIE", "operator"),
            ]
            .map(|(variable, value)| (variable, value.to_owned()))
        );
    }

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

    #[test]
    fn a_failing_tenant_waits_longer_each_time_up_to_half_an_hour() {
        let minute = Duration::from_mins(1);
        let waits: Vec<u64> = (0..7).map(|failed| retry_wait(minute, failed).as_secs() / 60).collect();

        assert_eq!(waits, [1, 2, 4, 8, 16, 30, 30]);
        assert_eq!(retry_wait(minute, u32::MAX), RETRY_AT_MOST);
    }

    #[test]
    fn failures_in_a_row_wait_longer_until_one_succeeds() {
        let mut failures = Failures::new(60);
        let minute = Duration::from_mins(1);

        assert_eq!(failures.failed(7), minute);
        assert_eq!(failures.failed(7), minute * 2);
        assert!(failures.is_waiting(7));
        assert!(!failures.is_waiting(8));
        assert_eq!(failures.waiting(), [7]);
    }

    #[test]
    fn the_look_at_every_tenant_is_spread_over_its_rounds() {
        assert_eq!(per_round(10_000, 3600), 3);
        assert_eq!(per_round(20, 3600), 1);
        assert_eq!(per_round(20, 0), 20);
        assert_eq!(per_round(0, 3600), 1);
        assert_eq!(Recheck::<i64>::new(60, 1).rounds, 3600);
        assert_eq!(Recheck::<i64>::new(60, 0).rounds, 3600);
        assert_eq!(Recheck::<i64>::new(1, 5).rounds, 12);
        assert!(!Recheck::<i64>::new(0, 1).is_due());
    }

    #[test]
    fn a_look_every_so_many_minutes_that_they_overflow_comes_once_in_a_long_while() {
        let look = Recheck::<i64>::new(u64::MAX, 1);

        assert_eq!(look.every, Some(Duration::from_secs(u64::MAX)));
        assert_eq!(look.rounds, usize::try_from(u64::MAX).unwrap_or(usize::MAX));
    }

    #[test]
    fn a_look_that_runs_late_gets_to_every_tenant_before_the_next() {
        let mut look = Recheck::new(1, 30);
        look.at = Instant::now();
        look.begin((1..=5).collect());
        look.at = Instant::now();
        let mut seen = look.next_round();

        assert!(!look.is_due(), "the next look waits for this one");
        while !look.is_done() {
            seen.extend(look.next_round());
        }
        assert_eq!(seen, [1, 2, 3, 4, 5]);
        assert!(look.is_due());
    }
}
