//! The groups of the registry: the first part of `group.verb`. Each group
//! has one purpose line. The CLI shows it as the help of `bembel <group>`,
//! and the OpenAPI document gives it as the description of the tag.

/// The groups with their purpose lines.
pub const GROUPS: &[(&str, &str)] = &[
    ("commands", "Run batches of commands on a branch."),
    ("events", "Read the change feed of a space."),
    ("change-sets", "Open and stop change sets that span spaces."),
    ("spaces", "List, create and change spaces."),
    (
        "exports",
        "Manage export targets, their builds and their bundles.",
    ),
    (
        "webhooks",
        "Send the events of spaces to receivers, and read the deliveries.",
    ),
    ("imports", "Import command files into new branches."),
    ("screens", "Save, read and share screens."),
    ("queries", "Save and run team queries."),
    ("requests", "Send requests to the engineers and track them."),
    ("operations", "Read the state of long-running operations."),
    ("openapi", "Read the OpenAPI document of the contract."),
    ("records", "Read and query the records of a space."),
    ("findings", "List the rule findings of a space or a branch."),
    ("tasks", "List and close the tasks of a space."),
    ("things", "Find things in the registry of the landscape."),
    ("search", "Search the records of the readable spaces."),
    ("branches", "Open, review and join branches."),
    ("words", "Read and find the words of a space."),
    (
        "declarations",
        "Check word declarations before you record them.",
    ),
    ("observations", "Report and read observed values."),
    (
        "drift",
        "List the fields whose observed value differs from the intended value.",
    ),
    (
        "inventory",
        "Read inventory data for Ansible and for Chef or Cinc.",
    ),
    ("chef", "Take run messages of Chef or Cinc clients."),
    ("tokens", "Create, rotate and revoke tokens."),
    ("me", "Read the actor of the call and its permissions."),
    ("teams", "List and create teams."),
    ("grants", "Give roles to subjects and take them back."),
    (
        "services",
        "Create service subjects for adapters, plugins and pipelines.",
    ),
    (
        "agents",
        "Create, list and disable agents that act for a person.",
    ),
    ("subjects", "Pseudonymise persons."),
    ("audit", "Read the audit log."),
    ("holds", "Hold spans of a pool for a change set."),
];

/// The purpose line of a group.
pub fn about(group: &str) -> Option<&'static str> {
    GROUPS
        .iter()
        .find(|(name, _)| *name == group)
        .map(|(_, about)| *about)
}
