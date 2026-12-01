use crate::{
    application::gerrit::{ChangeCommandPort, ChangeQueryPort, ReviewError},
    domain::PatchSet,
};

#[derive(Debug, Clone)]
pub struct UploadPatchSetInput {
    change_id: i64,
    revision: String,
    uploader_user_id: i64,
    kind: crate::domain::PatchSetKind,
}

impl UploadPatchSetInput {
    #[must_use]
    pub fn new(
        change_id: i64,
        revision: String,
        uploader_user_id: i64,
        kind: crate::domain::PatchSetKind,
    ) -> Self {
        Self {
            change_id,
            revision,
            uploader_user_id,
            kind,
        }
    }
}

pub struct UploadPatchSet<'handler, C, Q>
where
    C: ChangeCommandPort,
    Q: ChangeQueryPort,
{
    command_port: &'handler C,
    query_port: &'handler Q,
}

impl<'handler, C, Q> UploadPatchSet<'handler, C, Q>
where
    C: ChangeCommandPort,
    Q: ChangeQueryPort,
{
    pub fn new(command_port: &'handler C, query_port: &'handler Q) -> Self {
        Self {
            command_port,
            query_port,
        }
    }

    /// # Errors
    ///
    /// When the change or repository is unknown, the policy refuses it, or storage fails.
    pub async fn execute(&self, input: UploadPatchSetInput) -> Result<(), ReviewError> {
        let change = self.query_port.get_change(input.change_id).await?;

        let patch_set = PatchSet::new(
            input.change_id,
            change.current_patch_set() + 1,
            input.revision,
            input.kind,
            input.uploader_user_id,
        );

        self.command_port.append_patch_set(patch_set).await
    }
}
