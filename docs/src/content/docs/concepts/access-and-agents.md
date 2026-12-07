---
title: Access, agents and privacy
description: Default deny for every call, roles per space, tokens, agents that act for a person, and the personal data that Bembel keeps.
sidebar:
  order: 7
---

Every call passes one access check in the engine: from the web UI, the CLI, MCP, plugins and pullers. Nothing is allowed without a matching grant. Bembel stores no password; accounts stay in the OIDC provider.

## Subjects

| Subject | Who | Logs in with |
|---|---|---|
| Person | A human in the OIDC provider | Browser session, CLI device grant, personal token |
| Team | An OIDC group | Persons inherit the grants of their teams. |
| Service | A plugin, a CI job, a puller, a pipeline | Service token, or a JWT of a trusted issuer |
| Agent | A program that acts for one person, for example an MCP client | Agent token |

## Roles

A **grant** gives a subject a role in one space.

| Role | Can |
|---|---|
| `viewer` | Read records, words, branches and findings. |
| `editor` | `viewer`, and open branches, send commands, run forecasts, ask for a review. |
| `owner` | `editor`, and approve and join, manage exports, settings and grants. |
| `admin` | `owner` in each space, and create spaces and teams, read the audit log. |

Service roles: `observer` posts observed values, `puller` pulls bundles, `enroller` makes node tokens, `writer` sends commands on main where the space allows it.

- A space that you cannot read answers `404`. A missing permission answers `403`.
- Approve and join work only in a browser or CLI session. No token carries them.

## Agents

An agent proposes; a person joins.

- A person creates an agent with `agents.create`. The agent acts only for that person.
- An agent has the permissions of its person, cut to the token scopes. It never approves, joins, writes on main or administers.
- An agent writes only on branches that it opened. Each event records the agent and the person.
- Bembel replaces `sensitive` and `secret-ref` values with `"[redacted]"` in each answer to an agent.
- The person or an admin disables an agent (`agents.disable`). This revokes its tokens at once.

## Privacy

| Data | What Bembel keeps |
|---|---|
| History and events | The subject id of each change. Names come from the subject table at read time. |
| Audit log | Changes, grants, tokens and denied calls. No reads of records. |
| Secrets | Only references, for example `vault:kv/hpc/bmc#password`. Bembel never resolves them. |
| `sensitive` fields | Never sent to an agent, a log or an export. Search does not index them. |

`subjects.forget` gives a person a pseudonym in all history. It deletes their tokens, sessions, screens and queries.

## Example

A person uses an external AI agent through MCP to plan a rack.

1. The person creates an agent (`agents.create`) and an agent token with the scopes `read` and `write` (`tokens.create`).
2. The agent calls the MCP tools with this token. It opens a branch in `phy` and sends commands.
3. The branch shows the agent as author and the person in `acts_for`.
4. The agent asks for a review with the MCP tool `branches_request_review`. It cannot approve or join (`403 join.approver-kind`).
5. The person reviews the forecast in the web UI and joins.

## Go deeper

- [Access](/bembel/design/access/): authenticators, tokens, permissions, scopes and the audit log.
- [Contract](/bembel/design/contract/#mcp): the MCP tools.
- [Data model](/bembel/design/data-model/#erasure): erasure of personal data.
