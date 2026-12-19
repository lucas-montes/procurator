use std::fmt::{Display, Formatter};

/// Why a directory file was refused; startup stops on any of them.
#[derive(Debug, PartialEq, Eq)]
pub enum DirectoryError {
    /// The file could not be read.
    Read(String),
    /// The file is not the directory's JSON.
    Parse(String),
    /// A user or group id is empty or blank.
    BlankId(&'static str),
    /// A user or group id is declared twice.
    Duplicate(&'static str, String),
    /// A group names a user no one declared.
    UnknownUser { group: String, user: String },
    /// A group nests a group no one declared.
    UnknownGroup { group: String, nested: String },
    /// A group contains itself through its nested groups.
    Cycle(String),
    /// A rotation with no one in it, or a shift of zero hours.
    Rotation(String),
    /// A runbook link that is not an http(s) URL.
    Runbook { group: String, url: String },
}

impl Display for DirectoryError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Read(reason) => write!(f, "directory unreadable: {reason}"),
            Self::Parse(reason) => write!(f, "directory is not valid: {reason}"),
            Self::BlankId(what) => write!(f, "directory: a {what} id is empty"),
            Self::Duplicate(what, id) => write!(f, "directory: {what} {id} is declared twice"),
            Self::UnknownUser { group, user } => {
                write!(f, "directory: group {group} names unknown user {user}")
            }
            Self::UnknownGroup { group, nested } => {
                write!(f, "directory: group {group} nests unknown group {nested}")
            }
            Self::Cycle(group) => {
                write!(
                    f,
                    "directory: group {group} contains itself through its nested groups"
                )
            }
            Self::Rotation(group) => write!(
                f,
                "directory: group {group}'s on-call rotation needs at least one user and a shift of at least one hour"
            ),
            Self::Runbook { group, url } => {
                write!(
                    f,
                    "directory: group {group}'s runbook {url} is not an http(s) URL"
                )
            }
        }
    }
}

impl std::error::Error for DirectoryError {}
