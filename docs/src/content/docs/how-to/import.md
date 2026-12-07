---
title: Import from OpenNetAdmin and DCIM CSV
description: Turn an OpenNetAdmin database or DCIM CSV files into commands on an import branch, then review and join it.
sidebar:
  order: 10
---

:::tip[What you learn]
An import never writes main. It makes a branch with commands; the space owner reviews and joins it like any other branch.
:::

Both helpers read the source, print row problems, and upload the rows without problems through `imports.create`. They need `BEMBEL_URL` and a token with `branch.write` in the target spaces (`--url` and `--token` work too). With `--out` they write the command file and upload nothing.

## OpenNetAdmin

The helper reads one tab-separated file per table, as `mysql --batch` writes it. Use a read-only database account.

1. Dump the tables.

   ```sh
   mkdir ona
   for t in subnets blocks hosts interfaces dns domains dns_server_domains dns_views \
            dhcp_pools dhcp_server_subnets dhcp_options dhcp_option_entries \
            vlans vlan_campuses custom_attributes custom_attribute_types; do
     mysql --batch -h db.example.org -u ona_ro -p"$ONA_PW" ona -e "SELECT * FROM $t" > ona/$t.tsv
   done
   ```

   A missing file counts as an empty table.

2. Write the map file. It gives what OpenNetAdmin cannot hold.

   ```yaml
   # ona-map.yaml
   default_vrf: global
   vrfs:
     mgmt: [198.51.100.0/24]          # subnets inside go to this VRF
   blocks:
     reserved-top: range              # default: container
   zones: [lab.example.org]           # domains that are zones
   owner:
     team: network
     fields: [config/host.team, network/prefix.team]
   attributes: ona/attributes
   ```

3. Check the result without an upload, then import.

   ```sh
   bembel import ona --map ona-map.yaml --tables ona/ --out ona-out/   # writes cfg.json, net.json
   bembel import ona --map ona-map.yaml --tables ona/
   ```

   Expected output:

   ```text
   hosts:7: …                                   (one line per row problem)
   1 rows stay out of the import
   cfg: operation op_01JF…
   cfg: branch "br_01JF…" with 412 commands
   net: operation op_01JF…
   net: branch "br_01JF…" with 958 commands
   change set "cs_01JF…"
   ```

The two branches go into one change set. Each record gets the key `ona-ref` = `ona:<table>:<id>`, so a second import updates the same records. Run it each night into a new branch; an empty diff means no difference.

## DCIM CSV

1. Export one CSV file per kind: `sites.csv`, `rooms.csv`, `racks.csv`, `device-types.csv`, `devices.csv`, `ports.csv`, `cables.csv`. The file name selects the map entry.

2. Write the map file. A `lookup` resolves a list of columns to a record of an earlier file.

   ```yaml
   # dcim-map.yaml (excerpt)
   devices.csv:
     kind: physical/device
     key: {name: dcim-ref, column: Id}
     state: active
     columns:
       Name: physical/device.name
       Serial: {field: physical/device.serial, ignore: ["", "N/A"]}
       Rack: {field: physical/device.rack, lookup: [Site, Room, Rack]}
       "Position (U)": physical/device.position
       Face: physical/device.face
       Model: {field: physical/device.type, lookup: [Vendor, Model]}
   cables.csv:
     kind: physical/cable
     key: {name: dcim-ref, column: Id}
     edge: true
     columns:
       A Port: {field: physical/cable.a, lookup: [A Device, A Port], from: ports.csv}
       B Port: {field: physical/cable.b, lookup: [B Device, B Port], from: ports.csv}
       Length: {field: physical/cable.length, type: number}
   ```

3. Import into `phy`.

   ```sh
   bembel import csv --map dcim-map.yaml --space phy \
     sites.csv rooms.csv racks.csv device-types.csv devices.csv ports.csv cables.csv
   ```

   The helper prints each bad row with its file and row number, then the import result with the branch.

A position becomes a rack unit allocation with `strategy: exact`. An empty position gives a device without a place.

## Review and join

```sh
bembel branches forecast --space net --branch br_01JF…
bembel branches request-review --space net --branch br_01JF…
```

Split a large import into steps. Join each branch before the next step starts.

:::tip[Next]
- [Imports in the design](/bembel/design/integrations/#imports)
- [Branch and join](/bembel/design/branch-and-join/)
:::
