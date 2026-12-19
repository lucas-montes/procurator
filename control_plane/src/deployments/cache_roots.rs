//! GC roots in the cache (`cache/`, `/_api/v1/caches/<cache>/roots`): a
//! kept generation's file stays downloadable, closure included, so a
//! rollback can always realise it.

use super::config::CacheConfig;
use super::error::DeployError;
use super::nix::base_name;

/// Length of a store path's hash part.
const HASH_LEN: usize = 32;

/// One cache's roots API, with a token that has `root` on it.
#[derive(Debug)]
pub struct CacheRoots {
    /// `<url>/_api/v1/caches/<name>/roots`.
    base: String,
    token: String,
    client: reqwest::Client,
}

impl CacheRoots {
    /// The roots of `cache`, when it names a token file.
    ///
    /// # Errors
    ///
    /// When the token file cannot be read or is empty.
    pub fn open(cache: &CacheConfig) -> Result<Option<Self>, DeployError> {
        let Some(token_file) = cache.token_file() else {
            return Ok(None);
        };
        let token = std::fs::read_to_string(token_file)
            .map_err(|error| DeployError::Io(format!("{}: {error}", token_file.display())))?;
        let token = token.trim();
        if token.is_empty() {
            return Err(DeployError::Invalid(format!(
                "{} holds no token",
                token_file.display()
            )));
        }
        Ok(Some(Self {
            base: format!("{}/_api/v1/caches/{}/roots", cache.url(), cache.name()),
            token: String::from(token),
            client: reqwest::Client::new(),
        }))
    }

    /// Root the store path `path` in the cache.
    ///
    /// # Errors
    ///
    /// When the cache refuses or does not answer.
    pub async fn add(&self, path: &str) -> Result<(), DeployError> {
        let hash = &base_name(path)?[..HASH_LEN];
        let response = self
            .client
            .put(format!("{}/{hash}", self.base))
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|error| DeployError::Cache(error.to_string()))?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err(DeployError::Cache(format!(
                "rooting {path}: {}",
                response.status()
            )))
        }
    }

    /// Unroot the store path `path`; a path not rooted is fine.
    ///
    /// # Errors
    ///
    /// When the cache refuses or does not answer.
    pub async fn remove(&self, path: &str) -> Result<(), DeployError> {
        let hash = &base_name(path)?[..HASH_LEN];
        let response = self
            .client
            .delete(format!("{}/{hash}", self.base))
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|error| DeployError::Cache(error.to_string()))?;
        let status = response.status();
        if status.is_success() || status == reqwest::StatusCode::NOT_FOUND {
            Ok(())
        } else {
            Err(DeployError::Cache(format!("unrooting {path}: {status}")))
        }
    }
}
