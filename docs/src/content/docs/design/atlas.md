---
title: Atlas
description: Read-only meta views over the history of the landscape, the optional signals, and the privacy rule.
sidebar:
  order: 11
---

The atlas shows how the landscape changes: what changed, which words live, which branches are open, where a value comes from. It is a set of read-only views over the `meta` space. It counts use; it never watches people.

## Model

The projector is a worker. It reads the landscape feed in `feed_seq` order and fills the `meta` space. Only the projector writes `meta`.

| Part | Content |
|---|---|
| Objects | Spaces, branches, change sets, words, screens, saved queries, requests, adapters, packs, engine releases, teams |
| Relations | `owns`, `uses`, `refers-to`, `joined-into`, `translated-to`, `replaced-by`, `crosses` |
| Counters | Per object and per day: records with a value, fill rate, rules and screens that use a word, open branches, open reviews, joins, crossings between two spaces, screen opens |
| Timelines | The state of each object on each day. The time slider reads them. |

- The projector is idempotent. It stores its last `feed_seq` and can start again from the first event.
- People appear in `meta` only where they acted on a shared thing: a command, a review, a join.
- Each view checks read access at read time. A space that the reader cannot read is a grey shape with no numbers.

## Views

| View | Question | Content |
|---|---|---|
| Why | Where does this value come from? | The chain value → command → branch → review → join → word and rule → release. Each step links to its event. |
| Desk | What changed for me, what waits for me? | Changes that touch my branches, my words, my screens and what I follow; my open reviews; my tasks. |
| Lines | What happens in this space? | Branches and joins over time; open reviews; old branches; the forecast of a selected branch. |
| Words | Which words live, which fade? | Use against fill for each word; the card of a word with its life. |
| Map | How do the spaces work together? | Spaces, references, crossing rates, change sets in flight, over a time slider. |
| Engine | What needs code? | Requests grouped by wish, slots in use, pack versions per space, adapters with lag. |

- Each object has the same card: owner, release or version, used by, life, next step.
- Each number opens the events behind it.
- Each view has a time slider over the daily timelines.
- The atlas views are screens over `meta`. A person can build more of them with the same view types.

## Signals

:::note[Optional component]
Signals are rules of the `meta` space. They propose; people decide.
:::

| Signal | Pattern | Proposal to |
|---|---|---|
| Promote a word | Used in 3 or more spaces or by 3 or more teams, fill rate 60 % or more | The word owner |
| Retire a word | No new value in 90 days, no rule uses it | The word owner |
| Same meaning | Two words with equal values on the same things | Both owners: a crosswalk |
| Old branch | No command in 30 days, main moved 50 events or more | The branch author |
| Move a cut | Two spaces cross in 30 % or more of the change sets, for 90 days | Both space owners |
| Retire a slot | An engine release can do what the slot does | The slot owner |

- Each signal has an owner and two answers: "Propose" and "Not now". The atlas counts the answers.
- The limits of a signal are words of the `meta` space. The landscape group changes them on a branch.
- A signal never changes a word or a record by itself.

## Privacy rule

1. **Acts, not looks.** The history holds acts on shared things: commands, reviews, joins. It holds no reads and no screen opens of a named person.
2. **Counts with a floor.** A count below 3 shows as "fewer than 3".
3. **Private stays private.** Private branches and personal screens are counted, but nobody opens them in the atlas.
4. **Access at read time.** The atlas shows only what the reader can read in the space itself.
5. **No score of people.** No view ranks or compares people. Views rank words, branches, screens, adapters and packs.

Agree these rules with the staff representatives and the data protection officer before the atlas goes live.

## Operations

| Operation | Method and path | Input | Output | Permission |
|---|---|---|---|---|
| `atlas.why` | `GET /v1/atlas/why` | `thing`, `space`, `field`, `context` | Chain of events | `space.read` |
| `atlas.desk` | `GET /v1/atlas/desk` | `since` | Changes, reviews, tasks for the caller | `self` |
| `atlas.lines` | `GET /v1/atlas/spaces/{space}/lines` | `from`, `to` | Branches and joins | `space.read` |
| `atlas.words` | `GET /v1/atlas/spaces/{space}/words` | `from`, `to` | Use and fill per word | `space.read` |
| `atlas.map` | `GET /v1/atlas/map` | `from`, `to`, `mode` | Spaces, links, counters | `space.read` per space |
| `atlas.engine` | `GET /v1/atlas/engine` | — | Requests, slots, packs, adapters | `self` |
| `atlas.follow` | `PUT /v1/atlas/follows/{object}` | — | — | `self` |
| `atlas.unfollow` | `DELETE /v1/atlas/follows/{object}` | — | — | `self` |
| `signals.list` | `GET /v1/atlas/signals` | `state` | Signals for the caller and their teams | `self` |
| `signals.answer` | `POST /v1/atlas/signals/{signal}:answer` | `answer` (`propose`, `not-now`) | Signal | `self`, owner of the object |

## Tables

```sql
CREATE TABLE meta_object (
  id        text PRIMARY KEY,          -- the id of the object, any form
  otype     text NOT NULL,             -- space, branch, word, screen, ...
  space     smallint,
  owner     uuid,
  body      jsonb NOT NULL
);

CREATE TABLE meta_relation (
  from_id   text NOT NULL,
  rel       text NOT NULL,
  to_id     text NOT NULL,
  since     timestamptz NOT NULL,
  until     timestamptz,
  PRIMARY KEY (from_id, rel, to_id, since)
);

CREATE TABLE meta_counter (
  object    text NOT NULL,
  name      text NOT NULL,
  day       date NOT NULL,
  value     bigint NOT NULL,
  PRIMARY KEY (object, name, day)
);

CREATE TABLE follow (
  person    uuid NOT NULL,
  object    text NOT NULL,
  PRIMARY KEY (person, object)
);
```
