---
title: Export files to a git repository
description: Render facts from a pinned query as files, and let a pipeline in the state repository sync them with bembel exports sync and open a merge request.
sidebar:
  order: 10
---

:::tip[What you learn]
A join in Bembel builds a signed file set. A pipeline in your state repository writes it with `bembel exports sync`, commits it with trailers and opens a merge request. Or the server opens the merge request with a forge token.
:::

## Before you start

- A pinned team query, for example `cluster-hosts@7` in `cfg`.
- `export.admin` in `cfg` (role `owner`).
- The public export key of the instance. See [install on Kubernetes](/bembel/how-to/install-kubernetes/).

## 1. Declare the git target

Write the declaration as JSON:

```json
{
  "kind": "git",
  "trigger": "join",
  "query": "cluster-hosts@7",
  "format": "yaml",
  "root": "facts/hosts/",
  "path": "{host.fqdn}.yaml",
  "max_deletes": 5,
  "gate": "config/ready-to-provision"
}
```

```sh
bembel exports put --space cfg --target cluster-facts --file cluster-facts.json
bembel exports build --space cfg --target cluster-facts
```

`exports build` answers with an operation, for example `{"id": "op_01JF…", "state": "pending"}`. See the result with `bembel exports builds --space cfg --target cluster-facts`: `report.held_back` lists each record that the gate keeps back, with the reason.

| Field | Rule |
|---|---|
| `root` | The target owns all files below it, and no file outside it |
| `path` | Holds a key field. `..`, a leading `/` or one path for two records fails the build |
| `max_deletes` | More deletes stop the build with `export.too-many-deletes` |
| `gate` | A record that fails the profile keeps its last file; the build report lists it |

## 2. Give the pipeline a token

Create a service with the role `puller` for this target and a token with the scope `pull`. See [create a service token](/bembel/how-to/tokens/#create-a-service-token).

```sh
bembel grants create --subject service:01JF… --role puller --space cfg --targets cluster-facts
```

## 3. Sync in the pipeline

```sh
export BEMBEL_URL=https://bembel.example.org
export BEMBEL_TOKEN=bmb_svc_…
export BEMBEL_EXPORT_KEYS=export-1=ci/export-1.pem   # key id = PEM file or base64 of 32 bytes

bembel exports sync cluster-facts --space cfg --into . > trailers.txt
```

Expected output on stderr, and the trailers on stdout. A `Bembel-Change-Set` line comes for each change set that joined since the last build:

```text
cluster-facts: build build_01JF5B2X… generation 4: 3 added, 1 changed, 0 deleted
Bembel-Export: cluster-facts
Bembel-Snapshot: dc1/cfg/48230
Bembel-Change-Set: cs_01JF5B2X…
```

With no new build the command prints `cluster-facts: no new build` and writes nothing. It keeps its state in `.bembel-export-cluster-facts.json` in the work tree; commit this file too, or set `--state`.

The sync never follows a symbolic link. When the root, or a path below it, is a link, the command fails before it writes or deletes a file. Remove the link from the repository.

## 4. Commit and open the merge request

```sh
git switch -c bembel/cluster-facts
git add facts/hosts/ .bembel-export-cluster-facts.json
git diff --cached --quiet || git commit -m "chore: sync Bembel facts" -m "$(cat trailers.txt)"
git push -o merge_request.create origin bembel/cluster-facts
```

The merge request review checks the effect on the cluster, for example with `kustomize build` or `helm template`. The join in Bembel already reviewed the facts.

## Or let the server open the merge request

Steps 2 to 4 are not necessary when the server pushes. Give the server a forge token as a credential, then add `credential` and `push` to the declaration:

```json
{
  "credential": "forge-state",
  "push": {
    "to": "gitlab",
    "url": "https://gitlab.example.org/api/v4",
    "repository": "infra/cluster-state",
    "branch": "main",
    "observe": "config/host.deployed"
  }
}
```

| `to` | `url` | Token |
|---|---|---|
| `github` | `https://api.github.com` or `https://<host>/api/v3` | Fine-grained token: contents and pull requests, read and write |
| `gitlab` | `https://<host>/api/v4` | Project access token: `api`, role Developer |

The host of `url` must be in `allowed_hosts` of the credential. After each build, the branch `bembel/cluster-facts` gets one commit with the trailers, and one merge request stays open.

To get the controller status back, let the controller call `exports.status` with a puller token. For Flux:

```yaml
apiVersion: notification.toolkit.fluxcd.io/v1beta3
kind: Provider
metadata: {name: bembel, namespace: flux-system}
spec:
  type: generic
  address: https://bembel.example.org/v1/spaces/cfg/exports/cluster-facts/status
  secretRef: {name: bembel-puller}   # key "headers": "Authorization: Bearer bmb_…"
---
apiVersion: notification.toolkit.fluxcd.io/v1beta3
kind: Alert
metadata: {name: bembel, namespace: flux-system}
spec:
  providerRef: {name: bembel}
  eventSeverity: info
  eventSources: [{kind: Kustomization, name: cluster-facts}]
```

Each record of the merged build then gets `ready` or `failed` on `config/host.deployed`, and the build gets a deploy report.

| Flag | Env | Use |
|---|---|---|
| `--space` | — | The space of the target |
| `--into` | — | The work tree |
| `--trusted-key` | `BEMBEL_EXPORT_KEYS` | `<key id>=<key>`, at most two during a key rotation |
| `--state` | — | The state file. Default: `<into>/.bembel-export-<target>.json` |
| `--url`, `--token` | `BEMBEL_URL`, `BEMBEL_TOKEN` | Server and token |

:::tip[Next]
- [GitOps export in the design](/bembel/design/integrations/#gitops-export)
- [Export operations](/bembel/reference/api/#exports-imports-and-adapters)
:::
