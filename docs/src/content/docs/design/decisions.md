---
title: Decisions
description: Short decision records for the main choices of the Bembel design.
sidebar:
  order: 15
---

## D1. Rust for the backend

**Context.** Bembel is one self-hosted service with a server, a CLI, migrations and a puller. Operators want one artefact with no runtime. The engine evaluates rules and merges data, where errors are costly.

**Decision.** The backend is Rust stable, edition 2024, in one Cargo workspace. One static binary `bembel` holds the server, the CLI, the migrations and the puller as subcommands. Main crates: tokio, axum 0.8, sqlx, serde, schemars 1, cel, jsonschema (no default features), jsonwebtoken (one crypto backend), rmcp, ulid, tracing, clap, reqwest (rustls).

**Consequences.**
- One image and one binary for all roles; no OpenSSL with `rustls`.
- The type system catches many errors at build time. The database tests check each SQL query.
- Fewer contributors know Rust than Go or Python. The design keeps the code plain: no custom macros beyond derive, no async trait tricks where a plain function works.
- The Ansible collection (Python) and the Ohai plugin (Ruby) stay in the languages of their tools.
- Only `bembel-rules` imports `cel`, at a pinned version, because the crate is before 1.0.
- OpenAPI comes from the registry and `schemars`. No second derive system describes the API.

## D2. PostgreSQL with CloudNativePG

**Context.** Bembel needs transactions over the event log and the state, constraints for uniqueness and no overlap, JSONB for word values, and range types for history.

**Decision.** PostgreSQL 16 or later is the only store. On Kubernetes, CloudNativePG runs it; the operator is installed beforehand.

**Consequences.**
- One system to run, back up and restore. A database backup is a Bembel backup.
- Exclusion constraints with `btree_gist` guard pools on main.
- No message bus: the outbox and `LISTEN/NOTIFY` serve the workers.

## D3. Event log plus materialized state per branch

**Context.** Branches, joins, "as of" reads and the atlas need the full history. Reads must stay fast.

**Decision.** Each space has an append-only event log, full state on main and, on each branch, an overlay of changed rows with their base values. History tables keep a `seq` range for each row. An `as_of` time maps to the last `seq` at or before it.

**Consequences.**
- The log is the truth; the state can be rebuilt from it.
- A command writes events, state and history in one transaction.
- A branch follows main for records that it did not change. The join uses the stored base for the three-way merge; no history search is needed.
- Storage grows with history. Events and history stay; raw observations expire.

## D4. CEL for rules

**Context.** Persons write rules at run time. A rule must not stop the server, must give the same result each time, and must be safe to show to an LLM.

**Decision.** Rules, filters, computed fields and, later, translations use CEL, evaluated with the maintained `cel` crate. Bembel adds its own checker, custom functions and cost limits. Relation functions read an in-memory snapshot, never the database.

**Consequences.**
- No loops; bounded lists; a static cost, an iteration limit and a deadline.
- The supported CEL set is smaller than the full specification: no protocol buffer types, no optional values, no extension libraries.
- The same expressions run in the browser only through the contract; the server is the one evaluator.

## D5. A contract generated from one registry

**Context.** Words change at run time, and many clients must offer the same operations. A hand-written API falls behind the UI.

**Decision.** One operation registry in Rust describes every operation. It generates the REST routes, OpenAPI 3.1, the MCP tools, the CLI and the UI client. The JSON Schema of the words of a space is served at run time.

**Consequences.**
- The web UI has no private calls; a build test enforces it.
- Agents, the chat, scripts and adapters see the same operations and the same checks.
- Static types cover the engine; per-space documents cover the words.

## D6. Embedded Svelte UI

**Context.** The UI must ship with the server and must use only the public contract.

**Decision.** The UI is a Svelte 5 app built with Vite to static files. The binary embeds them and serves them.

**Consequences.**
- One artefact; UI and server versions always match.
- A strict Content Security Policy works because there are no inline scripts and no external resources.
- The UI client comes from the OpenAPI document at build time.

## D7. Starlight for the documentation

**Context.** The docs must live next to the code, build in CI and publish to GitHub Pages.

**Decision.** The docs use Astro Starlight in `docs/`, with Markdown sources and hand-written SVG diagrams.

**Consequences.**
- Pages are plain text in review.
- Diagrams are SVG files with `currentColor`. They follow the colour scheme of the operating system.

## D8. Facts, not code, for configuration teams

**Context.** Ansible, Chef/Cinc and GitOps teams already keep code and run it. Two homes for one value cause silent errors, for example a playbook variable that wins over an inventory value.

**Decision.** Bembel holds facts and memberships of hosts: identity, names, addresses, interfaces, place, owner, life cycle, maintenance window, group and service membership, intended role or image. Teams keep playbooks, cookbooks and manifests and run them. Observed facts come back with source and "as of".

**Consequences.**
- One variable namespace `bembel_*` in Ansible and `node['bembel']` in Cinc.
- A tuning value moves into Bembel only when the field map of the team names Bembel as its home.
- Drift is a finding or a task, never an overwrite.

## D9. Git stays the home of cluster state

**Context.** GitOps controllers read desired state from a git repository. A second home for that state breaks the controller model.

**Decision.** Bembel renders facts as a signed file set. A pipeline in the state repository pulls it with `bembel exports sync`, commits it and opens the merge request. As an option, the server opens the merge request through the forge API on its own branch; it never writes to the base branch.

**Consequences.**
- The Bembel join reviews the facts; the merge request reviews their effect on the cluster. Trailers with the change set id tie both.
- A controller works when Bembel is down. Controller status comes back as observed values (`exports.status`).
- The server needs no git client: it uses the REST API of the forge, so it links no OpenSSL.

## D10. Agents never join

**Context.** Agents produce many proposals. A review is the point where a named person takes responsibility.

**Decision.** Agents propose on their own branches. Only persons approve and join. The access check enforces this for every client.

**Consequences.**
- No standing rule lets an agent join, also not for small changes.
- Later, the atlas shows the share of rejected agent branches per space, with the count floor.
- Observed values do not need a join, so frequent machine reports stay cheap.

## D11. DNS and DHCP servers stay foreign

**Context.** Running name and address servers is a separate job with its own availability needs.

**Decision.** The `net` space is the home of intended DNS records and DHCP reservations. Bembel builds signed bundles (BIND zone files, Kea subnet fragments). A puller on each server pulls, checks, installs and reports.

**Consequences.**
- The servers keep the last good state when Bembel is down.
- One path for each record type: a team does not also render the same records with a configuration tool.
- Lease observations are Later.

## D12. Apache-2.0

**Context.** Bembel is open source and aims at use inside organisations.

**Decision.** Code and documentation use the Apache License 2.0.

**Consequences.**
- One licence for all files of the repository.
- The patent grant of the licence covers contributors and the organisations that use Bembel.

## D13. Explicit set and unset in commands

**Context.** A field that a request leaves out must not reset to a default, and `null` must not mean two things.

**Decision.** A command lists `set` values and `unset` paths. A JSON `null` in `set` is an error.

**Consequences.**
- "Absent" and "remove" never mix.
- Clients send only the fields that they change.
