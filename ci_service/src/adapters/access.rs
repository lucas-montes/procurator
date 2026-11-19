//! An [`Access`] that lets everyone read everything and treats every repo as
//! public. Why: the standalone `ci_service` binary has no repohub to ask.
//! The monolith uses `RepohubAccess` instead.

use std::future::{Future, ready};

use crate::application::ports::{Access, AccessError};
use crate::domain::access::{Credential, Principal, Visibility};
use crate::domain::run::RepoName;

/// Everyone is anonymous and reads every repo.
#[derive(Debug, Default, Clone, Copy)]
pub struct OpenAccess;

impl Access for OpenAccess {
    fn authenticate(
        &self,
        _credential: Credential<'_>,
    ) -> impl Future<Output = Result<Principal, AccessError>> + Send {
        ready(Ok(Principal::Anonymous))
    }

    fn can_read(
        &self,
        _principal: &Principal,
        _repo: &RepoName,
    ) -> impl Future<Output = Result<bool, AccessError>> + Send {
        ready(Ok(true))
    }

    /// Private, so outputs go to the owner's cache: without repohub nothing
    /// is known to be public, and a private default cannot leak.
    fn visibility(
        &self,
        _repo: &RepoName,
    ) -> impl Future<Output = Result<Visibility, AccessError>> + Send {
        ready(Ok(Visibility::Private))
    }
}
