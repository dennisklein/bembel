---
title: Helm values
description: The values of the chart deploy/helm/bembel, with types, defaults and rules.
sidebar:
  order: 5
---

The chart `deploy/helm/bembel` installs Bembel on Kubernetes. The file `values.schema.json` checks the values. For the objects that the chart renders, see [operations](/bembel/design/operations/#kubernetes-objects).

To see the full default file, run this command:

```sh
helm show values deploy/helm/bembel
```

## Values

The table comes from `values.yaml` and `values.schema.json`. A value is required only when its parent is set.

<!-- generated: values -->
| Value | Type | Default | Meaning |
|---|---|---|---|
| `image` | object | — | Required. |
| `image.repository` | string, not empty | `ghcr.io/dennisklein/bembel` | Required. |
| `image.tag` | string | `""` | Default: the appVersion of the chart. |
| `image.digest` | string, pattern `^(sha256:[a-f0-9]{64})?$` | `""` | Optional. When set, the image reference uses the digest. |
| `image.pullPolicy` | one of `Always`, `IfNotPresent`, `Never` | `IfNotPresent` | — |
| `imagePullSecrets` | array | `[]` | — |
| `replicaCount` | integer, at least 0 | `2` | Two replicas are enough for most departments. Required. |
| `instance` | string, pattern `^[a-z][a-z0-9-]{0,15}$` | `dc1` | The instance name. It is part of each id. Required. |
| `publicUrl` | string, pattern `^https?://[^/\s]+(/.*)?$` | `https://bembel.example.org` | Required. |
| `auth` | object | — | Required. |
| `auth.issuer` | string, pattern `^https?://` | `https://id.example.org/realms/main` | Required. |
| `auth.clientId` | string, not empty | `bembel` | Required. |
| `auth.clientSecret` | object | — | Required. |
| `auth.clientSecret.existingSecret` | string, not empty | `bembel-oidc` | A Secret in the namespace of the release. Required. |
| `auth.clientSecret.key` | string, not empty | `client-secret` | Required. |
| `auth.sessionKey` | object | — | The key that encrypts the server-side sessions. Required. |
| `auth.sessionKey.existingSecret` | string, not empty | `bembel-session` | A Secret in the namespace of the release. Required. |
| `auth.sessionKey.key` | string, not empty | `key` | Required. |
| `exports` | object | — | Required. |
| `exports.signingKey` | object | — | Required. |
| `exports.signingKey.existingSecret` | string, not empty | `bembel-export-key` | Required. |
| `exports.signingKey.key` | string, not empty | `ed25519.pem` | Required. |
| `exports.signingKey.keyId` | string, not empty | `export-1` | Required. |
| `credentials` | object, names `^[a-z][a-z0-9-]{0,62}$` | `{}` | Named outbound credentials. Each is mounted at /run/secrets/bembel/cred/&lt;name&gt;. |
| `webhooks` | object | — | — |
| `webhooks.secretKey` | object | — | The key that seals the webhook secrets in the database. Empty existingSecret: the webhook operations answer 503. |
| `webhooks.secretKey.existingSecret` | string | `""` | A Secret in the namespace of the release. Empty: no webhooks. Required. |
| `webhooks.secretKey.key` | string, not empty | `key` | Required. |
| `outbound` | object | — | The deny list of the outbound client. It always denies loopback, link-local, special ranges and the database. |
| `outbound.allowPrivate` | array | `[]` | Private ranges that outbound calls may reach, for example the forge at 10.20.0.0/16. |
| `outbound.deny` | array | `[]` | Ranges that outbound calls never reach: set the pod and service ranges of the cluster, for example [10.244.0.0/16, 10.96.0.0/12]. |
| `chat` | object | — | Later: the chat. The chart renders nothing for it. |
| `chat.enabled` | always `false` | `false` | Later: the chat comes after the first release. |
| `chat.endpoint` | string | `""` | — |
| `chat.model` | string | `""` | — |
| `chat.apiKey` | object | — | — |
| `chat.apiKey.existingSecret` | string | `""` | — |
| `chat.apiKey.key` | string | `""` | — |
| `postgresql` | object | — | Required. |
| `postgresql.mode` | one of `cnpg`, `external` | `cnpg` | cnpg: the chart renders a CloudNativePG Cluster. external: the chart connects to a database that you run. Required. |
| `postgresql.cnpg` | object | — | — |
| `postgresql.cnpg.name` | string, pattern `^[a-z]([a-z0-9-]{0,48}[a-z0-9])?$` | `bembel-db` | Required. |
| `postgresql.cnpg.instances` | integer, 1 to 9 | `3` | Required. |
| `postgresql.cnpg.image` | string, pattern `^[^\s]+$` | `ghcr.io/cloudnative-pg/postgresql:17.11@sha256:70664ebcfa1100361b5bdc28bbf06fdbe08db2dc4ad7bd14de33c5e05fe8ea8e` | Required. |
| `postgresql.cnpg.parameters` | object | see `values.yaml` | — |
| `postgresql.cnpg.runtimeRole` | always `bembel_rt` | `bembel_rt` | The migrations grant the runtime rights to this role; the binary fixes its name. Required. |
| `postgresql.cnpg.storage` | object | — | Required. |
| `postgresql.cnpg.storage.size` | string, pattern `^[0-9]+(Mi\|Gi\|Ti)$` | `20Gi` | Required. |
| `postgresql.cnpg.storage.storageClass` | string | `""` | — |
| `postgresql.cnpg.backup` | object | — | Required. |
| `postgresql.cnpg.backup.enabled` | boolean | `true` | Required. |
| `postgresql.cnpg.backup.objectStoreName` | string, pattern `^[a-z]([a-z0-9-]{0,61}[a-z0-9])?$` | `bembel-s3` | The barman-cloud ObjectStore. A recovered cluster reads from it. Required. |
| `postgresql.cnpg.backup.destinationPath` | string, pattern `^(s3\|gs\|https?)://` | `s3://bembel-backup/` | — |
| `postgresql.cnpg.backup.endpointURL` | string | `https://s3.example.org` | — |
| `postgresql.cnpg.backup.credentials` | object | — | — |
| `postgresql.cnpg.backup.credentials.existingSecret` | string, not empty | `bembel-s3` | Required. |
| `postgresql.cnpg.backup.credentials.accessKeyIdKey` | string, not empty | `ACCESS_KEY_ID` | Required. |
| `postgresql.cnpg.backup.credentials.secretAccessKeyKey` | string, not empty | `ACCESS_SECRET_KEY` | Required. |
| `postgresql.cnpg.backup.schedule` | string, pattern `^\S+( \S+){5}$` | `0 0 1 * * *` | Six fields, seconds first. |
| `postgresql.cnpg.backup.retention` | string, pattern `^[1-9][0-9]*[dwm]$` | `30d` | — |
| `postgresql.cnpg.backup.sidecarEnv` | array | `[]` | Environment of the barman-cloud sidecar in each instance. |
| `postgresql.cnpg.recovery` | object | — | Point-in-time recovery into a new cluster. Set a new `name` and `replicaCount: 0` first; see the operations page. Required. |
| `postgresql.cnpg.recovery.enabled` | boolean | `false` | Required. |
| `postgresql.cnpg.recovery.sourceName` | string, not empty | `bembel-db` | — |
| `postgresql.cnpg.recovery.targetTime` | string | `""` | — |
| `postgresql.external` | object | — | — |
| `postgresql.external.host` | string | `""` | — |
| `postgresql.external.port` | integer, 1 to 65535 | `5432` | — |
| `postgresql.external.name` | string, not empty | `bembel` | — |
| `postgresql.external.sslMode` | one of `disable`, `prefer`, `require`, `verify-ca`, `verify-full` | `verify-full` | — |
| `postgresql.external.existingSecret` | string | `""` | Keys: username, password, ca.crt. The init container migrates with this account. |
| `postgresql.external.runtimeSecret` | string | `""` | Optional. The account of the server, with the same keys: the role bembel_rt, which the migrations grant to. Default: existingSecret. |
| `ingress` | object | — | — |
| `ingress.enabled` | boolean | `false` | — |
| `ingress.className` | string | `""` | — |
| `ingress.host` | string | `bembel.example.org` | — |
| `ingress.tlsSecret` | string | `""` | — |
| `ingress.annotations` | object | `{}` | — |
| `service` | object | — | Required. |
| `service.type` | one of `ClusterIP`, `NodePort`, `LoadBalancer` | `ClusterIP` | Required. |
| `service.nodePort` | integer or null, 30000 to 32767 | `null` | Only with type NodePort: the node port of port 8080. |
| `config` | object | `{}` | More keys for bembel.yaml. They go over the keys that the chart sets. |
| `resources` | object | see `values.yaml` | — |
| `networkPolicy` | object | — | Required. |
| `networkPolicy.enabled` | boolean | `true` | Required. |
| `networkPolicy.ingressFrom` | array | see `values.yaml` | Who may call port 8080: the ingress controller. |
| `networkPolicy.metricsFrom` | array | see `values.yaml` | Who may scrape port 9090: Prometheus. |
| `networkPolicy.httpsTo` | array | `[]` | Where TCP 443 may go: the OIDC provider, the hosts of the credentials and the webhook receivers. Empty: any address. |
| `networkPolicy.databaseTo` | array | `[]` | Only for postgresql.mode external: where TCP to the database port may go. Empty: any address. |
| `networkPolicy.extraEgress` | array | `[]` | More egress rules, as in a NetworkPolicy. |
| `metrics` | object | — | Required. |
| `metrics.serviceMonitor` | boolean | `false` | — |
| `metrics.podMonitor` | boolean | `false` | — |
| `metrics.prometheusRule` | boolean | `false` | — |
| `metrics.labels` | object | `{}` | Labels on the ServiceMonitor, PodMonitor and PrometheusRule, for the selectors of Prometheus. |
| `test` | object | — | The pod of `helm test`. It calls /readyz through the Service. |
| `test.image` | string, not empty | `curlimages/curl:8.23.0@sha256:3fb7e13e5d179a845c97d78204f3f1064d1907037f26a3ebf91710571151fd93` | Required. |
| `podAnnotations` | object | `{}` | — |
| `podLabels` | object | `{}` | — |
| `nodeSelector` | object | `{}` | — |
| `tolerations` | array | `[]` | — |
| `affinity` | object | `{}` | — |
<!-- end: values -->

## Rules across values

The chart stops with an error when one of these rules fails.

| When | Then |
|---|---|
| `postgresql.mode` is `external` | `postgresql.external.host` and `postgresql.external.existingSecret` are required. |
| `postgresql.cnpg.backup.enabled` is `true` | `destinationPath`, `credentials`, `schedule` and `retention` are required. |
| `postgresql.cnpg.recovery.enabled` is `true` | `sourceName` is required. It must differ from `postgresql.cnpg.name`. |
| `ingress.enabled` is `true` | `ingress.host` is required. |
| `service.nodePort` is set | `service.type` must be `NodePort`. |

## Rendered objects

- The `Cluster` and the `ObjectStore` have the annotation `helm.sh/resource-policy: keep`. A `helm uninstall` keeps them.
- The `Cluster` uses synchronous replication only with 2 or more instances.
- With `recovery.enabled`, the chart renders `bootstrap.recovery` from the object store of `sourceName`.
- The pod has two init containers. First `config-check` runs `bembel config check --offline`. Then `migrate` runs `bembel migrate up --wait-db 10m`.
- Each file in `deploy/helm/bembel/ci/` is a lint case of `mise run test:chart`.
