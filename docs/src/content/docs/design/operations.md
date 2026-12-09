---
title: Operations
description: Kubernetes deployment with CloudNativePG, migrations, probes, workers, configuration and credentials, observability, backup and restore, upgrades, security hardening, and the development setup with kind.
sidebar:
  order: 13
---

PostgreSQL holds all state. The server is stateless, so any replica answers any call. Workers run in every replica and coordinate through PostgreSQL.

## Deployment forms

| Form | For | Notes |
|---|---|---|
| Helm chart `deploy/helm/bembel` | Kubernetes | The main form. Needs the CloudNativePG operator in the cluster. |
| Container image `ghcr.io/dennisklein/bembel` | Other container platforms | Same binary, same configuration. |
| Binary and PostgreSQL | Development and tests | `bembel server --config bembel.yaml` with a local PostgreSQL. |

The binary is built with Rust stable (edition 2024). TLS uses `rustls`; the binary links no OpenSSL. The image is a distroless static image that runs as a non-root UID.

## Kubernetes objects

| Object | Purpose |
|---|---|
| Deployment `bembel` | 2 or more replicas of `bembel server`. Rolling update with `maxUnavailable: 0`, `maxSurge: 1`. |
| Service `bembel` | Port 8080 (contract, UI, MCP) and port 9090 (metrics). Only port 8080 is in the Ingress. |
| Ingress (optional) | TLS at the ingress. A Gateway API route is an alternative. |
| `Cluster` `bembel-db` | CloudNativePG, 3 instances, one synchronous replica. Annotation `helm.sh/resource-policy: keep`. |
| `ObjectStore`, `ScheduledBackup` | Backups with the barman-cloud plugin. The `ObjectStore` has `helm.sh/resource-policy: keep`. |
| Init containers `config-check` and `migrate` | `bembel config check --offline`, then `bembel migrate up --wait-db 10m`, before the server starts. |
| PodDisruptionBudget | `minAvailable: 1` (2 replicas) or `replicas - 1`. |
| NetworkPolicy | Ingress from the ingress controller and Prometheus only. Egress to DNS, the database, the OIDC provider, and the hosts of the named credentials. |
| ServiceAccount | No Kubernetes API rights; `automountServiceAccountToken: false`. |
| ServiceMonitor, PodMonitor, PrometheusRule (optional) | Metrics of Bembel and of the database; alerts. |

### Helm values

The [Helm reference](/bembel/reference/helm/) lists all values. Groups: `image`, `replicaCount`, `instance`, `publicUrl`, `auth`, `credentials`, `exports`, `postgresql`, `ingress`, `service`, `config`, `resources`, `networkPolicy`, `metrics`.

### CloudNativePG cluster

```yaml
apiVersion: postgresql.cnpg.io/v1
kind: Cluster
metadata:
  name: bembel-db
  annotations: {helm.sh/resource-policy: keep}
spec:
  instances: 3
  imageName: ghcr.io/cloudnative-pg/postgresql:17@sha256:<digest>   # pinned by digest
  postgresql:
    synchronous: {method: any, number: 1}   # only with 2 or more instances
    parameters: {archive_timeout: "60s", max_connections: "200"}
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
  managed:
    roles:
      - name: bembel_rt
        ensure: present
        login: true
        passwordSecret: {name: bembel-db-runtime}
  plugins:
    - name: barman-cloud.cloudnative-pg.io
      isWALArchiver: true
      parameters: {barmanObjectName: bembel-s3}
```

- The server connects to the `bembel-db-rw` Service as `bembel_rt`. TLS mode `verify-full`. The pod mounts only `ca.crt` of the CA secret of the cluster.
- The owner role `bembel` owns the schema and runs only `bembel migrate up`. The runtime role `bembel_rt` has DML on state tables and only `SELECT` and `INSERT` on `event`, `audit` and `audit_access`. Neither role is a superuser.
- Runtime partition DDL runs through `SECURITY DEFINER` functions of `bembel`: the `event` partition of a new space, `observation` partitions, monthly `audit` partitions, and the drop of old partitions for retention. Each function checks its bounds.
- The chart supports PostgreSQL 16 or later. Prerequisites: the CloudNativePG operator, cert-manager, and the barman-cloud plugin next to the operator.
- A PostgreSQL major upgrade changes the image major. CloudNativePG runs it offline. Take a backup and plan downtime.

## Migrations

- Migrations are SQL files in `crates/store/migrations`. The binary embeds them (`sqlx::migrate!`).
- The init container `migrate` runs `bembel migrate up` under a PostgreSQL advisory lock. Other pods wait on the lock. No Helm hook runs migrations.
- Each migration follows expand and contract. Release N adds; a later release removes what N stopped to use.
- The table `schema_compat` holds `min_app_version`. Only a contract migration raises it.
- There are no down migrations. A rollback uses the previous image; the schema stays.
- The migrator ignores applied migrations that it does not know, so an older image runs after a rollback. Compatibility comes only from `schema_compat.min_app_version`.

## Probes and shutdown

| Probe | Path | Passes when |
|---|---|---|
| Liveness | `/livez` | The process answers. It does not test the database. |
| Readiness | `/readyz` | Startup is done; the replica does not drain; the last schema check passed: the schema is at least the version that the binary needs, and the binary is at least `min_app_version`. The check runs at start and every 30 s; the probe reads the cached result. |
| Startup | `/livez` | Within 60 s. |

On `SIGTERM` the replica fails `/readyz`, waits up to 30 s for running calls, releases its leases, stops the workers within 10 s, and exits. `terminationGracePeriodSeconds: 60`. `preStop` uses the `sleep` action for 5 s, because the image has no shell.

A database error gives `503 server.unavailable` from the server, not from the probe. When a part is down:

| Part down | Effect |
|---|---|
| Bembel | DNS and DHCP servers keep the last bundle; Ohai and Ansible use their last good files. Facts wait in spool files. Export builds resume from the outbox. |
| OIDC provider | Sessions and `bmb_*` tokens work. New logins fail. |
| Database | All calls answer `503`. |
| LLM gateway (Later) | No chat. Nothing else changes. |

## Scaling and workers

Each replica runs the contract and all workers as tokio tasks. No replica is a leader. Each worker takes the lease with its name at each run; only the replica that holds the lease does the run.

| Worker | Unit of work | Coordination | Interval |
|---|---|---|---|
| Export builder | Each export target with a change since its last build and the trigger `join` | Lease `export-builder`, and a lease `export:<space>/<target>` for each build | 30 s |
| Outbox reader | Committed outbox rows of joins, in batches of 500, for the export builder | Lease `outbox`, `FOR UPDATE SKIP LOCKED` | 5 s |
| Rule runner | Full run of main of each space whose last full run is 24 hours old or older | Lease `rules.full_run` | Checks each hour; each space once a day |
| Drift sweep | Drift that became due or ended | Lease `drift.sweep` | 60 s |
| Partition keeper | New `audit` and `observation` partitions; drop of partitions older than `audit.retention`, `audit.access_retention` and `observations.retention` | Lease `partitions` | 1 hour |
| Reaper | Holds, sessions, tokens, idempotency keys, outbox rows, lost long-running operations, agent branches; the gauges of open branches and active holds | Lease `reaper`; `FOR UPDATE SKIP LOCKED`, 500 rows | 60 s |
| Webhook sender | The next event of each webhook and space; due redeliveries | Lease `webhook-sender`; `FOR UPDATE SKIP LOCKED` on the cursor row of each webhook and space | 5 s |
| Adapter runner (Later) | One adapter | Lease `adapter:<name>` | Trigger or poll interval |
| Projector (Later) | Event logs of all spaces | Lease `projector` | At once, poll 5 s |

The reaper (Later) also removes old inbox rows and chat turns.

- A lease is a row in `job_lease` with a holder, a `generation` and an end time in database time. It lives 2 minutes, or one period and 30 s for a worker with a longer period. The holder renews it at each run.
- Each take by a new holder raises `generation`. At `SIGTERM` the replica gives its leases back.
- Each write of the holder checks holder and generation in its transaction, before the commit: engine writes, export builds, outbox batches, drift sweeps and webhook attempts. A holder that lost its lease rolls back. The plain deletes of the reaper and the partition keeper skip the check; a second run deletes nothing more.
- Scale the Deployment by load. Two replicas are enough for most departments.
- Replicas add read capacity. Writes of one space serialise.
- Each replica has a pool of `db.max_conns` (20) and one connection for `LISTEN`. Rule: `replicas × (db.max_conns + 1) + 10 ≤ max_connections`.

## Configuration

The server reads one YAML file. Precedence: command-line flags, then environment variables, then the file, then defaults. A secret never sits in the file; a `*_file` key names the file that holds it.

Environment variables use the prefix `BEMBEL_` and `__` between levels: `db.max_conns` is `BEMBEL_DB__MAX_CONNS`.

The [configuration reference](/bembel/reference/config/) lists all keys with defaults.

`bembel config check` loads the file and the secret files, connects to the database, and reads the discovery document of the issuer. With `--offline` it checks only the file and the secret files; the init container uses this form. At run time a failed dependency gives a log warning and the gauge `bembel_dependency_up{dependency}`.

### Credentials

Outbound secrets are named credentials in the configuration or the Helm values.

```yaml
credentials:
  git-cluster-state:
    file: /run/secrets/bembel/cred/git-cluster-state
    allowed_hosts: [git.example.org]
    spaces: [cfg]
```

- A declaration names a credential: `credential: git-cluster-state`. `exports.put` refuses an unknown name and a space outside `spaces`.
- An empty `spaces` list allows the credential in every space.
- The server never reads a path from a declaration.
- `exports.put` refuses a `push.url` whose host is not in `allowed_hosts` of the credential of the target. Each target names its own credential, so `allowed_hosts` applies per target.
- (Later) `adapters.put` follows the same rule.
- The OIDC client has a time limit and follows no redirect.

### Outbound calls

One outbound HTTP client sends all other calls of the server: webhook deliveries, data bag writes and merge requests.

```text
URL ──► scheme https? user info? host in allowed_hosts?
         │
         ▼
resolve the host ──► each address: denied? ──yes──► refuse the whole call
         │ no
         ▼
connect to a checked address ──► no proxy, no redirect, time limit, body limit
```

| Class | Ranges | Reachable |
|---|---|---|
| Special | Loopback, link-local (also `169.254.169.254`), `0.0.0.0/8`, multicast, documentation and benchmark ranges, `::/96`, `fe80::/10`, `ff00::/8`. IPv4-mapped and NAT64 addresses count as their IPv4 address. | Never |
| Database | The addresses of `db.host` | Never |
| Cluster | `outbound.deny`: set the pod and service ranges | Never |
| Private | `10.0.0.0/8`, `100.64.0.0/10`, `172.16.0.0/12`, `192.168.0.0/16`, `fc00::/7` | Only the ranges in `outbound.allow_private` |

- One denied address of a name denies the call, also when other addresses are allowed. This stops a name that resolves to a public and a private address.
- A redirect answer (`3xx`) is the answer: the client never follows it.
- A credential sends only to the hosts of its `allowed_hosts`. An empty list allows no host.
- The metric `bembel_outbound_calls_total{purpose,result}` counts the calls. `denied` shows a refusal by the deny list or the host list.

### Secret files

The server reads each secret file at a fixed time. A changed file that the server reads only once needs a restart.

| Key | The server reads it | After a change of the file |
|---|---|---|
| `db.user_file`, `db.password_file` | At start and every 30 s | No restart. New connections use the new credentials; open connections stay. Keep the old password valid until each replica logs the change. |
| `db.ssl_root_cert_file` | For each new database connection | No restart |
| `auth.client_secret_file` | At each login | No restart |
| `auth.session_key_file` | Once, at start | Restart. The new key opens no session and no login of the old key, so all persons log in again. |
| `exports.signing_key_file` | At each build | No restart. First give the pullers the new key as a second trusted key. |
| `credentials.<name>.file` | For each outbound call | No restart |
| `webhooks.secret_key_file` | For each delivery and each webhook operation | No restart. A new key cannot open the old secrets: rotate the secret of each webhook. |

The session key stays a restart: a reload would change the key of one replica before the others, and the sessions of the old key would fail on that replica only. Kubernetes updates a mounted secret file after a change of the secret; the chart mounts no file with `subPath`.

On Kubernetes, a restart is a rolling update. With `maxUnavailable: 0` the replicas keep answering:

```sh
kubectl rollout restart deployment/bembel
kubectl rollout status deployment/bembel
```

## Observability

### Metrics

Prometheus metrics on `:9090/metrics`. The label `route` is the route template, never the real path. The [configuration reference](/bembel/reference/config/#metrics) lists the metrics.

| Alert | Condition |
|---|---|
| `BembelDown` | No replica ready for 5 minutes |
| `BembelExportNotPulled` | A target not pulled for 15 minutes |
| `BembelBackupMissing` | No completed backup in 26 hours |
| `BembelWalArchiveFailing` | WAL archiving failed in the last 15 minutes, or no WAL archived for 15 minutes |
| `BembelDbReplicaLag` | Replica lag over 60 s for 10 minutes |

### Logs and traces

Logs are JSON lines on stdout, in the JSON form of `tracing-subscriber`. With `log.format: text` they are text lines. Each call gives one line:

```json
{"timestamp":"2025-01-15T10:00:00.000000Z","level":"INFO",
 "fields":{"message":"call","status":200,"duration_ms":13,"subject_kind":"person"},
 "target":"bembel_server::dispatch",
 "span":{"call_id":"call_01JF5B2X9Q","op":"spaces.get","route":"/v1/spaces/{space}","trace_id":"","name":"call"},
 "spans":[]}
```

| Key | Content |
|---|---|
| `fields.status`, `fields.duration_ms` | The HTTP status and the time of the call |
| `fields.subject_kind` | `person`, `service` or `agent`. Absent when the call has no subject. |
| `fields.subject` | The subject. Only for status 401, 403, 429 and 5xx. |
| `span.call_id`, `span.op`, `span.route` | The call id, the operation and the route template |
| `span.trace_id` | The trace id of the call: the one of the `traceparent` header, or a new one when traces are on. Else empty. |

- Logs never hold record values, tokens, prompts or secret references.
- With `tracing.otlp_endpoint`, the span of each call goes to that endpoint over OTLP/HTTP (protobuf), in batches. The `OTEL_BSP_*` variables of the OpenTelemetry SDK set the batches.
- A call with a valid `traceparent` header is a child of that span. The trace carries the call id, the operation and the route template; it carries no subject and no log events.
- The NetworkPolicy of the chart blocks the collector. Add a rule for it in `networkPolicy.extraEgress`, for example TCP 4318.
- The log pipeline keeps logs for at most 14 days.

## Backup and restore

| Item | Value |
|---|---|
| Base backup | Daily, kept 30 days |
| WAL archive | Continuous, to the object store |
| Recovery point after a node failure | 0 (synchronous replica) |
| Recovery point after a total loss | The last archived WAL. `archive_timeout: 60s` keeps it near 1 minute. |

Restore to a point in time:

1. `helm upgrade` with `replicaCount=0`, a new `postgresql.cnpg.name` (for example `bembel-db-r1`), `postgresql.cnpg.recovery.enabled=true` and `postgresql.cnpg.recovery.targetTime=<time>`. The time is RFC 3339, for example `2026-01-31T12:00:00Z`.
2. Wait until the new cluster is healthy: `kubectl cnpg status bembel-db-r1`.
3. Run `bembel migrate status` and `bembel admin check` against it. No replica runs, so `deploy/helm/run-once.sh` runs each command in a new pod with the pod template of the Deployment.
4. Run `bembel admin restore-finish`. It raises the `last_seq` of each space by 1 000 000 and appends one `space.restored` event per space. A cursor inside the gap gets `410 Gone`.
5. Scale up: `helm upgrade` with the same values, but without `replicaCount=0`.
6. Wait for one pull of each puller, then build all exports. Delete the old cluster after the first backup of the new one.

```sh
helm upgrade bembel deploy/helm/bembel -f values.yaml \
  --set replicaCount=0 \
  --set postgresql.cnpg.name=bembel-db-r1 \
  --set postgresql.cnpg.recovery.enabled=true \
  --set postgresql.cnpg.recovery.targetTime=2026-01-31T12:00:00Z
kubectl cnpg status bembel-db-r1
deploy/helm/run-once.sh --owner migrate status
deploy/helm/run-once.sh admin check
deploy/helm/run-once.sh admin restore-finish
helm upgrade bembel deploy/helm/bembel -f values.yaml \
  --set postgresql.cnpg.name=bembel-db-r1 \
  --set postgresql.cnpg.recovery.enabled=true \
  --set postgresql.cnpg.recovery.targetTime=2026-01-31T12:00:00Z
```

Some S3 stores refuse the checksums that new S3 clients send. Then set `postgresql.cnpg.backup.sidecarEnv` to `AWS_REQUEST_CHECKSUM_CALCULATION=when_required` and `AWS_RESPONSE_CHECKSUM_VALIDATION=when_required`.

:::note[Later]
Undo of one space is a revert branch.
:::

Not in the database: the configuration, the secrets, the export signing key, the OIDC provider data. Keep them in git and in the secret store. Test a restore each month.

## Upgrade

1. Read the release notes. Upgrade one minor release at a time.
2. Take a backup with `kubectl cnpg backup bembel-db` and wait until it completes.
3. `helm upgrade bembel deploy/helm/bembel -f values.yaml`. The init container migrates first.
4. The rolling update replaces the replicas. Old and new replicas run together on the expanded schema.
5. `helm test bembel` runs a smoke test.

## Security hardening

| Area | Rule |
|---|---|
| Access | Default deny. No anonymous access except the probes, the login paths and the UI files. No default credentials. |
| TLS | TLS 1.2 or 1.3 at the ingress; HSTS. `verify-full` to the database. |
| Pods | Non-root, read-only root file system, no capabilities, `seccompProfile: RuntimeDefault`, no service account token. |
| Secrets | Files from Kubernetes secrets. Some files need a restart after a change; see [secret files](#secret-files). |
| UI headers | `Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; font-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: same-origin`. The slot (Later) adds `frame-src <slot.origin>`. |
| Calls | Rate limits per subject; body and time limits; bounded queries and CEL costs. |
| Data | Database constraints for uniqueness and no overlap. The runtime role has no DDL. Event and audit logs are append-only for it. |
| Outbound | Named [credentials](#credentials) only. One [outbound client](#outbound-calls) with a deny list and checked addresses. No client follows a redirect. |
| Supply chain | `cargo audit` and `cargo deny` in CI; SBOM for the binary and the image; signed images and chart (cosign, keyless). |

## Development setup

mise installs the tools and runs the tasks. There is no Makefile.

`mise.toml` pins an exact version of each tool, also `cargo:cargo-nextest`. CI and development use the same versions.

```toml
# mise.toml (excerpt)
[tasks.build]
run = "deploy/dev/build.sh"   # npm ci and build in ui/, then cargo build --release --locked -p bembel

[tasks."dev:up"]
run = "deploy/dev/up.sh"

[tasks."dev:down"]
run = "deploy/dev/down.sh"

[tasks."dev:restore-test"]
run = "deploy/dev/restore-test.sh"
```

| Task | Does |
|---|---|
| `mise run build` | Builds the UI when `ui/package.json` exists, then the binary with the UI embedded (`rust-embed`). |
| `mise run test` | `cargo nextest run` and the UI tests; see [testing](/bembel/design/testing/). |
| `mise run test:concurrency` | The concurrency tier alone, 50 rounds per scenario; see [testing](/bembel/design/testing/#concurrency-tests). |
| `mise run test:upgrade` | The upgrade tier from the last tag; see [testing](/bembel/design/testing/#upgrade-tests). |
| `mise run test:chart`, `test:integrations` | The chart checks; the tests of the Ansible collection and the Cinc cookbook. |
| `mise run lint` | `cargo fmt --check`, `cargo clippy -D warnings`, UI lint, `helm lint --strict`, `ansible-test sanity` for the Ansible collection, `rubocop` for the Ohai plugin. |
| `mise run docs` | Builds this site. |
| `mise run db:up`, `db:down` | Starts a PostgreSQL container for local mode and applies the migrations, or removes the container. |
| `mise run dev:up` | Creates the kind cluster `bembel-dev` (see below). |
| `mise run dev:down` | Deletes the kind cluster. |
| `mise run dev:restore-test` | Tests a backup and a restore in the kind cluster (see below). |

The SQL queries are checked at run time. The database tests run each query, so a build needs no database.

`mise run dev:up` does these steps:

1. Create the kind cluster `bembel-dev` from `deploy/dev/kind.yaml`, with one node. It maps node port 30080 to host port 8080 (Bembel) and 30180 to 8180 (Keycloak).
2. Install the CloudNativePG operator from its release manifest, at a pinned version. Backup is off, so no barman-cloud plugin.
3. Install a Keycloak in dev mode with the realm `deploy/dev/realm.json`: test persons and groups. `KC_HOSTNAME` is `http://localhost:8180`.
4. Build the image `bembel:dev` and load it with `kind load docker-image`.
5. Install the chart with `deploy/dev/values.yaml`: 1 replica, 1 database instance, no backup, ingress off, `service: {type: NodePort, nodePort: 30080}`, `publicUrl: http://localhost:8080`. The config sets `auth.issuer: http://localhost:8180/realms/dev`, `auth.discovery_url` to the Keycloak Service in the cluster, and `auth.allow_http_issuer: true`.
6. Run `bembel admin bootstrap --team infra --oidc-group bembel-admins` in the cluster and print the URL.

`mise run dev:restore-test` (`deploy/dev/restore-test.sh`) tests backup and restore in a new cluster from `dev:up`. The nightly cluster tier runs it after the smoke test. It does these steps:

1. Install cert-manager and the barman-cloud plugin from their release manifests, at pinned versions.
2. Start a SeaweedFS S3 store from `deploy/dev/seaweedfs.yaml`, with the bucket `bembel-backup`.
3. Upgrade the chart with `deploy/dev/backup-values.yaml`: backup on. Wait for the WAL archive, then take a base backup.
4. Write one mark before a target time and one mark after it. Wait until the WAL of the second mark is in the archive.
5. Restore to the target time into `bembel-db-r1` with `replicaCount=0`. The first mark must be there, the second must not.
6. Run `migrate status`, `admin check` and `admin restore-finish` with `deploy/helm/run-once.sh`.
7. Scale up. The team `infra` of the backup must own the landscape. Then run the smoke test.

Local mode without Kubernetes: `mise run db:up` starts PostgreSQL and applies the migrations. Then run `cargo run -p bembel -- server --config deploy/dev/bembel.local.yaml`. Tests: see [testing](/bembel/design/testing/).
