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
  # The worker's key for the VM: `<vm>.<environment>.<project>` of its
  # labels. Names its directory and volumes.
  id @1 :Text;
  # What the worker's ingress routes to this VM: a request whose Host is
  # `<host>.<ingress domain>` goes to `port` on the VM, counted for
  # `service`.
  routes @2 :List(Route);
  placement @3 :Placement;
  services @4 :List(Service);
  # Identity only: attached to every metric, event and log line.
  labels @5 :Labels;
}

# One ingress route: the host before the worker's ingress domain
# (`<service>.<environment>.<system>`), the service, its HTTP port.
struct Route {
  host @0 :Text;
  service @1 :Text;
  port @2 :UInt16;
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
  cpuBusy @8 :Float32;              # Fraction of CPU time busy since the last sample
  diskTotal @9 :UInt64;             # Bytes of the state dir's filesystem; diskUsage: used
  # Watts, from RAPL's package energy or IPMI DCMI (`Hardware.power`);
  # negative: unknown.
  powerWatts @10 :Float32 = -1;
}

struct WorkerStatus {
  id @0 :Text;
  healthy @1 :Bool;                 # Last heartbeat within threshold?
  runningVms @2 :UInt32;            # Count of running VMs
  availableResources @3 :Resources;
  metrics @4 :WorkerMetrics;
  upToDate @5 :Bool;                # Runs exactly the active generation's VMs?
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
  services @12 :List(ServiceSample);
  tap @13 :TapCounters;
  startup @14 :Startup;
  # Span counters (`server <caller> -> <callee>`, `client <caller> -> <callee>`), as `requests`.
  spans @15 :List(EndpointStats);
  # Connections it opened, as `VmSample.flows`.
  flows @16 :List(FlowStats);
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

struct ClusterStatus {
  convergencePercent @0 :UInt32;    # % of desired state realized
  workers @1 :List(WorkerStatus);
  # Every VM a worker should run ("pending" until reported) or reports.
  vms @2 :List(VmStatus);
  # Every scope's current generation.
  deployments @3 :List(DeploymentStatus);
}

# A scope (project/environment) and its current generation.
struct DeploymentStatus {
  project @0 :Text;
  environment @1 :Text;
  generation @2 :UInt64;
  revision @3 :Text;
  storePath @4 :Text;              # The deployment file
  vms @5 :UInt32;
}

# One service's health check, by the worker's prober (`[health]` in its config).
struct ServiceHealth {
  service @0 :Text;
  status @1 :Text;                  # "passing", "retrying" (failed fewer
                                    # than `retries` times) or "failing"
  failures @2 :UInt32;              # Consecutive failed checks
  checkedAt @3 :Int64;              # Unix seconds, the guest's clock
  output @4 :Text;                  # The check's last output (truncated)
  firstPassMs @5 :UInt64;           # From the service's start to its first pass; 0: none yet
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
  # How many took at most each bound of `LATENCY_BOUNDS_MS` (worker
  # `guest/requests.rs`: 1 2 5 10 25 50 100 250 500 1000 2500 5000 10000 ms,
  # then any longer), cumulative per bucket, not across buckets. Empty from
  # an older worker.
  latencyBuckets @6 :List(UInt64);
}

# One request span an app logged (context/specs/request-spans.md).
struct Span {
  traceId @0 :Text;
  spanId @1 :Text;
  parentSpanId @2 :Text;           # empty: a root
  kind @3 :Text;                    # server or client
  service @4 :Text;                 # service.name
  peer @5 :Text;                    # peer.service, else server.address[:port]; empty: unknown
  method @6 :Text;
  route @7 :Text;
  status @8 :UInt16;                # 0: none
  errorType @9 :Text;
  durationMs @10 :UInt64;
  startUnixMs @11 :Int64;
  vm @12 :Text;                     # the VM key that logged it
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
  # What it may call through the worker's ingress: from its VM, a request
  # whose Host is `host` (or `<host>.<ingress domain>`) reaches that
  # service's `port`; any other host is refused.
  calls @9 :List(Call);
}

# A call to another service: its route host `<service>.<environment>.<project>`
# and the name of its port.
struct Call {
  host @0 :Text;
  port @1 :Text;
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
  calls @6 :List(Call);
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
  collectIntervalMs @3 :UInt64;     # how often it samples metrics
  subnet @4 :Subnet;                # where its VMs get their IPs; unset: none
  ingress @5 :Text;                 # host:port other workers reach its ingress at; empty: none
}

# The bridge its VMs' TAPs join and the pool their IPs are leased from.
struct Subnet {
  bridge @0 :Text;
  gateway @1 :Text;
  first @2 :Text;
  last @3 :Text;
  netmask @4 :Text;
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
  paused @2;                       # an operator paused it: the plan leaves it alone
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
  hardware @2 :Hardware;
}

# The host. Empty text: unknown.
struct Hardware {
  biosVendor @0 :Text;
  biosVersion @1 :Text;
  biosDate @2 :Text;
  cpuModel @3 :Text;
  cores @4 :UInt32;
  threads @5 :UInt32;
  nics @6 :List(Nic);
  disks @7 :List(Disk);
  power @8 :Text;                  # rapl, ipmi or unknown
}

struct Nic {
  name @0 :Text;
  mac @1 :Text;
  driver @2 :Text;
  firmware @3 :Text;
  speedMbps @4 :UInt32;            # 0: unknown or link down
  state @5 :Text;                  # operstate
  neighbor @6 :Text;               # LLDP: the neighbour's system name
  neighborPort @7 :Text;
}

struct Disk {
  name @0 :Text;
  model @1 :Text;
  sizeBytes @2 :UInt64;
  smart @3 :Text;                  # passed, failed or unknown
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
  events @4 :List(WorkerEvent);    # what happened since the previous sample
}

struct VmSample {
  id @0 :Text;
  labels @1 :Labels;
  metrics @2 :VmMetrics;
  health @3 :List(ServiceHealth);
  requests @4 :List(EndpointStats);
  uptime @5 :UInt64;                # Seconds since the VM started
  tap @6 :TapCounters;
  startup @7 :Startup;
  services @8 :List(ServiceSample);
  # Span counters from the VM's logs, keyed `server <caller> -> <callee>`
  # or `client <caller> -> <callee>` (`-` for an unknown caller or peer).
  spans @9 :List(EndpointStats);
  # Connections the VM opened, from the host's conntrack.
  flows @10 :List(FlowStats);
}

# The connections one VM opened to one destination, from conntrack
# (context/specs/request-spans.md, flows). Counters are cumulative since the
# worker started; `connections` is how many are open now.
struct FlowStats {
  destination @0 :Text;            # IPv4; 0.0.0.0 adds up destinations past 128 per VM
  port @1 :UInt16;
  protocol @2 :Text;               # tcp, udp, icmp, or the IP protocol number
  # What the worker knows the destination is: `vm:<id>` (a VM it runs),
  # `ingress` (its app ingress), or empty (the host, or outside).
  peer @3 :Text;
  bytesOut @4 :UInt64;             # VM to destination
  bytesIn @5 :UInt64;
  packetsOut @6 :UInt64;
  packetsIn @7 :UInt64;
  opened @8 :UInt64;               # connections seen
  connections @9 :UInt32;          # open now
}

# The VM's TAP as the host sees it, cumulative (/sys/class/net/<tap>/statistics):
# rx is what the VM sent, tx what it received.
struct TapCounters {
  rxPackets @0 :UInt64;
  rxBytes @1 :UInt64;
  rxDropped @2 :UInt64;
  rxErrors @3 :UInt64;
  txPackets @4 :UInt64;
  txBytes @5 :UInt64;
  txDropped @6 :UInt64;
  txErrors @7 :UInt64;
}

# How long the VM's last createVm took, by phase.
struct Startup {
  downloadMs @0 :UInt64;            # realising its store paths
  fetchedPaths @1 :UInt32;          # how many were missing; 0: all local
  bootMs @2 :UInt64;                # creation and boot, to the boot call returning
  readyMs @3 :UInt64;               # from boot to the guest's READY=1
}

# One service of a VM, from its unit in the guest's systemd. Counters are
# cumulative since the unit started; the reader derives rates.
struct ServiceSample {
  name @0 :Text;
  package @1 :Text;                 # store path: with config, resolves generation and revision
  config @2 :Text;                  # store path; empty: none
  state @3 :UnitState;
  cpuNs @4 :UInt64;
  memoryBytes @5 :UInt64;
  memoryPeak @6 :UInt64;
  ioReadBytes @7 :UInt64;
  ioWriteBytes @8 :UInt64;
  ipIngressBytes @9 :UInt64;
  ipEgressBytes @10 :UInt64;
  ipIngressPackets @11 :UInt64;
  ipEgressPackets @12 :UInt64;
  tasks @13 :UInt64;
  restarts @14 :UInt32;
  result @15 :Text;                 # systemd's Result: success, exit-code, oom-kill, …
  exitStatus @16 :Int32;            # the main process's last exit status
  oomKills @17 :UInt32;             # seen by this worker since the VM was created
  appMetrics @18 :Text;             # the app's last /metrics page (truncated); empty: none
  # Filled by the control plane from its label index; workers leave them empty.
  generation @19 :UInt64;          # 0: no kept generation names the package
  revision @20 :Text;
}

# Something that happened on a worker.
struct WorkerEvent {
  at @0 :Int64;                     # Unix seconds
  kind @1 :Text;                    # service_started, service_crashed, service_restarted,
                                    # service_oom_killed, service_reloaded, service_updated,
                                    # vm_resized, vm_created, vm_deleted, service_stopped,
                                    # health_passing, health_failing
  vm @2 :Text;                      # the VM's key
  service @3 :Text;                 # empty: the VM itself
  detail @4 :Text;
}

# One interface of a network device, from IF-MIB and LLDP-MIB.
# Octets and errors are the device's own cumulative counters.
struct DevicePort {
  index @0 :UInt32;              # ifIndex
  name @1 :Text;                 # ifName, else ifDescr
  descr @2 :Text;
  status @3 :Text;               # ifOperStatus: up, down, testing, …
  speedMbps @4 :UInt64;          # ifHighSpeed
  inOctets @5 :UInt64;
  outOctets @6 :UInt64;
  inErrors @7 :UInt64;
  outErrors @8 :UInt64;
  neighbor @9 :Text;             # LLDP: the neighbour's system name
  neighborPort @10 :Text;
}
