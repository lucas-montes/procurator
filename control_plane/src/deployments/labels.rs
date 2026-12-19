//! The label index: every store path a kept generation names, mapped to
//! the scope, generation and revision that first introduced it.
//! Why: what a worker reports names store paths; the index turns them back
//! into the deployment they came from (the labels on metrics and logs).

use std::collections::BTreeMap;

use deployment::Model;

use super::nix::top_level;

/// Where a store path came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Label {
    project: String,
    environment: String,
    generation: u64,
    revision: String,
}

impl Label {
    #[must_use]
    pub fn project(&self) -> &str {
        &self.project
    }

    #[must_use]
    pub fn environment(&self) -> &str {
        &self.environment
    }

    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    #[must_use]
    pub fn revision(&self) -> &str {
        &self.revision
    }
}

/// Top-level store path → its label.
#[derive(Debug, Default)]
pub struct Labels(BTreeMap<String, Label>);

impl Labels {
    /// Forget every label; the index is rebuilt from the kept generations.
    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// Label generation `generation`'s file at `file_path` and every store
    /// path `model` names, unless an earlier generation already did.
    /// Generations are added oldest first, per scope.
    pub fn add(&mut self, generation: u64, file_path: &str, model: &Model<'_>) {
        let paths = std::iter::once(file_path)
            .chain(model.store_paths())
            .filter_map(top_level);
        for path in paths {
            if self.0.contains_key(path) {
                continue;
            }
            self.0.insert(
                String::from(path),
                Label {
                    project: String::from(model.project()),
                    environment: String::from(model.environment()),
                    generation,
                    revision: String::from(model.revision()),
                },
            );
        }
    }

    /// The label of `path`, or of the store path it lies in.
    #[must_use]
    pub fn get(&self, path: &str) -> Option<&Label> {
        top_level(path).and_then(|top| self.0.get(top))
    }
}
