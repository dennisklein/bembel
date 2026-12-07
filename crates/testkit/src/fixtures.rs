//! Word declarations for tests.

use bembel_core::word::{Declaration, Word, WordState};

/// A kind with a required string, an enum, a reference and a key.
pub const HOST: &str = "
word: kind
name: config/host
description: A host that a configuration team manages.
keys: [fqdn]
fields:
  fqdn: {type: string, required: true, key: fqdn, pattern: '^[a-z0-9.-]+$'}
  role: {type: enum, list: config/role}
  cores: {type: integer, min: 1}
  group: {type: ref, target: config/group}
life_cycle:
  states: [planned, active, retired]
  initial: planned
  transitions: {planned: [active, retired], active: [retired]}
";

pub const GROUP: &str = "
word: kind
name: config/group
description: A group of hosts.
fields:
  name: {type: string, required: true, unique: space}
";

pub const ROLE: &str = "
word: list
name: config/role
description: The roles of a host.
values: [compute, storage, login]
";

/// An aspect of `config/host`.
pub const PATCHING: &str = "
word: aspect
name: config/patching
description: Patch data of a host.
applies_to: [config/host]
fields:
  ring: {type: string}
";

/// Parses a YAML declaration. Panics on bad text.
pub fn declaration(yaml: &str) -> Declaration {
    bembel_core::yaml::from_str(yaml).expect("declaration")
}

/// An active word at release 1, revision 1, from a YAML declaration.
pub fn word(yaml: &str, seq: i64) -> Word {
    let declaration = declaration(yaml);
    Word {
        name: declaration.name().clone(),
        wtype: declaration.word_type(),
        release: 1,
        revision: 1,
        state: WordState::Active,
        published: declaration.published(),
        seq,
        declaration,
    }
}

/// The words of the fixture space `cfg`.
pub fn config_words() -> Vec<Word> {
    [HOST, GROUP, ROLE, PATCHING]
        .iter()
        .map(|yaml| word(yaml, 1))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fixture_words_parse() {
        let words = config_words();
        assert_eq!(words.len(), 4);
        assert_eq!(words[0].name.to_string(), "config/host");
    }
}
