---
title: Contract
description: The operation registry, the generated clients, conventions, errors, pagination, idempotency, events, webhooks and MCP.
sidebar:
  order: 8
---

The contract is the only way into the engine. The web UI, the CLI, MCP clients, the chat, adapters and plugins use the same operations. A build test stops each call that is not in the registry.

## Operation registry

Each operation is one entry in `crates/contract`. The entry is the one description; all clients come from it.

| Entry field | Content |
|---|---|
| `name` | `group.verb`, for example `branches.join`. Unique. |
| `method`, `route` | HTTP method and path template. |
| `path`, `query`, `body`, `headers` | The request parts. `path`, `query` and `body` are Rust types with `serde` and `schemars`, which give the JSON Schema; the body is JSON or `multipart/form-data`. `headers` come from a fixed set: `Idempotency-Key`, `If-Match`, `If-None-Match`. |
| `response` | `Json(T)`, `Bytes(media)` or `Empty(status)`. `Sse(T)` is Later. |
| `access` | A closed enum: `Space(perm, from)` with `from` = path, query, a body pointer or a stored object; `EachSpace(perm, pointer)` for each space of a body array; `Filter(perm)` drops unreadable spaces from the result; `Own(object)` for own objects; `AnyOf(list)`; `PerCommand` (`branch.write` on a branch or `main.write` on main, plus `word.write` for word ops). |
| `auth` | The accepted [authenticators](/bembel/design/access/#authenticators). `session` marks operations that need a browser or CLI session. |
| `idempotency` | `required`, `optional` or `none`. |
| `timeout` | The call limit, default 30 s. Each SQL statement has the limit `db.statement_timeout`; only the join sets `join.timeout` for its transaction. A call or a statement that reaches its limit gives `503 server.unavailable` with `Retry-After`. |
| `agents` | `true` when agents may call it. |
| `clients` | Which generators include it: `rest`, `mcp`, `cli`, `ui`. At most 25 entries have `mcp`. |
| `summary`, `description` | Text for all generated docs. |

| Generator | Output | When |
|---|---|---|
| OpenAPI 3.1 | `GET /v1/openapi.json`, and a file in the release. The generator walks the registry; schemas come from `schemars`. | Build time and run time |
| Space OpenAPI | `GET /v1/spaces/{space}/openapi.json`: the same document with typed record schemas from the words of the space | Later |
| MCP tools | One tool per entry with `mcp` in `clients`. See [MCP](#mcp). | Run time |
| CLI | `bembel <group> <verb>` with clap. Flags from the top-level input properties; `--json` or `--file` for the full body. | Run time, from the registry in the binary |
| UI client | TypeScript types and a fetch client from the OpenAPI document (`openapi-typescript`) | UI build |

No second derive or annotation system describes the API. Build tests check the routes, the generated documents and the clients. See [testing](/bembel/design/testing/#contract-tests).

## Conventions

| Topic | Rule |
|---|---|
| Base URL | `https://bembel.example.org/v1`. Inside `/v1` the contract only adds. A breaking change needs `/v2`; both run for at least 12 months. |
| Format | `application/json`, UTF-8. Field names in `snake_case`. Word values use flat field paths as keys, as in `set`: `"config/host.fqdn"`. |
| Methods | `GET` reads; `POST` creates or runs. A custom method is the last path segment: `POST …/branches/{branch}/join`, `POST …/records/query`. `PUT` replaces the declaration that the path names (`PUT /v1/screens/{name}`); the server gives the id. |
| Ids | As in the [data model](/bembel/design/data-model/#ids). A thing in a path is its bare ULID: `/records/01JF3Z7T5K8M2Q9W4X6Y1B0C3D`. Bodies, events and the UI use the full id. |
| Time | RFC 3339 in UTC. Durations in ISO 8601. |
| Context | Query parameters `context` (`main`, `branch:<id>`, `changeset:<id>`) and `as_of`. Default: `main`, now. |
| Auth | `Authorization: Bearer …`, or the session cookie with `X-Bembel-Csrf` on writes. |
| Call id | The server returns `X-Call-Id` and accepts `traceparent`. Logs, audit rows and errors carry the call id. |
| Actor | Each answer carries `Bembel-Actor` and, for agents, `Bembel-Acts-For`. |
| Origin | Clients send `Bembel-Origin` (`ui`, `cli`, `mcp`, `chat`, `adapter:<name>`). The server checks it against the token kind. |
| Concurrency | Commands use `expect_seq`. `exports.put` and `adapters.put` (Later) need `If-Match` with the `ETag` to change a declaration. `screens.put` and `queries.put` check `If-Match` when the call sends it; without it they overwrite. |
| Anonymous paths | Only the probes, the login paths and the UI files. All other paths need an [authenticator](/bembel/design/access/#authenticators). |
| Limits | Body at most 4 MiB; imports 64 MiB; `chef.data-collector` 16 MiB, read as a stream. A call ends at the `timeout` of its entry. Longer work answers `202` with `Location: /v1/operations/{op}` and the body `{id, state, progress, result, problem}`. |
| Rate | 50 calls per second per subject; 10 command calls per second per subject. Each record-bound token has its own limit. `429` with `Retry-After`. |

## Errors

An error is `application/problem+json` (RFC 9457). The member `code` is stable; clients match on it.

```json
{
  "type": "urn:bembel:problem:pool.exhausted",
  "code": "pool.exhausted",
  "title": "No free span of the requested size",
  "status": 409,
  "detail": "The pool 198.51.100.0/24 has no free /26. The largest free block is a /27.",
  "instance": "/v1/spaces/net/branches/br_01JF40Q8V2/commands",
  "call_id": "call_01JF5B2X9Q",
  "command_index": 1,
  "largest_free": "198.51.100.224/27"
}
```

The [API reference](/bembel/reference/api/#problems) lists each `code` with its status.

## Pagination

- A list answer is `{"items": [...], "next_page_token": "…"}`. `page_size` is 100 by default, at most 1000.
- The token is opaque: the last sort key, the id and a hash of the filter. It is valid 24 hours. With another filter it gives `400`.
- There is no offset. `count=estimate` or `count=exact` adds a total. With a `where`, only `count=estimate` works.
- A query runs in three steps:
  1. SQL reads candidates of the kind `of` in the context, with the access filter, in ULID order.
  2. The engine evaluates `where` in Rust over the [rule snapshot](/bembel/design/rules/#rule-snapshot).
  3. It stops at `page_size` hits or after `query.max_scan` candidates.
- A page can hold fewer than `page_size` items. Only `next_page_token: null` ends a list.
- A `sort` other than the id works up to `query.max_sort` matches (default 5 000). More gives `422 query.too-costly`.
- `params` is a typed map. The server binds it as the CEL variable `params`.

## Idempotency

- `Idempotency-Key` (8 to 255 characters) is required on each operation with `idempotency: required`.
- The server stores the key, a SHA-256 fingerprint of method, path and canonical body, the status and the answer in the table `idempotency_key`.
- A write stores its answer in the transaction of the write. Thus a crash between the write and the answer leaves behind no key that replays the answer of a write that did not happen. A read stores its answer after the call.
- A retry with the same key and fingerprint returns the stored answer with `Idempotent-Replayed: true`. The same key with another fingerprint gives `422 idempotency.mismatch`.
- A retry while the first call runs waits up to 5 s, then gets `409 idempotency.in-progress`.
- A failed call (4xx, 5xx) stores nothing. Keys are per subject (primary key `(subject, key)`) and live 24 hours.
- An operation whose answer holds a secret has `idempotency: none`: `tokens.create`, `tokens.enroll`, `tokens.rotate`, `webhooks.create` and `webhooks.rotate-secret`. A stored answer never holds a secret.
- A call with `dry_run: true` needs no key and stores nothing.

## Operations

The registry is the full list. The [API reference](/bembel/reference/api/) comes from it: each operation with method, path, input, output, access, idempotency and clients. Operations marked † there are not open to agents.

| Group | Path prefix | Defined in |
|---|---|---|
| Records, findings, tasks, search, things | `/v1/spaces/{space}/records`, `…/findings`, `…/tasks`, `/v1/search`, `/v1/things` | [Data model](/bembel/design/data-model/), [rules](/bembel/design/rules/) |
| Commands | `/v1/spaces/{space}/branches/{branch}/commands` | [Branch and join](/bembel/design/branch-and-join/#command-catalogue) |
| Events | `/v1/spaces/{space}/events` | [Events](#events) |
| Words | `/v1/spaces/{space}/words`, `…/schema`, `/v1/words/search`, `/v1/declarations/check` | [Words](/bembel/design/words/) |
| Branches, change sets, holds | `/v1/spaces/{space}/branches`, `/v1/change-sets`, `/v1/spaces/{space}/holds` | [Branch and join](/bembel/design/branch-and-join/) |
| Screens, queries, requests | `/v1/screens`, `/v1/queries`, `/v1/requests` | [Screens](/bembel/design/screens/) |
| Observations, drift, inventory | `/v1/spaces/{space}/observations`, `…/drift`, `…/inventory`, `/v1/integrations/chef/data-collector` | [Integrations](/bembel/design/integrations/) |
| Exports, imports, operations | `/v1/spaces/{space}/exports`, `…/imports`, `/v1/operations` | [Integrations](/bembel/design/integrations/) |
| Access and admin | `/v1/me`, `/v1/teams`, `/v1/grants`, `/v1/services`, `/v1/agents`, `/v1/tokens`, `/v1/subjects`, `/v1/spaces`, `/v1/audit` | [Access](/bembel/design/access/) |
| Webhooks | `/v1/webhooks`, `…/deliveries` | [Contract](/bembel/design/contract/#webhooks) |
| Later: adapters, chat, atlas | `/v1/adapters`, `/v1/chats`, `/v1/atlas` | [Integrations](/bembel/design/integrations/), [chat](/bembel/design/chat/), [atlas](/bembel/design/atlas/) |

A record in an answer:

```json
{
  "id": "dc1/cfg:host/01JF3Z7T5K8M2Q9W4X6Y1B0C3D",
  "space": "cfg", "kind": "config/host", "state": "active", "sketch": false, "seq": 48213,
  "values": {"config/host.fqdn": "cn-017.example.org", "config/host.role": "compute", "config/host.os-image": "rocky-9.5"},
  "estimates": [],
  "observed": {"config/host.os-image": [{"value": "rocky-9.4", "source": "ansible", "as_of": "2026-11-04T18:02:41Z"}]},
  "fields": {"ref(self, 'host.device').device.rack": "dc1/phy:rack/01JF3Y4K2M7N8P9Q0R1S2T3V4W"},
  "allowed": ["record.update", "record.set-state"],
  "denied": []
}
```

`denied` lists the paths of `fields` that cross into a space that the actor cannot read. The UI shows "no access" for them.

## Events

Each space has its event log, ordered by `seq`. It is kept for ever.

- `events.list?after=<seq>` reads it. The answer holds `next_after`.
- The read check applies: a client sees only events of spaces and branches that it may read.
- A private branch is readable only by its author, the person it acts for and their agents, until its review request; see [who reads](/bembel/design/branch-and-join/#branches). Its events keep their `seq`, so the cursor `after` of another reader can pass them.
- The feed never gives passed events again. After the review request, the reader gets the event `branch.review-requested` and reads the changes of the branch with `branches.diff`.
- A cursor inside the gap of a restore gives `410 Gone`. The client reads the lists again. See [operations](/bembel/design/operations/#backup-and-restore).
- A type filter names types without prefix, for example `branch.joined`. A trailing `*` matches a prefix. The CloudEvents `type` adds `bembel.`.
- Workers read committed outbox rows in order, for export builds.

```sql
CREATE TABLE outbox (
  id        bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  space     smallint NOT NULL,
  seq       bigint NOT NULL,
  event     jsonb NOT NULL,             -- the CloudEvent
  at        timestamptz NOT NULL DEFAULT now()
);
```

:::note[Later]
A landscape feed over all spaces and SSE streams come after the first release.
:::

### Event envelope

Events use CloudEvents 1.0 in JSON.

```json
{
  "specversion": "1.0", "id": "dc1/net/48213",
  "source": "https://bembel.example.org/v1/spaces/net",
  "type": "bembel.pool.allocated",
  "subject": "dc1/net:address/01JF5C8M2Q9W4X6Y1B0C3D7T5K",
  "time": "2026-11-04T18:02:41.213Z", "datacontenttype": "application/json",
  "bembelspace": "net", "bembelbranch": "main", "bembelseq": 48213,
  "bembelactor": "person:01JF5D2K8M7N6P5Q4R3S2T1V0W",
  "bembelorigin": "ui",
  "bembelchangeset": "cs_01JF4A7T5K8M2Q9W4X6Y1B0C3D",
  "data": {"pool": "dc1/net:prefix/01JF…", "span": "192.0.2.17/32", "holder": "dc1/net:address/01JF5C…"}
}
```

`bembelactor` holds the subject kind and id, never a handle. Readers look up the name when they show it.

| Event types | |
|---|---|
| Records | `record.created`, `record.updated`, `record.state-changed`, `record.retired`, `record.deleted` |
| Primitives | `pool.allocated`, `pool.released` |
| Words | `word.changed`, `word.deprecated`, `word.retired`, `word.published` |
| Branches | `branch.opened`, `branch.review-requested`, `branch.approved`, `branch.rejected`, `branch.joined`, `branch.closed`, `conflict.resolved` |
| Change sets and holds | `change-set.opened`, `change-set.stopped`, `hold.created`, `hold.extended`, `hold.converted`, `hold.released`, `hold.expired` |
| Facts | `drift.detected`, `drift.cleared`, `task.opened`, `task.closed` |
| Integration | `export.built`, `export.failed`, `export.deployed`, `request.created`, `webhook.disabled`; later `adapter.failed` |
| Spaces | `space.restored` |

Observations do not make events. Drift changes do.

## Webhooks

A webhook sends the events of its spaces to one receiver, for example a rulebook of Event-Driven Ansible. The [jobs after joins](/bembel/design/integrations/#jobs-after-joins) give the recipes.

```text
join ──► event dc1/cfg/48230 (branch.joined)
              │
webhook sender: read events after the cursor, with the rights of the owner
              │
              ├─► POST CloudEvent + signature ──► receiver
              │◄── 2xx within 10 s
              ▼
delivery "delivered", cursor = 48230, next event
```

| Rule | Content |
|---|---|
| Owner | The subject that creates the webhook: a person or a service. A change of the URL by another admin makes that admin the owner. Each delivery reads the events with the read rights of the owner. |
| Scope | Spaces (at most 20), event types (`branch.joined` or a group such as `record.*`; empty is all) and branches (`main` or `all`). Only `space.admin` of each space manages the webhook. |
| URL | `https` only. The [outbound client](/bembel/design/operations/#outbound-calls) checks the URL at create and at each call. |
| Body | The CloudEvent of the [event envelope](#event-envelope). `sensitive` and `secret-ref` values are `[redacted]`, as for an agent: a delivery leaves the instance. |
| Order | One delivery is one event. The next event of a space goes only after the current one succeeds. Spaces go in parallel. |
| Attempts | 9: now, then after 5 s, 30 s, 2 min, 10 min, 30 min, 2 h, 6 h and 24 h. Success is any `2xx` within 10 s. The answer is cut to 64 KiB. |
| Dead letter | When the last attempt fails, the delivery is `dead`, the webhook goes to `disabled` and the space gets `webhook.disabled`. No event is skipped. Enabling resumes at the dead delivery with 9 new attempts. |
| Delivery log | `webhooks.deliveries` lists each delivery with its attempts: time, status, error, duration. `webhooks.redeliver` sends the event of a delivery again; it does not move the cursor. Delivered deliveries stay for `webhooks.delivery_retention`. |
| Duplicates | A lost lease or a lost answer can send an event twice. A receiver drops duplicates by `webhook-id`, which is the event id. |

#### Signatures

The secret is `whsec_` and 32 random bytes in Base64. `webhooks.create` and `webhooks.rotate-secret` show it once. The server seals it with `webhooks.secret_key_file`. After a rotation the old secret also signs for 1 day.

| Header | Value | For |
|---|---|---|
| `webhook-id` | The event id, for example `dc1/cfg/48230` | Standard Webhooks |
| `webhook-timestamp` | Unix seconds of the attempt | Standard Webhooks |
| `webhook-signature` | `v1,` and Base64 of HMAC-SHA256 over `<id>.<timestamp>.<body>`, with the key = the Base64-decoded part after `whsec_`. During a rotation, two values with a space between them. | Standard Webhooks |
| `X-Bembel-Signature` | `sha256=` and hex of HMAC-SHA256 over the body, with the key = the full secret text. Only with `signature: body-hmac`. | Event-Driven Ansible `hmac_signature` |
| `X-Bembel-Hmac-Sha256` | The same hex value without the prefix. Only with `signature: body-hmac`. | Semaphore |

- `body-hmac` has no replay protection. Use it only for receivers that cannot check the Standard Webhooks headers.
- The metric `bembel_webhook_deliveries_total{result}` counts the attempts: `delivered`, `failed` or `dead`.

## MCP

- `/mcp` serves MCP with the Streamable HTTP transport in stateless mode. The crate `rmcp` implements it; the supported protocol versions are those of the pinned release.
- `/mcp` takes only agent tokens, never the session cookie. It checks `Origin`. The access check is the same as for REST.
- Each entry with `mcp` in `clients` is a tool. The tool name is `name` with `.` and `-` replaced by `_`. `tools/list` is the same for all actors, in a fixed order.

| Area | Tools |
|---|---|
| Words | `words_search`, `words_get`, `words_use`, `declarations_check` |
| Read | `records_query`, `records_get`, `records_history`, `search_run`, `queries_run`, `findings_list`, `observations_list` |
| Change | `commands_submit`, `branches_create`, `branches_diff`, `branches_forecast`, `branches_request_review` |
| Personal | `screens_put`, `queries_put`, `requests_create` |

- `commands_submit` takes `commands[]`. Each item is a `oneOf` over the command ops. One call is one batch.
- Each tool has an `outputSchema`. A result has `structuredContent` and one text block. A problem is a result with `isError: true` and the problem object.
- No tool exists for an SSE, bytes or multipart answer, or for an operation without bearer auth. Agents call other operations through REST with the same token.
- Resources: `bembel://spaces/{space}/schema`, `bembel://spaces/{space}/words/{team}/{name}`, `bembel://queries/{query}`.
- Text from records is data, not instructions.

:::note[Later]
OAuth for MCP clients comes after the first release.
:::

## CLI

- `bembel <group> <verb> [flags]`, for example `bembel records query --space cfg --of config/host --where "self.host.role == 'compute'"`.
- Output: `--output table|json|yaml`. JSON is the default when stdout is not a terminal.
- Exit codes: `0` success, `1` problem from the server, `2` usage error, `3` authentication, `4` permission, `5` not found, `6` conflict (409).
- `bembel login` uses the device grant and opens a CLI session. `BEMBEL_URL` and `BEMBEL_TOKEN` configure scripts.
