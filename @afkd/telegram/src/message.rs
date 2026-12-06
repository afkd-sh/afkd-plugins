//! A Telegram update as the run sees it: the facts of a Bot API `Message` the trigger and
//! the brief read (its chat, sender, text, reply and files), the `Update` handle's id and key,
//! and the brief a run reads, of a message and of any other kind of update. The `Update` a
//! config reads is [`crate::shape::shape`] of Telegram's own JSON, not made here.

use std::fmt::Write as _;

use serde::Serialize;
use serde_json::Value;

use crate::botapi::{TgFile, TgMessage};
use crate::file::FetchedFile;
use crate::shape::kind_fields;
use crate::update::Placed;

/// The prefix every key carries.
const KEY_PREFIX: &str = "telegram:";

/// A `telegram.Update` handle: Telegram's `update_id` as its id, the key afkd claims it under,
/// and its fields, which are the `Update` object of the manifest's types.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Handle {
    pub(crate) id: String,
    pub(crate) key: String,
    pub(crate) fields: Value,
}

/// What the trigger and the brief read of a message, each as text: `""` or an empty list for
/// what a message does not carry.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Facts {
    /// The chat's id.
    pub(crate) chat: String,
    /// The sender's user id, `""` for a message sent on behalf of a chat.
    pub(crate) sender: String,
    /// The sender's name, or `@username` when they have none.
    pub(crate) sender_name: String,
    /// The text, or a file's caption.
    pub(crate) text: String,
    /// The id of the message it replies to, `""` for none.
    pub(crate) reply_to: String,
}

/// The facts of `message`.
pub(crate) fn facts(message: &TgMessage) -> Facts {
    Facts {
        chat: message.chat.id.to_string(),
        sender: message
            .from
            .as_ref()
            .map(|u| u.id.to_string())
            .unwrap_or_default(),
        sender_name: sender_name(message),
        text: text_of(message).to_string(),
        reply_to: message
            .reply_to_message
            .as_ref()
            .map(|r| r.message_id.to_string())
            .unwrap_or_default(),
    }
}

/// The key of update `update_id` of the bot `bot_id`: `telegram:<bot id>/<update id>`.
pub(crate) fn key(bot_id: &str, update_id: i64) -> String {
    format!("{KEY_PREFIX}{bot_id}/{update_id}")
}

/// The thread a chat's runs share, so a session agent carries a chat's conversation on.
pub(crate) fn thread(chat: &str) -> String {
    format!("{KEY_PREFIX}{chat}")
}

/// The text a message carries: its text, else its caption, else `""`.
fn text_of(message: &TgMessage) -> &str {
    message
        .text
        .as_deref()
        .or(message.caption.as_deref())
        .unwrap_or("")
}

/// Who sent `message`, as a person reads it: their first and last name, else `@username`,
/// else the chat's title for a message sent on behalf of a chat.
fn sender_name(message: &TgMessage) -> String {
    match &message.from {
        Some(user) => {
            let name = match &user.last_name {
                Some(last) if !last.is_empty() => format!("{} {last}", user.first_name),
                _ => user.first_name.clone(),
            };
            match (&user.username, name.trim().is_empty()) {
                (Some(username), true) => format!("@{username}"),
                _ => name.trim().to_string(),
            }
        }
        None => message.chat.title.clone().unwrap_or_default(),
    }
}

/// One file a message carries, as the brief lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileRef {
    /// `document`, `photo`, `video`, `audio` or `voice`.
    pub(crate) kind: &'static str,
    /// The file id `get_file` takes.
    pub(crate) id: String,
    /// Its name, when Telegram has one.
    pub(crate) name: Option<String>,
    /// Its size in bytes, when Telegram says.
    pub(crate) size: Option<u64>,
    /// A photo's width and height.
    pub(crate) dims: Option<(u32, u32)>,
}

/// The files `message` carries: its document, the largest size of its photo, its video,
/// audio or voice.
pub(crate) fn files_of(message: &TgMessage) -> Vec<FileRef> {
    let of = |kind, f: &TgFile| FileRef {
        kind,
        id: f.file_id.clone(),
        name: f.file_name.clone(),
        size: f.file_size,
        dims: None,
    };
    let mut files = Vec::new();
    if let Some(d) = &message.document {
        files.push(of("document", d));
    }
    if let Some(largest) = message
        .photo
        .iter()
        .flatten()
        .max_by_key(|p| u64::from(p.width) * u64::from(p.height))
    {
        files.push(FileRef {
            kind: "photo",
            id: largest.file_id.clone(),
            name: None,
            size: largest.file_size,
            dims: Some((largest.width, largest.height)),
        });
    }
    for (kind, file) in [
        ("video", &message.video),
        ("audio", &message.audio),
        ("voice", &message.voice),
    ] {
        if let Some(f) = file {
            files.push(of(kind, f));
        }
    }
    files
}

/// The brief a run reads in `task/README.md` for the update `raw`, of kind `kind`, placed at
/// `placed`. A kind that carries a message (`message` is its `TgMessage`) gives [`brief`]: the
/// message's text and files. Any other kind gives its own fields: a heading naming the kind and
/// the update's id, the chat and the sender it is placed by, and a `field: value` line for each
/// field the kind's object has, in the order the Bot API lists them, a scalar as it is and an
/// object or a list as compact JSON.
pub(crate) fn brief_of(
    kind: Option<&str>,
    raw: &Value,
    placed: &Placed,
    message: Option<&TgMessage>,
    fetched: &[FetchedFile],
) -> String {
    if let Some(message) = message {
        return brief(kind.unwrap_or("message"), message, fetched);
    }
    let id = raw["update_id"].as_i64().unwrap_or_default();
    let mut out = match kind {
        Some(kind) => format!("# Telegram {kind} update {id}\n\n"),
        None => format!("# Telegram update {id}\n\n"),
    };
    if let Some(chat) = &placed.chat {
        let _ = writeln!(out, "Chat: {chat}");
    }
    if let Some(sender) = &placed.sender {
        let _ = writeln!(out, "From: user {sender}");
    }
    if placed.chat.is_some() || placed.sender.is_some() {
        out.push('\n');
    }
    let object = kind
        .and_then(|kind| raw.get(kind))
        .and_then(Value::as_object);
    if let (Some(kind), Some(object)) = (kind, object) {
        // The fields the Bot API lists for the kind; a kind it does not know yet, its own.
        let names =
            kind_fields(kind).unwrap_or_else(|| object.keys().map(String::as_str).collect());
        for name in names {
            let Some(value) = object.get(name).filter(|v| !v.is_null()) else {
                continue;
            };
            let _ = match value {
                Value::String(text) => writeln!(out, "{name}: {text}"),
                other => writeln!(out, "{name}: {other}"),
            };
        }
    }
    out
}

/// The brief of a `message` of kind `kind` (`message`, `edited_message`, `channel_post`, …): who
/// sent it, where and when, what it replies to, its text, and a line per file with what
/// `get_file` takes. A file in `fetched` is in the folder beside the brief, and its line links
/// it by its relative name, a photo embedded `![name](<name>)` and any other file linked
/// `[name](<name>)`; the line of a file that is not there is the file id alone. afkd frames
/// the brief as data before writing it.
pub(crate) fn brief(kind: &str, message: &TgMessage, fetched: &[FetchedFile]) -> String {
    let facts = facts(message);
    let mut out = format!(
        "# Telegram {kind} {} in chat {}",
        message.message_id, facts.chat
    );
    if let Some(title) = &message.chat.title {
        let _ = write!(out, " ({title})");
    }
    out.push_str("\n\n");
    let from = match facts.sender.as_str() {
        "" => facts.sender_name.clone(),
        id => format!("{} (user {id})", facts.sender_name),
    };
    let _ = writeln!(out, "From: {from}");
    let _ = writeln!(out, "Sent: {}", utc(message.date));
    if !facts.reply_to.is_empty() {
        let _ = writeln!(out, "Replying to: message {}", facts.reply_to);
    }
    out.push('\n');
    match facts.text.as_str() {
        "" => out.push_str("(no text)\n"),
        text => {
            out.push_str(text);
            out.push('\n');
        }
    }
    let files = files_of(message);
    if !files.is_empty() {
        out.push_str(
            "\nFiles, each fetched by its file id; one linked here is already in this folder:\n",
        );
        for f in files {
            let _ = write!(out, "- {}", f.kind);
            if let Some(file) = fetched.iter().find(|file| file.id == f.id) {
                let text = file.name.replace('[', "\\[").replace(']', "\\]");
                let embed = if f.kind == "photo" { "!" } else { "" };
                let _ = write!(out, " {embed}[{text}](<{}>)", file.name);
            } else if let Some(name) = &f.name {
                let _ = write!(out, " {name}");
            }
            if let Some((w, h)) = f.dims {
                let _ = write!(out, ", {w}x{h}");
            }
            if let Some(size) = f.size {
                let _ = write!(out, ", {size} bytes");
            }
            let _ = writeln!(out, ": {}", f.id);
        }
    }
    out
}

/// `secs` since the epoch as an RFC 3339 UTC time, `2026-11-09T09:58:00Z`.
fn utc(secs: i64) -> String {
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's days-to-civil, over the proleptic Gregorian calendar.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A fixture message, read as the trigger reads one.
    fn message(json: &str) -> TgMessage {
        serde_json::from_str(json).unwrap()
    }

    /// A photo with a caption, replying to an earlier message, from a user with a full
    /// name, in a supergroup: as Telegram sends one.
    const PHOTO_REPLY: &str = r#"{"message_id":4711,
        "from":{"id":111111111,"is_bot":false,"first_name":"Anna","last_name":"Lindqvist",
                "username":"annal","language_code":"sv"},
        "chat":{"id":-1001234567890,"title":"Drift 🚀","type":"supergroup"},
        "date":1794218280,
        "reply_to_message":{"message_id":4710,"from":{"id":222222222,"is_bot":false,
                "first_name":"陳"},"chat":{"id":-1001234567890,"title":"Drift 🚀",
                "type":"supergroup"},"date":1794218200,"text":"what broke?"},
        "photo":[{"file_id":"AgACAgQAAxkBAAIBPWcS_small","file_unique_id":"AQADs","file_size":1290,
                  "width":90,"height":68},
                 {"file_id":"AgACAgQAAxkBAAIBPWcS_large","file_unique_id":"AQADl",
                  "file_size":102400,"width":1280,"height":960},
                 {"file_id":"AgACAgQAAxkBAAIBPWcS_mid","file_unique_id":"AQADm",
                  "file_size":21734,"width":320,"height":240}],
        "caption":"デプロイ failed here — see the log ⬇"}"#;

    #[test]
    fn a_photo_reply_has_every_fact() {
        let m = message(PHOTO_REPLY);
        assert_eq!(
            facts(&m),
            Facts {
                chat: "-1001234567890".into(),
                sender: "111111111".into(),
                sender_name: "Anna Lindqvist".into(),
                text: "デプロイ failed here — see the log ⬇".into(),
                reply_to: "4710".into(),
            },
            "the caption is the text"
        );
        assert_eq!(
            files_of(&m).into_iter().map(|f| f.id).collect::<Vec<_>>(),
            ["AgACAgQAAxkBAAIBPWcS_large"],
            "the largest size is the photo"
        );
    }

    /// Each file kind lands in `files`; a message from a chat has no sender but the chat's
    /// title, and a user with no name is their `@username`.
    #[test]
    fn every_file_kind_and_sender_maps() {
        let base = |extra: &str| {
            format!(
                r#"{{"message_id":9,"chat":{{"id":42,"type":"private","first_name":"Ola"}},
                    "date":1794218280,{extra}}}"#
            )
        };
        for kind in ["document", "video", "audio", "voice"] {
            let m = message(&base(&format!(
                r#""from":{{"id":42,"is_bot":false,"first_name":"Ola"}},
                   "{kind}":{{"file_id":"{kind}-id","file_unique_id":"u","file_size":10}}"#
            )));
            assert_eq!(files_of(&m)[0].id, format!("{kind}-id"), "{kind}");
            assert_eq!(files_of(&m)[0].kind, kind);
        }
        let channel = message(
            r#"{"message_id":3,"sender_chat":{"id":-1009,"title":"Ops","type":"channel"},
                "chat":{"id":-1009,"title":"Ops","type":"supergroup"},"date":1,"text":"hej"}"#,
        );
        let f = facts(&channel);
        assert_eq!((f.sender.as_str(), f.sender_name.as_str()), ("", "Ops"));
        assert_eq!(f.reply_to, "");
        assert!(files_of(&channel).is_empty());

        let nameless = message(&base(
            r#""from":{"id":7,"is_bot":false,"first_name":"","username":"ghost"},"text":"x""#,
        ));
        assert_eq!(facts(&nameless).sender_name, "@ghost");

        let sticker = message(&base(
            r#""from":{"id":7,"is_bot":false,"first_name":"Ola"},
               "sticker":{"file_id":"s","file_unique_id":"u","type":"regular","width":512,
                          "height":512,"is_animated":false,"is_video":false}"#,
        ));
        assert!(files_of(&sticker).is_empty(), "a sticker is no file");
        assert_eq!(facts(&sticker).text, "");
    }

    /// An update's key is its bot's id and its own, and a chat's thread its id alone.
    #[test]
    fn a_key_is_the_bot_and_the_update() {
        assert_eq!(key("7712345678", 9001), "telegram:7712345678/9001");
        assert_eq!(thread("-1001234567890"), "telegram:-1001234567890");
    }

    #[test]
    fn the_brief_names_sender_reply_text_and_files() {
        assert_eq!(
            brief("message", &message(PHOTO_REPLY), &[]),
            "# Telegram message 4711 in chat -1001234567890 (Drift 🚀)\n\n\
             From: Anna Lindqvist (user 111111111)\n\
             Sent: 2026-11-09T09:58:00Z\n\
             Replying to: message 4710\n\n\
             デプロイ failed here — see the log ⬇\n\n\
             Files, each fetched by its file id; one linked here is already in this folder:\n\
             - photo, 1280x960, 102400 bytes: AgACAgQAAxkBAAIBPWcS_large\n"
        );
        let doc = message(
            r#"{"message_id":5,"from":{"id":1,"is_bot":false,"first_name":"Ola"},
                "chat":{"id":1,"type":"private","first_name":"Ola"},"date":0,
                "document":{"file_name":"deploy.log","mime_type":"text/plain",
                            "file_id":"BQACAgQ","file_unique_id":"u","file_size":2048}}"#,
        );
        assert_eq!(
            brief("message", &doc, &[]),
            "# Telegram message 5 in chat 1\n\nFrom: Ola (user 1)\nSent: 1970-01-01T00:00:00Z\n\n\
             (no text)\n\n\
             Files, each fetched by its file id; one linked here is already in this folder:\n\
             - document deploy.log, 2048 bytes: BQACAgQ\n"
        );
    }

    /// A photo and a PDF that were downloaded are linked by their relative names, the photo
    /// embedded, each keeping its kind, size and file id; a third file that was not keeps the
    /// line it has without them.
    #[test]
    fn the_brief_links_the_files_it_downloaded() {
        let m = message(
            r#"{"message_id":8,"from":{"id":1,"is_bot":false,"first_name":"Ola"},
                "chat":{"id":1,"type":"private","first_name":"Ola"},"date":0,
                "photo":[{"file_id":"PH","file_unique_id":"u","file_size":900,
                          "width":800,"height":600}],
                "document":{"file_name":"report [final].pdf","file_id":"DOC",
                            "file_unique_id":"u","file_size":2048},
                "video":{"file_name":"big.mp4","file_id":"VID","file_unique_id":"u",
                         "file_size":99999999}}"#,
        );
        let fetched = |id: &str, name: &str| FetchedFile {
            id: id.into(),
            name: name.into(),
            path: format!("/state/{name}").into(),
        };
        let files = [
            fetched("PH", "photo.jpg"),
            fetched("DOC", "report [final].pdf"),
        ];
        assert_eq!(
            brief("message", &m, &files),
            "# Telegram message 8 in chat 1\n\nFrom: Ola (user 1)\nSent: 1970-01-01T00:00:00Z\n\n\
             (no text)\n\n\
             Files, each fetched by its file id; one linked here is already in this folder:\n\
             - document [report \\[final\\].pdf](<report [final].pdf>), 2048 bytes: DOC\n\
             - photo ![photo.jpg](<photo.jpg>), 800x600, 900 bytes: PH\n\
             - video big.mp4, 99999999 bytes: VID\n"
        );
    }

    /// The brief of an update `raw`, as the trigger writes one.
    fn brief_for(raw: &Value) -> String {
        let kind = crate::update::kind_of(raw);
        let placed = kind
            .map(|k| crate::update::placed(k, raw))
            .unwrap_or_default();
        brief_of(kind, raw, &placed, None, &[])
    }

    /// A message of another message-like kind has the brief of a message, its heading naming
    /// the kind.
    #[test]
    fn a_message_like_kind_has_the_brief_of_a_message_naming_its_kind() {
        let m = message(PHOTO_REPLY);
        let raw = json!({"update_id": 9001});
        let placed = Placed::default();
        let edited = brief_of(Some("edited_message"), &raw, &placed, Some(&m), &[]);
        assert!(
            edited.starts_with(
                "# Telegram edited_message 4711 in chat -1001234567890 (Drift 🚀)\n\n"
            ),
            "{edited}"
        );
        assert_eq!(
            edited.replacen("edited_message", "message", 1),
            brief("message", &m, &[])
        );
    }

    /// A callback query is its chat and sender and each field of its object, in the Bot API's
    /// order: a scalar as it is, an object as compact JSON, and a field Telegram left out not
    /// at all.
    #[test]
    fn a_callback_query_brief_lists_its_fields() {
        let raw = json!({"update_id": 9101, "callback_query": {
            "id": "4382", "chat_instance": "-5521", "data": "deploy:yes",
            "from": {"id": 111111111, "is_bot": false, "first_name": "Anna"},
            "message": {"message_id": 4711, "date": 1794218280, "text": "Deploy?",
                        "chat": {"id": -1001234567890_i64, "title": "Drift",
                                 "type": "supergroup"}}}});
        assert_eq!(
            brief_for(&raw),
            "# Telegram callback_query update 9101\n\n\
             Chat: -1001234567890\n\
             From: user 111111111\n\n\
             id: 4382\n\
             from: {\"first_name\":\"Anna\",\"id\":111111111,\"is_bot\":false}\n\
             message: {\"chat\":{\"id\":-1001234567890,\"title\":\"Drift\",\"type\":\"supergroup\"},\
             \"date\":1794218280,\"message_id\":4711,\"text\":\"Deploy?\"}\n\
             chat_instance: -5521\n\
             data: deploy:yes\n"
        );
    }

    /// A reaction is its chat, and its lists as JSON, the empty one too.
    #[test]
    fn a_message_reaction_brief_lists_its_fields() {
        let raw = json!({"update_id": 9102, "message_reaction": {
            "chat": {"id": -1001234567890_i64, "title": "Drift", "type": "supergroup"},
            "message_id": 4711, "date": 1794218400, "old_reaction": [],
            "user": {"id": 222222222, "is_bot": false, "first_name": "Bo"},
            "new_reaction": [{"type": "emoji", "emoji": "👍"}]}});
        assert_eq!(
            brief_for(&raw),
            "# Telegram message_reaction update 9102\n\n\
             Chat: -1001234567890\n\n\
             chat: {\"id\":-1001234567890,\"title\":\"Drift\",\"type\":\"supergroup\"}\n\
             message_id: 4711\n\
             user: {\"first_name\":\"Bo\",\"id\":222222222,\"is_bot\":false}\n\
             date: 1794218400\n\
             old_reaction: []\n\
             new_reaction: [{\"emoji\":\"👍\",\"type\":\"emoji\"}]\n"
        );
    }

    /// A poll answer has no chat: it is its sender's.
    #[test]
    fn a_poll_answer_brief_lists_its_fields_and_its_sender() {
        let raw = json!({"update_id": 9103, "poll_answer": {
            "poll_id": "5195", "option_ids": [1], "option_persistent_ids": ["b"],
            "user": {"id": 333333333, "is_bot": false, "first_name": "Cy"}}});
        assert_eq!(
            brief_for(&raw),
            "# Telegram poll_answer update 9103\n\n\
             From: user 333333333\n\n\
             poll_id: 5195\n\
             user: {\"first_name\":\"Cy\",\"id\":333333333,\"is_bot\":false}\n\
             option_ids: [1]\n\
             option_persistent_ids: [\"b\"]\n"
        );
    }

    /// A kind the schema lacks lists the fields it came with, and an update with no kind is
    /// its heading alone.
    #[test]
    fn a_kind_from_a_later_telegram_lists_its_own_fields() {
        let raw = json!({"update_id": 9104, "hologram": {"zeta": 1, "alpha": "a"}});
        assert_eq!(
            brief_for(&raw),
            "# Telegram hologram update 9104\n\nalpha: a\nzeta: 1\n"
        );
        assert_eq!(
            brief_for(&json!({"update_id": 9105})),
            "# Telegram update 9105\n\n"
        );
    }

    #[test]
    fn utc_reads_the_calendar() {
        assert_eq!(utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(utc(1_794_218_280), "2026-11-09T09:58:00Z");
        assert_eq!(utc(4_102_444_799), "2099-12-31T23:59:59Z");
    }
}
