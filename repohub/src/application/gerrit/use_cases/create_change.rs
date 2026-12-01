use crate::{
    application::gerrit::{ChangeCommandPort, ReviewError},
    domain::{Change, PatchSet, PatchSetKind},
};

#[derive(Debug, Clone)]
pub struct CreateChangeInput {
    repository_id: i64,
    change_key: String,
    target_branch: String,
    subject: String,
    owner_user_id: i64,
    revision: String,
    kind: PatchSetKind,
}

impl CreateChangeInput {
    #[must_use]
    pub fn new(
        repository_id: i64,
        change_key: String,
        target_branch: String,
        subject: String,
        owner_user_id: i64,
        revision: String,
        kind: PatchSetKind,
    ) -> Self {
        Self {
            repository_id,
            change_key,
            target_branch,
            subject,
            owner_user_id,
            revision,
            kind,
        }
    }
}

pub struct CreateChange<'handler, C>
where
    C: ChangeCommandPort,
{
    command_port: &'handler C,
}

impl<'handler, C> CreateChange<'handler, C>
where
    C: ChangeCommandPort,
{
    pub fn new(command_port: &'handler C) -> Self {
        Self { command_port }
    }

    /// # Errors
    ///
    /// When the change or repository is unknown, the policy refuses it, or storage fails.
    pub async fn execute(&self, input: CreateChangeInput) -> Result<Change, ReviewError> {
        let change = Change::open(
            input.repository_id,
            input.change_key,
            input.target_branch,
            input.subject,
            input.owner_user_id,
        );

        let patch_set = PatchSet::new(
            change.id(),
            1,
            input.revision,
            input.kind,
            change.owner_user_id(),
        );

        self.command_port.create_change(change, patch_set).await
    }
}
