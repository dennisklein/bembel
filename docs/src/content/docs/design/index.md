---
title: Architecture
description: The components of Bembel, its four layers and the slot, the path of a call, the deployment shape and the build stages.
sidebar:
  order: 1
  label: Architecture
---

Bembel is an API-first, self-hosted source of truth for the records of an IT department. One engine runs many spaces, and each team owns its space. People change what the tool can hold at run time, on branches, with a review at the join.

![The bembel server between its clients, the PostgreSQL database and the systems around it](../../../assets/design/architecture.svg)

## Components

| Component | What it is | Runs where |
|---|---|---|
| Server | `bembel server`: the contract over HTTPS, the engine, the workers. Stateless. | Kubernetes Deployment, 2 or more replicas |
| Database | PostgreSQL 16 or later. It holds all state. | CloudNativePG `Cluster` |
| Web UI | A Svelte 5 single-page app. It is built to static files and embedded in the binary. It uses only the generated contract client. | In the browser, served by the server |
| CLI | `bembel <group> <verb>`. The command tree comes from the operation registry. | Workstations, CI jobs |
| Workers | Background jobs in each server process: exports, webhook deliveries, rule runs, reaper. Later also adapters and the projector. | Inside the server |
| Adapters | Code that the workers run for each foreign space or tool. Later. | Inside the server |
| Puller | `bembel puller`: pulls a signed bundle, checks it, installs it, reports. | On each DNS and DHCP server |
| Ansible collection | `bembel.core`: inventory plugin, fact callback. | Ansible controller |
| Ohai plugin | `bembel`: node data under `node['bembel']`. | Each Cinc or Chef node |
| Chat | The optional chat: an agent that writes declarations through the contract. Later. | Inside the server, with an external LLM gateway |
| Slot runtime | A sandbox for personal code inside a view type. Optional component. Later. | In the browser |

One static binary `bembel` holds the server, the CLI, the migrations and the puller as subcommands. Helper commands add local work around the contract.

| Subcommand | Purpose |
|---|---|
| `bembel server` | Run the contract, the UI and the workers. |
| `bembel migrate up` | Apply the database migrations. The init container `migrate` runs it. |
| `bembel login` | Log in a person (OIDC device grant). |
| `bembel puller` | Run the puller on a DNS or DHCP server. |
| `bembel config check` | Load and test the configuration. `--offline` reads only the files. |
| `bembel <group> <verb>` | Call one operation of the contract. |

| Helper | Purpose |
|---|---|
| `bembel migrate status` | Show applied and pending migrations. |
| `bembel admin bootstrap --team <handle> --oidc-group <group>` | Create the first team, grant it `admin`, make it the owner of the system space. Needs direct database access. |
| `bembel admin check` | Check the database, the schema version and the configuration. |
| `bembel admin restore-finish` | After a point-in-time restore: open a `seq` gap in each space. |
| `bembel puller rollback --to <build>` | Return to a kept release on a DNS or DHCP server. Works without the server. |
| `bembel lint ansible <path>` | Find `bembel_*` variables that a repository defines. |
| `bembel import ona` | Read an OpenNetAdmin database and send a command file to `imports.create`. |
| `bembel import csv` | Read DCIM CSV files and a map file; send a command file to `imports.create`. |
| `bembel exports sync <target> --into <dir>` | Pull the bundle of a git export target, check it, write its file set into a checkout. |

## Four layers and a slot

| Layer | It holds | Owner | Form | How it changes | How it joins |
|---|---|---|---|---|---|
| Grammar | Identity, relations, field types, the rule language, branch and join, view types, primitives, packs. | Engineers | Code | A release of the engine | One version for all spaces |
| Words | Kinds, aspects, fields, lists, rules, profiles, templates. | Teams | Data with a full name and a release | Commands on a branch | Union. Translation is Later. Owner review. |
| Data | Records and their values. | Members of a space | Data | Commands on a branch | Field by field, then rules on the result. Owner review. |
| Screens | Layouts of panels. A panel is a view type with settings. | Each person | Declaration | At once, for the person | Never. A person copies or shares a screen. |
| Slot | Code that draws one part of a view type. | One person | Code in a sandbox | At once, for the person | Never. Sharing needs a code review. |

## Five change doors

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
4. Every word has an owner, a release and a life-cycle state.
5. Use at once, review at the join.
6. One home for each fact. Reference it, never copy it.
7. The web UI is the first client, not a special one. It uses only the public contract.
8. Agents propose, owners join. An agent never approves and never joins.
9. A program runs each declaration. No LLM runs in a command, a join, a rule check, an export or an adapter.
10. Default deny for every call.

## Path of a call

A command call goes through these steps. A query call stops after step 5 and reads the state.

1. The ingress terminates TLS. The server gets the call.
2. The edge sets a call id, applies the rate limit and the body limit.
3. Authentication finds the subject with one of the [authenticators](/bembel/design/access/#authenticators).
4. Access checks the permission of the operation in the space. It applies the token scope and, for an agent, the rights of the person it acts for. No match gives `403`.
5. serde parses the input into the Rust types of the operation and refuses unknown fields.
6. The engine opens one transaction. It takes the sequence lock of the space and waits at most 5 s, else `409 space.busy`.
7. The engine loads the words of the branch and checks each command: words, field types, primitives, pack constraints. It loads the rule snapshot.
8. The engine appends the events, updates the state of the branch and its history, and runs the rules of the impact set over the snapshot.
9. The engine writes the findings, the audit row and the outbox row. It commits.
10. The server returns the events and the findings.

The chat and the workers call operations through the same dispatch, steps 2 to 10, with their own actor.

## Deployment shape

- One Kubernetes namespace per instance.
- A Deployment `bembel` with 2 or more replicas, a Service and an optional Ingress. Each replica serves the contract and the UI and runs the workers.
- A CloudNativePG `Cluster` with 3 instances. Backups go to an object store.
- An init container `migrate` in each pod. It migrates under an advisory lock.
- Outside the cluster: the OIDC provider, an optional LLM gateway, the pullers on the DNS and DHCP servers, and the tools of the teams.

## Build stages

| Area | First release | Later |
|---|---|---|
| Spaces | Native spaces, the system space `landscape`, registry, teams | Foreign spaces, a second instance |
| Words | Kind, aspect, list, rule, profile, template; additive changes, deprecate, retire, publish | Breaking changes with translation; crosswalk as a translation step |
| Data | Records, facets, sketches, estimates, life cycle, observed values, drift, tasks, `as_of` on main | Thing merge, erase of record values, `as_of` on branches, `spaces.rebuild` |
| Branch and join | Branches, forecast, review, join, three-way field merge, conflicts, evidence | `record.update-where`, revert branches |
| Change sets | One id, one branch per space, holds, profile gates | Order gates, check gates |
| Rules | CEL over an in-memory snapshot, profiles, nightly full run | — |
| Primitives and packs | All seven primitives; Network pack; Physical pack | Power feeds A and B, phase balance, chassis bays, cable trace, breakouts, VIP and anycast addresses, views `ip-map` and `prefix-tree` |
| Contract | REST, OpenAPI 3.1, CLI, `events.list`, webhooks, words JSON Schema, MCP with a small tool set | Landscape feed, SSE, space OpenAPI, MCP OAuth, `records.aggregate` |
| Access | OIDC login; personal, service, agent and node tokens; roles, grants, audit; `subjects.forget` | — |
| Ansible | Inventory plugin, fact callback, `bembel lint ansible`, jobs that a join starts | — |
| Cinc | Ohai plugin, data collector endpoint, data bag items | — |
| DNS and DHCP | BIND and Kea bundles, puller | Lease observations |
| GitOps | Git targets as signed file sets, `bembel exports sync`, merge requests from the server, controller status | — |
| Imports | Command files; `bembel import ona`, `bembel import csv` | Adapter runtime (L1 to L5) |
| UI | Built-in pages; screens; view types `table`, `form`, `card`, `tree`, `rack`, `graph`; WCAG 2.2 AA; English | `group`, `pivot`, `tiles`; label print; offline use; more UI languages; slot |
| Chat and atlas | — | Chat; atlas with projector and signals |
| Deployment | Helm chart, CloudNativePG, kind setup | — |

Each stage keeps the ids and tables of the full model where they are cheap. A later stage adds code and rows, not a new model. The pages mark each later item.

## Code layout

| Path | Content |
|---|---|
| `crates/bembel` | The binary: subcommands with clap. |
| `crates/core` | Ids, field types, values, words, declarations. |
| `crates/store` | PostgreSQL access with sqlx, migrations. |
| `crates/engine` | Commands, primitives, branch and join, holds, gates, `trait Pack`. |
| `crates/rules` | CEL evaluation, custom functions, cost limits. |
| `crates/packs` | The Network pack and the Physical pack. Each implements `trait Pack`. |
| `crates/contract` | The operation registry and the generators: OpenAPI, MCP, CLI. |
| `crates/server` | The axum router, access, the feed, the workers. |
| `crates/adapters` | Adapters, imports, exports. |
| `crates/puller` | The puller. |
| `crates/chat` | The chat: gateway client, prompt, tools, proposals. Later. |
| `crates/testkit` | Test helpers: generators, reference model, `FakeClock`, fake OIDC issuer. |
| `ui/` | The Svelte 5 and Vite app. |
| `integrations/ansible` | The collection `bembel.core`. |
| `integrations/cinc` | The cookbook `bembel` with the Ohai plugin. |
| `deploy/helm/bembel` | The Helm chart. |
| `docs/` | This site. |

Package names are `bembel-<dir>`. Dependencies point one way: `rules`, `store` and `contract` use `core`; `engine` uses `core`, `rules`, `store`; `packs` and `adapters` use `engine`; `server` uses `engine`, `adapters`, `contract`; `bembel` uses all and registers the packs. Only `bembel` uses `chat`.

## Pages of the design

| Page | Content |
|---|---|
| [Data model](/bembel/design/data-model/) | Spaces, things, records, values, contexts, storage, erasure. |
| [Words](/bembel/design/words/) | Word types, properties, changes, field types, published words. |
| [Primitives](/bembel/design/primitives/) | The seven primitives and the packs. |
| [Branch and join](/bembel/design/branch-and-join/) | Commands, branches, change sets, holds, gates, the join. |
| [Rules](/bembel/design/rules/) | CEL environment, functions, cost limits, levels. |
| [Screens](/bembel/design/screens/) | Screens, view types, settings, context, the slot. |
| [Contract](/bembel/design/contract/) | The operation registry, conventions, errors, events, MCP, the CLI. |
| [Access](/bembel/design/access/) | Login, tokens, agents, roles, grants, audit. |
| [Integrations](/bembel/design/integrations/) | Adapters, Ansible, Chef/Cinc, GitOps, DNS and DHCP, imports. |
| [Chat](/bembel/design/chat/) | The optional chat. Later. |
| [Atlas](/bembel/design/atlas/) | Meta views over the history. Later. |
| [Operations](/bembel/design/operations/) | Kubernetes, configuration, observability, upgrades, security. |
| [Testing](/bembel/design/testing/) | Test tiers, properties, CI. |
| [Decisions](/bembel/design/decisions/) | Short decision records. |
| [Glossary](/bembel/design/glossary/) | One word for each concept. |

Long tables of operations, settings and functions are in the [Reference](/bembel/reference/) section.
