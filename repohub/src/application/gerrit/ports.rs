use crate::{
    adapters::shared::database::ReviewChangeRow,
    domain::{Approval, ApprovalRecord, Change, PatchSet, ReviewPolicy},
};
use std::future::Future;

#[derive(Debug)]
pub enum ReviewError {
    NotFound(String),
    PolicyViolation(String),
    Storage(String),
}

#[derive(Debug, Clone)]
pub struct ChangeSummary {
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

impl ChangeSummary {
    /// Every field, moved out, for the conversion into its API type.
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
}

impl From<ReviewChangeRow> for ChangeSummary {
    fn from(row: ReviewChangeRow) -> Self {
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
        ) = row.into_raw();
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

impl std::fmt::Display for ReviewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound(message) => write!(f, "Not found: {message}"),
            Self::PolicyViolation(message) => write!(f, "Policy violation: {message}"),
            Self::Storage(message) => write!(f, "Storage error: {message}"),
        }
    }
}

impl std::error::Error for ReviewError {}

pub trait ChangeCommandPort {
    fn create_change<'a>(
        &'a self,
        change: Change,
        patch_set: PatchSet,
    ) -> impl Future<Output = Result<Change, ReviewError>> + Send + 'a;
    fn append_patch_set<'a>(
        &'a self,
        patch_set: PatchSet,
    ) -> impl Future<Output = Result<(), ReviewError>> + Send + 'a;
    fn save_vote<'a>(
        &'a self,
        change_id: i64,
        vote: ApprovalRecord,
    ) -> impl Future<Output = Result<(), ReviewError>> + Send + 'a;
    fn update_change_status<'a>(
        &'a self,
        change_id: i64,
        status: &'a str,
    ) -> impl Future<Output = Result<(), ReviewError>> + Send + 'a;
}

pub trait ChangeQueryPort {
    fn get_change<'a>(
        &'a self,
        change_id: i64,
    ) -> impl Future<Output = Result<Change, ReviewError>> + Send + 'a;
    fn list_changes_by_repository<'a>(
        &'a self,
        repository_id: i64,
    ) -> impl Future<Output = Result<Vec<ChangeSummary>, ReviewError>> + Send + 'a;
    fn list_approvals<'a>(
        &'a self,
        change_id: i64,
    ) -> impl Future<Output = Result<Vec<ApprovalRecord>, ReviewError>> + Send + 'a;
}

pub trait PolicyPort {
    fn get_policy_for_repository<'a>(
        &'a self,
        repository_id: i64,
    ) -> impl Future<Output = Result<ReviewPolicy, ReviewError>> + Send + 'a;
    fn validate_vote<'a>(
        &'a self,
        policy: &'a ReviewPolicy,
        approval: &'a Approval,
    ) -> impl Future<Output = Result<(), ReviewError>> + Send + 'a;
}
