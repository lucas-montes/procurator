//! Who may read a repository, and the API tokens that prove who asks.
//! Why: CI (through the monolith) and the web UI share these rules, so they
//! are written once, here.

use sha2::{Digest, Sha256};

use crate::adapters::shared::database::{Database, DatabaseError};
use crate::domain::Visibility;

/// Random bytes in a new token; the token is their hex (64 characters).
const TOKEN_BYTES: usize = 32;

/// Authentication and the read rule for repositories.
#[derive(Clone)]
pub struct AccessService {
    db: Database,
}

impl AccessService {
    /// Serve the rules from `db`.
    #[must_use]
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    /// The username a bearer token belongs to, or `None` for an unknown token.
    ///
    /// # Errors
    ///
    /// When the database cannot answer.
    pub async fn authenticate(&self, token: &str) -> Result<Option<String>, DatabaseError> {
        self.db.find_token_owner(&digest(token)).await
    }

    /// Whether `user` (`None` = anonymous) may read `owner/name`. An unknown
    /// repo is not readable. Why: a repo is public or its people only; a
    /// private repo's members are its owner and its project's members.
    ///
    /// # Errors
    ///
    /// When the database cannot answer.
    pub async fn can_read(
        &self,
        user: Option<&str>,
        owner: &str,
        name: &str,
    ) -> Result<bool, DatabaseError> {
        let Some(repo) = self.db.find_repository_by_owner(owner, name).await? else {
            return Ok(false);
        };
        if parse_visibility(&repo.visibility()) == Visibility::Public {
            return Ok(true);
        }
        match user {
            None => Ok(false),
            Some(user) if user == repo.owner() => Ok(true),
            Some(user) => self.db.is_project_member(repo.project_id(), user).await,
        }
    }

    /// The visibility of `owner/name`, or `None` for an unknown repo.
    ///
    /// # Errors
    ///
    /// When the database cannot answer.
    pub async fn visibility(
        &self,
        owner: &str,
        name: &str,
    ) -> Result<Option<Visibility>, DatabaseError> {
        Ok(self
            .db
            .find_repository_by_owner(owner, name)
            .await?
            .map(|repo| parse_visibility(&repo.visibility())))
    }

    /// Make `owner/name` `visibility`.
    ///
    /// # Errors
    ///
    /// [`DatabaseError::NotFound`] for an unknown repo.
    pub async fn set_visibility(
        &self,
        owner: &str,
        name: &str,
        visibility: Visibility,
    ) -> Result<(), DatabaseError> {
        let repo = self
            .db
            .find_repository_by_owner(owner, name)
            .await?
            .ok_or_else(|| DatabaseError::NotFound(format!("repository {owner}/{name}")))?;
        self.db
            .set_repository_visibility(repo.repository_id(), visibility.as_str())
            .await
    }

    /// Mint a token for the user `username`. Returns it once; only its hash
    /// is kept, so a lost token is replaced, never recovered.
    ///
    /// # Errors
    ///
    /// When the user is unknown, the system has no randomness, or the
    /// database cannot store the token.
    pub async fn create_token(&self, username: &str, label: &str) -> Result<String, DatabaseError> {
        let user = self.db.get_user_by_username(username).await?;
        let mut bytes = [0_u8; TOKEN_BYTES];
        getrandom::getrandom(&mut bytes)
            .map_err(|e| DatabaseError::InvalidData(format!("no randomness: {e}")))?;
        let token = hex::encode(bytes);
        self.db
            .create_api_token(user.id(), &digest(&token), label)
            .await?;
        Ok(token)
    }
}

/// Unknown or odd stored values are private: fail closed.
fn parse_visibility(stored: &str) -> Visibility {
    Visibility::parse(stored).unwrap_or(Visibility::Private)
}

/// The hex SHA-256 a token is stored as.
fn digest(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::AccessService;
    use crate::adapters::shared::database::Database;
    use crate::domain::Visibility;

    /// A database in the temp dir, removed when dropped.
    struct TempDb(PathBuf);

    impl TempDb {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("repohub-access-{}-{name}.db", std::process::id()));
            let _ = std::fs::remove_file(&path);
            Self(path)
        }

        fn url(&self) -> String {
            format!("sqlite://{}", self.0.display())
        }
    }

    impl Drop for TempDb {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    /// `lucas` owns `lab/dummy`; `alice` is a member of `lab`; `eve` is nobody.
    async fn fixture(name: &str) -> (TempDb, AccessService) {
        let file = TempDb::new(name);
        let db = Database::new(&file.url()).await.unwrap();
        let lucas = db.create_user("lucas", None).await.unwrap();
        let alice = db.create_user("alice", None).await.unwrap();
        db.create_user("eve", None).await.unwrap();
        let project = db.create_project("lab", lucas, None).await.unwrap();
        db.create_repository(project, "dummy", "ssh://lucas/dummy")
            .await
            .unwrap();
        db.add_project_member(project, alice, "member")
            .await
            .unwrap();
        (file, AccessService::new(db))
    }

    #[tokio::test]
    async fn a_private_repo_is_read_by_its_owner_and_members_only() {
        let (_file, access) = fixture("private").await;
        assert!(!access.can_read(None, "lucas", "dummy").await.unwrap());
        assert!(
            access
                .can_read(Some("lucas"), "lucas", "dummy")
                .await
                .unwrap()
        );
        assert!(
            access
                .can_read(Some("alice"), "lucas", "dummy")
                .await
                .unwrap()
        );
        assert!(
            !access
                .can_read(Some("eve"), "lucas", "dummy")
                .await
                .unwrap()
        );
        assert!(
            !access
                .can_read(Some("lucas"), "lucas", "missing")
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn a_public_repo_is_read_by_anyone() {
        let (_file, access) = fixture("public").await;
        access
            .set_visibility("lucas", "dummy", Visibility::Public)
            .await
            .unwrap();
        assert!(access.can_read(None, "lucas", "dummy").await.unwrap());
        assert!(
            access
                .can_read(Some("eve"), "lucas", "dummy")
                .await
                .unwrap()
        );
        assert_eq!(
            access.visibility("lucas", "dummy").await.unwrap(),
            Some(Visibility::Public)
        );
        assert_eq!(access.visibility("lucas", "missing").await.unwrap(), None);
    }

    #[tokio::test]
    async fn tokens_name_their_user_and_are_stored_only_as_digests() {
        let (file, access) = fixture("tokens").await;
        let token = access.create_token("alice", "laptop").await.unwrap();
        assert_eq!(token.len(), 64);
        assert_eq!(
            access.authenticate(&token).await.unwrap().as_deref(),
            Some("alice")
        );
        assert_eq!(access.authenticate("not-a-token").await.unwrap(), None);

        // Why: the token itself must not be what the database holds.
        let raw = Database::new(&file.url()).await.unwrap();
        assert_eq!(raw.find_token_owner(&token).await.unwrap(), None);
    }

    #[tokio::test]
    async fn tokens_for_unknown_users_are_refused() {
        let (_file, access) = fixture("unknown").await;
        assert!(access.create_token("nobody", "x").await.is_err());
    }
}
