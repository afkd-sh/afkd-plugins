//! The plugin wire, as this plugin speaks it: the requests afkd sends, the replies written
//! back, and the one budget every reply line lives under.
//!
//! The protocol is afkd's (`docs/plugins.md`, "The trigger protocol"): one
//! newline-delimited JSON request at a time on stdin, one reply line each on stdout.
//! Nothing here is `deny_unknown_fields`, because the wire is additive within a `proto`:
//! a newer afkd's extra field must not break this plugin.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::message::Handle;

/// The plugin protocol version this plugin speaks.
pub(crate) const PROTO: u32 = 2;

/// The longest reply line afkd reads, **before** its newline: afkd caps a line at 64 KiB
/// including the `\n`, and a line of exactly 64 KiB not ending in one is over the cap.
pub(crate) const MAX_REPLY: usize = 64 * 1024 - 1;

/// One request, internally tagged on `call`.
#[derive(Debug, Deserialize)]
#[serde(tag = "call", rename_all = "snake_case")]
pub(crate) enum Request {
    /// Sent once, when the service arms: the protocol, the kind and the settings block. Who
    /// is asking (`service`, `roster`, `owner`) rides along and is not read: nothing this
    /// plugin does is shared between services.
    Hello {
        proto: u32,
        kind: String,
        settings: serde_json::Value,
        /// The plugin's own directory, which outlives the child: where the files a message
        /// carries are downloaded. Absent from an afkd that has none to give.
        #[serde(default)]
        state_dir: Option<String>,
    },
    /// Sent once a beat.
    Poll,
    /// Sent after a unit's run ends. A message has nothing to settle, so only its key is
    /// read: the folder of the files it was handed over with goes.
    Finish {
        #[serde(default)]
        key: String,
    },
    /// Sent for a unit afkd gives back. The plugin lists it in its `hello` reply so a folder
    /// of downloaded files is not left behind for good. A message holds no claim on Telegram,
    /// so there is nothing to release but the folder.
    Release { key: String },
    /// One action a config calls, by its own name, and the arguments afkd bound to its
    /// parameters, by name, the `bot` it is made as among them. A child started for this one
    /// call gets no `hello`: the request carries the `proto` a `hello` would have. The plugin
    /// has no settings of its own, so there is nothing else to read.
    Call {
        action: String,
        #[serde(default)]
        args: serde_json::Map<String, serde_json::Value>,
        #[serde(default)]
        proto: Option<u32>,
    },
    /// A call from a later afkd.
    #[serde(other)]
    Unknown,
}

/// One work item handed over in a `poll` reply: the update's handle, and what its run gets.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct WireUnit {
    #[serde(flatten)]
    pub(crate) handle: Handle,
    pub(crate) thread: String,
    pub(crate) env: BTreeMap<String, String>,
    /// The values every slot of the unit is passed beside the run and the update, by the
    /// parameter's name: the service's `bot`.
    pub(crate) args: serde_json::Map<String, Value>,
    pub(crate) files: Vec<WireFile>,
}

/// One file of the attempt's scratch layout, as data: afkd writes it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct WireFile {
    /// Where it lands, under `task/`.
    pub(crate) path: String,
    #[serde(flatten)]
    pub(crate) source: FileSource,
}

/// Where afkd gets a file's bytes: the text the reply carries, or a file on this machine it
/// copies in byte for byte on each attempt.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum FileSource {
    /// Inline text.
    Text(String),
    /// The absolute path of a file to copy.
    From(String),
}

impl WireFile {
    /// A file at `path` holding `text`.
    pub(crate) fn text(path: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            source: FileSource::Text(text.into()),
        }
    }

    /// A file at `path` that afkd copies from the absolute path `from`.
    pub(crate) fn from_path(path: impl Into<String>, from: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            source: FileSource::From(from.into()),
        }
    }
}

/// The `poll` reply that hands `unit` over, serialized, or `None` when it would not fit
/// afkd's line. The unit carries the whole `Update`, every field of every struct in it, so a
/// message with a long caption, replying to a long text, each with its entities, comes near
/// the line; this is the check that says so rather than writing a line afkd refuses.
pub(crate) fn fire_line(unit: &WireUnit) -> Option<String> {
    let line = serde_json::json!({ "fire": true, "unit": unit }).to_string();
    (line.len() <= MAX_REPLY).then_some(line)
}

/// The reply to an action that returns a value: `value`, the struct it made, or the sentence
/// refusing a value that would not fit afkd's line.
pub(crate) fn value_line(value: &serde_json::Value) -> Result<String, String> {
    let line = serde_json::json!({ "ok": true, "value": value }).to_string();
    if line.len() > MAX_REPLY {
        return Err(format!(
            "the value is {} bytes, over the {MAX_REPLY} afkd's plugin line holds",
            line.len()
        ));
    }
    Ok(line)
}

/// The reply to an action that returns a list of handles: one `ok` line holding each, or the
/// sentence refusing a list that would not fit afkd's line.
pub(crate) fn handles_line(handles: &[Handle]) -> Result<String, String> {
    let line = serde_json::json!({ "ok": true, "handles": handles }).to_string();
    if line.len() > MAX_REPLY {
        return Err(format!(
            "the {} handles are {} bytes, over the {MAX_REPLY} afkd's plugin line holds; ask for \
             fewer with `limit`",
            handles.len(),
            line.len()
        ));
    }
    Ok(line)
}

/// The reply refusing a call with `error`.
pub(crate) fn refusal_line(error: &str) -> String {
    serde_json::json!({ "ok": false, "error": error }).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::botapi::TgMessage;
    use crate::message::brief;
    use crate::shape::shape;
    use serde_json::json;

    /// `n` entities of a text, each a link, as Telegram sends them.
    fn entities(n: usize) -> Value {
        (0..n)
            .map(|i| {
                json!({"type": "text_link", "offset": i, "length": 1,
                       "url": format!("https://example.com/a/{i}")})
            })
            .collect()
    }

    /// An update of a photo whose caption is `caption`, replying to a text `reply`, each with
    /// `n` entities.
    fn update(caption: &str, reply: &str, n: usize) -> Value {
        let chat = json!({"id": -1001234567890_i64, "title": "Drift 🚀", "type": "supergroup"});
        json!({"update_id": 9001, "message": {
            "message_id": 4711,
            "from": {"id": 111111111, "is_bot": false, "first_name": "Anna",
                     "last_name": "Lindqvist", "username": "annal"},
            "chat": chat, "date": 1794218280,
            "photo": [{"file_id": "AgACAgQAAxkBAAIBPWcS_large", "file_unique_id": "l",
                       "width": 1280, "height": 960, "file_size": 102400}],
            "caption": caption, "caption_entities": entities(n),
            "reply_to_message": {
                "message_id": 4710, "from": {"id": 222222222, "is_bot": false, "first_name": "陳"},
                "chat": chat, "date": 1794218200, "text": reply, "entities": entities(n)}}})
    }

    /// A unit as the trigger hands one over: the `Update` shaped whole, and the brief.
    fn unit(raw: &Value) -> WireUnit {
        let message = TgMessage::from_raw(raw["message"].clone()).unwrap();
        WireUnit {
            handle: Handle {
                id: "9001".into(),
                key: "telegram:7712345678/9001".into(),
                fields: shape("Update", raw).unwrap(),
            },
            thread: "telegram:-1001234567890".into(),
            env: BTreeMap::from([("TELEGRAM_CHAT_ID".into(), "-1001234567890".into())]),
            args: serde_json::Map::from_iter([(
                "bot".to_string(),
                json!({"token": "7712345678:secret", "base_url": "http://127.0.0.1:1"}),
            )]),
            files: vec![WireFile::text(
                crate::TASK_FILE,
                brief("message", &message, &[]),
            )],
        }
    }

    /// afkd's own request shapes decode, an extra field from a later afkd ignored: the
    /// `hello` with who is asking beside the settings, a `finish` with its facts, a `call`
    /// on the armed child, and a child's one `call` with its `proto`.
    #[test]
    fn afkd_requests_decode() {
        let hello: Request = serde_json::from_str(
            r#"{"call":"hello","proto":2,"kind":"message","service":"ops","roster":["ops"],
                "owner":"afkd-4242","settings":{"token":"t","chats":["-100"],"every":"5s"}}"#,
        )
        .unwrap();
        assert!(matches!(
            &hello,
            Request::Hello { proto: 2, kind, settings, state_dir: None }
                if kind == "message" && settings["chats"][0] == "-100"
        ));
        let finish: Request = serde_json::from_str(
            r#"{"call":"finish","id":"4711","key":"telegram:-100/4711","outcome":"clean",
                "facts":{"signal":"proceed","reason":null,"duration_ms":3,"cost":0.0,
                         "turns":null,"tokens":null,"run_name":"261109-100400-unit-4711-1"}}"#,
        )
        .unwrap();
        assert!(matches!(finish, Request::Finish { key } if key == "telegram:-100/4711"));

        let armed: Request = serde_json::from_str(
            r#"{"call":"call","action":"send_message",
                "args":{"bot":{"token":"7712345678:AAH","base_url":"https://api.telegram.org"},
                        "chat_id":"-100","text":"klart ✓"},
                "later":1}"#,
        )
        .unwrap();
        let Request::Call {
            action,
            args,
            proto,
        } = armed
        else {
            panic!("not a call: {armed:?}");
        };
        assert_eq!(action, "send_message");
        assert_eq!(args["text"], "klart ✓");
        assert_eq!(args["bot"]["token"], "7712345678:AAH");
        assert_eq!(proto, None);

        let child: Request = serde_json::from_str(
            r#"{"call":"call","proto":2,"action":"send_message",
                "args":{"bot":{"token":"t"},"chat_id":"-100","text":"ビルド"}}"#,
        )
        .unwrap();
        assert!(matches!(child, Request::Call { proto: Some(2), .. }));
        let later: Request = serde_json::from_str(r#"{"call":"renew","key":"k"}"#).unwrap();
        assert!(matches!(later, Request::Unknown));
    }

    /// A `hello` decodes with the plugin's `state_dir` and without one, `finish` and `release`
    /// with the key they name; a `finish` without a key has an empty one.
    #[test]
    fn hello_finish_and_release_decode_their_members() {
        let with: Request = serde_json::from_str(
            r#"{"call":"hello","proto":2,"kind":"message","settings":{},"state_dir":"/var/afkd/tg"}"#,
        )
        .unwrap();
        assert!(matches!(
            with,
            Request::Hello { state_dir: Some(d), .. } if d == "/var/afkd/tg"
        ));
        let without: Request =
            serde_json::from_str(r#"{"call":"hello","proto":2,"kind":"message","settings":{}}"#)
                .unwrap();
        assert!(matches!(
            without,
            Request::Hello {
                state_dir: None,
                ..
            }
        ));
        let release: Request = serde_json::from_str(
            r#"{"call":"release","key":"telegram:-100/7","handed_back":true}"#,
        )
        .unwrap();
        assert!(matches!(release, Request::Release { key } if key == "telegram:-100/7"));
        let bare: Request = serde_json::from_str(r#"{"call":"finish"}"#).unwrap();
        assert!(matches!(bare, Request::Finish { key } if key.is_empty()));
    }

    /// A file serializes with its path and exactly one source, flat beside it.
    #[test]
    fn a_file_serializes_with_exactly_one_source() {
        let text = serde_json::to_value(WireFile::text("task/README.md", "hej")).unwrap();
        assert_eq!(
            text,
            serde_json::json!({"path": "task/README.md", "text": "hej"})
        );
        let from = serde_json::to_value(WireFile::from_path("task/a.pdf", "/s/a.pdf")).unwrap();
        assert_eq!(
            from,
            serde_json::json!({"path": "task/a.pdf", "from": "/s/a.pdf"})
        );
    }

    /// The unit's handle members sit at the top of `unit`, beside what its run gets, as
    /// afkd reads a unit.
    #[test]
    fn a_unit_line_carries_the_handle_flat() {
        let line = fire_line(&unit(&update("deploy 🚀", "what broke?", 1))).unwrap();
        let reply: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["fire"], true);
        let unit = &reply["unit"];
        assert_eq!(unit["id"], "9001");
        assert_eq!(unit["key"], "telegram:7712345678/9001");
        assert_eq!(unit["fields"]["update_id"], 9001);
        assert_eq!(unit["fields"]["message"]["caption"], "deploy 🚀");
        assert_eq!(
            unit["fields"]["message"]["reply_to_message"]["text"],
            "what broke?"
        );
        assert_eq!(unit["thread"], "telegram:-1001234567890");
        assert_eq!(unit["args"]["bot"]["token"], "7712345678:secret");
        assert_eq!(unit["args"]["bot"]["base_url"], "http://127.0.0.1:1");
        assert_eq!(unit["files"][0]["path"], "task/README.md");
        assert!(unit.get("handle").is_none(), "{unit}");
    }

    /// The most a message carries — a 4096-character caption on a photo, replying to a
    /// 4096-character text, each with 20 entities — made of the characters that cost the most
    /// on the line, three UTF-8 bytes each, fits afkd's line with the whole `Update` in it.
    #[test]
    fn the_largest_photo_reply_fits_the_line() {
        let text = "監".repeat(4096);
        let line = fire_line(&unit(&update(&text, &text, 20))).expect("fits");
        assert!(line.len() <= MAX_REPLY, "{}", line.len());
    }

    /// A unit past the cap is not written: a text of control characters, which JSON escapes to
    /// six bytes each, is.
    #[test]
    fn a_unit_past_the_cap_is_not_written() {
        let over = "\u{1}".repeat(4096);
        assert_eq!(
            fire_line(&unit(&update(&over, &over, 20))),
            None,
            "a line past the cap is not written"
        );
    }

    /// A returned value is one `ok` line holding it, unless it would not fit afkd's line.
    #[test]
    fn a_value_line_holds_the_value_or_refuses_it() {
        let line = value_line(&json!({"message_id": 4})).unwrap();
        assert_eq!(line, r#"{"ok":true,"value":{"message_id":4}}"#);
        let e = value_line(&json!({"text": "x".repeat(MAX_REPLY)})).unwrap_err();
        assert!(e.contains("over the"), "{e}");
    }

    /// A list of handles is one `ok` line with each flat, unless it would not fit afkd's line.
    #[test]
    fn a_handles_line_holds_the_handles_or_refuses_them() {
        let handle = |id: i64, text: &str| Handle {
            id: id.to_string(),
            key: format!("telegram:7712345678/{id}"),
            fields: json!({"update_id": id, "text": text}),
        };
        let line = handles_line(&[handle(1, "hej"), handle(2, "ビルド")]).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["ok"], true);
        assert_eq!(reply["handles"][1]["id"], "2");
        assert_eq!(reply["handles"][1]["key"], "telegram:7712345678/2");
        assert_eq!(reply["handles"][1]["fields"]["text"], "ビルド");
        assert_eq!(
            handles_line(&[]).unwrap(),
            r#"{"handles":[],"ok":true}"#,
            "no update is an empty list"
        );
        let e = handles_line(&[handle(1, &"x".repeat(MAX_REPLY))]).unwrap_err();
        assert!(e.contains("over the") && e.contains("limit"), "{e}");
    }
}
