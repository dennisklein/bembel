//! The hold operations.
//! See `reference/api#change-sets-and-holds`.

use bembel_core::Permission;
use bembel_core::branch::Hold;
use bembel_core::dto::commands::{HoldCreate, HoldExtend, HoldPath, HoldsQuery, SpacePath};
use bembel_core::page::Page;

use crate::operation::{
    Access, Body, From, Header, Idempotency, Method, Operation, Response, schema_of,
};

/// The change set author, the person the author acts for, or `space.admin`.
/// The engine checks the owner.
const OWNER: Access = Access::AnyOf(&[
    Access::Own("hold"),
    Access::Space(Permission::SpaceAdmin, From::Path),
]);

pub fn operations() -> Vec<Operation> {
    vec![
        Operation {
            path: Some(schema_of::<SpacePath>),
            body: Body::Json(schema_of::<HoldCreate>),
            headers: &[Header::IdempotencyKey],
            idempotency: Idempotency::Required,
            agents: false,
            summary: "Hold a span of a pool for a change set.",
            description: "The server chooses the span under the sequence lock of the space. \
                          The hold ends at `expires_at`: default now plus 14 days, at most \
                          now plus 90 days.",
            ..Operation::new(
                "holds.create",
                Method::Post,
                "/spaces/{space}/holds",
                OWNER,
                Response::Json(201, schema_of::<Hold>),
            )
        },
        Operation {
            path: Some(schema_of::<SpacePath>),
            query: Some(schema_of::<HoldsQuery>),
            summary: "List the holds of a space.",
            ..Operation::new(
                "holds.list",
                Method::Get,
                "/spaces/{space}/holds",
                Access::Space(Permission::SpaceRead, From::Path),
                Response::Json(200, schema_of::<Page<Hold>>),
            )
        },
        Operation {
            path: Some(schema_of::<HoldPath>),
            body: Body::Json(schema_of::<HoldExtend>),
            headers: &[Header::IdempotencyKey],
            idempotency: Idempotency::Required,
            agents: false,
            summary: "Give a change set hold a new end time.",
            ..Operation::new(
                "holds.extend",
                Method::Post,
                "/spaces/{space}/holds/{hold}/extend",
                OWNER,
                Response::Json(200, schema_of::<Hold>),
            )
        },
        Operation {
            path: Some(schema_of::<HoldPath>),
            headers: &[Header::IdempotencyKey],
            idempotency: Idempotency::Required,
            agents: false,
            summary: "End a change set hold before its time.",
            ..Operation::new(
                "holds.release",
                Method::Post,
                "/spaces/{space}/holds/{hold}/release",
                OWNER,
                Response::Json(200, schema_of::<Hold>),
            )
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Registry;

    #[test]
    fn the_hold_entries_are_sound() {
        let registry = Registry::of(operations());
        assert_eq!(registry.faults(), Vec::<String>::new());
        let names: Vec<&str> = registry.iter().map(|o| o.name).collect();
        assert_eq!(
            names,
            [
                "holds.create",
                "holds.list",
                "holds.extend",
                "holds.release"
            ]
        );
        assert!(
            registry
                .iter()
                .filter(|o| o.method == Method::Post)
                .all(|o| !o.agents)
        );
    }
}
