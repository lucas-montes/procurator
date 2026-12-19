use capnp::any_pointer;
use capnp::message::{Builder, HeapAllocator, ReaderOptions};
use commands::ch_capnp::vm_config;
use commands::common_capnp::{command, labels, service};
use serde_json::json;

use super::super::super::super::Model;
use super::super::super::super::resolve::tests::{PYTHON_SERVER, with};
use super::super::super::Cluster;
use super::super::super::tests::workers;
use super::super::tests::{apply, run};
use super::super::{Applied, Status};

/// The commands of the plan from `applied` (running on worker-1; none when
/// `None`) to `desired`, each in its own message, as the control plane
/// writes them into requests.
fn encoded(applied: Option<&str>, desired: &str) -> Vec<Builder<HeapAllocator>> {
    let old = applied.map(|json| Model::parse(json).unwrap());
    let models = [Model::parse(desired).unwrap()];
    let workers = workers();
    let cluster = Cluster::new(&models, &workers).unwrap();
    let mut ledger = Applied::new();
    let mut status = Status::new();
    if let Some(old) = &old {
        apply(&mut ledger, "worker-1", old);
        run(&mut status, "worker-1", old);
    }
    cluster
        .plan(&ledger, &status)
        .steps()
        .iter()
        .map(|step| {
            assert_eq!(step.worker(), "worker-1");
            let mut message = Builder::new_default();
            step.encode(message.init_root()).unwrap();
            message
        })
        .collect()
}

/// The one command of the plan, read back through serialized bytes.
fn only(applied: Option<&str>, desired: &str) -> Vec<u8> {
    let messages = encoded(applied, desired);
    assert_eq!(messages.len(), 1, "expected one step");
    let mut bytes = Vec::new();
    capnp::serialize::write_message(&mut bytes, &messages[0]).unwrap();
    bytes
}

fn read(bytes: &[u8]) -> capnp::message::Reader<capnp::serialize::OwnedSegments> {
    capnp::serialize::read_message(bytes, ReaderOptions::new()).unwrap()
}

fn assert_hello(vm: labels::Reader<'_>) {
    assert_eq!(vm.get_project().unwrap(), "python-server");
    assert_eq!(vm.get_environment().unwrap(), "dev");
    assert_eq!(vm.get_vm().unwrap(), "hello");
}

fn assert_service(service: service::Reader<'_>, package: &str) {
    assert_eq!(service.get_name().unwrap(), "hello");
    assert_eq!(service.get_package().unwrap(), package);
    let command: Vec<&str> = service
        .get_command()
        .unwrap()
        .iter()
        .map(|arg| arg.unwrap().to_str().unwrap())
        .collect();
    assert_eq!(command[1..], ["--config", "${config}"]);
    assert_eq!(
        service.get_config().unwrap(),
        "/nix/store/eeee-hello-config.json"
    );
    assert_eq!(service.get_reload_signal().unwrap(), "SIGHUP");
    let ports = service.get_ports().unwrap();
    assert_eq!(ports.len(), 1);
    assert_eq!(ports.get(0).get_name().unwrap(), "http");
    assert_eq!(ports.get(0).get_number(), 8000);
    assert!(service.has_health());
    assert_eq!(service.get_health().unwrap().get_port(), 8000);
    assert_eq!(service.get_health().unwrap().get_path().unwrap(), "/health");
    assert!(!service.has_metrics());
}

#[test]
fn create_vm_carries_the_whole_vm() {
    let file = with(
        "/vms/0/volumes",
        json!([{ "serial": "data", "sizeMiB": 1024, "mount": "/var/lib/hello" }]),
    );
    let bytes = only(None, &file);
    let message = read(&bytes);
    let root: command::Reader<'_, any_pointer::Owned> = message.get_root().unwrap();
    let command::Which::CreateVm(spec) = root.which().unwrap() else {
        panic!("not createVm");
    };
    let spec = spec.unwrap();
    assert_eq!(spec.get_id().unwrap(), "hello.dev.python-server");
    assert_hello(spec.get_labels().unwrap());
    assert_eq!(
        spec.get_placement().unwrap().get_worker().unwrap(),
        "worker-1"
    );
    let routes = spec.get_routes().unwrap();
    assert_eq!(routes.len(), 1);
    assert_eq!(routes.get(0).get_host().unwrap(), "hello.dev.python-server");
    assert_eq!(routes.get(0).get_service().unwrap(), "hello");
    assert_eq!(routes.get(0).get_port(), 8000);
    let services = spec.get_services().unwrap();
    assert_eq!(services.len(), 1);
    assert_service(services.get(0), "/nix/store/dddd-hello-python-0.1.0");

    let config: vm_config::Reader<'_> = spec.get_spec().unwrap().get_as().unwrap();
    let payload = config.get_payload().unwrap();
    assert_eq!(
        payload.get_kernel().unwrap(),
        "/nix/store/aaaa-linux/bzImage"
    );
    assert_eq!(
        payload.get_initramfs().unwrap(),
        "/nix/store/bbbb-initrd/initrd"
    );
    assert!(
        payload
            .get_cmdline()
            .unwrap()
            .to_str()
            .unwrap()
            .contains("init=")
    );
    assert_eq!(config.get_cpus().unwrap().get_boot_vcpus(), 1);
    assert_eq!(config.get_memory().unwrap().get_size(), 512 * 1024 * 1024);
    let disks = config.get_disks().unwrap();
    assert_eq!(disks.len(), 1);
    let disk = disks.get(0);
    assert_eq!(disk.get_role().unwrap(), "volume");
    assert_eq!(disk.get_serial().unwrap(), "data");
    assert_eq!(disk.get_size_mi_b(), 1024);
    assert_eq!(disk.get_mount().unwrap(), "/var/lib/hello");
}

#[test]
fn delete_vm_names_the_vm() {
    let empty = with("/vms", json!([]));
    let bytes = only(Some(PYTHON_SERVER), &empty);
    let message = read(&bytes);
    let root: command::Reader<'_, any_pointer::Owned> = message.get_root().unwrap();
    let command::Which::DeleteVm(vm) = root.which().unwrap() else {
        panic!("not deleteVm");
    };
    assert_hello(vm.unwrap());
}

#[test]
fn resize_vm_carries_the_size() {
    let mut file: serde_json::Value = serde_json::from_str(PYTHON_SERVER).unwrap();
    file["vms"][0]["cpus"] = json!(2);
    file["vms"][0]["memoryMiB"] = json!(1024);
    let bytes = only(Some(PYTHON_SERVER), &file.to_string());
    let message = read(&bytes);
    let root: command::Reader<'_, any_pointer::Owned> = message.get_root().unwrap();
    let command::Which::ResizeVm(resize) = root.which().unwrap() else {
        panic!("not resizeVm");
    };
    let resize = resize.unwrap();
    assert_hello(resize.get_vm().unwrap());
    assert_eq!(resize.get_cpus(), 2);
    assert_eq!(resize.get_memory_mi_b(), 1024);
}

#[test]
fn start_and_restart_carry_the_whole_service() {
    // Started: applied without services is not possible, so start after a
    // unit is reported inactive.
    let models = [Model::parse(PYTHON_SERVER).unwrap()];
    let workers = workers();
    let cluster = Cluster::new(&models, &workers).unwrap();
    let mut ledger = Applied::new();
    apply(&mut ledger, "worker-1", &models[0]);
    let mut status = Status::new();
    status.vm(
        "worker-1",
        models[0].vm_id(&models[0].vms[0]),
        super::super::VmState::Running,
    );
    let plan = cluster.plan(&ledger, &status);
    let [step] = plan.steps() else {
        panic!("expected one step");
    };
    let mut message = Builder::new_default();
    step.encode(message.init_root()).unwrap();
    let root = message
        .get_root_as_reader::<command::Reader<'_, any_pointer::Owned>>()
        .unwrap();
    let command::Which::StartService(start) = root.which().unwrap() else {
        panic!("not startService");
    };
    let start = start.unwrap();
    assert_hello(start.get_vm().unwrap());
    assert_service(
        start.get_service().unwrap(),
        "/nix/store/dddd-hello-python-0.1.0",
    );

    let package = "/nix/store/ffff-hello-python-0.2.0";
    let mut file: serde_json::Value = serde_json::from_str(PYTHON_SERVER).unwrap();
    file["vms"][0]["services"][0]["package"] = json!(package);
    file["vms"][0]["services"][0]["command"][0] = json!(format!("{package}/bin/hello-python"));
    let bytes = only(Some(PYTHON_SERVER), &file.to_string());
    let message = read(&bytes);
    let root: command::Reader<'_, any_pointer::Owned> = message.get_root().unwrap();
    let command::Which::RestartService(restart) = root.which().unwrap() else {
        panic!("not restartService");
    };
    let restart = restart.unwrap();
    assert_hello(restart.get_vm().unwrap());
    assert_service(restart.get_service().unwrap(), package);
}

#[test]
fn reload_carries_the_config_and_signal() {
    let config = "/nix/store/ffff-hello-config.json";
    let bytes = only(
        Some(PYTHON_SERVER),
        &with("/vms/0/services/0/config", json!(config)),
    );
    let message = read(&bytes);
    let root: command::Reader<'_, any_pointer::Owned> = message.get_root().unwrap();
    let command::Which::ReloadService(reload) = root.which().unwrap() else {
        panic!("not reloadService");
    };
    let reload = reload.unwrap();
    assert_hello(reload.get_vm().unwrap());
    assert_eq!(reload.get_service().unwrap(), "hello");
    assert_eq!(reload.get_config().unwrap(), config);
    assert_eq!(reload.get_signal().unwrap(), "SIGHUP");
}

#[test]
fn update_carries_ports_routes_and_endpoints() {
    let bytes = only(
        Some(PYTHON_SERVER),
        &with(
            "/vms/0/services/0/metrics",
            json!({ "port": "http", "path": "/metrics" }),
        ),
    );
    let message = read(&bytes);
    let root: command::Reader<'_, any_pointer::Owned> = message.get_root().unwrap();
    let command::Which::UpdateService(update) = root.which().unwrap() else {
        panic!("not updateService");
    };
    let update = update.unwrap();
    assert_hello(update.get_vm().unwrap());
    assert_eq!(update.get_service().unwrap(), "hello");
    assert_eq!(update.get_ports().unwrap().get(0).get_number(), 8000);
    let routes = update.get_routes().unwrap();
    assert_eq!(routes.len(), 1);
    assert_eq!(routes.get(0).get_port(), 8000);
    assert_eq!(update.get_health().unwrap().get_path().unwrap(), "/health");
    assert_eq!(
        update.get_metrics().unwrap().get_path().unwrap(),
        "/metrics"
    );
}

#[test]
fn stop_names_the_service() {
    let mut both: serde_json::Value = serde_json::from_str(PYTHON_SERVER).unwrap();
    let mut api = both["vms"][0]["services"][0].clone();
    api["name"] = json!("api");
    api["ports"] = json!([{ "name": "http", "port": 9000 }]);
    api["routes"] = json!([{ "host": "api.dev.python-server", "port": "http" }]);
    both["vms"][0]["services"].as_array_mut().unwrap().push(api);
    let bytes = only(Some(&both.to_string()), PYTHON_SERVER);
    let message = read(&bytes);
    let root: command::Reader<'_, any_pointer::Owned> = message.get_root().unwrap();
    let command::Which::StopService(stop) = root.which().unwrap() else {
        panic!("not stopService");
    };
    let stop = stop.unwrap();
    assert_hello(stop.get_vm().unwrap());
    assert_eq!(stop.get_service().unwrap(), "api");
}
