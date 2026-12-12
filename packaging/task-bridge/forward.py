#!/usr/bin/env python3
"""Same-origin task bridge: POST /api/tasks → TASK_BOARD_URL.

Expects the FigCraft `task.create` JSON body (docs/self-host-tasks.md).
Maps it to a generic card create payload your board can accept; change
`to_card` for your API.
"""

from __future__ import annotations

import json
import os
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen

LISTEN = os.environ.get("TASK_BRIDGE_LISTEN", "127.0.0.1:8787")
BOARD = os.environ.get("TASK_BOARD_URL", "http://127.0.0.1:9000/api/cards")


def to_card(body: dict) -> dict:
    selection = body.get("selection") or []
    ids = ", ".join(str(s.get("id", "")) for s in selection if isinstance(s, dict))
    file_info = body.get("file") or {}
    description = "\n".join(
        [
            body.get("text") or "",
            "",
            f"selection: {ids}",
            f"file: {file_info.get('name') or ''}",
            f"editLink: {file_info.get('editLink') or ''}",
            f"server: {file_info.get('server') or ''}",
            f"fileId: {file_info.get('fileId') or ''}",
            "",
            "tech:",
            json.dumps(body.get("tech") or {}, ensure_ascii=False, indent=2)[:50_000],
        ]
    )
    return {
        "title": (body.get("text") or "FigCraft task")[:120],
        "description": description,
        "source": "figcraft",
        "payload": body,
    }


class Handler(BaseHTTPRequestHandler):
    def log_message(self, fmt: str, *args) -> None:
        sys.stderr.write("%s - %s\n" % (self.address_string(), fmt % args))

    def do_POST(self) -> None:  # noqa: N802
        if self.path.rstrip("/") not in ("/api/tasks", "/tasks"):
            self.send_error(404)
            return
        length = int(self.headers.get("Content-Length", "0"))
        raw = self.rfile.read(length)
        try:
            body = json.loads(raw.decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError) as e:
            self.send_error(400, explain=str(e))
            return
        card = json.dumps(to_card(body)).encode("utf-8")
        req = Request(
            BOARD,
            data=card,
            headers={"Content-Type": "application/json", "Accept": "application/json"},
            method="POST",
        )
        try:
            with urlopen(req, timeout=30) as resp:
                out = resp.read()
                status = getattr(resp, "status", 200)
        except HTTPError as e:
            self.send_response(e.code)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(e.read() or json.dumps({"error": str(e)}).encode())
            return
        except URLError as e:
            self.send_response(502)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(json.dumps({"error": str(e.reason)}).encode())
            return
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(out or b"{}")


def main() -> None:
    host, _, port_s = LISTEN.partition(":")
    port = int(port_s or "8787")
    httpd = ThreadingHTTPServer((host or "127.0.0.1", port), Handler)
    print(f"task bridge on http://{host}:{port} → {BOARD}", flush=True)
    httpd.serve_forever()


if __name__ == "__main__":
    main()
