use serde_json::json;

use super::super::Model;
use super::super::resolve::tests::{PYTHON_SERVER, example, with};

/// The example's changes to `new`, one line each.
fn changes(new: &str) -> String {
    let old = Model::parse(PYTHON_SERVER).unwrap();
    let new = Model::parse(new).unwrap();
    old.diff(&new).to_string()
}

const VM: &str = "hello.dev.python-server";
const SERVICE: &str = "hello.dev.python-server/hello";

#[test]
fn an_unchanged_file_has_no_changes() {
    let old = Model::parse(PYTHON_SERVER).unwrap();
    let new = Model::parse(PYTHON_SERVER).unwrap();
    assert!(old.diff(&new).is_empty());
}

#[test]
fn each_field_names_its_class() {
    let cases = [
        (
            with("/revision", json!("bbbb")),
            "python-server/dev: revision 3f1c2a9e0b7d4c5e6f708192a3b4c5d6e7f80912 → bbbb [revision]".to_owned(),
        ),
        (
            with("/vms/0/placement/worker", json!("worker-2")),
            format!("{VM}: worker worker-1 → worker-2 [placement]"),
        ),
        (with("/vms/0/cpus", json!(2)), format!("{VM}: cpus 1 → 2 [size]")),
        (
            with("/vms/0/memoryMiB", json!(1024)),
            format!("{VM}: memoryMiB 512 → 1024 [size]"),
        ),
        (
            with("/vms/0/kernel", json!("/nix/store/zzzz-linux/bzImage")),
            format!("{VM}: kernel /nix/store/aaaa-linux/bzImage → /nix/store/zzzz-linux/bzImage [boot]"),
        ),
        (
            with("/vms/0/cmdline", json!("quiet")),
            format!("{VM}: cmdline console=ttyS0 init=/nix/store/cccc-procurator-base/init → quiet [boot]"),
        ),
        (
            with("/vms/0/volumes", json!([{ "serial": "data", "sizeMiB": 1, "mount": "/d" }])),
            format!("{VM} volume data: added [boot]"),
        ),
        (
            with("/vms/0/services/0/command/1", json!("-c")),
            format!(
                "{SERVICE}: command [/nix/store/dddd-hello-python-0.1.0/bin/hello-python --config ${{config}}] → [/nix/store/dddd-hello-python-0.1.0/bin/hello-python -c ${{config}}] [code]"
            ),
        ),
        (
            with("/vms/0/services/0/config", json!("/nix/store/ffff-hello-config.json")),
            format!("{SERVICE}: config /nix/store/eeee-hello-config.json → /nix/store/ffff-hello-config.json [config]"),
        ),
        (
            with("/vms/0/services/0/secrets", json!([{ "name": "token" }])),
            format!("{SERVICE} secret token: added [secrets]"),
        ),
        (
            with("/vms/0/services/0/reload", json!("restart")),
            format!("{SERVICE}: reload SIGHUP → restart [meta]"),
        ),
        (
            with("/vms/0/services/0/health/path", json!("/ready")),
            format!("{SERVICE}: health http /health → http /ready [meta]"),
        ),
        (
            with("/vms/0/services/0/metrics", json!({ "port": "http", "path": "/metrics" })),
            format!("{SERVICE}: metrics none → http /metrics [meta]"),
        ),
        (
            with("/vms/0/services/0/ports/0/port", json!(8001)),
            format!("{SERVICE} port http: port 8000 → 8001 [meta]"),
        ),
        (
            with("/vms/0/services/0/routes", json!([])),
            format!("{SERVICE} route hello.dev.python-server: removed [meta]"),
        ),
    ];
    for (json, expected) in cases {
        assert_eq!(changes(&json), format!("{expected}\n"));
    }
}

#[test]
fn package_changes_are_code() {
    let mut file = example();
    file["vms"][0]["services"][0]["package"] = json!("/nix/store/gggg-hello");
    file["vms"][0]["services"][0]["command"][0] = json!("/nix/store/gggg-hello/bin/hello");
    let out = changes(&file.to_string());
    assert!(out.starts_with(&format!(
        "{SERVICE}: package /nix/store/dddd-hello-python-0.1.0 → /nix/store/gggg-hello [code]\n{SERVICE}: command "
    )));
    assert_eq!(out.lines().count(), 2);
}

#[test]
fn vms_and_services_come_and_go() {
    let mut file = example();
    let mut other = file["vms"][0].clone();
    other["id"] = json!("other");
    other["services"][0]["name"] = json!("api");
    other["services"][0]["routes"] = json!([{ "host": "api.dev.python-server", "port": "http" }]);
    file["vms"].as_array_mut().unwrap().push(other);
    assert_eq!(
        changes(&file.to_string()),
        "other.dev.python-server: added [presence]\n"
    );

    let mut file = example();
    file["vms"][0]["services"][0]["name"] = json!("greeter");
    file["vms"][0]["services"][0]["routes"] =
        json!([{ "host": "greeter.dev.python-server", "port": "http" }]);
    assert_eq!(
        changes(&file.to_string()),
        format!("{SERVICE}: removed [presence]\n{VM}/greeter: added [presence]\n")
    );

    assert_eq!(
        changes(&with("/vms", json!([]))),
        format!("{VM}: removed [presence]\n")
    );
}
