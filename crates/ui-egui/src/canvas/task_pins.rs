//! Task pins on the canvas: markers synced through the live file, with a popover that shows the
//! board thread (agent replies + user corrections) and can refresh / reply via the task board URL.

use egui::{Color32, CornerRadius, Id, Pos2, Rect, ScrollArea, Stroke, TextEdit, Ui, Vec2, pos2};
use figcraft_doc::{TaskPin, TaskPinMessage};
use serde_json::json;

use crate::FigApp;
use crate::i18n::tr;
use crate::theme::{ACCENT, Tokens, regular, semibold};

const PIN: f32 = 26.0;
const POPOVER_W: f32 = 320.0;

/// Task-pin UI: which pin's popover is open, draft reply, and in-flight board traffic.
#[derive(Default)]
pub struct TaskPinUi {
    pub open: Option<String>,
    pub draft: String,
    pub(crate) refreshing: bool,
    pub(crate) sending: bool,
}

impl TaskPinUi {
    pub fn close(&mut self) {
        self.open = None;
        self.draft.clear();
        self.refreshing = false;
        self.sending = false;
    }
}

/// Draw task pins on the current page.
pub fn draw(app: &FigApp, painter: &egui::Painter) {
    let Some(page) = app.session.page().ok() else { return };
    let Ok(doc) = app.session.doc() else { return };
    let hover = painter.ctx().input(|i| i.pointer.hover_pos());
    for pin in doc.task_pins().into_iter().filter(|p| p.page == page) {
        let (x, y) = pin.position(doc);
        let at = app.to_screen(x, y);
        let r = pin_rect(at);
        let hot = app.ui.task_pins.open.as_deref() == Some(pin.id.as_str()) || hover.is_some_and(|h| r.contains(h));
        paint_pin(painter, r, &pin, hot);
    }
}

/// Pointer: click a pin to open/close its popover. Returns true when a pin owns the pointer.
pub fn input(app: &mut FigApp, ctx: &egui::Context, pos: Pos2) -> bool {
    let Some(page) = app.session.page().ok() else { return false };
    let Ok(doc) = app.session.doc() else { return false };
    let pins: Vec<(String, Rect)> = doc
        .task_pins()
        .into_iter()
        .filter(|p| p.page == page)
        .map(|p| {
            let (x, y) = p.position(doc);
            (p.id, pin_rect(app.to_screen(x, y)))
        })
        .collect();
    let pressed = ctx.input(|i| i.pointer.primary_pressed());
    for (id, r) in pins.into_iter().rev() {
        if !r.contains(pos) {
            continue;
        }
        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
        if pressed {
            if app.ui.task_pins.open.as_deref() == Some(id.as_str()) {
                app.ui.task_pins.close();
            } else {
                app.ui.task_pins.open = Some(id);
                app.ui.task_pins.draft.clear();
                app.ui.task_pins.refreshing = false;
                app.ui.task_pins.sending = false;
            }
        }
        return true;
    }
    false
}

/// Popover for the open pin: thread, refresh, reply, remove.
pub fn popovers(app: &mut FigApp, ctx: &egui::Context) {
    let Some(id) = app.ui.task_pins.open.clone() else { return };
    let Ok(doc) = app.session.doc() else {
        app.ui.task_pins.close();
        return;
    };
    let Some(pin) = doc.task_pin(&id) else {
        app.ui.task_pins.close();
        return;
    };
    if app.session.page().ok() != Some(pin.page) {
        return;
    }
    let (x, y) = pin.position(doc);
    let at = app.to_screen(x, y);
    let pin_snapshot = pin.clone();
    let refreshing = app.ui.task_pins.refreshing;
    let sending = app.ui.task_pins.sending;

    let mut close = false;
    let mut refresh = false;
    let mut remove = false;
    let mut send = false;
    egui::Area::new(Id::unique(("task_pin_pop", id.as_str())))
        .order(egui::Order::Foreground)
        .fixed_pos(pos2(at.x + PIN * 0.5 + 8.0, at.y - PIN * 0.5))
        .constrain(true)
        .show(ctx, |ui| {
            let t = Tokens::get(ui.ctx());
            egui::Frame::NONE.fill(t.panel).stroke(Stroke::new(1.0, t.border)).corner_radius(CornerRadius::same(8)).inner_margin(12.0).show(
                ui,
                |ui| {
                    ui.set_width(POPOVER_W);
                    ui.label(egui::RichText::new(&pin_snapshot.title).font(semibold(13.0)).color(t.text));
                    ui.add_space(4.0);
                    row(ui, &t, tr("Status"), status_label(&pin_snapshot.status));
                    if !pin_snapshot.board_id.is_empty() {
                        row(ui, &t, tr("Board"), &pin_snapshot.board_id);
                    }
                    ui.add_space(8.0);
                    ui.label(egui::RichText::new(tr("Thread")).font(semibold(12.0)).color(t.text));
                    ui.add_space(4.0);
                    ScrollArea::vertical().max_height(160.0).show(ui, |ui| {
                        if pin_snapshot.messages.is_empty() {
                            ui.label(
                                egui::RichText::new(tr("No messages yet — refresh after the agent replies."))
                                    .font(regular(11.0))
                                    .color(t.text_secondary),
                            );
                        } else {
                            for m in &pin_snapshot.messages {
                                message_row(ui, &t, m);
                                ui.add_space(6.0);
                            }
                        }
                    });
                    ui.add_space(8.0);
                    ui.label(egui::RichText::new(tr("Correction for the agent")).font(regular(11.0)).color(t.text_secondary));
                    let draft_id = Id::unique(("task_pin_draft", id.as_str()));
                    let resp = TextEdit::multiline(&mut app.ui.task_pins.draft)
                        .id(draft_id)
                        .desired_width(POPOVER_W - 8.0)
                        .desired_rows(2)
                        .hint_text(tr("e.g. make the button 8px taller"))
                        .show(ui)
                        .response;
                    if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter) && i.modifiers.command) {
                        send = true;
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        let can_board = !pin_snapshot.board_id.is_empty() && !app.session.prefs.task_board_url.trim().is_empty();
                        if ui
                            .add_enabled(
                                can_board && !refreshing && !sending,
                                egui::Button::new(if refreshing { tr("Refreshing…") } else { tr("Refresh") }),
                            )
                            .clicked()
                        {
                            refresh = true;
                        }
                        let can_send = can_board && !app.ui.task_pins.draft.trim().is_empty() && !sending && !refreshing;
                        if ui.add_enabled(can_send, egui::Button::new(if sending { tr("Sending…") } else { tr("Send") })).clicked() {
                            send = true;
                        }
                        if ui.button(tr("Remove")).clicked() {
                            remove = true;
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button(tr("Close")).clicked() {
                                close = true;
                            }
                        });
                    });
                },
            );
        });

    if close {
        app.ui.task_pins.close();
    }
    if remove {
        let _ = app.run("task.pin.remove", json!({"id": id}));
        app.ui.task_pins.close();
    }
    if refresh {
        start_refresh(app, &pin_snapshot);
    }
    if send {
        start_reply(app, &pin_snapshot);
    }
    poll_board(app, ctx);
}

fn message_row(ui: &mut Ui, t: &Tokens, m: &TaskPinMessage) {
    let agent = m.is_agent();
    let who = if !m.author.is_empty() {
        m.author.clone()
    } else if agent {
        tr("Agent").to_string()
    } else {
        tr("You").to_string()
    };
    let label = if agent { format!("{} · {}", who, tr("Agent")) } else { who };
    ui.label(egui::RichText::new(label).font(semibold(11.0)).color(if agent { ACCENT } else { t.text }));
    ui.label(egui::RichText::new(&m.text).font(regular(12.0)).color(t.text));
}

fn start_refresh(app: &mut FigApp, pin: &TaskPin) {
    #[cfg(target_arch = "wasm32")]
    {
        let board = app.session.prefs.task_board_url.trim().to_string();
        if board.is_empty() || pin.board_id.is_empty() {
            return;
        }
        app.ui.task_pins.refreshing = true;
        browser::start_get(board, pin.id.clone(), pin.board_id.clone());
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let id = pin.id.clone();
        if app.run("task.pin.refresh", json!({"id": id})).is_some() {
            app.toast(tr("Task updated"));
        }
    }
}

fn start_reply(app: &mut FigApp, pin: &TaskPin) {
    let text = app.ui.task_pins.draft.trim().to_string();
    if text.is_empty() {
        return;
    }
    let Some(out) = app.run("task.pin.reply", json!({"id": pin.id, "text": text})) else {
        return;
    };
    app.ui.task_pins.draft.clear();
    #[cfg(target_arch = "wasm32")]
    {
        if out.get("deliver").and_then(|v| v.as_bool()) == Some(true) {
            let Some(url) = out.get("url").and_then(|v| v.as_str()).map(str::to_owned) else { return };
            let Some(body) = out.get("body").cloned() else { return };
            app.ui.task_pins.sending = true;
            browser::start_post(url, body, pin.id.clone());
            return;
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = out;
        app.toast(tr("Correction sent"));
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = out;
    }
}

fn poll_board(app: &mut FigApp, ctx: &egui::Context) {
    #[cfg(target_arch = "wasm32")]
    {
        if !app.ui.task_pins.refreshing && !app.ui.task_pins.sending {
            return;
        }
        ctx.request_repaint();
        let Some(result) = browser::take() else { return };
        let was_refresh = app.ui.task_pins.refreshing;
        app.ui.task_pins.refreshing = false;
        app.ui.task_pins.sending = false;
        match result {
            Ok(card) => {
                let Some(id) = app.ui.task_pins.open.clone() else { return };
                apply_card_to_pin(app, &id, &card);
                app.toast(tr(if was_refresh { "Task updated" } else { "Correction sent" }));
            }
            Err(e) => app.toast(format!("{}: {e}", tr(if was_refresh { "Couldn't refresh the task" } else { "Couldn't send the correction" }))),
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = (app, ctx);
    }
}

#[cfg(target_arch = "wasm32")]
fn apply_card_to_pin(app: &mut FigApp, pin_id: &str, card: &serde_json::Value) {
    // POST /messages returns {message, card}; GET returns the card itself.
    let card = card.get("card").unwrap_or(card);
    let mut props = json!({"id": pin_id});
    if let Some(s) = card.get("status").and_then(|v| v.as_str()) {
        props["status"] = json!(s);
    }
    if let Some(t) = card.get("title").and_then(|v| v.as_str()).filter(|t| !t.trim().is_empty()) {
        props["title"] = json!(t);
    }
    if let Some(u) = card.get("url").and_then(|v| v.as_str()) {
        props["url"] = json!(u);
    }
    if let Some(msgs) = card.get("messages") {
        props["messages"] = msgs.clone();
    }
    let _ = app.run("task.pin.set", props);
}

fn row(ui: &mut Ui, t: &Tokens, label: impl Into<String>, value: impl Into<String>) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(label.into()).font(regular(11.0)).color(t.text_secondary));
        ui.label(egui::RichText::new(value.into()).font(regular(12.0)).color(t.text));
    });
}

fn status_label(status: &str) -> String {
    if status.is_empty() { tr("Unknown").to_string() } else { status.to_string() }
}

fn pin_rect(at: Pos2) -> Rect {
    Rect::from_center_size(at, Vec2::splat(PIN))
}

fn paint_pin(painter: &egui::Painter, r: Rect, pin: &TaskPin, hot: bool) {
    let fill = if hot { ACCENT } else { Color32::from_rgb(36, 99, 235) };
    let c = r.center();
    let half = PIN * 0.38;
    let corners = [pos2(c.x, c.y - half), pos2(c.x + half, c.y), pos2(c.x, c.y + half), pos2(c.x - half, c.y)];
    painter.add(egui::Shape::convex_polygon(corners.to_vec(), fill, Stroke::NONE));
    painter.circle_filled(c, 3.0, Color32::WHITE);
    if pin.messages.iter().any(|m| m.is_agent()) || (!pin.status.is_empty() && pin.status != "open") {
        painter.circle_stroke(c, half + 2.0, Stroke::new(1.5, Color32::WHITE));
    }
}

#[cfg(target_arch = "wasm32")]
mod browser {
    use std::sync::Mutex;

    use serde_json::Value;
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;
    use web_sys::{Request, RequestInit, RequestMode, Response};

    static RESULT: Mutex<Option<Result<Value, String>>> = Mutex::new(None);

    pub fn take() -> Option<Result<Value, String>> {
        RESULT.lock().ok()?.take()
    }

    pub fn start_get(board_url: String, _pin_id: String, board_id: String) {
        clear();
        wasm_bindgen_futures::spawn_local(async move {
            let url = format!("{}/{board_id}", board_url.trim_end_matches('/'));
            store(get(&url).await);
        });
    }

    pub fn start_post(url: String, body: Value, _pin_id: String) {
        clear();
        wasm_bindgen_futures::spawn_local(async move {
            store(post(&url, &body).await);
        });
    }

    fn clear() {
        if let Ok(mut g) = RESULT.lock() {
            *g = None;
        }
    }

    fn store(v: Result<Value, String>) {
        if let Ok(mut g) = RESULT.lock() {
            *g = Some(v);
        }
    }

    async fn get(url: &str) -> Result<Value, String> {
        request("GET", url, None).await
    }

    async fn post(url: &str, body: &Value) -> Result<Value, String> {
        let text = serde_json::to_string(body).map_err(|e| e.to_string())?;
        request("POST", url, Some(text)).await
    }

    async fn request(method: &str, url: &str, body: Option<String>) -> Result<Value, String> {
        let window = web_sys::window().ok_or_else(|| "no window".to_string())?;
        let opts = RequestInit::new();
        opts.set_method(method);
        opts.set_mode(RequestMode::SameOrigin);
        if let Some(b) = &body {
            opts.set_body(&wasm_bindgen::JsValue::from_str(b));
        }
        let request = Request::new_with_str_and_init(url, &opts).map_err(js)?;
        if body.is_some() {
            request.headers().set("Content-Type", "application/json").map_err(js)?;
        }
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
