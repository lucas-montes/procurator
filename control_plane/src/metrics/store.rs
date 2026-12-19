//! The history in one `SQLite` file.
//!
//! - `samples`: per tier, the last heartbeat numbers in each time bucket, for
//!   each VM (`scope = 'vm'`) and each worker's host (`scope = 'host'`).
//! - `published`: every generation made current, per scope.
//! - `events`: VM and worker changes seen between heartbeats.
//! - `requests`: per tier, the worker proxy's counters per VM, summed over
//!   paths.
//! - `services`: per tier, each service's unit counters, with the generation
//!   and revision its package resolves to.
//!
//! Columns added after a table was first made are in `COLUMNS`, added to an
//! older file at open.

use std::fmt::Write as _;
use std::str::FromStr as _;

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteRow};
use sqlx::{Row as _, SqlitePool};

use commands::history_capnp;

use super::config::{MetricsConfig, Tier};
use super::sample::{FlowSample, HostSample, ServiceSample, VmSample};
use crate::devices::Device;
use crate::incidents::{Incident, Subject};

const SCHEMA: [&str; 13] = [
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
    // One global generation number per publish, before each scope had its
    // own profile: nothing reads it any more.
    "DROP INDEX IF EXISTS generations_run",
    "DROP TABLE IF EXISTS generations",
    "CREATE TABLE IF NOT EXISTS published (
        scope TEXT NOT NULL, generation INTEGER NOT NULL,
        revision TEXT NOT NULL, path TEXT NOT NULL, at INTEGER NOT NULL,
        PRIMARY KEY (scope, generation)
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
    "CREATE TABLE IF NOT EXISTS services (
        tier INTEGER NOT NULL,
        worker TEXT NOT NULL,
        vm TEXT NOT NULL,
        service TEXT NOT NULL,
        bucket INTEGER NOT NULL,
        at INTEGER NOT NULL,
        generation INTEGER NOT NULL, revision TEXT NOT NULL, state TEXT NOT NULL,
        cpu_ns INTEGER, memory_bytes INTEGER, memory_peak INTEGER,
        io_read INTEGER, io_write INTEGER, ip_in_bytes INTEGER, ip_out_bytes INTEGER,
        ip_in_packets INTEGER, ip_out_packets INTEGER, tasks INTEGER,
        restarts INTEGER, result TEXT, exit_status INTEGER, oom_kills INTEGER,
        PRIMARY KEY (tier, worker, vm, service, bucket)
    )",
    // Per key (span pairs `<kind> <caller> -> <callee>`, ingress calls
    // `<service> <- <caller>`), the counters and latency histogram
    // (cumulative counts per bound, comma-separated).
    "CREATE TABLE IF NOT EXISTS request_keys (
        tier INTEGER NOT NULL,
        worker TEXT NOT NULL,
        vm TEXT NOT NULL,
        key TEXT NOT NULL,
        bucket INTEGER NOT NULL,
        at INTEGER NOT NULL,
        requests INTEGER NOT NULL, client_errors INTEGER NOT NULL,
        server_errors INTEGER NOT NULL, latency_ms_sum INTEGER NOT NULL,
        latency_buckets TEXT NOT NULL,
        PRIMARY KEY (tier, worker, vm, key, bucket)
    )",
    // Connections each VM opened (`FlowSample`), per destination.
    "CREATE TABLE IF NOT EXISTS flows (
        tier INTEGER NOT NULL,
        worker TEXT NOT NULL,
        vm TEXT NOT NULL,
        destination TEXT NOT NULL,
        port INTEGER NOT NULL,
        protocol TEXT NOT NULL,
        bucket INTEGER NOT NULL,
        at INTEGER NOT NULL,
        peer TEXT NOT NULL,
        bytes_out INTEGER NOT NULL, bytes_in INTEGER NOT NULL,
        packets_out INTEGER NOT NULL, packets_in INTEGER NOT NULL,
        opened INTEGER NOT NULL, connections INTEGER NOT NULL,
        PRIMARY KEY (tier, worker, vm, destination, port, protocol, bucket)
    )",
    // Each network device port (`devices.rs`), the device's own counters.
    "CREATE TABLE IF NOT EXISTS device_ports (
        tier INTEGER NOT NULL,
        device TEXT NOT NULL,
        port TEXT NOT NULL,
        bucket INTEGER NOT NULL,
        at INTEGER NOT NULL,
        status TEXT NOT NULL,
        speed_mbps INTEGER NOT NULL,
        in_octets INTEGER NOT NULL, out_octets INTEGER NOT NULL,
        in_errors INTEGER NOT NULL, out_errors INTEGER NOT NULL,
        PRIMARY KEY (tier, device, port, bucket)
    )",
    // Incidents (`incidents.rs`): resolved_at NULL while open.
    "CREATE TABLE IF NOT EXISTS incidents (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        opened_at INTEGER NOT NULL,
        resolved_at INTEGER,
        cause TEXT NOT NULL,
        worker TEXT NOT NULL,
        vm TEXT NOT NULL,
        service TEXT NOT NULL,
        owner TEXT NOT NULL
    )",
];

/// `(table, column definition)` added since the table was first made.
const COLUMNS: [(&str, &str); 14] = [
    ("samples", "cpu_busy REAL"),
    ("samples", "disk_used INTEGER"),
    ("samples", "disk_total INTEGER"),
    ("samples", "host_uptime_s INTEGER"),
    ("samples", "tap_rx_packets INTEGER"),
    ("samples", "tap_rx_bytes INTEGER"),
    ("samples", "tap_rx_dropped INTEGER"),
    ("samples", "tap_rx_errors INTEGER"),
    ("samples", "tap_tx_packets INTEGER"),
    ("samples", "tap_tx_bytes INTEGER"),
    ("samples", "tap_tx_dropped INTEGER"),
    ("samples", "tap_tx_errors INTEGER"),
    ("requests", "latency_buckets TEXT"),
    ("samples", "power_watts REAL"),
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
    /// None: unknown, or recorded before power was.
    power_watts: Option<f64>,
}

/// One device port at one point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevicePoint {
    at: i64,
    device: String,
    port: String,
    status: String,
    counters: [i64; 5],
}

impl DevicePoint {
    /// Writes the point as `Master.getDeviceSeries` answers it.
    pub fn write(&self, mut out: history_capnp::device_point::Builder<'_>) {
        out.set_at(self.at);
        out.set_device(&self.device);
        let mut port = out.init_port();
        port.set_name(&self.port);
        port.set_status(&self.status);
        let [speed, in_octets, out_octets, in_errors, out_errors] = self.counters.map(unsigned);
        port.set_speed_mbps(speed);
        port.set_in_octets(in_octets);
        port.set_out_octets(out_octets);
        port.set_in_errors(in_errors);
        port.set_out_errors(out_errors);
    }
}

/// One VM's flow to one destination at one point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlowPoint {
    at: i64,
    worker: String,
    vm: String,
    flow: FlowSample,
}

impl FlowPoint {
    /// Writes the point as `Master.getFlowSeries` answers it.
    pub fn write(&self, mut out: history_capnp::flow_point::Builder<'_>) {
        out.set_at(self.at);
        out.set_worker(&self.worker);
        out.set_vm(&self.vm);
        self.flow.write(out.init_flow());
    }
}

/// One VM's proxied requests at one point, summed over paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestPoint {
    at: i64,
    requests: i64,
    client_errors: i64,
    server_errors: i64,
    latency_ms_sum: i64,
    /// Count per latency bound, comma-separated; empty: none recorded.
    latency_buckets: String,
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
        let counts: Vec<u64> = self
            .latency_buckets
            .split(',')
            .filter_map(|count| count.parse().ok())
            .collect();
        let mut buckets = out.init_latency_buckets(u32::try_from(counts.len()).unwrap_or(u32::MAX));
        for (at, value) in (0..).zip(&counts) {
            buckets.set(at, *value);
        }
    }
}

/// A generation made current in a scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenerationRow {
    scope: String,
    generation: i64,
    revision: String,
    path: String,
    at: i64,
}

/// One incident as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncidentRow {
    id: i64,
    opened_at: i64,
    resolved_at: Option<i64>,
    incident: Incident,
}

impl IncidentRow {
    /// The incident, to carry on watching an open one.
    #[must_use]
    pub fn into_incident(self) -> Incident {
        self.incident
    }

    #[must_use]
    pub fn incident(&self) -> &Incident {
        &self.incident
    }

    #[must_use]
    pub fn opened_at(&self) -> i64 {
        self.opened_at
    }

    /// Writes the row as `Master.getIncidents` answers it, without the
    /// directory's part (on-call, runbooks).
    pub fn write(&self, mut out: history_capnp::incident::Builder<'_>) {
        let subject = self.incident.subject();
        out.set_id(self.id);
        out.set_opened_at(self.opened_at);
        out.set_resolved_at(self.resolved_at.unwrap_or_default());
        out.set_cause(self.incident.cause());
        out.set_worker(subject.worker());
        out.set_vm(subject.vm());
        out.set_service(subject.service());
        out.set_owner(self.incident.owner());
    }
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
    /// The scope, `project/environment`.
    #[must_use]
    pub fn scope(&self) -> &str {
        &self.scope
    }

    /// Writes the row as `Master.getGenerations` answers it.
    pub fn write(&self, mut out: history_capnp::generation_record::Builder<'_>) {
        out.set_generation(unsigned(self.generation));
        out.set_scope(self.scope.as_str());
        out.set_revision(self.revision.as_str());
        out.set_path(self.path.as_str());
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
        #[allow(clippy::cast_possible_truncation)]
        out.set_power_watts(self.power_watts.map_or(-1.0, |watts| watts as f32));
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

/// Counts as `1,2,3`, for a TEXT column.
fn joined(counts: &[u64]) -> String {
    let mut out = String::with_capacity(counts.len() * 4);
    for (index, count) in counts.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        // Why `write!`: no String per count.
        let _ = write!(out, "{count}");
    }
    out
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
        for (table, column) in COLUMNS {
            let name = column.split_whitespace().next().unwrap_or(column);
            let present: Option<i64> =
                sqlx::query_scalar("SELECT 1 FROM pragma_table_info(?) WHERE name = ?")
                    .bind(table)
                    .bind(name)
                    .fetch_optional(&pool)
                    .await
                    .map_err(store_error)?;
            if present.is_none() {
                sqlx::query(&format!("ALTER TABLE {table} ADD COLUMN {column}"))
                    .execute(&pool)
                    .await
                    .map_err(store_error)?;
            }
        }
        Ok(Self { pool, tiers })
    }

    /// Keeps the flows `vm` opened in `tier`'s `bucket`.
    async fn record_flows(
        &self,
        tier: &Tier,
        worker: &str,
        vm: &VmSample,
        (bucket, now): (i64, i64),
    ) -> Result<(), StoreError> {
        for flow in vm.flows() {
            sqlx::query(
                "INSERT OR REPLACE INTO flows
                   (tier, worker, vm, destination, port, protocol, bucket, at, peer,
                    bytes_out, bytes_in, packets_out, packets_in, opened, connections)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(int(tier.resolution_secs()))
            .bind(worker)
            .bind(vm.key())
            .bind(flow.destination())
            .bind(i64::from(flow.port()))
            .bind(flow.protocol())
            .bind(bucket)
            .bind(now)
            .bind(flow.peer())
            .bind(int(flow.bytes_out()))
            .bind(int(flow.bytes_in()))
            .bind(int(flow.packets_out()))
            .bind(int(flow.packets_in()))
            .bind(int(flow.opened()))
            .bind(i64::from(flow.connections()))
            .execute(&self.pool)
            .await
            .map_err(store_error)?;
        }
        Ok(())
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
            let mut query = sqlx::query(
                "INSERT OR REPLACE INTO samples
                   (tier, scope, worker, vm, bucket, at, status, uptime_s, cpu_ms, rss_bytes,
                    net_rx, net_tx, disk_read, disk_write,
                    tap_rx_packets, tap_rx_bytes, tap_rx_dropped, tap_rx_errors,
                    tap_tx_packets, tap_tx_bytes, tap_tx_dropped, tap_tx_errors)
                 VALUES (?, 'vm', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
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
            .bind(int(vm.disk_write()));
            for counter in vm.tap().counters() {
                query = query.bind(int(counter));
            }
            query.execute(&self.pool).await.map_err(store_error)?;
            if !vm.requests().is_empty() {
                let totals = vm.request_totals();
                sqlx::query(
                    "INSERT OR REPLACE INTO requests
                       (tier, worker, vm, bucket, at, requests, client_errors, server_errors,
                        latency_ms_sum, latency_buckets)
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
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
                .bind(joined(totals.buckets()))
                .execute(&self.pool)
                .await
                .map_err(store_error)?;
            }
            self.record_flows(tier, worker, vm, (bucket, now)).await?;
            // Why only calls and spans by key: paths are many and only
            // their total has a series.
            let keyed = vm
                .requests()
                .iter()
                .filter(|path| path.path().contains(" <- "))
                .chain(vm.spans());
            for entry in keyed {
                sqlx::query(
                    "INSERT OR REPLACE INTO request_keys
                       (tier, worker, vm, key, bucket, at, requests, client_errors,
                        server_errors, latency_ms_sum, latency_buckets)
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(int(tier.resolution_secs()))
                .bind(worker)
                .bind(vm.key())
                .bind(entry.path())
                .bind(bucket)
                .bind(now)
                .bind(int(entry.requests()))
                .bind(int(entry.client_errors()))
                .bind(int(entry.server_errors()))
                .bind(int(entry.latency_ms_sum()))
                .bind(joined(entry.buckets()))
                .execute(&self.pool)
                .await
                .map_err(store_error)?;
            }
        }
        Ok(())
    }

    /// Keeps `service` on `worker` at `now` in every tier (the last sample
    /// of a bucket wins).
    ///
    /// # Errors
    ///
    /// When `SQLite` fails.
    pub async fn record_service(
        &self,
        worker: &str,
        service: &ServiceSample,
        now: i64,
    ) -> Result<(), StoreError> {
        for tier in &self.tiers {
            let bucket = now - now.rem_euclid(int(tier.resolution_secs()));
            let mut query = sqlx::query(
                "INSERT OR REPLACE INTO services
                   (tier, worker, vm, service, bucket, at, generation, revision, state,
                    cpu_ns, memory_bytes, memory_peak, io_read, io_write, ip_in_bytes,
                    ip_out_bytes, ip_in_packets, ip_out_packets, tasks,
                    restarts, result, exit_status, oom_kills)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(int(tier.resolution_secs()))
            .bind(worker)
            .bind(service.vm())
            .bind(service.name())
            .bind(bucket)
            .bind(now)
            .bind(int(service.generation()))
            .bind(service.revision())
            .bind(service.state());
            for counter in service.counters() {
                query = query.bind(int(counter));
            }
            query
                .bind(i64::from(service.restarts()))
                .bind(service.result())
                .bind(service.exit_status())
                .bind(i64::from(service.oom_kills()))
                .execute(&self.pool)
                .await
                .map_err(store_error)?;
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
                   (tier, scope, worker, vm, bucket, at, mem_total, mem_available, load1, cpus,
                    cpu_busy, disk_used, disk_total, host_uptime_s, power_watts)
                 VALUES (?, 'host', ?, '', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(int(tier.resolution_secs()))
            .bind(worker)
            .bind(bucket)
            .bind(now)
            .bind(int(host.mem_total()))
            .bind(int(host.mem_available()))
            .bind(f64::from(host.load1()))
            .bind(i64::from(host.cpus()))
            .bind(f64::from(host.cpu_busy()))
            .bind(int(host.disk_used()))
            .bind(int(host.disk_total()))
            .bind(int(host.uptime_s()))
            .bind(host.power_watts().map(f64::from))
            .execute(&self.pool)
            .await
            .map_err(store_error)?;
        }
        Ok(())
    }

    /// Keeps generation `generation` of `scope` becoming current.
    ///
    /// # Errors
    ///
    /// When `SQLite` fails.
    pub async fn record_generation(
        &self,
        scope: &str,
        generation: u64,
        revision: &str,
        path: &str,
        now: i64,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT OR REPLACE INTO published (scope, generation, revision, path, at)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(scope)
        .bind(int(generation))
        .bind(revision)
        .bind(path)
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

    /// Opens `incident`.
    ///
    /// # Errors
    ///
    /// When `SQLite` fails.
    pub async fn open_incident(&self, incident: &Incident) -> Result<(), StoreError> {
        let subject = incident.subject();
        sqlx::query(
            "INSERT INTO incidents (opened_at, cause, worker, vm, service, owner)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(incident.opened_at())
        .bind(incident.cause())
        .bind(subject.worker())
        .bind(subject.vm())
        .bind(subject.service())
        .bind(incident.owner())
        .execute(&self.pool)
        .await
        .map_err(store_error)?;
        Ok(())
    }

    /// Resolves the open incident about `subject` at `at`.
    ///
    /// # Errors
    ///
    /// When `SQLite` fails.
    pub async fn resolve_incident(&self, subject: &Subject, at: i64) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE incidents SET resolved_at = ?
             WHERE worker = ? AND vm = ? AND service = ? AND resolved_at IS NULL",
        )
        .bind(at)
        .bind(subject.worker())
        .bind(subject.vm())
        .bind(subject.service())
        .execute(&self.pool)
        .await
        .map_err(store_error)?;
        Ok(())
    }

    /// Open incidents only, or every one opened since `since`; newest first.
    ///
    /// # Errors
    ///
    /// When `SQLite` fails.
    pub async fn incidents(
        &self,
        open_only: bool,
        since: i64,
    ) -> Result<Vec<IncidentRow>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, opened_at, resolved_at, cause, worker, vm, service, owner
             FROM incidents
             WHERE (? AND resolved_at IS NULL) OR (NOT ? AND opened_at >= ?)
             ORDER BY opened_at DESC, id DESC LIMIT 1000",
        )
        .bind(open_only)
        .bind(open_only)
        .bind(since)
        .fetch_all(&self.pool)
        .await
        .map_err(store_error)?;
        rows.iter()
            .map(|row| {
                let text = |column: &str| -> Result<String, StoreError> {
                    row.try_get(column).map_err(store_error)
                };
                Ok(IncidentRow {
                    id: row.try_get("id").map_err(store_error)?,
                    opened_at: row.try_get("opened_at").map_err(store_error)?,
                    resolved_at: row.try_get("resolved_at").map_err(store_error)?,
                    incident: Incident::new(
                        Subject::new(&text("worker")?, &text("vm")?, &text("service")?),
                        (text("cause")?, text("owner")?),
                        row.try_get("opened_at").map_err(store_error)?,
                    ),
                })
            })
            .collect()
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
            removed += sqlx::query("DELETE FROM device_ports WHERE tier = ? AND at < ?")
                .bind(int(tier.resolution_secs()))
                .bind(now - int(tier.keep_secs()))
                .execute(&self.pool)
                .await
                .map_err(store_error)?
                .rows_affected();
            removed += sqlx::query("DELETE FROM flows WHERE tier = ? AND at < ?")
                .bind(int(tier.resolution_secs()))
                .bind(now - int(tier.keep_secs()))
                .execute(&self.pool)
                .await
                .map_err(store_error)?
                .rows_affected();
            removed += sqlx::query("DELETE FROM request_keys WHERE tier = ? AND at < ?")
                .bind(int(tier.resolution_secs()))
                .bind(now - int(tier.keep_secs()))
                .execute(&self.pool)
                .await
                .map_err(store_error)?
                .rows_affected();
            removed += sqlx::query("DELETE FROM services WHERE tier = ? AND at < ?")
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
        (worker, vm, key): (&str, &str, &str),
        since: i64,
        now: i64,
    ) -> Result<Vec<RequestPoint>, StoreError> {
        // Why two queries: an empty key reads the VM's totals.
        let query = if key.is_empty() {
            sqlx::query(
                "SELECT at, requests, client_errors, server_errors, latency_ms_sum,
                        latency_buckets
                 FROM requests WHERE tier = ? AND worker = ? AND vm = ? AND at >= ?
                 ORDER BY bucket",
            )
        } else {
            sqlx::query(
                "SELECT at, requests, client_errors, server_errors, latency_ms_sum,
                        latency_buckets
                 FROM request_keys
                 WHERE tier = ? AND worker = ? AND vm = ? AND at >= ? AND key = ?
                 ORDER BY bucket",
            )
        };
        let rows = query
            .bind(self.tier_for(since, now))
            .bind(worker)
            .bind(vm)
            .bind(since)
            .bind(key)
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
                    latency_buckets: row
                        .try_get::<Option<String>, _>("latency_buckets")
                        .map_err(store_error)?
                        .unwrap_or_default(),
                })
            })
            .collect()
    }

    /// Keeps one round of device polls in every tier, at each device's poll
    /// time (the last of a bucket wins).
    ///
    /// # Errors
    ///
    /// When `SQLite` fails.
    pub async fn record_devices(&self, devices: &[Device]) -> Result<(), StoreError> {
        for tier in &self.tiers {
            for device in devices {
                let now = device.polled_at();
                let bucket = now - now.rem_euclid(int(tier.resolution_secs()));
                for port in device.ports() {
                    sqlx::query(
                        "INSERT OR REPLACE INTO device_ports
                           (tier, device, port, bucket, at, status, speed_mbps, in_octets,
                            out_octets, in_errors, out_errors)
                         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                    )
                    .bind(int(tier.resolution_secs()))
                    .bind(device.name())
                    .bind(port.name())
                    .bind(bucket)
                    .bind(now)
                    .bind(port.status())
                    .bind(int(port.speed_mbps()))
                    .bind(int(port.in_octets()))
                    .bind(int(port.out_octets()))
                    .bind(int(port.in_errors()))
                    .bind(int(port.out_errors()))
                    .execute(&self.pool)
                    .await
                    .map_err(store_error)?;
                }
            }
        }
        Ok(())
    }

    /// Every device port point since `since`, oldest first.
    ///
    /// # Errors
    ///
    /// When `SQLite` fails.
    pub async fn device_series(
        &self,
        since: i64,
        now: i64,
    ) -> Result<Vec<DevicePoint>, StoreError> {
        let rows = sqlx::query(
            "SELECT at, device, port, status, speed_mbps, in_octets, out_octets, in_errors,
                    out_errors
             FROM device_ports WHERE tier = ? AND at >= ?
             ORDER BY bucket, device, port",
        )
        .bind(self.tier_for(since, now))
        .bind(since)
        .fetch_all(&self.pool)
        .await
        .map_err(store_error)?;
        rows.iter()
            .map(|row| {
                let number = |column: &str| -> Result<i64, StoreError> {
                    row.try_get(column).map_err(store_error)
                };
                Ok(DevicePoint {
                    at: number("at")?,
                    device: row.try_get("device").map_err(store_error)?,
                    port: row.try_get("port").map_err(store_error)?,
                    status: row.try_get("status").map_err(store_error)?,
                    counters: [
                        number("speed_mbps")?,
                        number("in_octets")?,
                        number("out_octets")?,
                        number("in_errors")?,
                        number("out_errors")?,
                    ],
                })
            })
            .collect()
    }

    /// Every flow point since `since`, oldest first.
    ///
    /// # Errors
    ///
    /// When `SQLite` fails.
    pub async fn flow_series(&self, since: i64, now: i64) -> Result<Vec<FlowPoint>, StoreError> {
        let rows = sqlx::query(
            "SELECT at, worker, vm, destination, port, protocol, peer, bytes_out, bytes_in,
                    packets_out, packets_in, opened, connections
             FROM flows WHERE tier = ? AND at >= ?
             ORDER BY bucket, worker, vm, destination, port",
        )
        .bind(self.tier_for(since, now))
        .bind(since)
        .fetch_all(&self.pool)
        .await
        .map_err(store_error)?;
        rows.iter()
            .map(|row| {
                let number = |column: &str| -> Result<u64, StoreError> {
                    Ok(unsigned(row.try_get(column).map_err(store_error)?))
                };
                Ok(FlowPoint {
                    at: row.try_get("at").map_err(store_error)?,
                    worker: row.try_get("worker").map_err(store_error)?,
                    vm: row.try_get("vm").map_err(store_error)?,
                    flow: FlowSample::new(
                        (
                            row.try_get("destination").map_err(store_error)?,
                            u16::try_from(number("port")?).unwrap_or(0),
                            row.try_get("protocol").map_err(store_error)?,
                            row.try_get("peer").map_err(store_error)?,
                        ),
                        [
                            number("bytes_out")?,
                            number("bytes_in")?,
                            number("packets_out")?,
                            number("packets_in")?,
                            number("opened")?,
                        ],
                        u32::try_from(number("connections")?).unwrap_or(u32::MAX),
                    ),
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
            "SELECT at, mem_total, mem_available, load1, cpus, power_watts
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
                    power_watts: row.try_get("power_watts").map_err(store_error)?,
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
            "SELECT scope, generation, revision, path, at FROM published
             ORDER BY at DESC, scope, generation DESC LIMIT ?",
        )
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(store_error)?;
        rows.iter()
            .map(|row| {
                Ok(GenerationRow {
                    scope: row.try_get("scope").map_err(store_error)?,
                    generation: row.try_get("generation").map_err(store_error)?,
                    revision: row.try_get("revision").map_err(store_error)?,
                    path: row.try_get("path").map_err(store_error)?,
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
            .record_generation("shop/dev", 1, "abc", "/nix/store/r", 10)
            .await
            .unwrap();
        store
            .record_event("vm_failed", "w1", Some("all"), Some(1), Some("exited"), 20)
            .await
            .unwrap();
        let generations = store.generations(10).await.unwrap();
        assert_eq!(generations[0].scope(), "shop/dev");
        let events = store.events(0, 10).await.unwrap();
        assert_eq!(events[0].kind(), "vm_failed");
        assert_eq!(events[0].vm(), Some("all"));
    }
}
