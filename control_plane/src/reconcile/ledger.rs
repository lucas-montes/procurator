//! The ledger: what each worker acknowledged, per VM and per service, as
//! the deployment file each command came from. The plan compares it with
//! the desired files (`deployment::Applied`).
//!
//! Persisted as JSON beside the profiles after every change. It keeps the
//! text of every file it names, so a generation pruned from its profile
//! (or collected from the store) never breaks it.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use deployment::{Applied, Model};
use serde::{Deserialize, Serialize};

/// Every worker's acknowledged VMs, and the files they came from.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Ledger {
    /// The text of every file an entry names, by store path.
    files: BTreeMap<String, String>,
    vms: Vec<Entry>,
}

/// One VM on one worker.
#[derive(Debug, Serialize, Deserialize)]
struct Entry {
    worker: String,
    /// `<id>.<environment>.<project>`.
    key: String,
    /// Its id in the file.
    vm: String,
    /// The file its last create or resize came from.
    path: String,
    services: Vec<ServiceEntry>,
}

/// One service of a VM, and the file its last command came from.
#[derive(Debug, Serialize, Deserialize)]
struct ServiceEntry {
    name: String,
    path: String,
}

/// What an applied command changes in the ledger.
#[derive(Debug)]
pub enum Change {
    /// The VM runs as in the file at `path`, with `services`.
    Created {
        path: String,
        vm: String,
        services: Vec<String>,
    },
    /// The VM's size is as in the file at `path`.
    Resized { path: String, vm: String },
    /// The VM is gone.
    Deleted,
    /// The service runs as in the file at `path`.
    Service { path: String, service: String },
    /// The service is gone.
    Stopped { service: String },
}

impl Change {
    /// The file the change names, if any.
    pub fn path(&self) -> Option<&str> {
        match self {
            Self::Created { path, .. }
            | Self::Resized { path, .. }
            | Self::Service { path, .. } => Some(path),
            Self::Deleted | Self::Stopped { .. } => None,
        }
    }
}

/// Why the ledger file could not be read or written.
#[derive(Debug)]
pub struct LedgerFileError(String);

impl fmt::Display for LedgerFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for LedgerFileError {}

impl Ledger {
    /// The ledger at `path`; empty when there is no file yet.
    ///
    /// # Errors
    ///
    /// When the file exists but cannot be read or parsed.
    pub fn load(path: &Path) -> Result<Self, LedgerFileError> {
        match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|error| LedgerFileError(format!("{}: {error}", path.display()))),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(LedgerFileError(format!("{}: {error}", path.display()))),
        }
    }

    /// Writes the ledger to `path`, through a temporary file renamed over it.
    ///
    /// # Errors
    ///
    /// When the file cannot be written.
    pub fn save(&self, path: &Path) -> Result<(), LedgerFileError> {
        let text = serde_json::to_vec(self)
            .map_err(|error| LedgerFileError(format!("ledger: {error}")))?;
        let temporary = path.with_extension("json.tmp");
        std::fs::write(&temporary, text)
            .and_then(|()| std::fs::rename(&temporary, path))
            .map_err(|error| LedgerFileError(format!("{}: {error}", path.display())))
    }

    /// Every file the ledger keeps: (store path, text).
    pub fn files(&self) -> impl Iterator<Item = (&str, &str)> {
        self.files
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str()))
    }

    /// Keeps the text of the file at `path`, unless it is kept already.
    pub fn keep(&mut self, path: &str, text: &str) {
        if !self.files.contains_key(path) {
            self.files.insert(path.to_owned(), text.to_owned());
        }
    }

    /// Whether VM `key` is acknowledged on a worker other than `worker`.
    pub fn elsewhere(&self, key: &str, worker: &str) -> bool {
        self.vms
            .iter()
            .any(|entry| entry.key == key && entry.worker != worker)
    }

    /// The ledger as the plan reads it. `models` are the kept files,
    /// parsed, by path. An entry whose file or VM no longer reads is left
    /// out, so the plan treats it as never applied.
    pub fn applied<'m>(&'m self, models: &'m [(&'m str, Model<'m>)]) -> Applied<'m> {
        let model = |path: &str| {
            models
                .iter()
                .find(|(kept, _)| *kept == path)
                .map(|(_, model)| model)
        };
        let mut applied = Applied::new();
        for entry in &self.vms {
            let Some(vm_model) = model(&entry.path) else {
                continue;
            };
            if applied.vm(&entry.worker, vm_model, &entry.vm).is_err() {
                continue;
            }
            for service in &entry.services {
                if let Some(service_model) = model(&service.path) {
                    // Why: a service its file no longer declares is left
                    // out, and the plan starts it again.
                    let _ = applied.service(&entry.worker, service_model, &entry.vm, &service.name);
                }
            }
        }
        applied
    }

    /// Records `change` for VM `key` on `worker`, then drops the files no
    /// entry names unless `pinned` still needs them.
    pub fn record(&mut self, worker: &str, key: &str, change: Change, pinned: &[&str]) {
        let position = self
            .vms
            .iter()
            .position(|entry| entry.worker == worker && entry.key == key);
        match (change, position) {
            (Change::Created { path, vm, services }, position) => {
                let services = services
                    .into_iter()
                    .map(|name| ServiceEntry {
                        name,
                        path: path.clone(),
                    })
                    .collect();
                let entry = Entry {
                    worker: worker.to_owned(),
                    key: key.to_owned(),
                    vm,
                    path,
                    services,
                };
                match position {
                    Some(index) => self.vms[index] = entry,
                    None => self.vms.push(entry),
                }
            }
            (Change::Resized { path, vm }, Some(index)) => {
                self.vms[index].path = path;
                self.vms[index].vm = vm;
            }
            (Change::Deleted, Some(index)) => {
                self.vms.swap_remove(index);
            }
            (Change::Service { path, service }, Some(index)) => {
                let services = &mut self.vms[index].services;
                match services.iter_mut().find(|kept| kept.name == service) {
                    Some(kept) => kept.path = path,
                    None => services.push(ServiceEntry {
                        name: service,
                        path,
                    }),
                }
            }
            (Change::Stopped { service }, Some(index)) => {
                self.vms[index].services.retain(|kept| kept.name != service);
            }
            // Why: the VM left the ledger while the command ran; the next
            // plan starts from what is recorded.
            (
                Change::Resized { .. }
                | Change::Deleted
                | Change::Service { .. }
                | Change::Stopped { .. },
                None,
            ) => {}
        }
        let vms = &self.vms;
        self.files.retain(|path, _| {
            pinned.contains(&path.as_str())
                || vms.iter().any(|entry| {
                    entry.path == *path || entry.services.iter().any(|s| s.path == *path)
                })
        });
    }
}
