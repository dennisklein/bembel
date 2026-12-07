---
title: Connect an OIDC provider
description: Create the OIDC client in Keycloak, give Bembel the issuer and the secret, and map provider groups to teams.
sidebar:
  order: 4
---

:::tip[What you learn]
Bembel logs persons in through any OIDC provider. This guide uses Keycloak with the realm `main` at `https://id.example.org`.
:::

Bembel is a confidential client. The browser uses the authorization code flow with PKCE. The CLI uses the device grant through the server, with the same client.

Groups in the claim `groups` give the team memberships.

## 1. Create the client in Keycloak

Save the client as `bembel-client.json`. It matches `deploy/dev/realm.json`.

```json
{
  "clientId": "bembel",
  "protocol": "openid-connect",
  "publicClient": false,
  "clientAuthenticatorType": "client-secret",
  "standardFlowEnabled": true,
  "directAccessGrantsEnabled": false,
  "implicitFlowEnabled": false,
  "redirectUris": ["https://bembel.example.org/auth/callback"],
  "webOrigins": ["https://bembel.example.org"],
  "attributes": {
    "pkce.code.challenge.method": "S256",
    "post.logout.redirect.uris": "https://bembel.example.org/",
    "oauth2.device.authorization.grant.enabled": "true"
  },
  "protocolMappers": [{
    "name": "groups",
    "protocol": "openid-connect",
    "protocolMapper": "oidc-group-membership-mapper",
    "config": {"claim.name": "groups", "full.path": "false",
               "id.token.claim": "true", "access.token.claim": "true", "userinfo.token.claim": "true"}
  }]
}
```

```sh
kcadm.sh config credentials --server https://id.example.org --realm master --user admin
kcadm.sh create clients -r main -f bembel-client.json        # prints the id
kcadm.sh get clients -r main -q clientId=bembel --fields id   # the same id, later
kcadm.sh get clients/<id>/client-secret -r main
```

```text
Created new client with id '<id>'
```

The last command prints `{"type": "secret", "value": "…"}`. The value is the client secret.

| Setting | Value | Why |
|---|---|---|
| Redirect URI | `<publicUrl>/auth/callback` | The end of the browser login |
| Device authorization grant | On | `bembel login` |
| Group mapper, `full.path` | `false` | The claim holds `network`, not `/network` |

## 2. Give Bembel the issuer and the secret

```sh
kubectl create secret generic bembel-oidc --from-literal=client-secret='<client secret>'
```

```yaml
# values.yaml
publicUrl: https://bembel.example.org
auth:
  issuer: https://id.example.org/realms/main
  clientId: bembel
  clientSecret: {existingSecret: bembel-oidc, key: client-secret}
  sessionKey: {existingSecret: bembel-session, key: key}
networkPolicy:
  httpsTo:
    - ipBlock: {cidr: 198.51.100.10/32}   # the Keycloak address
```

Run `helm upgrade`. The init container `config-check` checks the secret files. A full check also reads the discovery document:

```sh
kubectl exec deployment/bembel -c bembel -- bembel config check
```

It prints `the configuration is valid`. `--offline` skips the database and the provider.

| Config key | Default | Use |
|---|---|---|
| `auth.groups_claim` | `groups` | Another claim name |
| `auth.discovery_url` | from the issuer | The server reaches the provider at another address |
| `auth.allow_http_issuer` | `false` | Only for a local test provider |
| `auth.person_token_max_idle` | `30d` | Personal and agent tokens stop after this time without a login |

Set these keys under `config.auth` in the Helm values. See [configuration](/bembel/reference/config/).

## 3. Map groups to teams

The first team comes from `bembel admin bootstrap --team infra --oidc-group bembel-admins`. Log in as a member of `bembel-admins`, then map the other groups:

```sh
bembel login --url https://bembel.example.org
bembel teams create --handle network --oidc-group network --title Network -o json
bembel grants create --subject team:01JF3Z7T5K8M2Q9W4X6Y1B0C3D --role editor --space net
```

`teams create` answers with the `id` of the team, for example `{"id": "team:01JF3Z7T5K8M2Q9W4X6Y1B0C3D", "handle": "network", …}`. A subject id has the form `<kind>:<ULID>`.

The server reads the groups at each login, and again with the refresh token while the session runs.

:::caution
A person without a mapped group can log in but sees no space. Check the claim in the ID token when a person sees nothing.
:::

:::tip[Next]
- [Create tokens](/bembel/how-to/tokens/)
- [Login and roles in the design](/bembel/design/access/#login)
:::
