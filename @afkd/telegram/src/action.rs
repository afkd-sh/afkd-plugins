//! The **action vocabulary** a config calls: the decode of one `call` request into the Bot API
//! method it makes, and the doing of it.
//!
//! Every action is a Bot API method (`telegram.send_message(bot, chat_id=…, text=…)`), or
//! `download_file`, which the Bot API has no method for. A call crosses as one `call`, its
//! arguments already bound and typed against the manifest, and one code path does every method,
//! from the schema the generator wrote beside the manifest ([`crate::shape`]):
//!
//! - **`bot`** is the `telegram.Bot` the call is made as: its `token`, which must not be empty,
//!   and its `base_url`.
//! - **Each argument present** is turned back into the JSON Telegram takes
//!   ([`crate::shape::unshape`]): an enum's member is Telegram's word, a struct is its fields
//!   that are set, a list goes item by item. A parameter left out, or `nil`, is not sent. It is
//!   sent under Telegram's name for it, which is its own but for `ok`, which an action takes as
//!   `is_ok` because afkd reserves the word.
//! - **A file** goes as an upload when the parameter is a plain `InputFile`, always, and when it
//!   is an `InputFile or String` and the argument is an absolute path; any other argument of
//!   the latter is a file id or a URL and goes as the plain string it is. An upload is read
//!   here, whole, and sent under its own file name. A field Telegram fills with `attach://`,
//!   at any depth of an argument (`media` of a media group's items, an option's `media` of a
//!   poll), that holds an absolute path is uploaded too, as the part `file0`, `file1`, …
//!   (numbered across the call) that the field then refers to as `attach://file0`; a file id,
//!   a URL or a relative path there goes as it is. One upload makes the body a form, each
//!   other argument a field and a non-string one JSON-encoded; with none the body is JSON.
//!   A path that is not there is refused before anything is sent, naming where it was.
//! - **The result** is Telegram's `result` made the value the action returns: shaped to its
//!   type, `nil` where an object-or-`True` answers `True`, and for `get_updates` a handle for
//!   each update, `update_id` its id and `telegram:<bot id>/<update_id>` its key.
//!
//! **Nothing is queued.** Every call is done now or refused, and an unreachable Telegram is a
//! refusal. A 429 is waited out while its wait fits what is left of the call's budget
//! ([`patiently`]), else refused with the wait Telegram asked for.

use std::path::Path;
use std::time::Instant;

use serde_json::{Map, Value};

use crate::botapi::{ApiError, Body, BotApi, FETCH_CAP};
use crate::common::Clock;
use crate::message::{key, Handle};
use crate::multipart::FilePart;
use crate::settings::{bot_credentials, Credentials};
use crate::shape::{self, shape, shape_as, unshape, FileParam, Method, Returns, Ty};

/// The one action that is no Bot API method: the bytes a `File`'s `file_path` names, written to
/// a path.
pub(crate) const DOWNLOAD_FILE: &str = "download_file";

/// What one decoded `call` asks for.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Call {
    /// The action's name, which every refusal names.
    pub(crate) action: String,
    /// The bot it is made as.
    pub(crate) creds: Credentials,
    pub(crate) what: What,
}

/// What a call does.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum What {
    /// A Bot API method, with its parameters encoded and what it gives back.
    Method {
        method: String,
        body: Body,
        returns: Option<Returns>,
    },
    /// The file `file_path` names, written to the absolute path `to`.
    Download { file_path: String, to: String },
}

/// What a call came to.
#[derive(Debug, PartialEq)]
pub(crate) enum Done {
    /// An action that gives nothing.
    Nothing,
    /// The value an action gives back, `null` for the `nil` of an object-or-`True`.
    Value(Value),
    /// The updates `get_updates` gave, each a handle.
    Handles(Vec<Handle>),
}

/// Decode one `call` — the action's name and its arguments by parameter name — into what it
/// asks for, or the sentence that refuses it.
///
/// afkd binds every argument against the manifest before it sends the call, so a mistyped one
/// only comes from a hand-written wire; it is refused rather than guessed at. An argument the
/// action has no parameter for is ignored, since the wire is additive.
pub(crate) fn from_call(action: &str, args: &Map<String, Value>) -> Result<Call, String> {
    let def = if action == DOWNLOAD_FILE {
        None
    } else {
        Some(shape::method(action)?.ok_or_else(|| {
            format!(
                "no action `{action}`: the actions of @afkd/telegram are the Bot API's methods \
                 in lower_snake, `send_message`, and `{DOWNLOAD_FILE}`"
            )
        })?)
    };
    let creds = bot_credentials(args.get("bot")).map_err(|e| format!("{action}: {e}"))?;
    let what = match def {
        Some(def) => What::Method {
            method: def.method.clone(),
            body: encode(action, def, args)?,
            returns: def.returns.clone(),
        },
        None => What::Download {
            file_path: string(action, args, "file_path")?,
            to: string(action, args, "to")?,
        },
    };
    Ok(Call {
        action: action.to_string(),
        creds,
        what,
    })
}

/// The body of the method `action` is, from the arguments it was called with.
fn encode(action: &str, def: &Method, args: &Map<String, Value>) -> Result<Body, String> {
    let mut params: Vec<(String, Value)> = Vec::new();
    let mut files = Vec::new();
    // The files in the fields of a parameter are numbered across the whole call.
    let mut attached = 0;
    for param in &def.params {
        let Some(value) = args.get(&param.name).filter(|v| !v.is_null()) else {
            continue;
        };
        let refuse = |why: String| format!("{action}: parameter {}: {why}", param.name);
        if let Some(kind) = param.file {
            let Value::String(path) = value else {
                return Err(format!(
                    "{action}: parameter {} must be a string",
                    param.name
                ));
            };
            if kind == FileParam::Path || Path::new(path).is_absolute() {
                files.push(upload(&param.wire, path).map_err(refuse)?);
                continue;
            }
        }
        let mut attach = |path: &str| -> Result<String, String> {
            let part = format!("file{attached}");
            files.push(upload(&part, path)?);
            attached += 1;
            Ok(part)
        };
        let sent = unshape(&param.ty, value, &mut attach).map_err(refuse)?;
        params.push((param.wire.clone(), sent));
    }
    if files.is_empty() {
        return Ok(Body::Json(Value::Object(params.into_iter().collect())));
    }
    let fields = params
        .into_iter()
        .map(|(name, value)| match value {
            Value::String(text) => (name, text),
            other => (name, other.to_string()),
        })
        .collect();
    Ok(Body::Form { fields, files })
}

/// The file at the absolute `path`, read to be sent as the part `part`, or the reason it is
/// refused before anything is sent (the caller says whose it is): a relative path, a file that
/// is not there.
fn upload(part: &str, path: &str) -> Result<FilePart, String> {
    if !Path::new(path).is_absolute() {
        return Err(format!("`{path}` is not an absolute path"));
    }
    let meta = std::fs::metadata(path).map_err(|e| format!("cannot read {path}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{path} is not a file"));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {path}: {e}"))?;
    let name = Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(FilePart {
        field: part.to_string(),
        name,
        bytes,
    })
}

/// The string argument `param` of `action`, or the sentence refusing its absence or type.
fn string(action: &str, args: &Map<String, Value>, param: &str) -> Result<String, String> {
    match args.get(param) {
        Some(Value::String(value)) => Ok(value.clone()),
        Some(_) => Err(format!("{action}: parameter {param} must be a string")),
        None => Err(format!("{action}: parameter {param} is required")),
    }
}

/// Run `request` until it is not a 429 whose wait fits before `deadline`, waiting out each
/// one that does on `clock`. A 429 that does not fit comes back as it is, to be refused with
/// the wait Telegram asked for.
fn patiently<T>(
    clock: &dyn Clock,
    deadline: Instant,
    mut request: impl FnMut() -> Result<T, ApiError>,
) -> Result<T, ApiError> {
    loop {
        match request() {
            Err(ApiError::Refused {
                code: 429,
                retry_after: Some(wait),
                ..
            }) if clock.now() + wait < deadline => clock.sleep(wait),
            other => return other,
        }
    }
}

/// Do `call` on `api` before `deadline`: what it gives back, or the sentence refusing it, which
/// names the action.
pub(crate) fn perform(
    call: &Call,
    api: &dyn BotApi,
    clock: &dyn Clock,
    deadline: Instant,
) -> Result<Done, String> {
    let refuse = |why: String| format!("{}: {why}", call.action);
    match &call.what {
        What::Method {
            method,
            body,
            returns,
        } => {
            let result = patiently(clock, deadline, || api.call(method, body))
                .map_err(|e| refuse(e.to_string()))?;
            given(&call.creds, returns.as_ref(), &result).map_err(refuse)
        }
        What::Download { file_path, to } => {
            download(api, clock, deadline, file_path, to).map_err(refuse)?;
            Ok(Done::Nothing)
        }
    }
}

/// What a method's `result` comes to as the value its action gives back.
fn given(creds: &Credentials, returns: Option<&Returns>, result: &Value) -> Result<Done, String> {
    let Some(returns) = returns else {
        return Ok(Done::Nothing);
    };
    if let Ty::List(item) = &returns.ty {
        if **item == Ty::Struct("Update".into()) {
            return handles(creds, result).map(Done::Handles);
        }
    }
    if returns.optional && result == &Value::Bool(true) {
        return Ok(Done::Value(Value::Null));
    }
    shape_as(&returns.ty, result).map(Done::Value).map_err(|e| {
        format!(
            "Telegram's answer does not read as a {}: {e}",
            show(&returns.ty)
        )
    })
}

/// The updates of a `getUpdates` result, each the handle a `service(telegram)` is passed: its id
/// the `update_id`, its key `telegram:<bot id>/<update_id>`.
fn handles(creds: &Credentials, result: &Value) -> Result<Vec<Handle>, String> {
    let Value::Array(updates) = result else {
        return Err("Telegram's answer does not read as a list[Update]: it is not a list".into());
    };
    let bot_id = creds
        .token
        .split_once(':')
        .map(|(id, _)| id)
        .filter(|id| !id.is_empty())
        .ok_or("bot.token is not a bot token, so an update has no key: it is the bot's id, a colon and a secret")?;
    updates
        .iter()
        .map(|raw| -> Result<Handle, String> {
            let id = raw.get("update_id").and_then(Value::as_i64).ok_or(
                "Telegram's answer does not read as a list[Update]: an update has no update_id",
            )?;
            Ok(Handle {
                id: id.to_string(),
                key: key(bot_id, id),
                fields: shape("Update", raw).map_err(|e| {
                    format!("Telegram's answer does not read as a list[Update]: {e}")
                })?,
            })
        })
        .collect()
}

/// A type as the manifest writes it, for a sentence.
fn show(ty: &Ty) -> String {
    match ty {
        Ty::Int => "int".into(),
        Ty::Float => "float".into(),
        Ty::Bool => "bool".into(),
        Ty::Str => "str".into(),
        Ty::Struct(name) | Ty::Enum(name) => name.clone(),
        Ty::List(item) => format!("list[{}]", show(item)),
    }
}

/// Write the bytes `file_path` names to the absolute path `to`, whose directory must exist.
fn download(
    api: &dyn BotApi,
    clock: &dyn Clock,
    deadline: Instant,
    file_path: &str,
    to: &str,
) -> Result<(), String> {
    let dest = Path::new(to);
    if !dest.is_absolute() {
        return Err(format!("`to` is `{to}`, not an absolute path"));
    }
    if !dest.parent().is_some_and(Path::is_dir) {
        return Err(format!("the directory of {to} does not exist"));
    }
    if file_path.is_empty() {
        return Err(
            "`file_path` is empty: it is the `file_path` of a File that get_file gave".into(),
        );
    }
    let bytes = patiently(clock, deadline, || api.download(file_path, FETCH_CAP))
        .map_err(|e| e.to_string())?;
    std::fs::write(dest, bytes).map_err(|e| format!("cannot write {to}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::botapi::{TgFileInfo, TgUpdate};
    use serde_json::json;
    use std::cell::RefCell;
    use std::time::Duration;

    fn args(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    /// The bot every call is made as.
    fn bot() -> Value {
        json!({"token": "7712345678:AAH", "base_url": "http://127.0.0.1:9"})
    }

    /// `extra`, a call's arguments, with the bot beside them.
    fn with_bot(extra: Value) -> Map<String, Value> {
        let mut all = args(json!({"bot": bot()}));
        all.extend(extra.as_object().unwrap().clone());
        all
    }

    fn decoded(action: &str, extra: Value) -> Call {
        from_call(action, &with_bot(extra)).unwrap()
    }

    /// The JSON body a call encodes to.
    fn json_body(action: &str, extra: Value) -> Value {
        match decoded(action, extra).what {
            What::Method {
                body: Body::Json(body),
                ..
            } => body,
            other => panic!("not a JSON body: {other:?}"),
        }
    }

    /// A scratch directory of this process and test, removed on drop.
    struct Dir(std::path::PathBuf);

    impl Dir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("afkd-telegram-action-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn file(&self, name: &str, bytes: &[u8]) -> String {
            let path = self.0.join(name);
            std::fs::write(&path, bytes).unwrap();
            path.to_str().unwrap().to_string()
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_call_names_its_bot_and_its_method() {
        let call = decoded("send_message", json!({"chat_id": "42", "text": "klart"}));
        assert_eq!(call.action, "send_message");
        assert_eq!(call.creds.token, "7712345678:AAH");
        assert_eq!(call.creds.base_url, "http://127.0.0.1:9");
        let What::Method {
            method, returns, ..
        } = call.what
        else {
            panic!("not a method");
        };
        assert_eq!(method, "sendMessage");
        assert_eq!(
            returns,
            Some(Returns {
                ty: Ty::Struct("Message".into()),
                optional: false
            })
        );
        for (action, method) in [
            ("get_me", "getMe"),
            ("log_out", "logOut"),
            ("close", "close"),
            ("get_file", "getFile"),
            ("get_updates", "getUpdates"),
            ("set_webhook", "setWebhook"),
            ("delete_webhook", "deleteWebhook"),
            ("get_webhook_info", "getWebhookInfo"),
            ("send_photo", "sendPhoto"),
            ("send_audio", "sendAudio"),
            ("send_document", "sendDocument"),
            ("send_video", "sendVideo"),
            ("send_voice", "sendVoice"),
            ("set_message_reaction", "setMessageReaction"),
            ("edit_message_text", "editMessageText"),
            ("delete_message", "deleteMessage"),
            ("forward_message", "forwardMessage"),
            ("forward_messages", "forwardMessages"),
            ("copy_message", "copyMessage"),
            ("copy_messages", "copyMessages"),
            ("send_live_photo", "sendLivePhoto"),
            ("send_animation", "sendAnimation"),
            ("send_video_note", "sendVideoNote"),
            ("send_widget", "sendWidget"),
            ("send_shared_widget", "sendSharedWidget"),
            ("send_paid_media", "sendPaidMedia"),
            ("send_media_group", "sendMediaGroup"),
            ("send_location", "sendLocation"),
            ("send_venue", "sendVenue"),
            ("send_contact", "sendContact"),
            ("send_poll", "sendPoll"),
            ("send_checklist", "sendChecklist"),
            ("send_dice", "sendDice"),
            ("send_message_draft", "sendMessageDraft"),
            ("send_chat_action", "sendChatAction"),
            ("get_user_profile_photos", "getUserProfilePhotos"),
            ("get_user_profile_audios", "getUserProfileAudios"),
            ("set_user_emoji_status", "setUserEmojiStatus"),
            ("set_chat_photo", "setChatPhoto"),
            ("delete_chat_photo", "deleteChatPhoto"),
            ("set_chat_title", "setChatTitle"),
            ("set_chat_description", "setChatDescription"),
            ("pin_chat_message", "pinChatMessage"),
            ("unpin_chat_message", "unpinChatMessage"),
            ("unpin_all_chat_messages", "unpinAllChatMessages"),
            ("leave_chat", "leaveChat"),
            ("get_chat", "getChat"),
            ("get_chat_administrators", "getChatAdministrators"),
            ("get_chat_member_count", "getChatMemberCount"),
            ("get_chat_member", "getChatMember"),
            (
                "get_chat_share_theme_backdrops",
                "getChatShareThemeBackdrops",
            ),
            (
                "get_user_personal_chat_messages",
                "getUserPersonalChatMessages",
            ),
            ("set_chat_sticker_set", "setChatStickerSet"),
            ("delete_chat_sticker_set", "deleteChatStickerSet"),
            ("get_forum_topic_icon_stickers", "getForumTopicIconStickers"),
            ("create_forum_topic", "createForumTopic"),
            ("edit_forum_topic", "editForumTopic"),
            ("close_forum_topic", "closeForumTopic"),
            ("reopen_forum_topic", "reopenForumTopic"),
            ("delete_forum_topic", "deleteForumTopic"),
            (
                "unpin_all_forum_topic_messages",
                "unpinAllForumTopicMessages",
            ),
            ("edit_general_forum_topic", "editGeneralForumTopic"),
            ("close_general_forum_topic", "closeGeneralForumTopic"),
            ("reopen_general_forum_topic", "reopenGeneralForumTopic"),
            ("hide_general_forum_topic", "hideGeneralForumTopic"),
            ("unhide_general_forum_topic", "unhideGeneralForumTopic"),
            (
                "unpin_all_general_forum_topic_messages",
                "unpinAllGeneralForumTopicMessages",
            ),
            ("get_user_chat_boosts", "getUserChatBoosts"),
            ("get_managed_bot_token", "getManagedBotToken"),
            ("replace_managed_bot_token", "replaceManagedBotToken"),
            (
                "get_managed_bot_access_settings",
                "getManagedBotAccessSettings",
            ),
            (
                "set_managed_bot_access_settings",
                "setManagedBotAccessSettings",
            ),
            ("set_my_settings", "setMySettings"),
            ("set_my_commands", "setMyCommands"),
            ("delete_my_commands", "deleteMyCommands"),
            ("get_my_commands", "getMyCommands"),
            ("set_my_name", "setMyName"),
            ("get_my_name", "getMyName"),
            ("set_my_description", "setMyDescription"),
            ("get_my_description", "getMyDescription"),
            ("set_my_short_description", "setMyShortDescription"),
            ("get_my_short_description", "getMyShortDescription"),
            ("set_my_profile_photo", "setMyProfilePhoto"),
            ("remove_my_profile_photo", "removeMyProfilePhoto"),
            ("set_chat_menu_button", "setChatMenuButton"),
            ("get_chat_menu_button", "getChatMenuButton"),
            (
                "set_my_default_administrator_rights",
                "setMyDefaultAdministratorRights",
            ),
            (
                "get_my_default_administrator_rights",
                "getMyDefaultAdministratorRights",
            ),
            ("verify_user", "verifyUser"),
            ("verify_chat", "verifyChat"),
            ("remove_user_verification", "removeUserVerification"),
            ("remove_chat_verification", "removeChatVerification"),
            ("send_invoice", "sendInvoice"),
            ("create_invoice_link", "createInvoiceLink"),
            ("answer_shipping_query", "answerShippingQuery"),
            ("answer_pre_checkout_query", "answerPreCheckoutQuery"),
            ("get_my_star_balance", "getMyStarBalance"),
            ("get_star_transactions", "getStarTransactions"),
            ("refund_star_payment", "refundStarPayment"),
            ("edit_user_star_subscription", "editUserStarSubscription"),
            ("get_available_gifts", "getAvailableGifts"),
            ("send_gift", "sendGift"),
            ("gift_premium_subscription", "giftPremiumSubscription"),
            ("get_user_gifts", "getUserGifts"),
            ("get_chat_gifts", "getChatGifts"),
            ("get_unique_gift", "getUniqueGift"),
            ("convert_gift_to_stars", "convertGiftToStars"),
            ("upgrade_gift", "upgradeGift"),
            ("transfer_gift", "transferGift"),
            ("get_business_connection", "getBusinessConnection"),
            ("read_business_message", "readBusinessMessage"),
            ("delete_business_messages", "deleteBusinessMessages"),
            ("set_business_account_name", "setBusinessAccountName"),
            (
                "set_business_account_username",
                "setBusinessAccountUsername",
            ),
            ("set_business_account_bio", "setBusinessAccountBio"),
            (
                "set_business_account_profile_photo",
                "setBusinessAccountProfilePhoto",
            ),
            (
                "remove_business_account_profile_photo",
                "removeBusinessAccountProfilePhoto",
            ),
            (
                "set_business_account_gift_settings",
                "setBusinessAccountGiftSettings",
            ),
            (
                "get_business_account_star_balance",
                "getBusinessAccountStarBalance",
            ),
            (
                "transfer_business_account_stars",
                "transferBusinessAccountStars",
            ),
            ("get_business_account_gifts", "getBusinessAccountGifts"),
            ("delete_business_account_gift", "deleteBusinessAccountGift"),
            ("post_story", "postStory"),
            ("repost_story", "repostStory"),
            ("edit_story", "editStory"),
            ("delete_story", "deleteStory"),
            ("send_sticker", "sendSticker"),
            ("get_sticker_set", "getStickerSet"),
            ("get_custom_emoji_stickers", "getCustomEmojiStickers"),
            ("upload_sticker_file", "uploadStickerFile"),
            ("create_new_sticker_set", "createNewStickerSet"),
            ("add_sticker_to_set", "addStickerToSet"),
            ("set_sticker_position_in_set", "setStickerPositionInSet"),
            ("delete_sticker_from_set", "deleteStickerFromSet"),
            ("replace_sticker_in_set", "replaceStickerInSet"),
            ("set_sticker_emoji_list", "setStickerEmojiList"),
            ("set_sticker_keywords", "setStickerKeywords"),
            ("set_sticker_mask_position", "setStickerMaskPosition"),
            ("set_sticker_set_title", "setStickerSetTitle"),
            ("set_sticker_set_thumbnail", "setStickerSetThumbnail"),
            (
                "set_custom_emoji_sticker_set_thumbnail",
                "setCustomEmojiStickerSetThumbnail",
            ),
            ("delete_sticker_set", "deleteStickerSet"),
            ("answer_inline_query", "answerInlineQuery"),
            ("answer_web_app_query", "answerWebAppQuery"),
            ("save_prepared_inline_message", "savePreparedInlineMessage"),
            (
                "save_prepared_keyboard_button",
                "savePreparedKeyboardButton",
            ),
        ] {
            let What::Method { method: got, .. } = decoded(action, json!({})).what else {
                panic!("{action} is not a method");
            };
            assert_eq!(got, method, "{action}");
        }
    }

    /// An enum, a list, a struct and a struct of structs each go as Telegram writes them, and
    /// what is `nil` is not sent.
    #[test]
    fn every_kind_of_argument_is_encoded_as_telegram_takes_it() {
        let body = json_body(
            "send_message",
            json!({
                "chat_id": "-1001234567890",
                "text": "*klart*",
                "parse_mode": "Markdown_V2",
                "entities": [{"type": "Bold", "offset": 0, "length": 5, "url": null,
                              "user": null, "language": null, "custom_emoji_id": null}],
                "link_preview_options": {"is_disabled": true, "url": null,
                                         "prefer_small_media": null,
                                         "prefer_large_media": null, "show_above_text": null},
                "reply_parameters": {"message_id": 4711, "chat_id": null, "quote": "hej"},
                "reply_markup": {"inline_keyboard": [[{"text": "Spela", "callback_game": true,
                                                       "url": null}]]},
                "disable_notification": true,
                "message_thread_id": null,
            }),
        );
        assert_eq!(
            body,
            json!({
                "chat_id": "-1001234567890",
                "text": "*klart*",
                "parse_mode": "MarkdownV2",
                "entities": [{"type": "bold", "offset": 0, "length": 5}],
                "link_preview_options": {"is_disabled": true},
                "reply_parameters": {"message_id": 4711, "quote": "hej"},
                "reply_markup": {"inline_keyboard": [[{"text": "Spela", "callback_game": {}}]]},
                "disable_notification": true,
            })
        );
    }

    #[test]
    fn a_list_of_update_types_and_a_reaction_are_words_and_objects() {
        assert_eq!(
            json_body(
                "get_updates",
                json!({"offset": 870000001, "limit": 5,
                       "allowed_updates": ["Message", "Edited_Message"]})
            ),
            json!({"offset": 870000001, "limit": 5,
                   "allowed_updates": ["message", "edited_message"]})
        );
        assert_eq!(
            json_body(
                "set_message_reaction",
                json!({"chat_id": "42", "message_id": 7, "is_big": true,
                       "reaction": [{"type": "Emoji", "emoji": "👍", "custom_emoji_id": null},
                                    {"type": "Custom_Emoji", "emoji": null,
                                     "custom_emoji_id": "5368324170671202286"}]})
            ),
            json!({"chat_id": "42", "message_id": 7, "is_big": true,
                   "reaction": [{"type": "emoji", "emoji": "👍"},
                                {"type": "custom_emoji",
                                 "custom_emoji_id": "5368324170671202286"}]})
        );
        assert_eq!(
            json_body("delete_message", json!({"chat_id": "42", "message_id": 7})),
            json!({"chat_id": "42", "message_id": 7})
        );
        assert_eq!(json_body("get_me", json!({})), json!({}));
        assert_eq!(
            json_body("delete_webhook", json!({"drop_pending_updates": true})),
            json!({"drop_pending_updates": true})
        );
    }

    /// An `InputFile or String` that is no absolute path is a file id or a URL, sent as the
    /// plain string it is, in a JSON body.
    #[test]
    fn a_file_id_or_a_url_is_a_plain_parameter() {
        for file in [
            "AgACAgQAAxkDAAIBPWcS_large",
            "https://example.com/a/dashboard.png",
            "relative/a.png",
        ] {
            assert_eq!(
                json_body(
                    "send_photo",
                    json!({"chat_id": "42", "photo": file, "caption": "bild"})
                ),
                json!({"chat_id": "42", "photo": file, "caption": "bild"}),
                "{file}"
            );
        }
    }

    /// A path is uploaded under its own name, and every other argument becomes a field, a
    /// non-string one JSON-encoded.
    #[test]
    fn a_path_is_uploaded_and_the_body_becomes_a_form() {
        let dir = Dir::new("form");
        let photo = dir.file("dashboard — 監視.png", b"\x89PNG\r\n\x00\xff");
        let thumb = dir.file("t.jpg", b"\xff\xd8");
        let What::Method { body, .. } = decoded(
            "send_photo",
            json!({"chat_id": "42", "photo": photo, "caption": "bild — ビルド",
                   "has_spoiler": true, "message_thread_id": 9,
                   "reply_parameters": {"message_id": 4711},
                   "parse_mode": "Html"}),
        )
        .what
        else {
            panic!("not a method");
        };
        let Body::Form { fields, files } = body else {
            panic!("a path makes a form");
        };
        let field = |name: &str| {
            fields
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(field("chat_id"), Some("42"));
        assert_eq!(field("caption"), Some("bild — ビルド"));
        assert_eq!(field("has_spoiler"), Some("true"));
        assert_eq!(field("message_thread_id"), Some("9"));
        assert_eq!(field("reply_parameters"), Some(r#"{"message_id":4711}"#));
        assert_eq!(field("parse_mode"), Some("HTML"));
        assert_eq!(field("photo"), None, "the file is no field");
        assert_eq!(
            files,
            [FilePart {
                field: "photo".into(),
                name: "dashboard — 監視.png".into(),
                bytes: b"\x89PNG\r\n\x00\xff".to_vec()
            }]
        );

        // Two files, each under its own parameter, beside a file id.
        let What::Method { body, .. } = decoded(
            "send_video",
            json!({"chat_id": "42", "video": "BAACAgQ", "thumbnail": thumb,
                   "cover": photo}),
        )
        .what
        else {
            panic!("not a method");
        };
        let Body::Form { fields, files } = body else {
            panic!("a path makes a form");
        };
        assert!(fields.contains(&("video".into(), "BAACAgQ".into())));
        assert_eq!(
            files.iter().map(|f| f.field.as_str()).collect::<Vec<_>>(),
            ["thumbnail", "cover"]
        );
    }

    /// The form a call encodes to: its fields and its parts.
    fn form(action: &str, extra: Value) -> (Vec<(String, String)>, Vec<FilePart>) {
        match decoded(action, extra).what {
            What::Method {
                body: Body::Form { fields, files },
                ..
            } => (fields, files),
            other => panic!("not a form: {other:?}"),
        }
    }

    /// A photo by path in a media group is the part `file0` its item refers to as
    /// `attach://file0`; a video by id stays an id, and the group's JSON is one field.
    #[test]
    fn a_media_group_uploads_a_path_as_an_attach_part() {
        let dir = Dir::new("group");
        let photo = dir.file("skärmbild.png", b"\x89PNG\r\n\x00\xff");
        let (fields, files) = form(
            "send_media_group",
            json!({"chat_id": "42", "disable_notification": true,
                   "media": [{"type": "Photo", "media": photo, "caption": "före"},
                             {"type": "Video", "media": "BAACAgQ", "thumbnail": null}]}),
        );
        let field = |name: &str| {
            fields
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(field("chat_id"), Some("42"));
        assert_eq!(field("disable_notification"), Some("true"));
        let media: Value = serde_json::from_str(field("media").unwrap()).unwrap();
        assert_eq!(
            media,
            json!([{"type": "photo", "media": "attach://file0", "caption": "före"},
                   {"type": "video", "media": "BAACAgQ"}])
        );
        assert_eq!(
            files,
            [FilePart {
                field: "file0".into(),
                name: "skärmbild.png".into(),
                bytes: b"\x89PNG\r\n\x00\xff".to_vec()
            }]
        );
    }

    /// A poll takes files in three places, `media`, `explanation_media` and an option's
    /// `media`; each is a part of its own, numbered across the call.
    #[test]
    fn a_poll_uploads_the_files_of_its_media_its_explanation_and_an_option() {
        let dir = Dir::new("poll");
        let a = dir.file("a.png", b"A");
        let b = dir.file("b.png", b"B");
        let c = dir.file("c.png", b"C");
        let (fields, files) = form(
            "send_poll",
            json!({"chat_id": "42", "question": "Vilken?", "type": "Quiz",
                   "options": [{"text": "ett"},
                               {"text": "två", "media": {"type": "Photo", "media": c}}],
                   "media": {"type": "Photo", "media": a},
                   "explanation_media": {"type": "Photo", "media": b}}),
        );
        let json_of = |name: &str| -> Value {
            let text = fields.iter().find(|(n, _)| n == name).unwrap();
            serde_json::from_str(&text.1).unwrap()
        };
        // The parameters are numbered in the order the Bot API lists them.
        let numbered: Vec<(&str, &[u8])> = files
            .iter()
            .map(|f| (f.field.as_str(), f.bytes.as_slice()))
            .collect();
        assert_eq!(numbered.len(), 3);
        for (n, (field, _)) in numbered.iter().enumerate() {
            assert_eq!(*field, format!("file{n}"));
        }
        let part_of = |bytes: &[u8]| {
            format!(
                "attach://{}",
                numbered.iter().find(|(_, b)| *b == bytes).unwrap().0
            )
        };
        assert_eq!(json_of("media")["media"], part_of(b"A"));
        assert_eq!(json_of("explanation_media")["media"], part_of(b"B"));
        assert_eq!(json_of("options")[1]["media"]["media"], part_of(b"C"));
        assert_eq!(json_of("options")[0], json!({"text": "ett"}));
        assert_eq!(json_of("media")["type"], "photo");
        assert!(fields.contains(&("type".into(), "quiz".into())));
    }

    /// The bot's own settings go as Telegram takes them: an enum as its word, an `int`
    /// `chat_id`, a struct as only the fields written, and a profile photo by path as a part
    /// its `photo` refers to as `attach://file0`.
    #[test]
    fn the_bots_own_settings_are_encoded_as_telegram_takes_them() {
        assert_eq!(
            json_body(
                "set_my_settings",
                json!({"callback_query_mode": "Auto", "can_join_groups": true,
                       "inline_feedback_share_denominator": 10})
            ),
            json!({"callback_query_mode": "auto", "can_join_groups": true,
                   "inline_feedback_share_denominator": 10})
        );
        assert_eq!(
            json_body(
                "set_chat_menu_button",
                json!({"chat_id": 42,
                       "menu_button": {"type": "Web_App", "text": "Öppna",
                                       "web_app": {"url": "https://example.com/app"}}})
            ),
            json!({"chat_id": 42,
                   "menu_button": {"type": "web_app", "text": "Öppna",
                                   "web_app": {"url": "https://example.com/app"}}})
        );
        assert_eq!(
            json_body(
                "set_chat_menu_button",
                json!({"menu_button": {"type": "Default", "text": null, "web_app": null}})
            ),
            json!({"menu_button": {"type": "default"}})
        );
        let dir = Dir::new("profile-photo");
        let photo = dir.file("jag.png", b"\x89PNG\r\n\x00\xfd");
        let (fields, files) = form(
            "set_my_profile_photo",
            json!({"photo": {"type": "Static", "photo": photo, "animation": null,
                             "main_frame_timestamp": null}}),
        );
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0].0, "photo");
        assert_eq!(
            serde_json::from_str::<Value>(&fields[0].1).unwrap(),
            json!({"type": "static", "photo": "attach://file0"})
        );
        assert_eq!(
            files,
            [FilePart {
                field: "file0".into(),
                name: "jag.png".into(),
                bytes: b"\x89PNG\r\n\x00\xfd".to_vec()
            }]
        );
    }

    /// A story's content by path is the part `file0` its `photo` refers to as `attach://file0`,
    /// so the call is a form; the enums and structs are sent as Telegram's words with no
    /// field left nil, and a story by file id stays a JSON body.
    #[test]
    fn a_story_uploads_its_content_and_sends_its_enums_and_structs_as_telegram_takes_them() {
        let dir = Dir::new("story");
        let photo = dir.file("dag.jpg", b"\xff\xd8\xff\xe0JFIF");
        let (fields, files) = form(
            "post_story",
            json!({"business_connection_id": "bc-1",
                   "content": {"type": "Photo", "photo": photo, "video": null,
                               "duration": null, "cover_frame_timestamp": null,
                               "is_animation": null},
                   "active_period": 86400, "caption": "*dagen*",
                   "parse_mode": "Markdown_V2",
                   "caption_entities": [{"type": "Bold", "offset": 0, "length": 5}],
                   "areas": [{"position": {"x_percentage": 50.0, "y_percentage": 25.5,
                                           "width_percentage": 20.0, "height_percentage": 10.0,
                                           "rotation_angle": 0.0,
                                           "corner_radius_percentage": 3.0},
                              "type": {"type": "Link", "url": "https://example.com/dag",
                                       "latitude": null, "address": null, "emoji": null}}],
                   "post_to_chat_page": true, "protect_content": false}),
        );
        let json_of = |name: &str| -> Value {
            let text = fields.iter().find(|(n, _)| n == name).unwrap();
            serde_json::from_str(&text.1).unwrap()
        };
        let field = |name: &str| {
            fields
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(field("business_connection_id"), Some("bc-1"));
        assert_eq!(field("active_period"), Some("86400"));
        assert_eq!(field("caption"), Some("*dagen*"));
        assert_eq!(field("parse_mode"), Some("MarkdownV2"));
        assert_eq!(field("post_to_chat_page"), Some("true"));
        assert_eq!(field("protect_content"), Some("false"));
        assert_eq!(
            json_of("content"),
            json!({"type": "photo", "photo": "attach://file0"})
        );
        assert_eq!(
            json_of("caption_entities"),
            json!([{"type": "bold", "offset": 0, "length": 5}])
        );
        assert_eq!(
            json_of("areas"),
            json!([{"position": {"x_percentage": 50.0, "y_percentage": 25.5,
                                 "width_percentage": 20.0, "height_percentage": 10.0,
                                 "rotation_angle": 0.0, "corner_radius_percentage": 3.0},
                    "type": {"type": "link", "url": "https://example.com/dag"}}])
        );
        assert_eq!(
            files,
            [FilePart {
                field: "file0".into(),
                name: "dag.jpg".into(),
                bytes: b"\xff\xd8\xff\xe0JFIF".to_vec()
            }]
        );

        assert_eq!(
            json_body(
                "edit_story",
                json!({"business_connection_id": "bc-1", "story_id": 7,
                       "content": {"type": "Video", "video": "BAACAgQ", "photo": null,
                                   "duration": 4.5, "cover_frame_timestamp": null,
                                   "is_animation": true},
                       "parse_mode": "Html"})
            ),
            json!({"business_connection_id": "bc-1", "story_id": 7,
                   "content": {"type": "video", "video": "BAACAgQ", "duration": 4.5,
                               "is_animation": true},
                   "parse_mode": "HTML"})
        );
    }

    /// A rich message's media by path is the part `file0` its `media.media` refers to as
    /// `attach://file0`, so the call is a form; its blocks by file id stay a JSON body, with the
    /// `InputRichBlockType` members as Telegram's words and no field left nil.
    #[test]
    fn a_rich_message_uploads_its_media_and_sends_its_blocks_as_telegram_takes_them() {
        let dir = Dir::new("rich");
        let photo = dir.file("bild.jpg", b"\xff\xd8\xff\xe0JFIF");
        let (fields, files) = form(
            "send_rich_message",
            json!({"chat_id": "42",
                   "rich_message": {"html": "<p>Se <img id=\"a\"></p>", "markdown": null,
                                    "blocks": null, "is_rtl": null,
                                    "skip_entity_detection": null,
                                    "media": [{"id": "a",
                                               "media": {"type": "photo", "media": photo,
                                                         "thumbnail": null, "caption": null,
                                                         "has_spoiler": null}}]}}),
        );
        let field = |name: &str| {
            fields
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(field("chat_id"), Some("42"));
        let rich: Value = serde_json::from_str(field("rich_message").unwrap()).unwrap();
        assert_eq!(
            rich,
            json!({"html": "<p>Se <img id=\"a\"></p>",
                   "media": [{"id": "a",
                              "media": {"type": "photo", "media": "attach://file0"}}]})
        );
        assert_eq!(
            files,
            [FilePart {
                field: "file0".into(),
                name: "bild.jpg".into(),
                bytes: b"\xff\xd8\xff\xe0JFIF".to_vec()
            }]
        );

        assert_eq!(
            json_body(
                "send_rich_message",
                json!({"chat_id": "42",
                       "rich_message": {"html": null, "markdown": null, "media": null,
                                        "blocks": [
                                            {"type": "Divider", "text": null, "photo": null},
                                            {"type": "Photo", "text": null,
                                             "photo": {"type": "Photo", "media": "AgACAgQ",
                                                       "caption": null}}]}})
            ),
            json!({"chat_id": "42",
                   "rich_message": {"blocks": [
                       {"type": "divider"},
                       {"type": "photo", "photo": {"type": "photo", "media": "AgACAgQ"}}]}})
        );
    }

    /// Stickers and inline mode go as Telegram takes them: an `InputSticker` by path is the
    /// part `file0` its `sticker` refers to as `attach://file0` and one by id stays an id, an
    /// enum is its word, an uploaded sticker file is always a part, and the results of an
    /// inline query and its button are only the fields written.
    #[test]
    fn stickers_and_inline_answers_are_encoded_as_telegram_takes_them() {
        let dir = Dir::new("stickers");
        let cat = dir.file("katt.webp", b"RIFF\x00\x00WEBP");
        let (fields, files) = form(
            "create_new_sticker_set",
            json!({"user_id": 42, "name": "katter_by_bot", "title": "Katter",
                   "stickers": [
                       {"sticker": cat, "format": "Static", "emoji_list": ["🐱"],
                        "mask_position": {"point": "Eyes", "x_shift": 0.5, "y_shift": -0.25,
                                          "scale": 1.0},
                        "keywords": null},
                       {"sticker": "CAACAgIAAxUAAWcS", "format": "Video",
                        "emoji_list": ["😺", "😸"], "mask_position": null,
                        "keywords": ["katt"]}],
                   "sticker_type": "mask", "needs_repainting": false}),
        );
        let field = |name: &str| {
            fields
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(field("user_id"), Some("42"));
        assert_eq!(field("name"), Some("katter_by_bot"));
        assert_eq!(field("title"), Some("Katter"));
        assert_eq!(field("sticker_type"), Some("mask"));
        assert_eq!(field("needs_repainting"), Some("false"));
        let stickers: Value = serde_json::from_str(field("stickers").unwrap()).unwrap();
        assert_eq!(
            stickers,
            json!([{"sticker": "attach://file0", "format": "static", "emoji_list": ["🐱"],
                    "mask_position": {"point": "eyes", "x_shift": 0.5, "y_shift": -0.25,
                                      "scale": 1.0}},
                   {"sticker": "CAACAgIAAxUAAWcS", "format": "video",
                    "emoji_list": ["😺", "😸"], "keywords": ["katt"]}])
        );
        assert_eq!(
            files,
            [FilePart {
                field: "file0".into(),
                name: "katt.webp".into(),
                bytes: b"RIFF\x00\x00WEBP".to_vec()
            }]
        );

        // Only ids is a plain JSON body.
        assert_eq!(
            json_body(
                "add_sticker_to_set",
                json!({"user_id": 42, "name": "katter_by_bot",
                       "sticker": {"sticker": "CAACAgIAAxUAAWcS", "format": "Animated",
                                   "emoji_list": ["🐱"]}})
            ),
            json!({"user_id": 42, "name": "katter_by_bot",
                   "sticker": {"sticker": "CAACAgIAAxUAAWcS", "format": "animated",
                               "emoji_list": ["🐱"]}})
        );

        // A plain `InputFile` is always a form with the part `sticker`.
        for (format, word) in [
            ("Static", "static"),
            ("Animated", "animated"),
            ("Video", "video"),
        ] {
            let (fields, files) = form(
                "upload_sticker_file",
                json!({"user_id": 42, "sticker": cat, "sticker_format": format}),
            );
            assert!(fields.contains(&("user_id".into(), "42".into())));
            assert!(fields.contains(&("sticker_format".into(), word.into())));
            assert_eq!(fields.len(), 2, "the file is no field");
            assert_eq!(files.len(), 1);
            assert_eq!(files[0].field, "sticker");
            assert_eq!(files[0].name, "katt.webp");
        }
        let e = from_call(
            "upload_sticker_file",
            &with_bot(json!({"user_id": 42, "sticker": "CAACAgIAAxUAAWcS",
                             "sticker_format": "Static"})),
        )
        .unwrap_err();
        assert!(
            e.starts_with("upload_sticker_file: parameter sticker: ")
                && e.contains("`CAACAgIAAxUAAWcS` is not an absolute path"),
            "{e}"
        );

        // An inline query's results and its button.
        assert_eq!(
            json_body(
                "answer_inline_query",
                json!({"inline_query_id": "1337", "cache_time": 30, "is_personal": true,
                       "next_offset": "10",
                       "results": [{"type": "Article", "id": "a1", "title": "Svar",
                                    "input_message_content": {"message_text": "hej",
                                                              "parse_mode": null},
                                    "description": null},
                                   {"type": "Sticker", "id": "s1",
                                    "sticker_file_id": "CAACAgIAAxUAAWcS"}],
                       "button": {"text": "Logga in", "web_app": {"url": "https://example.com/in"},
                                  "start_parameter": null}})
            ),
            json!({"inline_query_id": "1337", "cache_time": 30, "is_personal": true,
                   "next_offset": "10",
                   "results": [{"type": "article", "id": "a1", "title": "Svar",
                                "input_message_content": {"message_text": "hej"}},
                               {"type": "sticker", "id": "s1",
                                "sticker_file_id": "CAACAgIAAxUAAWcS"}],
                   "button": {"text": "Logga in",
                              "web_app": {"url": "https://example.com/in"}}})
        );
    }

    /// A media group of ids only is a plain JSON body.
    #[test]
    fn a_media_group_of_ids_is_a_json_body() {
        assert_eq!(
            json_body(
                "send_media_group",
                json!({"chat_id": "42",
                       "media": [{"type": "Photo", "media": "AgACAgQ"},
                                 {"type": "Video", "media": "https://example.com/a.mp4"}]})
            ),
            json!({"chat_id": "42",
                   "media": [{"type": "photo", "media": "AgACAgQ"},
                             {"type": "video", "media": "https://example.com/a.mp4"}]})
        );
    }

    /// New media by path is the part `file0` the `media` object refers to as `attach://file0`,
    /// the same for a message and an ephemeral one; one by id stays a JSON body.
    #[test]
    fn an_edited_media_uploads_a_path_as_an_attach_part_and_an_id_stays_json() {
        let dir = Dir::new("edit-media");
        let photo = dir.file("ny.png", b"\x89PNG\r\n\x00\xfe");
        let (fields, files) = form(
            "edit_message_media",
            json!({"chat_id": "42", "message_id": 7,
                   "media": {"type": "Photo", "media": photo, "caption": "ny"}}),
        );
        let field = |name: &str| {
            fields
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(field("chat_id"), Some("42"));
        assert_eq!(field("message_id"), Some("7"));
        let media: Value = serde_json::from_str(field("media").unwrap()).unwrap();
        assert_eq!(
            media,
            json!({"type": "photo", "media": "attach://file0", "caption": "ny"})
        );
        assert_eq!(
            files,
            [FilePart {
                field: "file0".into(),
                name: "ny.png".into(),
                bytes: b"\x89PNG\r\n\x00\xfe".to_vec()
            }]
        );
        let (fields, files) = form(
            "edit_ephemeral_message_media",
            json!({"chat_id": "42", "receiver_user_id": 5, "ephemeral_message_id": 3,
                   "media": {"type": "Photo", "media": photo}}),
        );
        assert!(fields.contains(&("receiver_user_id".into(), "5".into())));
        assert!(fields.contains(&("ephemeral_message_id".into(), "3".into())));
        let media = fields.iter().find(|(n, _)| n == "media").unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&media.1).unwrap(),
            json!({"type": "photo", "media": "attach://file0"})
        );
        assert_eq!(files.len(), 1);

        assert_eq!(
            json_body(
                "edit_message_media",
                json!({"chat_id": "42", "message_id": 7,
                       "media": {"type": "Photo", "media": "AgACAgQ"}})
            ),
            json!({"chat_id": "42", "message_id": 7,
                   "media": {"type": "photo", "media": "AgACAgQ"}})
        );
    }

    /// A path that is not there is refused before anything is sent, naming the parameter and
    /// where in it the path was.
    #[test]
    fn a_missing_attach_path_is_refused_naming_its_position() {
        let e = from_call(
            "send_media_group",
            &with_bot(json!({"chat_id": "42",
                             "media": [{"type": "Photo", "media": "AgACAgQ"},
                                       {"type": "Photo", "media": "/nowhere/a.png"}]})),
        )
        .unwrap_err();
        assert!(
            e.starts_with(
                "send_media_group: parameter media: [1].media: cannot read /nowhere/a.png"
            ),
            "{e}"
        );
        let e = from_call(
            "send_poll",
            &with_bot(json!({"chat_id": "42", "question": "?",
                             "options": [{"text": "a", "media": {"type": "Photo",
                                                                 "media": "/nowhere/b.png"}}]})),
        )
        .unwrap_err();
        assert!(
            e.starts_with("send_poll: parameter options: [0].media.media: cannot read "),
            "{e}"
        );
    }

    /// A plain `InputFile` is only ever a path.
    #[test]
    fn a_certificate_is_always_a_path() {
        let dir = Dir::new("certificate");
        let pem = dir.file("public.pem", b"-----BEGIN CERTIFICATE-----\n");
        let What::Method {
            body: Body::Form { fields, files },
            ..
        } = decoded(
            "set_webhook",
            json!({"url": "https://example.com/hook", "certificate": pem,
                   "allowed_updates": ["Message"], "max_connections": 5}),
        )
        .what
        else {
            panic!("a certificate makes a form");
        };
        assert!(fields.contains(&("url".into(), "https://example.com/hook".into())));
        assert!(fields.contains(&("allowed_updates".into(), r#"["message"]"#.into())));
        assert!(fields.contains(&("max_connections".into(), "5".into())));
        assert_eq!(files[0].name, "public.pem");

        for (certificate, said) in [
            ("public.pem", "`public.pem` is not an absolute path"),
            ("/nowhere/public.pem", "cannot read /nowhere/public.pem"),
        ] {
            let e = from_call(
                "set_webhook",
                &with_bot(json!({"url": "https://example.com/hook", "certificate": certificate})),
            )
            .unwrap_err();
            assert!(
                e.starts_with("set_webhook: parameter certificate: ") && e.contains(said),
                "{e}"
            );
        }
        let e = from_call(
            "set_webhook",
            &with_bot(json!({"url": "https://example.com/hook",
                             "certificate": dir.0.to_str().unwrap()})),
        )
        .unwrap_err();
        assert!(e.contains("is not a file"), "{e}");
    }

    /// A chat's photo is a plain `InputFile`, so it is only ever a path: an absolute one is
    /// uploaded as the part `photo`, any other is refused before anything is sent.
    #[test]
    fn a_chat_photo_is_always_a_path() {
        let dir = Dir::new("chat-photo");
        let photo = dir.file("group.jpg", b"\xff\xd8\xff");
        let What::Method {
            method,
            body: Body::Form { fields, files },
            ..
        } = decoded(
            "set_chat_photo",
            json!({"chat_id": "-1001234567890", "photo": photo}),
        )
        .what
        else {
            panic!("a chat photo makes a form");
        };
        assert_eq!(method, "setChatPhoto");
        assert!(fields.contains(&("chat_id".into(), "-1001234567890".into())));
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].field, "photo");
        assert_eq!(files[0].name, "group.jpg");

        for (photo, said) in [
            ("group.jpg", "`group.jpg` is not an absolute path"),
            (
                "AgACAgQAAxkDAAIBPWcS",
                "`AgACAgQAAxkDAAIBPWcS` is not an absolute path",
            ),
        ] {
            let e = from_call(
                "set_chat_photo",
                &with_bot(json!({"chat_id": "42", "photo": photo})),
            )
            .unwrap_err();
            assert!(
                e.starts_with("set_chat_photo: parameter photo: ") && e.contains(said),
                "{e}"
            );
        }
    }

    #[test]
    fn download_file_decodes_its_path_and_its_destination() {
        let call = decoded(
            "download_file",
            json!({"file_path": "documents/file_5.pdf", "to": "/tmp/x.pdf"}),
        );
        assert_eq!(
            call.what,
            What::Download {
                file_path: "documents/file_5.pdf".into(),
                to: "/tmp/x.pdf".into()
            }
        );
        assert_eq!(call.creds.token, "7712345678:AAH");
    }

    #[test]
    fn a_malformed_call_is_refused_naming_what_is_wrong() {
        let bad = |action: &str, a: Value| from_call(action, &args(a)).unwrap_err();
        assert!(bad("forward", json!({"bot": bot()})).starts_with("no action `forward`: "));
        assert_eq!(
            bad("send_message", json!({"chat_id": "1", "text": "x"})),
            "send_message: parameter bot is required"
        );
        assert_eq!(
            bad(
                "send_message",
                json!({"bot": {"token": "", "base_url": "http://x"}, "text": "x"})
            ),
            "send_message: bot.token is empty: a call needs the bot's token, as BotFather gave it"
        );
        assert_eq!(
            bad("send_message", json!({"bot": "t", "text": "x"})),
            "send_message: parameter bot must be a telegram.Bot"
        );
        assert_eq!(
            bad("download_file", json!({"bot": bot(), "to": "/tmp/x"})),
            "download_file: parameter file_path is required"
        );
        assert_eq!(
            bad(
                "download_file",
                json!({"bot": bot(), "file_path": 5, "to": "/tmp/x"})
            ),
            "download_file: parameter file_path must be a string"
        );
        for (action, extra, said) in [
            (
                "send_message",
                json!({"chat_id": "1", "text": "x", "parse_mode": "MarkdownV2"}),
                "send_message: parameter parse_mode: the value is `MarkdownV2`, which is no member \
                 of ParseMode",
            ),
            (
                "send_message",
                json!({"chat_id": "1", "text": "x", "reply_parameters": {"msg": 1}}),
                "send_message: parameter reply_parameters: msg is no field of ReplyParameters",
            ),
            (
                "send_message",
                json!({"chat_id": "1", "text": "x", "entities": "bold"}),
                "send_message: parameter entities: the value is not a list",
            ),
            (
                "send_photo",
                json!({"chat_id": "1", "photo": 7}),
                "send_photo: parameter photo must be a string",
            ),
        ] {
            let e = from_call(action, &with_bot(extra)).unwrap_err();
            assert_eq!(e, said);
        }
    }

    // ---- perform ---------------------------------------------------------------------------

    /// A Bot API that answers each call from a script and records what it was asked.
    struct Scripted {
        answers: RefCell<Vec<Result<Value, ApiError>>>,
        asked: RefCell<Vec<(String, Body)>>,
        file: Result<Vec<u8>, ApiError>,
    }

    impl Scripted {
        fn new(answers: Vec<Result<Value, ApiError>>) -> Self {
            Self {
                answers: RefCell::new(answers),
                asked: RefCell::new(Vec::new()),
                file: Ok(Vec::new()),
            }
        }
    }

    impl BotApi for Scripted {
        fn set_deadline(&self, _: Option<Instant>) {}

        fn get_updates(
            &self,
            _: Option<i64>,
            _: u32,
            _: &[String],
        ) -> Result<Vec<TgUpdate>, ApiError> {
            unreachable!("an action reads no updates")
        }

        fn call(&self, method: &str, body: &Body) -> Result<Value, ApiError> {
            self.asked
                .borrow_mut()
                .push((method.to_string(), body.clone()));
            self.answers.borrow_mut().remove(0)
        }

        fn get_file(&self, _: &str) -> Result<TgFileInfo, ApiError> {
            unreachable!("download_file asks for no file")
        }

        fn download(&self, _: &str, _: u64) -> Result<Vec<u8>, ApiError> {
            self.file.clone()
        }
    }

    /// A clock that sleeps by adding to its own time.
    struct Slept {
        now: RefCell<Instant>,
        slept: RefCell<Vec<Duration>>,
    }

    impl Clock for Slept {
        fn sleep(&self, d: Duration) {
            self.slept.borrow_mut().push(d);
            *self.now.borrow_mut() += d;
        }

        fn now(&self) -> Instant {
            *self.now.borrow()
        }
    }

    fn clock() -> (Slept, Instant) {
        let start = Instant::now();
        (
            Slept {
                now: RefCell::new(start),
                slept: RefCell::new(Vec::new()),
            },
            start + Duration::from_secs(45),
        )
    }

    fn refused(code: u16, description: &str, wait: Option<u64>) -> ApiError {
        ApiError::Refused {
            code,
            description: description.into(),
            retry_after: wait.map(Duration::from_secs),
        }
    }

    fn message() -> Value {
        json!({"message_id": 9, "date": 1, "text": "klart",
               "chat": {"id": -1001234567890_i64, "type": "supergroup", "title": "Drift"}})
    }

    #[test]
    fn a_result_is_shaped_to_its_type() {
        let (clock, deadline) = clock();
        let api = Scripted::new(vec![Ok(message())]);
        let call = decoded("send_message", json!({"chat_id": "1", "text": "klart"}));
        let Done::Value(sent) = perform(&call, &api, &clock, deadline).unwrap() else {
            panic!("a value");
        };
        assert_eq!(sent["message_id"], 9);
        assert_eq!(sent["chat"]["type"], "Supergroup");
        assert_eq!(sent["photo"], Value::Null, "every declared field is there");
        assert_eq!(api.asked.borrow()[0].0, "sendMessage");

        // A result the type cannot read is refused naming the path.
        let api = Scripted::new(vec![Ok(json!({"message_id": 9, "date": 1}))]);
        let e = perform(&call, &api, &clock, deadline).unwrap_err();
        assert_eq!(
            e,
            "send_message: Telegram's answer does not read as a Message: chat is missing"
        );
    }

    /// A result Telegram writes as `String` (`exportChatInviteLink`'s link) is given as the string.
    #[test]
    fn a_str_result_is_given_as_the_string() {
        let creds = decoded("log_out", json!({})).creds;
        let returns = Returns {
            ty: Ty::Str,
            optional: false,
        };
        let link = "https://t.me/+AbCdEfGh1234";
        assert_eq!(
            given(&creds, Some(&returns), &json!(link)).unwrap(),
            Done::Value(json!(link))
        );
        let e = given(&creds, Some(&returns), &json!({"invite_link": link})).unwrap_err();
        assert_eq!(
            e,
            "Telegram's answer does not read as a str: the value is not a str"
        );
    }

    /// A result Telegram writes as `Integer` (`getChatMemberCount`'s count) is given as the number.
    #[test]
    fn an_int_result_is_given_as_the_number() {
        let creds = decoded("log_out", json!({})).creds;
        let returns = Returns {
            ty: Ty::Int,
            optional: false,
        };
        assert_eq!(
            given(&creds, Some(&returns), &json!(42)).unwrap(),
            Done::Value(json!(42))
        );
        let e = given(&creds, Some(&returns), &json!("42")).unwrap_err();
        assert_eq!(
            e,
            "Telegram's answer does not read as a int: the value is not an int"
        );
    }

    #[test]
    fn true_gives_nothing_and_nil_for_an_object_or_true() {
        let (clock, deadline) = clock();
        for action in ["delete_message", "log_out"] {
            let api = Scripted::new(vec![Ok(json!(true))]);
            let call = decoded(action, json!({"chat_id": "1", "message_id": 4}));
            assert_eq!(
                perform(&call, &api, &clock, deadline).unwrap(),
                Done::Nothing
            );
        }
        let edit = decoded(
            "edit_message_text",
            json!({"chat_id": "1", "message_id": 9, "text": "klart nu"}),
        );
        let api = Scripted::new(vec![Ok(json!(true))]);
        assert_eq!(
            perform(&edit, &api, &clock, deadline).unwrap(),
            Done::Value(Value::Null)
        );
        let api = Scripted::new(vec![Ok(message())]);
        let Done::Value(edited) = perform(&edit, &api, &clock, deadline).unwrap() else {
            panic!("a value");
        };
        assert_eq!(edited["text"], "klart");
    }

    /// An edit of an inline message is answered `true` and gives nil, an edit of a held one
    /// the message; a caption's edit is the same.
    #[test]
    fn an_edited_caption_answered_true_gives_nil() {
        let (clock, deadline) = clock();
        let call = decoded(
            "edit_message_caption",
            json!({"inline_message_id": "BAAD", "caption": "ny text"}),
        );
        let api = Scripted::new(vec![Ok(json!(true))]);
        assert_eq!(
            perform(&call, &api, &clock, deadline).unwrap(),
            Done::Value(Value::Null)
        );
        let asked = api.asked.borrow();
        assert_eq!(asked[0].0, "editMessageCaption");
        assert_eq!(
            asked[0].1,
            Body::Json(json!({"inline_message_id": "BAAD", "caption": "ny text"}))
        );
    }

    /// `get_updates` gives a handle per update: its id the `update_id`, its key the bot's.
    #[test]
    fn updates_are_handles_with_the_update_id_and_the_bots_key() {
        let (clock, deadline) = clock();
        let api = Scripted::new(vec![Ok(json!([
            {"update_id": 870000001, "message": message()},
            {"update_id": 870000002, "edited_message": message()},
        ]))]);
        let call = decoded("get_updates", json!({"limit": 2}));
        let Done::Handles(handles) = perform(&call, &api, &clock, deadline).unwrap() else {
            panic!("handles");
        };
        assert_eq!(handles.len(), 2);
        assert_eq!(handles[0].id, "870000001");
        assert_eq!(handles[0].key, "telegram:7712345678/870000001");
        assert_eq!(handles[0].fields["message"]["text"], "klart");
        assert_eq!(handles[0].fields["edited_message"], Value::Null);
        assert_eq!(handles[1].fields["edited_message"]["message_id"], 9);

        let api = Scripted::new(vec![Ok(json!([]))]);
        assert_eq!(
            perform(&call, &api, &clock, deadline).unwrap(),
            Done::Handles(Vec::new())
        );
    }

    #[test]
    fn a_refusal_names_the_action_the_code_and_the_description() {
        let (clock, deadline) = clock();
        let api = Scripted::new(vec![Err(refused(400, "Bad Request: chat not found", None))]);
        let call = decoded("send_message", json!({"chat_id": "9", "text": "hej"}));
        assert_eq!(
            perform(&call, &api, &clock, deadline).unwrap_err(),
            "send_message: Telegram refused it (error_code 400): Bad Request: chat not found"
        );
    }

    /// A 429 whose wait fits is waited out and the call goes again; one that does not is
    /// refused with the wait Telegram asked for.
    #[test]
    fn a_429_is_waited_out_while_it_fits() {
        let (clock, deadline) = clock();
        let call = decoded("send_message", json!({"chat_id": "9", "text": "hej"}));
        let api = Scripted::new(vec![
            Err(refused(429, "Too Many Requests: retry after 3", Some(3))),
            Ok(message()),
        ]);
        assert!(perform(&call, &api, &clock, deadline).is_ok());
        assert_eq!(*clock.slept.borrow(), [Duration::from_secs(3)]);
        assert_eq!(api.asked.borrow().len(), 2);

        let api = Scripted::new(vec![Err(refused(
            429,
            "Too Many Requests: retry after 120",
            Some(120),
        ))]);
        assert_eq!(
            perform(&call, &api, &clock, deadline).unwrap_err(),
            "send_message: Telegram rate-limited the bot for 120s"
        );
        assert_eq!(clock.slept.borrow().len(), 1, "it did not wait again");
    }

    #[test]
    fn download_file_writes_the_bytes_where_to_says() {
        let dir = Dir::new("download");
        let (clock, deadline) = clock();
        let to = dir.0.join("skärmbild.png");
        let mut api = Scripted::new(Vec::new());
        api.file = Ok(b"\x89PNG\r\n\x00".to_vec());
        let call = decoded(
            "download_file",
            json!({"file_path": "photos/file_1.jpg", "to": to.to_str().unwrap()}),
        );
        assert_eq!(
            perform(&call, &api, &clock, deadline).unwrap(),
            Done::Nothing
        );
        assert_eq!(std::fs::read(&to).unwrap(), b"\x89PNG\r\n\x00");

        for (to, said) in [
            (
                "out.png",
                "download_file: `to` is `out.png`, not an absolute path",
            ),
            (
                dir.0.join("missing/x.png").to_str().unwrap(),
                "does not exist",
            ),
        ] {
            let call = decoded(
                "download_file",
                json!({"file_path": "photos/file_1.jpg", "to": to}),
            );
            let e = perform(&call, &api, &clock, deadline).unwrap_err();
            assert!(e.contains(said), "{e}");
        }
        api.file = Err(refused(400, "Bad Request: file is too big", None));
        let call = decoded(
            "download_file",
            json!({"file_path": "videos/file_2.mp4", "to": to.to_str().unwrap()}),
        );
        assert_eq!(
            perform(&call, &api, &clock, deadline).unwrap_err(),
            "download_file: Telegram refused it (error_code 400): Bad Request: file is too big"
        );
    }
}
