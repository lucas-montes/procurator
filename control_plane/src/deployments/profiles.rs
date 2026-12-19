//! Each scope's generations as a Nix profile,
//! `<profiles_dir>/<project>/<environment>`: `nix-env` writes and switches
//! them, and they are read back from the links themselves, so they survive
//! restarts with nothing else stored.

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use super::error::DeployError;
use super::nix::run;

/// Longest project or environment name.
const MAX_NAME: usize = 63;

/// One generation of a profile: its number, the deployment file it links
/// to, and when it was made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    number: u64,
    path: String,
    created_at: i64,
}

impl Link {
    /// The generation's number.
    #[must_use]
    pub fn number(&self) -> u64 {
        self.number
    }

    /// The deployment file's store path.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// When the generation was made, unix seconds.
    #[must_use]
    pub fn created_at(&self) -> i64 {
        self.created_at
    }
}

/// A scope: the profile's directory name pair.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Scope {
    project: String,
    environment: String,
}

impl Scope {
    /// A scope from names the caller gave.
    ///
    /// # Errors
    ///
    /// [`DeployError::Invalid`] when either is not a plain name.
    pub fn new(project: &str, environment: &str) -> Result<Self, DeployError> {
        for name in [project, environment] {
            let plain = !name.is_empty()
                && name.len() <= MAX_NAME
                && !name.starts_with(['.', '-'])
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
            if !plain {
                return Err(DeployError::Invalid(format!(
                    "{name:?} is not a scope name"
                )));
            }
        }
        Ok(Self {
            project: String::from(project),
            environment: String::from(environment),
        })
    }

    #[must_use]
    pub fn project(&self) -> &str {
        &self.project
    }

    #[must_use]
    pub fn environment(&self) -> &str {
        &self.environment
    }
}

/// The profiles under one directory.
#[derive(Debug)]
pub struct Profiles {
    dir: PathBuf,
}

/// `<environment>-<n>-link` → `n`.
fn generation_of(name: &str, environment: &str) -> Option<u64> {
    name.strip_prefix(environment)?
        .strip_prefix('-')?
        .strip_suffix("-link")?
        .parse()
        .ok()
}

fn io(path: &Path, error: impl std::fmt::Display) -> DeployError {
    DeployError::Io(format!("{}: {error}", path.display()))
}

impl Profiles {
    #[must_use]
    pub fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_path_buf(),
        }
    }

    fn profile(&self, scope: &Scope) -> PathBuf {
        self.dir.join(&scope.project).join(&scope.environment)
    }

    /// Every scope with a profile, sorted.
    ///
    /// # Errors
    ///
    /// When the directory cannot be read.
    pub async fn scopes(&self) -> Result<Vec<Scope>, DeployError> {
        let mut scopes = Vec::new();
        let mut projects = match tokio::fs::read_dir(&self.dir).await {
            Ok(projects) => projects,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(scopes),
            Err(error) => return Err(io(&self.dir, error)),
        };
        while let Some(project) = projects
            .next_entry()
            .await
            .map_err(|error| io(&self.dir, error))?
        {
            let project_dir = project.path();
            let Some(project_name) = project.file_name().to_str().map(String::from) else {
                continue;
            };
            if project_name.starts_with('.') || !project_dir.is_dir() {
                continue;
            }
            let mut entries = tokio::fs::read_dir(&project_dir)
                .await
                .map_err(|error| io(&project_dir, error))?;
            while let Some(entry) = entries
                .next_entry()
                .await
                .map_err(|error| io(&project_dir, error))?
            {
                let Some(name) = entry.file_name().to_str().map(String::from) else {
                    continue;
                };
                // Why: the profile is the one link not named `<env>-<n>-link`.
                if name.ends_with("-link") {
                    continue;
                }
                if let Ok(scope) = Scope::new(&project_name, &name) {
                    scopes.push(scope);
                }
            }
        }
        scopes.sort();
        Ok(scopes)
    }

    /// The scope's generations, oldest first; empty when it has none.
    ///
    /// # Errors
    ///
    /// When a link cannot be read.
    pub async fn generations(&self, scope: &Scope) -> Result<Vec<Link>, DeployError> {
        let project_dir = self.dir.join(&scope.project);
        let mut links = Vec::new();
        let mut entries = match tokio::fs::read_dir(&project_dir).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(links),
            Err(error) => return Err(io(&project_dir, error)),
        };
        while let Some(entry) = entries
            .next_entry()
            .await
            .map_err(|error| io(&project_dir, error))?
        {
            let Some(number) = entry
                .file_name()
                .to_str()
                .and_then(|name| generation_of(name, &scope.environment))
            else {
                continue;
            };
            let link = entry.path();
            let target = tokio::fs::read_link(&link)
                .await
                .map_err(|error| io(&link, error))?;
            let created_at = tokio::fs::symlink_metadata(&link)
                .await
                .ok()
                .and_then(|metadata| metadata.modified().ok())
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .and_then(|age| i64::try_from(age.as_secs()).ok())
                .unwrap_or(0);
            let Some(path) = target.to_str() else {
                continue;
            };
            links.push(Link {
                number,
                path: String::from(path),
                created_at,
            });
        }
        links.sort_by_key(Link::number);
        Ok(links)
    }

    /// The scope's current generation; `None` when it has no profile.
    ///
    /// # Errors
    ///
    /// When the profile link cannot be read.
    pub async fn current(&self, scope: &Scope) -> Result<Option<u64>, DeployError> {
        let profile = self.profile(scope);
        match tokio::fs::read_link(&profile).await {
            Ok(target) => Ok(target
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| generation_of(name, &scope.environment))),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(io(&profile, error)),
        }
    }

    /// Make `path` the scope's next generation and switch to it; returns
    /// its number.
    ///
    /// # Errors
    ///
    /// When `nix-env` fails.
    pub async fn set(&self, scope: &Scope, path: &str) -> Result<u64, DeployError> {
        let project_dir = self.dir.join(&scope.project);
        tokio::fs::create_dir_all(&project_dir)
            .await
            .map_err(|error| io(&project_dir, error))?;
        let profile = self.profile(scope);
        run(
            "nix-env",
            [
                std::ffi::OsStr::new("--profile"),
                profile.as_os_str(),
                std::ffi::OsStr::new("--set"),
                std::ffi::OsStr::new(path),
            ],
        )
        .await?;
        self.current(scope).await?.ok_or_else(|| {
            DeployError::Io(format!("{}: no generation after --set", profile.display()))
        })
    }

    /// Switch the scope to its generation `number`.
    ///
    /// # Errors
    ///
    /// When it has no such generation or `nix-env` fails.
    pub async fn switch(&self, scope: &Scope, number: u64) -> Result<(), DeployError> {
        let profile = self.profile(scope);
        let number = number.to_string();
        run(
            "nix-env",
            [
                std::ffi::OsStr::new("--profile"),
                profile.as_os_str(),
                std::ffi::OsStr::new("--switch-generation"),
                std::ffi::OsStr::new(&number),
            ],
        )
        .await
        .map(|_| ())
    }

    /// Delete the scope's generations `numbers` (never the current one).
    ///
    /// # Errors
    ///
    /// When `nix-env` fails.
    pub async fn delete(&self, scope: &Scope, numbers: &[u64]) -> Result<(), DeployError> {
        if numbers.is_empty() {
            return Ok(());
        }
        let profile = self.profile(scope);
        let numbers: Vec<String> = numbers.iter().map(u64::to_string).collect();
        let mut args = vec![
            std::ffi::OsStr::new("--profile"),
            profile.as_os_str(),
            std::ffi::OsStr::new("--delete-generations"),
        ];
        args.extend(numbers.iter().map(std::ffi::OsStr::new));
        run("nix-env", args).await.map(|_| ())
    }
}
