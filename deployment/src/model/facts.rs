//! Layered facts (decision D4): what a service is, for people and the atlas,
//! never for the worker. Each fact can be set by the cluster's defaults, by
//! a tag (a named bundle of facts the cluster defines), by the VM and by the
//! service; the most specific wins (D4a: defaults < tags in listed order <
//! VM < service), and every effective value keeps where it came from.

use std::borrow::Cow;
use std::fmt;

use serde::Deserialize;

use super::{Model, ServiceId, ServiceIx};

/// The facts one layer sets; every field optional.
#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Facts<'a> {
    /// A directory group.
    #[serde(borrow, default)]
    owner: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    zone: Option<Cow<'a, str>>,
    /// Of the service's ports, e.g. `http`, `grpc`, `postgres`.
    #[serde(borrow, default)]
    protocol: Option<Cow<'a, str>>,
    /// How callers authenticate, e.g. `jwt`, `mtls`, `password`, `none`.
    #[serde(borrow, default)]
    auth: Option<Cow<'a, str>>,
    /// Data classes it holds, e.g. `pii`, `payments`.
    #[serde(borrow, default)]
    data: Option<Vec<Cow<'a, str>>>,
    /// Systems outside the cluster it talks to.
    #[serde(borrow, default)]
    external: Option<Vec<External<'a>>>,
}

impl Facts<'_> {
    /// Each set value's name and text: for the parser's checks.
    pub fn texts(&self) -> impl Iterator<Item = (&'static str, &str)> {
        [
            ("owner", self.owner.as_deref()),
            ("zone", self.zone.as_deref()),
            ("protocol", self.protocol.as_deref()),
            ("auth", self.auth.as_deref()),
        ]
        .into_iter()
        .filter_map(|(name, value)| value.map(|value| (name, value)))
        .chain(
            self.data
                .iter()
                .flatten()
                .map(|class| ("data", class.as_ref())),
        )
        .chain(self.external.iter().flatten().flat_map(|external| {
            [
                ("external.name", external.name.as_ref()),
                ("external.host", external.host.as_ref()),
            ]
        }))
    }

    /// Each fact `self` and `other` set differently: name, old, new.
    pub fn pairs<'x>(
        &'x self,
        other: &'x Facts<'x>,
    ) -> impl Iterator<Item = (&'static str, Option<Value<'x>>, Option<Value<'x>>)> {
        Name::ALL.into_iter().filter_map(move |name| {
            let (old, new) = (self.value(name), other.value(name));
            (old != new).then_some((name.as_str(), old, new))
        })
    }

    fn value(&self, name: Name) -> Option<Value<'_>> {
        match name {
            Name::Owner => self.owner.as_deref().map(Value::Text),
            Name::Zone => self.zone.as_deref().map(Value::Text),
            Name::Protocol => self.protocol.as_deref().map(Value::Text),
            Name::Auth => self.auth.as_deref().map(Value::Text),
            Name::Data => self.data.as_deref().map(Value::List),
            Name::External => self.external.as_deref().map(Value::External),
        }
    }
}

/// A system outside the cluster.
#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct External<'a> {
    #[serde(borrow)]
    name: Cow<'a, str>,
    #[serde(borrow)]
    host: Cow<'a, str>,
    port: u16,
}

impl External<'_> {
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }
}

/// The cluster's layer: defaults for every service, and the tags files may
/// list. From platform config, as JSON:
/// `{ "defaults": { … }, "tags": { "<name>": { … } } }`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings<'s> {
    #[serde(borrow, default)]
    defaults: Facts<'s>,
    /// Tag name → its facts, in name order.
    #[serde(borrow, default)]
    tags: Vec<Tag<'s>>,
}

/// A named bundle of facts.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tag<'s> {
    #[serde(borrow)]
    name: Cow<'s, str>,
    #[serde(borrow)]
    facts: Facts<'s>,
}

/// Why settings or a file's facts were refused.
#[derive(Debug)]
pub enum FactsError {
    /// The settings are not the expected JSON.
    Settings(serde_json::Error),
    /// Two tags share a name.
    RepeatedTag(String),
    /// A VM or service lists a tag the settings do not define.
    UnknownTag { service: String, tag: String },
    /// An owner is not a directory group.
    UnknownGroup { service: String, group: String },
}

impl fmt::Display for FactsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Settings(error) => write!(f, "fact settings: {error}"),
            Self::RepeatedTag(tag) => write!(f, "fact settings: tag {tag} is defined twice"),
            Self::UnknownTag { service, tag } => {
                write!(
                    f,
                    "service {service} lists tag {tag}, which the cluster does not define"
                )
            }
            Self::UnknownGroup { service, group } => {
                write!(
                    f,
                    "service {service} is owned by {group}, which is not a directory group"
                )
            }
        }
    }
}

impl std::error::Error for FactsError {}

/// One fact's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Name {
    Owner,
    Zone,
    Protocol,
    Auth,
    Data,
    External,
}

impl Name {
    const ALL: [Self; 6] = [
        Self::Owner,
        Self::Zone,
        Self::Protocol,
        Self::Auth,
        Self::Data,
        Self::External,
    ];

    fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Zone => "zone",
            Self::Protocol => "protocol",
            Self::Auth => "auth",
            Self::Data => "data",
            Self::External => "external",
        }
    }
}

/// An effective value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Value<'r> {
    Text(&'r str),
    List(&'r [Cow<'r, str>]),
    External(&'r [External<'r>]),
}

impl fmt::Display for Value<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(text) => f.write_str(text),
            Self::List(items) => {
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    f.write_str(item)?;
                }
                Ok(())
            }
            Self::External(items) => {
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{} {}:{}", item.name, item.host, item.port)?;
                }
                Ok(())
            }
        }
    }
}

/// The layer a value came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source<'r> {
    Default,
    Tag(&'r str),
    Vm,
    Service,
}

impl fmt::Display for Source<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Default => f.write_str("cluster default"),
            Self::Tag(tag) => write!(f, "tag {tag}"),
            Self::Vm => f.write_str("VM"),
            Self::Service => f.write_str("service"),
        }
    }
}

/// One effective fact of a service.
#[derive(Debug, Clone, Copy)]
pub struct Fact<'r> {
    name: &'static str,
    value: Value<'r>,
    source: Source<'r>,
}

impl<'r> Fact<'r> {
    #[must_use]
    pub fn name(&self) -> &'static str {
        self.name
    }

    #[must_use]
    pub fn value(&self) -> Value<'r> {
        self.value
    }

    #[must_use]
    pub fn source(&self) -> Source<'r> {
        self.source
    }
}

/// A service's effective facts and tags.
#[derive(Debug)]
pub struct ServiceFacts<'r> {
    service: ServiceId<'r>,
    facts: Vec<Fact<'r>>,
    /// The VM's tags, then the service's.
    tags: Vec<&'r str>,
}

impl<'r> ServiceFacts<'r> {
    #[must_use]
    pub fn service(&self) -> ServiceId<'r> {
        self.service
    }

    #[must_use]
    pub fn facts(&self) -> &[Fact<'r>] {
        &self.facts
    }

    #[must_use]
    pub fn tags(&self) -> &[&'r str] {
        &self.tags
    }
}

impl<'s> Settings<'s> {
    /// Reads the settings JSON.
    ///
    /// # Errors
    ///
    /// When it is not the settings' JSON, or a tag is defined twice.
    pub fn parse(text: &'s str) -> Result<Self, FactsError> {
        let settings: Self = serde_json::from_str(text).map_err(FactsError::Settings)?;
        for (i, tag) in settings.tags.iter().enumerate() {
            if settings.tags[..i]
                .iter()
                .any(|other| other.name == tag.name)
            {
                return Err(FactsError::RepeatedTag(tag.name.to_string()));
            }
        }
        Ok(settings)
    }

    fn tag(&self, name: &str) -> Option<&Facts<'s>> {
        self.tags
            .iter()
            .find(|tag| tag.name == name)
            .map(|tag| &tag.facts)
    }

    /// The effective facts of every service of `model`. `is_group` says
    /// whether an owner is a directory group; `None` checks no owner (no
    /// directory configured).
    ///
    /// # Errors
    ///
    /// When a VM or service lists an undefined tag, or an effective owner
    /// is not a group.
    pub fn resolve<'r>(
        &'r self,
        model: &'r Model<'r>,
        is_group: Option<&dyn Fn(&str) -> bool>,
    ) -> Result<Vec<ServiceFacts<'r>>, FactsError> {
        let mut out = Vec::with_capacity(model.services.len());
        for (index, service) in model.services.iter().enumerate() {
            let vm = &model.vms[service.vm.0];
            let id = model.service_id(ServiceIx(index));
            let tags: Vec<&'r str> = vm
                .tags
                .iter()
                .chain(&service.tags)
                .map(AsRef::as_ref)
                .collect();
            let mut layers: Vec<(Source<'r>, &'r Facts<'r>)> =
                vec![(Source::Default, &self.defaults)];
            for tag in &tags {
                let facts = self.tag(tag).ok_or_else(|| FactsError::UnknownTag {
                    service: id.to_string(),
                    tag: String::from(*tag),
                })?;
                layers.push((Source::Tag(tag), facts));
            }
            layers.push((Source::Vm, &vm.facts));
            layers.push((Source::Service, &service.facts));
            let mut facts = Vec::new();
            for name in Name::ALL {
                let found = layers
                    .iter()
                    .rev()
                    .find_map(|(source, facts)| facts.value(name).map(|value| (*source, value)));
                if let Some((source, value)) = found {
                    if let (Name::Owner, Value::Text(group), Some(is_group)) =
                        (name, value, is_group)
                        && !is_group(group)
                    {
                        return Err(FactsError::UnknownGroup {
                            service: id.to_string(),
                            group: String::from(group),
                        });
                    }
                    facts.push(Fact {
                        name: name.as_str(),
                        value,
                        source,
                    });
                }
            }
            out.push(ServiceFacts {
                service: id,
                facts,
                tags,
            });
        }
        Ok(out)
    }
}
