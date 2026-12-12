# Task bridge (`POST /api/tasks`)

Same-origin endpoint in front of your task board's HTTP API so the browser
build can create tasks without CORS. Pair with
[docs/self-host-tasks.md](../../docs/self-host-tasks.md).

## Caddy (same host as `/app/`)

Append inside the `figcraft.example.com` site block (browser-and-server variant
in [`../server/Caddyfile`](../server/Caddyfile)):

```caddy
handle /api/tasks* {
	reverse_proxy 127.0.0.1:8787
}
```

Point `127.0.0.1:8787` at the sample forwarder or your board API.

## nginx

```nginx
location /api/tasks {
    proxy_pass http://127.0.0.1:8787/tasks;
    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header Content-Type $content_type;
}
```

## Local check with the mock board

[`mock_board.py`](mock_board.py) pretends to be your task board: it stores cards,
prints them in the terminal, and shows them at `http://127.0.0.1:9000/`.

**Browser (local release build):**

```sh
python3 packaging/task-bridge/mock_board.py
cd apps/figcraft-web && trunk build --release
python3 packaging/task-bridge/serve_local_web.py
```

Open http://127.0.0.1:8767/ — `/api/tasks` is proxied to the mock.
Cards: http://127.0.0.1:9000/

**Fastest path (desktop FigCraft, no reverse proxy):**

```sh
python3 packaging/task-bridge/mock_board.py
```

In FigCraft: Preferences → **Task board URL** =
`http://127.0.0.1:9000/api/tasks`. Select a layer → Create task… → submit.
The mock prints the payload; open the URL above to see the card JSON.

**With the same-origin bridge (closer to production):**

```sh
python3 packaging/task-bridge/mock_board.py
TASK_BOARD_URL=http://127.0.0.1:9000/api/cards python3 packaging/task-bridge/forward.py
```

Point the app (or page meta) at `http://127.0.0.1:8787/api/tasks` (or your
Caddy `/api/tasks` → `8787`). Agent steps: [`agent-worker.md`](agent-worker.md).

Optional: `PATCH /api/cards/<id>` with `{"status":"done","agentReply":"…"}`
updates a card (for a stub worker).

## Sample forwarder

[`forward.py`](forward.py) listens on `8787`, accepts the FigCraft JSON body,
and `POST`s it to `TASK_BOARD_URL` (default `http://127.0.0.1:9000/api/cards`).

```sh
export TASK_BOARD_URL=http://127.0.0.1:9000/api/cards
python3 packaging/task-bridge/forward.py
```

Adapt the mapping in `forward.py` to your board's fields.

## Page meta

```html
<meta name="figcraft-task-url" content="/api/tasks">
```
