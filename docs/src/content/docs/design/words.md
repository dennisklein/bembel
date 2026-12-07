---
title: Words
description: Word types, their properties and changes, declaration examples, field definitions, field types, published words and breaking changes.
sidebar:
  order: 3
---

Words are data. They live in a space and change by commands on a branch, as records do. A join merges them into main; see [branch and join](/bembel/design/branch-and-join/#words-step).

| Word type | It defines | Example |
|---|---|---|
| `kind` | A type of thing: its keys, its own fields, its parent kind, its life cycle. | `physical/device` |
| `aspect` | A group of fields and rules for one or more kinds. | `facility/cooling` |
| `list` | Ordered allowed values for `enum` and `set` fields. | `facility/airflow` |
| `rule` | A CEL check with a level. | `facility/mixed-airflow` |
| `profile` | A named set of rules and required fields. | `config/ready-to-provision` |
| `template` | Default values and child records for a new record. | `physical/gpu-node-4u` |

A breaking change with a translation is Later; see [Breaking changes](#breaking-changes).

## Properties of every word

| Property | Rule |
|---|---|
| Full name | `team/name`; the team part is the owner team. `name` matches `^[a-z][a-z0-9-]{0,47}$` and is unique in the space. Other spaces pin a word as `space:team/name@release`; see [ids](/bembel/design/data-model/#ids). |
| `release` | Integer from 1. Goes up only with a breaking change. In the first release every word has release 1. |
| `revision` | Integer from 1. Goes up with each additive change in a release. |
| `description` | Required. Plain text, at most 2000 characters. |
| `state` | `draft` (only on a branch), `active`, `deprecated` (accepted, warns on write, hidden in new forms), `retired` (no new values; old values stay in history). |
| `published` | True when the word is in the front door of the space. |
| Use counts | Computed: records with a value, applicable records, fill rate, time of the last value, rules and screens that use the word. |

| Change | Additive (revision + 1) | Breaking (release + 1, translation) |
|---|---|---|
| Field | New optional field, becomes `sensitive` | Rename, remove, other type, other unit, becomes required, becomes `unique`, stops being `sensitive` |
| List | New value at the end, new label | Remove, rename, split or merge values |
| Rule | New rule at any level; see [levels](/bembel/design/rules/#levels) | Higher level of a rule, stricter check |
| Kind | New aspect applies, new optional key | New required key, new life-cycle rule |

In the first release a breaking change gives `422 word.breaking`.

## Declaration examples

```yaml
word: aspect
name: facility/cooling
description: How a device moves air.
applies_to: [physical/device, physical/device-type]
published: true
fields:
  airflow: {type: enum, list: facility/airflow, from: type, label: {en: Airflow, de: Luftstrom}}
  inlet-max: {type: quantity, unit: degC}
rules: [facility/mixed-airflow]
```

```yaml
word: kind
name: config/host
description: A named logical system with interfaces.
keys: [fqdn]
fields:
  fqdn: {type: string, pattern: '^[a-z0-9.-]+$', key: fqdn}
  role: {type: enum, list: config/host-role}
  device: {type: ref, target: phy:physical/device@1}
  kernel: {type: string, mode: observed, sources: [ansible, chef]}
  os-image: {type: string, mode: both, sources: [ansible, chef], drift: {level: warning, task: true}}
  primary-address: {type: ref, target: net:network/address@1}
  serial: {type: string, mode: observed, sources: [ansible, chef]}
  vcpus: {type: integer, mode: observed, sources: [ansible, chef]}
  memory: {type: quantity, unit: MiB, mode: observed, sources: [ansible, chef]}
  bmc-password: {type: secret-ref}
life_cycle:
  states: [planned, provisioning, active, maintenance, retired]
  initial: planned
  transitions: {planned: [provisioning, retired], provisioning: [active, planned], active: [maintenance, retired], maintenance: [active, retired]}
```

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

```yaml
word: template
name: physical/gpu-node-4u
description: A 4U GPU server with 8 fabric ports.
kind: physical/device
values: {physical/device.role: gpu-node}
children:
  - {kind: physical/port, count: 8, name: "ib{n}", link: physical/port.device}  # n = 0..7
```

## Field definition

| Property | Meaning |
|---|---|
| `type` | A field type from the table below. |
| `label`, `description` | Text for forms and docs: a string, or a map of BCP 47 tags, for example `{en: Airflow, de: Luftstrom}`. |
| `list` | For `enum` and `set`: the list (pinned when it lives in another space). |
| `target` | For `ref`: the kind (pinned when it lives in another space). |
| `unit` | For `quantity`: a unit from the unit table of the grammar. |
| `default` | A value for new records. |
| `from` | A field path of a referenced record. The value comes from there unless the record sets it. |
| `compute` | A CEL expression. The field is read only. |
| `key` | A landscape key name. The value becomes a registry key. |
| `unique` | `space`: unique in main of the space. The table `record_unique` guards it. |
| `mode` | `intended` (default), `observed` or `both`. |
| `sources` | For `observed` and `both`: allowed sources in priority order. |
| `max_age` | For observed values: older values do not count. Default `P7D`. |
| `drift` | For `both`: `{level, task, after}`. |
| `sensitive` | True: never sent to an agent (chat or MCP), a log or an export. Search does not index it. |
| `pool` | For `integer`: the value is a span in a [pool](/bembel/design/primitives/#pool). |
| `members` | For `text`: the value is the filter of a computed [group](/bembel/design/primitives/#membership). |

A list value is `{value: front-to-back, label: {en: Front to back, de: Vorn nach hinten}}`; records store only `value`. The space setting `languages` (for example `[en, de]`) gives the order of fallback.

## Field types

| Type | JSON form | Rules |
|---|---|---|
| `string` | string | At most 1 KiB. Optional `pattern`. |
| `text` | string | At most 64 KiB. |
| `integer` | number | Signed 64-bit. Optional `min`, `max`. |
| `decimal` | string | Up to 38 digits, for example `"2.40"`. |
| `boolean` | boolean | — |
| `date` | string | RFC 3339 full date. |
| `timestamp` | string | RFC 3339 in UTC. |
| `duration` | string | ISO 8601, for example `PT10M`. |
| `quantity` | object | `{"value": "2.4", "unit": "kW"}`. The unit is in the dimension of the field. |
| `enum` | string | One value of the list. |
| `set` | array | Values of a list, or strings. No duplicates. Unordered. |
| `ref` | string | A thing id of the target kind. |
| `url` | string | `https` or `http`. |
| `json` | object | At most 16 KiB. Optional JSON Schema. |
| `secret-ref` | string | A URI with a configured scheme, for example `vault:kv/hpc/bmc#password`. |
| `window` | object | `{"rrule": "FREQ=WEEKLY;BYDAY=TU", "start": "06:00", "duration": "PT2H", "tz": "Europe/Berlin"}`. |
| `ip` | string | Network pack. A host address, RFC 5952 form for IPv6. |
| `cidr` | string | Network pack. Host bits are zero. |
| `mac` | string | Network pack. Lower case with colons. |
| `units` | object | Physical pack. `{"from": 12, "to": 15, "face": "front"}`. |

The JSON Schema of a field follows this table. `compute` fields are `readOnly`; observed fields are not in `values`; `required` applies only when `sketch` is false. A `json` schema may not use an external `$ref`; the server checks it with the `jsonschema` crate without default features.

`words.schema` returns the JSON Schema 2020-12 of the words of a space in a context. Its `ETag` is the words version plus the last word `seq` of the branch.

## Published words

- A published word is in the front door of its space. Other spaces refer only to published words, pinned to a release.
- A `ref` field, a rule, a screen and a saved query in another space may read only published words of the target space.
- The engine keeps backlinks: who uses which published word, and how often.
- Later, the `four-eyes` policy applies to a breaking change of a published word. The forecast lists the backlinks, and each space with a pin of the old release gets a task. A pin is a dependency marker: reads give values in the current release.

## Breaking changes

:::note[Later]
Breaking changes come with translations after the first release.
:::

A translation is an ordered list of steps:

| Step | Effect |
|---|---|
| `rename-field` | `from`, `to` |
| `map-values` | Value map for a list or an `enum` field, for a split or a merge of values |
| `convert` | A CEL expression from the old value to the new value, for example a new unit |
| `fill` | A CEL expression that gives a value where a field becomes required |
| `remove-field` | The value leaves the current state. History keeps it. |
| `move-field` | Moves a field into another word of the same space, with an optional value map. |

- The forecast runs each step on each affected main record. A failing `convert` or an empty `fill` is the conflict `translation.failed` for that record.
- The join translates main. It does not translate other open branches. The forecast lists open branches that changed records of the word as the conflict `word.open-branches`; their authors join or close them first.
- After a `move-field`, the `from` field is `deprecated` with `replaced_by`. A write to it warns. Nothing redirects it.
- Two words with one meaning in two spaces use a change set with one branch in each space.
