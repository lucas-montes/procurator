use serde::{Deserialize, Serialize};

use crate::adapters::shared::database::{ProjectRow, RepositoryRow, UserRow};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    id: i64,
    username: String,
    email: Option<String>,
    created_at: String,
}

impl User {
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

impl From<UserRow> for User {
    fn from(row: UserRow) -> Self {
        let (id, username, email, created_at) = row.into_raw();
        Self {
            id,
            username,
            email,
            created_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    id: i64,
    name: String,
    owner_id: i64,
    description: Option<String>,
    created_at: String,
}

impl Project {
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

impl From<ProjectRow> for Project {
    fn from(row: ProjectRow) -> Self {
        let (id, name, owner_id, description, created_at) = row.into_raw();
        Self {
            id,
            name,
            owner_id,
            description,
            created_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Repository {
    id: i64,
    project_id: i64,
    name: String,
    git_url: String,
    created_at: String,
}

impl Repository {
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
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

impl From<RepositoryRow> for Repository {
    fn from(row: RepositoryRow) -> Self {
        let (id, project_id, name, git_url, created_at) = row.into_raw();
        Self {
            id,
            project_id,
            name,
            git_url,
            created_at,
        }
    }
}
