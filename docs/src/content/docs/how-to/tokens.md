---
title: Create tokens
description: Create service, personal and agent tokens, enrol record-bound node tokens, and rotate or revoke tokens.
sidebar:
  order: 5
---

:::tip[What you learn]
Give a pipeline, a plugin or an MCP client a token with the smallest scope that works.
:::

`tokens.create`, `services.create` and `agents.create` work only in a browser or CLI session. Log in first:

```sh
bembel login --url https://bembel.example.org
```

## Token kinds

| Kind | Prefix | Holder | Longest life | Scopes |
|---|---|---|---|---|
| `personal` | `bmb_pat_` | You | 90 days | `read`, `write` |
| `service` | `bmb_svc_` | A service | 365 days | `read`, `write`, `observe`, `main`, `pull`, `enroll` |
| `agent` | `bmb_agt_` | An agent, for you | 30 days | `read`, `write` |

The default scope is `read`. A service token gets only what the grants of its service allow. Full rules: [tokens](/bembel/design/access/#tokens).

## Create a service token

1. Create the service in the space that it works for. `sources` lists the observation sources that it may send.

   ```sh
   bembel services create --space cfg --name ansible --sources ansible \
     --description "Ansible runs of the config team" -o json
   ```

   Note the `id`, for example `service:01JF5C0V2N8M2Q9W4X6Y1B0C3D`.

2. Grant the service its roles.

   ```sh
   bembel grants create --subject service:01JF5C0V2N8M2Q9W4X6Y1B0C3D --role viewer --space cfg
   bembel grants create --subject service:01JF5C0V2N8M2Q9W4X6Y1B0C3D --role observer --space cfg
   ```

3. Create the token. The answer shows the secret one time.

   ```sh
   bembel tokens create --kind service --subject service:01JF5C0V2N8M2Q9W4X6Y1B0C3D \
     --scopes read,observe --spaces cfg --name ansible-ci -o json
   ```

   ```json
   {"id": "tok_01JF5C2M…", "kind": "service", "scopes": ["read", "observe"],
    "spaces": ["cfg"], "expires_at": "…", "token": "bmb_svc_…"}
   ```

4. Store `token` in the secret store of the pipeline. Scripts read it from `BEMBEL_TOKEN`.

| Service role | Grants | Token scope |
|---|---|---|
| `viewer` | Read a space | `read` |
| `observer` | Send observed facts | `observe` |
| `writer` | Write on main (also needs the direct-main policy) | `main` |
| `puller` | Pull the bundles of named export targets | `pull` |
| `enroller` | Make node tokens | `enroll` |

## Create an agent token

An agent acts for you, with your permissions cut to its scopes. It never joins and never writes main.

```sh
bembel agents create --name mcp-laptop --description "MCP client on my laptop" -o json
bembel tokens create --kind agent --subject agent:01JF5D7R… --scopes read,write --spaces cfg --spaces net \
  --name laptop -o json
```

The agent `id` has the form `agent:<ULID>`. An agent token starts with `bmb_agt_` and lives 30 days.

Use it with an [MCP client](/bembel/how-to/mcp-client/).

## Enrol node tokens

A provisioning pipeline makes one record-bound token for each new host. Cinc clients use it for the [Ohai plugin](/bembel/how-to/cinc/).

1. Create the service `provisioner` in `cfg` with the source `chef`. Grant it `enroller` and `observer` in `cfg`, and `viewer` in `cfg`, `net` and `phy`. The node JSON uses these read grants.

2. Create its service token with `--scopes enroll --spaces cfg`.

3. In the pipeline, enrol the host. It must be in state `provisioning`, `active` or `maintenance`.

   ```sh
   export BEMBEL_URL=https://bembel.example.org BEMBEL_TOKEN=bmb_svc_…
   bembel tokens enroll --space cfg --records 01JF3Z7T5K8M2Q9W4X6Y1B0C3D -o json \
     | jq -r '.items[0].token' > node-token
   ```

   The answer has `items[]` (one token per host, scopes `read` and `observe`) and `skipped[]` with a reason.
   The collector refuses the posts of a node token with `403 permission.denied` when the service does not hold `observer`.

4. Copy the token to the host: `install -m 0600 node-token /etc/bembel/node-token`.

A node token calls only `inventory.chef-node`, `chef.data-collector` and `tokens.rotate`, for its own host. It works while the host on main is in state `provisioning`, `active` or `maintenance`, so a host in maintenance still reports facts. The token stops when the host leaves these states, for example at the join that retires the host. Enrol the host again when it comes back.

## Rotate and revoke

```sh
BEMBEL_TOKEN=bmb_svc_… bembel tokens rotate -o json   # the old token works 7 more days
bembel tokens list
bembel tokens revoke --token-id tok_01JF5C2M…         # works at once
```

:::tip[Next]
- [Access and admin operations](/bembel/reference/api/#access-and-admin)
- [Node tokens in the design](/bembel/design/access/#node-tokens)
:::
