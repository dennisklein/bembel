---
title: Import from OpenNetAdmin and DCIM CSV
description: Turn an OpenNetAdmin database or DCIM CSV files into commands on an import branch, then review and join it.
sidebar:
  order: 11
---

:::tip[What you learn]
An import never writes main. It makes a branch with commands; the space owner reviews and joins it like any other branch.
:::

Both helpers read the source, print row problems, and upload the rows without problems through `imports.create`. They need `BEMBEL_URL` and a token with `branch.write` in the target spaces (`--url` and `--token` work too). With `--out` they write the command file and upload nothing.

## Before you start

The server finds the record of each row by a landscape key: `ona-ref` for OpenNetAdmin, `dcim-ref` for DCIM CSV. Each kind that an import writes needs a string field with this key, listed in `keys`.

| Import | Kinds | Key field |
|---|---|---|
| OpenNetAdmin into `net` | `network/vrf`, `network/vlan-domain`, `network/vlan`, `network/prefix`, `network/range`, `network/address`, `network/zone`, `network/dns-record`, `network/dhcp-scope` | The Network pack declares `ona-ref` |
| OpenNetAdmin into `cfg` | `config/host` (field `fqdn`), `config/interface` (fields `name`, `mac`, `host`) | Add `ona-ref` to your kinds |
| DCIM CSV into `phy` | `physical/site`, `physical/room`, `physical/rack`, `physical/device-type`, `physical/device`, `physical/port`, `physical/cable` | The Physical pack declares `dcim-ref` |

For a kind of your team, read the declaration and put it back with the key field:

```sh
B=$(bembel branches create --space cfg --name ona-keys -o json | jq -r .id)
for k in host interface; do
  bembel words get --space cfg --team config --name $k -o json | jq '{commands: [{op: "word.put",
    declaration: (.declaration | .keys = ((.keys // []) + ["ona-ref"])
                  | .fields["ona-ref"] = {type: "string", key: "ona-ref"})}]}' > key.json
  bembel commands submit --space cfg --branch "$B" --file key.json -o json >/dev/null
done
```

Then send the branch to review and join it.

An aspect cannot give a key; only a field of a kind can. The aspect of the map key `attributes` takes the custom attributes: one string field per attribute, named in lower case with `-`, for example `asset-tag` for `Asset Tag`. The subnet name goes to its field `name`.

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
     fields: [config/host.team]       # each field must exist
   attributes: ona/attributes
   ```

3. Check the result without an upload, then import.

   ```sh
   bembel import ona --map ona-map.yaml --tables ona/ --out ona-out/   # writes cfg.json, net.json
   bembel import ona --map ona-map.yaml --tables ona/
   ```

   Expected output:

   ```text
   hosts:3: the host has no primary name         (one line per row problem)
   subnets:4: the mask does not fit the address
   2 rows stay out of the import
   cfg: operation op_01JF…
   cfg: branch "br_01JF…" with 412 commands
   net: operation op_01JF…
   net: branch "br_01JF…" with 958 commands
   change set cs_01JF…
   ```

   The command gives exit code 0 when the uploads work, also with row problems. `--dsn` is not in this build: dump the tables as in step 1.

- The `cfg` branch opens the change set, and the `net` branch joins it at once. So a `net` address can name an interface that the `cfg` branch proposes.
- Each record gets the key `ona-ref` = `ona:<table>:<id>`, so a second import updates the same records.
- Run it each night into a new branch with `--branch`. A forecast with no created and no changed records means no difference: `bembel branches forecast --space net --branch br_01JF… -o json | jq .counts`.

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
       Length: {field: physical/cable.length, type: quantity, unit: m}
   ```

   A quantity field needs `type: quantity`. A cell `2.5` gets the `unit` of the column; a cell `25 Gbit/s` keeps its own unit. List fields such as `physical/port.media` take only the values of their list.

3. Import into `phy`.

   ```sh
   bembel import csv --map dcim-map.yaml --space phy \
     sites.csv rooms.csv racks.csv device-types.csv devices.csv ports.csv cables.csv
   ```

   The helper prints each bad row with its file and row number, then the import result:

   ```text
   racks.csv:3: Height: "4x" is not an integer
   devices.csv:4: no row of racks.csv has Site=site-a, Room=hall-1, Rack=R09
   2 rows stay out of the import
   phy: operation op_01JF…
   {
     "branch": "br_01JF…",
     "updates": 0,
     "commands": 13
   }
   ```

Each row problem keeps one row out of the import. The other rows import.

| When | Result |
|---|---|
| A row has more or fewer cells than the header, or a cell that is not UTF-8 | The row stays out |
| Two rows of a file have the same name, for example `site-a, hall-1, R07` in `racks.csv` | The second row stays out. Each lookup of the name gets the problem `more than one row of racks.csv has …` |
| Two rows of a file have the same value in the key column | The second row stays out |

Only the rows of a file that a lookup reads need different names. So many cables can have no label, or the same label.

A position becomes the rack units `{from, to, face}` with `strategy: exact`. The height comes from the device type, so a 4 U device at position 10 takes the units 10 to 13. An empty position gives a device without a place.

## Review and join

```sh
bembel branches forecast --space net --branch br_01JF…
bembel branches request-review --space net --branch br_01JF…
```

- Join the `cfg` branch of an OpenNetAdmin import first. Until then, the forecast of the `net` branch shows a conflict `ref.proposed` for each address with an interface.
- A join needs the session of a person: `bembel login`, then `bembel branches join … --forecast-hash <hash>`.
- Split a large import into steps. Join each branch before the next step starts.

:::tip[Next]
- [Imports in the design](/bembel/design/integrations/#imports)
- [Branch and join](/bembel/design/branch-and-join/)
:::
