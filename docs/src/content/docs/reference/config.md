---
title: Configuration
description: All keys of bembel.yaml with their defaults and meaning, the environment variables and the metrics.
sidebar:
  order: 4
---

The server and the operator commands read one YAML file, `bembel.yaml`. The flag `--config` or the variable `BEMBEL_CONFIG` names it. For the rules of secret files, see [operations](/bembel/design/operations/#configuration).

## Sources

The last source in this list wins:

1. The defaults below.
2. The file `bembel.yaml`.
3. Environment variables. The name is `BEMBEL_` and the key in capitals, with `__` between levels: `db.max_conns` is `BEMBEL_DB__MAX_CONNS`.
4. Command-line flags.

A key that the file does not know is an error. To check a file, run `bembel config check`; see the [CLI](/bembel/reference/cli/#bembel-config-check).

The file and the values of the variables are YAML:

- `yes`, `no`, `on` and `off` are text. Only `true` and `false` are booleans.
- A number with a leading zero (`0001`), an underscore (`1_000`) or an upper case prefix (`0XFF`) is text. Thus `exports.key_id: 0001` keeps its digits.
- A key that is twice in one map keeps its last value. The other map is not merged into it.

## Defaults

<!-- generated: defaults -->
```yaml
# bembel.yaml with all defaults
instance: dc1
public_url: https://bembel.example.org
listen: ":8080"
metrics_listen: ":9090"
db:
  host: bembel-db-rw
  port: 5432
  name: bembel
  user_file: /run/secrets/db/username
  password_file: /run/secrets/db/password
  ssl_mode: verify-full
  ssl_root_cert_file: /run/secrets/db/ca.crt
  max_conns: 20
  statement_timeout: 15s
auth:
  issuer: ""
  discovery_url: ""
  allow_http_issuer: false
  client_id: bembel
  client_secret_file: /run/secrets/oidc/client-secret
  groups_claim: groups
  session_key_file: /run/secrets/session/key
  person_token_max_idle: 30d
  trusted_issuers: []
credentials: {}
secret_ref_schemes:
- vault
- k8s
exports:
  signing_key_file: /run/secrets/export/ed25519.pem
  key_id: export-1
outbound:
  allow_private: []
  deny: []
webhooks:
  secret_key_file: ""
  delivery_retention: 30d
limits:
  calls_per_second: 50
  commands_per_second: 10
  body_bytes: 4194304
  collector_body_bytes: 16777216
  import_body_bytes: 67108864
  lock_wait: 5s
query:
  timeout: 5s
  max_scan: 10000
  max_sort: 5000
rules:
  max_static_cost: 1000000
  max_runtime_cost: 100000
  eval_timeout: 50ms
  command_timeout: 2s
join:
  max_records: 20000
  timeout: 25s
  rules_timeout: 20s
  bulk_threshold: 50
agents:
  max_open_branches: 20
  branch_idle: 30d
outbox:
  retention: 7d
observations:
  retention: 30d
audit:
  retention: 365d
  access_retention: 90d
adapters:
  inbox_retention: 14d
atlas:
  enabled: false
ui:
  help_url: ""
  accessibility_statement_url: ""
  feedback_url: ""
slot:
  origin: ""
chat:
  enabled: false
  endpoint: ""
  model: ""
  context_tokens: 0
  api_key_file: ""
  ca_file: ""
  timeout: 2m
  limits:
    messages_per_minute: 6
    tool_calls_per_turn: 8
    tool_result_bytes: 16384
    tokens_per_day: 400000
    tokens_per_day_instance: 5000000
    turn_timeout: 3m
  retention: 30d
log:
  level: info
  format: json
tracing:
  otlp_endpoint: ""
```
<!-- end: defaults -->

## Keys

Durations use the form `50ms`, `15s`, `5m`, `30d`:

- The units are `ms`, `s`, `m`, `h`, `d`, `w`, `M` (30.44 days) and `y` (365.25 days).
- Parts add up in any order: `1h 30m` and `30m 1h` are equal. A part can have a fraction (`1.5h`).
- The text `'0'` is zero.

A key that ends in `_file` names a file that holds a secret.

| Key | Default | Meaning |
|---|---|---|
| `instance` | `dc1` | The instance name. It is part of each id. It matches `^[a-z][a-z0-9-]{0,15}$`. |
| `public_url` | `https://bembel.example.org` | The URL of the web UI and the API, with `https` or `http`. |
| `listen` | `:8080` | The address of the API and the UI. `:8080` listens on all addresses. |
| `metrics_listen` | `:9090` | The address of `/metrics`. |
| `db.ssl_mode` | `verify-full` | With `verify-ca` or `verify-full`, the server reads `db.ssl_root_cert_file`. |
| `db.max_conns` | `20` | The size of the database pool. |
| `db.statement_timeout` | `15s` | The time limit of each SQL statement, for reads and writes. Only the join sets its own limit, `join.timeout`. |
| `auth.issuer` | none | The OIDC issuer URL. Without it, a login fails with `503`; tokens still work. |
| `auth.discovery_url` | none | The URL of the discovery document. Default: from the issuer. |
| `auth.allow_http_issuer` | `false` | Allows an `http` issuer, for a local run only. |
| `auth.groups_claim` | `groups` | The claim with the OIDC groups of a person. |
| `auth.person_token_max_idle` | `30d` | Personal and agent tokens stop working when their person did not log in for this time. |
| `auth.trusted_issuers` | none | Issuers whose JWTs authenticate services. Each entry has `issuer`, `audience`, `discovery_url` and `subjects` (`pattern`, `service`). |
| `credentials` | none | Named outbound credentials: `<name>: {file, allowed_hosts, spaces}`. See [operations](/bembel/design/operations/#credentials). |
| `secret_ref_schemes` | `[vault, k8s]` | The URI schemes that a `secret-ref` field accepts. |
| `exports.signing_key_file` | `/run/secrets/export/ed25519.pem` | The Ed25519 key that signs the export bundles. Only a build reads it. |
| `exports.key_id` | `export-1` | The key id in the manifest of a bundle. |
| `outbound.allow_private` | none | Private ranges (CIDR or address) that outbound calls may reach, for example `10.20.0.0/16`. See [operations](/bembel/design/operations/#outbound-calls). |
| `outbound.deny` | none | More ranges that outbound calls never reach: the pod and service ranges of the cluster, for example `10.96.0.0/12`. |
| `webhooks.secret_key_file` | none | The key that seals the webhook secrets in the database. Without it, `webhooks.*` answer `503`. |
| `webhooks.delivery_retention` | `30d` | The time that delivered webhook deliveries stay. Dead deliveries stay until a redelivery or the delete of the webhook. |
| `limits.calls_per_second` | `50` | Calls of one subject per second. Then `429 rate.limited`. |
| `limits.commands_per_second` | `10` | Command calls of one subject per second. |
| `limits.body_bytes` | `4194304` | The largest request body. Then `413 payload.too-large`. |
| `limits.collector_body_bytes` | `16777216` | The largest body of the Chef data collector. |
| `limits.import_body_bytes` | `67108864` | The largest command file of `imports.create`. |
| `query.timeout` | `5s` | The time limit of one query call. |
| `query.max_scan` | `10000` | The most candidate records that one query call reads. |
| `query.max_sort` | `5000` | The most matches that a sort reads. Then `422 query.too-costly`. |
| `rules.max_static_cost` | `1000000` | The highest static cost of a CEL expression. The check refuses a costlier one. |
| `rules.max_runtime_cost` | `100000` | The highest cost of one evaluation. |
| `rules.eval_timeout` | `50ms` | The time limit of one evaluation. |
| `rules.command_timeout` | `2s` | The time limit of the rules of one command call. |
| `outbox.retention` | `7d` | The time that delivered outbox rows stay. |
| `observations.retention` | `30d` | The time that raw observed values stay. |
| `audit.retention` | `365d` | The time that audit rows stay. |
| `audit.access_retention` | `90d` | The time that the rows of `audit.list` calls stay. |
| `adapters.inbox_retention` | `14d` | (Later) The time that adapter inbox rows stay. |
| `atlas.enabled` | `false` | (Later) Turns the atlas on. |
| `ui.help_url` | none | A help link in the web UI. |
| `ui.accessibility_statement_url` | none | The accessibility statement link in the web UI. |
| `ui.feedback_url` | none | A feedback link in the web UI. |
| `slot.origin` | none | (Later) The origin of the slot sandbox. |
| `log.level` | `info` | The log filter, for example `info` or `debug`. |
| `log.format` | `json` | `json` or `text`. |
| `tracing.otlp_endpoint` | none | The OTLP/HTTP endpoint of the traces, for example `http://otel-collector.example.org:4318`. A URL without a path gets `/v1/traces`. Empty: no traces. |

## Join

| Key | Default | Meaning |
|---|---|---|
| `join.max_records` | `20000` | The most records that one join may change. More gives `422 join.too-large`. |
| `join.timeout` | `25s` | The time limit of one join. It stays below the call limit of 30 s and the drain of 30 s. |
| `join.rules_timeout` | `20s` | The time limit of the rules step. Then `409 join.rules-timeout`. |
| `join.bulk_threshold` | `50` | With more retired or deleted records, the `four-eyes` policy applies. |
| `limits.lock_wait` | `5s` | The wait of a command, a forecast or a join for the sequence lock. Then `409 space.busy`. |
| `agents.max_open_branches` | `20` | The most open branches of one agent. |
| `agents.branch_idle` | `30d` | After this idle time, the reaper closes the agent branch. |

## Metrics

The server serves Prometheus metrics on `metrics_listen` at `/metrics`. Alerts: see [operations](/bembel/design/operations/#observability).

<!-- generated: metrics -->
| Metric | Type | Labels | Meaning |
|---|---|---|---|
| `bembel_http_requests_total` | counter | `route`, `method`, `code` | Calls of the contract. |
| `bembel_http_request_duration_seconds` | histogram | `route` | The duration of the calls of the contract. |
| `bembel_commands_total` | counter | `space`, `op`, `result` | Commands, one for each command of a batch. `result`: `ok`, `dry_run`, `failed` (an answer with a 4xx status) or `error`. |
| `bembel_joins_total` | counter | `space`, `result` | Joins. `result`: `ok`, `failed` (an answer with a 4xx status) or `error`. |
| `bembel_join_duration_seconds` | histogram | `space` | The duration of the joins. |
| `bembel_rule_evaluations_total` | counter | `result` | Evaluations of a rule for one record. `result`: `pass`, `finding`, `error` or `cost` (over the cost limit). |
| `bembel_open_branches` | gauge | `space` | Branches in the state `open`, `review` or `approved`. |
| `bembel_active_holds` | gauge | `space` | Active holds. |
| `bembel_observations_total` | counter | `space`, `source`, `result` | Observed values of the calls that succeed. `result`: `accepted` or `rejected`. |
| `bembel_export_builds_total` | counter | `target`, `result` | Export builds. `result`: `built`, `failed`, `unchanged` or `error`. |
| `bembel_export_last_pull_timestamp_seconds` | gauge | `target` | The time of the last pull of an export target. |
| `bembel_webhook_deliveries_total` | counter | `result` | Attempts to deliver an event to a webhook. `result`: `delivered` (a 2xx answer), `failed` (another attempt follows) or `dead` (the last attempt failed). |
| `bembel_export_pushes_total` | counter | `target`, `result` | Pushes of export builds to a forge or a Chef Server. `result`: `pushed` (the merge request or the items are written), `merged` (the merge request is merged) or `failed` (another attempt follows). |
| `bembel_outbound_calls_total` | counter | `purpose`, `result` | Calls of the outbound client. `purpose`: for example `webhook`. `result`: `ok` (any HTTP answer), `denied` (the deny list or the host list), `timeout` or `failed`. |
| `bembel_db_pool_connections` | gauge | `state` | Connections of the database pool. `state`: `active` or `idle`. |
| `bembel_dependency_up` | gauge | `dependency` | 1 when the last check of a dependency passed, else 0. `dependency`: `database` or `oidc`. |
<!-- end: metrics -->

These metrics come after the first release:

| Metric | Type | Labels |
|---|---|---|
| `bembel_adapter_lag_seconds` (Later) | gauge | `adapter` |
| `bembel_chat_tokens_total` (Later) | counter | `kind` |

## Chat

:::note[Later]
The chat comes after the first release.
:::

| Setting | Default | Meaning |
|---|---|---|
| `chat.enabled` | `false` | Turns the chat on. `bembel config check` fails when it is `true` and `endpoint` or `model` is empty. |
| `chat.endpoint` | none | Base URL, for example `https://llm.example.org/v1`. No fallback. |
| `chat.model` | none | Model name. It must support tool calls. |
| `chat.context_tokens` | none | Required. The context size of the model, at least 128 000. |
| `chat.api_key_file` | none | Optional key file. |
| `chat.ca_file` | none | Optional CA bundle. |
| `chat.timeout` | `120s` | Time for one model call. |
| `chat.limits.messages_per_minute` | `6` | Per person. |
| `chat.limits.tool_calls_per_turn` | `8` | — |
| `chat.limits.tool_result_bytes` | `16384` | A longer result is cut and marked. |
| `chat.limits.tokens_per_day` | `400000` | Per person. |
| `chat.limits.tokens_per_day_instance` | `5000000` | For the instance. |
| `chat.limits.turn_timeout` | `180s` | — |
| `chat.retention` | `30d` | Transcripts. `0` keeps nothing after the turn. |
