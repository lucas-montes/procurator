use serde_json::json;

use super::super::super::resolve::tests::{PYTHON_SERVER, example, with};
use super::super::super::{Model, VmId, VmIx};
use super::super::Cluster;
use super::super::tests::workers;
use super::{Applied, Status, UnitState, VmState};

const VM: &str = "hello.dev.python-server";
const SERVICE: &str = "hello.dev.python-server/hello";

/// Record every VM and service of `model` as applied on `worker`.
pub fn apply<'m>(applied: &mut Applied<'m>, worker: &'m str, model: &'m Model<'m>) {
    for (ix, vm) in model.vms.iter().enumerate() {
        applied.vm(worker, model, &vm.id).unwrap();
        for (_, service) in model.services_of(VmIx(ix)) {
            applied
                .service(worker, model, &vm.id, &service.name)
                .unwrap();
        }
    }
}

/// Report every VM of `model` running on `worker`, every unit active.
pub fn run<'m>(status: &mut Status<'m>, worker: &'m str, model: &'m Model<'m>) {
    for (ix, vm) in model.vms.iter().enumerate() {
        let id = model.vm_id(vm);
        status.vm(worker, id, VmState::Running);
        for (_, service) in model.services_of(VmIx(ix)) {
            status.unit(worker, id, &service.name, UnitState::Active);
        }
    }
}

/// `applied` fully applied and running on worker-1; the plan to `desired`.
fn plan(applied: &str, desired: &str) -> String {
    let old = Model::parse(applied).unwrap();
    let models = [Model::parse(desired).unwrap()];
    let workers = workers();
    let cluster = Cluster::new(&models, &workers).unwrap();
    let mut ledger = Applied::new();
    apply(&mut ledger, "worker-1", &old);
    let mut status = Status::new();
    run(&mut status, "worker-1", &old);
    cluster.plan(&ledger, &status).to_string()
}

fn from_example(desired: &str) -> String {
    plan(PYTHON_SERVER, desired)
}

#[test]
fn an_unchanged_cluster_needs_nothing() {
    assert_eq!(from_example(PYTHON_SERVER), "");
}

#[test]
fn meta_changes_update_in_place() {
    let update = format!("worker-1: update {SERVICE} (meta changed)\n");
    for json in [
        with("/vms/0/services/0/routes", json!([])),
        with("/vms/0/services/0/health/path", json!("/ready")),
        with(
            "/vms/0/services/0/metrics",
            json!({ "port": "http", "path": "/metrics" }),
        ),
        with("/vms/0/services/0/ports/0/port", json!(8001)),
    ] {
        assert_eq!(from_example(&json), update);
    }
}

#[test]
fn config_reloads_by_signal_or_restarts() {
    let config = "/nix/store/ffff-hello-config.json";
    assert_eq!(
        from_example(&with("/vms/0/services/0/config", json!(config))),
        format!("worker-1: reload {SERVICE} with SIGHUP (config changed)\n")
    );

    let restarting = with("/vms/0/services/0/reload", json!("restart"));
    let mut desired: serde_json::Value = serde_json::from_str(&restarting).unwrap();
    desired["vms"][0]["services"][0]["config"] = json!(config);
    assert_eq!(
        plan(&restarting, &desired.to_string()),
        format!("worker-1: restart {SERVICE} (config changed)\n")
    );
}

#[test]
fn secrets_and_code_restart() {
    assert_eq!(
        from_example(&with(
            "/vms/0/services/0/secrets",
            json!([{ "name": "token" }])
        )),
        format!("worker-1: restart {SERVICE} (secrets changed)\n")
    );
    assert_eq!(
        from_example(&with("/vms/0/services/0/command/1", json!("-c"))),
        format!("worker-1: restart {SERVICE} (code changed)\n")
    );
}

#[test]
fn services_start_and_stop() {
    let mut file = example();
    let mut api = file["vms"][0]["services"][0].clone();
    api["name"] = json!("api");
    api["ports"] = json!([{ "name": "http", "port": 9000 }]);
    api["routes"] = json!([{ "host": "api.dev.python-server", "port": "http" }]);
    file["vms"][0]["services"].as_array_mut().unwrap().push(api);
    let both = file.to_string();
    assert_eq!(
        from_example(&both),
        format!("worker-1: start {VM}/api (added)\n")
    );
    assert_eq!(
        plan(&both, PYTHON_SERVER),
        format!("worker-1: stop {VM}/api (removed)\n")
    );
}

#[test]
fn size_resizes_live_up_to_the_ceiling() {
    let mut file = example();
    file["vms"][0]["cpus"] = json!(2);
    file["vms"][0]["memoryMiB"] = json!(1024);
    assert_eq!(
        from_example(&file.to_string()),
        format!("worker-1: resize vm {VM} to 2 cpus, 1024 MiB (size changed)\n")
    );
    assert_eq!(
        from_example(&with("/vms/0/cpus", json!(8))),
        format!(
            "worker-1: delete vm {VM} (size past the hotplug ceiling)\n\
             worker-1: create vm {VM} (size past the hotplug ceiling)\n"
        )
    );
}

#[test]
fn boot_changes_replace_the_vm() {
    let replace = format!(
        "worker-1: delete vm {VM} (boot changed)\nworker-1: create vm {VM} (boot changed)\n"
    );
    for json in [
        with("/vms/0/kernel", json!("/nix/store/zzzz-linux/bzImage")),
        with("/vms/0/cmdline", json!("quiet")),
        with(
            "/vms/0/volumes",
            json!([{ "serial": "data", "sizeMiB": 1, "mount": "/d" }]),
        ),
    ] {
        assert_eq!(from_example(&json), replace);
    }
}

#[test]
fn a_move_creates_before_it_deletes() {
    assert_eq!(
        from_example(&with("/vms/0/placement/worker", json!("worker-2"))),
        format!("worker-2: create vm {VM} (moved)\nworker-1: delete vm {VM} (moved)\n")
    );
}

#[test]
fn vms_come_and_go() {
    let mut file = example();
    let mut other = file["vms"][0].clone();
    other["id"] = json!("other");
    other["services"][0]["name"] = json!("api");
    other["services"][0]["routes"] = json!([{ "host": "api.dev.python-server", "port": "http" }]);
    file["vms"].as_array_mut().unwrap().push(other);
    assert_eq!(
        from_example(&file.to_string()),
        "worker-1: create vm other.dev.python-server (added)\n"
    );
    assert_eq!(
        from_example(&with("/vms", json!([]))),
        format!("worker-1: delete vm {VM} (removed)\n")
    );
}

#[test]
fn mixed_changes_resize_then_act_per_service() {
    let mut file = example();
    file["vms"][0]["cpus"] = json!(2);
    file["vms"][0]["services"][0]["command"][1] = json!("-c");
    file["vms"][0]["services"][0]["health"]["path"] = json!("/ready");
    assert_eq!(
        from_example(&file.to_string()),
        format!(
            "worker-1: resize vm {VM} to 2 cpus, 512 MiB (size changed)\n\
             worker-1: restart {SERVICE} (code changed)\n\
             worker-1: update {SERVICE} (meta changed)\n"
        )
    );
}

/// Generation 1: two services. Generation 2 changes both. Only `hello`'s
/// reload was acknowledged, so only `api` still needs its restart.
#[test]
fn a_partly_applied_vm_finishes() {
    let mut file = example();
    let mut api = file["vms"][0]["services"][0].clone();
    api["name"] = json!("api");
    api["ports"] = json!([{ "name": "http", "port": 9000 }]);
    api["routes"] = json!([{ "host": "api.dev.python-server", "port": "http" }]);
    file["vms"][0]["services"].as_array_mut().unwrap().push(api);
    let first = file.to_string();
    file["vms"][0]["services"][0]["config"] = json!("/nix/store/ffff-hello-config.json");
    file["vms"][0]["services"][1]["command"][1] = json!("-c");
    let second = file.to_string();

    let gen1 = Model::parse(&first).unwrap();
    let models = [Model::parse(&second).unwrap()];
    let workers = workers();
    let cluster = Cluster::new(&models, &workers).unwrap();
    let mut ledger = Applied::new();
    apply(&mut ledger, "worker-1", &gen1);
    ledger
        .service("worker-1", &models[0], "hello", "hello")
        .unwrap();
    let mut status = Status::new();
    run(&mut status, "worker-1", &gen1);
    assert_eq!(
        cluster.plan(&ledger, &status).to_string(),
        format!("worker-1: restart {VM}/api (code changed)\n")
    );
}

/// The example applied on worker-1; `report` fills the status.
fn with_status(report: impl for<'m> FnOnce(&mut Status<'m>, &'m Model<'m>)) -> String {
    let model = Model::parse(PYTHON_SERVER).unwrap();
    let models = [Model::parse(PYTHON_SERVER).unwrap()];
    let workers = workers();
    let cluster = Cluster::new(&models, &workers).unwrap();
    let mut ledger = Applied::new();
    apply(&mut ledger, "worker-1", &model);
    let mut status = Status::new();
    report(&mut status, &model);
    cluster.plan(&ledger, &status).to_string()
}

#[test]
fn drift_is_repaired() {
    assert_eq!(
        with_status(|status, _| status.worker("worker-1")),
        format!("worker-1: create vm {VM} (missing on the worker)\n")
    );
    assert_eq!(
        with_status(|status, model| {
            status.vm("worker-1", model.vm_id(&model.vms[0]), VmState::Failed);
        }),
        format!("worker-1: delete vm {VM} (failed)\nworker-1: create vm {VM} (failed)\n")
    );
    for state in [Some(UnitState::Inactive), Some(UnitState::Failed), None] {
        let out = with_status(|status, model| {
            let id = model.vm_id(&model.vms[0]);
            status.vm("worker-1", id, VmState::Running);
            if let Some(state) = state {
                status.unit("worker-1", id, "hello", state);
            }
        });
        assert_eq!(
            out,
            format!("worker-1: start {SERVICE} (unit not active)\n")
        );
    }
}

#[test]
fn a_worker_without_status_gets_no_drift_steps() {
    assert_eq!(with_status(|_, _| {}), "");
}

#[test]
fn orphans_are_deleted() {
    let out = with_status(|status, model| {
        run(status, "worker-1", model);
        status.vm(
            "worker-2",
            VmId::new("old-project", "dev", "stray"),
            VmState::Running,
        );
    });
    assert_eq!(out, "worker-2: delete vm stray.dev.old-project (orphan)\n");
}
