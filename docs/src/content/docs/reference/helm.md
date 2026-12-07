---
title: Helm values
description: The values of the chart `deploy/helm/bembel`.
sidebar:
  order: 4
---

The values of the chart `deploy/helm/bembel`. See [operations](/bembel/design/operations/#kubernetes-objects) for the objects that it renders.

```yaml
image:
  repository: ghcr.io/dennisklein/bembel
  tag: ""                          # default: chart appVersion
  digest: ""                       # when set, the image reference uses the digest
  pullPolicy: IfNotPresent
imagePullSecrets: []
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
credentials: {}                    # name: {existingSecret, key, allowedHosts, spaces}; mounted at /run/secrets/bembel/cred/<name>
chat:                              # Later
  enabled: false
  endpoint: ""
  model: ""
  apiKey: {existingSecret: "", key: ""}
postgresql:
  mode: cnpg                        # cnpg | external
  cnpg:
    name: bembel-db
    instances: 3
    image: ghcr.io/cloudnative-pg/postgresql:17@sha256:<digest>
    parameters: {archive_timeout: "60s", max_connections: "200"}
    runtimeRole: bembel_rt
    storage: {size: 20Gi, storageClass: ""}
    backup:
      enabled: true
      objectStoreName: bembel-s3    # the barman-cloud ObjectStore
      destinationPath: s3://bembel-backup/
      endpointURL: https://s3.example.org
      credentials:
        existingSecret: bembel-s3
        accessKeyIdKey: ACCESS_KEY_ID
        secretAccessKeyKey: ACCESS_SECRET_KEY
      schedule: "0 0 1 * * *"
      retention: 30d
    recovery: {enabled: false, sourceName: bembel-db, targetTime: ""}
  external:
    host: ""
    port: 5432
    name: bembel
    sslMode: verify-full
    existingSecret: ""              # keys: username, password, ca.crt; the migrations use it
    runtimeSecret: ""               # the account of the server; default: existingSecret
ingress:
  enabled: false
  className: ""
  host: bembel.example.org
  tlsSecret: ""
  annotations: {}
service: {type: ClusterIP, nodePort: null}
config: {}                          # more keys for bembel.yaml
resources:
  requests: {cpu: 250m, memory: 256Mi}
  limits: {memory: 512Mi}
networkPolicy:
  enabled: true
  ingressFrom: []                   # who may call port 8080; default: namespace ingress-nginx
  metricsFrom: []                   # who may scrape port 9090; default: namespace monitoring
  httpsTo: []                       # where TCP 443 may go; empty: any address
  databaseTo: []                    # mode external: where the database port may go
  extraEgress: []
metrics:
  serviceMonitor: false
  podMonitor: false
  prometheusRule: false
  labels: {}                        # labels for the selectors of Prometheus
test:
  image: curlimages/curl:8@sha256:<digest>   # the pod of `helm test`
podAnnotations: {}
podLabels: {}
nodeSelector: {}
tolerations: []
affinity: {}
```

- `Cluster` and `ObjectStore` carry `helm.sh/resource-policy: keep`.
- `synchronous` renders only with 2 or more instances.
- With `recovery.enabled`, the chart renders `bootstrap.recovery` from the object store of `sourceName`.
- The pod has two init containers: `config-check` runs `bembel config check --offline`, then `migrate` runs `bembel migrate up --wait-db 10m`.
- Each value file in `deploy/helm/bembel/ci/` is a lint case; `values.schema.json` checks the values.
