//! From the file's JSON to a [`Model`]: the syntax (`*Source` types,
//! borrowed from the input), every rule of the spec, then the graph.

use std::borrow::Cow;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fmt;
use std::hash::Hash;

use serde::Deserialize;

use super::{
    Call, Endpoint, Facts, Model, Placement, Port, PortIx, Reload, Route, ScopeId, Secret, Service,
    ServiceIx, Signal, Vm, VmIx, Volume,
};

#[cfg(test)]
pub mod tests;

/// The only schema version accepted.
const VERSION: u64 = 3;
const MAX_NAME: usize = 63;
const MAX_REVISION: usize = 64;
const MAX_VMS: usize = 256;
const MAX_VOLUMES: usize = 16;
const MAX_SERVICES: usize = 1024;
const MAX_SERIAL: usize = 20;
const MAX_VOLUME_MIB: u64 = 1 << 24;
const MAX_CPUS: u64 = 256;
const MIN_MEMORY_MIB: u64 = 64;
const MAX_MEMORY_MIB: u64 = 1 << 20;
const MAX_CMDLINE: usize = 4096;
const STORE: &str = "/nix/store/";
/// Replaced by the runtime with the service's stable config path.
const CONFIG_TOKEN: &str = "${config}";
/// Deepest [`Path`]: `vms[i].services[j].routes[k].port` has 7 segments.
const DEPTH: usize = 8;

impl<'a> Model<'a> {
    /// Read a deployment file and resolve it. Strings borrow from `json`
    /// unless the JSON escapes them.
    ///
    /// # Errors
    /// When `json` isn't a schema 3 file, or breaks one of the spec's rules.
    pub fn parse(json: &'a str) -> Result<Self, ParseError> {
        let shape = |error: serde_json::Error| {
            let near = Near::around(json, &error);
            ParseError::Json(error, near)
        };
        let VersionSource { version } = serde_json::from_str(json).map_err(shape)?;
        if version != VERSION {
            // Why: before the strict parse, so an old file says "version",
            // not "unknown field".
            return Err(ParseError::Version(version));
        }
        let file: FileSource<'a> = serde_json::from_str(json).map_err(shape)?;
        let refuse =
            |invalid: Invalid| ParseError::Invalid(invalid, Box::new(Found::read(json, &invalid)));
        file.check().map_err(refuse)?;
        file.into_model().map_err(refuse)
    }
}

/// Why a file was refused.
#[derive(Debug)]
pub enum ParseError {
    /// Not JSON, or not the schema's shape (unknown or missing fields, wrong types).
    Json(serde_json::Error, Near),
    /// A version other than 3.
    Version(u64),
    /// The shape is right, but a value breaks a rule; with what the file
    /// holds there, for the message.
    Invalid(Invalid, Box<Found>),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json(e, near) => write!(f, "deployment file: {e}{near}"),
            Self::Version(v) => write!(
                f,
                "deployment file: version {v} is not supported; only {VERSION} is"
            ),
            Self::Invalid(invalid, found) => {
                f.write_str("deployment file: ")?;
                invalid.describe(f, Some(found))
            }
        }
    }
}

impl std::error::Error for ParseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Json(e, _) => Some(e),
            Self::Version(_) | Self::Invalid(..) => None,
        }
    }
}

/// The file's text around where the JSON parser stopped, for files written
/// on one line, where a line and column alone do not help.
#[derive(Debug)]
pub struct Near {
    text: Option<String>,
}

impl Near {
    /// Bytes shown before and after the position.
    const BEFORE: usize = 60;
    const AFTER: usize = 30;

    fn around(json: &str, error: &serde_json::Error) -> Self {
        // `line` and `column` count from 1; 0 means no position.
        let text = json
            .lines()
            .nth(error.line().saturating_sub(1))
            .filter(|_| error.line() > 0)
            .map(|line| {
                let at = floor(line, error.column().min(line.len()));
                let start = floor(line, at.saturating_sub(Self::BEFORE));
                let end = floor(line, (at + Self::AFTER).min(line.len()));
                format!(
                    "{}{}⟨here⟩{}{}",
                    if start > 0 { "…" } else { "" },
                    &line[start..at],
                    &line[at..end],
                    if end < line.len() { "…" } else { "" },
                )
            });
        Self { text }
    }
}

/// The last char boundary of `text` at or before `at`.
fn floor(text: &str, mut at: usize) -> usize {
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

impl fmt::Display for Near {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.text {
            Some(text) => write!(f, "\nnear: {text}"),
            None => Ok(()),
        }
    }
}
/// A broken rule and where: `vms[0].services[1].routes[0].host: …`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Invalid {
    path: Path,
    rule: Rule,
}

impl Invalid {
    /// `path (VM "id") is value: rule`, the VM and value when `found` has
    /// them; a repeat names where the value first was and where it must be
    /// unique.
    fn describe(&self, f: &mut fmt::Formatter<'_>, found: Option<&Found>) -> fmt::Result {
        let vm_of = |path: &Path| found.and_then(|found| found.vm(path));
        write!(f, "{}", self.path)?;
        if !self.path.is_vm_id()
            && let Some(id) = vm_of(&self.path)
        {
            write!(f, " (VM \"{id}\")")?;
        }
        if let Some(value) = found.and_then(|found| found.value.as_deref()) {
            write!(f, " is {value}")?;
        }
        let Rule::Repeated { first, within } = self.rule else {
            return write!(f, ": {}", self.rule);
        };
        write!(f, ": already used at {first}")?;
        if first.vm() != self.path.vm()
            && !first.is_vm_id()
            && let Some(id) = vm_of(&first)
        {
            write!(f, " (VM \"{id}\")")?;
        }
        let scope = self.path.prefix(usize::from(within));
        if scope.len == 0 {
            f.write_str("; it must be unique in the file")
        } else {
            write!(f, "; it must be unique in {scope}")
        }
    }
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.describe(f, None)
    }
}

/// What the file holds where a rule failed, read back from its JSON only
/// then: the value at the path, and the ids of the VMs the message names.
#[derive(Debug)]
pub struct Found {
    value: Option<String>,
    vms: Vec<(u16, String)>,
}

impl Found {
    /// Longest value shown, in characters.
    const MAX_VALUE: usize = 80;

    fn read(json: &str, invalid: &Invalid) -> Self {
        let Ok(root) = serde_json::from_str::<serde_json::Value>(json) else {
            return Self {
                value: None,
                vms: Vec::new(),
            };
        };
        let value = invalid.path.lookup(&root).and_then(|value| match value {
            serde_json::Value::String(text) if text.chars().count() > Self::MAX_VALUE => {
                let cut: String = text.chars().take(Self::MAX_VALUE).collect();
                Some(format!("\"{cut}…\""))
            }
            serde_json::Value::String(_)
            | serde_json::Value::Number(_)
            | serde_json::Value::Bool(_) => Some(value.to_string()),
            _ => None,
        });
        let mut indices = vec![invalid.path.vm()];
        if let Rule::Repeated { first, .. } = invalid.rule {
            indices.push(first.vm());
        }
        let vms = indices
            .into_iter()
            .flatten()
            .filter_map(|index| {
                let id = root
                    .get("vms")?
                    .get(usize::from(index))?
                    .get("id")?
                    .as_str()?;
                Some((index, String::from(id)))
            })
            .collect();
        Self { value, vms }
    }

    fn vm(&self, path: &Path) -> Option<&str> {
        let index = path.vm()?;
        self.vms
            .iter()
            .find(|(at, _)| *at == index)
            .map(|(_, id)| id.as_str())
    }
}

/// The rules of the spec's field table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    Version,
    Name,
    Id,
    Length {
        min: usize,
        max: usize,
    },
    Count {
        min: usize,
        max: usize,
    },
    FileServices {
        max: usize,
    },
    Range {
        min: u64,
        max: u64,
    },
    Empty,
    /// The value is already at `first`; it must be unique within the
    /// first `within` segments of the path (0: the file).
    Repeated {
        first: Path,
        within: u8,
    },
    StorePath,
    AbsolutePath,
    Serial,
    OutsidePackage,
    ConfigMissing,
    UnknownPort,
    DerivedHost,
    HttpPath,
    CallTarget,
    UnknownService,
    UnknownCallPort,
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Version => write!(f, "must be {VERSION}"),
            Self::Name => write!(
                f,
                "must match [a-z][a-z0-9-]* and be at most {MAX_NAME} characters"
            ),
            Self::Id => write!(
                f,
                "must be 1 to {MAX_NAME} of a-z 0-9 - and not start with -"
            ),
            Self::Length { min, max } => write!(f, "must be {min} to {max} bytes long"),
            Self::Count { min, max } => write!(f, "must have {min} to {max} entries"),
            Self::FileServices { max } => {
                write!(f, "the file must have at most {max} services in all")
            }
            Self::Range { min, max } => write!(f, "must be {min} to {max}"),
            Self::Empty => f.write_str("must not be empty"),
            Self::Repeated { first, .. } => write!(f, "already used at {first}"),
            Self::StorePath => f.write_str("must be a store path (/nix/store/…)"),
            Self::AbsolutePath => f.write_str("must be an absolute path"),
            Self::Serial => write!(f, "must be 1 to {MAX_SERIAL} of A-Z a-z 0-9 _ -"),
            Self::OutsidePackage => f.write_str("must be inside the service's package"),
            Self::ConfigMissing => write!(f, "is required: the command uses {CONFIG_TOKEN}"),
            Self::UnknownPort => f.write_str("must name a port of the service"),
            Self::DerivedHost | Self::CallTarget => {
                f.write_str("must be <service>.<environment>.<project>")
            }
            Self::HttpPath => f.write_str("must start with /"),
            Self::UnknownService => f.write_str("must name a service of this file"),
            Self::UnknownCallPort => f.write_str("must name a port of the called service"),
        }
    }
}

/// Where in the file a value is, without allocating.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Path {
    segments: [Segment; DEPTH],
    len: usize,
}

/// One step of a [`Path`]. Why 4 bytes: errors stay small enough to return
/// by value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Segment {
    Key(Field),
    Index(u16),
}

/// The file's field names, as JSON spells them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    Calls,
    Facts,
    Cmdline,
    Command,
    Config,
    Cpus,
    Environment,
    Health,
    Host,
    Id,
    Initramfs,
    Kernel,
    MemoryMib,
    Metrics,
    Mount,
    Name,
    Package,
    Path,
    Placement,
    Port,
    Ports,
    Project,
    Revision,
    Routes,
    Secrets,
    Serial,
    Service,
    Services,
    SizeMib,
    Tags,
    Version,
    Vms,
    Volumes,
    Worker,
}

impl Field {
    fn as_str(self) -> &'static str {
        match self {
            Self::Calls => "calls",
            Self::Facts => "facts",
            Self::Cmdline => "cmdline",
            Self::Command => "command",
            Self::Config => "config",
            Self::Cpus => "cpus",
            Self::Environment => "environment",
            Self::Health => "health",
            Self::Host => "host",
            Self::Id => "id",
            Self::Initramfs => "initramfs",
            Self::Kernel => "kernel",
            Self::MemoryMib => "memoryMiB",
            Self::Metrics => "metrics",
            Self::Mount => "mount",
            Self::Name => "name",
            Self::Package => "package",
            Self::Path => "path",
            Self::Placement => "placement",
            Self::Port => "port",
            Self::Ports => "ports",
            Self::Project => "project",
            Self::Revision => "revision",
            Self::Routes => "routes",
            Self::Secrets => "secrets",
            Self::Serial => "serial",
            Self::Service => "service",
            Self::Services => "services",
            Self::SizeMib => "sizeMiB",
            Self::Tags => "tags",
            Self::Version => "version",
            Self::Vms => "vms",
            Self::Volumes => "volumes",
            Self::Worker => "worker",
        }
    }
}

impl Path {
    fn root() -> Self {
        Self {
            segments: [Segment::Index(0); DEPTH],
            len: 0,
        }
    }

    fn push(mut self, segment: Segment) -> Self {
        if let Some(slot) = self.segments.get_mut(self.len) {
            *slot = segment;
            self.len += 1;
        }
        self
    }

    fn key(self, key: Field) -> Self {
        self.push(Segment::Key(key))
    }

    fn index(self, index: usize) -> Self {
        // Why saturate: list lengths are checked before their entries, so
        // a real index never comes near u16::MAX.
        self.push(Segment::Index(u16::try_from(index).unwrap_or(u16::MAX)))
    }

    fn segments(&self) -> &[Segment] {
        &self.segments[..self.len]
    }

    /// The VM the path is in: `vms[i]…` gives `i`.
    fn vm(&self) -> Option<u16> {
        match self.segments() {
            [Segment::Key(Field::Vms), Segment::Index(index), ..] => Some(*index),
            _ => None,
        }
    }

    /// `vms[i].id`, which a VM annotation would only repeat.
    fn is_vm_id(&self) -> bool {
        matches!(
            self.segments(),
            [
                Segment::Key(Field::Vms),
                Segment::Index(_),
                Segment::Key(Field::Id)
            ]
        )
    }

    /// How many segments the path has.
    fn depth(&self) -> u8 {
        // At most `DEPTH`.
        u8::try_from(self.len).unwrap_or(u8::MAX)
    }

    /// The first `len` segments.
    fn prefix(&self, len: usize) -> Self {
        Self {
            len: len.min(self.len),
            ..*self
        }
    }

    /// The JSON value at the path.
    fn lookup<'v>(&self, root: &'v serde_json::Value) -> Option<&'v serde_json::Value> {
        self.segments()
            .iter()
            .try_fold(root, |value, segment| match segment {
                Segment::Key(key) => value.get(key.as_str()),
                Segment::Index(index) => value.get(usize::from(*index)),
            })
    }
}

impl fmt::Display for Path {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, segment) in self.segments.iter().take(self.len).enumerate() {
            match segment {
                Segment::Key(key) if i == 0 => f.write_str(key.as_str())?,
                Segment::Key(key) => write!(f, ".{}", key.as_str())?,
                Segment::Index(index) => write!(f, "[{index}]")?,
            }
        }
        Ok(())
    }
}

fn ensure(ok: bool, path: Path, rule: Rule) -> Result<(), Invalid> {
    if ok {
        Ok(())
    } else {
        Err(Invalid { path, rule })
    }
}

/// `key` is not in `seen` yet; it is then, at `at`. `within` is where it
/// must be unique, for the message.
fn once<K: Eq + Hash>(
    seen: &mut HashMap<K, Path>,
    key: K,
    at: Path,
    within: Path,
) -> Result<(), Invalid> {
    match seen.entry(key) {
        Entry::Occupied(first) => Err(Invalid {
            path: at,
            rule: Rule::Repeated {
                first: *first.get(),
                within: within.depth(),
            },
        }),
        Entry::Vacant(slot) => {
            slot.insert(at);
            Ok(())
        }
    }
}

/// A layer of facts: tags are names, each once; every fact text is set.
fn check_layer(at: Path, tags: &[Text<'_>], facts: &Facts<'_>) -> Result<(), Invalid> {
    let at_tags = at.key(Field::Tags);
    for (i, tag) in tags.iter().enumerate() {
        check_name(at_tags.index(i), tag.as_str())?;
        if let Some(first) = tags[..i]
            .iter()
            .position(|other| other.as_str() == tag.as_str())
        {
            return Err(Invalid {
                path: at_tags.index(i),
                rule: Rule::Repeated {
                    first: at_tags.index(first),
                    within: at.depth(),
                },
            });
        }
    }
    for (_, text) in facts.texts() {
        ensure(!text.is_empty(), at.key(Field::Facts), Rule::Empty)?;
    }
    Ok(())
}

fn check_name(path: Path, name: &str) -> Result<(), Invalid> {
    let ok = name.len() <= MAX_NAME
        && name.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    ensure(ok, path, Rule::Name)
}

fn check_id(path: Path, id: &str) -> Result<(), Invalid> {
    let ok = !id.is_empty()
        && id.len() <= MAX_NAME
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    ensure(ok, path, Rule::Id)
}

fn check_length(path: Path, text: &str, min: usize, max: usize) -> Result<(), Invalid> {
    ensure(
        (min..=max).contains(&text.len()),
        path,
        Rule::Length { min, max },
    )
}

fn check_count(path: Path, count: usize, min: usize, max: usize) -> Result<(), Invalid> {
    ensure((min..=max).contains(&count), path, Rule::Count { min, max })
}

fn check_range(path: Path, value: u64, min: u64, max: u64) -> Result<(), Invalid> {
    ensure((min..=max).contains(&value), path, Rule::Range { min, max })
}

fn check_store_path(path: Path, store_path: &str) -> Result<(), Invalid> {
    let ok = store_path
        .strip_prefix(STORE)
        .is_some_and(|rest| !rest.is_empty())
        && !store_path.contains("..");
    ensure(ok, path, Rule::StorePath)
}

fn check_serial(path: Path, serial: &str) -> Result<(), Invalid> {
    let ok = (1..=MAX_SERIAL).contains(&serial.len())
        && serial
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    ensure(ok, path, Rule::Serial)
}

/// Whether `host` is `<service>.<environment>.<project>`.
/// A call target `<service>.<environment>.<project>`: the service name and its
/// scope, when every part is a name.
fn split_host(host: &str) -> Option<(&str, ScopeId<'_>)> {
    let mut parts = host.split('.');
    let (service, environment, project) = (parts.next()?, parts.next()?, parts.next()?);
    let named = [service, environment, project]
        .iter()
        .all(|part| check_name(Path::root(), part).is_ok());
    (parts.next().is_none() && named).then_some((
        service,
        ScopeId {
            project,
            environment,
        },
    ))
}

fn is_derived_host(host: &str, service: &str, scope: ScopeId<'_>) -> bool {
    host.strip_prefix(service)
        .and_then(|rest| rest.strip_prefix('.'))
        .and_then(|rest| rest.strip_prefix(scope.environment))
        .and_then(|rest| rest.strip_prefix('.'))
        == Some(scope.project)
}

/// A string from the file, borrowed unless JSON escaped it.
#[derive(Deserialize)]
struct Text<'a>(#[serde(borrow)] Cow<'a, str>);

impl Text<'_> {
    fn as_str(&self) -> &str {
        &self.0
    }
}

/// Only the version, read before the strict parse.
#[derive(Deserialize)]
struct VersionSource {
    version: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileSource<'a> {
    version: u64,
    #[serde(borrow)]
    project: Text<'a>,
    #[serde(borrow)]
    environment: Text<'a>,
    #[serde(borrow)]
    revision: Text<'a>,
    #[serde(borrow)]
    vms: Vec<VmSource<'a>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VmSource<'a> {
    #[serde(borrow)]
    id: Text<'a>,
    #[serde(borrow)]
    placement: PlacementSource<'a>,
    cpus: u64,
    #[serde(rename = "memoryMiB")]
    memory_mib: u64,
    #[serde(borrow)]
    kernel: Text<'a>,
    #[serde(borrow)]
    initramfs: Text<'a>,
    #[serde(borrow)]
    cmdline: Text<'a>,
    #[serde(borrow)]
    volumes: Vec<VolumeSource<'a>>,
    #[serde(borrow)]
    services: Vec<ServiceSource<'a>>,
    /// Facts for the atlas (D4); optional, so older files stay valid.
    #[serde(borrow, default)]
    tags: Vec<Text<'a>>,
    #[serde(borrow, default)]
    facts: Facts<'a>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlacementSource<'a> {
    strategy: StrategySource,
    #[serde(borrow)]
    worker: Text<'a>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum StrategySource {
    Static,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VolumeSource<'a> {
    #[serde(borrow)]
    serial: Text<'a>,
    #[serde(rename = "sizeMiB")]
    size_mib: u64,
    #[serde(borrow)]
    mount: Text<'a>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ServiceSource<'a> {
    #[serde(borrow)]
    name: Text<'a>,
    #[serde(borrow)]
    package: Text<'a>,
    #[serde(borrow)]
    command: Vec<Text<'a>>,
    #[serde(borrow, default)]
    config: Option<Text<'a>>,
    #[serde(default)]
    reload: Option<ReloadSource>,
    #[serde(borrow)]
    secrets: Vec<SecretSource<'a>>,
    #[serde(borrow)]
    ports: Vec<PortSource<'a>>,
    #[serde(borrow)]
    routes: Vec<RouteSource<'a>>,
    #[serde(borrow, default)]
    health: Option<EndpointSource<'a>>,
    #[serde(borrow, default)]
    metrics: Option<EndpointSource<'a>>,
    /// Services it calls through the ingress; optional, so older files stay valid.
    #[serde(borrow, default)]
    calls: Vec<CallSource<'a>>,
    #[serde(borrow, default)]
    tags: Vec<Text<'a>>,
    #[serde(borrow, default)]
    facts: Facts<'a>,
}

/// `"restart"` or `{ "signal": … }`.
#[derive(Deserialize)]
#[serde(untagged)]
enum ReloadSource {
    Word(ReloadWord),
    Signal(SignalSource),
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum ReloadWord {
    Restart,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SignalSource {
    signal: Signal,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SecretSource<'a> {
    #[serde(borrow)]
    name: Text<'a>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PortSource<'a> {
    #[serde(borrow)]
    name: Text<'a>,
    port: u16,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CallSource<'a> {
    /// The called service's route host, `<service>.<environment>.<project>`.
    #[serde(borrow)]
    service: Text<'a>,
    #[serde(borrow)]
    port: Text<'a>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RouteSource<'a> {
    #[serde(borrow)]
    host: Text<'a>,
    #[serde(borrow)]
    port: Text<'a>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EndpointSource<'a> {
    #[serde(borrow)]
    port: Text<'a>,
    #[serde(borrow)]
    path: Text<'a>,
}

/// What must be unique across the whole file.
struct FileNames<'s> {
    services: HashMap<&'s str, Path>,
    hosts: HashMap<&'s str, Path>,
}

impl<'a> FileSource<'a> {
    /// Every rule, on borrowed data: nothing is moved until all pass.
    fn check(&self) -> Result<(), Invalid> {
        let root = Path::root();
        ensure(
            self.version == VERSION,
            root.key(Field::Version),
            Rule::Version,
        )?;
        check_name(root.key(Field::Project), self.project.as_str())?;
        check_name(root.key(Field::Environment), self.environment.as_str())?;
        check_length(
            root.key(Field::Revision),
            self.revision.as_str(),
            1,
            MAX_REVISION,
        )?;
        let vms = root.key(Field::Vms);
        check_count(vms, self.vms.len(), 0, MAX_VMS)?;
        let scope = ScopeId {
            project: self.project.as_str(),
            environment: self.environment.as_str(),
        };
        let mut ids = HashMap::with_capacity(self.vms.len());
        let mut names = FileNames {
            services: HashMap::new(),
            hosts: HashMap::new(),
        };
        let mut services = 0usize;
        for (i, vm) in self.vms.iter().enumerate() {
            let at = vms.index(i);
            check_id(at.key(Field::Id), vm.id.as_str())?;
            once(&mut ids, vm.id.as_str(), at.key(Field::Id), root)?;
            vm.check(at, scope, &mut names)?;
            services += vm.services.len();
            ensure(
                services <= MAX_SERVICES,
                at.key(Field::Services),
                Rule::FileServices { max: MAX_SERVICES },
            )?;
        }
        self.check_calls(vms, scope)
    }

    /// Calls into this file's own scope name one of its services and a port
    /// of it; calls to other scopes are checked by [`super::cluster::Cluster`].
    fn check_calls(&self, vms: Path, scope: ScopeId<'_>) -> Result<(), Invalid> {
        for (i, vm) in self.vms.iter().enumerate() {
            let services = vms.index(i).key(Field::Services);
            for (j, service) in vm.services.iter().enumerate() {
                let calls = services.index(j).key(Field::Calls);
                for (k, call) in service.calls.iter().enumerate() {
                    let at = calls.index(k);
                    let Some((name, target)) = split_host(call.service.as_str()) else {
                        continue;
                    };
                    if target != scope {
                        continue;
                    }
                    let called = self
                        .vms
                        .iter()
                        .flat_map(|vm| &vm.services)
                        .find(|s| s.name.as_str() == name);
                    let Some(called) = called else {
                        return Err(Invalid {
                            path: at.key(Field::Service),
                            rule: Rule::UnknownService,
                        });
                    };
                    ensure(
                        called
                            .ports
                            .iter()
                            .any(|p| p.name.as_str() == call.port.as_str()),
                        at.key(Field::Port),
                        Rule::UnknownCallPort,
                    )?;
                }
            }
        }
        Ok(())
    }

    /// Move the checked file into the graph.
    fn into_model(self) -> Result<Model<'a>, Invalid> {
        let mut model = Model {
            project: self.project.0,
            environment: self.environment.0,
            revision: self.revision.0,
            vms: Vec::with_capacity(self.vms.len()),
            volumes: Vec::new(),
            services: Vec::new(),
            secrets: Vec::new(),
            ports: Vec::new(),
            routes: Vec::new(),
            calls: Vec::new(),
        };
        let vms = Path::root().key(Field::Vms);
        for (i, vm) in self.vms.into_iter().enumerate() {
            vm.into_model(vms.index(i), &mut model)?;
        }
        Ok(model)
    }
}

impl<'a> VmSource<'a> {
    fn check<'s>(
        &'s self,
        at: Path,
        scope: ScopeId<'_>,
        names: &mut FileNames<'s>,
    ) -> Result<(), Invalid> {
        let vm = at;
        let placement = at.key(Field::Placement);
        let StrategySource::Static = self.placement.strategy;
        check_id(placement.key(Field::Worker), self.placement.worker.as_str())?;
        check_range(at.key(Field::Cpus), self.cpus, 1, MAX_CPUS)?;
        check_range(
            at.key(Field::MemoryMib),
            self.memory_mib,
            MIN_MEMORY_MIB,
            MAX_MEMORY_MIB,
        )?;
        check_store_path(at.key(Field::Kernel), self.kernel.as_str())?;
        check_store_path(at.key(Field::Initramfs), self.initramfs.as_str())?;
        check_length(
            at.key(Field::Cmdline),
            self.cmdline.as_str(),
            1,
            MAX_CMDLINE,
        )?;

        let volumes = at.key(Field::Volumes);
        check_count(volumes, self.volumes.len(), 0, MAX_VOLUMES)?;
        let mut serials = HashMap::with_capacity(self.volumes.len());
        for (i, volume) in self.volumes.iter().enumerate() {
            let at = volumes.index(i);
            check_serial(at.key(Field::Serial), volume.serial.as_str())?;
            once(
                &mut serials,
                volume.serial.as_str(),
                at.key(Field::Serial),
                vm,
            )?;
            check_range(at.key(Field::SizeMib), volume.size_mib, 1, MAX_VOLUME_MIB)?;
            ensure(
                volume.mount.as_str().starts_with('/'),
                at.key(Field::Mount),
                Rule::AbsolutePath,
            )?;
        }

        check_layer(at, &self.tags, &self.facts)?;
        let services = at.key(Field::Services);
        check_count(services, self.services.len(), 1, MAX_SERVICES)?;
        let mut numbers = HashMap::new();
        for (i, service) in self.services.iter().enumerate() {
            service.check(services.index(i), scope, names, &mut numbers)?;
        }
        Ok(())
    }

    fn into_model(self, at: Path, model: &mut Model<'a>) -> Result<(), Invalid> {
        let vm = VmIx(model.vms.len());
        let cpus = u32::try_from(self.cpus).map_err(|_| Invalid {
            path: at.key(Field::Cpus),
            rule: Rule::Range {
                min: 1,
                max: MAX_CPUS,
            },
        })?;
        let StrategySource::Static = self.placement.strategy;
        model.vms.push(Vm {
            id: self.id.0,
            placement: Placement::Static {
                worker: self.placement.worker.0,
            },
            cpus,
            memory_mib: self.memory_mib,
            kernel: self.kernel.0,
            initramfs: self.initramfs.0,
            cmdline: self.cmdline.0,
            tags: self.tags.into_iter().map(|tag| tag.0).collect(),
            facts: self.facts,
        });
        model
            .volumes
            .extend(self.volumes.into_iter().map(|volume| Volume {
                vm,
                serial: volume.serial.0,
                size_mib: volume.size_mib,
                mount: volume.mount.0,
            }));
        let services = at.key(Field::Services);
        for (i, service) in self.services.into_iter().enumerate() {
            service.into_model(services.index(i), vm, model)?;
        }
        Ok(())
    }
}

impl<'a> ServiceSource<'a> {
    fn check<'s>(
        &'s self,
        at: Path,
        scope: ScopeId<'_>,
        names: &mut FileNames<'s>,
        numbers: &mut HashMap<u16, Path>,
    ) -> Result<(), Invalid> {
        let service = at;
        let name = self.name.as_str();
        check_name(at.key(Field::Name), name)?;
        once(&mut names.services, name, at.key(Field::Name), Path::root())?;
        check_store_path(at.key(Field::Package), self.package.as_str())?;

        let command = at.key(Field::Command);
        let Some(program) = self.command.first() else {
            return Err(Invalid {
                path: command,
                rule: Rule::Empty,
            });
        };
        let inside = program
            .as_str()
            .strip_prefix(self.package.as_str())
            .is_some_and(|rest| rest.starts_with('/'));
        ensure(inside, command.index(0), Rule::OutsidePackage)?;
        let uses_config = self
            .command
            .iter()
            .any(|arg| arg.as_str().contains(CONFIG_TOKEN));
        match &self.config {
            Some(config) => check_store_path(at.key(Field::Config), config.as_str())?,
            None => ensure(!uses_config, at.key(Field::Config), Rule::ConfigMissing)?,
        }

        let secrets = at.key(Field::Secrets);
        let mut secret_names = HashMap::with_capacity(self.secrets.len());
        for (i, secret) in self.secrets.iter().enumerate() {
            let at = secrets.index(i).key(Field::Name);
            check_name(at, secret.name.as_str())?;
            once(&mut secret_names, secret.name.as_str(), at, service)?;
        }

        let ports = at.key(Field::Ports);
        let mut port_names = HashMap::with_capacity(self.ports.len());
        for (i, port) in self.ports.iter().enumerate() {
            let at = ports.index(i);
            check_name(at.key(Field::Name), port.name.as_str())?;
            once(
                &mut port_names,
                port.name.as_str(),
                at.key(Field::Name),
                service,
            )?;
            check_range(
                at.key(Field::Port),
                u64::from(port.port),
                1,
                u64::from(u16::MAX),
            )?;
            // Port numbers are per VM: the service path less `services[j]`.
            once(numbers, port.port, at.key(Field::Port), service.prefix(2))?;
        }

        let routes = at.key(Field::Routes);
        for (i, route) in self.routes.iter().enumerate() {
            let at = routes.index(i);
            ensure(
                port_names.contains_key(route.port.as_str()),
                at.key(Field::Port),
                Rule::UnknownPort,
            )?;
            let host = route.host.as_str();
            ensure(
                is_derived_host(host, name, scope),
                at.key(Field::Host),
                Rule::DerivedHost,
            )?;
            once(&mut names.hosts, host, at.key(Field::Host), Path::root())?;
        }
        self.check_calls(at)?;
        check_layer(at, &self.tags, &self.facts)?;
        self.check_endpoints(at, &port_names)
    }

    /// Health and metrics name a port of the service and an HTTP path.
    fn check_endpoints(&self, at: Path, port_names: &HashMap<&str, Path>) -> Result<(), Invalid> {
        for (key, endpoint) in [
            (Field::Health, &self.health),
            (Field::Metrics, &self.metrics),
        ] {
            if let Some(endpoint) = endpoint {
                let at = at.key(key);
                ensure(
                    port_names.contains_key(endpoint.port.as_str()),
                    at.key(Field::Port),
                    Rule::UnknownPort,
                )?;
                ensure(
                    endpoint.path.as_str().starts_with('/'),
                    at.key(Field::Path),
                    Rule::HttpPath,
                )?;
            }
        }
        Ok(())
    }

    /// Each call names a target `<service>.<environment>.<project>` and a
    /// port, once.
    fn check_calls(&self, service: Path) -> Result<(), Invalid> {
        let calls = service.key(Field::Calls);
        let mut called = HashMap::with_capacity(self.calls.len());
        for (i, call) in self.calls.iter().enumerate() {
            let at = calls.index(i);
            ensure(
                split_host(call.service.as_str()).is_some(),
                at.key(Field::Service),
                Rule::CallTarget,
            )?;
            check_name(at.key(Field::Port), call.port.as_str())?;
            once(
                &mut called,
                (call.service.as_str(), call.port.as_str()),
                at,
                service,
            )?;
        }
        Ok(())
    }

    fn into_model(self, at: Path, vm: VmIx, model: &mut Model<'a>) -> Result<(), Invalid> {
        let service = ServiceIx(model.services.len());
        let first_port = model.ports.len();
        model.ports.extend(self.ports.into_iter().map(|port| Port {
            service,
            name: port.name.0,
            number: port.port,
        }));
        let ports = &model.ports[first_port..];
        let port_of = |path: Path, name: &str| {
            ports
                .iter()
                .position(|port| port.name == name)
                .map(|i| PortIx(first_port + i))
                .ok_or(Invalid {
                    path,
                    rule: Rule::UnknownPort,
                })
        };

        let routes = at.key(Field::Routes);
        for (i, route) in self.routes.into_iter().enumerate() {
            let port = port_of(routes.index(i).key(Field::Port), route.port.as_str())?;
            model.routes.push(Route {
                port,
                host: route.host.0,
            });
        }
        let endpoint = |key: Field, source: Option<EndpointSource<'a>>| {
            source
                .map(|e| {
                    port_of(at.key(key).key(Field::Port), e.port.as_str()).map(|port| Endpoint {
                        port,
                        path: e.path.0,
                    })
                })
                .transpose()
        };
        let health = endpoint(Field::Health, self.health)?;
        let metrics = endpoint(Field::Metrics, self.metrics)?;

        model
            .secrets
            .extend(self.secrets.into_iter().map(|secret| Secret {
                service,
                name: secret.name.0,
            }));
        model.calls.extend(self.calls.into_iter().map(|call| Call {
            service,
            target: call.service.0,
            port: call.port.0,
        }));
        let reload = match self.reload {
            None | Some(ReloadSource::Word(ReloadWord::Restart)) => Reload::Restart,
            Some(ReloadSource::Signal(source)) => Reload::Signal(source.signal),
        };
        model.services.push(Service {
            vm,
            name: self.name.0,
            package: self.package.0,
            command: self.command.into_iter().map(|arg| arg.0).collect(),
            config: self.config.map(|config| config.0),
            reload,
            health,
            metrics,
            tags: self.tags.into_iter().map(|tag| tag.0).collect(),
            facts: self.facts,
        });
        Ok(())
    }
}
