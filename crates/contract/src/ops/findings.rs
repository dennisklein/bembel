//! `findings.list`, `tasks.list`, `tasks.close` and `records.profile-gap`.
//! See `reference/api#queries`.

use bembel_core::dto::commands::SpacePath;
use bembel_core::dto::rules::{
    FindingsQuery, ProfileGapPath, ProfileGapQuery, TaskClose, TaskPath, TasksQuery,
};
use bembel_core::record::{Finding, ProfileGap, Task};
use bembel_core::{Page, Permission};

use crate::operation::{
    Access, Body, Client, From, Header, Idempotency, Method, Operation, Response, schema_of,
};

pub fn operations() -> Vec<Operation> {
    vec![
        Operation {
            path: Some(schema_of::<ProfileGapPath>),
            query: Some(schema_of::<ProfileGapQuery>),
            summary: "Read the gap of a record to a profile.",
            description: "The missing fields and the failing rules, with their messages. \
                          A record whose `when` is false passes.",
            ..Operation::new(
                "records.profile-gap",
                Method::Get,
                "/spaces/{space}/records/{thing}/profiles/{profile}",
                Access::Space(Permission::SpaceRead, From::Path),
                Response::Json(200, schema_of::<ProfileGap>),
            )
        },
        Operation {
            path: Some(schema_of::<SpacePath>),
            query: Some(schema_of::<FindingsQuery>),
            clients: Client::ALL,
            summary: "List the findings of a space or a branch.",
            description: "The findings of the rules, by thing and rule. A branch sees its own \
                          findings for the records that its commands checked, else those of \
                          main.",
            ..Operation::new(
                "findings.list",
                Method::Get,
                "/spaces/{space}/findings",
                Access::Space(Permission::SpaceRead, From::Path),
                Response::Json(200, schema_of::<Page<Finding>>),
            )
        },
        Operation {
            path: Some(schema_of::<SpacePath>),
            query: Some(schema_of::<TasksQuery>),
            summary: "List the tasks of a space.",
            ..Operation::new(
                "tasks.list",
                Method::Get,
                "/spaces/{space}/tasks",
                Access::Space(Permission::SpaceRead, From::Path),
                Response::Json(200, schema_of::<Page<Task>>),
            )
        },
        Operation {
            path: Some(schema_of::<TaskPath>),
            body: Body::Json(schema_of::<TaskClose>),
            headers: &[Header::IdempotencyKey],
            idempotency: Idempotency::Required,
            agents: false,
            summary: "Close a task as done or dismissed.",
            ..Operation::new(
                "tasks.close",
                Method::Post,
                "/spaces/{space}/tasks/{task}/close",
                Access::Space(Permission::BranchWrite, From::Path),
                Response::Json(200, schema_of::<Task>),
            )
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Registry;

    #[test]
    fn the_entries_are_sound() {
        let ops = operations();
        assert!(Registry::of(ops.clone()).faults().is_empty());
        let mcp: Vec<String> = ops
            .iter()
            .filter(|op| op.has_client(Client::Mcp))
            .map(Operation::tool_name)
            .collect();
        assert_eq!(mcp, ["findings_list"]);
        let close = ops.iter().find(|op| op.name == "tasks.close").unwrap();
        assert!(!close.agents);
    }
}
