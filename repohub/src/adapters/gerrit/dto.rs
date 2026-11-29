use serde::{Deserialize, Serialize};

use crate::{
    application::gerrit::ChangeSummary,
    domain::{ApprovalRecord, Change},
};

#[derive(Debug, Deserialize)]
pub struct CreateChangeRequest {
    subject: String,
    target_branch: String,
    revision: String,
    change_key: Option<String>,
    kind: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UploadPatchSetRequest {
    revision: String,
    uploader_username: Option<String>,
    kind: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct VoteRequest {
    reviewer_username: String,
    label: String,
    value: i32,
}

#[derive(Debug, Serialize, Clone)]
pub struct ChangeDto {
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

impl ChangeDto {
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
    pub fn id(&self) -> i64 {
        self.id
    }
    #[must_use]
    pub fn current_patch_set(&self) -> i32 {
        self.current_patch_set
    }
}

#[derive(Debug, Serialize, Clone)]
pub struct ApprovalDto {
    user_id: i64,
    label: String,
    value: i32,
}

#[derive(Debug, Serialize, Clone)]
pub struct ReadinessCheckDto {
    name: String,
    passed: bool,
}

#[derive(Debug, Serialize, Clone)]
pub struct ChangeDetailDto {
    change: ChangeDto,
    approvals: Vec<ApprovalDto>,
    readiness_ready: bool,
    readiness_checks: Vec<ReadinessCheckDto>,
}

impl ChangeDetailDto {
    #[must_use]
    pub fn readiness_ready(&self) -> bool {
        self.readiness_ready
    }
    #[must_use]
    pub fn readiness_checks(&self) -> &[ReadinessCheckDto] {
        &self.readiness_checks
    }
    #[must_use]
    pub fn change(&self) -> &ChangeDto {
        &self.change
    }
    #[must_use]
    pub fn approvals(&self) -> &[ApprovalDto] {
        &self.approvals
    }
}

impl CreateChangeRequest {
    /// Every field, moved out: subject, target branch, revision, change key
    /// and patch set kind.
    #[must_use]
    pub fn into_raw(self) -> (String, String, String, Option<String>, Option<String>) {
        (
            self.subject,
            self.target_branch,
            self.revision,
            self.change_key,
            self.kind,
        )
    }
}

impl UploadPatchSetRequest {
    /// Every field, moved out: revision, uploader and patch set kind.
    #[must_use]
    pub fn into_raw(self) -> (String, Option<String>, Option<String>) {
        (self.revision, self.uploader_username, self.kind)
    }
}

impl VoteRequest {
    /// Every field, moved out: reviewer, label and value.
    #[must_use]
    pub fn into_raw(self) -> (String, String, i32) {
        (self.reviewer_username, self.label, self.value)
    }
}

impl From<ChangeSummary> for ChangeDto {
    fn from(change: ChangeSummary) -> Self {
        let (
            id,
            repository_id,
            change_key,
            target_branch,
            subject,
            owner_user_id,
            status,
            current_patch_set,
            created_at,
            updated_at,
        ) = change.into_raw();
        Self {
            id,
            repository_id,
            change_key,
            target_branch,
            subject,
            owner_user_id,
            status,
            current_patch_set,
            created_at,
            updated_at,
        }
    }
}

impl From<Change> for ChangeDto {
    /// A change read alone carries no timestamps; they show as `-`.
    fn from(change: Change) -> Self {
        let (
            id,
            repository_id,
            change_key,
            target_branch,
            subject,
            owner_user_id,
            status,
            current_patch_set,
        ) = change.into_raw();
        Self {
            id,
            repository_id,
            change_key,
            target_branch,
            subject,
            owner_user_id,
            status: status.as_str().to_owned(),
            current_patch_set,
            created_at: "-".to_owned(),
            updated_at: "-".to_owned(),
        }
    }
}

impl From<ApprovalRecord> for ApprovalDto {
    fn from(record: ApprovalRecord) -> Self {
        let (user_id, label, value) = record.into_raw();
        Self {
            user_id,
            label,
            value,
        }
    }
}

impl ReadinessCheckDto {
    #[must_use]
    pub fn new(name: String, passed: bool) -> Self {
        Self { name, passed }
    }
}

impl ChangeDetailDto {
    #[must_use]
    pub fn new(
        change: ChangeDto,
        approvals: Vec<ApprovalDto>,
        readiness_ready: bool,
        readiness_checks: Vec<ReadinessCheckDto>,
    ) -> Self {
        Self {
            change,
            approvals,
            readiness_ready,
            readiness_checks,
        }
    }
}

impl ApprovalDto {
    #[must_use]
    pub fn user_id(&self) -> i64 {
        self.user_id
    }
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }
    #[must_use]
    pub fn value(&self) -> i32 {
        self.value
    }
}

impl ReadinessCheckDto {
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
    #[must_use]
    pub fn passed(&self) -> bool {
        self.passed
    }
}
