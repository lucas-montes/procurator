//! The specs this worker applied, one file per VM (`<dir>/<key>.spec`, a
//! canonical Cap'n Proto `VmSpec`). Each command that changes a VM edits
//! its file, so a restarted worker brings its VMs back as they were before
//! the control plane is reachable.

use std::path::PathBuf;

use capnp::{
    message::{Builder, HeapAllocator, ReaderOptions},
    serialize,
    traits::Owned,
};
use commands::common_capnp::{call, endpoint, port, route, service, vm_spec};

/// Ending of a spec file.
const EXTENSION: &str = "spec";

/// Failures reading or writing a spec file.
#[derive(Debug)]
pub enum AppliedError {
    Io(std::io::Error),
    Capnp(capnp::Error),
    /// No spec was applied for this key.
    Missing(String),
}

impl std::fmt::Display for AppliedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "applied spec: {error}"),
            Self::Capnp(error) => write!(f, "applied spec: {error}"),
            Self::Missing(key) => write!(f, "no spec applied for {key}"),
        }
    }
}

impl std::error::Error for AppliedError {}

impl From<std::io::Error> for AppliedError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<capnp::Error> for AppliedError {
    fn from(error: capnp::Error) -> Self {
        Self::Capnp(error)
    }
}

/// The directory of applied specs.
#[derive(Debug, Clone)]
pub struct Applied {
    dir: PathBuf,
}

impl Applied {
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// Where the specs are kept.
    #[must_use]
    pub fn dir(&self) -> &std::path::Path {
        &self.dir
    }

    fn path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.{EXTENSION}"))
    }

    /// The keys of every applied VM.
    ///
    /// # Errors
    ///
    /// When the directory can't be read; a missing one holds none.
    pub fn keys(&self) -> Result<Vec<String>, AppliedError> {
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut keys = Vec::new();
        for entry in entries {
            let path = entry?.path();
            if path.extension().is_some_and(|ending| ending == EXTENSION)
                && let Some(key) = path.file_stem().and_then(|stem| stem.to_str())
            {
                keys.push(key.to_owned());
            }
        }
        keys.sort();
        Ok(keys)
    }

    /// The stored spec of `key`, as message bytes.
    ///
    /// # Errors
    ///
    /// When it can't be read; [`AppliedError::Missing`] when there is none.
    pub fn read(&self, key: &str) -> Result<Vec<u8>, AppliedError> {
        match std::fs::read(self.path(key)) {
            Ok(bytes) => Ok(bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Err(AppliedError::Missing(key.to_owned()))
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Stores `spec` as the applied spec of `key`.
    ///
    /// # Errors
    ///
    /// When it can't be written.
    pub fn save<B: Owned>(
        &self,
        key: &str,
        spec: vm_spec::Reader<'_, B>,
    ) -> Result<(), AppliedError> {
        self.write(key, &canonical(spec)?)
    }

    /// Whether `spec` is the one applied for `key`.
    ///
    /// # Errors
    ///
    /// When the stored one can't be read.
    pub fn same<B: Owned>(
        &self,
        key: &str,
        spec: vm_spec::Reader<'_, B>,
    ) -> Result<bool, AppliedError> {
        let stored = match self.read(key) {
            Ok(stored) => stored,
            Err(AppliedError::Missing(_)) => return Ok(false),
            Err(error) => return Err(error),
        };
        Ok(serialize::write_message_to_words(&canonical(spec)?) == stored)
    }

    /// Forgets `key`.
    ///
    /// # Errors
    ///
    /// When its file can't be removed.
    pub fn remove(&self, key: &str) -> Result<(), AppliedError> {
        match std::fs::remove_file(self.path(key)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    /// Rewrites the spec of `key`: `edit` gets the stored spec and a copy
    /// of it to change.
    ///
    /// # Errors
    ///
    /// When there is none, it can't be read or written, or `edit` fails.
    pub fn edit<B: Owned>(
        &self,
        key: &str,
        edit: impl FnOnce(vm_spec::Reader<'_, B>, vm_spec::Builder<'_, B>) -> capnp::Result<()>,
    ) -> Result<(), AppliedError> {
        let bytes = self.read(key)?;
        let stored =
            serialize::read_message_from_flat_slice(&mut &bytes[..], ReaderOptions::new())?;
        let old: vm_spec::Reader<'_, B> = stored.get_root()?;
        let mut message = Builder::new_default();
        message.set_root::<vm_spec::Owned<B>>(old)?;
        edit(old, message.get_root()?)?;
        self.write(
            key,
            &canonical(message.get_root_as_reader::<vm_spec::Reader<'_, B>>()?)?,
        )
    }

    /// Writes through a temporary file, so a crash leaves the old spec or
    /// the new one.
    fn write(&self, key: &str, message: &Builder<HeapAllocator>) -> Result<(), AppliedError> {
        std::fs::create_dir_all(&self.dir)?;
        let path = self.path(key);
        let partial = self.dir.join(format!(".{key}.{EXTENSION}.partial"));
        std::fs::write(&partial, serialize::write_message_to_words(message))?;
        std::fs::rename(&partial, &path)?;
        Ok(())
    }
}

/// `spec` alone in a canonical message: one encoding per spec, so equal
/// specs have equal bytes.
fn canonical<B: Owned>(spec: vm_spec::Reader<'_, B>) -> capnp::Result<Builder<HeapAllocator>> {
    let mut message = Builder::new_default();
    message.set_root_canonical::<vm_spec::Owned<B>>(spec)?;
    Ok(message)
}

fn name_of(service: service::Reader<'_>) -> Option<&str> {
    service.get_name().ok().and_then(|name| name.to_str().ok())
}

/// Puts `service` in place of the one with its name, or adds it.
///
/// # Errors
///
/// When the stored spec or `service` can't be read.
pub fn put_service<B: Owned>(
    old: vm_spec::Reader<'_, B>,
    spec: vm_spec::Builder<'_, B>,
    service: service::Reader<'_>,
) -> capnp::Result<()> {
    let name = service.get_name()?.to_str()?;
    let services = old.get_services()?;
    let replaces = services.iter().any(|kept| name_of(kept) == Some(name));
    let count = services.len() + u32::from(!replaces);
    let mut list = spec.init_services(count);
    for (index, kept) in (0..).zip(services.iter()) {
        if name_of(kept) == Some(name) {
            list.set_with_caveats(index, service)?;
        } else {
            list.set_with_caveats(index, kept)?;
        }
    }
    if !replaces {
        list.set_with_caveats(count - 1, service)?;
    }
    Ok(())
}

/// Drops the service `name` and its routes.
///
/// # Errors
///
/// When the stored spec can't be read.
pub fn drop_service<B: Owned>(
    old: vm_spec::Reader<'_, B>,
    mut spec: vm_spec::Builder<'_, B>,
    name: &str,
) -> capnp::Result<()> {
    let kept: Vec<_> = old
        .get_services()?
        .iter()
        .filter(|kept| name_of(*kept) != Some(name))
        .collect();
    let mut list = spec
        .reborrow()
        .init_services(u32::try_from(kept.len()).unwrap_or(u32::MAX));
    for (index, service) in (0..).zip(kept) {
        list.set_with_caveats(index, service)?;
    }
    set_routes(old, spec, name, None)
}

/// Sets the config and reload signal of the service `name`.
///
/// # Errors
///
/// When the service is not in the spec.
pub fn reload_service<B: Owned>(
    spec: vm_spec::Builder<'_, B>,
    name: &str,
    config: &str,
    signal: &str,
) -> capnp::Result<()> {
    let mut services = spec.get_services()?;
    for index in 0..services.len() {
        let mut service = services.reborrow().get(index);
        if service.reborrow_as_reader().get_name()?.to_str()? == name {
            service.set_config(config);
            service.set_reload_signal(signal);
            return Ok(());
        }
    }
    Err(capnp::Error::failed(format!("no service {name}")))
}

/// What `updateService` changes.
pub struct Update<'a> {
    ports: capnp::struct_list::Reader<'a, port::Owned>,
    routes: capnp::struct_list::Reader<'a, route::Owned>,
    calls: capnp::struct_list::Reader<'a, call::Owned>,
    health: Option<endpoint::Reader<'a>>,
    metrics: Option<endpoint::Reader<'a>>,
}

impl<'a> Update<'a> {
    /// Reads an `UpdateCommand`.
    ///
    /// # Errors
    ///
    /// When a field can't be read.
    pub fn read(
        command: commands::common_capnp::update_command::Reader<'a>,
    ) -> capnp::Result<Self> {
        Ok(Self {
            ports: command.get_ports()?,
            routes: command.get_routes()?,
            calls: command.get_calls()?,
            health: if command.has_health() {
                Some(command.get_health()?)
            } else {
                None
            },
            metrics: if command.has_metrics() {
                Some(command.get_metrics()?)
            } else {
                None
            },
        })
    }

    pub fn routes(&self) -> capnp::struct_list::Reader<'a, route::Owned> {
        self.routes
    }
}

/// Sets the ports, calls, health and metrics of the service `name`, and
/// replaces its routes.
///
/// # Errors
///
/// When the service is not in the spec.
pub fn update_service<B: Owned>(
    old: vm_spec::Reader<'_, B>,
    mut spec: vm_spec::Builder<'_, B>,
    name: &str,
    update: &Update<'_>,
) -> capnp::Result<()> {
    let services = old.get_services()?;
    if !services.iter().any(|kept| name_of(kept) == Some(name)) {
        return Err(capnp::Error::failed(format!("no service {name}")));
    }
    let mut list = spec.reborrow().init_services(services.len());
    for (index, kept) in (0..).zip(services.iter()) {
        if name_of(kept) != Some(name) {
            list.set_with_caveats(index, kept)?;
            continue;
        }
        // Why field by field: an unset endpoint must stay unset, and a
        // struct field can't be cleared once copied.
        let mut service = list.reborrow().get(index);
        service.set_name(kept.get_name()?);
        service.set_package(kept.get_package()?);
        service.set_command(kept.get_command()?)?;
        service.set_config(kept.get_config()?);
        service.set_reload_signal(kept.get_reload_signal()?);
        service.set_secrets(kept.get_secrets()?)?;
        service.set_ports(update.ports)?;
        service.set_calls(update.calls)?;
        if let Some(health) = update.health {
            service.set_health(health)?;
        }
        if let Some(metrics) = update.metrics {
            service.set_metrics(metrics)?;
        }
    }
    set_routes(old, spec, name, Some(update.routes))
}

/// Replaces the routes of the service `name` with `routes` (none: drops them).
fn set_routes<B: Owned>(
    old: vm_spec::Reader<'_, B>,
    spec: vm_spec::Builder<'_, B>,
    name: &str,
    routes: Option<capnp::struct_list::Reader<'_, route::Owned>>,
) -> capnp::Result<()> {
    let kept: Vec<_> = old
        .get_routes()?
        .iter()
        .filter(|route| {
            route
                .get_service()
                .ok()
                .and_then(|service| service.to_str().ok())
                != Some(name)
        })
        .collect();
    let added = routes.map_or(0, |routes| routes.len());
    let mut list = spec.init_routes(u32::try_from(kept.len()).unwrap_or(u32::MAX) + added);
    let mut index = 0;
    for route in kept {
        list.set_with_caveats(index, route)?;
        index += 1;
    }
    for route in routes.into_iter().flatten() {
        list.set_with_caveats(index, route)?;
        index += 1;
    }
    Ok(())
}
