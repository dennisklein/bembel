---
title: Data model
description: Spaces, things, records, facets, words, intended and observed values, contexts, and the PostgreSQL storage with event log, state per branch and history.
sidebar:
  order: 2
---

This page defines what Bembel stores and how. The [primitives](/bembel/design/primitives/) page adds the tables of the primitives. The [branch and join](/bembel/design/branch-and-join/) page adds branches, holds and gates.

## Landscape and spaces

An instance holds one landscape. The landscape holds the spaces, the registry, the teams and the landscape words.

| Space property | Type | Rule |
|---|---|---|
| `name` | text | `^[a-z][a-z0-9-]{0,15}$`. Unique. Part of each id. Never changes. |
| `title` | text | Display name. |
| `kind` | enum | `native`, `foreign` or `system`. |
| `owner_team` | team | The team that owns the space. Its members get the role `owner` by a grant. |
| `settings` | object | Join policy, direct-main policy, gates, export targets. Only an owner changes them. |
| `words_version` | integer | Goes up by 1 with each join that changes words in main. |

Example landscape of a department:

| Space | Name | Home of | Pack |
|---|---|---|---|
| Physical | `phy` | Sites, rooms, racks, devices, ports, cables, power | Physical pack |
| Network | `net` | VRFs, prefixes, ranges, addresses, VLANs, DNS zones and records, DHCP scopes | Network pack |
| Config | `cfg` | Hosts, VMs, groups, intended role or image, observed facts | — |
| Services | `svc` | Services, offerings, dependencies | — |
| Projects | `prj` | Projects, tasks, milestones | — |
| Identity | `idn` | Roles, grants, access requests. Accounts stay in the OIDC provider. | — |

Two system spaces always exist. `landscape` holds the landscape words, for example `landscape/owner` or `landscape/site`. `meta` holds the atlas, and only the projector writes it.

A second instance is only for trust, law, availability or another operator. Ids contain the instance, so a later split moves data without new ids.

Federation is an optional component. Reads of a space in another instance go through its contract, with a cache and an "as of" time.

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
- The registry stores the id text. An id never changes, also when the kind is renamed.
- A call with an id that the registry does not hold gets `404`.

## Things and the registry

A thing has one home: the space where its life starts. The home record gives the id.

| Registry column | Meaning |
|---|---|
| `ulid`, `id_text` | The id. |
| `home_space` | The home. |
| `kind` | The full name of the kind in the home. |
| `keys` | Landscape keys, for example `serial`, `asset-tag`, `fqdn`. Each active key value is unique in the landscape. |
| `state` | `proposed`, `active`, `retired` or `merged`. |
| `branch` | The branch that proposed the thing. Set only in state `proposed`. |
| `merged_into` | The surviving thing. Set only in state `merged`. |

| State | Set by | Visible in |
|---|---|---|
| `proposed` | `record.create` on a branch | That branch, and the other branches of its change set |
| `active` | The join of that branch | All contexts |
| `retired` | The join of `record.retire` in the home | History. The id stays reserved. |
| `merged` | The join of a thing merge | Reads follow `merged_into`. |

A thing merge declares two things to be one thing. It is a change set with one branch in each home space.

The branch of the losing home retires its record with `merged_into`. Each owner joins their own branch.

## Records and facets

A record is the set of values that one space holds about one thing. A space has at most one record for each thing.

| Record part | Meaning |
|---|---|
| `thing` | The thing id. |
| `is_home` | True in the home space. |
| `values` | JSONB, keyed by word and field: `{"physical/device": {"name": "gpu-017"}, "facility/cooling": {"airflow": "front-to-back"}}`. |
| `estimates` | The field paths whose values are estimates. |
| `sketch` | True while the record is a sketch. |
| `state` | The life-cycle state of the kind. |
| `seq` | The sequence number of the last change. |

- A facet is a record in a space that is not the home.
- A facet uses aspects of its own space. Each aspect applies to the kind through the front door of the home, for example `applies_to: [phy:physical/device@1]`.
- When the home retires a thing, each facet gets the finding `facet.orphan` and a task for the owner of its space. Nothing deletes a facet by itself.

## Words

Words are data. They live in a space and change by commands on a branch, as records do.

| Word type | It defines | Example |
|---|---|---|
| `kind` | A type of thing: its keys, its own fields, its parent kind, its life cycle. | `physical/device` |
| `aspect` | A group of fields and rules for one or more kinds. | `facility/cooling` |
| `list` | Ordered allowed values for `enum` and `set` fields. | `facility/airflow` |
| `rule` | A CEL check with a level. | `facility/mixed-airflow` |
| `profile` | A named set of rules and required fields. | `config/ready-to-provision` |
| `template` | Default values and child records for a new record. | `physical/gpu-node-4u` |

Two more declarations take part in the join of words: a translation is part of a breaking word change, and a crosswalk maps two words with one meaning. See [branch and join](/bembel/design/branch-and-join/).

### Properties of every word

| Property | Rule |
|---|---|
| Full name | `team/name`. The team part is the owner team. `name` matches `^[a-z][a-z0-9-]{0,47}$`. Unique in the space. |
| `release` | Integer from 1. Goes up only with a breaking change. A breaking change needs a translation. |
| `revision` | Integer from 1. Goes up with each additive change in a release. |
| `description` | Required. Plain text, at most 2000 characters. |
| `state` | `draft` (only on a branch), `active`, `deprecated` (accepted, warns on write, hidden in new forms), `retired` (no new values; old values stay in history). |
| `published` | True when the word is in the front door of the space. |
| Reach | Derived from where the word lives: `branch` (not joined), `space` (in main), `landscape` (in the `landscape` space). |
| Use counts | Computed: records with a value, applicable records, fill rate, time of the last value, rules and screens that use the word. |

| Change | Additive (revision + 1) | Breaking (release + 1, translation) |
|---|---|---|
| Field | New optional field | Rename, remove, new type, new unit, now required |
| List | New value at the end, new label | Remove, rename, split or merge values |
| Rule | New rule at `info` or `warning` | New rule at `stop`, stricter check |
| Kind | New aspect applies, new optional key | New required key, new life-cycle rule |

### Declaration examples

```yaml
word: aspect
name: facility/cooling
release: 2
description: How a device moves air.
applies_to: [phy:physical/device@1, phy:physical/device-type@1]
published: true
fields:
  airflow:
    type: enum
    list: facility/airflow@1
    from: type            # take the value of the device type unless set
    label: Airflow
  inlet-max:
    type: quantity
    unit: degC
rules: [facility/mixed-airflow@1]
```

```yaml
word: kind
name: config/host
release: 1
description: A named logical system with interfaces.
keys: [fqdn]
fields:
  fqdn: {type: string, pattern: '^[a-z0-9.-]+$', key: fqdn}
  role: {type: enum, list: config/host-role@1}
  device: {type: ref, target: phy:physical/device@1}
  kernel: {type: string, mode: observed, sources: [ansible, chef]}
  os-image: {type: string, mode: both, sources: [ansible, chef], drift: {level: warning, task: true}}
  bmc-password: {type: secret-ref}
life_cycle:
  states: [planned, provisioning, active, maintenance, retired]
  initial: planned
  transitions: {planned: [provisioning, retired], provisioning: [active, planned], active: [maintenance, retired], maintenance: [active, retired]}
```

```yaml
word: profile
name: config/ready-to-provision
release: 1
description: A host has what a provisioning run needs.
applies_to: [cfg:config/host@1]
no_sketch: true
no_estimates: true
requires: [config/host.fqdn, config/host.role, config/host.device]
rules: [network/host-has-address@1]
```

```yaml
word: template
name: physical/gpu-node-4u
release: 1
description: A 4U GPU server with 8 fabric ports.
kind: phy:physical/device@1
values: {physical/device: {height: 4, role: gpu-node}}
children:
  - kind: phy:physical/port@1
    count: 8
    name: "ib{n}"          # n = 0..7
    link: physical/port.device
```

### Field definition

| Property | Meaning |
|---|---|
| `type` | A field type from the table below. |
| `label`, `description` | Text for forms and docs. |
| `list` | For `enum` and `set`: the pinned list. |
| `target` | For `ref`: the pinned published kind. |
| `unit` | For `quantity`: a unit from the unit table of the grammar. |
| `default` | A value for new records. |
| `from` | A field path of a referenced record. The value comes from there unless the record sets it. |
| `compute` | A CEL expression. The field is read only. |
| `key` | A landscape key name. The value becomes a registry key. |
| `unique` | `space`: unique in main of the space. |
| `mode` | `intended` (default), `observed` or `both`. |
| `sources` | For `observed` and `both`: allowed sources in priority order. |
| `max_age` | For observed values: older values do not count. Default `P7D`. |
| `drift` | For `both`: `{level, task, after}`. |
| `sensitive` | True: never sent to a chat, a log, or an export that the target marks as global. |

### Field types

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

### Front door

- A published word is in the front door of its space. Other spaces refer only to published words, pinned to a release.
- A `ref` field, a rule, a screen and a saved query in another space may read only published words of the target space.
- The engine keeps backlinks: who uses which published word, and how often.
- A breaking change of a published word needs four-eyes review. The forecast lists the backlinks.
- After the join, each space that pins the old release gets a task. Reads give values in the current release.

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
- Raw observations stay 30 days. The latest value for each source stays until the thing retires.

## Sketches and estimates

- `record.create` with `sketch: true` makes a sketch. A sketch may miss required fields.
- A command can mark a value as an estimate: `{"set": {"physical/device.power": "1.8 kW"}, "estimate": ["physical/device.power"]}`.
- A profile with `no_sketch` or `no_estimates` fails for a sketch or an estimate.
- The gap of a record to a profile is the list of failing rules and missing fields. A form can show only the gap.

## Secrets

- Bembel never stores a secret value. A `secret-ref` field holds a URI only.
- The configuration lists the allowed URI schemes, for example `vault` and `k8s`.
- Bembel never resolves a secret reference. The tool that uses the value resolves it.

## Contexts and "as of"

| Context | Reads |
|---|---|
| `main` | Main of each space. |
| `branch:<id>` | The overlay of the branch over the current main of its space. Other spaces: main. |
| `changeset:<id>` | For each space: the branch of the change set, if one exists, else main. |

- Each context accepts `as_of`, an RFC 3339 time. The read then sees the state committed at that time.
- Observed values in a context come from the observation tables, at the current time or at `as_of`.
- An edit in a context goes to the space that owns the fact, on the branch of the context.

## Storage

![A command writes events, the state of its branch and the history in one transaction](../../../assets/design/storage.svg)

- The event log is the truth. The state tables are a projection. The operation `spaces.rebuild` (CLI `bembel spaces rebuild <name>`) replays the log into empty state tables and compares the result.
- One transaction holds a command batch: events, state, history, findings, audit row, outbox row.
- The row of the space is the sequence lock. `UPDATE space SET last_seq = last_seq + n` holds the lock until commit. Thus `seq` is gap-free and in commit order inside a space.
- Word values are JSONB. Keys, pools and primitives use typed columns with database constraints.
- The event log and the audit log only grow. A trigger refuses `UPDATE` and `DELETE` on them.

### State per branch

Main has full state. A branch has an overlay: a row only for each record or word that the branch changed.

- A read on a branch takes the overlay row if one exists, else the main row.
- The first change of a record on a branch copies the main values into `base` and the main `seq` into `base_seq`. The join uses `base` as the common ancestor.
- A delete on a branch writes a tombstone row (`deleted = true`).
- A branch follows main for all records that it did not change. It sees new main values at once.

### History

Each state table has a history table with a validity range. A change closes the open history row and inserts a new one.

- An "as of" read on main selects history rows whose `valid` range contains the time.
- An "as of" read on a branch takes the overlay history at that time over the main history at that time.

### Schema sketch

The migrations hold the full schema. Each page shows the tables of its topic.

```sql
CREATE EXTENSION IF NOT EXISTS btree_gist;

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
  state        text NOT NULL CHECK (state IN ('proposed', 'active', 'retired', 'merged')),
  branch       uuid REFERENCES branch,
  merged_into  uuid REFERENCES thing,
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
  at        timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (space, seq)
) PARTITION BY LIST (space);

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
  seq_from   bigint NOT NULL,
  valid      tstzrange NOT NULL,
  EXCLUDE USING gist (space WITH =, branch WITH =, thing WITH =, valid WITH &&)
);

CREATE TABLE word (
  space      smallint NOT NULL,
  branch     uuid NOT NULL REFERENCES branch,
  name       text NOT NULL,            -- team/name
  wtype      text NOT NULL CHECK (wtype IN ('kind', 'aspect', 'list', 'rule', 'profile', 'template', 'crosswalk')),
  release    integer NOT NULL CHECK (release >= 1),
  revision   integer NOT NULL CHECK (revision >= 1),
  state      text NOT NULL CHECK (state IN ('draft', 'active', 'deprecated', 'retired')),
  published  boolean NOT NULL DEFAULT false,
  body       jsonb NOT NULL,
  base       jsonb,                    -- overlay only
  seq        bigint NOT NULL,
  PRIMARY KEY (space, branch, name)
);
-- word_history has the same columns plus valid tstzrange.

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
