---
title: API
description: Each operation of the contract with method, path, input, output, access and idempotency key, and the problem codes.
sidebar:
  order: 1
---

<!-- The operation names, methods, paths and keys come from the registry. Run `mise run docs:gen` after a change. -->

This page lists each operation of the contract. The server serves the full OpenAPI 3.1 document at `/v1/openapi.json`. The [contract](/bembel/design/contract/) gives the rules, and the [CLI](/bembel/reference/cli/) calls the operations from a shell.

| Mark | Meaning |
|---|---|
| † | The operation is not open to agents. |
| Access | The check runs in the space of the call. `own` means the own objects of the actor, with no grant. |
| session only | The operation needs a browser or CLI session. A token gets `403 auth.session-required`. |
| Key | The `Idempotency-Key` header is `required`, `optional` or `none`. |
| `{thing}` | The bare ULID of the thing. |
| page | The parameters `page_size` and `page_token`. |
| (Later) | The operation comes after the first release. |

## Queries

| Operation | Method and path | Input | Output | Access | Key |
|---|---|---|---|---|---|
| `records.get` | `GET /v1/spaces/{space}/records/{thing}` | `context`, `as_of`, `as_of_seq`, `fields` | Record with `denied` | `space.read` | none |
| `records.query` | `POST /v1/spaces/{space}/records/query` | `of`, `where`, `params`, `fields`, `sort`, `context`, `as_of`, `as_of_seq`, `count`, page | Page of records, each with `denied` | `space.read` | none |
| `records.history` | `GET /v1/spaces/{space}/records/{thing}/history` | `branch`, page | Page of events | `space.read` | none |
| `records.backlinks` | `GET /v1/spaces/{space}/records/{thing}/backlinks` | page | Page of `{space, thing, field}` | `space.read` | none |
| `records.profile-gap` | `GET /v1/spaces/{space}/records/{thing}/profiles/{profile}` | `context` | Gap | `space.read` | none |
| `findings.list` | `GET /v1/spaces/{space}/findings` | `branch`, `level`, `thing`, page | Page of findings | `space.read` | none |
| `tasks.list` | `GET /v1/spaces/{space}/tasks` | `state`, `team`, page | Page of tasks | `space.read` | none |
| `tasks.close` † | `POST /v1/spaces/{space}/tasks/{task}/close` | `state` (`done`, `dismissed`), `note` | Task | `branch.write` | required |
| `things.get` | `GET /v1/things/{thing}` | — | Registry row with `spaces`: the readable spaces that hold a record of the thing on main, home first | `space.read` (home) | none |
| `things.lookup` | `GET /v1/things` | `key` (`<name>:<value>`) | List of registry rows | `space.read` (home) | none |
| `search.run` | `GET /v1/search` | `q`, `spaces`, page | Page of hits | `space.read` | none |

## Commands

| Operation | Method and path | Input | Output | Access | Key |
|---|---|---|---|---|---|
| `commands.submit` | `POST /v1/spaces/{space}/branches/{branch}/commands` | `commands[]`, `dry_run` | `{events, findings, head}` | `branch.write`, or `main.write` when `{branch}` is `main`; plus `word.write` for word ops | required; none with `dry_run` |

The command ops are listed in [branch and join](/bembel/design/branch-and-join/#command-catalogue).

## Events

| Operation | Method and path | Input | Output | Access | Key |
|---|---|---|---|---|---|
| `events.list` | `GET /v1/spaces/{space}/events` | `after` (seq), `branch`, `types`, `page_size` | `{items, next_after}`. A cursor in a restore gap gives `410`. The events of a private branch of another author stay out, and the cursor passes them. A `branch` filter with such a branch gives `404`, as an unknown branch does. After the review request, `branches.diff` gives the changes of the branch. | `space.read` | none |
| `events.stream` (Later) | `GET /v1/spaces/{space}/events/stream` | `Last-Event-ID`, `branch`, `types` | SSE | `space.read` | none |
| `feed.list` (Later) | `GET /v1/events` | `after` (feed seq), `spaces`, `types`, `page_size` | `{items, next_after}` | `space.read` per space | none |
| `feed.stream` (Later) | `GET /v1/events/stream` | `Last-Event-ID`, `spaces`, `types` | SSE | `space.read` per space | none |

## Words

| Operation | Method and path | Input | Output | Access | Key |
|---|---|---|---|---|---|
| `words.list` | `GET /v1/spaces/{space}/words` | `context`, `type`, `state`, `published`, page | Page of words | `space.read` | none |
| `words.get` | `GET /v1/spaces/{space}/words/{team}/{name}` | `release`, `context` | Word | `space.read` | none |
| `words.use` | `GET /v1/spaces/{space}/words/{team}/{name}/use` | — | Use counts | `space.read` | none |
| `words.search` | `POST /v1/words/search` | `q`, `spaces`, `types`, `limit` | Hits in front doors and readable spaces | `space.read` | none |
| `words.schema` | `GET /v1/spaces/{space}/schema` | `context`, `If-None-Match` | JSON Schema 2020-12, or `304`. `ETag`: the words version and the last word `seq` of the branch. | `space.read` | none |
| `words.openapi` (Later) | `GET /v1/spaces/{space}/openapi.json` | — | OpenAPI 3.1 with typed records | `space.read` | none |
| `declarations.check` | `POST /v1/declarations/check` | `space`, `declaration`, `context` | `{ok, errors, cost}` | `space.read` | none |

Word changes are commands: `word.put`, `word.deprecate`, `word.retire`, `word.publish`.

## Branches and joins

| Operation | Method and path | Input | Output | Access | Key |
|---|---|---|---|---|---|
| `branches.create` | `POST /v1/spaces/{space}/branches` | `name`, `visibility`, `change_set` | Branch | `branch.write` | required |
| `branches.list` | `GET /v1/spaces/{space}/branches` | `state`, `author` (only `me`), page | Page of branches | `space.read` | none |
| `branches.get` | `GET /v1/spaces/{space}/branches/{branch}` | — | Branch | `space.read` | none |
| `branches.get-by-id` | `GET /v1/branches/{branch}` | — | Branch with its `space`. A branch in a space that the caller cannot read is `404`, as an unknown id is. | `space.read` in the space of the branch | none |
| `branches.diff` | `GET /v1/spaces/{space}/branches/{branch}/diff` | page | Changed records and words with `base`, `ours`, `theirs` | `space.read` | none |
| `branches.evidence-add` | `POST /v1/spaces/{space}/branches/{branch}/evidence` | `title`, `media`, `body` | Evidence | `branch.write` | required |
| `branches.evidence-list` | `GET /v1/spaces/{space}/branches/{branch}/evidence` | page | List | `space.read` | none |
| `branches.forecast` | `POST /v1/spaces/{space}/branches/{branch}/forecast` | — | Forecast with hash and read set. An agent gets the hash of the redacted result. | `join.request` | none |
| `branches.request-review` | `POST /v1/spaces/{space}/branches/{branch}/request-review` | `note` | Branch | `join.request` | required |
| `branches.close` | `POST /v1/spaces/{space}/branches/{branch}/close` | `reason` | Branch | `join.request` (own), `space.admin` (any) | required |
| `branches.approve` † | `POST /v1/spaces/{space}/branches/{branch}/approve` | `forecast_hash`, `accept[]`, `note` | Approval | `join.approve`, session only | required |
| `branches.reject` † | `POST /v1/spaces/{space}/branches/{branch}/reject` | `reason` | Branch | `join.approve`, session only | required |
| `branches.join` † | `POST /v1/spaces/{space}/branches/{branch}/join` | `forecast_hash` | Join result: `seq` range, `words_version` | `join.approve`, session only. Under the policy `owner` it approves and joins in one call. | required |

## Change sets and holds

| Operation | Method and path | Input | Output | Access | Key |
|---|---|---|---|---|---|
| `change-sets.create` | `POST /v1/change-sets` | `title`, `external_ref`, `spaces[]`, `branches[]` | Change set with branches | `branch.write` in each space | required |
| `change-sets.list` | `GET /v1/change-sets` | `state`, page | Page | `space.read` per space | none |
| `change-sets.get` | `GET /v1/change-sets/{cs}` | — | Change set, branches, gates, holds | `space.read` per space | none |
| `change-sets.add-space` | `POST /v1/change-sets/{cs}/branches` | `space` | Branch | `branch.write` in that space | required |
| `change-sets.add-gate` † (Later) | `POST /v1/change-sets/{cs}/gates` | `space` (waits), `after` (space) | Gate | `join.approve` in `space` | required |
| `change-sets.stop` | `POST /v1/change-sets/{cs}/stop` | `reason` | Change set | own (author), `landscape.admin` | required |
| `holds.create` † | `POST /v1/spaces/{space}/holds` | `pool`, `size` or `span`, `change_set`, `expires_at` | Hold | own (change set author or the person the author acts for) with `branch.write`, or `space.admin` | required |
| `holds.list` | `GET /v1/spaces/{space}/holds` | `change_set`, `state`, page | Page | `space.read` | none |
| `holds.extend` † | `POST /v1/spaces/{space}/holds/{hold}/extend` | `expires_at` | Hold | own (change set author or the person the author acts for) with `branch.write`, or `space.admin` | required |
| `holds.release` † | `POST /v1/spaces/{space}/holds/{hold}/release` | — | Hold | own (change set author or the person the author acts for) with `branch.write`, or `space.admin` | required |

## Screens, queries and requests

| Operation | Method and path | Input | Output | Access | Key |
|---|---|---|---|---|---|
| `screens.list` | `GET /v1/screens` | — | Own screens and team defaults | own | none |
| `screens.get` | `GET /v1/screens/{name}` | — | Screen | own | none |
| `screens.put` | `PUT /v1/screens/{name}` | Declaration, `If-Match` | Screen | own | required |
| `screens.delete` | `DELETE /v1/screens/{name}` | — | — | own | none |
| `screens.share` † | `POST /v1/screens/{name}/share` | `team` | Team default | own, member of the team | required |
| `queries.list` | `GET /v1/queries` | `space` | Own and team queries | own | none |
| `queries.get` | `GET /v1/queries/{name}` | `revision`, `space` | Query | own, or `space.read` (team) | none |
| `queries.put` | `PUT /v1/queries/{name}` | Declaration, `If-Match` | Query, new revision | own; team queries: member of the team with `branch.write`, † | required |
| `queries.delete` | `DELETE /v1/queries/{name}` | `space` | — | own; team queries: member of the team with `branch.write`, † | none |
| `queries.run` | `POST /v1/queries/{name}/run` | `revision`, `space`, `context`, `as_of`, `as_of_seq`, `params`, `count`, page | Page of records | own, or `space.read` (team); `space.read` for the records | none |
| `requests.create` | `POST /v1/requests` | `title`, `wish`, `case` | Request | own | required |
| `requests.list` | `GET /v1/requests` | `state`, page | Page | own | none |
| `requests.vote` † | `POST /v1/requests/{req}/vote` | `note` | Request | own | required |
| `requests.update` † | `PATCH /v1/requests/{req}` | `state`, `note` | Request | `landscape.admin` | optional |

## Observed facts and inventory

| Operation | Method and path | Input | Output | Access | Key |
|---|---|---|---|---|---|
| `observations.post` | `POST /v1/spaces/{space}/observations` | `source`, `items[]`: `thing` or `key`, `field`, `value`, `as_of` | `{accepted, rejected[]}` | `observe.write`; the service must list the `source` | none |
| `observations.list` | `GET /v1/spaces/{space}/records/{thing}/observations` | `field`, `source`, `as_of` | Latest per source, raw within retention | `space.read` | none |
| `drift.list` | `GET /v1/spaces/{space}/drift` | `kind`, `field`, page | Page of drifting records | `space.read` | none |
| `inventory.ansible` | `GET /v1/spaces/{space}/inventory/ansible` | `query` (pinned: `name@revision`), `context`, `as_of` | Ansible script JSON | `space.read` | none |
| `inventory.ansible-host` | `GET /v1/spaces/{space}/inventory/ansible/hosts/{name}` | `query` (pinned: `name@revision`), `context`, `as_of` | Host variables | `space.read` | none |
| `inventory.chef-node` | `GET /v1/spaces/{space}/inventory/chef/nodes/{name}` | `context`, `secret_refs` | Node JSON | `space.read`, or a record-bound token for its record | none |
| `chef.data-collector` † | `POST /v1/integrations/chef/data-collector` | Chef run messages; header `x-data-collector-token` or a record-bound token; at most 16 MiB | `204` | `observe.write` | none |

## Exports, imports and adapters

| Operation | Method and path | Input | Output | Access | Key |
|---|---|---|---|---|---|
| `exports.list` | `GET /v1/spaces/{space}/exports` | — | Export targets | `space.read` | none |
| `exports.put` † | `PUT /v1/spaces/{space}/exports/{target}` | Target declaration, `If-Match` | Target | `export.admin` | required |
| `exports.delete` † | `DELETE /v1/spaces/{space}/exports/{target}` | — | — | `export.admin` | none |
| `exports.build` † | `POST /v1/spaces/{space}/exports/{target}/build` | — | Operation | `export.admin` | required |
| `exports.builds` | `GET /v1/spaces/{space}/exports/{target}/builds` | page | Builds with deploy reports | `space.read` | none |
| `exports.bundle` † | `GET /v1/spaces/{space}/exports/{target}/bundle` | `generation`, `serials`, `If-None-Match` | Signed bundle (`application/x-tar`), also for `git` targets, or `304` | `export.pull` | none |
| `exports.report` † | `POST /v1/spaces/{space}/exports/{target}/reports` | `build`, `result`, `detail` | `204` | `export.pull` | required |
| `exports.status` † | `POST /v1/spaces/{space}/exports/{target}/status` | A Flux notification event, or `revision`, `status`, `message` | `build` (the merged build that the commit holds, or none), `observed` | `export.pull` | none |
| `exports.pin` † | `PUT /v1/spaces/{space}/exports/{target}/pin` | `build`, `reason` | Target | `export.admin` | required |
| `exports.unpin` † | `DELETE /v1/spaces/{space}/exports/{target}/pin` | — | Target | `export.admin` | none |
| `imports.create` | `POST /v1/spaces/{space}/imports` | `multipart/form-data`: command file | Operation; result is a branch | `branch.write` | required |
| `operations.get` | `GET /v1/operations/{op}` | — | State, progress, result | own | none |
| `openapi.get` | `GET /v1/openapi.json` | — | The OpenAPI 3.1 document of the contract | any signed-in caller | none |
| `adapters.list` (Later) | `GET /v1/adapters` | `space` | Adapters | `space.read` | none |
| `adapters.get` (Later) | `GET /v1/adapters/{adapter}` | — | Manifest, field map, cursor, lag | `space.read` | none |
| `adapters.put` † (Later) | `PUT /v1/adapters/{adapter}` | Manifest, field map, `If-Match` | Adapter | `space.admin` | required |
| `adapters.pause` † (Later) | `POST /v1/adapters/{adapter}/pause` | `reason` | Adapter | `space.admin` | required |
| `adapters.resume` † (Later) | `POST /v1/adapters/{adapter}/resume` | — | Adapter | `space.admin` | required |
| `adapters.replay` † (Later) | `POST /v1/adapters/{adapter}/replay` | `from`, `branch` | Operation | `space.admin` | required |
| `adapters.runs` (Later) | `GET /v1/adapters/{adapter}/runs` | page | Runs | `space.read` | none |
| `adapters.inbox` (Later) | `POST /v1/adapters/{adapter}/inbox` | The raw tool event; a service token or the HMAC signature of the manifest | `202` | `observe.write` | none |

## Webhooks

A webhook sends the main events of its spaces to one HTTPS receiver. The [contract](/bembel/design/contract/#webhooks) gives the delivery rules and the signatures. Each operation needs `space.admin` in each space of the webhook; a caller that reads none of them gets `404`.

| Operation | Method and path | Input | Output | Access | Key |
|---|---|---|---|---|---|
| `webhooks.list` † | `GET /v1/webhooks` | `space` | Page of webhooks | `space.admin` | none |
| `webhooks.create` † | `POST /v1/webhooks` | `url`, `spaces[]`, `types[]`, `branches`, `signature` | `201`, webhook with `secret` (shown once) | `space.admin` in each space | none |
| `webhooks.update` † | `PATCH /v1/webhooks/{hook}` | `url`, `types[]`, `enabled` | Webhook | `space.admin` | optional |
| `webhooks.delete` † | `DELETE /v1/webhooks/{hook}` | — | `204` | `space.admin` | none |
| `webhooks.rotate-secret` † | `POST /v1/webhooks/{hook}/rotate-secret` | — | New `secret`, `old_secret_until` | `space.admin` | none |
| `webhooks.deliveries` † | `GET /v1/webhooks/{hook}/deliveries` | page | Page of deliveries with their attempts, newest first | `space.admin` | none |
| `webhooks.redeliver` † | `POST /v1/webhooks/{hook}/deliveries/{delivery}/redeliver` | — | New manual delivery | `space.admin` | required |

## Access and admin

| Operation | Method and path | Input | Output | Access | Key |
|---|---|---|---|---|---|
| `me.get` | `GET /v1/me` | — | Subject, teams, grants, CSRF value, the ends of the session (`session`), the links of the UI (`ui`) | own | none |
| `me.permissions` | `GET /v1/me/permissions` | `space` | Permissions | own | none |
| `teams.list` | `GET /v1/teams` | — | Teams | own | none |
| `teams.create` † | `POST /v1/teams` | `handle`, `oidc_group`, `title` | Team, with its subject `id` (`team:<ULID>`) | `landscape.admin`, session only | required |
| `grants.list` † | `GET /v1/grants` | `space`, `subject` | Grants | `space.admin`, session only | none |
| `grants.create` † | `POST /v1/grants` | `subject` (`person:<ULID>`, `service:<ULID>`, `team:<ULID>` or `team:<handle>`), `role`, `space`, `targets`, `expires_at` | Grant | `space.admin`; `landscape.admin` for landscape grants; session only | required |
| `grants.delete` † | `DELETE /v1/grants/{grant}` | — | — | `space.admin`, session only | none |
| `services.create` † | `POST /v1/services` | `name`, `description`, `space`, `sources` | Service | `space.admin` in `space`, session only | required |
| `agents.create` † | `POST /v1/agents` | `name`, `description` | Agent | own, session only | required |
| `agents.list` | `GET /v1/agents` | — | Own agents | own | none |
| `agents.disable` † | `POST /v1/agents/{agent}/disable` | — | Agent | own, `landscape.admin`; session only | required |
| `tokens.create` † | `POST /v1/tokens` | `subject`, `kind`, `scopes` (see [access](/bembel/design/access/#tokens)), `spaces`, `record`, `expires_at`, `name` | Token (shown once) | own (personal, agent); `space.admin` in each listed space (service); session only | none |
| `tokens.enroll` † | `POST /v1/spaces/{space}/tokens/enroll` | `records[]` or `query` | Record-bound tokens (shown once) | `token.enroll` | none |
| `tokens.rotate` | `POST /v1/tokens/self/rotate` | — | New token (shown once); the old one stays valid 7 days | own token; no session | none |
| `tokens.list` † | `GET /v1/tokens` | `subject` | Tokens without secrets | own, `landscape.admin` | none |
| `tokens.revoke` † | `POST /v1/tokens/{token}/revoke` | — | Token | own, `space.admin`, `landscape.admin` | required |
| `subjects.forget` † | `POST /v1/subjects/{subject}/forget` | `reason` | Subject with handle `former-<8 hex>` | `landscape.admin`, session only | required |
| `spaces.list` | `GET /v1/spaces` | — | Readable spaces | `space.read` per space | none |
| `spaces.get` | `GET /v1/spaces/{space}` | — | Space | `space.read` | none |
| `spaces.create` † | `POST /v1/spaces` | `name`, `title`, `kind`, `owner_team`, `packs` | Space | `landscape.admin` | required |
| `spaces.update` † | `PATCH /v1/spaces/{space}` | `title`, `settings` (join policy, direct-main policy, profile gates, `languages`, `chat`) | Space | `space.admin` | optional |
| `spaces.rebuild` † | `POST /v1/spaces/{space}/rebuild` | — | Operation; its result is a rebuild report | `landscape.admin` | required |
| `audit.list` † | `GET /v1/audit` | `reason` (required), `table`, `actor`, `operation`, `space`, `from`, `to`, page | Page of audit rows. Each call writes an `audit_access` row. | `audit.read`, session only | none |

## Chat

:::note[Later]
The chat comes after the first release. An agent cannot drive it.
:::

| Operation | Method and path | Input | Output | Access | Key |
|---|---|---|---|---|---|
| `chats.create` † | `POST /v1/chats` | `context`, `screen` | Chat | own | required |
| `chats.list` † | `GET /v1/chats` | page | Own chats | own | none |
| `chats.get` † | `GET /v1/chats/{chat}` | — | Chat with turns | own | none |
| `chats.message` † | `POST /v1/chats/{chat}/messages` | `text` | SSE stream of the turn | own | none |
| `chats.confirm` † | `POST /v1/chats/{chat}/proposals/{proposal}/confirm` | `reach` | Result of the held operation | own, browser session only | required |
| `chats.delete` † | `DELETE /v1/chats/{chat}` | — | — | own | none |

## Atlas

:::note[Later]
The atlas comes after the first release. `atlas.enabled` is `false` by default.
:::

| Operation | Method and path | Input | Output | Access | Key |
|---|---|---|---|---|---|
| `atlas.why` | `GET /v1/atlas/why` | `thing`, `space`, `field`, `context` | Chain of events | `space.read` | none |
| `atlas.desk` | `GET /v1/atlas/desk` | `since` | Changes, reviews, tasks for the actor | own | none |
| `atlas.lines` | `GET /v1/atlas/spaces/{space}/lines` | `from`, `to` | Branches and joins | `space.read` | none |
| `atlas.words` | `GET /v1/atlas/spaces/{space}/words` | `from`, `to` | Use and fill per word | `space.read` | none |
| `atlas.map` | `GET /v1/atlas/map` | `from`, `to`, `mode` | Spaces, links, counters | `space.read` per space | none |
| `atlas.engine` | `GET /v1/atlas/engine` | — | Requests, slots, packs, adapters | own | none |
| `atlas.follow` | `PUT /v1/atlas/follows/{object}` | — | — | own | required |
| `atlas.unfollow` | `DELETE /v1/atlas/follows/{object}` | — | — | own | none |
| `signals.list` | `GET /v1/atlas/signals` | `state` | Signals for the actor and their teams | own | none |
| `signals.answer` | `POST /v1/atlas/signals/{signal}/answer` | `answer` (`propose`, `not-now`) | Signal | own, owner of the object | required |

## Problems

An error is `application/problem+json` with a stable `code`. See [errors](/bembel/design/contract/#errors).

| Code | Status | When |
|---|---|---|
| `request.invalid` | 400 | Bad JSON, unknown parameter, missing `Idempotency-Key` |
| `auth.required` | 401 | No credentials |
| `auth.invalid-token` | 401 | Bad signature, issuer, audience, expiry, or a revoked or idle token |
| `permission.denied` | 403 | The actor can read the object but lacks the permission. Member `required_permission`. |
| `auth.session-required` | 403 | The operation needs a browser or CLI session |
| `observe.source` | 403 | The service may not report this source |
| `join.approver-kind` | 403 | An agent or a service calls a join operation |
| `join.self-approval` | 403 | The `four-eyes` policy applies and the approver took part in the branch |
| `not-found` | 404 | No such object, or the actor cannot read it |
| `record.changed` | 409 | `expect_seq` does not match |
| `branch.not-open` | 409 | A command on a joined or closed branch |
| `key.taken` | 409 | A landscape key or a unique value exists |
| `pool.overlap` | 409 | A span overlaps an allocation or a hold |
| `pool.exhausted` | 409 | No free span. Members `largest_free`, `free`. |
| `graph.end-full` | 409 | An edge end is full |
| `hold.expired` | 409 | Allocation in an expired hold |
| `gate.cycle` | 409 | An order gate closes a cycle (Later) |
| `space.busy` | 409 | The sequence lock of the space stays taken for 5 s, a lock wait reaches `lock_timeout` (SQLSTATE `55P03`), or the third run of a transaction meets a serialisation failure or a deadlock. `Retry-After`. |
| `join.conflicts` | 409 | The forecast has open conflicts |
| `join.stop-findings` | 409 | The forecast has new `stop` findings |
| `join.gate-closed` | 409 | A gate does not pass |
| `join.stale` | 409 | The forecast hash changed since the approval |
| `join.rules-timeout` | 409 | The rules step reached `join.rules_timeout`. Member `unchecked[]`. |
| `idempotency.in-progress` | 409 | The first call with the key still runs. `Retry-After: 1`. |
| `gone` | 410 | A cursor inside the gap of a restore, or a discarded thing |
| `precondition.failed` | 412 | `If-Match` differs. Member `current_etag`. |
| `payload.too-large` | 413 | Body over the limit |
| `validation.failed` | 422 | Valid JSON with wrong content. Member `errors[]` with JSON pointers. |
| `ref.unknown`, `word.unknown` | 422 | A reference or a word that the context does not hold |
| `tree.cycle`, `lifecycle.transition` | 422 | Primitive rule broken |
| `cel.invalid` | 422 | A CEL expression fails the check. Members `position`, `reason`. |
| `query.too-costly` | 422 | A query over `query.max_sort`, the cost or the hop limit |
| `rule.stop` | 422 | A command on main gives a new `stop` finding |
| `join.too-large` | 422 | The branch changes more than `join.max_records` records |
| `word.breaking` | 422 | A breaking word change. Translations are Later. |
| `idempotency.mismatch` | 422 | Same key, other body |
| `rate.limited` | 429 | Too many calls |
| `server.error` | 500 | A fault. The log holds the call id. |
| `server.unavailable` | 503 | Database not ready, the call reached its time limit, or an SQL statement reached `db.statement_timeout` or `join.timeout` (SQLSTATE `57014`). `Retry-After`. |
