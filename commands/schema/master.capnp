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
  getRequestSeries @7 (workerId :Text, vmId :Text, since :Int64) -> (result :Common.Result(History.RequestSeries, Text));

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
