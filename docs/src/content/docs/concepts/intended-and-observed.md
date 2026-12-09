---
title: Intended and observed values
description: People decide intended values; hosts and tools report observed values. Bembel compares them. Ansible, Cinc and GitOps teams read the facts and keep their own code.
sidebar:
  order: 6
---

An **intended value** is what people decide, for example the OS image of a host. An **observed value** is what a source reports, with the source and an "as of" time. **Drift** is the difference between the two.

![The loop of intended and observed values between Bembel, the configuration tools and the hosts](../../../assets/design/intended-observed.svg)

## Field modes

| `mode` | Written by | Example |
|---|---|---|
| `intended` (default) | Commands on a branch, then a join | `role`, `fqdn` |
| `observed` | `observations.post` from a source | `kernel`, `vcpus` |
| `both` | Both; the engine compares them | `os-image` |

- An observed value never overwrites an intended value.
- To take an observed value as intended, run `record.adopt` on a branch.
- `sources` lists the allowed sources in priority order. `max_age` ignores older values.
- After the time `drift.after`, drift gives a finding. With `task: true` it also opens a task for the owner team.

## Configuration teams

Bembel holds the facts and memberships of hosts. Teams keep and run their own code. Bembel never writes playbooks, cookbooks or manifests, and never runs them.

| Field group | Home |
|---|---|
| Identity, place, addresses, interfaces, MACs | Bembel |
| Owner, life cycle, maintenance window, group membership, intended role or image | Bembel |
| Secrets | A secret store. Bembel holds references only. |
| Playbooks, roles, cookbooks, policies, manifests | The team repository |
| OS, kernel, CPU, memory, run status | The host. Bembel keeps them as observed values. |

| Tool | Reads intended values with | Sends observed values with |
|---|---|---|
| Ansible | Inventory plugin `bembel.core.inventory` | Callback plugin `bembel.core.facts` |
| Cinc and Chef | Ohai plugin `bembel`: data under `node['bembel']` | The data collector operation `chef.data-collector` (`run_converge` messages) |
| GitOps | A git export target: `bembel exports sync` or a merge request from the server | Controller status through `exports.status` |

All Bembel variables in Ansible start with `bembel_`. Teams never define `bembel_*` variables in their repositories; `bembel lint ansible` checks this.

## Example

The host `cn-017.example.org` has this field:

```yaml
os-image: {type: string, mode: both, sources: [ansible, chef], drift: {level: warning, task: true}}
```

1. The config team sets the intended value `rocky-9.5` and joins.
2. The inventory gives `bembel_image: rocky-9.5`. The playbook installs it.
3. The fact callback reports `rocky-9.4`, because the run failed on this host.
4. After `drift.after`, Bembel gives a drift warning and opens a task for the config team.
5. A person fixes the cause and runs the playbook again. The next report clears the drift.

`drift.list` shows all hosts with drift in a space.

## Go deeper

- [Data model](/bembel/design/data-model/#intended-and-observed-values): modes, sources and drift.
- [Integrations](/bembel/design/integrations/): Ansible, Cinc, GitOps, DNS and DHCP bundles.
- Next concept: [Access, agents and privacy](/bembel/concepts/access-and-agents/).
