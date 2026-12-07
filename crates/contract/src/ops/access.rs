//! The access and admin operations: `me`, `teams`, `grants`, `services`,
//! `agents`, `tokens`, `subjects`, `audit`.
//! See `reference/api#access-and-admin` and `design/access`.

use bembel_core::Permission;
use bembel_core::dto::access::{
    Agent, AgentCreate, AgentList, AgentPath, AuditQuery, AuditRow, EnrollAnswer, EnrollRequest,
    ForgetRequest, Grant, GrantCreate, GrantList, GrantPath, GrantsQuery, Me, NewToken,
    Permissions, PermissionsQuery, Service, ServiceCreate, SubjectInfo, SubjectPath, TeamCreate,
    TeamList, TokenCreate, TokenInfo, TokenList, TokenPath, TokensQuery,
};
use bembel_core::dto::commands::SpacePath;
use bembel_core::page::Page;
use bembel_core::space::Team;

use crate::operation::{
    Access, Auth, Body, From, Header, Idempotency, Method, Operation, Response, schema_of,
};

/// The operations that a record-bound token may call, each for its own
/// record. See `design/access#node-tokens`.
pub const RECORD_BOUND: &[&str] = &[
    "inventory.chef-node",
    "chef.data-collector",
    "tokens.rotate",
];

const LANDSCAPE_ADMIN: Access = Access::Space(Permission::LandscapeAdmin, From::Landscape);

pub fn operations() -> Vec<Operation> {
    vec![
        Operation {
            summary: "Read the actor: subject, teams, grants and the CSRF value.",
            description: "A session answer holds the value of the header `X-Bembel-Csrf`. An \
                          agent answer also names its person.",
            ..Operation::new(
                "me.get",
                Method::Get,
                "/me",
                Access::Own("subject"),
                Response::Json(200, schema_of::<Me>),
            )
        },
        Operation {
            query: Some(schema_of::<PermissionsQuery>),
            summary: "List the permissions of the actor in a space or the landscape.",
            ..Operation::new(
                "me.permissions",
                Method::Get,
                "/me/permissions",
                Access::Own("subject"),
                Response::Json(200, schema_of::<Permissions>),
            )
        },
        Operation {
            summary: "List the teams.",
            ..Operation::new(
                "teams.list",
                Method::Get,
                "/teams",
                Access::Own("team"),
                Response::Json(200, schema_of::<TeamList>),
            )
        },
        Operation {
            body: Body::Json(schema_of::<TeamCreate>),
            headers: &[Header::IdempotencyKey],
            idempotency: Idempotency::Required,
            auth: Auth::SESSION,
            agents: false,
            summary: "Create a team for a group of the OIDC provider.",
            ..Operation::new(
                "teams.create",
                Method::Post,
                "/teams",
                LANDSCAPE_ADMIN,
                Response::Json(201, schema_of::<Team>),
            )
        },
        Operation {
            query: Some(schema_of::<GrantsQuery>),
            auth: Auth::SESSION,
            agents: false,
            summary: "List the grants of a space or of the landscape.",
            ..Operation::new(
                "grants.list",
                Method::Get,
                "/grants",
                Access::Space(Permission::SpaceAdmin, From::Query("space")),
                Response::Json(200, schema_of::<GrantList>),
            )
        },
        Operation {
            body: Body::Json(schema_of::<GrantCreate>),
            headers: &[Header::IdempotencyKey],
            idempotency: Idempotency::Required,
            auth: Auth::SESSION,
            agents: false,
            summary: "Grant a role to a person, a team or a service.",
            description: "`space.admin` grants in its space; a landscape grant needs \
                          `landscape.admin`. Service roles go only to services of the space.",
            ..Operation::new(
                "grants.create",
                Method::Post,
                "/grants",
                Access::Space(Permission::SpaceAdmin, From::Body("/space")),
                Response::Json(201, schema_of::<Grant>),
            )
        },
        Operation {
            path: Some(schema_of::<GrantPath>),
            auth: Auth::SESSION,
            agents: false,
            summary: "Delete a grant.",
            description: "The `owner` grant of the owner team of a space stays.",
            ..Operation::new(
                "grants.delete",
                Method::Delete,
                "/grants/{grant}",
                Access::Space(Permission::SpaceAdmin, From::Object("grant")),
                Response::Empty(204),
            )
        },
        Operation {
            body: Body::Json(schema_of::<ServiceCreate>),
            headers: &[Header::IdempotencyKey],
            idempotency: Idempotency::Required,
            auth: Auth::SESSION,
            agents: false,
            summary: "Create a service subject for an adapter, a plugin or a pipeline.",
            ..Operation::new(
                "services.create",
                Method::Post,
                "/services",
                Access::Space(Permission::SpaceAdmin, From::Body("/space")),
                Response::Json(201, schema_of::<Service>),
            )
        },
        Operation {
            body: Body::Json(schema_of::<AgentCreate>),
            headers: &[Header::IdempotencyKey],
            idempotency: Idempotency::Required,
            auth: Auth::SESSION,
            agents: false,
            summary: "Create an agent that acts for the actor.",
            ..Operation::new(
                "agents.create",
                Method::Post,
                "/agents",
                Access::Own("agent"),
                Response::Json(201, schema_of::<Agent>),
            )
        },
        Operation {
            summary: "List the agents of the person of the actor.",
            ..Operation::new(
                "agents.list",
                Method::Get,
                "/agents",
                Access::Own("agent"),
                Response::Json(200, schema_of::<AgentList>),
            )
        },
        Operation {
            path: Some(schema_of::<AgentPath>),
            headers: &[Header::IdempotencyKey],
            idempotency: Idempotency::Required,
            auth: Auth::SESSION,
            agents: false,
            summary: "Disable an agent and revoke all its tokens.",
            ..Operation::new(
                "agents.disable",
                Method::Post,
                "/agents/{agent}/disable",
                Access::AnyOf(&[Access::Own("agent"), LANDSCAPE_ADMIN]),
                Response::Json(200, schema_of::<Agent>),
            )
        },
        Operation {
            body: Body::Json(schema_of::<TokenCreate>),
            auth: Auth::SESSION,
            agents: false,
            summary: "Create a token. The answer shows the secret one time.",
            description: "Personal and agent tokens are own tokens. A service token needs \
                          `space.admin` in the space of the service and in each listed space.",
            ..Operation::new(
                "tokens.create",
                Method::Post,
                "/tokens",
                Access::AnyOf(&[
                    Access::Own("token"),
                    Access::EachSpace(Permission::SpaceAdmin, "/spaces"),
                ]),
                Response::Json(201, schema_of::<NewToken>),
            )
        },
        Operation {
            path: Some(schema_of::<SpacePath>),
            body: Body::Json(schema_of::<EnrollRequest>),
            agents: false,
            summary: "Create record-bound tokens for hosts of the space.",
            description: "One token for each host in state `provisioning`, `active` or \
                          `maintenance`, with the scopes `read` and `observe`. The answer shows \
                          each secret one time.",
            ..Operation::new(
                "tokens.enroll",
                Method::Post,
                "/spaces/{space}/tokens/enroll",
                Access::Space(Permission::TokenEnroll, From::Path),
                Response::Json(201, schema_of::<EnrollAnswer>),
            )
        },
        Operation {
            auth: &[Auth::Personal, Auth::Service, Auth::Agent, Auth::Collector],
            summary: "Replace the token of the call. The old token stays valid 7 days.",
            ..Operation::new(
                "tokens.rotate",
                Method::Post,
                "/tokens/self/rotate",
                Access::Own("token"),
                Response::Json(201, schema_of::<NewToken>),
            )
        },
        Operation {
            query: Some(schema_of::<TokensQuery>),
            agents: false,
            summary: "List tokens without their secrets.",
            ..Operation::new(
                "tokens.list",
                Method::Get,
                "/tokens",
                Access::AnyOf(&[Access::Own("token"), LANDSCAPE_ADMIN]),
                Response::Json(200, schema_of::<TokenList>),
            )
        },
        Operation {
            path: Some(schema_of::<TokenPath>),
            headers: &[Header::IdempotencyKey],
            idempotency: Idempotency::Required,
            agents: false,
            summary: "Revoke a token. The revocation works at once.",
            ..Operation::new(
                "tokens.revoke",
                Method::Post,
                "/tokens/{token}/revoke",
                Access::AnyOf(&[
                    Access::Own("token"),
                    Access::Space(Permission::SpaceAdmin, From::Object("token")),
                    LANDSCAPE_ADMIN,
                ]),
                Response::Json(200, schema_of::<TokenInfo>),
            )
        },
        Operation {
            path: Some(schema_of::<SubjectPath>),
            body: Body::Json(schema_of::<ForgetRequest>),
            headers: &[Header::IdempotencyKey],
            idempotency: Idempotency::Required,
            auth: Auth::SESSION,
            agents: false,
            summary: "Pseudonymise a person.",
            description: "The handle becomes `former-<8 hex>`. Team rows, tokens, sessions, own \
                          screens and own queries go; the agents of the person stop.",
            ..Operation::new(
                "subjects.forget",
                Method::Post,
                "/subjects/{subject}/forget",
                LANDSCAPE_ADMIN,
                Response::Json(200, schema_of::<SubjectInfo>),
            )
        },
        Operation {
            query: Some(schema_of::<AuditQuery>),
            auth: Auth::SESSION,
            agents: false,
            summary: "Read the audit log. Each call writes an `audit_access` row.",
            ..Operation::new(
                "audit.list",
                Method::Get,
                "/audit",
                Access::Space(Permission::AuditRead, From::Landscape),
                Response::Json(200, schema_of::<Page<AuditRow>>),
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
        let registry = Registry::of(operations());
        assert_eq!(registry.faults(), Vec::<String>::new());
        assert_eq!(registry.len(), 18);
    }

    #[test]
    fn admin_entries_need_a_session_and_refuse_agents() {
        for op in operations() {
            if matches!(op.name, "subjects.forget" | "audit.list" | "grants.create") {
                assert!(op.session_only(), "{}", op.name);
            }
            if op.session_only() {
                assert!(!op.agents, "{}", op.name);
            }
        }
    }

    #[test]
    fn secrets_are_never_stored_as_answers() {
        for name in ["tokens.create", "tokens.enroll", "tokens.rotate"] {
            let op = operations().into_iter().find(|op| op.name == name).unwrap();
            assert_eq!(op.idempotency, Idempotency::None, "{name}");
        }
    }
}
