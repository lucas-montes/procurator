//! Who may read a repository, and how it is shared.
//! Why: CI and the web UI both ask these questions; the rules live here once.

/// Whether a repository is open to everyone or only to its people.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    /// Anyone, anonymous included, may read it.
    Public,
    /// Only its owner and the project's members may read it.
    Private,
}

impl Visibility {
    /// The stored spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Private => "private",
        }
    }

    /// Parse the stored or typed spelling. `None` for anything else.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "public" => Some(Self::Public),
            "private" => Some(Self::Private),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Visibility;

    #[test]
    fn visibility_round_trips_and_rejects_other_words() {
        for visibility in [Visibility::Public, Visibility::Private] {
            assert_eq!(Visibility::parse(visibility.as_str()), Some(visibility));
        }
        assert_eq!(Visibility::parse("Public"), None);
        assert_eq!(Visibility::parse(""), None);
    }
}
