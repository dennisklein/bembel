---
title: Screens
description: Screens as personal declarations, view types and their settings, built-in pages, context, accessibility, saved queries, and the slot contract.
sidebar:
  order: 7
---

A screen is a personal declaration: a layout of panels. A panel is one view type with its settings. A screen stores no data, so it never joins.

## Screen declaration

```yaml
screen: row-b-readiness
title: Row B readiness
reach: me                      # me | team
from: scr_01JF52…              # optional: the screen this one copies
context: changeset:cs_01JF4A…  # default context; the person can switch it
params:
  row: {type: string}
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
    where: "ref(self, 'rack.row').row.name == params.row"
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
- A screen that names a word of another space reads it through the published words of that space.
- The UI never builds CEL text from input. Input goes into `params`, which the server binds as the CEL variable `params`.

## View types

View types are code in the grammar. The base set ships with the engine. The Physical pack adds `rack` and `graph`.

| View type | Set | Shows | Named parts | Commands it can send |
|---|---|---|---|---|
| `table` | Base | Records as rows; sort, filter. Group, pivot and sums are Later. | — | `record.update` (cell edit), `record.set-state` |
| `form` | Base | One record: sections, fold, profile gap | — | `record.update`, `record.adopt`, `conflict.resolve` |
| `card` | Base | One record: title field, kind, state, home space, keys, finding counts, last change | — | — |
| `tree` | Base | A tree primitive: expand, counts per node | — | `record.update` of the parent field (move) |
| `rack` | Physical pack | Racks side by side in `sort` order; front, rear or both faces; holds, sketches, 0U strips | `rack.frame`, `rack.unit-scale`, `rack.device-face`, `rack.sketch`, `rack.hold`, `rack.free`, `rack.zero-u` | `pool.release` and `pool.allocate` with `strategy: exact` and `expect_seq`, in one batch per move |
| `graph` | Physical pack | Nodes and edges, for example ports and cables, with an edge table | — | `edge.connect`, `edge.disconnect` |

Each part of a view type that takes room is a named part. A setting, a style or a slot can address it. Each label has a field, a width and a way to cut.

- In a branch or change set context, named parts carry the marks `added`, `moved`, `changed`, `removed`, `conflict` against main. `changed` marks a changed record that did not move.
- Holds of other branches and change sets count as taken; holds of the context count as free.
- A full-depth device shows on both faces.

## Settings

| Setting | Meaning | View types |
|---|---|---|
| `of` | Kind, or `selection(panel)` | All |
| `where` | CEL filter | All |
| `params` | Screen parameters, shown as inputs | All |
| `links` | Pass the selection of one panel to a parameter or to another panel | Screen |
| `columns`, `sort` | Fields and computed columns, order | `table` |
| `group`, `pivot` | Group rows; rows × columns with a cell value. Later. | `table` |
| `tiles` | Counts and sums over the filter. Later. | `card`, `table` |
| `colour` | CEL value and a map to theme colours | All |
| `hide` | Named parts to hide | `rack`, `graph`, `tree` |
| `label` | Field, width, cut (`end`, `middle`) | `rack`, `graph`, `tree` |
| `fields`, `sections`, `fold` | Field order, sections, fold of rarely filled fields | `form` |
| `gap(profile)` | Show only the gap to a profile | `form` |
| `print` | Paper size, orientation, page break field | All |
| `style` | Checked style on named parts (see below) | All |
| `slot` | Slot code for a named part. Later. | All |

`declarations.check` checks a screen. A screen without `space` is checked panel by panel, in the space of each `of`.

Style on named parts uses only theme tokens and an allow list:

| Allowed | Refused | Locked parts |
|---|---|---|
| colour and background as one token pair, font size at least the base size, font weight, gap, order, flex direction, `hide` | `url()`, `@import`, `@font-face`, `content`, `position: fixed`, selectors other than named parts | conflict marks, findings, compare marks, change markers, focus ring, context bar |

Theme tokens: `ok`, `info`, `warning`, `stop`, `muted`, `accent`, `added`, `changed`, `removed`, `conflict`. Each token is a foreground and background pair with an icon and a text, for example "Warning". Each pair meets 4.5:1 for text and 3:1 for marks in the light, dark and high-contrast themes.

`colour` maps only to tokens. The view also shows the icon and puts the text into the accessible name. Colour is never the only sign.

## Context

- A screen reads one context: `main`, `branch:<id>` or `changeset:<id>`, with an optional `as_of`. The context is in the URL. A context bar always shows it, with a Switch control.
- With `as_of`, all edit controls are off.
- In `main`, the first edit opens the dialog "Open a branch in &lt;space&gt;". A screen with fields of more than one space offers "Open a change set" instead.
- In `branch:<id>`, a field of another space is read only, with the hint "Owned by &lt;space&gt;. Open a change set to edit." The action calls `change-sets.create` with `branches: [<id>]`.
- In `changeset:<id>`, an edit in a space without a branch asks to confirm, then calls `change-sets.add-space`.
- A person without `branch.write` in the owning space sees the cell as read only, with the owner team. A column of a space that the person cannot read shows "no access"; the record answer lists it in `denied`.
- A default context that is joined, closed or stopped opens as `main` with a notice.

## Sharing

- `reach: me` is the default. Only the owner sees the screen.
- `screens.share` copies the screen as the default of a team, with `reach: team`. A member gets a personal copy at the first change, with `copied_from` and `copied_revision`. Reset deletes the copy; copies never join.

## Saved queries

A saved query is a named query declaration. It changes no data, so it never joins.

```yaml
query: ansible-hosts
reach: team                  # me | team
team: infra
of: cfg:config/host@1
where: "self.state in ['provisioning', 'active', 'maintenance']"
fields: [host.fqdn, host.role, host.os-image, "ref(self, 'host.device').device.rack"]
vars: {bembel_role: host.role, bembel_primary_address: host.primary-address}
sort: [host.fqdn]
```

- A team query belongs to a team. Members with role `editor` or higher in the space change it. Agents never change team queries.
- Each change makes a new revision. Consumers pin it: the Ansible inventory and export targets name `name@revision` and refuse an unpinned name. A change takes effect for a consumer only when the consumer moves its pin.
- `vars` maps `bembel_<name>` to a field path or a CEL expression. The [Ansible inventory](/bembel/design/integrations/) uses it.
- `queries.run` runs a saved query in a context, with `params`.

## Built-in pages

Built-in pages are code in `ui/`. They use the view types and only the public contract. They are not screens; a person can save one as a screen.

| Route | Shows | Operations |
|---|---|---|
| `/` | Desk: reviews and tasks that wait for me, my branches, spaces, search | `tasks.list`, `branches.list`, `spaces.list` |
| `/search?q=` | Search hits | `search.run` |
| `/find?key=<name>:<value>` | The record of a landscape key, for example a scanned serial | `things.lookup` |
| `/spaces/{space}` | Kinds with counts, open branches, findings | `spaces.get`, `words.list`, `branches.list`, `findings.list` |
| `/spaces/{space}/kinds/{team}/{name}` | The default table of a kind | `records.query` |
| `/things/{ulid}` | Home record, facets, observed values, history, backlinks, profile gap. History and backlinks show names: of branches, of the person and its agents, of records. | `things.get`, `records.get`, `observations.list`, `records.history`, `records.backlinks`, `records.profile-gap`, `records.query`, `branches.list`, `agents.list` |
| `/spaces/{space}/branches/{branch}` | Tabs Changes, Findings, Evidence, Review | `branches.diff`, `branches.forecast`, `commands.submit`, `branches.approve`, `branches.join` |
| `/change-sets/{cs}` | Branches, holds, state | `change-sets.get`, `holds.list` |
| `/spaces/{space}/words` | Words with use counts | `words.list`, `words.use` |
| `/screens/{name}` | A screen | `screens.get` |
| `/me` | Handle, teams, tokens, agents | `me.get`, `tokens.list`, `agents.list` |
| `/admin/…` | Teams, spaces, grants, exports | The admin operations |

- Each route accepts `?context=` and `?as_of=`. A route without a space reads the branch of `?context=branch:<id>` with `branches.get-by-id`. Screen parameters use `?p.<name>=`.
- The Review tab shows forecast counts, conflicts with Take ours, Take theirs and Set value, new warnings with one checkbox each, gates, evidence, then Approve and Join. Both send the forecast hash.
- Each kind has a generated default table (key fields with a fill rate above 0, title field, state, then the 6 fields with the highest fill rate) and a generated form (one section per kind and aspect; fields with a fill rate under 10 % fold). "Save as screen" makes a personal copy.
- A person with no readable space sees "No access yet", with their handle and teams, the text "Ask the owner team of a space for the role viewer." and the link `ui.help_url`.
- A landscape with no native space shows the first admin three steps: `teams.create`, `spaces.create` with `packs`, `grants.create`.
- An asset label holds a QR code of `https://bembel.example.org/things/<ulid>`. Label print, camera scan and offline use are Later.

## Accessibility

The UI meets WCAG 2.2 level AA. This covers EN 301 549.

| View type | Keyboard model |
|---|---|
| `table` | ARIA grid. Arrow keys move; Enter or F2 edits; Esc cancels; Enter sends one `record.update`. Headers are buttons with `aria-sort`. |
| `form` | Native inputs with labels. An error summary links each `errors[]` pointer to its field. A `ref` field is an ARIA combobox: it searches the records of the target kind with `search.run`; arrow keys choose, Enter takes, Esc closes. A pasted thing id works too. |
| `card` | An `article` with a heading. |
| `tree` | ARIA tree view. "Move to…" (key M) opens a parent picker. |
| `rack` | A list of units (U number, front, rear); each device is focusable. "Place…" and "Move…" dialogs send `pool.allocate` with `strategy: exact`. A switch shows the rack as a table. |
| `graph` | A table of edges: end a, end b, fields. The drawing is an extra. |

- Each drag has a single-pointer and a keyboard alternative.
- The focus ring is always visible; sticky bars never hide it. Targets are at least 24 × 24 CSS px.
- Command results, new findings and updates go to one `aria-live=polite` region. A new `stop` finding uses `role=alert`. Updates never move the focus.
- The page title is the screen title plus the context. A dialog warns 2 minutes before the idle session ends.
- The UI follows `prefers-color-scheme`, `prefers-reduced-motion` and `forced-colors`. The footer links `ui.accessibility_statement_url` and `ui.feedback_url`.
- Below 640 CSS px a `split` shows as tabs. A table scrolls in its own region with the key column fixed.
- On a small screen `rack` shows one face with a Front and Rear switch; `graph` shows its edge table. Text works at 200 % zoom.

## Slot

:::note[Later]
View types reserve their named parts as slots, with the official drawing in each slot. Personal slot code needs the sandbox below.
:::

A slot replaces the drawing of one named part of a view type for one person. The view type still does layout, selection, compare, commands and print.

```yaml
slot: rack.device-face@1
in:
  record: device          # read only, the words that the screen uses
  box: {x, y, w, h}       # rectangle of the part
  state: [added, moved, changed, selected, conflict]
  tokens: theme colours and sizes
out: SVG fragment inside the box
limits: {time_per_call: 2ms, time_per_frame: 50ms, memory: 16MiB}
```

| Contract rule | How the UI enforces it |
|---|---|
| Sandbox | The code runs in a Web Worker from a `blob:` URL, inside an `<iframe sandbox="allow-scripts">` without `allow-same-origin`. The sandbox page comes from its own origin `slot.origin`; the UI CSP adds `frame-src <slot.origin>`. |
| No network | The sandbox page has `Content-Security-Policy: default-src 'none'; script-src 'self'; worker-src blob:`. Slot code reaches it only as text through `postMessage`. The app origin never serves slot code as JavaScript. |
| Read only | The code gets a frozen copy of the `in` data through `postMessage`. It has no contract client and no token. |
| Time limit | The host ends a call after the time limit and draws the official part. |
| Safe output | The host parses the SVG and keeps only an allow list of elements and attributes. No scripts, no links, no external references. |
| Accessibility | The host keeps the accessible name, the focus and the keyboard model of the part. Slot output is `aria-hidden=true`. |

- Slot code is personal and is stored with the screen of its owner. To share it, an admin reviews the code and marks it shared.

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
  copied_revision integer,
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
