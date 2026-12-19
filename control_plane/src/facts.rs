//! The cluster's layer of facts (D4): defaults and tag definitions from
//! platform config, plus the directory's groups that owners must name.
//! Checked on publish; resolved into the topology.

use std::path::Path;

use deployment::{FactsError, Model, ServiceFacts, Settings};

/// The settings JSON, kept as text: `Settings` borrows from it.
#[derive(Debug)]
pub struct FactRules {
    settings: String,
    /// Directory group ids; none: no directory, owners unchecked.
    groups: Option<Vec<String>>,
}

impl Default for FactRules {
    fn default() -> Self {
        Self {
            settings: String::from("{}"),
            groups: None,
        }
    }
}

/// Why the fact settings did not load.
#[derive(Debug)]
pub enum FactRulesError {
    Read(String),
    Invalid(FactsError),
}

impl std::fmt::Display for FactRulesError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Read(error) => write!(f, "fact settings: {error}"),
            Self::Invalid(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for FactRulesError {}

impl FactRules {
    /// Reads and checks the settings file (none: no defaults, no tags).
    /// `groups` are the directory's group ids, when there is a directory.
    ///
    /// # Errors
    ///
    /// When the file is unreadable or not valid settings.
    pub fn load(path: Option<&Path>, groups: Option<Vec<String>>) -> Result<Self, FactRulesError> {
        let settings = match path {
            Some(path) => std::fs::read_to_string(path)
                .map_err(|e| FactRulesError::Read(format!("{}: {e}", path.display())))?,
            None => String::from("{}"),
        };
        Settings::parse(&settings).map_err(FactRulesError::Invalid)?;
        Ok(Self { settings, groups })
    }

    /// The effective facts of `model`'s services, checking its tags and
    /// owners.
    ///
    /// # Errors
    ///
    /// When it lists an undefined tag or an owner that is no group.
    pub fn check(&self, model: &Model<'_>) -> Result<(), FactsError> {
        self.with(model, |_| ())
    }

    /// Runs `read` on `model`'s effective facts, or on none when they no
    /// longer resolve (the settings changed since it was published).
    pub fn read<R>(&self, model: &Model<'_>, mut read: impl FnMut(&[ServiceFacts<'_>]) -> R) -> R {
        match self.with(model, &mut read) {
            Ok(out) => out,
            Err(_) => read(&[]),
        }
    }

    fn with<R>(
        &self,
        model: &Model<'_>,
        read: impl FnOnce(&[ServiceFacts<'_>]) -> R,
    ) -> Result<R, FactsError> {
        let settings = Settings::parse(&self.settings)?;
        let is_group = |group: &str| {
            self.groups
                .as_ref()
                .is_some_and(|groups| groups.iter().any(|id| id == group))
        };
        let check: Option<&dyn Fn(&str) -> bool> = self.groups.as_ref().map(|_| &is_group as _);
        let facts = settings.resolve(model, check)?;
        Ok(read(&facts))
    }
}
