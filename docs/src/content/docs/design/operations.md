---
title: Operations
description: Kubernetes deployment with CloudNativePG, configuration, observability, upgrades, backup and restore, security hardening, and the development setup with kind.
sidebar:
  order: 12
---

PostgreSQL holds all state. The server is stateless, so any replica answers any call. Workers run in every replica and coordinate through PostgreSQL.

## Deployment forms

| Form | For | Notes |
|---|---|---|
| Helm chart `deploy/helm/bembel` | Kubernetes | The main form. Needs the CloudNativePG operator in the cluster. |
| Container image `ghcr.io/dennisklein/bembel` | Other container platforms | Same binary, same configuration. |
| Binary and PostgreSQL | Development and tests | `bembel server --config bembel.yaml` with a local PostgreSQL. |

The binary is built with Rust stable (edition 2024). TLS uses `rustls`; the binary links no OpenSSL. The image is a distroless static image with a non-root user.

## Kubernetes objects

| Object | Purpose |
|---|---|
| Deployment `bembel` | 2 or more replicas of `bembel server`. Rolling update with `maxUnavailable: 0`, `maxSurge: 1`. |
| Service `bembel` | Port 8080 (contract, UI, MCP) and port 9090 (metrics). |
| Ingress (optional) | TLS at the edge. A Gateway API route is an alternative. |
| `Cluster` `bembel-db` | CloudNativePG, 3 instances, one synchronous replica. |
| `ObjectStore`, `ScheduledBackup` | Backups with the barman-cloud plugin. |
| Job `bembel-migrate` | Helm hook `post-install,pre-upgrade`: `bembel migrate up`. |
| PodDisruptionBudget | `minAvailable: 1` (2 replicas) or `replicas - 1`. |
| NetworkPolicy | Ingress from the ingress controller and Prometheus only. Egress to DNS, the database, the OIDC provider, and the hosts of enabled features. |
| ServiceAccount | No Kubernetes API rights; `automountServiceAccountToken: false`. |
| ServiceMonitor, PrometheusRule (optional) | Metrics and alerts. |

### Helm values

```yaml
image:
  repository: ghcr.io/dennisklein/bembel
  tag: ""                          # default: chart appVersion
replicaCount: 2
instance: dc1
publicUrl: https://bembel.example.org
auth:
  issuer: https://id.example.org/realms/main
  clientId: bembel
  clientSecret: {existingSecret: bembel-oidc, key: client-secret}
  sessionKey: {existingSecret: bembel-session, key: key}
exports:
  signingKey: {existingSecret: bembel-export-key, key: ed25519.pem, keyId: export-1}
chat:
  enabled: false
  endpoint: ""
  model: ""
  apiKey: {existingSecret: "", key: ""}
postgresql:
  mode: cnpg                        # cnpg | external
  cnpg:
    instances: 3
    storage: {size: 20Gi, storageClass: ""}
    backup:
      enabled: true
      destinationPath: s3://bembel-backup/
      endpointURL: https://s3.example.org
      credentials: {existingSecret: bembel-s3}
      schedule: "0 0 1 * * *"
      retention: 30d
  external:
    existingSecret: ""              # key: url
ingress:
  enabled: false
  className: ""
  host: bembel.example.org
  tlsSecret: ""
config: {}                          # more keys for bembel.yaml
resources:
  requests: {cpu: 250m, memory: 256Mi}
  limits: {memory: 512Mi}
networkPolicy: {enabled: true, extraEgress: []}
metrics: {serviceMonitor: false, prometheusRule: false}
```

### CloudNativePG cluster

```yaml
apiVersion: postgresql.cnpg.io/v1
kind: Cluster
metadata:
  name: bembel-db
spec:
  instances: 3
  imageName: ghcr.io/cloudnative-pg/postgresql:17
  postgresql:
    synchronous: {method: any, number: 1}
  storage: {size: 20Gi}
  affinity:
    enablePodAntiAffinity: true
    topologyKey: kubernetes.io/hostname
  bootstrap:
    initdb:
      database: bembel
      owner: bembel
      postInitApplicationSQL:
        - CREATE EXTENSION IF NOT EXISTS btree_gist
  plugins:
    - name: barman-cloud.cloudnative-pg.io
      isWALArchiver: true
      parameters: {barmanObjectName: bembel-s3}
```

- The server connects to the `bembel-db-rw` Service with the secret `bembel-db-app`. TLS mode `verify-full` with the CA secret of the cluster.
- The application user owns the schema. The server never runs as a superuser.
- The chart supports PostgreSQL 16 or later. The barman-cloud plugin must be installed next to the operator.

## Migrations

- Migrations are SQL files in `crates/store/migrations`. The binary embeds them (`sqlx::migrate!`).
- `bembel migrate up` applies them under a PostgreSQL advisory lock. A second Job waits.
- Each migration follows expand and contract. Release N adds; a later release removes what N stopped to use.
- The table `schema_compat` holds `min_app_version`. Only a contract migration raises it.
- There are no down migrations. A rollback uses the previous image; the schema stays.

## Probes and shutdown

| Probe | Path | Passes when |
|---|---|---|
| Liveness | `/livez` | The process answers. It does not test the database. |
| Readiness | `/readyz` | `SELECT 1` answers within 500 ms; the schema is at least the version that the binary needs; the binary is at least `min_app_version`. |
| Startup | `/livez` | Within 60 s. |

On `SIGTERM` the replica fails `/readyz`, closes SSE streams with `retry: 2000`, waits up to 30 s for running calls, stops the workers within 10 s, and exits. `terminationGracePeriodSeconds: 60` with a `preStop` sleep of 5 s.

## Scaling and workers

Each replica runs the contract and all workers as tokio tasks. No replica is a leader.

| Worker | Unit of work | Coordination | Interval |
|---|---|---|---|
| Feed stamper | Committed outbox rows | Row lock on a counter row | `NOTIFY`, else 1 s |
| Webhook sender | Stamped events per webhook | `FOR UPDATE SKIP LOCKED` on the cursor row of the webhook | At once, poll 5 s |
| Export builder | One export target | Lease `export:<space>/<target>` | After a join; poll 30 s |
| Adapter runner | One adapter | Lease `adapter:<name>` | Trigger or poll interval |
| Projector | Feed events | Lease `projector` | At once, poll 5 s |
| Rule runner | Full run of one space | Lease `rules:<space>` | Nightly |
| Reaper | Holds, idempotency keys, sessions, observation partitions, agent branches | `FOR UPDATE SKIP LOCKED`, 500 rows | 60 s |

- A lease is a row in `job_lease` with a holder and an end time (TTL 2 minutes). The holder renews it every 30 s.
- Scale the Deployment by load. Two replicas are enough for most departments.
- Each replica has a connection pool of 20 and one extra connection for `LISTEN`.

## Configuration

The server reads one YAML file. Precedence: command-line flags, then environment variables, then the file, then defaults. A secret never sits in the file; a `*_file` key names the file that holds it.

Environment variables use the prefix `BEMBEL_` and `__` between levels: `db.max_conns` is `BEMBEL_DB__MAX_CONNS`.

```yaml
# /etc/bembel/bembel.yaml
instance: dc1
public_url: https://bembel.example.org
listen: ":8080"
metrics_listen: ":9090"
db:
  url_file: /run/secrets/db/uri
  max_conns: 20
  statement_timeout: 15s
auth:
  issuer: https://id.example.org/realms/main
  client_id: bembel
  client_secret_file: /run/secrets/oidc/client-secret
  groups_claim: groups
  session_key_file: /run/secrets/session/key
  person_token_max_idle: 90d
  trusted_issuers: []
secrets:
  schemes: [vault, k8s]
exports:
  signing_key_file: /run/secrets/export/ed25519.pem
  key_id: export-1
webhooks:
  allow_private: []
limits:
  calls_per_second: 50
  commands_per_second: 10
  body_bytes: 4194304
rules:
  max_static_cost: 1000000
  max_runtime_cost: 100000
  eval_timeout: 50ms
  command_timeout: 2s
join:
  max_records: 100000
  timeout: 60s
  rules_timeout: 30s
  bulk_threshold: 50
agents:
  max_open_branches: 20
  branch_idle: 30d
feed:
  retention: 30d
observations:
  retention: 30d
audit:
  retention: ""                     # empty: keep for ever
chat:
  enabled: false
log:
  level: info
  format: json
tracing:
  otlp_endpoint: ""
```

`bembel config check` loads the file, connects to the database, reads the discovery document of the issuer, and tests the chat endpoint when it is set. The chart runs it in an init container.

## Observability

### Metrics

Prometheus metrics on `:9090/metrics`. The label `route` is the route template, never the real path.

| Metric | Type | Labels |
|---|---|---|
| `bembel_http_requests_total` | counter | `route`, `method`, `code` |
| `bembel_http_request_duration_seconds` | histogram | `route` |
| `bembel_commands_total` | counter | `space`, `op`, `result` |
| `bembel_joins_total` | counter | `space`, `result` |
| `bembel_join_duration_seconds` | histogram | `space` |
| `bembel_rule_evaluations_total` | counter | `result` (`pass`, `finding`, `error`, `cost`) |
| `bembel_open_branches` | gauge | `space` |
| `bembel_active_holds` | gauge | `space` |
| `bembel_observations_total` | counter | `space`, `source`, `result` |
| `bembel_feed_lag_seconds` | gauge | — |
| `bembel_webhook_deliveries_total` | counter | `result` |
| `bembel_export_builds_total` | counter | `target`, `result` |
| `bembel_export_last_pull_timestamp_seconds` | gauge | `target` |
| `bembel_adapter_lag_seconds` | gauge | `adapter` |
| `bembel_db_pool_connections` | gauge | `state` |
| `bembel_chat_tokens_total` | counter | `kind` (only with the chat) |

| Alert | Condition |
|---|---|
| `BembelDown` | No replica ready for 5 minutes |
| `BembelFeedLag` | `bembel_feed_lag_seconds > 60` for 10 minutes |
| `BembelWebhookFailing` | Failure rate over 50 % for 30 minutes |
| `BembelExportNotPulled` | A target not pulled for 15 minutes |
| `BembelAdapterStale` | Adapter lag over 3 × its interval |
| `BembelBackupMissing` | No completed backup in 26 hours |

### Logs and traces

- Logs are JSON lines on stdout from `tracing`. Fields: `time`, `level`, `msg`, `call_id`, `route`, `status`, `duration_ms`, `space`, `op`, `subject`, `trace_id`.
- Logs never hold record values, tokens, prompts or secret references.
- OpenTelemetry traces go to `tracing.otlp_endpoint` when it is set.

## Backup and restore

| Item | Value |
|---|---|
| Base backup | Daily, kept 30 days |
| WAL archive | Continuous, to the object store |
| Recovery point after a node failure | 0 (synchronous replica) |
| Recovery point after a total loss | The last archived WAL, usually under 1 minute |

Restore to a point in time:

1. Scale the Deployment to 0.
2. Create a new `Cluster` with `bootstrap.recovery` and a `recoveryTarget.targetTime`.
3. Run `bembel migrate status` and `bembel admin check` against it.
4. Point the chart at the new cluster. Scale up.
5. Build all exports. The build after a restore works as a pin: snapshots and serials go above those that the agents report.

Not in the database: the configuration, the secrets, the export signing key, the OIDC provider data. Keep them in git and in the secret store. Test a restore each month.

## Upgrade

1. Read the release notes. Upgrade one minor release at a time.
2. Take a backup and wait until it completes.
3. `helm upgrade bembel deploy/helm/bembel -f values.yaml`. The hook Job migrates first.
4. The rolling update replaces the replicas. Old and new replicas run together on the expanded schema.
5. `helm test bembel` runs a smoke test.

## Security hardening

| Area | Rule |
|---|---|
| Access | Default deny. No anonymous access except the probes and the login paths. No default credentials. |
| TLS | TLS 1.2 or 1.3 at the ingress; HSTS. `verify-full` to the database. |
| Pods | Non-root, read-only root file system, no capabilities, `seccompProfile: RuntimeDefault`, no service account token. |
| Secrets | Files from Kubernetes secrets. Re-read on `SIGHUP` and every 5 minutes. |
| UI headers | `Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; font-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: same-origin`. |
| Calls | Rate limits per subject; body and time limits; bounded queries and CEL costs. |
| Data | Database constraints for uniqueness and no overlap. Event log and audit log append-only. |
| Webhooks | `https` only; private ranges refused unless listed. |
| Supply chain | `cargo audit` and `cargo deny` in CI; SBOM for the binary and the image; signed images and chart (cosign, keyless). |

## Development setup

mise installs the tools and runs the tasks. There is no Makefile.

```toml
# mise.toml (excerpt)
[tools]
rust = "stable"
node = "22"
python = "3.12"
kind = "latest"
kubectl = "latest"
helm = "latest"

[tasks.build]
run = "npm --prefix ui ci && npm --prefix ui run build && cargo build --release"

[tasks."dev:up"]
run = "deploy/dev/up.sh"

[tasks."dev:down"]
run = "kind delete cluster --name bembel-dev"
```

| Task | Does |
|---|---|
| `mise run build` | Builds the UI, then the binary with the UI embedded (`rust-embed`). |
| `mise run test` | `cargo test` against a local PostgreSQL; UI tests. |
| `mise run lint` | `cargo fmt --check`, `cargo clippy -D warnings`, UI lint, `helm lint`, `ansible-lint`, `rubocop` for the Ohai plugin. |
| `mise run docs` | Builds this site. |
| `mise run db:up`, `db:down` | Starts or stops a PostgreSQL container for local mode. |
| `mise run dev:up` | Creates the kind cluster `bembel-dev` (see below). |
| `mise run dev:down` | Deletes the kind cluster. |

`mise run dev:up` does these steps:

1. Create the kind cluster `bembel-dev` with one node and port 8080 mapped to the host.
2. Install the CloudNativePG operator from its release manifest, at a pinned version, and the barman-cloud plugin.
3. Install a Keycloak in dev mode with the realm `deploy/dev/realm.json`: test persons and groups.
4. Build the image `bembel:dev` and load it with `kind load docker-image`.
5. Install the chart with `deploy/dev/values.yaml`: 1 replica, 1 database instance, no backup, ingress off, a NodePort.
6. Run `bembel admin bootstrap --team platform` in the cluster and print the URL.

Local mode without Kubernetes: `mise run db:up`, then `cargo run -- migrate up` and `cargo run -- server --config deploy/dev/bembel.yaml`. Tests that need a database use `sqlx::test`, which makes one database per test.
