---
title: Glossary
description: One word for each concept of the Bembel design, with the words not to use.
sidebar:
  order: 16
---

Each term has one meaning in the design, the code, the contract and the UI. The column "Do not say" lists words that people use for the same concept. Do not use them.

## Engine and layers

| Term | Meaning | Do not say |
|---|---|---|
| engine | The code that runs all spaces: the grammar, the packs, branch and join, rules, view types, the contract. One release for all spaces. | core app |
| grammar | The layer in code: identity, relations, field types, the rule language, branch and join, view types, primitives. Engineers own it. | meta model |
| primitive | A grammar concept that the join, the rules and the view types trust. There are seven: tree, graph, pool, membership, life cycle, schedule, intended-and-observed. | building block |
| pack | Code that specialises a primitive for one domain, for example CIDR arithmetic for a pool. | plugin, module |
| pool | A thing, or a named pool of a thing (`thing#name`), whose domain the engine gives out in spans. | allocator |
| span | A part of a pool domain, held by one thing or by one hold. Spans in one pool never overlap. | slice, chunk |
| words | The layer of data that defines what records can hold: kinds, aspects, fields, lists, rules, profiles, templates. | schema, model, custom attributes |
| word | One item of the words layer. It has a full name `team/name`, a release, an owner team, a description and a life-cycle state. | attribute definition |
| data | The layer of records and their values. | content |
| screens | The layer of personal declarations that show data. | dashboards, views |
| slot | A place inside a view type where sandboxed code draws for one person. Later. | plugin, custom component |
| layer | One of grammar, words, data, screens, plus the slot. | tier |
| door | One of the five change doors: screen, slot, word, data, request. | channel, entry point |
| client | A program that calls the contract: the web UI, the CLI, MCP clients, the inventory plugin, the Ohai plugin, the puller. | client door |
| request | A wish for new grammar code, sent to the engineers with its case. The fifth change door. | ticket, feature request |
| declaration | A small typed document that the engine runs: a word, a screen, a saved query, an export target. | config, spec |
| named part | A part of a view type that a setting, a style or a slot can address, for example `rack.hold`. | layer |
| worker | A background job in each server process, for example the export builder or the reaper. | daemon, cron job |
| reaper | The worker that expires holds, closes idle agent branches and deletes rows after their retention. | cleaner, garbage collector |

## Spaces and things

| Term | Meaning | Do not say |
|---|---|---|
| instance | One deployment of Bembel: one server set and one database. | installation, site |
| landscape | All spaces of one instance, with the registry, the teams and the landscape words. | workspace, tenant |
| space | A store of records with its own words, rules, access, one main, its branches and one join. One owner team. | project, tenant, namespace |
| native space | A space whose records have their home in Bembel. | internal space |
| foreign space | A space whose records have their home in a tool. An adapter gives it published words and events. Later. | external space, mirror |
| system space | The space `landscape` that every instance has. It holds the landscape words. Its owner team is the admin team from bootstrap. | — |
| thing | Something with one id in the landscape: a server, a prefix, a person, an IT service. | object, entity, item |
| proposed thing | A thing that a branch created and no join made active yet. A closed branch sets it to `discarded`. | draft thing |
| registry | The thin index of all things: id, kind, keys, home. It holds no facts. | CMDB, catalog |
| home | The space where the life of a thing starts. It gives the id. | owner space, master |
| record | The values that one space holds about one thing. The record in the home is the home record. | object, row, entry |
| facet | A record about a thing in a space that is not its home. | extension, overlay |
| key | A field value that identifies a thing in the landscape, for example a serial number. | natural id |
| thing merge | A reviewed command that declares two things to be one thing. Later. | dedupe |
| front door | The published words of a space. Other spaces refer only to these words. | public API, interface |
| reference | A field that holds the id of a thing in another space. It points from the space that uses a fact to the space that owns it. | link, foreign key |
| backlink | The reverse view of a reference. Computed, read only. | reverse link |
| team | A group of people with a short handle. It maps to one group of the OIDC provider. Teams own spaces and words. | group (in Bembel text), department |

## Words

| Term | Meaning | Do not say |
|---|---|---|
| kind | A word that defines a type of thing, for example `physical/device`. | type, class |
| aspect | A word that groups fields and rules, and applies to one or more kinds. The usual unit of growth. | mixin, attribute group |
| field | A word part: one named value of an aspect or a kind, with a field type. | attribute, property, column |
| field type | A type in the grammar, for example `string`, `ref`, `cidr`. | data type |
| list | A word that holds an ordered set of allowed values for `enum` and `set` fields. | picklist, choice list |
| rule | A word with a CEL expression and a level: info, warning or stop. | constraint, validation, policy |
| profile | A word that names a set of rules for a purpose, for example `ready-to-provision`. | checklist |
| template | A word that gives default values and child records for a new record. | blueprint, preset |
| release | The integer version of a word. It goes up only with a breaking change. | major version |
| revision | A counter of additive changes inside one release. | minor version |
| words version | A counter per space. It goes up with each join that changes words in main. | schema version |
| reach | How far a screen or a saved query goes: `me` or `team`. | scope, visibility |
| pin | A fixed version that a consumer names: a word release (`@release`), a query revision (`@revision`) or an export build. | lock, freeze |
| translation | The steps that move data from one release of a word to the next. Later. | migration |
| crosswalk | A translation step `move-field` that moves a field into another word of the same space. Later. | mapping, alias |
| fill rate | The share of applicable records that have a value for a field. | usage |

## Values

| Term | Meaning | Do not say |
|---|---|---|
| intended value | A value that people decide and change through commands. | desired state, config |
| observed value | A value that a source reports, with the source and an "as of" time. | actual, discovered, status |
| observation | One report of observed values from one source. | scan result |
| drift | A difference between an intended value and an observed value. | deviation |
| sketch | A record that is not complete yet. It can hold estimates. | placeholder, draft record |
| estimate | A value marked as not final. | guess |
| secret reference | A URI that names a secret in a secret store. Bembel never stores secret values. | password field, credential |
| sensitive field | A field that the engine never sends to an agent (chat or MCP), a log or an export. Search does not index it. | private field |

## Change

| Term | Meaning | Do not say |
|---|---|---|
| main | The branch of a space that holds the joined state. | trunk, master, production |
| branch | A line of change in one space, with a history. Its changes are in use on it at once. | draft, sandbox, fork |
| overlay | The rows of a branch that differ from main. | diff |
| base | The main value of a field when a branch first changes it. The join uses it as the common ancestor. | ancestor |
| command | A typed change on a branch, for example `record.update`. | write, mutation, action |
| event | An immutable fact in the event log, made by a command or a join. | change record, message |
| event log | The append-only list of events of one space. | journal, history table |
| seq | The gap-free number of an event in its space. A restore leaves one gap. | revision (for events) |
| feed | The events that a client reads with a cursor: the event log of a space through `events.list`. | change feed (in code), bus |
| context | What a read sees: main, a branch or a change set, and an optional "as of" time. | view, environment |
| as of | A past time at which a read sees the state. | snapshot, time travel |
| join | The step that brings a branch into main after a review. | merge, publish, commit |
| forecast | A dry run of the join steps. Its hash covers the result; its read set lists what it read. | preview (for joins) |
| read set | The `seq` of each record, word, pack row and gate input that a forecast read. | — |
| conflict | A field or a record that both sides changed in a way the join cannot combine. | clash |
| review | The decision of an owner on a forecast: approve or reject. | approval flow |
| evidence | A file or a link attached to a branch for the review, for example a check-mode diff. | attachment |
| change set | One id and one branch in each space that a change touches. | transaction |
| join policy | The space setting that says who approves: `owner` or `four-eyes`. | approval rule |
| direct-main policy | The space setting that lets named services run commands on main for named kinds. | bypass |
| outbox | The rows that a transaction writes for the workers, for example to start an export build. | queue, bus |
| hold | A span of a pool on main that an open branch or a change set takes. | claim, lock, reservation |
| gate | A check at a join: a profile; later an order between spaces or a check across spaces. | guard, precondition |
| finding | The result of a rule that does not pass, with a level. | violation, error, alert |
| task | A finding that persists, with an owner team and a state. | todo, issue |

## Rules and screens

| Term | Meaning | Do not say |
|---|---|---|
| CEL | The Common Expression Language. Bembel uses it for rules, filters and computed fields. | expression language (alone) |
| level | The weight of a rule and of its findings: `info`, `warning`, `stop`. | severity |
| screen | A personal declaration: a layout of panels. It stores no data. | page, dashboard |
| panel | One view type with its settings in a screen. | widget, tile |
| view type | Code that shows data in one way: table, form, card, tree, rack, graph. | component, chart type |
| setting | A value that a view type understands: filter, columns, colour rule. | option, config |
| saved query | A named query declaration with a reach and revisions. Consumers pin a revision. | saved filter, report |
| built-in page | A page of the UI in code, for example the Desk or the record page. It is not a screen; a person can save it as one. | — |
| rule snapshot | The in-memory records that one rule run reads through relation functions. | cache |
| impact set | The records whose findings a change can alter: the changed records and the records whose rules read them. | — |

## Contract and access

| Term | Meaning | Do not say |
|---|---|---|
| contract | The public interface of the engine: queries, commands, events, words, branches and joins. | API (for the whole), backend |
| operation | One entry of the operation registry, for example `records.query`. | endpoint, route |
| operation registry | The one description in code from which the REST API, OpenAPI, MCP tools, CLI commands and the UI client come. | spec file |
| call | One HTTP request to the contract. | request (for HTTP) |
| subject | Who holds rights: a person, a team, a service or an agent. | principal, user (for all) |
| person | A human who logs in through OIDC. | user, account |
| service | A non-human subject with a service token, for example a puller. | robot, technical user |
| record-bound token | A service token for one record, for example the node token of a host. | node key |
| agent | A program that acts for one person, with its own identity, for example an external AI agent or the chat. | bot, assistant |
| actor | The subject that makes a call. | caller |
| acts for | The person for whom an agent acts. | on behalf of, impersonates |
| role | A named set of permissions: viewer, editor, owner, admin, and the service roles. | group, profile (for access) |
| permission | One right, for example `join.approve`. | privilege, capability |
| grant | A row that gives a subject a role in one space or in the landscape. | binding, assignment |
| scope | A limit on a token: the permissions that the token can use. | token role |
| credential | A named outbound secret in the configuration, with its allowed hosts and spaces. Declarations name it. | secret (in declarations) |
| origin | The client or tool that made a change: `ui`, `cli`, `mcp`, `chat`, `adapter:<name>`. | source (for changes) |
| source | The tool that reports an observed value. | origin (for observations) |
| audit log | The append-only list of acts and denies. | access log |

## Integration and meta

| Term | Meaning | Do not say |
|---|---|---|
| adapter | Code that the workers run for one tool. It makes the tool a foreign space, or it acts in the tool at a join. Later. | connector, integration, sync job |
| adapter level | How deep a tool takes part: L0 link, L1 read, L2 sync, L3 embed, L4 take part, L5 hand over. | level (alone), integration depth |
| field map | The list of tool fields with their word, their home and their direction. | mapping table |
| export target | A declared destination of an export: a DNS server, a DHCP server, a git repository. | sink |
| bundle | A signed set of files for one export target. | package, artifact |
| puller | The program on a DNS or DHCP server that pulls, checks, installs and reports a bundle. It uses a token of a service with the role `puller`. | export agent |
| atlas | The read-only meta views over the history. Later. | dashboard, analytics |
| projector | The worker that reads the event logs of all spaces and fills the `meta_*` tables. Later. | indexer |
| signal | A rule over the atlas projection that proposes a step to an owner. Later. | alert, recommendation |
| count floor | The lowest number of distinct persons behind a count that the atlas shows. A lower count shows as "fewer than 3". | threshold |
