---
title: Integrations
description: The adapter model, Ansible, Chef/Cinc, GitOps export, DNS and DHCP bundles, and the imports from OpenNetAdmin and DCIM CSV files.
sidebar:
  order: 9
---

Tools reach Bembel in two ways. A tool that reads Bembel uses a client door: the API, the inventory plugin, the Ohai plugin. A tool that Bembel reads, or acts in, has an adapter.

Configuration teams keep and run their own code. Bembel holds facts and memberships of hosts. It never writes playbooks, cookbooks or manifests, and never runs them.

![The loop of intended and observed values between Bembel, the configuration tools and the hosts](../../../assets/design/intended-observed.svg)

## Adapter model

An adapter is an object of a space: it has an owner, a version, a manifest, a field map, a trigger and a cursor. Workers run it.

### Adapter levels

| Level | Name | What the adapter does | Example |
|---|---|---|---|
| L0 | Link | Stable links between objects in both tools | A host card links to its job history |
| L1 | Read | Bembel reads the tool. The tool becomes a foreign space or a source of observed values. | Ansible facts, Chef run messages, leases, controller status |
| L2 | Sync | Values in both directions, field by field. Each field still has one home. | Not used for a field that two tools write |
| L3 | Embed | Live Bembel data in the tool, or live tool data in Bembel | A saved query in a wiki page |
| L4 | Take part | An event in the tool starts a command; a join starts an action in the tool | A join starts a job; an issue opens a change set |
| L5 | Take over | Bembel becomes the home. The tool reads only, then retires. | OpenNetAdmin |

### Manifest

```yaml
adapter: chef-runs
space: cfg
version: 3
level: L1
tool: {name: cinc-server, api_version: "15"}
service: service:chef-runs          # the subject of all its commands
trigger: {type: push}               # push | poll
poll: {interval: PT5M}              # for type poll
field_map:
  - tool: node.automatic.kernel.release
    field: config/host.kernel
    home: tool
    direction: in
  - tool: node.policy_group
    field: config/host.policy-group
    home: tool
    direction: in
write: {to: observations}           # observations | branch | main
conflict: home-wins
```

| Part | Rule |
|---|---|
| Field map | Each tool field maps to one word field, with its home (`bembel` or `tool`) and its direction (`in`, `out`). A field has one home. |
| Trigger | `push`: the tool calls `adapters.inbox` or a fixed endpoint. `poll`: the worker reads the tool with a cursor. |
| Commands, not writes | An inbound change becomes an observation, a command on a branch, or a command on main where the direct-main policy allows. An outbound change becomes a tool API call after a join. |
| No echo | Each change carries its origin `adapter:<name>`. The adapter skips events with its own origin. It marks its writes in the tool and skips them when they come back. |
| Conflict rule | The home wins. A value that the other side changed gets a command back to the home value, or a task when the change came after a hold. |
| Replay | The adapter stores raw inbound tool events in its inbox with a cursor. `adapters.replay` runs them again against a branch. A new adapter version runs on a branch first. |
| Lease | One worker runs one adapter at a time, under a PostgreSQL lease. |
| Secrets | The manifest names secret files, never values. |

The contract adds one operation for push triggers:

| Operation | Method and path | Input | Output | Permission |
|---|---|---|---|---|
| `adapters.inbox` | `POST /v1/adapters/{adapter}/inbox` | The raw tool event. A service token, or an HMAC signature that the manifest configures. | `202` | `observe.write` |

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
| Secrets: BMC passwords, keys | Secret store | Bembel holds references only |
| Tuning values, role defaults, attribute defaults | The team repository | Bembel only when the field map names Bembel as home |
| Playbooks, roles, cookbooks, policies, manifests | The team | Never in Bembel |
| Observed facts: OS, kernel, MACs, CPU, memory, serial, packages; run status | The host | Bembel keeps them as observed values with source and "as of" |

## Ansible

The collection `bembel.core` lives in `integrations/ansible`. It works with plain `ansible-core`; AWX, AAP and Semaphore use the same plugin or the script endpoint.

### Inventory plugin

`bembel.core.inventory` extends `BaseInventoryPlugin`, `Constructable` and `Cacheable`. It calls `inventory.ansible`.

```yaml
# inventory/bembel.yml
plugin: bembel.core.inventory
url: https://bembel.example.org
space: cfg
query: ansible-hosts            # a team query; optional revision: ansible-hosts@7
context: main                   # main | branch:<id> | changeset:<id>
as_of: ""                       # optional RFC 3339 time
token_env: BEMBEL_TOKEN         # or token_file
validate_certs: true
timeout: 10
cache: true
cache_plugin: ansible.builtin.jsonfile
cache_connection: ~/.cache/bembel-inventory
cache_timeout: 300
strict: false
keyed_groups:
  - key: bembel_services
    prefix: svc
compose:
  ansible_host: bembel_addresses[0]
```

| Option | Default | Meaning |
|---|---|---|
| `url` | — | Base URL of the instance. |
| `space` | `cfg` | The space of the hosts. |
| `query` | — | Team query that selects the hosts and names the variables. |
| `context`, `as_of` | `main` | The context. A branch context lets a team run `--check --diff` against a branch. |
| `token_env`, `token_file` | `BEMBEL_TOKEN` | A token with scope `read`. |
| `cache`, `cache_*` | off | Ansible inventory cache. With a cache, a run works when Bembel is down. |

### Script format

`inventory.ansible` and `bembel inventory ansible --list` return the Ansible script format:

```json
{
  "_meta": {"hostvars": {
    "cn-017.example.org": {
      "bembel_id": "dc1/cfg:host/01JF3Z7T5K8M2Q9W4X6Y1B0C3D",
      "bembel_state": "active",
      "bembel_role": "compute",
      "bembel_image": "rocky-9.5",
      "bembel_site": "site-a",
      "bembel_rack": "R07",
      "bembel_addresses": ["192.0.2.17", "2001:db8:4200::17"],
      "bembel_interfaces": [{"name": "eno1", "mac": "00:00:5e:00:53:22", "addresses": ["192.0.2.17"]}],
      "bembel_groups": ["slurm-gpu"],
      "bembel_services": ["batch"],
      "bembel_maintenance_window": {"rrule": "FREQ=WEEKLY;BYDAY=TU", "start": "06:00", "duration": "PT2H", "tz": "UTC"},
      "bembel_secret_refs": {"bmc_password": "vault:kv/hpc/bmc/cn-017#password"},
      "bembel_context": "main",
      "bembel_words_version": 42
    }}},
  "all": {"children": ["ungrouped", "bembel_role_compute", "bembel_group_slurm_gpu"]},
  "bembel_role_compute": {"hosts": ["cn-017.example.org"]},
  "bembel_group_slurm_gpu": {"hosts": ["cn-017.example.org"]}
}
```

- The query names its variables in `vars`: `{bembel_role: host.role, …}`. Each name starts with `bembel_`. Without `vars` the server sends the variables of the example.
- The server makes groups `bembel_role_<role>`, `bembel_state_<state>`, `bembel_site_<site>` and `bembel_group_<group>`. Group names use `[a-z0-9_]`.
- With a change set context, each host also gets `bembel_change_set`.
- `--host <name>` returns the variables of one host.

### Variable namespace

- Inventory variables have low precedence in Ansible. A `group_vars` file of a playbook wins with no warning.
- All Bembel variables start with `bembel_`. Teams never define `bembel_*` variables in their repositories.
- `bembel lint ansible <path>` fails when a `group_vars`, `host_vars`, role default or play defines a `bembel_*` variable. Teams run it in CI.
- Secret references go through a lookup, for example `community.hashi_vault.vault_kv2_get`.

### Fact callback

`bembel.core.facts` is a callback plugin (`CALLBACK_NEEDS_ENABLED = True`).

| Ansible moment | What the plugin sends with `observations.post`, source `ansible` |
|---|---|
| A task result with `ansible_facts` | The facts of the fact map, with "as of" = task end time |
| End of the playbook | For each host: `run.status` (`ok`, `changed`, `failed`, `unreachable`), the counts, the playbook name, the change set from `bembel_change_set` |

| Default fact map: fact | Field |
|---|---|
| `ansible_facts['distribution']` + `['distribution_version']` | `config/host.os` |
| `ansible_facts['kernel']` | `config/host.kernel` |
| `ansible_facts['product_serial']` | `config/host.serial` |
| `ansible_facts['processor_vcpus']` | `config/host.vcpus` |
| `ansible_facts['memtotal_mb']` | `config/host.memory` |
| `ansible_facts['interfaces']` with `macaddress` | `config/interface.mac` (by interface name) |

The plugin reads facts only as `ansible_facts['x']`. It sends in batches of 500 and keeps a local spool file when Bembel is down.

### Events that start jobs

A webhook on `bembel.branch.joined` for the space `cfg` starts jobs. Bembel never starts a job by itself.

```yaml
# rulebook for Event-Driven Ansible
- name: Bembel joins
  hosts: all
  sources:
    - ansible.eda.webhook:
        host: 0.0.0.0
        port: 5000
        hmac_secret: "{{ BEMBEL_HOOK_SECRET }}"
        hmac_algo: sha256
        hmac_header: x-bembel-signature
        hmac_format: hex
  rules:
    - name: Provision after a Config join
      condition: event.payload.type == "bembel.branch.joined" and event.payload.bembelspace == "cfg"
      action:
        run_job_template:
          name: provision-hosts
          organization: Default
          job_args:
            extra_vars:
              bembel_change_set: "{{ event.payload.bembelchangeset }}"
```

The webhook uses `signature: body-hmac` for this receiver. See [contract](/bembel/design/contract/#webhooks).

## Chef and Cinc

The target is Cinc; the same APIs serve Chef Infra. The Ohai plugin lives in `integrations/cinc`.

### Ohai plugin

```ruby
Ohai.plugin(:Bembel) do
  provides 'bembel'
  collect_data(:default) do
    bembel Mash.new(Bembel::Node.fetch)   # live, or the local cache
  end
end
```

| Step | Rule |
|---|---|
| Read config | `/etc/bembel/ohai.json`: `url`, `node` (FQDN), `token_file`, `timeout` (default 5 s). |
| Fetch | `GET /v1/spaces/cfg/inventory/chef/nodes/{fqdn}` with the node token. |
| Cache | On success, write `/var/cache/bembel/node.json` (mode `0600`). On failure, read the cache. |
| Result | `node['bembel']` holds the node data, plus `_meta: {from: live \| cache, fetched_at}`. |

- A node token is a service token with scope `read`, limited to one host record. It reads only that node.
- Recipes read `node['bembel']`. Bembel never writes node attributes from outside, because the client saves the whole node at the end of each run.

### Node JSON

`inventory.chef-node` returns JSON that also works with `cinc-client -j` in local or solo mode:

```json
{
  "bembel": {
    "id": "dc1/cfg:host/01JF3Z7T5K8M2Q9W4X6Y1B0C3D",
    "fqdn": "cn-017.example.org",
    "state": "active",
    "role": "compute",
    "image": "rocky-9.5",
    "site": "site-a",
    "rack": "R07",
    "interfaces": [{"name": "eno1", "mac": "00:00:5e:00:53:22", "addresses": ["192.0.2.17"]}],
    "groups": ["slurm-gpu"],
    "maintenance_window": {"rrule": "FREQ=WEEKLY;BYDAY=TU", "start": "06:00", "duration": "PT2H", "tz": "UTC"},
    "secret_refs": {"bmc_password": "vault:kv/hpc/bmc/cn-017#password"},
    "context": "main",
    "words_version": 42
  }
}
```

The keys `policy_name`, `policy_group` and `run_list` appear only when the field map of the team names Bembel as their home.

### Run reports

Bembel accepts the data collector messages of the client.

```ruby
# client.rb
data_collector.server_url "https://bembel.example.org/v1/integrations/chef/data-collector"
data_collector.token      File.read("/etc/bembel/collector-token").strip
data_collector.mode       :both
```

| Message member | Use |
|---|---|
| `message_type` | Only `run_converge` makes observations. `run_start` and others are accepted and dropped. |
| `node_name`, `entity_uuid` | Find the host by its `fqdn` key. An unknown node opens a task in `cfg`. |
| `status`, `end_time` | `run.status` with "as of" = `end_time`. |
| `policy_name`, `policy_group` | Observed `config/host.policy-name`, `config/host.policy-group`. |
| `total_resource_count`, `updated_resource_count` | Observed run counts. |
| `error.class`, `error.message` | Observed `run.error`, cut to 1 KiB. |
| `node.automatic` | Facts of the fact map: `platform`, `platform_version`, `kernel.release`, `macaddress`, `dmi.system.serial_number`, `memory.total`, `cpu.total`. |

- The token is a service token with scope `observe` in `cfg`.
- Bembel stores at most one run report per node per minute. Tests replay recorded messages against a `cinc-zero` server in CI.

### Data bags

:::note[Optional component]
The adapter `chef-data-bags` (L4) writes data bag items at a join in `cfg`.
:::

- Item `bembel/<node-name>` holds the same data as the node JSON, through `PUT /organizations/<org>/data/bembel/<item>`.
- The adapter signs its requests with a client key from a secret file.
- Data bags are global and search has no access control. The adapter refuses sensitive fields and secret references.
- The adapter never writes node attributes, run lists or policy groups.

## GitOps export

An export target of kind `git` writes facts as files to a state repository through a merge request. Cluster state stays in git.

```yaml
export: cluster-facts
kind: git
trigger: join                    # join | manual
query: cluster-hosts             # team query in this space
format: yaml                     # yaml | json
path: "facts/hosts/{host.fqdn}.yaml"
repository:
  forge: gitlab                  # gitlab | github | gitea
  api: https://git.example.org/api/v4
  project: platform/cluster-state
  base: main
  token_file: /run/secrets/git-token
gate: config/ready-to-provision
```

1. After a join, the worker renders one file per record. The rendering is deterministic: sorted keys, LF line ends.
2. It commits on the branch `bembel/<change set or join seq>` and opens a merge request.
3. The commit message carries trailers: `Bembel-Change-Set: cs_…`, `Bembel-Join: dc1/cfg/48213`.
4. The merge request reviews code and rendering. The Bembel join reviewed the facts.
5. An L1 adapter reads the controller status (sync, health, revision) and posts observations with source `gitops`.

Bembel never pushes to the base branch of the repository.

## DNS and DHCP exports

DNS and DHCP servers are foreign. The `net` space is the home of the intended records and reservations. Bembel builds signed bundles; leases come back as observed values.

| Target kind | Files | Check on the server | Apply |
|---|---|---|---|
| `bind` | `named.conf.bembel`, `views/<view>.conf`, `zones/<view>/<zone>.zone` | `named-checkconf -z`, `named-checkzone` | `rndc reconfig`; `rndc reload <zone> in <view>` for each changed zone |
| `kea-dhcp4`, `kea-dhcp6` | `kea-dhcp4.json` or `kea-dhcp6.json` with subnets, pools, options, reservations | `kea-dhcp4 -t <file>` | Control command `config-reload` |

### Build

- A build reads one snapshot of main. A change during the build goes into the next build.
- The same data gives the same bytes. Only records that pass the export gate profile go in. The build report lists the others.
- A bundle holds no secret. TSIG keys stay in a local file on each server.
- A zone serial is `YYYYMMDDnn`. It goes up only when the zone body changes, and never goes down.
- A build makes a new bundle only when the content changed.

| Bundle part | Content |
|---|---|
| `bundle.tar` | The files. |
| `manifest.json` | Target kind, target name, build id, snapshot `seq`, `key_id`, SHA-256 of `bundle.tar` and of each file. |
| `manifest.json.sig` | Ed25519 signature of `manifest.json` with the export key of the instance. |

### Export agent

`bembel agent --config /etc/bembel/agent.yaml` runs on each DNS or DHCP server.

| Step | Rule |
|---|---|
| Pull | Every 60 s with jitter: `exports.bundle` with `If-None-Match`. A token with role `puller` for this target. |
| Verify | Signature with a trusted key (at most two during a key rotation); the target name equals the agent config; the snapshot is not lower than the current one; all hashes match. |
| Check | The check command of the kind runs on a copy. |
| Install | Write each changed file to a temporary file, `fsync`, `rename`. Swap the `current` symlink. |
| Apply | The apply command of the kind. |
| Report | `exports.report` with the build id, the result and, for BIND, the served serial of each zone. |
| Keep | The last 5 releases. `bembel agent rollback --to <build>` works without Bembel. |

A failed step keeps the current release and reports the error. A pin (`exports.pin`) builds a new bundle with the content of an older build and higher serials.

### Leases

- The DHCP agent reads the Kea lease file or lease database and posts observations with source `kea`: the address, the MAC, the client id, the lease end.
- Bembel finds the address through the scope of the reporting server, never by the IP alone.
- A lease for a MAC that no interface has opens a task "unknown client" for the owner of the scope.

## Imports

An import creates a branch with commands. The space owner reviews and joins it like any other branch.

### OpenNetAdmin (L5)

`bembel import ona --dsn <mariadb-url> --map map.yaml --space net` reads the OpenNetAdmin database with a read-only user. It writes a command file and calls `imports.create` with `format: commands`.

| OpenNetAdmin table | Bembel kind |
|---|---|
| `subnets` | `network/prefix` (subnet) |
| `blocks` | `network/prefix` (container) or `network/range`, by the map file |
| `hosts`, `interfaces` | `config/host`, `config/interface`, `network/address` |
| `dns` (A, AAAA, PTR) | `fqdn` of the address; Bembel derives the records again |
| `dns` (CNAME, MX, NS, SRV, TXT) | `network/dns-record` |
| `domains` with a server | `network/zone` |
| `dhcp_pools` | `network/range` with purpose `dhcp-pool` |
| `dhcp_server_subnets`, `dhcp_options` | `network/dhcp-scope` |
| `vlans`, `vlan_campuses` | `network/vlan`, `network/vlan-domain` |
| `custom_attributes` | Aspect `ona/attributes` |

- Each imported record gets the landscape key `ona-ref` = `ona:<table>:<id>`. A second import updates records by this key.
- The map file gives what OpenNetAdmin cannot hold: the VRF of each subnet, the owner team, which domains are zones.
- Each data problem becomes a finding on the import branch, with the table and the row id.
- Parallel run: an L1 adapter reads OpenNetAdmin each night and reports differences as findings. After `clean_nights` (default 14) runs with no difference, the team freezes OpenNetAdmin and retires it.

### DCIM CSV import

`imports.create` with `format: csv` takes one file per kind and a mapping:

```yaml
kind: phy:physical/device@1
match: [physical/device.serial]          # update when a record has this value
columns:
  Name: physical/device.name
  Serial: physical/device.serial
  Rack: {field: physical/device.rack, lookup: "site/room/rack"}
  "Position (U)": {field: physical/device.position, as: units}
  Model: {field: physical/device.type, lookup: "vendor/model"}
```

| File | Required columns |
|---|---|
| `sites.csv` | name |
| `rooms.csv` | site, name |
| `racks.csv` | site, room, name, height |
| `device-types.csv` | vendor, model, height, depth |
| `devices.csv` | name, rack, position, face, vendor, model, serial |
| `ports.csv` | device, name, media, speed |
| `cables.csv` | a_device, a_port, b_device, b_port, media, length, label |

- The import runs the files in the order of the table. A lookup resolves a name path to an id.
- A row with an error becomes a finding with the file and the row number. The other rows import.

## Kept tools

| Tool | Adapter level | Role |
|---|---|---|
| DCIM, for example FNT Command | L1 read first, L4 later | Read import; later, work orders at a join |
| OpenNetAdmin | L5 | Import, parallel run, retire |
| Wiki | L3 | A page shows a saved query live |
| Issue tracker | L4 | An issue with a label opens a change set; Bembel comments at each join |
| OIDC provider | L1 | Accounts and groups stay there |
| Monitoring, discovery | L1 | Observed values |
| DNS and DHCP servers | Export, L1 | Signed bundles out, leases in |
| Git state repository | Export, L1 | Merge requests out, controller status in |
| Ansible, Cinc | Client door, L1, L4 | Inventory and node data, facts and run reports, jobs after joins |
