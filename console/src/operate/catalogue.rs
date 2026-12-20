//! What the console offers per target (spec "Commands by target"), and
//! how a command's target and parameters become a [`Call`]. Targets name
//! atlas nodes (`vm:<key>`), machines (`machine:<worker>`), scopes
//! (`scope:<project>/<environment>`) or nothing (`trace`). Dangerous
//! commands need `parameters.confirm` equal to the target's name.

use serde_json::Value;

use super::thread::Call;

/// Longest flow filter, in seconds (a day).
const MAX_FILTER_SECS: u64 = 86_400;

/// A VM card's node in the atlas snapshot.
struct VmTarget<'a> {
    key: &'a str,
    worker: &'a str,
    project: &'a str,
    environment: &'a str,
}

impl VmTarget<'_> {
    /// The VM's id inside its scope: its key without `.environment.project`.
    fn vm(&self) -> &str {
        self.key
            .strip_suffix(&format!(".{}.{}", self.environment, self.project))
            .unwrap_or(self.key)
    }

    fn scope(&self) -> (String, String) {
        (String::from(self.project), String::from(self.environment))
    }
}

fn node<'a>(atlas: &'a Value, id: &str) -> Option<&'a Value> {
    atlas["nodes"]
        .as_array()?
        .iter()
        .find(|node| node["id"] == id)
}

fn vm_target<'a>(atlas: &'a Value, target: &str) -> Result<VmTarget<'a>, String> {
    let node = node(atlas, target)
        .filter(|node| node["kind"] == "vm")
        .ok_or_else(|| format!("no VM {target} on the map"))?;
    let field = |key: &str| node[key].as_str().filter(|value| !value.is_empty());
    Ok(VmTarget {
        key: field("name").ok_or("the VM has no name")?,
        worker: field("machine").ok_or("the VM is not placed on a worker")?,
        project: field("project").ok_or("the VM has no project")?,
        environment: field("environment").ok_or("the VM has no environment")?,
    })
}

/// A node's `ip` fact, when it has one.
fn ip_of(atlas: &Value, id: &str) -> Option<String> {
    node(atlas, id)?["facts"]
        .as_array()?
        .iter()
        .find(|fact| fact["key"] == "ip")?["value"]
        .as_str()
        .map(String::from)
}

fn text<'a>(parameters: &'a Value, key: &str) -> Option<&'a str> {
    parameters[key]
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn number(parameters: &Value, key: &str) -> Result<u64, String> {
    parameters[key]
        .as_u64()
        .or_else(|| {
            parameters[key]
                .as_str()
                .and_then(|text| text.trim().parse().ok())
        })
        .ok_or_else(|| format!("{key} must be a number"))
}

fn seconds(parameters: &Value, most: u64) -> Result<u32, String> {
    let seconds = number(parameters, "seconds")?;
    if seconds == 0 || seconds > most {
        return Err(format!("seconds must be 1 to {most}"));
    }
    u32::try_from(seconds).map_err(|_| String::from("seconds out of range"))
}

/// Refuses a dangerous command unless `parameters.confirm` names `name`.
fn confirmed(parameters: &Value, name: &str) -> Result<(), String> {
    if text(parameters, "confirm") == Some(name) {
        Ok(())
    } else {
        Err(format!("dangerous: confirm by typing {name}"))
    }
}

fn scope_of(target: &str) -> Result<(String, String), String> {
    target
        .strip_prefix("scope:")
        .and_then(|scope| scope.split_once('/'))
        .filter(|(project, environment)| !project.is_empty() && !environment.is_empty())
        .map(|(project, environment)| (String::from(project), String::from(environment)))
        .ok_or_else(|| format!("{target} is not a scope:<project>/<environment>"))
}

fn worker_of(target: &str) -> Result<String, String> {
    target
        .strip_prefix("machine:")
        .filter(|worker| !worker.is_empty())
        .map(String::from)
        .ok_or_else(|| format!("{target} is not a machine:<worker>"))
}

/// The read of a VM's journal: `service` (empty: all its units), after
/// `after` (none: the newest lines).
///
/// # Errors
///
/// A target that is not a placed VM on the map.
pub fn read_logs(
    target: &str,
    service: &str,
    after: Option<u64>,
    atlas: &Value,
) -> Result<Call, String> {
    let vm = vm_target(atlas, target)?;
    Ok(Call::ReadLogs {
        worker: String::from(vm.worker),
        key: String::from(vm.key),
        service: String::from(service),
        after,
    })
}

/// The call command `name` makes on `target`, read against the atlas.
///
/// # Errors
///
/// An unknown command, a target of the wrong kind, a missing or invalid
/// parameter, or a dangerous command not confirmed.
pub fn resolve(
    name: &str,
    target: &str,
    parameters: &Value,
    atlas: &Value,
) -> Result<Call, String> {
    let vm = || vm_target(atlas, target);
    let on_vm = |make: fn(String, String) -> Call| {
        vm().map(|vm| make(String::from(vm.worker), String::from(vm.key)))
    };
    match name {
        "pause" => on_vm(|worker, key| Call::PauseVm { worker, key }),
        "resume" => on_vm(|worker, key| Call::ResumeVm { worker, key }),
        "snapshot" => on_vm(|worker, key| Call::SnapshotVm { worker, key }),
        "backup" => on_vm(|worker, key| Call::BackupDisk { worker, key }),
        "logs" => vm().map(|vm| Call::Logs {
            worker: String::from(vm.worker),
            key: String::from(vm.key),
            service: String::from(text(parameters, "service").unwrap_or("")),
        }),
        "restart-service" => {
            let vm = vm()?;
            let service = text(parameters, "service").ok_or("name the service to restart")?;
            Ok(Call::RestartService {
                scope: vm.scope(),
                vm: String::from(vm.vm()),
                service: String::from(service),
            })
        }
        "recreate" => {
            let vm = vm()?;
            confirmed(parameters, vm.key)?;
            Ok(Call::RecreateVm {
                scope: vm.scope(),
                vm: String::from(vm.vm()),
            })
        }
        "capture" => {
            let vm = vm()?;
            Ok(Call::Capture {
                worker: String::from(vm.worker),
                key: String::from(vm.key),
                seconds: seconds(parameters, 60)?,
            })
        }
        "throttle" | "block" => {
            let vm = vm()?;
            if name == "block" {
                confirmed(parameters, vm.key)?;
            }
            // The other end of the link, by its IP; none: all the VM's traffic.
            let peer = match text(parameters, "peer") {
                Some(peer) => ip_of(atlas, peer).unwrap_or_default(),
                None => String::new(),
            };
            let throttle = if name == "throttle" {
                let kbytes = number(parameters, "kbytes")?;
                Some(
                    u32::try_from(kbytes)
                        .ok()
                        .filter(|k| *k > 0)
                        .ok_or("kbytes must be above 0")?,
                )
            } else {
                None
            };
            Ok(Call::Filter {
                worker: String::from(vm.worker),
                key: String::from(vm.key),
                peer,
                throttle,
                seconds: seconds(parameters, MAX_FILTER_SECS)?,
            })
        }
        "cordon" | "uncordon" => Ok(Call::Cordon {
            worker: worker_of(target)?,
            cordoned: name == "cordon",
        }),
        "drain" => Ok(Call::Drain {
            worker: worker_of(target)?,
        }),
        "pause-all" | "resume-all" => Ok(Call::PauseScope {
            scope: scope_of(target)?,
            paused: name == "pause-all",
        }),
        "rollback-plan" => Ok(Call::RollbackPlan {
            scope: scope_of(target)?,
            generation: number(parameters, "generation")?,
        }),
        "rollback" => {
            let scope = scope_of(target)?;
            confirmed(parameters, &format!("{}/{}", scope.0, scope.1))?;
            Ok(Call::Rollback {
                scope,
                generation: number(parameters, "generation")?,
            })
        }
        "trace" => Ok(Call::Trace {
            trace_id: String::from(text(parameters, "trace_id").ok_or("give a trace id")?),
        }),
        _ => Err(format!("no command {name}")),
    }
}
