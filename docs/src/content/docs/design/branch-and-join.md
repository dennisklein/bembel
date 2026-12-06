---
title: Branch and join
description: Commands, branches, change sets, holds, gates, the join algorithm with its three steps, review rules, idempotency and ordering.
sidebar:
  order: 4
---

Every change to words and data is a command on a branch. The change is in use on that branch at once. A join brings the branch into main after the space owner reviews the forecast.

![The join pipeline: forecast with words, data, rules and gates, then review, then one transaction on main](../../../assets/design/join.svg)

## Commands

A client sends a batch of commands to one branch of one space. The batch is atomic: all commands apply, or none.

```http
POST /v1/spaces/phy/branches/br_01JF40Q8V2/commands
Idempotency-Key: 6f1c2f1e-4f52-4a64-9d0e-0c1c8c7a5b10
Content-Type: application/json

{"commands": [
  {"op": "record.create", "kind": "physical/device", "template": "physical/gpu-node-4u",
   "set": {"physical/device.name": "gpu-017", "physical/device.rack": "dc1/phy:rack/01JF3Y…"},
   "sketch": true, "estimate": ["physical/device.power"]},
  {"op": "pool.allocate", "pool": "dc1/phy:rack/01JF3Y…#front", "holder": "$0", "size": 4, "strategy": "first"}
], "dry_run": false}
```

- `$n` refers to the thing that command `n` of the same batch creates.
- `dry_run: true` runs the batch and rolls it back. The answer is the same, without commit.
- The answer holds the events, the findings that the batch adds or clears, and the new head `seq` of the branch.

### Command catalogue

| `op` | Input | Events | Notes |
|---|---|---|---|
| `record.create` | `kind` (home) or `thing` (facet), `set`, `estimate`, `sketch`, `template`, `state` | `record.created` | A home record proposes a new thing. A template adds child records. |
| `record.update` | `thing`, `set`, `unset`, `estimate`, `final`, `expect_seq` | `record.updated` | See patch rules below. |
| `record.set-state` | `thing`, `state` | `record.state-changed` | Life-cycle transition. |
| `record.adopt` | `thing`, `field`, `source` | `record.updated` | Copies the effective observed value into the intended value. |
| `record.retire` | `thing`, `merged_into` | `record.retired` | Home records only. The thing retires at the join. |
| `record.delete` | `thing` | `record.deleted` | Facets, and records that this branch proposed. |
| `edge.connect` | `kind`, `a`, `b`, `set` | `record.created` | An edge is a thing. |
| `edge.disconnect` | `edge` | `record.retired` | — |
| `member.add` | `group`, `member`, `role` | `member.added` | Not for computed groups. |
| `member.remove` | `group`, `member` | `member.removed` | — |
| `pool.allocate` | `pool`, `holder`, `size` or `span`, `strategy`, `hold` | `pool.allocated` | The server chooses the span. |
| `pool.release` | `pool`, `holder`, `grace` | `pool.released` | — |
| `word.put` | `declaration` | `word.changed` | Create or change a word. A breaking change needs `translation`. |
| `word.deprecate` | `name` | `word.deprecated` | — |
| `word.retire` | `name` | `word.retired` | Removes current values at the join. History keeps them. |
| `word.publish` | `name`, `published` | `word.published` | Adds the word to the front door, or removes it. |
| `crosswalk.put` | `declaration` | `word.changed` | See the words step. |
| `conflict.resolve` | `thing` or `word`, `path`, `take` (`ours`, `theirs`, `value`), `value` | `conflict.resolved` | Clears one conflict of the last forecast. |

### Patch rules

- `set` maps field paths to values. A field that is absent stays as it is.
- `unset` lists field paths to remove.
- A JSON `null` in `set` is an error (`422 validation.failed`). Thus "absent" and "null" never mix.
- `expect_seq` makes the command fail with `409 record.changed` when the record changed after that `seq`.

### Commands on main

A command on main skips the review, so it needs three things:

1. The permission `main.write`. Only service roles have it.
2. A direct-main policy in the space settings that names the subject and the kinds, for example an adapter of a foreign space.
3. No new finding at level `stop`. Else the batch fails with `422 rule.stop`.

Observations and holds do not use commands on main. They have their own operations.

## Branches

| Property | Rule |
|---|---|
| `name` | `^[a-z0-9][a-z0-9._/-]{0,63}$`, unique in the space. |
| `author` | The subject that opened it. |
| `acts_for` | The person, when the author is an agent. |
| `change_set` | Optional. At most one branch per space in one change set. |
| `visibility` | `space` (default): all readers of the space see it. `private`: only the author and the person it acts for, until a review request. |
| `state` | `open`, `review`, `approved`, `joined`, `closed`. |

| Transition | Trigger |
|---|---|
| `open` → `review` | `branches.request-review` |
| `review` → `approved` | `branches.approve` by a valid approver |
| `review` → `open` | `branches.reject` |
| `review`, `approved` → `open` | A new command on the branch. The approval is void. |
| `approved` → `joined` | `branches.join` |
| `open`, `review`, `approved` → `closed` | `branches.close`, or the stop of its change set |

- A closed branch keeps its events. Its proposed things leave the registry.
- An agent has at most 20 open branches. The reaper closes an agent branch with no command for 30 days.
- Evidence is a file or a link on a branch, for example the diff of an Ansible check run. The review shows it.

## Change sets

A change set spans spaces: one id, one branch in each space that it touches. Each owner joins their own branch.

| Property | Rule |
|---|---|
| `id` | `cs_<ULID>`. |
| `title`, `external_ref` | Text, and an optional link, for example the issue that opened it. |
| `branches` | One branch per space. A space joins the set with `change-sets.add-space`. |
| `gates` | Order gates between its branches. |
| `state` | Derived: `open` (no branch joined), `joining` (some joined), `joined` (all joined or closed, at least one joined), `stopped`. |

- A record on one branch of the set may refer to a thing that another branch of the set proposes.
- `change-sets.stop` closes all open branches of the set and releases its holds.
- There is no lock across spaces. Each join is local.

## Holds

A hold reserves a span of a pool on main, for one change set, with an expiry. Other branches cannot allocate in it.

| Property | Rule |
|---|---|
| `pool`, `span` or `size` | The span. With `size`, the server chooses it with `best-fit`. |
| `change_set` | Required. |
| `expires_at` | Default now + `P14D`. At most now + `P90D`. |
| `state` | `active`, `converted`, `released`, `expired`. |

- The pool owner sets the hold policy in the pool record: `free` (anyone with `hold.write` in the space) or `none` (no holds; `409 hold.not-allowed`).
- A hold applies on main at once. It needs no review.
- A `pool.allocate` with `hold` on a branch of the same change set takes a span inside the hold.
- At the join of that branch, the allocated spans replace the hold. The rest of the hold stays until it expires or a person releases it.
- The reaper expires holds. Event `hold.expired` goes to the change set author.

## Gates

| Gate | Defined in | Passes when | Example |
|---|---|---|---|
| Order | The change set | The branch of the named other space in this set is joined. | Config joins after Physical. |
| Profile | Space settings | Each record that the branch creates or changes, of the named kinds, passes the profile. | Hosts must pass `config/ready-to-provision`. |
| Check | Space settings | A CEL check over published words of another space passes, read at the main `seq` of that space. | Each new device has a management address in `net`. |

- The engine refuses an order gate that closes a cycle (`409 gate.cycle`).
- The forecast records the `seq` of each space that a gate reads.
- A closed gate blocks the join (`409 join.gate-closed`).

## The join

### Forecast

`branches.forecast` runs the join steps in one read-only transaction (`REPEATABLE READ`). It changes nothing.

1. **Words step.** Combine the word changes of the branch with main.
2. **Data step.** Merge each changed record, field by field, with three versions.
3. **Rules step.** Run the rules on the merged result and compare the findings with main.
4. **Gates.** Evaluate all gates of the space and the change set.
5. **Hash.** SHA-256 over the branch head `seq`, the main `seq`, the `seq` of each gated space, and the sorted results of steps 1 to 4.

The forecast holds the hash, the word results, the conflicts, the new, cleared and accepted findings, the gate results, and counts of created, changed and retired records.

### Words step

| Case | Result |
|---|---|
| Word only on the branch | Added. |
| Same word, additive changes on both sides | Union: fields, list values (main order first), rules. |
| Same word, both sides add a field with the same name and other definitions | Conflict `word.both-changed`. |
| Breaking change on the branch, word unchanged in main | The release goes up. The translation runs on all main records at the join. |
| Breaking change on both sides | Conflict `word.both-changed`. |
| Word retired in main, still used on the branch | Conflict `word.retired`. |
| Crosswalk on the branch | Applied: see below. |

A translation is an ordered list of steps:

| Step | Effect |
|---|---|
| `rename-field` | `from`, `to` |
| `map-values` | Value map for a list or an `enum` field, for a split or a merge of values |
| `convert` | A CEL expression from the old value to the new value, for example a new unit |
| `fill` | A CEL expression that gives a value where a field becomes required |
| `remove-field` | The value leaves the current state. History keeps it. |

A crosswalk maps a field of one word to a field of another word with one meaning, with a value map. At the join:

- Values of the `from` field fill empty `to` fields.
- Different values in both give the conflict `field.both-changed`.
- The `from` word becomes `deprecated` with `replaced_by`.
- Later commands that write the `from` field write the `to` field.
- The crosswalk stays, so the next join asks nothing.

At a join with a translation, the engine also translates the overlay rows of all other open branches in the space. Thus every branch always uses the words of main plus its own changes.

### Data step

For each record in the overlay: `base` is the main value at first touch, `ours` is the branch value, `theirs` is the current main value.

| Condition per field | Result |
|---|---|
| `ours = base` | Take `theirs`. |
| `theirs = base` | Take `ours`. |
| `ours = theirs` | Take it. |
| `set` field | Set merge: `base − removed(ours) − removed(theirs) + added(ours) + added(theirs)`. |
| Else | Conflict `field.both-changed`. |

| Conflict type | When |
|---|---|
| `field.both-changed` | Both sides changed one field to different values. |
| `record.deleted-on-main` | The branch changed a record that main retired or deleted. |
| `record.changed-on-main` | The branch deleted a record that main changed. |
| `key.taken` | A new record has a key or a unique value that main now holds. |
| `pool.overlap` | An allocation of the branch overlaps a span or a hold in main. |
| `graph.end-full` | An edge of the branch meets an end that main has filled. |
| `ref.retired` | A reference of the branch points to a thing that retired. |
| `lifecycle.transition` | The merged state change is not an allowed transition. |
| `word.both-changed`, `word.retired` | From the words step. |

- `conflict.resolve` on the branch clears a conflict. `take: theirs` drops the branch value, `take: ours` keeps it, `value` sets a new one.
- A resolution sets `base` of the record to the current main value. The next forecast does not report the conflict again.
- The engine notifies the actor of the last main event on that field. That person may work in any space.

### Rules step

- The impact set is: records that the branch changed; records one hop away by reference, edge or parent; all records of kinds whose rules the branch changed.
- The engine runs the rules on the merged result for the impact set. See [rules](/bembel/design/rules/).
- It compares the result with the findings in main: new, cleared, unchanged.
- A new finding at level `stop` blocks the join (`409 join.stop-findings`).
- A new finding at level `warning` does not block. The approver accepts it by id.

### Review

| Join policy (space setting) | Who can approve |
|---|---|
| `owner` (default) | A person with `join.approve` in the space. The author may approve their own branch. |
| `four-eyes` | A person with `join.approve` who is not the author, not the person the branch acts for, and not an actor of any command on the branch. |

- Four-eyes applies always, whatever the policy, when the forecast holds: a breaking change of a published word; the retire of a word that has values; more than `join.bulk_threshold` (default 50) retired or deleted records.
- Agents and services never approve and never join (`403 join.approver-kind`).
- An approval binds to the forecast hash. It also lists the accepted warning findings.

### Join transaction

`branches.join` runs in one transaction:

1. Take the sequence lock of the space.
2. Compute the forecast again on current main. A hash other than the approved hash gives `409 join.stale` and sets the branch back to `review`.
3. Apply the translations to main and to the overlays of the other open branches.
4. Write the merged records and words into main, with history. Write the pack rows with `on_main = true`. The database constraints check them.
5. Convert the holds that the branch used into allocations.
6. Set the proposed things to `active` and their keys to active.
7. Append the events of the merged changes, then `branch.joined`. They are contiguous in the event log.
8. Increase `words_version` when words changed. Store each new word release.
9. Update the findings and tasks of main.
10. Set the branch to `joined`. Write the audit row and the outbox rows. Commit.

After the commit, the workers start what follows from the outbox: webhooks, export builds, adapter actions at level L4.

## Idempotency and ordering

- Each command call, `branches.join`, `holds.create`, `change-sets.create` and each import needs an `Idempotency-Key`. A retry with the same key returns the stored answer. See [contract](/bembel/design/contract/#idempotency).
- A second `branches.join` on a joined branch returns the stored join result with `200`.
- Commands and joins of one space serialise on its sequence lock. Their events are in commit order, gap-free.
- Joins of different spaces run in parallel. Only order gates order them.
- The landscape feed orders events of all spaces by commit time of their outbox rows.

## Limits

| Limit | Default | Setting |
|---|---|---|
| Records in one join | 100 000 | `join.max_records` |
| Join transaction time | 60 s | `join.timeout` |
| Rule evaluation time in one forecast | 30 s | `join.rules_timeout` |
| Open branches of one agent | 20 | `agents.max_open_branches` |
| Idle time before an agent branch closes | 30 days | `agents.branch_idle` |

## Tables

```sql
CREATE TABLE change_set (
  id            uuid PRIMARY KEY,
  title         text NOT NULL,
  external_ref  text,
  author        uuid NOT NULL,
  stopped_at    timestamptz
);

CREATE TABLE hold (
  id          uuid PRIMARY KEY,
  space       smallint NOT NULL,
  pool        uuid NOT NULL,
  pool_name   text NOT NULL DEFAULT '',
  change_set  uuid NOT NULL REFERENCES change_set,
  expires_at  timestamptz NOT NULL,
  state       text NOT NULL CHECK (state IN ('active', 'converted', 'released', 'expired'))
);  -- the span itself is a row in pool_span or a pack table, with hold = id

CREATE TABLE gate (
  id          uuid PRIMARY KEY,
  space       smallint NOT NULL,          -- the space whose join waits
  change_set  uuid REFERENCES change_set, -- set for order gates
  gtype       text NOT NULL CHECK (gtype IN ('order', 'profile', 'check')),
  body        jsonb NOT NULL
);

CREATE TABLE forecast (
  branch      uuid NOT NULL,
  hash        bytea NOT NULL,
  result      jsonb NOT NULL,
  created_at  timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (branch, hash)
);

CREATE TABLE approval (
  branch      uuid NOT NULL,
  hash        bytea NOT NULL,
  approver    uuid NOT NULL,
  accepted    uuid[] NOT NULL DEFAULT '{}',  -- accepted warning findings
  at          timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (branch, hash)
);

CREATE TABLE evidence (
  id      uuid PRIMARY KEY,
  branch  uuid NOT NULL,
  title   text NOT NULL,
  media   text NOT NULL,                -- text/plain, application/json, text/uri-list
  body    bytea NOT NULL CHECK (length(body) <= 1048576),
  author  uuid NOT NULL,
  at      timestamptz NOT NULL DEFAULT now()
);
```
