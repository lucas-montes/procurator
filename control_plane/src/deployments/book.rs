//! [`Deployments`]: publish, roll back and read each scope's generations.
//!
//! A publish realises the file from the cache, has the node check it
//! against every other scope and the workers, roots it in the cache, makes
//! it the scope's next profile generation, labels its store paths, installs
//! it in the node, and prunes the generations past the retention.

use deployment::Model;

use super::cache_roots::CacheRoots;
use super::config::DeploymentsConfig;
use super::error::DeployError;
use super::labels::{Label, Labels};
use super::nix::{NixStore, base_name, read_file};
use super::profiles::{Link, Profiles, Scope};
use crate::dto::{Installed, NodeError, NodeEvent, NodeMessenger, NodeReply};

/// What a publish or rollback made current.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Published {
    scope: Scope,
    generation: u64,
    changed: bool,
}

impl Published {
    #[must_use]
    pub fn project(&self) -> &str {
        self.scope.project()
    }

    #[must_use]
    pub fn environment(&self) -> &str {
        self.scope.environment()
    }

    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether it was not current before.
    #[must_use]
    pub fn changed(&self) -> bool {
        self.changed
    }
}

/// One kept generation of a scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenerationInfo {
    link: Link,
    revision: String,
    current: bool,
}

impl GenerationInfo {
    #[must_use]
    pub fn link(&self) -> &Link {
        &self.link
    }

    /// The file's revision; `unknown` when the file no longer reads.
    #[must_use]
    pub fn revision(&self) -> &str {
        &self.revision
    }

    #[must_use]
    pub fn current(&self) -> bool {
        self.current
    }
}

/// One generation's file.
#[derive(Debug)]
pub struct DeploymentFile {
    link: Link,
    revision: String,
    file: String,
}

impl DeploymentFile {
    #[must_use]
    pub fn link(&self) -> &Link {
        &self.link
    }

    #[must_use]
    pub fn revision(&self) -> &str {
        &self.revision
    }

    #[must_use]
    pub fn file(&self) -> &str {
        &self.file
    }
}

/// A file that does not parse, as a caller error.
fn unparsable(error: impl std::fmt::Display) -> DeployError {
    DeployError::Invalid(error.to_string())
}

/// Every scope's profile, the host store, the cache roots and the labels.
#[derive(Debug)]
pub struct Deployments {
    profiles: Profiles,
    store: NixStore,
    roots: Option<CacheRoots>,
    retention: usize,
    labels: Labels,
    messenger: NodeMessenger,
}

impl Deployments {
    /// Deployments of `config`, installed in the node behind `messenger`.
    /// Call [`Self::load`] once the node runs.
    ///
    /// # Errors
    ///
    /// When the cache token file cannot be read.
    pub fn new(config: &DeploymentsConfig, messenger: NodeMessenger) -> Result<Self, DeployError> {
        let roots = match config.cache() {
            Some(cache) => CacheRoots::open(cache)?,
            None => None,
        };
        Ok(Self {
            profiles: Profiles::new(config.profiles_dir()),
            store: NixStore::new(config.profiles_dir(), config.cache()),
            roots,
            retention: usize::try_from(config.retention()).unwrap_or(usize::MAX),
            labels: Labels::default(),
            messenger,
        })
    }

    /// Install every scope's current generation in the node and build the
    /// label index from the profiles.
    /// Why: the profiles are the record; nothing else survives a restart.
    ///
    /// # Errors
    ///
    /// When a profile cannot be read or the node is gone.
    pub async fn load(&mut self) -> Result<(), DeployError> {
        self.rebuild_labels().await?;
        for scope in self.profiles.scopes().await? {
            let Some(current) = self.profiles.current(&scope).await? else {
                continue;
            };
            let links = self.profiles.generations(&scope).await?;
            let Some(link) = links.iter().find(|link| link.number() == current) else {
                continue;
            };
            match read_file(link.path()).await {
                Ok(file) => self.install(link.number(), link.path(), file).await?,
                Err(error) => tracing::error!(
                    project = scope.project(),
                    environment = scope.environment(),
                    %error,
                    "current generation not loaded"
                ),
            }
        }
        Ok(())
    }

    /// Ask the node.
    async fn node(&self, event: NodeEvent) -> Result<NodeReply, DeployError> {
        match self.messenger.request(event).await {
            Ok(Ok(reply)) => Ok(reply),
            Ok(Err(NodeError::Invalid(reason))) => Err(DeployError::Invalid(reason)),
            Ok(Err(other)) => Err(DeployError::Invalid(other.to_string())),
            Err(error) => Err(DeployError::Node(error.to_string())),
        }
    }

    /// Have the node check `file`; hands it back.
    async fn validate(&self, file: String) -> Result<String, DeployError> {
        match self.node(NodeEvent::Validate { file }).await? {
            NodeReply::Valid(file) => Ok(file),
            other => Err(DeployError::Node(format!("unexpected reply {other:?}"))),
        }
    }

    async fn install(&self, number: u64, path: &str, file: String) -> Result<(), DeployError> {
        let installed = Installed::new(number, String::from(path), file);
        self.node(NodeEvent::Install(installed)).await.map(|_| ())
    }

    /// Publish the deployment file at `path` as its scope's next generation.
    ///
    /// # Errors
    ///
    /// When it cannot be realised, does not parse, does not fit the cluster,
    /// or the profile or cache refuses it.
    pub async fn publish(&mut self, path: &str) -> Result<Published, DeployError> {
        base_name(path)?;
        self.store.realise(path).await?;
        let file = read_file(path).await?;
        let scope = {
            let model = Model::parse(&file).map_err(unparsable)?;
            Scope::new(model.project(), model.environment())?
        };
        if let Some(current) = self.profiles.current(&scope).await? {
            let links = self.profiles.generations(&scope).await?;
            if links
                .iter()
                .any(|link| link.number() == current && link.path() == path)
            {
                return Ok(Published {
                    scope,
                    generation: current,
                    changed: false,
                });
            }
        }
        let file = self.validate(file).await?;
        if let Some(roots) = &self.roots {
            roots.add(path).await?;
        }
        let generation = self.profiles.set(&scope, path).await?;
        if let Ok(model) = Model::parse(&file) {
            self.labels.add(generation, path, &model);
        }
        self.install(generation, path, file).await?;
        if let Err(error) = self.prune(&scope).await {
            tracing::warn!(
                project = scope.project(),
                environment = scope.environment(),
                %error,
                "old generations not pruned"
            );
        }
        Ok(Published {
            scope,
            generation,
            changed: true,
        })
    }

    /// Make generation `number` the scope's current one again.
    ///
    /// # Errors
    ///
    /// When the scope has no such generation, its file no longer fits the
    /// cluster, or the profile refuses.
    pub async fn rollback(
        &mut self,
        project: &str,
        environment: &str,
        number: u64,
    ) -> Result<Published, DeployError> {
        let scope = Scope::new(project, environment)?;
        let link = self.link(&scope, number).await?;
        let current = self.profiles.current(&scope).await?;
        let file = self.validate(read_file(link.path()).await?).await?;
        self.profiles.switch(&scope, number).await?;
        self.install(number, link.path(), file).await?;
        Ok(Published {
            scope,
            generation: number,
            changed: current != Some(number),
        })
    }

    /// Delete the scope's generations past the retention, never the current
    /// one, and unroot the files no kept generation names.
    async fn prune(&mut self, scope: &Scope) -> Result<(), DeployError> {
        let links = self.profiles.generations(scope).await?;
        let current = self.profiles.current(scope).await?;
        let kept_from = links.len().saturating_sub(self.retention);
        let mut doomed: Vec<&Link> = Vec::new();
        let mut kept: Vec<&Link> = Vec::new();
        for (at, link) in links.iter().enumerate() {
            if at < kept_from && Some(link.number()) != current {
                doomed.push(link);
            } else {
                kept.push(link);
            }
        }
        if doomed.is_empty() {
            return Ok(());
        }
        let numbers: Vec<u64> = doomed.iter().map(|link| link.number()).collect();
        self.profiles.delete(scope, &numbers).await?;
        for link in doomed {
            if kept.iter().any(|kept| kept.path() == link.path()) {
                continue;
            }
            if let Some(roots) = &self.roots
                && let Err(error) = roots.remove(link.path()).await
            {
                tracing::warn!(path = link.path(), %error, "cache root not removed");
            }
            self.store.unroot(link.path()).await;
        }
        self.rebuild_labels().await
    }

    /// Rebuild the label index from every kept generation, oldest first.
    async fn rebuild_labels(&mut self) -> Result<(), DeployError> {
        self.labels.clear();
        for scope in self.profiles.scopes().await? {
            for link in self.profiles.generations(&scope).await? {
                let Ok(file) = read_file(link.path()).await else {
                    continue;
                };
                if let Ok(model) = Model::parse(&file) {
                    self.labels.add(link.number(), link.path(), &model);
                }
            }
        }
        Ok(())
    }

    async fn link(&self, scope: &Scope, number: u64) -> Result<Link, DeployError> {
        self.profiles
            .generations(scope)
            .await?
            .into_iter()
            .find(|link| link.number() == number)
            .ok_or_else(|| {
                DeployError::NotFound(format!(
                    "{}/{} has no generation {number}",
                    scope.project(),
                    scope.environment()
                ))
            })
    }

    /// The scope's kept generations, oldest first.
    ///
    /// # Errors
    ///
    /// When a scope name is not plain or a profile cannot be read.
    pub async fn generations(
        &self,
        project: &str,
        environment: &str,
    ) -> Result<Vec<GenerationInfo>, DeployError> {
        let scope = Scope::new(project, environment)?;
        let current = self.profiles.current(&scope).await?;
        let mut infos = Vec::new();
        for link in self.profiles.generations(&scope).await? {
            let revision = match read_file(link.path()).await {
                Ok(file) => Model::parse(&file).map_or_else(
                    |_| String::from("unknown"),
                    |model| String::from(model.revision()),
                ),
                Err(_) => String::from("unknown"),
            };
            let is_current = current == Some(link.number());
            infos.push(GenerationInfo {
                link,
                revision,
                current: is_current,
            });
        }
        Ok(infos)
    }

    /// Generation `number`'s file.
    ///
    /// # Errors
    ///
    /// When the scope has no such generation or its file cannot be read.
    pub async fn file(
        &self,
        project: &str,
        environment: &str,
        number: u64,
    ) -> Result<DeploymentFile, DeployError> {
        let scope = Scope::new(project, environment)?;
        let link = self.link(&scope, number).await?;
        let file = read_file(link.path()).await?;
        let revision = Model::parse(&file)
            .map(|model| String::from(model.revision()))
            .map_err(unparsable)?;
        Ok(DeploymentFile {
            link,
            revision,
            file,
        })
    }

    /// What changes from generation `from` to `to`, one line per change.
    ///
    /// # Errors
    ///
    /// When either generation is missing or does not parse.
    pub async fn diff(
        &self,
        project: &str,
        environment: &str,
        from: u64,
        to: u64,
    ) -> Result<String, DeployError> {
        let old = self.file(project, environment, from).await?;
        let new = self.file(project, environment, to).await?;
        let old = Model::parse(old.file()).map_err(unparsable)?;
        let new = Model::parse(new.file()).map_err(unparsable)?;
        let changes = old.diff(&new);
        if changes.is_empty() {
            return Ok(String::from("no changes\n"));
        }
        Ok(changes.to_string())
    }

    /// The steps publishing `path` would take now.
    ///
    /// # Errors
    ///
    /// When it cannot be realised, does not parse or does not fit.
    pub async fn plan(&self, path: &str) -> Result<String, DeployError> {
        base_name(path)?;
        self.store.realise(path).await?;
        let file = read_file(path).await?;
        match self.node(NodeEvent::Preview { file }).await? {
            NodeReply::Plan(text) => Ok(text),
            other => Err(DeployError::Node(format!("unexpected reply {other:?}"))),
        }
    }

    /// The label of `path`, or of the store path it lies in.
    #[must_use]
    pub fn label(&self, path: &str) -> Option<&Label> {
        self.labels.get(path)
    }
}
