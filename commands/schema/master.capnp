@0x9663f4dd604afd36;

using Common = import "common.capnp";
using WorkerModule = import "worker.capnp";
using History = import "history.capnp";

interface Master(BackendConfig) {
  # Publish a deployment file (schema 3) by its store path: the control
  # plane realises it from the cache, checks it against every other scope
  # and the workers, and makes it the next generation of its scope's profile.
  # Republishing the current path changes nothing.
  publish @0 (storePath :Text) -> (result :Common.Result(Published, Text));

  # CLI gets cluster status
  getClusterStatus @1 () -> (status :Common.ClusterStatus);

  # CLI gets worker capability
  getWorker @2 (workerId :Text) -> (worker :WorkerModule.Worker);

  # Readers (repohub, the CLI) get history from the metrics module. Each
  # answers err when the control plane keeps no history ([metrics] unset).
  # Published generations, newest first.
  getGenerations @3 (limit :UInt32) -> (result :Common.Result(History.Generations, Text));
  # Changes since `since` (unix seconds), oldest first.
  getEvents @4 (since :Int64, limit :UInt32) -> (result :Common.Result(History.Events, Text));
  # A worker's host from `since` to now.
  getWorkerSeries @5 (workerId :Text, since :Int64) -> (result :Common.Result(History.HostSeries, Text));
  # A VM from `since` to now.
  getVmSeries @6 (workerId :Text, vmId :Text, since :Int64) -> (result :Common.Result(History.VmSeries, Text));
  # A VM's proxied requests from `since` to now.
  getRequestSeries @7 (workerId :Text, vmId :Text, since :Int64, key :Text) -> (result :Common.Result(History.RequestSeries, Text));

  # Schema 3 (context/specs/deployment-schema.md, "Worker commands"): a
  # worker registers on every connect, handing over its capability, which
  # the control plane keeps as the worker's session until the connection
  # drops or it registers again.
  register @8 (registration :Common.Registration, worker :WorkerModule.Worker(BackendConfig))
      -> (result :Common.Result(Common.Empty, Text));
  # What runs now. The reply is liveness for the worker.
  heartbeat @9 (heartbeat :Common.Heartbeat) -> (result :Common.Result(Common.Empty, Text));

  # A scope's generations, oldest first, as its profile keeps them.
  listGenerations @10 (project :Text, environment :Text)
      -> (result :Common.Result(List(GenerationInfo), Text));
  # One generation's deployment file.
  getDeployment @11 (project :Text, environment :Text, generation :UInt64)
      -> (result :Common.Result(DeploymentFile, Text));
  # What changes from generation `from` to `to`, one line per change.
  getDiff @12 (project :Text, environment :Text, from :UInt64, to :UInt64)
      -> (result :Common.Result(Text, Text));
  # The steps publishing `storePath` would take now, without publishing it.
  getPlan @13 (storePath :Text) -> (result :Common.Result(Text, Text));
  # Make an earlier generation the scope's current one again.
  rollback @14 (project :Text, environment :Text, generation :UInt64)
      -> (result :Common.Result(Published, Text));
  # The scope, generation and revision that first deployed a store path
  # (the path a deployment file names, or the store path that holds it).
  getLabel @15 (storePath :Text) -> (result :Common.Result(Label, Text));

  # The directory (context/specs/directory.md): users, groups, on-call and
  # runbooks, as platform config declares them. Empty when none is set.
  getDirectory @16 () -> (directory :Directory);

  # What is published and where it runs: scopes with their VMs and
  # services, the machines, and the VMs missing or orphaned.
  getTopology @17 () -> (topology :Topology);
  # One request's spans from every connected worker, oldest first.
  getTrace @18 (traceId :Text) -> (result :Common.Result(List(Common.Span), Text));
  # Every VM's flows since a unix time, oldest first; each flow once, from
  # the worker running its source VM (needs `[metrics]`).
  getFlowSeries @19 (since :Int64) -> (result :Common.Result(History.FlowSeries, Text));
  # Every device port's counters since a unix time, oldest first (needs
  # `[metrics]`).
  getDeviceSeries @20 (since :Int64) -> (result :Common.Result(History.DeviceSeries, Text));
  # Incidents: open ones only, or every one opened since `since`,
  # newest first. Needs `[metrics]`.
  getIncidents @21 (openOnly :Bool, since :Int64) -> (result :Common.Result(History.Incidents, Text));

  # Operator commands. Each answers what it did, or why not.
  # Stops (or allows again) placing VMs on a worker; VMs already there stay.
  cordon @22 (workerId :Text, cordoned :Bool) -> (result :Common.Result(Text, Text));
  # Cordons the worker and names the VMs still on it: static placement
  # pins them, so they move by changing their deployment files.
  drain @23 (workerId :Text) -> (result :Common.Result(Text, Text));
  # Pauses (or resumes) every VM of a scope where it runs.
  pauseScope @24 (project :Text, environment :Text, paused :Bool) -> (result :Common.Result(Text, Text));
  # Restarts one service as its current file declares it.
  restartService @25 (project :Text, environment :Text, vm :Text, service :Text)
      -> (result :Common.Result(Text, Text));
  # Deletes a VM from its worker; the reconciler creates it again.
  recreateVm @26 (project :Text, environment :Text, vm :Text) -> (result :Common.Result(Text, Text));
  # Where the service with route host `host` runs: its worker and that
  # worker's registered ingress (a worker forwarding a call to another).
  locate @27 (host :Text) -> (result :Common.Result(Location, Text));
}

# Where a called service runs.
struct Location {
  worker @0 :Text;
  ingress @1 :Text;                 # host:port other workers reach its ingress at
}

# What a publish or rollback made current.
struct Published {
  project @0 :Text;
  environment @1 :Text;
  generation @2 :UInt64;
  changed @3 :Bool;                 # false: it already was current
}

# One generation of a scope's profile.
struct GenerationInfo {
  number @0 :UInt64;
  storePath @1 :Text;               # The deployment file
  revision @2 :Text;
  current @3 :Bool;
  createdAt @4 :Int64;              # Unix seconds
}

struct DeploymentFile {
  generation @0 :UInt64;
  storePath @1 :Text;
  revision @2 :Text;
  file @3 :Text;                    # The schema 3 JSON
}

struct Label {
  project @0 :Text;
  environment @1 :Text;
  generation @2 :UInt64;
  revision @3 :Text;
}

# Users and groups, from platform config.
struct Directory {
  users @0 :List(User);
  groups @1 :List(Group);
}

struct User {
  id @0 :Text;
  name @1 :Text;
  contacts @2 :List(Contact);
}

# One way to reach a user: `kind` is email, phone, chat, …
struct Contact {
  kind @0 :Text;
  value @1 :Text;
}

struct Group {
  id @0 :Text;
  name @1 :Text;
  members @2 :List(Text);     # user ids declared on the group
  groups @3 :List(Text);      # ids of the groups nested in it
  everyone @4 :List(Text);    # members, nested groups' members included
  onCall @5 :List(Text);      # the on-call list as declared; empty: none
  rotationStart @6 :UInt64;   # Unix seconds; with shiftHours 0, unused
  shiftHours @7 :UInt64;      # 0: no rotation, everyone in onCall answers
  onCallNow @8 :List(Text);   # who answers at the time of the call
  runbooks @9 :List(Runbook);
}

struct Runbook {
  title @0 :Text;
  url @1 :Text;
}

# Published scopes and the machines they run on, from the current files,
# the workers' registrations, heartbeats and inventories, and the
# reconciler. Metrics are not in it: they stay in the series reads.
struct Topology {
  scopes @0 :List(ScopeNode);
  machines @1 :List(Machine);
  drift @2 :List(Drift);
  devices @3 :List(DeviceNode);   # routers and switches; none configured: empty
}

# A polled network device.
struct DeviceNode {
  name @0 :Text;
  address @1 :Text;
  state @2 :Text;       # up, unreachable or misconfigured
  error @3 :Text;
  descr @4 :Text;       # sysDescr: model and firmware
  sysName @5 :Text;
  polledAt @6 :Int64;
  ports @7 :List(Common.DevicePort);
}

struct ScopeNode {
  project @0 :Text;
  environment @1 :Text;
  generation @2 :UInt64;
  revision @3 :Text;
  storePath @4 :Text;
  vms @5 :List(VmNode);
}

struct VmNode {
  key @0 :Text;          # <vm>.<environment>.<project>
  worker @1 :Text;       # where its placement puts it
  cpus @2 :UInt32;
  memoryMiB @3 :UInt64;
  state @4 :Text;        # running, failed, or absent (not in the worker's heartbeat)
  network @5 :Common.VmNetwork;  # from the worker's inventory; empty until pulled
  services @6 :List(ServiceNode);
  # Connections it opened, each judged against what its services declare.
  flows @7 :List(FlowNode);
  # Its share of its machine's month; monthly < 0: not priced.
  cost @8 :CostNode;
}

# What a month costs, in `currency`: `fixed` (price, or purchase
# over lifetime, plus extras) and `power` (average watts over a month at the
# electricity price). For a VM, `share` of its machine's.
struct CostNode {
  monthly @0 :Float64 = -1;
  fixed @1 :Float64;
  power @2 :Float64;
  watts @3 :Float32 = -1;      # the machine's average; < 0: unknown
  share @4 :Float64;
  currency @5 :Text;
}

# One observed flow and its verdict: `declared` (a call through the ingress
# from a VM with declared calls, or an `external` fact's host and port),
# `platform` (DNS), or `undeclared`.
struct FlowNode {
  flow @0 :Common.FlowStats;
  verdict @1 :Text;
  external @2 :Text;      # the external system it matched, if any
}

struct ServiceNode {
  name @0 :Text;
  package @1 :Text;
  reload @2 :Text;       # restart, or the signal
  ports @3 :List(PortNode);
  routes @4 :List(RouteNode);
  health @5 :EndpointNode;   # empty port: none
  metrics @6 :EndpointNode;  # empty port: none
  healthState @7 :Text;      # the worker's last result; empty: not reported
  # Declared calls: host `<service>.<environment>.<project>` and port name.
  calls @8 :List(RouteNode);
  # Effective facts (D4), each with the layer it came from.
  facts @9 :List(FactNode);
  # The VM's tags, then the service's.
  tags @10 :List(Text);
}

# One effective fact: `owner`, `zone`, `protocol`, `auth`, `data` (classes,
# comma-separated) or `external` (`<name> <host>:<port>`, comma-separated);
# `source` is `cluster default`, `tag <name>`, `VM` or `service`.
struct FactNode {
  name @0 :Text;
  value @1 :Text;
  source @2 :Text;
}

struct PortNode {
  name @0 :Text;
  number @1 :UInt16;
}

struct RouteNode {
  host @0 :Text;
  port @1 :Text;
}

struct EndpointNode {
  port @0 :Text;
  path @1 :Text;
}

struct Machine {
  id @0 :Text;
  state @1 :Text;        # connected, disconnected (registered before), unseen
  capacity @2 :Common.Capacity;
  ceiling @3 :Common.Capacity;
  subnet @4 :Common.Subnet;
  vms @5 :List(Text);    # keys its last heartbeat reported
  hardware @6 :Common.Hardware;  # from its last inventory; empty until pulled
  cost @7 :CostNode;             # monthly < 0: not priced
}

struct Drift {
  worker @0 :Text;
  vm @1 :Text;
  kind @2 :Text;         # missing or orphan
}
