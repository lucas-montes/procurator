use std::borrow::Cow;

use serde_json::{Value, json};

use super::super::{Model, Placement, PortIx, Reload, ServiceIx, Signal, VmIx};
use super::ParseError;

/// The python-server example, as the Nix lib writes it.
pub const PYTHON_SERVER: &str = r#"{
  "version": 3,
  "project": "python-server",
  "environment": "dev",
  "revision": "3f1c2a9e0b7d4c5e6f708192a3b4c5d6e7f80912",
  "vms": [
    {
      "id": "hello",
      "placement": { "strategy": "static", "worker": "worker-1" },
      "cpus": 1,
      "memoryMiB": 512,
      "kernel": "/nix/store/aaaa-linux/bzImage",
      "initramfs": "/nix/store/bbbb-initrd/initrd",
      "cmdline": "console=ttyS0 init=/nix/store/cccc-procurator-base/init",
      "volumes": [],
      "services": [
        {
          "name": "hello",
          "package": "/nix/store/dddd-hello-python-0.1.0",
          "command": ["/nix/store/dddd-hello-python-0.1.0/bin/hello-python", "--config", "${config}"],
          "config": "/nix/store/eeee-hello-config.json",
          "reload": { "signal": "SIGHUP" },
          "secrets": [],
          "ports": [{ "name": "http", "port": 8000 }],
          "routes": [{ "host": "hello.dev.python-server", "port": "http" }],
          "health": { "port": "http", "path": "/health" }
        }
      ]
    }
  ]
}"#;

pub fn example() -> Value {
    serde_json::from_str(PYTHON_SERVER).unwrap()
}

/// The example with the value at JSON pointer `at` set: replaced, added
/// to its object, or pushed onto its array.
pub fn with(at: &str, value: Value) -> String {
    let mut file = example();
    if let Some(slot) = file.pointer_mut(at) {
        *slot = value;
        return file.to_string();
    }
    let (parent, key) = at.rsplit_once('/').unwrap();
    match file.pointer_mut(parent).unwrap() {
        Value::Object(object) => {
            object.insert(String::from(key), value);
        }
        Value::Array(array) => array.push(value),
        _ => panic!("{parent} holds no object or array"),
    }
    file.to_string()
}

/// The example with the field at JSON pointer `at` removed.
fn without(at: &str) -> String {
    let mut file = example();
    let (parent, key) = at.rsplit_once('/').unwrap();
    file.pointer_mut(parent)
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove(key);
    file.to_string()
}

fn error(json: &str) -> String {
    Model::parse(json).unwrap_err().to_string()
}

fn service(name: &str, port: u16) -> Value {
    json!({
        "name": name,
        "package": "/nix/store/ffff-app",
        "command": ["/nix/store/ffff-app/bin/app"],
        "secrets": [],
        "ports": [{ "name": "http", "port": port }],
        "routes": []
    })
}

fn vm(id: &str, services: Vec<Value>) -> Value {
    let mut vm = example()["vms"][0].take();
    vm["id"] = json!(id);
    vm["services"] = Value::Array(services);
    vm
}

#[test]
fn the_example_resolves_into_a_graph() {
    let model = Model::parse(PYTHON_SERVER).unwrap();
    assert_eq!(model.scope().to_string(), "python-server/dev");
    assert_eq!(model.revision, "3f1c2a9e0b7d4c5e6f708192a3b4c5d6e7f80912");
    assert_eq!(model.vms.len(), 1);
    let vm = &model.vms[0];
    assert_eq!(model.vm_id(vm).to_string(), "hello.dev.python-server");
    let Placement::Static { worker } = &vm.placement;
    assert_eq!(worker, "worker-1");
    assert_eq!((vm.cpus, vm.memory_mib), (1, 512));
    assert_eq!(vm.kernel, "/nix/store/aaaa-linux/bzImage");
    assert_eq!(vm.initramfs, "/nix/store/bbbb-initrd/initrd");
    assert!(vm.cmdline.starts_with("console=ttyS0"));
    assert!(model.volumes.is_empty());
    assert!(model.secrets.is_empty());

    let service = &model.services[0];
    assert_eq!(service.vm, VmIx(0));
    assert_eq!(service.name, "hello");
    assert_eq!(service.package, "/nix/store/dddd-hello-python-0.1.0");
    assert_eq!(service.command.len(), 3);
    assert_eq!(service.command[2], "${config}");
    assert_eq!(
        service.config.as_deref(),
        Some("/nix/store/eeee-hello-config.json")
    );
    assert_eq!(service.reload, Reload::Signal(Signal::Hup));
    assert!(service.metrics.is_none());

    let port = &model.ports[0];
    assert_eq!(
        (port.service, &*port.name, port.number),
        (ServiceIx(0), "http", 8000)
    );
    let route = &model.routes[0];
    assert_eq!(
        (route.port, &*route.host),
        (PortIx(0), "hello.dev.python-server")
    );
    let health = service.health.as_ref().unwrap();
    assert_eq!((health.port, &*health.path), (PortIx(0), "/health"));
}

#[test]
fn strings_borrow_from_the_input() {
    let model = Model::parse(PYTHON_SERVER).unwrap();
    assert!(matches!(model.project, Cow::Borrowed(_)));
    assert!(matches!(model.vms[0].kernel, Cow::Borrowed(_)));
    assert!(matches!(model.services[0].command[0], Cow::Borrowed(_)));
    assert!(matches!(model.services[0].config, Some(Cow::Borrowed(_))));
}

#[test]
fn escaped_strings_are_accepted_owned() {
    let json = with("/vms/0/cmdline", json!("console=ttyS0 quiet=\"yes\""));
    let model = Model::parse(&json).unwrap();
    assert_eq!(model.vms[0].cmdline, "console=ttyS0 quiet=\"yes\"");
    assert!(matches!(model.vms[0].cmdline, Cow::Owned(_)));
}

#[test]
fn an_empty_file_removes_the_scope() {
    let json = with("/vms", json!([]));
    let model = Model::parse(&json).unwrap();
    assert!(model.vms.is_empty());
}

#[test]
fn optional_fields_default() {
    let json = without("/vms/0/services/0/reload");
    let json = {
        let mut file: Value = serde_json::from_str(&json).unwrap();
        let service = file.pointer_mut("/vms/0/services/0").unwrap();
        service.as_object_mut().unwrap().remove("health");
        file.to_string()
    };
    let model = Model::parse(&json).unwrap();
    assert_eq!(model.services[0].reload, Reload::Restart);
    assert!(model.services[0].health.is_none());

    let json = with("/vms/0/services/0/reload", json!("restart"));
    let model = Model::parse(&json).unwrap();
    assert_eq!(model.services[0].reload, Reload::Restart);
    let json = with("/vms/0/services/0/reload", json!({ "signal": "SIGUSR2" }));
    let model = Model::parse(&json).unwrap();
    assert_eq!(model.services[0].reload, Reload::Signal(Signal::Usr2));
}

#[test]
fn volumes_and_secrets_join_their_owner() {
    let mut file = example();
    file["vms"][0]["volumes"] =
        json!([{ "serial": "data", "sizeMiB": 1024, "mount": "/var/lib/app" }]);
    file["vms"][0]["services"][0]["secrets"] = json!([{ "name": "token" }]);
    file["vms"][0]["services"][0]["metrics"] = json!({ "port": "http", "path": "/metrics" });
    let json = file.to_string();
    let model = Model::parse(&json).unwrap();
    let volume = &model.volumes[0];
    assert_eq!(
        (volume.vm, &*volume.serial, volume.size_mib, &*volume.mount),
        (VmIx(0), "data", 1024, "/var/lib/app")
    );
    let secret = &model.secrets[0];
    assert_eq!((secret.service, &*secret.name), (ServiceIx(0), "token"));
    let metrics = model.services[0].metrics.as_ref().unwrap();
    assert_eq!((metrics.port, &*metrics.path), (PortIx(0), "/metrics"));
}

#[test]
fn edges_point_at_their_own_service() {
    let mut file = example();
    let mut second = service("api", 9000);
    second["routes"] = json!([{ "host": "api.dev.python-server", "port": "http" }]);
    file["vms"][0]["services"]
        .as_array_mut()
        .unwrap()
        .push(second);
    let json = file.to_string();
    let model = Model::parse(&json).unwrap();
    assert_eq!(model.ports[1].service, ServiceIx(1));
    assert_eq!(model.routes[1].port, PortIx(1));
    assert_eq!(model.ports[model.routes[1].port.0].number, 9000);
}

#[test]
fn the_version_is_checked_first() {
    let json = r#"{ "version": 2, "system": "old", "vms": [] }"#;
    assert!(matches!(Model::parse(json), Err(ParseError::Version(2))));
    assert_eq!(
        error(json),
        "deployment file: version 2 is not supported; only 3 is"
    );
}

#[test]
fn shape_mistakes_are_json_errors() {
    let cases = [
        (with("/system", json!("x")), "unknown field `system`"),
        (without("/revision"), "missing field `revision`"),
        (
            with("/vms/0/placement/strategy", json!("labels")),
            "unknown variant `labels`",
        ),
        (with("/vms/0/cpus", json!(-1)), "invalid value"),
        (
            with("/vms/0/services/0/reload", json!({ "signal": "SIGKILL" })),
            "did not match any variant",
        ),
        (
            with("/vms/0/services/0/ports/0/port", json!(70000)),
            "invalid value",
        ),
        (with("/vms/0/extra", json!(1)), "unknown field `extra`"),
    ];
    for (json, expected) in cases {
        let err = Model::parse(&json).unwrap_err();
        assert!(matches!(err, ParseError::Json(..)), "{json}: {err}");
        assert!(err.to_string().contains(expected), "{json}: {err}");
    }
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one row per rule reads best as a table"
)]
fn every_rule_is_named_with_its_path() {
    let long = "a".repeat(64);
    let cases = [
        (
            with("/project", json!("Python")),
            "project: must match [a-z][a-z0-9-]* and be at most 63 characters",
        ),
        (
            with("/environment", json!(long)),
            "environment: must match [a-z][a-z0-9-]* and be at most 63 characters",
        ),
        (
            with("/project", json!("1st")),
            "project: must match [a-z][a-z0-9-]* and be at most 63 characters",
        ),
        (
            with("/revision", json!("")),
            "revision: must be 1 to 64 bytes long",
        ),
        (
            with("/revision", json!("a".repeat(65))),
            "revision: must be 1 to 64 bytes long",
        ),
        (
            with("/vms/0/id", json!("Hello")),
            "vms[0].id: must be 1 to 63 of a-z 0-9 - and not start with -",
        ),
        (
            with("/vms/0/id", json!("-hello")),
            "vms[0].id: must be 1 to 63 of a-z 0-9 - and not start with -",
        ),
        (
            with("/vms/0/placement/worker", json!("")),
            "vms[0].placement.worker: must be 1 to 63 of a-z 0-9 - and not start with -",
        ),
        (
            with("/vms/0/cpus", json!(0)),
            "vms[0].cpus: must be 1 to 256",
        ),
        (
            with("/vms/0/cpus", json!(257)),
            "vms[0].cpus: must be 1 to 256",
        ),
        (
            with("/vms/0/memoryMiB", json!(32)),
            "vms[0].memoryMiB: must be 64 to 1048576",
        ),
        (
            with("/vms/0/memoryMiB", json!(1_048_577)),
            "vms[0].memoryMiB: must be 64 to 1048576",
        ),
        (
            with("/vms/0/kernel", json!("/boot/bzImage")),
            "vms[0].kernel: must be a store path (/nix/store/…)",
        ),
        (
            with("/vms/0/initramfs", json!("/nix/store/")),
            "vms[0].initramfs: must be a store path (/nix/store/…)",
        ),
        (
            with("/vms/0/kernel", json!("/nix/store/../etc/x")),
            "vms[0].kernel: must be a store path (/nix/store/…)",
        ),
        (
            with("/vms/0/cmdline", json!("")),
            "vms[0].cmdline: must be 1 to 4096 bytes long",
        ),
        (
            with("/vms/0/cmdline", json!("a".repeat(4097))),
            "vms[0].cmdline: must be 1 to 4096 bytes long",
        ),
        (
            with(
                "/vms/0/volumes",
                json!([{ "serial": "a b", "sizeMiB": 1, "mount": "/d" }]),
            ),
            "vms[0].volumes[0].serial: must be 1 to 20 of A-Z a-z 0-9 _ -",
        ),
        (
            with(
                "/vms/0/volumes",
                json!([{ "serial": "a".repeat(21), "sizeMiB": 1, "mount": "/d" }]),
            ),
            "vms[0].volumes[0].serial: must be 1 to 20 of A-Z a-z 0-9 _ -",
        ),
        (
            with(
                "/vms/0/volumes",
                json!([{ "serial": "d", "sizeMiB": 1, "mount": "/d" }, { "serial": "d", "sizeMiB": 1, "mount": "/e" }]),
            ),
            "vms[0].volumes[1].serial: already used at vms[0].volumes[0].serial; it must be unique in vms[0]",
        ),
        (
            with(
                "/vms/0/volumes",
                json!([{ "serial": "d", "sizeMiB": 0, "mount": "/d" }]),
            ),
            "vms[0].volumes[0].sizeMiB: must be 1 to 16777216",
        ),
        (
            with(
                "/vms/0/volumes",
                json!([{ "serial": "d", "sizeMiB": 1, "mount": "data" }]),
            ),
            "vms[0].volumes[0].mount: must be an absolute path",
        ),
        (
            with("/vms/0/services", json!([])),
            "vms[0].services: must have 1 to 1024 entries",
        ),
        (
            with("/vms/0/services/0/name", json!("Hello")),
            "vms[0].services[0].name: must match [a-z][a-z0-9-]* and be at most 63 characters",
        ),
        (
            with("/vms/0/services/0/package", json!("/opt/app")),
            "vms[0].services[0].package: must be a store path (/nix/store/…)",
        ),
        (
            with("/vms/0/services/0/command", json!([])),
            "vms[0].services[0].command: must not be empty",
        ),
        (
            with("/vms/0/services/0/command/0", json!("/bin/sh")),
            "vms[0].services[0].command[0]: must be inside the service's package",
        ),
        (
            with(
                "/vms/0/services/0/command/0",
                json!("/nix/store/dddd-hello-python-0.1.0-evil/bin/x"),
            ),
            "vms[0].services[0].command[0]: must be inside the service's package",
        ),
        (
            without("/vms/0/services/0/config"),
            "vms[0].services[0].config: is required: the command uses ${config}",
        ),
        (
            with("/vms/0/services/0/config", json!("/etc/hello.json")),
            "vms[0].services[0].config: must be a store path (/nix/store/…)",
        ),
        (
            with("/vms/0/services/0/secrets", json!([{ "name": "Token" }])),
            "vms[0].services[0].secrets[0].name: must match [a-z][a-z0-9-]* and be at most 63 characters",
        ),
        (
            with(
                "/vms/0/services/0/secrets",
                json!([{ "name": "t" }, { "name": "t" }]),
            ),
            "vms[0].services[0].secrets[1].name: already used at vms[0].services[0].secrets[0].name; it must be unique in vms[0].services[0]",
        ),
        (
            with(
                "/vms/0/services/0/ports",
                json!([{ "name": "http", "port": 1 }, { "name": "http", "port": 2 }]),
            ),
            "vms[0].services[0].ports[1].name: already used at vms[0].services[0].ports[0].name; it must be unique in vms[0].services[0]",
        ),
        (
            with("/vms/0/services/0/ports/0/port", json!(0)),
            "vms[0].services[0].ports[0].port: must be 1 to 65535",
        ),
        (
            with("/vms/0/services/0/routes/0/port", json!("admin")),
            "vms[0].services[0].routes[0].port: must name a port of the service",
        ),
        (
            with(
                "/vms/0/services/0/routes/0/host",
                json!("hello.prod.python-server"),
            ),
            "vms[0].services[0].routes[0].host: must be <service>.<environment>.<project>",
        ),
        (
            with(
                "/vms/0/services/0/routes/0/host",
                json!("hello.dev.python-server.x"),
            ),
            "vms[0].services[0].routes[0].host: must be <service>.<environment>.<project>",
        ),
        (
            with(
                "/vms/0/services/0/routes/1",
                json!({ "host": "hello.dev.python-server", "port": "http" }),
            ),
            "vms[0].services[0].routes[1].host: already used at vms[0].services[0].routes[0].host; it must be unique in the file",
        ),
        (
            with("/vms/0/services/0/health/path", json!("health")),
            "vms[0].services[0].health.path: must start with /",
        ),
        (
            with("/vms/0/services/0/health/port", json!("admin")),
            "vms[0].services[0].health.port: must name a port of the service",
        ),
        (
            with(
                "/vms/0/services/0/metrics",
                json!({ "port": "admin", "path": "/metrics" }),
            ),
            "vms[0].services[0].metrics.port: must name a port of the service",
        ),
    ];
    for (json, expected) in cases {
        let err = Model::parse(&json).unwrap_err();
        let ParseError::Invalid(invalid, _) = &err else {
            panic!("{expected}: {err}");
        };
        assert_eq!(invalid.to_string(), expected);
    }
}

#[test]
fn uniqueness_spans_the_file() {
    let mut file = example();
    let copy = file["vms"][0].clone();
    file["vms"].as_array_mut().unwrap().push(copy);
    assert_eq!(
        error(&file.to_string()),
        "deployment file: vms[1].id is \"hello\": already used at vms[0].id; it must be unique in the file"
    );

    let mut file = example();
    file["vms"]
        .as_array_mut()
        .unwrap()
        .push(vm("other", vec![service("hello", 9000)]));
    assert_eq!(
        error(&file.to_string()),
        "deployment file: vms[1].services[0].name (VM \"other\") is \"hello\": already used at vms[0].services[0].name (VM \"hello\"); it must be unique in the file"
    );

    let mut file = example();
    file["vms"][0]["services"]
        .as_array_mut()
        .unwrap()
        .push(service("api", 8000));
    assert_eq!(
        error(&file.to_string()),
        "deployment file: vms[0].services[1].ports[0].port (VM \"hello\") is 8000: already used at vms[0].services[0].ports[0].port; it must be unique in vms[0]"
    );

    let mut file = example();
    file["vms"]
        .as_array_mut()
        .unwrap()
        .push(vm("other", vec![service("api", 8000)]));
    assert!(
        Model::parse(&file.to_string()).is_ok(),
        "port numbers are per VM"
    );
}

#[test]
fn counts_are_bounded() {
    let mut file = example();
    let copy = file["vms"][0].clone();
    file["vms"] = Value::Array(vec![copy; 257]);
    assert_eq!(
        error(&file.to_string()),
        "deployment file: vms: must have 0 to 256 entries"
    );

    let volumes: Vec<Value> = (0..17)
        .map(|i| json!({ "serial": format!("d{i}"), "sizeMiB": 1, "mount": "/d" }))
        .collect();
    assert_eq!(
        error(&with("/vms/0/volumes", Value::Array(volumes))),
        "deployment file: vms[0].volumes (VM \"hello\"): must have 0 to 16 entries"
    );

    let mut file = example();
    let services = |from: usize, to: usize| -> Vec<Value> {
        (from..to)
            .map(|i| {
                let mut s = service(&format!("s{i}"), 1);
                s["ports"] = json!([]);
                s
            })
            .collect()
    };
    file["vms"] = json!([vm("one", services(0, 600)), vm("two", services(600, 1025))]);
    assert_eq!(
        error(&file.to_string()),
        "deployment file: vms[1].services (VM \"two\"): the file must have at most 1024 services in all"
    );
}
