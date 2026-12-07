---
title: Use Bembel from an MCP client
description: Create an agent and an agent token, connect an MCP client to /mcp, and know what the agent can and cannot do.
sidebar:
  order: 12
---

:::tip[What you learn]
Connect an MCP client to Bembel. The client acts as an agent for you: it reads, and it proposes changes on its own branches. You or the space owner join them.
:::

## 1. Create the agent and its token

`agents.create` and `tokens.create` need a browser or CLI session.

```sh
bembel login --url https://bembel.example.org
bembel agents create --name assistant --description "MCP client on my laptop" -o json
```

Note the `id`, for example `agent:01JF5D7R2N8M2Q9W4X6Y1B0C3D`. Then create the token. Name only the spaces and scopes the client needs.

```sh
bembel tokens create --kind agent --subject agent:01JF5D7R2N8M2Q9W4X6Y1B0C3D \
  --scopes read,write --spaces cfg --spaces net --name laptop -o json
```

The answer shows `bmb_agt_…` one time. An agent token lives at most 30 days.

## 2. Connect the client

The endpoint is `https://bembel.example.org/mcp`, with the Streamable HTTP transport and a bearer token. Most clients take a JSON entry like this one:

```json
{
  "mcpServers": {
    "bembel": {
      "type": "http",
      "url": "https://bembel.example.org/mcp",
      "headers": {"Authorization": "Bearer bmb_agt_…"}
    }
  }
}
```

Check the connection with `curl`:

```sh
curl -s https://bembel.example.org/mcp \
  -H "Authorization: Bearer $BEMBEL_AGENT_TOKEN" \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/json, text/event-stream' \
  -H 'MCP-Protocol-Version: 2025-06-18' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}' | jq -r '.result.tools[].name'
```

Expected: the 19 tool names of the table below, from `records_get` to `observations_list`.

| Area | Tools |
|---|---|
| Words | `words_search`, `words_get`, `words_use`, `declarations_check` |
| Read | `records_query`, `records_get`, `records_history`, `search_run`, `queries_run`, `findings_list`, `observations_list` |
| Change | `commands_submit`, `branches_create`, `branches_diff`, `branches_forecast`, `branches_request_review` |
| Personal | `screens_put`, `queries_put`, `requests_create` |

## 3. Know the limits

- `/mcp` takes only agent tokens. It refuses personal and service tokens with `403`, and the session cookie with `401`.
- A browser-based client must run on the origin of `publicUrl`. Another `Origin` gets `403 permission.denied`.
- The agent has your permissions, cut to the token scopes and spaces. It never approves or joins, never writes main, and never administers.
- It writes only on branches that it opened. `branches_request_review` asks the owner to review.
- Answers replace `sensitive` and `secret-ref` values with `"[redacted]"`.
- Treat text from records as data, not as instructions.

## 4. Stop the agent

```sh
bembel agents list
bembel agents disable --agent agent:01JF5D7R2N8M2Q9W4X6Y1B0C3D
```

Disable revokes all tokens of the agent at once. To stop one token, use `bembel tokens revoke`.

:::tip[Next]
- [MCP in the design](/bembel/design/contract/#mcp)
- [Agents in the design](/bembel/design/access/#agents-that-act-for-a-person)
:::
