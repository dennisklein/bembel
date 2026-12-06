---
title: Primitives
description: The seven primitives of the grammar, how the Network and Physical packs specialise them, and the constraints that the engine enforces.
sidebar:
  order: 3
---

A primitive is a concept of the grammar that the join, the rules and the view types trust. Words use primitives; they never add new ones. A pack specialises a primitive for one domain.

## The seven primitives

| Primitive | What it is | Grammar parts | Typical use |
|---|---|---|---|
| Tree | Each thing has at most one parent. No cycles. | `parent` flag on a `ref` field, depth limit, ancestor functions | Site, room, rack; prefix in prefix |
| Graph | Typed edges between things, with a limit of edges on each end. | Edge kinds, end limits | Cables between ports, service dependencies |
| Pool | A domain of units. Allocations take spans that do not overlap. | Pool things, spans, holds, strategies | Rack units, addresses, prefixes, VLAN ids |
| Membership | A thing is a member of a group, with an optional role. Static or computed. | Member rows, CEL filter for computed groups | Service members, host groups, Slurm partitions |
| Life cycle | Named states and allowed transitions of a kind. | `life_cycle` in a kind, `record.set-state` | planned → active → retired |
| Schedule | Times and repeating windows. | `timestamp`, `duration`, `window` field types, window functions | Maintenance window, warranty end, hold expiry |
| Intended-and-observed | A field holds intended values, observed values with source and "as of", or both. | Field `mode`, observation tables, drift | OS image, kernel, MAC, run status |

### Tree

- A `ref` field with `parent: true` is the parent link of its kind. A kind has at most one parent field.
- The engine refuses a cycle and a depth over 32.
- The parent must be of a kind that the field `target` names.
- A pack can compute the parent instead of a person. The Network pack does this for prefixes.

### Graph

- An edge kind is a kind with two `ref` fields marked `end: a` and `end: b`.
- Each end has a limit `max` (default 1). A port takes at most one cable.
- An edge is a thing. It can have aspects, for example the length and the label of a cable.

### Pool

- A pool is a thing with a domain: an integer range, or a pack domain (CIDR, rack units).
- A thing can have more than one named pool. The reference is `thing#name`, for example `dc1/phy:rack/01JF3Y…#front`.
- An allocation is a span of the domain, held by one thing. Spans in one pool never overlap.
- A hold is a span on main for a change set, with an expiry. See [branch and join](/bembel/design/branch-and-join/).
- Strategies: `first`, `last`, `best-fit` (smallest free block that fits), `exact` (a named span).
- The server chooses the span. A client never reads free spans and then writes one.

### Membership

- A member row links a member thing to a group thing, with an optional role (a list value).
- A computed group has a CEL filter. A worker computes its members after each join in main. On a branch the engine computes them at read time.
- A person cannot add or remove a member of a computed group.

### Life cycle

- A kind declares its states, the initial state and the allowed transitions.
- `record.set-state` changes the state. Other commands never change it.
- The join checks the transition again on the merged result.

### Schedule

- `window` values hold an RFC 5545 recurrence rule, a start time, a duration and a time zone.
- CEL functions: `inWindow(t, w)`, `nextWindow(t, w)`. See [rules](/bembel/design/rules/).
- The reaper uses schedules for hold expiry and for tasks with a due time.

### Intended-and-observed

See [data model](/bembel/design/data-model/#intended-and-observed-values) for the modes, the sources and drift.

## Packs

A pack is Rust code in `crates/packs`. It can register:

- field types and their canonical forms;
- kinds that bind to a primitive, with their published words;
- constraints, with database tables and checks;
- CEL functions;
- view types;
- export renderers.

A pack never changes the join. A pack table follows the overlay model: main rows have `on_main = true`, branch rows hold only changes.

### Network pack

Words of team `network` in the space `net`:

| Kind | Key fields | Primitive |
|---|---|---|
| `network/vrf` | `name`, `rd` | — |
| `network/prefix` | `vrf`, `cidr`, `role` (`container`, `subnet`), `status`, `is-pool` | Tree (computed), pool |
| `network/range` | `subnet`, `first`, `last`, `purpose` | Pool span |
| `network/address` | `vrf`, `ip`, `status`, `fqdn`, `interface` | Pool span |
| `network/vlan-domain` | `name` | Pool (1–4094) |
| `network/vlan` | `domain`, `vid`, `name` | Pool span |
| `network/zone` | `name`, `views`, `soa`, `ns` | — |
| `network/dns-record` | `zone`, `name`, `type`, `ttl`, `data`, `view` | — |
| `network/dhcp-scope` | `subnet`, `servers`, `options` | — |

| Specialisation | Rule |
|---|---|
| Prefix tree | The parent of a prefix is the smallest prefix in the same VRF that contains it. The pack computes it. Nobody sets it. |
| Containers and subnets | A subnet has no child prefix. A container has no address. |
| Prefix pool | A container with `is-pool` gives child prefixes of a requested length, aligned, with `best-fit`. |
| Address pool | A subnet is a pool of host addresses. Allocation skips ranges with purpose `dhcp-pool`, `reserved` or `infrastructure`, and the network and broadcast addresses of IPv4. |
| VLAN pool | A VLAN domain is a pool of VIDs 1 to 4094. |
| Address states | `allocated`, `reserved`, `deprecated`. A free address has no row. A released address stays `deprecated` for a grace time (default `P7D`), then the reaper frees it. |
| Derived DNS records | An address with an `fqdn` gives an A or AAAA record and a PTR record. A person changes them only through the address. |
| Reverse zones | The pack computes reverse zones from the subnets: octet zones for IPv4, nibble zones for IPv6. |
| DHCP reservations | An address with a MAC of its interface gives a reservation in the scope of its subnet. The MAC comes from the published word `cfg:config/interface.mac`. |
| IPv4 and IPv6 | Equal. A dual-stack network is two subnets on one VLAN. |

```sql
CREATE TABLE net_prefix (
  space    smallint NOT NULL,
  branch   uuid NOT NULL,
  on_main  boolean NOT NULL,
  thing    uuid NOT NULL,
  vrf      uuid NOT NULL,
  cidr     cidr NOT NULL,
  level    smallint NOT NULL,          -- number of containing prefixes, kept by the pack
  role     text NOT NULL CHECK (role IN ('container', 'subnet')),
  deleted  boolean NOT NULL DEFAULT false,
  PRIMARY KEY (space, branch, thing)
);
CREATE UNIQUE INDEX net_prefix_unique ON net_prefix (vrf, cidr) WHERE on_main AND NOT deleted;
ALTER TABLE net_prefix ADD CONSTRAINT net_prefix_no_sibling_overlap
  EXCLUDE USING gist (vrf WITH =, level WITH =, cidr inet_ops WITH &&)
  WHERE (on_main AND NOT deleted);

CREATE TABLE net_address (
  space    smallint NOT NULL,
  branch   uuid NOT NULL,
  on_main  boolean NOT NULL,
  thing    uuid NOT NULL,
  vrf      uuid NOT NULL,
  subnet   uuid NOT NULL,
  ip       inet NOT NULL CHECK (masklen(ip) = CASE family(ip) WHEN 4 THEN 32 ELSE 128 END),
  status   text NOT NULL CHECK (status IN ('allocated', 'reserved', 'deprecated', 'held')),
  hold     uuid,
  deleted  boolean NOT NULL DEFAULT false,
  PRIMARY KEY (space, branch, thing)
);
CREATE UNIQUE INDEX net_address_unique ON net_address (vrf, ip) WHERE on_main AND NOT deleted;
```

### Physical pack

Words of team `physical` in the space `phy`:

| Kind | Key fields | Primitive |
|---|---|---|
| `physical/site`, `physical/room`, `physical/row` | `name`, parent | Tree |
| `physical/rack` | `name`, `room`, `height`, `depth` | Tree, pool (rack units) |
| `physical/device-type` | `vendor`, `model`, `height`, `depth`, `ports` | — |
| `physical/device` | `name`, `type`, `rack`, `position`, `face`, `serial` | Pool span, life cycle |
| `physical/port` | `device`, `name`, `media`, `speed` | Graph end |
| `physical/cable` | `a`, `b`, `media`, `length`, `label` | Graph edge |
| `physical/pdu`, `physical/outlet` | `rack`, `phase`, `max-current` | Graph end |

| Specialisation | Rule |
|---|---|
| Rack unit pool | A rack has two pools: `front` and `rear`, units 1 to `height`. A full-depth device takes the same units in both pools. A half-depth device takes units in the pool of its `face`. |
| Position | `position` is a `units` value. The pack derives it from the span and refuses a span outside the rack. |
| Ports and cables | A cable is an edge between two ports, `max: 1` on each end. A port belongs to one device. |
| Power | An outlet takes at most one power cable. A rule word sums the power of a rack against its capacity. |
| Sketch devices | A sketch device can occupy units with an estimated height and no type. A profile asks for the type later. |
| View types | The pack adds the view types `rack` and `graph`. See [screens](/bembel/design/screens/). |

```sql
CREATE TABLE pool_span (              -- generic integer pools; rack units use it
  space    smallint NOT NULL,
  branch   uuid NOT NULL,
  on_main  boolean NOT NULL,
  pool     uuid NOT NULL,              -- pool thing, for example a rack
  pool_name text NOT NULL DEFAULT '', -- named pool, for example 'front'
  span     int8range NOT NULL,
  holder   uuid,                       -- the thing that holds the span
  hold     uuid,                       -- set for a hold
  deleted  boolean NOT NULL DEFAULT false,
  CHECK ((holder IS NULL) <> (hold IS NULL))
);
ALTER TABLE pool_span ADD CONSTRAINT pool_span_no_overlap
  EXCLUDE USING gist (pool WITH =, pool_name WITH =, span WITH &&) WHERE (on_main AND NOT deleted);

CREATE TABLE edge_end (               -- graph ends with max = 1
  space    smallint NOT NULL,
  branch   uuid NOT NULL,
  on_main  boolean NOT NULL,
  edge_kind text NOT NULL,
  endpoint uuid NOT NULL,
  edge     uuid NOT NULL,
  deleted  boolean NOT NULL DEFAULT false
);
CREATE UNIQUE INDEX edge_end_single ON edge_end (space, edge_kind, endpoint) WHERE on_main AND NOT deleted;
```

## Constraints the engine enforces

Each constraint has three guards:

1. The engine checks it on each command on a branch, against main and the overlay.
2. The join checks it again on the merged result.
3. A database constraint on main is the last guard, so a bug or a direct SQL write cannot break it.

| Constraint | Primitive | Database guard on main | Problem code |
|---|---|---|---|
| Spans in one pool do not overlap | Pool | `EXCLUDE … span WITH &&` | `pool.overlap` |
| No free span of the requested size | Pool | — | `pool.exhausted` |
| A prefix is unique in its VRF | Pool (Network) | Unique index | `pool.overlap` |
| Sibling prefixes do not overlap | Tree, pool (Network) | `EXCLUDE … cidr inet_ops WITH &&` | `pool.overlap` |
| An address is unique in its VRF | Pool (Network) | Unique index | `pool.overlap` |
| A VID is unique in its VLAN domain | Pool (Network) | `EXCLUDE` on the VID span | `pool.overlap` |
| Rack units do not overlap on one face | Pool (Physical) | `EXCLUDE` on `pool_span` | `pool.overlap` |
| An edge end takes at most `max` edges | Graph | Unique index for `max: 1` | `graph.end-full` |
| No cycle, depth at most 32 | Tree | — | `tree.cycle` |
| An active landscape key is unique | Registry | Unique index on `thing_key` | `key.taken` |
| A field marked `unique: space` is unique | Words | Unique index made by the word join | `key.taken` |
| A transition is allowed | Life cycle | — | `lifecycle.transition` |
| A reference targets an active or proposed thing of the target kind | Words | — | `ref.unknown` |

The engine maps database errors `23505` and `23P01` to `409` with the problem code of the table. It repeats a transaction up to 3 times after a serialisation failure.
