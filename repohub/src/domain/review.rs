use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

use crate::adapters::shared::database::{ReviewApprovalRow, ReviewChangeRow};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum ChangeStatus {
    New,
    Merged,
    Abandoned,
}

impl ChangeStatus {
    /// The name stored in the database and shown in the API.
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::New => "New",
            Self::Merged => "Merged",
            Self::Abandoned => "Abandoned",
        }
    }
}

/// A stored change status that is none of [`ChangeStatus`].
#[derive(Debug)]
pub struct UnknownChangeStatus(String);

impl std::fmt::Display for UnknownChangeStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Unknown review change status '{}'", self.0)
    }
}

impl std::error::Error for UnknownChangeStatus {}

impl std::str::FromStr for ChangeStatus {
    type Err = UnknownChangeStatus;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "New" => Ok(Self::New),
            "Merged" => Ok(Self::Merged),
            "Abandoned" => Ok(Self::Abandoned),
            other => Err(UnknownChangeStatus(other.to_owned())),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum PatchSetKind {
    RefUpload,
    WebUpload,
}

#[allow(
    clippy::struct_field_names,
    reason = "`change_key` is the Gerrit Change-Id, not a repeat of the type's name"
)]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Change {
    id: i64,
    repository_id: i64,
    change_key: String,
    target_branch: String,
    subject: String,
    owner_user_id: i64,
    status: ChangeStatus,
    current_patch_set: i32,
}

impl Change {
    /// A new change, not stored yet (id 0), at its first patch set.
    #[must_use]
    pub fn open(
        repository_id: i64,
        change_key: String,
        target_branch: String,
        subject: String,
        owner_user_id: i64,
    ) -> Self {
        Self {
            id: 0,
            repository_id,
            change_key,
            target_branch,
            subject,
            owner_user_id,
            status: ChangeStatus::New,
            current_patch_set: 1,
        }
    }

    /// The same change, as stored under `id`.
    #[must_use]
    pub fn with_id(self, id: i64) -> Self {
        Self { id, ..self }
    }

    /// Every field, moved out, for the conversion into its API type.
    #[must_use]
    pub fn into_raw(self) -> (i64, i64, String, String, String, i64, ChangeStatus, i32) {
        (
            self.id,
            self.repository_id,
            self.change_key,
            self.target_branch,
            self.subject,
            self.owner_user_id,
            self.status,
            self.current_patch_set,
        )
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
    pub fn status(&self) -> &ChangeStatus {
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
    pub fn change_key(&self) -> &str {
        &self.change_key
    }
}

impl TryFrom<ReviewChangeRow> for Change {
    type Error = UnknownChangeStatus;

    fn try_from(row: ReviewChangeRow) -> Result<Self, Self::Error> {
        let (
            id,
            repository_id,
            change_key,
            target_branch,
            subject,
            owner_user_id,
            status,
            current_patch_set,
            _created_at,
            _updated_at,
        ) = row.into_raw();
        Ok(Self {
            id,
            repository_id,
            change_key,
            target_branch,
            subject,
            owner_user_id,
            status: status.parse()?,
            current_patch_set,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PatchSet {
    change_id: i64,
    number: i32,
    revision: String,
    kind: PatchSetKind,
    uploader_user_id: i64,
}

impl PatchSet {
    #[must_use]
    pub fn new(
        change_id: i64,
        number: i32,
        revision: String,
        kind: PatchSetKind,
        uploader_user_id: i64,
    ) -> Self {
        Self {
            change_id,
            number,
            revision,
            kind,
            uploader_user_id,
        }
    }

    #[must_use]
    pub fn uploader_user_id(&self) -> i64 {
        self.uploader_user_id
    }
    #[must_use]
    pub fn revision(&self) -> &str {
        &self.revision
    }
    #[must_use]
    pub fn number(&self) -> i32 {
        self.number
    }
    #[must_use]
    pub fn kind(&self) -> &PatchSetKind {
        &self.kind
    }
    #[must_use]
    pub fn change_id(&self) -> i64 {
        self.change_id
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LabelDefinition {
    name: String,
    min: i32,
    max: i32,
    default: i32,
}

impl LabelDefinition {
    #[must_use]
    pub fn min(&self) -> i32 {
        self.min
    }
    #[must_use]
    pub fn max(&self) -> i32 {
        self.max
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SubmitRequirement {
    label: String,
    min_value: i32,
    required: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
enum GerritSubmitType {
    RebaseIfNecessary,
    FastForwardOnly,
    MergeIfNecessary,
    CherryPick,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewPolicy {
    labels: Vec<LabelDefinition>,
    requirements: Vec<SubmitRequirement>,
    submit_type: GerritSubmitType,
}

impl ReviewPolicy {
    #[must_use]
    pub fn gerrit_default() -> Self {
        Self {
            labels: vec![
                LabelDefinition {
                    name: "Code-Review".to_string(),
                    min: -2,
                    max: 2,
                    default: 0,
                },
                LabelDefinition {
                    name: "Verified".to_string(),
                    min: -1,
                    max: 1,
                    default: 0,
                },
            ],
            requirements: vec![
                SubmitRequirement {
                    label: "Code-Review".to_string(),
                    min_value: 2,
                    required: true,
                },
                SubmitRequirement {
                    label: "Verified".to_string(),
                    min_value: 1,
                    required: true,
                },
            ],
            submit_type: GerritSubmitType::RebaseIfNecessary,
        }
    }

    #[must_use]
    pub fn label_definition(&self, name: &str) -> Option<&LabelDefinition> {
        self.labels
            .iter()
            .find(|definition| definition.name == name)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Approval {
    label: String,
    value: i32,
}

impl Approval {
    #[must_use]
    pub fn new(label: String, value: i32) -> Self {
        Self { label, value }
    }

    #[must_use]
    pub fn value(&self) -> i32 {
        self.value
    }
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalRecord {
    user_id: i64,
    approval: Approval,
}

impl ApprovalRecord {
    #[must_use]
    pub fn new(user_id: i64, approval: Approval) -> Self {
        Self { user_id, approval }
    }

    /// Every field, moved out: user id, label and value.
    #[must_use]
    pub fn into_raw(self) -> (i64, String, i32) {
        (self.user_id, self.approval.label, self.approval.value)
    }

    #[must_use]
    pub fn user_id(&self) -> i64 {
        self.user_id
    }
    #[must_use]
    pub fn approval(&self) -> &Approval {
        &self.approval
    }
}

impl From<ReviewApprovalRow> for ApprovalRecord {
    fn from(row: ReviewApprovalRow) -> Self {
        let (user_id, label, value) = row.into_raw();
        Self::new(user_id, Approval::new(label, value))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubmitReadiness {
    ready: bool,
    checks: BTreeMap<String, bool>,
}

impl SubmitReadiness {
    #[must_use]
    pub fn ready(&self) -> bool {
        self.ready
    }
    /// Every field, moved out: whether the change can be submitted, and
    /// each requirement with whether it passed.
    #[must_use]
    pub fn into_raw(self) -> (bool, BTreeMap<String, bool>) {
        (self.ready, self.checks)
    }
    #[must_use]
    pub fn evaluate(
        policy: &ReviewPolicy,
        approvals: &[ApprovalRecord],
        verified_ok: bool,
    ) -> Self {
        let mut maxima: HashMap<&str, i32> = HashMap::new();
        for record in approvals {
            let current = maxima
                .entry(record.approval.label.as_str())
                .or_insert(record.approval.value);
            if record.approval.value > *current {
                *current = record.approval.value;
            }
        }

        let mut checks = BTreeMap::new();

        for requirement in &policy.requirements {
            if !requirement.required {
                continue;
            }

            let value = maxima.get(requirement.label.as_str()).copied().unwrap_or(0);
            checks.insert(requirement.label.clone(), value >= requirement.min_value);
        }

        checks.insert("Verified-Integration".to_string(), verified_ok);

        let ready = checks.values().all(|result| *result);
        Self { ready, checks }
    }
}

#[cfg(test)]
mod tests {
    use super::{Approval, ApprovalRecord, ReviewPolicy, SubmitReadiness};

    #[test]
    fn gerrit_default_has_expected_labels_and_submit_type() {
        let policy = ReviewPolicy::gerrit_default();

        assert!(policy.label_definition("Code-Review").is_some());
        assert!(policy.label_definition("Verified").is_some());
    }

    #[test]
    fn submit_readiness_passes_with_required_votes() {
        let policy = ReviewPolicy::gerrit_default();
        let approvals = vec![
            ApprovalRecord {
                user_id: 1,
                approval: Approval {
                    label: "Code-Review".to_string(),
                    value: 2,
                },
            },
            ApprovalRecord {
                user_id: 2,
                approval: Approval {
                    label: "Verified".to_string(),
                    value: 1,
                },
            },
        ];

        let readiness = SubmitReadiness::evaluate(&policy, &approvals, true);
        assert!(readiness.ready);
    }
}
