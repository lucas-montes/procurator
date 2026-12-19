//! The directory (`context/specs/directory.md`): users, groups with nested
//! groups, on-call and runbooks. Declared in platform config, rendered to
//! JSON by the Nix module, loaded once at startup and refused whole on any
//! unknown reference.

use std::path::Path;

use serde::Deserialize;

use super::error::DirectoryError;

const HOUR_SECS: u64 = 3600;

/// One way to reach a user (`kind`: email, phone, chat, …).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contact {
    kind: String,
    value: String,
}

impl Contact {
    #[must_use]
    pub fn kind(&self) -> &str {
        &self.kind
    }
    #[must_use]
    pub fn value(&self) -> &str {
        &self.value
    }
}

/// A person.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct User {
    id: String,
    name: String,
    #[serde(default)]
    contacts: Vec<Contact>,
}

impl User {
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
    #[must_use]
    pub fn contacts(&self) -> &[Contact] {
        &self.contacts
    }
}

/// Who answers for a group: everyone listed, or, with a rotation, one of
/// them per shift in list order.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OnCall {
    users: Vec<String>,
    rotation: Option<Rotation>,
}

/// Shifts of `shift_hours`, the first starting at `start` (Unix seconds).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rotation {
    start: u64,
    shift_hours: u64,
}

/// A link to a group's runbook.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Runbook {
    title: String,
    url: String,
}

impl Runbook {
    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }
}

/// A team: its users, the groups nested in it, its on-call and runbooks.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    id: String,
    name: String,
    #[serde(default)]
    members: Vec<String>,
    #[serde(default)]
    groups: Vec<String>,
    on_call: Option<OnCall>,
    #[serde(default)]
    runbooks: Vec<Runbook>,
}

impl Group {
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
    /// User ids declared on the group itself.
    #[must_use]
    pub fn members(&self) -> &[String] {
        &self.members
    }
    /// Ids of the groups nested in it.
    #[must_use]
    pub fn groups(&self) -> &[String] {
        &self.groups
    }
    #[must_use]
    pub fn runbooks(&self) -> &[Runbook] {
        &self.runbooks
    }
    /// The on-call list as declared; empty: the group has no on-call.
    #[must_use]
    pub fn on_call(&self) -> &[String] {
        self.on_call.as_ref().map_or(&[], |on_call| &on_call.users)
    }
    /// The rotation's start (Unix seconds) and shift length in hours.
    #[must_use]
    pub fn rotation(&self) -> Option<(u64, u64)> {
        self.on_call
            .as_ref()
            .and_then(|on_call| on_call.rotation.as_ref())
            .map(|rotation| (rotation.start, rotation.shift_hours))
    }
    /// Who is on call at `now` (Unix seconds): the whole list without a
    /// rotation, else the user whose shift `now` falls in (the first one
    /// before the rotation starts).
    #[must_use]
    pub fn on_call_at(&self, now: u64) -> &[String] {
        let Some(on_call) = &self.on_call else {
            return &[];
        };
        let Some(rotation) = &on_call.rotation else {
            return &on_call.users;
        };
        let shifts = now.saturating_sub(rotation.start) / (rotation.shift_hours * HOUR_SECS);
        let len = on_call.users.len() as u64;
        // Why the cast is lossless: the remainder is below the list's length.
        let index = usize::try_from(shifts % len).unwrap_or(0);
        on_call.users.get(index..=index).unwrap_or(&[])
    }
}

/// Every user and group, validated.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Directory {
    #[serde(default)]
    users: Vec<User>,
    #[serde(default)]
    groups: Vec<Group>,
}

impl Directory {
    /// Reads and validates the directory file.
    ///
    /// # Errors
    ///
    /// When the file is unreadable, not the directory's JSON, or names a
    /// user or group no one declared.
    pub fn load(path: &Path) -> Result<Self, DirectoryError> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| DirectoryError::Read(format!("{}: {e}", path.display())))?;
        let directory: Self = serde_json::from_str(&text)
            .map_err(|e| DirectoryError::Parse(format!("{}: {e}", path.display())))?;
        directory.validate()?;
        Ok(directory)
    }

    #[must_use]
    pub fn users(&self) -> &[User] {
        &self.users
    }

    #[must_use]
    pub fn groups(&self) -> &[Group] {
        &self.groups
    }

    /// The user ids of a group and of every group nested in it, each once,
    /// in the order first met.
    #[must_use]
    pub fn everyone<'a>(&'a self, group: &'a Group) -> Vec<&'a str> {
        let mut found: Vec<&str> = Vec::new();
        let mut visited: Vec<&str> = Vec::new();
        let mut pending: Vec<&Group> = vec![group];
        while let Some(current) = pending.pop() {
            if visited.contains(&current.id.as_str()) {
                continue;
            }
            visited.push(&current.id);
            for user in &current.members {
                if !found.contains(&user.as_str()) {
                    found.push(user);
                }
            }
            pending.extend(current.groups.iter().rev().filter_map(|id| self.group(id)));
        }
        found
    }

    fn group(&self, id: &str) -> Option<&Group> {
        self.groups.iter().find(|group| group.id == id)
    }

    fn validate(&self) -> Result<(), DirectoryError> {
        let mut users: Vec<&str> = Vec::with_capacity(self.users.len());
        for user in &self.users {
            if user.id.trim().is_empty() {
                return Err(DirectoryError::BlankId("user"));
            }
            if users.contains(&user.id.as_str()) {
                return Err(DirectoryError::Duplicate("user", user.id.clone()));
            }
            users.push(&user.id);
        }
        let mut groups: Vec<&str> = Vec::with_capacity(self.groups.len());
        for group in &self.groups {
            if group.id.trim().is_empty() {
                return Err(DirectoryError::BlankId("group"));
            }
            if groups.contains(&group.id.as_str()) {
                return Err(DirectoryError::Duplicate("group", group.id.clone()));
            }
            groups.push(&group.id);
        }
        for group in &self.groups {
            let named = group.members.iter().chain(group.on_call());
            if let Some(user) = named
                .into_iter()
                .find(|user| !users.contains(&user.as_str()))
            {
                return Err(DirectoryError::UnknownUser {
                    group: group.id.clone(),
                    user: user.clone(),
                });
            }
            if let Some(nested) = group
                .groups
                .iter()
                .find(|id| !groups.contains(&id.as_str()))
            {
                return Err(DirectoryError::UnknownGroup {
                    group: group.id.clone(),
                    nested: nested.clone(),
                });
            }
            if let Some(on_call) = &group.on_call
                && on_call
                    .rotation
                    .as_ref()
                    .is_some_and(|rotation| on_call.users.is_empty() || rotation.shift_hours == 0)
            {
                return Err(DirectoryError::Rotation(group.id.clone()));
            }
            if let Some(runbook) = group.runbooks.iter().find(|runbook| {
                !(runbook.url.starts_with("https://") || runbook.url.starts_with("http://"))
            }) {
                return Err(DirectoryError::Runbook {
                    group: group.id.clone(),
                    url: runbook.url.clone(),
                });
            }
        }
        for group in &self.groups {
            if self.reaches(group, &group.id) {
                return Err(DirectoryError::Cycle(group.id.clone()));
            }
        }
        Ok(())
    }

    /// Whether `target` is among the groups nested in `from`, at any depth.
    fn reaches(&self, from: &Group, target: &str) -> bool {
        let mut visited: Vec<&str> = Vec::new();
        let mut pending: Vec<&str> = from.groups.iter().map(String::as_str).collect();
        while let Some(id) = pending.pop() {
            if id == target {
                return true;
            }
            if visited.contains(&id) {
                continue;
            }
            visited.push(id);
            if let Some(group) = self.group(id) {
                pending.extend(group.groups.iter().map(String::as_str));
            }
        }
        false
    }
}
