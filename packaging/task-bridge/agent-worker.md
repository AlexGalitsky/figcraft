# Agent worker contract (board → FigCraft MCP)

Runs on the same machine as `figcraft-server` and `figcraft-cli`. Your existing
AI agent listens to the task board; this is the FigCraft side of each task.

## Start MCP

```sh
figcraft-cli mcp --headless \
  --automation-read-root /var/lib/figcraft-agent/in \
  --automation-write-root /var/lib/figcraft-agent/out \
  --automation-allow-server wss://HOST/
```

## Per card

From the card / `payload` field created by Create task:

| Field | Use |
|---|---|
| `text` | Instruction |
| `selection[].id` | Layers to select / edit |
| `file.editLink` | `collab.join` argument (secret) |
| `tech` | Optional design context already gathered |

### Tool / command sequence

1. `collab.join` with `{ "link": "<editLink>" }` (or the board's stored link).
2. Wait until `collab.peers` reports `status: "live"` (poll or `wait_for_changes`).
3. `select.set` with the selection ids from the card (skip unknowns).
4. Optionally `inspect.designContext` again.
5. Apply edits with the usual engine commands (`node.set`, `layout.*`, …).
6. `comment.add` near the selection (or page) with the agent's summary; replies
   with `comment.reply`. Comments signed by an MCP agent show as **Agent** in
   the browser.
7. Update the board card: done / failed + optional comment id.

## Browser visibility

People with the file open over `wss://` see live layer edits and Agent comments.
There is no Agent chat tab in WASM; do not rely on desktop-only presence UI.

## Failure

If `editLink` is missing, refuse the card and comment on the board that the
file was not shared online (or no edit link was in the payload). Do not guess
view-only links for edits.
