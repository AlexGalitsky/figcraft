//! Create task: send the selection and a work brief to a task board URL (`task.create`).
//!
//! Used with a same-origin bridge ([`docs/self-host-tasks.md`]) so the browser build can POST
//! without CORS. Native posts with ureq; the browser UI delivers when the command returns
//! `deliver: true`.

use serde_json::{Value, json};

use super::CommandSpec;
use crate::params::{boolean, get, req_string, targets};
use crate::{Result, Session, bad, spec};

/// Default same-origin path when Preferences leave the URL unset.
pub use crate::prefs::DEFAULT_TASK_BOARD_URL;

/// Payload format version.
const PAYLOAD_VERSION: u64 = 1;

/// Cap on the serialized `tech` block (characters of JSON).
const MAX_TECH_CHARS: usize = 48_000;

/// Most layers of design context included in `tech`.
const TECH_MAX_NODES: usize = 80;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        spec!(
            "pref.taskBoardUrl",
            "Task board URL",
            "{url?: http(s)://… or a same-origin path like /api/tasks (empty: off; omit: back to /api/tasks)} → {url, default}: where Create task POSTs the selection and brief",
            false,
            pref_task_board_url
        ),
        spec!(
            "task.create",
            "Create task",
            "{text (required), ids? (layers; default: selection), pinComment?: bool (default true: pin a comment on the first selected layer), deliver?: bool (default true on desktop: POST now; the browser build always returns deliver:true for the UI to POST)} → {ok, url, payload, posted?, status?, body?, deliver?}",
            false,
            create
        ),
    ]
}

fn pref_task_board_url(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "pref.taskBoardUrl";
    let url = match get(p, "url") {
        None => DEFAULT_TASK_BOARD_URL.to_string(),
        Some(_) => req_string(CMD, p, "url")?.trim().to_string(),
    };
    if !url.is_empty() && !task_board_url_ok(&url) {
        return Err(bad(
            CMD,
            "the task board URL is an http(s) address or a path starting with /, without spaces (it is saved with your preferences)",
        ));
    }
    s.prefs.task_board_url = url;
    s.prefs_unsaved = true;
    Ok(json!({"url": s.prefs.task_board_url, "default": DEFAULT_TASK_BOARD_URL}))
}

/// Whether `url` is safe to keep in prefs and POST to: absolute http(s) or a rooted path.
pub fn task_board_url_ok(url: &str) -> bool {
    let u = url.trim();
    if u.is_empty() || u.len() > 2000 || u.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return false;
    }
    if u.starts_with('/') {
        return !u.starts_with("//") && !u.contains('\\');
    }
    let lower = u.to_ascii_lowercase();
    (lower.starts_with("https://") || lower.starts_with("http://")) && !u.contains(['<', '>', '"'])
}

fn create(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "task.create";
    let text = req_string(CMD, p, "text")?.trim().to_string();
    if text.is_empty() {
        return Err(bad(CMD, "`text` must not be empty"));
    }
    if text.chars().count() > 8_000 {
        return Err(bad(CMD, "`text` is too long (at most 8000 characters)"));
    }
    let url = s.prefs.task_board_url.trim().to_string();
    if url.is_empty() {
        return Err(bad(CMD, "set a task board URL in Preferences (or the page's figcraft-task-url meta)"));
    }
    if !task_board_url_ok(&url) {
        return Err(bad(CMD, "the task board URL is not a valid http(s) address or path"));
    }
    let ids = targets(s, p);
    if ids.is_empty() {
        return Err(bad(CMD, "select at least one layer, or pass `ids`"));
    }
    let payload = build_payload(s, &text, &ids)?;
    let pin = boolean(p, "pinComment").unwrap_or(true);
    // Default true: desktop POSTs in-engine; the browser UI finishes the POST when `deliver` is true.
    let deliver = boolean(p, "deliver").unwrap_or(true);

    #[cfg(target_arch = "wasm32")]
    {
        // The browser UI POSTs (same-origin fetch); engine has no generic HTTP there.
        return Ok(json!({
            "ok": true,
            "deliver": deliver,
            "url": url,
            "payload": payload,
            "posted": false,
            "pinComment": pin,
        }));
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        if !deliver {
            return Ok(json!({
                "ok": true,
                "deliver": false,
                "url": url,
                "payload": payload,
                "posted": false,
            }));
        }
        let publish = s.prefs.publish_server.clone();
        let post_url = absolute_board_url(&url, &publish).map_err(|e| bad(CMD, e))?;
        let response = post_json(&post_url, &payload).map_err(|e| bad(CMD, e))?;
        let board_id = response.get("id").and_then(|v| v.as_str()).map(str::to_owned);
        if pin {
            pin_task_comment(s, &ids, &text, board_id.as_deref());
        }
        s.message = Some("Task created".into());
        Ok(json!({
            "ok": true,
            "url": url,
            "postedUrl": post_url,
            "payload": payload,
            "posted": true,
            "status": response.get("status").cloned().unwrap_or(json!(null)),
            "body": response.get("body").cloned().unwrap_or(Value::Null),
        }))
    }
}

/// Turn a same-origin path into an absolute URL using the online sharing server's host.
#[cfg(not(target_arch = "wasm32"))]
fn absolute_board_url(url: &str, publish_server: &str) -> std::result::Result<String, String> {
    if url.starts_with("http://") || url.starts_with("https://") {
        return Ok(url.to_string());
    }
    if !url.starts_with('/') {
        return Err("the task board URL must be http(s) or a path starting with /".into());
    }
    let origin = http_origin(publish_server).ok_or_else(|| {
        "a path task board URL needs an absolute http(s) URL on desktop, or a Server for online sharing to derive the host from".to_string()
    })?;
    Ok(format!("{origin}{url}"))
}

/// `wss://host/path/` → `https://host`; `ws://host:port/` → `http://host:port`.
#[cfg(not(target_arch = "wasm32"))]
fn http_origin(server: &str) -> Option<String> {
    let s = server.trim();
    let (http, rest) = if let Some(r) = s.strip_prefix("wss://") {
        ("https://", r)
    } else {
        let r = s.strip_prefix("ws://")?;
        ("http://", r)
    };
    let host = rest.split('/').next().filter(|h| !h.is_empty())?;
    Some(format!("{http}{host}"))
}

/// Selection, file session info and a capped design context for the task board.
pub fn build_payload(s: &mut Session, text: &str, ids: &[figcraft_doc::NodeId]) -> Result<Value> {
    let doc = s.doc()?;
    let selection: Vec<Value> = ids
        .iter()
        .filter_map(|id| {
            let n = doc.node(*id)?;
            Some(json!({"id": id.to_string(), "name": n.name, "type": n.kind.type_name()}))
        })
        .collect();
    if selection.is_empty() {
        return Err(bad("task.create", "none of the ids are layers in the open file"));
    }
    let page_id = s.page()?;
    let page = doc.node(page_id).map(|n| json!({"id": page_id.to_string(), "name": n.name})).unwrap_or(json!({"id": page_id.to_string()}));
    let file = file_info(s);
    let tech = tech_context(s, ids);
    let author = s.prefs.user_name.clone();
    let created = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    Ok(json!({
        "version": PAYLOAD_VERSION,
        "text": text,
        "selection": selection,
        "page": page,
        "file": file,
        "tech": tech,
        "author": author,
        "createdAt": created,
    }))
}

fn file_info(s: &Session) -> Value {
    let name = s.doc().ok().map(|d| d.name.clone()).unwrap_or_default();
    let summary = s.live_summary();
    let session = summary.get("status").and_then(|v| v.as_str()) == Some("live")
        || summary.get("status").and_then(|v| v.as_str()) == Some("connecting")
        || summary.get("session").is_some();
    let share = summary.get("share");
    let published = summary.get("published");
    let edit =
        share.and_then(|sh| sh.get("editLink")).and_then(|v| v.as_str()).or_else(|| published.and_then(|p| p.get("edit")).and_then(|v| v.as_str()));
    let view =
        share.and_then(|sh| sh.get("viewLink")).and_then(|v| v.as_str()).or_else(|| published.and_then(|p| p.get("view")).and_then(|v| v.as_str()));
    let server = published
        .and_then(|p| p.get("server"))
        .and_then(|v| v.as_str())
        .or_else(|| summary.get("address").and_then(|v| v.as_str()))
        .filter(|u| !u.is_empty())
        .or_else(|| {
            let u = s.prefs.publish_server.trim();
            (!u.is_empty()).then_some(u)
        });
    let file_id = published.and_then(|p| p.get("file")).and_then(|v| v.as_str());
    json!({
        "name": name,
        "session": session,
        "server": server,
        "fileId": file_id,
        "editLink": edit,
        "viewLink": view,
    })
}

fn tech_context(s: &mut Session, ids: &[figcraft_doc::NodeId]) -> Value {
    let ids_json: Vec<Value> = ids.iter().map(|id| json!(id.to_string())).collect();
    match s.execute(
        "inspect.designContext",
        &json!({
            "ids": ids_json,
            "depth": 4,
            "maxNodes": TECH_MAX_NODES,
        }),
    ) {
        Ok(mut ctx) => {
            trim_tech(&mut ctx);
            ctx
        }
        Err(e) => json!({"error": e.to_string()}),
    }
}

fn trim_tech(ctx: &mut Value) {
    let Ok(text) = serde_json::to_string(ctx) else { return };
    if text.len() <= MAX_TECH_CHARS {
        return;
    }
    // Drop heavy joined tables first, then note the cut.
    if let Some(obj) = ctx.as_object_mut() {
        for key in ["assets", "fonts", "styles", "variables", "components"] {
            obj.remove(key);
        }
        obj.insert("truncated".into(), json!(true));
    }
    let Ok(again) = serde_json::to_string(ctx) else { return };
    if again.len() > MAX_TECH_CHARS {
        *ctx = json!({
            "truncated": true,
            "note": "design context was too large for the task payload",
        });
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn post_json(url: &str, body: &Value) -> std::result::Result<Value, String> {
    use std::io::Read;
    let bytes = serde_json::to_vec(body).map_err(|e| e.to_string())?;
    let agent = ureq::Agent::config_builder()
        .timeout_connect(Some(std::time::Duration::from_secs(5)))
        .timeout_global(Some(std::time::Duration::from_secs(20)))
        .http_status_as_error(false)
        .build()
        .new_agent();
    let mut resp = agent
        .post(url)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .send(bytes.as_slice())
        .map_err(|e| format!("couldn't reach the task board: {e}"))?;
    let status = resp.status().as_u16();
    let mut buf = Vec::new();
    resp.body_mut().with_config().reader().take(1 << 20).read_to_end(&mut buf).map_err(|e| e.to_string())?;
    let parsed: Value = serde_json::from_slice(&buf).unwrap_or_else(|_| json!({"raw": String::from_utf8_lossy(&buf)}));
    if !(200..300).contains(&status) {
        return Err(format!("task board returned HTTP {status}: {}", String::from_utf8_lossy(&buf).chars().take(200).collect::<String>()));
    }
    Ok(json!({"status": status, "body": parsed, "id": parsed.get("id").cloned()}))
}

#[cfg(not(target_arch = "wasm32"))]
fn pin_task_comment(s: &mut Session, ids: &[figcraft_doc::NodeId], text: &str, board_id: Option<&str>) {
    let Some(&anchor) = ids.first() else { return };
    let mut msg = format!("Task: {text}");
    if let Some(id) = board_id.filter(|s| !s.is_empty()) {
        msg.push_str(&format!("\nBoard: {id}"));
    }
    let _ = s.execute("comment.add", &json!({"anchor": true, "within": anchor.to_string(), "text": msg, "x": 0.0, "y": 0.0}));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Session;
    use serde_json::json;

    fn session_with_rect() -> (Session, figcraft_doc::NodeId) {
        let mut s = Session::new();
        let made = s.execute("node.create", &json!({"type": "rectangle", "name": "Rect", "x": 10, "y": 20, "width": 100, "height": 40})).unwrap();
        let id = crate::params::id_of(&made["id"]).expect("node.create id");
        s.execute("select.set", &json!({"ids": [id.to_string()]})).unwrap();
        (s, id)
    }

    #[test]
    fn task_board_url_accepts_paths_and_http() {
        assert!(task_board_url_ok("/api/tasks"));
        assert!(task_board_url_ok("https://board.example/api/cards"));
        assert!(task_board_url_ok("http://127.0.0.1:9000/cards"));
        assert!(!task_board_url_ok(""));
        assert!(!task_board_url_ok("//evil"));
        assert!(!task_board_url_ok("ftp://x"));
        assert!(!task_board_url_ok("javascript:alert(1)"));
        assert!(!task_board_url_ok("/api/tasks with space"));
    }

    #[test]
    fn pref_sets_and_resets_task_board_url() {
        let mut s = Session::new();
        assert_eq!(s.prefs.task_board_url, DEFAULT_TASK_BOARD_URL);
        s.execute("pref.taskBoardUrl", &json!({"url": "https://board.example/t"})).unwrap();
        assert_eq!(s.prefs.task_board_url, "https://board.example/t");
        s.execute("pref.taskBoardUrl", &json!({"url": ""})).unwrap();
        assert!(s.prefs.task_board_url.is_empty());
        s.execute("pref.taskBoardUrl", &json!({})).unwrap();
        assert_eq!(s.prefs.task_board_url, DEFAULT_TASK_BOARD_URL);
        assert!(s.execute("pref.taskBoardUrl", &json!({"url": "not-a-url"})).is_err());
    }

    #[test]
    fn create_refuses_empty_selection_and_empty_text() {
        let mut s = Session::new();
        s.prefs.task_board_url = "/api/tasks".into();
        assert!(s.execute("task.create", &json!({"text": "do it"})).is_err());
        let (mut s, _) = session_with_rect();
        s.prefs.task_board_url = "/api/tasks".into();
        assert!(s.execute("task.create", &json!({"text": "  "})).is_err());
    }

    #[test]
    fn create_refuses_without_board_url() {
        let (mut s, _) = session_with_rect();
        s.prefs.task_board_url.clear();
        let err = s.execute("task.create", &json!({"text": "do it"})).unwrap_err().to_string();
        assert!(err.contains("task board URL"), "{err}");
    }

    #[test]
    fn payload_includes_selection_text_and_tech() {
        let (mut s, id) = session_with_rect();
        s.prefs.task_board_url = "/api/tasks".into();
        let payload = build_payload(&mut s, "nudge the button", &[id]).unwrap();
        assert_eq!(payload["version"], PAYLOAD_VERSION);
        assert_eq!(payload["text"], "nudge the button");
        assert_eq!(payload["selection"][0]["id"], id.to_string());
        assert_eq!(payload["selection"][0]["name"], "Rect");
        assert!(payload.get("tech").is_some());
        assert!(payload.get("file").is_some());
        assert!(payload.get("createdAt").and_then(|v| v.as_str()).is_some_and(|t| t.contains('T')));
    }

    #[test]
    fn create_with_deliver_false_returns_payload_without_posting() {
        let (mut s, _) = session_with_rect();
        s.prefs.task_board_url = "/api/tasks".into();
        let out = s.execute("task.create", &json!({"text": "ship it", "deliver": false})).unwrap();
        assert_eq!(out["ok"], true);
        assert_eq!(out["posted"], false);
        assert_eq!(out["payload"]["text"], "ship it");
        assert_eq!(out["url"], "/api/tasks");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn relative_board_url_uses_publish_server_host() {
        assert_eq!(http_origin("wss://figcraft.example.com/"), Some("https://figcraft.example.com".into()));
        assert_eq!(http_origin("ws://127.0.0.1:47900/"), Some("http://127.0.0.1:47900".into()));
        assert_eq!(absolute_board_url("/api/tasks", "wss://figcraft.example.com/").unwrap(), "https://figcraft.example.com/api/tasks");
        assert_eq!(absolute_board_url("https://board.example/t", "wss://figcraft.example.com/").unwrap(), "https://board.example/t");
    }
}
