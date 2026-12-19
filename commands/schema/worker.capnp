@0x9663f4dd604afa36;

using Common = import "common.capnp";

# Interface for the worker process that runs on each node, manages VMs and reports status back to the master
interface Worker(BackendConfig) {
  read @0 () -> (data :Common.WorkerStatus);
  listVms @1 () -> (vms :List(Common.VmStatus));
  # Pause a running VM. Returns once the VM is fully paused.
  pauseVm @2 (id :Text) -> ();

  # Resume a previously paused VM. Returns once it runs again.
  resumeVm @3 (id :Text) -> ();

  # The VM's journal as the worker keeps it (its last `guest_log_bytes`):
  # up to `limit` entries after `after` (0: the oldest kept), oldest first.
  # `next` is the seq to pass as `after` next time; `dropped` is true when
  # entries after `after` were already evicted. `service`: only its unit's
  # lines; empty: all.
  readLogs @4 (id :Text, after :UInt64, limit :UInt32, service :Text)
      -> (entries :List(Common.LogEntry), next :UInt64, dropped :Bool);

  # Schema 3 (context/specs/deployment-schema.md, "Worker commands"). The
  # control plane calls these on the capability the worker registered.
  # Runs one command; the reply is its result.
  execute @5 (command :Common.Command(BackendConfig)) -> (result :Common.CommandResult);
  # Each VM's network identity.
  inventory @6 () -> (inventory :Common.Inventory);
  # The samples taken after `since` (0: the oldest kept).
  metrics @7 (since :UInt64) -> (batch :Common.MetricsBatch);
  # The kept spans of `traceId` from every VM here, oldest first.
  trace @8 (traceId :Text) -> (spans :List(Common.Span));

  # Operator commands (plan T32), through the control plane's
  # `getWorker`. Each answers what it did, or why not.
  # A cloud-hypervisor snapshot of the VM, paused for it; the reply names
  # the directory written under `backups_dir`.
  snapshotVm @9 (id :Text) -> (result :Common.Result(Text, Text));
  # A copy of the VM's volumes, paused for it; the reply names the directory.
  backupDisk @10 (id :Text) -> (result :Common.Result(Text, Text));
  # The packets on the VM's tap for `seconds` (at most 60), as pcap, cut at
  # `maxBytes` (at most 16 MiB).
  capture @11 (id :Text, seconds :UInt32, maxBytes :UInt32) -> (result :Common.Result(Data, Text));
  # Drops (block) or rate-limits (throttle, `rateKbytes` per second) the
  # VM's traffic with `peer` (an IPv4 address; empty: all of it) for
  # `seconds` (at most a day); nftables rules on its tap that expire on their own.
  filterFlow @12 (id :Text, peer :Text, action :FlowAction, rateKbytes :UInt32, seconds :UInt32)
      -> (result :Common.Result(Text, Text));
}

enum FlowAction {
  block @0;
  throttle @1;
}
