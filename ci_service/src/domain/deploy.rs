//! Deploys: which runs deploy, and what they deploy.
//! Why: only the default branch's config can turn deploys on, and only for
//! its deploy branch. What is deployed is data the pusher's flake built, so
//! it is checked here before anything reaches the cluster.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use super::repo_config::InvalidConfig;
use super::run::GitRef;

/// The flake output a deploying run also builds: a derivation whose output
/// is the deployment file.
pub const DEPLOYMENT_ATTR: &str = "procuratorDeployment";
/// Largest deployment file read.
pub const MAX_DEPLOYMENT_BYTES: u64 = 1024 * 1024;
const MAX_VMS: usize = 256;
const MAX_DISKS: usize = 16;
const MAX_SERVICES: usize = 1024;
/// Longest virtio-blk serial.
const MAX_SERIAL: usize = 20;
const MAX_VOLUME_MIB: u64 = 1 << 24;
const MAX_ID: usize = 63;
const MAX_NAME: usize = 128;
const MAX_URL: usize = 2048;
const MAX_CMDLINE: usize = 4096;
const MAX_CPUS: u32 = 256;
const MIN_MEMORY_MIB: u64 = 64;
const MAX_MEMORY_MIB: u64 = 1 << 20;
const STORE: &str = "/nix/store/";
const HEADS: &str = "refs/heads/";

/// Check `deploy.branch`, also when deploys are off, so a mistake shows
/// before they are turned on.
///
/// # Errors
///
/// When it is not a plain branch name like `main` or `release/v2`.
pub fn check_branch(branch: &str) -> Result<(), InvalidConfig> {
    let plain = !branch.is_empty()
        && branch.len() <= MAX_NAME
        && !branch.starts_with('/')
        && !branch.contains("..")
        && branch
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/'));
    if plain {
        Ok(())
    } else {
        Err(InvalidConfig::new(format!(
            "deploy.branch {branch:?} must be a branch name like main"
        )))
    }
}

/// `deploy` from the default branch's `procurator.nix`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeploySettings {
    url: String,
    branch: String,
}

impl DeploySettings {
    /// Deploy runs of `branch` (e.g. `main`) to `url`.
    ///
    /// # Errors
    ///
    /// When `url` is not `http(s)://…` or `branch` is not a plain branch
    /// name.
    pub fn new(url: String, branch: String) -> Result<Self, InvalidConfig> {
        let web = url.starts_with("http://") || url.starts_with("https://");
        if !web || url.len() > MAX_URL || url.contains(char::is_whitespace) {
            return Err(InvalidConfig::new(format!(
                "deploy.url {url:?} must be an http:// or https:// URL"
            )));
        }
        check_branch(&branch)?;
        Ok(Self { url, branch })
    }

    /// Where `run.succeeded` is sent when the service deploys over HTTP.
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Whether a run of `git_ref` deploys.
    #[must_use]
    pub fn applies_to(&self, git_ref: &GitRef) -> bool {
        git_ref.as_str().strip_prefix(HEADS) == Some(self.branch.as_str())
    }
}

/// One VM to run, as the deployment file lists it.
///
/// Format 1 boots a copy of one raw `disk`. Format 2 (a release) lists
/// `disks`: a read-only store image and persistent volumes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DeployedVm {
    id: String,
    worker: String,
    kernel: String,
    initramfs: String,
    cmdline: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    disk: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    disks: Vec<DeployedDisk>,
    cpus: u32,
    #[serde(rename = "memoryMiB")]
    memory_mib: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    labels: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    services: Vec<String>,
}

impl DeployedVm {
    /// Stable name of the VM.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The worker it runs on.
    #[must_use]
    pub fn worker(&self) -> &str {
        &self.worker
    }

    /// Kernel image store path.
    #[must_use]
    pub fn kernel(&self) -> &str {
        &self.kernel
    }

    /// Initrd store path.
    #[must_use]
    pub fn initramfs(&self) -> &str {
        &self.initramfs
    }

    /// Kernel command line (the worker appends its network settings).
    #[must_use]
    pub fn cmdline(&self) -> &str {
        &self.cmdline
    }

    /// Format 1: the raw root disk image store path (the worker boots a copy).
    #[must_use]
    pub fn disk(&self) -> Option<&str> {
        self.disk.as_deref()
    }

    /// Format 2: the store image and volumes, in attach order.
    #[must_use]
    pub fn disks(&self) -> &[DeployedDisk] {
        &self.disks
    }

    /// vCPUs.
    #[must_use]
    pub fn cpus(&self) -> u32 {
        self.cpus
    }

    /// Memory, in MiB.
    #[must_use]
    pub fn memory_mib(&self) -> u64 {
        self.memory_mib
    }

    /// The services the VM runs (format 2).
    #[must_use]
    pub fn services(&self) -> &[String] {
        &self.services
    }

    fn check(&self) -> Result<(), String> {
        let id = &self.id;
        if !valid_id(id) {
            return Err(format!(
                "vm id {id:?} must be 1-{MAX_ID} of a-z 0-9 - (not starting with -)"
            ));
        }
        let worker_ok = !self.worker.is_empty()
            && self.worker.len() <= MAX_NAME
            && self
                .worker
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
        if !worker_ok {
            return Err(format!(
                "vm {id}: worker {:?} is not a worker id",
                self.worker
            ));
        }
        for (field, path) in [("kernel", &self.kernel), ("initramfs", &self.initramfs)] {
            check_store_path(id, field, path)?;
        }
        match (&self.disk, self.disks.is_empty()) {
            (Some(disk), true) => check_store_path(id, "disk", disk)?,
            (None, false) => check_disks(id, &self.disks)?,
            (Some(_), false) => return Err(format!("vm {id}: has both disk and disks")),
            (None, true) => return Err(format!("vm {id}: has no disk")),
        }
        if self.cmdline.trim().is_empty() || self.cmdline.len() > MAX_CMDLINE {
            return Err(format!("vm {id}: cmdline must be 1-{MAX_CMDLINE} bytes"));
        }
        if !(1..=MAX_CPUS).contains(&self.cpus) {
            return Err(format!("vm {id}: cpus must be 1-{MAX_CPUS}"));
        }
        if !(MIN_MEMORY_MIB..=MAX_MEMORY_MIB).contains(&self.memory_mib) {
            return Err(format!(
                "vm {id}: memoryMiB must be {MIN_MEMORY_MIB}-{MAX_MEMORY_MIB}"
            ));
        }
        Ok(())
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !id.starts_with('-')
}

fn check_store_path(id: &str, field: &str, path: &str) -> Result<(), String> {
    if path.starts_with(STORE) && !path.contains("..") {
        Ok(())
    } else {
        Err(format!("vm {id}: {field} {path:?} must be a store path"))
    }
}

fn check_disks(id: &str, disks: &[DeployedDisk]) -> Result<(), String> {
    if disks.len() > MAX_DISKS {
        return Err(format!("vm {id}: at most {MAX_DISKS} disks"));
    }
    let boot = disks
        .iter()
        .filter(|d| matches!(d.role, DiskRole::Root | DiskRole::Store))
        .count();
    if boot != 1 {
        return Err(format!("vm {id}: needs exactly one root or store disk"));
    }
    let mut serials = HashSet::with_capacity(disks.len());
    for disk in disks {
        disk.check(id)?;
        if let Some(serial) = &disk.serial
            && !serials.insert(serial.as_str())
        {
            return Err(format!("vm {id}: disk serial {serial:?} is repeated"));
        }
    }
    Ok(())
}

/// How the worker prepares a disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiskRole {
    /// A raw image copied per start, writable.
    Root,
    /// The VM's store image, attached in place, read-only.
    Store,
    /// A persistent disk the worker creates and keeps.
    Volume,
}

impl DiskRole {
    /// The name in the deployment file and the VM spec.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Root => "root",
            Self::Store => "store",
            Self::Volume => "volume",
        }
    }
}

/// One disk of a format 2 VM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DeployedDisk {
    role: DiskRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    readonly: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    serial: Option<String>,
    #[serde(default, rename = "sizeMiB", skip_serializing_if = "Option::is_none")]
    size_mib: Option<u64>,
    image_type: String,
}

impl DeployedDisk {
    #[must_use]
    pub fn role(&self) -> DiskRole {
        self.role
    }

    /// The store path a root or store disk comes from.
    #[must_use]
    pub fn source(&self) -> &str {
        self.source.as_deref().unwrap_or_default()
    }

    #[must_use]
    pub fn readonly(&self) -> bool {
        self.readonly
    }

    /// The virtio serial the guest finds a volume by.
    #[must_use]
    pub fn serial(&self) -> &str {
        self.serial.as_deref().unwrap_or_default()
    }

    /// The size of a new volume, in MiB.
    #[must_use]
    pub fn size_mib(&self) -> u64 {
        self.size_mib.unwrap_or_default()
    }

    fn check(&self, id: &str) -> Result<(), String> {
        match self.role {
            DiskRole::Root | DiskRole::Store => {
                let Some(source) = &self.source else {
                    return Err(format!(
                        "vm {id}: a {} disk needs a source",
                        self.role.as_str()
                    ));
                };
                check_store_path(id, "disk source", source)
            }
            DiskRole::Volume => {
                let serial = self.serial.as_deref().unwrap_or_default();
                let serial_ok = !serial.is_empty()
                    && serial.len() <= MAX_SERIAL
                    && serial
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
                if !serial_ok {
                    return Err(format!(
                        "vm {id}: volume serial {serial:?} must be 1-{MAX_SERIAL} of A-Z a-z 0-9 _ -"
                    ));
                }
                if !self
                    .size_mib
                    .is_some_and(|size| (1..=MAX_VOLUME_MIB).contains(&size))
                {
                    return Err(format!(
                        "vm {id}: volume {serial} needs sizeMiB 1-{MAX_VOLUME_MIB}"
                    ));
                }
                if self.source.is_some() {
                    return Err(format!("vm {id}: volume {serial} has a source"));
                }
                Ok(())
            }
        }
    }
}

/// What a release says about the system it deploys (format 2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Release {
    system: String,
    environment: String,
    model: Model,
}

impl Release {
    #[must_use]
    pub fn system(&self) -> &str {
        &self.system
    }

    #[must_use]
    pub fn environment(&self) -> &str {
        &self.environment
    }

    #[must_use]
    pub fn model(&self) -> &Model {
        &self.model
    }
}

/// The services of a system, where they run and what they depend on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Model {
    services: Vec<ModelService>,
    relationships: Vec<Relationship>,
}

impl Model {
    #[must_use]
    pub fn services(&self) -> &[ModelService] {
        &self.services
    }

    #[must_use]
    pub fn relationships(&self) -> &[Relationship] {
        &self.relationships
    }

    fn check(&self, vms: &[DeployedVm]) -> Result<(), String> {
        if self.services.len() > MAX_SERVICES {
            return Err(format!("model: at most {MAX_SERVICES} services"));
        }
        let mut names = HashSet::with_capacity(self.services.len());
        for service in &self.services {
            if !valid_id(&service.name) {
                return Err(format!("model: service name {:?} is invalid", service.name));
            }
            if !names.insert(service.name.as_str()) {
                return Err(format!("model: service {} is repeated", service.name));
            }
            if let Some(vm) = &service.vm
                && !vms.iter().any(|v| &v.id == vm)
            {
                return Err(format!(
                    "model: service {} runs on unknown vm {vm}",
                    service.name
                ));
            }
        }
        for edge in &self.relationships {
            for end in [&edge.from, &edge.to] {
                if !names.contains(end.as_str()) {
                    return Err(format!("model: relationship names unknown service {end}"));
                }
            }
        }
        Ok(())
    }
}

/// One service of the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ModelService {
    name: String,
    vm: Option<String>,
    kind: String,
    #[serde(rename = "use")]
    uses: Option<String>,
    one_shot: bool,
    ports: BTreeMap<String, u16>,
    health: Option<Health>,
}

impl ModelService {
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The VM it runs on; none when no VM of this environment runs it.
    #[must_use]
    pub fn vm(&self) -> Option<&str> {
        self.vm.as_deref()
    }

    /// `app` or `ready-made`.
    #[must_use]
    pub fn kind(&self) -> &str {
        &self.kind
    }

    /// The catalogue service a ready-made one uses (`postgresql`).
    #[must_use]
    pub fn uses(&self) -> Option<&str> {
        self.uses.as_deref()
    }

    #[must_use]
    pub fn ports(&self) -> &BTreeMap<String, u16> {
        &self.ports
    }

    #[must_use]
    pub fn health(&self) -> Option<&Health> {
        self.health.as_ref()
    }
}

/// A declared health check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Health {
    test: HealthTest,
    interval_secs: u32,
    timeout_secs: u32,
    retries: u32,
}

impl Health {
    #[must_use]
    pub fn test(&self) -> &HealthTest {
        &self.test
    }

    #[must_use]
    pub fn interval_secs(&self) -> u32 {
        self.interval_secs
    }

    #[must_use]
    pub fn timeout_secs(&self) -> u32 {
        self.timeout_secs
    }

    #[must_use]
    pub fn retries(&self) -> u32 {
        self.retries
    }
}

/// A health check command: a shell line, or a compose-style list
/// (`["CMD", ...]` or `["CMD-SHELL", "..."]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum HealthTest {
    Shell(String),
    Exec(Vec<String>),
}

/// `from` depends on `to`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Relationship {
    from: String,
    to: String,
}

impl Relationship {
    #[must_use]
    pub fn from(&self) -> &str {
        &self.from
    }

    #[must_use]
    pub fn to(&self) -> &str {
        &self.to
    }
}

/// Only the version, to pick the shape to read.
#[derive(Deserialize)]
struct VersionDto {
    version: u32,
}

/// Format 1: VMs only.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileV1Dto {
    #[allow(dead_code)] // read by VersionDto
    version: u32,
    vms: Vec<DeployedVm>,
}

/// Format 2, a release (`nix/lib/system/release.nix`).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReleaseDto {
    #[allow(dead_code)] // read by VersionDto
    version: u32,
    system: String,
    environment: String,
    vms: Vec<ReleaseVmDto>,
    model: Model,
}

/// A release VM: like [`DeployedVm`], but its worker may be unset.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ReleaseVmDto {
    id: String,
    worker: Option<String>,
    labels: Vec<String>,
    services: Vec<String>,
    kernel: String,
    initramfs: String,
    cmdline: String,
    cpus: u32,
    #[serde(rename = "memoryMiB")]
    memory_mib: u64,
    disks: Vec<DeployedDisk>,
}

impl ReleaseVmDto {
    fn into_vm(self) -> Result<DeployedVm, String> {
        let Some(worker) = self.worker else {
            return Err(format!(
                "vm {}: no worker; placement by labels isn't available yet, so pin it (vms.{}.worker)",
                self.id, self.id
            ));
        };
        Ok(DeployedVm {
            id: self.id,
            worker,
            kernel: self.kernel,
            initramfs: self.initramfs,
            cmdline: self.cmdline,
            disk: None,
            disks: self.disks,
            cpus: self.cpus,
            memory_mib: self.memory_mib,
            labels: self.labels,
            services: self.services,
        })
    }
}

/// What a run deploys: every VM of the cluster, read from the deployment
/// file at `path`, and for a release (format 2) the system it describes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deployment {
    path: String,
    vms: Vec<DeployedVm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    release: Option<Release>,
}

impl Deployment {
    /// Read the deployment file at store path `path` from its `json`.
    ///
    /// # Errors
    ///
    /// When it is not version 1 or 2, lists no VMs or too many, repeats an
    /// id, a VM is invalid, or the model names what isn't there.
    pub fn parse(path: String, json: &str) -> Result<Self, String> {
        let version: VersionDto =
            serde_json::from_str(json).map_err(|e| format!("deployment file: {e}"))?;
        let (vms, release) = match version.version {
            1 => {
                let file: FileV1Dto =
                    serde_json::from_str(json).map_err(|e| format!("deployment file: {e}"))?;
                if let Some(vm) = file.vms.iter().find(|vm| vm.disk.is_none()) {
                    return Err(format!("deployment file: vm {} has no disk", vm.id));
                }
                (file.vms, None)
            }
            2 => {
                let file: ReleaseDto =
                    serde_json::from_str(json).map_err(|e| format!("release file: {e}"))?;
                let vms = file
                    .vms
                    .into_iter()
                    .map(ReleaseVmDto::into_vm)
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| format!("release file: {e}"))?;
                file.model
                    .check(&vms)
                    .map_err(|e| format!("release file: {e}"))?;
                let release = Release {
                    system: file.system,
                    environment: file.environment,
                    model: file.model,
                };
                (vms, Some(release))
            }
            other => {
                return Err(format!("deployment file: version {other} is not 1 or 2"));
            }
        };
        if vms.is_empty() || vms.len() > MAX_VMS {
            return Err(format!("deployment file: must list 1 to {MAX_VMS} vms"));
        }
        let mut ids = HashSet::with_capacity(vms.len());
        for vm in &vms {
            vm.check().map_err(|e| format!("deployment file: {e}"))?;
            if !ids.insert(vm.id.as_str()) {
                return Err(format!("deployment file: vm id {:?} is repeated", vm.id));
            }
        }
        Ok(Self { path, vms, release })
    }

    /// The deployment file's store path. Why: it names the whole intent,
    /// so deploying it again changes nothing.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Every VM.
    #[must_use]
    pub fn vms(&self) -> &[DeployedVm] {
        &self.vms
    }

    /// The system a release describes; none for format 1.
    #[must_use]
    pub fn release(&self) -> Option<&Release> {
        self.release.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::{DeploySettings, Deployment, DiskRole};
    use crate::domain::run::GitRef;

    fn vm(id: &str) -> String {
        format!(
            r#"{{"id":"{id}","worker":"worker-1","kernel":"/nix/store/k/bzImage","initramfs":"/nix/store/i/initrd","cmdline":"console=ttyS0 init=/nix/store/t/init","disk":"/nix/store/d/nixos.img","cpus":2,"memoryMiB":1024}}"#
        )
    }

    fn file(vms: &[String]) -> String {
        format!(r#"{{"version":1,"vms":[{}]}}"#, vms.join(","))
    }

    #[test]
    fn a_valid_file_parses() {
        let path = String::from("/nix/store/x-procurator-deployment.json");
        let deployment = Deployment::parse(path, &file(&[vm("web"), vm("db")])).unwrap();
        assert_eq!(deployment.vms().len(), 2);
        assert_eq!(deployment.vms()[0].id(), "web");
        assert_eq!(deployment.vms()[0].memory_mib(), 1024);
        let json = serde_json::to_value(&deployment).unwrap();
        assert_eq!(json["path"], "/nix/store/x-procurator-deployment.json");
        assert_eq!(json["vms"][1]["memoryMiB"], 1024);
    }

    #[test]
    fn mistakes_are_named() {
        let bad_path = vm("web").replace("/nix/store/k/bzImage", "/boot/bzImage");
        let cases = [
            (file(&[]), "1 to 256"),
            (file(&[vm("web"), vm("web")]), "repeated"),
            (file(&[vm("Web")]), "vm id"),
            (file(&[bad_path]), "kernel"),
            (
                file(&[vm("web").replace("\"cpus\":2", "\"cpus\":0")]),
                "cpus",
            ),
            (file(&[vm("web").replace("1024", "1")]), "memoryMiB"),
            (file(&[vm("web").replace("worker-1", "a b")]), "worker"),
            (String::from(r#"{"version":3,"vms":[]}"#), "version"),
            (
                file(&[vm("web").replace("\"cpus\"", "\"cpu\"")]),
                "unknown field",
            ),
        ];
        for (json, needle) in cases {
            let error = Deployment::parse(String::new(), &json).unwrap_err();
            assert!(error.contains(needle), "{json}: {error}");
        }
    }

    /// A release (format 2) like `nix/lib/system/release.nix` writes, with
    /// `vm` in place of the one VM's JSON.
    fn release(vm: &str, model: &str) -> String {
        format!(
            r#"{{"version":2,"system":"shop","environment":"prod","vms":[{vm}],"model":{model}}}"#
        )
    }

    const RELEASE_VM: &str = r#"{"id":"all","worker":"worker-1","labels":[],"services":["api","db"],"kernel":"/nix/store/k/bzImage","initramfs":"/nix/store/i/initrd","cmdline":"console=ttyS0 regInfo=/nix/store/r/registration","cpus":2,"memoryMiB":2048,"disks":[{"role":"store","source":"/nix/store/s-store.erofs","readonly":true,"imageType":"raw"},{"role":"volume","serial":"db-data","sizeMiB":512,"readonly":false,"imageType":"raw"}]}"#;
    const MODEL: &str = r#"{"services":[{"name":"api","vm":"all","kind":"app","use":null,"oneShot":false,"ports":{"http":20000},"health":{"test":["CMD-SHELL","curl -fs localhost:20000/health"],"intervalSecs":10,"timeoutSecs":10,"retries":3}},{"name":"db","vm":"all","kind":"ready-made","use":"postgresql","oneShot":false,"ports":{"postgres":5432},"health":null}],"relationships":[{"from":"api","to":"db"}]}"#;

    #[test]
    fn a_release_parses_with_its_disks_and_model() {
        let path = String::from("/nix/store/r-procurator-release-shop-prod.json");
        let deployment = Deployment::parse(path, &release(RELEASE_VM, MODEL)).unwrap();
        let vm = &deployment.vms()[0];
        assert_eq!(vm.id(), "all");
        assert_eq!(vm.disk(), None);
        assert_eq!(vm.disks().len(), 2);
        assert_eq!(vm.disks()[0].role(), DiskRole::Store);
        assert!(vm.disks()[0].readonly());
        assert_eq!(vm.disks()[1].serial(), "db-data");
        assert_eq!(vm.disks()[1].size_mib(), 512);
        assert_eq!(vm.services(), ["api", "db"]);
        let release = deployment.release().unwrap();
        assert_eq!(release.system(), "shop");
        assert_eq!(release.environment(), "prod");
        assert_eq!(release.model().services()[1].uses(), Some("postgresql"));
        assert_eq!(release.model().relationships()[0].to(), "db");
        let api = &release.model().services()[0];
        assert_eq!(api.ports()["http"], 20000);
        assert_eq!(api.health().unwrap().retries(), 3);

        // The event payload carries it whole, and reads back the same.
        let json = serde_json::to_string(&deployment).unwrap();
        assert_eq!(
            serde_json::from_str::<Deployment>(&json).unwrap(),
            deployment
        );
    }

    #[test]
    fn release_mistakes_are_named() {
        let cases = [
            (
                release(
                    &RELEASE_VM.replace(r#""worker":"worker-1""#, r#""worker":null"#),
                    MODEL,
                ),
                "pin it",
            ),
            (
                release(&RELEASE_VM.replace("db-data", "../db"), MODEL),
                "volume serial",
            ),
            (
                release(
                    &RELEASE_VM.replace(r#""sizeMiB":512"#, r#""sizeMiB":0"#),
                    MODEL,
                ),
                "sizeMiB",
            ),
            (
                release(
                    &RELEASE_VM.replace(r#""role":"volume","#, r#""role":"store","#),
                    MODEL,
                ),
                "exactly one root or store disk",
            ),
            (
                release(
                    &RELEASE_VM.replace("/nix/store/s-store.erofs", "/tmp/store"),
                    MODEL,
                ),
                "store path",
            ),
            (
                release(
                    RELEASE_VM,
                    &MODEL.replace(r#""vm":"all","kind":"app""#, r#""vm":"other","kind":"app""#),
                ),
                "unknown vm",
            ),
            (
                release(
                    RELEASE_VM,
                    &MODEL.replace(r#""to":"db""#, r#""to":"redis""#),
                ),
                "unknown service",
            ),
        ];
        for (json, needle) in cases {
            let error = Deployment::parse(String::new(), &json).unwrap_err();
            assert!(error.contains(needle), "{json}: {error}");
        }
    }

    #[test]
    fn only_the_deploy_branch_deploys() {
        let settings =
            DeploySettings::new(String::from("https://deploy.lan/x"), String::from("main"))
                .unwrap();
        let main = GitRef::parse(String::from("refs/heads/main")).unwrap();
        let feature = GitRef::parse(String::from("refs/heads/main-2")).unwrap();
        let tag = GitRef::parse(String::from("refs/tags/main")).unwrap();
        assert!(settings.applies_to(&main));
        assert!(!settings.applies_to(&feature));
        assert!(!settings.applies_to(&tag));
        assert!(DeploySettings::new(String::from("ftp://x"), String::from("main")).is_err());
        assert!(DeploySettings::new(String::from("http://x"), String::from("../x")).is_err());
        assert!(DeploySettings::new(String::from("http://x"), String::new()).is_err());
    }
}
