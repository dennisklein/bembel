---
title: Pools, holds and change sets
description: Pools give out addresses, prefixes, VLAN ids and rack units without overlap. Holds keep a span for open work. A change set spans more than one space.
sidebar:
  order: 5
---

A **pool** gives out parts of a domain, for example addresses of a subnet or units of a rack. A **hold** keeps a part for work that is not joined yet. A **change set** groups the branches of one change across spaces.

## Pools

A pool is a thing with a domain. An allocation is a **span** of that domain. Spans in one pool never overlap.

| Pool | Domain | Span |
|---|---|---|
| Subnet `192.0.2.0/24` | Host addresses | One address |
| Container prefix `198.51.100.0/22` | Child prefixes | One prefix, for example a `/26` |
| VLAN domain | VLAN ids 1 to 4094 | One VLAN id |
| Rack `R07`, face `front` | Rack units | For example units 12 to 15 |

The server chooses the span with a strategy: `first`, `last`, `best-fit` or `exact`. A client never reads the free spans and then writes one. Thus two parallel requests never get the same span.

## Holds

| Hold | Made by | Ends |
|---|---|---|
| Branch hold | Each `pool.allocate` on a branch, from a pool on main | The join turns it into an allocation. Closing the branch frees it. |
| Change set hold | `holds.create` | It expires after 14 days by default, at most after 90 days. `holds.release` frees it earlier. |

A hold sits on main at once. Other branches and main skip it. A hold needs no review. A pool that is new on a branch gives spans without a hold, because no other branch sees that pool.

## Change sets

A change set has one id and one branch in each space that it touches. Each owner joins the branch of their own space.

- A branch of the set can refer to a thing that another branch of the set proposes.
- The join of such a branch waits until the proposing branch joins (conflict `ref.proposed`).
- `change-sets.stop` closes all open branches of the set and releases its holds.
- The state of a change set comes from its branches: `open`, `joining`, `joined` or `stopped`.

:::note[Later]
Order gates between the branches of a change set come after the first release.
:::

## Example

The infra team adds a GPU node. The change touches three spaces.

| Step | Space | What happens |
|---|---|---|
| 1 | — | `change-sets.create` with the spaces `phy`, `net` and `cfg`. One branch opens in each. |
| 2 | `net` | `holds.create` keeps four addresses in `192.0.2.0/24` for the set. |
| 3 | `phy` | `record.create` of the device, then `pool.allocate` of 4 units in rack `R07`. |
| 4 | `net` | `pool.allocate` with the hold and `size: 1`: the first address of the hold, for example `192.0.2.11`, for the new interface. |
| 5 | `cfg` | `record.create` of the host `cn-017.example.org` with a reference to the device. |
| 6 | all | Each owner reviews and joins. `phy` joins first, because the host refers to the device. |

The addresses are safe from step 2, the rack units from step 3. Nobody else gets them while the work is open.

```json
{"op": "pool.allocate", "pool": "dc1/phy:rack/01JF3Y8M2C4V6B8N0P2R4T6W8Y#front",
 "holder": "$0", "size": 4, "strategy": "first"}
```

`$0` is the device that the first command of the same batch creates.

## Go deeper

- [Primitives](/bembel/design/primitives/#pool): pools and the pack rules for addresses, prefixes and rack units.
- [Branch and join](/bembel/design/branch-and-join/#change-sets): change sets, holds and gates.
- Next concept: [Intended and observed values](/bembel/concepts/intended-and-observed/).
