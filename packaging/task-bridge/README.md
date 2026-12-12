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

## Sample forwarder

[`forward.py`](forward.py) listens on `8787`, accepts the FigCraft JSON body,
and `POST`s it to `TASK_BOARD_URL` (default `http://127.0.0.1:9000/api/cards`).

```sh
export TASK_BOARD_URL=http://127.0.0.1:9000/api/cards
python3 packaging/task-bridge/forward.py
```

Adapt the mapping in `forward.py` to your board's fields. Agent steps:
[`agent-worker.md`](agent-worker.md).

## Page meta

```html
<meta name="figcraft-task-url" content="/api/tasks">
```
