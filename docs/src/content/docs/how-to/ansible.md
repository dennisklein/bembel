---
title: Use Bembel with Ansible
description: Read hosts with the inventory plugin bembel.core.inventory, send facts back with the callback bembel.core.facts, and set up an AWX or AAP inventory source.
sidebar:
  order: 7
---

:::tip[What you learn]
Ansible reads its hosts and `bembel_*` variables from a pinned team query, and sends facts and the run status back as observed values.
:::

## Before you start

- ansible-core 2.16 or later.
- A pinned team query in `cfg`, for example `ansible-hosts@7`. It selects the hosts and names the variables; see [saved queries](/bembel/design/screens/#saved-queries).
- A service token with the scopes `read` and `observe`, of a service with the source `ansible`. See [create tokens](/bembel/how-to/tokens/#create-a-service-token).

## 1. Install the collection

```yaml
# collections/requirements.yml
collections:
  - name: https://github.com/dennisklein/bembel.git#/integrations/ansible
    type: git
    version: main
```

Install it with `ansible-galaxy collection install -r collections/requirements.yml`.

## 2. Read the inventory

The file name must end with `bembel.yml` or `bembel.yaml`.

```yaml
# inventory/bembel.yml
plugin: bembel.core.inventory
url: https://bembel.example.org
space: cfg
query: ansible-hosts@7          # pinned: name@revision
context: main                   # main | branch:<id> | changeset:<id>
cache: true
cache_plugin: ansible.builtin.jsonfile
cache_connection: ~/.cache/ansible/inventory
compose:
  ansible_host: bembel_primary_address
```

```sh
export BEMBEL_TOKEN=bmb_svc_…
ansible-inventory -i inventory/bembel.yml --graph
```

Expected groups: `bembel_role_*`, `bembel_state_*`, `bembel_site_*` and `bembel_group_*`, for the values that the hosts have. Each host has `bembel_id`, `bembel_context`, `bembel_from` and the variables of the query. `bembel_state` and `bembel_primary_address` come only when the record has a state and a primary address.

| Option | Env | Default |
|---|---|---|
| `url` | `BEMBEL_URL` | — |
| `token` | `BEMBEL_TOKEN` | — |
| `space` | `BEMBEL_SPACE` | `cfg` |
| `query` | `BEMBEL_QUERY` | — |
| `context`, `as_of` | `BEMBEL_CONTEXT`, `BEMBEL_AS_OF` | `main` |
| `fallback_file`, `fallback_max_age` | — | `~/.cache/bembel/inventory-<key>.json`, `P1D` |

When Bembel does not answer, the plugin uses its last good answer up to `fallback_max_age`. Each host then has `bembel_from: cache`. To run `--check --diff` against planned values, set `context: changeset:cs_01JF…`.

## 3. Send facts back

```ini
# ansible.cfg
[defaults]
callbacks_enabled = bembel.core.facts

[callback_bembel]
url = https://bembel.example.org
space = cfg
```

The callback reads `BEMBEL_TOKEN`. It maps `distribution`, `kernel`, `product_serial`, `processor_vcpus`, `memtotal_mb` and the interface MACs to `config/host.*` and `config/interface.mac`.

At the end of the play the callback sends `config/run` with the status and counts. It finds a host by `fqdn` = `inventory_hostname`.

Set `BEMBEL_CHANGE_SET` to link the run to a change set. When Bembel is down, or answers `401`, `403` or `404`, the batches wait in `~/.cache/bembel/spool`. Only the next run with the same `url`, `space` and token sends them.

## 4. Lint the variable names

Only Bembel sets `bembel_*` variables. Add this check to CI:

```sh
bembel lint ansible .
```

```text
./group_vars/all.yml:1: warning: bembel_site is set in group_vars/; Bembel owns bembel_* names
./host_vars/web-01.example.org.yml:1: error: bembel_role is set in host_vars/; Bembel owns bembel_* names
bembel: 1 bembel_* names are set in the Ansible files
```

- It fails with exit code 1 when a `bembel_*` name is set in `host_vars/`, play `vars`, `set_fact` and similar places.
- It warns for `group_vars/` and role `defaults/`.
- You can give some paths in place of `.`, for example `inventory/ playbooks/`. A path that does not exist stops the lint with exit code 2.

## AWX or AAP

1. Create a credential type **Bembel**.

   ```yaml
   # Input configuration
   fields:
     - {id: url, type: string, label: Bembel URL}
     - {id: token, type: string, label: Bembel token, secret: true}
   required: [url, token]
   # Injector configuration
   env:
     BEMBEL_URL: "{{ url }}"
     BEMBEL_TOKEN: "{{ token }}"
   ```

2. Create a credential of this type with the service token.
3. Add an inventory source: **Sourced from a project**, file `inventory/bembel.yml`, with the credential. The project needs `collections/requirements.yml`.
4. Attach the same credential to the job template, so the callback can send facts.

Other runners without the plugin use the script `scripts/bembel-inventory --list` of the collection. It reads `BEMBEL_URL`, `BEMBEL_TOKEN` and `BEMBEL_QUERY`. It marks each value as unsafe, so Ansible never templates a value from Bembel.

:::tip[Next]
- [Start jobs after a join](/bembel/how-to/jobs-after-joins/)
- [Ansible in the design](/bembel/design/integrations/#ansible)
- [Inventory operations](/bembel/reference/api/#observed-facts-and-inventory)
:::
