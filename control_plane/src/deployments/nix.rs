//! The host's Nix store: realise a deployment file from the cache, read it,
//! and keep it from the host's GC while a generation names it.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use tokio::process::Command;

use super::config::CacheConfig;
use super::error::DeployError;

/// Largest deployment file read.
const MAX_FILE_BYTES: u64 = 1024 * 1024;
const STORE: &str = "/nix/store/";
/// Length of a store path's hash part.
const HASH_LEN: usize = 32;
/// Most of a failing command's stderr kept in the error.
const DETAIL_BYTES: usize = 600;

/// A store path's base name, `<hash>-<name>`, when `path` is a top-level
/// store path.
///
/// # Errors
///
/// [`DeployError::Invalid`] for anything else.
pub fn base_name(path: &str) -> Result<&str, DeployError> {
    let base = path
        .strip_prefix(STORE)
        .filter(|base| !base.contains('/'))
        .ok_or_else(|| DeployError::Invalid(format!("{path:?} is not a store path")))?;
    let hash_ok = base.len() > HASH_LEN + 1
        && base.as_bytes()[HASH_LEN] == b'-'
        && base[..HASH_LEN]
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    if hash_ok {
        Ok(base)
    } else {
        Err(DeployError::Invalid(format!(
            "{path:?} is not a store path"
        )))
    }
}

/// The top-level store path `path` lies in, when it lies in the store.
pub fn top_level(path: &str) -> Option<&str> {
    let rest = path.strip_prefix(STORE)?;
    let end = rest.find('/').map_or(path.len(), |at| STORE.len() + at);
    base_name(&path[..end]).ok().map(|_| &path[..end])
}

/// Run `program` with `args`; its stdout on success.
pub async fn run<I, S>(program: &'static str, args: I) -> Result<String, DeployError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let output = Command::new(program)
        .args(args)
        .output()
        .await
        .map_err(|error| DeployError::Command {
            program,
            detail: error.to_string(),
        })?;
    if output.status.success() {
        return String::from_utf8(output.stdout).map_err(|error| DeployError::Command {
            program,
            detail: error.to_string(),
        });
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr = stderr.trim();
    let start = stderr.len().saturating_sub(DETAIL_BYTES);
    let start = (start..stderr.len())
        .find(|at| stderr.is_char_boundary(*at))
        .unwrap_or(stderr.len());
    Err(DeployError::Command {
        program,
        detail: String::from(&stderr[start..]),
    })
}

/// The host's store, with the cache it substitutes from.
#[derive(Debug)]
pub struct NixStore {
    /// `--option` pairs for `nix-store`: the cache and its key.
    options: Vec<(&'static str, String)>,
    /// Where the indirect GC roots of realised files live.
    roots: PathBuf,
}

impl NixStore {
    /// Roots under `profiles_dir/.roots`; substitutes from `cache` too.
    #[must_use]
    pub fn new(profiles_dir: &Path, cache: Option<&CacheConfig>) -> Self {
        let mut options = Vec::new();
        if let Some(cache) = cache {
            options.push((
                "extra-substituters",
                format!("{}/{}", cache.url(), cache.name()),
            ));
            if let Some(key) = cache.public_key() {
                options.push(("extra-trusted-public-keys", String::from(key)));
            }
            if let Some(netrc) = cache.netrc_file() {
                options.push(("netrc-file", netrc.display().to_string()));
            }
        }
        Self {
            options,
            roots: profiles_dir.join(".roots"),
        }
    }

    /// Fetch `path` into the host's store unless it is there, and root it
    /// there so the host's GC keeps it.
    ///
    /// # Errors
    ///
    /// When `path` is not a store path or `nix-store` fails.
    pub async fn realise(&self, path: &str) -> Result<(), DeployError> {
        let base = base_name(path)?;
        tokio::fs::create_dir_all(&self.roots)
            .await
            .map_err(|error| DeployError::Io(format!("{}: {error}", self.roots.display())))?;
        let root = self.roots.join(base);
        let mut args: Vec<&OsStr> = vec![
            OsStr::new("--realise"),
            OsStr::new("--add-root"),
            root.as_os_str(),
        ];
        for (name, value) in &self.options {
            args.extend([OsStr::new("--option"), OsStr::new(name), OsStr::new(value)]);
        }
        args.push(OsStr::new(path));
        run("nix-store", args).await.map(|_| ())
    }

    /// Drop the host root of `path`: no kept generation names it any more.
    pub async fn unroot(&self, path: &str) {
        if let Ok(base) = base_name(path)
            && let Err(error) = tokio::fs::remove_file(self.roots.join(base)).await
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(path, %error, "host root not removed");
        }
    }
}

/// Read the deployment file at `path`.
///
/// # Errors
///
/// When it is missing, larger than 1 MiB, or not UTF-8.
pub async fn read_file(path: &str) -> Result<String, DeployError> {
    let metadata = tokio::fs::metadata(path)
        .await
        .map_err(|error| DeployError::Io(format!("{path}: {error}")))?;
    if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES {
        return Err(DeployError::Invalid(format!(
            "{path} is not a deployment file of at most {MAX_FILE_BYTES} bytes"
        )));
    }
    tokio::fs::read_to_string(path)
        .await
        .map_err(|error| DeployError::Io(format!("{path}: {error}")))
}
