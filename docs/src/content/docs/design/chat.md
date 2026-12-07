---
title: Chat
description: "The chat (Later): its identity, LLM gateway, tools from the contract, the declaration flow, guardrails and privacy."
sidebar:
  order: 11
---

:::note[Later]
The chat comes after the first release. With `chat.enabled: false`, the default, the UI shows no chat panel and no chat buttons.
:::

The chat turns a wish into a declaration one time. A program runs the declaration each time after that. No LLM runs in a command, a join, a rule check, an export or an adapter.

## Identity

- Each person has one built-in agent `agent:<person>/chat`. It acts only for that person.
- An agent has no grants. Its permissions are the permissions of its person, cut to the scopes `read` and `write`, minus the forbidden list. See [access](/bembel/design/access/#agents-that-act-for-a-person).
- It writes only on its own branches, named `chat/<short subject id>/<short-id>`. To go on with the work, the person writes on the chat branch; the person is in `acts_for`.
- It never approves, never joins and never writes main. The access check enforces this, not the prompt.
- The chat calls operations only through the dispatch of `crates/contract`, as `agent:<person>/chat` with origin `chat`. It holds no token. Only `crates/bembel` uses `crates/chat`.

## LLM gateway

The server calls an OpenAI-compatible endpoint: `POST {endpoint}/chat/completions` with `tools` and streaming.

- The settings are in the [configuration reference](/bembel/reference/config/#chat): `chat.enabled`, `chat.endpoint`, `chat.model`, `chat.context_tokens`, the limits and `chat.retention`.
- The model must support tool calls and a context of at least 128 000 tokens. The server keeps the prompt under 75 % of `chat.context_tokens`; it cuts the oldest tool results first.
- A tool result is at most 16 384 bytes; a longer one is cut and marked. Limits apply per person, per turn and per day for the instance.
- `bembel config check` sends 3 probes: a tool call, a streamed tool call, and a recovery from a schema error.
- The prompt is a versioned file in the binary.

## Tools

- The chat uses the [MCP tool list](/bembel/design/contract/#mcp). It has no tool that is not in the contract.
- It looks for words before it writes one, answers with data, previews with `dry_run: true`, and records on its branch after the person confirms.
- A change to many records uses a template or `pool.allocate`. A chat batch holds at most 50 commands. An update by filter is Later.

## Declaration flow

| Step | What happens | Operation |
|---|---|---|
| 1. Look | Search the words of the space, the front doors and the landscape. Reuse a word when one fits. | `words.search` |
| 2. Write | Write a typed declaration: a word, a screen, a saved query, a batch of data commands. | — |
| 3. Check | The engine checks names, types and the cost of each CEL expression. | `declarations.check` |
| 4. Preview | The person sees the effect: how many records get the field, which findings come. | `commands.submit` with `dry_run` |
| 5. Choose the scope | Reach `me` or `team` for a screen or a query. Words and data always go on a branch. | — |
| 6. Record | The person presses "Record". The server runs the held operation. | `chats.confirm` |
| 7. Run | From now on the engine runs the declaration. No LLM takes part. | — |

- A wish that needs code goes to the request door. The chat says which door each part takes.
- One wish can make parts for several doors, for example a screen setting and a new field.

## Guardrails

| Threat | Control |
|---|---|
| The model approves or joins | No tool exists for it. The access check refuses join operations for agents. |
| Text in data steers the model (prompt injection) | Each tool result is wrapped as `{"data": …}` with a note that the content is untrusted. The UI renders data as text. Commands wait for the person's confirmation. The note is a hint, not a control. |
| A write that the person did not want | Each tool call that changes state is held: `commands.submit` without `dry_run`, `screens.put`, `queries.put`, `branches.create`, `branches.request-review`, `requests.create`. The model gets `{"held": "<proposal>"}`. The server draws the card from the held operation and its dry run, never from model text. Only `chats.confirm` in the person's session runs it. Read tools run at once. |
| The model sees data it must not see | Tools run with the agent permissions, which are never more than the person's. The read filter applies before results reach the model. |
| Secrets reach the model | Bembel stores no secret values. Every answer to an agent redacts `sensitive` and `secret-ref` values. The CEL checker refuses agent expressions that name them. |
| Model output runs as code | No tool runs a shell, SQL or a script. The server parses each tool call against the JSON Schema of the operation; unknown fields are errors. |
| Links send data out | The UI renders a restricted Markdown set. It loads no remote image. A link is valid only when it is a Bembel id or equals a URL from a tool result of the same turn. |
| Invented facts | Facts must come from tool results. The UI shows "Tools used" for each answer. |
| Cost | Limits per person, per turn and per instance. A circuit breaker opens after 5 failed calls in 60 s and tries again after 60 s. |

CI uses a fake gateway that replays scripted turns; see [testing](/bembel/design/testing/).

## Privacy

- The server stores the turns of a chat in `chat_turn`, with their owner. Only the owner reads them. The reaper deletes them after `chat.retention`.
- Each turn adds an `audit_access` row: chat id, tools used, token counts, branch ids, model and prompt version. It holds no message text.
- Tool results name persons by subject id. The UI shows the names.
- The space setting `chat` turns the chat off for a space. It is `false` for `idn`.
- Logs hold ids, counts and durations, never prompts.
- The only outbound call of the chat goes to `chat.endpoint`, through the outbound client. Bembel sends no telemetry.
- The gateway operator processes personal data. Use an in-house gateway, or one under a processing agreement that keeps no prompts.

## Operations

The chat operations (`chats.*`) are in the [API reference](/bembel/reference/api/#chat). They are not open to agents: an agent cannot drive the chat.
