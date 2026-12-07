---
title: Rules
description: The CEL environment of Bembel, its variables and custom functions, the rule snapshot, the cost limits, the levels, and where rules run.
sidebar:
  order: 6
---

A rule is a word with a CEL expression and a level. The engine runs rules; no LLM runs in a rule check. The same CEL environment serves filters, computed fields, profiles, gates and translations.

## Where CEL runs

| Place | Expression | Result | Effect |
|---|---|---|---|
| Command on a branch | Rules of the touched records and their impact set | Findings | Returned with the command. A `stop` finding does not block on a branch. |
| Command on main | The same | Findings | A new `stop` finding rejects the batch (`422 rule.stop`). |
| Join forecast | Rules on the merged result for the impact set | New, cleared, unchanged findings | A new `stop` finding blocks the join. |
| Profile gate, export gate | The rules and required fields of a profile | Pass or gap | A gap blocks the join, or holds the record back from the export; see [integrations](/bembel/design/integrations/#build). |
| Check gate | A boolean expression over another space | Pass or fail | A fail blocks the join (Later). |
| Profile check | `records.profile-gap` | Gap list | Shown in forms. No block. |
| Computed field | `compute` of a field | A value | Read only. Computed at read time. |
| Query filter | `where` of a query, a screen or a computed group, with `params` | Boolean per record | Selects records. |
| Translation | `convert` and `fill` steps | A value | Applied at the join (Later). |
| Signal | A signal rule over the atlas projection | A proposal | Later. See [atlas](/bembel/design/atlas/). |

## Rule declaration

```yaml
word: rule
name: facility/mixed-airflow
release: 1
description: A rack does not mix front-to-back and back-to-front airflow.
on: physical/rack
when: self.state != 'retired'
check: >-
  !(children(self, 'physical/device').exists(d, d.cooling.airflow == 'front-to-back') &&
    children(self, 'physical/device').exists(d, d.cooling.airflow == 'back-to-front'))
level: warning
message: "Devices in rack {rack.name} move air in opposite directions."
```

| Key | Rule |
|---|---|
| `on` | The kind or aspect (pinned when it lives in another space). The rule runs for each record of that kind, or with that aspect. |
| `uses` | Optional aliases. The engine derives an alias from the last segment of each word name (`physical/rack` → `rack`). `uses` is needed only when two names clash. |
| `when` | Optional precondition. `false` skips the record. |
| `check` | Boolean. `true` means the record passes. |
| `level` | `info`, `warning` or `stop`. |
| `message` | Text with `{path}` placeholders. A placeholder is a plain field path, not CEL. A placeholder must not name a `sensitive` field. |

## Levels

| Level | On a branch | On main (direct command) | At the join | In a gate |
|---|---|---|---|---|
| `info` | Shown | Shown | Listed | Ignored |
| `warning` | Shown | Shown | Listed; the approver accepts it | Ignored |
| `stop` | Shown, no block | Rejects the batch | Blocks the join | Fails the profile |

- A rule acts at level `stop` only after its join. On its own branch it acts at `warning`, because nobody reviewed it yet.
- A rule that reads another space acts at most at `warning`. Only a gate can stop a change across spaces.
- An evaluation error gives the finding `rule.error` at level `warning`, never `stop`. Use `has()` to test for absent values.
- A stored rule can fail its check when a run starts, for example after an upgrade of the engine. It does not run. Each record that it runs for gets a finding under the key of the rule, with the reason of the check.
- This finding has level `stop` when the rule acts at `stop`; else it has level `warning`. A `stop` rule that fails its check fails closed: each command on main and each join that changes one of its records stops, also when main has the finding already. A new release of the rule that passes its check, or its retire, ends this.

## CEL engine

Bembel evaluates CEL with the maintained `cel` crate. Only `bembel-rules` imports it, at a pinned version, because the crate is before 1.0. Bembel adds its own checker, its own cost limits and its own functions.

The supported subset has no protocol buffer types, no optional values and no extension libraries. Bembel functions replace the parts that rules need. See the [CEL reference](/bembel/reference/cel/).

### Declaration check

The engine checks each CEL expression when a command puts a word, a screen or a query. A failed check gives `422 cel.invalid` with the position.

1. The text has at most 4 KiB. The parsed tree has at most 1000 nodes and at most 32 levels; the argument of `string()` and `bytes()` and the items of a list or a map count one level more. Comprehensions nest at most 2 deep.
2. Each identifier is a variable of the table below, or a comprehension variable.
3. Each function is in the allow list, with the right number of arguments. A conversion such as `int()` or `bytes()` takes only the types that CEL converts. A literal pattern of `matches()` compiles.
4. Each field path exists in the words that the expression can see. Where the field type is known, the checker compares types. A comparison of an `enum` field with a string checks that the list holds the value.
5. The static cost is at most `rules.max_static_cost`.
6. Relation calls take only literals, `self`, fields of `self`, `params` or another relation call as arguments. They nest at most 2 deep.
7. For an agent, the checker refuses an expression that names a `sensitive` or `secret-ref` field. Where the kind of a relation record is open, it resolves the alias against the words of the team, and refuses an alias that no word has. An expression of an agent gets no value of such a field, and a column of a query gives `[redacted]`.

### Variables

| Variable | Type | Content |
|---|---|---|
| `self` | record | The record under check. |
| `now` | timestamp | The start time of the run. Equal for all records of one run. |
| `ctx` | map | `space` (name), `branch` (`main` or the branch id), `change_set` (id or `null`). |
| `params` | map | Typed screen and query parameters. Only in filters of screens and queries. |

A record value has these members:

| Member | Content |
|---|---|
| `id` | The thing id. |
| `kind` | The full name of the kind. |
| `space` | The space of the record. |
| `state` | The life-cycle state. |
| `sketch` | `true` for a sketch. |
| `estimates` | The list of estimated field paths. |
| `<alias>.<field>` | A field value of a word that the expression can see. Absent when not set. |

`selection(panel)` and `gap(profile)` are keywords of the screen declaration, not CEL.

### Custom functions

Relation functions read the [rule snapshot](#rule-snapshot), never the database. A list result has a maximum size; the checker uses it for the static cost.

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

Value, string, window, Network and Physical functions: see the [CEL reference](/bembel/reference/cel/).

## Rule snapshot

Before a run, the engine loads one in-memory snapshot. It holds the impact set and the records that the rules read through relation functions, as the run sees them: main, plus the branch overlay, plus the merge result in a forecast.

- The checker lists the relation calls of each rule from the parsed tree. The loader runs one SQL query per call for all records of the run, in the open transaction. Nested calls load in a second pass.
- `find` reads `thing_key` and `record_unique` of main, plus the keys in the snapshot.
- A lookup that misses the snapshot gives `rule.error`.
- Commands, the forecast, the nightly run and queries use the same snapshot code. A query loads it for each batch of candidates.

## Cost limits

The `cel` crate gives an iteration limit and a cancellation deadline. Bembel sets both for each evaluation. It adds a static cost, a runtime budget and limits for each call.

| Guard | How | Default | Setting |
|---|---|---|---|
| Static cost | The checker walks the tree. Each node costs 1. A comprehension over any list multiplies the cost of its body by the maximum size of the list: 1000 for value lists, a map, a JSON value and a member of `params`, the max size for function results. | 1 000 000 | `rules.max_static_cost` |
| Runtime budget | Each custom function and `matches()` charge 10 units per call and 1 unit per returned record against a counter of the evaluation. `+`, `string()`, `bytes()` and the string functions charge 1 unit for each 64 bytes. `matches()` charges 1 unit for each 64 bytes of a pattern at its first use in the evaluation, and for each 64 bytes of the text times the width of the pattern. A list or a map that the evaluation builds (a literal, `+`, `map`, `filter`) charges 1 unit for each 8 items that it copies, nested items too. The iteration limit counts comprehension steps. | 100 000 | `rules.max_runtime_cost` |
| Time | The evaluation runs on a bounded blocking pool with no database handle. Each comprehension step and each call of a custom function or of `matches()` reads the deadline; the deadline ends the evaluation. | 50 ms per evaluation; 2 s per command; 20 s per forecast | `rules.eval_timeout`, `rules.command_timeout`, `join.rules_timeout` |
| Query | One call of `records.query`, `queries.run`, `search.run` or the inventory. The filter of each candidate stops at the deadline. | 5 s; 10 000 candidates | `query.timeout`, `query.max_scan` |

- An exceeded budget or deadline ends the evaluation with the finding `rule.cost-exceeded` at level `warning`.
- Lists in record values are at most 1000 items. Thus macros over values stay bounded.
- A string or a `bytes` value is at most 64 KiB. A list that `+` builds is at most 10 000 items.
- The pattern of `matches()` compiles to at most 10 MiB. Common Unicode patterns such as `^\w{1,64}$` fit. A larger pattern gives `rule.error`.
- The rule engine keeps the compiled patterns in a cache for all evaluations, by pattern text. It holds 64 units: a pattern that compiles to at most 1 MiB takes 1 unit, a larger one 8 units. A new pattern removes the patterns that were not used for the longest time. A pattern from the cache charges the budget as a new one does, so the cost of an evaluation does not depend on the cache.
- The width of a pattern is the number of characters and classes that it holds, with each repetition counted out: `a{3}b` has a width of 4. One match can do this many steps for each byte of the text. Thus `a{3000}c` on a text of 64 KiB exceeds the budget before the match.
- A window is at most 366 days long. Its `rrule` has at most 96 start times in a day, and no `BYSECOND`, `COUNT` or `DTSTART`.

## Findings and tasks

| Table | Content |
|---|---|
| `finding` | Current findings of each branch: computed, replaced on each run. |
| `task` | Findings that persist: drift with `task: true`, orphan facets, retired references, signals. A team works on them. |

- After each command: rules for the touched records and their impact set.
- After each join: rules for the impact set in main.
- Each night: a full run of all rules in main of each space (worker `rules.full_run`). It also brings drift up to date and gives `facet.orphan` and `ref.retired`, each with a task.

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
- A profile can have `when`, as a rule has. A record whose `when` is false passes the profile.
- The gap is the list of missing fields and failing rules, with their messages.
- `records.profile-gap` returns the gap of a record. A form shows only the gap when the screen asks for it.
- A profile gate and an export gate use the same evaluation.
