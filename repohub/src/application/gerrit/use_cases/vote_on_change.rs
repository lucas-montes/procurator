use crate::{
    application::gerrit::{ChangeCommandPort, PolicyPort, ReviewError},
    domain::{Approval, ApprovalRecord},
};

#[derive(Debug, Clone)]
pub struct VoteOnChangeInput {
    change_id: i64,
    repository_id: i64,
    user_id: i64,
    label: String,
    value: i32,
}

impl VoteOnChangeInput {
    #[must_use]
    pub fn new(
        change_id: i64,
        repository_id: i64,
        user_id: i64,
        label: String,
        value: i32,
    ) -> Self {
        Self {
            change_id,
            repository_id,
            user_id,
            label,
            value,
        }
    }
}

pub struct VoteOnChange<'handler, C, P>
where
    C: ChangeCommandPort,
    P: PolicyPort,
{
    command_port: &'handler C,
    policy_port: &'handler P,
}

impl<'handler, C, P> VoteOnChange<'handler, C, P>
where
    C: ChangeCommandPort,
    P: PolicyPort,
{
    pub fn new(command_port: &'handler C, policy_port: &'handler P) -> Self {
        Self {
            command_port,
            policy_port,
        }
    }

    /// # Errors
    ///
    /// When the change or repository is unknown, the policy refuses it, or storage fails.
    pub async fn execute(&self, input: VoteOnChangeInput) -> Result<(), ReviewError> {
        let policy = self
            .policy_port
            .get_policy_for_repository(input.repository_id)
            .await?;

        let approval = Approval::new(input.label, input.value);

        self.policy_port.validate_vote(&policy, &approval).await?;

        let record = ApprovalRecord::new(input.user_id, approval);

        self.command_port.save_vote(input.change_id, record).await
    }
}
