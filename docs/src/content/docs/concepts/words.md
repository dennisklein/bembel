---
title: Words
description: Words are the vocabulary of a space. They define what records can hold, and teams change them at run time on a branch.
sidebar:
  order: 2
---

**Words** define what the records of a space can hold: kinds, fields, lists, rules. Words are data, not code. A team changes its words on a branch, and the space owner joins them, as for records.

## Four layers

Bembel opens each layer as far as its change is safe to combine.

| Layer | It holds | Who changes it | How |
|---|---|---|---|
| Grammar | Field types, primitives, the rule language, view types | Engineers | A release of the engine |
| Words | Kinds, aspects, lists, rules, profiles, templates | Teams | Commands on a branch, then a join |
| Data | Records and their values | Members of a space | Commands on a branch, then a join |
| Screens | Layouts of panels | Each person | At once, only for that person |

## Word types

| Type | It defines | Example |
|---|---|---|
| `kind` | A type of thing: keys, fields, parent, life cycle | `physical/device` |
| `aspect` | A group of fields and rules for one or more kinds | `facility/cooling` |
| `list` | The allowed values of an `enum` or `set` field | `facility/airflow` |
| `rule` | A CEL check with a level | `facility/mixed-airflow` |
| `profile` | A named set of rules and required fields | `config/ready-to-provision` |
| `template` | Default values and child records for a new record | `physical/gpu-node-4u` |

An aspect is the usual way to grow. It adds fields to a kind and does not change the kind itself.

## Properties of a word

- **Full name** `team/name`. The team part is the owner team.
- **Release** and **revision**. An additive change adds 1 to the revision.
- **State**: `draft`, `active`, `deprecated` or `retired`. A retired word takes no new values; history keeps the old values.
- **Use counts**: records with a value, fill rate, time of the last value, rules and screens that use the word.

| Change | Additive | Breaking |
|---|---|---|
| Field | New optional field | Rename, remove, other type, becomes required |
| List | New value at the end | Remove or rename a value |
| Rule | New rule | Higher level, stricter check |

Bembel refuses a breaking change with `422 word.breaking`. Deprecate the old word and add a new one.

:::note[Later]
Breaking changes with a translation of the existing data come after the first release.
:::

## Five doors for a change

| You want to change... | Door | In use |
|---|---|---|
| A layout, a filter, columns | Screen | At once, for you |
| A field, a list value, a rule | Word | At once on your branch; in main after the join |
| Records and values | Data | At once on your branch; in main after the join |
| Code that draws inside a view type, only for you (Later) | Slot | At once, for you, in a sandbox |
| A field type, a view type, a primitive | Request to the engineers | After an engine release |

## Example

The facility team wants to record the airflow of each device. Nobody needs a code release for this.

1. Search the existing words first (`words.search`). Reuse a word when one fits.
2. Open a branch in `phy` and put two words:

   ```yaml
   word: list
   name: facility/airflow
   description: The direction of the air through a device.
   values: [front-to-back, back-to-front, side-to-side]
   ---
   word: aspect
   name: facility/cooling
   description: How a device moves air.
   applies_to: [physical/device]
   fields:
     airflow: {type: enum, list: facility/airflow}
   ```

3. Set `facility/cooling.airflow` on some devices on the same branch. The forms of the branch show the field at once.
4. The owner of `phy` reviews and joins. All devices in main can then hold the field.

## Go deeper

- [Words](/bembel/design/words/): all properties, field types and change rules.
- [Architecture](/bembel/design/#four-layers-and-a-slot): the layers and the doors.
- Next concept: [Branches, review and join](/bembel/concepts/branches-and-joins/).
