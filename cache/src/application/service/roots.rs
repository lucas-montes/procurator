//! GC roots: store paths whose closures garbage collection keeps.
//! Why: a deployed generation must stay downloadable however long ago it was
//! read and however full its cache is.

use std::future::Future;

use super::Service;
use crate::application::ServiceError;
use crate::application::ports::{BlobStore, Clock, Entropy, Index};
use crate::domain::access::{Action, Principal};
use crate::domain::nix::StoreHash;

impl<B, I, E> Service<B, I, E>
where
    B: BlobStore,
    I: Index,
    E: Clock + Entropy,
{
    /// Root the store path with hash part `hash` in `cache`: GC keeps it and
    /// every path it references, transitively. Rooting a path not uploaded
    /// yet is allowed; its closure is kept once it is.
    ///
    /// # Errors
    /// Fails when the caller lacks `root` on the cache, the cache is unknown,
    /// or `hash` is not a store hash.
    pub fn add_root(
        &self,
        who: &Principal,
        cache: &str,
        hash: &str,
    ) -> impl Future<Output = Result<(), ServiceError>> + Send {
        async move {
            let spec = self.authorized(who, cache, Action::Root)?;
            let hash = StoreHash::parse(hash)?;
            let now = self.env.now();
            Ok(self
                .index
                .add_root(spec.name().as_str(), hash.as_str(), now)
                .await?)
        }
    }

    /// Unroot a store path; `false` when it was not rooted.
    ///
    /// # Errors
    /// Fails when the caller lacks `root` on the cache, the cache is unknown,
    /// or `hash` is not a store hash.
    pub fn remove_root(
        &self,
        who: &Principal,
        cache: &str,
        hash: &str,
    ) -> impl Future<Output = Result<bool, ServiceError>> + Send {
        async move {
            let spec = self.authorized(who, cache, Action::Root)?;
            let hash = StoreHash::parse(hash)?;
            Ok(self
                .index
                .remove_root(spec.name().as_str(), hash.as_str())
                .await?)
        }
    }

    /// The store hashes rooted in `cache`, sorted.
    ///
    /// # Errors
    /// Fails when the caller lacks `root` on the cache or it is unknown.
    pub fn roots(
        &self,
        who: &Principal,
        cache: &str,
    ) -> impl Future<Output = Result<Vec<String>, ServiceError>> + Send {
        async move {
            let spec = self.authorized(who, cache, Action::Root)?;
            Ok(self.index.roots(spec.name().as_str()).await?)
        }
    }
}
