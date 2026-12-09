---
title: Access
description: OIDC login, authenticators, tokens, node tokens, agents, roles per space, grants, scopes, default deny, the audit log and personal data.
sidebar:
  order: 9
---

Every client passes one access check in the engine: the web UI, the CLI, MCP, the chat, adapters and plugins. Nothing is allowed without a grant that matches. Bembel stores no password; accounts stay in the OIDC provider.

## Subjects

| Kind | Who | Authenticates with | Handle form |
|---|---|---|---|
| `person` | A human in the OIDC provider | OIDC session, device grant, personal token | `person:<handle>` |
| `team` | An OIDC group known to Bembel | — (persons inherit team grants) | `team:<handle>` |
| `service` | An adapter, a plugin, a CI job, a puller, a provisioning pipeline | Service token, or a JWT of a trusted issuer | `service:<name>` |
| `agent` | A program that acts for one person: an external AI agent, the chat | Agent token | `agent:<person>/<name>` |
| `system` | A built-in worker | — (fixed rights) | `system:<worker>` |

- A person gets their handle from the claim `preferred_username` and their teams from the groups claim (`auth.groups_claim`). The person record keeps the groups and teams of the last login. A session refresh reads them again, at most every 5 minutes.
- A new team (`teams.create` or `bembel admin bootstrap`) takes its members at once from the kept groups. A person who logged in before the team exists needs no new login.
- Keycloak is the reference provider in tests. Any OIDC provider with a groups claim works.
- Events, history and audit rows store the subject id, for example `person:01JF5D2K8M7N6P5Q4R3S2T1V0W`. Names resolve at read time.

## Login

| Client | Flow | Result |
|---|---|---|
| Browser | Authorization code with PKCE. The server is a confidential client and the backend of the UI. | Cookie `bembel_session`: `HttpOnly`, `Secure`, `SameSite=Lax`. The tokens stay on the server, encrypted with AES-256-GCM. |
| CLI | Device authorization grant (RFC 8628) with PKCE. `bembel login` starts it through the server; the server is the confidential client. | A CLI session. The CLI keeps only the session secret, in `session.json` in its configuration directory, file mode `0600`. The tokens stay on the server. The session has the scopes of a browser session. |

- A browser write call needs the header `X-Bembel-Csrf` with the value from `me.get`. The server also checks `Origin`.
- A session ends after 8 hours idle or 24 hours in total. Logout deletes the session and calls the end-session endpoint of the provider.
- JWT checks: signature with the JWKS of the issuer, `iss`, `aud`, `exp`, `nbf`, algorithms `RS256`, `ES256`, `EdDSA`, clock skew 30 s. An unknown `kid` refreshes the JWKS, at most once per minute.
- A trusted issuer maps `sub` values to service subjects by a pattern in the configuration. Each issuer is a separate trust.

## Authenticators

| Authenticator | Paths | Subject |
|---|---|---|
| Cookie `bembel_session`, with `X-Bembel-Csrf` on writes | UI paths, `/v1` | Person |
| `Bearer bmb_pat_…` or `bmb_svc_…` | `/v1` | Person, service |
| `Bearer bmb_agt_…` | `/v1`, `/mcp` | Agent |
| `Bearer` JWT of a trusted issuer (Kubernetes service account, CI job) | `/v1` | Service |
| `x-data-collector-token`, same hash lookup as a service token | Only `/v1/integrations/chef/data-collector` | Service, record-bound token |

- Anonymous paths: `/livez`, `/readyz`, `/auth/login`, `/auth/callback`, `POST /auth/login/device` and `POST /auth/login/device/token` (the device login of `bembel login`), and the UI files (`/`, `/assets/*`). `POST /auth/logout` needs a session.
- The metrics port `:9090` is not in the Ingress. Only Prometheus reaches it.

## Tokens

| Kind | Prefix | Holder | Longest life | Allowed scopes |
|---|---|---|---|---|
| Personal | `bmb_pat_` | A person | 90 days | `read`, `write` |
| Service | `bmb_svc_` | A service | 365 days | `read`, `write`, `observe`, `main`, `pull`, `enroll` |
| Agent | `bmb_agt_` | An agent, for its person | 30 days | `read`, `write` |

- A token is 32 random bytes in base32 after the prefix. The database stores only its SHA-256 hash. The server shows the token one time.
- A token can name a list of spaces. It works only there.
- A service token can name one `record`. It is then a record-bound token; see [node tokens](#node-tokens).
- A personal or agent token stops when its person has not logged in through OIDC for `auth.person_token_max_idle` (default 30 days), or when an admin disables the person.
- Revocation works at once: each call looks up the hash.
- `join.approve` and the `admin` scope work only through a browser or CLI session. No token carries them.

### Node tokens

- A provisioning pipeline holds the token of a service with the role `enroller` in `cfg`.
- `tokens.enroll` makes one record-bound token for each host in state `provisioning`, `active` or `maintenance`. The token has the scopes `read` and `observe`.
- A record-bound token calls only `inventory.chef-node`, `chef.data-collector` and `tokens.rotate`, each for its own record. Every other operation answers `403 permission.denied`.
- The server builds the node JSON with the read grants of the service of the token. That service needs `viewer` in `cfg`, `net` and `phy`.
- `tokens.rotate` gives a new token. The old token stays valid for 7 days. The Ohai plugin rotates when less than 30 days remain.
- A record-bound token works while its record on main is in state `provisioning`, `active` or `maintenance`. A host in maintenance still runs Ansible or Cinc and reports facts, so it keeps its token.
- The authenticator reads the state of the record on main for each call. `tokens.create` with a `record` and `tokens.enroll` refuse a record in another state.
- A command on main or a join that moves the record to another state revokes its tokens in the same transaction. The end of the thing (`retired`, `discarded`, `merged`) revokes them too.
- `tokens.create`, `tokens.enroll` and `tokens.rotate` read the thing and its record on main with a share lock. A write that changes the state waits for them and then revokes the new token. `tokens.rotate` refuses a token that a revoke ended while the call waited.
- Rate limits count for each record-bound token.
- Each service has a `sources` list. `observations.post` refuses other sources with `403 observe.source`.

## Agents that act for a person

- A person creates an agent identity with `agents.create`. The agent acts only for that person.
- An agent has no grants. Its permissions are the permissions of its person (own and team grants), cut to the token scopes and spaces, minus the forbidden list.
- Forbidden for agents: `join.approve`, `main.write`, `space.admin`, `export.admin`, `landscape.admin`, `audit.read`, `token.enroll`.
- An agent reads the `private` branches that its person reads; see [who reads](/bembel/design/branch-and-join/#branches).
- An agent changes state only on branches that it opened, and on the screens and saved queries of its person with reach `me`. Change set holds, `tasks.close`, `screens.share`, team queries and `requests.vote` are not open to agents (†).
- An agent stops a change set that it opened only when the set has no active hold and no open branch of another author. A stop closes these branches and releases these holds, so the person does it. Else the stop answers `403 permission.denied`.
- A branch of an agent records the agent as author and the person in `acts_for`. Each event and audit row records the actor and the person it acts for.
- Every answer to an agent replaces `sensitive` and `secret-ref` values with `"[redacted]"`. The CEL checker refuses agent expressions that name them.
- On a branch a field counts as `sensitive` when main or the branch marks it; the stricter word wins. A word change that drops `sensitive` is breaking, so no branch can drop it.
- The same holds for events in `events.list` and `records.history`: an event of a branch takes the words of main and of its branch, an event of main the words of main.
- Finding messages reach an agent in `findings.list`, command answers, forecasts (new findings and gate gaps), `records.profile-gap` and the reports of export builds. The rule, the level and the code stay. The message follows this rule:

  | Message | An agent gets |
  |---|---|
  | An evaluation error (`rule.error`, an error in a gap) | The rule key and `[redacted]` for the error text. An error can quote a value of each record that the rule reads, and the engine does not know these records. |
  | Another message of a record with a `sensitive` or `secret-ref` value | `[redacted]` for the whole message. A replacement inside the text would tell whether a text of the agent equals a hidden value. |
  | Another message | The message. Placeholders never show a `sensitive` or `secret-ref` value. |

- The report of an export build goes to each reader of the space: agents read it through `exports.builds` and through the operation of `exports.build` of their person. So the reason of a record that fails the export gate follows the rule above for all readers. `records.profile-gap` gives a person the full gap.
- The forecast hash covers the real result, so it would let an agent test guesses of hidden values. A forecast answer to an agent carries the hash of the redacted result, which binds to no approval. The event feed shows an agent `[redacted]` for `forecast_hash`.
- The person or an admin can disable an agent. This revokes all its tokens at once.
- An MCP client uses an agent token; see [MCP](/bembel/design/contract/#mcp).

## Permissions

| Permission | Allows | Granted to |
|---|---|---|
| `space.read` | Read records, words, events, branches with `space` visibility, holds, findings, observed values, saved team queries | All roles |
| `branch.write` | Open branches; open change sets and add the space to them; run data commands on branches (see [who writes](/bembel/design/branch-and-join/#branches)); resolve conflicts; add evidence; close tasks | `editor`, `owner` |
| `word.write` | Run word commands on branches | `editor`, `owner` |
| `join.request` | Run forecasts; request a review; close own branches | `editor`, `owner` |
| `join.approve` | Approve, reject and join branches. Persons only. | `owner` |
| `export.admin` | Manage export targets; build and pin bundles | `owner` |
| `space.admin` | Space settings, holds of any change set, grants in the space, services and service tokens for the space; later adapters and webhooks | `owner` |
| `main.write` | Commands directly on main, where the direct-main policy allows. Services only. | `writer` |
| `observe.write` | Post observations | `observer`, `writer` |
| `export.pull` | Pull the bundle of a named export target and post its deployment report | `puller` |
| `token.enroll` | Make record-bound tokens for hosts of the space | `enroller` |
| `landscape.admin` | Create spaces, manage teams, landscape grants, instance settings | `admin` |
| `audit.read` | Read the audit log | `admin` |

Every person may manage their own screens, saved queries, personal tokens, agents and chats, and stop the change sets that they opened. These need no grant; in the registry, their access is `Own`.

The author of a change set also manages its holds, in each space where the author has `branch.write`. A token of the author stops a change set only with the scope `write` and, when it names spaces, with each space of the set.

## Roles

| Role | Granted on | Permissions |
|---|---|---|
| `viewer` | A space | `space.read` |
| `editor` | A space | `viewer` + `branch.write`, `word.write`, `join.request` |
| `owner` | A space | `editor` + `join.approve`, `export.admin`, `space.admin` |
| `admin` | The landscape | `owner` in every space + `landscape.admin`, `audit.read` |
| `observer` | A space | `space.read`, `observe.write` |
| `writer` | A space | `space.read`, `observe.write`, `main.write` |
| `puller` | A space | `export.pull`, for the targets that the grant names |
| `enroller` | A space | `token.enroll` |

- The owner team of a space always holds `owner` in it. The engine refuses to remove this grant.
- `observer`, `writer`, `puller` and `enroller` are service roles. A grant of a service role to a person or a team has no effect.

## Grants

| Field | Rule |
|---|---|
| `subject` | A person, a team or a service. Agents have no grants. |
| `role` | One role of the table above. |
| `space` | A space name, or `null` for the landscape (only `admin` and `viewer`). |
| `targets` | For `puller`: the export targets. |
| `expires_at` | Optional. |

- A holder of `space.admin` grants `viewer`, `editor` and `owner` to persons and teams, and `observer`, `puller` and `enroller` to services of the space. `writer` also needs the service in the direct-main policy of the space. `landscape.admin` grants anywhere.
- A service token gets only the scopes that the grants of its service allow.
- The first admin team comes from `bembel admin bootstrap --team <handle> --oidc-group <group>`. It creates the team, grants `admin`, and makes the team the owner of the space `landscape`. It needs direct database access and runs once.

## Scopes

| Scope | Permissions it allows |
|---|---|
| `read` | `space.read` |
| `write` | `branch.write`, `word.write`, `join.request` |
| `observe` | `observe.write` |
| `main` | `main.write` |
| `pull` | `export.pull` |
| `enroll` | `token.enroll` |
| `join` | `join.approve`. Sessions only. |
| `admin` | `space.admin`, `export.admin`, `landscape.admin`, `audit.read`. Sessions only. |

A browser or CLI session has all scopes. A token has only the scopes it names. The default scope of a new token is `read`.

## Evaluation

1. Before each operation, authentication gives the subject. A disabled subject gets `401`.
2. The operation registry gives the required permission and the space of the call.
3. The engine collects the roles for that space and for the landscape: from the grants of the subject; for a person also from the grants of their teams; for an agent from the grants of its person and their teams.
4. It keeps only the permissions that the token scopes allow.
5. For an agent, it removes the forbidden permissions.
6. It applies the subject kind rules: `join.approve` only for persons, `main.write` only for services.
7. For a command on a branch, the actor must be a writer of that branch; see [who writes](/bembel/design/branch-and-join/#branches).
8. The call is allowed only when the required permission remains. This is default deny.

| Case | Answer |
|---|---|
| No credentials on a protected path | `401 auth.required` |
| The actor cannot read the space or the object | `404 not-found` |
| The actor can read it but lacks the permission | `403 permission.denied` with `required_permission` |
| An agent or a service calls a join operation | `403 join.approver-kind` |

- A query across spaces leaves out spaces that the actor cannot read. The record answer lists such paths in `denied`; a screen shows "no access" for them.
- The engine caches the grants of a subject for 30 seconds. A grant change clears the cache of that subject on all replicas through `LISTEN/NOTIFY`.

## Audit log

| Table | Holds | Retention |
|---|---|---|
| `audit` | Each command batch, join, review, grant, token, agent, setting and export build | `audit.retention`, 365 days |
| `audit_access` | Logins, logouts, denied calls of authenticated subjects, `audit.list` calls; later chat turns | `audit.access_retention`, 90 days |

- Neither table records reads of records, words or screens, or the text of chat messages. A `401` answer counts in a metric, not in a table.
- Both tables are append-only for the runtime role and partitioned by month. The reaper drops old partitions through a function of the owner role; see [database roles](/bembel/design/operations/#cloudnativepg-cluster).
- `audit.list` needs `audit.read` and a `reason`. Each call writes an `audit_access` row. An optional sink sends each row as a JSON line to a SIEM.

## Personal data

| Store | Personal data | Purpose | Retention |
|---|---|---|---|
| Event log, history | Subject id of each change | Who changed what | Kept; `subjects.forget` pseudonymises |
| `audit` | Subject id, operation, target | Accountability | 365 days |
| `audit_access` | Logins, logouts, denied calls, audit reads | Security | 90 days |
| Subjects, teams, tokens, sessions | Handle, OIDC `sub`, groups, last login | Login and access | Until `subjects.forget` |
| Outbox | Events for workers | Export builds | 7 days after processing |
| Observations | Facts of hosts, source | Drift | Raw rows 30 days |
| Chat turns (Later) | Prompts and answers | Chat | `chat.retention` |
| Atlas (Later) | Counts, no person id | Design feedback | Rebuilt from the event logs |
| Logs | Subject only on 401, 403, 429 and 5xx | Operations | At most 14 days |
| Backups | All of the above | Restore | 30 days |

- `subjects.forget` (`landscape.admin`) pseudonymises a person; see [data model](/bembel/design/data-model/#erasure).
- `branches.list` filters by author only with `me`.
- Before go-live, the operator agrees this table, the retention settings and `atlas.enabled` with the staff representatives and the data protection officer.

## Tables

```sql
CREATE TABLE subject (
  id           uuid PRIMARY KEY,
  kind         text NOT NULL CHECK (kind IN ('person', 'team', 'service', 'agent', 'system')),
  handle       text NOT NULL,            -- former-<8 hex> after subjects.forget
  issuer       text,                     -- persons and federated services
  external_id  text,                     -- OIDC sub
  acts_for     uuid REFERENCES subject,  -- agents only
  disabled     boolean NOT NULL DEFAULT false,
  last_login   timestamptz,
  UNIQUE (kind, handle),
  UNIQUE (issuer, external_id),
  CHECK ((kind = 'agent') = (acts_for IS NOT NULL))
);

CREATE TABLE grant_row (
  id          uuid PRIMARY KEY,
  subject     uuid NOT NULL REFERENCES subject,
  role        text NOT NULL CHECK (role IN ('viewer', 'editor', 'owner', 'admin', 'observer', 'writer', 'puller', 'enroller')),
  space       smallint REFERENCES space,  -- NULL: landscape
  targets     text[],
  expires_at  timestamptz,
  created_by  uuid NOT NULL,
  created_at  timestamptz NOT NULL DEFAULT now(),
  UNIQUE NULLS NOT DISTINCT (subject, role, space)
);

CREATE TABLE token (
  id            uuid PRIMARY KEY,
  subject       uuid NOT NULL REFERENCES subject,
  kind          text NOT NULL CHECK (kind IN ('personal', 'service', 'agent')),
  hash          bytea NOT NULL UNIQUE,
  scopes        text[] NOT NULL,
  spaces        smallint[],
  record        text,                    -- one thing id, or NULL
  expires_at    timestamptz NOT NULL,
  last_used_at  timestamptz,
  revoked_at    timestamptz
);

CREATE TABLE audit (
  id          bigint GENERATED ALWAYS AS IDENTITY,
  at          timestamptz NOT NULL DEFAULT clock_timestamp(),  -- commands and joins set space.last_at
  actor       uuid NOT NULL,
  acts_for    uuid,
  origin      text NOT NULL,
  operation   text NOT NULL,             -- registry name, for example branches.join
  space       smallint,
  target      text,
  outcome     text NOT NULL CHECK (outcome IN ('ok', 'denied', 'failed')),
  call_id     text NOT NULL,
  detail      jsonb NOT NULL DEFAULT '{}',
  PRIMARY KEY (id, at)
) PARTITION BY RANGE (at);

CREATE TABLE audit_access (LIKE audit INCLUDING ALL) PARTITION BY RANGE (at);
```
