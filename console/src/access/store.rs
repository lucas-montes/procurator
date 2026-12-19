//! The console's SQLite store: login tokens and sessions (stored as
//! digests), the append-only audit log, and personal views.

use std::path::Path;

use serde::Serialize;
use sqlx::{Row, SqlitePool, sqlite::SqliteConnectOptions};

use super::secret::{digest, random};

const SCHEMA: [&str; 6] = [
    "CREATE TABLE IF NOT EXISTS tokens (
        digest TEXT PRIMARY KEY,
        user TEXT NOT NULL,
        label TEXT NOT NULL,
        created_at INTEGER NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS sessions (
        digest TEXT PRIMARY KEY,
        user TEXT NOT NULL,
        expires_at INTEGER NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS audit (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        at INTEGER NOT NULL,
        user TEXT NOT NULL,
        action TEXT NOT NULL,
        target TEXT NOT NULL,
        parameters TEXT NOT NULL,
        result TEXT NOT NULL
    )",
    // Why triggers: append-only holds even for a bug in this file.
    "CREATE TRIGGER IF NOT EXISTS audit_no_update BEFORE UPDATE ON audit
     BEGIN SELECT RAISE(ABORT, 'the audit log is append-only'); END",
    "CREATE TRIGGER IF NOT EXISTS audit_no_delete BEFORE DELETE ON audit
     BEGIN SELECT RAISE(ABORT, 'the audit log is append-only'); END",
    // Personal views: `settings` is the page's JSON; `share` is `me`,
    // `team` (the owner's groups) or `everyone`.
    "CREATE TABLE IF NOT EXISTS views (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        owner TEXT NOT NULL,
        name TEXT NOT NULL,
        share TEXT NOT NULL,
        groups TEXT NOT NULL,
        settings TEXT NOT NULL,
        UNIQUE (owner, name)
    )",
];

/// A store failure.
#[derive(Debug)]
pub enum StoreError {
    Sqlite(sqlx::Error),
    Random(getrandom::Error),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sqlite(error) => write!(f, "console store: {error}"),
            Self::Random(error) => write!(f, "no randomness: {error}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<sqlx::Error> for StoreError {
    fn from(error: sqlx::Error) -> Self {
        Self::Sqlite(error)
    }
}

impl From<getrandom::Error> for StoreError {
    fn from(error: getrandom::Error) -> Self {
        Self::Random(error)
    }
}

/// One audit line.
#[derive(Debug, Serialize)]
pub struct AuditEntry {
    id: i64,
    at: i64,
    user: String,
    action: String,
    target: String,
    parameters: String,
    result: String,
}

/// A saved personal view.
#[derive(Debug, Serialize)]
pub struct View {
    id: i64,
    owner: String,
    name: String,
    share: String,
    settings: String,
}

#[derive(Debug, Clone)]
pub struct AccessStore {
    pool: SqlitePool,
}

impl AccessStore {
    /// Opens (or creates) the store at `path`.
    ///
    /// # Errors
    ///
    /// When `SQLite` fails.
    pub async fn open(path: &Path) -> Result<Self, StoreError> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true);
        let pool = SqlitePool::connect_with(options).await?;
        for statement in SCHEMA {
            sqlx::query(statement).execute(&pool).await?;
        }
        Ok(Self { pool })
    }

    /// A new login token for `user`; only its digest is kept.
    ///
    /// # Errors
    ///
    /// When `SQLite` fails or there is no randomness.
    pub async fn create_token(
        &self,
        user: &str,
        label: &str,
        now: i64,
    ) -> Result<String, StoreError> {
        let token = random()?;
        sqlx::query("INSERT INTO tokens (digest, user, label, created_at) VALUES (?, ?, ?, ?)")
            .bind(digest(&token))
            .bind(user)
            .bind(label)
            .bind(now)
            .execute(&self.pool)
            .await?;
        Ok(token)
    }

    /// The user a token belongs to.
    ///
    /// # Errors
    ///
    /// When `SQLite` fails.
    pub async fn token_user(&self, token: &str) -> Result<Option<String>, StoreError> {
        Ok(sqlx::query("SELECT user FROM tokens WHERE digest = ?")
            .bind(digest(token))
            .fetch_optional(&self.pool)
            .await?
            .map(|row| row.get("user")))
    }

    /// A new session for `user` until `expires_at`; returns its id.
    ///
    /// # Errors
    ///
    /// When `SQLite` fails or there is no randomness.
    pub async fn open_session(&self, user: &str, expires_at: i64) -> Result<String, StoreError> {
        let id = random()?;
        sqlx::query("INSERT INTO sessions (digest, user, expires_at) VALUES (?, ?, ?)")
            .bind(digest(&id))
            .bind(user)
            .bind(expires_at)
            .execute(&self.pool)
            .await?;
        Ok(id)
    }

    /// The user of a live session; expired sessions are dropped on the way.
    ///
    /// # Errors
    ///
    /// When `SQLite` fails.
    pub async fn session_user(&self, id: &str, now: i64) -> Result<Option<String>, StoreError> {
        sqlx::query("DELETE FROM sessions WHERE expires_at <= ?")
            .bind(now)
            .execute(&self.pool)
            .await?;
        Ok(sqlx::query("SELECT user FROM sessions WHERE digest = ?")
            .bind(digest(id))
            .fetch_optional(&self.pool)
            .await?
            .map(|row| row.get("user")))
    }

    /// Ends a session.
    ///
    /// # Errors
    ///
    /// When `SQLite` fails.
    pub async fn close_session(&self, id: &str) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM sessions WHERE digest = ?")
            .bind(digest(id))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Appends one line to the audit log.
    ///
    /// # Errors
    ///
    /// When `SQLite` fails.
    pub async fn audit(
        &self,
        at: i64,
        (user, action, target): (&str, &str, &str),
        (parameters, result): (&str, &str),
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO audit (at, user, action, target, parameters, result)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(at)
        .bind(user)
        .bind(action)
        .bind(target)
        .bind(parameters)
        .bind(result)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The newest `limit` audit lines, newest first.
    ///
    /// # Errors
    ///
    /// When `SQLite` fails.
    pub async fn audit_log(&self, limit: u32) -> Result<Vec<AuditEntry>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, at, user, action, target, parameters, result FROM audit
             ORDER BY id DESC LIMIT ?",
        )
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .iter()
            .map(|row| AuditEntry {
                id: row.get("id"),
                at: row.get("at"),
                user: row.get("user"),
                action: row.get("action"),
                target: row.get("target"),
                parameters: row.get("parameters"),
                result: row.get("result"),
            })
            .collect())
    }

    /// Saves (or replaces) `owner`'s view `name`. `groups` are the owner's
    /// groups when shared with the team.
    ///
    /// # Errors
    ///
    /// When `SQLite` fails.
    pub async fn save_view(
        &self,
        (owner, name): (&str, &str),
        (share, groups): (&str, &[&str]),
        settings: &str,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO views (owner, name, share, groups, settings) VALUES (?, ?, ?, ?, ?)
             ON CONFLICT (owner, name) DO UPDATE SET
               share = excluded.share, groups = excluded.groups, settings = excluded.settings",
        )
        .bind(owner)
        .bind(name)
        .bind(share)
        .bind(format!(",{},", groups.join(",")))
        .bind(settings)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The views `user` may see: their own, those shared with everyone, and
    /// those shared with a team `user` is in (`groups`).
    ///
    /// # Errors
    ///
    /// When `SQLite` fails.
    pub async fn views(&self, user: &str, groups: &[&str]) -> Result<Vec<View>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, owner, name, share, groups, settings FROM views ORDER BY name, owner",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .iter()
            .filter(|row| {
                let (owner, share, shared): (&str, &str, &str) =
                    (row.get("owner"), row.get("share"), row.get("groups"));
                owner == user
                    || share == "everyone"
                    || (share == "team"
                        && groups
                            .iter()
                            .any(|group| shared.contains(&format!(",{group},"))))
            })
            .map(|row| View {
                id: row.get("id"),
                owner: row.get("owner"),
                name: row.get("name"),
                share: row.get("share"),
                settings: row.get("settings"),
            })
            .collect())
    }

    /// Deletes `owner`'s view `id`; false when it is not theirs.
    ///
    /// # Errors
    ///
    /// When `SQLite` fails.
    pub async fn delete_view(&self, owner: &str, id: i64) -> Result<bool, StoreError> {
        Ok(sqlx::query("DELETE FROM views WHERE id = ? AND owner = ?")
            .bind(id)
            .bind(owner)
            .execute(&self.pool)
            .await?
            .rows_affected()
            > 0)
    }
}
