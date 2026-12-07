---
title: Primitives
description: The seven primitives of the grammar, how the Network and Physical packs specialise them, and the constraints that the engine enforces.
sidebar:
  order: 4
---

A primitive is a concept of the grammar that the join, the rules and the view types trust. Words use primitives; they never add new ones. A pack specialises a primitive for one domain.

## The seven primitives

| Primitive | What it is | Grammar parts | Typical use |
|---|---|---|---|
| Tree | Each thing has at most one parent. No cycles. | `parent` flag on a `ref` field, depth limit, ancestor functions | Site, room, rack; prefix in prefix |
| Graph | Typed edges between things, with a limit of edges on each end. | Edge kinds, end limits | Cables between ports, service dependencies |
| Pool | A domain of units. Allocations take spans that do not overlap. | Pool things, spans, holds, strategies | Rack units, addresses, prefixes, VLAN ids |
| Membership | A thing is a member of a group, with an optional role. Static or computed. Built on the graph. | An edge kind with `max: none` on both ends; a CEL filter for computed groups | Service members, host groups, Slurm partitions |
| Life cycle | Named states and allowed transitions of a kind. | `life_cycle` in a kind, `record.set-state` | planned → active → retired |
| Schedule | Times and repeating windows. | `timestamp`, `duration`, `window` field types, window functions | Maintenance window, warranty end, hold expiry |
| Intended-and-observed | A field holds intended values, observed values with source and "as of", or both. See [data model](/bembel/design/data-model/#intended-and-observed-values). | Field `mode`, observation tables, drift | OS image, kernel, MAC, run status |

### Tree

- A `ref` field with `parent: true` is the parent link of its kind. A kind has at most one parent field.
- The engine refuses a cycle and a depth over 32.
- The parent must be of a kind that the field `target` names. A pack can compute the parent, for example for a prefix.

### Graph

- An edge kind is a kind with two `ref` fields marked `end: a` and `end: b`.
- Each end has a limit `max` (default 1). A port takes at most one cable.
- An edge is a thing. It can have aspects, for example the length and the label of a cable.

### Pool

- A pool is a thing with a domain: an integer range, or a pack domain (CIDR, rack units).
- A thing can have more than one named pool. The reference is `thing#name`, for example `dc1/phy:rack/01JF3Y…#front`.
- A kind declares its integer pools: `pools: {vlan-id: {min: 1, max: 4094}}`. A bound is a number or an `integer` field of the thing. A pack defines the pools of its kinds in code.
- An allocation is a span of the domain, held by one thing. Spans in one pool never overlap.
- An `integer` field with `pool: <ref field>[#name]` holds the first number of the span of its record. The `ref` field names the pool thing.
- A pack names the field for the spans of its pools in code: an address takes its `ip` from a subnet, a child prefix takes its `cidr` from a container, and a device takes its `position` and `rack` from a rack face.
- A pool gives spans when its thing is on main.
- A `pool.allocate` on a branch takes its span on main at once as a branch hold; other branches skip it. A change set can also hold a span; see [holds](/bembel/design/branch-and-join/#holds).
- The server chooses the span with a strategy: `first`, `last`, `best-fit` (smallest free block that fits), `exact` (a named span). A client never reads free spans and then writes one.

### Membership

- Membership is an edge kind: end `a` is the member, end `b` the group, both with `max: none`. `role` is a field of the edge.
- `edge.connect` and `edge.disconnect` add and remove members. `members(g)` and `groups(r)` read these edges.
- A computed group has a `where` filter: a `text` field with `members: <kind>` holds it. The engine computes its members at read time. Nobody connects members to it.

### Life cycle

- A kind declares its states, the initial state and the allowed transitions.
- `record.set-state` changes the state. Other commands never change it. The join checks the transition again.

### Schedule

- `window` values hold an RFC 5545 recurrence rule, a start time, a duration and a time zone.
- CEL functions: `inWindow(t, w)`, `nextWindow(t, w)`. See [rules](/bembel/design/rules/).
- The reaper uses schedules for hold expiry and for tasks with a due time.

## Packs

A pack is Rust code in `crates/packs`. It implements `trait Pack` of the engine and registers field types, kinds with their published words, constraints with their tables, CEL functions, view types and export renderers. `spaces.create` with `packs: [network]` loads the pack words into a new space.

A pack never changes the join. Pack rows are projections of record values and holds. The record value is the truth: for example `physical/device.position` decides its `pool_span` row.

The engine writes record values and pack rows in the same transaction. Pack tables follow the overlay model: main rows have `on_main = true`; branch rows hold only changes and name the main row by its key. As-of reads use the record history; pack rows keep no history.

### Network pack

Words of team `network` in the space `net`:

| Kind | Fields | Primitive |
|---|---|---|
| `network/vrf` | `name`, `rd`, `views` | — |
| `network/prefix` | `vrf`, `cidr`, `role` (`container`, `subnet`), `status`, `is-pool`, `vlan`, `gateway`, `site`, `views` | Tree (computed), pool |
| `network/range` | `subnet`, `first`, `last`, `purpose` | — (a marker in the subnet) |
| `network/address` | `vrf`, `ip`, `status`, `fqdn`, `interface` or `port` | Pool span |
| `network/vlan-domain` | `name`, `reserved` | Pool (1–4094) |
| `network/vlan` | `domain`, `vid`, `name` | Pool span |
| `network/zone` | `name`, `views`, `soa`, `ns`, `targets`, `reverse-of` | — |
| `network/dns-record` | `zone`, `name`, `type`, `ttl`, `data`, `view` | — |
| `network/dhcp-scope` | `subnet`, `servers`, `options`, `kea-id` | — |

| Specialisation | Rule |
|---|---|
| Prefix tree | The parent of a prefix is the smallest prefix in the same VRF that contains it. The pack computes it. Nobody sets it. |
| Containers and subnets | A subnet has no child prefix. A container has no address. |
| Prefix pool | A container with `is-pool` gives child prefixes of a requested length, aligned, with `best-fit`. |
| Address pool | A subnet is a pool of host addresses. `first`, `last` and `best-fit` skip all ranges. `exact` may take an address in a `reserved` or `infrastructure` range, never in a `dhcp-pool` range. |
| Skipped addresses | IPv4 /31 and /32 use all addresses; other IPv4 subnets skip the network and broadcast address. IPv6 subnets skip the all-zero interface id. |
| Sizes | In a prefix pool `size` is a prefix length (`"/26"`). In an address pool it is a count of at most 65 536. `free` is a decimal string. |
| Ranges | A range lies inside its subnet. Ranges of one subnet do not overlap. |
| VLAN pool | VIDs 1 to 4094 without the `reserved` VIDs of the domain. |
| Address states | `allocated`, `reserved`, `deprecated`; a free address has no row. A released address stays `deprecated` for a grace time (default `P7D`), then the reaper retires it. A `deprecated` address gives no DNS record and no DHCP reservation. |
| Derived DNS records | An address with an `fqdn` gives an A or AAAA record in the zone with the longest suffix match, and a PTR record in the longest matching reverse zone, in each view of its VRF. `network/prefix.views` can narrow the views. |
| DNS findings | No zone gives `dns.no-zone` (warning). Two PTR records with one name in one view give `dns.ptr-taken` (stop). |
| Manual DNS records | A manual A or AAAA record is allowed only for an address outside all prefixes of the VRFs of its view. A PTR record is never manual. |
| Reverse zones | A reverse zone is a `network/zone` with `reverse-of: <cidr>`, a multiple of 8 bits (IPv4) or 4 bits (IPv6); the pack gives its name. A subnet with no reverse zone gives `dns.no-reverse-zone` (warning). RFC 2317 delegation is not supported. |
| Record checks | At command time the pack checks each DNS record: a CNAME has no other data at its name; RDATA syntax per type; a label has at most 63 octets and a name at most 255; TTL 0 to 2147483647; the name lies in its zone. A failure is a `stop` finding. |
| DHCP reservations | An address with a MAC gives a reservation in the scope of its subnet. The MAC is the intended `mac` of its `interface` (`cfg:config/interface@1`) or `port` (`phy:physical/port@1`); an observed MAC needs `record.adopt`. The interface can also give `duid` or `client-id`. |
| Kea ids | `kea-id` is an integer from 1 to 4294967294. The pack sets it at creation. It is unique in the landscape and never reused. |
| IPv4 and IPv6 | Equal. A dual-stack network is two subnets with the same `vlan`. |
| Later | VIP and anycast addresses; the view types `ip-map` and `prefix-tree`. |

An address is a one-address span in its subnet. A child prefix is a span in its `is-pool` container. A hold is a span with `hold` set.

```sql
CREATE TYPE inetrange AS RANGE (subtype = inet);   -- bounds are host addresses, inclusive

CREATE TABLE net_prefix (
  space smallint NOT NULL, branch uuid NOT NULL, on_main boolean NOT NULL,
  thing    uuid NOT NULL,
  vrf      uuid NOT NULL,
  cidr     cidr NOT NULL,
  role     text NOT NULL CHECK (role IN ('container', 'subnet')),
  deleted  boolean NOT NULL DEFAULT false,
  PRIMARY KEY (space, branch, thing)
);
CREATE UNIQUE INDEX net_prefix_unique ON net_prefix (vrf, cidr) WHERE on_main AND NOT deleted;
CREATE INDEX net_prefix_tree ON net_prefix USING gist (vrf, cidr inet_ops);  -- parent at read time with >>

CREATE TABLE net_span (                -- spans of network pools: addresses, child prefixes, holds
  space smallint NOT NULL, branch uuid NOT NULL, on_main boolean NOT NULL,
  pool     uuid NOT NULL,              -- the subnet or the is-pool container
  span     inetrange NOT NULL,
  holder   uuid,
  hold     uuid,
  deleted  boolean NOT NULL DEFAULT false,
  PRIMARY KEY (space, branch, pool, span),
  CHECK ((holder IS NULL) <> (hold IS NULL)),
  CHECK (family(lower(span)) = family(upper(span)))
);
ALTER TABLE net_span ADD CONSTRAINT net_span_no_overlap
  EXCLUDE USING gist (pool WITH =, span WITH &&) WHERE (on_main AND NOT deleted);

CREATE TABLE net_address (
  space smallint NOT NULL, branch uuid NOT NULL, on_main boolean NOT NULL,
  thing    uuid NOT NULL,
  vrf      uuid NOT NULL,
  subnet   uuid NOT NULL,
  ip       inet NOT NULL CHECK (masklen(ip) = CASE family(ip) WHEN 4 THEN 32 ELSE 128 END),
  status   text NOT NULL CHECK (status IN ('allocated', 'reserved', 'deprecated')),
  deleted  boolean NOT NULL DEFAULT false,
  PRIMARY KEY (space, branch, thing)
);
CREATE UNIQUE INDEX net_address_unique ON net_address (vrf, ip) WHERE on_main AND NOT deleted;

CREATE TABLE net_range (
  space smallint NOT NULL, branch uuid NOT NULL, on_main boolean NOT NULL,
  thing    uuid NOT NULL,
  subnet   uuid NOT NULL,
  span     inetrange NOT NULL,
  purpose  text NOT NULL,
  deleted  boolean NOT NULL DEFAULT false,
  PRIMARY KEY (space, branch, thing),
  EXCLUDE USING gist (subnet WITH =, span WITH &&) WHERE (on_main AND NOT deleted)
);
```

### Physical pack

Words of team `physical` in the space `phy`:

| Kind | Fields | Primitive |
|---|---|---|
| `physical/site`, `physical/room`, `physical/row` | `name`, parent | Tree |
| `physical/rack` | `name`, `room` (parent), `row`, `height`, `depth` (mm), `power-capacity` (kW) | Tree, pool (rack units) |
| `physical/device-type` | `vendor`, `model`, `height`, `depth` (mm), `full-depth`, `power` (W), `ports` | — |
| `physical/device` | `name`, `role`, `type`, `rack` (parent), `mount`, `position`, `face`, `height`, `full-depth`, `power`, `serial`, `asset-tag` | Pool span, life cycle |
| `physical/port` | `device`, `name`, `media`, `speed`, `mac`, `rear` | Graph end |
| `physical/cable` | `a`, `b`, `media`, `length`, `label` | Graph edge, life cycle |

| Specialisation | Rule |
|---|---|
| Rack unit pool | A rack has two pools, `front` and `rear`, with units 1 to `height`; unit 1 is at the bottom. A device with `full-depth` true or unknown takes the same units in both pools. A half-depth device takes units in the pool of its `face`. |
| Mount | `mount` is `rack` (a span in the rack pools), `zero-u` (with `side: left \| right`, no span) or `none` (in stock). Chassis bays are Later. |
| Position | `position` is a `units` value. The record value is the truth. The pack writes the span from it and refuses a span outside the rack. |
| Type fields | `height`, `full-depth` and `power` come `from: type`; a sketch sets them as estimates. `pool.allocate` on a rack pool takes `size` from `height`; another size gives `422 validation.failed`. |
| Type change | When `type` changes, the pack keeps the lowest unit and resizes the span in the same command; if it does not fit, the command fails with `409 pool.overlap`. The pack creates the ports of the type when the device has none. |
| Ports and cables | A cable is an edge between two ports, `max: 1` on each end; a port belongs to one device. A front port of a patch panel names its rear port in `rear`. Cable trace and breakouts are Later. |
| Power | A PDU is a `physical/device` with ports of media `power-outlet`; a device inlet is a port of media `power-inlet`, and a power cable is a `physical/cable`. The rule `physical/rack-power` (warning) checks that the sum of device `power` in a rack, estimates included, is at most `power-capacity`. Power feeds A and B and phase balance are Later. |
| Life cycles | Device: `planned → delivered → installed → active → removed`. Cable: `planned → installed → removed`. |
| Sketch devices | A sketch device can occupy units with an estimated height and no type. A profile asks for the type later. |
| View types | The pack adds the view types `rack` and `graph`. See [screens](/bembel/design/screens/). |

```sql
CREATE TABLE pool_span (              -- generic integer pools; rack units use it
  space smallint NOT NULL, branch uuid NOT NULL, on_main boolean NOT NULL,
  pool     uuid NOT NULL,              -- pool thing, for example a rack
  pool_name text NOT NULL DEFAULT '', -- named pool, for example 'front'
  span     int8range NOT NULL,
  holder   uuid,                       -- the thing that holds the span
  hold     uuid,                       -- set for a hold
  deleted  boolean NOT NULL DEFAULT false,
  PRIMARY KEY (space, branch, pool, pool_name, span),
  CHECK ((holder IS NULL) <> (hold IS NULL))
);
ALTER TABLE pool_span ADD CONSTRAINT pool_span_no_overlap
  EXCLUDE USING gist (pool WITH =, pool_name WITH =, span WITH &&) WHERE (on_main AND NOT deleted);

CREATE TABLE edge_end (               -- graph ends with max = 1
  space smallint NOT NULL, branch uuid NOT NULL, on_main boolean NOT NULL,
  edge_kind text NOT NULL,
  endpoint uuid NOT NULL,
  edge     uuid NOT NULL,
  deleted  boolean NOT NULL DEFAULT false,
  PRIMARY KEY (space, branch, edge, endpoint)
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
| Spans in one network pool do not overlap | Pool (Network) | `EXCLUDE` on `net_span` | `pool.overlap` |
| Ranges of one subnet do not overlap | Pool (Network) | `EXCLUDE` on `net_range` | `pool.overlap` |
| An address is unique in its VRF | Pool (Network) | Unique index | `pool.overlap` |
| A VID is unique in its VLAN domain | Pool (Network) | `EXCLUDE` on the VID span | `pool.overlap` |
| Rack units do not overlap on one face | Pool (Physical) | `EXCLUDE` on `pool_span` | `pool.overlap` |
| An edge end takes at most `max` edges | Graph | Unique index for `max: 1` | `graph.end-full` |
| No cycle, depth at most 32 | Tree | — | `tree.cycle` |
| An active landscape key is unique | Registry | Unique index on `thing_key` | `key.taken` |
| A field marked `unique: space` is unique | Words | Unique index on `record_unique` | `key.taken` |
| A transition is allowed | Life cycle | — | `lifecycle.transition` |
| A reference targets an active or proposed thing of the target kind | Words | — | `ref.unknown` |

```sql
CREATE TABLE record_unique (           -- main values of `unique: space` fields
  space  smallint NOT NULL,
  field  text NOT NULL,
  value  text NOT NULL,                -- canonical form
  thing  uuid NOT NULL REFERENCES thing,
  PRIMARY KEY (space, field, thing)
);
CREATE UNIQUE INDEX record_unique_value ON record_unique (space, field, value);
```

`thing_key` and `record_unique` hold main values only; joins and direct-main commands write them. On a branch the engine checks overlay values against them (`key.taken`). `find()` reads them.

The engine maps database errors `23505` and `23P01` to `409` with the problem code of the table. It runs a transaction again after a serialisation failure or a deadlock (`40001`, `40P01`), at most 3 times in all. After the third failure the caller gets `409 space.busy`.

A lock timeout (`55P03`) gives `409 space.busy` and a statement timeout (`57014`) gives `503 server.unavailable`, both with `Retry-After`.
