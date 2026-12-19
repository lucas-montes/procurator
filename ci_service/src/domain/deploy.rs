//! Deploys: which runs deploy, and what they deploy.
//! Why: only the default branch's config can turn deploys on, and only for
//! its deploy branch. What is deployed is data the pusher's flake built, so
//! it is checked here before anything reaches the cluster.

use serde::{Deserialize, Serialize};

use super::repo_config::InvalidConfig;
use super::run::GitRef;

/// The flake output a deploying run also builds: a derivation whose output
/// is the deployment file.
pub const DEPLOYMENT_ATTR: &str = "procuratorDeployment";
/// Largest deployment file read.
pub const MAX_DEPLOYMENT_BYTES: u64 = 1024 * 1024;
const MAX_NAME: usize = 128;
const MAX_URL: usize = 2048;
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

/// What a run deploys: the deployment file at store path `path` (schema 3,
/// `context/specs/deployment-schema.md`), and the scope and revision it
/// names. The control plane realises the file itself; only its identity
/// travels.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deployment {
    path: String,
    project: String,
    environment: String,
    revision: String,
}

impl Deployment {
    /// Read the deployment file at store path `path` from its `json`.
    ///
    /// # Errors
    ///
    /// When `path` is not a store path, or the file breaks a rule of the
    /// schema (the error names the field).
    pub fn parse(path: String, json: &str) -> Result<Self, String> {
        let store_path = path
            .strip_prefix(STORE)
            .is_some_and(|base| !base.is_empty() && !base.contains('/'));
        if !store_path {
            return Err(format!("deployment file: {path:?} is not a store path"));
        }
        let model = deployment::Model::parse(json).map_err(|error| error.to_string())?;
        Ok(Self {
            project: String::from(model.project()),
            environment: String::from(model.environment()),
            revision: String::from(model.revision()),
            path,
        })
    }

    /// The deployment file's store path. Why: it names the whole intent,
    /// so deploying it again changes nothing.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The project of the scope the file replaces.
    #[must_use]
    pub fn project(&self) -> &str {
        &self.project
    }

    /// The environment of the scope the file replaces.
    #[must_use]
    pub fn environment(&self) -> &str {
        &self.environment
    }

    /// The revision the file was built from.
    #[must_use]
    pub fn revision(&self) -> &str {
        &self.revision
    }
}

#[cfg(test)]
mod tests {
    use super::{DeploySettings, Deployment};
    use crate::domain::run::GitRef;

    /// The python-server example, as the Nix lib writes it.
    pub const FILE: &str = r#"{
      "version": 3, "project": "python-server", "environment": "dev",
      "revision": "abc",
      "vms": [{
        "id": "hello",
        "placement": { "strategy": "static", "worker": "worker-1" },
        "cpus": 1, "memoryMiB": 512,
        "kernel": "/nix/store/aaaa-linux/bzImage",
        "initramfs": "/nix/store/bbbb-initrd/initrd",
        "cmdline": "console=ttyS0",
        "volumes": [],
        "services": [{
          "name": "hello",
          "package": "/nix/store/dddd-hello",
          "command": ["/nix/store/dddd-hello/bin/hello"],
          "reload": "restart",
          "secrets": [], "ports": [], "routes": []
        }]
      }]
    }"#;

    #[test]
    fn a_valid_file_parses() {
        let path = String::from("/nix/store/x-procurator-deployment.json");
        let deployment = Deployment::parse(path, FILE).unwrap();
        assert_eq!(deployment.project(), "python-server");
        assert_eq!(deployment.environment(), "dev");
        assert_eq!(deployment.revision(), "abc");
        let json = serde_json::to_value(&deployment).unwrap();
        assert_eq!(json["path"], "/nix/store/x-procurator-deployment.json");
    }

    #[test]
    fn mistakes_are_named() {
        let cases = [
            (
                "/nix/store/x.json",
                FILE.replace("\"version\": 3", "\"version\": 2"),
                "version",
            ),
            (
                "/nix/store/x.json",
                FILE.replace("\"cpus\": 1", "\"cpus\": 0"),
                "cpus",
            ),
            ("/tmp/x.json", String::from(FILE), "store path"),
        ];
        for (path, json, needle) in cases {
            let error = Deployment::parse(String::from(path), &json).unwrap_err();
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
