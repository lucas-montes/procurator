use capnp::message::Builder;
use commands::common_capnp::{
    UnitState as WireUnit, VmState as WireVm, heartbeat, labels, registration,
};

use super::super::super::super::Model;
use super::super::super::super::resolve::tests::PYTHON_SERVER;
use super::super::super::{Cluster, Worker};
use super::super::Applied;
use super::super::Status;
use super::super::tests::apply;
use super::ReportError;

fn set_hello(mut labels: labels::Builder<'_>) {
    labels.set_project("python-server");
    labels.set_environment("dev");
    labels.set_vm("hello");
}

/// A heartbeat from worker-1: `hello` running with its unit in `unit`, plus
/// a VM from an older spec without labels.
fn heartbeat(unit: WireUnit) -> Builder<capnp::message::HeapAllocator> {
    let mut message = Builder::new_default();
    let mut beat = message.init_root::<heartbeat::Builder<'_>>();
    beat.set_worker_id("worker-1");
    beat.set_inventory_version(3);
    let mut vms = beat.init_vms(2);
    let mut hello = vms.reborrow().get(0);
    hello.set_id("hello.dev.python-server");
    set_hello(hello.reborrow().init_labels());
    hello.set_state(WireVm::Running);
    let mut units = hello.init_units(1);
    units.reborrow().get(0).set_service("hello");
    units.get(0).set_state(unit);
    let mut old = vms.get(1);
    old.set_id("legacy");
    old.set_state(WireVm::Running);
    message
}

/// The plan for the example fully applied on worker-1, given `status`.
fn plan_with(status: &Status<'_>) -> String {
    let models = [Model::parse(PYTHON_SERVER).unwrap()];
    let workers = super::super::super::tests::workers();
    let cluster = Cluster::new(&models, &workers).unwrap();
    let mut ledger = Applied::new();
    apply(&mut ledger, "worker-1", &models[0]);
    cluster.plan(&ledger, status).to_string()
}

#[test]
fn a_heartbeat_reads_into_the_status_the_plan_uses() {
    let active = heartbeat(WireUnit::Active);
    let mut status = Status::new();
    let reader = active
        .get_root_as_reader::<heartbeat::Reader<'_>>()
        .unwrap();
    assert_eq!(status.read(reader).unwrap(), "worker-1");
    // The unlabelled VM is not the plan's, so it is no orphan.
    assert_eq!(plan_with(&status), "");

    let inactive = heartbeat(WireUnit::Inactive);
    let mut status = Status::new();
    status
        .read(
            inactive
                .get_root_as_reader::<heartbeat::Reader<'_>>()
                .unwrap(),
        )
        .unwrap();
    assert_eq!(
        plan_with(&status),
        "worker-1: start hello.dev.python-server/hello (unit not active)\n"
    );
}

#[test]
fn a_heartbeat_without_the_vm_reports_it_missing() {
    let mut message = Builder::new_default();
    let mut beat = message.init_root::<heartbeat::Builder<'_>>();
    beat.set_worker_id("worker-1");
    beat.init_vms(0);
    let mut status = Status::new();
    status
        .read(
            message
                .get_root_as_reader::<heartbeat::Reader<'_>>()
                .unwrap(),
        )
        .unwrap();
    assert_eq!(
        plan_with(&status),
        "worker-1: create vm hello.dev.python-server (missing on the worker)\n"
    );
}

#[test]
fn bad_heartbeats_are_refused() {
    let mut message = Builder::new_default();
    message
        .init_root::<heartbeat::Builder<'_>>()
        .set_worker_id(" ");
    let mut status = Status::new();
    assert!(matches!(
        status.read(
            message
                .get_root_as_reader::<heartbeat::Reader<'_>>()
                .unwrap()
        ),
        Err(ReportError::BlankWorker)
    ));

    let mut message = Builder::new_default();
    let mut beat = message.init_root::<heartbeat::Builder<'_>>();
    beat.set_worker_id("worker-1");
    let vm = beat.init_vms(1).get(0);
    vm.init_labels().set_project("python-server");
    let mut status = Status::new();
    assert!(matches!(
        status.read(
            message
                .get_root_as_reader::<heartbeat::Reader<'_>>()
                .unwrap()
        ),
        Err(ReportError::PartialLabels)
    ));
}

#[test]
fn a_registration_reads_into_a_worker_with_its_ceiling() {
    let mut message = Builder::new_default();
    let mut registration = message.init_root::<registration::Builder<'_>>();
    registration.set_worker_id("worker-1");
    let mut capacity = registration.reborrow().init_capacity();
    capacity.set_cpus(16);
    capacity.set_memory_mi_b(65536);
    let mut ceiling = registration.init_ceiling();
    ceiling.set_cpus(4);
    ceiling.set_memory_mi_b(4096);
    let worker = Worker::read(
        message
            .get_root_as_reader::<registration::Reader<'_>>()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(worker.id, "worker-1");
    assert_eq!(worker.ceiling.cpus, 4);
    assert_eq!(worker.ceiling.memory_mib, 4096);

    let mut message = Builder::new_default();
    message.init_root::<registration::Builder<'_>>();
    assert!(matches!(
        Worker::read(
            message
                .get_root_as_reader::<registration::Reader<'_>>()
                .unwrap()
        ),
        Err(ReportError::BlankWorker)
    ));
}
