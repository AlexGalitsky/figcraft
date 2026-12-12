#!/usr/bin/env python3
"""Mock task board for Create task integration checks.

Accepts the FigCraft `task.create` body on POST /api/tasks (direct) and the
forwarder card shape on POST /api/cards. Prints each task to the terminal and
serves a tiny HTML list at http://127.0.0.1:9000/

Desktop FigCraft:
  Preferences → Task board URL = http://127.0.0.1:9000/api/tasks
  then Create task… on a selection.

With the bridge:
  python3 packaging/task-bridge/mock_board.py
  TASK_BOARD_URL=http://127.0.0.1:9000/api/cards python3 packaging/task-bridge/forward.py
"""

from __future__ import annotations

import html
import json
import os
import sys
import threading
import uuid
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any
from urllib.parse import urlparse

LISTEN = os.environ.get("MOCK_BOARD_LISTEN", "127.0.0.1:9000")

_lock = threading.Lock()
_cards: list[dict[str, Any]] = []


def _now() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def _msg(role: str, text: str, author: str = "") -> dict[str, Any]:
    return {
        "role": role,
        "text": str(text)[:4000],
        "author": str(author)[:200],
        "createdAt": _now(),
    }


def _normalize(body: dict[str, Any], path: str) -> dict[str, Any]:
    """Store either a raw FigCraft payload or a forwarder card as one card record."""
    card_id = str(uuid.uuid4())[:8]
    if path.rstrip("/").endswith("/cards") or "payload" in body:
        payload = body.get("payload") if isinstance(body.get("payload"), dict) else body
        title = body.get("title") or (payload.get("text") if isinstance(payload, dict) else None) or "task"
        description = body.get("description") or ""
    else:
        payload = body
        title = body.get("text") or "task"
        description = ""
    if not isinstance(payload, dict):
        payload = {"raw": payload}
    author = str(payload.get("author") or body.get("author") or "")
    return {
        "id": card_id,
        "title": str(title)[:200],
        "description": str(description),
        "status": "open",
        "createdAt": _now(),
        "payload": payload,
        "sourcePath": path,
        "messages": [_msg("user", str(title), author)],
    }


def _print_card(card: dict[str, Any]) -> None:
    payload = card.get("payload") or {}
    selection = payload.get("selection") or []
    ids = ", ".join(str(s.get("id", "")) for s in selection if isinstance(s, dict))
    file_info = payload.get("file") or {}
    print("─" * 60, flush=True)
    print(f"NEW CARD  id={card['id']}  status={card['status']}", flush=True)
    print(f"  title:      {card['title']}", flush=True)
    print(f"  selection:  {ids or '(none)'}", flush=True)
    print(f"  file:       {file_info.get('name') or ''}", flush=True)
    print(f"  editLink:   {file_info.get('editLink') or '(missing)'}", flush=True)
    print(f"  author:     {payload.get('author') or ''}", flush=True)
    print(f"  createdAt:  {payload.get('createdAt') or card['createdAt']}", flush=True)
    tech = payload.get("tech")
    if tech is not None:
        tech_s = json.dumps(tech, ensure_ascii=False)
        print(f"  tech:       {tech_s[:240]}{'…' if len(tech_s) > 240 else ''}", flush=True)
    print("─" * 60, flush=True)


def _html_page() -> bytes:
    with _lock:
        rows = list(reversed(_cards))
    items = []
    for c in rows:
        payload = json.dumps(c.get("payload") or {}, ensure_ascii=False, indent=2)
        items.append(
            "<li style='margin:1em 0;padding:1em;border:1px solid #ccc;border-radius:8px;list-style:none'>"
            f"<strong>#{html.escape(c['id'])}</strong> "
            f"<code>{html.escape(c['status'])}</code> — {html.escape(c['title'])}<br>"
            f"<small>{html.escape(c['createdAt'])}</small>"
            f"<pre style='white-space:pre-wrap;font-size:12px'>{html.escape(payload)}</pre>"
            "</li>"
        )
    body = "\n".join(items) or "<p>No tasks yet. POST to <code>/api/tasks</code> or <code>/api/cards</code>.</p>"
    page = f"""<!DOCTYPE html>
<html lang="en"><head><meta charset="utf-8"><title>Mock task board</title>
<style>body{{font:14px/1.4 system-ui,sans-serif;max-width:900px;margin:2rem auto;padding:0 1rem}}
code{{background:#f4f4f4;padding:0 .25em}}</style></head>
<body>
<h1>Mock task board</h1>
<p>POST FigCraft payload → <code>/api/tasks</code> · forwarder cards → <code>/api/cards</code> ·
JSON list → <code>GET /api/cards</code></p>
<ul style="padding:0">{body}</ul>
</body></html>"""
    return page.encode("utf-8")


class Handler(BaseHTTPRequestHandler):
    def log_message(self, fmt: str, *args) -> None:
        sys.stderr.write("%s - %s\n" % (self.address_string(), fmt % args))

    def _read_json(self) -> dict[str, Any] | None:
        length = int(self.headers.get("Content-Length", "0"))
        raw = self.rfile.read(length) if length else b"{}"
        try:
            data = json.loads(raw.decode("utf-8") or "{}")
        except (UnicodeDecodeError, json.JSONDecodeError) as e:
            self.send_error(400, explain=str(e))
            return None
        if not isinstance(data, dict):
            self.send_error(400, explain="JSON object required")
            return None
        return data

    def _send(self, status: int, body: bytes, content_type: str) -> None:
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Access-Control-Allow-Origin", "*")
        self.send_header("Access-Control-Allow-Methods", "GET, POST, PATCH, OPTIONS")
        self.send_header("Access-Control-Allow-Headers", "Content-Type")
        self.end_headers()
        self.wfile.write(body)

    def do_OPTIONS(self) -> None:  # noqa: N802
        self._send(204, b"", "text/plain")

    def do_GET(self) -> None:  # noqa: N802
        path = urlparse(self.path).path.rstrip("/") or "/"
        if path in ("/", "/index.html"):
            self._send(200, _html_page(), "text/html; charset=utf-8")
            return
        if path in ("/api/cards", "/api/tasks"):
            with _lock:
                data = json.dumps({"cards": list(_cards)}, ensure_ascii=False, indent=2).encode()
            self._send(200, data, "application/json")
            return
        if path.startswith("/api/cards/") or path.startswith("/api/tasks/"):
            # /api/tasks/{id} or /api/tasks/{id}/messages (same card JSON for GET)
            parts = [p for p in path.split("/") if p]
            if len(parts) >= 4 and parts[0] == "api" and parts[1] in ("cards", "tasks"):
                card_id = parts[2]
                with _lock:
                    card = next((c for c in _cards if c["id"] == card_id), None)
                if not card:
                    self.send_error(404)
                    return
                if len(parts) >= 4 and parts[3] == "messages":
                    msgs = card.get("messages") or []
                    self._send(200, json.dumps({"messages": msgs}, ensure_ascii=False, indent=2).encode(), "application/json")
                    return
                self._send(200, json.dumps(card, ensure_ascii=False, indent=2).encode(), "application/json")
                return
        self.send_error(404)

    def do_POST(self) -> None:  # noqa: N802
        path = urlparse(self.path).path
        parts = [p for p in path.rstrip("/").split("/") if p]
        # Append a thread message: POST /api/tasks/{id}/messages
        if len(parts) == 4 and parts[0] == "api" and parts[1] in ("cards", "tasks") and parts[3] == "messages":
            body = self._read_json()
            if body is None:
                return
            text = str(body.get("text") or "").strip()
            if not text:
                self.send_error(400, explain="text required")
                return
            role = str(body.get("role") or "user").strip().lower() or "user"
            if role not in ("user", "agent"):
                role = "user"
            author = str(body.get("author") or "")
            card_id = parts[2]
            with _lock:
                card = next((c for c in _cards if c["id"] == card_id), None)
                if not card:
                    self.send_error(404)
                    return
                msgs = card.setdefault("messages", [])
                msg = _msg(role, text, author)
                msgs.append(msg)
                if len(msgs) > 40:
                    del msgs[0 : len(msgs) - 40]
                if role == "agent":
                    card["agentReply"] = text
                snapshot = dict(card)
            print(f"MESSAGE card={card_id} role={role}: {text[:120]}", flush=True)
            self._send(201, json.dumps({"message": msg, "card": snapshot}, ensure_ascii=False).encode(), "application/json")
            return
        if path.rstrip("/") not in ("/api/tasks", "/api/cards", "/tasks", "/cards"):
            self.send_error(404)
            return
        body = self._read_json()
        if body is None:
            return
        card = _normalize(body, path)
        with _lock:
            _cards.append(card)
        _print_card(card)
        out = json.dumps(
            {"id": card["id"], "status": card["status"], "title": card["title"], "messages": card.get("messages") or []}
        ).encode()
        self._send(201, out, "application/json")

    def do_PATCH(self) -> None:  # noqa: N802
        path = urlparse(self.path).path.rstrip("/")
        parts = path.split("/")
        if len(parts) < 4 or parts[1] != "api" or parts[2] not in ("cards", "tasks"):
            self.send_error(404)
            return
        card_id = parts[3]
        body = self._read_json()
        if body is None:
            return
        with _lock:
            card = next((c for c in _cards if c["id"] == card_id), None)
            if not card:
                self.send_error(404)
                return
            if "status" in body:
                card["status"] = str(body["status"])
            if "agentReply" in body:
                reply = str(body["agentReply"])
                card["agentReply"] = reply
                msgs = card.setdefault("messages", [])
                if not any(m.get("role") == "agent" and m.get("text") == reply for m in msgs):
                    msgs.append(_msg("agent", reply, str(body.get("author") or "Agent")))
            if isinstance(body.get("messages"), list):
                card["messages"] = body["messages"][:40]
            snapshot = dict(card)
        print(f"UPDATED CARD id={card_id} status={snapshot.get('status')}", flush=True)
        self._send(200, json.dumps(snapshot, ensure_ascii=False).encode(), "application/json")


def main() -> None:
    host, _, port_s = LISTEN.partition(":")
    port = int(port_s or "9000")
    httpd = ThreadingHTTPServer((host or "127.0.0.1", port), Handler)
    print(f"mock board on http://{host}:{port}/", flush=True)
    print(f"  FigCraft URL:  http://{host}:{port}/api/tasks", flush=True)
    print(f"  forwarder URL: http://{host}:{port}/api/cards", flush=True)
    httpd.serve_forever()


if __name__ == "__main__":
    main()
