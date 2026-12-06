//! Read the `message` kind's settings block, as afkd lowers it to JSON in `hello`, into a
//! [`MessageConfig`], and say what a request reaches the Bot API with ([`Credentials`]). The
//! plugin has no settings of its own: an action's `bot` is an argument of the call.
//!
//! afkd has already typed the block against the manifest: every key is one it declares,
//! `token` and `chats` are present in a service, and each value is of its declared type. What
//! is left here is what a manifest cannot say: a token or a chat list that is empty.
//!
//! The lowering (afkd's `plugintrigger::settings_json`): a scalar is a string, and a
//! `list[…]` is an array — of the one item, or holding the array of several.

use serde_json::{json, Map, Value};

use crate::client::TELEGRAM_BASE;
use crate::shape::{unshape, Ty};

/// What a request reaches the Bot API with: the bot's token and the API root.
///
/// `Debug` is **hand-written** so the token reaches no diagnostic.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Credentials {
    pub(crate) token: String,
    /// The API root, Telegram's unless `base_url` names another. A testability seam, not a
    /// user-facing knob.
    pub(crate) base_url: String,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

/// A validated `message` trigger configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MessageConfig {
    pub(crate) credentials: Credentials,
    /// The bot's id, the token's part before its `:`: what an update's key is made of.
    pub(crate) bot_id: String,
    /// The ids of the chats and senders whose updates start a run, as written; never empty.
    pub(crate) chats: Vec<String>,
    /// The kinds of update `getUpdates` is asked for, in Telegram's words (`edited_message`);
    /// empty for Telegram's default.
    pub(crate) allowed_updates: Vec<String>,
}

/// One setting as the manifest declares it: its name, its `type`, and its other keys
/// with their values as the manifest spells them (`("required", "true")`).
#[cfg(test)]
pub(crate) type Declared = (
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
);

/// The `message` kind's settings as the manifest declares them, in its order. afkd reads the
/// manifest, never this: it is what `manifest.rs`'s test holds `afkd-plugin.toml` to.
#[cfg(test)]
pub(crate) const SETTINGS: &[Declared] = &[
    ("token", "str", &[("required", "true")]),
    ("chats", "list[str]", &[("required", "true")]),
    ("allowed_updates", "list[UpdateType]", &[]),
    ("base_url", "str", &[]),
];

/// Read the lowered `settings` into a [`MessageConfig`], or say which setting it cannot use.
pub(crate) fn message_config(settings: &Value) -> Result<MessageConfig, String> {
    let empty = Map::new();
    let settings = settings.as_object().unwrap_or(&empty);
    let token = scalar(settings, "token").filter(|t| !t.is_empty()).ok_or(
        "setting `token`: `token` is required: write the bot's token, as BotFather gave it",
    )?;
    // A bot's token is `<bot id>:<secret>`, and the id keys every update it claims.
    let Some((bot_id, _)) = token.split_once(':').filter(|(id, _)| !id.is_empty()) else {
        return Err(
            "setting `token`: `token` is not a bot token: it is the bot's id, a colon and a \
             secret, as BotFather gave it"
                .into(),
        );
    };
    let bot_id = bot_id.to_string();
    let chats = list(settings, "chats");
    if chats.is_empty() {
        return Err(
            "setting `chats`: `chats` is required: list the ids of the chats and senders whose \
             updates start a run"
                .into(),
        );
    }
    let allowed_updates = list(settings, "allowed_updates")
        .iter()
        .map(|member| update_word(member))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(MessageConfig {
        credentials: Credentials {
            token,
            base_url: base_url(settings),
        },
        bot_id,
        chats,
        allowed_updates,
    })
}

/// The word Telegram writes the `UpdateType` member `member` as, `Edited_Message` as
/// `edited_message`, or the sentence refusing a member that has none (`Unknown` among them).
fn update_word(member: &str) -> Result<String, String> {
    let ty = Ty::Enum("UpdateType".into());
    // An enum's member holds no file, so nothing is ever uploaded.
    let upload = &mut |_: &str| Err(format!("`{member}` is no file"));
    match unshape(&ty, &Value::String(member.into()), upload) {
        Ok(Value::String(word)) => Ok(word),
        Ok(_) => Err(format!("setting `allowed_updates`: `{member}` is no word")),
        Err(e) => Err(format!(
            "setting `allowed_updates`: {e}: write each as the Bot API's update kind in \
             Ada_Case, as `Edited_Message`"
        )),
    }
}

/// The `telegram.Bot` object of `creds`, as a slot is handed it and an action takes it: the
/// bot's `token` and the API root, `base_url`.
pub(crate) fn bot_value(creds: &Credentials) -> Value {
    json!({"token": creds.token, "base_url": creds.base_url})
}

/// The credentials the `telegram.Bot` an action was called with names: its `token`, which
/// must not be empty, and its `base_url`, Telegram's when it is left out.
pub(crate) fn bot_credentials(bot: Option<&Value>) -> Result<Credentials, String> {
    let bot = match bot {
        Some(Value::Object(bot)) => bot,
        Some(_) => return Err("parameter bot must be a telegram.Bot".into()),
        None => return Err("parameter bot is required".into()),
    };
    let token = scalar(bot, "token")
        .filter(|t| !t.is_empty())
        .ok_or("bot.token is empty: a call needs the bot's token, as BotFather gave it")?;
    Ok(Credentials {
        token,
        base_url: base_url(bot),
    })
}

/// The block's `base_url`, else Telegram's.
fn base_url(settings: &Map<String, Value>) -> String {
    scalar(settings, "base_url")
        .filter(|b| !b.is_empty())
        .unwrap_or_else(|| TELEGRAM_BASE.to_string())
}

/// A single-valued setting's string, or `None` when it is absent or not one.
fn scalar(settings: &Map<String, Value>, key: &str) -> Option<String> {
    settings
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// A list setting's strings, flattened in order: the one item, or every item of the arrays
/// it holds. An empty string names no chat and is dropped.
fn list(settings: &Map<String, Value>, key: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut push = |v: &Value| match v {
        Value::String(s) if !s.is_empty() => out.push(s.clone()),
        Value::Array(items) => out.extend(
            items
                .iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
        ),
        _ => {}
    };
    match settings.get(key) {
        Some(Value::Array(items)) => items.iter().for_each(&mut push),
        Some(v) => push(v),
        None => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_service_block_reads_every_setting() {
        let cfg = message_config(&json!({
            "token": "7712345678:AAH",
            "chats": [["-1001234567890", "111111111"]],
            "allowed_updates": [["Message", "Edited_Message", "Callback_Query"]],
            "base_url": "http://127.0.0.1:9",
            "every": "5s",
        }))
        .unwrap();
        assert_eq!(cfg.chats, ["-1001234567890", "111111111"]);
        assert_eq!(
            cfg.allowed_updates,
            ["message", "edited_message", "callback_query"],
            "Telegram's words, not the members"
        );
        assert_eq!(
            bot_value(&cfg.credentials),
            json!({"token": "7712345678:AAH", "base_url": "http://127.0.0.1:9"})
        );
        assert_eq!(cfg.credentials.token, "7712345678:AAH");
        assert_eq!(cfg.credentials.base_url, "http://127.0.0.1:9");
        assert_eq!(
            cfg.bot_id, "7712345678",
            "the token's part before its colon"
        );
        // One chat, as a bare item or an array of it, and no base_url: Telegram's.
        for chats in [json!("42"), json!(["42"])] {
            let cfg = message_config(&json!({"token": "1:t", "chats": chats})).unwrap();
            assert_eq!(cfg.chats, ["42"]);
            assert_eq!(cfg.credentials.base_url, "https://api.telegram.org");
            assert!(
                cfg.allowed_updates.is_empty(),
                "left out: Telegram's default"
            );
        }
        // One update kind, as a bare item or an array of it.
        for allowed in [
            json!("Poll_Answer"),
            json!(["Poll_Answer"]),
            json!([["Poll_Answer"]]),
        ] {
            let cfg =
                message_config(&json!({"token": "1:t", "chats": "42", "allowed_updates": allowed}))
                    .unwrap();
            assert_eq!(cfg.allowed_updates, ["poll_answer"]);
        }
        let cfg = message_config(&json!({"token": "1:t", "chats": "42", "allowed_updates": [[]]}))
            .unwrap();
        assert!(cfg.allowed_updates.is_empty());
    }

    #[test]
    fn a_block_without_a_token_or_a_chat_is_refused_naming_it() {
        for (block, setting) in [
            (json!({"chats": ["42"]}), "token"),
            (json!({"token": "", "chats": ["42"]}), "token"),
            (json!({"token": "7712345678", "chats": ["42"]}), "token"),
            (json!({"token": ":AAH", "chats": ["42"]}), "token"),
            (json!({"token": "1:t"}), "chats"),
            (json!({"token": "1:t", "chats": [[]]}), "chats"),
            (json!({"token": "1:t", "chats": [""]}), "chats"),
            (
                json!({"token": "1:t", "chats": ["42"], "allowed_updates": [["Message", "Hologram"]]}),
                "allowed_updates",
            ),
            (
                json!({"token": "1:t", "chats": ["42"], "allowed_updates": [["Unknown"]]}),
                "allowed_updates",
            ),
            (
                json!({"token": "1:t", "chats": ["42"], "allowed_updates": [["edited_message"]]}),
                "allowed_updates",
            ),
        ] {
            let e = message_config(&block).unwrap_err();
            assert!(
                e.starts_with(&format!("setting `{setting}`")),
                "{block}: {e}"
            );
        }
        // The setting that is refused is named with the word that is not a member.
        let e = message_config(
            &json!({"token": "1:t", "chats": ["42"], "allowed_updates": [["Message", "Hologram"]]}),
        )
        .unwrap_err();
        assert!(e.contains("`Hologram`"), "{e}");
    }

    #[test]
    fn a_bot_names_its_token_and_its_base_url() {
        let creds =
            bot_credentials(Some(&json!({"token": "t:s", "base_url": "http://x"}))).unwrap();
        assert_eq!(
            (creds.token.as_str(), creds.base_url.as_str()),
            ("t:s", "http://x")
        );
        let creds = bot_credentials(Some(&json!({"token": "t:s"}))).unwrap();
        assert_eq!(creds.base_url, TELEGRAM_BASE, "Telegram's, when left out");
        for (bot, said) in [
            (Some(json!({"token": ""})), "bot.token is empty"),
            (Some(json!({"base_url": "http://x"})), "bot.token is empty"),
            (Some(json!("t:s")), "parameter bot must be a telegram.Bot"),
            (None, "parameter bot is required"),
        ] {
            let e = bot_credentials(bot.as_ref()).unwrap_err();
            assert!(e.starts_with(said), "{bot:?}: {e}");
        }
    }

    #[test]
    fn credentials_never_debug_the_token() {
        let creds = Credentials {
            token: "7712345678:AAHsecret".into(),
            base_url: TELEGRAM_BASE.into(),
        };
        assert!(!format!("{creds:?}").contains("AAHsecret"));
    }
}
