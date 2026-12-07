---
title: Atlas
description: "The atlas (Later): read-only views over the history of the landscape, signals, and the privacy rule."
sidebar:
  order: 12
---

:::note[Later]
The atlas comes after the first release. It runs only when `atlas.enabled` is true; the default is false.
:::

The atlas shows how the landscape changes: what changed, which words live, which branches are open, where a value comes from. It is a set of read-only views over the `meta_*` tables. It counts use; it never watches people.

## Model

The projector is a worker. It reads the event logs of all spaces, merged by time, and fills the `meta_*` tables. Only the projector writes them. The atlas is not a space.

| Part | Content |
|---|---|
| Objects | Spaces, branches, change sets, words, screens, saved queries, requests, adapters, packs, engine releases, teams |
| Relations | `owns`, `uses`, `refers-to`, `joined-into`, `translated-to`, `replaced-by`, `crosses` |
| Counters | Per object and per day: records with a value, fill rate, rules and screens that use a word, open branches, open reviews, joins, crossings between two spaces |
| Timelines | The state of each object on each day. The time slider reads them. |

- The projector is idempotent. It stores the last `seq` of each space and can rebuild from the first event.
- `meta_*` holds no person id. An object carries its space and its owner team.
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
- Each number opens the objects behind it, for example branches and words. Actors appear only in the Why view of one value, as in `records.history`.
- The atlas views call the atlas operations (`atlas.*`, `signals.*`). The [API reference](/bembel/reference/api/#atlas) lists them.

## Signals

Signals are rules over the atlas projection. They propose; people decide.

| Signal | Pattern | Proposal to |
|---|---|---|
| Promote a word | Used in 3 or more spaces or by 3 or more teams, fill rate 60 % or more | The word owner |
| Retire a word | No new value in 90 days, no rule uses it | The word owner |
| Same meaning | Two words with equal values on the same things | Both owners: a `move-field` translation, or a change set across the two spaces |
| Old branch | No command in 30 days, main moved 50 events or more | The branch author |
| Move a cut | Two spaces cross in 30 % or more of the change sets, for 90 days | Both space owners |
| Retire a slot | An engine release can do what the slot does | The slot owner |

- Each signal has an owner and two answers: "Propose" and "Not now". The atlas counts the answers per signal type and space, never per person.
- The limits of a signal are words of the `landscape` space. Its owner team changes them on a branch and joins them.

## Privacy rule

1. **Acts, not looks.** The history holds acts on shared things: commands, reviews, joins. It holds no reads.
2. **Counts with a floor.** A count shows only when 3 or more distinct persons stand behind it. Else it shows "fewer than 3".
3. **Private stays private.** Private branches count only in totals. Nobody opens them in the atlas.
4. **Access at read time.** The atlas shows only what the reader can read in the space itself.
5. **No score of people.** `meta_*` holds no person id, so no view can rank or compare people. Views rank words, branches, screens, adapters and packs.

Bembel records who changed what and when. Before go-live, the operator agrees the [personal data table](/bembel/design/access/#personal-data), the retention settings and `atlas.enabled` with the staff representatives and the data protection officer.

## Tables

```sql
CREATE TABLE meta_object (
  id        text PRIMARY KEY,          -- the id of the object, any form
  otype     text NOT NULL,             -- space, branch, word, screen, ...
  space     smallint,
  owner     uuid,                      -- the owner team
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
  persons   integer NOT NULL,          -- distinct persons behind the value
  PRIMARY KEY (object, name, day)
);

CREATE TABLE follow (
  person    uuid NOT NULL,
  object    text NOT NULL,
  PRIMARY KEY (person, object)
);
```
