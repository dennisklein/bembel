---
title: Contract
description: The operation registry, all operations with method, path, input, output and permission, the generated OpenAPI, MCP and CLI, errors, pagination, idempotency, the event feed and webhooks.
sidebar:
  order: 7
---

The contract is the only way into the engine. The web UI, the CLI, MCP clients, the chat, adapters and plugins use the same operations. A build test stops each call that is not in the registry.

## Operation registry

Each operation is one entry in `crates/contract`. The entry is the one description; all doors come from it.

| Entry field | Content |
|---|---|
| `name` | `group.verb`, for example `branches.join`. Unique. |
| `method`, `path` | HTTP method and path template. |
| `input`, `output` | Rust types with `serde` and `schemars`. They give the JSON Schema. |
| `permission` | One permission of [access](/bembel/design/access/#permissions), or `self`. |
| `space` | Where the space of the check comes from: a path parameter, a body field, or none. |
| `idempotency` | `required`, `optional` or `none`. |
| `agents` | `true` when agents and the chat may call it. |
| `doors` | Which generators include it: `rest`, `mcp`, `cli`, `ui`. |
| `summary`, `description` | Text for all generated docs. |

| Generator | Output | When |
|---|---|---|
| OpenAPI 3.1 | `GET /v1/openapi.json`, and a file in the release | Build time and run time |
| Space OpenAPI | `GET /v1/spaces/{space}/openapi.json`: the same document with typed record schemas from the words of the space | Run time, cached per `words_version` |
| MCP tools | One tool per operation with `agents: true`. Tool name: `name` with `.` replaced by `_`. Input schema: the JSON Schema of `input`. | Run time |
| CLI | `bembel <group> <verb>` with clap. Flags from the top-level input properties; `--json` or `--file` for the full body. | Run time, from the registry in the binary |
| UI client | TypeScript types and a fetch client from the OpenAPI document (`openapi-typescript`) | UI build |

Build tests:

1. Each axum route is in the registry, and each registry entry has a route.
2. The UI code calls the server only through the generated client.
3. A breaking change of the OpenAPI document against `main` fails CI.
4. Each permission in the registry exists in the access model.

## Conventions

| Topic | Rule |
|---|---|
| Base URL | `https://bembel.example.org/v1`. Inside `/v1` the contract only adds. A breaking change needs `/v2`; both run for at least 12 months. |
| Format | `application/json`, UTF-8. Field names in `snake_case`. Word values keep their field paths as keys. |
| Methods | `GET` reads. `POST` creates or runs. A custom method uses a colon: `POST …/branches/{branch}:join`. `PUT` replaces a declaration. |
| Ids | As in the [data model](/bembel/design/data-model/#ids). A thing id in a path is URL-encoded. |
| Time | RFC 3339 in UTC. Durations in ISO 8601. |
| Context | Query parameters `context` (`main`, `branch:<id>`, `changeset:<id>`) and `as_of`. Default: `main`, now. |
| Auth | `Authorization: Bearer …`, or the session cookie with `X-Bembel-Csrf` on writes. |
| Call id | The server returns `X-Call-Id` and accepts `traceparent`. Logs, audit rows and errors carry the call id. |
| Actor | Each answer carries `Bembel-Actor` and, for agents, `Bembel-Acts-For`. |
| Origin | Clients send `Bembel-Origin` (`ui`, `cli`, `mcp`, `chat`, `adapter:<name>`). The server checks it against the token kind. |
| Concurrency | Commands use `expect_seq`. Declarations (`screens.put`, `queries.put`, `adapters.put`, `exports.put`) use `ETag` and `If-Match`. |
| Anonymous paths | Only `/livez`, `/readyz`, `/auth/login`, `/auth/callback`. All other paths need authentication. |
| Limits | Body at most 4 MiB (imports 64 MiB). Call time at most 30 s; longer work returns an operation. |
| Rate | 50 calls per second per subject; 10 command calls per second per subject. `429` with `Retry-After`. |

## Errors

An error is `application/problem+json` (RFC 9457). The member `code` is stable; clients match on it.

```http
HTTP/1.1 409 Conflict
Content-Type: application/problem+json
X-Call-Id: call_01JF5B2X9Q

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

| Code | Status | When |
|---|---|---|
| `request.invalid` | 400 | Bad JSON, unknown parameter, missing `Idempotency-Key` |
| `auth.required` | 401 | No credentials |
| `auth.invalid-token` | 401 | Bad signature, issuer, audience, expiry, or a revoked or idle token |
| `permission.denied` | 403 | The caller can read the object but lacks the permission. Member `required_permission`. |
| `join.approver-kind` | 403 | An agent or a service calls a join operation |
| `join.self-approval` | 403 | Four-eyes applies and the approver took part in the branch |
| `not-found` | 404 | No such object, or the caller cannot read it |
| `record.changed` | 409 | `expect_seq` does not match |
| `branch.not-open` | 409 | A command on a joined or closed branch |
| `key.taken` | 409 | A landscape key or a unique value exists |
| `pool.overlap` | 409 | A span overlaps an allocation or a hold |
| `pool.exhausted` | 409 | No free span. Members `largest_free`, `free`. |
| `graph.end-full` | 409 | An edge end is full |
| `hold.not-allowed`, `hold.expired` | 409 | Hold policy `none`; allocation in an expired hold |
| `gate.cycle` | 409 | An order gate closes a cycle |
| `join.conflicts` | 409 | The forecast has open conflicts |
| `join.stop-findings` | 409 | The forecast has new `stop` findings |
| `join.gate-closed` | 409 | A gate does not pass |
| `join.stale` | 409 | The forecast hash changed since the approval |
| `idempotency.in-progress` | 409 | The first call with the key still runs. `Retry-After: 1`. |
| `precondition.failed` | 412 | `If-Match` differs. Member `current_etag`. |
| `payload.too-large` | 413 | Body over the limit |
| `validation.failed` | 422 | Valid JSON with wrong content. Member `errors[]` with JSON pointers. |
| `ref.unknown`, `word.unknown` | 422 | A reference or a word that the context does not hold |
| `tree.cycle`, `lifecycle.transition` | 422 | Primitive rule broken |
| `cel.invalid` | 422 | A CEL expression fails the check. Members `position`, `reason`. |
| `query.too-costly` | 422 | A query over the cost or hop limit |
| `rule.stop` | 422 | A command on main gives a new `stop` finding |
| `idempotency.mismatch` | 422 | Same key, other body |
| `rate.limited` | 429 | Too many calls |
| `server.error` | 500 | A fault. The log holds the call id. |
| `server.unavailable` | 503 | Database not ready. `Retry-After`. |

## Pagination

- A list answer is `{"items": [...], "next_page_token": "…"}`. The last page has `null`.
- `page_size`: default 100, maximum 1000.
- The token is opaque: the last sort key, the id and a hash of the filter. It is valid 24 hours. With another filter it gives `400`.
- There is no offset. `count=estimate` or `count=exact` adds a total.
- The access filter is part of the query. Pages have no holes from hidden rows.

## Idempotency

- `Idempotency-Key` (8 to 255 characters) is required on each operation with `idempotency: required`.
- The server stores the key, a SHA-256 fingerprint of method, path and canonical body, the status and the answer, in the transaction of the call.
- A retry with the same key and fingerprint returns the stored answer with `Idempotent-Replayed: true`.
- The same key with another fingerprint gives `422 idempotency.mismatch`.
- A retry while the first call runs waits up to 5 s, then gets `409 idempotency.in-progress`.
- A failed call (4xx, 5xx) stores nothing. Keys are per subject and live 24 hours.

```sql
CREATE TABLE idempotency_key (
  subject      uuid NOT NULL,
  key          text NOT NULL,
  fingerprint  bytea NOT NULL,
  status       integer NOT NULL,
  response     jsonb NOT NULL,
  created_at   timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (subject, key)
);
```

## Operations

The permission is checked in the space of the call. `self` means the own objects of the caller, with no grant. Operations marked † are not open to agents.

### Queries

| Operation | Method and path | Input | Output | Permission |
|---|---|---|---|---|
| `records.get` | `GET /v1/spaces/{space}/records/{thing}` | `context`, `as_of`, `fields` | Record | `space.read` |
| `records.query` | `POST /v1/spaces/{space}/records:query` | `of`, `where`, `fields`, `sort`, `context`, `as_of`, page | Page of records | `space.read` |
| `records.history` | `GET /v1/spaces/{space}/records/{thing}/history` | `branch`, page | Page of events | `space.read` |
| `records.backlinks` | `GET /v1/spaces/{space}/records/{thing}/backlinks` | page | Page of `{space, thing, field}` | `space.read` |
| `records.profile-gap` | `GET /v1/spaces/{space}/records/{thing}/profiles/{profile}` | `context` | Gap | `space.read` |
| `findings.list` | `GET /v1/spaces/{space}/findings` | `branch`, `level`, `thing`, page | Page of findings | `space.read` |
| `tasks.list` | `GET /v1/spaces/{space}/tasks` | `state`, `team`, page | Page of tasks | `space.read` |
| `tasks.close` | `POST /v1/spaces/{space}/tasks/{task}:close` | `state` (`done`, `dismissed`), `note` | Task | `branch.write` |
| `things.get` | `GET /v1/things/{thing}` | — | Registry row | `space.read` (home) |
| `things.lookup` | `GET /v1/things` | `key` (`name=value`) | List of registry rows | `space.read` (home) |
| `search.run` | `GET /v1/search` | `q`, `spaces`, page | Page of hits | `space.read` |

A record in an answer:

```json
{
  "id": "dc1/cfg:host/01JF3Z7T5K8M2Q9W4X6Y1B0C3D",
  "space": "cfg",
  "kind": "config/host",
  "state": "active",
  "sketch": false,
  "seq": 48213,
  "values": {"config/host": {"fqdn": "cn-017.example.org", "role": "compute", "os-image": "rocky-9.5"}},
  "estimates": [],
  "observed": {"config/host.os-image": [{"value": "rocky-9.4", "source": "ansible", "as_of": "2026-11-04T18:02:41Z"}]},
  "fields": {"ref(self, 'host.device').device.rack": "dc1/phy:rack/01JF3Y4K2M7N8P9Q0R1S2T3V4W"},
  "allowed": ["record.update", "record.set-state"]
}
```

### Commands

| Operation | Method and path | Input | Output | Permission |
|---|---|---|---|---|
| `commands.submit` | `POST /v1/spaces/{space}/branches/{branch}/commands` | `commands[]`, `dry_run` | `{events, findings, head}` | `branch.write`; plus `word.write` for word ops; `main.write` when `{branch}` is `main` |

The command ops are listed in [branch and join](/bembel/design/branch-and-join/#command-catalogue). `Idempotency-Key` is required. MCP has one tool per command op, for example `commands_record_update`.

### Events

| Operation | Method and path | Input | Output | Permission |
|---|---|---|---|---|
| `events.list` | `GET /v1/spaces/{space}/events` | `after` (seq), `branch`, `types`, `page_size` | `{items, next_after}` | `space.read` |
| `events.stream` | `GET /v1/spaces/{space}/events:stream` | `Last-Event-ID`, `branch`, `types` | SSE | `space.read` |
| `feed.list` | `GET /v1/events` | `after` (feed seq), `spaces`, `types`, `page_size` | `{items, next_after}` | `space.read` per space |
| `feed.stream` | `GET /v1/events:stream` | `Last-Event-ID`, `spaces`, `types` | SSE | `space.read` per space |

### Words

| Operation | Method and path | Input | Output | Permission |
|---|---|---|---|---|
| `words.list` | `GET /v1/spaces/{space}/words` | `context`, `type`, `state`, `published`, page | Page of words | `space.read` |
| `words.get` | `GET /v1/spaces/{space}/words/{team}/{name}` | `release`, `context` | Word | `space.read` |
| `words.use` | `GET /v1/spaces/{space}/words/{team}/{name}/use` | — | Use counts | `space.read` |
| `words.search` | `POST /v1/words:search` | `q`, `spaces`, `types` | Hits in front doors and readable spaces | `space.read` |
| `words.schema` | `GET /v1/spaces/{space}/schema` | `context` | JSON Schema 2020-12; `ETag` = words version | `space.read` |
| `words.openapi` | `GET /v1/spaces/{space}/openapi.json` | — | OpenAPI 3.1 with typed records | `space.read` |
| `declarations.check` | `POST /v1/declarations:check` | `space`, `declaration` | `{ok, errors, cost}` | `space.read` |

Word changes are commands: `word.put`, `word.deprecate`, `word.retire`, `word.publish`, `crosswalk.put`.

### Branches and joins

| Operation | Method and path | Input | Output | Permission |
|---|---|---|---|---|
| `branches.create` | `POST /v1/spaces/{space}/branches` | `name`, `visibility`, `change_set` | Branch | `branch.write` |
| `branches.list` | `GET /v1/spaces/{space}/branches` | `state`, `author`, page | Page of branches | `space.read` |
| `branches.get` | `GET /v1/spaces/{space}/branches/{branch}` | — | Branch | `space.read` |
| `branches.diff` | `GET /v1/spaces/{space}/branches/{branch}/diff` | page | Changed records and words with `base`, `ours`, `theirs` | `space.read` |
| `branches.evidence-add` | `POST /v1/spaces/{space}/branches/{branch}/evidence` | `title`, `media`, `body` | Evidence | `branch.write` |
| `branches.evidence-list` | `GET /v1/spaces/{space}/branches/{branch}/evidence` | — | List | `space.read` |
| `branches.forecast` | `POST /v1/spaces/{space}/branches/{branch}:forecast` | — | Forecast with hash | `join.request` |
| `branches.request-review` | `POST /v1/spaces/{space}/branches/{branch}:request-review` | `note` | Branch | `join.request` |
| `branches.close` | `POST /v1/spaces/{space}/branches/{branch}:close` | `reason` | Branch | `join.request` (own), `space.admin` (any) |
| `branches.approve` † | `POST /v1/spaces/{space}/branches/{branch}:approve` | `forecast_hash`, `accept[]`, `note` | Approval | `join.approve` |
| `branches.reject` † | `POST /v1/spaces/{space}/branches/{branch}:reject` | `reason` | Branch | `join.approve` |
| `branches.join` † | `POST /v1/spaces/{space}/branches/{branch}:join` | `forecast_hash` | Join result: `seq` range, `words_version` | `join.approve` |

### Change sets and holds

| Operation | Method and path | Input | Output | Permission |
|---|---|---|---|---|
| `change-sets.create` | `POST /v1/change-sets` | `title`, `external_ref`, `spaces[]` | Change set with branches | `branch.write` in each space |
| `change-sets.list` | `GET /v1/change-sets` | `state`, page | Page | `space.read` per space |
| `change-sets.get` | `GET /v1/change-sets/{cs}` | — | Change set, branches, gates, holds | `space.read` per space |
| `change-sets.add-space` | `POST /v1/change-sets/{cs}/branches` | `space` | Branch | `branch.write` in that space |
| `change-sets.add-gate` | `POST /v1/change-sets/{cs}/gates` | `space` (waits), `after` (space) | Gate | `join.approve` in `space` |
| `change-sets.stop` | `POST /v1/change-sets/{cs}:stop` | `reason` | Change set | `self` (author), `landscape.admin` |
| `holds.create` | `POST /v1/spaces/{space}/holds` | `pool`, `size` or `span`, `change_set`, `expires_at` | Hold | `hold.write` |
| `holds.list` | `GET /v1/spaces/{space}/holds` | `change_set`, `state`, page | Page | `space.read` |
| `holds.extend` | `POST /v1/spaces/{space}/holds/{hold}:extend` | `expires_at` | Hold | `hold.write` |
| `holds.release` | `POST /v1/spaces/{space}/holds/{hold}:release` | — | Hold | `hold.write` |

### Screens, queries and requests

| Operation | Method and path | Input | Output | Permission |
|---|---|---|---|---|
| `screens.list` | `GET /v1/screens` | — | Own screens and team defaults | `self` |
| `screens.get` | `GET /v1/screens/{screen}` | — | Screen | `self` |
| `screens.put` | `PUT /v1/screens/{screen}` | Declaration, `If-Match` | Screen | `self` |
| `screens.delete` | `DELETE /v1/screens/{screen}` | — | — | `self` |
| `screens.share` | `POST /v1/screens/{screen}:share` | `team` | Team default | `self`, member of the team |
| `queries.list` | `GET /v1/queries` | `space` | Own and team queries | `self` |
| `queries.get` | `GET /v1/queries/{query}` | `revision` | Query | `self` or `space.read` (team) |
| `queries.put` | `PUT /v1/queries/{query}` | Declaration, `If-Match` | Query, new revision | `self`; `branch.write` for team queries |
| `queries.delete` | `DELETE /v1/queries/{query}` | — | — | `self`; `branch.write` for team queries |
| `queries.run` | `POST /v1/queries/{query}:run` | `revision`, `context`, `as_of`, `params`, page | Page of records | `space.read` |
| `requests.create` | `POST /v1/requests` | `title`, `wish`, `case` | Request | `self` |
| `requests.list` | `GET /v1/requests` | `state`, page | Page | `self` |
| `requests.vote` | `POST /v1/requests/{req}:vote` | `note` | Request | `self` |
| `requests.update` † | `PATCH /v1/requests/{req}` | `state`, `note` | Request | `landscape.admin` |

### Observed facts and inventory

| Operation | Method and path | Input | Output | Permission |
|---|---|---|---|---|
| `observations.post` | `POST /v1/spaces/{space}/observations` | `source`, `items[]`: `thing` or `key`, `field`, `value`, `as_of` | `{accepted, rejected[]}` | `observe.write` |
| `observations.list` | `GET /v1/spaces/{space}/records/{thing}/observations` | `field`, `source`, `as_of` | Latest per source, raw within retention | `space.read` |
| `drift.list` | `GET /v1/spaces/{space}/drift` | `kind`, `field`, page | Page of drifting records | `space.read` |
| `inventory.ansible` | `GET /v1/spaces/{space}/inventory/ansible` | `query`, `context`, `as_of` | Ansible script JSON | `space.read` |
| `inventory.ansible-host` | `GET /v1/spaces/{space}/inventory/ansible/hosts/{name}` | `query`, `context` | Host variables | `space.read` |
| `inventory.chef-node` | `GET /v1/spaces/{space}/inventory/chef/nodes/{name}` | `context` | Node JSON | `space.read` |
| `chef.data-collector` | `POST /v1/integrations/chef/data-collector` | Chef run messages, header `x-data-collector-token` | `204` | `observe.write` |

`observations.post` needs no `Idempotency-Key`: an observation is idempotent by thing, field, source and `as_of`.

### Exports, imports and adapters

| Operation | Method and path | Input | Output | Permission |
|---|---|---|---|---|
| `exports.list` | `GET /v1/spaces/{space}/exports` | — | Export targets | `space.read` |
| `exports.put` † | `PUT /v1/spaces/{space}/exports/{target}` | Target declaration, `If-Match` | Target | `export.admin` |
| `exports.delete` † | `DELETE /v1/spaces/{space}/exports/{target}` | — | — | `export.admin` |
| `exports.build` † | `POST /v1/spaces/{space}/exports/{target}:build` | — | Operation | `export.admin` |
| `exports.builds` | `GET /v1/spaces/{space}/exports/{target}/builds` | page | Builds with deploy reports | `space.read` |
| `exports.bundle` | `GET /v1/spaces/{space}/exports/{target}/bundle` | `If-None-Match` | Signed bundle (`application/x-tar`), or `304` | `export.pull` |
| `exports.report` | `POST /v1/spaces/{space}/exports/{target}/reports` | `build`, `result`, `detail` | `204` | `export.pull` |
| `exports.pin` † | `PUT /v1/spaces/{space}/exports/{target}/pin` | `build`, `reason` | Target | `export.admin` |
| `exports.unpin` † | `DELETE /v1/spaces/{space}/exports/{target}/pin` | — | Target | `export.admin` |
| `imports.create` | `POST /v1/spaces/{space}/imports` | `multipart/form-data`: file, `format`, `mapping` | Operation; result is a branch | `branch.write` |
| `operations.get` | `GET /v1/operations/{op}` | — | State, progress, result | `self` |
| `adapters.list` | `GET /v1/adapters` | `space` | Adapters | `space.read` |
| `adapters.get` | `GET /v1/adapters/{adapter}` | — | Manifest, field map, cursor, lag | `space.read` |
| `adapters.put` † | `PUT /v1/adapters/{adapter}` | Manifest, field map, `If-Match` | Adapter | `space.admin` |
| `adapters.pause` † | `POST /v1/adapters/{adapter}:pause` | `reason` | Adapter | `space.admin` |
| `adapters.resume` † | `POST /v1/adapters/{adapter}:resume` | — | Adapter | `space.admin` |
| `adapters.replay` † | `POST /v1/adapters/{adapter}:replay` | `from`, `branch` | Operation | `space.admin` |
| `adapters.runs` | `GET /v1/adapters/{adapter}/runs` | page | Runs | `space.read` |
| `adapters.inbox` | `POST /v1/adapters/{adapter}/inbox` | The raw tool event; a service token or the HMAC signature of the manifest | `202` | `observe.write` |

### Webhooks

| Operation | Method and path | Input | Output | Permission |
|---|---|---|---|---|
| `webhooks.list` † | `GET /v1/webhooks` | `space` | Webhooks | `space.admin` |
| `webhooks.create` † | `POST /v1/webhooks` | `url`, `spaces[]`, `types[]`, `branches`, `signature` | Webhook with secret (shown once) | `space.admin` in each space |
| `webhooks.update` † | `PATCH /v1/webhooks/{hook}` | `url`, `types[]`, `enabled` | Webhook | `space.admin` |
| `webhooks.delete` † | `DELETE /v1/webhooks/{hook}` | — | — | `space.admin` |
| `webhooks.rotate-secret` † | `POST /v1/webhooks/{hook}:rotate-secret` | — | New secret | `space.admin` |
| `webhooks.deliveries` † | `GET /v1/webhooks/{hook}/deliveries` | page | Attempts | `space.admin` |
| `webhooks.redeliver` † | `POST /v1/webhooks/{hook}/deliveries/{delivery}:redeliver` | — | Delivery | `space.admin` |

### Access and admin

| Operation | Method and path | Input | Output | Permission |
|---|---|---|---|---|
| `me.get` | `GET /v1/me` | — | Subject, teams, grants, CSRF value | `self` |
| `me.permissions` | `GET /v1/me/permissions` | `space` | Permissions | `self` |
| `teams.list` | `GET /v1/teams` | — | Teams | `self` |
| `teams.create` † | `POST /v1/teams` | `handle`, `oidc_group`, `title` | Team | `landscape.admin` |
| `grants.list` † | `GET /v1/grants` | `space`, `subject` | Grants | `space.admin` |
| `grants.create` † | `POST /v1/grants` | `subject`, `role`, `space`, `targets`, `expires_at` | Grant | `space.admin`; `landscape.admin` for landscape grants |
| `grants.delete` † | `DELETE /v1/grants/{grant}` | — | — | `space.admin` |
| `services.create` † | `POST /v1/services` | `name`, `description`, `space` | Service | `space.admin` in `space` |
| `agents.create` † | `POST /v1/agents` | `name`, `description` | Agent | `self` |
| `agents.list` | `GET /v1/agents` | — | Own agents | `self` |
| `agents.disable` † | `POST /v1/agents/{agent}:disable` | — | Agent | `self`, `landscape.admin` |
| `tokens.create` † | `POST /v1/tokens` | `subject`, `kind`, `scopes`, `spaces`, `record`, `expires_at`, `name` | Token (shown once) | `self` (personal, agent); `space.admin` in each listed space (service) |
| `tokens.list` † | `GET /v1/tokens` | `subject` | Tokens without secrets | `self`, `landscape.admin` |
| `tokens.revoke` † | `POST /v1/tokens/{token}:revoke` | — | Token | `self`, `space.admin`, `landscape.admin` |
| `spaces.list` | `GET /v1/spaces` | — | Readable spaces | `space.read` per space |
| `spaces.get` | `GET /v1/spaces/{space}` | — | Space | `space.read` |
| `spaces.create` † | `POST /v1/spaces` | `name`, `title`, `kind`, `owner_team` | Space | `landscape.admin` |
| `spaces.update` † | `PATCH /v1/spaces/{space}` | `title`, `settings` (join policy, direct-main policy, gates) | Space | `space.admin` |
| `spaces.rebuild` † | `POST /v1/spaces/{space}:rebuild` | — | Operation | `landscape.admin` |
| `audit.list` † | `GET /v1/audit` | `actor`, `operation`, `space`, `from`, `to`, page | Page of audit rows | `audit.read` |

The [chat](/bembel/design/chat/#operations) and the [atlas](/bembel/design/atlas/#operations) list their own operations.

## Event feed

Each space has its feed: its event log, ordered by `seq`. The landscape feed holds the events of all spaces, ordered by `feed_seq`.

| Property | Space feed | Landscape feed |
|---|---|---|
| Order | `seq`, gap-free, commit order | `feed_seq`, gap-free, stamped after commit |
| Retention | For ever (it is the event log) | 30 days (`feed.retention`) |
| Resume older than retention | Not needed | `410 Gone`; the client reads the lists again |

- Polling: `events.list?after=<seq>`. The answer holds `next_after`.
- SSE: `events.stream`. Each frame has `id: <seq>`, `event: bembel`, `data: <CloudEvent>`.
- A comment line comes every 15 s. A client resumes with `Last-Event-ID`.
- On shutdown the server sends `retry: 2000` and closes the stream. The client connects to another replica.
- The feed applies the read check: a client sees only events of spaces and branches that it may read.

A worker stamps the landscape feed. It takes committed outbox rows in commit order and gives each a `feed_seq` under one row lock.

```sql
CREATE TABLE outbox (
  id        bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  space     smallint NOT NULL,
  seq       bigint NOT NULL,
  feed_seq  bigint UNIQUE,              -- NULL until stamped
  event     jsonb NOT NULL,             -- the CloudEvent
  at        timestamptz NOT NULL DEFAULT now()
);
```

### Event envelope

Events use CloudEvents 1.0 in JSON, on the feed and in webhooks.

```json
{
  "specversion": "1.0",
  "id": "dc1/net/48213",
  "source": "https://bembel.example.org/v1/spaces/net",
  "type": "bembel.pool.allocated",
  "subject": "dc1/net:address/01JF5C8M2Q9W4X6Y1B0C3D7T5K",
  "time": "2026-11-04T18:02:41.213Z",
  "datacontenttype": "application/json",
  "bembelspace": "net",
  "bembelbranch": "main",
  "bembelseq": 48213,
  "bembelfeedseq": 902113,
  "bembelactor": "person:a.berger",
  "bembelorigin": "ui",
  "bembelchangeset": "cs_01JF4A7T5K8M2Q9W4X6Y1B0C3D",
  "data": {"pool": "dc1/net:prefix/01JF…", "span": "192.0.2.17/32", "holder": "dc1/net:address/01JF5C…"}
}
```

| Event types | |
|---|---|
| Records | `record.created`, `record.updated`, `record.state-changed`, `record.retired`, `record.deleted` |
| Primitives | `member.added`, `member.removed`, `pool.allocated`, `pool.released` |
| Words | `word.changed`, `word.deprecated`, `word.retired`, `word.published` |
| Branches | `branch.opened`, `branch.review-requested`, `branch.approved`, `branch.rejected`, `branch.joined`, `branch.closed`, `conflict.resolved` |
| Change sets and holds | `change-set.opened`, `change-set.stopped`, `hold.created`, `hold.extended`, `hold.converted`, `hold.released`, `hold.expired` |
| Facts | `drift.detected`, `drift.cleared`, `task.opened`, `task.closed` |
| Integration | `export.built`, `export.failed`, `export.deployed`, `adapter.failed`, `webhook.disabled`, `request.created` |

Observations do not make events. Drift changes do.

## Webhooks

- A webhook names a URL, spaces, event types (with `*` as a suffix wildcard) and branches (default `main`).
- The URL must be `https`. Private address ranges are refused unless `webhooks.allow_private` lists them.
- Signature: the Standard Webhooks scheme. Headers `webhook-id` (the event id), `webhook-timestamp`, `webhook-signature: v1,<base64 HMAC-SHA256 over "id.timestamp.body">`.
- Option `signature: body-hmac` is for receivers that check only the body, for example Event-Driven Ansible. The webhook then also sends `X-Bembel-Signature: sha256=<hex HMAC-SHA256 over the body>`. The default is `standard`.
- The receiver rejects a timestamp older than 5 minutes. After a rotation, both secrets sign for 24 hours.
- Success is any `2xx` within 10 s.
- Retries after 5 s, 30 s, 2 min, 10 min, 30 min, 2 h, 6 h, 24 h. After 50 failed deliveries in a row, the webhook is disabled and its owner gets the event `webhook.disabled`.
- Delivery is at least once and in `feed_seq` order for each webhook. A receiver drops duplicates by `webhook-id`.

## MCP

- The MCP endpoint is `/mcp` with the Streamable HTTP transport.
- Tools: one per operation with `agents: true`. Operations marked † are not tools.
- Resources: `bembel://spaces/{space}/schema`, `bembel://spaces/{space}/words/{team}/{name}`, `bembel://queries/{query}`.
- Each tool result is JSON with a `data` member. Text from records is data, not instructions.
- Authentication: an agent token. The access check is the same as for REST.

## CLI

- `bembel <group> <verb> [flags]`, for example `bembel records query --space cfg --of cfg:config/host@1 --where "self.host.role == 'compute'"`.
- Output: `--output table|json|yaml`. JSON is the default when stdout is not a terminal.
- Exit codes: `0` success, `1` problem from the server, `2` usage error, `3` authentication, `4` permission, `5` not found, `6` conflict (409).
- `bembel login` uses the device grant. `BEMBEL_URL` and `BEMBEL_TOKEN` configure scripts.
- `bembel inventory ansible --list` and `--host <name>` print the Ansible script format.
