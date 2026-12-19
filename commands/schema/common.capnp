@0x9663f4dd604afe36;

struct Empty {}

struct Result(Ok, Err) {
  union {
    ok @0 :Ok;
    err @1 :Err;
  }
}

struct VmSpec(BackendConfig) {
  spec @0 :BackendConfig;
  # Stable logical identity for pull reconciliation (plan T09). Publishers
  # must set a non-empty id; the control plane rejects blank ids loudly.
  # Absent (pre-T09 data) reads as "".
  id @1 :Text;
  # Explicit target worker for v1 placement. The control plane rejects
  # targets outside its declared inventory. Absent reads as "".
  targetWorker @2 :Text;
  # What the worker's ingress routes to this VM (format 2 releases): a
  # request whose Host is `<host>.<ingress domain>` goes to `port` on the
  # VM, counted for `service`. Absent: no routes.
  routes @3 :List(Route);
  # Schema 3 (context/specs/deployment-schema.md). Empty in older specs.
  placement @4 :Placement;
  services @5 :List(Service);
  # Identity only: attached to every metric, event and log line.
  labels @6 :Labels;
}

# One ingress route: the host before the worker's ingress domain
# (`<service>.<environment>.<system>`), the service, its HTTP port.
struct Route {
  host @0 :Text;
  service @1 :Text;
  port @2 :UInt16;
}

# Running VM observed on a worker
struct RunningVm {
  id @0 :Text;
  contentHash @1 :Text;             # Hash of running image
  status @2 :Text;                  # "running", "stopping", "failed", "restarting"
  uptime @3 :UInt64;                # Seconds
  metrics @4 :VmMetrics;
  ip @5 :Text;                      # Guest IP on the worker's bridge
  health @6 :List(ServiceHealth);   # Each checked service, as last reported
  requests @7 :List(EndpointStats); # Through the worker's proxy
}

struct VmMetrics {
  cpuUsage @0 :Float32;             # 0.0 - 1.0 (as fraction of available)
  memoryUsage @1 :UInt64;           # Bytes
  networkRxBytes @2 :UInt64;
  networkTxBytes @3 :UInt64;
  # Cumulative since the VM started: the reader derives rates.
  cpuMs @4 :UInt64;                 # CPU time of the VMM process
  diskReadBytes @5 :UInt64;
  diskWriteBytes @6 :UInt64;
}

struct WorkerMetrics {
  availableCpu @0 :Float32;
  availableMemory @1 :UInt64;
  diskUsage @2 :UInt64;
  uptime @3 :UInt64;
  memTotal @4 :UInt64;              # Bytes, /proc/meminfo
  memAvailable @5 :UInt64;
  load1 @6 :Float32;                # One-minute load average
  cpus @7 :UInt32;                  # Online CPUs
}

struct WorkerStatus {
  id @0 :Text;
  healthy @1 :Bool;                 # Last heartbeat within threshold?
  generation @2 :UInt64;            # Highest generation worker has seen
  runningVms @3 :UInt32;            # Count of running VMs
  availableResources @4 :Resources;
  metrics @5 :WorkerMetrics;
  upToDate @6 :Bool;                # Runs exactly the active generation's VMs?
}

struct VmStatus {
  id @0 :Text;
  workerId @1 :Text;                # Where it should/is running
  desiredHash @2 :Text;             # Master's desired image hash
  observedHash @3 :Text;            # Worker's observed image hash
  status @4 :Text;                  # "pending", "running", "stopping", "failed", "drifted"
  drifted @5 :Bool;                 # desiredHash != observedHash?
  metrics @6 :VmMetrics;
  ip @7 :Text;
  uptime @8 :UInt64;                # Seconds, as last reported
  desired @9 :Bool;                 # Does the active generation want it here?
  health @10 :List(ServiceHealth);
  requests @11 :List(EndpointStats);
}

struct Generation {
  number @0 :UInt64;
  commit @1 :Text;
  intentHash @2 :Text;
  timestamp @3 :UInt64;             # Unix seconds
  isActive @4 :Bool;
}

struct Resources {
  cpu @0 :Float32;
  memoryBytes @1 :UInt64;
}

struct Assignment(BackendConfig) {
  generation @0 :UInt64;        # Current master generation
  desiredVms @1 :List(VmSpec(BackendConfig));  # Full specs for this worker's VMs
}

struct ClusterStatus {
  activeGeneration @0 :UInt64;
  activeCommit @1 :Text;
  convergencePercent @2 :UInt32;    # % of desired state realized
  workers @3 :List(WorkerStatus);
  # Every VM a worker should run ("pending" until reported) or reports.
  vms @4 :List(VmStatus);
  activeIntent @5 :Text;            # The deployment file of the generation
  repo @6 :Text;                    # The repo whose CI run deployed it
  run @7 :Int64;                    # That CI run; 0 when not from the CI
}

# One service's health check, run inside the guest (nix/lib/system/vm.nix)
# and reported over the guest channel.
struct ServiceHealth {
  service @0 :Text;
  status @1 :Text;                  # "passing", "retrying" (failed fewer
                                    # than `retries` times) or "failing"
  failures @2 :UInt32;              # Consecutive failed checks
  checkedAt @3 :Int64;              # Unix seconds, the guest's clock
  output @4 :Text;                  # The check's last output (truncated)
}

# Requests the worker's proxy forwarded to one VM path, cumulative since
# the worker started: the reader derives rates.
struct EndpointStats {
  path @0 :Text;                    # Without the query; "other" past the cap
  requests @1 :UInt64;
  clientErrors @2 :UInt64;          # 4xx
  serverErrors @3 :UInt64;          # 5xx and upstream failures
  latencyMsSum @4 :UInt64;
  latencyMsMax @5 :UInt64;
}

# One line of a VM's journal, as the worker keeps it.
struct LogEntry {
  seq @0 :UInt64;                   # The worker's order; resume after it
  at @1 :Int64;                     # Unix microseconds, the guest's clock
  unit @2 :Text;                    # systemd unit, or the syslog identifier
  priority @3 :UInt8;               # 0 emerg .. 7 debug
  message @4 :Text;
}

# ---------------------------------------------------------------------------
# Schema 3: the commands the control plane calls on a worker's registered
# capability, and what workers report. Spec:
# context/specs/deployment-schema.md, "Worker commands".

enum PlacementStrategy {
  static @0;
}

struct Placement {
  strategy @0 :PlacementStrategy;
  worker @1 :Text;
}

# A VM's identity; its cluster key is `<vm>.<environment>.<project>`.
# No generation or commit: the control plane resolves those.
struct Labels {
  project @0 :Text;
  environment @1 :Text;
  vm @2 :Text;
}

# One service: a systemd unit `<name>.service` in the VM.
struct Service {
  name @0 :Text;
  package @1 :Text;                 # store path
  command @2 :List(Text);           # argv, with the ${config} token
  config @3 :Text;                  # store path; empty: none
  reloadSignal @4 :Text;            # SIGHUP, SIGUSR1, SIGUSR2; empty: restart
  secrets @5 :List(Text);           # credential names, never values
  ports @6 :List(Port);
  health @7 :Endpoint;              # unset: none
  metrics @8 :Endpoint;             # unset: none
}

struct Port {
  name @0 :Text;
  number @1 :UInt16;
}

# An HTTP endpoint on one of the service's ports, resolved to its number.
struct Endpoint {
  port @0 :UInt16;
  path @1 :Text;
}

# One self-contained, idempotent command, carrying its target state.
struct Command(BackendConfig) {
  union {
    createVm @0 :VmSpec(BackendConfig);
    deleteVm @1 :Labels;
    resizeVm @2 :Resize;
    startService @3 :ServiceCommand;
    restartService @4 :ServiceCommand;
    reloadService @5 :ReloadCommand;
    updateService @6 :UpdateCommand;
    stopService @7 :ServiceRef;
  }
}

struct Resize {
  vm @0 :Labels;
  cpus @1 :UInt32;
  memoryMiB @2 :UInt64;
}

# Start or restart: the whole service, as it should run.
struct ServiceCommand {
  vm @0 :Labels;
  service @1 :Service;
}

# Swap the config link to `config`, then send `signal`.
struct ReloadCommand {
  vm @0 :Labels;
  service @1 :Text;
  config @2 :Text;
  signal @3 :Text;
}

# In place, no restart: the ingress and the prober follow.
struct UpdateCommand {
  vm @0 :Labels;
  service @1 :Text;
  ports @2 :List(Port);
  routes @3 :List(Route);
  health @4 :Endpoint;              # unset: none
  metrics @5 :Endpoint;             # unset: none
}

struct ServiceRef {
  vm @0 :Labels;
  service @1 :Text;
}

struct CommandResult {
  union {
    applied @0 :Void;
    failed @1 :Text;                # the error
    busy @2 :Void;                  # retry later; nothing was done
  }
}

# Sent by a worker on every connect, with its `Worker` capability.
struct Registration {
  workerId @0 :Text;
  capacity @1 :Capacity;            # the host
  ceiling @2 :Capacity;             # the most one VM can grow to live
}

struct Capacity {
  cpus @0 :UInt32;
  memoryMiB @1 :UInt64;
}

# What runs now, every heartbeat interval.
struct Heartbeat {
  workerId @0 :Text;
  vms @1 :List(VmRuntime);
  inventoryVersion @2 :UInt64;      # changes whenever `inventory()` would
}

enum VmState {
  running @0;
  failed @1;
}

enum UnitState {
  active @0;                        # activating and reloading included
  inactive @1;
  failed @2;
}

struct VmRuntime {
  id @0 :Text;                      # the worker's key for the VM
  labels @1 :Labels;                # unset for VMs from older specs
  state @2 :VmState;
  units @3 :List(UnitRuntime);
}

struct UnitRuntime {
  service @0 :Text;
  state @1 :UnitState;
}

# Slow-changing facts, pulled by the control plane.
struct Inventory {
  version @0 :UInt64;
  vms @1 :List(VmNetwork);
}

struct VmNetwork {
  id @0 :Text;
  labels @1 :Labels;
  tap @2 :Text;
  mac @3 :Text;
  ip @4 :Text;
  bridge @5 :Text;
}

# Samples taken after `since`, oldest first, pulled by the control plane.
struct MetricsBatch {
  samples @0 :List(MetricsSample);
  next @1 :UInt64;                  # the `since` to pass next time
  dropped @2 :Bool;                 # samples after `since` were evicted
}

struct MetricsSample {
  seq @0 :UInt64;
  at @1 :Int64;                     # Unix seconds
  host @2 :WorkerMetrics;
  vms @3 :List(VmSample);
}

struct VmSample {
  id @0 :Text;
  labels @1 :Labels;
  metrics @2 :VmMetrics;
  health @3 :List(ServiceHealth);
  requests @4 :List(EndpointStats);
}
