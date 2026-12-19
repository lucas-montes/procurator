//! What the worker saw happen to its VMs and services between two samples:
//! startup timings, health results, unit states and events. The executor,
//! the prober and the collector share one [`Observer`] on the worker's
//! `LocalSet`; the collector writes it out as samples.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use commands::common_capnp::UnitState;

use super::buffer::{Batch, SampleBuffer};
use super::health::ServiceHealth;
use crate::hardware::Hardware;
use crate::metrics::CpuTimes;

/// Longest health check output kept.
const MAX_OUTPUT: usize = 256;

/// Unix seconds now.
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |now| i64::try_from(now.as_secs()).unwrap_or(i64::MAX))
}

/// Milliseconds since `since`.
fn millis(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// How long the last `createVm` of a VM took, by phase.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Startup {
    download_ms: u64,
    fetched_paths: u32,
    boot_ms: u64,
    ready_ms: u64,
}

impl Startup {
    pub fn new(download_ms: u64, fetched_paths: u32, boot_ms: u64, ready_ms: u64) -> Self {
        Self {
            download_ms,
            fetched_paths,
            boot_ms,
            ready_ms,
        }
    }

    pub fn download_ms(self) -> u64 {
        self.download_ms
    }

    pub fn fetched_paths(self) -> u32 {
        self.fetched_paths
    }

    pub fn boot_ms(self) -> u64 {
        self.boot_ms
    }

    pub fn ready_ms(self) -> u64 {
        self.ready_ms
    }
}

/// One event, as the sample carries it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerEvent {
    at: i64,
    kind: &'static str,
    vm: String,
    service: String,
    detail: String,
}

impl WorkerEvent {
    pub fn at(&self) -> i64 {
        self.at
    }

    pub fn kind(&self) -> &'static str {
        self.kind
    }

    pub fn vm(&self) -> &str {
        &self.vm
    }

    pub fn service(&self) -> &str {
        &self.service
    }

    pub fn detail(&self) -> &str {
        &self.detail
    }
}

/// One service's health checks since it last started.
#[derive(Debug)]
struct Probe {
    started: Instant,
    /// Empty until the first check.
    status: &'static str,
    failures: u32,
    checked_at: i64,
    output: String,
    first_pass_ms: u64,
}

impl Probe {
    fn new() -> Self {
        Self {
            started: Instant::now(),
            status: "",
            failures: 0,
            checked_at: 0,
            output: String::new(),
            first_pass_ms: 0,
        }
    }
}

/// What the last sample saw of a unit.
#[derive(Debug, Clone, Copy)]
struct Unit {
    state: UnitState,
    restarts: u32,
    oom_kills: u32,
}

/// What a unit looks like now, for [`Observer::unit`].
#[derive(Debug, Clone, Copy)]
pub struct UnitNow<'a> {
    state: UnitState,
    restarts: u32,
    /// systemd's `Result`.
    result: &'a str,
    exit_status: i32,
}

impl<'a> UnitNow<'a> {
    pub fn new(state: UnitState, restarts: u32, result: &'a str, exit_status: i32) -> Self {
        Self {
            state,
            restarts,
            result,
            exit_status,
        }
    }
}

/// Per VM, then per service.
#[derive(Debug, Default)]
struct PerVm<T>(HashMap<String, HashMap<String, T>>);

impl<T> PerVm<T> {
    fn get_mut(&mut self, vm: &str, service: &str) -> Option<&mut T> {
        self.0.get_mut(vm)?.get_mut(service)
    }

    /// `vm`'s services, made empty when it has none yet.
    fn services(&mut self, vm: &str) -> &mut HashMap<String, T> {
        if !self.0.contains_key(vm) {
            self.0.insert(vm.to_owned(), HashMap::new());
        }
        self.0.get_mut(vm).expect("inserted above")
    }

    fn insert(&mut self, vm: &str, service: &str, value: T) -> &mut T {
        let services = self.services(vm);
        if services.contains_key(service) {
            let slot = services.get_mut(service).expect("checked above");
            *slot = value;
            slot
        } else {
            services.entry(service.to_owned()).or_insert(value)
        }
    }

    fn get_or_insert_with(&mut self, vm: &str, service: &str, make: impl FnOnce() -> T) -> &mut T {
        let services = self.services(vm);
        if services.contains_key(service) {
            services.get_mut(service).expect("checked above")
        } else {
            services.entry(service.to_owned()).or_insert_with(make)
        }
    }

    fn remove_vm(&mut self, vm: &str) {
        self.0.remove(vm);
    }

    fn remove(&mut self, vm: &str, service: &str) {
        if let Some(services) = self.0.get_mut(vm) {
            services.remove(service);
        }
    }

    fn of(&self, vm: &str) -> impl Iterator<Item = (&String, &T)> {
        self.0.get(vm).into_iter().flat_map(HashMap::iter)
    }
}

#[derive(Debug)]
struct Inner {
    events: Vec<WorkerEvent>,
    startups: HashMap<String, Startup>,
    probes: PerVm<Probe>,
    units: PerVm<Unit>,
    scraped: PerVm<Instant>,
    cpu: Option<CpuTimes>,
    buffer: SampleBuffer,
    /// The host's hardware, as last read by the collector.
    hardware: Hardware,
    /// RAPL's last energy reading and when it was taken.
    energy: Option<(u64, Instant)>,
}

/// Shared by the executor, the prober and the collector.
#[derive(Debug, Clone)]
pub struct Observer {
    inner: Rc<RefCell<Inner>>,
}

impl Observer {
    /// Keeps up to `buffer_bytes` of samples.
    pub fn new(buffer_bytes: usize) -> Self {
        Self {
            inner: Rc::new(RefCell::new(Inner {
                events: Vec::new(),
                startups: HashMap::new(),
                probes: PerVm(HashMap::new()),
                units: PerVm(HashMap::new()),
                scraped: PerVm(HashMap::new()),
                cpu: None,
                buffer: SampleBuffer::new(buffer_bytes),
                hardware: Hardware::default(),
                energy: None,
            })),
        }
    }

    /// Records `kind` for `vm` (and `service`, when not empty).
    pub fn event(&self, kind: &'static str, vm: &str, service: &str, detail: String) {
        self.inner.borrow_mut().events.push(WorkerEvent {
            at: now(),
            kind,
            vm: vm.to_owned(),
            service: service.to_owned(),
            detail,
        });
    }

    /// The events since the last call.
    pub fn take_events(&self) -> Vec<WorkerEvent> {
        std::mem::take(&mut self.inner.borrow_mut().events)
    }

    /// `vm` was just created, taking `startup`.
    pub fn created(&self, vm: &str, startup: Startup) {
        self.inner
            .borrow_mut()
            .startups
            .insert(vm.to_owned(), startup);
    }

    pub fn startup(&self, vm: &str) -> Option<Startup> {
        self.inner.borrow().startups.get(vm).copied()
    }

    /// `service` of `vm` was (re)started by a command: its health and first
    /// pass are measured again from now.
    pub fn service_started(&self, vm: &str, service: &str) {
        self.inner
            .borrow_mut()
            .probes
            .insert(vm, service, Probe::new());
    }

    /// `service` of `vm` was stopped: nothing about it is kept.
    pub fn service_stopped(&self, vm: &str, service: &str) {
        let mut inner = self.inner.borrow_mut();
        inner.probes.remove(vm, service);
        inner.units.remove(vm, service);
        inner.scraped.remove(vm, service);
    }

    /// `vm` was deleted: nothing about it is kept.
    pub fn forget(&self, vm: &str) {
        let mut inner = self.inner.borrow_mut();
        inner.startups.remove(vm);
        inner.probes.remove_vm(vm);
        inner.units.remove_vm(vm);
        inner.scraped.remove_vm(vm);
    }

    /// One health check of `service`: `Ok` or `Err` with its output. It is
    /// `retrying` until `retries` checks in a row failed, then `failing`;
    /// a change to passing or failing is an event.
    pub fn probed(&self, vm: &str, service: &str, result: Result<String, String>, retries: u32) {
        let mut inner = self.inner.borrow_mut();
        let probe = inner.probes.get_or_insert_with(vm, service, Probe::new);
        let before = probe.status;
        let (passed, mut output) = match result {
            Ok(output) => (true, output),
            Err(output) => (false, output),
        };
        if output.len() > MAX_OUTPUT {
            let mut end = MAX_OUTPUT;
            while !output.is_char_boundary(end) {
                end -= 1;
            }
            output.truncate(end);
        }
        probe.checked_at = now();
        probe.output = output;
        if passed {
            probe.failures = 0;
            probe.status = "passing";
            if probe.first_pass_ms == 0 {
                probe.first_pass_ms = millis(probe.started).max(1);
            }
        } else {
            probe.failures = probe.failures.saturating_add(1);
            probe.status = if probe.failures < retries {
                "retrying"
            } else {
                "failing"
            };
        }
        let after = probe.status;
        let detail = if passed {
            String::new()
        } else {
            probe.output.clone()
        };
        if before != after && (after == "passing" || after == "failing") {
            inner.events.push(WorkerEvent {
                at: now(),
                kind: if passed {
                    "health_passing"
                } else {
                    "health_failing"
                },
                vm: vm.to_owned(),
                service: service.to_owned(),
                detail,
            });
        }
    }

    /// The last check of each checked service of `vm`.
    pub fn health(&self, vm: &str) -> Vec<ServiceHealth> {
        self.inner
            .borrow()
            .probes
            .of(vm)
            .filter(|(_, probe)| !probe.status.is_empty())
            .map(|(service, probe)| {
                ServiceHealth::new(
                    service.clone(),
                    probe.status,
                    probe.failures,
                    probe.checked_at,
                    probe.output.clone(),
                    probe.first_pass_ms,
                )
            })
            .collect()
    }

    /// Compares `unit` with what the last sample saw and records what
    /// changed: started, restarted, crashed, OOM-killed. Answers the OOM
    /// kills seen since the VM was created.
    pub fn unit(&self, vm: &str, service: &str, unit: UnitNow<'_>) -> u32 {
        let mut inner = self.inner.borrow_mut();
        let seen = inner.units.get_mut(vm, service).copied();
        let mut kinds: Vec<&'static str> = Vec::new();
        let died = unit.result != "success" && !unit.result.is_empty();
        let restarted = seen.is_some_and(|seen| unit.restarts > seen.restarts);
        let failed_now = unit.state == UnitState::Failed
            && seen.is_none_or(|seen| seen.state != UnitState::Failed);
        if restarted {
            kinds.push("service_restarted");
        } else if unit.state == UnitState::Active
            && seen.is_none_or(|seen| seen.state != UnitState::Active)
        {
            kinds.push("service_started");
        }
        let crashed = (restarted && died) || failed_now;
        if crashed {
            kinds.push("service_crashed");
        }
        let oom = crashed && unit.result == "oom-kill";
        if oom {
            kinds.push("service_oom_killed");
        }
        let oom_kills = seen.map_or(0, |seen| seen.oom_kills) + u32::from(oom);
        inner.units.insert(
            vm,
            service,
            Unit {
                state: unit.state,
                restarts: unit.restarts,
                oom_kills,
            },
        );
        for kind in kinds {
            let detail = if crashed && kind != "service_started" {
                format!("result {}, exit status {}", unit.result, unit.exit_status)
            } else {
                String::new()
            };
            inner.events.push(WorkerEvent {
                at: now(),
                kind,
                vm: vm.to_owned(),
                service: service.to_owned(),
                detail,
            });
        }
        oom_kills
    }

    /// Whether the app metrics of `service` are due (none scraped within
    /// `every`); when they are, counts this as the scrape.
    pub fn scrape_due(&self, vm: &str, service: &str, every: std::time::Duration) -> bool {
        let mut inner = self.inner.borrow_mut();
        let now = Instant::now();
        let last = inner.scraped.get_or_insert_with(vm, service, || now);
        if *last != now && last.elapsed() < every {
            return false;
        }
        *last = now;
        true
    }

    /// The host's busy fraction since the last call (0 on the first).
    pub fn cpu_busy(&self, now: CpuTimes) -> f32 {
        let mut inner = self.inner.borrow_mut();
        let busy = inner.cpu.map_or(0.0, |earlier| now.busy_since(earlier));
        inner.cpu = Some(now);
        busy
    }

    /// Keeps the hardware the collector read.
    pub fn set_hardware(&self, hardware: Hardware) {
        self.inner.borrow_mut().hardware = hardware;
    }

    /// Calls `with` on the hardware last read.
    pub fn with_hardware<T>(&self, with: impl FnOnce(&Hardware) -> T) -> T {
        with(&self.inner.borrow().hardware)
    }

    /// Watts since the last RAPL reading `energy_uj` (wrapping at
    /// `range_uj`); none on the first.
    pub fn watts(&self, energy_uj: u64, range_uj: u64) -> Option<f32> {
        let now = Instant::now();
        let mut inner = self.inner.borrow_mut();
        let watts = inner.energy.and_then(|(before, at)| {
            let used = if energy_uj >= before {
                energy_uj - before
            } else {
                range_uj.saturating_sub(before) + energy_uj
            };
            let seconds = now.duration_since(at).as_secs_f64();
            // Why the casts: watts for display.
            #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
            (seconds > 0.0).then(|| (used as f64 / 1e6 / seconds) as f32)
        });
        inner.energy = Some((energy_uj, now));
        watts
    }

    /// The seq the next sample must carry.
    pub fn next_seq(&self) -> u64 {
        self.inner.borrow().buffer.next_seq()
    }

    /// Keeps one serialized sample.
    pub fn push(&self, sample: Vec<u8>) {
        self.inner.borrow_mut().buffer.push(sample);
    }

    /// Hands `read` the newest sample, if any.
    pub fn with_latest<R>(&self, read: impl FnOnce(Option<&[u8]>) -> R) -> R {
        read(self.inner.borrow().buffer.latest())
    }

    /// Hands `read` the samples after `since`.
    pub fn with_samples<R>(&self, since: u64, read: impl FnOnce(Batch<'_>) -> R) -> R {
        read(self.inner.borrow().buffer.since(since))
    }
}
