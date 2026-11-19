//! The CI's access rules in the monolith: repohub answers who may read a
//! repo and which users exist.
//! Why: CI stores no users. This composition root is the only place that
//! knows both crates, so `ci_service` never depends on `repohub`.

use std::future::Future;

use ci_service::application::ports::{Access, AccessError};
use ci_service::domain::access::{Credential, Principal, Visibility};
use ci_service::domain::run::RepoName;
use repohub::AccessService;
use repohub::domain::Visibility as RepoVisibility;

/// [`Access`] answered by repohub's [`AccessService`], by direct call.
#[derive(Clone)]
pub struct RepohubAccess {
    access: AccessService,
}

impl RepohubAccess {
    /// Ask `access` about users and repos.
    #[must_use]
    pub fn new(access: AccessService) -> Self {
        Self { access }
    }
}

impl Access for RepohubAccess {
    fn authenticate(
        &self,
        credential: Credential<'_>,
    ) -> impl Future<Output = Result<Principal, AccessError>> + Send {
        async move {
            match credential {
                Credential::None => Ok(Principal::Anonymous),
                Credential::Bearer(token) => match self.access.authenticate(token).await {
                    Ok(Some(user)) => Ok(Principal::User(user)),
                    Ok(None) => Err(AccessError::Unauthenticated),
                    Err(error) => Err(AccessError::Unavailable(error.to_string())),
                },
            }
        }
    }

    fn can_read(
        &self,
        principal: &Principal,
        repo: &RepoName,
    ) -> impl Future<Output = Result<bool, AccessError>> + Send {
        async move {
            let user = match principal {
                Principal::Anonymous => None,
                Principal::User(name) => Some(name.as_str()),
            };
            self.access
                .can_read(user, repo.owner(), repo.name())
                .await
                .map_err(|error| AccessError::Unavailable(error.to_string()))
        }
    }

    /// Unknown repos are private: their outputs go to the owner's cache.
    fn visibility(
        &self,
        repo: &RepoName,
    ) -> impl Future<Output = Result<Visibility, AccessError>> + Send {
        async move {
            match self.access.visibility(repo.owner(), repo.name()).await {
                Ok(Some(RepoVisibility::Public)) => Ok(Visibility::Public),
                Ok(Some(RepoVisibility::Private) | None) => Ok(Visibility::Private),
                Err(error) => Err(AccessError::Unavailable(error.to_string())),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use ci_service::application::ports::Access;
    use ci_service::domain::access::{Credential, Principal, Visibility};
    use ci_service::domain::run::RepoName;
    use repohub::AccessService;
    use repohub::Database;

    use super::RepohubAccess;

    #[tokio::test]
    async fn repohub_decides_who_reads_and_where_outputs_go() {
        let path =
            std::env::temp_dir().join(format!("procurator-access-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let db = Database::new(&format!("sqlite://{}", path.display()))
            .await
            .unwrap();
        let lucas = db.create_user("lucas", None).await.unwrap();
        db.create_user("eve", None).await.unwrap();
        let project = db.create_project("lab", lucas, None).await.unwrap();
        db.create_repository(project, "dummy", "ssh://lucas/dummy")
            .await
            .unwrap();
        let service = AccessService::new(db);
        let token = service.create_token("lucas", "test").await.unwrap();
        let repo = RepoName::parse(String::from("lucas/dummy")).unwrap();
        let access = RepohubAccess::new(service.clone());

        let owner = access
            .authenticate(Credential::Bearer(token.as_str()))
            .await
            .unwrap();
        assert_eq!(owner, Principal::User(String::from("lucas")));
        assert!(
            access
                .authenticate(Credential::Bearer("nope"))
                .await
                .is_err()
        );
        assert!(!access.can_read(&Principal::Anonymous, &repo).await.unwrap());
        assert!(access.can_read(&owner, &repo).await.unwrap());
        let stranger = Principal::User(String::from("eve"));
        assert!(!access.can_read(&stranger, &repo).await.unwrap());
        assert_eq!(access.visibility(&repo).await.unwrap(), Visibility::Private);

        service
            .set_visibility("lucas", "dummy", repohub::domain::Visibility::Public)
            .await
            .unwrap();
        assert!(access.can_read(&Principal::Anonymous, &repo).await.unwrap());
        assert_eq!(access.visibility(&repo).await.unwrap(), Visibility::Public);

        let unknown = RepoName::parse(String::from("lucas/missing")).unwrap();
        assert_eq!(
            access.visibility(&unknown).await.unwrap(),
            Visibility::Private
        );
        let _ = std::fs::remove_file(&path);
    }
}
