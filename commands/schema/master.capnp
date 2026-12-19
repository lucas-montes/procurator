@0x9663f4dd604afd36;

using Common = import "common.capnp";
using WorkerModule = import "worker.capnp";
using History = import "history.capnp";

interface Master(BackendConfig) {
  # CD platform publishes new commits and desired cluster state
  publishState @0 (
    commit :Text,
    generation :UInt64,
    intentHash :Text,
    vmSpecs :List(Common.VmSpec(BackendConfig))
  ) -> (result :Common.Result(Common.Empty, Text));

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
}
