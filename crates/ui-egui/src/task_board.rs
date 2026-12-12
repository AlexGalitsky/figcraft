//! Deliver `task.create` payloads from the browser (same-origin fetch). Desktop posts inside the
//! engine; WASM returns `deliver: true` and this module finishes the POST, then places a task pin.

use serde_json::Value;

use crate::FigApp;

/// After `task.create`: on the browser, queue a same-origin POST when the engine asked for delivery.
pub fn after_create(app: &mut FigApp, out: &Value) {
    #[cfg(target_arch = "wasm32")]
    {
        if out.get("deliver").and_then(|v| v.as_bool()) != Some(true) {
            return;
        }
        let Some(url) = out.get("url").and_then(|v| v.as_str()).map(str::to_owned) else { return };
        let Some(payload) = out.get("payload").cloned() else { return };
        let pin = out.get("pin").and_then(|v| v.as_bool()).or_else(|| out.get("pinComment").and_then(|v| v.as_bool())).unwrap_or(true);
        let text = payload.get("text").and_then(|v| v.as_str()).unwrap_or("").to_owned();
        let anchor = payload
            .get("selection")
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .and_then(|s| s.get("id"))
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse().ok());
        app.ui.task_post = Some(TaskPost::Sending);
        browser::start(url, payload, pin, text, anchor);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = (app, out);
    }
}

/// Poll a browser POST started by [`after_create`].
pub fn poll(app: &mut FigApp, ctx: &egui::Context) {
    #[cfg(target_arch = "wasm32")]
    {
        use crate::i18n::tr;
        if !matches!(app.ui.task_post, Some(TaskPost::Sending)) {
            return;
        }
        ctx.request_repaint();
        let Some(result) = browser::take() else { return };
        app.ui.task_post = None;
        match result {
            Ok(body) => {
                app.toast(tr("Task created"));
                if let Some((anchor, text, board_id, status, url, messages)) = body.pin {
                    let mut params = serde_json::json!({
                        "title": text,
                        "ids": [anchor.to_string()],
                        "anchor": true,
                        "boardId": board_id.unwrap_or_default(),
                        "status": status.unwrap_or_else(|| "open".into()),
                    });
                    if let Some(u) = url {
                        params["url"] = serde_json::json!(u);
                    }
                    if let Some(msgs) = messages {
                        params["messages"] = msgs;
                    }
                    let _ = app.run("task.pin.add", params);
                }
            }
            Err(e) => app.toast(format!("{}: {e}", tr("Couldn't create the task"))),
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = (app, ctx);
    }
}

/// In-flight browser delivery of a task payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskPost {
    Sending,
}

#[cfg(target_arch = "wasm32")]
mod browser {
    use std::sync::Mutex;

    use figcraft_doc::NodeId;
    use serde_json::Value;
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;
    use web_sys::{Request, RequestInit, RequestMode, Response};

    pub(super) struct Done {
        /// anchor, title, board_id, status, url, messages
        pub(super) pin: Option<(NodeId, String, Option<String>, Option<String>, Option<String>, Option<Value>)>,
    }

    static RESULT: Mutex<Option<Result<Done, String>>> = Mutex::new(None);

    pub fn take() -> Option<Result<Done, String>> {
        RESULT.lock().ok()?.take()
    }

    pub fn start(url: String, payload: Value, pin: bool, text: String, anchor: Option<NodeId>) {
        if let Ok(mut g) = RESULT.lock() {
            *g = None;
        }
        wasm_bindgen_futures::spawn_local(async move {
            let outcome = post(&url, &payload).await;
            let stored = match outcome {
                Ok(body) => {
                    let board_id = body.get("id").and_then(|v| v.as_str()).map(str::to_owned);
                    let status = body.get("status").and_then(|v| v.as_str()).map(str::to_owned);
                    let link = body.get("url").and_then(|v| v.as_str()).map(str::to_owned);
                    let messages = body.get("messages").cloned();
                    let pin = if pin { anchor.map(|a| (a, text, board_id, status, link, messages)) } else { None };
                    Ok(Done { pin })
                }
                Err(e) => Err(e),
            };
            if let Ok(mut g) = RESULT.lock() {
                *g = Some(stored);
            }
        });
    }

    async fn post(url: &str, payload: &Value) -> Result<Value, String> {
        let window = web_sys::window().ok_or_else(|| "no window".to_string())?;
        let body = serde_json::to_string(payload).map_err(|e| e.to_string())?;
        let opts = RequestInit::new();
        opts.set_method("POST");
        opts.set_mode(RequestMode::SameOrigin);
        opts.set_body(&wasm_bindgen::JsValue::from_str(&body));
        let request = Request::new_with_str_and_init(url, &opts).map_err(js)?;
        request.headers().set("Content-Type", "application/json").map_err(js)?;
        request.headers().set("Accept", "application/json").map_err(js)?;
        let resp_value = JsFuture::from(window.fetch_with_request(&request)).await.map_err(js)?;
        let resp: Response = resp_value.dyn_into().map_err(|_| "bad response".to_string())?;
        let status = resp.status();
        let text = JsFuture::from(resp.text().map_err(js)?).await.map_err(js)?;
        let text = text.as_string().unwrap_or_default();
        if !(200..300).contains(&status) {
            return Err(format!("HTTP {status}: {}", text.chars().take(200).collect::<String>()));
        }
        Ok(serde_json::from_str(&text).unwrap_or_else(|_| serde_json::json!({"raw": text})))
    }

    fn js(err: wasm_bindgen::JsValue) -> String {
        err.as_string().unwrap_or_else(|| format!("{err:?}"))
    }
}
