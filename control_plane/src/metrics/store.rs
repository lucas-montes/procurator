//! The history in one `SQLite` file.
//!
//! - `samples`: per tier, the last heartbeat numbers in each time bucket, for
//!   each VM (`scope = 'vm'`) and each worker's host (`scope = 'host'`).
//! - `generations`: every generation published, with the run that deployed it.
//! - `events`: VM and worker changes seen between heartbeats.
//! - `requests`: per tier, the worker proxy's counters per VM, summed over
//!   paths.

use std::str::FromStr as _;

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteRow};
use sqlx::{Row as _, SqlitePool};

use commands::history_capnp;

use super::config::{MetricsConfig, Tier};
use super::sample::{HostSample, VmSample};

const SCHEMA: [&str; 7] = [
    "CREATE TABLE IF NOT EXISTS samples (
        tier INTEGER NOT NULL,
        scope TEXT NOT NULL,
        worker TEXT NOT NULL,
        vm TEXT NOT NULL,
        bucket INTEGER NOT NULL,
        at INTEGER NOT NULL,
        status TEXT,
        uptime_s INTEGER, cpu_ms INTEGER, rss_bytes INTEGER,
        net_rx INTEGER, net_tx INTEGER, disk_read INTEGER, disk_write INTEGER,
        mem_total INTEGER, mem_available INTEGER, load1 REAL, cpus INTEGER,
        PRIMARY KEY (tier, scope, worker, vm, bucket)
    )",
    "CREATE INDEX IF NOT EXISTS samples_age ON samples (tier, at)",
    "CREATE TABLE IF NOT EXISTS generations (
        generation INTEGER PRIMARY KEY,
        repo TEXT, run INTEGER, commit_hash TEXT NOT NULL,
        intent TEXT NOT NULL, at INTEGER NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS events (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        at INTEGER NOT NULL,
        kind TEXT NOT NULL,
        worker TEXT NOT NULL,
        vm TEXT,
        generation INTEGER,
        detail TEXT
    )",
    "CREATE INDEX IF NOT EXISTS events_at ON events (at, id)",
    "CREATE INDEX IF NOT EXISTS generations_run ON generations (run)",
    // The proxy's counters per VM, summed over paths (cumulative).
    "CREATE TABLE IF NOT EXISTS requests (
        tier INTEGER NOT NULL,
        worker TEXT NOT NULL,
        vm TEXT NOT NULL,
        bucket INTEGER NOT NULL,
        at INTEGER NOT NULL,
        requests INTEGER NOT NULL, client_errors INTEGER NOT NULL,
        server_errors INTEGER NOT NULL, latency_ms_sum INTEGER NOT NULL,
        PRIMARY KEY (tier, worker, vm, bucket)
    )",
];

/// Why the store failed.
#[derive(Debug)]
pub struct StoreError(String);

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for StoreError {}

fn store_error(error: impl std::fmt::Display) -> StoreError {
    StoreError(error.to_string())
}

/// The history file and its tiers.
#[derive(Debug, Clone)]
pub struct Store {
    pool: SqlitePool,
    tiers: Vec<Tier>,
}

/// One VM's numbers at one point.
#[derive(Debug, Clone, PartialEq)]
pub struct VmPoint {
    at: i64,
    status: Option<String>,
    uptime_s: i64,
    cpu_ms: i64,
    rss_bytes: i64,
    net_rx: i64,
    net_tx: i64,
    disk_read: i64,
    disk_write: i64,
}

/// One host's numbers at one point.
#[derive(Debug, Clone, PartialEq)]
pub struct HostPoint {
    at: i64,
    mem_total: i64,
    mem_available: i64,
    load1: f64,
    cpus: i64,
}

/// One VM's proxied requests at one point, summed over paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestPoint {
    at: i64,
    requests: i64,
    client_errors: i64,
    server_errors: i64,
    latency_ms_sum: i64,
}

impl RequestPoint {
    #[must_use]
    pub fn requests(&self) -> i64 {
        self.requests
    }

    /// Writes the point as `Master.getRequestSeries` answers it.
    pub fn write(&self, mut out: history_capnp::request_point::Builder<'_>) {
        out.set_at(self.at);
        out.set_requests(unsigned(self.requests));
        out.set_client_errors(unsigned(self.client_errors));
        out.set_server_errors(unsigned(self.server_errors));
        out.set_latency_ms_sum(unsigned(self.latency_ms_sum));
    }
}

/// A published generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenerationRow {
    generation: i64,
    repo: Option<String>,
    run: Option<i64>,
    commit: String,
    intent: String,
    at: i64,
}

/// A change seen between heartbeats.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventRow {
    id: i64,
    at: i64,
    kind: String,
    worker: String,
    vm: Option<String>,
    generation: Option<i64>,
    detail: Option<String>,
}

impl EventRow {
    #[must_use]
    pub fn kind(&self) -> &str {
        &self.kind
    }

    #[must_use]
    pub fn vm(&self) -> Option<&str> {
        self.vm.as_deref()
    }

    /// Writes the row as `Master.getEvents` answers it.
    pub fn write(&self, mut out: history_capnp::cluster_event::Builder<'_>) {
        out.set_id(self.id);
        out.set_at(self.at);
        out.set_kind(self.kind.as_str());
        out.set_worker(self.worker.as_str());
        out.set_vm(self.vm.as_deref().unwrap_or_default());
        out.set_generation(unsigned(self.generation.unwrap_or_default()));
        out.set_detail(self.detail.as_deref().unwrap_or_default());
    }
}

impl GenerationRow {
    #[must_use]
    pub fn run(&self) -> Option<i64> {
        self.run
    }

    /// Writes the row as `Master.getGenerations` answers it.
    pub fn write(&self, mut out: history_capnp::generation_record::Builder<'_>) {
        out.set_generation(unsigned(self.generation));
        out.set_repo(self.repo.as_deref().unwrap_or_default());
        out.set_run(self.run.unwrap_or_default());
        out.set_commit(self.commit.as_str());
        out.set_intent(self.intent.as_str());
        out.set_at(self.at);
    }
}

impl HostPoint {
    /// Writes the point as `Master.getWorkerSeries` answers it.
    pub fn write(&self, mut out: history_capnp::host_point::Builder<'_>) {
        out.set_at(self.at);
        out.set_mem_total(unsigned(self.mem_total));
        out.set_mem_available(unsigned(self.mem_available));
        #[allow(clippy::cast_possible_truncation)]
        out.set_load1(self.load1 as f32);
        out.set_cpus(u32::try_from(self.cpus).unwrap_or_default());
    }
}

impl VmPoint {
    /// Writes the point as `Master.getVmSeries` answers it.
    pub fn write(&self, mut out: history_capnp::vm_point::Builder<'_>) {
        out.set_at(self.at);
        out.set_status(self.status.as_deref().unwrap_or_default());
        out.set_uptime(unsigned(self.uptime_s));
        out.set_cpu_ms(unsigned(self.cpu_ms));
        out.set_rss_bytes(unsigned(self.rss_bytes));
        out.set_net_rx(unsigned(self.net_rx));
        out.set_net_tx(unsigned(self.net_tx));
        out.set_disk_read(unsigned(self.disk_read));
        out.set_disk_write(unsigned(self.disk_write));
    }
}

fn int(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// `SQLite` keeps integers signed; counters are never negative.
fn unsigned(value: i64) -> u64 {
    u64::try_from(value).unwrap_or_default()
}

impl Store {
    /// Opens (or creates) the file `config` names.
    ///
    /// # Errors
    ///
    /// When the file can't be opened or the tables made.
    pub async fn open(config: &MetricsConfig) -> Result<Self, StoreError> {
        config.validate().map_err(StoreError)?;
        let options = SqliteConnectOptions::from_str("sqlite://")
            .map_err(store_error)?
            .filename(config.database())
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal);
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(options)
            .await
            .map_err(store_error)?;
        Self::with_pool(pool, config.retention().to_vec()).await
    }

    /// An in-memory store, for tests.
    ///
    /// # Errors
    ///
    /// When `SQLite` fails.
    pub async fn in_memory(tiers: Vec<Tier>) -> Result<Self, StoreError> {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .map_err(store_error)?;
        Self::with_pool(pool, tiers).await
    }

    async fn with_pool(pool: SqlitePool, tiers: Vec<Tier>) -> Result<Self, StoreError> {
        for statement in SCHEMA {
            sqlx::query(statement)
                .execute(&pool)
                .await
                .map_err(store_error)?;
        }
        Ok(Self { pool, tiers })
    }

    /// Keeps `vm` on `worker` at `now` in every tier (the last sample of a
    /// bucket wins).
    ///
    /// # Errors
    ///
    /// When `SQLite` fails.
    pub async fn record_vm(&self, worker: &str, vm: &VmSample, now: i64) -> Result<(), StoreError> {
        for tier in &self.tiers {
            let bucket = now - now.rem_euclid(int(tier.resolution_secs()));
            sqlx::query(
                "INSERT OR REPLACE INTO samples
                   (tier, scope, worker, vm, bucket, at, status, uptime_s, cpu_ms, rss_bytes,
                    net_rx, net_tx, disk_read, disk_write)
                 VALUES (?, 'vm', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(int(tier.resolution_secs()))
            .bind(worker)
            .bind(vm.key())
            .bind(bucket)
            .bind(now)
            .bind(vm.status())
            .bind(int(vm.uptime_s()))
            .bind(int(vm.cpu_ms()))
            .bind(int(vm.rss_bytes()))
            .bind(int(vm.net_rx()))
            .bind(int(vm.net_tx()))
            .bind(int(vm.disk_read()))
            .bind(int(vm.disk_write()))
            .execute(&self.pool)
            .await
            .map_err(store_error)?;
            if !vm.requests().is_empty() {
                let totals = vm.request_totals();
                sqlx::query(
                    "INSERT OR REPLACE INTO requests
                       (tier, worker, vm, bucket, at, requests, client_errors, server_errors,
                        latency_ms_sum)
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(int(tier.resolution_secs()))
                .bind(worker)
                .bind(vm.key())
                .bind(bucket)
                .bind(now)
                .bind(int(totals.requests()))
                .bind(int(totals.client_errors()))
                .bind(int(totals.server_errors()))
                .bind(int(totals.latency_ms_sum()))
                .execute(&self.pool)
                .await
                .map_err(store_error)?;
            }
        }
        Ok(())
    }

    /// Keeps `worker`'s host at `now` in every tier.
    ///
    /// # Errors
    ///
    /// When `SQLite` fails.
    pub async fn record_host(
        &self,
        worker: &str,
        host: HostSample,
        now: i64,
    ) -> Result<(), StoreError> {
        for tier in &self.tiers {
            let bucket = now - now.rem_euclid(int(tier.resolution_secs()));
            sqlx::query(
                "INSERT OR REPLACE INTO samples
                   (tier, scope, worker, vm, bucket, at, mem_total, mem_available, load1, cpus)
                 VALUES (?, 'host', ?, '', ?, ?, ?, ?, ?, ?)",
            )
            .bind(int(tier.resolution_secs()))
            .bind(worker)
            .bind(bucket)
            .bind(now)
            .bind(int(host.mem_total()))
            .bind(int(host.mem_available()))
            .bind(f64::from(host.load1()))
            .bind(i64::from(host.cpus()))
            .execute(&self.pool)
            .await
            .map_err(store_error)?;
        }
        Ok(())
    }

    /// Keeps a published generation (`repo` and `run` when the CI deployed it).
    ///
    /// # Errors
    ///
    /// When `SQLite` fails.
    pub async fn record_generation(
        &self,
        generation: u64,
        repo: Option<&str>,
        run: Option<i64>,
        commit: &str,
        intent: &str,
        now: i64,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT OR REPLACE INTO generations (generation, repo, run, commit_hash, intent, at)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(int(generation))
        .bind(repo)
        .bind(run)
        .bind(commit)
        .bind(intent)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(store_error)?;
        Ok(())
    }

    /// Keeps one event.
    ///
    /// # Errors
    ///
    /// When `SQLite` fails.
    pub async fn record_event(
        &self,
        kind: &str,
        worker: &str,
        vm: Option<&str>,
        generation: Option<u64>,
        detail: Option<&str>,
        now: i64,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO events (at, kind, worker, vm, generation, detail) VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(now)
        .bind(kind)
        .bind(worker)
        .bind(vm)
        .bind(generation.map(int))
        .bind(detail)
        .execute(&self.pool)
        .await
        .map_err(store_error)?;
        Ok(())
    }

    /// Drops what each tier keeps no longer, and events older than the
    /// longest tier. Returns how many rows went.
    ///
    /// # Errors
    ///
    /// When `SQLite` fails.
    pub async fn prune(&self, now: i64) -> Result<u64, StoreError> {
        let mut removed = 0;
        for tier in &self.tiers {
            removed += sqlx::query("DELETE FROM samples WHERE tier = ? AND at < ?")
                .bind(int(tier.resolution_secs()))
                .bind(now - int(tier.keep_secs()))
                .execute(&self.pool)
                .await
                .map_err(store_error)?
                .rows_affected();
            removed += sqlx::query("DELETE FROM requests WHERE tier = ? AND at < ?")
                .bind(int(tier.resolution_secs()))
                .bind(now - int(tier.keep_secs()))
                .execute(&self.pool)
                .await
                .map_err(store_error)?
                .rows_affected();
        }
        let longest = self.tiers.iter().map(Tier::keep_secs).max().unwrap_or(0);
        removed += sqlx::query("DELETE FROM events WHERE at < ?")
            .bind(now - int(longest))
            .execute(&self.pool)
            .await
            .map_err(store_error)?
            .rows_affected();
        Ok(removed)
    }

    /// The finest tier that covers `since`, so a long range reads the coarse
    /// points and a short one the fine ones.
    fn tier_for(&self, since: i64, now: i64) -> i64 {
        let span = u64::try_from(now - since).unwrap_or(0);
        let mut tiers = self.tiers.clone();
        tiers.sort_by_key(Tier::resolution_secs);
        tiers
            .iter()
            .find(|tier| tier.keep_secs() >= span)
            .or(tiers.last())
            .map_or(0, |tier| int(tier.resolution_secs()))
    }

    /// One VM's points since `since`, oldest first.
    ///
    /// # Errors
    ///
    /// When `SQLite` fails.
    pub async fn vm_series(
        &self,
        worker: &str,
        vm: &str,
        since: i64,
        now: i64,
    ) -> Result<Vec<VmPoint>, StoreError> {
        let rows = sqlx::query(
            "SELECT at, status, uptime_s, cpu_ms, rss_bytes, net_rx, net_tx, disk_read, disk_write
             FROM samples WHERE tier = ? AND scope = 'vm' AND worker = ? AND vm = ? AND at >= ?
             ORDER BY bucket",
        )
        .bind(self.tier_for(since, now))
        .bind(worker)
        .bind(vm)
        .bind(since)
        .fetch_all(&self.pool)
        .await
        .map_err(store_error)?;
        rows.iter().map(vm_point).collect()
    }

    /// One VM's proxied request points since `since`, oldest first.
    ///
    /// # Errors
    ///
    /// When `SQLite` fails.
    pub async fn request_series(
        &self,
        worker: &str,
        vm: &str,
        since: i64,
        now: i64,
    ) -> Result<Vec<RequestPoint>, StoreError> {
        let rows = sqlx::query(
            "SELECT at, requests, client_errors, server_errors, latency_ms_sum
             FROM requests WHERE tier = ? AND worker = ? AND vm = ? AND at >= ?
             ORDER BY bucket",
        )
        .bind(self.tier_for(since, now))
        .bind(worker)
        .bind(vm)
        .bind(since)
        .fetch_all(&self.pool)
        .await
        .map_err(store_error)?;
        rows.iter()
            .map(|row| {
                Ok(RequestPoint {
                    at: row.try_get("at").map_err(store_error)?,
                    requests: row.try_get("requests").map_err(store_error)?,
                    client_errors: row.try_get("client_errors").map_err(store_error)?,
                    server_errors: row.try_get("server_errors").map_err(store_error)?,
                    latency_ms_sum: row.try_get("latency_ms_sum").map_err(store_error)?,
                })
            })
            .collect()
    }

    /// One worker's host points since `since`, oldest first.
    ///
    /// # Errors
    ///
    /// When `SQLite` fails.
    pub async fn host_series(
        &self,
        worker: &str,
        since: i64,
        now: i64,
    ) -> Result<Vec<HostPoint>, StoreError> {
        let rows = sqlx::query(
            "SELECT at, mem_total, mem_available, load1, cpus
             FROM samples WHERE tier = ? AND scope = 'host' AND worker = ? AND at >= ?
             ORDER BY bucket",
        )
        .bind(self.tier_for(since, now))
        .bind(worker)
        .bind(since)
        .fetch_all(&self.pool)
        .await
        .map_err(store_error)?;
        rows.iter()
            .map(|row| {
                Ok(HostPoint {
                    at: row.try_get("at").map_err(store_error)?,
                    mem_total: row.try_get("mem_total").map_err(store_error)?,
                    mem_available: row.try_get("mem_available").map_err(store_error)?,
                    load1: row.try_get("load1").map_err(store_error)?,
                    cpus: row.try_get("cpus").map_err(store_error)?,
                })
            })
            .collect()
    }

    /// The newest `limit` generations, newest first.
    ///
    /// # Errors
    ///
    /// When `SQLite` fails.
    pub async fn generations(&self, limit: u32) -> Result<Vec<GenerationRow>, StoreError> {
        let rows = sqlx::query(
            "SELECT generation, repo, run, commit_hash, intent, at FROM generations
             ORDER BY generation DESC LIMIT ?",
        )
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(store_error)?;
        rows.iter()
            .map(|row| {
                Ok(GenerationRow {
                    generation: row.try_get("generation").map_err(store_error)?,
                    repo: row.try_get("repo").map_err(store_error)?,
                    run: row.try_get("run").map_err(store_error)?,
                    commit: row.try_get("commit_hash").map_err(store_error)?,
                    intent: row.try_get("intent").map_err(store_error)?,
                    at: row.try_get("at").map_err(store_error)?,
                })
            })
            .collect()
    }

    /// Events since `since`, oldest first, at most `limit`.
    ///
    /// # Errors
    ///
    /// When `SQLite` fails.
    pub async fn events(&self, since: i64, limit: u32) -> Result<Vec<EventRow>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, at, kind, worker, vm, generation, detail FROM events
             WHERE at >= ? ORDER BY at, id LIMIT ?",
        )
        .bind(since)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(store_error)?;
        rows.iter()
            .map(|row| {
                Ok(EventRow {
                    id: row.try_get("id").map_err(store_error)?,
                    at: row.try_get("at").map_err(store_error)?,
                    kind: row.try_get("kind").map_err(store_error)?,
                    worker: row.try_get("worker").map_err(store_error)?,
                    vm: row.try_get("vm").map_err(store_error)?,
                    generation: row.try_get("generation").map_err(store_error)?,
                    detail: row.try_get("detail").map_err(store_error)?,
                })
            })
            .collect()
    }
}

fn vm_point(row: &SqliteRow) -> Result<VmPoint, StoreError> {
    Ok(VmPoint {
        at: row.try_get("at").map_err(store_error)?,
        status: row.try_get("status").map_err(store_error)?,
        uptime_s: row.try_get("uptime_s").map_err(store_error)?,
        cpu_ms: row.try_get("cpu_ms").map_err(store_error)?,
        rss_bytes: row.try_get("rss_bytes").map_err(store_error)?,
        net_rx: row.try_get("net_rx").map_err(store_error)?,
        net_tx: row.try_get("net_tx").map_err(store_error)?,
        disk_read: row.try_get("disk_read").map_err(store_error)?,
        disk_write: row.try_get("disk_write").map_err(store_error)?,
    })
}

#[cfg(test)]
mod tests {
    use super::{Store, Tier};
    use crate::metrics::{HostSample, VmSample};

    fn vm(status: &str, cpu_ms: u64) -> VmSample {
        VmSample::new(
            String::from("all"),
            String::from(status),
            String::from("10.0.0.2"),
        )
        .with_counters(10, cpu_ms, 512, 1, 2, 3, 4)
    }

    #[tokio::test]
    async fn samples_land_in_buckets_per_tier_and_age_out() {
        let store = Store::in_memory(vec![Tier::new(60, 600), Tier::new(3600, 86_400)])
            .await
            .unwrap();
        // Two heartbeats in one minute keep the last; a third starts a new bucket.
        // 1_000_020 starts a minute bucket (1_000_020 is a multiple of 60).
        store
            .record_vm("w1", &vm("running", 100), 1_000_020)
            .await
            .unwrap();
        store
            .record_vm("w1", &vm("running", 150), 1_000_050)
            .await
            .unwrap();
        store
            .record_vm("w1", &vm("failed", 160), 1_000_090)
            .await
            .unwrap();
        // Within the fine tier's 600 s, the minute points are read.
        let points = store
            .vm_series("w1", "all", 999_600, 1_000_090)
            .await
            .unwrap();
        assert_eq!(points.len(), 2, "one point per minute: {points:?}");
        assert_eq!(points[0].cpu_ms, 150);
        assert_eq!(points[1].status.as_deref(), Some("failed"));

        // A range longer than the fine tier keeps reads the coarse one.
        let coarse = store
            .vm_series("w1", "all", 900_000, 1_000_090)
            .await
            .unwrap();
        assert_eq!(coarse.len(), 1);

        store
            .record_host("w1", HostSample::new(4096, 2048, 0.5, 2), 1_000_000)
            .await
            .unwrap();
        assert_eq!(
            store
                .host_series("w1", 999_000, 1_000_000)
                .await
                .unwrap()
                .len(),
            1
        );

        // Past the fine tier's 600 s, its points go; the coarse one stays.
        assert!(store.prune(1_000_090 + 700).await.unwrap() >= 2);
        assert_eq!(
            store
                .vm_series("w1", "all", 1_000_400, 1_000_790)
                .await
                .unwrap(),
            Vec::<super::VmPoint>::new()
        );
        assert_eq!(
            store
                .vm_series("w1", "all", 900_000, 1_000_790)
                .await
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn generations_and_events_read_back() {
        let store = Store::in_memory(vec![Tier::new(60, 600)]).await.unwrap();
        store
            .record_generation(1, Some("dev/shop"), Some(4), "abc", "/nix/store/r", 10)
            .await
            .unwrap();
        store
            .record_event("vm_failed", "w1", Some("all"), Some(1), Some("exited"), 20)
            .await
            .unwrap();
        let generations = store.generations(10).await.unwrap();
        assert_eq!(generations[0].run, Some(4));
        let events = store.events(0, 10).await.unwrap();
        assert_eq!(events[0].kind(), "vm_failed");
        assert_eq!(events[0].vm(), Some("all"));
    }
}
