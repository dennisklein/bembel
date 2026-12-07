//! The context of a read: main, a branch or a change set, with an optional
//! "as of" time. See `design/data-model#contexts-and-as-of`.

use std::fmt;
use std::str::FromStr;

use crate::id::{BranchId, ChangeSetId, IdError};
use crate::macros::string_form;
use crate::time::Timestamp;

/// What a read sees.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Context {
    /// Main of each space.
    #[default]
    Main,
    /// The overlay of the branch over main of its space. Other spaces: main.
    Branch(BranchId),
    /// For each space: the branch of the change set, if one exists, else main.
    ChangeSet(ChangeSetId),
}

impl fmt::Display for Context {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Context::Main => f.write_str("main"),
            Context::Branch(id) => write!(f, "branch:{id}"),
            Context::ChangeSet(id) => write!(f, "changeset:{id}"),
        }
    }
}

impl FromStr for Context {
    type Err = IdError;

    fn from_str(s: &str) -> Result<Self, IdError> {
        let err = || IdError::new("context", s);
        if s == "main" {
            Ok(Context::Main)
        } else if let Some(id) = s.strip_prefix("branch:") {
            id.parse().map(Context::Branch).map_err(|_| err())
        } else if let Some(id) = s.strip_prefix("changeset:") {
            id.parse().map(Context::ChangeSet).map_err(|_| err())
        } else {
            Err(err())
        }
    }
}
string_form!(
    Context,
    "Context",
    "^(main|branch:br_[0-9A-HJKMNP-TV-Z]{26}|changeset:cs_[0-9A-HJKMNP-TV-Z]{26})$"
);

/// A context with an optional "as of" time. In the first release `as_of`
/// works on main only.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReadAt {
    pub context: Context,
    pub as_of: Option<Timestamp>,
}

impl ReadAt {
    pub fn main() -> Self {
        Self::default()
    }

    /// With `as_of`, a context is read only.
    pub fn is_read_only(&self) -> bool {
        self.as_of.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_forms() {
        assert_eq!("main".parse::<Context>().unwrap(), Context::Main);
        let branch = "branch:br_01JF40Q8V2M7N6P5Q4R3S2T1V0";
        assert_eq!(branch.parse::<Context>().unwrap().to_string(), branch);
        let set = "changeset:cs_01JF4A7T5K8M2Q9W4X6Y1B0C3D";
        assert_eq!(set.parse::<Context>().unwrap().to_string(), set);
        assert!("branch:main".parse::<Context>().is_err());
        assert!("head".parse::<Context>().is_err());
    }
}
