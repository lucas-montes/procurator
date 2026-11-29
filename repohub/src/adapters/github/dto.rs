use serde::{Deserialize, Serialize};

use crate::domain::ProjectConfiguration;

#[derive(Debug, Deserialize)]
pub struct CreateUserRequest {
    username: String,
    email: Option<String>,
}

impl CreateUserRequest {
    #[must_use]
    pub fn username(&self) -> &str {
        &self.username
    }
    #[must_use]
    pub fn email(&self) -> Option<&str> {
        self.email.as_deref()
    }
}

#[derive(Debug, Deserialize)]
pub struct CreateProjectRequest {
    name: String,
    description: Option<String>,
}

impl CreateProjectRequest {
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
    #[must_use]
    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }
}

#[derive(Debug, Deserialize)]
pub struct CreateRepositoryRequest {
    name: String,
    git_url: Option<String>,
}

impl CreateRepositoryRequest {
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
    #[must_use]
    pub fn git_url(&self) -> Option<&str> {
        self.git_url.as_deref()
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SaveConfigurationRequest {
    configuration: ProjectConfiguration,
}

impl SaveConfigurationRequest {
    #[must_use]
    pub fn configuration(&self) -> &ProjectConfiguration {
        &self.configuration
    }
}
