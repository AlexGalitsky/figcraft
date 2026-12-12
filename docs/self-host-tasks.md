# Self-host FigCraft with Create task and an AI agent

One machine runs the collaboration server, the browser editor, a same-origin
task bridge, and your AI worker with `figcraft-cli mcp`. People edit in the
browser; the agent joins the **same** server-hosted file over MCP (not the
browser tab — WASM has no MCP) and writes comments that sync live.

## Deploy (dedicated machine)

Follow [server.md](server.md) (Deploy on a Linux server) and
[packaging/web/README.md](../packaging/web/README.md).

1. Run `figcraft-server` behind Caddy/nginx with `wss://` on the host root.
2. Serve `figcraft-web` at `/app/`. Set `web_url = "https://HOST/app/"` in
   `server.toml`.
3. In the page's `index.html` (or the release copy under `/srv/figcraft-web`):

```html
<meta name="figcraft-server" content="wss://HOST/">
<meta name="figcraft-task-url" content="/api/tasks">
```

Optional: `<meta name="figcraft-workspace" content="on">` with the server's
`team_publish = true` so new browser files land on the team list.

4. Enable the commented browser-and-server block in
   [`packaging/server/Caddyfile`](../packaging/server/Caddyfile) (or the nginx
   equivalent). Add the task bridge path from
   [`packaging/task-bridge`](../packaging/task-bridge/).

5. Agent folders and MCP (same machine):

```sh
sudo mkdir -p /var/lib/figcraft-agent/{in,out}
# edit link is a secret — give it only to the agent
figcraft-cli mcp --headless \
  --automation-read-root /var/lib/figcraft-agent/in \
  --automation-write-root /var/lib/figcraft-agent/out \
  --automation-allow-server wss://HOST/
```

Put designs on the server (`figcraft-server files add design.figcraft` or
Publish from the app). The agent joins with the file's **edit** link via
`collab.join` (see [mcp.md](mcp.md)).

Preferences in FigCraft: **Task board URL** (`pref.taskBoardUrl`) should be
`/api/tasks` (same origin) or the absolute `https://HOST/api/tasks`. The page
meta above seeds the browser build when prefs are empty.

## Create task (in the app)

Right-click a selection → **Create task…** → enter the work. The engine command
`task.create` builds a JSON payload and `POST`s it to the task board URL.

### Payload contract

```json
{
  "version": 1,
  "text": "what the person asked",
  "selection": [{"id": "1:2", "name": "Button"}],
  "page": {"id": "0:1", "name": "Page 1"},
  "file": {
    "name": "Checkout",
    "session": true,
    "server": "wss://HOST/",
    "fileId": "…",
    "editLink": "figcraft://join?…",
    "viewLink": null
  },
  "tech": { },
  "author": "You",
  "createdAt": "2026-12-12T15:00:00Z"
}
```

`tech` is a trimmed `inspect.designContext` for the selection (capped).
`editLink` is only present when the open file's live session exposes it (owner /
share). The agent needs that link (or an equivalent from your board) to join.

### Preferences / commands

| Id | Role |
|---|---|
| `pref.taskBoardUrl` | `{url?}` — empty clears; omit resets to `/api/tasks` |
| `task.create` | `{text, ids?, pinComment?}` → posts the payload |

## Agent worker

Your worker listens to the task board (HTTP or MCP). For each new card:

1. Read `text`, `selection`, `file.editLink` (or the link you stored when creating the card).
2. Through FigCraft MCP: `collab.join` with the edit link → wait until live →
   `node.select` / `inspect.designContext` as needed → apply edits →
   `comment.add` (and `comment.reply`) with the summary. Agent-signed comments
   show an **Agent** label in the browser.
3. Mark the card done/failed on the board.

See [agent-worker.md](../packaging/task-bridge/agent-worker.md) for a step list
and example tool calls.

## Smoke check

Manual checklist (no automated e2e in CI for the full loop):

1. Open `https://HOST/app/` and a shared file (team list or `#join=`).
2. Select a layer → Create task… → submit.
3. Confirm a card appears on the board with selection ids and tech JSON.
4. Run the agent; confirm layers change in the browser and an Agent comment appears.
5. Engine unit coverage: `cargo test -p figcraft-engine task::` (payload, prefs, refusals).

## Limits

- Browser WASM has no MCP, Agent tab, or TCP control channel.
- Agent presence avatars (Follow agent) are desktop attach only; use comments for
  browser-visible agent text.
- Do not put publishing keys in public HTML.
