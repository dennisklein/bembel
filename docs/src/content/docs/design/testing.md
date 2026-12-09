---
title: Testing
description: Test tiers, shared rules, join properties, rule tests, contract tests, integration and chart tests, CI and UI tests.
sidebar:
  order: 14
---

Tests run in tiers. Each pull request runs the fast tiers in less than 15 minutes. Slow tiers run nightly and on release tags.

## Test tiers

| Tier | Content | Needs | Runs | Gates merge |
|---|---|---|---|---|
| Unit | Join core, CEL checker, pack arithmetic, renderers | Rust | Each PR | Yes |
| Property | Generated words, records and command sequences (`proptest`) | Rust; PostgreSQL for state-machine cases | Each PR: 256 pure and 32 database cases. Nightly: 10 000 and 1 000. | Yes |
| Database | `sqlx::test` with the store migrator | PostgreSQL 16 | Each PR | Yes |
| Contract | The server in the test process with PostgreSQL and a fake OIDC issuer; route and registry checks; snapshots; one scenario over REST, CLI and MCP | PostgreSQL 16 | Each PR | Yes |
| UI | Vitest; Playwright with axe-core against a mocked API | Node | PRs that change `ui/` | Yes |
| Integrations | Ansible collection and Cinc cookbook against fake APIs; data collector, bundles and puller in the Rust tests | Python, Ruby | PRs that change `integrations/`; the Rust parts on each PR | Yes |
| Chart | `helm lint`, `helm-unittest`, `kubeconform` | No cluster | PRs that change the chart | Yes |
| Concurrency | Two servers on one database: parallel commands, joins, holds, keys, stops, event reads; see [concurrency tests](#concurrency-tests) | PostgreSQL 16 | Each PR: 3 rounds per scenario. Nightly: 50 rounds. | Yes |
| Cluster | kind, CloudNativePG, the chart, `helm test`, Keycloak | Docker | Nightly, release tags, PR label `e2e` | Releases only |
| Upgrade | Release N-1 migrates and seeds; N migrates and checks the data; the N-1 contract suite runs on the new schema; see [upgrade tests](#upgrade-tests) | PostgreSQL | Changes of migrations or events; releases | Yes |

## Shared rules

- `crates/testkit` is a dev-dependency. It holds the generators, a reference model, `FakeClock`, a seeded `IdSource`, a fake OIDC issuer and the scenario runner.
- All code reads time through a `Clock` trait and makes ULIDs through an `IdSource` trait. A test can advance a `FakeClock` by 14 days and run one reaper pass. Golden files stay stable.
- The tests in `crates/engine/tests` cover the words step, the data step, each conflict type of the forecast, and resolutions with `take: ours` and `take: value`.
- (Later) Each row of the words-step, data-step and conflict tables is one scenario file in `crates/engine/tests/scenarios/`: words, commands on main and branch, the expected forecast.
- Each event payload carries a format version `v`.
- The event corpus in `crates/engine/tests/corpus/<major.minor>/` holds the log of a fixed history of each release and the state of main that it gives. The replay of `spaces.rebuild` reads the corpus of each release and must give the same state.
- The corpus of an older release never changes. `BEMBEL_CORPUS_WRITE=1 cargo test -p bembel-engine --test corpus` writes the corpus of the current release.

## Join properties

Pure properties compare with the reference model. Database properties use a state machine; each case runs on a new space in a migrated test database. The repository commits the `proptest-regressions/` files.

1. A field that the branch did not write equals main after the join. A field that main did not change equals the branch.
2. Equal inputs give an equal forecast hash in two processes.
3. The state after `branches.join` equals the merged result of the forecast.
4. Two branches with disjoint fields give the same main in either join order.
5. A clean forecast never meets a unique or exclusion violation in the join transaction. The histories include branches that swap keys between records.
6. `spaces.rebuild` gives equal state tables of main after any history.
7. A read `as_of` t on main equals the state after the last commit at or before t.
8. The space JSON Schema accepts a record exactly when the engine accepts it.
9. After each join, the findings of main equal a full rule run on main.

Properties 6 and 9 run in `crates/engine/tests/log_props.rs`. The histories use the real commands on main and on branches, with rules that read other records.

## Upgrade tests

`deploy/release/upgrade-test.sh <base>` runs the tier; `mise run test:upgrade` runs it from the last tag. Release N-1 is the last tag `v*` before the commit. Before the first release, it is the base of the pull request or the commit before the push.

| Step | Tree | Does |
|---|---|---|
| 1 | N-1 | `bembel migrate up` on a new database |
| 2 | N-1 | The ignored test `upgrade_seed` in `crates/bembel/tests/upgrade.rs` writes data as a team does: two spaces, one with the network pack, words and records through joins and on main, a branch in review, an open branch |
| 3 | N | `bembel migrate up`, then `bembel migrate status` |
| 4 | N | The ignored test `upgrade_check`: `spaces.rebuild` of each space gives equal state, each record of main reads, each open branch gets a forecast, and a new branch joins |
| 5 | N-1 | The contract suite of N-1 (`bembel-server`, `bembel-contract`, `bembel`, without the concurrency tier), built with the migrations of N |

- Steps 2 and 4 connect as the runtime role `bembel_rt`, as the server does. Thus a table without grants fails the tier.
- A contract migration raises `schema_compat.min_app_version` above N-1. Then step 5 does not run: release N-1 does not start on that schema.
- The workflow `.github/workflows/upgrade.yml` runs for changes of the migrations, the event types, the join events, the replay, the corpus and the tier itself. The release workflow calls it before any publish step.

## Concurrency tests

The tests in `crates/server/tests/concurrency/` run real parallel transactions. Two server states share one database; each has its own engine and its own pool, as two replicas have. A barrier lines up the calls of each round.

| Scenario | Each round checks |
|---|---|
| Two joins of one record, same field and other fields | One join writes. The other gets `409 join.stale`; its next forecast shows the conflict or joins without a lost update. |
| A join and a write on main after the forecast | The join writes after the write only with a new forecast. It never writes on an old read set. |
| A join or a command on main that adds a reference or a facet, beside a join of another space that retires the thing | The write that adds commits before the retire. Or it sees the retire and gives `409 join.stale` or `422 ref.unknown`. |
| Two joins that refer to the thing that the other join retires | One join writes. The other runs again after the deadlock and gives `409 join.stale`, or `409 space.busy`. |
| Holds and allocations on overlapping spans | One wins. The others get `409 pool.exhausted` or `409 pool.overlap`. |
| One idempotency key from several callers | One effect. Each caller gets the same answer. |
| A change set stop beside a join, a new branch, a hold and a second stop | Nothing of the set stays open. Both stops give the stopped set. |
| Writers beside a reader of `events.list` | The reader with the cursor `after` sees each event once, without a gap. |
| Writes on a private branch beside a reader of `events.list` of another person | The feed hides the events of the branch. After the review request the reader gets `branch.review-requested`, never the passed events, and `branches.diff` gives the changes. After a close the branch stays hidden. |
| Serialisation failures, deadlocks, a taken sequence lock | The write runs again as [branch and join](/bembel/design/branch-and-join/#idempotency-and-ordering) says, else `409 space.busy` with `Retry-After`. |

- `BEMBEL_CONCURRENCY_ROUNDS` sets the rounds per scenario (default 3).
- Each test opens up to 15 database connections. The test group `concurrency` in `.config/nextest.toml` runs at most 2 of them at a time, also in `cargo nextest run --workspace`.
- `mise run test:concurrency` runs the tier alone with 50 rounds.

## Rule tests

- Each function of the [CEL reference](/bembel/reference/cel/) has a test in `crates/rules/tests/p4_cel.rs`. Other tests cover absent fields, refused features, the static cost, the runtime budget, the deadline and the size limits.
- Property tests check that the checker never panics and that integer arithmetic gives the result of Rust.
- A property test makes expressions from a grammar (literals, fields, the Bembel functions, comprehensions, growing strings and lists, deep nesting) over random record values. Each check and each evaluation ends without a panic or a stack overflow, within the cost and time limits, with a value or a typed error. An accepted expression never fails as an unknown function or a missing overload. Each PR: 64 cases. Nightly: `PROPTEST_CASES`.
- Table tests cover the known traps: exponential string and list growth, deep nesting in the parser, integer and time overflow, and costly regular expressions.
- Tests read a sensitive field as an agent: records, diffs, forecasts, findings, views and rules. The value is in no answer.
- (Later) The cel-spec conformance files run for the supported features. A list in the test names the excluded files.
- (Later) A fuzz target and a property test check that each expression that passes the checker ends within `rules.eval_timeout` on a worst-case record: lists of 1000 items, 1000 children. 60 s per PR, 1 h nightly.
- (Later) A canary value sits in a sensitive field. Each operation that is open to agents runs as an agent. The canary is in no answer.

## Contract tests

1. Each axum route is in the registry, and each registry entry has a route.
2. A lint rule forbids `fetch`, `XMLHttpRequest`, `EventSource` and `WebSocket` in `ui/src`, except in `ui/src/lib/api/`, which holds the generated client.
3. Snapshot tests cover `openapi.json`, the MCP tool list with its schemas, and `bembel <group> --help`.
4. The OpenAPI document validates against the 3.1 meta-schema, and each component schema against JSON Schema 2020-12.
5. MCP tool names are unique and match `^[a-zA-Z0-9_-]{1,64}$`. At most 25 entries have `mcp`. Each MCP tool is open to agents.
6. One scenario runs the same steps over REST, the CLI and MCP against a running server.
7. An agent gets `403` on each entry with `agents: false`.
8. (Later) A breaking change of the OpenAPI document against the last release fails CI. A check fails when an MCP tool goes away or an input becomes required.
9. (Later) A generated valid input for each operation gives the same engine call through REST, the CLI and MCP.
10. (Later) Only `crates/bembel` depends on `crates/chat`. The full suite passes with the chat off.

## Integration tests

- Ansible:
  - CI copies `integrations/ansible` to `ansible_collections/bembel/core/` and runs `ansible-test sanity` and the `pytest` unit tests on each supported ansible-core (2.16 to 2.22).
  - A test runs `ansible-inventory --list` against a fake Bembel API and compares the result with a golden file.
  - A playbook on `localhost` runs with the fact callback. The test checks the facts that the fake API receives.
  - A field with `{{ lookup('pipe','id') }}` prints as text.
- Ohai: RSpec with WebMock for live fetch, cache fallback and file mode `0600`.
- Data collector: a test turns `run_converge` messages into observations. Another test posts to `chef.data-collector` and checks its body limit.
- Exports: snapshot tests (`insta`) hold the rendered BIND and Kea files. An end-to-end test builds a BIND bundle from records, signs it with a fixed test key, and the puller installs it over HTTP.
- The end-to-end test runs `named-checkconf` and `named-checkzone` when the host has them. Else it checks that each zone file has an SOA record.
- (Later) `named-checkconf -z`, `named-checkzone` and `kea-dhcp4 -t` from the ISC images check each bundle in CI.
- Puller: temporary directories, a fake bundle server, stub check and apply commands. Cases: bad signature, lower generation, failed check, `rollback`.
- Git export: the file sync of `bembel exports sync` into a temporary work tree, also with a link in the work tree.

## Chart tests

- `helm lint --strict` with each file in `deploy/helm/bembel/ci/*.yaml`.
- `helm-unittest` suites in `deploy/helm/bembel/tests/`: pod security context, `automountServiceAccountToken: false`, NetworkPolicy egress, the init container `migrate`, `postgresql.mode: external` renders no `Cluster`, backup off renders no backup objects.
- `helm template | kubeconform -strict` with pinned schemas for the CloudNativePG and Prometheus resources.
- A `values.schema.json`, and a test that bad values fail.
- The nightly cluster tier runs `deploy/dev/restore-test.sh`. It installs cert-manager, the barman-cloud plugin and a SeaweedFS S3 store, and takes a base backup. It restores to a point in time into a new cluster, runs `bembel admin restore-finish` and the smoke test. See [operations](/bembel/design/operations/#development-setup).

## CI

- Database tests run against PostgreSQL 16 as a service container. (Later) Also against the newest PostgreSQL release.
- A build needs no database. The database tests run each SQL query; see [development setup](/bembel/design/operations/#development-setup).
- Tests run with `cargo nextest`.
- The fake OIDC issuer serves discovery, JWKS, token and device endpoints. In CI, Keycloak runs only in the cluster tier.

## UI tests

- Vitest tests the components and the client modules. Playwright tests run against a mocked API, with axe-core (WCAG 2.2 AA) at the end of each test.
- `npm run test:server` runs the page tests against a running server with a real OIDC login. CI does not run it.
- One keyboard-only test per view type follows its keyboard model; see [screens](/bembel/design/screens/#accessibility).
- Before each release, a person checks the main pages with NVDA and Firefox, and with VoiceOver and Safari.
- Chat (Later): a fake OpenAI-compatible gateway replays scripted turns. Tests check the flow, the limits, the held writes and the redaction canary.
