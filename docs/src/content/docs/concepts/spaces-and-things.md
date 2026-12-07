---
title: Spaces and things
description: How Bembel splits the records of a department into spaces that teams own, and how one thing has records in more than one space.
sidebar:
  order: 1
---

Bembel keeps the records of a department in **spaces**. Each space has one owner team. A **thing** is something with one id in the landscape, for example a server, a prefix or a service.

## Spaces

A space holds records with its own words, rules, access, main and branches. The owner team decides what joins its main. An admin creates the spaces that a department needs.

| Space | Name | Home of |
|---|---|---|
| Physical | `phy` | Sites, rooms, racks, devices, ports, cables, power |
| Network | `net` | VRFs, prefixes, addresses, VLANs, DNS zones and records, DHCP scopes |
| Config | `cfg` | Hosts, VMs, groups, intended role or image, observed facts |
| Services | `svc` | Services and their dependencies |
| Projects | `prj` | Projects, work items, milestones |

This table is an example. Each instance also has the system space `landscape`. It holds the words that all spaces share, for example `landscape/owner`.

A new instance has no landscape words. The admin team adds them.

## Things, records and facets

| Term | Meaning |
|---|---|
| Home | The space where the life of a thing starts. The home gives the id. |
| Record | The values that one space holds about one thing. |
| Facet | A record in a space that is not the home. It adds the fields of that space to the thing. |
| Reference | A field that holds the id of a thing in another space. |
| Backlink | The reverse view of a reference. Bembel computes it. |

Use a facet when a space adds fields to a thing and gives it no life cycle of its own. Use a new thing with a reference when the space runs a life cycle of its own.

## Ids and the registry

A thing id has the form `instance/space:kind/ULID`, for example `dc1/phy:device/01JF3Z7T5K8M2Q9W4X6Y1B0C3D`.

- The server makes each id. A client never sends a new id.
- An id never changes, also when its kind gets a new name.
- The registry lists each thing with its id, kind, keys and home. It holds no facts.
- A **key** identifies a thing in the whole landscape, for example a serial number or an FQDN.

## Front doors

A space refers to another space only through its published words: its **front door**. A reference names a word with its release, for example `phy:physical/device@1`. So a team can change its private words without a break in other spaces.

## Example

A GPU server `gpu-017` has records in three spaces.

| Space | Record | Example fields |
|---|---|---|
| `phy` | Home record of the device | `name`, `rack`, `position`, `serial` |
| `net` | Facet of the same device | `mgmt-vlan` |
| `cfg` | Home record of the host `cn-017.example.org`, a thing of its own | `fqdn`, `role`, `device` |

The host refers to the device through the front door of `phy`:

```yaml
word: kind
name: config/host
description: A named logical system with interfaces.
keys: [fqdn]
fields:
  fqdn: {type: string, key: fqdn}
  device: {type: ref, target: phy:physical/device@1}
```

A screen shows all three records side by side. An edit of the rack goes to `phy`, because `phy` owns that fact.

:::note
One fact has one home. Other spaces refer to it and never copy it.
:::

## Go deeper

- [Data model](/bembel/design/data-model/): spaces, ids, the registry, records and facets.
- [Words](/bembel/design/words/#published-words): published words and pins.
- Next concept: [Words](/bembel/concepts/words/).
