//! The Bot API as the plugin uses it: the objects the trigger reads (core.telegram.org/bots/api,
//! "Available types"), the error a request comes back with, and [`BotApi`], the one trait
//! every call is written against — the real client ([`crate::client`]) in the running
//! plugin.
//!
//! Only the members the plugin reads are decoded, and none is `deny_unknown_fields`:
//! Telegram adds members to its objects with every Bot API version. An action's own calls are
//! not decoded here at all: [`BotApi::call`] sends a method's parameters and gives back the raw
//! `result`, which [`crate::shape`] makes the value the config reads.

use std::fmt;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::Value;

use crate::multipart::FilePart;
use crate::update::{is_message_like, kind_of};

/// One `getUpdates` result: its id, the kind of update it is, the typed `message` the trigger
/// briefs and downloads files with, and the raw update, which [`crate::shape::shape`] turns
/// into the `Update` a config reads. The service asks for the kinds its `allowed_updates`
/// lists, any kind of `Update`, so `message` is set only where the kind carries a `Message`
/// ([`crate::update::is_message_like`]): a `message`, an `edited_message`, a `channel_post`,
/// and so on. `kind` is `None` for an update with no field beside its id.
#[derive(Debug, Clone)]
pub(crate) struct TgUpdate {
    pub(crate) update_id: i64,
    pub(crate) kind: Option<String>,
    pub(crate) message: Option<TgMessage>,
    pub(crate) raw: Value,
}

/// The members of an update the typed decode reads.
#[derive(Deserialize)]
struct UpdateHead {
    update_id: i64,
}

impl TgUpdate {
    /// The update `raw` is, decoded as far as the plugin reads it, and kept whole beside.
    pub(crate) fn from_raw(raw: Value) -> Result<Self, ApiError> {
        let head: UpdateHead =
            serde_json::from_value(raw.clone()).map_err(|e| ApiError::Decode(e.to_string()))?;
        let kind = kind_of(&raw).map(str::to_string);
        let message = match kind.as_deref().filter(|kind| is_message_like(kind)) {
            Some(kind) => {
                let mut message: TgMessage = serde_json::from_value(raw[kind].clone())
                    .map_err(|e| ApiError::Decode(format!("{kind}: {e}")))?;
                message.raw = raw[kind].clone();
                Some(message)
            }
            None => None,
        };
        Ok(Self {
            update_id: head.update_id,
            kind,
            message,
            raw,
        })
    }
}

/// A `Message` the bot received, decoded as far as the plugin reads it, and kept whole in
/// `raw`.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct TgMessage {
    /// The message as Telegram sent it; `null` for a nested one, whose parent holds it.
    #[serde(skip)]
    pub(crate) raw: Value,
    pub(crate) message_id: i64,
    /// The sender; absent for a message sent on behalf of a chat.
    #[serde(default)]
    pub(crate) from: Option<TgUser>,
    pub(crate) chat: TgChat,
    /// When it was sent, in Unix seconds.
    pub(crate) date: i64,
    #[serde(default)]
    pub(crate) text: Option<String>,
    #[serde(default)]
    pub(crate) caption: Option<String>,
    /// A photo's sizes, smallest first.
    #[serde(default)]
    pub(crate) photo: Option<Vec<TgPhotoSize>>,
    #[serde(default)]
    pub(crate) document: Option<TgFile>,
    #[serde(default)]
    pub(crate) video: Option<TgFile>,
    #[serde(default)]
    pub(crate) audio: Option<TgFile>,
    #[serde(default)]
    pub(crate) voice: Option<TgFile>,
    /// The message in the same chat this one replies to.
    #[serde(default)]
    pub(crate) reply_to_message: Option<Box<TgMessage>>,
}

#[cfg(test)]
impl TgMessage {
    /// The message `raw` is, decoded as far as the plugin reads it, and kept whole beside.
    pub(crate) fn from_raw(raw: Value) -> Result<Self, ApiError> {
        let mut message: Self =
            serde_json::from_value(raw.clone()).map_err(|e| ApiError::Decode(e.to_string()))?;
        message.raw = raw;
        Ok(message)
    }
}

/// A `User`.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct TgUser {
    pub(crate) id: i64,
    #[serde(default)]
    pub(crate) first_name: String,
    #[serde(default)]
    pub(crate) last_name: Option<String>,
    #[serde(default)]
    pub(crate) username: Option<String>,
}

/// A `Chat`.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct TgChat {
    pub(crate) id: i64,
    /// A group's or channel's title.
    #[serde(default)]
    pub(crate) title: Option<String>,
}

/// One size of a photo.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct TgPhotoSize {
    pub(crate) file_id: String,
    pub(crate) width: u32,
    pub(crate) height: u32,
    #[serde(default)]
    pub(crate) file_size: Option<u64>,
}

/// A `Document`, `Video`, `Audio` or `Voice`: the members the four share that the plugin
/// reads.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct TgFile {
    pub(crate) file_id: String,
    #[serde(default)]
    pub(crate) file_name: Option<String>,
    #[serde(default)]
    pub(crate) file_size: Option<u64>,
}

/// A `File`, as `getFile` answers: where its bytes are fetched from.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct TgFileInfo {
    /// The path under `/file/bot<token>/`; absent when Telegram will not hand the file over.
    #[serde(default)]
    pub(crate) file_path: Option<String>,
}

/// The most a bot may fetch of a file it received: Telegram's `getFile` hands over files of
/// up to 20 MB.
pub(crate) const FETCH_CAP: u64 = 20 * 1024 * 1024;

/// What a call sends: its parameters as a JSON object, or as a form when a file goes with them,
/// each parameter that is not a file a text field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Body {
    Json(Value),
    Form {
        fields: Vec<(String, String)>,
        files: Vec<FilePart>,
    },
}

/// What a Bot API request came back with when it did not give its result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ApiError {
    /// Telegram answered `{"ok":false,…}`: its `error_code`, its `description` as it is,
    /// and the wait a 429's `parameters.retry_after` asked for.
    Refused {
        code: u16,
        description: String,
        retry_after: Option<Duration>,
    },
    /// No answer arrived: Telegram is out of reach, or the call's budget ran out.
    Transport(String),
    /// An answer arrived that does not read as the Bot API's.
    Decode(String),
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ApiError::Refused {
                code: 429,
                retry_after: Some(wait),
                ..
            } => write!(f, "Telegram rate-limited the bot for {}s", wait.as_secs()),
            ApiError::Refused {
                code, description, ..
            } => write!(f, "Telegram refused it (error_code {code}): {description}"),
            ApiError::Transport(reason) => write!(f, "Telegram is out of reach: {reason}"),
            ApiError::Decode(reason) => write!(f, "Telegram's answer did not read: {reason}"),
        }
    }
}

/// The Bot API, one method per request the plugin sends. Every method that can be refused
/// says so as an [`ApiError`]; none retries.
pub(crate) trait BotApi {
    /// Clip every request sent until the next set to `deadline`, or with `None` lift the
    /// clip.
    fn set_deadline(&self, deadline: Option<Instant>);

    /// `getUpdates`: up to `limit` updates at `offset` on, of the kinds `allowed` names in
    /// Telegram's words (`[]` for Telegram's default), every update below `offset` confirmed
    /// by the asking. Never a long poll.
    fn get_updates(
        &self,
        offset: Option<i64>,
        limit: u32,
        allowed: &[String],
    ) -> Result<Vec<TgUpdate>, ApiError>;

    /// Any Bot API method: `method` with `body` as its parameters, and the `result` Telegram
    /// answers with, as it is.
    fn call(&self, method: &str, body: &Body) -> Result<Value, ApiError>;

    /// `getFile`.
    fn get_file(&self, file_id: &str) -> Result<TgFileInfo, ApiError>;

    /// The bytes at a `getFile` path, at most `cap` of them.
    fn download(&self, file_path: &str, cap: u64) -> Result<Vec<u8>, ApiError>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The `message` of an update is the object of whichever message-like kind it carries,
    /// and a kind that carries none has the kind alone.
    #[test]
    fn a_message_like_kind_decodes_its_message_and_another_kind_none() {
        let chat = json!({"id": -1001234567890_i64, "title": "Drift", "type": "supergroup"});
        let edited = TgUpdate::from_raw(json!({"update_id": 9001, "edited_message": {
            "message_id": 4711, "chat": chat, "date": 1, "text": "fixed"}}))
        .unwrap();
        assert_eq!(edited.kind.as_deref(), Some("edited_message"));
        let message = edited.message.unwrap();
        assert_eq!(
            (message.message_id, message.text.as_deref()),
            (4711, Some("fixed"))
        );
        assert_eq!(message.raw["text"], "fixed");

        let post = TgUpdate::from_raw(json!({"update_id": 9002, "channel_post": {
            "message_id": 12, "chat": {"id": -1009, "title": "Ops", "type": "channel"},
            "date": 1, "text": "released"}}))
        .unwrap();
        assert_eq!(post.kind.as_deref(), Some("channel_post"));
        assert_eq!(post.message.unwrap().chat.id, -1009);

        let answer = TgUpdate::from_raw(json!({"update_id": 9003, "poll_answer": {
            "poll_id": "5", "user": {"id": 1, "is_bot": false, "first_name": "Ola"},
            "option_ids": [0]}}))
        .unwrap();
        assert_eq!(answer.update_id, 9003);
        assert_eq!(answer.kind.as_deref(), Some("poll_answer"));
        assert!(answer.message.is_none());

        let bare = TgUpdate::from_raw(json!({"update_id": 9004})).unwrap();
        assert_eq!(bare.kind, None);
    }
}
