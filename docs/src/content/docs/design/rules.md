---
title: Rules
description: The CEL environment of Bembel, its variables and custom functions, the cost limits, the levels, and where rules run.
sidebar:
  order: 5
---

A rule is a word with a CEL expression and a level. The engine runs rules; no LLM runs in a rule check. The same CEL environment serves filters, computed fields, profiles, gates and translations.

## Where CEL runs

| Place | Expression | Result | Effect |
|---|---|---|---|
| Command on a branch | Rules of the touched records and of records one hop away | Findings | Returned with the command. A `stop` finding does not block on a branch. |
| Command on main | The same | Findings | A new `stop` finding rejects the batch (`422 rule.stop`). |
| Join forecast | Rules on the merged result for the impact set | New, cleared, unchanged findings | A new `stop` finding blocks the join. |
| Profile gate, export gate | The rules and required fields of a profile | Pass or gap | A gap blocks the join or leaves the record out of the export. |
| Check gate | A boolean expression over another space | Pass or fail | A fail blocks the join. |
| Profile check | `records.profile-gap` | Gap list | Shown in forms. No block. |
| Computed field | `compute` of a field | A value | Read only. Computed at read time. |
| Query filter | `where` of a query, a screen or a computed group | Boolean per record | Selects records. |
| Translation | `convert` and `fill` steps | A value | Applied at the join. |
| Signal | A rule of the `meta` space | A proposal | Optional component. See [atlas](/bembel/design/atlas/). |

## Rule declaration

```yaml
word: rule
name: facility/mixed-airflow
release: 1
description: A rack does not mix front-to-back and back-to-front airflow.
on: phy:physical/rack@1
uses:
  rack: phy:physical/rack@1
  device: phy:physical/device@1
  cooling: phy:facility/cooling@2
when: self.state != 'retired'
check: >-
  !(children(self, 'physical/device').exists(d, d.cooling.airflow == 'front-to-back') &&
    children(self, 'physical/device').exists(d, d.cooling.airflow == 'back-to-front'))
level: warning
message: "Devices in rack {self.rack.name} move air in opposite directions."
```

| Key | Rule |
|---|---|
| `on` | The pinned kind or aspect. The rule runs for each record of that kind, or with that aspect. |
| `uses` | Aliases for pinned words. Only these words are visible in the expression. |
| `when` | Optional precondition. `false` skips the record. |
| `check` | Boolean. `true` means the record passes. |
| `level` | `info`, `warning` or `stop`. |
| `message` | Text with `{path}` placeholders. A placeholder is a plain field path, not CEL. |

## Levels

| Level | On a branch | On main (direct command) | At the join | In a gate |
|---|---|---|---|---|
| `info` | Shown | Shown | Listed | Ignored |
| `warning` | Shown | Shown | Listed; the approver accepts it | Ignored |
| `stop` | Shown, no block | Rejects the batch | Blocks the join | Fails the profile |

- A rule acts at level `stop` only after its join. On its own branch it acts at `warning`, because nobody reviewed it yet.
- A rule that reads another space acts at most at `warning`. Only a gate can stop a change across spaces.
- An evaluation error gives the finding `rule.error` at level `warning`, never `stop`. Use `has()` to test for absent values.

## CEL engine

Bembel evaluates CEL with the `cel-interpreter` crate. Bembel adds its own checker, its own cost limits and its own functions.

### Supported CEL features

| Feature | Supported |
|---|---|
| Literals: `int`, `uint`, `double`, `string`, `bytes`, `bool`, `null`, lists, maps | Yes |
| Operators: `+ - * / %`, `== != < <= > >=`, `&& \|\| !`, `? :`, `in`, `[]`, field selection | Yes |
| Macros: `has`, `all`, `exists`, `exists_one`, `map`, `filter` | Yes |
| Functions: `size`, `contains`, `startsWith`, `endsWith`, `matches`, `string`, `int`, `uint`, `double`, `bytes`, `timestamp`, `duration`, `max`, `min` | Yes |
| Timestamp and duration arithmetic and comparison | Yes |
| Protocol buffer message types, `type()` names | No |
| Optional values (`?.`, `optional.of`) | No |
| CEL extension libraries (strings, math, sets, encoders) | No. Bembel functions replace the parts that rules need. |
| CEL type checker | No. The Bembel checker replaces it. |

### Declaration check

The engine checks each CEL expression when a command puts a word, a screen or a query. A failed check gives `422 cel.invalid` with the position.

1. The text has at most 4 KiB. The parsed tree has at most 1000 nodes. Comprehensions nest at most 2 deep.
2. Each identifier is a variable of the table below, or a comprehension variable.
3. Each function is in the allow list, with the right number of arguments.
4. Each field path exists in the words of `uses`. Where the field type is known, the checker compares types. A comparison of an `enum` field with a string checks that the list holds the value.
5. The static cost is at most `rules.max_static_cost`.

### Variables

| Variable | Type | Content |
|---|---|---|
| `self` | record | The record under check. |
| `now` | timestamp | The start time of the run. Equal for all records of one run. |
| `ctx` | map | `space` (name), `branch` (`main` or the branch id), `change_set` (id or `null`). |

A record value has these members:

| Member | Content |
|---|---|
| `id` | The thing id. |
| `kind` | The full name of the kind. |
| `space` | The space of the record. |
| `state` | The life-cycle state. |
| `sketch` | `true` for a sketch. |
| `estimates` | The list of estimated field paths. |
| `<alias>.<field>` | A field value of a word in `uses`. Absent when not set. |

### Custom functions

Relation functions return records of the current context. A list result has a maximum size; the checker uses it for the static cost.

| Function | Returns | Max size |
|---|---|---|
| `ref(r, 'alias.field')` | The record that a `ref` field points to, or `null` | 1 |
| `parent(r)` | The parent record, or `null` | 1 |
| `ancestors(r)` | Parent, grandparent, … | 32 |
| `children(r, 'team/kind')` | Child records of that kind | 1000 |
| `backrefs(r, 'alias.field')` | Records whose `ref` field points to `r` | 1000 |
| `edges(r, 'team/kind')` | Edge records at end `r` | 1000 |
| `peer(edge, r)` | The other end of an edge | 1 |
| `members(group)` | Member records | 1000 |
| `groups(r)` | Group records of `r` | 1000 |
| `find('space:team/kind', 'alias.field', value)` | Records with that value in a key or a unique field | 100 |

| Function | Returns |
|---|---|
| `observed(r, 'alias.field')` | `{value, source, as_of}` of the effective observed value, or `null` |
| `drift(r, 'alias.field')` | `true` when intended and observed values differ |
| `estimate(r, 'alias.field')` | `true` when the value is an estimate |
| `passes(r, 'team/profile')` | `true` when the record passes the profile. Not allowed inside a profile. |
| `quantity(q, 'unit')` | The value of a `quantity` in that unit, as `double` |
| `sum(list)` | Sum of a list of numbers |
| `lower(s)`, `upper(s)`, `trim(s)` | String |
| `split(s, sep)`, `join(list, sep)` | List, string |
| `inWindow(t, w)` | `true` when time `t` is inside window `w` |
| `nextWindow(t, w)` | Start of the next window after `t` |

Network pack functions take strings in canonical form:

| Function | Returns |
|---|---|
| `isIP(s)`, `isCIDR(s)` | `bool` |
| `ipFamily(s)` | `4` or `6` |
| `cidrContains(c, x)` | `true` when CIDR `c` contains the address or CIDR `x` |
| `cidrOverlaps(a, b)` | `bool` |
| `cidrPrefixLength(c)` | `int` |
| `cidrHost(c, n)` | The `n`-th host address of `c` |

Physical pack functions:

| Function | Returns |
|---|---|
| `freeUnits(rack, 'front' \| 'rear')` | Free rack units, `int` |
| `largestFreeBlock(rack, 'front' \| 'rear')` | Largest contiguous free units, `int` |

## Cost limits

`cel-interpreter` has no cost model. Bembel bounds each evaluation with three guards.

| Guard | How | Default | Setting |
|---|---|---|---|
| Static cost | The checker walks the tree. Each node costs 1. A comprehension over a function result multiplies the cost of its body by the max size of the result. | 1 000 000 | `rules.max_static_cost` |
| Runtime budget | Each custom function charges 10 units per call and 1 unit per returned record against a counter of the evaluation. | 100 000 | `rules.max_runtime_cost` |
| Time | Each custom function checks a deadline. Evaluations run on a bounded blocking pool. | 50 ms per evaluation; 2 s per command; 30 s per forecast | `rules.eval_timeout`, `rules.command_timeout`, `join.rules_timeout` |

- An exceeded budget or deadline ends the evaluation with the finding `rule.cost-exceeded` at level `warning`.
- Lists in record values are at most 1000 items. Thus macros over values stay bounded.
- In one run, the engine caches each relation result for each record.

## Findings and tasks

| Table | Content |
|---|---|
| `finding` | Current findings of each branch: computed, replaced on each run. |
| `task` | Findings that persist: drift with `task: true`, orphan facets, retired references, signals. A team works on them. |

- After each command: rules for the touched records and records one hop away.
- After each join: rules for the impact set in main.
- Each night: a full run of all rules in main of each space (worker `rules.full_run`).

```sql
CREATE TABLE finding (
  space      smallint NOT NULL,
  branch     uuid NOT NULL,
  thing      uuid NOT NULL,
  rule       text NOT NULL,          -- team/name@release
  level      text NOT NULL CHECK (level IN ('info', 'warning', 'stop')),
  message    text NOT NULL,
  first_seq  bigint NOT NULL,        -- seq at which it appeared
  PRIMARY KEY (space, branch, thing, rule)
);

CREATE TABLE task (
  id          uuid PRIMARY KEY,
  space       smallint NOT NULL,
  thing       uuid,
  cause       text NOT NULL,         -- drift, facet.orphan, ref.retired, signal
  owner_team  uuid NOT NULL,
  title       text NOT NULL,
  state       text NOT NULL CHECK (state IN ('open', 'done', 'dismissed')),
  due         timestamptz,
  created_at  timestamptz NOT NULL DEFAULT now()
);
```

## Profiles

- A profile passes for a record when the record has all `requires` fields, every rule of the profile passes, and the `no_sketch` and `no_estimates` flags hold.
- The gap is the list of missing fields and failing rules, with their messages.
- `records.profile-gap` returns the gap of a record. A form shows only the gap when the screen asks for it.
- A profile gate and an export gate use the same evaluation.
