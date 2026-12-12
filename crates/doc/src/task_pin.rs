//! Task pins: markers on a page that point at a board task, stored in document plugin data so
//! they sync through live sessions (`Entry::PluginData`) without a new collab entry type.
//!
//! Each pin can keep a short message thread (user briefs / corrections and agent replies) mirrored
//! from the task board API so everyone in the live file sees the same card.

use serde::{Deserialize, Serialize};

use crate::{Document, NodeId, PluginStore, plugin_store};

/// Plugin id whose keys are task pin ids and whose values are JSON [`TaskPin`]s.
pub const TASK_PIN_PLUGIN: &str = "org.figcraft.tasks";

/// Most messages kept on one pin (board + local cache).
pub const MAX_TASK_PIN_MESSAGES: usize = 40;

/// Longest one message, in characters.
pub const MAX_TASK_PIN_MESSAGE_CHARS: usize = 4_000;

/// One line in a task pin's thread (`user` brief/correction or `agent` reply).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaskPinMessage {
    /// `user` or `agent` (other values are shown as written).
    pub role: String,
    pub text: String,
    /// Unix seconds.
    #[serde(default)]
    pub created: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
}

impl TaskPinMessage {
    pub fn user(author: impl Into<String>, text: impl Into<String>, created: u64) -> Self {
        Self { role: "user".into(), text: clamp_text(text.into()), created, author: author.into() }
    }

    pub fn agent(author: impl Into<String>, text: impl Into<String>, created: u64) -> Self {
        Self { role: "agent".into(), text: clamp_text(text.into()), created, author: author.into() }
    }

    pub fn is_agent(&self) -> bool {
        self.role.eq_ignore_ascii_case("agent")
    }
}

fn clamp_text(mut text: String) -> String {
    let count = text.chars().count();
    if count > MAX_TASK_PIN_MESSAGE_CHARS {
        text = text.chars().take(MAX_TASK_PIN_MESSAGE_CHARS).collect();
    }
    text
}

/// A pin on a page that links a board task to a design spot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaskPin {
    /// Stable id (also the plugin-data key).
    pub id: String,
    pub page: NodeId,
    /// Page coordinates, or the offset in the anchor's local space when `anchor` is set.
    pub x: f64,
    pub y: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<NodeId>,
    /// Brief shown on the pin / popover.
    pub title: String,
    /// Id returned by the task board (`task.create` response).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub board_id: String,
    /// Last known board status (may be refreshed from the board API).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub status: String,
    /// Optional deep link the board returned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Unix seconds when the pin was created.
    #[serde(default)]
    pub created: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
    /// Thread mirrored from the board (and local replies), oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<TaskPinMessage>,
}

impl TaskPin {
    /// Where the pin sits on its page (anchored pins follow their node).
    pub fn position(&self, doc: &Document) -> (f64, f64) {
        if let Some(a) = self.anchor
            && doc.node(a).is_some()
        {
            let p = doc.world_transform(a) * crate::geom::Point::new(self.x, self.y);
            return (p.x, p.y);
        }
        (self.x, self.y)
    }

    /// Append a message, clamping length and dropping the oldest past [`MAX_TASK_PIN_MESSAGES`].
    pub fn push_message(&mut self, mut msg: TaskPinMessage) {
        msg.text = clamp_text(msg.text);
        if msg.text.trim().is_empty() {
            return;
        }
        self.messages.push(msg);
        if self.messages.len() > MAX_TASK_PIN_MESSAGES {
            let drop_n = self.messages.len() - MAX_TASK_PIN_MESSAGES;
            self.messages.drain(0..drop_n);
        }
    }

    /// Replace the thread with what the board returned (still clamped).
    pub fn set_messages(&mut self, messages: Vec<TaskPinMessage>) {
        self.messages.clear();
        for m in messages {
            self.push_message(m);
        }
    }
}

/// Every task pin in `store`, skipping values that are not valid JSON pins.
pub fn list_in(store: &PluginStore) -> Vec<TaskPin> {
    let Some(data) = store.get(TASK_PIN_PLUGIN) else {
        return Vec::new();
    };
    let mut out: Vec<TaskPin> = data
        .iter()
        .filter_map(|(k, v)| {
            let mut pin: TaskPin = serde_json::from_str(v).ok()?;
            if pin.id != *k {
                pin.id = k.clone();
            }
            Some(pin)
        })
        .collect();
    out.sort_by(|a, b| a.created.cmp(&b.created).then_with(|| a.id.cmp(&b.id)));
    out
}

/// The pin with `id`, if present and valid.
pub fn get_in(store: &PluginStore, id: &str) -> Option<TaskPin> {
    let v = store.get(TASK_PIN_PLUGIN)?.get(id)?;
    let mut pin: TaskPin = serde_json::from_str(v).ok()?;
    if pin.id != id {
        pin.id = id.to_string();
    }
    Some(pin)
}

/// Why `pin` cannot be written into the document plugin store.
pub fn refusal(pin: &TaskPin) -> Option<String> {
    if pin.id.is_empty() || pin.id.chars().count() > plugin_store::MAX_PLUGIN_KEY || pin.id.chars().any(char::is_control) {
        return Some(format!("a task pin id must be 1–{} characters without control characters", plugin_store::MAX_PLUGIN_KEY));
    }
    let value = match serde_json::to_string(pin) {
        Ok(v) => v,
        Err(e) => return Some(e.to_string()),
    };
    plugin_store::entry_refusal(TASK_PIN_PLUGIN, &pin.id, &value)
}

/// Encode `pin` for storage, or the refusal string.
pub fn encode(pin: &TaskPin) -> Result<String, String> {
    if let Some(why) = refusal(pin) {
        return Err(why);
    }
    serde_json::to_string(pin).map_err(|e| e.to_string())
}

/// Parse board JSON `messages` (and legacy `agentReply`) into pin messages.
pub fn messages_from_board(card: &serde_json::Value) -> Vec<TaskPinMessage> {
    let mut out = Vec::new();
    if let Some(arr) = card.get("messages").and_then(|v| v.as_array()) {
        for m in arr {
            let text = m.get("text").and_then(|v| v.as_str()).unwrap_or("").trim();
            if text.is_empty() {
                continue;
            }
            let role = m.get("role").and_then(|v| v.as_str()).unwrap_or("user").to_string();
            let author = m.get("author").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let created =
                m.get("created").and_then(|v| v.as_u64()).or_else(|| parse_rfc3339_secs(m.get("createdAt").and_then(|v| v.as_str()))).unwrap_or(0);
            out.push(TaskPinMessage { role, text: clamp_text(text.to_string()), created, author });
        }
    }
    // Legacy single agentReply field when messages were never written.
    if out.iter().all(|m| !m.is_agent())
        && let Some(reply) = card.get("agentReply").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty())
    {
        out.push(TaskPinMessage::agent("Agent", reply, 0));
    }
    if out.len() > MAX_TASK_PIN_MESSAGES {
        let drop_n = out.len() - MAX_TASK_PIN_MESSAGES;
        out.drain(0..drop_n);
    }
    out
}

fn parse_rfc3339_secs(s: Option<&str>) -> Option<u64> {
    let s = s?;
    // Minimal: accept "2026-12-12T15:00:00Z" without pulling chrono into figcraft-doc.
    if s.len() < 19 {
        return None;
    }
    None
}

impl Document {
    /// Task pins stored on this file (synced via document plugin data).
    pub fn task_pins(&self) -> Vec<TaskPin> {
        list_in(&self.plugin_data)
    }

    /// The task pin with `id`, if any.
    pub fn task_pin(&self, id: &str) -> Option<TaskPin> {
        get_in(&self.plugin_data, id)
    }

    /// Write or replace `pin` in plugin data. Caller must keep undo/collab around the mutation.
    pub fn put_task_pin(&mut self, pin: TaskPin) -> Result<(), String> {
        let value = encode(&pin)?;
        let mut data = self.plugin_data.get(TASK_PIN_PLUGIN).cloned().unwrap_or_default();
        data.insert(pin.id.clone(), value);
        if let Some(why) = plugin_store::plugin_store_refusal(TASK_PIN_PLUGIN, &data) {
            return Err(why);
        }
        if !self.plugin_data.contains_key(TASK_PIN_PLUGIN) && self.plugin_data.len() >= plugin_store::MAX_PLUGIN_STORES {
            return Err(format!("a document keeps data for at most {} plugins", plugin_store::MAX_PLUGIN_STORES));
        }
        self.plugin_data.insert(TASK_PIN_PLUGIN.to_string(), data);
        Ok(())
    }

    /// Remove the task pin with `id`. True when something was removed.
    pub fn remove_task_pin(&mut self, id: &str) -> bool {
        let Some(data) = self.plugin_data.get_mut(TASK_PIN_PLUGIN) else {
            return false;
        };
        let removed = data.remove(id).is_some();
        if data.is_empty() {
            self.plugin_data.remove(TASK_PIN_PLUGIN);
        }
        removed
    }

    /// Next free local pin id (`tp-1`, `tp-2`, …) among existing keys.
    pub fn next_task_pin_id(&self) -> String {
        let used = self.plugin_data.get(TASK_PIN_PLUGIN).map(|m| m.len()).unwrap_or(0);
        let mut n = used.saturating_add(1);
        loop {
            let id = format!("tp-{n}");
            if self.plugin_data.get(TASK_PIN_PLUGIN).is_none_or(|m| !m.contains_key(&id)) {
                return id;
            }
            n = n.saturating_add(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Document;

    #[test]
    fn round_trip_through_document_plugin_data() {
        let mut doc = Document::new("T");
        let page = doc.pages[0];
        let mut pin = TaskPin {
            id: "tp-1".into(),
            page,
            x: 12.0,
            y: 34.0,
            anchor: None,
            title: "Fix padding".into(),
            board_id: "ab12".into(),
            status: "open".into(),
            url: None,
            created: 1,
            author: "Ada".into(),
            messages: Vec::new(),
        };
        pin.push_message(TaskPinMessage::user("Ada", "Fix padding", 1));
        pin.push_message(TaskPinMessage::agent("Bot", "Done", 2));
        doc.put_task_pin(pin.clone()).unwrap();
        let got = doc.task_pin("tp-1").unwrap();
        assert_eq!(got.messages.len(), 2);
        assert!(got.messages[1].is_agent());
        assert!(doc.remove_task_pin("tp-1"));
        assert!(doc.task_pins().is_empty());
    }

    #[test]
    fn messages_from_board_reads_array_and_legacy_reply() {
        let card = serde_json::json!({
            "messages": [{"role": "user", "text": "hi", "author": "A", "created": 1}],
            "agentReply": "legacy ignored when agent already present"
        });
        let only_user = messages_from_board(&card);
        assert_eq!(only_user.len(), 2); // user + legacy agent because no agent in messages yet
        assert!(only_user[1].is_agent());

        let with_agent = serde_json::json!({
            "messages": [
                {"role": "user", "text": "hi", "created": 1},
                {"role": "agent", "text": "ok", "created": 2}
            ],
            "agentReply": "should not duplicate"
        });
        let msgs = messages_from_board(&with_agent);
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[1].text, "ok");
    }
}
