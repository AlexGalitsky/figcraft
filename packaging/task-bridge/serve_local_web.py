#!/usr/bin/env python3
"""Serve dist/web for local Create-task checks and proxy /api/* to the mock board.

Also injects a floating “Simulate agent” panel (needs window.figcraft via data-control).

  python3 packaging/task-bridge/mock_board.py
  cd apps/figcraft-web && trunk build --release
  python3 packaging/task-bridge/serve_local_web.py

Open http://127.0.0.1:8767/ — Create task → mock; then “Simulate agent reply”.
"""

from __future__ import annotations

import os
import sys
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen

ROOT = Path(__file__).resolve().parents[2]
DIST = Path(os.environ.get("FIGCRAFT_WEB_DIST", ROOT / "dist" / "web"))
LISTEN = os.environ.get("FIGCRAFT_WEB_LISTEN", "127.0.0.1:8767")
MOCK = os.environ.get("MOCK_BOARD_URL", "http://127.0.0.1:9000").rstrip("/")

TASK_META = '<meta name="figcraft-task-url" content="/api/tasks">'

AGENT_PANEL = r"""
<style id="figcraft-agent-sim-css">
#figcraft-agent-sim {
  position: fixed; z-index: 2147483646; right: 12px; bottom: 12px; width: 320px;
  font: 13px/1.35 system-ui, sans-serif; color: #111; background: #fff;
  border: 1px solid #c8c8c8; border-radius: 10px; box-shadow: 0 8px 28px rgba(0,0,0,.18);
  padding: 10px 12px 12px; pointer-events: auto;
}
#figcraft-agent-sim h2 { margin: 0 0 6px; font-size: 13px; font-weight: 650; }
#figcraft-agent-sim .meta { color: #555; font-size: 12px; margin: 0 0 8px; word-break: break-word; }
#figcraft-agent-sim button {
  display: block; width: 100%; margin: 4px 0 0; padding: 8px 10px; border-radius: 8px;
  border: 1px solid #222; background: #111; color: #fff; cursor: pointer; font: inherit;
}
#figcraft-agent-sim button.secondary { background: #fff; color: #111; }
#figcraft-agent-sim button:disabled { opacity: .45; cursor: default; }
#figcraft-agent-sim .ok { color: #0a7; } #figcraft-agent-sim .err { color: #c22; }
</style>
<div id="figcraft-agent-sim" role="region" aria-label="Simulate agent">
  <h2>Simulate agent</h2>
  <p class="meta" id="figcraft-agent-sim-status">Waiting for window.figcraft…</p>
  <button type="button" id="figcraft-agent-sim-run" disabled>Post agent reply into task pin</button>
  <button type="button" class="secondary" id="figcraft-agent-sim-refresh" disabled>Refresh task list</button>
</div>
<script id="figcraft-agent-sim-js">
(function () {
  const statusEl = document.getElementById("figcraft-agent-sim-status");
  const runBtn = document.getElementById("figcraft-agent-sim-run");
  const refreshBtn = document.getElementById("figcraft-agent-sim-refresh");
  let latest = null;

  function setStatus(html, cls) {
    statusEl.className = "meta" + (cls ? " " + cls : "");
    statusEl.innerHTML = html;
  }

  function fig() {
    return window.figcraft || null;
  }

  async function waitFig(ms) {
    const t0 = Date.now();
    while (Date.now() - t0 < ms) {
      if (fig() && typeof fig().execute === "function") return fig();
      await new Promise((r) => setTimeout(r, 200));
    }
    return null;
  }

  async function loadLatest() {
    const res = await fetch("/api/cards");
    if (!res.ok) throw new Error("GET /api/cards HTTP " + res.status);
    const data = await res.json();
    const cards = (data.cards || []).filter((c) => c.status === "open");
    latest = cards.length ? cards[cards.length - 1] : null;
    if (!latest) {
      setStatus("No open cards on the mock board. Create a task first.");
      runBtn.disabled = !fig();
      return;
    }
    const sel = ((latest.payload || {}).selection || []).map((s) => s.name || s.id).join(", ");
    setStatus(
      "Open task <strong>#" + latest.id + "</strong>: " +
      escapeHtml(latest.title || "") +
      (sel ? "<br>selection: " + escapeHtml(sel) : "")
    );
    runBtn.disabled = !fig();
  }

  function escapeHtml(s) {
    return String(s).replace(/[&<>"']/g, (c) => ({
      "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;"
    })[c]);
  }

  async function simulate() {
    const api = fig();
    if (!api) {
      setStatus("window.figcraft missing — open with control enabled.", "err");
      return;
    }
    if (!latest) await loadLatest();
    if (!latest) return;
    runBtn.disabled = true;
    setStatus("Posting agent reply for #" + latest.id + "…");
    const payload = latest.payload || {};
    const reply =
      "Done (mock agent).\n" +
      "Task #" + latest.id + ": " + (payload.text || latest.title || "") + "\n" +
      "I would edit the selection and sync via MCP in production.";
    try {
      await fetch("/api/cards/" + encodeURIComponent(latest.id) + "/messages", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ role: "agent", text: reply, author: "Mock Agent" })
      });
      await fetch("/api/cards/" + encodeURIComponent(latest.id), {
        method: "PATCH",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ status: "done" })
      });
      const card = await (await fetch("/api/cards/" + encodeURIComponent(latest.id))).json();
      const pins = await api.execute("task.pin.list", {});
      const list = (pins && pins.pins) || [];
      const pin = list.find((p) => p && String(p.boardId) === String(latest.id));
      if (pin && pin.id) {
        await api.execute("task.pin.set", {
          id: pin.id,
          status: card.status || "done",
          messages: card.messages || []
        });
        setStatus(
          "Agent reply on task #" + latest.id + " pulled into pin <strong>" + pin.id + "</strong>. Click the diamond pin.",
          "ok"
        );
      } else {
        setStatus(
          "Agent reply stored on board #" + latest.id + ". Open the pin and press Refresh if it is already on the canvas.",
          "ok"
        );
      }
      latest.status = "done";
      await loadLatest();
    } catch (e) {
      setStatus("Failed: " + (e && e.message ? e.message : e), "err");
    } finally {
      runBtn.disabled = !fig();
    }
  }

  refreshBtn.onclick = () => loadLatest().catch((e) => setStatus(String(e), "err"));
  runBtn.onclick = () => simulate();

  waitFig(120000).then((api) => {
    if (!api) {
      setStatus("window.figcraft never appeared. Hard-refresh http://127.0.0.1:8767/", "err");
      return;
    }
    refreshBtn.disabled = false;
    setStatus("Control API ready. Loading open tasks…");
    return loadLatest();
  }).catch((e) => setStatus(String(e), "err"));
})();
</script>
"""


class Handler(SimpleHTTPRequestHandler):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=str(DIST), **kwargs)

    def log_message(self, fmt: str, *args) -> None:
        sys.stderr.write("%s - %s\n" % (self.address_string(), fmt % args))

    def do_OPTIONS(self) -> None:  # noqa: N802
        if self.path.startswith("/api/"):
            self.send_response(204)
            self.send_header("Access-Control-Allow-Origin", "*")
            self.send_header("Access-Control-Allow-Methods", "GET, POST, PATCH, OPTIONS")
            self.send_header("Access-Control-Allow-Headers", "Content-Type")
            self.end_headers()
            return
        self.send_error(404)

    def do_GET(self) -> None:  # noqa: N802
        path = self.path.split("?", 1)[0]
        if path.startswith("/api/"):
            self._proxy("GET")
            return
        if path in ("/", "/index.html"):
            self._index()
            return
        return super().do_GET()

    def do_POST(self) -> None:  # noqa: N802
        if self.path.split("?", 1)[0].startswith("/api/"):
            self._proxy("POST")
            return
        self.send_error(404)

    def do_PATCH(self) -> None:  # noqa: N802
        if self.path.split("?", 1)[0].startswith("/api/"):
            self._proxy("PATCH")
            return
        self.send_error(404)

    def _index(self) -> None:
        index = DIST / "index.html"
        if not index.is_file():
            self.send_error(404, explain=f"missing {index}; run trunk build --release in apps/figcraft-web")
            return
        text = index.read_text(encoding="utf-8")
        if "figcraft-task-url" not in text:
            text = text.replace("<head>", f"<head>\n  {TASK_META}", 1)
        # Enable window.figcraft without requiring ?control in the URL.
        if 'id="figcraft_canvas"' in text and "data-control" not in text:
            text = text.replace('<canvas id="figcraft_canvas"', '<canvas id="figcraft_canvas" data-control', 1)
        if "figcraft-agent-sim" not in text:
            text = text.replace("</body>", AGENT_PANEL + "\n</body>", 1)
        data = text.encode("utf-8")
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Cache-Control", "no-cache")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def _proxy(self, method: str) -> None:
        path = self.path  # keep query if any
        length = int(self.headers.get("Content-Length", "0"))
        body = self.rfile.read(length) if length else None
        url = f"{MOCK}{path}"
        req = Request(url, data=body, method=method)
        ctype = self.headers.get("Content-Type")
        if ctype:
            req.add_header("Content-Type", ctype)
        req.add_header("Accept", self.headers.get("Accept", "application/json"))
        try:
            with urlopen(req, timeout=30) as resp:
                out = resp.read()
                status = getattr(resp, "status", 200)
                out_type = resp.headers.get("Content-Type", "application/json")
        except HTTPError as e:
            out = e.read() or b"{}"
            status = e.code
            out_type = "application/json"
        except URLError as e:
            self.send_error(502, explain=str(e.reason))
            return
        self.send_response(status)
        self.send_header("Content-Type", out_type)
        self.send_header("Content-Length", str(len(out)))
        self.end_headers()
        self.wfile.write(out)


def main() -> None:
    if not DIST.is_dir():
        sys.stderr.write(f"missing {DIST}\nbuild first: cd apps/figcraft-web && trunk build --release\n")
        sys.exit(1)
    host, _, port_s = LISTEN.partition(":")
    port = int(port_s or "8767")
    httpd = ThreadingHTTPServer((host or "127.0.0.1", port), Handler)
    print(f"FigCraft web  http://{host}:{port}/", flush=True)
    print(f"  /api/*  →  {MOCK}", flush=True)
    print("  Simulate agent panel injected (data-control on canvas)", flush=True)
    httpd.serve_forever()


if __name__ == "__main__":
    main()
