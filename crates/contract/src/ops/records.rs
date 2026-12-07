//! The record, thing and search operations.
//! See `reference/api#queries`.

use bembel_core::dto::commands::SpacePath;
use bembel_core::dto::read::{
    HistoryQuery, LookupQuery, RecordGetQuery, RecordPage, RecordPath, RecordQuery, RecordView,
    SearchHit, SearchQuery, ThingPath,
};
use bembel_core::record::Backlink;
use bembel_core::{CloudEvent, Page, PageParams, Permission, Thing};

use crate::operation::{Access, Body, Client, From, Method, Operation, Response, schema_of};

pub fn operations() -> Vec<Operation> {
    vec![
        Operation {
            path: Some(schema_of::<RecordPath>),
            query: Some(schema_of::<RecordGetQuery>),
            clients: Client::ALL,
            summary: "Read one record in a context.",
            description: "The answer holds the observed values, the computed columns of \
                          `fields`, the command ops that the actor may send in `allowed`, and in \
                          `denied` the columns that cross into a space the actor cannot read.",
            ..Operation::new(
                "records.get",
                Method::Get,
                "/spaces/{space}/records/{thing}",
                Access::Space(Permission::SpaceRead, From::Path),
                Response::Json(200, schema_of::<RecordView>),
            )
        },
        Operation {
            path: Some(schema_of::<SpacePath>),
            body: Body::Json(schema_of::<RecordQuery>),
            clients: Client::ALL,
            summary: "Query the records of a kind in a context.",
            description: "A CEL `where` filters the records. Without `sort` the page follows the \
                          ULID order and stays stable under writes. A query beyond the limits \
                          of `query` gives `query.too-costly`.",
            ..Operation::new(
                "records.query",
                Method::Post,
                "/spaces/{space}/records/query",
                Access::Space(Permission::SpaceRead, From::Path),
                Response::Json(200, schema_of::<RecordPage>),
            )
        },
        Operation {
            path: Some(schema_of::<RecordPath>),
            query: Some(schema_of::<HistoryQuery>),
            clients: Client::ALL,
            summary: "List the events of a record, newest first.",
            ..Operation::new(
                "records.history",
                Method::Get,
                "/spaces/{space}/records/{thing}/history",
                Access::Space(Permission::SpaceRead, From::Path),
                Response::Json(200, schema_of::<Page<CloudEvent>>),
            )
        },
        Operation {
            path: Some(schema_of::<RecordPath>),
            query: Some(schema_of::<PageParams>),
            summary: "List the records that refer to a thing.",
            description: "Only references from readable spaces count.",
            ..Operation::new(
                "records.backlinks",
                Method::Get,
                "/spaces/{space}/records/{thing}/backlinks",
                Access::Space(Permission::SpaceRead, From::Path),
                Response::Json(200, schema_of::<Page<Backlink>>),
            )
        },
        Operation {
            path: Some(schema_of::<ThingPath>),
            summary: "Read the registry row of a thing.",
            description: "`spaces` lists the readable spaces that hold a record of the thing \
                          on main: the home first, then the spaces of its facets.",
            ..Operation::new(
                "things.get",
                Method::Get,
                "/things/{thing}",
                Access::Space(Permission::SpaceRead, From::Object("thing")),
                Response::Json(200, schema_of::<Thing>),
            )
        },
        Operation {
            query: Some(schema_of::<LookupQuery>),
            summary: "Find things by a landscape key.",
            description: "The key is `<name>:<value>`, for example a serial number.",
            ..Operation::new(
                "things.lookup",
                Method::Get,
                "/things",
                Access::Filter(Permission::SpaceRead),
                Response::Json(200, schema_of::<Vec<Thing>>),
            )
        },
        Operation {
            query: Some(schema_of::<SearchQuery>),
            clients: Client::ALL,
            summary: "Search the records of main in readable spaces.",
            description: "The text matches values, ids and keys. Sensitive fields are not \
                          searched.",
            ..Operation::new(
                "search.run",
                Method::Get,
                "/search",
                Access::Filter(Permission::SpaceRead),
                Response::Json(200, schema_of::<Page<SearchHit>>),
            )
        },
    ]
}

#[cfg(test)]
mod tests {
    use crate::operation::Client;
    use crate::ops::{observations, records, screens};

    #[test]
    fn the_read_tools_of_mcp() {
        let mut tools: Vec<String> = [
            records::operations(),
            observations::operations(),
            screens::operations(),
        ]
        .concat()
        .iter()
        .filter(|op| op.has_client(Client::Mcp))
        .map(|op| op.tool_name())
        .collect();
        tools.sort();
        assert_eq!(
            tools,
            [
                "observations_list",
                "queries_put",
                "queries_run",
                "records_get",
                "records_history",
                "records_query",
                "requests_create",
                "screens_put",
                "search_run"
            ]
        );
    }
}
