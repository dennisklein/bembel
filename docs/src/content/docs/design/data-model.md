---
title: Data model
description: Spaces, things, records, facets, intended and observed values, contexts, storage and erasure.
sidebar:
  order: 2
---

The [words](/bembel/design/words/) page defines words. The [primitives](/bembel/design/primitives/) page adds the tables of the primitives. The [branch and join](/bembel/design/branch-and-join/) page adds branches, holds and gates.

## Landscape and spaces

An instance holds one landscape. The landscape holds the spaces, the registry, the teams and the landscape words.

| Space property | Type | Rule |
|---|---|---|
| `name` | text | `^[a-z][a-z0-9-]{0,15}$`, unique, part of each id. It never changes. |
| `kind` | enum | `native`, `foreign` or `system`. |
| `owner_team` | team | The team that owns the space. Its members get the role `owner` by a grant. |
| `settings` | object | Join policy, direct-main policy, profile gates, `languages`, `chat` (Later). Only `space.admin` changes them. |
| `words_version` | integer | Goes up by 1 with each join that changes words in main. |

Example landscape of a department:

| Space | Name | Home of | Pack |
|---|---|---|---|
| Physical | `phy` | Sites, rooms, racks, devices, ports, cables, power | Physical pack |
| Network | `net` | VRFs, prefixes, ranges, addresses, VLANs, DNS zones and records, DHCP scopes | Network pack |
| Config | `cfg` | Hosts, VMs, groups, intended role or image, observed facts | — |
| Services | `svc` | Services, offerings, dependencies | — |
| Projects | `prj` | Projects, work items, milestones | — |
| Identity | `idn` | Roles, grants, access requests. Accounts stay in the OIDC provider. | — |

One system space always exists: `landscape`. It holds the landscape words, for example `landscape/owner` or `landscape/site`. Its owner team is the admin team from bootstrap.

A second instance is only for trust, law, availability or another operator. Ids contain the instance, so a later split moves data without new ids.

## Ids

| Object | Form | Example |
|---|---|---|
| Thing | `instance/space:kind/ULID` | `dc1/phy:device/01JF3Z7T5K8M2Q9W4X6Y1B0C3D` |
| Word | `space:team/name` | `phy:facility/cooling` |
| Pinned word | `space:team/name@release` | `phy:facility/cooling@2` |
| Field path | `team/name.field` | `facility/cooling.airflow` |
| Event | `instance/space/seq` | `dc1/phy/48213` |
| Engine object | `prefix_ULID` | `br_01JF40…`, `cs_…`, `hold_…`, `cmd_…`, `scr_…`, `qry_…`, `tok_…`, `hook_…`, `adp_…`, `req_…`, `task_…` |

- The server makes each ULID. A client never sends a new id.
- PostgreSQL stores a ULID as `uuid`. The text form is 26 characters of Crockford base32.
- The kind segment is the short name of the kind at creation. A kind name is unique in its space.
- The registry stores the id text. An id never changes, also when the kind is renamed. A call with an id that the registry does not hold gets `404`.
- Inside its own space a word is named `team/name`. A pin `space:team/name@release` names a published word of another space.
- A thing in a URL path is its bare ULID. Bodies, events and the UI use the full id.

## Things and the registry

A thing has one home: the space where its life starts. The home record gives the id.

| Registry column | Meaning |
|---|---|
| `ulid`, `id_text` | The id. |
| `home_space` | The home. |
| `kind` | The full name of the kind in the home. |
| `keys` | Landscape keys, for example `serial`, `asset-tag`, `fqdn`. Each active key value is unique in the landscape. |
| `state` | `proposed`, `active`, `retired`, `discarded`, or `merged` (reserved for thing merge, Later). |
| `branch` | The branch that proposed the thing. Set only in state `proposed`. |
| `merged_into` | The surviving thing. Set only in state `merged`. |

| State | Set by | Visible in |
|---|---|---|
| `proposed` | `record.create` on a branch | That branch, and the other branches of its change set |
| `active` | The join of that branch | All contexts |
| `retired` | The join of `record.retire` in the home | History. The id stays reserved. |
| `discarded` | The close of the branch that proposed it | Nowhere. The id stays reserved; reads give `410`. |
| `merged` | The join of a thing merge (Later) | Reads follow `merged_into`. |

Thing merge is Later. The state `merged` and the column `merged_into` stay reserved for it.

## Records and facets

A record is the set of values that one space holds about one thing. A space has at most one record for each thing.

| Record part | Meaning |
|---|---|
| `thing` | The thing id. |
| `is_home` | True in the home space. |
| `values` | JSONB, keyed by field path, the same keys as `set`: `{"physical/device.name": "gpu-017", "facility/cooling.airflow": "front-to-back"}`. |
| `estimates` | The field paths whose values are estimates. |
| `sketch` | True while the record is a sketch. |
| `state` | The life-cycle state of the kind. |
| `seq` | The sequence number of the last change. |

- A facet is a record in a space that is not the home. It uses aspects of its own space. Each aspect applies to the kind through the published words of the home, for example `applies_to: [phy:physical/device@1]`.
- Use a facet when a space adds fields to the same object and gives it no own life cycle, for example `net` adds `mgmt-vlan` to a device. Use a new thing with a `ref` when the space runs its own object, for example a `cfg` host on a `phy` device.
- When the home retires a thing, each facet gets the finding `facet.orphan` and a task for the owner of its space. Nothing deletes a facet by itself.

## Intended and observed values

| Mode | Written by | Stored in |
|---|---|---|
| `intended` | Commands on a branch, and joins | Record state of the branch |
| `observed` | `observations.post` from a source | Observation tables, not on a branch |
| `both` | Both of the above | Both; the engine compares them |

- An observation names the thing by id or by a key, and holds the field, the value, the source and the "as of" time.
- The effective observed value is the newest value of the first source in `sources` whose "as of" time is inside `max_age`.
- An observed value never overwrites an intended value. To take an observed value as intended, a person runs `record.adopt` on a branch.
- Drift is a difference between the intended value in main and the effective observed value. After the time `drift.after`, drift gives a finding at `drift.level`. With `task: true` it also opens a task for the owner team of the field.
- An observation equal to the latest value of its source only moves `as_of` in `observed_value`. It adds no raw row.
- Raw observations stay `observations.retention` (default 30 days). The latest value for each source stays until the thing retires.

## Sketches and estimates

- `record.create` with `sketch: true` makes a sketch. A sketch may miss required fields.
- A command can mark a value as an estimate: `{"set": {"physical/device.power": {"value": "1800", "unit": "W"}}, "estimate": ["physical/device.power"]}`.
- `record.update` with `sketch: false` ends the sketch. The engine refuses it while a required field is missing. `final: [paths]` removes the estimate marks of these paths.
- A profile with `no_sketch` or `no_estimates` fails for a sketch or an estimate.
- The gap of a record to a profile is the list of failing rules and missing fields. A form can show only the gap.

## Secrets

- Bembel never stores a secret value. A `secret-ref` field holds a URI only.
- The configuration key [`secret_ref_schemes`](/bembel/reference/config/) lists the allowed URI schemes, for example `vault` and `k8s`.
- Bembel never resolves a secret reference. The tool that uses the value resolves it.

## Erasure

- Events, history and audit rows store a subject only as its id. Names come from the `subject` table at read time.
- `subjects.forget` pseudonymises a person. It sets the handle to `former-<8 hex>` and clears `issuer`, `external_id`, `oidc_groups` and `last_login`. History then shows the pseudonym.
- `subjects.forget` also deletes the team rows, tokens, sessions, follows, own screens, own queries and chats of the person. It disables the agents of the person.
- Words hold persons as subject ids, never as names or e-mail addresses. Personal data stays in the directory.
- An erasure is complete when the backups of that time expire (30 days). Erasure of record values is Later.

## Contexts and "as of"

| Context | Reads |
|---|---|
| `main` | Main of each space. |
| `branch:<id>` | The overlay of the branch over the current main of its space. Other spaces: main. |
| `changeset:<id>` | For each space: the branch of the change set, if one exists, else main. |

- Each context accepts `as_of`, an RFC 3339 time. The engine maps it, for each space, to the last `seq` whose event time is at or before `as_of`.
- The answer returns this `seq` for each space. `as_of_seq` repeats a read exactly. An `as_of` within the last `join.timeout` can still change.
- In the first release, `as_of` works on main. On branches and change sets it is Later.
- Observed values in a context come from the observation tables, at the current time or at `as_of`.
- An edit in a context goes to the space that owns the fact. See [screens](/bembel/design/screens/#context).

## Storage

![A command writes events, the state of its branch and the history in one transaction](../../../assets/design/storage.svg)

- The event log is the truth. The state tables are a projection. The events of a join hold the full state of each record and word that they change.
- The operation `spaces.rebuild` (CLI `bembel spaces rebuild <name>`) replays the log of main into empty state. It compares the result with the tables `record`, `word` and `word_release` of main.
- The rebuild reads one snapshot and writes nothing. A difference names the table, the key and the column, never a value.
- One transaction holds a command batch: events, state, history, findings, audit row, outbox row.
- The row of the space is the sequence lock: `UPDATE space SET last_seq = last_seq + n, last_at = greatest(clock_timestamp(), last_at + interval '1 microsecond') RETURNING last_seq, last_at`. Thus `seq` is gap-free and in commit order inside a space, except at a `space.restored` event after a point-in-time restore (see [operations](/bembel/design/operations/#backup-and-restore)).
- All events, history rows and audit rows of the transaction use this `last_at`. Thus time grows with `seq` in each space. SQL never uses `now()` for them.
- Word values are JSONB. Keys, pools and primitives use typed columns with database constraints.
- The event log and the audit log only grow. A trigger refuses `UPDATE` and `DELETE`, and the runtime role may only read and insert; see [database roles](/bembel/design/operations/#cloudnativepg-cluster). Retention drops whole audit partitions.

### State per branch

Main has full state. A branch has an overlay: a row only for each record or word that the branch changed.

- A read on a branch takes the overlay row if one exists, else the main row.
- The first change of a record on a branch copies the main values into `base` and the main `seq` into `base_seq`. The join uses `base` as the common ancestor.
- A delete on a branch writes a tombstone row (`deleted = true`).
- A branch follows main for all records that it did not change. It sees new main values at once.

### History

Each state table has a history table with a `seq` range (`seqs int8range`). A change closes the open history row at the new `seq` and inserts a new one. An "as of" read selects the history rows whose `seqs` contain the mapped `seq`.

On a branch, an "as of" read takes the overlay history over the main history at that `seq` (Later).

### Schema sketch

The migrations hold the full schema. Each page shows the tables of its topic.

```sql
CREATE TABLE team (
  id          uuid PRIMARY KEY,
  handle      text NOT NULL UNIQUE CHECK (handle ~ '^[a-z][a-z0-9-]{1,31}$'),
  oidc_group  text NOT NULL UNIQUE,
  title       text NOT NULL
);

CREATE TABLE space (
  id            smallint PRIMARY KEY GENERATED ALWAYS AS IDENTITY,
  name          text NOT NULL UNIQUE CHECK (name ~ '^[a-z][a-z0-9-]{0,15}$'),
  title         text NOT NULL,
  kind          text NOT NULL CHECK (kind IN ('native', 'foreign', 'system')),
  owner_team    uuid NOT NULL REFERENCES team,
  settings      jsonb NOT NULL DEFAULT '{}',
  last_seq      bigint NOT NULL DEFAULT 0,
  last_at       timestamptz NOT NULL DEFAULT '-infinity',
  words_version bigint NOT NULL DEFAULT 0
);

CREATE TABLE branch (
  id          uuid PRIMARY KEY,
  space       smallint NOT NULL REFERENCES space,
  name        text NOT NULL,
  is_main     boolean NOT NULL,
  author      uuid,                    -- subject; NULL for main
  acts_for    uuid,                    -- person, when the author is an agent
  change_set  uuid,
  visibility  text NOT NULL DEFAULT 'space' CHECK (visibility IN ('space', 'private')),
  state       text NOT NULL CHECK (state IN ('open', 'review', 'approved', 'joined', 'closed')),
  opened_seq  bigint NOT NULL,
  joined_seq  bigint,
  UNIQUE (space, name),
  UNIQUE (space, change_set)
);
CREATE UNIQUE INDEX branch_one_main ON branch (space) WHERE is_main;

CREATE TABLE thing (
  ulid         uuid PRIMARY KEY,
  id_text      text NOT NULL UNIQUE,
  home_space   smallint NOT NULL REFERENCES space,
  kind         text NOT NULL,
  state        text NOT NULL CHECK (state IN ('proposed', 'active', 'retired', 'discarded', 'merged')),
  branch       uuid REFERENCES branch,
  merged_into  uuid REFERENCES thing,     -- thing merge, Later
  CHECK ((state = 'proposed') = (branch IS NOT NULL)),
  CHECK ((state = 'merged') = (merged_into IS NOT NULL))
);

CREATE TABLE thing_key (
  thing   uuid NOT NULL REFERENCES thing,
  name    text NOT NULL,
  value   text NOT NULL,               -- canonical form
  active  boolean NOT NULL,
  PRIMARY KEY (thing, name)
);
CREATE UNIQUE INDEX thing_key_unique ON thing_key (name, value) WHERE active;

CREATE TABLE event (
  space     smallint NOT NULL,
  seq       bigint NOT NULL,
  branch    uuid NOT NULL,
  command   uuid,                      -- NULL for join and system events
  type      text NOT NULL,             -- for example record.updated
  thing     uuid,
  word      text,
  payload   jsonb NOT NULL,
  actor     uuid NOT NULL,
  acts_for  uuid,
  origin    text NOT NULL,
  call_id   text,
  at        timestamptz NOT NULL,      -- space.last_at of the transaction
  PRIMARY KEY (space, seq)
) PARTITION BY LIST (space);
CREATE INDEX event_at ON event (space, at);

CREATE TABLE record (
  space      smallint NOT NULL,
  branch     uuid NOT NULL REFERENCES branch,
  thing      uuid NOT NULL REFERENCES thing,
  is_home    boolean NOT NULL,
  vals       jsonb NOT NULL,
  estimates  text[] NOT NULL DEFAULT '{}',
  sketch     boolean NOT NULL DEFAULT false,
  lc_state   text,
  deleted    boolean NOT NULL DEFAULT false,
  base       jsonb,                    -- overlay only
  base_seq   bigint,                   -- overlay only
  seq        bigint NOT NULL,
  PRIMARY KEY (space, branch, thing)
);
CREATE INDEX record_vals ON record USING gin (vals jsonb_path_ops);

CREATE TABLE record_history (
  space      smallint NOT NULL,
  branch     uuid NOT NULL,
  thing      uuid NOT NULL,
  vals       jsonb NOT NULL,
  estimates  text[] NOT NULL,
  sketch     boolean NOT NULL,
  lc_state   text,
  deleted    boolean NOT NULL,
  seqs       int8range NOT NULL,
  EXCLUDE USING gist (space WITH =, branch WITH =, thing WITH =, seqs WITH &&)
);

CREATE TABLE word (
  space      smallint NOT NULL,
  branch     uuid NOT NULL REFERENCES branch,
  name       text NOT NULL,            -- team/name
  wtype      text NOT NULL CHECK (wtype IN ('kind', 'aspect', 'list', 'rule', 'profile', 'template')),
  release    integer NOT NULL CHECK (release >= 1),
  revision   integer NOT NULL CHECK (revision >= 1),
  state      text NOT NULL CHECK (state IN ('draft', 'active', 'deprecated', 'retired')),
  published  boolean NOT NULL DEFAULT false,
  body       jsonb NOT NULL,
  base       jsonb,                    -- overlay only
  seq        bigint NOT NULL,
  PRIMARY KEY (space, branch, name)
);
-- word_history has the same columns plus seqs int8range.

CREATE TABLE word_release (          -- every joined release, for pins and schemas
  space        smallint NOT NULL,
  name         text NOT NULL,
  release      integer NOT NULL,
  body         jsonb NOT NULL,
  translation  jsonb,                  -- steps from release - 1
  PRIMARY KEY (space, name, release)
);

CREATE TABLE observation (
  space        smallint NOT NULL,
  thing        uuid NOT NULL,
  field        text NOT NULL,
  source       text NOT NULL,
  value        jsonb,
  as_of        timestamptz NOT NULL,
  received_at  timestamptz NOT NULL DEFAULT now()
) PARTITION BY RANGE (received_at);   -- one partition per day; drop after 30 days

CREATE TABLE observed_value (
  space        smallint NOT NULL,
  thing        uuid NOT NULL,
  field        text NOT NULL,
  source       text NOT NULL,
  value        jsonb,
  as_of        timestamptz NOT NULL,
  received_at  timestamptz NOT NULL,
  PRIMARY KEY (space, thing, field, source)
);
```

### Limits

| Limit | Value |
|---|---|
| Size of the values of one record | 256 KiB |
| Fields of one aspect or kind | 200 |
| Aspects on one record | 64 |
| Values of one list | 1000 |
| Commands in one batch | 500 |
| Words in one space | 5000 |
