@0xc4e1f2a7b3d95e01;

using Common = import "common.capnp";

# What the control plane's metrics module keeps (control_plane/src/metrics/),
# read through Master. Its own file so the module can become a service of
# its own later without touching the rest of the schema.
#
# Times are unix seconds. Counters are cumulative since the VM started: the
# reader derives rates from consecutive points. Optional numbers read 0 and
# optional texts read "" when absent.

# A generation the control plane published.
struct GenerationRecord {
  generation @0 :UInt64;
  scope @1 :Text;                   # <project>/<environment>
  revision @2 :Text;                # The revision the file was built from
  path @3 :Text;                    # The deployment file's store path
  at @4 :Int64;
}

# A change the control plane saw: worker_seen, vm_started, vm_failed,
# vm_recovered, vm_gone.
struct ClusterEvent {
  id @0 :Int64;
  at @1 :Int64;
  kind @2 :Text;
  worker @3 :Text;
  vm @4 :Text;
  generation @5 :UInt64;
  detail @6 :Text;
}

# A worker's host at one point.
struct HostPoint {
  at @0 :Int64;
  memTotal @1 :UInt64;              # Bytes
  memAvailable @2 :UInt64;
  load1 @3 :Float32;
  cpus @4 :UInt32;
  powerWatts @5 :Float32 = -1;     # negative: unknown
}

# A VM at one point.
struct VmPoint {
  at @0 :Int64;
  status @1 :Text;
  uptime @2 :UInt64;                # Seconds
  cpuMs @3 :UInt64;
  rssBytes @4 :UInt64;
  netRx @5 :UInt64;
  netTx @6 :UInt64;
  diskRead @7 :UInt64;
  diskWrite @8 :UInt64;
}

# Lists wrapped in structs: Result's parameters must be structs.
struct Generations {
  items @0 :List(GenerationRecord);
}

struct Events {
  items @0 :List(ClusterEvent);
}

struct HostSeries {
  points @0 :List(HostPoint);
}

struct VmSeries {
  points @0 :List(VmPoint);
}

# A VM's proxied requests at one point, summed over its paths; cumulative
# since the worker started.
struct RequestPoint {
  at @0 :Int64;
  requests @1 :UInt64;
  clientErrors @2 :UInt64;
  serverErrors @3 :UInt64;
  latencyMsSum @4 :UInt64;
  # Cumulative count per latency bound (`Common.EndpointStats`).
  latencyBuckets @5 :List(UInt64);
}

struct RequestSeries {
  points @0 :List(RequestPoint);
}

# One flow at one point (`Common.FlowStats`), cumulative but `connections`.
struct FlowPoint {
  at @0 :Int64;
  worker @1 :Text;
  vm @2 :Text;
  flow @3 :Common.FlowStats;
}

struct FlowSeries {
  points @0 :List(FlowPoint);
}

# One device port at one point.
struct DevicePoint {
  at @0 :Int64;
  device @1 :Text;
  port @2 :Common.DevicePort;
}

struct DeviceSeries {
  points @0 :List(DevicePoint);
}

# Something bad for longer than the control plane's threshold (plan T28).
struct Incident {
  id @0 :Int64;
  openedAt @1 :Int64;           # when it turned bad
  resolvedAt @2 :Int64;         # 0: still open
  cause @3 :Text;               # "vm failed", "vm missing", "health check failing: …"
  worker @4 :Text;
  vm @5 :Text;
  service @6 :Text;             # empty: the VM itself
  owner @7 :Text;               # directory group id from the facts; empty: none
  onCall @8 :List(Text);        # the owner's on-call at `openedAt` (user ids)
  runbooks @9 :List(Text);      # the owner's runbook URLs
}

struct Incidents {
  items @0 :List(Incident);
}
