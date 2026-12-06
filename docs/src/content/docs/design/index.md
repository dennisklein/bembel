---
title: Architecture
description: The components of Bembel, its four layers and the slot, the path of a call, and the deployment shape.
sidebar:
  order: 1
  label: Architecture
---

Bembel is an API-first, self-hosted source of truth for the records of an IT department. One engine runs many spaces, and each team owns its space. Users change what the tool can hold at run time, on branches, with a review at the join.

This section is the design specification. The engine follows it. A term in this section has exactly one meaning: see the [glossary](/bembel/design/glossary/).

![The bembel server between its clients, the PostgreSQL database and the systems around it](../../../assets/design/architecture.svg)

## Components

| Component | What it is | Runs where |
|---|---|---|
| Server | `bembel server`: the contract over HTTPS, the engine, the workers. Stateless. | Kubernetes Deployment, 2 or more replicas |
| Database | PostgreSQL 16 or later. It holds all state. | CloudNativePG `Cluster` |
| Web UI | A Svelte 5 single-page app. It is built to static files and embedded in the binary. It uses only the generated contract client. | In the browser, served by the server |
| CLI | `bembel <group> <verb>`. The command tree comes from the operation registry. | Workstations, CI jobs |
| Workers | Background tasks in each server process: feed and webhooks, exports, adapters, projector, reaper. | Inside the server |
| Adapters | Connectors that the workers run for each foreign space or tool. | Inside the server |
| Export agent | `bembel agent`: pulls a signed bundle, checks it, installs it, reports. | On each DNS and DHCP server |
| Ansible collection | `bembel.core`: inventory plugin, fact callback. | Ansible controller |
| Ohai plugin | `bembel`: node data under `node['bembel']`. | Each Cinc or Chef node |
| Chat | An assistant that writes declarations through the contract. Optional component. | Inside the server, with an external LLM gateway |
| Slot runtime | A sandbox for personal code inside a view type. Optional component. | In the browser |

One static binary `bembel` holds the server, the CLI, the migrations and the export agent as subcommands:

| Subcommand | Purpose |
|---|---|
| `bembel server` | Run the contract, the UI and the workers. |
| `bembel migrate up` | Apply the database migrations. |
| `bembel login` | Log in a person (OIDC device grant). |
| `bembel agent` | Run the export agent on a DNS or DHCP server. |
| `bembel config check` | Load and test the configuration. |
| `bembel <group> <verb>` | Call one operation of the contract. |

The binary also has helper commands. They add local work around the contract.

| Helper | Purpose |
|---|---|
| `bembel migrate status` | Show applied and pending migrations. |
| `bembel admin bootstrap --team <group>` | Give the first `admin` grant to an OIDC group. Needs direct database access. |
| `bembel admin check` | Check the database, the schema version and the configuration. |
| `bembel agent rollback --to <build>` | Return to a kept release on a DNS or DHCP server. Works without the server. |
| `bembel inventory ansible` | Print the Ansible inventory script format. |
| `bembel lint ansible <path>` | Find `bembel_*` variables that a repository defines. |
| `bembel import ona` | Read an OpenNetAdmin database and send a command file to `imports.create`. |

## Four layers and a slot

Each layer opens as far as its join is cheap.

| Layer | It holds | Owner | Form | How it changes | How it joins |
|---|---|---|---|---|---|
| Grammar | Identity, relations, field types, the rule language, branch and join, view types, primitives, packs. | Engineers | Code | A release of the engine | One version for all spaces |
| Words | Kinds, aspects, fields, lists, rules, profiles, templates. | Teams | Data with a full name and a release | Commands on a branch | Union, translation or crosswalk. Owner review. |
| Data | Records and their values. | Members of a space | Data | Commands on a branch | Field by field, then rules on the result. Owner review. |
| Screens | Layouts of panels. A panel is a view type with settings. | Each person | Declaration | At once, for the person | Never. A person copies or shares a screen. |
| Slot | Code that draws one part of a view type. | One person | Code in a sandbox | At once, for the person | Never. Sharing needs a code review. |

## Five change doors

A wish goes through one or more doors. The door depends on what the wish changes.

| Door | What goes through it | In use | Who decides |
|---|---|---|---|
| Screen | A layout, a filter, columns, a colour rule, a saved query | At once, for the person | The person |
| Slot | Code for a part that no setting can draw | At once, for the person | The person; a code review to share it |
| Word | A kind, an aspect, a field, a list value, a rule, a profile, a template | At once on the branch | The space owner, at the join |
| Data | New records, new values, moves | At once on the branch | The space owner, at the join |
| Request | A new view type, field type, primitive or adapter | After an engine release | The engineers |

Every "no" names a door. A wish that needs code gets a request with its case. Where slots exist, it also gets a slot.

## Design rules

1. Open each layer as far as its join is cheap.
2. The grammar stays small. A primitive goes into the grammar only when two domains need it.
3. A screen stores nothing. Data goes through a word.
4. Every word has an owner, a reach, a release and a life-cycle state.
5. Use at once, review at the join.
6. One home for each fact. Reference it, never copy it.
7. The web UI is the first client, not a special one. It uses only the public contract.
8. Agents propose, owners join. An agent never approves and never joins.
9. A program runs each declaration. No LLM runs in a command, a join, a rule check, an export or an adapter.
10. Default deny at every door.

## Path of a call

A command call goes through these steps. A query call stops after step 5 and reads the state.

1. The ingress terminates TLS. The server gets the call.
2. The edge sets a call id, applies the rate limit and the body limit.
3. Authentication finds the subject: a session cookie, a Bembel token, or a JWT of a trusted issuer.
4. Access checks the permission of the operation in the space. It applies the token scope and, for an agent, the rights of the person it acts for. No match gives `403`.
5. The operation registry validates the input against the JSON Schema of the operation.
6. The engine opens one transaction. It takes the sequence lock of the space.
7. The engine loads the words of the branch and checks each command: words, field types, primitives, pack constraints.
8. The engine appends the events, updates the state of the branch and its history, and runs the rules on the touched records.
9. The engine writes the findings, the audit row and the outbox row. It commits.
10. The server returns the events and the findings. The workers send the events to the feed and the webhooks.

## Deployment shape

- One Kubernetes namespace per instance.
- A Deployment `bembel` with 2 or more replicas. Each replica serves the contract and the UI and runs the workers.
- A CloudNativePG `Cluster` with 3 instances. Backups go to an object store.
- A Service and an optional Ingress.
- A migration Job as a Helm hook.
- Outside the cluster: the OIDC provider, an optional LLM gateway, the export agents on the DNS and DHCP servers, and the tools of the teams.

Details: [Operations](/bembel/design/operations/).

## Code layout

| Path | Content |
|---|---|
| `crates/bembel` | The binary: subcommands with clap. |
| `crates/core` | Ids, field types, values, words, declarations. |
| `crates/store` | PostgreSQL access with sqlx, migrations. |
| `crates/engine` | Commands, primitives, branch and join, holds, gates. |
| `crates/rules` | CEL evaluation, custom functions, cost limits. |
| `crates/packs` | The Network pack and the Physical pack. |
| `crates/contract` | The operation registry and the generators: OpenAPI, MCP, CLI. |
| `crates/server` | The axum router, access, the feed, the workers. |
| `crates/adapters` | Adapters, imports, exports. |
| `crates/agent` | The export agent. |
| `ui/` | The Svelte 5 and Vite app. |
| `integrations/ansible` | The collection `bembel.core`. |
| `integrations/cinc` | The Ohai plugin. |
| `deploy/helm/bembel` | The Helm chart. |
| `docs/` | This site. |

## Pages of the design

| Page | Content |
|---|---|
| [Data model](/bembel/design/data-model/) | Spaces, things, records, words, values, storage. |
| [Primitives](/bembel/design/primitives/) | The seven primitives and the packs. |
| [Branch and join](/bembel/design/branch-and-join/) | Commands, branches, change sets, holds, gates, the join. |
| [Rules](/bembel/design/rules/) | CEL environment, functions, cost limits, levels. |
| [Screens](/bembel/design/screens/) | Screens, view types, settings, context, the slot. |
| [Contract](/bembel/design/contract/) | The operations, conventions, the feed, webhooks. |
| [Access](/bembel/design/access/) | Login, tokens, agents, roles, grants, audit. |
| [Integrations](/bembel/design/integrations/) | Adapters, Ansible, Chef/Cinc, GitOps, DNS and DHCP, imports. |
| [Chat](/bembel/design/chat/) | The optional chat assistant. |
| [Atlas](/bembel/design/atlas/) | Meta views over the history. |
| [Operations](/bembel/design/operations/) | Kubernetes, configuration, observability, upgrades, security. |
| [Decisions](/bembel/design/decisions/) | Short decision records. |
| [Glossary](/bembel/design/glossary/) | One word for each concept. |
