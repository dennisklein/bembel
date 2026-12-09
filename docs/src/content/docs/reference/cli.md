---
title: CLI
description: All commands and flags of the bembel binary, with the exit codes.
sidebar:
  order: 2
tableOfContents:
  maxHeadingLevel: 2
---

<!-- This page is generated from the command tree. Run `mise run docs:gen` after a change. -->

The binary `bembel` holds the server, the migrations, the helpers of the operator and a client for each operation of the [API](/bembel/reference/api/). The [contract](/bembel/design/contract/#cli) gives the rules of the CLI. Use [`bembel login`](#bembel-login) or a token to call the API.

## Commands

| Command | Purpose |
|---|---|
| [`bembel server`](#bembel-server) | Run the server. |
| [`bembel migrate`](#bembel-migrate) | Apply or list the database migrations. |
| [`bembel login`](#bembel-login) | Open a CLI session with the device grant. |
| [`bembel puller`](#bembel-puller) | Run the puller daemon on a DNS or DHCP server. |
| [`bembel config`](#bembel-config) | Check the configuration. |
| [`bembel admin`](#bembel-admin) | Jobs of the operator: bootstrap, check, restore-finish. |
| [`bembel lint`](#bembel-lint) | Check files of other tools against Bembel rules. |
| [`bembel import`](#bembel-import) | Import data of another tool as commands on a branch. |
| [`bembel records`](#bembel-records) | Read and query the records of a space. |
| [`bembel things`](#bembel-things) | Find things in the registry of the landscape. |
| [`bembel search`](#bembel-search) | Search the records of the readable spaces. |
| [`bembel findings`](#bembel-findings) | List the rule findings of a space or a branch. |
| [`bembel tasks`](#bembel-tasks) | List and close the tasks of a space. |
| [`bembel commands`](#bembel-commands) | Run batches of commands on a branch. |
| [`bembel events`](#bembel-events) | Read the change feed of a space. |
| [`bembel words`](#bembel-words) | Read and find the words of a space. |
| [`bembel declarations`](#bembel-declarations) | Check word declarations before you record them. |
| [`bembel branches`](#bembel-branches) | Open, review and join branches. |
| [`bembel change-sets`](#bembel-change-sets) | Open and stop change sets that span spaces. |
| [`bembel holds`](#bembel-holds) | Hold spans of a pool for a change set. |
| [`bembel screens`](#bembel-screens) | Save, read and share screens. |
| [`bembel queries`](#bembel-queries) | Save and run team queries. |
| [`bembel requests`](#bembel-requests) | Send requests to the engineers and track them. |
| [`bembel observations`](#bembel-observations) | Report and read observed values. |
| [`bembel drift`](#bembel-drift) | List the fields whose observed value differs from the intended value. |
| [`bembel inventory`](#bembel-inventory) | Read inventory data for Ansible and for Chef or Cinc. |
| [`bembel exports`](#bembel-exports) | Manage export targets and sync a git export into a work tree. |
| [`bembel imports`](#bembel-imports) | Import command files into new branches. |
| [`bembel webhooks`](#bembel-webhooks) | Send the events of spaces to receivers, and read the deliveries. |
| [`bembel operations`](#bembel-operations) | Read the state of long-running operations. |
| [`bembel openapi`](#bembel-openapi) | Read the OpenAPI document of the contract. |
| [`bembel me`](#bembel-me) | Read the actor of the call and its permissions. |
| [`bembel teams`](#bembel-teams) | List and create teams. |
| [`bembel grants`](#bembel-grants) | Give roles to subjects and take them back. |
| [`bembel services`](#bembel-services) | Create service subjects for adapters, plugins and pipelines. |
| [`bembel agents`](#bembel-agents) | Create, list and disable agents that act for a person. |
| [`bembel tokens`](#bembel-tokens) | Create, rotate and revoke tokens. |
| [`bembel subjects`](#bembel-subjects) | Pseudonymise persons. |
| [`bembel audit`](#bembel-audit) | Read the audit log. |
| [`bembel spaces`](#bembel-spaces) | List, create and change spaces. |

## Exit codes

| Code | Meaning |
|---|---|
| `0` | The command worked. |
| `1` | Any other failure. |
| `2` | Usage error: a bad flag, a bad configuration or a bad file. |
| `3` | The server answers `401`. |
| `4` | The server answers `403`. |
| `5` | The server answers `404`. |
| `6` | The server answers `409`. |

## Common flags

Each verb of an API group has these flags. Flags of a verb go over the body of `--json` or `--file`.

| Flag | Meaning |
|---|---|
| `--json <JSON>` | The full request body as JSON text. Flags go over it. |
| `--file <PATH>` | A file with the full request body (JSON). Flags go over it. |
| `-o, --output <FORM>` | The output form. Default: table on a terminal, else json. Values: `table`, `json`, `yaml`. |
| `--url <URL>` | The base URL of the server, for example https://bembel.example.org. Environment: `BEMBEL_URL`. |
| `--token <TOKEN>` | A bmb_* token. Environment: `BEMBEL_TOKEN`. |

## bembel server

Run the server.

```text
bembel server [OPTIONS]
```

| Flag | Meaning |
|---|---|
| `--config <CONFIG>` | The configuration file. Environment variables `BEMBEL_*` go over it. Environment: `BEMBEL_CONFIG`. |

## bembel migrate

Apply or list the database migrations.

```text
bembel migrate [OPTIONS] <COMMAND>
```

| Flag (all subcommands) | Meaning |
|---|---|
| `--config <CONFIG>` | The configuration file. Environment variables `BEMBEL_*` go over it. Environment: `BEMBEL_CONFIG`. |
| `--wait-db <DURATION>` | The wait for a database that still starts, for example `10m`. Default: `60s`. |

### bembel migrate up

Apply the pending migrations. Other pods wait on an advisory lock.

```text
bembel migrate up [OPTIONS]
```

### bembel migrate status

List the migrations and their state.

```text
bembel migrate status [OPTIONS]
```

## bembel login

Open a CLI session with the device grant.

```text
bembel login [OPTIONS]
```

| Flag | Meaning |
|---|---|
| `--url <URL>` | The base URL of the server. Environment: `BEMBEL_URL`. |

## bembel puller

Run the puller daemon on a DNS or DHCP server.

```text
bembel puller [OPTIONS] [COMMAND]
```

| Flag (all subcommands) | Meaning |
|---|---|
| `--config <CONFIG>` | The puller configuration file. Default: `/etc/bembel/puller.yaml`. Environment: `BEMBEL_PULLER_CONFIG`. |

### bembel puller rollback

Install an older release again. It stays until a newer build comes.

```text
bembel puller rollback [OPTIONS]
```

| Flag | Meaning |
|---|---|
| `--to <TO>` | The build to install. Default: the release before the current one. |

### bembel puller once

Pull one time and stop.

```text
bembel puller once
```

## bembel config

Check the configuration.

```text
bembel config [OPTIONS] <COMMAND>
```

| Flag (all subcommands) | Meaning |
|---|---|
| `--config <CONFIG>` | The configuration file. Environment variables `BEMBEL_*` go over it. Environment: `BEMBEL_CONFIG`. |

### bembel config check

Check the configuration and its secret files. Without `--offline` the check also reads the database and the OIDC issuer.

```text
bembel config check [OPTIONS]
```

| Flag | Meaning |
|---|---|
| `--offline` | Check only what needs no network. |

## bembel admin

Jobs of the operator: bootstrap, check, restore-finish.

```text
bembel admin [OPTIONS] <COMMAND>
```

| Flag (all subcommands) | Meaning |
|---|---|
| `--config <CONFIG>` | The configuration file. Environment variables `BEMBEL_*` go over it. Environment: `BEMBEL_CONFIG`. |

### bembel admin bootstrap

Create the first team and its `landscape.admin` grant.

```text
bembel admin bootstrap [OPTIONS] --team <TEAM> --oidc-group <OIDC_GROUP>
```

| Flag | Meaning |
|---|---|
| `--team <TEAM>` | The handle of the team. Required. |
| `--oidc-group <OIDC_GROUP>` | The OIDC group of the team. Required. |

### bembel admin check

Check the consistency of the stored state.

```text
bembel admin check [OPTIONS]
```

### bembel admin restore-finish

End a restore: leave a sequence gap in each space.

```text
bembel admin restore-finish [OPTIONS]
```

## bembel lint

Check files of other tools against Bembel rules.

### bembel lint ansible

Check that Ansible files set no `bembel_*` variable.

```text
bembel lint ansible <PATHS>...
```

| Flag | Meaning |
|---|---|
| `<PATHS>...` | Files or directories of an Ansible project. Required. |

## bembel import

Import data of another tool as commands on a branch.

### bembel import ona

Import an OpenNetAdmin database into `cfg` and `net`.

```text
bembel import ona [OPTIONS] --map <MAP> --tables <TABLES>
```

| Flag | Meaning |
|---|---|
| `--map <MAP>` | The map file: VRFs, blocks, zones, owner team, attributes. Required. |
| `--tables <TABLES>` | A directory with one `<table>.tsv` of `mysql --batch` for each table. A missing file counts as an empty table. Required. |
| `--cfg-space <CFG_SPACE>` | The space of the hosts. Default: `cfg`. |
| `--net-space <NET_SPACE>` | The space of the network records: VRFs, VLANs, prefixes and DNS zones. Default: `net`. |
| `--branch <BRANCH>` | The name of the import branches. Default: `import/ona-<date>`. |
| `--out <OUT>` | Write `<space>.json` into this directory and upload nothing. |
| `--url <URL>` | The base URL of the server, for example https://bembel.example.org. Environment: `BEMBEL_URL`. |
| `--token <TOKEN>` | A `bmb_*` token with `branch.write` in the spaces of the import. Environment: `BEMBEL_TOKEN`. |

### bembel import csv

Import DCIM data from CSV files: one file for each kind.

```text
bembel import csv [OPTIONS] --map <MAP> <FILES>...
```

| Flag | Meaning |
|---|---|
| `--map <MAP>` | The map file: one entry for each CSV file, with the kind and the columns. Required. |
| `--space <SPACE>` | The space of the records. Default: `phy`. |
| `--branch <BRANCH>` | The name of the import branch. Default: `import/csv-<date>`. |
| `--out <OUT>` | Write the command file here and upload nothing. |
| `--url <URL>` | The base URL of the server, for example https://bembel.example.org. Environment: `BEMBEL_URL`. |
| `--token <TOKEN>` | A `bmb_*` token with `branch.write` in the spaces of the import. Environment: `BEMBEL_TOKEN`. |
| `<FILES>...` | The CSV files. The file name selects the map entry. Required. |

## bembel records

Read and query the records of a space.

### bembel records get

Read one record in a context.

The answer holds the observed values, the computed columns of `fields`, the command ops that the actor may send in `allowed`, and in `denied` the columns that cross into a space the actor cannot read.

```text
bembel records get [OPTIONS] --space <SPACE> --thing <THING>
```

Operation `records.get`: `GET /v1/spaces/{space}/records/{thing}`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--thing <THING>` | The ULID of the thing. Required. |
| `--context <CONTEXT>` | `main` (default), `branch:<id>` or `changeset:<id>`. |
| `--as-of <AS_OF>` | RFC 3339. Works on main only. |
| `--as-of-seq <NUMBER>` | The `seq` of an earlier answer. It repeats that read exactly. |
| `--fields <VALUE>...` | Field paths and CEL expressions. Each gives a member of `fields`. Repeat the flag for each value. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel records query

Query the records of a kind in a context.

A CEL `where` filters the records. Without `sort` the page follows the ULID order and stays stable under writes. A query beyond the limits of `query` gives `query.too-costly`.

```text
bembel records query [OPTIONS] --space <SPACE>
```

Operation `records.query`: `POST /v1/spaces/{space}/records/query`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--of <OF>` | The kind: `team/name`, or a pin of a published kind of another space. |
| `--where <WHERE>` | A CEL filter over `self` and `params`. |
| `--params <JSON>` | The values of the parameters of the filter, by name. A JSON value. |
| `--fields <VALUE>...` | Field paths and CEL expressions. Each gives a member of `fields`. Repeat the flag for each value. |
| `--sort <VALUE>...` | Field paths. A leading `-` sorts down. The id ends each sort. Repeat the flag for each value. |
| `--context <CONTEXT>` | `main` (default), `branch:<id>` or `changeset:<id>`. |
| `--as-of <AS_OF>` | RFC 3339. Works on main only. |
| `--as-of-seq <NUMBER>` | The `seq` of an earlier answer. It repeats that read exactly. |
| `--count <VALUE>` | Add a total to the answer: `estimate` or `exact`. Default: no total. Values: `estimate`, `exact`. |
| `--page-size <NUMBER>` | The items on one page: 100 by default, at most 1000. |
| `--page-token <PAGE_TOKEN>` | The `next_page_token` of the page before. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

### bembel records history

List the events of a record, newest first.

```text
bembel records history [OPTIONS] --space <SPACE> --thing <THING>
```

Operation `records.history`: `GET /v1/spaces/{space}/records/{thing}/history`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--thing <THING>` | The ULID of the thing. Required. |
| `--branch <BRANCH>` | `main`, or a branch id. Default: main and the branches that the actor can read. |
| `--page-size <NUMBER>` | The items on one page: 100 by default, at most 1000. |
| `--page-token <PAGE_TOKEN>` | The `next_page_token` of the page before. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel records backlinks

List the records that refer to a thing.

Only references from readable spaces count.

```text
bembel records backlinks [OPTIONS] --space <SPACE> --thing <THING>
```

Operation `records.backlinks`: `GET /v1/spaces/{space}/records/{thing}/backlinks`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--thing <THING>` | The ULID of the thing. Required. |
| `--page-size <NUMBER>` | The items on one page: 100 by default, at most 1000. |
| `--page-token <PAGE_TOKEN>` | The `next_page_token` of the page before. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel records profile-gap

Read the gap of a record to a profile.

The missing fields and the failing rules, with their messages. A record whose `when` is false passes.

```text
bembel records profile-gap [OPTIONS] --space <SPACE> --thing <THING> --profile <PROFILE>
```

Operation `records.profile-gap`: `GET /v1/spaces/{space}/records/{thing}/profiles/{profile}`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--thing <THING>` | The ULID of the thing. Required. |
| `--profile <PROFILE>` | `team/name` of the profile. Required. |
| `--context <CONTEXT>` | `main` (default), `branch:<id>` or `changeset:<id>`. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

## bembel things

Find things in the registry of the landscape.

### bembel things get

Read the registry row of a thing.

`spaces` lists the readable spaces that hold a record of the thing on main: the home first, then the spaces of its facets.

```text
bembel things get [OPTIONS] --thing <THING>
```

Operation `things.get`: `GET /v1/things/{thing}`.

| Flag | Meaning |
|---|---|
| `--thing <THING>` | The ULID of the thing. Required. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel things lookup

Find things by a landscape key.

The key is `<name>:<value>`, for example a serial number.

```text
bembel things lookup [OPTIONS] --key <KEY>
```

Operation `things.lookup`: `GET /v1/things`.

| Flag | Meaning |
|---|---|
| `--key <KEY>` | `<name>:<value>` of a landscape key, for example `serial:CZ2D1A0B7`. Required. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

## bembel search

Search the records of the readable spaces.

### bembel search run

Search the records of main in readable spaces.

The text matches values, ids and keys. Sensitive fields are not searched.

```text
bembel search run [OPTIONS] --q <Q>
```

Operation `search.run`: `GET /v1/search`.

| Flag | Meaning |
|---|---|
| `--q <Q>` | The text to find, 1 to 256 characters. Required. |
| `--spaces <SPACES>` | Space names, separated by commas. Default: all readable spaces. |
| `--page-size <NUMBER>` | The items on one page: 100 by default, at most 1000. |
| `--page-token <PAGE_TOKEN>` | The `next_page_token` of the page before. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

## bembel findings

List the rule findings of a space or a branch.

### bembel findings list

List the findings of a space or a branch.

The findings of the rules, by thing and rule. A branch sees its own findings for the records that its commands checked, else those of main.

```text
bembel findings list [OPTIONS] --space <SPACE>
```

Operation `findings.list`: `GET /v1/spaces/{space}/findings`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--branch <BRANCH>` | `main`, or a branch id. Default `main`. A branch sees its own findings for the records that it checked, else those of main. |
| `--level <VALUE>` | Only findings at this level. Values: `info`, `warning`, `stop`. |
| `--thing <THING>` | Only findings of this thing. |
| `--page-size <NUMBER>` | The items on one page: 100 by default, at most 1000. |
| `--page-token <PAGE_TOKEN>` | The `next_page_token` of the page before. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

## bembel tasks

List and close the tasks of a space.

### bembel tasks list

List the tasks of a space.

```text
bembel tasks list [OPTIONS] --space <SPACE>
```

Operation `tasks.list`: `GET /v1/spaces/{space}/tasks`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--state <VALUE>` | Only tasks in this state. Values: `open`, `done`, `dismissed`. |
| `--team <TEAM>` | Only tasks of the team with this handle. |
| `--page-size <NUMBER>` | The items on one page: 100 by default, at most 1000. |
| `--page-token <PAGE_TOKEN>` | The `next_page_token` of the page before. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel tasks close

Close a task as done or dismissed.

```text
bembel tasks close [OPTIONS] --space <SPACE> --task <TASK>
```

Operation `tasks.close`: `POST /v1/spaces/{space}/tasks/{task}/close`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--task <TASK>` | The id of the task. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--state <VALUE>` | `done` or `dismissed`. Values: `open`, `done`, `dismissed`. |
| `--note <NOTE>` | A note on the close. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

## bembel commands

Run batches of commands on a branch.

### bembel commands submit

Run a batch of commands on a branch.

All commands commit, or none. The answer holds the events and the findings that the batch adds or clears.

```text
bembel commands submit [OPTIONS] --space <SPACE> --branch <BRANCH>
```

Operation `commands.submit`: `POST /v1/spaces/{space}/branches/{branch}/commands`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--branch <BRANCH>` | `main`, or a branch id. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--commands <VALUE>...` | The commands: 1 to 500. `$n` refers to the thing that an earlier command with the index `n` (from 0) creates. One JSON value for each flag. |
| `--dry-run [<BOOL>]` | True: run the batch and roll it back. Values: `true`, `false`. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

## bembel events

Read the change feed of a space.

### bembel events list

List the events of a space after a cursor.

```text
bembel events list [OPTIONS] --space <SPACE>
```

Operation `events.list`: `GET /v1/spaces/{space}/events`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--after <NUMBER>` | The `seq` of the last event that the client has. Default 0. |
| `--branch <BRANCH>` | `main`, or a branch id. Default: all branches. |
| `--types <TYPES>` | Event types, separated by commas. `record.*` names a group. |
| `--page-size <NUMBER>` | The items on one page: 100 by default, at most 1000. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

## bembel words

Read and find the words of a space.

### bembel words list

List the words of a space.

The words as a context sees them, in name order. Filter by type, state and the front door.

```text
bembel words list [OPTIONS] --space <SPACE>
```

Operation `words.list`: `GET /v1/spaces/{space}/words`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--context <CONTEXT>` | Default `main`. |
| `--type <VALUE>` | Only words of this type. Values: `kind`, `aspect`, `list`, `rule`, `profile`, `template`. |
| `--state <VALUE>` | Only words in this state. Values: `draft`, `active`, `deprecated`, `retired`. |
| `--published [<BOOL>]` | `true`: only words of the front door. `false`: only the other words. Values: `true`, `false`. |
| `--page-size <NUMBER>` | The items on one page: 100 by default, at most 1000. |
| `--page-token <PAGE_TOKEN>` | The `next_page_token` of the page before. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel words get

Get one word of a space.

The declaration with its release, revision and state. `release` gives an earlier release of main.

```text
bembel words get [OPTIONS] --space <SPACE> --team <TEAM> --name <NAME>
```

Operation `words.get`: `GET /v1/spaces/{space}/words/{team}/{name}`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--team <TEAM>` | The team part of the word name. Required. |
| `--name <NAME>` | The name part of the word name. Required. |
| `--release <NUMBER>` | A joined release of main. Default: the release of the context. |
| `--context <CONTEXT>` | Default `main`. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel words use

Get the use counts of a word in main.

Records, fill rates, the last value, and the rules and screens that use the word.

```text
bembel words use [OPTIONS] --space <SPACE> --team <TEAM> --name <NAME>
```

Operation `words.use`: `GET /v1/spaces/{space}/words/{team}/{name}/use`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--team <TEAM>` | The team part of the word name. Required. |
| `--name <NAME>` | The name part of the word name. Required. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel words schema

Get the JSON Schema of the records of a space.

JSON Schema 2020-12 with one definition per kind and list. The `ETag` is the words version and the last word `seq` of the branch; `If-None-Match` with it gives `304`.

```text
bembel words schema [OPTIONS] --space <SPACE>
```

Operation `words.schema`: `GET /v1/spaces/{space}/schema`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--context <CONTEXT>` | Default `main`. |
| `--if-none-match <IF_NONE_MATCH>` | The ETag that the client has. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel words search

Find words in front doors and readable spaces.

Matches names, descriptions, fields, labels and list values. A space that the caller cannot read gives only its published words. Each hit has the pin that another space uses.

```text
bembel words search [OPTIONS]
```

Operation `words.search`: `POST /v1/words/search`.

| Flag | Meaning |
|---|---|
| `--q <Q>` | Text to find in names, descriptions, fields, labels and list values. |
| `--spaces <VALUE>...` | Only these spaces. Default: all spaces. Repeat the flag for each value. |
| `--types <VALUE>...` | Only these word types. Default: all types. Separate values with commas. |
| `--limit <NUMBER>` | The most hits. Default 50, at most 200. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

## bembel declarations

Check word declarations before you record them.

### bembel declarations check

Check a word declaration without a write.

Checks shape, limits, references and CEL as `word.put` does. The answer lists each error with a JSON pointer and gives the static CEL cost.

```text
bembel declarations check [OPTIONS]
```

Operation `declarations.check`: `POST /v1/declarations/check`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The space whose words the declaration sees. |
| `--declaration <JSON>` | A word declaration. A JSON value. |
| `--context <CONTEXT>` | Default `main`. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

## bembel branches

Open, review and join branches.

### bembel branches create

Open a branch in a space.

A private branch is seen only by its author and the person it acts for, until a review request. An agent has at most 20 open branches.

```text
bembel branches create [OPTIONS] --space <SPACE>
```

Operation `branches.create`: `POST /v1/spaces/{space}/branches`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--name <NAME>` | `^[a-z0-9][a-z0-9._/-]{0,63}$`, unique in the space. |
| `--visibility <VALUE>` | Default `space`. Values: `space`, `private`. |
| `--change-set <CHANGE_SET>` | The change set that the branch joins. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

### bembel branches list

List the branches of a space.

```text
bembel branches list [OPTIONS] --space <SPACE>
```

Operation `branches.list`: `GET /v1/spaces/{space}/branches`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--state <VALUE>` | Only branches in this state. Values: `open`, `review`, `approved`, `joined`, `closed`. |
| `--author <VALUE>` | `me`: only the branches of the actor. Values: `me`. |
| `--page-size <NUMBER>` | The items on one page: 100 by default, at most 1000. |
| `--page-token <PAGE_TOKEN>` | The `next_page_token` of the page before. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel branches get

Get a branch.

```text
bembel branches get [OPTIONS] --space <SPACE> --branch <BRANCH>
```

Operation `branches.get`: `GET /v1/spaces/{space}/branches/{branch}`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--branch <BRANCH>` | `main`, or a branch id. Required. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel branches get-by-id

Get a branch by its id, in the space that holds it.

A branch in a space that the actor cannot read gives `404`, as an unknown id does.

```text
bembel branches get-by-id [OPTIONS] --branch <BRANCH>
```

Operation `branches.get-by-id`: `GET /v1/branches/{branch}`.

| Flag | Meaning |
|---|---|
| `--branch <BRANCH>` | The branch in the path. Required. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel branches diff

List the changed records and words of a branch.

Each item has base (main at the first touch), ours (the branch) and theirs (main now). Records come first.

```text
bembel branches diff [OPTIONS] --space <SPACE> --branch <BRANCH>
```

Operation `branches.diff`: `GET /v1/spaces/{space}/branches/{branch}/diff`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--branch <BRANCH>` | `main`, or a branch id. Required. |
| `--page-size <NUMBER>` | The items on one page: 100 by default, at most 1000. |
| `--page-token <PAGE_TOKEN>` | The `next_page_token` of the page before. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel branches evidence-add

Add a file or a link to a branch.

The media is text/plain, application/json or text/uri-list. The body has at most 1 MiB.

```text
bembel branches evidence-add [OPTIONS] --space <SPACE> --branch <BRANCH>
```

Operation `branches.evidence-add`: `POST /v1/spaces/{space}/branches/{branch}/evidence`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--branch <BRANCH>` | `main`, or a branch id. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

### bembel branches evidence-list

List the evidence of a branch.

```text
bembel branches evidence-list [OPTIONS] --space <SPACE> --branch <BRANCH>
```

Operation `branches.evidence-list`: `GET /v1/spaces/{space}/branches/{branch}/evidence`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--branch <BRANCH>` | `main`, or a branch id. Required. |
| `--page-size <NUMBER>` | The items on one page: 100 by default, at most 1000. |
| `--page-token <PAGE_TOKEN>` | The `next_page_token` of the page before. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel branches forecast

Forecast the join of a branch.

Runs the join steps without a change: merged words and records, conflicts, new and cleared findings, gates. The hash binds an approval.

```text
bembel branches forecast [OPTIONS] --space <SPACE> --branch <BRANCH>
```

Operation `branches.forecast`: `POST /v1/spaces/{space}/branches/{branch}/forecast`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--branch <BRANCH>` | `main`, or a branch id. Required. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel branches request-review

Ask for a review of a branch.

An open branch goes to review. A private branch becomes visible to the readers of the space.

```text
bembel branches request-review [OPTIONS] --space <SPACE> --branch <BRANCH>
```

Operation `branches.request-review`: `POST /v1/spaces/{space}/branches/{branch}/request-review`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--branch <BRANCH>` | `main`, or a branch id. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--note <NOTE>` | A note for the reviewers. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

### bembel branches close

Close a branch without a join.

Its proposed things are discarded and its holds are released. The author closes with join.request; others need space.admin.

```text
bembel branches close [OPTIONS] --space <SPACE> --branch <BRANCH>
```

Operation `branches.close`: `POST /v1/spaces/{space}/branches/{branch}/close`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--branch <BRANCH>` | `main`, or a branch id. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--reason <REASON>` | The reason for the close, the reject or the stop. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

### bembel branches approve

Approve the forecast of a branch.

The approval binds to the forecast hash and lists the accepted warnings. Under four-eyes the approver took no part in the branch.

```text
bembel branches approve [OPTIONS] --space <SPACE> --branch <BRANCH>
```

Operation `branches.approve`: `POST /v1/spaces/{space}/branches/{branch}/approve`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--branch <BRANCH>` | `main`, or a branch id. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--forecast-hash <FORECAST_HASH>` | The hash of the forecast that the approval binds to. |
| `--accept <VALUE>...` | The new warnings of the forecast that the approver accepts. Each new warning must be in the list. One JSON value for each flag. |
| `--note <NOTE>` | A note of the approver. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

### bembel branches reject

Send a branch in review back to open.

```text
bembel branches reject [OPTIONS] --space <SPACE> --branch <BRANCH>
```

Operation `branches.reject`: `POST /v1/spaces/{space}/branches/{branch}/reject`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--branch <BRANCH>` | `main`, or a branch id. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--reason <REASON>` | The reason for the close, the reject or the stop. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

### bembel branches join

Join an approved branch into main.

Under the policy owner a valid approver approves and joins in one call. A changed forecast gives 409 join.stale and sets the branch back to review.

```text
bembel branches join [OPTIONS] --space <SPACE> --branch <BRANCH>
```

Operation `branches.join`: `POST /v1/spaces/{space}/branches/{branch}/join`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--branch <BRANCH>` | `main`, or a branch id. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--forecast-hash <FORECAST_HASH>` | The approved hash. Under the policy `owner` on a branch without an approval: the hash of the forecast to approve and join. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

## bembel change-sets

Open and stop change sets that span spaces.

### bembel change-sets create

Open a change set across spaces.

Each space of spaces gets a new branch; each of branches joins the set. At most one branch for each space.

```text
bembel change-sets create [OPTIONS]
```

Operation `change-sets.create`: `POST /v1/change-sets`.

| Flag | Meaning |
|---|---|
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--title <TITLE>` | A short title of the change set. |
| `--external-ref <EXTERNAL_REF>` | A link, for example to the issue that opened the change set. |
| `--spaces <VALUE>...` | The spaces that get a new branch. Repeat the flag for each value. |
| `--branches <VALUE>...` | Open branches that join the set. At most one branch per space. Repeat the flag for each value. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

### bembel change-sets list

List the change sets.

```text
bembel change-sets list [OPTIONS]
```

Operation `change-sets.list`: `GET /v1/change-sets`.

| Flag | Meaning |
|---|---|
| `--state <VALUE>` | Only change sets in this state. Values: `open`, `joining`, `joined`, `stopped`. |
| `--page-size <NUMBER>` | The items on one page: 100 by default, at most 1000. |
| `--page-token <PAGE_TOKEN>` | The `next_page_token` of the page before. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel change-sets get

Get a change set with its branches and holds.

The state derives from the branches: open, joining, joined or stopped.

```text
bembel change-sets get [OPTIONS] --cs <CS>
```

Operation `change-sets.get`: `GET /v1/change-sets/{cs}`.

| Flag | Meaning |
|---|---|
| `--cs <CS>` | The id of the change set. Required. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel change-sets add-space

Add a space to a change set with a new branch.

```text
bembel change-sets add-space [OPTIONS] --cs <CS>
```

Operation `change-sets.add-space`: `POST /v1/change-sets/{cs}/branches`.

| Flag | Meaning |
|---|---|
| `--cs <CS>` | The id of the change set. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--space <SPACE>` | The space that gets a new branch in the change set. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

### bembel change-sets stop

Stop a change set.

Closes all open branches of the set and releases its holds.

```text
bembel change-sets stop [OPTIONS] --cs <CS>
```

Operation `change-sets.stop`: `POST /v1/change-sets/{cs}/stop`.

| Flag | Meaning |
|---|---|
| `--cs <CS>` | The id of the change set. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--reason <REASON>` | The reason for the close, the reject or the stop. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

## bembel holds

Hold spans of a pool for a change set.

### bembel holds create

Hold a span of a pool for a change set.

The server chooses the span under the sequence lock of the space. The hold ends at `expires_at`: default now plus 14 days, at most now plus 90 days.

```text
bembel holds create [OPTIONS] --space <SPACE>
```

Operation `holds.create`: `POST /v1/spaces/{space}/holds`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--pool <POOL>` | `thing#name` of the pool. The thing is a thing id. |
| `--size <JSON>` | The size of the span: a count, or a pack form such as `"/26"`. Give `size` or `span`. A JSON value. |
| `--span <JSON>` | The exact span, in the form of the pool. A JSON value. |
| `--change-set <CHANGE_SET>` | The change set that the hold is for. |
| `--expires-at <EXPIRES_AT>` | Default: now plus 14 days. At most now plus 90 days. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

### bembel holds list

List the holds of a space.

```text
bembel holds list [OPTIONS] --space <SPACE>
```

Operation `holds.list`: `GET /v1/spaces/{space}/holds`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--change-set <CHANGE_SET>` | Only the holds of this change set. |
| `--state <VALUE>` | Only holds in this state. Values: `active`, `converted`, `released`, `expired`. |
| `--page-size <NUMBER>` | The items on one page: 100 by default, at most 1000. |
| `--page-token <PAGE_TOKEN>` | The `next_page_token` of the page before. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel holds extend

Give a change set hold a new end time.

```text
bembel holds extend [OPTIONS] --space <SPACE> --hold <HOLD>
```

Operation `holds.extend`: `POST /v1/spaces/{space}/holds/{hold}/extend`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--hold <HOLD>` | The id of the hold. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--expires-at <EXPIRES_AT>` | At most now plus 90 days. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

### bembel holds release

End a change set hold before its time.

```text
bembel holds release [OPTIONS] --space <SPACE> --hold <HOLD>
```

Operation `holds.release`: `POST /v1/spaces/{space}/holds/{hold}/release`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--hold <HOLD>` | The id of the hold. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

## bembel screens

Save, read and share screens.

### bembel screens list

List the own screens and the team defaults.

```text
bembel screens list [OPTIONS]
```

Operation `screens.list`: `GET /v1/screens`.

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel screens get

Read a screen: the own one, else the team default.

```text
bembel screens get [OPTIONS] --name <NAME>
```

Operation `screens.get`: `GET /v1/screens/{name}`.

| Flag | Meaning |
|---|---|
| `--name <NAME>` | The name of the screen or the query. Required. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel screens put

Create or change an own screen.

The ETag is the revision. A change of a team default makes a personal copy.

```text
bembel screens put [OPTIONS] --name <NAME>
```

Operation `screens.put`: `PUT /v1/screens/{name}`.

| Flag | Meaning |
|---|---|
| `--name <NAME>` | The name of the screen or the query. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--if-match <IF_MATCH>` | The ETag that the declaration must have. |
| `--screen <SCREEN>` | The name. It equals the name in the path. |
| `--title <TITLE>` | The title of the screen. |
| `--reach <VALUE>` | Who sees the screen: `me` (default) or `team`. Values: `me`, `team`. |
| `--from <FROM>` | The screen that this one copies. |
| `--context <CONTEXT>` | The default context. |
| `--params <JSON>` | The parameters of the screen, by name. A JSON value. |
| `--layout <JSON>` | The outer tree of splits and tabs. A JSON value. |
| `--panels <VALUE>...` | The panels of the screen. One JSON value for each flag. |
| `--links <VALUE>...` | The links from the selection of a panel to a parameter or a panel. One JSON value for each flag. |
| `--print <JSON>` | The print settings: paper size, orientation and page breaks. A JSON value. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

### bembel screens delete

Delete an own screen.

```text
bembel screens delete [OPTIONS] --name <NAME>
```

Operation `screens.delete`: `DELETE /v1/screens/{name}`.

| Flag | Meaning |
|---|---|
| `--name <NAME>` | The name of the screen or the query. Required. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel screens share

Copy an own screen as the default of a team.

```text
bembel screens share [OPTIONS] --name <NAME>
```

Operation `screens.share`: `POST /v1/screens/{name}/share`.

| Flag | Meaning |
|---|---|
| `--name <NAME>` | The name of the screen or the query. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--team <TEAM>` | The handle of the team. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

## bembel queries

Save and run team queries.

### bembel queries list

List the own queries and the team queries of readable spaces.

```text
bembel queries list [OPTIONS]
```

Operation `queries.list`: `GET /v1/queries`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | Only queries of this space. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel queries get

Read a saved query.

```text
bembel queries get [OPTIONS] --name <NAME>
```

Operation `queries.get`: `GET /v1/queries/{name}`.

| Flag | Meaning |
|---|---|
| `--name <NAME>` | The name of the screen or the query. Required. |
| `--revision <NUMBER>` | The revision of the query. Default: the latest revision. |
| `--space <SPACE>` | The space of the query. Default: the own query, else the team query of a readable space. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel queries put

Save a new revision of a query.

A team query needs `branch.write` in its space. Agents change only their own queries.

```text
bembel queries put [OPTIONS] --name <NAME>
```

Operation `queries.put`: `PUT /v1/queries/{name}`.

| Flag | Meaning |
|---|---|
| `--name <NAME>` | The name of the screen or the query. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--if-match <IF_MATCH>` | The ETag that the declaration must have. |
| `--query <QUERY>` | The name. It equals the name in the path. |
| `--reach <VALUE>` | Who sees the query: `me` (default) or `team`. Values: `me`, `team`. |
| `--team <TEAM>` | The handle of the owner team, for `reach: team`. |
| `--space <SPACE>` | The space of the query. Default: the space of a pinned `of`. |
| `--of <OF>` | The kind: `team/name`, or a pin of a published kind of another space. |
| `--where <WHERE>` | A CEL filter over `self` and `params`. |
| `--params <JSON>` | The parameters of the query, by name. A JSON value. |
| `--fields <VALUE>...` | Field paths and CEL expressions. Each gives a member of `fields`. Repeat the flag for each value. |
| `--vars <JSON>` | `bembel_<name>` to a field path or a CEL expression. A JSON value. |
| `--sort <VALUE>...` | Field paths. A leading `-` sorts down. The id ends each sort. Repeat the flag for each value. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

### bembel queries delete

Delete a saved query. Pinned revisions keep working.

```text
bembel queries delete [OPTIONS] --name <NAME>
```

Operation `queries.delete`: `DELETE /v1/queries/{name}`.

| Flag | Meaning |
|---|---|
| `--name <NAME>` | The name of the screen or the query. Required. |
| `--space <SPACE>` | Only queries of this space. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel queries run

Run a saved query in a context.

```text
bembel queries run [OPTIONS] --name <NAME>
```

Operation `queries.run`: `POST /v1/queries/{name}/run`.

| Flag | Meaning |
|---|---|
| `--name <NAME>` | The name of the screen or the query. Required. |
| `--revision <NUMBER>` | The revision of the query. Default: the latest revision. |
| `--space <SPACE>` | The space of the query. Default: the own query, else the team query of a readable space. |
| `--context <CONTEXT>` | `main` (default), `branch:<id>` or `changeset:<id>`. |
| `--as-of <AS_OF>` | RFC 3339. Works on main only. |
| `--as-of-seq <NUMBER>` | The `seq` of an earlier answer. It repeats that read exactly. |
| `--params <JSON>` | The values of the parameters of the query, by name. A JSON value. |
| `--count <VALUE>` | Add a total to the answer: `estimate` or `exact`. Default: no total. Values: `estimate`, `exact`. |
| `--page-size <NUMBER>` | The items on one page: 100 by default, at most 1000. |
| `--page-token <PAGE_TOKEN>` | The `next_page_token` of the page before. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

## bembel requests

Send requests to the engineers and track them.

### bembel requests create

Send a request to the engineers.

```text
bembel requests create [OPTIONS]
```

Operation `requests.create`: `POST /v1/requests`.

| Flag | Meaning |
|---|---|
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--title <TITLE>` | A short title of the request. |
| `--wish <WISH>` | What the author wants. |
| `--case <CASE>` | Why: the case for the change. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

### bembel requests list

List the requests.

```text
bembel requests list [OPTIONS]
```

Operation `requests.list`: `GET /v1/requests`.

| Flag | Meaning |
|---|---|
| `--state <VALUE>` | Only requests in this state. Values: `open`, `accepted`, `done`, `declined`. |
| `--page-size <NUMBER>` | The items on one page: 100 by default, at most 1000. |
| `--page-token <PAGE_TOKEN>` | The `next_page_token` of the page before. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel requests vote

Vote for a request.

```text
bembel requests vote [OPTIONS] --req <REQ>
```

Operation `requests.vote`: `POST /v1/requests/{req}/vote`.

| Flag | Meaning |
|---|---|
| `--req <REQ>` | The id of the request. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--note <NOTE>` | A note with the vote. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

### bembel requests update

Set the state and the note of a request.

```text
bembel requests update [OPTIONS] --req <REQ>
```

Operation `requests.update`: `PATCH /v1/requests/{req}`.

| Flag | Meaning |
|---|---|
| `--req <REQ>` | The id of the request. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--state <VALUE>` | The new state. Values: `open`, `accepted`, `done`, `declined`. |
| `--note <NOTE>` | The new note. The author reads it. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

## bembel observations

Report and read observed values.

### bembel observations post

Report observed values of one source.

A service token must list the source. Bad items go to `rejected`; the others count as `accepted`.

```text
bembel observations post [OPTIONS] --space <SPACE>
```

Operation `observations.post`: `POST /v1/spaces/{space}/observations`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--source <SOURCE>` | The source of the values, for example `ansible`. A service may report only the `sources` of its declaration. |
| `--items <VALUE>...` | The observed values. Each names a thing, a field, a value and its `as_of`. One JSON value for each flag. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

### bembel observations list

List the observed values of a record.

The latest value of each source, with the effective one marked, and the raw rows inside the retention.

```text
bembel observations list [OPTIONS] --space <SPACE> --thing <THING>
```

Operation `observations.list`: `GET /v1/spaces/{space}/records/{thing}/observations`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--thing <THING>` | The ULID of the thing. Required. |
| `--field <FIELD>` | Only values of this field path. |
| `--source <SOURCE>` | Only values of this source. |
| `--as-of <AS_OF>` | RFC 3339. The values as they were at this time. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

## bembel drift

List the fields whose observed value differs from the intended value.

### bembel drift list

List the fields whose observed value differs from the intended value.

```text
bembel drift list [OPTIONS] --space <SPACE>
```

Operation `drift.list`: `GET /v1/spaces/{space}/drift`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--kind <KIND>` | Only records of this kind. |
| `--field <FIELD>` | Only this field path. |
| `--page-size <NUMBER>` | The items on one page: 100 by default, at most 1000. |
| `--page-token <PAGE_TOKEN>` | The `next_page_token` of the page before. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

## bembel inventory

Read inventory data for Ansible and for Chef or Cinc.

### bembel inventory ansible

Read the Ansible inventory of a pinned team query.

The answer is the Ansible script format. An unpinned query gives `422`; a variable from an unreadable space gives `403`.

```text
bembel inventory ansible [OPTIONS] --space <SPACE> --query <QUERY>
```

Operation `inventory.ansible`: `GET /v1/spaces/{space}/inventory/ansible`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--query <QUERY>` | A pinned team query: `name@revision`. Required. |
| `--context <CONTEXT>` | `main` (default), `branch:<id>` or `changeset:<id>`. |
| `--as-of <AS_OF>` | RFC 3339. Works on main only. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel inventory ansible-host

Read the Ansible variables of one host.

```text
bembel inventory ansible-host [OPTIONS] --space <SPACE> --name <NAME> --query <QUERY>
```

Operation `inventory.ansible-host`: `GET /v1/spaces/{space}/inventory/ansible/hosts/{name}`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--name <NAME>` | The `fqdn` of the host. Required. |
| `--query <QUERY>` | A pinned team query: `name@revision`. Required. |
| `--context <CONTEXT>` | `main` (default), `branch:<id>` or `changeset:<id>`. |
| `--as-of <AS_OF>` | RFC 3339. Works on main only. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel inventory chef-node

Read the node data of one Chef or Cinc node.

A record-bound token reads only its own record.

```text
bembel inventory chef-node [OPTIONS] --space <SPACE> --name <NAME>
```

Operation `inventory.chef-node`: `GET /v1/spaces/{space}/inventory/chef/nodes/{name}`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--name <NAME>` | The `fqdn` of the host. Required. |
| `--context <CONTEXT>` | `main` (default), `branch:<id>` or `changeset:<id>`. |
| `--secret-refs [<BOOL>]` | True: the answer holds `secret_refs`. Values: `true`, `false`. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

## bembel exports

Manage export targets and sync a git export into a work tree.

### bembel exports sync

Write the files of a git export target into a work tree and print the commit trailers.

```text
bembel exports sync [OPTIONS] --space <SPACE> --into <INTO> --trusted-key <TRUSTED_KEYS> <TARGET>
```

| Flag | Meaning |
|---|---|
| `<TARGET>` | The name of the export target. Its kind must be `git`. Required. |
| `--space <SPACE>` | The space of the export target. Required. |
| `--into <INTO>` | The work tree. The files go below the root of the target. Required. |
| `--trusted-key <TRUSTED_KEYS>...` | A trusted key `<key id>=<public key>`. The key is base64 of the 32 bytes, a PEM text or the path of a PEM file. Repeat the flag or separate the keys with commas: at most two, for a key rotation. Required. Environment: `BEMBEL_EXPORT_KEYS`. |
| `--state <STATE>` | The file of the last synced build. Default: `<into>/.bembel-export-<target>.json`. |
| `--url <URL>` | The base URL of the server, for example https://bembel.example.org. Environment: `BEMBEL_URL`. |
| `--token <TOKEN>` | A `bmb_*` token with `export.pull` on the target, for example a service token with the role `puller`. Environment: `BEMBEL_TOKEN`. |

### bembel exports list

List the export targets of a space.

```text
bembel exports list [OPTIONS] --space <SPACE>
```

Operation `exports.list`: `GET /v1/spaces/{space}/exports`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel exports put

Create or change an export target.

A change needs `If-Match` with the `ETag` of the target. A new target needs no `If-Match`.

```text
bembel exports put [OPTIONS] --space <SPACE> --target <TARGET>
```

Operation `exports.put`: `PUT /v1/spaces/{space}/exports/{target}`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--target <TARGET>` | The name of the export target. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--if-match <IF_MATCH>` | The ETag that the declaration must have. |
| `--export <EXPORT>` | The target name. When given, it equals the name in the path. |
| `--kind <VALUE>` | The kind of the target. It sets the files of the bundle. Values: `bind`, `kea-dhcp4`, `kea-dhcp6`, `git`, `chef-data-bag`. |
| `--trigger <VALUE>` | `join`: a join in a space that the target reads starts a build. `manual`: only `exports.build` starts one. Values: `join`, `manual`. |
| `--gate <GATE>` | The export gate: a profile. A record that fails it stays out of the bundle; the build report lists it. |
| `--reads <VALUE>...` | More spaces that the target reads. A join in one of them starts a build, and the snapshot holds their `seq`. Repeat the flag for each value. |
| `--query <QUERY>` | `git`: a pinned team query, `name@revision`. |
| `--format <VALUE>` | `git`: the file format. Default `yaml`. Values: `yaml`, `json`. |
| `--root <ROOT>` | `git`: the directory that the target owns, for example `facts/hosts/`. |
| `--path <PATH>` | `git`: the path of a file below `root`, with field names in braces, for example `{host.fqdn}.yaml`. |
| `--max-deletes <NUMBER>` | `git`: the most files that one build deletes. Default 5. |
| `--credential <CREDENTIAL>` | The name of a credential of the configuration. |
| `--push <JSON>` | `git`, `chef-data-bag`: the server pushes each new build. A `chef-data-bag` target needs it. A JSON value. |
| `--settings <JSON>` | Settings that the export source and the renderer read, for example `base_dir` of a BIND target. A JSON value. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

### bembel exports delete

Delete an export target with its builds.

```text
bembel exports delete [OPTIONS] --space <SPACE> --target <TARGET>
```

Operation `exports.delete`: `DELETE /v1/spaces/{space}/exports/{target}`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--target <TARGET>` | The name of the export target. Required. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel exports build

Build an export target now.

The answer is a long-running operation; its result names the new build, or no build when the content did not change.

```text
bembel exports build [OPTIONS] --space <SPACE> --target <TARGET>
```

Operation `exports.build`: `POST /v1/spaces/{space}/exports/{target}/build`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--target <TARGET>` | The name of the export target. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel exports builds

List the builds of an export target with their deploy reports.

```text
bembel exports builds [OPTIONS] --space <SPACE> --target <TARGET>
```

Operation `exports.builds`: `GET /v1/spaces/{space}/exports/{target}/builds`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--target <TARGET>` | The name of the export target. Required. |
| `--page-size <NUMBER>` | The items on one page: 100 by default, at most 1000. |
| `--page-token <PAGE_TOKEN>` | The `next_page_token` of the page before. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel exports bundle

Get the signed bundle of an export target.

A tar with `manifest.json`, `manifest.json.sig` and `bundle.tar`. `If-None-Match` with the `ETag` of the installed build gives `304`. The puller sends its generation and its served serials.

```text
bembel exports bundle [OPTIONS] --space <SPACE> --target <TARGET>
```

Operation `exports.bundle`: `GET /v1/spaces/{space}/exports/{target}/bundle`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--target <TARGET>` | The name of the export target. Required. |
| `--generation <NUMBER>` | The generation of the installed bundle. |
| `--serials <SERIALS>` | BIND: the served serials, `<view>/<zone>:<serial>` separated by commas. |
| `--if-none-match <IF_NONE_MATCH>` | The ETag that the client has. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel exports report

Report the deployment of a build.

```text
bembel exports report [OPTIONS] --space <SPACE> --target <TARGET>
```

Operation `exports.report`: `POST /v1/spaces/{space}/exports/{target}/reports`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--target <TARGET>` | The name of the export target. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--build <BUILD>` | The build that the puller deployed. |
| `--result <VALUE>` | The result of the deployment. Values: `ok`, `failed`. |
| `--detail <JSON>` | The served serials, the failed step and a message. A JSON value. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

### bembel exports status

Report the state of a GitOps controller for the commit that it applied.

It takes the event of the Flux notification controller (provider `generic`) or `{revision, status, message}`. When the commit holds the last merged build of the target, the call reports the deployment of the build and observes the status on the field `push.observe`.

```text
bembel exports status [OPTIONS] --space <SPACE> --target <TARGET>
```

Operation `exports.status`: `POST /v1/spaces/{space}/exports/{target}/status`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--target <TARGET>` | The name of the export target. Required. |
| `--revision <REVISION>` | The commit that the controller applied. |
| `--status <STATUS>` | `ready` or `failed`. |
| `--message <MESSAGE>` | A message of the controller, for the deploy report. |
| `--severity <SEVERITY>` | Flux: `info` or `error`. |
| `--metadata <JSON>` | Flux: `revision` holds the commit, for example `main@sha1:<sha>`. A JSON value. |
| `--involvedObject <JSON>` | Flux: the reconciled object. A JSON value. |
| `--reason <REASON>` | Flux: the reason, for example `ReconciliationSucceeded`. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

### bembel exports pin

Pin an export target to the content of an older build.

The pin builds a new bundle with the content of the build and higher serials. A pinned target makes no other build.

```text
bembel exports pin [OPTIONS] --space <SPACE> --target <TARGET>
```

Operation `exports.pin`: `PUT /v1/spaces/{space}/exports/{target}/pin`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--target <TARGET>` | The name of the export target. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--build <BUILD>` | The build whose content the target serves. |
| `--reason <REASON>` | Why the target stays on this build. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

### bembel exports unpin

Remove the pin of an export target.

```text
bembel exports unpin [OPTIONS] --space <SPACE> --target <TARGET>
```

Operation `exports.unpin`: `DELETE /v1/spaces/{space}/exports/{target}/pin`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--target <TARGET>` | The name of the export target. Required. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

## bembel imports

Import command files into new branches.

### bembel imports create

Import a command file into a new branch.

The part `file` holds the command file. The answer is a long-running operation; its result names the branch.

```text
bembel imports create [OPTIONS] --space <SPACE> --file <PATH>
```

Operation `imports.create`: `POST /v1/spaces/{space}/imports`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--file <PATH>` | The command file to upload. Required. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

## bembel webhooks

Send the events of spaces to receivers, and read the deliveries.

### bembel webhooks list

List the webhooks whose spaces the caller administers.

```text
bembel webhooks list [OPTIONS]
```

Operation `webhooks.list`: `GET /v1/webhooks`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | Only the webhooks of this space. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel webhooks create

Create a webhook. The answer shows the secret only once.

The caller becomes the owner. Each delivery reads the event with the read rights of the owner. A new webhook sends only events after its creation.

```text
bembel webhooks create [OPTIONS]
```

Operation `webhooks.create`: `POST /v1/webhooks`.

| Flag | Meaning |
|---|---|
| `--url-id <URL_ID>` | The `https` URL of the receiver. |
| `--spaces <VALUE>...` | The spaces whose events the webhook sends. At least one. Repeat the flag for each value. |
| `--types <VALUE>...` | Event types without the prefix `bembel.`; a trailing `*` matches a prefix. Empty: all types. Repeat the flag for each value. |
| `--branches <VALUE>` | `main` (default) or `all`: the branches that the owner can read. Values: `main`, `all`. |
| `--signature <VALUE>` | `standard` (default) or `body-hmac`. Values: `standard`, `body-hmac`. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

### bembel webhooks update

Change the URL or the types of a webhook, or enable or disable it.

Enabling resumes at the failed event. A new URL from another subject makes that subject the owner.

```text
bembel webhooks update [OPTIONS] --hook <HOOK>
```

Operation `webhooks.update`: `PATCH /v1/webhooks/{hook}`.

| Flag | Meaning |
|---|---|
| `--hook <HOOK>` | The hook in the path. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--url-id <URL_ID>` | A new `https` URL of the receiver. From another subject, it makes that subject the owner. |
| `--types <VALUE>...` | New event types; an empty list is all types. Repeat the flag for each value. |
| `--enabled [<BOOL>]` | `true` resumes a disabled webhook at its failed event. Values: `true`, `false`. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

### bembel webhooks delete

Delete a webhook with its delivery log.

```text
bembel webhooks delete [OPTIONS] --hook <HOOK>
```

Operation `webhooks.delete`: `DELETE /v1/webhooks/{hook}`.

| Flag | Meaning |
|---|---|
| `--hook <HOOK>` | The hook in the path. Required. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel webhooks rotate-secret

Give a webhook a new secret. The answer shows it only once.

For one day each delivery also signs with the old secret.

```text
bembel webhooks rotate-secret [OPTIONS] --hook <HOOK>
```

Operation `webhooks.rotate-secret`: `POST /v1/webhooks/{hook}/rotate-secret`.

| Flag | Meaning |
|---|---|
| `--hook <HOOK>` | The hook in the path. Required. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel webhooks deliveries

List the deliveries of a webhook with their attempts, newest first.

```text
bembel webhooks deliveries [OPTIONS] --hook <HOOK>
```

Operation `webhooks.deliveries`: `GET /v1/webhooks/{hook}/deliveries`.

| Flag | Meaning |
|---|---|
| `--hook <HOOK>` | The hook in the path. Required. |
| `--page-size <NUMBER>` | The items on one page: 100 by default, at most 1000. |
| `--page-token <PAGE_TOKEN>` | The `next_page_token` of the page before. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel webhooks redeliver

Send the event of a delivery again.

A new delivery with the same body and the same `webhook-id`. It does not move the cursor of the webhook.

```text
bembel webhooks redeliver [OPTIONS] --hook <HOOK> --delivery <DELIVERY>
```

Operation `webhooks.redeliver`: `POST /v1/webhooks/{hook}/deliveries/{delivery}/redeliver`.

| Flag | Meaning |
|---|---|
| `--hook <HOOK>` | The hook in the path. Required. |
| `--delivery <DELIVERY>` | The delivery in the path. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

## bembel operations

Read the state of long-running operations.

### bembel operations get

Read the state of a long-running operation.

A call that runs longer than its time limit answers `202` with `Location: /v1/operations/{op}`. Only the subject that started the operation can read it.

```text
bembel operations get [OPTIONS] --op <OP>
```

Operation `operations.get`: `GET /v1/operations/{op}`.

| Flag | Meaning |
|---|---|
| `--op <OP>` | The id of the operation. Required. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

## bembel openapi

Read the OpenAPI document of the contract.

### bembel openapi get

Read the OpenAPI 3.1 document of the contract.

The document comes from the operation registry of the server.

```text
bembel openapi get [OPTIONS]
```

Operation `openapi.get`: `GET /v1/openapi.json`.

[Common flags](#common-flags): `--output`, `--url`, `--token`.

## bembel me

Read the actor of the call and its permissions.

### bembel me get

Read the actor: subject, teams, grants and the CSRF value.

A session answer holds the value of the header `X-Bembel-Csrf`. An agent answer also names its person.

```text
bembel me get [OPTIONS]
```

Operation `me.get`: `GET /v1/me`.

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel me permissions

List the permissions of the actor in a space or the landscape.

```text
bembel me permissions [OPTIONS]
```

Operation `me.permissions`: `GET /v1/me/permissions`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The space. Without it, the answer holds the landscape permissions. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

## bembel teams

List and create teams.

### bembel teams list

List the teams.

```text
bembel teams list [OPTIONS]
```

Operation `teams.list`: `GET /v1/teams`.

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel teams create

Create a team for a group of the OIDC provider.

```text
bembel teams create [OPTIONS]
```

Operation `teams.create`: `POST /v1/teams`.

| Flag | Meaning |
|---|---|
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--handle <HANDLE>` | `^[a-z][a-z0-9-]{1,31}$`. |
| `--oidc-group <OIDC_GROUP>` | The group of the OIDC provider. Unique. |
| `--title <TITLE>` | The display title of the team. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

## bembel grants

Give roles to subjects and take them back.

### bembel grants list

List the grants of a space or of the landscape.

```text
bembel grants list [OPTIONS]
```

Operation `grants.list`: `GET /v1/grants`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The space. Without it, the answer holds the landscape grants. |
| `--subject <SUBJECT>` | Only the grants of this subject. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel grants create

Grant a role to a person, a team or a service.

`space.admin` grants in its space; a landscape grant needs `landscape.admin`. Service roles go only to services of the space.

```text
bembel grants create [OPTIONS]
```

Operation `grants.create`: `POST /v1/grants`.

| Flag | Meaning |
|---|---|
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--subject <SUBJECT>` | A person, a team or a service. A team can have the form `team:<handle>`. |
| `--role <VALUE>` | The role to grant. Values: `viewer`, `editor`, `owner`, `admin`, `observer`, `writer`, `puller`, `enroller`. |
| `--space <SPACE>` | `null` for the landscape: only `admin` and `viewer`. |
| `--targets <VALUE>...` | For `puller`: the export targets. Required for `puller`. Repeat the flag for each value. |
| `--expires-at <EXPIRES_AT>` | RFC 3339. The grant ends at this time. Default: no end. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

### bembel grants delete

Delete a grant.

The `owner` grant of the owner team of a space stays.

```text
bembel grants delete [OPTIONS] --grant <GRANT>
```

Operation `grants.delete`: `DELETE /v1/grants/{grant}`.

| Flag | Meaning |
|---|---|
| `--grant <GRANT>` | The id of the grant. Required. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

## bembel services

Create service subjects for adapters, plugins and pipelines.

### bembel services create

Create a service subject for an adapter, a plugin or a pipeline.

```text
bembel services create [OPTIONS]
```

Operation `services.create`: `POST /v1/services`.

| Flag | Meaning |
|---|---|
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--name <NAME>` | `^[a-z][a-z0-9-]{0,47}$`. The handle is `service:<name>`. |
| `--description <DESCRIPTION>` | What the service does. Default: empty. |
| `--space <SPACE>` | The space of the service. |
| `--sources <VALUE>...` | The sources that the service may report in `observations.post`. Repeat the flag for each value. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

## bembel agents

Create, list and disable agents that act for a person.

### bembel agents create

Create an agent that acts for the actor.

```text
bembel agents create [OPTIONS]
```

Operation `agents.create`: `POST /v1/agents`.

| Flag | Meaning |
|---|---|
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--name <NAME>` | `^[a-z][a-z0-9-]{0,47}$`. The handle is `agent:<person>/<name>`. |
| `--description <DESCRIPTION>` | What the agent does. Default: empty. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

### bembel agents list

List the agents of the person of the actor.

```text
bembel agents list [OPTIONS]
```

Operation `agents.list`: `GET /v1/agents`.

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel agents disable

Disable an agent and revoke all its tokens.

```text
bembel agents disable [OPTIONS] --agent <AGENT>
```

Operation `agents.disable`: `POST /v1/agents/{agent}/disable`.

| Flag | Meaning |
|---|---|
| `--agent <AGENT>` | The agent id or its bare ULID. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

## bembel tokens

Create, rotate and revoke tokens.

### bembel tokens create

Create a token. The answer shows the secret one time.

Personal and agent tokens are own tokens. A service token needs `space.admin` in the space of the service and in each listed space.

```text
bembel tokens create [OPTIONS]
```

Operation `tokens.create`: `POST /v1/tokens`.

| Flag | Meaning |
|---|---|
| `--subject <SUBJECT>` | The holder. Default: the actor. An agent token names the agent; a service token names the service. |
| `--kind <VALUE>` | The kind of the token. It sets the prefix and the longest life. Values: `personal`, `service`, `agent`. |
| `--scopes <VALUE>...` | Default: `read`. Separate values with commas. |
| `--spaces <VALUE>...` | The token works only in these spaces. Repeat the flag for each value. |
| `--record <RECORD>` | A record-bound service token: one host record. |
| `--expires-at <EXPIRES_AT>` | Default and upper limit: the longest life of the kind. |
| `--name <NAME>` | A name that helps you find the token. Default: empty. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

### bembel tokens enroll

Create record-bound tokens for hosts of the space.

One token for each host in state `provisioning`, `active` or `maintenance`, with the scopes `read` and `observe`. The answer shows each secret one time.

```text
bembel tokens enroll [OPTIONS] --space <SPACE>
```

Operation `tokens.enroll`: `POST /v1/spaces/{space}/tokens/enroll`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--records <VALUE>...` | Thing ids of the space, or their bare ULIDs. Repeat the flag for each value. |
| `--query <JSON>` | The records of one kind. Give `records` or `query`. A JSON value. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

### bembel tokens rotate

Replace the token of the call. The old token stays valid 7 days.

```text
bembel tokens rotate [OPTIONS]
```

Operation `tokens.rotate`: `POST /v1/tokens/self/rotate`.

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel tokens list

List tokens without their secrets.

```text
bembel tokens list [OPTIONS]
```

Operation `tokens.list`: `GET /v1/tokens`.

| Flag | Meaning |
|---|---|
| `--subject <SUBJECT>` | Default: the actor and its agents. Other subjects need `landscape.admin`. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel tokens revoke

Revoke a token. The revocation works at once.

```text
bembel tokens revoke [OPTIONS] --token-id <TOKEN_ID>
```

Operation `tokens.revoke`: `POST /v1/tokens/{token}/revoke`.

| Flag | Meaning |
|---|---|
| `--token-id <TOKEN_ID>` | The id of the token. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

## bembel subjects

Pseudonymise persons.

### bembel subjects forget

Pseudonymise a person.

The handle becomes `former-<8 hex>`. Team rows, tokens, sessions, own screens and own queries go; the agents of the person stop.

```text
bembel subjects forget [OPTIONS] --subject <SUBJECT>
```

Operation `subjects.forget`: `POST /v1/subjects/{subject}/forget`.

| Flag | Meaning |
|---|---|
| `--subject <SUBJECT>` | The subject id or its bare ULID. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--reason <REASON>` | Why the subject is forgotten. The audit row keeps it. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

## bembel audit

Read the audit log.

### bembel audit list

Read the audit log. Each call writes an `audit_access` row.

```text
bembel audit list [OPTIONS] --reason <REASON>
```

Operation `audit.list`: `GET /v1/audit`.

| Flag | Meaning |
|---|---|
| `--reason <REASON>` | Why the actor reads the log. Required. The `audit_access` row of the call keeps it. Required. |
| `--table <JSON>` | Default: `audit`. A JSON value. |
| `--actor <ACTOR>` | Only rows of this actor. |
| `--operation <OPERATION>` | Only rows of this operation, for example `grants.create`. |
| `--space <SPACE>` | Only rows of this space. |
| `--from <FROM>` | Rows at or after this time. |
| `--to <TO>` | Rows before this time. |
| `--page-size <NUMBER>` | The items on one page: 100 by default, at most 1000. |
| `--page-token <PAGE_TOKEN>` | The `next_page_token` of the page before. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

## bembel spaces

List, create and change spaces.

### bembel spaces list

List the spaces that the caller can read.

```text
bembel spaces list [OPTIONS]
```

Operation `spaces.list`: `GET /v1/spaces`.

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel spaces get

Get one space.

```text
bembel spaces get [OPTIONS] --space <SPACE>
```

Operation `spaces.get`: `GET /v1/spaces/{space}`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

### bembel spaces create

Create a space with the words of its packs.

The space gets its main branch, the role `owner` for its owner team, and the words of each pack, published.

```text
bembel spaces create [OPTIONS]
```

Operation `spaces.create`: `POST /v1/spaces`.

| Flag | Meaning |
|---|---|
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--name <NAME>` | The name of the space: `^[a-z][a-z0-9-]{0,15}$`. |
| `--title <TITLE>` | The display title of the space. |
| `--kind <VALUE>` | `native` or `foreign`. Default `native`. Values: `native`, `foreign`, `system`. |
| `--owner-team <OWNER_TEAM>` | The handle of the team that owns the space. |
| `--packs <VALUE>...` | Packs whose words the space gets, for example `network`. Repeat the flag for each value. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

### bembel spaces update

Change the title or the settings of a space.

Each member of `settings` replaces the member of that name. Words that the settings name must be in main.

```text
bembel spaces update [OPTIONS] --space <SPACE>
```

Operation `spaces.update`: `PATCH /v1/spaces/{space}`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |
| `--title <TITLE>` | The new display title. |
| `--settings <JSON>` | Members of the settings to replace: `join_policy`, `direct_main`, `profile_gates`, `languages`. Other members stay. A JSON value. |

[Common flags](#common-flags): `--json`, `--file`, `--output`, `--url`, `--token`.

### bembel spaces rebuild

Replay the event log of a space and compare it with the state tables.

The answer is a long-running operation. Its result is a rebuild report: the replay of the log of main in empty state, compared with the tables `record`, `word` and `word_release`. The operation reads one snapshot and writes nothing. A difference names the table, the key and the column, never a value.

```text
bembel spaces rebuild [OPTIONS] --space <SPACE>
```

Operation `spaces.rebuild`: `POST /v1/spaces/{space}/rebuild`.

| Flag | Meaning |
|---|---|
| `--space <SPACE>` | The name of the space. Required. |
| `--idempotency-key <IDEMPOTENCY_KEY>` | The idempotency key: 8 to 255 characters. A retry with the same key and input gives the first answer. When it is missing, a new key is made. |

[Common flags](#common-flags): `--output`, `--url`, `--token`.

