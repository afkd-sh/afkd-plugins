//! The kinds of Bot API `Update`, and where each is placed: the one table the trigger reads
//! to decide whether an update starts a run and what thread, env and brief it gets.
//!
//! An `Update` is its `update_id` and one more field, named for the kind of update it is
//! (`message`, `callback_query`, …). [`kind_of`] reads that name, and [`placed`] reads from the
//! kind's object the id `chats` is held against: the chat where the kind has one (a
//! `callback_query` by its message's chat), else the sender (`from` or `user`), and for a kind
//! with neither (a `poll`) none, which is always taken. The table is keyed by the `Update`
//! field's own name; a test holds it to the manifest's `Update`, so a Bot API with a new kind
//! fails until the kind is placed here.

use serde_json::Value;

/// Where a kind's update is placed, by paths into the kind's own object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    /// By the chat the path names.
    Chat(&'static str),
    /// By the chat the first path names where the update has one, else by the sender the second
    /// names.
    ChatElseSender(&'static str, &'static str),
    /// By the sender the path names.
    Sender(&'static str),
    /// By neither: the update is always taken.
    Neither,
}

/// One kind of update.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Kind {
    /// The `Update` field the kind is sent in.
    pub(crate) name: &'static str,
    pub(crate) place: Place,
    /// Whether the kind's object is a `Message`, which has a text and files.
    pub(crate) message_like: bool,
    /// The path to the id of the message the update is about, for the run's env.
    pub(crate) message_id: Option<&'static str>,
}

/// A kind whose object is a `Message`.
const fn message(name: &'static str) -> Kind {
    Kind {
        name,
        place: Place::Chat("chat.id"),
        message_like: true,
        message_id: Some("message_id"),
    }
}

/// A kind placed by `place`, whose object is no `Message`, and that names no message.
const fn other(name: &'static str, place: Place) -> Kind {
    Kind {
        name,
        place,
        message_like: false,
        message_id: None,
    }
}

/// Every kind of `Update`, in the order the Bot API lists them.
pub(crate) const KINDS: &[Kind] = &[
    message("message"),
    message("edited_message"),
    message("channel_post"),
    message("edited_channel_post"),
    other("business_connection", Place::Sender("user.id")),
    message("business_message"),
    message("edited_business_message"),
    other("deleted_business_messages", Place::Chat("chat.id")),
    message("guest_message"),
    Kind {
        message_id: Some("message_id"),
        ..other("message_reaction", Place::Chat("chat.id"))
    },
    other("message_reaction_count", Place::Chat("chat.id")),
    other("inline_query", Place::Sender("from.id")),
    other("chosen_inline_result", Place::Sender("from.id")),
    Kind {
        message_id: Some("message.message_id"),
        ..other(
            "callback_query",
            Place::ChatElseSender("message.chat.id", "from.id"),
        )
    },
    other("widget_query", Place::ChatElseSender("chat.id", "from.id")),
    other("shared_widget_query", Place::Sender("from.id")),
    other("shipping_query", Place::Sender("from.id")),
    other("pre_checkout_query", Place::Sender("from.id")),
    other("purchased_paid_media", Place::Sender("from.id")),
    other("poll", Place::Neither),
    other(
        "poll_answer",
        Place::ChatElseSender("voter_chat.id", "user.id"),
    ),
    other("my_chat_member", Place::Chat("chat.id")),
    other("chat_member", Place::Chat("chat.id")),
    other("chat_join_request", Place::Chat("chat.id")),
    other("chat_boost", Place::Chat("chat.id")),
    other("removed_chat_boost", Place::Chat("chat.id")),
    other("managed_bot", Place::Sender("user.id")),
    other("subscription", Place::Sender("user.id")),
    other("stopped_message_generation", Place::Chat("chat.id")),
];

/// The kind named `name`, or `None` for one a later Telegram sends.
pub(crate) fn kind(name: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|k| k.name == name)
}

/// Whether the kind `name` is one whose object is a `Message`.
pub(crate) fn is_message_like(name: &str) -> bool {
    kind(name).is_some_and(|k| k.message_like)
}

/// The kind `raw` is: the one field beside `update_id`, `None` for an update with none.
pub(crate) fn kind_of(raw: &Value) -> Option<&str> {
    raw.as_object()?
        .keys()
        .map(String::as_str)
        .find(|key| *key != "update_id")
}

/// Where an update is placed: the id of its chat, and of its sender, each where the kind has
/// one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Placed {
    pub(crate) chat: Option<String>,
    pub(crate) sender: Option<String>,
}

impl Placed {
    /// The id `chats` is held against: the chat, else the sender; `None` for an update with
    /// neither.
    pub(crate) fn deciding(&self) -> Option<&str> {
        self.chat.as_deref().or(self.sender.as_deref())
    }

    /// What the deciding id is: `"chat"` or `"sender"`.
    pub(crate) fn deciding_is(&self) -> &'static str {
        if self.chat.is_some() {
            "chat"
        } else {
            "sender"
        }
    }
}

/// The id at the dotted `path` of `object`, as text: a number or a string.
fn id_at(object: &Value, path: &str) -> Option<String> {
    let mut at = object;
    for part in path.split('.') {
        at = at.get(part)?;
    }
    match at {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

/// Where the update `raw`, of kind `kind`, is placed. A kind the table lacks is placed nowhere.
pub(crate) fn placed(kind: &str, raw: &Value) -> Placed {
    let Some(entry) = self::kind(kind) else {
        return Placed::default();
    };
    let object = &raw[kind];
    match entry.place {
        Place::Chat(path) => Placed {
            chat: id_at(object, path),
            sender: None,
        },
        Place::ChatElseSender(chat, sender) => Placed {
            chat: id_at(object, chat),
            sender: id_at(object, sender),
        },
        Place::Sender(path) => Placed {
            chat: None,
            sender: id_at(object, path),
        },
        Place::Neither => Placed::default(),
    }
}

/// The id of the message the update `raw` of kind `kind` is about, where the kind names one.
pub(crate) fn message_id(kind: &str, raw: &Value) -> Option<String> {
    let path = self::kind(kind)?.message_id?;
    id_at(&raw[kind], path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{grouped, tables, MANIFEST};
    use serde_json::json;

    /// Every kind of the manifest's `Update` is in the table, and every kind of the table is
    /// the manifest's: a regenerated Bot API with a new kind fails here until it is placed.
    #[test]
    fn every_update_field_but_the_id_is_a_placed_kind() {
        let tables = tables(MANIFEST);
        let handles = grouped(&tables, "handle", "handle.field");
        let (_, fields) = &handles[0];
        let mut fields: Vec<&str> = fields
            .iter()
            .map(|f| f["name"].trim_matches('"'))
            .filter(|name| *name != "update_id")
            .collect();
        let mut table: Vec<&str> = KINDS.iter().map(|k| k.name).collect();
        fields.sort_unstable();
        table.sort_unstable();
        assert_eq!(table, fields);
    }

    /// A fixture of each kind, with its deciding chat and sender.
    fn fixtures() -> Vec<(&'static str, Value, Placed)> {
        let chat = json!({"id": -1001234567890_i64, "title": "Drift", "type": "supergroup"});
        let user = json!({"id": 111111111, "is_bot": false, "first_name": "Anna"});
        let message = json!({"message_id": 4711, "chat": chat, "date": 1, "from": user});
        let in_chat = || Placed {
            chat: Some("-1001234567890".into()),
            sender: None,
        };
        let by_user = || Placed {
            chat: None,
            sender: Some("111111111".into()),
        };
        let mut all: Vec<(&str, Value, Placed)> = Vec::new();
        for name in [
            "message",
            "edited_message",
            "channel_post",
            "edited_channel_post",
            "business_message",
            "edited_business_message",
            "guest_message",
        ] {
            all.push((name, message.clone(), in_chat()));
        }
        for name in [
            "deleted_business_messages",
            "message_reaction",
            "message_reaction_count",
            "my_chat_member",
            "chat_member",
            "chat_join_request",
            "chat_boost",
            "removed_chat_boost",
            "stopped_message_generation",
        ] {
            all.push((name, json!({"chat": chat, "message_id": 4711}), in_chat()));
        }
        for name in [
            "inline_query",
            "chosen_inline_result",
            "shared_widget_query",
            "shipping_query",
            "pre_checkout_query",
            "purchased_paid_media",
        ] {
            all.push((name, json!({"from": user}), by_user()));
        }
        for name in ["business_connection", "managed_bot", "subscription"] {
            all.push((name, json!({"user": user}), by_user()));
        }
        all.push((
            "callback_query",
            json!({"id": "1", "from": user, "message": message}),
            Placed {
                chat: Some("-1001234567890".into()),
                sender: Some("111111111".into()),
            },
        ));
        all.push((
            "widget_query",
            json!({"id": "1", "from": user, "chat": chat}),
            Placed {
                chat: Some("-1001234567890".into()),
                sender: Some("111111111".into()),
            },
        ));
        all.push((
            "poll_answer",
            json!({"poll_id": "1", "voter_chat": chat}),
            in_chat(),
        ));
        all.push((
            "poll",
            json!({"id": "1", "question": "Ship it?"}),
            Placed::default(),
        ));
        all
    }

    /// Each kind's deciding id is read off a fixture of it.
    #[test]
    fn each_kinds_deciding_id_is_read_off_its_fixture() {
        let fixtures = fixtures();
        assert_eq!(fixtures.len(), KINDS.len(), "a fixture of every kind");
        for (name, object, want) in fixtures {
            let raw = json!({"update_id": 9001, name: object});
            assert_eq!(kind_of(&raw), Some(name));
            assert_eq!(placed(name, &raw), want, "{name}");
        }
    }

    /// A callback query from an inline message has no chat and falls back to its sender, and
    /// a poll answer of a user is their own.
    #[test]
    fn a_callback_query_from_an_inline_message_falls_back_to_its_sender() {
        let raw = json!({"update_id": 9002, "callback_query": {
            "id": "7", "from": {"id": 222222222, "is_bot": false, "first_name": "Bo"},
            "inline_message_id": "AgAAAA", "chat_instance": "c"}});
        let at = placed("callback_query", &raw);
        assert_eq!(at.chat, None);
        assert_eq!(at.deciding(), Some("222222222"));
        assert_eq!(at.deciding_is(), "sender");
        assert_eq!(message_id("callback_query", &raw), None);

        let answer = json!({"update_id": 9003, "poll_answer": {
            "poll_id": "9", "user": {"id": 333333333, "is_bot": false, "first_name": "Cy"},
            "option_ids": [1]}});
        assert_eq!(placed("poll_answer", &answer).deciding(), Some("333333333"));
    }

    /// The kinds that name a message give its id; the rest give none.
    #[test]
    fn the_message_id_is_named_by_the_kinds_that_carry_one() {
        let message = json!({"update_id": 1, "edited_message": {"message_id": 4711}});
        assert_eq!(
            message_id("edited_message", &message).as_deref(),
            Some("4711")
        );
        let callback = json!({"update_id": 1, "callback_query": {"message": {"message_id": 5}}});
        assert_eq!(
            message_id("callback_query", &callback).as_deref(),
            Some("5")
        );
        let reaction = json!({"update_id": 1, "message_reaction": {"message_id": 6}});
        assert_eq!(
            message_id("message_reaction", &reaction).as_deref(),
            Some("6")
        );
        let poll = json!({"update_id": 1, "poll": {"id": "1"}});
        assert_eq!(message_id("poll", &poll), None);
    }

    /// A kind the table lacks is placed nowhere, and an update with only its id has no kind.
    #[test]
    fn a_kind_the_table_lacks_is_placed_nowhere() {
        let raw = json!({"update_id": 1, "hologram": {"chat": {"id": 5}}});
        assert_eq!(kind_of(&raw), Some("hologram"));
        assert_eq!(placed("hologram", &raw), Placed::default());
        assert!(!is_message_like("hologram"));
        assert_eq!(kind_of(&json!({"update_id": 1})), None);
        assert!(is_message_like("channel_post") && !is_message_like("callback_query"));
    }
}
