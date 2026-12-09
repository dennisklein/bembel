---
title: Branch and join
description: Commands, branches, change sets, holds, gates, the join with its steps, review rules, idempotency and ordering.
sidebar:
  order: 5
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
| `record.update` | `thing`, `set`, `unset`, `estimate`, `final`, `sketch`, `expect_seq` | `record.updated` | See patch rules below. `sketch: false` ends a sketch; it fails while a required field is missing. `final` lists paths whose estimate marks go. |
| `record.set-state` | `thing`, `state` | `record.state-changed` | Life-cycle transition. |
| `record.adopt` | `thing`, `field`, `source` | `record.updated` | Copies the effective observed value into the intended value. |
| `record.retire` | `thing` | `record.retired` | Home records only. The thing retires at the join. |
| `record.delete` | `thing` | `record.deleted` | Facets, and records that this branch proposed. |
| `edge.connect` | `kind`, `a`, `b`, `set` | `record.created` | An edge is a thing. |
| `edge.disconnect` | `edge` | `record.retired` | — |
| `pool.allocate` | `pool`, `holder`, `size` or `span`, `strategy`, `hold` | `pool.allocated` | The server chooses the span. On a branch the span becomes a branch hold on main at once. |
| `pool.release` | `pool`, `holder`, `grace` | `pool.released` | — |
| `word.put` | `declaration` | `word.changed` | Create or change a word. A breaking change gives `422 word.breaking` (translations are Later). |
| `word.deprecate` | `name` | `word.deprecated` | — |
| `word.retire` | `name` | `word.retired` | Removes current values at the join. History keeps them. |
| `word.publish` | `name`, `published` | `word.published` | Adds the word to the front door, or removes it. |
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

A command on main reads the thing of each reference and facet with a share lock, as the [join](#join-transaction) does. Observations and holds do not use commands on main. They have their own operations.

## Branches

| Property | Rule |
|---|---|
| `name` | `^[a-z0-9][a-z0-9._/-]{0,63}$`, unique in the space. |
| `author` | The subject that opened it. |
| `acts_for` | The person, when the author is an agent. |
| `change_set` | Optional. At most one branch per space in one change set. |
| `visibility` | `space` (default): all readers of the space see it. `private`: only the author and the person it acts for, until a review request. See [who reads](#branches). |
| `state` | `open`, `review`, `approved`, `joined`, `closed`. |

| Transition | Trigger |
|---|---|
| `open` → `review` | `branches.request-review` |
| `review` → `approved` | `branches.approve` by a valid approver (policy `four-eyes`) |
| `review` → `open` | `branches.reject` |
| `review`, `approved` → `open` | A new command on the branch. The approval is void. |
| `approved` → `joined` | `branches.join` |
| `open`, `review` → `joined` | `branches.join` by a valid approver under the policy `owner`. It approves and joins in one call. |
| `open`, `review`, `approved` → `closed` | `branches.close`, or the stop of its change set |

- Who reads a `private` branch: its author, the person it acts for, and each agent of these persons, because an agent reads what its person reads. No other subject reads it, also no holder of `space.admin`.
- One rule decides each read of a branch: `branches.list`, `branches.get`, `branches.get-by-id`, `branches.diff`, `branches.evidence-list`, `findings.list`, `events.list`, record reads and queries in a branch context, `records.history`, `words.list` and `records.profile-gap`. A branch that the rule hides gives the answer of an unknown id, also to a write such as a command or a close.
- Who writes: a person with `branch.write` on any open branch with visibility `space`; on a `private` branch only its author and the person it acts for; an agent only on branches that it opened.
- The event feed hides the events of a private branch from other readers, also after a close. After the review request, a reader whose cursor passed them gets the changes through `branches.diff`, not through the feed. See [contract](/bembel/design/contract/#events).
- A closed branch keeps its events. Its proposed things go to state `discarded`; their ids stay reserved.
- An agent has at most 20 open branches. The reaper closes an agent branch with no command for 30 days.
- Evidence is a file or a link on a branch, for example the diff of an Ansible check run. The review shows it.

## Change sets

A change set spans spaces: one id, one branch in each space that it touches. Each owner joins their own branch.

| Property | Rule |
|---|---|
| `id` | `cs_<ULID>`. |
| `title`, `external_ref` | Text, and an optional link, for example the issue that opened it. |
| `branches` | One branch per space. `change-sets.create` takes `spaces[]` and `branches[]` (open branches that join the set). A space joins later with `change-sets.add-space`. |
| `gates` | Order gates between its branches. Later. |
| `state` | Derived: `open` (no branch joined), `joining` (some joined), `joined` (all joined or closed, at least one joined), `stopped`. |

- A record on one branch of the set may refer to a thing that another branch of the set proposes. The data step then gives the conflict `ref.proposed` until that branch joins. So the proposing branch joins first.
- `change-sets.stop` closes all open branches of the set and releases its holds. An agent stops only a set without holds and without open branches of other authors; see [agents](/bembel/design/access/#agents-that-act-for-a-person).
- A stop of a stopped set changes nothing and gives the set. Of two stops at the same time, one stops the set; both give the stopped set.
- The stop takes the sequence locks of the spaces of the set, then a lock on the change set row. When the set has a branch or a hold in another space at that point, the stop starts again with that space.
- `change-sets.add-space`, `branches.create` with `change_set` and `holds.create` read the change set row with a share lock. So they wait for a running stop and then see the set as stopped.

## Holds

A hold is a span of a pool on main that an open branch or a change set takes. Other branches and main skip it. A hold needs no review.

| Hold | Made by | Ends |
|---|---|---|
| Branch hold | Each `pool.allocate` on a branch | The join turns it into an allocation. `branches.close` frees it. |
| Change set hold | `holds.create`: `pool`, `size` or `span`, `change_set`, `expires_at` (default now + `P14D`, at most now + `P90D`) | A `pool.allocate` with `hold` on a branch of the set takes a span inside it; the join turns that span into an allocation. The rest stays until `holds.release` or expiry. |
| Grace hold | `pool.release` with `grace` | The reaper frees the span at `expires_at`. On a branch the hold waits for the join; then the span of main goes to the hold. A holder that its pack keeps (a `deprecated` address) keeps its span, and the reaper retires it. |

- Only the change set author, the person the author acts for, or a holder of `space.admin` creates, extends or releases a change set hold. Agents never do.
- `holds.create` and `pool.allocate` choose the span under the sequence lock of the space.
- The reaper expires change set holds. Event `hold.expired` goes to the change set author.

## Gates

| Gate | Defined in | Passes when | Example |
|---|---|---|---|
| Order | The change set | The branch of the named other space in this set is joined. Later. | Config joins after Physical. |
| Profile | Space settings | Each record that the branch creates or changes, of the named kinds, passes the profile. | Hosts must pass `config/ready-to-provision`. |
| Check | Space settings | A CEL check over published words of another space passes, read at the main `seq` of that space. Later. | Each new device has a management address in `net`. |

- The engine refuses an order gate that closes a cycle (`409 gate.cycle`).
- A profile can have `when`. A record whose `when` is false passes the profile and the gate.
- The read set of the forecast holds the inputs of each gate.
- A closed gate blocks the join (`409 join.gate-closed`).

## The join

### Forecast

`branches.forecast` runs the join steps in one `REPEATABLE READ` transaction under the sequence lock of the space. It changes no record and no word.

1. **Words step.** Combine the word changes of the branch with main.
2. **Data step.** Merge each changed record, field by field, with three versions.
3. **Rules step.** Run the rules on the merged result and compare the findings with main.
4. **Gates.** Evaluate all gates of the space and the change set.
5. **Hash.** SHA-256 over the RFC 8785 (JCS) form of the result of steps 1 to 4: word results, merged values, conflicts, the new, cleared and accepted findings, gate results. It holds no `seq`.

The forecast stores its result, its hash and its read set: the `seq` of each record, word, pack row and gate input that it read. It also holds counts of created, changed and retired records.

The words step, the data step, the conflict rules and the hash are pure functions over in-memory words and records. The store loads their input and writes their output.

### Words step

| Case | Result |
|---|---|
| Word only on the branch | Added. |
| Same word, additive changes on both sides | Union: fields, list values (main order first), rules. |
| Same word, both sides add a field with the same name and other definitions | Conflict `word.both-changed`. |
| Breaking change on the branch | Refused at the command (`422 word.breaking`). Translations are Later; see [words](/bembel/design/words/#breaking-changes). |
| Merged word that breaks the main word | Conflict `word.both-changed` at each breaking path. Main never takes a breaking change. |
| Word retired in main, still used on the branch | Conflict `word.retired`. |

### Data step

For each record in the overlay: `base` is the main value at first touch, `ours` is the branch value, `theirs` is the current main value.

The retire of a word removes its values from each main record, also from the records that the branch does not change. The result holds these records as changed.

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
| `key.taken` | A new record has a key or a unique value that main holds. |
| `graph.end-full` | An edge of the branch meets an end that main has filled. |
| `tree.cycle` | The merged parents give a cycle or a depth over 32. The join checks the tree on main after it writes the merged records. |
| `ref.retired` | A reference of the branch points to a thing that is retired, discarded or merged. Or a facet of the branch belongs to such a thing. |
| `ref.proposed` | A merged record refers to a thing that another branch of the change set still proposes. Or the merged record is a facet of such a thing. |
| `ref.unknown` | A reference of the merged record points to a thing that the registry does not hold, or to a thing of another kind. Or a facet belongs to a thing that the registry does not hold. |
| `lifecycle.transition` | The merged state change is not an allowed transition. |
| `word.both-changed`, `word.retired` | From the words step. |

- `conflict.resolve` on the branch clears a conflict and changes only its field path. `base` at that path becomes the current main value; other paths keep their `base`. The next forecast does not report the conflict again.
- `take: ours` keeps the branch value. `take: theirs` sets the branch value at that path to the current main value; `value` sets it to the given value.
- The engine checks a given value like `record.update`: field, type, schema, reference target and tree rule.
- For a word, the engine merges the result with the main word. A breaking change of the main word gives `422 word.breaking`.
- The engine notifies the actor of the last main event on that field. That person may work in any space.

### Rules step

- The checker stores the read paths of each rule: the kinds that its relation functions read from `on`. The impact set is the changed records, plus the records of the `on` kind of each rule whose read paths lead to a changed record. A rule with `find()` or more than 3 hops impacts all records of its `on` kind.
- The engine runs the rules on the merged result for the impact set, over the rule snapshot. See [rules](/bembel/design/rules/#rule-snapshot).
- It compares the result with the findings in main: new, cleared, unchanged.
- A new finding at level `stop` blocks the join (`409 join.stop-findings`).
- A new finding at level `warning` does not block. The approver accepts it by its `thing` and `rule`.
- A forecast that reaches `join.rules_timeout` fails with `409 join.rules-timeout` and names the records that it did not check. It never passes them.
- After each join, the findings of main equal a full rule run on main.

### Review

| Join policy (space setting) | Who can approve |
|---|---|
| `owner` (default) | A person with `join.approve` in the space. The author may approve their own branch. |
| `four-eyes` | A person with `join.approve` who is not the author, not the person the branch acts for, and not an actor of any command on the branch. |

- The `four-eyes` policy applies always, whatever the space setting, when the forecast holds: the retire of a word that has values; more than `join.bulk_threshold` (default 50) retired or deleted records; later, a breaking change of a published word.
- The join checks four eyes again, because main can get values of a word that the branch retires. When the approver took part in the branch, the join gives `409 join.stale`. The stored forecast then asks for four eyes.
- Agents and services never approve and never join (`403 join.approver-kind`).
- An approval binds to the forecast hash. It lists the accepted warnings as (`thing`, `rule`) pairs. Under the policy `owner`, `branches.join` by a valid approver approves and joins in one call.

### Join transaction

`branches.join` runs in one transaction:

1. Take the sequence lock of the space.
2. Compare the read set of the approved forecast with the current `seq` values. Unchanged: use the stored result. Changed: run the forecast again; a hash other than the approved hash gives `409 join.stale` and sets the branch back to `review`.
3. Apply the translations to main (Later).
4. Convert the holds of the branch: delete or cut each hold span that the branch allocates.
5. Write the merged records and words into main, with history, in two phases. First each main record that changes its values or leaves main removes its rows in `thing_key`, `record_unique`, `edge_end`, `pool_span` and the pack tables. Then each merged record writes these rows, and the database constraints check them.
6. Set the proposed things to `active` and their keys to active.
7. Append the events of the merged changes, then `branch.joined`. They are contiguous in the event log. `branch.joined` names `first_seq`, `last_seq`, `words_version`, the counts and `fqdns`: the `fqdn` keys of the changed things, at most 500, with `fqdns_truncated`.
8. Store each new word release. Increase `words_version` when words changed.
9. Update the findings and tasks of main.
10. Set the branch to `joined`. Write the audit row and the outbox rows. Commit.

- A request hash other than the approved hash gives `422 validation.failed` with the member `approved_hash`. The approval stays.
- With the two phases, a branch can move or swap keys, unique values, spans and edge ends between records. A span on main gets the size of the span of the holder on the branch.
- The data step reads the registry rows of the referenced things and of the things of facets with a share lock. A join of another space that ends such a thing (retire, discard, merge) waits for this join. Or this join waits for that join and sees the end: the hash changes, and the join gives `409 join.stale`.

The transaction runs with `SET LOCAL statement_timeout` set to `join.timeout`. After the commit, the workers start what follows from the outbox: export builds and webhook deliveries; later adapter actions.

## Idempotency and ordering

- Command calls, `branches.join`, `holds.create`, `change-sets.create` and imports need an `Idempotency-Key`; see [contract](/bembel/design/contract/#idempotency).
- A second `branches.join` on a joined branch returns the stored join result with `200`.
- Commands, forecasts and joins of one space serialise on its sequence lock. The events are in commit order, gap-free.
- Commands, forecasts and joins wait at most 5 s for the sequence lock, then get `409 space.busy` with `Retry-After`.
- A transaction that meets a serialisation failure or a deadlock runs again. It runs at most 3 times in all. Then the caller gets `409 space.busy` with `Retry-After`.
- The snapshot of a forecast starts before its wait for the lock. So the wait ends in a serialisation failure when the holder commits. The forecast then starts again with a new snapshot while its 5 s last; these runs do not count.
- Under a write load that keeps the sequence lock taken all the time, each new start of a forecast waits behind the writers again. The forecast can then end with `409 space.busy` after `limits.lock_wait`, while the writers pass. The caller tries the forecast again after `Retry-After`.
- Joins of different spaces run in parallel. They take no sequence lock of the other space. Only the share locks on referenced things and order gates (Later) order them.
- Two joins that refer to things that the other join ends can deadlock. One of them runs again, sees the end and gives `409 join.stale`.

## Limits

Limits and their settings are in the [configuration reference](/bembel/reference/config/#join): `join.max_records` (20 000; more gives `422 join.too-large`), `join.timeout` (25 s), `join.rules_timeout` (20 s), `agents.max_open_branches` (20), `agents.branch_idle` (30 days).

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
  change_set  uuid REFERENCES change_set,
  branch      uuid REFERENCES branch,
  expires_at  timestamptz,                -- NULL for branch holds
  holder      uuid,                       -- the releasing holder of a grace hold
  state       text NOT NULL CHECK (state IN ('active', 'converted', 'released', 'expired')),
  CHECK (num_nonnulls(change_set, branch) = 1)
);  -- the span is a row in pool_span or net_span, with hold = id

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
  read_set    jsonb NOT NULL,
  created_at  timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (branch, hash)
);

CREATE TABLE approval (
  branch      uuid NOT NULL,
  hash        bytea NOT NULL,
  approver    uuid NOT NULL,
  accepted    jsonb NOT NULL DEFAULT '[]',  -- accepted warnings: [{thing, rule}]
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
