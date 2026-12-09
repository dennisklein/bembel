//! The export and import operations.
//! See `reference/api#exports-imports-and-adapters`.

use std::time::Duration;

use bembel_core::Permission;
use bembel_core::dto::commands::SpacePath;
use bembel_core::dto::exports::{
    Build, BuildsQuery, BundleQuery, ControllerAnswer, ControllerStatus, OperationAnswer, PinBody,
    ReportBody, Target, TargetDeclaration, TargetPath,
};
use bembel_core::page::Page;

use crate::operation::{
    Access, Auth, Body, From, Header, Idempotency, Method, Operation, Response, schema_of,
};

/// The authenticators of the puller calls: a service token, or a person
/// with the permission for a test.
const PULL_AUTH: &[Auth] = &[Auth::Service, Auth::Session, Auth::Personal];

pub fn operations() -> Vec<Operation> {
    let admin = Access::Space(Permission::ExportAdmin, From::Path);
    let pull = Access::Space(Permission::ExportPull, From::Path);
    vec![
        Operation {
            path: Some(schema_of::<SpacePath>),
            summary: "List the export targets of a space.",
            ..Operation::new(
                "exports.list",
                Method::Get,
                "/spaces/{space}/exports",
                Access::Space(Permission::SpaceRead, From::Path),
                Response::Json(200, schema_of::<Page<Target>>),
            )
        },
        Operation {
            path: Some(schema_of::<TargetPath>),
            body: Body::Json(schema_of::<TargetDeclaration>),
            headers: &[Header::IdempotencyKey, Header::IfMatch],
            idempotency: Idempotency::Required,
            agents: false,
            summary: "Create or change an export target.",
            description: "A change needs `If-Match` with the `ETag` of the target. A new \
                          target needs no `If-Match`.",
            ..Operation::new(
                "exports.put",
                Method::Put,
                "/spaces/{space}/exports/{target}",
                admin,
                Response::Json(200, schema_of::<Target>),
            )
        },
        Operation {
            path: Some(schema_of::<TargetPath>),
            agents: false,
            summary: "Delete an export target with its builds.",
            ..Operation::new(
                "exports.delete",
                Method::Delete,
                "/spaces/{space}/exports/{target}",
                admin,
                Response::Empty(204),
            )
        },
        Operation {
            path: Some(schema_of::<TargetPath>),
            headers: &[Header::IdempotencyKey],
            idempotency: Idempotency::Required,
            agents: false,
            summary: "Build an export target now.",
            description: "The answer is a long-running operation; its result names the \
                          new build, or no build when the content did not change.",
            ..Operation::new(
                "exports.build",
                Method::Post,
                "/spaces/{space}/exports/{target}/build",
                admin,
                Response::Json(202, schema_of::<OperationAnswer>),
            )
        },
        Operation {
            path: Some(schema_of::<TargetPath>),
            query: Some(schema_of::<BuildsQuery>),
            summary: "List the builds of an export target with their deploy reports.",
            ..Operation::new(
                "exports.builds",
                Method::Get,
                "/spaces/{space}/exports/{target}/builds",
                Access::Space(Permission::SpaceRead, From::Path),
                Response::Json(200, schema_of::<Page<Build>>),
            )
        },
        Operation {
            path: Some(schema_of::<TargetPath>),
            query: Some(schema_of::<BundleQuery>),
            headers: &[Header::IfNoneMatch],
            auth: PULL_AUTH,
            agents: false,
            summary: "Get the signed bundle of an export target.",
            description: "A tar with `manifest.json`, `manifest.json.sig` and `bundle.tar`. \
                          `If-None-Match` with the `ETag` of the installed build gives \
                          `304`. The puller sends its generation and its served serials.",
            ..Operation::new(
                "exports.bundle",
                Method::Get,
                "/spaces/{space}/exports/{target}/bundle",
                pull,
                Response::Bytes("application/x-tar"),
            )
        },
        Operation {
            path: Some(schema_of::<TargetPath>),
            body: Body::Json(schema_of::<ReportBody>),
            headers: &[Header::IdempotencyKey],
            idempotency: Idempotency::Required,
            auth: PULL_AUTH,
            agents: false,
            summary: "Report the deployment of a build.",
            ..Operation::new(
                "exports.report",
                Method::Post,
                "/spaces/{space}/exports/{target}/reports",
                pull,
                Response::Empty(204),
            )
        },
        Operation {
            path: Some(schema_of::<TargetPath>),
            body: Body::Json(schema_of::<ControllerStatus>),
            auth: PULL_AUTH,
            agents: false,
            summary: "Report the state of a GitOps controller for the commit that it applied.",
            description: "It takes the event of the Flux notification controller (provider \
                          `generic`) or `{revision, status, message}`. When the commit holds \
                          the last merged build of the target, the call reports the deployment \
                          of the build and observes the status on the field `push.observe`.",
            ..Operation::new(
                "exports.status",
                Method::Post,
                "/spaces/{space}/exports/{target}/status",
                pull,
                Response::Json(200, schema_of::<ControllerAnswer>),
            )
        },
        Operation {
            path: Some(schema_of::<TargetPath>),
            body: Body::Json(schema_of::<PinBody>),
            headers: &[Header::IdempotencyKey],
            idempotency: Idempotency::Required,
            agents: false,
            summary: "Pin an export target to the content of an older build.",
            description: "The pin builds a new bundle with the content of the build and \
                          higher serials. A pinned target makes no other build.",
            ..Operation::new(
                "exports.pin",
                Method::Put,
                "/spaces/{space}/exports/{target}/pin",
                admin,
                Response::Json(200, schema_of::<Target>),
            )
        },
        Operation {
            path: Some(schema_of::<TargetPath>),
            agents: false,
            summary: "Remove the pin of an export target.",
            ..Operation::new(
                "exports.unpin",
                Method::Delete,
                "/spaces/{space}/exports/{target}/pin",
                admin,
                Response::Json(200, schema_of::<Target>),
            )
        },
        Operation {
            path: Some(schema_of::<SpacePath>),
            body: Body::Multipart,
            headers: &[Header::IdempotencyKey],
            idempotency: Idempotency::Required,
            timeout: Duration::from_secs(120),
            summary: "Import a command file into a new branch.",
            description: "The part `file` holds the command file. The answer is a \
                          long-running operation; its result names the branch.",
            ..Operation::new(
                "imports.create",
                Method::Post,
                "/spaces/{space}/imports",
                Access::Space(Permission::BranchWrite, From::Path),
                Response::Json(202, schema_of::<OperationAnswer>),
            )
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Registry;

    #[test]
    fn the_operations_have_no_faults() {
        let registry = Registry::of(operations());
        assert_eq!(registry.faults(), Vec::<String>::new());
        assert_eq!(registry.len(), 11);
    }
}
