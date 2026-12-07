//! Observed facts, drift and the inventory.
//! See `reference/api#observed-facts-and-inventory`.

use bembel_core::dto::commands::SpacePath;
use bembel_core::dto::read::{
    ChefNode, ChefNodeQuery, DriftItem, DriftQuery, HostPath, InventoryQuery, ObservationList,
    ObservationsQuery, RecordPath,
};
use bembel_core::record::{ObservationBatch, ObservationResult};
use bembel_core::{Page, Permission};
use serde_json::Value;

use crate::operation::{Access, Auth, Body, Client, From, Method, Operation, Response, schema_of};

pub fn operations() -> Vec<Operation> {
    vec![
        Operation {
            path: Some(schema_of::<SpacePath>),
            body: Body::Json(schema_of::<ObservationBatch>),
            summary: "Report observed values of one source.",
            description: "A service token must list the source. Bad items go to `rejected`; \
                          the others count as `accepted`.",
            ..Operation::new(
                "observations.post",
                Method::Post,
                "/spaces/{space}/observations",
                Access::Space(Permission::ObserveWrite, From::Path),
                Response::Json(200, schema_of::<ObservationResult>),
            )
        },
        Operation {
            path: Some(schema_of::<RecordPath>),
            query: Some(schema_of::<ObservationsQuery>),
            clients: Client::ALL,
            summary: "List the observed values of a record.",
            description: "The latest value of each source, with the effective one marked, and \
                          the raw rows inside the retention.",
            ..Operation::new(
                "observations.list",
                Method::Get,
                "/spaces/{space}/records/{thing}/observations",
                Access::Space(Permission::SpaceRead, From::Path),
                Response::Json(200, schema_of::<ObservationList>),
            )
        },
        Operation {
            path: Some(schema_of::<SpacePath>),
            query: Some(schema_of::<DriftQuery>),
            summary: "List the fields whose observed value differs from the intended value.",
            ..Operation::new(
                "drift.list",
                Method::Get,
                "/spaces/{space}/drift",
                Access::Space(Permission::SpaceRead, From::Path),
                Response::Json(200, schema_of::<Page<DriftItem>>),
            )
        },
        Operation {
            path: Some(schema_of::<SpacePath>),
            query: Some(schema_of::<InventoryQuery>),
            summary: "Read the Ansible inventory of a pinned team query.",
            description: "The answer is the Ansible script format. An unpinned query gives \
                          `422`; a variable from an unreadable space gives `403`.",
            ..Operation::new(
                "inventory.ansible",
                Method::Get,
                "/spaces/{space}/inventory/ansible",
                Access::Space(Permission::SpaceRead, From::Path),
                Response::Json(200, schema_of::<Value>),
            )
        },
        Operation {
            path: Some(schema_of::<HostPath>),
            query: Some(schema_of::<InventoryQuery>),
            summary: "Read the Ansible variables of one host.",
            ..Operation::new(
                "inventory.ansible-host",
                Method::Get,
                "/spaces/{space}/inventory/ansible/hosts/{name}",
                Access::Space(Permission::SpaceRead, From::Path),
                Response::Json(200, schema_of::<Value>),
            )
        },
        Operation {
            path: Some(schema_of::<HostPath>),
            query: Some(schema_of::<ChefNodeQuery>),
            summary: "Read the node data of one Chef or Cinc node.",
            description: "A record-bound token reads only its own record.",
            ..Operation::new(
                "inventory.chef-node",
                Method::Get,
                "/spaces/{space}/inventory/chef/nodes/{name}",
                Access::AnyOf(&[
                    Access::Space(Permission::SpaceRead, From::Path),
                    Access::Own("record"),
                ]),
                Response::Json(200, schema_of::<ChefNode>),
            )
        },
        Operation {
            body: Body::Stream("application/json"),
            auth: &[Auth::Service, Auth::Collector],
            agents: false,
            clients: Client::REST,
            summary: "Take a Chef run message.",
            description: "Only `run_converge` makes observations. The body has at most \
                          `limits.collector_body_bytes`.",
            ..Operation::new(
                "chef.data-collector",
                Method::Post,
                "/integrations/chef/data-collector",
                Access::Filter(Permission::ObserveWrite),
                Response::Empty(204),
            )
        },
    ]
}
