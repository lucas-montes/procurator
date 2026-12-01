//! Nix Flake Parser
//!
//! Extracts metadata from Nix flakes to understand available outputs.
//! Currently parses:
//! - Packages
//! - Checks (tests)
//! - Apps
//! - Dev shells
//! - NixOS modules
//!
//! This is a foundation for future work to parse `procurator.*` flake outputs
//! that describe CI jobs, deployments, and other configuration.

use serde::{Deserialize, Serialize, de::IgnoredAny};
use std::collections::HashMap;
use std::process::Command;
use tracing::{error, info};

use crate::git::RepoPath;

/// Output structure from `nix flake metadata --json`
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NixFlakeMetadataOutput {
    description: Option<String>,
}

/// Output structure from `nix flake show --json`
#[derive(Debug, Clone, Deserialize, Default)]
#[expect(
    clippy::zero_sized_map_values,
    reason = "only the output names (the keys) are read; IgnoredAny skips the values"
)]
struct NixFlakeShowOutput {
    #[serde(default)]
    packages: HashMap<String, HashMap<String, IgnoredAny>>,
    #[serde(default)]
    checks: HashMap<String, HashMap<String, IgnoredAny>>,
    #[serde(default)]
    apps: HashMap<String, HashMap<String, IgnoredAny>>,
    #[serde(default, rename = "devShells")]
    dev_shells: HashMap<String, HashMap<String, IgnoredAny>>,
    #[serde(default, rename = "nixosModules")]
    nixos_modules: HashMap<String, IgnoredAny>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlakeMetadata {
    description: Option<String>,
    packages: Vec<String>,
    checks: Vec<String>,
    apps: Vec<String>,
    dev_shells: Vec<String>,
    nixos_modules: Vec<String>,
}

impl FlakeMetadata {
    #[must_use]
    pub fn description(&self) -> Option<&String> {
        self.description.as_ref()
    }
    #[must_use]
    pub fn packages(&self) -> &Vec<String> {
        &self.packages
    }
    #[must_use]
    pub fn checks(&self) -> &Vec<String> {
        &self.checks
    }
    #[must_use]
    pub fn apps(&self) -> &Vec<String> {
        &self.apps
    }
    #[must_use]
    pub fn dev_shells(&self) -> &Vec<String> {
        &self.dev_shells
    }
}

#[derive(Debug)]
pub enum NixParserError {
    CommandFailed(String),
    ParseError(String),
    NotAFlake,
}

impl std::fmt::Display for NixParserError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NixParserError::CommandFailed(msg) => write!(f, "Command failed: {msg}"),
            NixParserError::ParseError(msg) => write!(f, "Parse error: {msg}"),
            NixParserError::NotAFlake => write!(f, "Not a Nix flake"),
        }
    }
}

impl std::error::Error for NixParserError {}

/// Run a nix command and return the parsed JSON output
fn run_nix_command<T: serde::de::DeserializeOwned>(args: &[&str]) -> Result<T, NixParserError> {
    let output = Command::new("nix")
        .args(args)
        .output()
        .map_err(|e| NixParserError::CommandFailed(e.to_string()))?;

    if !output.status.success() {
        return Err(NixParserError::CommandFailed(utf8_lossy(output.stderr)));
    }
    serde_json::from_slice(&output.stdout).map_err(|e| NixParserError::ParseError(e.to_string()))
}

/// Get the HEAD commit hash from a bare git repository
fn get_head_rev(bare_repo_path: &std::path::Path) -> Result<String, NixParserError> {
    let output = Command::new("git")
        .args(["--git-dir", &bare_repo_path.to_string_lossy()])
        .args(["rev-parse", "HEAD"])
        .output()
        .map_err(|e| NixParserError::CommandFailed(e.to_string()))?;

    if !output.status.success() {
        return Err(NixParserError::CommandFailed(utf8_lossy(output.stderr)));
    }

    let mut rev = utf8_lossy(output.stdout);
    rev.truncate(rev.trim_end().len());
    let leading = rev.len() - rev.trim_start().len();
    rev.drain(..leading);
    Ok(rev)
}

impl TryFrom<&RepoPath> for FlakeMetadata {
    type Error = NixParserError;

    fn try_from(repo_path: &RepoPath) -> Result<Self, NixParserError> {
        // For bare repos, we need to specify a revision
        let bare_path = repo_path.bare_repo_path();
        let head_rev = get_head_rev(&bare_path)?;
        let flake_url = repo_path.to_nix_url_with_rev(&head_rev);

        info!(repo_path = %repo_path, flake_url = %flake_url, "Parsing flake metadata");

        // Get flake metadata
        let metadata: NixFlakeMetadataOutput =
            run_nix_command(&["flake", "metadata", "--json", &flake_url]).map_err(|e| {
                error!(repo_path = %repo_path, error = %e, "Failed to get flake metadata");
                NixParserError::NotAFlake
            })?;

        // Get flake show output for packages, checks, etc.
        let show_output: NixFlakeShowOutput =
            run_nix_command(&["flake", "show", "--json", &flake_url]).unwrap_or_default();

        // Extract outputs as flattened paths (system.name format)
        let packages = flatten_system_outputs(&show_output.packages);
        let checks = flatten_system_outputs(&show_output.checks);
        let apps = flatten_system_outputs(&show_output.apps);
        let dev_shells = flatten_system_outputs(&show_output.dev_shells);
        let nixos_modules: Vec<String> = show_output.nixos_modules.keys().cloned().collect();

        Ok(Self {
            description: metadata.description,
            packages,
            checks,
            apps,
            dev_shells,
            nixos_modules,
        })
    }
}

/// Flatten system-specific outputs into "system.name" format
fn flatten_system_outputs<T>(outputs: &HashMap<String, HashMap<String, T>>) -> Vec<String> {
    outputs
        .iter()
        .flat_map(|(system, items)| items.keys().map(move |name| format!("{system}.{name}")))
        .collect()
}

/// The bytes as text, reusing their buffer when they are valid UTF-8.
fn utf8_lossy(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes)
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
}
