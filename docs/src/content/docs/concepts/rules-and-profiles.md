---
title: Rules and profiles
description: Rules check records with CEL and give findings at a level. A profile names the rules and fields that a record needs for one purpose.
sidebar:
  order: 4
---

A **rule** is a word with a CEL expression and a level. The engine runs it on each change and at each join. A **profile** names the rules and the required fields for one purpose, for example `ready-to-provision`.

## Rules and levels

A rule that does not pass gives a **finding**. The level of the rule decides what the finding does.

| Level | On a branch | Command on main | At the join | In a profile |
|---|---|---|---|---|
| `info` | Shown | Shown | Listed | Ignored |
| `warning` | Shown | Shown | The approver accepts it | Ignored |
| `stop` | Shown, no block | Rejects the batch | Blocks the join | Fails the profile |

- A rule acts at level `stop` only after its own join. On its branch it acts at `warning`.
- A rule that reads another space acts at most at `warning`.
- An error in a rule gives the finding `rule.error` at level `warning`, never `stop`.
- A **task** is a finding that persists, with an owner team and a state.

## How the engine runs rules

- Bembel uses CEL with cost limits. The checker refuses an expression that is too costly before it runs.
- A rule reads other records only through relation functions, for example `children(self, 'physical/device')`.
- On a change, the engine runs the rules of the changed records and of the records whose rules read them.
- No LLM runs in a rule check. A program runs each rule.

## Sketches and estimates

A record can start as a **sketch**. A sketch may miss required fields. A value can be an **estimate**, for example a planned power draw.

## Profiles and gates

A profile is a word with required fields, rules and an optional `when`. The **gap** of a record is the list of missing fields and failing rules. A form can show only the gap.

| Gate | Effect of a gap |
|---|---|
| Profile gate in the space settings | The join of the branch waits. |
| Gate of an export target | The record keeps its last exported state. A task goes to the owner. |

## Example

The facility team does not want racks that mix airflow directions:

```yaml
word: rule
name: facility/mixed-airflow
description: A rack does not mix front-to-back and back-to-front airflow.
on: physical/rack
check: >-
  !(children(self, 'physical/device').exists(d, d.cooling.airflow == 'front-to-back') &&
    children(self, 'physical/device').exists(d, d.cooling.airflow == 'back-to-front'))
level: warning
message: "Devices in rack {rack.name} move air in opposite directions."
```

The config team lists what a provisioning run needs:

```yaml
word: profile
name: config/ready-to-provision
description: A host has what a provisioning run needs.
applies_to: [config/host]
when: self.state in ['provisioning', 'active']
no_sketch: true
no_estimates: true
requires: [config/host.fqdn, config/host.role, config/host.device]
rules: [config/host-has-address]
```

With a profile gate on `config/host`, a host in state `provisioning` without an address cannot join main.

## Go deeper

- [Rules](/bembel/design/rules/): where CEL runs, variables, functions and limits.
- [CEL reference](/bembel/reference/cel/): the supported features and the Bembel functions.
- Next concept: [Pools, holds and change sets](/bembel/concepts/pools-holds-change-sets/).
