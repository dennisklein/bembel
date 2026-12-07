//! The branch, review and join operations.
//! See `reference/api#branches-and-joins`.

use bembel_core::Permission;
use bembel_core::branch::{Approval, Branch, DiffItem, Evidence, Forecast, JoinResult};
use bembel_core::dto::branches::{
    ApproveRequest, BranchCreate, BranchIdPath, BranchesQuery, EvidenceAdd, JoinRequest, Reason,
    ReviewRequest,
};
use bembel_core::dto::commands::{BranchPath, SpacePath};
use bembel_core::page::{Page, PageParams};

use crate::operation::{
    Access, Auth, Body, Client, From, Header, Idempotency, Method, Operation, Response, schema_of,
};

const KEY: &[Header] = &[Header::IdempotencyKey];

/// `branches.close`: the author or the person it acts for with
/// `join.request`, anyone with `space.admin`.
const CLOSE: &[Access] = &[
    Access::Space(Permission::JoinRequest, From::Path),
    Access::Space(Permission::SpaceAdmin, From::Path),
];

/// A change of a branch with a key.
const fn change(
    name: &'static str,
    route: &'static str,
    access: Access,
    response: Response,
) -> Operation {
    Operation {
        path: Some(schema_of::<BranchPath>),
        headers: KEY,
        idempotency: Idempotency::Required,
        ..Operation::new(name, Method::Post, route, access, response)
    }
}

/// An operation that only a person in a session calls.
const fn person_only(op: Operation) -> Operation {
    Operation {
        auth: Auth::SESSION,
        agents: false,
        ..op
    }
}

const APPROVE: Access = Access::Space(Permission::JoinApprove, From::Path);
const REQUEST: Access = Access::Space(Permission::JoinRequest, From::Path);

pub fn operations() -> Vec<Operation> {
    vec![
        Operation {
            path: Some(schema_of::<SpacePath>),
            body: Body::Json(schema_of::<BranchCreate>),
            headers: KEY,
            idempotency: Idempotency::Required,
            clients: Client::ALL,
            summary: "Open a branch in a space.",
            description: "A private branch is seen only by its author and the person it acts \
                          for, until a review request. An agent has at most 20 open branches.",
            ..Operation::new(
                "branches.create",
                Method::Post,
                "/spaces/{space}/branches",
                Access::Space(Permission::BranchWrite, From::Path),
                Response::Json(201, schema_of::<Branch>),
            )
        },
        Operation {
            path: Some(schema_of::<SpacePath>),
            query: Some(schema_of::<BranchesQuery>),
            summary: "List the branches of a space.",
            ..Operation::new(
                "branches.list",
                Method::Get,
                "/spaces/{space}/branches",
                Access::Space(Permission::SpaceRead, From::Path),
                Response::Json(200, schema_of::<Page<Branch>>),
            )
        },
        Operation {
            path: Some(schema_of::<BranchPath>),
            summary: "Get a branch.",
            ..Operation::new(
                "branches.get",
                Method::Get,
                "/spaces/{space}/branches/{branch}",
                Access::Space(Permission::SpaceRead, From::Path),
                Response::Json(200, schema_of::<Branch>),
            )
        },
        Operation {
            path: Some(schema_of::<BranchIdPath>),
            summary: "Get a branch by its id, in the space that holds it.",
            description: "A branch in a space that the actor cannot read gives `404`, as an \
                          unknown id does.",
            ..Operation::new(
                "branches.get-by-id",
                Method::Get,
                "/branches/{branch}",
                Access::Space(Permission::SpaceRead, From::Object("branch")),
                Response::Json(200, schema_of::<Branch>),
            )
        },
        Operation {
            path: Some(schema_of::<BranchPath>),
            query: Some(schema_of::<PageParams>),
            clients: Client::ALL,
            summary: "List the changed records and words of a branch.",
            description: "Each item has base (main at the first touch), ours (the branch) \
                          and theirs (main now). Records come first.",
            ..Operation::new(
                "branches.diff",
                Method::Get,
                "/spaces/{space}/branches/{branch}/diff",
                Access::Space(Permission::SpaceRead, From::Path),
                Response::Json(200, schema_of::<Page<DiffItem>>),
            )
        },
        Operation {
            body: Body::Json(schema_of::<EvidenceAdd>),
            summary: "Add a file or a link to a branch.",
            description: "The media is text/plain, application/json or text/uri-list. The \
                          body has at most 1 MiB.",
            ..change(
                "branches.evidence-add",
                "/spaces/{space}/branches/{branch}/evidence",
                Access::Space(Permission::BranchWrite, From::Path),
                Response::Json(201, schema_of::<Evidence>),
            )
        },
        Operation {
            path: Some(schema_of::<BranchPath>),
            query: Some(schema_of::<PageParams>),
            summary: "List the evidence of a branch.",
            ..Operation::new(
                "branches.evidence-list",
                Method::Get,
                "/spaces/{space}/branches/{branch}/evidence",
                Access::Space(Permission::SpaceRead, From::Path),
                Response::Json(200, schema_of::<Page<Evidence>>),
            )
        },
        Operation {
            path: Some(schema_of::<BranchPath>),
            clients: Client::ALL,
            timeout: std::time::Duration::from_secs(60),
            summary: "Forecast the join of a branch.",
            description: "Runs the join steps without a change: merged words and records, \
                          conflicts, new and cleared findings, gates. The hash binds an \
                          approval.",
            ..Operation::new(
                "branches.forecast",
                Method::Post,
                "/spaces/{space}/branches/{branch}/forecast",
                REQUEST,
                Response::Json(200, schema_of::<Forecast>),
            )
        },
        Operation {
            body: Body::Json(schema_of::<ReviewRequest>),
            clients: Client::ALL,
            summary: "Ask for a review of a branch.",
            description: "An open branch goes to review. A private branch becomes visible to \
                          the readers of the space.",
            ..change(
                "branches.request-review",
                "/spaces/{space}/branches/{branch}/request-review",
                REQUEST,
                Response::Json(200, schema_of::<Branch>),
            )
        },
        Operation {
            body: Body::Json(schema_of::<Reason>),
            summary: "Close a branch without a join.",
            description: "Its proposed things are discarded and its holds are released. \
                          The author closes with join.request; others need space.admin.",
            ..change(
                "branches.close",
                "/spaces/{space}/branches/{branch}/close",
                Access::AnyOf(CLOSE),
                Response::Json(200, schema_of::<Branch>),
            )
        },
        person_only(Operation {
            body: Body::Json(schema_of::<ApproveRequest>),
            summary: "Approve the forecast of a branch.",
            description: "The approval binds to the forecast hash and lists the accepted \
                          warnings. Under four-eyes the approver took no part in the branch.",
            ..change(
                "branches.approve",
                "/spaces/{space}/branches/{branch}/approve",
                APPROVE,
                Response::Json(200, schema_of::<Approval>),
            )
        }),
        person_only(Operation {
            body: Body::Json(schema_of::<Reason>),
            summary: "Send a branch in review back to open.",
            ..change(
                "branches.reject",
                "/spaces/{space}/branches/{branch}/reject",
                APPROVE,
                Response::Json(200, schema_of::<Branch>),
            )
        }),
        person_only(Operation {
            body: Body::Json(schema_of::<JoinRequest>),
            timeout: std::time::Duration::from_secs(60),
            summary: "Join an approved branch into main.",
            description: "Under the policy owner a valid approver approves and joins in one \
                          call. A changed forecast gives 409 join.stale and sets the branch \
                          back to review.",
            ..change(
                "branches.join",
                "/spaces/{space}/branches/{branch}/join",
                APPROVE,
                Response::Json(200, schema_of::<JoinResult>),
            )
        }),
    ]
}
