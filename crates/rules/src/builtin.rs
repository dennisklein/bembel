//! The functions of the grammar: names, arguments, result sizes and hops.
//! See `design/rules#custom-functions` and `reference/cel`.

/// One function of the grammar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Builtin {
    Ref,
    Parent,
    Ancestors,
    Children,
    Backrefs,
    Edges,
    Peer,
    Members,
    Groups,
    Find,
    Observed,
    Drift,
    Estimate,
    Passes,
    Quantity,
    Sum,
    Lower,
    Upper,
    Trim,
    Split,
    Join,
    InWindow,
    NextWindow,
}

/// The size that the checker gives to a list of values.
pub(crate) const VALUE_LIST: u64 = 1000;

impl Builtin {
    pub(crate) const ALL: &'static [Builtin] = &[
        Builtin::Ref,
        Builtin::Parent,
        Builtin::Ancestors,
        Builtin::Children,
        Builtin::Backrefs,
        Builtin::Edges,
        Builtin::Peer,
        Builtin::Members,
        Builtin::Groups,
        Builtin::Find,
        Builtin::Observed,
        Builtin::Drift,
        Builtin::Estimate,
        Builtin::Passes,
        Builtin::Quantity,
        Builtin::Sum,
        Builtin::Lower,
        Builtin::Upper,
        Builtin::Trim,
        Builtin::Split,
        Builtin::Join,
        Builtin::InWindow,
        Builtin::NextWindow,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Builtin::Ref => "ref",
            Builtin::Parent => "parent",
            Builtin::Ancestors => "ancestors",
            Builtin::Children => "children",
            Builtin::Backrefs => "backrefs",
            Builtin::Edges => "edges",
            Builtin::Peer => "peer",
            Builtin::Members => "members",
            Builtin::Groups => "groups",
            Builtin::Find => "find",
            Builtin::Observed => "observed",
            Builtin::Drift => "drift",
            Builtin::Estimate => "estimate",
            Builtin::Passes => "passes",
            Builtin::Quantity => "quantity",
            Builtin::Sum => "sum",
            Builtin::Lower => "lower",
            Builtin::Upper => "upper",
            Builtin::Trim => "trim",
            Builtin::Split => "split",
            Builtin::Join => "join",
            Builtin::InWindow => "inWindow",
            Builtin::NextWindow => "nextWindow",
        }
    }

    pub(crate) fn of(name: &str) -> Option<Builtin> {
        Builtin::ALL.iter().copied().find(|b| b.name() == name)
    }

    /// The count of arguments.
    pub(crate) fn args(self) -> usize {
        match self {
            Builtin::Parent
            | Builtin::Ancestors
            | Builtin::Members
            | Builtin::Groups
            | Builtin::Sum
            | Builtin::Lower
            | Builtin::Upper
            | Builtin::Trim => 1,
            Builtin::Find => 3,
            _ => 2,
        }
    }

    /// The maximum size of a list result; 1 for a single value.
    pub(crate) fn max_size(self) -> u64 {
        match self {
            Builtin::Ancestors => 32,
            Builtin::Children
            | Builtin::Backrefs
            | Builtin::Edges
            | Builtin::Members
            | Builtin::Groups
            | Builtin::Split => 1000,
            Builtin::Find => 100,
            _ => 1,
        }
    }

    /// True for the functions that read the relations of the snapshot.
    pub(crate) fn is_relation(self) -> bool {
        matches!(
            self,
            Builtin::Ref
                | Builtin::Parent
                | Builtin::Ancestors
                | Builtin::Children
                | Builtin::Backrefs
                | Builtin::Edges
                | Builtin::Peer
                | Builtin::Members
                | Builtin::Groups
                | Builtin::Find
        )
    }

    /// The hops from the record argument to the result records.
    pub(crate) fn hops(self) -> u32 {
        match self {
            Builtin::Members | Builtin::Groups => 2,
            Builtin::Ancestors => crate::checker::MAX_TREE_HOPS,
            b if b.is_relation() => 1,
            _ => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_and_found() {
        for builtin in Builtin::ALL {
            assert_eq!(Builtin::of(builtin.name()), Some(*builtin));
        }
        assert_eq!(Builtin::of("type"), None);
        assert!(Builtin::Children.is_relation());
        assert!(!Builtin::Quantity.is_relation());
        assert_eq!(Builtin::Members.hops(), 2);
    }
}
