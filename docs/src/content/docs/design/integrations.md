---
title: Integrations
description: The adapter model, Ansible, Cinc, the GitOps export, DNS and DHCP bundles with the puller, and the imports from OpenNetAdmin and DCIM CSV files.
sidebar:
  order: 10
---

Tools work with Bembel in three ways:

- A tool that reads Bembel is a client: it calls the API directly, or through the inventory plugin, the Ohai plugin or the puller.
- A tool that reports facts uses `observations.post` or the data collector endpoint.
- Adapters for other tools are Later.

Configuration teams keep and run their own code. Bembel holds facts and memberships of hosts. It never writes playbooks, cookbooks or manifests, and never runs them.

![The loop of intended and observed values between Bembel, the configuration tools and the hosts](../../../assets/design/intended-observed.svg)

## Adapter model

:::note[Later]
The adapter runtime comes after the first release.
:::

An adapter is an object of a space: it has an owner, a version, a manifest, a field map, a trigger and a cursor. Workers run it.

### Adapter levels

| Level | Name | What the adapter does | Example |
|---|---|---|---|
| L0 | Link | Stable links between objects in both tools | A host card links to its job history |
| L1 | Read | Bembel reads the tool. The tool becomes a foreign space or a source of observed values. | Ansible facts, Chef run messages, leases, controller status |
| L2 | Sync | Values in both directions, field by field. Each field still has one home. | Not used for a field that two tools write |
| L3 | Embed | Live Bembel data in the tool, or live tool data in Bembel | A saved query in a wiki page |
| L4 | Take part | An event in the tool starts a command; a join starts an action in the tool | A join starts a job; an issue opens a change set |
| L5 | Hand over | Bembel becomes the home. The tool reads only, then retires. | OpenNetAdmin |

### Parts

| Part | Rule |
|---|---|
| Field map | Each tool field maps to one word field, with its home (`bembel` or `tool`) and its direction (`in`, `out`). A field has one home. |
| Trigger | `push`: the tool calls `adapters.inbox`. `poll`: the worker reads the tool with a cursor. |
| Commands, not writes | An inbound change becomes an observation, a command on a branch, or a command on main where the direct-main policy allows. An outbound change becomes a tool API call after a join. |
| No echo | Each change carries its origin `adapter:<name>`. The adapter skips events with its own origin. It marks its writes in the tool and skips them when they come back. |
| Conflict rule | The home wins. A value that the other side changed gets a command back to the home value, or a task when the change came after a hold. |
| Replay | The adapter keeps inbound tool events in its inbox for `adapters.inbox_retention` (default 14 days); the reaper deletes older rows. `adapters.replay` runs kept events again against a branch. A new adapter version runs on a branch first. |
| Lease | One worker runs one adapter at a time, under a PostgreSQL lease. |
| Credential | The adapter names a [credential](/bembel/design/operations/#credentials), never a path or a value. |
| Service | The adapter acts as a `service` of its own space. |

```sql
CREATE TABLE adapter (
  id        uuid PRIMARY KEY,
  name      text NOT NULL UNIQUE,
  space     smallint NOT NULL,
  manifest  jsonb NOT NULL,
  state     text NOT NULL CHECK (state IN ('active', 'paused', 'failed')),
  cursor    text,
  revision  integer NOT NULL
);

CREATE TABLE adapter_inbox (
  adapter      uuid NOT NULL,
  id           bigint GENERATED ALWAYS AS IDENTITY,
  received_at  timestamptz NOT NULL DEFAULT now(),
  body         jsonb NOT NULL,
  done_at      timestamptz,
  PRIMARY KEY (adapter, id)
);
```

## Field homes for configuration teams

| Field group | Home | The tools |
|---|---|---|
| Identity: hostname, FQDN, serial, asset tag | Bembel (`phy`, `cfg`) | Read it |
| Place: site, room, rack, unit | Bembel (`phy`) | Read it |
| Intended addresses, interfaces, MACs, VLANs, DNS names, BMC address | Bembel (`net`, `cfg`) | Read it |
| Owner, life-cycle state, maintenance window | Bembel (`cfg`) | Read it; runs follow the window |
| Membership: service, project, cluster, partition, host group | Bembel (`cfg`, `svc`) | Build groups and searches from it |
| Intended role or image | Bembel (`cfg`) | Read it |
| Files under `root` of a git export target | Bembel | The repository reads them. CODEOWNERS gives `root` to the export owner team. |
| Secrets: BMC passwords, keys | Secret store | Bembel holds references only |
| Tuning values, role defaults, attribute defaults | The team repository | Bembel only when the field map names Bembel as home |
| Playbooks, roles, cookbooks, policies, manifests | The team | Never in Bembel |
| Observed facts: OS, kernel, MACs, CPU, memory, serial, packages; run status | The host | Bembel keeps them as observed values with source and "as of" |

## Ansible

The collection `bembel.core` lives in `integrations/ansible`. It needs ansible-core 2.16 or later (`requires_ansible: '>=2.16'`).

AWX and AAP use an inventory source "Sourced from a project" with `inventory/bembel.yml`; a custom credential type injects `BEMBEL_URL` and `BEMBEL_TOKEN`. Other runners use the script `scripts/bembel-inventory` of the collection, which calls `inventory.ansible`.

### Inventory plugin

`bembel.core.inventory` extends `BaseInventoryPlugin`, `Constructable` and `Cacheable`. It calls `inventory.ansible`.

```yaml
# inventory/bembel.yml
plugin: bembel.core.inventory
url: https://bembel.example.org
space: cfg
query: ansible-hosts@7          # a pinned team query
context: main                   # main | branch:<id> | changeset:<id>
as_of: ""                       # optional RFC 3339 time
cache: true
cache_plugin: ansible.builtin.jsonfile
compose:
  ansible_host: bembel_primary_address
```

| Option | Env | Default | Meaning |
|---|---|---|---|
| `url` | `BEMBEL_URL` | — | Base URL of the instance. |
| `space` | `BEMBEL_SPACE` | `cfg` | The space of the hosts. |
| `query` | `BEMBEL_QUERY` | — | A pinned team query, `name@revision`. It selects the hosts and names the variables. An unpinned name gives `422`. |
| `context`, `as_of` | `BEMBEL_CONTEXT`, `BEMBEL_AS_OF` | `main` | A branch or change set context lets a team run `--check --diff` against planned values. A change across spaces needs a change set context. |
| `token` | `BEMBEL_TOKEN` | — | A token with scope `read`. |
| `cache`, `cache_*` | — | off | Ansible inventory cache, for context `main` only. |
| `fallback_file`, `fallback_max_age` | — | `~/.cache/bembel/inventory-<cache key>.json`, `P1D` | The last good answer, mode `0600`. |

- Bembel data is untrusted. The plugin marks each host name and value unsafe before `add_host` and `set_variable`. A [CI test](/bembel/design/testing/#integration-tests) checks it.
- The cache key is a hash of `url`, `space`, `query`, `context` and `as_of`. The plugin uses the cache only for context `main`.
- When Bembel does not answer, the plugin reads its last good answer from `fallback_file` if it is younger than `fallback_max_age`, and prints a warning. Each host then has `bembel_from: cache`. Older data fails the run.

### Script format

`inventory.ansible` returns the Ansible script format:

```json
{
  "_meta": {"hostvars": {
    "cn-017.example.org": {
      "bembel_id": "dc1/cfg:host/01JF3Z7T5K8M2Q9W4X6Y1B0C3D",
      "bembel_state": "active", "bembel_role": "compute", "bembel_image": "rocky-9.5",
      "bembel_site": "site-a", "bembel_rack": "R07",
      "bembel_primary_address": "192.0.2.17",
      "bembel_addresses": ["192.0.2.17", "2001:db8:4200::17"],
      "bembel_interfaces": [{"name": "eno1", "mac": "00:00:5e:00:53:22", "addresses": ["192.0.2.17"]}],
      "bembel_groups": ["slurm-gpu"], "bembel_services": ["batch"],
      "bembel_maintenance_window": {"rrule": "FREQ=WEEKLY;BYDAY=TU", "start": "06:00", "duration": "PT2H", "tz": "UTC"},
      "bembel_secret_refs": {"bmc_password": "vault:kv/hpc/bmc/cn-017#password"},
      "bembel_context": "main", "bembel_words_version": 42
    }}},
  "all": {"children": ["ungrouped", "bembel_role_compute", "bembel_state_active", "bembel_site_site_a", "bembel_group_slurm_gpu"]},
  "bembel_role_compute": {"hosts": ["cn-017.example.org"]},
  "bembel_state_active": {"hosts": ["cn-017.example.org"]},
  "bembel_site_site_a": {"hosts": ["cn-017.example.org"]},
  "bembel_group_slurm_gpu": {"hosts": ["cn-017.example.org"]}
}
```

- The saved query names the variables in `vars`; see [screens](/bembel/design/screens/#saved-queries). Each name starts with `bembel_`. Without `vars` the server sends the variables of the example.
- The server makes groups `bembel_role_<role>`, `bembel_state_<state>`, `bembel_site_<site>` and `bembel_group_<group>`. Group names use `[a-z0-9_]`.
- Lists are sorted: IPv4 before IPv6, then by value. `bembel_primary_address` comes from `config/host.primary-address`.
- A variable from a space that the token cannot read fails the call with `403`.
- With a change set context, each host also gets `bembel_change_set`.
- `inventory.ansible-host` returns the variables of one host.

### Variable namespace

- Bembel sets all variables as host variables, never as group variables. They beat role defaults and `group_vars`. They lose to `host_vars/`, play `vars` and `vars_files`, role `vars/`, block and task `vars`, `include_vars`, `set_fact`, `register`, role parameters and extra vars.
- All Bembel variables start with `bembel_`. Teams never define `bembel_*` variables in their repositories.
- `bembel lint ansible <path>` fails when a `bembel_*` name is set in a static inventory, `host_vars/`, play `vars`, `vars_files`, role `vars/`, block or task `vars`, an `include_vars` file, `set_fact` or `register`. It warns for `group_vars/` and role `defaults/`. Teams run it in CI.
- Secret references go through a lookup, for example `community.hashi_vault.vault_kv2_get`.

### Fact callback

`bembel.core.facts` is a callback plugin (`CALLBACK_NEEDS_ENABLED = True`).

| Ansible moment | What the plugin sends with `observations.post`, source `ansible` |
|---|---|
| A task result with `ansible_facts` | The facts of the fact map, with "as of" = task end time |
| End of the playbook | For each host: the aspect `config/run`: `status` (`ok`, `changed`, `failed`, `unreachable`), the counts, the playbook name, and the change set from the option `change_set` |

| Default fact map: fact | Field |
|---|---|
| `ansible_facts['distribution']` + `['distribution_version']` | `config/host.os-image` as `lower(distribution)-distribution_version`, for example `rocky-9.5` |
| `ansible_facts['kernel']` | `config/host.kernel` |
| `ansible_facts['product_serial']` | `config/host.serial` |
| `ansible_facts['processor_vcpus']` | `config/host.vcpus` |
| `ansible_facts['memtotal_mb']` | `config/host.memory` |
| `ansible_facts['interfaces']` with `macaddress` | `config/interface.mac` (by interface name) |

- The plugin reads facts only as `ansible_facts['x']`. It skips the values `NA`, `None` and empty strings.
- It finds a host by the key `fqdn` = `inventory_hostname`.
- In check mode it posts facts and no run status.
- Options `url`, `token`, `change_set` and `spool_dir` come from `[callback_bembel]` in `ansible.cfg` or from `BEMBEL_*` variables. `token` is a service token with scope `observe`.
- It sends in batches of 500 and keeps a local spool file when Bembel is down.

### Jobs after joins

A [webhook](/bembel/design/contract/#webhooks) on `branch.joined` starts a job in the runner of the team. The [how-to](/bembel/how-to/jobs-after-joins/) gives the recipes.

| Runner | Receiver | Signature header | Hosts of the job |
|---|---|---|---|
| ansible-rulebook with ansible-core | Rulebook `bembel.core.branch_joined`, source `ansible.eda.webhook` | `X-Bembel-Signature` | `hosts:` from `bembel_event_fqdns` |
| AAP or AWX job template | EDA controller with `bembel.core.branch_joined_job_template`, action `run_job_template` | `X-Bembel-Signature` | `limit` |
| Semaphore | Integration with an HMAC header | `X-Bembel-Hmac-Sha256` | From `BEMBEL_EVENT` |

- Bembel never starts a job by itself. The runner holds the job and its credentials.
- `branch.joined` carries `fqdns`: the sorted `fqdn` keys of the things that the join changed, at most 500. With more, `fqdns_truncated` is `true` and the job runs on all its hosts.
- Only an event-started job sets `bembel_event_*` variables, as extra vars. The inventory never sets them.
- A duplicate delivery starts the job again on the same hosts. Playbooks stay idempotent.

## Chef and Cinc

The target is Cinc; the same APIs serve Chef Infra. `integrations/cinc` is the cookbook `bembel`.

### Ohai plugin

```ruby
# client.rb
ohai.plugin[:bembel][:url]        = "https://bembel.example.org"
ohai.plugin[:bembel][:token_file] = "/etc/bembel/node-token"
ohai.plugin[:bembel][:timeout]    = 5
```

| Step | Rule |
|---|---|
| Plugin | One self-contained file `ohai/bembel.rb` in the cookbook. The client loads it and runs it in the compile phase of the same run. |
| Config | `ohai.plugin[:bembel]` in `client.rb`: `url`, `token_file`, `timeout` (default 5 s), `secret_refs` (default false). |
| Fetch | `GET /v1/spaces/cfg/inventory/chef/nodes/{fqdn}` with the node token. |
| Cache | On success, write `/var/cache/bembel/node.json` (mode `0600`). On failure, read the cache. |
| Result | `node['bembel']` holds the node data, plus `_meta: {from: live \| cache \| none, fetched_at}`. |

- The node token is a record-bound token; see [access](/bembel/design/access/#node-tokens). The plugin rotates it with `tokens.rotate` when less than 30 days remain, and writes the file atomically.
- The cookbook library has `bembel_data!(max_age: 86400)`. It raises when `from` is `none` or the cache is older than `max_age`.
- Recipes read `node['bembel']`. Bembel never writes node attributes from outside, because the client saves the whole node at the end of each run.

### Node JSON

`inventory.chef-node` returns the node data:

```json
{
  "bembel": {
    "id": "dc1/cfg:host/01JF3Z7T5K8M2Q9W4X6Y1B0C3D",
    "fqdn": "cn-017.example.org",
    "state": "active", "role": "compute", "image": "rocky-9.5",
    "site": "site-a", "rack": "R07",
    "interfaces": [{"name": "eno1", "mac": "00:00:5e:00:53:22", "addresses": ["192.0.2.17"]}],
    "groups": ["slurm-gpu"],
    "maintenance_window": {"rrule": "FREQ=WEEKLY;BYDAY=TU", "start": "06:00", "duration": "PT2H", "tz": "UTC"},
    "secret_refs": {"bmc_password": "vault:kv/hpc/bmc/cn-017#password"},
    "context": "main", "words_version": 42
  }
}
```

- The node data never holds `sensitive` fields. It holds `secret_refs` only when the config sets `secret_refs: true`. `client.rb` then sets `blocked_automatic_attributes ["bembel/secret_refs"]`, so the server never stores them.
- In local or solo mode the same plugin runs. Do not pass the node data with `-j`.

### Run reports

The endpoint `chef.data-collector` is built in. It needs no adapter and stores no raw message.

| Mode | Who sends | Token |
|---|---|---|
| Server | The Cinc Server forwards run messages. Its config sets `data_collector['root_url']` to `https://bembel.example.org/v1/integrations/chef/data-collector`; `cinc-server-ctl set-secret data_collector token` stores the token. | A service token with scope `observe` in `cfg` |
| Local or solo | The client sends: `data_collector.server_url` and `data_collector.token` in `client.rb`. | The record-bound node token. Bembel accepts a message only when `node_name` resolves to the record of the token; else `403` and an audit row. |

| Message member | Use |
|---|---|
| `message_type` | Only `run_converge` makes observations. `run_start` and others are accepted and dropped. |
| `node_name`, `entity_uuid` | Find the host by its `fqdn` key. An unknown node opens one task in `cfg` per node name and day. |
| `status`, `end_time` | `config/run.status` with "as of" = `end_time`. `failure` gives `failed`; `success` with `updated_resource_count` > 0 gives `changed`; else `ok`. |
| `policy_name`, `policy_group` | Observed `config/host.policy-name`, `config/host.policy-group`. |
| `total_resource_count`, `updated_resource_count` | Observed run counts. |
| `error.class`, `error.message` | Observed `config/run.error`, cut to 1 KiB. |
| `node.automatic` | Facts of the fact map: `platform`, `platform_version`, `kernel.release`, `network.interfaces.<name>.addresses` with `family: lladdr` (to `config/interface.mac`), `dmi.system.serial_number`, `memory.total` (kB, stored in MiB), `cpu.total`. |

- The endpoint reads the body as a stream. It keeps only the members of the table.
- When a team sets `allowed_automatic_attributes`, it must include the fact map paths.
- Bembel stores at most one run report per node per minute. The endpoint has its own rate limit.

### Data bags

An export target of kind `chef-data-bag` writes data bag items after each join. Recipes read them with `data_bag_item`, also in local or solo mode against a Cinc Server. The node data of the Ohai plugin stays the first choice.

```yaml
export: node-facts
kind: chef-data-bag
query: cinc-hosts@3              # a pinned team query: plain fields only
root: bembel_hosts/              # the data bag
path: "{host.hostname}.json"     # one item per record
credential: cinc-bembel          # the client key, PEM
push:
  to: chef
  url: https://cinc.example.org/organizations/hpc
  client: bembel
```

| Rule | Content |
|---|---|
| Items | One item per record: `{"id": "<item>", "bembel": <the record as in a git file>}`. The item name has letters, digits, `_` and `-`. |
| Writes | The pusher writes new and changed items, and deletes the items of records that left the query. It creates the data bag when it is missing. |
| Never | Nodes, roles, environments, policy groups, policyfiles and run lists. The client needs write access to the data bag only. |
| Secrets | A `sensitive` or `secret-ref` field, or a computed column, fails the build with `export.validation.failed`. Encrypted data bags are not supported. |
| Calls | Signed with the client key: `X-Ops-Sign: version=1.3`, RSA with SHA-256. The [outbound client](/bembel/design/operations/#outbound-calls) sends them to the hosts of the credential only. |

## GitOps export

An export target of kind `git` renders facts as a file set. Two ways bring it into the state repository:

- A pipeline in the repository pulls it, commits it and opens the merge request. In this way Bembel holds no forge token.
- The server pushes it: `push` opens the merge request through the GitHub or GitLab API, with a forge token of a [credential](/bembel/design/operations/#credentials).

```yaml
export: cluster-facts
kind: git
trigger: join                    # join | manual
query: cluster-hosts@7           # a pinned team query
format: yaml                     # yaml | json
root: facts/hosts/
path: "{host.fqdn}.yaml"
max_deletes: 5
gate: config/ready-to-provision
```

| Rule | Content |
|---|---|
| Root | The target owns all files under `root` and no file outside it. |
| Snapshot | A build renders the full query result at one snapshot. Keys are sorted; line ends are LF. |
| Path | `path` holds a key field. A path with `..`, a leading `/`, or one path for two records fails the build. |
| Gate | A record that fails the gate keeps its last file. The build report lists it and opens a task for the space owner. The reason follows the [message rule of agents](/bembel/design/access/#agents-that-act-for-a-person), because all readers of the space read the report. |
| Deletes | Only a retired record, or a record that leaves the query, loses its file. More than `max_deletes` deletes stops the build with `export.too-many-deletes`. |

1. A join in a space that the query reads starts a build. The bundle is signed, as for DNS.
2. The repository pipeline runs `bembel exports sync <target> --into <dir>`, on a schedule or a trigger. It pulls with `If-None-Match` and the token of a service with the role `puller`, checks the signature, and writes adds, changes and deletes under `root`.
3. The helper prints trailers: `Bembel-Export: <target>`, `Bembel-Snapshot: dc1/cfg/48230`, and one `Bembel-Change-Set: cs_…` for each change set since the last build. The pipeline commits with them and opens the merge request.
4. The merge request review checks the effect on the cluster, for example with `kustomize build` or `helm template`. The Bembel join reviewed the facts.

### Push to a forge

```yaml
credential: forge-state          # a token that can write branches and merge requests
push:
  to: gitlab                     # github | gitlab
  url: https://gitlab.example.org/api/v4
  repository: infra/cluster-state
  branch: main                   # the base branch
  observe: config/host.deployed  # optional: the controller status of each record
```

```text
join ─► build ─► pusher: branch bembel/<target> from main, one commit under root ─► merge request
                                                                                        │ review, merge
controller (Flux, Argo CD) applies the merge commit ─► exports.status ─► export.deployed
                                                                       └► observed value on push.observe
```

| Step | Rule |
|---|---|
| Commit | The pusher compares the files under `root` of the base branch with the build by blob id. It commits only adds, changes and deletes under `root`, with the trailers of step 3. No change: no commit. |
| Merge request | One branch `bembel/<target>` and one open merge request per target. A new build replaces the branch content and updates the open merge request. |
| Retries | A failed push waits 1 min, 5 min, 15 min, 30 min, then 1 h. A new build goes at once. `exports.list` shows the state in `push`. |
| Merge tracking | The pusher reads the merge request at each run. After the merge it keeps the merge commit. |
| Controller status | The controller calls `exports.status` with a puller token. Flux: a `Provider` of type `generic` with the header `Authorization: Bearer <token>`. Argo CD: a webhook template that sends `{"revision": "{{.app.status.sync.revision}}", "status": "ready"}`. |
| Mapping | A commit holds a build when it is the merge commit or a later commit on its line (the compare API of the forge). The call reports the deployment of the build (`export.deployed`) and observes `ready` or `failed` on `push.observe` for each record of the build, with the source `gitops`. |

- The field of `push.observe` must take observed values from the source `gitops`.
- The metric `bembel_export_pushes_total{target,result}` counts pushes, merges and failures.

## DNS and DHCP exports

DNS and DHCP servers are foreign. The `net` space is the home of the intended records and reservations. Bembel builds signed bundles; lease observations are Later.

| Target kind | Files | Check on the server | Apply |
|---|---|---|---|
| `bind` | `zones/<view>.conf` with zone statements; `zones/<view>/<zone>.zone` | `named-checkconf -z` on a staging copy; `named-checkzone` | `rndc reconfig`; `rndc reload <zone>` for each changed zone (`in <view>` with `bind_views: true`) |
| `kea-dhcp4`, `kea-dhcp6` | `subnet4.json` or `subnet6.json`: an array of subnets with pools, options and reservations | `kea-dhcp4 -t` or `kea-dhcp6 -t` on a staging copy of the main file | Control command `config-reload` |

- The operator includes `zones/<view>.conf` in their own `view` block, or at top level on a server without views. An exported zone is static: no `allow-update`, no `update-policy`. Dynamic clients get names in a delegated sub-zone that Bembel does not export.
- The operator's Kea main file includes the fragment: `"subnet4": <?include "/var/lib/bembel/kea/current/subnet4.json"?>`. The subnet `id` is the `kea-id` of the scope. A reservation uses the first identifier that is set: `duid` (DHCPv6 only), `client-id`, `hw-address`.
- Each zone lists its export `targets`. Only these targets serve it as primary.

### Build

- A build reads one snapshot of each space that the target reads. A join in any of these spaces starts a build. A change during the build goes into the next build.
- The same data gives the same bytes. Only records that pass the export gate profile go in. The build report lists the others.
- A bundle holds no secret. TSIG keys stay in a local file on each server.
- A zone serial is `max(last serial + 1, YYYYMMDD00)`. It goes up only when the zone body changes.
- Renderers write typed values only. DNS names pass a label check.
- TXT data is quoted, escaped and split into 255-byte strings. A value with CR, LF or a leading `$` fails the build.
- The build parses each zone before it signs. A zone that fails keeps its last good content; the build report names it.
- A build makes a new bundle only when the content changed.

| Bundle part | Content |
|---|---|
| `bundle.tar` | The files. |
| `manifest.json` | Target kind, target name, build id, `generation` (+1 per build), `snapshot` (space to `seq`, for example `{"net": 48213, "cfg": 9120}`), `key_id`, SHA-256 of `bundle.tar` and of each file. |
| `manifest.json.sig` | Ed25519 signature of `manifest.json` with the export key of the instance. |

### Puller

`bembel puller --config /etc/bembel/puller.yaml` runs on each DNS or DHCP server.

| Step | Rule |
|---|---|
| Pull | Every 60 s with jitter: `exports.bundle` with `If-None-Match`, with the token of a service that has the role `puller` for this target. Each pull sends the `generation` of the puller and, for BIND, the served serial of each zone. |
| Verify | Signature with a trusted key (at most two during a key rotation); the target name equals the puller config; the `generation` is not lower than the current one; all hashes match. |
| Check | The check command of the kind runs on a copy. |
| Install | Write each changed file to a temporary file, `fsync`, `rename`. Swap the `current` symlink. |
| Apply | The apply command of the kind. |
| Report | `exports.report` with the build id, the result and, for BIND, the served serial of each zone. |
| Keep | The last 5 releases. `bembel puller rollback --to <build>` works without Bembel. |

The server keeps the highest seen values. The next build uses `max(stored, seen) + 1` for the generation and for each serial.

A failed step keeps the current release and reports the error. A pin (`exports.pin`) builds a new bundle with the content of an older build and higher serials.

### Leases

:::note[Later]
Lease observations come after the first release. A DHCP scope then sends leases only when `observe_leases` is true (default false).
:::

- Bembel finds the address through the scope of the reporting server, never by the IP alone.

## Imports

An import creates a branch with commands. `imports.create` takes only command files. The space owner reviews and joins the branch like any other branch.

- The CLI helpers `bembel import ona` and `bembel import csv` read a source, report row problems locally, and upload the command file.
- A large import runs in steps: each step is one branch, joined before the next one starts.

### OpenNetAdmin (L5)

`bembel import ona --tables <dir> --map map.yaml` reads the tables of the OpenNetAdmin database: one file per table, as `mysql --batch` writes it with a read-only database account. It uploads one command file to `cfg` and one to `net`. Then it puts the two import branches into one change set with `change-sets.create` and `branches[]`.

| OpenNetAdmin table | Bembel kind |
|---|---|
| `subnets` | `network/prefix` (subnet) |
| `blocks` | `network/prefix` (container) or `network/range`, by the map file |
| `hosts`, `interfaces` | `config/host`, `config/interface` (one per host and MAC, or per host and name when the MAC is empty), `network/address` |
| `dns` (A, AAAA, PTR) | `fqdn` of the address, from the A record of `hosts.primary_dns_id`. Each other name gives a row problem that proposes a CNAME. Bembel derives the records again. |
| `dns` (CNAME, MX, NS, SRV, TXT) | `network/dns-record` |
| `domains` with a server | `network/zone` |
| `dns_views` | `network/zone.views`, `network/dns-record.view` |
| `dhcp_pools` | `network/range` with purpose `dhcp-pool` |
| `dhcp_server_subnets`, `dhcp_options` | `network/dhcp-scope` |
| `dhcp_option_entries` | Options of the `network/dhcp-scope` or of the reservation |
| `vlans`, `vlan_campuses` | `network/vlan`, `network/vlan-domain` |
| `custom_attributes` | Aspect `ona/attributes` |

- Each imported record gets the landscape key `ona-ref` = `ona:<table>:<id>`. A second import updates records by this key. The kinds of the Network pack declare the key field `ona-ref`; the kinds of other teams need it too.
- The map file gives what OpenNetAdmin cannot hold: the VRF of each subnet, the owner team, which domains are zones.
- The helper reports each data problem with the table and the row id. It uploads the rows without problems.
- Parallel run: the team runs the import again each night into a new branch, for example from cron. An empty diff means no difference. After 14 nights with no difference, the team freezes OpenNetAdmin and hands it over.

### DCIM CSV import

`bembel import csv --map map.yaml --space phy <files>` reads one file per kind and one map file:

```yaml
devices.csv:
  kind: physical/device
  key: {name: dcim-ref, column: Id}     # landscape key dcim:devices.csv:<Id>
  columns:
    Name: physical/device.name
    Serial: {field: physical/device.serial, ignore: ["", "N/A"]}
    Rack: {field: physical/device.rack, lookup: [Site, Room, Rack]}
    "Position (U)": physical/device.position
    Model: {field: physical/device.type, lookup: [Vendor, Model]}
```

| File | Required columns |
|---|---|
| `sites.csv` | name |
| `rooms.csv` | site, name |
| `racks.csv` | site, room, name, height |
| `device-types.csv` | vendor, model, height, depth |
| `devices.csv` | site, room, rack, name, position, face, vendor, model |
| `ports.csv` | device, name, media, speed |
| `cables.csv` | a_site, a_room, a_device, a_port, b_site, b_room, b_device, b_port, media, length, label |

- The helper runs the files in the order of the table. A lookup resolves a list of columns to an id.
- Each row gets the landscape key `dcim-ref`. A second import updates records by this key.
- The kinds of the Physical pack declare the key field `dcim-ref`. `serial` is optional.
- A position becomes `pool.allocate` with `strategy: exact`; an empty position gives a device without a span.
- The helper reports a row with an error with the file and the row number. The other rows import.

## Kept tools

| Tool | Adapter level | Role |
|---|---|---|
| DCIM, for example FNT Command | Import first; L1, L4 Later | CSV import; later read and work orders at a join |
| OpenNetAdmin | L5 | Import, parallel run, retire |
| Wiki | L3 (Later) | A page shows a saved query live |
| Issue tracker | L4 (Later) | An issue with a label opens a change set; Bembel comments at each join |
| OIDC provider | Login | Accounts and groups stay there |
| Monitoring, discovery | L1 (Later) | Observed values |
| DNS and DHCP servers | Export | Signed bundles out; later leases in |
| Git state repository | Export | File sets out, merge requests through the forge API; controller status in |
| Ansible, Cinc | Client; L4 | Inventory and node data, facts and run reports; jobs after joins through webhooks; Cinc data bag items |
