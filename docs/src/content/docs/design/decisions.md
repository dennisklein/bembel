---
title: Decisions
description: Short decision records for the main choices of the Bembel design.
sidebar:
  order: 13
---

Each record has a context, a decision and its consequences.

## D1. Rust for the backend

**Context.** Bembel is one self-hosted service with a server, a CLI, migrations and an export agent. Operators want one artefact with no runtime. The engine evaluates rules and merges data, where errors are costly.

**Decision.** The backend is Rust stable, edition 2024, in one Cargo workspace. One static binary `bembel` holds the server, the CLI, the migrations and the agent as subcommands. Main crates: tokio, axum, sqlx, serde, cel-interpreter, jsonschema, jsonwebtoken, ulid, tracing, clap, reqwest.

**Consequences.**
- One image and one binary for all roles; no OpenSSL with `rustls`.
- The type system and `sqlx` query checks catch many errors at build time.
- Fewer contributors know Rust than Go or Python. The design keeps the code plain: no macros of our own beyond derive, no async trait tricks where a plain function works.
- The Ansible collection (Python) and the Ohai plugin (Ruby) stay in the languages of their tools.

## D2. PostgreSQL with CloudNativePG

**Context.** Bembel needs transactions over the event log and the state, constraints for uniqueness and no overlap, JSONB for word values, and range types for history.

**Decision.** PostgreSQL 16 or later is the only store. On Kubernetes, CloudNativePG runs it; the operator is installed beforehand.

**Consequences.**
- One system to run, back up and restore. A database backup is a Bembel backup.
- Exclusion constraints with `btree_gist` guard pools on main.
- No message bus: the outbox and `LISTEN/NOTIFY` serve the feed and the workers.

## D3. Event log plus materialized state per branch

**Context.** Branches, joins, "as of" reads and the atlas need the full history. Reads must stay fast.

**Decision.** Each space has an append-only event log. Main has full state; a branch has an overlay of changed rows with their base values. History tables keep a validity range for each row.

**Consequences.**
- The log is the truth; the state can be rebuilt from it.
- A command writes events, state and history in one transaction.
- A branch follows main for records that it did not change. The join uses the stored base for the three-way merge; no history search is needed.
- Storage grows with history. Events and history stay; raw observations expire.

## D4. CEL for rules

**Context.** Users write rules at run time. A rule must not stop the server, must give the same result each time, and must be safe to show to an LLM.

**Decision.** Rules, filters, computed fields and translations use CEL, evaluated with `cel-interpreter`. Bembel adds its own checker, custom functions and cost limits.

**Consequences.**
- No loops; bounded lists; a static cost, a runtime budget and a deadline.
- The supported CEL set is smaller than the full specification: no protocol buffer types, no optional values, no extension libraries.
- The same expressions run in the browser only through the contract; the server is the one evaluator.

## D5. A contract generated from one registry

**Context.** Words change at run time, and many doors must offer the same operations. A hand-written API falls behind the UI.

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
- Diagrams are SVG files with `currentColor` and a colour scheme, readable in light and dark mode.

## D8. Facts, not code, for configuration teams

**Context.** Ansible, Chef/Cinc and GitOps teams already keep code and run it. Two homes for one value cause silent errors, for example a playbook variable that wins over an inventory value.

**Decision.** Bembel holds facts and memberships of hosts: identity, names, addresses, interfaces, place, owner, life cycle, maintenance window, group and service membership, intended role or image. Teams keep playbooks, cookbooks and manifests and run them. Observed facts come back with source and "as of".

**Consequences.**
- One variable namespace `bembel_*` in Ansible and `node['bembel']` in Cinc.
- A tuning value moves into Bembel only when the field map of the team names Bembel as its home.
- Drift is a finding or a task, never an overwrite.

## D9. Git stays the home of cluster state

**Context.** GitOps controllers read desired state from a git repository. A second home for that state breaks the controller model.

**Decision.** Bembel exports facts to the state repository through a merge request. It never pushes to the base branch. Controller status comes back as observed values.

**Consequences.**
- The Bembel join reviews facts; the merge request reviews code and rendering. The change set id ties both.
- A controller can work when Bembel is down.

## D10. Agents never join

**Context.** Agents produce many proposals. A review is the point where a named person takes responsibility.

**Decision.** Agents propose on their own branches. Only persons approve and join. The access check enforces this for every door.

**Consequences.**
- No standing rule lets an agent join, also not for small changes.
- The atlas can show how often owners reject agent branches.
- Observed values do not need a join, so frequent machine reports stay cheap.

## D11. DNS and DHCP servers stay foreign

**Context.** Running name and address servers is a separate job with its own availability needs.

**Decision.** The `net` space is the home of intended DNS records and DHCP reservations. Bembel builds signed bundles (BIND zone files, Kea JSON). An agent on each server pulls, checks, installs and reports, and leases come back as observed values.

**Consequences.**
- The servers keep the last good state when Bembel is down.
- One path for each record type: a team does not also render the same records with a configuration tool.

## D12. Apache-2.0

**Context.** Bembel is open source and aims at use inside organisations.

**Decision.** Code and documentation use the Apache License 2.0.

**Consequences.**
- One licence for all files of the repository.
- The patent grant of the licence covers contributors and users.

## D13. Explicit set and unset in commands

**Context.** A field that a request leaves out must not reset to a default, and `null` must not mean two things.

**Decision.** A command lists `set` values and `unset` paths. A JSON `null` in `set` is an error.

**Consequences.**
- "Absent" and "remove" never mix.
- Clients send only the fields that they change.
