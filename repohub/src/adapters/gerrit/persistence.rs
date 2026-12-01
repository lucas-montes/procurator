use crate::{
    adapters::shared::database::Database,
    application::gerrit::{
        ChangeCommandPort, ChangeQueryPort, ChangeSummary, PolicyPort, ReviewError,
    },
    domain::{Approval, ApprovalRecord, Change, PatchSet, PatchSetKind, ReviewPolicy},
};

#[derive(Clone)]
pub struct SqliteReviewRepository<'a> {
    db: &'a Database,
}

impl<'a> SqliteReviewRepository<'a> {
    pub fn new(db: &'a Database) -> Self {
        Self { db }
    }

    fn map_db_error(error: crate::adapters::shared::database::DatabaseError) -> ReviewError {
        match error {
            crate::adapters::shared::database::DatabaseError::NotFound(message) => {
                ReviewError::NotFound(message)
            }
            other => ReviewError::Storage(other.to_string()),
        }
    }

    fn patch_set_kind_as_str(kind: &PatchSetKind) -> &'static str {
        match kind {
            PatchSetKind::RefUpload => "RefUpload",
            PatchSetKind::WebUpload => "WebUpload",
        }
    }
}

impl ChangeCommandPort for SqliteReviewRepository<'_> {
    async fn create_change(
        &self,
        change: Change,
        patch_set: PatchSet,
    ) -> Result<Change, ReviewError> {
        let change_id = self
            .db
            .create_review_change(
                change.repository_id(),
                change.change_key(),
                change.target_branch(),
                change.subject(),
                change.owner_user_id(),
                change.status().as_str(),
                change.current_patch_set(),
            )
            .await
            .map_err(Self::map_db_error)?;

        self.db
            .append_review_patch_set(
                change_id,
                patch_set.number(),
                patch_set.revision(),
                Self::patch_set_kind_as_str(patch_set.kind()),
                patch_set.uploader_user_id(),
            )
            .await
            .map_err(Self::map_db_error)?;

        Ok(change.with_id(change_id))
    }

    async fn append_patch_set(&self, patch_set: PatchSet) -> Result<(), ReviewError> {
        self.db
            .append_review_patch_set(
                patch_set.change_id(),
                patch_set.number(),
                patch_set.revision(),
                Self::patch_set_kind_as_str(patch_set.kind()),
                patch_set.uploader_user_id(),
            )
            .await
            .map_err(Self::map_db_error)
    }

    async fn save_vote(&self, change_id: i64, vote: ApprovalRecord) -> Result<(), ReviewError> {
        self.db
            .upsert_review_approval(
                change_id,
                vote.user_id(),
                vote.approval().label(),
                vote.approval().value(),
            )
            .await
            .map_err(Self::map_db_error)
    }

    async fn update_change_status(&self, change_id: i64, status: &str) -> Result<(), ReviewError> {
        self.db
            .update_review_change_status(change_id, status)
            .await
            .map_err(Self::map_db_error)
    }
}

impl ChangeQueryPort for SqliteReviewRepository<'_> {
    async fn get_change(&self, change_id: i64) -> Result<Change, ReviewError> {
        let row = self
            .db
            .get_review_change(change_id)
            .await
            .map_err(Self::map_db_error)?;

        Change::try_from(row).map_err(|error| ReviewError::Storage(error.to_string()))
    }

    async fn list_changes_by_repository(
        &self,
        repository_id: i64,
    ) -> Result<Vec<ChangeSummary>, ReviewError> {
        let rows = self
            .db
            .list_review_changes_by_repository(repository_id)
            .await
            .map_err(Self::map_db_error)?;

        Ok(rows.into_iter().map(ChangeSummary::from).collect())
    }

    async fn list_approvals(&self, change_id: i64) -> Result<Vec<ApprovalRecord>, ReviewError> {
        let rows = self
            .db
            .list_review_approvals(change_id)
            .await
            .map_err(Self::map_db_error)?;

        Ok(rows.into_iter().map(ApprovalRecord::from).collect())
    }
}

impl PolicyPort for SqliteReviewRepository<'_> {
    async fn get_policy_for_repository(
        &self,
        repository_id: i64,
    ) -> Result<ReviewPolicy, ReviewError> {
        let repo = self
            .db
            .get_repository_by_id(repository_id)
            .await
            .map_err(Self::map_db_error)?;

        if let Some(repository_policy) = self
            .db
            .get_review_policy_override("repository", repository_id)
            .await
            .map_err(Self::map_db_error)?
        {
            return serde_json::from_str::<ReviewPolicy>(repository_policy.policy_json())
                .map_err(|error| ReviewError::Storage(error.to_string()));
        }

        if let Some(project_policy) = self
            .db
            .get_review_policy_override("project", repo.project_id())
            .await
            .map_err(Self::map_db_error)?
        {
            return serde_json::from_str::<ReviewPolicy>(project_policy.policy_json())
                .map_err(|error| ReviewError::Storage(error.to_string()));
        }

        if let Some(global_policy) = self
            .db
            .get_review_policy_override("global", -1)
            .await
            .map_err(Self::map_db_error)?
        {
            return serde_json::from_str::<ReviewPolicy>(global_policy.policy_json())
                .map_err(|error| ReviewError::Storage(error.to_string()));
        }

        Ok(ReviewPolicy::gerrit_default())
    }

    fn validate_vote<'a>(
        &'a self,
        policy: &'a ReviewPolicy,
        approval: &'a Approval,
    ) -> impl Future<Output = Result<(), ReviewError>> + Send + 'a {
        std::future::ready(check_vote(policy, approval))
    }
}

/// Whether `approval` is a vote `policy` allows.
fn check_vote(policy: &ReviewPolicy, approval: &Approval) -> Result<(), ReviewError> {
    let definition = policy.label_definition(approval.label()).ok_or_else(|| {
        ReviewError::PolicyViolation(format!("Unknown label: {}", approval.label()))
    })?;

    if approval.value() < definition.min() || approval.value() > definition.max() {
        return Err(ReviewError::PolicyViolation(format!(
            "Vote {} for label {} is out of range [{}..{}]",
            approval.value(),
            approval.label(),
            definition.min(),
            definition.max()
        )));
    }

    Ok(())
}
