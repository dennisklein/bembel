---
title: Screens
description: Screens as personal declarations, view types and their settings, context, saved queries, and the slot contract.
sidebar:
  order: 6
---

A screen is a personal declaration: a layout of panels. A panel is one view type with its settings. A screen stores no data, so it never joins.

## Screen declaration

```yaml
screen: row-b-readiness
title: Row B readiness
reach: me                      # me | team
from: scr_01JF52…              # optional: the screen this one copies
context: changeset:cs_01JF4A…  # default context; the user can switch it
params:
  rack: {type: ref, target: phy:physical/rack@1}
layout:                        # outer tree: splits and tabs
  split: horizontal
  sizes: [60, 40]
  items:
    - panel: racks
    - split: vertical
      items: [{panel: hosts}, {panel: inspector}]
panels:
  - id: racks
    view: tree
    of: phy:physical/rack@1
    where: "self.rack.row == 'B'"
  - id: hosts
    view: table
    of: cfg:config/host@1
    where: "ref(self, 'host.device') != null && ref(ref(self, 'host.device'), 'device.rack').id == params.rack"
    columns: [host.fqdn, host.role, "ref(self, 'host.device').device.name", "observed(self, 'host.kernel').value"]
    sort: [host.fqdn]
    colour: {value: "drift(self, 'host.os-image')", map: {true: warning}}
  - id: inspector
    view: form
    of: selection(hosts)
    fields: gap(config/ready-to-provision)
links:
  - {from: racks, selection: params.rack}
  - {from: hosts, selection: inspector}
```

- Paths in `columns` use aliases. The engine derives an alias from the word name (`config/host` → `host`). A panel can set `uses` for other aliases.
- A string with CEL syntax in `columns` is a computed column.
- A screen that names a word of another space reads it through the front door of that space.

## View types

View types are code in the grammar. The base set ships with the engine. The Physical pack adds `rack` and `graph`.

| View type | Set | Shows | Commands it can send |
|---|---|---|---|
| `table` | Base | Records as rows; group, pivot, counts, sums | `record.update` (cell edit), `record.set-state` |
| `form` | Base | One record: sections, fold, profile gap | `record.update`, `record.adopt`, `conflict.resolve` |
| `card` | Base | One record as a short card: owner, version, use, history, next step | — |
| `tree` | Base | A tree primitive: expand, counts per node | `record.update` of the parent field (move) |
| `rack` | Physical pack | Rack elevation, front and rear, units, layers | `pool.allocate`, `pool.release` (place, move) |
| `graph` | Physical pack | Nodes and edges, for example ports and cables | `edge.connect`, `edge.disconnect` |

Each part of a view type that takes room is a layer. A setting turns a layer on or off. Each label has a field, a width and a way to cut.

## Settings

| Setting | Meaning | View types |
|---|---|---|
| `of` | Kind, or `selection(panel)` | All |
| `where` | CEL filter | All |
| `params` | Screen parameters, shown as inputs | All |
| `columns`, `sort` | Fields and computed columns, order | `table` |
| `group`, `pivot` | Group rows; rows × columns with a cell value | `table` |
| `tiles` | Counts and sums over the filter | `card`, `table` |
| `colour` | CEL value and a map to theme colours | All |
| `layers` | Parts on or off | `rack`, `graph`, `tree` |
| `label` | Field, width, cut (`end`, `middle`) | `rack`, `graph`, `tree` |
| `fields`, `sections`, `fold` | Field order, sections, fold of rarely filled fields | `form` |
| `gap(profile)` | Show only the gap to a profile | `form` |
| `print` | Paper size, orientation, page break field | All |
| `style` | Checked style on named parts (see below) | All |
| `slot` | Slot code for a named part. Optional component. | All |

Style on named parts uses only theme tokens and an allow list:

| Allowed | Refused | Locked parts |
|---|---|---|
| colour, background, font size and weight, gap, order, flex direction, `display` on parts that may hide | `url()`, `@import`, `@font-face`, `content`, `position: fixed`, selectors other than named parts | conflict marks, findings, compare marks, change markers |

## Context

- A screen reads one context: `main`, `branch:<id>` or `changeset:<id>`, with an optional `as_of`.
- The context is in the URL of the screen. A link carries the screen and the context.
- An edit goes to the space that owns the fact, on the branch of the context in that space. In context `main`, the UI first asks the person to open a branch.
- A person without `branch.write` in the owning space sees the cell as read only, with the owner team.
- Each space checks read access at read time. A column of a space that the person cannot read shows "no access".

## Sharing

- `reach: me` is the default. Only the owner sees the screen.
- `screens.share` copies the screen as the default of a team, with `reach: team`. Each member gets a personal copy and can change it. Copies never join.
- One button resets a screen to the team default.
- The atlas counts screen opens per day with a floor of 3. It never records who opened a screen.

## Saved queries

A saved query is a named query declaration. It changes no data, so it never joins.

```yaml
query: ansible-hosts
reach: team                  # me | team
team: platform
of: cfg:config/host@1
where: "self.state in ['provisioning', 'active', 'maintenance']"
fields: [host.fqdn, host.role, host.os-image, "ref(self, 'host.device').device.rack"]
sort: [host.fqdn]
```

- A team query belongs to a team. Members with role `editor` or higher in the space change it.
- Each change makes a new revision. A client can pin `name@revision`.
- `queries.run` runs a saved query in a context. The Ansible inventory reads a team query. See [integrations](/bembel/design/integrations/).

## Slot

:::note[Optional component]
View types reserve their named parts as slots, with the official drawing in each slot. Personal slot code needs the sandbox below.
:::

A slot replaces the drawing of one named part of a view type for one person. The view type still does layout, selection, compare, commands and print.

```yaml
slot: rack.device-face@1
in:
  record: device          # read only, the words that the screen uses
  box: {x, y, w, h}       # rectangle of the part
  state: [added, moved, selected, conflict]
  tokens: theme colours and sizes
out: SVG fragment inside the box
limits: {time_per_call: 2ms, time_per_frame: 50ms, memory: 16MiB}
```

| Contract rule | How the UI enforces it |
|---|---|
| Sandbox | The code runs in a Web Worker inside an `<iframe sandbox="allow-scripts">` without `allow-same-origin`. |
| No network | The iframe document has `Content-Security-Policy: default-src 'none'; script-src 'self'`. No `fetch`, no WebSocket, no images from outside. |
| Read only | The code gets a frozen copy of the `in` data through `postMessage`. It has no contract client and no token. |
| Time limit | The host ends a call after the time limit and draws the official part. |
| Safe output | The host parses the SVG and keeps only an allow list of elements and attributes. No scripts, no links, no external references. |
| Versioned | The slot name has a version. A new version of the contract does not break old slot code until the old version ends. |

- Slot code is personal. To share it, an admin reviews the code and marks it shared.
- Slot code is stored with the screen of its owner.

## Tables

```sql
CREATE TABLE screen (
  id          uuid PRIMARY KEY,
  owner       uuid NOT NULL,            -- person, or team for a team default
  owner_kind  text NOT NULL CHECK (owner_kind IN ('person', 'team')),
  name        text NOT NULL,
  body        jsonb NOT NULL,
  revision    integer NOT NULL DEFAULT 1,
  copied_from uuid,
  UNIQUE (owner, name)
);

CREATE TABLE saved_query (
  id          uuid NOT NULL,            -- stable across revisions
  owner       uuid NOT NULL,            -- person or team
  owner_kind  text NOT NULL CHECK (owner_kind IN ('person', 'team')),
  space       smallint NOT NULL,
  name        text NOT NULL,
  revision    integer NOT NULL,
  body        jsonb NOT NULL,
  PRIMARY KEY (space, owner, name, revision)
);

CREATE TABLE slot_code (
  id          uuid PRIMARY KEY,
  owner       uuid NOT NULL,
  slot        text NOT NULL,            -- rack.device-face@1
  code        text NOT NULL CHECK (length(code) <= 65536),
  shared      boolean NOT NULL DEFAULT false,
  reviewed_by uuid
);
```
