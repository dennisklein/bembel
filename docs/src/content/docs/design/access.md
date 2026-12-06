---
title: Access
description: OIDC login, tokens, agents that act for a person, roles per space, grants, scopes, default deny and the audit log.
sidebar:
  order: 8
---

Every door passes one access check in the engine: the web UI, the CLI, MCP, the chat, adapters and plugins. Nothing is allowed without a grant that matches. Bembel stores no password; accounts stay in the OIDC provider.

## Subjects

| Kind | Who | Authenticates with | Id form |
|---|---|---|---|
| `person` | A human in the OIDC provider | OIDC session, device grant, personal token | `person:<handle>` |
| `team` | An OIDC group known to Bembel | — (persons inherit team grants) | `team:<handle>` |
| `service` | An adapter, a plugin, a CI job, an export agent | Service token, or a JWT of a trusted issuer | `service:<name>` |
| `agent` | A program that acts for one person: an external AI agent, the chat | Agent token | `agent:<person>/<name>` |
| `system` | A built-in worker | — (fixed rights) | `system:<worker>` |

- A person gets their handle from the claim `preferred_username` and their teams from the groups claim (`auth.groups_claim`).
- The person record keeps the teams of the last login. A session refresh reads them again, at most every 5 minutes.
- Keycloak is the reference provider in tests. Any OIDC provider with a groups claim works.

## Login

| Client | Flow | Result |
|---|---|---|
| Browser | Authorization code with PKCE. The server is a confidential client and the backend of the UI. | Cookie `bembel_session`: `HttpOnly`, `Secure`, `SameSite=Lax`. The tokens stay on the server, encrypted with AES-256-GCM. |
| CLI | Device authorization grant (RFC 8628). Public client. | Refresh token in the user config directory, file mode `0600`. |
| Scripts | A personal token in `BEMBEL_TOKEN`. | `Authorization: Bearer bmb_pat_…` |
| Services | A service token, or a JWT of a trusted issuer (Kubernetes service account, CI job). | `Authorization: Bearer …` |
| Agents | An agent token. | `Authorization: Bearer bmb_agt_…` |

- A browser write call needs the header `X-Bembel-Csrf` with the value from `me.get`. The server also checks `Origin`.
- A session ends after 8 hours idle or 24 hours in total. Logout deletes the session and calls the end-session endpoint of the provider.
- JWT checks: signature with the JWKS of the issuer, `iss`, `aud`, `exp`, `nbf`, algorithms `RS256`, `ES256`, `EdDSA`, clock skew 30 s. An unknown `kid` refreshes the JWKS, at most once per minute.
- A trusted issuer maps `sub` values to service subjects by a pattern in the configuration. Each issuer is a separate trust.

## Tokens

| Kind | Prefix | Holder | Longest life | Allowed scopes |
|---|---|---|---|---|
| Personal | `bmb_pat_` | A person | 365 days | All |
| Service | `bmb_svc_` | A service | 365 days | `read`, `write`, `observe`, `main`, `pull` |
| Agent | `bmb_agt_` | An agent, for its person | 30 days | `read`, `write`, `observe` |

- A token is 32 random bytes in base32 after the prefix. The database stores only its SHA-256 hash. The server shows the token one time.
- A token can name a list of spaces. It works only there.
- A service token can name one `record`. The token then reads only that record and its facets, for example a node token of the Ohai plugin.
- A personal or agent token stops when its person has not logged in through OIDC for `auth.person_token_max_idle` (default 90 days), or when an admin disables the person.
- Revocation works at once: each call looks up the hash.

## Agents that act for a person

- A person creates an agent identity with `agents.create`. The agent acts only for that person.
- The effective permissions of an agent call are the intersection of: the grants of the agent, the permissions of the person, and the token scopes.
- An agent never has `join.approve`, `main.write`, `space.admin`, `export.admin`, `landscape.admin` or `audit.read`. A grant that gives them has no effect for an agent.
- An agent writes only on its own branches. The branch records the agent as author and the person in `acts_for`.
- Each event and audit row records the actor and the person it acts for.
- The person or an admin can disable an agent. This revokes all its tokens at once.
- An MCP client uses an agent token. OAuth 2.1 authorization through the OIDC provider is an optional component for MCP clients.

## Permissions

| Permission | Allows | Granted to |
|---|---|---|
| `space.read` | Read records, words, events, branches with `space` visibility, holds, findings, observed values, saved team queries | All roles |
| `branch.write` | Open branches; open change sets and add the space to them; run data commands on own branches; resolve conflicts; add evidence; close tasks | `editor`, `owner` |
| `word.write` | Run word commands on own branches | `editor`, `owner` |
| `join.request` | Run forecasts; request a review; close own branches | `editor`, `owner` |
| `hold.write` | Create, extend and release holds | `editor`, `owner` |
| `join.approve` | Approve, reject and join branches. Persons only. | `owner` |
| `export.admin` | Manage export targets; build and pin bundles | `owner` |
| `space.admin` | Space settings, gates, adapters, webhooks of the space, grants in the space, services and service tokens for the space | `owner` |
| `main.write` | Commands directly on main, where the direct-main policy allows. Services only. | `writer` |
| `observe.write` | Post observations | `observer`, `writer` |
| `export.pull` | Pull the bundle of a named export target and post its deployment report | `puller` |
| `landscape.admin` | Create spaces, manage teams, landscape grants, instance settings | `admin` |
| `audit.read` | Read the audit log | `admin` |

Every person may manage their own screens, saved queries, personal tokens, agents and chats, and stop the change sets that they opened. These need no grant. In the contract, their permission is `self`.

## Roles

| Role | Granted on | Permissions |
|---|---|---|
| `viewer` | A space | `space.read` |
| `editor` | A space | `viewer` + `branch.write`, `word.write`, `join.request`, `hold.write` |
| `owner` | A space | `editor` + `join.approve`, `export.admin`, `space.admin` |
| `admin` | The landscape | `owner` in every space + `landscape.admin`, `audit.read` |
| `observer` | A space | `space.read`, `observe.write` |
| `writer` | A space | `space.read`, `observe.write`, `main.write` |
| `puller` | A space | `export.pull`, for the targets that the grant names |

- The owner team of a space always holds `owner` in it. The engine refuses to remove this grant.
- `observer`, `writer` and `puller` are service roles. A grant of a service role to a person or a team has no effect.

## Grants

| Field | Rule |
|---|---|
| `subject` | A person, a team, a service or an agent. |
| `role` | One role of the table above. |
| `space` | A space name, or `null` for the landscape (only `admin` and `viewer`). |
| `targets` | For `puller`: the export targets. |
| `expires_at` | Optional. |

- An owner grants roles in their own space, up to `owner`. An admin grants anywhere.
- Nobody grants a permission that they do not hold.
- The first admin comes from `bembel admin bootstrap --team <oidc-group>`. It needs direct database access and runs once.

## Scopes

| Scope | Permissions it allows |
|---|---|
| `read` | `space.read` |
| `write` | `branch.write`, `word.write`, `join.request`, `hold.write` |
| `observe` | `observe.write` |
| `main` | `main.write` |
| `pull` | `export.pull` |
| `join` | `join.approve` |
| `admin` | `space.admin`, `export.admin`, `landscape.admin`, `audit.read` |

A browser session has all scopes. A token has only the scopes it names. The default scope of a new token is `read`.

## Evaluation

The check runs for each call, before the operation:

1. Authentication gives the subject. A disabled subject gets `401`.
2. The operation registry gives the required permission and the space of the call.
3. The engine collects the roles from the grants of the subject, and for a person also from the grants of their teams, for that space and for the landscape.
4. It keeps only the permissions that the token scopes allow.
5. For an agent, it keeps only the permissions that the person also has, and removes the forbidden ones.
6. It applies the subject kind rules: `join.approve` only for persons, `main.write` only for services.
7. For a command on a branch: the actor is the author, the person the branch acts for, or an owner of the space.
8. The call is allowed only when the required permission remains. This is default deny.

| Case | Answer |
|---|---|
| No credentials on a protected path | `401 auth.required` |
| The caller cannot read the space or the object | `404 not-found` |
| The caller can read it but lacks the permission | `403 permission.denied` with `required_permission` |
| An agent or a service calls a join operation | `403 join.approver-kind` |

- A query across spaces leaves out spaces that the caller cannot read. A screen shows "no access" for them.
- A private branch is visible only to its author, the person it acts for, and, after a review request, the space.
- The engine caches the grants of a subject for 30 seconds. A grant change clears the cache of that subject on all replicas through `LISTEN/NOTIFY`.

## Audit log

| Records | Does not record |
|---|---|
| Each command batch, join, review, grant, token, agent, setting, webhook, export build and adapter change | Reads of records, words or screens |
| Each denied call | Screen opens |
| Each login and logout | Chat message text |

- The audit log is append-only. The database role of the server has no `UPDATE` or `DELETE` on it, and a trigger refuses both.
- Rows stay for ever by default. `audit.retention` can set a time.
- `audit.list` needs `audit.read`. An optional sink sends each row as a JSON line to a SIEM.

## Tables

```sql
CREATE TABLE subject (
  id           uuid PRIMARY KEY,
  kind         text NOT NULL CHECK (kind IN ('person', 'team', 'service', 'agent', 'system')),
  handle       text NOT NULL,
  issuer       text,                     -- persons and federated services
  external_id  text,                     -- OIDC sub
  acts_for     uuid REFERENCES subject,  -- agents only
  disabled     boolean NOT NULL DEFAULT false,
  last_login   timestamptz,
  UNIQUE (kind, handle),
  UNIQUE (issuer, external_id),
  CHECK ((kind = 'agent') = (acts_for IS NOT NULL))
);

CREATE TABLE person_team (
  person   uuid NOT NULL REFERENCES subject,
  team     uuid NOT NULL REFERENCES team,
  seen_at  timestamptz NOT NULL,
  PRIMARY KEY (person, team)
);

CREATE TABLE grant_row (
  id          uuid PRIMARY KEY,
  subject     uuid NOT NULL REFERENCES subject,
  role        text NOT NULL CHECK (role IN ('viewer', 'editor', 'owner', 'admin', 'observer', 'writer', 'puller')),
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

CREATE TABLE ui_session (
  id_hash       bytea PRIMARY KEY,
  person        uuid NOT NULL REFERENCES subject,
  tokens        bytea NOT NULL,          -- AES-256-GCM
  csrf          bytea NOT NULL,
  created_at    timestamptz NOT NULL DEFAULT now(),
  last_seen_at  timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE audit (
  id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  at          timestamptz NOT NULL DEFAULT now(),
  actor       uuid NOT NULL,
  acts_for    uuid,
  origin      text NOT NULL,
  operation   text NOT NULL,             -- registry name, for example branches.join
  space       smallint,
  target      text,
  outcome     text NOT NULL CHECK (outcome IN ('ok', 'denied', 'failed')),
  call_id     text NOT NULL,
  detail      jsonb NOT NULL DEFAULT '{}'
);
```
