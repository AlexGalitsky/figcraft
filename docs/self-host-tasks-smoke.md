# Smoke: Create task → board → agent → browser

Use after deploying per [self-host-tasks.md](self-host-tasks.md).

| Step | Expect |
|---|---|
| `https://HOST/app/` loads | Editor, WebGPU/WebGL2 |
| Meta `figcraft-server` / `figcraft-task-url` | Preferences show task URL `/api/tasks` |
| File on server opened (team / join) | Live badge / online |
| Select layer → Create task… → text → Create task | Toast "Task created"; optional pin comment |
| `forward.py` / board API | Card with selection ids, `editLink`, `tech` |
| Agent MCP `collab.join` + edits + `comment.add` | Layers update in the open browser tab; Agent comment visible |

Automated: `cargo test -p figcraft-engine task:: --lib` and `cargo test -p figcraft-ui-egui menu_entries_collect --lib`.
