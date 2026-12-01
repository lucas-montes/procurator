//! Database Infrastructure Layer
//!
//! Handles database connection, schema initialization, and provides
//! data access methods for users, projects, and repositories.

use std::{ops::Deref, str::FromStr};

use sqlx::{SqlitePool, sqlite::SqliteConnectOptions};
use tracing::info;

#[derive(Debug)]
pub enum DatabaseError {
    Connection(sqlx::Error),
    Query(sqlx::Error),
    InvalidData(String),
    NotFound(String),
}

impl std::fmt::Display for DatabaseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DatabaseError::Connection(err) => write!(f, "Database connection error: {err}"),
            DatabaseError::Query(err) => write!(f, "Database query error: {err}"),
            DatabaseError::InvalidData(msg) => write!(f, "Invalid data: {msg}"),
            DatabaseError::NotFound(msg) => write!(f, "Not found: {msg}"),
        }
    }
}

impl std::error::Error for DatabaseError {}

impl From<sqlx::Error> for DatabaseError {
    fn from(err: sqlx::Error) -> Self {
        DatabaseError::Query(err)
    }
}

/// Database row for users table
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct UserRow {
    id: i64,
    username: String,
    email: Option<String>,
    created_at: String,
}

impl UserRow {
    /// Every field, moved out, for the conversion into its domain type.
    #[must_use]
    pub fn into_raw(self) -> (i64, String, Option<String>, String) {
        (self.id, self.username, self.email, self.created_at)
    }
    #[must_use]
    pub fn username(&self) -> &str {
        &self.username
    }
    #[must_use]
    pub fn id(&self) -> i64 {
        self.id
    }
    #[must_use]
    pub fn email(&self) -> Option<&str> {
        self.email.as_deref()
    }
    #[must_use]
    pub fn created_at(&self) -> &str {
        &self.created_at
    }
}

/// Database row for projects table
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ProjectRow {
    id: i64,
    name: String,
    owner_id: i64,
    description: Option<String>,
    created_at: String,
}

impl ProjectRow {
    /// Every field, moved out, for the conversion into its domain type.
    #[must_use]
    pub fn into_raw(self) -> (i64, String, i64, Option<String>, String) {
        (
            self.id,
            self.name,
            self.owner_id,
            self.description,
            self.created_at,
        )
    }
    #[must_use]
    pub fn owner_id(&self) -> i64 {
        self.owner_id
    }
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
    #[must_use]
    pub fn id(&self) -> i64 {
        self.id
    }
    #[must_use]
    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }
    #[must_use]
    pub fn created_at(&self) -> &str {
        &self.created_at
    }
}

/// Database row for repositories table
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct RepositoryRow {
    id: i64,
    project_id: i64,
    name: String,
    git_url: String,
    created_at: String,
}

impl RepositoryRow {
    /// Every field, moved out, for the conversion into its domain type.
    #[must_use]
    pub fn into_raw(self) -> (i64, i64, String, String, String) {
        (
            self.id,
            self.project_id,
            self.name,
            self.git_url,
            self.created_at,
        )
    }
    #[must_use]
    pub fn project_id(&self) -> i64 {
        self.project_id
    }
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
    #[must_use]
    pub fn id(&self) -> i64 {
        self.id
    }
    #[must_use]
    pub fn git_url(&self) -> &str {
        &self.git_url
    }
    #[must_use]
    pub fn created_at(&self) -> &str {
        &self.created_at
    }
}

/// A repository with its owner and visibility, for access decisions.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct RepositoryAccessRow {
    repository_id: i64,
    project_id: i64,
    owner: String,
    visibility: String,
}

impl RepositoryAccessRow {
    #[must_use]
    pub fn visibility(&self) -> &str {
        &self.visibility
    }
    #[must_use]
    pub fn repository_id(&self) -> i64 {
        self.repository_id
    }
    #[must_use]
    pub fn project_id(&self) -> i64 {
        self.project_id
    }
    #[must_use]
    pub fn owner(&self) -> &str {
        &self.owner
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ReviewChangeRow {
    id: i64,
    repository_id: i64,
    change_key: String,
    target_branch: String,
    subject: String,
    owner_user_id: i64,
    status: String,
    current_patch_set: i32,
    created_at: String,
    updated_at: String,
}

impl ReviewChangeRow {
    /// Every field, moved out, for the conversion into its domain type.
    #[must_use]
    pub fn into_raw(
        self,
    ) -> (
        i64,
        i64,
        String,
        String,
        String,
        i64,
        String,
        i32,
        String,
        String,
    ) {
        (
            self.id,
            self.repository_id,
            self.change_key,
            self.target_branch,
            self.subject,
            self.owner_user_id,
            self.status,
            self.current_patch_set,
            self.created_at,
            self.updated_at,
        )
    }
    #[must_use]
    pub fn updated_at(&self) -> &str {
        &self.updated_at
    }
    #[must_use]
    pub fn target_branch(&self) -> &str {
        &self.target_branch
    }
    #[must_use]
    pub fn subject(&self) -> &str {
        &self.subject
    }
    #[must_use]
    pub fn status(&self) -> &str {
        &self.status
    }
    #[must_use]
    pub fn repository_id(&self) -> i64 {
        self.repository_id
    }
    #[must_use]
    pub fn owner_user_id(&self) -> i64 {
        self.owner_user_id
    }
    #[must_use]
    pub fn id(&self) -> i64 {
        self.id
    }
    #[must_use]
    pub fn current_patch_set(&self) -> i32 {
        self.current_patch_set
    }
    #[must_use]
    pub fn created_at(&self) -> &str {
        &self.created_at
    }
    #[must_use]
    pub fn change_key(&self) -> &str {
        &self.change_key
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ReviewApprovalRow {
    user_id: i64,
    label: String,
    value: i32,
}

impl ReviewApprovalRow {
    /// Every field, moved out, for the conversion into its domain type.
    #[must_use]
    pub fn into_raw(self) -> (i64, String, i32) {
        (self.user_id, self.label, self.value)
    }
    #[must_use]
    pub fn value(&self) -> i32 {
        self.value
    }
    #[must_use]
    pub fn user_id(&self) -> i64 {
        self.user_id
    }
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ReviewPolicyOverrideRow {
    policy_json: String,
}

impl ReviewPolicyOverrideRow {
    #[must_use]
    pub fn policy_json(&self) -> &str {
        &self.policy_json
    }
}

#[derive(Clone)]
pub struct Database {
    pool: SqlitePool,
}

impl Deref for Database {
    type Target = SqlitePool;
    fn deref(&self) -> &Self::Target {
        &self.pool
    }
}

impl Database {
    /// # Errors
    ///
    /// When the database cannot be opened or its tables created.
    pub async fn new(database_url: &str) -> Result<Self, DatabaseError> {
        let database_config = SqliteConnectOptions::from_str(database_url)
            .map_err(DatabaseError::Connection)?
            .create_if_missing(true);

        let pool = SqlitePool::connect_lazy_with(database_config);

        let db = Self { pool };
        db.initialize_tables().await?;

        info!("Database initialized at {}", database_url);
        Ok(db)
    }

    #[allow(clippy::too_many_lines, reason = "one statement per table, in order")]
    async fn initialize_tables(&self) -> Result<(), DatabaseError> {
        // Users table
        sqlx::query(
            r"
            CREATE TABLE IF NOT EXISTS users (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                username TEXT NOT NULL UNIQUE,
                email TEXT,
                created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
            )
            ",
        )
        .execute(&self.pool)
        .await?;

        // Projects table
        sqlx::query(
            r"
            CREATE TABLE IF NOT EXISTS projects (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL,
                owner_id INTEGER NOT NULL,
                description TEXT,
                created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
                FOREIGN KEY (owner_id) REFERENCES users(id),
                UNIQUE(owner_id, name)
            )
            ",
        )
        .execute(&self.pool)
        .await?;

        // Repositories table
        sqlx::query(
            r"
            CREATE TABLE IF NOT EXISTS repositories (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                project_id INTEGER NOT NULL,
                name TEXT NOT NULL,
                git_url TEXT NOT NULL,
                created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
                FOREIGN KEY (project_id) REFERENCES projects(id),
                UNIQUE(project_id, name)
            )
            ",
        )
        .execute(&self.pool)
        .await?;

        // Project members table (for collaboration)
        sqlx::query(
            r"
            CREATE TABLE IF NOT EXISTS project_members (
                project_id INTEGER NOT NULL,
                user_id INTEGER NOT NULL,
                role TEXT NOT NULL DEFAULT 'member',
                created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
                PRIMARY KEY (project_id, user_id),
                FOREIGN KEY (project_id) REFERENCES projects(id),
                FOREIGN KEY (user_id) REFERENCES users(id)
            )
            ",
        )
        .execute(&self.pool)
        .await?;

        // Create indexes for performance
        sqlx::query("CREATE INDEX IF NOT EXISTS idx_projects_owner_id ON projects(owner_id)")
            .execute(&self.pool)
            .await?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_repositories_project_id ON repositories(project_id)",
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_project_members_user_id ON project_members(user_id)",
        )
        .execute(&self.pool)
        .await?;

        // Gerrit-like review changes
        sqlx::query(
            r"
            CREATE TABLE IF NOT EXISTS review_changes (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                repository_id INTEGER NOT NULL,
                change_key TEXT NOT NULL UNIQUE,
                target_branch TEXT NOT NULL,
                subject TEXT NOT NULL,
                owner_user_id INTEGER NOT NULL,
                status TEXT NOT NULL,
                current_patch_set INTEGER NOT NULL DEFAULT 1,
                created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
                updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
                FOREIGN KEY (repository_id) REFERENCES repositories(id),
                FOREIGN KEY (owner_user_id) REFERENCES users(id)
            )
            ",
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            r"
            CREATE TABLE IF NOT EXISTS review_patch_sets (
                change_id INTEGER NOT NULL,
                number INTEGER NOT NULL,
                revision TEXT NOT NULL,
                kind TEXT NOT NULL,
                uploader_user_id INTEGER NOT NULL,
                created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
                PRIMARY KEY (change_id, number),
                FOREIGN KEY (change_id) REFERENCES review_changes(id),
                FOREIGN KEY (uploader_user_id) REFERENCES users(id)
            )
            ",
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            r"
            CREATE TABLE IF NOT EXISTS review_approvals (
                change_id INTEGER NOT NULL,
                user_id INTEGER NOT NULL,
                label TEXT NOT NULL,
                value INTEGER NOT NULL,
                updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
                PRIMARY KEY (change_id, user_id, label),
                FOREIGN KEY (change_id) REFERENCES review_changes(id),
                FOREIGN KEY (user_id) REFERENCES users(id)
            )
            ",
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            r"
            CREATE TABLE IF NOT EXISTS review_policy_overrides (
                scope_type TEXT NOT NULL,
                scope_id INTEGER NOT NULL,
                policy_json TEXT NOT NULL,
                updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
                PRIMARY KEY (scope_type, scope_id)
            )
            ",
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_review_changes_repo_id ON review_changes(repository_id)",
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_review_patch_sets_change_id ON review_patch_sets(change_id)",
        )
        .execute(&self.pool)
        .await?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_review_approvals_change_id ON review_approvals(change_id)",
        )
        .execute(&self.pool)
        .await?;

        // Why: databases made before visibility existed get the column in place;
        // existing repos stay private until someone opens them.
        self.add_column_if_missing(
            "repositories",
            "visibility",
            "TEXT NOT NULL DEFAULT 'private'",
        )
        .await?;

        // Why: only the SHA-256 of a token is stored, never the token itself.
        sqlx::query(
            r"
            CREATE TABLE IF NOT EXISTS api_tokens (
                token_hash TEXT PRIMARY KEY,
                user_id INTEGER NOT NULL,
                label TEXT NOT NULL,
                created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
                FOREIGN KEY (user_id) REFERENCES users(id)
            )
            ",
        )
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    /// Add `column` to `table` unless it is already there. Only ever called
    /// with the constant names above, never with input.
    async fn add_column_if_missing(
        &self,
        table: &str,
        column: &str,
        definition: &str,
    ) -> Result<(), DatabaseError> {
        let existing: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info(?)")
            .bind(table)
            .fetch_all(&self.pool)
            .await?;
        if existing.iter().any(|name| name == column) {
            return Ok(());
        }
        sqlx::query(&format!(
            "ALTER TABLE {table} ADD COLUMN {column} {definition}"
        ))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    // ========== Access Operations ==========

    /// The repository `repo_name` of the user `owner`, with its visibility.
    /// Why: on disk a repo lives at `<owner>/<name>`, so this is its identity.
    ///
    /// # Errors
    ///
    /// When the query fails.
    pub async fn find_repository_by_owner(
        &self,
        owner: &str,
        repo_name: &str,
    ) -> Result<Option<RepositoryAccessRow>, DatabaseError> {
        Ok(sqlx::query_as::<_, RepositoryAccessRow>(
            r"
            SELECT r.id AS repository_id, r.project_id, u.username AS owner, r.visibility
            FROM repositories r
            JOIN projects p ON p.id = r.project_id
            JOIN users u ON u.id = p.owner_id
            WHERE u.username = ? AND r.name = ?
            ",
        )
        .bind(owner)
        .bind(repo_name)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// The name of the project the repo `owner/repo_name` belongs to.
    /// Why: links from outside repohub (the console) know the repo, not its
    /// project.
    ///
    /// # Errors
    ///
    /// When the query fails.
    pub async fn project_of_repository(
        &self,
        owner: &str,
        repo_name: &str,
    ) -> Result<Option<String>, DatabaseError> {
        Ok(sqlx::query_scalar(
            r"
            SELECT p.name FROM repositories r
            JOIN projects p ON p.id = r.project_id
            JOIN users u ON u.id = p.owner_id
            WHERE u.username = ? AND r.name = ?
            ",
        )
        .bind(owner)
        .bind(repo_name)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Whether the user `username` is a member of project `project_id`.
    ///
    /// # Errors
    ///
    /// When the query fails.
    pub async fn is_project_member(
        &self,
        project_id: i64,
        username: &str,
    ) -> Result<bool, DatabaseError> {
        let found: i64 = sqlx::query_scalar(
            r"
            SELECT EXISTS(
                SELECT 1 FROM project_members m
                JOIN users u ON u.id = m.user_id
                WHERE m.project_id = ? AND u.username = ?
            )
            ",
        )
        .bind(project_id)
        .bind(username)
        .fetch_one(&self.pool)
        .await?;
        Ok(found != 0)
    }

    /// Store a new API token for `user_id`, by its hash.
    ///
    /// # Errors
    ///
    /// When the query fails.
    pub async fn create_api_token(
        &self,
        user_id: i64,
        token_hash: &str,
        label: &str,
    ) -> Result<(), DatabaseError> {
        sqlx::query("INSERT INTO api_tokens (token_hash, user_id, label) VALUES (?, ?, ?)")
            .bind(token_hash)
            .bind(user_id)
            .bind(label)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The username a token hash belongs to, if any.
    ///
    /// # Errors
    ///
    /// When the query fails.
    pub async fn find_token_owner(
        &self,
        token_hash: &str,
    ) -> Result<Option<String>, DatabaseError> {
        Ok(sqlx::query_scalar(
            r"
            SELECT u.username FROM api_tokens t
            JOIN users u ON u.id = t.user_id
            WHERE t.token_hash = ?
            ",
        )
        .bind(token_hash)
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Set a repository's visibility by its id.
    ///
    /// # Errors
    ///
    /// When the query fails.
    pub async fn set_repository_visibility(
        &self,
        repository_id: i64,
        visibility: &str,
    ) -> Result<(), DatabaseError> {
        let result = sqlx::query("UPDATE repositories SET visibility = ? WHERE id = ?")
            .bind(visibility)
            .bind(repository_id)
            .execute(&self.pool)
            .await?;
        if result.rows_affected() == 0 {
            return Err(DatabaseError::NotFound(format!(
                "repository {repository_id} not found"
            )));
        }
        Ok(())
    }

    // ========== User Operations ==========

    /// # Errors
    ///
    /// When the query fails.
    pub async fn create_user(
        &self,
        username: &str,
        email: Option<&str>,
    ) -> Result<i64, DatabaseError> {
        let result = sqlx::query(
            r"
            INSERT INTO users (username, email)
            VALUES (?, ?)
            ",
        )
        .bind(username)
        .bind(email)
        .execute(&self.pool)
        .await?;

        Ok(result.last_insert_rowid())
    }

    /// # Errors
    ///
    /// When the query fails, or no row matches.
    pub async fn get_user_by_username(&self, username: &str) -> Result<UserRow, DatabaseError> {
        sqlx::query_as::<_, UserRow>(
            r"
            SELECT id, username, email, created_at
            FROM users
            WHERE username = ?
            ",
        )
        .bind(username)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| match e {
            sqlx::Error::RowNotFound => {
                DatabaseError::NotFound(format!("User '{username}' not found"))
            }
            e => DatabaseError::Query(e),
        })
    }

    /// # Errors
    ///
    /// When the query fails.
    pub async fn list_users(&self) -> Result<Vec<UserRow>, DatabaseError> {
        sqlx::query_as::<_, UserRow>(
            r"
            SELECT id, username, email, created_at
            FROM users
            ORDER BY username
            ",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(DatabaseError::Query)
    }

    // ========== Project Operations ==========

    /// # Errors
    ///
    /// When the query fails.
    pub async fn create_project(
        &self,
        name: &str,
        owner_id: i64,
        description: Option<&str>,
    ) -> Result<i64, DatabaseError> {
        let result = sqlx::query(
            r"
            INSERT INTO projects (name, owner_id, description)
            VALUES (?, ?, ?)
            ",
        )
        .bind(name)
        .bind(owner_id)
        .bind(description)
        .execute(&self.pool)
        .await?;

        Ok(result.last_insert_rowid())
    }

    /// # Errors
    ///
    /// When the query fails, or no row matches.
    pub async fn get_project(
        &self,
        owner_id: i64,
        project_name: &str,
    ) -> Result<ProjectRow, DatabaseError> {
        sqlx::query_as::<_, ProjectRow>(
            r"
            SELECT id, name, owner_id, description, created_at
            FROM projects
            WHERE owner_id = ? AND name = ?
            ",
        )
        .bind(owner_id)
        .bind(project_name)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| match e {
            sqlx::Error::RowNotFound => DatabaseError::NotFound(format!(
                "Project '{project_name}' not found for owner_id {owner_id}"
            )),
            e => DatabaseError::Query(e),
        })
    }

    /// # Errors
    ///
    /// When the query fails.
    pub async fn list_projects_by_owner(
        &self,
        owner_id: i64,
    ) -> Result<Vec<ProjectRow>, DatabaseError> {
        sqlx::query_as::<_, ProjectRow>(
            r"
            SELECT id, name, owner_id, description, created_at
            FROM projects
            WHERE owner_id = ?
            ORDER BY name
            ",
        )
        .bind(owner_id)
        .fetch_all(&self.pool)
        .await
        .map_err(DatabaseError::Query)
    }

    // ========== Repository Operations ==========

    /// # Errors
    ///
    /// When the query fails.
    pub async fn create_repository(
        &self,
        project_id: i64,
        name: &str,
        git_url: &str,
    ) -> Result<i64, DatabaseError> {
        let result = sqlx::query(
            r"
            INSERT INTO repositories (project_id, name, git_url)
            VALUES (?, ?, ?)
            ",
        )
        .bind(project_id)
        .bind(name)
        .bind(git_url)
        .execute(&self.pool)
        .await?;

        Ok(result.last_insert_rowid())
    }

    /// # Errors
    ///
    /// When the query fails, or no row matches.
    pub async fn get_repository(
        &self,
        project_id: i64,
        repo_name: &str,
    ) -> Result<RepositoryRow, DatabaseError> {
        sqlx::query_as::<_, RepositoryRow>(
            r"
            SELECT id, project_id, name, git_url, created_at
            FROM repositories
            WHERE project_id = ? AND name = ?
            ",
        )
        .bind(project_id)
        .bind(repo_name)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| match e {
            sqlx::Error::RowNotFound => DatabaseError::NotFound(format!(
                "Repository '{repo_name}' not found in project_id {project_id}"
            )),
            e => DatabaseError::Query(e),
        })
    }

    /// # Errors
    ///
    /// When the query fails, or no row matches.
    pub async fn get_repository_by_id(
        &self,
        repository_id: i64,
    ) -> Result<RepositoryRow, DatabaseError> {
        sqlx::query_as::<_, RepositoryRow>(
            r"
            SELECT id, project_id, name, git_url, created_at
            FROM repositories
            WHERE id = ?
            ",
        )
        .bind(repository_id)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| match e {
            sqlx::Error::RowNotFound => {
                DatabaseError::NotFound(format!("Repository with id {repository_id} not found"))
            }
            e => DatabaseError::Query(e),
        })
    }

    /// # Errors
    ///
    /// When the query fails.
    pub async fn list_repositories_by_project(
        &self,
        project_id: i64,
    ) -> Result<Vec<RepositoryRow>, DatabaseError> {
        sqlx::query_as::<_, RepositoryRow>(
            r"
            SELECT id, project_id, name, git_url, created_at
            FROM repositories
            WHERE project_id = ?
            ORDER BY name
            ",
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await
        .map_err(DatabaseError::Query)
    }

    // ========== Project Members Operations ==========

    /// # Errors
    ///
    /// When the query fails.
    pub async fn add_project_member(
        &self,
        project_id: i64,
        user_id: i64,
        role: &str,
    ) -> Result<(), DatabaseError> {
        sqlx::query(
            r"
            INSERT INTO project_members (project_id, user_id, role)
            VALUES (?, ?, ?)
            ",
        )
        .bind(project_id)
        .bind(user_id)
        .bind(role)
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    // ========== Review Operations ==========

    /// # Errors
    ///
    /// When the query fails.
    #[allow(clippy::too_many_arguments, reason = "one argument per column")]
    pub async fn create_review_change(
        &self,
        repository_id: i64,
        change_key: &str,
        target_branch: &str,
        subject: &str,
        owner_user_id: i64,
        status: &str,
        current_patch_set: i32,
    ) -> Result<i64, DatabaseError> {
        let result = sqlx::query(
            r"
            INSERT INTO review_changes (
                repository_id, change_key, target_branch, subject,
                owner_user_id, status, current_patch_set
            )
            VALUES (?, ?, ?, ?, ?, ?, ?)
            ",
        )
        .bind(repository_id)
        .bind(change_key)
        .bind(target_branch)
        .bind(subject)
        .bind(owner_user_id)
        .bind(status)
        .bind(current_patch_set)
        .execute(&self.pool)
        .await?;

        Ok(result.last_insert_rowid())
    }

    /// # Errors
    ///
    /// When the query fails, or no row matches.
    pub async fn get_review_change(
        &self,
        change_id: i64,
    ) -> Result<ReviewChangeRow, DatabaseError> {
        sqlx::query_as::<_, ReviewChangeRow>(
            r"
            SELECT
                id, repository_id, change_key, target_branch, subject,
                owner_user_id, status, current_patch_set, created_at, updated_at
            FROM review_changes
            WHERE id = ?
            ",
        )
        .bind(change_id)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| match e {
            sqlx::Error::RowNotFound => {
                DatabaseError::NotFound(format!("Review change with id {change_id} not found"))
            }
            e => DatabaseError::Query(e),
        })
    }

    /// # Errors
    ///
    /// When the query fails.
    pub async fn update_review_change_status(
        &self,
        change_id: i64,
        status: &str,
    ) -> Result<(), DatabaseError> {
        let result = sqlx::query(
            r"
            UPDATE review_changes
            SET status = ?, updated_at = CURRENT_TIMESTAMP
            WHERE id = ?
            ",
        )
        .bind(status)
        .bind(change_id)
        .execute(&self.pool)
        .await?;

        if result.rows_affected() == 0 {
            return Err(DatabaseError::NotFound(format!(
                "Review change with id {change_id} not found"
            )));
        }

        Ok(())
    }

    /// # Errors
    ///
    /// When the query fails.
    pub async fn list_review_changes_by_repository(
        &self,
        repository_id: i64,
    ) -> Result<Vec<ReviewChangeRow>, DatabaseError> {
        sqlx::query_as::<_, ReviewChangeRow>(
            r"
            SELECT
                id, repository_id, change_key, target_branch, subject,
                owner_user_id, status, current_patch_set, created_at, updated_at
            FROM review_changes
            WHERE repository_id = ?
            ORDER BY id DESC
            ",
        )
        .bind(repository_id)
        .fetch_all(&self.pool)
        .await
        .map_err(DatabaseError::Query)
    }

    /// # Errors
    ///
    /// When the query fails.
    pub async fn append_review_patch_set(
        &self,
        change_id: i64,
        number: i32,
        revision: &str,
        kind: &str,
        uploader_user_id: i64,
    ) -> Result<(), DatabaseError> {
        sqlx::query(
            r"
            INSERT INTO review_patch_sets (
                change_id, number, revision, kind, uploader_user_id
            )
            VALUES (?, ?, ?, ?, ?)
            ",
        )
        .bind(change_id)
        .bind(number)
        .bind(revision)
        .bind(kind)
        .bind(uploader_user_id)
        .execute(&self.pool)
        .await?;

        sqlx::query(
            r"
            UPDATE review_changes
            SET current_patch_set = ?, updated_at = CURRENT_TIMESTAMP
            WHERE id = ?
            ",
        )
        .bind(number)
        .bind(change_id)
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    /// # Errors
    ///
    /// When the query fails.
    pub async fn upsert_review_approval(
        &self,
        change_id: i64,
        user_id: i64,
        label: &str,
        value: i32,
    ) -> Result<(), DatabaseError> {
        sqlx::query(
            r"
            INSERT INTO review_approvals (change_id, user_id, label, value)
            VALUES (?, ?, ?, ?)
            ON CONFLICT(change_id, user_id, label)
            DO UPDATE SET
                value = excluded.value,
                updated_at = CURRENT_TIMESTAMP
            ",
        )
        .bind(change_id)
        .bind(user_id)
        .bind(label)
        .bind(value)
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    /// # Errors
    ///
    /// When the query fails.
    pub async fn list_review_approvals(
        &self,
        change_id: i64,
    ) -> Result<Vec<ReviewApprovalRow>, DatabaseError> {
        sqlx::query_as::<_, ReviewApprovalRow>(
            r"
            SELECT user_id, label, value
            FROM review_approvals
            WHERE change_id = ?
            ORDER BY label, user_id
            ",
        )
        .bind(change_id)
        .fetch_all(&self.pool)
        .await
        .map_err(DatabaseError::Query)
    }

    /// # Errors
    ///
    /// When the query fails, or no row matches.
    pub async fn get_review_policy_override(
        &self,
        scope_type: &str,
        scope_id: i64,
    ) -> Result<Option<ReviewPolicyOverrideRow>, DatabaseError> {
        sqlx::query_as::<_, ReviewPolicyOverrideRow>(
            r"
            SELECT policy_json
            FROM review_policy_overrides
            WHERE scope_type = ? AND scope_id = ?
            ",
        )
        .bind(scope_type)
        .bind(scope_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(DatabaseError::Query)
    }
}
