---
title: Chat
description: The optional chat assistant, its LLM gateway, its tools from the contract, the declaration flow and the guardrails.
sidebar:
  order: 10
---

:::note[Optional component]
Bembel works fully without the chat. With no `chat.endpoint`, the UI shows no chat panel and no chat buttons.
:::

The chat turns a wish into a declaration one time. A program runs the declaration each time after that. No LLM runs in a command, a join, a rule check, an export or an adapter.

## Identity

- Each person has one built-in agent `agent:<person>/chat`. It acts only for that person.
- Its rights are the rights of an agent: the intersection of the person's permissions and the agent scopes `read` and `write`. See [access](/bembel/design/access/#agents-that-act-for-a-person).
- It writes only on its own branches, named `chat/<person>/<short-id>`, or on a branch of the person that the person names.
- It never approves, never joins and never writes main. The access check enforces this, not the prompt.

## LLM gateway

The server calls an OpenAI-compatible endpoint: `POST {endpoint}/chat/completions` with `tools` and streaming.

| Setting | Default | Meaning |
|---|---|---|
| `chat.endpoint` | none | Base URL, for example `https://llm.example.org/v1`. No default; no fallback. |
| `chat.model` | none | Model name. It must support tool calls and a context of at least 32 000 tokens. |
| `chat.api_key_file` | none | Optional key file. |
| `chat.ca_file` | none | Optional CA bundle. |
| `chat.timeout` | `120s` | Time for one model call. |
| `chat.limits.messages_per_minute` | 6 | Per person. |
| `chat.limits.tool_calls_per_turn` | 8 | — |
| `chat.limits.tool_result_bytes` | 51200 | A longer result is cut and marked. |
| `chat.limits.tokens_per_day` | 400000 | Per person. |
| `chat.limits.turn_timeout` | `180s` | — |
| `chat.retention` | `30d` | Transcripts. `0` keeps nothing after the turn. |

`bembel config check` lists the models of the endpoint and sends one probe with one tool call.

## Tools

The tools are contract operations with `agents: true`. The chat has no tool that is not in the contract.

| Tool | Operation | Use |
|---|---|---|
| Look for words | `words.search`, `words.get`, `words.use` | Find an existing word before it writes a new one |
| Ask | `records.query`, `queries.run`, `search.run`, `records.get` | Answer a question with data |
| Explain | `atlas.why`, `records.history` | Tell where a value comes from, with links to events |
| Check | `declarations.check` | Check names, types and CEL cost of a declaration |
| Preview | `commands.submit` with `dry_run: true` | Show the effect: records touched, new findings |
| Record | `commands.submit` | Write the batch on the chat branch after the person confirms |
| Branch | `branches.create`, `branches.forecast`, `branches.request-review` | Prepare a review for the owner |
| Screen | `screens.put`, `queries.put` (own) | Change a screen or a saved query of the person |
| Request | `requests.create` | Send a wish that needs code to the engineers, with its case |

For large tasks the chat calls a deterministic operation, for example `pool.allocate` with a strategy or a template. The rules check each result.

## Declaration flow

| Step | What happens | Operation |
|---|---|---|
| 1. Look | Search the words of the space, the front doors and the landscape. Reuse a word when one fits. | `words.search` |
| 2. Write | Write a typed declaration: a word, a screen, a saved query, a crosswalk, a batch of data commands. | — |
| 3. Check | The engine checks names, types and the cost of each CEL expression. | `declarations.check` |
| 4. Preview | The person sees the effect: how many records get the field, which findings come. | `commands.submit` with `dry_run` |
| 5. Choose the reach | `me` or `team` for a screen or a query; `branch` for words and data. Each part of a proposal can have its own reach. | — |
| 6. Record | The person presses "Record". The server runs the held batch. | `chats.confirm` |
| 7. Run | From now on the engine runs the declaration. No LLM takes part. | — |

- A wish that needs code goes to the request door. The chat says which door each part takes.
- One wish can make parts for several doors, for example a screen setting and a new field.

## Guardrails

| Threat | Control |
|---|---|
| The model approves or joins | No tool exists for it. The access check refuses join operations for agents. |
| Text in data steers the model (prompt injection) | Each tool result is wrapped as `{"data": …}` with a note that the content is untrusted. The UI renders data as text. Commands wait for the person's confirmation. |
| A write that the person did not want | A non-dry-run batch is held. Only `chats.confirm` in the person's session runs it, and only on a branch. |
| The model sees data it must not see | Tools run with the agent rights, which are never more than the person's. The read filter applies before results reach the model. |
| Secrets reach the model | Bembel stores no secret values. Sensitive fields and secret references are replaced by `"[redacted]"` before the server sends a tool result to the gateway. |
| Model output runs as code | No tool runs a shell, SQL or a script. The server parses each tool call against the JSON Schema of the operation; unknown fields are errors. |
| Links send data out | The UI renders a restricted Markdown set. It loads no remote image. A link is valid only when it is a Bembel id or a link from a tool result. |
| Invented facts | Facts must come from tool results. The UI shows "Tools used" for each answer. |
| Cost | Limits per person and per turn. A circuit breaker stops calls when the gateway fails often. |

Slot code from the chat is part of the optional slot component. See [screens](/bembel/design/screens/#slot).

## Privacy

- The server stores a transcript with its owner. Only the owner reads it. Retention: `chat.retention`.
- Each turn adds an audit row: chat id, tools used, token counts, branch ids. It holds no message text.
- Logs hold ids, counts and durations, never prompts.
- The only outbound call of the chat goes to `chat.endpoint`. Bembel sends no telemetry.

## Operations

| Operation | Method and path | Input | Output | Permission |
|---|---|---|---|---|
| `chats.create` † | `POST /v1/chats` | `context`, `screen` | Chat | `self` |
| `chats.list` † | `GET /v1/chats` | page | Own chats | `self` |
| `chats.get` † | `GET /v1/chats/{chat}` | — | Chat with turns | `self` |
| `chats.message` † | `POST /v1/chats/{chat}/messages` | `text` | SSE stream of the turn | `self` |
| `chats.confirm` † | `POST /v1/chats/{chat}/proposals/{proposal}:confirm` | `reach` | Result of the held batch | `self`, browser session only |
| `chats.delete` † | `DELETE /v1/chats/{chat}` | — | — | `self` |

† Not open to agents: an agent cannot drive the chat.
