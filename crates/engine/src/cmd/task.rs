//! Create task: send the selection and a work brief to a task board URL (`task.create`), and keep
//! synced task pins on the canvas (`task.pin.*`) via document plugin data so live sessions share them.
//!
//! Used with a same-origin bridge ([`docs/self-host-tasks.md`]) so the browser build can POST
//! without CORS. Native posts with ureq; the browser UI delivers when the command returns
//! `deliver: true`.

use figcraft_doc::{Document, NodeId, TaskPin, TaskPinMessage, geom, messages_from_board};
use serde_json::{Value, json};

use super::CommandSpec;
use crate::params::{boolean, get, id, id_of, num, req_string, string, targets};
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
            "{text (required), ids? (layers; default: selection), pin?: bool (default true: place a task pin on the first selected layer; pinComment is accepted as an alias), deliver?: bool (default true on desktop: POST now; the browser build always returns deliver:true for the UI to POST)} → {ok, url, payload, posted?, status?, body?, deliver?, pin?}",
            false,
            create
        ),
        spec!(
            "task.pin.add",
            "Add task pin",
            "{title, x?, y?, page?, anchor? (node id; true = first id / selection), ids?, boardId?, status?, url?, id?} → {id}: place a task pin (synced through the live file)",
            true,
            pin_add
        ),
        spec!(
            "task.pin.list",
            "List task pins",
            "{page?} → {pins: [{id, page, x, y, anchor?, title, boardId, status, url?, created, author}]}",
            false,
            pin_list
        ),
        spec!(
            "task.pin.set",
            "Update task pin",
            "{id, title?, boardId?, status?, url? (null clears), messages? (replace thread), x?, y?, page?, anchor? (null clears)} → {id}",
            true,
            pin_set
        ),
        spec!("task.pin.remove", "Remove task pin", "{id} → {ok}", true, pin_remove),
        spec!(
            "task.pin.refresh",
            "Refresh task pin from the board",
            "{id} → {id, status?, title?, url?, messages?, refreshed}: GET the board for this pin's boardId and update the pin (desktop only; browser UI fetches)",
            true,
            pin_refresh
        ),
        spec!(
            "task.pin.reply",
            "Reply on a task pin",
            "{id, text (required)} → {id, messages, deliver?, url?, body?}: append a user correction to the pin and POST it to the board (browser returns deliver:true for the UI to POST)",
            true,
            pin_reply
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
    // `pinComment` kept as an alias so older UI / scripts still request a marker.
    let pin = boolean(p, "pin").or_else(|| boolean(p, "pinComment")).unwrap_or(true);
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
            "pin": pin,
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
                "pin": pin,
            }));
        }
        let publish = s.prefs.publish_server.clone();
        let post_url = absolute_board_url(&url, &publish).map_err(|e| bad(CMD, e))?;
        let response = post_json(&post_url, &payload).map_err(|e| bad(CMD, e))?;
        let body = response.get("body").cloned().unwrap_or(Value::Null);
        let board_id = body.get("id").and_then(|v| v.as_str()).or_else(|| response.get("id").and_then(|v| v.as_str()));
        let status = body.get("status").and_then(|v| v.as_str()).unwrap_or("open");
        let board_url = body.get("url").and_then(|v| v.as_str());
        let pin_id = if pin { Some(add_pin_for_selection(s, &ids, &text, board_id, status, board_url)?) } else { None };
        s.message = Some("Task created".into());
        Ok(json!({
            "ok": true,
            "url": url,
            "postedUrl": post_url,
            "payload": payload,
            "posted": true,
            "status": response.get("status").cloned().unwrap_or(json!(null)),
            "body": body,
            "pin": pin_id,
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

fn pin_add(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "task.pin.add";
    let title = req_string(CMD, p, "title")?.trim().to_string();
    if title.is_empty() {
        return Err(bad(CMD, "`title` must not be empty"));
    }
    if title.chars().count() > 8_000 {
        return Err(bad(CMD, "`title` is too long (at most 8000 characters)"));
    }
    let ids = targets(s, p);
    let page = id(p, "page").unwrap_or(s.page()?);
    let doc = s.doc()?;
    if !doc.pages.contains(&page) {
        return Err(bad(CMD, format!("{page} is not a page")));
    }
    let (x, y, anchor) = pin_placement(doc, page, p, &ids)?;
    let board_id = string(p, "boardId").unwrap_or_default().trim().to_string();
    let status = string(p, "status").unwrap_or_else(|| "open".into()).trim().to_string();
    let url = match get(p, "url") {
        Some(Value::Null) | None => None,
        Some(v) => v.as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
    };
    let id = match string(p, "id") {
        Some(id) if !id.trim().is_empty() => id.trim().to_string(),
        _ => doc.next_task_pin_id(),
    };
    let created = now_secs();
    let author = s.prefs.user_name.clone();
    let mut pin = TaskPin {
        id: id.clone(),
        page,
        x,
        y,
        anchor,
        title: title.clone(),
        board_id,
        status,
        url,
        created,
        author: author.clone(),
        messages: Vec::new(),
    };
    pin.push_message(TaskPinMessage::user(author, title, created));
    if let Some(msgs) = parse_messages_param(p) {
        pin.set_messages(msgs);
    }
    s.doc_mut()?.put_task_pin(pin).map_err(|e| bad(CMD, e))?;
    Ok(json!({"id": id}))
}

fn pin_list(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "task.pin.list";
    let page = id(p, "page");
    let pins: Vec<Value> = s.doc()?.task_pins().into_iter().filter(|pin| page.is_none_or(|pg| pin.page == pg)).map(pin_json).collect();
    let _ = CMD;
    Ok(json!({"pins": pins}))
}

fn pin_set(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "task.pin.set";
    let pin_id = req_string(CMD, p, "id")?.trim().to_string();
    if pin_id.is_empty() {
        return Err(bad(CMD, "`id` must not be empty"));
    }
    let mut pin = s.doc()?.task_pin(&pin_id).ok_or_else(|| bad(CMD, "no task pin"))?;
    if let Some(t) = string(p, "title") {
        let t = t.trim().to_string();
        if t.is_empty() {
            return Err(bad(CMD, "`title` must not be empty"));
        }
        pin.title = t;
    }
    if get(p, "boardId").is_some() {
        pin.board_id = string(p, "boardId").unwrap_or_default().trim().to_string();
    }
    if get(p, "status").is_some() {
        pin.status = string(p, "status").unwrap_or_default().trim().to_string();
    }
    if let Some(v) = get(p, "url") {
        pin.url = match v {
            Value::Null => None,
            Value::String(s) if s.trim().is_empty() => None,
            Value::String(s) => Some(s.trim().to_string()),
            _ => return Err(bad(CMD, "`url` must be a string or null")),
        };
    }
    if get(p, "messages").is_some() {
        pin.set_messages(parse_messages_param(p).unwrap_or_default());
    }
    if let (Some(x), Some(y)) = (num(p, "x"), num(p, "y")) {
        let page = id(p, "page").unwrap_or(pin.page);
        let doc = s.doc()?;
        if !doc.pages.contains(&page) {
            return Err(bad(CMD, format!("{page} is not a page")));
        }
        let anchor = match get(p, "anchor") {
            Some(Value::Null) => None,
            Some(v) => id_of(v).or(pin.anchor),
            None => pin.anchor,
        };
        let (lx, ly) = local(doc, anchor, x, y);
        pin.page = page;
        pin.x = lx;
        pin.y = ly;
        pin.anchor = anchor.filter(|a| doc.node(*a).is_some());
    } else if let Some(v) = get(p, "anchor") {
        pin.anchor = match v {
            Value::Null => None,
            other => id_of(other),
        };
    }
    if let Some(page) = id(p, "page") {
        if !s.doc()?.pages.contains(&page) {
            return Err(bad(CMD, format!("{page} is not a page")));
        }
        pin.page = page;
    }
    s.doc_mut()?.put_task_pin(pin).map_err(|e| bad(CMD, e))?;
    Ok(json!({"id": pin_id}))
}

fn pin_remove(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "task.pin.remove";
    let pin_id = req_string(CMD, p, "id")?.trim().to_string();
    if pin_id.is_empty() {
        return Err(bad(CMD, "`id` must not be empty"));
    }
    if !s.doc_mut()?.remove_task_pin(&pin_id) {
        return Err(bad(CMD, "no task pin"));
    }
    Ok(json!({"ok": true}))
}

fn pin_refresh(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "task.pin.refresh";
    let pin_id = req_string(CMD, p, "id")?.trim().to_string();
    if pin_id.is_empty() {
        return Err(bad(CMD, "`id` must not be empty"));
    }
    let pin = s.doc()?.task_pin(&pin_id).ok_or_else(|| bad(CMD, "no task pin"))?;
    if pin.board_id.is_empty() {
        return Err(bad(CMD, "this pin has no board id to refresh"));
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, pin);
        return Err(bad(CMD, "refresh the pin from the board in the browser UI"));
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let url = s.prefs.task_board_url.trim().to_string();
        if url.is_empty() || !task_board_url_ok(&url) {
            return Err(bad(CMD, "set a task board URL in Preferences before refreshing"));
        }
        let publish = s.prefs.publish_server.clone();
        let base = absolute_board_url(&url, &publish).map_err(|e| bad(CMD, e))?;
        let get_url = board_item_url(&base, &pin.board_id);
        let card = get_json(&get_url).map_err(|e| bad(CMD, e))?;
        let mut pin = pin;
        apply_board_card(&mut pin, &card);
        let out = json!({
            "id": pin_id,
            "status": pin.status,
            "title": pin.title,
            "url": pin.url,
            "messages": messages_json(&pin.messages),
            "refreshed": true,
        });
        s.doc_mut()?.put_task_pin(pin).map_err(|e| bad(CMD, e))?;
        Ok(out)
    }
}

fn pin_reply(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "task.pin.reply";
    let pin_id = req_string(CMD, p, "id")?.trim().to_string();
    if pin_id.is_empty() {
        return Err(bad(CMD, "`id` must not be empty"));
    }
    let text = req_string(CMD, p, "text")?.trim().to_string();
    if text.is_empty() {
        return Err(bad(CMD, "`text` must not be empty"));
    }
    if text.chars().count() > figcraft_doc::task_pin::MAX_TASK_PIN_MESSAGE_CHARS {
        return Err(bad(CMD, format!("`text` is too long (at most {} characters)", figcraft_doc::task_pin::MAX_TASK_PIN_MESSAGE_CHARS)));
    }
    let mut pin = s.doc()?.task_pin(&pin_id).ok_or_else(|| bad(CMD, "no task pin"))?;
    if pin.board_id.is_empty() {
        return Err(bad(CMD, "this pin has no board id"));
    }
    let author = s.prefs.user_name.clone();
    let msg = TaskPinMessage::user(&author, &text, now_secs());
    pin.push_message(msg);
    let board_url = s.prefs.task_board_url.trim().to_string();

    #[cfg(target_arch = "wasm32")]
    {
        s.doc_mut()?.put_task_pin(pin.clone()).map_err(|e| bad(CMD, e))?;
        let post_url = format!("{}/{}/messages", board_url.trim_end_matches('/'), pin.board_id);
        return Ok(json!({
            "id": pin_id,
            "messages": messages_json(&pin.messages),
            "deliver": true,
            "url": post_url,
            "body": {"role": "user", "text": text, "author": author},
        }));
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        if board_url.is_empty() || !task_board_url_ok(&board_url) {
            return Err(bad(CMD, "set a task board URL in Preferences before replying"));
        }
        let publish = s.prefs.publish_server.clone();
        let base = absolute_board_url(&board_url, &publish).map_err(|e| bad(CMD, e))?;
        let post_url = format!("{}/{}/messages", base.trim_end_matches('/'), pin.board_id);
        let posted = post_json_body(&post_url, &json!({"role": "user", "text": text, "author": author})).map_err(|e| bad(CMD, e))?;
        if let Some(card) = posted.get("card") {
            apply_board_card(&mut pin, card);
        }
        s.doc_mut()?.put_task_pin(pin.clone()).map_err(|e| bad(CMD, e))?;
        Ok(json!({
            "id": pin_id,
            "messages": messages_json(&pin.messages),
            "posted": true,
            "body": posted,
        }))
    }
}

/// Place a pin at the first selected layer (page centre of its box, anchored to that layer).
#[cfg(not(target_arch = "wasm32"))]
fn add_pin_for_selection(s: &mut Session, ids: &[NodeId], title: &str, board_id: Option<&str>, status: &str, url: Option<&str>) -> Result<String> {
    let Some(&anchor) = ids.first() else {
        return Err(bad("task.create", "select at least one layer to pin"));
    };
    let doc = s.doc()?;
    let page = doc.page_of(anchor).ok_or_else(|| bad("task.create", "the selection is not on a page"))?;
    let (x, y) = layer_page_point(doc, anchor);
    let (lx, ly) = local(doc, Some(anchor), x, y);
    let id = doc.next_task_pin_id();
    let created = now_secs();
    let author = s.prefs.user_name.clone();
    let mut pin = TaskPin {
        id: id.clone(),
        page,
        x: lx,
        y: ly,
        anchor: Some(anchor),
        title: title.to_string(),
        board_id: board_id.unwrap_or("").to_string(),
        status: status.to_string(),
        url: url.map(str::to_owned),
        created,
        author: author.clone(),
        messages: Vec::new(),
    };
    pin.push_message(TaskPinMessage::user(author, title, created));
    s.doc_mut()?.put_task_pin(pin).map_err(|e| bad("task.create", e))?;
    Ok(id)
}

fn pin_placement(doc: &Document, page: NodeId, p: &Value, ids: &[NodeId]) -> Result<(f64, f64, Option<NodeId>)> {
    const CMD: &str = "task.pin.add";
    let anchor = match get(p, "anchor") {
        Some(Value::Bool(true)) => ids.first().copied().filter(|a| doc.page_of(*a) == Some(page)),
        Some(v) => id_of(v).filter(|a| *a != page && doc.page_of(*a) == Some(page)),
        None => ids.first().copied().filter(|a| doc.page_of(*a) == Some(page)),
    };
    let (x, y) = match (num(p, "x"), num(p, "y")) {
        (Some(x), Some(y)) => (x, y),
        (None, None) => match anchor {
            Some(a) => layer_page_point(doc, a),
            None => (0.0, 0.0),
        },
        _ => return Err(bad(CMD, "pass both `x` and `y`, or neither")),
    };
    let (lx, ly) = local(doc, anchor, x, y);
    Ok((lx, ly, anchor))
}

fn layer_page_point(doc: &Document, id: NodeId) -> (f64, f64) {
    if let Some(r) = doc.world_bounds(id) {
        let c = r.center();
        return (c.x, c.y);
    }
    let p = doc.world_transform(id) * geom::Point::new(0.0, 0.0);
    (p.x, p.y)
}

fn local(doc: &Document, anchor: Option<NodeId>, x: f64, y: f64) -> (f64, f64) {
    match anchor {
        Some(a) => {
            let l = doc.world_transform(a).inverse() * geom::Point::new(x, y);
            (l.x, l.y)
        }
        None => (x, y),
    }
}

fn pin_json(pin: TaskPin) -> Value {
    json!({
        "id": pin.id,
        "page": pin.page.to_string(),
        "x": pin.x,
        "y": pin.y,
        "anchor": pin.anchor.map(|a| a.to_string()),
        "title": pin.title,
        "boardId": pin.board_id,
        "status": pin.status,
        "url": pin.url,
        "created": pin.created,
        "author": pin.author,
        "messages": messages_json(&pin.messages),
    })
}

fn messages_json(messages: &[TaskPinMessage]) -> Value {
    Value::Array(
        messages
            .iter()
            .map(|m| {
                json!({
                    "role": m.role,
                    "text": m.text,
                    "created": m.created,
                    "author": m.author,
                })
            })
            .collect(),
    )
}

fn parse_messages_param(p: &Value) -> Option<Vec<TaskPinMessage>> {
    let arr = p.get("messages")?.as_array()?;
    Some(messages_from_board(&json!({"messages": arr})))
}

fn apply_board_card(pin: &mut TaskPin, card: &Value) {
    if let Some(status) = card.get("status").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
        pin.status = status.to_string();
    }
    if let Some(t) = card.get("title").and_then(|v| v.as_str()).map(str::trim).filter(|t| !t.is_empty()) {
        pin.title = t.to_string();
    }
    if let Some(u) = card.get("url").and_then(|v| v.as_str()).map(str::trim).filter(|u| !u.is_empty()) {
        pin.url = Some(u.to_string());
    }
    let msgs = messages_from_board(card);
    if !msgs.is_empty() {
        pin.set_messages(msgs);
    }
}

fn now_secs() -> u64 {
    web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// `{boardUrl}/{boardId}` with a single slash join.
fn board_item_url(board_url: &str, board_id: &str) -> String {
    format!("{}/{board_id}", board_url.trim_end_matches('/'))
}

#[cfg(not(target_arch = "wasm32"))]
fn get_json(url: &str) -> std::result::Result<Value, String> {
    use std::io::Read;
    let agent = ureq::Agent::config_builder()
        .timeout_connect(Some(std::time::Duration::from_secs(5)))
        .timeout_global(Some(std::time::Duration::from_secs(20)))
        .http_status_as_error(false)
        .build()
        .new_agent();
    let mut resp = agent.get(url).header("Accept", "application/json").call().map_err(|e| format!("couldn't reach the task board: {e}"))?;
    let status = resp.status().as_u16();
    let mut buf = Vec::new();
    resp.body_mut().with_config().reader().take(1 << 20).read_to_end(&mut buf).map_err(|e| e.to_string())?;
    let parsed: Value = serde_json::from_slice(&buf).unwrap_or_else(|_| json!({"raw": String::from_utf8_lossy(&buf)}));
    if !(200..300).contains(&status) {
        return Err(format!("task board returned HTTP {status}: {}", String::from_utf8_lossy(&buf).chars().take(200).collect::<String>()));
    }
    Ok(parsed)
}

#[cfg(not(target_arch = "wasm32"))]
fn post_json_body(url: &str, body: &Value) -> std::result::Result<Value, String> {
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
    Ok(parsed)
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

    #[test]
    fn task_pin_add_list_set_remove_round_trip() {
        let (mut s, id) = session_with_rect();
        let added =
            s.execute("task.pin.add", &json!({"title": "Fix padding", "boardId": "ab12", "status": "open", "ids": [id.to_string()]})).unwrap();
        let pin_id = added["id"].as_str().unwrap().to_string();
        let list = s.execute("task.pin.list", &json!({})).unwrap();
        assert_eq!(list["pins"].as_array().unwrap().len(), 1);
        assert_eq!(list["pins"][0]["boardId"], "ab12");
        assert_eq!(list["pins"][0]["title"], "Fix padding");
        assert!(list["pins"][0]["anchor"].as_str().is_some());
        s.execute("task.pin.set", &json!({"id": pin_id, "status": "done", "title": "Fixed"})).unwrap();
        let again = s.execute("task.pin.list", &json!({})).unwrap();
        assert_eq!(again["pins"][0]["status"], "done");
        assert_eq!(again["pins"][0]["title"], "Fixed");
        s.execute("task.pin.remove", &json!({"id": pin_id})).unwrap();
        assert!(s.execute("task.pin.list", &json!({})).unwrap()["pins"].as_array().unwrap().is_empty());
    }

    #[test]
    fn board_item_url_joins_once() {
        assert_eq!(board_item_url("https://board.example/api/tasks", "ab12"), "https://board.example/api/tasks/ab12");
        assert_eq!(board_item_url("https://board.example/api/tasks/", "ab12"), "https://board.example/api/tasks/ab12");
    }

    #[test]
    fn task_pin_seeded_with_user_message_and_accepts_thread_update() {
        let (mut s, id) = session_with_rect();
        let added = s.execute("task.pin.add", &json!({"title": "Fix padding", "boardId": "ab12", "ids": [id.to_string()]})).unwrap();
        let pin_id = added["id"].as_str().unwrap().to_string();
        let list = s.execute("task.pin.list", &json!({})).unwrap();
        assert_eq!(list["pins"][0]["messages"].as_array().unwrap().len(), 1);
        assert_eq!(list["pins"][0]["messages"][0]["role"], "user");
        s.execute(
            "task.pin.set",
            &json!({
                "id": pin_id,
                "messages": [
                    {"role": "user", "text": "Fix padding", "created": 1},
                    {"role": "agent", "text": "Done", "created": 2, "author": "Bot"}
                ]
            }),
        )
        .unwrap();
        let again = s.execute("task.pin.list", &json!({})).unwrap();
        assert_eq!(again["pins"][0]["messages"].as_array().unwrap().len(), 2);
        assert_eq!(again["pins"][0]["messages"][1]["role"], "agent");
    }
}
