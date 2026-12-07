---
title: Configuration
description: All keys of `bembel.yaml` with defaults, the join limits, the chat settings and the metrics.
sidebar:
  order: 3
---

Precedence: command-line flags, then environment variables (`BEMBEL_DB__MAX_CONNS` for `db.max_conns`), then the file, then defaults. See [operations](/bembel/design/operations/#configuration).

A secret never sits in the file. A `*_file` key names the file that holds it.

## bembel.yaml

```yaml
# /etc/bembel/bembel.yaml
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
  statement_timeout: 15s            # reads; writes use the operation timeout
auth:
  issuer: https://id.example.org/realms/main
  discovery_url: ""                 # default: from issuer
  allow_http_issuer: false
  client_id: bembel
  client_secret_file: /run/secrets/oidc/client-secret
  groups_claim: groups
  session_key_file: /run/secrets/session/key
  person_token_max_idle: 30d
  trusted_issuers: []
credentials: {}                     # name: {file, allowed_hosts, spaces}
exports:
  signing_key_file: /run/secrets/export/ed25519.pem
  key_id: export-1
outbound:
  allow_private: []
limits:
  calls_per_second: 50
  commands_per_second: 10
  body_bytes: 4194304
  collector_body_bytes: 16777216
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
  inbox_retention: 14d              # Later
atlas:
  enabled: false
ui:
  help_url: ""
  accessibility_statement_url: ""
  feedback_url: ""
slot:
  origin: ""                        # Later
chat:
  enabled: false
  endpoint: ""
  model: ""
  context_tokens: 0                 # required when enabled: at least 128000
  api_key_file: ""
  ca_file: ""
  timeout: 120s
  limits:
    messages_per_minute: 6
    tool_calls_per_turn: 8
    tool_result_bytes: 16384
    tokens_per_day: 400000
    tokens_per_day_instance: 5000000
    turn_timeout: 180s
  retention: 30d
log:
  level: info
  format: json
tracing:
  otlp_endpoint: ""
```

## Join

| Key | Default | Meaning |
|---|---|---|
| `join.max_records` | `20000` | Records that one join may change. More gives `422 join.too-large`. |
| `join.timeout` | `25s` | Time for one join. It stays under the 30 s call limit and the 30 s drain. |
| `join.rules_timeout` | `20s` | Time for the rules step. Then `409 join.rules-timeout`. |
| `join.bulk_threshold` | `50` | With more retired or deleted records, the `four-eyes` policy applies. |
| `limits.lock_wait` | `5s` | Wait of a command or a join for the sequence lock. Then `409 space.busy`. |
| `agents.max_open_branches` | `20` | Open branches of one agent. |
| `agents.branch_idle` | `30d` | Then the reaper closes the agent branch. |

## Metrics

The server serves Prometheus metrics on `metrics_listen` at `/metrics`. Alerts: see [operations](/bembel/design/operations/#observability).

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
| `bembel_export_builds_total` | counter | `target`, `result` |
| `bembel_export_last_pull_timestamp_seconds` | gauge | `target` |
| `bembel_db_pool_connections` | gauge | `state` |
| `bembel_dependency_up` | gauge | `dependency` |
| `bembel_webhook_deliveries_total` (Later) | counter | `result` |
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
