//! A stateful fake Telegram Bot API on a loopback socket: the methods the plugin and its skill
//! call at `/bot<token>/<method>`, and the file downloads at `/file/bot<token>/<path>`, over
//! the chats, messages, reactions and files a test seeds and then reads back. std and
//! `serde_json` only, and nothing from the plugin crate, so another suite can
//! `#[path]`-include it.
//!
//! **The Bot API is recorded, not reached.** Every body the fake sends is one of
//! `tests/fixtures/`: `updates.json` is a `getUpdates` batch, `replies.json` each method's
//! answer, `errors.json` the refusals, each in the shape core.telegram.org/bots/api documents
//! and transcribed from it on 2026-11-09, with the request's own values filled in (the chat,
//! the text, a minted message id, the file sent). No test, and no build step, calls the live
//! API: recording from a live bot would post to a real chat.
//!
//! **Every request is held to the Bot API before it is answered.** The method must be one the
//! page documents, every parameter one it documents for that method, and the required ones
//! present, in a JSON, urlencoded or multipart body. One that is not is answered as Telegram
//! answers it, a `400 Bad Request`, and is recorded in [`FakeTelegram::invalid_requests`],
//! which every leg holds empty. So are the values Telegram refuses that the plugin must never
//! send: an empty text, a text over 4096 UTF-16 units, a caption over 1024, more than one
//! reaction, an upload over 50 MB. Where Telegram checks a value the plugin passes through,
//! the fake checks it too and answers as Telegram does, without recording it: a reaction
//! outside the 73 emoji of `ReactionTypeEmoji` (`reaction_emoji.json`) is
//! `REACTION_INVALID`, a chat it does not know `chat not found`, an edit of a message with no
//! text `there is no text in the message to edit`, a message to forward or copy that is not
//! held `message to forward not found`, a user it does not know `user not found`, a chat
//! action outside Telegram's eleven words `wrong parameter action in request`, a dice emoji
//! outside the six, and a media group of fewer than 2 or more than 10 items.
//!
//! **An edit names its message as Telegram takes it:** `chat_id` with `message_id`, or
//! `inline_message_id`. An edit by `inline_message_id` is answered `true`, as Telegram answers
//! one, and changes nothing the fake holds. An edit by `chat_id` and `message_id` changes the
//! message the bot sent and answers it (a stopped poll, its `Poll`); the new `reply_markup` of
//! an edit replaces the message's keyboard, and one left out takes it off, as Telegram does.
//!
//! **Keyboards are held.** A message the bot sends with a `reply_markup` that has an
//! `inline_keyboard` keeps it, and answers it, as Telegram echoes it on the `Message`.
//! [`FakeTelegram::press`] presses a button of a held keyboard: it delivers the
//! `callback_query` of that press, whose id the fake issues, and returns the id.
//!
//! **Queries are answered once.** The fake issues the id of every `callback_query` and
//! `widget_query` (and `shared_widget_query`) it delivers, and the `guest_query_id` of every
//! `guest_message`. `answerCallbackQuery`, `answerWidgetQuery` and `answerGuestQuery` take an id
//! the fake issued and have not answered yet; any other, and a second answer, is `query is too
//! old and response timeout expired or query ID is invalid`. The answer is recorded
//! ([`FakeTelegram::callback_answer`], [`widget_answer`](FakeTelegram::widget_answer),
//! [`guest_answer`](FakeTelegram::guest_answer)).
//!
//! **Ephemeral messages are held apart.** A send with `ephemeral_message_parameters` is not a
//! message of the chat: as Telegram documents it, its `message_id` is 0 and it carries the
//! `receiver_user` and a minted `ephemeral_message_id`. It is held by chat, receiver and that
//! id ([`FakeTelegram::ephemeral`]), which the four `editEphemeralMessage…` methods and
//! `deleteEphemeralMessage` act on; an ephemeral message the fake does not hold is
//! `ephemeral message not found`.
//!
//! **Members, links and join requests are held.** A user the bot has met has a status in a chat
//! ([`FakeTelegram::member`], a plain `member` until the bot changes it): `banChatMember` makes
//! it `kicked` (with `revoke_messages`, the messages the user sent there are deleted),
//! `unbanChatMember` `left` (a `member` is removed unless `only_if_banned`, which leaves it as it
//! is), `restrictChatMember` `restricted` with the permissions and `until_date` sent,
//! `promoteChatMember` `administrator` with the rights sent (all of them `false` demotes), and
//! the custom title and the tag are kept on it. A sender chat banned from a chat
//! ([`FakeTelegram::sender_banned`]) and the default permissions of a chat
//! ([`FakeTelegram::chat_permissions`]) are held. A chat holds its invite links
//! ([`FakeTelegram::invite_link`], the primary one among them): `exportChatInviteLink` makes a new
//! primary one and revokes the one before it, `createChatInviteLink` and its subscription form
//! make one with the values sent, `editChatInviteLink` and `editChatSubscriptionInviteLink`
//! change the values sent, and `revokeChatInviteLink` revokes one. A `chat_join_request` the
//! fake delivers is pending ([`FakeTelegram::join_request`]) until `approveChatJoinRequest` or
//! `declineChatJoinRequest`, and one that carries a `query_id` makes that a join query:
//! `answerChatJoinRequestQuery` takes one the fake issued and has not had answered, once
//! (`approve` and `decline` settle the request as the methods do, `queue` leaves it pending;
//! [`FakeTelegram::join_query_answer`]), and `sendChatJoinRequestWebApp` shows a Mini App for it
//! without answering ([`FakeTelegram::join_query_web_app`]). Telegram refuses a request that
//! is not pending (`HIDE_REQUESTER_MISSING`), an invite link the chat does not hold, a
//! `member_limit` with `creates_join_request`, a subscription period other than 30 days
//! (2592000 seconds), and a join query it did not issue or that is answered.
//!
//! **A chat's own settings, pins, topics and boosts are held.** A chat holds the title,
//! description, photo (the bytes `setChatPhoto` uploaded, a plain `InputFile` that is never
//! anything but an upload) and group sticker set the bot set ([`FakeTelegram::chat_state`]), which
//! `getChat` answers as a `ChatFullInfo` with the most recent pinned message; Telegram refuses a
//! photo or a title change in a private chat. `pinChatMessage` pins a message the fake holds
//! (`message to pin not found` otherwise) in the topic it is in, or else in the chat
//! ([`FakeTelegram::pinned`], in the order pinned); `unpinChatMessage` takes a message off or, with
//! no `message_id`, the most recent one by date; `unpinAllChatMessages` and
//! `unpinAllGeneralForumTopicMessages` clear the pins outside the topics, which are the General
//! topic's, and `unpinAllForumTopicMessages` those of one topic. `leaveChat` removes the chat and
//! what it holds, so a later call is `chat not found`. A chat takes forum topics: `createForumTopic`
//! holds one under a minted `message_thread_id`, the id of the service message that announces it
//! ([`FakeTelegram::topic`]: its name, the `icon_color` (one of the six Telegram takes, else
//! refused), the icon, whether it is closed and its pins), and a message sent into it is in it.
//! An unknown topic is `TOPIC_ID_INVALID`, a closed topic that is edited `TOPIC_CLOSED`, and a
//! close, reopen or edit that changes nothing `TOPIC_NOT_MODIFIED`; `deleteForumTopic` takes the
//! topic's messages with it. The General topic ([`FakeTelegram::general_topic`]) is held the same
//! way: hiding it closes it and reopening it unhides it, as the page says. A user's boosts
//! ([`FakeTelegram::seed_boost`]) and the messages of a user's personal chat
//! ([`FakeTelegram::seed_personal_chat`]) are seeded and read back by `getUserChatBoosts` and
//! `getUserPersonalChatMessages`; `getChatMember`, `getChatAdministrators` and
//! `getChatMemberCount` read the members the bot changed (a user the bot met is a plain
//! member), each a `ChatMember` of the status, the dates, the rights or permissions and the title
//! or tag it holds.
//!
//! **The bot's own settings are held.** `setMySettings` keeps each setting sent, typed
//! ([`FakeTelegram::bot_settings`]), and `getMe` answers its `BotFullInfo` with the ones that
//! record holds changed. The bot's commands are held per scope and language code
//! ([`FakeTelegram::my_commands`]; `getMyCommands` gives exactly the list of that scope and
//! language, empty if none), its name, description and short description per language
//! ([`FakeTelegram::my_name`] and its two kin; a getter gives the dedicated text, else the one
//! for every language, else the recorded one, and an empty text removes the dedicated one), its
//! profile photo from the `attach://` part or the file id it names, static or animated
//! ([`FakeTelegram::profile_photo`]), its menu button per private chat or by default
//! ([`FakeTelegram::menu_button`]), and the default administrator rights apart for groups and
//! channels ([`FakeTelegram::default_administrator_rights`]; none sent clears them). The bots it
//! manages are seeded with a token and access settings ([`FakeTelegram::seed_managed_bot`]);
//! `getManagedBotToken` reads the token, `replaceManagedBotToken` mints one that differs, and
//! `setManagedBotAccessSettings` changes who may use the bot. The users and chats it verified are
//! held with their custom descriptions ([`FakeTelegram::verified`]). Telegram refuses a user that
//! is no managed bot of this bot, a name over 64 characters, a description over 512 and a short
//! description over 120, more than 100 commands, an `inline_feedback_share_denominator` other
//! than 0, 1, 10, 100 or 1000, more than 10 `added_user_ids`, and a menu button for a chat that
//! is no private chat the bot knows; a path on a disk inside `InputProfilePhoto` is recorded as
//! invalid, as in any structured parameter.
//!
//! **Sticker sets, inline queries and prepared messages are held.** A sticker set the bot makes
//! is held by name ([`FakeTelegram::sticker_set`]): its owner, title, kind (`regular`, `mask` or
//! `custom_emoji`), `needs_repainting`, thumbnail and its stickers in order, each with its file
//! id, format, emoji list, keywords and mask position. `createNewStickerSet` resolves each
//! `InputSticker` as a file (an `attach://` part, a file id the fake holds, which an
//! `uploadStickerFile` upload is, or a URL); `addStickerToSet` and `replaceStickerInSet` do the
//! same for one, and the other edits (position, delete-from, emoji list, keywords, mask
//! position, title, both thumbnails, delete-set) change what is held, which `getStickerSet` and
//! `getCustomEmojiStickers` read back as `StickerSet` and `Sticker` objects ([`custom_emoji_id`]
//! is the id of a custom emoji sticker). `sendSticker` sends an upload, a file id or a URL, and
//! one that is in a set is sent as the set holds it. `uploadStickerFile` holds its part, a plain
//! `InputFile` that is never anything but an upload, and answers its `File`. Telegram refuses a
//! set it does not hold (`STICKERSET_INVALID`), a sticker that is in no set (`STICKER_INVALID`),
//! a set name that does not end in `_by_<the bot's username>` or that is taken, a prepared
//! keyboard button that does not ask for users, a chat or a managed bot (`BUTTON_TYPE_INVALID`)
//! and more than 50 inline results (`RESULTS_TOO_MUCH`); the fake records as invalid a
//! `format` or `sticker_type` outside Telegram's words, a title not of 1 to 64 characters, not
//! 1 to 50 stickers to a set, not 1 to 20 emoji or over 20 keywords of 64 characters in all to
//! a sticker, a `MaskPosition` that is not one of the four points with its three numbers, a
//! `position` outside the set, an `InlineQueryResult` with no `type` or an `id` of not 1 to 64
//! bytes, and a `next_offset` over 64 bytes. The last sticker deleted from a set takes the set
//! with it. The fake issues the id of every `inline_query` it delivers
//! ([`FakeTelegram::inline_answer`]) and holds the web app queries a test seeds
//! ([`FakeTelegram::seed_web_app_query`], [`FakeTelegram::web_app_answer`]); both are answered
//! once as the other queries are, and `answerWebAppQuery` mints the `inline_message_id` it
//! answers. `savePreparedInlineMessage` and `savePreparedKeyboardButton` mint an id for a user
//! the bot has met and hold what they were given ([`FakeTelegram::prepared_message`],
//! [`FakeTelegram::prepared_button`]).
//!
//! **Payments, Telegram Stars and gifts are held.** `sendInvoice` sends a message holding its
//! `Invoice` (the sum of its prices as `total_amount`), kept and answered as any send is, with its
//! `reply_parameters` and `reply_markup`; `createInvoiceLink` mints a link and holds what it was
//! made with ([`FakeTelegram::invoice_link`]). The fake issues the id of every `shipping_query`
//! and `pre_checkout_query` it delivers, and `answerShippingQuery` and `answerPreCheckoutQuery`
//! answer each once and record it ([`FakeTelegram::shipping_answer`],
//! [`pre_checkout_answer`](FakeTelegram::pre_checkout_answer)). The bot's Stars are a balance and a
//! list of transactions ([`FakeTelegram::star_balance`], [`FakeTelegram::star_transactions`]) that
//! [`FakeTelegram::seed_star_payment`] grows with a payment of a user, which `getMyStarBalance` and
//! `getStarTransactions` (`offset`, `limit`) read, `refundStarPayment` refunds once and
//! `editUserStarSubscription` cancels or re-enables on a subscription
//! ([`FakeTelegram::star_payment`]). The gifts `getAvailableGifts` lists are the recorded
//! catalogue; `sendGift` takes exactly one of `user_id` and `chat_id` and a gift of it, pays its
//! `star_count` (and its `upgrade_star_count` with `pay_for_upgrade`) from the balance and gives
//! the receiver the gift ([`FakeTelegram::gifts`]), `giftPremiumSubscription` pays one of the three
//! months and Stars pairs and records it ([`FakeTelegram::premium_gifts`]), and `getUserGifts` and
//! `getChatGifts` read what a user or a chat owns, newest first, by the `exclude_*` filters,
//! `sort_by_price`, `offset` and `limit`. Unique gifts are seeded by name
//! ([`FakeTelegram::seed_unique_gift`]) for `getUniqueGift`; a business account's gifts are held on
//! the account ([`FakeTelegram::seed_business_gift`], see the next paragraph), and
//! `convertGiftToStars` (a regular gift, which leaves the account for its Stars), `upgradeGift` (a
//! regular gift, which becomes a unique one) and `transferGift` (a unique gift, which goes to a
//! chat) change them, each needing `can_convert_gifts_to_stars` (`convertGiftToStars`) or
//! `can_transfer_and_upgrade_gifts` (`upgradeGift`, `transferGift`) on the connection, so the
//! refusal of a method whose business bot right the connection lacks, below, holds for them too.
//! Telegram refuses an invoice in Stars with more than one price or a
//! `provider_token` that is not empty, a `subscription_period` other than 2592000 or without
//! Stars, a query not issued or answered already (`query_too_old`), a shipping query answered
//! `ok` without `shipping_options` or not `ok` without an `error_message` (as is a pre-checkout
//! query), a charge the bot does not hold (`CHARGE_ID_INVALID`) or has refunded
//! (`CHARGE_ALREADY_REFUNDED`), a gift not of the catalogue, a balance too low
//! (`BALANCE_TOO_LOW`), neither or both of `user_id` and `chat_id`, a months and Stars pair that
//! is not one of the three, a unique gift of a name it does not hold, a gift the business account
//! does not own, converting or upgrading a unique gift and transferring a regular one. The page
//! gives no error text, so these sentences are the fake's own reading of Telegram's. The fake
//! records as invalid an invoice not held to the page's sizes and shapes (a title over 32
//! characters, prices that are no `LabeledPrice`s, more than 4 suggested tips, or one over
//! `max_tip_amount`), a gift text over 128 characters, and a `limit` outside 1 to 100.
//!
//! **Business accounts and stories are held.** A test seeds a connection
//! ([`FakeTelegram::seed_business_connection`]: its id, the user whose account it is, the
//! business bot rights granted and the account's Stars), and the fake holds the account under it
//! ([`FakeTelegram::business_account`]): the `BusinessConnection` `getBusinessConnection` answers,
//! the name, username and bio, the main and the public profile photo (`is_public`, each from the
//! `attach://` part, file id or URL of its `InputProfilePhoto`), the gift settings, the Stars
//! (`getBusinessAccountStarBalance` reads them, `transferBusinessAccountStars` moves some to the
//! bot's balance and records the `StarTransaction`), the gifts (`getBusinessAccountGifts` pages
//! them as `getUserGifts` does, `deleteBusinessAccountGift` removes a regular one that is not
//! limited and was not refunded, a connection nobody seeded that is given a gift is given every
//! right), the messages `readBusinessMessage` marked read and
//! the stories. A story is held under a minted id as a `Story` of the account's private chat with
//! its content (an `attach://` part, a file id the fake holds or a URL, a photo or a video), caption,
//! `parse_mode`, entities, areas, `active_period`, `post_to_chat_page` and `protect_content`:
//! `postStory` adds one, `editStory` replaces its content, caption and areas, `deleteStory`
//! removes it and `repostStory` copies one the bot posted on another account (`from_chat_id` is the
//! private chat of its user) into this one. `deleteBusinessMessages` removes the messages of the
//! connection that a delivered `business_message` holds. Telegram refuses a connection it does not
//! hold (`BUSINESS_CONNECTION_INVALID`) and a method whose business bot right the connection
//! lacks (`can_manage_stories` on both accounts for a repost; a message the bot sent takes
//! `can_delete_sent_messages` or `can_delete_all_messages` to delete, any other the second), a
//! message that is not held for the connection (`readBusinessMessage`) or to delete, a balance
//! too low (`BALANCE_TOO_LOW`), a gift the account does not own, deleting a unique, a limited or a
//! refunded gift, a story it does not hold
//! (`STORY_ID_INVALID`) and an `active_period` other than 21600, 43200, 86400 or 172800 seconds.
//! The fake records as invalid ids to delete not 1 to 100 or not of one chat, a `first_name` not
//! of 1 to 64 characters, a `last_name` over 64, a `username` over 32, a `bio` over 140, an
//! `AcceptedGiftTypes` missing one of its five flags, a `star_count` to transfer outside 1 to
//! 10000, an `InputProfilePhoto` or an `InputStoryContent` that is of neither kind or names no
//! file, and a path on a disk in either. An empty or left out `last_name`, `username` or `bio`
//! clears it. The Stars of a business account only move by a transfer to the bot and by
//! conversions, so a paid upgrade or transfer of a gift still takes none.
//!
//! **Rich messages, Passport errors and games are held.** `sendRichMessage` takes its chat from
//! `chat_id`, or else from the callback query an ephemeral reply answers, resolves the file of
//! each `media` item as any file is, answers the recorded message with its `rich_message`, and
//! keeps the `InputRichMessage` it was made from ([`FakeTelegram::rich_input`],
//! [`FakeTelegram::ephemeral_rich_input`]); one with none or more than one of `html`, `markdown`
//! and `blocks` is `rich_message_invalid`, and one sent with `ephemeral_message_parameters` is
//! held apart, as any ephemeral send is. `sendRichMessageDraft` holds the draft as
//! `sendMessageDraft` does and refuses a `draft_id` of 0. `setPassportDataErrors` holds the
//! errors of a user the bot has met ([`FakeTelegram::passport_errors`]), replacing the ones
//! held, and records as invalid an error with no `source`, `type` or `message`, or without the
//! hash fields its `source` takes. A game is seeded by short name ([`FakeTelegram::seed_game`]):
//! `sendGame` sends the recorded game message for one it holds (else `GAME_SHORT_NAME_INVALID`),
//! and refuses a keyboard whose first button has no `callback_game` (`BUTTON_TYPE_INVALID`).
//! `setGameScore` and `getGameHighScores` name the game message as an edit does, and the scores
//! are held per message, or per `inline_message_id` ([`FakeTelegram::game_scores`],
//! [`FakeTelegram::seed_game_score`] for other players). A score that is not greater than the
//! user's own is `BOT_SCORE_NOT_MODIFIED` unless `force`, a negative one is recorded as invalid,
//! and the held message is answered with its text holding the scoreboard unless
//! `disable_edit_message`, an inline one with `true`. `getGameHighScores` answers the user, two
//! neighbours on each side and the top three, each with its 1-based `position`.
//!
//! **`attach://` is general, for every method.** A file Telegram takes inside a JSON
//! parameter (an item of a media group, an option of a poll) is a multipart part the JSON
//! refers to as `attach://<name>`. The fake reads every parameter, a form field's JSON text
//! through `structured`, for those references, and holds the request to them: a part is
//! accepted when a documented parameter is its field or a reference names it, and one that
//! neither is, a reference with no part, and a path on a disk (a string starting with `/`) in
//! a media field (`media`, `thumbnail`, `cover`, `photo`, `video`, `animation`, `sticker`) of
//! a structured parameter, are recorded as invalid. `resolve` turns a media value into the
//! file it names: an `attach://` part kept under a minted id, a file id the fake holds, or an
//! http(s) URL.
//!
//! The rest is what Telegram does that the plugin depends on: a wrong token is a 401; an
//! update is confirmed, and gone, once a `getUpdates` asks with an offset past it, and an
//! update of any kind is only answered to one whose `allowed_updates` lists its kind, or is
//! `[]` for Telegram's default of every kind but `chat_member`, `message_reaction` and
//! `message_reaction_count`; message ids count up per chat; a sent file gets a file id `getFile` resolves to a path its bytes
//! are downloaded from, and is an upload, a file id the fake holds or an http(s) URL, and
//! never a path on a disk; a file over 20 MB is `file is too big`; a bot with a webhook set
//! (`setWebhook`, its `certificate` an upload) is refused `getUpdates` with a 409 until
//! `deleteWebhook`. Every request is recorded, and
//! a method can be rate limited with a `retry_after`, made to answer a recorded refusal, or the
//! whole fake taken out of reach.

#![allow(dead_code)]

#[path = "form.rs"]
pub mod form;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};

/// The bot's token: what every request's path must carry.
pub const TOKEN: &str = "7712345678:AAHfiqksKZ8WmR2zSjiQ7_v4TMAKdiHm9T0";

/// The bot's own user id, which every message it sends is from.
pub const BOT_ID: i64 = 7_712_345_678;

/// The supergroup most legs talk in.
pub const GROUP: i64 = -1_001_234_567_890;

/// A private chat with Anna, a member of the group.
pub const PRIVATE: i64 = 111_111_111;

/// A group no service lists.
pub const ELSEWHERE: i64 = -1_009_876_543_210;

/// The most Telegram takes in one upload from a bot.
pub const UPLOAD_CAP: usize = 50 * 1024 * 1024;

/// The most Telegram hands a bot of a file it received.
pub const FETCH_CAP: u64 = 20 * 1024 * 1024;

const UPDATES: &str = include_str!("../fixtures/updates.json");
const REPLIES: &str = include_str!("../fixtures/replies.json");
const ERRORS: &str = include_str!("../fixtures/errors.json");
const REACTION_EMOJI: &str = include_str!("../fixtures/reaction_emoji.json");

/// A method the fake answers: its name, its required parameters and its optional ones in
/// groups.
type Method = (
    &'static str,
    &'static [&'static str],
    &'static [&'static [&'static str]],
);

/// Each method the fake answers: its required parameters and every other one the Bot API
/// page documents for it, in groups, transcribed on 2026-11-09. A method that edits a message
/// as Telegram's inline forms do lists `chat_id`, `message_id` and `inline_message_id` as
/// optional, as the page does, and `edit_target` holds the call to one of the two ways of naming
/// the message. `editMessageText` keeps its `text` required, where the page lets a
/// `rich_message` stand in for it.
const METHODS: &[Method] = &[
    (
        "getUpdates",
        &[],
        &[&["offset", "limit", "timeout", "allowed_updates"]],
    ),
    (
        "setWebhook",
        &["url"],
        &[&[
            "certificate",
            "ip_address",
            "max_connections",
            "allowed_updates",
            "drop_pending_updates",
            "secret_token",
        ]],
    ),
    ("deleteWebhook", &[], &[&["drop_pending_updates"]]),
    ("getWebhookInfo", &[], &[]),
    ("getMe", &[], &[]),
    ("logOut", &[], &[]),
    ("close", &[], &[]),
    (
        "sendMessage",
        &["chat_id", "text"],
        &[
            ROUTE,
            &["parse_mode", "entities", "link_preview_options"],
            SEND_TAIL,
        ],
    ),
    (
        "sendDocument",
        &["chat_id", "document"],
        &[SEND_FILE_COMMON],
    ),
    ("sendPhoto", &["chat_id", "photo"], &[SEND_FILE_COMMON]),
    ("sendVideo", &["chat_id", "video"], &[SEND_FILE_COMMON]),
    ("sendAudio", &["chat_id", "audio"], &[SEND_FILE_COMMON]),
    ("sendVoice", &["chat_id", "voice"], &[SEND_FILE_COMMON]),
    (
        "setMessageReaction",
        &["chat_id", "message_id"],
        &[&["reaction", "is_big"]],
    ),
    (
        "editMessageText",
        &["text"],
        &[
            EDIT_TARGET,
            &[
                "parse_mode",
                "entities",
                "link_preview_options",
                "rich_message",
                "reply_markup",
            ],
        ],
    ),
    (
        "editMessageCaption",
        &[],
        &[EDIT_TARGET, CAPTION, &["reply_markup"]],
    ),
    (
        "editMessageMedia",
        &["media"],
        &[EDIT_TARGET, &["reply_markup"]],
    ),
    (
        "editMessageLiveLocation",
        &["latitude", "longitude"],
        &[
            EDIT_TARGET,
            &[
                "live_period",
                "horizontal_accuracy",
                "heading",
                "proximity_alert_radius",
                "reply_markup",
            ],
        ],
    ),
    (
        "stopMessageLiveLocation",
        &[],
        &[EDIT_TARGET, &["reply_markup"]],
    ),
    (
        "editMessageChecklist",
        &[
            "business_connection_id",
            "chat_id",
            "message_id",
            "checklist",
        ],
        &[&["reply_markup"]],
    ),
    (
        "editMessageWidgetData",
        &[],
        &[&[
            "chat_id",
            "message_id",
            "inline_message_id",
            "public_data",
            "chat_data",
        ]],
    ),
    (
        "editSharedWidgetData",
        &["widget_id", "public_data"],
        &[&["cache_time"]],
    ),
    (
        "editMessageReplyMarkup",
        &[],
        &[EDIT_TARGET, &["reply_markup"]],
    ),
    (
        "stopPoll",
        &["chat_id", "message_id"],
        &[&["business_connection_id", "reply_markup"]],
    ),
    (
        "editEphemeralMessageText",
        EPHEMERAL,
        &[&[
            "text",
            "parse_mode",
            "entities",
            "rich_message",
            "link_preview_options",
            "reply_markup",
        ]],
    ),
    (
        "editEphemeralMessageMedia",
        &[
            "chat_id",
            "receiver_user_id",
            "ephemeral_message_id",
            "media",
        ],
        &[&["reply_markup"]],
    ),
    (
        "editEphemeralMessageCaption",
        EPHEMERAL,
        &[CAPTION, &["reply_markup"]],
    ),
    (
        "editEphemeralMessageReplyMarkup",
        EPHEMERAL,
        &[&["reply_markup"]],
    ),
    (
        "approveSuggestedPost",
        &["chat_id", "message_id"],
        &[&["send_date"]],
    ),
    (
        "declineSuggestedPost",
        &["chat_id", "message_id"],
        &[&["comment"]],
    ),
    ("deleteMessage", &["chat_id", "message_id"], &[]),
    ("deleteMessages", &["chat_id", "message_ids"], &[]),
    ("deleteEphemeralMessage", EPHEMERAL, &[]),
    (
        "deleteMessageReaction",
        &["chat_id", "message_id"],
        &[&["user_id", "actor_chat_id"]],
    ),
    (
        "deleteAllMessageReactions",
        &["chat_id"],
        &[&["user_id", "actor_chat_id"]],
    ),
    (
        "answerCallbackQuery",
        &["callback_query_id"],
        &[&["text", "show_alert", "url", "cache_time"]],
    ),
    ("answerWidgetQuery", &["widget_query_id"], &[&["data"]]),
    ("answerGuestQuery", &["guest_query_id", "result"], &[]),
    ("getFile", &["file_id"], &[]),
    (
        "forwardMessage",
        &["chat_id", "from_chat_id", "message_id"],
        &[&[
            "message_thread_id",
            "direct_messages_topic_id",
            "video_start_timestamp",
            "disable_notification",
            "protect_content",
            "message_effect_id",
            "suggested_post_parameters",
        ]],
    ),
    (
        "forwardMessages",
        &["chat_id", "from_chat_id", "message_ids"],
        &[&[
            "message_thread_id",
            "direct_messages_topic_id",
            "disable_notification",
            "protect_content",
        ]],
    ),
    (
        "copyMessage",
        &["chat_id", "from_chat_id", "message_id"],
        &[
            &[
                "message_thread_id",
                "direct_messages_topic_id",
                "video_start_timestamp",
            ],
            CAPTION,
            SEND_TAIL,
        ],
    ),
    (
        "copyMessages",
        &["chat_id", "from_chat_id", "message_ids"],
        &[&[
            "message_thread_id",
            "direct_messages_topic_id",
            "disable_notification",
            "protect_content",
            "remove_caption",
        ]],
    ),
    (
        "sendLivePhoto",
        &["chat_id", "live_photo", "photo"],
        &[ROUTE, CAPTION, &["has_spoiler"], SEND_TAIL],
    ),
    (
        "sendAnimation",
        &["chat_id", "animation"],
        &[
            ROUTE,
            &["duration", "width", "height", "thumbnail", "has_spoiler"],
            CAPTION,
            SEND_TAIL,
        ],
    ),
    (
        "sendVideoNote",
        &["chat_id", "video_note"],
        &[ROUTE, &["duration", "length", "thumbnail"], SEND_TAIL],
    ),
    (
        "sendWidget",
        &["chat_id", "html"],
        &[
            &[
                "message_thread_id",
                "width",
                "height",
                "public_data",
                "chat_data",
                "allow_queries",
                "is_shared",
            ],
            CAPTION,
            WIDGET_TAIL,
        ],
    ),
    (
        "sendSharedWidget",
        &["chat_id", "widget_id"],
        &[&["message_thread_id", "chat_data"], CAPTION, WIDGET_TAIL],
    ),
    (
        "sendPaidMedia",
        &["chat_id", "star_count", "media"],
        &[
            &[
                "business_connection_id",
                "message_thread_id",
                "direct_messages_topic_id",
                "payload",
            ],
            CAPTION,
            &[
                "disable_notification",
                "protect_content",
                "allow_paid_broadcast",
                "suggested_post_parameters",
                "reply_parameters",
                "reply_markup",
            ],
        ],
    ),
    (
        "sendMediaGroup",
        &["chat_id", "media"],
        &[&[
            "business_connection_id",
            "message_thread_id",
            "direct_messages_topic_id",
            "disable_notification",
            "protect_content",
            "allow_paid_broadcast",
            "message_effect_id",
            "reply_parameters",
        ]],
    ),
    (
        "sendLocation",
        &["chat_id", "latitude", "longitude"],
        &[
            ROUTE,
            &[
                "horizontal_accuracy",
                "live_period",
                "heading",
                "proximity_alert_radius",
            ],
            SEND_TAIL,
        ],
    ),
    (
        "sendVenue",
        &["chat_id", "latitude", "longitude", "title", "address"],
        &[
            ROUTE,
            &[
                "foursquare_id",
                "foursquare_type",
                "google_place_id",
                "google_place_type",
            ],
            SEND_TAIL,
        ],
    ),
    (
        "sendContact",
        &["chat_id", "phone_number", "first_name"],
        &[ROUTE, &["last_name", "vcard"], SEND_TAIL],
    ),
    (
        "sendPoll",
        &["chat_id", "question", "options"],
        &[&[
            "business_connection_id",
            "message_thread_id",
            "question_parse_mode",
            "question_entities",
            "is_anonymous",
            "type",
            "allows_multiple_answers",
            "allows_revoting",
            "shuffle_options",
            "allow_adding_options",
            "hide_results_until_closes",
            "members_only",
            "country_codes",
            "correct_option_ids",
            "explanation",
            "explanation_parse_mode",
            "explanation_entities",
            "explanation_media",
            "open_period",
            "close_date",
            "is_closed",
            "description",
            "description_parse_mode",
            "description_entities",
            "media",
            "disable_notification",
            "protect_content",
            "allow_paid_broadcast",
            "message_effect_id",
            "reply_parameters",
            "reply_markup",
        ]],
    ),
    (
        "sendChecklist",
        &["business_connection_id", "chat_id", "checklist"],
        &[&[
            "disable_notification",
            "protect_content",
            "message_effect_id",
            "reply_parameters",
            "reply_markup",
        ]],
    ),
    (
        "sendDice",
        &["chat_id"],
        &[
            &[
                "business_connection_id",
                "message_thread_id",
                "direct_messages_topic_id",
                "emoji",
            ],
            SEND_TAIL,
        ],
    ),
    (
        "sendMessageDraft",
        &["chat_id", "draft_id"],
        &[&[
            "message_thread_id",
            "text",
            "parse_mode",
            "entities",
            "can_stop",
            "keep_on_stop",
        ]],
    ),
    (
        "sendRichMessage",
        &["rich_message"],
        &[&["chat_id"], ROUTE, SEND_TAIL],
    ),
    (
        "sendRichMessageDraft",
        &["chat_id", "draft_id", "rich_message"],
        &[&["message_thread_id", "can_stop", "keep_on_stop"]],
    ),
    ("setPassportDataErrors", &["user_id", "errors"], &[]),
    (
        "sendGame",
        &["chat_id", "game_short_name"],
        &[
            &["business_connection_id", "message_thread_id"],
            WIDGET_TAIL,
        ],
    ),
    (
        "setGameScore",
        &["user_id", "score"],
        &[
            &["force", "disable_edit_message"],
            &["chat_id", "message_id", "inline_message_id"],
        ],
    ),
    (
        "getGameHighScores",
        &["user_id"],
        &[&["chat_id", "message_id", "inline_message_id"]],
    ),
    (
        "sendChatAction",
        &["chat_id", "action"],
        &[&["business_connection_id", "message_thread_id"]],
    ),
    (
        "getUserProfilePhotos",
        &["user_id"],
        &[&["offset", "limit"]],
    ),
    (
        "getUserProfileAudios",
        &["user_id"],
        &[&["offset", "limit"]],
    ),
    (
        "setUserEmojiStatus",
        &["user_id"],
        &[&[
            "emoji_status_custom_emoji_id",
            "emoji_status_expiration_date",
        ]],
    ),
    (
        "banChatMember",
        &["chat_id", "user_id"],
        &[&["until_date", "revoke_messages"]],
    ),
    (
        "unbanChatMember",
        &["chat_id", "user_id"],
        &[&["only_if_banned"]],
    ),
    (
        "restrictChatMember",
        &["chat_id", "user_id", "permissions"],
        &[&["use_independent_chat_permissions", "until_date"]],
    ),
    ("promoteChatMember", &["chat_id", "user_id"], &[RIGHTS]),
    (
        "setChatAdministratorCustomTitle",
        &["chat_id", "user_id", "custom_title"],
        &[],
    ),
    ("setChatMemberTag", &["chat_id", "user_id"], &[&["tag"]]),
    ("banChatSenderChat", &["chat_id", "sender_chat_id"], &[]),
    ("unbanChatSenderChat", &["chat_id", "sender_chat_id"], &[]),
    (
        "setChatPermissions",
        &["chat_id", "permissions"],
        &[&["use_independent_chat_permissions"]],
    ),
    ("exportChatInviteLink", &["chat_id"], &[]),
    ("createChatInviteLink", &["chat_id"], &[LINK_VALUES]),
    (
        "editChatInviteLink",
        &["chat_id", "invite_link"],
        &[LINK_VALUES],
    ),
    (
        "createChatSubscriptionInviteLink",
        &["chat_id", "subscription_period", "subscription_price"],
        &[&["name"]],
    ),
    (
        "editChatSubscriptionInviteLink",
        &["chat_id", "invite_link"],
        &[&["name"]],
    ),
    ("revokeChatInviteLink", &["chat_id", "invite_link"], &[]),
    ("approveChatJoinRequest", &["chat_id", "user_id"], &[]),
    ("declineChatJoinRequest", &["chat_id", "user_id"], &[]),
    (
        "answerChatJoinRequestQuery",
        &["chat_join_request_query_id", "result"],
        &[],
    ),
    (
        "sendChatJoinRequestWebApp",
        &["chat_join_request_query_id", "web_app_url"],
        &[],
    ),
    ("setChatPhoto", &["chat_id", "photo"], &[]),
    ("deleteChatPhoto", &["chat_id"], &[]),
    ("setChatTitle", &["chat_id", "title"], &[]),
    ("setChatDescription", &["chat_id"], &[&["description"]]),
    (
        "pinChatMessage",
        &["chat_id", "message_id"],
        &[&["business_connection_id", "disable_notification"]],
    ),
    (
        "unpinChatMessage",
        &["chat_id"],
        &[&["business_connection_id", "message_id"]],
    ),
    ("unpinAllChatMessages", &["chat_id"], &[]),
    ("leaveChat", &["chat_id"], &[]),
    ("getChat", &["chat_id"], &[]),
    ("getChatAdministrators", &["chat_id"], &[&["return_bots"]]),
    ("getChatMemberCount", &["chat_id"], &[]),
    ("getChatMember", &["chat_id", "user_id"], &[]),
    ("getChatShareThemeBackdrops", &[], &[]),
    ("getUserPersonalChatMessages", &["user_id", "limit"], &[]),
    ("setChatStickerSet", &["chat_id", "sticker_set_name"], &[]),
    ("deleteChatStickerSet", &["chat_id"], &[]),
    ("getForumTopicIconStickers", &[], &[]),
    (
        "createForumTopic",
        &["chat_id", "name"],
        &[&["icon_color", "icon_custom_emoji_id"]],
    ),
    (
        "editForumTopic",
        &["chat_id", "message_thread_id"],
        &[&["name", "icon_custom_emoji_id"]],
    ),
    ("closeForumTopic", &["chat_id", "message_thread_id"], &[]),
    ("reopenForumTopic", &["chat_id", "message_thread_id"], &[]),
    ("deleteForumTopic", &["chat_id", "message_thread_id"], &[]),
    (
        "unpinAllForumTopicMessages",
        &["chat_id", "message_thread_id"],
        &[],
    ),
    ("editGeneralForumTopic", &["chat_id", "name"], &[]),
    ("closeGeneralForumTopic", &["chat_id"], &[]),
    ("reopenGeneralForumTopic", &["chat_id"], &[]),
    ("hideGeneralForumTopic", &["chat_id"], &[]),
    ("unhideGeneralForumTopic", &["chat_id"], &[]),
    ("unpinAllGeneralForumTopicMessages", &["chat_id"], &[]),
    ("getUserChatBoosts", &["chat_id", "user_id"], &[]),
    ("getManagedBotToken", &["user_id"], &[]),
    ("replaceManagedBotToken", &["user_id"], &[]),
    ("getManagedBotAccessSettings", &["user_id"], &[]),
    (
        "setManagedBotAccessSettings",
        &["user_id", "is_access_restricted"],
        &[&["added_user_ids"]],
    ),
    ("setMySettings", &[], &[MY_SETTINGS]),
    (
        "setMyCommands",
        &["commands"],
        &[&["scope", "language_code"]],
    ),
    ("deleteMyCommands", &[], &[&["scope", "language_code"]]),
    ("getMyCommands", &[], &[&["scope", "language_code"]]),
    ("setMyName", &[], &[&["name", "language_code"]]),
    ("getMyName", &[], &[&["language_code"]]),
    (
        "setMyDescription",
        &[],
        &[&["description", "language_code"]],
    ),
    ("getMyDescription", &[], &[&["language_code"]]),
    (
        "setMyShortDescription",
        &[],
        &[&["short_description", "language_code"]],
    ),
    ("getMyShortDescription", &[], &[&["language_code"]]),
    ("setMyProfilePhoto", &["photo"], &[]),
    ("removeMyProfilePhoto", &[], &[]),
    ("setChatMenuButton", &[], &[&["chat_id", "menu_button"]]),
    ("getChatMenuButton", &[], &[&["chat_id"]]),
    (
        "setMyDefaultAdministratorRights",
        &[],
        &[&["rights", "for_channels"]],
    ),
    ("getMyDefaultAdministratorRights", &[], &[&["for_channels"]]),
    ("verifyUser", &["user_id"], &[VERIFICATION]),
    ("verifyChat", &["chat_id"], &[VERIFICATION]),
    ("removeUserVerification", &["user_id"], &[]),
    ("removeChatVerification", &["chat_id"], &[]),
    (
        "sendSticker",
        &["chat_id", "sticker"],
        &[ROUTE, &["emoji"], SEND_TAIL],
    ),
    ("getStickerSet", &["name"], &[]),
    ("getCustomEmojiStickers", &["custom_emoji_ids"], &[]),
    (
        "uploadStickerFile",
        &["user_id", "sticker", "sticker_format"],
        &[],
    ),
    (
        "createNewStickerSet",
        &["user_id", "name", "title", "stickers"],
        &[&["sticker_type", "needs_repainting"]],
    ),
    ("addStickerToSet", &["user_id", "name", "sticker"], &[]),
    ("setStickerPositionInSet", &["sticker", "position"], &[]),
    ("deleteStickerFromSet", &["sticker"], &[]),
    (
        "replaceStickerInSet",
        &["user_id", "name", "old_sticker", "sticker"],
        &[],
    ),
    ("setStickerEmojiList", &["sticker", "emoji_list"], &[]),
    ("setStickerKeywords", &["sticker"], &[&["keywords"]]),
    (
        "setStickerMaskPosition",
        &["sticker"],
        &[&["mask_position"]],
    ),
    ("setStickerSetTitle", &["name", "title"], &[]),
    (
        "setStickerSetThumbnail",
        &["name", "user_id", "format"],
        &[&["thumbnail"]],
    ),
    (
        "setCustomEmojiStickerSetThumbnail",
        &["name"],
        &[&["custom_emoji_id"]],
    ),
    ("deleteStickerSet", &["name"], &[]),
    (
        "answerInlineQuery",
        &["inline_query_id", "results"],
        &[&["cache_time", "is_personal", "next_offset", "button"]],
    ),
    ("answerWebAppQuery", &["web_app_query_id", "result"], &[]),
    (
        "savePreparedInlineMessage",
        &["user_id", "result"],
        &[&[
            "allow_user_chats",
            "allow_bot_chats",
            "allow_group_chats",
            "allow_channel_chats",
        ]],
    ),
    ("savePreparedKeyboardButton", &["user_id", "button"], &[]),
    (
        "sendInvoice",
        &[
            "chat_id",
            "title",
            "description",
            "payload",
            "currency",
            "prices",
        ],
        &[
            &["message_thread_id", "direct_messages_topic_id"],
            INVOICE,
            SEND_TAIL,
        ],
    ),
    (
        "createInvoiceLink",
        &["title", "description", "payload", "currency", "prices"],
        &[&["business_connection_id", "subscription_period"], INVOICE],
    ),
    (
        "answerShippingQuery",
        &["shipping_query_id", "ok"],
        &[&["shipping_options", "error_message"]],
    ),
    (
        "answerPreCheckoutQuery",
        &["pre_checkout_query_id", "ok"],
        &[&["error_message"]],
    ),
    ("getMyStarBalance", &[], &[]),
    ("getStarTransactions", &[], &[&["offset", "limit"]]),
    (
        "refundStarPayment",
        &["user_id", "telegram_payment_charge_id"],
        &[],
    ),
    (
        "editUserStarSubscription",
        &["user_id", "telegram_payment_charge_id", "is_canceled"],
        &[],
    ),
    ("getAvailableGifts", &[], &[]),
    (
        "sendGift",
        &["gift_id"],
        &[&[
            "user_id",
            "chat_id",
            "pay_for_upgrade",
            "text",
            "text_parse_mode",
            "text_entities",
        ]],
    ),
    (
        "giftPremiumSubscription",
        &["user_id", "month_count", "star_count"],
        &[&["text", "text_parse_mode", "text_entities"]],
    ),
    ("getUserGifts", &["user_id"], &[GIFT_FILTERS]),
    (
        "getChatGifts",
        &["chat_id"],
        &[&["exclude_unsaved", "exclude_saved"], GIFT_FILTERS],
    ),
    ("getUniqueGift", &["name"], &[]),
    (
        "convertGiftToStars",
        &["business_connection_id", "owned_gift_id"],
        &[],
    ),
    (
        "upgradeGift",
        &["business_connection_id", "owned_gift_id"],
        &[&["keep_original_details", "star_count"]],
    ),
    (
        "transferGift",
        &[
            "business_connection_id",
            "owned_gift_id",
            "new_owner_chat_id",
        ],
        &[&["star_count"]],
    ),
    ("getBusinessConnection", &["business_connection_id"], &[]),
    (
        "readBusinessMessage",
        &["business_connection_id", "chat_id", "message_id"],
        &[],
    ),
    (
        "deleteBusinessMessages",
        &["business_connection_id", "message_ids"],
        &[],
    ),
    (
        "setBusinessAccountName",
        &["business_connection_id", "first_name"],
        &[&["last_name"]],
    ),
    (
        "setBusinessAccountUsername",
        &["business_connection_id"],
        &[&["username"]],
    ),
    (
        "setBusinessAccountBio",
        &["business_connection_id"],
        &[&["bio"]],
    ),
    (
        "setBusinessAccountProfilePhoto",
        &["business_connection_id", "photo"],
        &[&["is_public"]],
    ),
    (
        "removeBusinessAccountProfilePhoto",
        &["business_connection_id"],
        &[&["is_public"]],
    ),
    (
        "setBusinessAccountGiftSettings",
        &[
            "business_connection_id",
            "show_gift_button",
            "accepted_gift_types",
        ],
        &[],
    ),
    (
        "getBusinessAccountStarBalance",
        &["business_connection_id"],
        &[],
    ),
    (
        "transferBusinessAccountStars",
        &["business_connection_id", "star_count"],
        &[],
    ),
    (
        "getBusinessAccountGifts",
        &["business_connection_id"],
        &[&["exclude_unsaved", "exclude_saved"], GIFT_FILTERS],
    ),
    (
        "deleteBusinessAccountGift",
        &["business_connection_id", "owned_gift_id"],
        &[],
    ),
    (
        "postStory",
        &["business_connection_id", "content", "active_period"],
        &[
            STORY_CAPTION,
            &["areas", "post_to_chat_page", "protect_content"],
        ],
    ),
    (
        "repostStory",
        &[
            "business_connection_id",
            "from_chat_id",
            "from_story_id",
            "active_period",
        ],
        &[&["post_to_chat_page", "protect_content"]],
    ),
    (
        "editStory",
        &["business_connection_id", "story_id", "content"],
        &[STORY_CAPTION, &["areas"]],
    ),
    ("deleteStory", &["business_connection_id", "story_id"], &[]),
];

/// What `postStory` and `editStory` both take of a story's caption.
const STORY_CAPTION: &[&str] = &["caption", "parse_mode", "caption_entities"];

/// The business bot rights, `BusinessBotRights`' fields: what a connection may grant the bot.
pub const BUSINESS_RIGHTS: &[&str] = &[
    "can_reply",
    "can_read_messages",
    "can_delete_sent_messages",
    "can_delete_all_messages",
    "can_edit_name",
    "can_edit_bio",
    "can_edit_profile_photo",
    "can_edit_username",
    "can_change_gift_settings",
    "can_view_gifts_and_stars",
    "can_convert_gifts_to_stars",
    "can_transfer_and_upgrade_gifts",
    "can_transfer_stars",
    "can_manage_stories",
];

/// The five flags of `AcceptedGiftTypes`, each required.
const GIFT_TYPE_FLAGS: &[&str] = &[
    "unlimited_gifts",
    "limited_gifts",
    "unique_gifts",
    "premium_subscription",
    "gifts_from_channels",
];

/// The seconds a story may stay up before it is archived: 6, 12, 24 and 48 hours.
const STORY_PERIODS: &[i64] = &[6 * 3600, 12 * 3600, 86400, 2 * 86400];

/// The most characters of a business account's first name and last name, its username and its
/// bio, and the most messages one `deleteBusinessMessages` takes, and the most Stars one
/// `transferBusinessAccountStars` moves.
const MAX_ACCOUNT_NAME: usize = 64;
const MAX_ACCOUNT_USERNAME: usize = 32;
const MAX_ACCOUNT_BIO: usize = 140;
const MAX_DELETED_MESSAGES: usize = 100;
const MAX_STAR_TRANSFER: i64 = 10_000;

/// What `sendInvoice` and `createInvoiceLink` both take besides what they require, in the order
/// the page lists it.
const INVOICE: &[&str] = &[
    "provider_token",
    "max_tip_amount",
    "suggested_tip_amounts",
    "start_parameter",
    "provider_data",
    "photo_url",
    "photo_size",
    "photo_width",
    "photo_height",
    "need_name",
    "need_phone_number",
    "need_email",
    "need_shipping_address",
    "send_phone_number_to_provider",
    "send_email_to_provider",
    "is_flexible",
];

/// What `getUserGifts` and `getChatGifts` both filter and page by.
const GIFT_FILTERS: &[&str] = &[
    "exclude_unlimited",
    "exclude_limited_upgradable",
    "exclude_limited_non_upgradable",
    "exclude_from_blockchain",
    "exclude_unique",
    "sort_by_price",
    "offset",
    "limit",
];

/// The currency of Telegram Stars, the one an invoice in Stars is written in.
const STARS: &str = "XTR";

/// The Telegram Premium subscriptions a bot may gift, as (months, Stars).
const PREMIUM_PAIRS: &[(i64, i64)] = &[(3, 1000), (6, 1500), (12, 2500)];

/// The most a gift or a Star transaction list takes in one request.
const MAX_PAGE: i64 = 100;

/// The longest a text shown with a gift is, in characters, and the longest an invoice's title,
/// its description and its payload are.
const MAX_GIFT_TEXT: usize = 128;
const MAX_INVOICE_TITLE: usize = 32;
const MAX_INVOICE_DESCRIPTION: usize = 255;
const MAX_INVOICE_PAYLOAD: usize = 128;

/// The most results one `answerInlineQuery` takes, the most stickers one `createNewStickerSet`
/// takes, the most emoji and keywords of a sticker, the most custom emoji ids one
/// `getCustomEmojiStickers` takes, and the longest a sticker set's title and `next_offset` are.
const MAX_RESULTS: usize = 50;
const MAX_SET_STICKERS: usize = 50;
const MAX_EMOJI: usize = 20;
const MAX_KEYWORDS: usize = 20;
const MAX_CUSTOM_EMOJI_IDS: usize = 200;
const MAX_SET_TITLE: usize = 64;
const MAX_OFFSET_BYTES: usize = 64;

/// The kinds of sticker set Telegram takes, as `sticker_type` writes them, and the formats of
/// a sticker, in Telegram's words.
const SET_TYPES: &[&str] = &["regular", "mask", "custom_emoji"];
const STICKER_FORMATS: &[&str] = &["static", "animated", "video"];

/// The four places on a face a mask goes, `MaskPosition.point`.
const MASK_POINTS: &[&str] = &["forehead", "eyes", "mouth", "chin"];

/// What `setMySettings` takes, each one optional: a setting not sent stays as it is.
const MY_SETTINGS: &[&str] = &[
    "supports_inline_queries",
    "inline_query_placeholder",
    "needs_inline_query_location",
    "inline_feedback_share_denominator",
    "can_join_groups",
    "can_read_all_group_messages",
    "can_connect_to_business",
    "can_manage_bots",
    "supports_guest_queries",
    "supports_join_request_queries",
    "has_topics_enabled",
    "allows_users_to_create_topics",
    "has_topic_sidebar",
    "can_communicate_with_bots",
    "callback_query_mode",
];

/// The settings of `setMySettings` that are a `Boolean`.
const MY_FLAGS: &[&str] = &[
    "supports_inline_queries",
    "needs_inline_query_location",
    "can_join_groups",
    "can_read_all_group_messages",
    "can_connect_to_business",
    "can_manage_bots",
    "supports_guest_queries",
    "supports_join_request_queries",
    "has_topics_enabled",
    "allows_users_to_create_topics",
    "has_topic_sidebar",
    "can_communicate_with_bots",
];

/// The optional parameters of `verifyUser` and `verifyChat`.
const VERIFICATION: &[&str] = &[
    "custom_description",
    "custom_description_parse_mode",
    "custom_description_entities",
];

/// The kinds of `BotCommandScope` Telegram takes, by their `type`.
const COMMAND_SCOPES: &[&str] = &[
    "default",
    "all_private_chats",
    "all_group_chats",
    "all_chat_administrators",
    "chat",
    "chat_administrators",
    "chat_member",
];

/// The most commands, and the most characters of a name, a description and a short description,
/// Telegram takes, and the most users a managed bot's access settings add.
const MAX_COMMANDS: usize = 100;
const MAX_NAME: usize = 64;
const MAX_DESCRIPTION: usize = 512;
const MAX_SHORT_DESCRIPTION: usize = 120;
const MAX_ADDED_USERS: usize = 10;

/// The six colors, in RGB, Telegram takes for a forum topic's icon; the first is the one a topic
/// created with no `icon_color` gets.
const ICON_COLORS: &[i64] = &[
    7_322_096, 16_766_590, 13_338_331, 9_367_192, 16_749_490, 16_478_047,
];

/// The name of a forum's General topic until the bot edits it.
const GENERAL: &str = "General";

/// The rights `promoteChatMember` takes, each a `Boolean`.
const RIGHTS: &[&str] = &[
    "is_anonymous",
    "can_manage_chat",
    "can_delete_messages",
    "can_manage_video_chats",
    "can_restrict_members",
    "can_promote_members",
    "can_change_info",
    "can_invite_users",
    "can_post_stories",
    "can_edit_stories",
    "can_delete_stories",
    "can_post_messages",
    "can_edit_messages",
    "can_pin_messages",
    "can_manage_topics",
    "can_manage_direct_messages",
    "can_manage_tags",
    "can_send_welcome_messages",
];

/// What creating or editing an invite link sets.
const LINK_VALUES: &[&str] = &[
    "name",
    "expire_date",
    "member_limit",
    "creates_join_request",
];

/// The one period, in seconds, Telegram takes for a subscription invite link.
const SUBSCRIPTION_PERIOD: i64 = 2_592_000;

/// Where a send goes beyond its chat, which the page documents for the business, topic and
/// ephemeral forms.
const ROUTE: &[&str] = &[
    "business_connection_id",
    "message_thread_id",
    "direct_messages_topic_id",
    "ephemeral_message_parameters",
];

/// How an edit names its message: a held one by its chat and id, or an inline one.
const EDIT_TARGET: &[&str] = &[
    "business_connection_id",
    "chat_id",
    "message_id",
    "inline_message_id",
];

/// What every ephemeral edit and delete names: the chat, who received the message, and its id.
const EPHEMERAL: &[&str] = &["chat_id", "receiver_user_id", "ephemeral_message_id"];

/// The fields of a message that hold its media.
const MEDIA_KINDS: &[&str] = &[
    "photo",
    "video",
    "audio",
    "document",
    "animation",
    "live_photo",
];

/// What most sends end with.
const SEND_TAIL: &[&str] = &[
    "disable_notification",
    "protect_content",
    "allow_paid_broadcast",
    "message_effect_id",
    "suggested_post_parameters",
    "reply_parameters",
    "reply_markup",
];

/// What a widget send ends with: the tail less the suggested post.
const WIDGET_TAIL: &[&str] = &[
    "disable_notification",
    "protect_content",
    "allow_paid_broadcast",
    "message_effect_id",
    "reply_parameters",
    "reply_markup",
];

/// The caption a media send, a copy or a widget takes.
const CAPTION: &[&str] = &[
    "caption",
    "parse_mode",
    "caption_entities",
    "show_caption_above_media",
];

/// The eleven words Telegram takes as a chat action.
const CHAT_ACTIONS: &[&str] = &[
    "typing",
    "upload_photo",
    "record_video",
    "upload_video",
    "record_voice",
    "upload_voice",
    "upload_document",
    "choose_sticker",
    "find_location",
    "record_video_note",
    "upload_video_note",
];

/// The six emoji a dice is thrown with, and how many faces each has.
const DICE: &[(&str, i64)] = &[
    ("🎲", 6),
    ("🎯", 6),
    ("🏀", 5),
    ("⚽", 5),
    ("🎳", 6),
    ("🎰", 64),
];

/// The fields of a structured parameter that hold a file: a path on a disk there is a request
/// Telegram cannot have been sent.
const MEDIA_FIELDS: &[&str] = &[
    "media",
    "thumbnail",
    "cover",
    "photo",
    "video",
    "animation",
    "sticker",
];

/// The least and the most items of a media group.
const GROUP_ITEMS: std::ops::RangeInclusive<usize> = 2..=10;

/// The optional parameters of the five file sends, the union of what the page documents for
/// each (a video's `width`, an audio's `performer`).
const SEND_FILE_COMMON: &[&str] = &[
    "business_connection_id",
    "message_thread_id",
    "direct_messages_topic_id",
    "ephemeral_message_parameters",
    "thumbnail",
    "caption",
    "parse_mode",
    "caption_entities",
    "disable_content_type_detection",
    "show_caption_above_media",
    "has_spoiler",
    "duration",
    "width",
    "height",
    "cover",
    "start_timestamp",
    "supports_streaming",
    "performer",
    "title",
    "disable_notification",
    "protect_content",
    "allow_paid_broadcast",
    "message_effect_id",
    "suggested_post_parameters",
    "reply_parameters",
    "reply_markup",
];

/// The file fields each send takes its bytes in, in the order the page lists them: a live
/// photo is its video and the photo it shows.
fn file_fields(method: &str) -> &'static [&'static str] {
    match method {
        "sendPhoto" => &["photo"],
        "sendVideo" => &["video"],
        "sendAudio" => &["audio"],
        "sendVoice" => &["voice"],
        "sendLivePhoto" => &["live_photo", "photo"],
        "sendAnimation" => &["animation"],
        "sendVideoNote" => &["video_note"],
        _ => &["document"],
    }
}

/// The method whose recorded answer holds a file of `kind`, to fill in.
fn sender_of(kind: &str) -> &'static str {
    match kind {
        "photo" => "sendPhoto",
        "video" => "sendVideo",
        "audio" => "sendAudio",
        "voice" => "sendVoice",
        "live_photo" => "sendLivePhoto",
        "animation" => "sendAnimation",
        "video_note" => "sendVideoNote",
        _ => "sendDocument",
    }
}

/// Every kind of `Update`, the field its object is sent in, as the Bot API page lists them
/// (and `allowed_updates` takes them).
const UPDATE_KINDS: &[&str] = &[
    "message",
    "edited_message",
    "channel_post",
    "edited_channel_post",
    "business_connection",
    "business_message",
    "edited_business_message",
    "deleted_business_messages",
    "guest_message",
    "message_reaction",
    "message_reaction_count",
    "inline_query",
    "chosen_inline_result",
    "callback_query",
    "widget_query",
    "shared_widget_query",
    "shipping_query",
    "pre_checkout_query",
    "purchased_paid_media",
    "poll",
    "poll_answer",
    "my_chat_member",
    "chat_member",
    "chat_join_request",
    "chat_boost",
    "removed_chat_boost",
    "managed_bot",
    "subscription",
    "stopped_message_generation",
];

/// The kinds whose object is a `Message`.
const MESSAGE_KINDS: &[&str] = &[
    "message",
    "edited_message",
    "channel_post",
    "edited_channel_post",
    "business_message",
    "edited_business_message",
    "guest_message",
];

/// The kinds Telegram does not send unless `allowed_updates` lists them.
const NOT_BY_DEFAULT: &[&str] = &["chat_member", "message_reaction", "message_reaction_count"];

/// The `message` of every recorded update that is one, in order.
pub fn recorded_messages() -> Vec<Value> {
    let updates: Value = serde_json::from_str(UPDATES).expect("updates.json parses");
    updates["result"]
        .as_array()
        .expect("a result array")
        .iter()
        .filter(|u| u.get("message").is_some())
        .map(|u| u["message"].clone())
        .collect()
}

/// The object of the recorded update of `kind` (`callback_query`, `message_reaction`, …): what
/// `deliver_update` takes. A kind other than `message` has one fixture.
pub fn recorded_update(kind: &str) -> Value {
    let updates: Value = serde_json::from_str(UPDATES).expect("updates.json parses");
    updates["result"]
        .as_array()
        .expect("a result array")
        .iter()
        .find_map(|u| u.get(kind).cloned())
        .unwrap_or_else(|| panic!("no recorded update of kind `{kind}`"))
}

/// The recorded message of `id` in `chat`.
pub fn recorded(chat: i64, id: i64) -> Value {
    recorded_messages()
        .into_iter()
        .find(|m| m["chat"]["id"] == chat && m["message_id"] == id)
        .unwrap_or_else(|| panic!("no recorded message {id} in chat {chat}"))
}

/// The `Gift`s of the recorded `getAvailableGifts`, the catalogue the fake sends from.
pub fn recorded_gifts() -> Vec<Value> {
    let replies: Value = serde_json::from_str(REPLIES).expect("replies.json parses");
    replies["getAvailableGifts"]["result"]["gifts"]
        .as_array()
        .cloned()
        .expect("recorded gifts")
}

/// The 73 emoji a bot may react with.
pub fn reaction_emoji() -> Vec<String> {
    serde_json::from_str(REACTION_EMOJI).expect("reaction_emoji.json parses")
}

/// One file part of a request.
#[derive(Debug, Clone)]
pub struct SeenFile {
    pub field: String,
    pub filename: String,
    pub bytes: Vec<u8>,
}

/// One request as the fake saw it.
#[derive(Debug, Clone)]
pub struct Seen {
    /// The method, or `file` for a download.
    pub method: String,
    /// The parameters, by name: a JSON body's values as sent, a form's as strings.
    pub params: Map<String, Value>,
    /// The file parts of a multipart body.
    pub files: Vec<SeenFile>,
    /// Whether the path carried the bot's token.
    pub token_ok: bool,
    /// The body's `Content-Type`, up to its parameters.
    pub content_type: String,
    pub at: Instant,
}

/// A file Telegram holds: where it is downloaded from, and its bytes or, for one seeded too
/// big to fetch, only its size. `name` is the file name it was uploaded under, `""` for one
/// seeded.
#[derive(Debug, Clone)]
struct StoredFile {
    unique: String,
    path: String,
    size: u64,
    bytes: Vec<u8>,
    name: String,
}

/// The webhook a bot has set, as the fake holds it: what `setWebhook` took, the certificate
/// among it as an upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Webhook {
    pub url: String,
    /// The bytes of the uploaded `certificate`, if one came.
    pub certificate: Option<Vec<u8>>,
    pub ip_address: Option<String>,
    pub max_connections: Option<i64>,
    /// The `allowed_updates` as sent.
    pub allowed_updates: Option<Value>,
    pub secret_token: Option<String>,
}

/// A game message as `setGameScore` and `getGameHighScores` name it: one the bot sent, by its
/// chat and id, or an inline one by its `inline_message_id`, which the fake does not hold.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum GameMessage {
    Held(i64, i64),
    Inline(String),
}

/// A rate limit a test armed on a method.
#[derive(Debug, Clone, Copy)]
struct RateLimit {
    skip: u32,
    n: u32,
    retry_after: u64,
}

/// A query the fake issued: who sent it, the chat of the message it came from (a callback
/// query's), and the parameters of the answer once the bot gave it.
#[derive(Debug, Clone)]
struct Query {
    from: Option<i64>,
    chat: Option<i64>,
    answer: Option<Value>,
}

/// What the fake holds of a user in a chat: its status (`member`, `administrator`,
/// `restricted`, `left` or `kicked`, Telegram's words) and what the bot set on it.
#[derive(Debug, Clone, PartialEq)]
pub struct Member {
    pub status: String,
    /// The `until_date` a ban or a restriction came with.
    pub until_date: Option<i64>,
    /// The `permissions` a restriction came with.
    pub permissions: Option<Value>,
    /// The rights a promotion came with, as sent.
    pub rights: Option<Value>,
    pub custom_title: Option<String>,
    pub tag: Option<String>,
}

impl Default for Member {
    /// A plain member.
    fn default() -> Self {
        Self::with_status("member")
    }
}

impl Member {
    fn with_status(status: &str) -> Self {
        Self {
            status: status.to_string(),
            until_date: None,
            permissions: None,
            rights: None,
            custom_title: None,
            tag: None,
        }
    }
}

/// What the fake holds of a chat's own settings, as the bot set them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChatState {
    /// The title: the chat's own until `setChatTitle` changes it, `None` for a chat with none.
    pub title: Option<String>,
    pub description: Option<String>,
    /// The bytes of the photo `setChatPhoto` uploaded.
    pub photo: Option<Vec<u8>>,
    /// The file ids of that photo: the small one and its unique id, the big one and its.
    pub photo_files: Option<[String; 4]>,
    /// The name of the group sticker set.
    pub sticker_set: Option<String>,
}

/// A forum topic the fake holds.
#[derive(Debug, Clone, PartialEq)]
pub struct Topic {
    pub name: String,
    pub icon_color: i64,
    pub icon_custom_emoji_id: Option<String>,
    pub closed: bool,
    /// The messages pinned in it, in the order pinned.
    pub pinned: Vec<i64>,
}

/// A forum's General topic: held as it was made until the bot changes it.
#[derive(Debug, Clone, PartialEq)]
pub struct General {
    pub name: String,
    pub closed: bool,
    pub hidden: bool,
}

impl Default for General {
    fn default() -> Self {
        Self {
            name: GENERAL.to_string(),
            closed: false,
            hidden: false,
        }
    }
}

/// The profile photo the bot set: its kind, and the file it names, held under `file_id`.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfilePhoto {
    /// Whether it is an `InputProfilePhotoAnimated`, else a static one.
    pub animated: bool,
    pub file_id: String,
    pub bytes: Vec<u8>,
    /// The `main_frame_timestamp` of an animated photo, in seconds.
    pub main_frame_timestamp: Option<f64>,
}

/// A bot this bot manages: its token, and who may use it.
#[derive(Debug, Clone, PartialEq)]
pub struct ManagedBot {
    pub token: String,
    pub is_access_restricted: bool,
    /// The users the access settings add to the owner, as `User`s.
    pub added_users: Vec<Value>,
}

/// A verification the bot gave on behalf of its organization.
#[derive(Debug, Clone, PartialEq)]
pub struct Verification {
    pub custom_description: Option<String>,
    /// The `custom_description_parse_mode` as sent.
    pub parse_mode: Option<String>,
    /// The `custom_description_entities` as sent.
    pub entities: Option<Value>,
}

/// Who the bot has verified, users and chats by id.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Verified {
    pub users: HashMap<i64, Verification>,
    pub chats: HashMap<i64, Verification>,
}

/// A sticker of a set the bot holds: the file it is, its format (`static`, `animated` or
/// `video`) and what `InputSticker` and the edit methods set on it.
#[derive(Debug, Clone, PartialEq)]
pub struct SetSticker {
    pub file_id: String,
    pub format: String,
    pub emoji_list: Vec<String>,
    pub keywords: Vec<String>,
    /// The `MaskPosition` as sent, `point` in Telegram's word.
    pub mask_position: Option<Value>,
}

/// A sticker set the bot created: who owns it, its title, its kind (`regular`, `mask` or
/// `custom_emoji`), whether its stickers are repainted to the text color, the file id of its
/// thumbnail if the bot set one, and its stickers in order.
#[derive(Debug, Clone, PartialEq)]
pub struct StickerSet {
    pub owner: i64,
    pub title: String,
    pub sticker_type: String,
    pub needs_repainting: bool,
    pub thumbnail: Option<String>,
    pub stickers: Vec<SetSticker>,
}

/// A payment in Telegram Stars the bot received: who paid, how much, whether it is a subscription
/// (and then whether the bot canceled its extension), and whether it was refunded.
#[derive(Debug, Clone, PartialEq)]
pub struct StarPayment {
    pub user: i64,
    pub amount: i64,
    pub subscription: bool,
    pub is_canceled: bool,
    pub refunded: bool,
}

/// The content of a story: the file of its `InputStoryContent`.
#[derive(Debug, Clone, PartialEq)]
pub struct StoryContent {
    /// Whether it is a `photo` or a `video`.
    pub kind: String,
    /// The file id it is held under, and its bytes (none for a URL).
    pub file_id: String,
    pub bytes: Vec<u8>,
}

/// A story of a business account: the `Story` the Bot API answered, the content it holds and what
/// it was posted with.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountStory {
    /// The minted id of the story, the `id` of its `Story`.
    pub id: i64,
    /// The `Story` as answered: the account's private chat, and the id.
    pub story: Value,
    pub content: StoryContent,
    pub caption: Option<String>,
    /// The `parse_mode` as sent.
    pub parse_mode: Option<String>,
    /// The `caption_entities` as sent.
    pub entities: Option<Value>,
    /// The `areas` as sent.
    pub areas: Option<Value>,
    pub active_period: i64,
    pub post_to_chat_page: bool,
    pub protect_content: bool,
}

/// A business account the bot acts for, held under its connection.
#[derive(Debug, Clone, PartialEq)]
pub struct BusinessAccount {
    /// The `BusinessConnection`, its `rights` the ones granted to the bot.
    pub connection: Value,
    pub first_name: String,
    pub last_name: Option<String>,
    pub username: Option<String>,
    pub bio: Option<String>,
    /// The main profile photo, and the public one that is shown whatever the privacy settings.
    pub main_photo: Option<ProfilePhoto>,
    pub public_photo: Option<ProfilePhoto>,
    pub show_gift_button: bool,
    /// The `AcceptedGiftTypes` as sent, once set.
    pub accepted_gift_types: Option<Value>,
    /// The Stars the account owns.
    pub stars: i64,
    /// The `OwnedGift`s, oldest first.
    pub gifts: Vec<Value>,
    /// The messages marked read, as (chat, message id).
    pub read: Vec<(i64, i64)>,
    /// The stories the bot posted, oldest first.
    pub stories: Vec<AccountStory>,
}

impl BusinessAccount {
    /// Whether the connection grants the bot the business bot right `right`.
    fn grants(&self, right: &str) -> bool {
        self.connection["rights"][right] == true
    }

    /// The private chat of the account's user, which its stories are of.
    fn chat(&self) -> i64 {
        self.connection["user_chat_id"].as_i64().unwrap_or_default()
    }
}

/// A join request query the fake issued: whose request it is, the answer once the bot gave it
/// (the parameters of `answerChatJoinRequestQuery`), and the Mini App shown for it.
#[derive(Debug, Clone)]
struct JoinQuery {
    chat: i64,
    user: i64,
    answer: Option<Value>,
    web_app: Option<String>,
}

#[derive(Default)]
struct Store {
    /// What the bot set on a user of a chat, by chat and user: one not held is a plain member.
    members: HashMap<(i64, i64), Member>,
    /// The sender chats banned from a chat, by chat and sender chat.
    banned_senders: HashSet<(i64, i64)>,
    /// The default permissions the bot set on a chat.
    permissions: HashMap<i64, Value>,
    /// The invite links of a chat as `ChatInviteLink`s, oldest first, the primary among them.
    links: HashMap<i64, Vec<Value>>,
    /// The join requests pending, by chat and user: the `ChatJoinRequest` delivered.
    join_requests: HashMap<(i64, i64), Value>,
    /// The join request queries the fake issued, by id.
    join_queries: HashMap<String, JoinQuery>,
    /// What the bot set on a chat's title, description, photo and sticker set.
    settings: HashMap<i64, ChatState>,
    /// The messages pinned in a chat outside its topics, in the order pinned: the General
    /// topic's.
    pins: HashMap<i64, Vec<i64>>,
    /// The forum topics of a chat, by chat and `message_thread_id`.
    topics: HashMap<(i64, i64), Topic>,
    /// The General topic of a chat, once the bot changed it.
    generals: HashMap<i64, General>,
    /// The boosts a user added to a chat, by chat and user, as `ChatBoost`s.
    boosts: HashMap<(i64, i64), Vec<Value>>,
    /// The messages in the personal chat of a user, oldest first.
    personal: HashMap<i64, Vec<Value>>,
    /// The bot's own settings `setMySettings` changed, by parameter name, as typed values.
    bot_settings: Map<String, Value>,
    /// The commands of the bot, by scope (see `scope_key`) and language code.
    commands: HashMap<(String, String), Vec<Value>>,
    /// The name, description and short description of the bot, by the field the answer holds
    /// them in and the language code (`""` for the default).
    texts: HashMap<(&'static str, String), String>,
    /// The profile photo the bot set.
    profile_photo: Option<ProfilePhoto>,
    /// The menu button of a private chat, or the default one under `None`.
    menu_buttons: HashMap<Option<i64>, Value>,
    /// The default administrator rights, for groups (`false`) and for channels (`true`).
    admin_rights: HashMap<bool, Value>,
    /// The bots this bot manages, by user id.
    managed: HashMap<i64, ManagedBot>,
    /// Who the bot verified.
    verified: Verified,
    /// Every chat the bot is in, as its `Chat` object.
    chats: HashMap<i64, Value>,
    /// Every message the bot knows, by chat and id.
    messages: HashMap<(i64, i64), Value>,
    /// Every user the bot has met, as its `User` object, by id.
    users: HashMap<i64, Value>,
    /// The profile photos of a user, newest first: each a list of sizes.
    profile_photos: HashMap<i64, Vec<Value>>,
    /// The profile audios of a user, newest first.
    profile_audios: HashMap<i64, Vec<Value>>,
    /// The emoji status the bot set on a user, as the parameters it came with.
    statuses: HashMap<i64, Value>,
    /// The shared widgets the bot created, by their id.
    widgets: HashMap<String, Value>,
    /// The drafts the bot streamed, by chat and draft id: the parameters of the last call.
    drafts: HashMap<(i64, i64), Value>,
    /// The `InputRichMessage` each rich message the bot sent was made from, by chat, receiver
    /// (0 for a message of the chat) and message id (an ephemeral message's own id).
    rich_inputs: HashMap<(i64, i64, i64), Value>,
    /// The Telegram Passport errors the bot set on a user, as `PassportElementError`s.
    passport_errors: HashMap<i64, Vec<Value>>,
    /// The games a test seeded, by short name: each a `Game`.
    games: HashMap<String, Value>,
    /// The scores of a game message, by user.
    game_scores: HashMap<GameMessage, HashMap<i64, i64>>,
    /// The ephemeral messages the bot sent, by chat, receiver and ephemeral message id.
    ephemeral: HashMap<(i64, i64, i64), Value>,
    /// The callback queries the fake issued, by id.
    callbacks: HashMap<String, Query>,
    /// The widget queries the fake issued, by id.
    widget_queries: HashMap<String, Query>,
    /// The guest queries the fake issued, by id.
    guest_queries: HashMap<String, Query>,
    /// The inline queries the fake issued, by id.
    inline_queries: HashMap<String, Query>,
    /// The web app queries a test seeded, by id.
    web_app_queries: HashMap<String, Query>,
    /// The sticker sets the bot created, by name.
    sticker_sets: HashMap<String, StickerSet>,
    /// The inline messages `savePreparedInlineMessage` stored, by id: the parameters it came with.
    prepared_messages: HashMap<String, Value>,
    /// The keyboard buttons `savePreparedKeyboardButton` stored, by id: the parameters it came
    /// with.
    prepared_buttons: HashMap<String, Value>,
    /// The invoice links `createInvoiceLink` minted, by link: the parameters it came with.
    invoice_links: HashMap<String, Value>,
    /// The shipping queries the fake issued, by id.
    shipping_queries: HashMap<String, Query>,
    /// The pre-checkout queries the fake issued, by id.
    pre_checkout_queries: HashMap<String, Query>,
    /// The bot's balance in Telegram Stars.
    stars: i64,
    /// The bot's Star transactions as `StarTransaction`s, oldest first.
    star_transactions: Vec<Value>,
    /// The payments the bot received in Stars, by `telegram_payment_charge_id`.
    star_payments: HashMap<String, StarPayment>,
    /// The `OwnedGift`s of a user or a chat, by its id, oldest first.
    gifts: HashMap<i64, Vec<Value>>,
    /// The business accounts, by `business_connection_id`.
    business: HashMap<String, BusinessAccount>,
    /// The unique gifts, by their unique name.
    unique_gifts: HashMap<String, Value>,
    /// The Telegram Premium subscriptions the bot gifted: the parameters each came with.
    premium_gifts: Vec<Value>,
    /// The pending updates, oldest first: the update's id, its kind (the `Update` field it is
    /// sent in) and its object.
    pending: Vec<(i64, String, Value)>,
    next_update: i64,
    /// The `allowed_updates` of every `getUpdates`, in order.
    asked_updates: Vec<Vec<String>>,
    /// The highest offset a `getUpdates` has asked with.
    confirmed: i64,
    files: HashMap<String, StoredFile>,
    minted: u64,
    reactions: HashMap<(i64, i64), Vec<String>>,
    /// Whether the reaction on a message was set big.
    big: HashMap<(i64, i64), bool>,
    /// The webhook the bot has set, while it has one: `getUpdates` is refused meanwhile.
    webhook: Option<Webhook>,
    seen: Vec<Seen>,
    dropped: usize,
    invalid: Vec<String>,
    /// After `skip` more calls of a method go through, its next `n` answer 429, asking for
    /// `retry_after` seconds.
    rate_limits: HashMap<String, RateLimit>,
    /// A method answering a recorded refusal, by its `errors.json` name.
    faults: HashMap<String, String>,
    down: bool,
    replies: Value,
    errors: Value,
    emoji: Vec<String>,
}

fn lock(store: &Mutex<Store>) -> MutexGuard<'_, Store> {
    store
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Now, in Unix seconds.
fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// How many UTF-16 code units `s` takes, the unit Telegram counts its caps in.
pub fn utf16_len(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

/// A Telegram answer: its status, and its body.
type Answer = (u16, Value);

/// What a method comes to before it is answered: its result, or the answer refusing it.
type Outcome = Result<Value, Answer>;

impl Store {
    /// The recorded refusal of `name`, as Telegram answers it.
    fn refusal(&self, name: &str) -> Answer {
        let body = self.errors[name].clone();
        assert!(body.is_object(), "no refusal `{name}` in errors.json");
        let code = body["error_code"].as_u64().unwrap_or(400) as u16;
        (code, body)
    }

    /// The recorded refusal of `name`, for a request the plugin must never send: recorded as
    /// invalid, with `why`.
    fn invalid(&mut self, method: &str, name: &str, why: &str) -> Answer {
        self.invalid.push(format!("{method}: {why}"));
        self.refusal(name)
    }

    /// The 400 a request not shaped as the Bot API documents gets, recorded as invalid.
    fn malformed(&mut self, method: &str, why: &str) -> Answer {
        self.invalid.push(format!("{method}: {why}"));
        (
            400,
            json!({"ok": false, "error_code": 400, "description": format!("Bad Request: {why}")}),
        )
    }

    /// `replies.json`'s result for `method`, to fill in.
    fn template(&self, method: &str) -> Value {
        self.replies[method]["result"].clone()
    }

    fn register_chat(&mut self, chat: &Value) {
        if let Some(id) = chat["id"].as_i64() {
            self.chats.entry(id).or_insert_with(|| chat.clone());
        }
    }

    /// Meet the user of `object`'s `from` or `user`, and of the message it replies to.
    fn register_users(&mut self, object: &Value) {
        for user in [
            &object["from"],
            &object["user"],
            &object["reply_to_message"]["from"],
        ] {
            if let Some(id) = user["id"].as_i64() {
                self.users.entry(id).or_insert_with(|| user.clone());
            }
        }
    }

    /// The user `value` names, one the bot has met, or the refusal for one it has not.
    fn user(&self, value: Option<&Value>) -> Result<i64, Answer> {
        match value.and_then(int).filter(|id| self.users.contains_key(id)) {
            Some(id) => Ok(id),
            None => Err(self.refusal("user_not_found")),
        }
    }

    /// The user `id`, met as a plain user if the bot has not met them.
    fn know_user(&mut self, id: i64) -> Value {
        self.users
            .entry(id)
            .or_insert_with(
                || json!({"id": id, "is_bot": false, "first_name": format!("User {id}")}),
            )
            .clone()
    }

    /// Hold the business account of `user` under the connection `id`: the user and their private
    /// chat become known, the bot is granted `rights` and the account owns `stars`. A connection
    /// held already is changed as its user may change it, and keeps what the account holds.
    /// Returns the `BusinessConnection`.
    fn connect(&mut self, id: &str, user: i64, rights: &[&str], stars: i64) -> Value {
        if let Some(right) = rights.iter().find(|r| !BUSINESS_RIGHTS.contains(r)) {
            panic!("`{right}` is no business bot right");
        }
        let who = self.know_user(user);
        let mut chat = json!({"id": user, "type": "private"});
        for field in ["first_name", "last_name", "username"] {
            if let Some(value) = who.get(field) {
                chat[field] = value.clone();
            }
        }
        self.register_chat(&chat);
        let granted: Map<String, Value> = rights
            .iter()
            .map(|right| ((*right).to_string(), json!(true)))
            .collect();
        let mut connection = self.template("getBusinessConnection");
        connection["id"] = json!(id);
        connection["user"] = who.clone();
        connection["user_chat_id"] = json!(user);
        connection["date"] = json!(now_secs());
        connection["rights"] = Value::Object(granted);
        connection["is_enabled"] = json!(true);
        if let Some(account) = self.business.get_mut(id) {
            account.connection = connection.clone();
            account.stars = stars;
            return connection;
        }
        let text_of = |field: &str| who.get(field).and_then(Value::as_str).map(str::to_string);
        self.business.insert(
            id.to_string(),
            BusinessAccount {
                connection: connection.clone(),
                first_name: text_of("first_name").unwrap_or_default(),
                last_name: text_of("last_name"),
                username: text_of("username"),
                bio: None,
                main_photo: None,
                public_photo: None,
                show_gift_button: false,
                accepted_gift_types: None,
                stars,
                gifts: Vec::new(),
                read: Vec::new(),
                stories: Vec::new(),
            },
        );
        connection
    }

    /// The scores of the game message `game`, best first, ties by user id: each a user and their
    /// score.
    fn ranking(&self, game: &GameMessage) -> Vec<(i64, i64)> {
        let mut ranked: Vec<(i64, i64)> = self
            .game_scores
            .get(game)
            .map(|scores| scores.iter().map(|(user, score)| (*user, *score)).collect())
            .unwrap_or_default();
        ranked.sort_by_key(|(user, score)| (std::cmp::Reverse(*score), *user));
        ranked
    }

    /// The next message id in `chat`, one past the highest it holds.
    fn next_message_id(&self, chat: i64) -> i64 {
        self.messages
            .keys()
            .filter(|(c, _)| *c == chat)
            .map(|(_, id)| *id)
            .max()
            .unwrap_or(0)
            + 1
    }

    /// A fresh file id, prefixed as Telegram prefixes a kind's.
    fn mint_file(&mut self, kind: &str) -> (String, String) {
        self.minted += 1;
        let prefix = match kind {
            "photo" => "AgACAgQAAxkDAAI",
            "video" => "BAACAgQAAxkDAAI",
            "audio" => "CQACAgQAAxkDAAI",
            "voice" => "AwACAgQAAxkDAAI",
            "live_photo" => "BAACAgQAAxkDAAI",
            "animation" => "CgACAgQAAxkDAAI",
            "video_note" => "DQACAgQAAxkDAAI",
            "sticker" => "CAACAgIAAxkBAAI",
            _ => "BQACAgQAAxkDAAI",
        };
        (
            format!("{prefix}{:06}Fake", self.minted),
            format!("AgAD{:06}", self.minted),
        )
    }

    /// The chat `chat_id` names: an id the bot is in, or the `@username` of one.
    fn chat(&self, value: &Value) -> Result<i64, Answer> {
        let found = match int(value) {
            Some(id) => self.chats.contains_key(&id).then_some(id),
            None => value.as_str().and_then(|name| {
                let name = name.strip_prefix('@')?;
                self.chats
                    .iter()
                    .find(|(_, c)| c["username"] == name)
                    .map(|(id, _)| *id)
            }),
        };
        found.ok_or_else(|| self.refusal("chat_not_found"))
    }

    /// The topic of `chat` that `value`, a `message_thread_id`, names, or the refusal for one the
    /// chat does not hold.
    fn thread(&self, chat: i64, value: Option<&Value>) -> Result<i64, Answer> {
        match value
            .and_then(int)
            .filter(|thread| self.topics.contains_key(&(chat, *thread)))
        {
            Some(thread) => Ok(thread),
            None => Err(self.refusal("topic_id_invalid")),
        }
    }

    /// The topic the held message `id` of `chat` is in, if it is in one the chat holds.
    fn topic_of(&self, chat: i64, id: i64) -> Option<i64> {
        let thread = self.messages.get(&(chat, id))?["message_thread_id"].as_i64()?;
        self.topics.contains_key(&(chat, thread)).then_some(thread)
    }

    /// The list of pins of the topic `thread` of `chat`, or of the chat outside its topics.
    fn pin_list(&mut self, chat: i64, thread: Option<i64>) -> &mut Vec<i64> {
        match thread {
            Some(t) if self.topics.contains_key(&(chat, t)) => {
                &mut self
                    .topics
                    .get_mut(&(chat, t))
                    .expect("a held topic")
                    .pinned
            }
            _ => self.pins.entry(chat).or_default(),
        }
    }
}

/// An integer parameter: a JSON number, or a form's digits.
fn int(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

/// A parameter that is a JSON object or array: as sent in a JSON body, or JSON-serialized in a
/// form, as the Bot API takes one.
fn structured(value: &Value) -> Value {
    match value {
        Value::String(s) => serde_json::from_str(s).unwrap_or(Value::Null),
        other => other.clone(),
    }
}

/// A string parameter.
fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_string)
}

/// The fake.
pub struct FakeTelegram {
    base: String,
    store: Arc<Mutex<Store>>,
}

impl FakeTelegram {
    /// A fake that knows the recorded chats and holds no update, listening on `127.0.0.1:0`.
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let base = format!("http://{}", listener.local_addr().expect("local addr"));
        let store = Arc::new(Mutex::new(Store {
            next_update: 870_000_001,
            replies: serde_json::from_str(REPLIES).expect("replies.json parses"),
            errors: serde_json::from_str(ERRORS).expect("errors.json parses"),
            emoji: reaction_emoji(),
            ..Store::default()
        }));
        {
            let mut s = lock(&store);
            for m in recorded_messages() {
                s.register_chat(&m["chat"]);
                s.register_users(&m);
            }
        }
        let shared = Arc::clone(&store);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let store = Arc::clone(&shared);
                thread::spawn(move || serve(stream, &store));
            }
        });
        Self { base, store }
    }

    /// The API root, as a service's `base_url` writes it.
    pub fn base_url(&self) -> &str {
        &self.base
    }

    /// A message to the bot, pending as an update until a `getUpdates` confirms it. Its chat,
    /// and the message it replies to, become known. Returns the update's id.
    pub fn deliver(&self, message: Value) -> i64 {
        self.deliver_update("message", message)
    }

    /// An update of `kind` (the `Update` field it is sent in: `message`, `callback_query`, …)
    /// holding `object`, pending until a `getUpdates` confirms it. The chat the object has
    /// (a callback query's is its message's) becomes known, and a message of a kind that is
    /// one, with the message it replies to. Returns the update's id.
    pub fn deliver_update(&self, kind: &str, object: Value) -> i64 {
        assert!(
            UPDATE_KINDS.contains(&kind),
            "`{kind}` is no kind of Update"
        );
        let mut s = lock(&self.store);
        let chat = match object.get("chat") {
            Some(chat) => Some(chat.clone()),
            None => object.get("message").and_then(|m| m.get("chat")).cloned(),
        };
        if let Some(chat) = &chat {
            s.register_chat(chat);
        }
        s.register_users(&object);
        if MESSAGE_KINDS.contains(&kind) {
            let chat = object["chat"]["id"].as_i64().expect("a chat id");
            if let Some(replied) = object.get("reply_to_message") {
                if let Some(id) = replied["message_id"].as_i64() {
                    s.messages.insert((chat, id), replied.clone());
                }
            }
            let id = object["message_id"].as_i64().expect("a message id");
            s.messages.insert((chat, id), object.clone());
        }
        // A query is answered by the id Telegram issued it.
        let query = Query {
            from: object["from"]["id"].as_i64(),
            chat: object["message"]["chat"]["id"].as_i64(),
            answer: None,
        };
        match kind {
            "callback_query" => {
                if let Some(id) = object["id"].as_str() {
                    s.callbacks.insert(id.to_string(), query);
                }
            }
            "widget_query" | "shared_widget_query" => {
                if let Some(id) = object["id"].as_str() {
                    s.widget_queries.insert(id.to_string(), query);
                }
            }
            "guest_message" => {
                if let Some(id) = object["guest_query_id"].as_str().filter(|i| !i.is_empty()) {
                    s.guest_queries.insert(id.to_string(), query);
                }
            }
            "inline_query" => {
                if let Some(id) = object["id"].as_str().filter(|i| !i.is_empty()) {
                    s.inline_queries.insert(id.to_string(), query);
                }
            }
            "shipping_query" => {
                if let Some(id) = object["id"].as_str().filter(|i| !i.is_empty()) {
                    s.shipping_queries.insert(id.to_string(), query);
                }
            }
            "pre_checkout_query" => {
                if let Some(id) = object["id"].as_str().filter(|i| !i.is_empty()) {
                    s.pre_checkout_queries.insert(id.to_string(), query);
                }
            }
            "chat_join_request" => {
                let chat = object["chat"]["id"].as_i64();
                if let (Some(chat), Some(user)) = (chat, object["from"]["id"].as_i64()) {
                    s.join_requests.insert((chat, user), object.clone());
                    if let Some(id) = object["query_id"].as_str().filter(|i| !i.is_empty()) {
                        let query = JoinQuery {
                            chat,
                            user,
                            answer: None,
                            web_app: None,
                        };
                        s.join_queries.insert(id.to_string(), query);
                    }
                }
            }
            _ => {}
        }
        let update = s.next_update;
        s.next_update += 1;
        s.pending.push((update, kind.to_string(), object));
        update
    }

    /// The `allowed_updates` of every `getUpdates`, in order: the kinds it asked for, in
    /// Telegram's words.
    pub fn asked_updates(&self) -> Vec<Vec<String>> {
        lock(&self.store).asked_updates.clone()
    }

    /// Hold `bytes` as the file of `file_id`, downloadable once `getFile` names its path.
    pub fn seed_file(&self, file_id: &str, bytes: &[u8]) {
        let mut s = lock(&self.store);
        s.minted += 1;
        let n = s.minted;
        s.files.insert(
            file_id.to_string(),
            StoredFile {
                unique: format!("AgAD{n:06}"),
                path: format!("documents/file_{n}.bin"),
                size: bytes.len() as u64,
                bytes: bytes.to_vec(),
                name: String::new(),
            },
        );
    }

    /// Hold `bytes` as the newest profile photo of `user`, who becomes known, under `file_id`
    /// for its largest size and `<file_id>_s` for its small one.
    pub fn seed_profile_photo(&self, user: i64, file_id: &str, bytes: &[u8]) {
        let mut s = lock(&self.store);
        s.users.entry(user).or_insert_with(
            || json!({"id": user, "is_bot": false, "first_name": format!("User {user}")}),
        );
        let (small, unique) = (format!("{file_id}_s"), format!("AQADp{user}"));
        for id in [small.clone(), file_id.to_string()] {
            s.minted += 1;
            let n = s.minted;
            s.files.insert(
                id,
                StoredFile {
                    unique: unique.clone(),
                    path: format!("profile_photos/file_{n}.jpg"),
                    size: bytes.len() as u64,
                    bytes: bytes.to_vec(),
                    name: String::new(),
                },
            );
        }
        let sizes = json!([
            {"file_id": small, "file_unique_id": unique, "file_size": bytes.len(),
             "width": 160, "height": 160},
            {"file_id": file_id, "file_unique_id": unique, "file_size": bytes.len(),
             "width": 640, "height": 640},
        ]);
        s.profile_photos.entry(user).or_default().insert(0, sizes);
    }

    /// Hold `bytes` as the newest profile audio of `user`, who becomes known, under `file_id`.
    pub fn seed_profile_audio(&self, user: i64, file_id: &str, bytes: &[u8]) {
        let mut s = lock(&self.store);
        s.users.entry(user).or_insert_with(
            || json!({"id": user, "is_bot": false, "first_name": format!("User {user}")}),
        );
        s.minted += 1;
        let n = s.minted;
        s.files.insert(
            file_id.to_string(),
            StoredFile {
                unique: format!("AgADa{n:06}"),
                path: format!("music/file_{n}.mp3"),
                size: bytes.len() as u64,
                bytes: bytes.to_vec(),
                name: String::new(),
            },
        );
        let audio = json!({"file_id": file_id, "file_unique_id": format!("AgADa{n:06}"),
                           "duration": 30, "title": "hello", "performer": "Anna",
                           "mime_type": "audio/mpeg", "file_size": bytes.len()});
        s.profile_audios.entry(user).or_default().insert(0, audio);
    }

    /// The draft of `draft_id` in `chat`, as the parameters of the last `sendMessageDraft`.
    pub fn draft(&self, chat: i64, draft_id: i64) -> Option<Value> {
        lock(&self.store).drafts.get(&(chat, draft_id)).cloned()
    }

    /// The `InputRichMessage` the rich message of `id` in `chat` was sent from, as the parameters
    /// held it (`rich_message` read as JSON).
    pub fn rich_input(&self, chat: i64, id: i64) -> Option<Value> {
        lock(&self.store).rich_inputs.get(&(chat, 0, id)).cloned()
    }

    /// The `InputRichMessage` the ephemeral rich message `id` of `chat`, sent to `receiver`, was
    /// sent from.
    pub fn ephemeral_rich_input(&self, chat: i64, receiver: i64, id: i64) -> Option<Value> {
        lock(&self.store)
            .rich_inputs
            .get(&(chat, receiver, id))
            .cloned()
    }

    /// The Passport errors the bot set on `user`, as the last `setPassportDataErrors` gave them
    /// (each a `PassportElementError` read as JSON); empty if it set none.
    pub fn passport_errors(&self, user: i64) -> Vec<Value> {
        lock(&self.store)
            .passport_errors
            .get(&user)
            .cloned()
            .unwrap_or_default()
    }

    /// A game of `short_name`, which `sendGame` sends as the recorded game message.
    pub fn seed_game(&self, short_name: &str) {
        let mut s = lock(&self.store);
        let game = s.template("sendGame")["game"].clone();
        s.games.insert(short_name.to_string(), game);
    }

    /// The scores of the game message `game`, best first (ties by user id): each a user and their
    /// score.
    pub fn game_scores(&self, game: &GameMessage) -> Vec<(i64, i64)> {
        lock(&self.store).ranking(game)
    }

    /// Give `user`, who becomes known, the score `score` in the game message `game`, as another
    /// player's.
    pub fn seed_game_score(&self, game: &GameMessage, user: i64, score: i64) {
        let mut s = lock(&self.store);
        s.know_user(user);
        s.game_scores
            .entry(game.clone())
            .or_default()
            .insert(user, score);
    }

    /// The emoji status the bot set on `user`, as the parameters of the last
    /// `setUserEmojiStatus`.
    pub fn emoji_status(&self, user: i64) -> Option<Value> {
        lock(&self.store).statuses.get(&user).cloned()
    }

    /// Hold a file of `file_id` over the 20 MB a bot may fetch.
    pub fn seed_big_file(&self, file_id: &str) {
        let mut s = lock(&self.store);
        s.files.insert(
            file_id.to_string(),
            StoredFile {
                unique: "AgADbig".into(),
                path: "videos/file_big.mp4".into(),
                size: FETCH_CAP + 1,
                bytes: Vec::new(),
                name: String::new(),
            },
        );
    }

    /// Every request, in order.
    pub fn seen(&self) -> Vec<Seen> {
        lock(&self.store).seen.clone()
    }

    /// The requests of `method`, in order.
    pub fn calls(&self, method: &str) -> Vec<Seen> {
        self.seen()
            .into_iter()
            .filter(|s| s.method == method)
            .collect()
    }

    /// The methods asked for, in order.
    pub fn methods(&self) -> Vec<String> {
        self.seen().into_iter().map(|s| s.method).collect()
    }

    /// The highest offset a `getUpdates` has asked with: every update below it is confirmed.
    pub fn confirmed(&self) -> i64 {
        lock(&self.store).confirmed
    }

    /// The ids of the updates not yet confirmed.
    pub fn pending(&self) -> Vec<i64> {
        lock(&self.store)
            .pending
            .iter()
            .map(|(id, _, _)| *id)
            .collect()
    }

    /// The message of `id` in `chat`, as the fake holds it now.
    pub fn message(&self, chat: i64, id: i64) -> Option<Value> {
        lock(&self.store).messages.get(&(chat, id)).cloned()
    }

    /// The bot's reaction on the message of `id` in `chat`.
    pub fn reaction(&self, chat: i64, id: i64) -> Vec<String> {
        lock(&self.store)
            .reactions
            .get(&(chat, id))
            .cloned()
            .unwrap_or_default()
    }

    /// Whether the bot's reaction on the message of `id` in `chat` was set big.
    pub fn reaction_is_big(&self, chat: i64, id: i64) -> bool {
        lock(&self.store)
            .big
            .get(&(chat, id))
            .copied()
            .unwrap_or(false)
    }

    /// `from` presses the button of the held message `message_id` in `chat` whose
    /// `callback_data` is `callback_data`: a `callback_query` update is delivered, with a
    /// minted id, that message and the data. Returns the query's id. Panics if the message is
    /// not held or its inline keyboard has no such button.
    pub fn press(&self, chat: i64, message_id: i64, from: i64, callback_data: &str) -> String {
        let (message, user, id) = {
            let mut s = lock(&self.store);
            let message = s
                .messages
                .get(&(chat, message_id))
                .cloned()
                .unwrap_or_else(|| panic!("no message {message_id} in chat {chat}"));
            let pressed = message["reply_markup"]["inline_keyboard"]
                .as_array()
                .is_some_and(|rows| {
                    rows.iter()
                        .filter_map(Value::as_array)
                        .flatten()
                        .any(|button| button["callback_data"] == callback_data)
                });
            assert!(
                pressed,
                "message {message_id} in chat {chat} has no button with the callback_data \
                 `{callback_data}`: {}",
                message["reply_markup"]
            );
            let user = s.users.get(&from).cloned().unwrap_or_else(
                || json!({"id": from, "is_bot": false, "first_name": format!("User {from}")}),
            );
            s.minted += 1;
            let id = format!("{}", 4_382_918_347_561_000_000_u64 + s.minted);
            (message, user, id)
        };
        self.deliver_update(
            "callback_query",
            json!({
                "id": id,
                "from": user,
                "message": message,
                "chat_instance": "-5834012345678901234",
                "data": callback_data,
            }),
        );
        id
    }

    /// The answer the bot gave the callback query `id`, as the parameters of its
    /// `answerCallbackQuery`; `None` while it is unanswered or if the fake issued no such id.
    pub fn callback_answer(&self, id: &str) -> Option<Value> {
        lock(&self.store)
            .callbacks
            .get(id)
            .and_then(|q| q.answer.clone())
    }

    /// The answer the bot gave the widget query `id`, as the parameters of its
    /// `answerWidgetQuery`.
    pub fn widget_answer(&self, id: &str) -> Option<Value> {
        lock(&self.store)
            .widget_queries
            .get(id)
            .and_then(|q| q.answer.clone())
    }

    /// The answer the bot gave the guest query `id`, as the parameters of its
    /// `answerGuestQuery`.
    pub fn guest_answer(&self, id: &str) -> Option<Value> {
        lock(&self.store)
            .guest_queries
            .get(id)
            .and_then(|q| q.answer.clone())
    }

    /// The answer the bot gave the inline query `id`, as the parameters of its
    /// `answerInlineQuery` with `results` and `button` read as JSON; `None` while it is
    /// unanswered or if the fake issued no such id.
    pub fn inline_answer(&self, id: &str) -> Option<Value> {
        lock(&self.store)
            .inline_queries
            .get(id)
            .and_then(|q| q.answer.clone())
    }

    /// A web app query of `id`, opened by the user `from` (who becomes known), which the bot
    /// has not answered.
    pub fn seed_web_app_query(&self, id: &str, from: i64) {
        let mut s = lock(&self.store);
        s.users.entry(from).or_insert_with(
            || json!({"id": from, "is_bot": false, "first_name": format!("User {from}")}),
        );
        s.web_app_queries.insert(
            id.to_string(),
            Query {
                from: Some(from),
                chat: None,
                answer: None,
            },
        );
    }

    /// The answer the bot gave the web app query `id`, as the parameters of its
    /// `answerWebAppQuery` with `result` read as JSON.
    pub fn web_app_answer(&self, id: &str) -> Option<Value> {
        lock(&self.store)
            .web_app_queries
            .get(id)
            .and_then(|q| q.answer.clone())
    }

    /// The sticker set `name` as the bot made it and changed it, until it is deleted.
    pub fn sticker_set(&self, name: &str) -> Option<StickerSet> {
        lock(&self.store).sticker_sets.get(name).cloned()
    }

    /// The inline message `savePreparedInlineMessage` stored under `id`, as the parameters it
    /// came with and `result` read as JSON.
    pub fn prepared_message(&self, id: &str) -> Option<Value> {
        lock(&self.store).prepared_messages.get(id).cloned()
    }

    /// The keyboard button `savePreparedKeyboardButton` stored under `id`, as the parameters it
    /// came with and `button` read as JSON.
    pub fn prepared_button(&self, id: &str) -> Option<Value> {
        lock(&self.store).prepared_buttons.get(id).cloned()
    }

    /// The parameters the invoice link `link` was created with, `prices` and
    /// `suggested_tip_amounts` read as JSON; `None` for a link the fake did not mint.
    pub fn invoice_link(&self, link: &str) -> Option<Value> {
        lock(&self.store).invoice_links.get(link).cloned()
    }

    /// The answer the bot gave the shipping query `id`, as the parameters of its
    /// `answerShippingQuery` with `shipping_options` read as JSON; `None` while it is unanswered
    /// or if the fake issued no such id.
    pub fn shipping_answer(&self, id: &str) -> Option<Value> {
        lock(&self.store)
            .shipping_queries
            .get(id)
            .and_then(|q| q.answer.clone())
    }

    /// The answer the bot gave the pre-checkout query `id`, as the parameters of its
    /// `answerPreCheckoutQuery`.
    pub fn pre_checkout_answer(&self, id: &str) -> Option<Value> {
        lock(&self.store)
            .pre_checkout_queries
            .get(id)
            .and_then(|q| q.answer.clone())
    }

    /// The bot received a payment in Stars of `amount` from `user` (who becomes known), under the
    /// charge `charge_id`: the bot's balance grows by it and a transaction of it is held. With
    /// `subscription`, the payment is the first of a subscription of 30 days.
    pub fn seed_star_payment(&self, user: i64, charge_id: &str, amount: i64, subscription: bool) {
        let mut s = lock(&self.store);
        let who = s
            .users
            .entry(user)
            .or_insert_with(
                || json!({"id": user, "is_bot": false, "first_name": format!("User {user}")}),
            )
            .clone();
        let mut source = json!({"type": "user", "transaction_type": "invoice_payment",
                                "user": who, "invoice_payload": "seeded"});
        if subscription {
            source["subscription_period"] = json!(SUBSCRIPTION_PERIOD);
        }
        s.stars += amount;
        s.star_transactions
            .push(json!({"id": charge_id, "amount": amount, "date": now_secs(), "source": source}));
        s.star_payments.insert(
            charge_id.to_string(),
            StarPayment {
                user,
                amount,
                subscription,
                is_canceled: false,
                refunded: false,
            },
        );
    }

    /// The bot's balance in Telegram Stars now.
    pub fn star_balance(&self) -> i64 {
        lock(&self.store).stars
    }

    /// The bot's Star transactions as `StarTransaction`s, oldest first.
    pub fn star_transactions(&self) -> Vec<Value> {
        lock(&self.store).star_transactions.clone()
    }

    /// The payment in Stars the bot received under `charge_id`, as the fake holds it now.
    pub fn star_payment(&self, charge_id: &str) -> Option<StarPayment> {
        lock(&self.store).star_payments.get(charge_id).cloned()
    }

    /// The gifts the user or chat `owner` owns, as `OwnedGift`s, oldest first.
    pub fn gifts(&self, owner: i64) -> Vec<Value> {
        lock(&self.store)
            .gifts
            .get(&owner)
            .cloned()
            .unwrap_or_default()
    }

    /// The Telegram Premium subscriptions the bot gifted, each as the parameters it came with.
    pub fn premium_gifts(&self) -> Vec<Value> {
        lock(&self.store).premium_gifts.clone()
    }

    /// The unique gift of `name`, as `getUniqueGift` gives it.
    pub fn unique_gift(&self, name: &str) -> Option<Value> {
        lock(&self.store).unique_gifts.get(name).cloned()
    }

    /// A unique gift of `name`, upgraded from the regular gift `base_name`, numbered `number` among
    /// those: held for `getUniqueGift` to read, and given back as the `UniqueGift` it is.
    pub fn seed_unique_gift(&self, name: &str, base_name: &str, number: i64) -> Value {
        let mut s = lock(&self.store);
        let gift = unique_of(&s, name, base_name, number, "");
        s.unique_gifts.insert(name.to_string(), gift.clone());
        gift
    }

    /// The bot is connected to the business account of `user` (who becomes known, and so does
    /// their private chat) as the connection `id`, granted the business bot `rights` (names of
    /// [`BUSINESS_RIGHTS`]), and the account owns `stars`; seeded again, a connection takes the
    /// rights and the Stars and keeps what the account holds. Returns the `BusinessConnection`,
    /// as `getBusinessConnection` gives it.
    pub fn seed_business_connection(
        &self,
        id: &str,
        user: i64,
        rights: &[&str],
        stars: i64,
    ) -> Value {
        lock(&self.store).connect(id, user, rights, stars)
    }

    /// The business account of `business_connection_id` owns `gift`, an `OwnedGift` that is held
    /// under the `owned_gift_id` given, which the account's methods name it by. A unique gift
    /// it owns is held for `getUniqueGift` too. A connection nobody seeded is made one of Anna's
    /// account with every right and no Stars.
    pub fn seed_business_gift(
        &self,
        business_connection_id: &str,
        owned_gift_id: &str,
        mut gift: Value,
    ) {
        gift["owned_gift_id"] = json!(owned_gift_id);
        let mut s = lock(&self.store);
        if gift["type"] == "unique" {
            if let Some(name) = gift["gift"]["name"].as_str() {
                s.unique_gifts
                    .entry(name.to_string())
                    .or_insert_with(|| gift["gift"].clone());
            }
        }
        if !s.business.contains_key(business_connection_id) {
            s.connect(business_connection_id, PRIVATE, BUSINESS_RIGHTS, 0);
        }
        if let Some(account) = s.business.get_mut(business_connection_id) {
            account.gifts.push(gift);
        }
    }

    /// The business account held under the connection `business_connection_id`, as the fake holds
    /// it now.
    pub fn business_account(&self, business_connection_id: &str) -> Option<BusinessAccount> {
        lock(&self.store)
            .business
            .get(business_connection_id)
            .cloned()
    }

    /// The gifts the business account of `business_connection_id` owns, oldest first.
    pub fn business_gifts(&self, business_connection_id: &str) -> Vec<Value> {
        self.business_account(business_connection_id)
            .map(|account| account.gifts)
            .unwrap_or_default()
    }

    /// The Stars the business account of `business_connection_id` owns: what a seed gave it, and
    /// what converting gifts gave it, less what it transferred to the bot.
    pub fn business_stars(&self, business_connection_id: &str) -> i64 {
        self.business_account(business_connection_id)
            .map(|account| account.stars)
            .unwrap_or_default()
    }

    /// The ephemeral message of `id` that `receiver` has in `chat`, as the fake holds it now.
    pub fn ephemeral(&self, chat: i64, receiver: i64, id: i64) -> Option<Value> {
        lock(&self.store)
            .ephemeral
            .get(&(chat, receiver, id))
            .cloned()
    }

    /// What the fake holds of `user` in `chat`: a plain `member` unless the bot changed it.
    pub fn member(&self, chat: i64, user: i64) -> Member {
        lock(&self.store)
            .members
            .get(&(chat, user))
            .cloned()
            .unwrap_or_default()
    }

    /// Whether the sender chat `sender` is banned from `chat`.
    pub fn sender_banned(&self, chat: i64, sender: i64) -> bool {
        lock(&self.store).banned_senders.contains(&(chat, sender))
    }

    /// The default permissions the bot set on `chat`, as sent.
    pub fn chat_permissions(&self, chat: i64) -> Option<Value> {
        lock(&self.store).permissions.get(&chat).cloned()
    }

    /// The invite link `link` of `chat` as a `ChatInviteLink`, as the fake holds it now.
    pub fn invite_link(&self, chat: i64, link: &str) -> Option<Value> {
        lock(&self.store)
            .links
            .get(&chat)?
            .iter()
            .find(|l| l["invite_link"] == link)
            .cloned()
    }

    /// The join request of `user` to `chat` while it is pending: the `ChatJoinRequest` delivered.
    pub fn join_request(&self, chat: i64, user: i64) -> Option<Value> {
        lock(&self.store).join_requests.get(&(chat, user)).cloned()
    }

    /// The answer the bot gave the join request query `id`, as the parameters of its
    /// `answerChatJoinRequestQuery`; `None` while it is unanswered or if the fake issued no such
    /// id.
    pub fn join_query_answer(&self, id: &str) -> Option<Value> {
        lock(&self.store)
            .join_queries
            .get(id)
            .and_then(|q| q.answer.clone())
    }

    /// The Mini App the bot showed for the join request query `id` with
    /// `sendChatJoinRequestWebApp`: its URL.
    pub fn join_query_web_app(&self, id: &str) -> Option<String> {
        lock(&self.store)
            .join_queries
            .get(id)
            .and_then(|q| q.web_app.clone())
    }

    /// What the fake holds of `chat`'s own settings: the title (the chat's own until the bot
    /// changed it), the description, photo and group sticker set the bot set.
    pub fn chat_state(&self, chat: i64) -> ChatState {
        let s = lock(&self.store);
        let mut state = s.settings.get(&chat).cloned().unwrap_or_default();
        if state.title.is_none() {
            state.title = s
                .chats
                .get(&chat)
                .and_then(|c| c["title"].as_str())
                .map(str::to_string);
        }
        state
    }

    /// The messages pinned in `chat` outside its topics, in the order pinned.
    pub fn pinned(&self, chat: i64) -> Vec<i64> {
        lock(&self.store)
            .pins
            .get(&chat)
            .cloned()
            .unwrap_or_default()
    }

    /// The forum topic `thread` of `chat`, while it exists.
    pub fn topic(&self, chat: i64, thread: i64) -> Option<Topic> {
        lock(&self.store).topics.get(&(chat, thread)).cloned()
    }

    /// The General topic of `chat`: as it was made until the bot changed it.
    pub fn general_topic(&self, chat: i64) -> General {
        lock(&self.store)
            .generals
            .get(&chat)
            .cloned()
            .unwrap_or_default()
    }

    /// `user`, who becomes known, has boosted `chat` with the boost `boost_id`, which expires at
    /// `expiration_date`: a boost from a Telegram Premium subscription.
    pub fn seed_boost(&self, chat: i64, user: i64, boost_id: &str, expiration_date: i64) {
        let mut s = lock(&self.store);
        let user_object = s.users.entry(user).or_insert_with(
            || json!({"id": user, "is_bot": false, "first_name": format!("User {user}")}),
        );
        let user_object = user_object.clone();
        let mut boost = s.template("getUserChatBoosts")["boosts"][0].clone();
        boost["boost_id"] = json!(boost_id);
        boost["add_date"] = json!(expiration_date - 2_592_000);
        boost["expiration_date"] = json!(expiration_date);
        boost["source"] = json!({"source": "premium", "user": user_object});
        s.boosts.entry((chat, user)).or_default().push(boost);
    }

    /// `user`, who becomes known, has these `texts` in the personal chat on the profile, oldest
    /// first: each a `Message` of that channel.
    pub fn seed_personal_chat(&self, user: i64, texts: &[&str]) {
        let mut s = lock(&self.store);
        s.users.entry(user).or_insert_with(
            || json!({"id": user, "is_bot": false, "first_name": format!("User {user}")}),
        );
        let sample = s.template("getUserPersonalChatMessages")[0].clone();
        let held = s.personal.entry(user).or_default();
        for text in texts {
            let mut message = sample.clone();
            message["message_id"] = json!(held.len() as i64 + 1);
            message["date"] = json!(now_secs());
            message["text"] = json!(text);
            held.push(message);
        }
    }

    /// What `setMySettings` changed, by parameter name, each as typed as it was sent (a flag a
    /// `bool`, the denominator an `int`, the callback query mode its word).
    pub fn bot_settings(&self) -> Map<String, Value> {
        lock(&self.store).bot_settings.clone()
    }

    /// The commands the bot set for `scope`, a `BotCommandScope` as sent (`{"type": "default"}`
    /// is the default scope) and `language_code` (`""` for every language); empty if none.
    pub fn my_commands(&self, scope: Value, language_code: &str) -> Vec<Value> {
        lock(&self.store)
            .commands
            .get(&(scope_key_of(&scope), language_code.to_string()))
            .cloned()
            .unwrap_or_default()
    }

    /// The bot's own name for `language_code` (`""` for the default), if one was set.
    pub fn my_name(&self, language_code: &str) -> Option<String> {
        self.my_text("name", language_code)
    }

    /// The bot's own description for `language_code`, if one was set.
    pub fn my_description(&self, language_code: &str) -> Option<String> {
        self.my_text("description", language_code)
    }

    /// The bot's own short description for `language_code`, if one was set.
    pub fn my_short_description(&self, language_code: &str) -> Option<String> {
        self.my_text("short_description", language_code)
    }

    fn my_text(&self, field: &'static str, language_code: &str) -> Option<String> {
        lock(&self.store)
            .texts
            .get(&(field, language_code.to_string()))
            .cloned()
    }

    /// The profile photo the bot set, while it has one.
    pub fn profile_photo(&self) -> Option<ProfilePhoto> {
        lock(&self.store).profile_photo.clone()
    }

    /// The menu button the bot shows in the private chat `chat`, or by default with `None`: the
    /// `MenuButton` `getChatMenuButton` gives.
    pub fn menu_button(&self, chat: Option<i64>) -> Value {
        menu_button_of(&lock(&self.store), chat)
    }

    /// The default administrator rights the bot set for groups, or for channels: `None` until
    /// it set some, and again once it cleared them.
    pub fn default_administrator_rights(&self, for_channels: bool) -> Option<Value> {
        lock(&self.store).admin_rights.get(&for_channels).cloned()
    }

    /// The managed bot of the user `user`, if this bot manages one.
    pub fn managed_bot(&self, user: i64) -> Option<ManagedBot> {
        lock(&self.store).managed.get(&user).cloned()
    }

    /// The users and chats the bot verified, with their custom descriptions.
    pub fn verified(&self) -> Verified {
        lock(&self.store).verified.clone()
    }

    /// This bot manages the bot of `user`, which becomes known, under `token`, with its access
    /// restricted or not, to its owner and the users `added`, who become known.
    pub fn seed_managed_bot(
        &self,
        user: i64,
        token: &str,
        is_access_restricted: bool,
        added: &[i64],
    ) {
        let mut s = lock(&self.store);
        s.users.entry(user).or_insert_with(|| {
            json!({"id": user, "is_bot": true, "first_name": format!("Managed {user}"),
                   "username": format!("managed_{user}_bot")})
        });
        let added_users = added
            .iter()
            .map(|id| {
                s.users
                    .entry(*id)
                    .or_insert_with(
                        || json!({"id": id, "is_bot": false, "first_name": format!("User {id}")}),
                    )
                    .clone()
            })
            .collect();
        s.managed.insert(
            user,
            ManagedBot {
                token: token.to_string(),
                is_access_restricted,
                added_users,
            },
        );
    }

    /// The webhook the bot has set, while it has one.
    pub fn webhook(&self) -> Option<Webhook> {
        lock(&self.store).webhook.clone()
    }

    /// The bytes of the file of `file_id`.
    pub fn file(&self, file_id: &str) -> Option<Vec<u8>> {
        lock(&self.store)
            .files
            .get(file_id)
            .map(|f| f.bytes.clone())
    }

    /// Answer the next `n` calls of `method` with a 429 asking for `retry_after` seconds.
    pub fn rate_limit(&self, method: &str, n: u32, retry_after: u64) {
        self.rate_limit_after(method, 0, n, retry_after);
    }

    /// Let the next `skip` calls of `method` through, then answer `n` with a 429 asking for
    /// `retry_after` seconds.
    pub fn rate_limit_after(&self, method: &str, skip: u32, n: u32, retry_after: u64) {
        lock(&self.store).rate_limits.insert(
            method.to_string(),
            RateLimit {
                skip,
                n,
                retry_after,
            },
        );
    }

    /// Answer every call of `method` with the refusal `errors.json` names `refusal`.
    pub fn fail(&self, method: &str, refusal: &str) {
        lock(&self.store)
            .faults
            .insert(method.to_string(), refusal.to_string());
    }

    /// Stop failing and rate limiting `method`.
    pub fn heal(&self, method: &str) {
        let mut s = lock(&self.store);
        s.faults.remove(method);
        s.rate_limits.remove(method);
    }

    /// Take the fake out of reach: every request is read and its connection closed with no
    /// reply, until [`restore`](Self::restore).
    pub fn outage(&self) {
        lock(&self.store).down = true;
    }

    pub fn restore(&self) {
        lock(&self.store).down = false;
    }

    /// How many requests an outage dropped.
    pub fn dropped(&self) -> usize {
        lock(&self.store).dropped
    }

    /// Every request refused as not shaped as the Bot API documents, or carrying a value the
    /// plugin must never send, each as the sentence it was refused with.
    pub fn invalid_requests(&self) -> Vec<String> {
        lock(&self.store).invalid.clone()
    }
}

/// One request as read off the socket.
struct Raw {
    method: String,
    path: String,
    content_type: String,
    body: Vec<u8>,
}

fn read_request(stream: &TcpStream) -> Option<Raw> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut start = String::new();
    if reader.read_line(&mut start).ok()? == 0 {
        return None;
    }
    let method = start.split_whitespace().next()?.to_string();
    let path = start.split_whitespace().nth(1)?.to_string();
    let (mut length, mut content_type) = (0usize, String::new());
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            break;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap_or(0);
            } else if name.eq_ignore_ascii_case("content-type") {
                content_type = value.trim().to_string();
            }
        }
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body).ok()?;
    Some(Raw {
        method,
        path,
        content_type,
        body,
    })
}

/// Serve one connection: one request, one reply, then close.
fn serve(stream: TcpStream, store: &Mutex<Store>) {
    let Some(raw) = read_request(&stream) else {
        return;
    };
    let reply = {
        let mut s = lock(store);
        answer(&mut s, &raw)
    };
    let Some((status, content_type, body)) = reply else {
        // Out of reach: the stream drops here, closed with no reply.
        return;
    };
    let mut stream = stream;
    let _ = write!(
        stream,
        "HTTP/1.1 {status} X\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(&body);
    let _ = stream.flush();
}

/// `%XX` and `+` decoded, as a form or a query writes them.
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(b) => {
                        out.push(b);
                        i += 2;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The pairs of a form or a query string, decoded.
fn pairs(s: &str) -> Vec<(String, String)> {
    s.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (percent_decode(k), percent_decode(v))
        })
        .collect()
}

/// A request's parameters and file parts, from its query and its body, or what is wrong
/// with the body.
fn parameters(raw: &Raw, query: &str) -> Result<(Map<String, Value>, Vec<SeenFile>), String> {
    let mut params = Map::new();
    for (k, v) in pairs(query) {
        params.insert(k, Value::String(v));
    }
    let mut files = Vec::new();
    let kind = raw
        .content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match kind.as_str() {
        _ if raw.body.is_empty() => {}
        "application/json" => match serde_json::from_slice(&raw.body) {
            Ok(Value::Object(body)) => params.extend(body),
            _ => return Err("a JSON body that is not an object".into()),
        },
        "application/x-www-form-urlencoded" => {
            for (k, v) in pairs(&String::from_utf8_lossy(&raw.body)) {
                params.insert(k, Value::String(v));
            }
        }
        "multipart/form-data" => {
            for part in form::parse(&raw.content_type, &raw.body)? {
                match part.filename {
                    Some(filename) => files.push(SeenFile {
                        field: part.name,
                        filename,
                        bytes: part.bytes,
                    }),
                    None => {
                        let value = String::from_utf8(part.bytes)
                            .map_err(|_| format!("form field {} is not UTF-8", part.name))?;
                        params.insert(part.name, Value::String(value));
                    }
                }
            }
        }
        other => return Err(format!("a body of type `{other}`")),
    }
    Ok((params, files))
}

/// Answer one request — its status, content type and body — or `None` to drop it unanswered.
fn answer(s: &mut Store, raw: &Raw) -> Option<(u16, String, Vec<u8>)> {
    let (path, query) = raw.path.split_once('?').unwrap_or((&raw.path, ""));
    let (method, token, file_path) = if let Some(rest) = path.strip_prefix("/file/bot") {
        let (token, file) = rest.split_once('/').unwrap_or((rest, ""));
        (
            "file".to_string(),
            token.to_string(),
            Some(file.to_string()),
        )
    } else if let Some(rest) = path.strip_prefix("/bot") {
        let (token, method) = rest.split_once('/').unwrap_or((rest, ""));
        (method.to_string(), token.to_string(), None)
    } else {
        (String::new(), String::new(), None)
    };
    let parsed = parameters(raw, query);
    let (params, files) = parsed.clone().unwrap_or_default();
    let seen = Seen {
        method: method.clone(),
        params: params.clone(),
        files: files.clone(),
        token_ok: token == TOKEN,
        content_type: raw.content_type.split(';').next().unwrap_or("").to_string(),
        at: Instant::now(),
    };
    if s.down {
        s.dropped += 1;
        return None;
    }
    s.seen.push(seen);
    let json = |(status, body): Answer| {
        Some((
            status,
            "application/json".to_string(),
            body.to_string().into_bytes(),
        ))
    };
    if token != TOKEN {
        return json(s.refusal("unauthorized"));
    }
    if let Some(file_path) = file_path {
        return match s.files.values().find(|f| f.path == file_path) {
            Some(f) => Some((200, "application/octet-stream".into(), f.bytes.clone())),
            None => json(s.refusal("not_found")),
        };
    }
    let Some((_, required, optional)) = METHODS.iter().find(|(m, _, _)| *m == method) else {
        s.invalid
            .push(format!("{method}: not a Bot API method this fake knows"));
        return json(s.refusal("not_found"));
    };
    if let Err(e) = parsed {
        return json(s.malformed(&method, &e));
    }
    let documented =
        |name: &str| required.contains(&name) || optional.iter().any(|group| group.contains(&name));
    // Every `attach://<name>` a parameter refers to, a form field's JSON text read as JSON.
    let mut refs = Vec::new();
    for value in params.values() {
        attach_refs(value, &mut refs);
        attach_refs(&structured(value), &mut refs);
    }
    for name in params.keys() {
        if !documented(name) {
            return json(s.malformed(&method, &format!("parameter `{name}` is not documented")));
        }
    }
    for file in &files {
        if !documented(&file.field) && !refs.contains(&file.field) {
            let why = format!(
                "file part `{0}` is neither a documented parameter nor referred to as \
                 `attach://{0}`",
                file.field
            );
            return json(s.malformed(&method, &why));
        }
    }
    for name in &refs {
        if !files.iter().any(|f| &f.field == name) {
            let why = format!("`attach://{name}` refers to no file part");
            return json(s.malformed(&method, &why));
        }
    }
    for name in *required {
        if !params.contains_key(*name) && !files.iter().any(|f| f.field == *name) {
            return json(s.malformed(&method, &format!("parameter `{name}` is required")));
        }
    }
    for value in params.values() {
        if let Some(path) = disk_path(&structured(value)) {
            let why = format!("a path on a disk is no file: {path}");
            return json(s.malformed(&method, &why));
        }
    }
    if let Some(limit) = s.rate_limits.get_mut(&method) {
        if limit.skip > 0 {
            limit.skip -= 1;
        } else if limit.n > 0 {
            limit.n -= 1;
            let wait = limit.retry_after;
            return json((
                429,
                json!({"ok": false, "error_code": 429,
                       "description": format!("Too Many Requests: retry after {wait}"),
                       "parameters": {"retry_after": wait}}),
            ));
        }
    }
    if let Some(refusal) = s.faults.get(&method).cloned() {
        return json(s.refusal(&refusal));
    }
    json(match dispatch(s, &method, &params, &files) {
        Ok(result) => (200, json!({"ok": true, "result": result})),
        Err(refused) => refused,
    })
}

/// Do `method`, its parameters already held to the page.
fn dispatch(s: &mut Store, method: &str, p: &Map<String, Value>, files: &[SeenFile]) -> Outcome {
    match method {
        "getUpdates" => get_updates(s, p),
        "getMe" => Ok(bot_info(s)),
        // Nothing the fake holds changes with the bot logged out or closed.
        "logOut" | "close" => Ok(json!(true)),
        "setWebhook" => set_webhook(s, p, files),
        "deleteWebhook" => {
            if flag(p.get("drop_pending_updates")) {
                s.pending.clear();
            }
            s.webhook = None;
            Ok(json!(true))
        }
        "getWebhookInfo" => {
            let mut info = s.template("getWebhookInfo");
            info["pending_update_count"] = json!(s.pending.len());
            if let Some(w) = &s.webhook {
                info["url"] = json!(w.url);
                info["has_custom_certificate"] = json!(w.certificate.is_some());
                if let Some(ip) = &w.ip_address {
                    info["ip_address"] = json!(ip);
                }
                if let Some(n) = w.max_connections {
                    info["max_connections"] = json!(n);
                }
                if let Some(a) = &w.allowed_updates {
                    info["allowed_updates"] = a.clone();
                }
            }
            Ok(info)
        }
        "sendMessage" => send_message(s, p),
        "setMessageReaction" => set_reaction(s, p),
        "editMessageText" => edit_text(s, p),
        "editMessageCaption" => edit_caption(s, p),
        "editMessageMedia" => edit_media(s, p, files),
        "editMessageLiveLocation" => edit_live_location(s, p),
        "stopMessageLiveLocation" => stop_live_location(s, p),
        "editMessageChecklist" => edit_checklist(s, p),
        "editMessageWidgetData" => edit_widget_data(s, p),
        "editSharedWidgetData" => edit_shared_widget_data(s, p),
        "editMessageReplyMarkup" => edit_reply_markup(s, p),
        "stopPoll" => stop_poll(s, p),
        "editEphemeralMessageText"
        | "editEphemeralMessageMedia"
        | "editEphemeralMessageCaption"
        | "editEphemeralMessageReplyMarkup" => edit_ephemeral(s, method, p, files),
        "deleteEphemeralMessage" => delete_ephemeral(s, p),
        "approveSuggestedPost" | "declineSuggestedPost" => review_suggested_post(s, method, p),
        "deleteMessages" => delete_messages(s, p),
        "deleteMessageReaction" => delete_message_reaction(s, p),
        "deleteAllMessageReactions" => delete_all_message_reactions(s, p),
        "answerCallbackQuery" | "answerWidgetQuery" | "answerGuestQuery" => {
            answer_query(s, method, p)
        }
        "deleteMessage" => {
            let (chat, id) = target(s, method, p)?;
            if s.messages.remove(&(chat, id)).is_none() {
                return Err(s.refusal("delete_not_found"));
            }
            Ok(json!(true))
        }
        "getFile" => {
            let id = text(&p["file_id"]).unwrap_or_default();
            let Some(f) = s.files.get(&id) else {
                return Err(s.refusal("invalid_file_id"));
            };
            if f.size > FETCH_CAP {
                return Err(s.refusal("file_too_big"));
            }
            let mut result = s.template("getFile");
            result["file_id"] = json!(id);
            result["file_unique_id"] = json!(f.unique);
            result["file_size"] = json!(f.size);
            result["file_path"] = json!(f.path);
            Ok(result)
        }
        "forwardMessage" => forward_message(s, p),
        "forwardMessages" => forward_messages(s, p),
        "copyMessage" => copy_message(s, p),
        "copyMessages" => copy_messages(s, p),
        "sendWidget" => send_widget(s, p),
        "sendSharedWidget" => send_shared_widget(s, p),
        "sendPaidMedia" => send_paid_media(s, p, files),
        "sendMediaGroup" => send_media_group(s, p, files),
        "sendLocation" => send_location(s, p),
        "sendVenue" => send_venue(s, p),
        "sendContact" => send_contact(s, p),
        "sendPoll" => send_poll(s, p, files),
        "sendChecklist" => send_checklist(s, p),
        "sendDice" => send_dice(s, p),
        "sendMessageDraft" => send_message_draft(s, p),
        "sendRichMessage" => send_rich_message(s, p, files),
        "sendRichMessageDraft" => send_rich_message_draft(s, p),
        "setPassportDataErrors" => set_passport_data_errors(s, p),
        "sendGame" => send_game(s, p),
        "setGameScore" => set_game_score(s, p),
        "getGameHighScores" => get_game_high_scores(s, p),
        "sendChatAction" => send_chat_action(s, p),
        "getUserProfilePhotos" => profile(s, method, p, "photos"),
        "getUserProfileAudios" => profile(s, method, p, "audios"),
        "setUserEmojiStatus" => set_emoji_status(s, p),
        "banChatMember"
        | "unbanChatMember"
        | "restrictChatMember"
        | "promoteChatMember"
        | "setChatAdministratorCustomTitle"
        | "setChatMemberTag" => change_member(s, method, p),
        "banChatSenderChat" | "unbanChatSenderChat" => sender_chat(s, method, p),
        "setChatPermissions" => set_chat_permissions(s, p),
        "exportChatInviteLink"
        | "createChatInviteLink"
        | "editChatInviteLink"
        | "createChatSubscriptionInviteLink"
        | "editChatSubscriptionInviteLink"
        | "revokeChatInviteLink" => invite_link(s, method, p),
        "approveChatJoinRequest" | "declineChatJoinRequest" => decide_join_request(s, method, p),
        "answerChatJoinRequestQuery" | "sendChatJoinRequestWebApp" => join_query(s, method, p),
        "setChatPhoto"
        | "deleteChatPhoto"
        | "setChatTitle"
        | "setChatDescription"
        | "setChatStickerSet"
        | "deleteChatStickerSet" => chat_settings(s, method, p, files),
        "pinChatMessage"
        | "unpinChatMessage"
        | "unpinAllChatMessages"
        | "unpinAllForumTopicMessages"
        | "unpinAllGeneralForumTopicMessages" => pin(s, method, p),
        "leaveChat" => leave_chat(s, p),
        "getChat" => get_chat(s, p),
        "getChatAdministrators" | "getChatMemberCount" | "getChatMember" => {
            chat_members(s, method, p)
        }
        "getChatShareThemeBackdrops" | "getForumTopicIconStickers" => Ok(s.template(method)),
        "getUserPersonalChatMessages" => personal_chat(s, p),
        "createForumTopic" | "editForumTopic" | "closeForumTopic" | "reopenForumTopic"
        | "deleteForumTopic" => forum_topic(s, method, p),
        "editGeneralForumTopic"
        | "closeGeneralForumTopic"
        | "reopenGeneralForumTopic"
        | "hideGeneralForumTopic"
        | "unhideGeneralForumTopic" => general_topic(s, method, p),
        "getUserChatBoosts" => user_boosts(s, p),
        "getManagedBotToken" => get_managed_bot_token(s, p),
        "replaceManagedBotToken" => replace_managed_bot_token(s, p),
        "getManagedBotAccessSettings" => get_managed_bot_access_settings(s, p),
        "setManagedBotAccessSettings" => set_managed_bot_access_settings(s, p),
        "setMySettings" => set_my_settings(s, p),
        "setMyCommands" => set_my_commands(s, p),
        "deleteMyCommands" => delete_my_commands(s, p),
        "getMyCommands" => get_my_commands(s, p),
        "setMyName" => set_my_text(s, method, p),
        "setMyDescription" => set_my_text(s, method, p),
        "setMyShortDescription" => set_my_text(s, method, p),
        "getMyName" => get_my_text(s, method, p),
        "getMyDescription" => get_my_text(s, method, p),
        "getMyShortDescription" => get_my_text(s, method, p),
        "setMyProfilePhoto" => set_my_profile_photo(s, p, files),
        "removeMyProfilePhoto" => remove_my_profile_photo(s),
        "setChatMenuButton" => set_chat_menu_button(s, p),
        "getChatMenuButton" => get_chat_menu_button(s, p),
        "setMyDefaultAdministratorRights" => set_my_default_administrator_rights(s, p),
        "getMyDefaultAdministratorRights" => get_my_default_administrator_rights(s, p),
        "verifyUser" => verify_user(s, p),
        "verifyChat" => verify_chat(s, p),
        "removeUserVerification" => remove_user_verification(s, p),
        "removeChatVerification" => remove_chat_verification(s, p),
        "sendSticker" => send_sticker(s, p, files),
        "uploadStickerFile" => upload_sticker_file(s, p, files),
        "createNewStickerSet" => create_sticker_set(s, p, files),
        "addStickerToSet"
        | "replaceStickerInSet"
        | "setStickerPositionInSet"
        | "deleteStickerFromSet"
        | "setStickerEmojiList"
        | "setStickerKeywords"
        | "setStickerMaskPosition"
        | "setStickerSetTitle"
        | "setStickerSetThumbnail"
        | "setCustomEmojiStickerSetThumbnail"
        | "deleteStickerSet" => change_sticker_set(s, method, p, files),
        "getStickerSet" => get_sticker_set(s, p),
        "getCustomEmojiStickers" => get_custom_emoji_stickers(s, p),
        "answerInlineQuery" => answer_inline_query(s, p),
        "answerWebAppQuery" => answer_query(s, method, p),
        "savePreparedInlineMessage" => save_prepared(s, p),
        "savePreparedKeyboardButton" => save_prepared_button(s, p),
        "sendInvoice" => send_invoice(s, p),
        "createInvoiceLink" => create_invoice_link(s, p),
        "answerShippingQuery" | "answerPreCheckoutQuery" => answer_payment_query(s, method, p),
        "getMyStarBalance" => get_my_star_balance(s),
        "getStarTransactions" => get_star_transactions(s, p),
        "refundStarPayment" => refund_star_payment(s, p),
        "editUserStarSubscription" => edit_user_star_subscription(s, p),
        "getAvailableGifts" => Ok(s.template(method)),
        "sendGift" => send_gift(s, p),
        "giftPremiumSubscription" => gift_premium_subscription(s, p),
        "getUserGifts" | "getChatGifts" => owned_gifts(s, method, p),
        "getUniqueGift" => get_unique_gift(s, p),
        "convertGiftToStars" => convert_gift_to_stars(s, p),
        "upgradeGift" => upgrade_gift(s, p),
        "transferGift" => transfer_gift(s, p),
        "getBusinessConnection" => get_business_connection(s, p),
        "readBusinessMessage" => read_business_message(s, p),
        "deleteBusinessMessages" => delete_business_messages(s, p),
        "setBusinessAccountName" => set_business_account_name(s, p),
        "setBusinessAccountUsername" => set_business_account_username(s, p),
        "setBusinessAccountBio" => set_business_account_bio(s, p),
        "setBusinessAccountProfilePhoto" => set_business_account_profile_photo(s, p, files),
        "removeBusinessAccountProfilePhoto" => remove_business_account_profile_photo(s, p),
        "setBusinessAccountGiftSettings" => set_business_account_gift_settings(s, p),
        "getBusinessAccountStarBalance" => get_business_account_star_balance(s, p),
        "transferBusinessAccountStars" => transfer_business_account_stars(s, p),
        "getBusinessAccountGifts" => get_business_account_gifts(s, p),
        "deleteBusinessAccountGift" => delete_business_account_gift(s, p),
        "postStory" => post_story(s, p, files),
        "repostStory" => repost_story(s, p),
        "editStory" => edit_story(s, p, files),
        "deleteStory" => delete_story(s, p),
        _ => send_file(s, method, p, files),
    }
}

/// A boolean parameter: a JSON `true`, or a form's `true`.
fn flag(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s == "true",
        _ => false,
    }
}

/// Set the webhook, or with an empty `url` remove it. The `certificate` comes as an upload.
fn set_webhook(s: &mut Store, p: &Map<String, Value>, files: &[SeenFile]) -> Outcome {
    let url = text(&p["url"]).unwrap_or_default();
    if !url.is_empty() && !url.starts_with("https://") {
        return Err(s.refusal("webhook_not_https"));
    }
    if flag(p.get("drop_pending_updates")) {
        s.pending.clear();
    }
    s.webhook = (!url.is_empty()).then(|| Webhook {
        url,
        certificate: files
            .iter()
            .find(|f| f.field == "certificate")
            .map(|f| f.bytes.clone()),
        ip_address: p.get("ip_address").and_then(text),
        max_connections: p.get("max_connections").and_then(int),
        allowed_updates: p.get("allowed_updates").map(structured),
        secret_token: p.get("secret_token").and_then(text),
    });
    Ok(json!(true))
}

/// Confirm every update below `offset`, and answer up to `limit` of the rest that are of a kind
/// `allowed_updates` lists, Telegram's default of every kind but `chat_member`,
/// `message_reaction` and `message_reaction_count` when it is empty or left out. While the bot
/// has a webhook, Telegram refuses it.
fn get_updates(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let allowed: Vec<String> = match p.get("allowed_updates").map(structured) {
        None => Vec::new(),
        Some(Value::Array(kinds)) => {
            let words: Option<Vec<String>> = kinds
                .iter()
                .map(|k| {
                    k.as_str()
                        .filter(|k| UPDATE_KINDS.contains(k))
                        .map(str::to_string)
                })
                .collect();
            match words {
                Some(words) => words,
                None => {
                    return Err(s.malformed(
                        "getUpdates",
                        "allowed_updates holds a word that is no kind of update",
                    ))
                }
            }
        }
        Some(_) => {
            return Err(s.malformed("getUpdates", "allowed_updates is not an array of strings"))
        }
    };
    s.asked_updates.push(allowed.clone());
    if s.webhook.is_some() {
        return Err(s.refusal("conflict_webhook"));
    }
    if let Some(offset) = p.get("offset").and_then(int) {
        s.confirmed = s.confirmed.max(offset);
        s.pending.retain(|(id, _, _)| *id >= offset);
    }
    let limit = p.get("limit").and_then(int).unwrap_or(100).clamp(1, 100) as usize;
    let taken = |kind: &str| {
        if allowed.is_empty() {
            !NOT_BY_DEFAULT.contains(&kind)
        } else {
            allowed.iter().any(|a| a == kind)
        }
    };
    Ok(s.pending
        .iter()
        .filter(|(_, kind, _)| taken(kind))
        .take(limit)
        .map(|(id, kind, object)| {
            let mut update = Map::new();
            update.insert("update_id".into(), json!(id));
            update.insert(kind.clone(), object.clone());
            Value::Object(update)
        })
        .collect())
}

/// The chat and the message id a request names, the chat one the bot is in.
fn target(s: &mut Store, method: &str, p: &Map<String, Value>) -> Result<(i64, i64), Answer> {
    let chat = s.chat(&p["chat_id"])?;
    match p.get("message_id").and_then(int) {
        Some(id) => Ok((chat, id)),
        None => Err(s.malformed(method, "message_id is not an integer")),
    }
}

/// A message the bot sends to `chat`, from `method`'s recorded answer, with a fresh id.
fn bot_message(s: &Store, method: &str, chat: i64) -> Value {
    base_message(s, s.template(method), chat)
}

/// A message the bot sends to `chat` from the recorded message `m`: a fresh id, the chat, now.
fn base_message(s: &Store, mut m: Value, chat: i64) -> Value {
    m["message_id"] = json!(s.next_message_id(chat));
    m["chat"] = s.chats[&chat].clone();
    m["date"] = json!(now_secs());
    if let Some(m) = m.as_object_mut() {
        m.remove("reply_to_message");
        m.remove("caption");
    }
    m
}

/// The message a send replies to, by its `reply_parameters`, without its own reply, as
/// Telegram nests one level.
fn replied(
    s: &mut Store,
    method: &str,
    chat: i64,
    p: &Map<String, Value>,
) -> Result<Option<Value>, Answer> {
    let Some(params) = p.get("reply_parameters") else {
        return Ok(None);
    };
    let Some(id) = structured(params).get("message_id").and_then(int) else {
        return Err(s.malformed(method, "reply_parameters carries no message_id"));
    };
    let Some(mut m) = s.messages.get(&(chat, id)).cloned() else {
        return Err(s.refusal("reply_not_found"));
    };
    if let Some(m) = m.as_object_mut() {
        m.remove("reply_to_message");
    }
    Ok(Some(m))
}

fn send_message(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    let body = text(&p["text"]).unwrap_or_default();
    if body.trim().is_empty() {
        return Err(s.invalid("sendMessage", "text_empty", "an empty text"));
    }
    if utf16_len(&body) > 4096 {
        let why = format!("a text of {} UTF-16 units", utf16_len(&body));
        return Err(s.invalid("sendMessage", "text_too_long", &why));
    }
    let reply = replied(s, "sendMessage", chat, p)?;
    let mut m = bot_message(s, "sendMessage", chat);
    m["text"] = json!(body);
    finish(s, chat, m, reply, p)
}

/// Hold a new file of the kind of `field`, under a minted id: its id and its unique id.
fn keep(s: &mut Store, field: &str, bytes: Vec<u8>, name: &str) -> (String, String) {
    let (file_id, unique) = s.mint_file(field);
    let path = format!("{field}s/file_{}", s.minted);
    s.files.insert(
        file_id.clone(),
        StoredFile {
            unique: unique.clone(),
            path,
            size: bytes.len() as u64,
            bytes,
            name: name.to_string(),
        },
    );
    (file_id, unique)
}

/// A file the fake holds, as a request names it.
#[derive(Debug, Clone)]
struct Held {
    file_id: String,
    unique: String,
    size: u64,
    name: String,
}

/// Hold the file part `upload` as a new file of `kind`, or refuse an upload over the cap.
fn hold_upload(s: &mut Store, method: &str, kind: &str, upload: &SeenFile) -> Result<Held, Answer> {
    if upload.bytes.len() > UPLOAD_CAP {
        let why = format!("an upload of {} bytes", upload.bytes.len());
        return Err(s.invalid(method, "too_large", &why));
    }
    let (file_id, unique) = keep(s, kind, upload.bytes.clone(), &upload.filename);
    Ok(Held {
        file_id,
        unique,
        size: upload.bytes.len() as u64,
        name: upload.filename.clone(),
    })
}

/// The file the media value `value` names, of `kind`: a part referred to as `attach://<name>`,
/// kept under a minted id; a file id the fake holds; or an http(s) URL, which Telegram fetches
/// (held with no bytes). A path on a disk is no file the Bot API takes, and a file id the fake
/// does not hold is `invalid file_id`.
fn resolve(
    s: &mut Store,
    method: &str,
    kind: &str,
    value: &str,
    files: &[SeenFile],
) -> Result<Held, Answer> {
    if let Some(part) = value.strip_prefix("attach://") {
        return match files.iter().find(|f| f.field == part) {
            Some(upload) => hold_upload(s, method, kind, upload),
            None => Err(s.malformed(method, &format!("`{value}` refers to no file part"))),
        };
    }
    if value.starts_with("http://") || value.starts_with("https://") {
        let last = value.rsplit('/').next().unwrap_or("").to_string();
        let (file_id, unique) = keep(s, kind, Vec::new(), &last);
        return Ok(Held {
            file_id,
            unique,
            size: 0,
            name: last,
        });
    }
    match s.files.get(value) {
        Some(f) => Ok(Held {
            file_id: value.to_string(),
            unique: f.unique.clone(),
            size: f.size,
            name: f.name.clone(),
        }),
        None if value.starts_with('/') => {
            Err(s.malformed(method, &format!("`{kind}` is a path on a disk: {value}")))
        }
        None => Err(s.refusal("invalid_file_id")),
    }
}

/// The file the parameter `field` of a send names: an upload under its own name, or a plain
/// value, which `resolve` reads (a file id Telegram holds, a URL it fetches), never a path on
/// the plugin's disk.
fn media_param(
    s: &mut Store,
    method: &str,
    field: &str,
    p: &Map<String, Value>,
    files: &[SeenFile],
) -> Result<Held, Answer> {
    if let Some(upload) = files.iter().find(|f| f.field == field) {
        return hold_upload(s, method, field, upload);
    }
    match p.get(field).and_then(text) {
        Some(value) => resolve(s, method, field, &value, files),
        None => Err(s.malformed(
            method,
            &format!("`{field}` is neither an upload, a file id nor a URL"),
        )),
    }
}

/// The sizes of a photo, from the recorded ones, naming `held`.
fn photo_sizes(s: &Store, held: &Held) -> Value {
    let mut sizes = s.template("sendPhoto")["photo"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if let Some(thumb) = sizes.first_mut() {
        thumb["file_id"] = json!(format!("{}_s", held.file_id));
    }
    if let Some(full) = sizes.last_mut() {
        full["file_id"] = json!(held.file_id);
        full["file_unique_id"] = json!(held.unique);
        full["file_size"] = json!(held.size);
    }
    Value::Array(sizes)
}

/// The object a message holds a file of `kind` as (a photo is a list of sizes), from the
/// recorded answer of the method that sends one, naming `held`.
fn file_object(s: &Store, kind: &str, held: &Held) -> Value {
    if kind == "photo" {
        return photo_sizes(s, held);
    }
    let mut f = s.template(sender_of(kind))[kind].clone();
    f["file_id"] = json!(held.file_id);
    f["file_unique_id"] = json!(held.unique);
    f["file_size"] = json!(held.size);
    if f.get("file_name").is_some() {
        f["file_name"] = json!(held.name);
    }
    f
}

/// Refuse a caption over the 1024 UTF-16 units Telegram takes; the caption, `""` if none.
fn caption_of(s: &mut Store, method: &str, p: &Map<String, Value>) -> Result<String, Answer> {
    let caption = p.get("caption").and_then(text).unwrap_or_default();
    if utf16_len(&caption) > 1024 {
        let why = format!("a caption of {} UTF-16 units", utf16_len(&caption));
        return Err(s.invalid(method, "caption_too_long", &why));
    }
    Ok(caption)
}

/// Hold the message `m` the bot sent in `chat` under its id, the message it replies to nested.
fn hold(s: &mut Store, chat: i64, mut m: Value, reply: Option<Value>) -> Value {
    if let Some(reply) = reply {
        m["reply_to_message"] = reply;
    }
    let id = m["message_id"].as_i64().unwrap_or_default();
    s.messages.insert((chat, id), m.clone());
    m
}

/// The inline keyboard the `reply_markup` of `p` is: one with at least a row. Any other markup
/// (a reply keyboard, a removal, a forced reply) is not kept on a message, as Telegram keeps
/// only the inline keyboard.
fn keyboard(p: &Map<String, Value>) -> Option<Value> {
    let markup = structured(p.get("reply_markup")?);
    let has_rows = markup["inline_keyboard"]
        .as_array()
        .is_some_and(|rows| !rows.is_empty());
    has_rows.then_some(markup)
}

/// Put `keyboard` on the message `m`, or take the one it has off.
fn set_keyboard(m: &mut Value, keyboard: Option<Value>) {
    match keyboard {
        Some(keyboard) => m["reply_markup"] = keyboard,
        None => {
            if let Some(o) = m.as_object_mut() {
                o.remove("reply_markup");
            }
        }
    }
}

/// Finish a send: the inline keyboard `p` carries kept on the message, as Telegram echoes it,
/// the message it replies to nested, and the message held. A message sent with
/// `ephemeral_message_parameters` is held as an ephemeral one instead.
fn finish(
    s: &mut Store,
    chat: i64,
    mut m: Value,
    reply: Option<Value>,
    p: &Map<String, Value>,
) -> Outcome {
    set_keyboard(&mut m, keyboard(p));
    // A message sent into a topic the chat holds is in that topic.
    if let Some(thread) = p.get("message_thread_id").and_then(int) {
        if s.topics.contains_key(&(chat, thread)) {
            m["message_thread_id"] = json!(thread);
            m["is_topic_message"] = json!(true);
        }
    }
    match p.get("ephemeral_message_parameters") {
        Some(params) => hold_ephemeral(s, chat, m, reply, &structured(params)),
        None => Ok(hold(s, chat, m, reply)),
    }
}

/// Hold the message `m` as the ephemeral message `params` (an `EphemeralMessageParameters`)
/// sends to a user: its receiver the `receiver_user_id`, or, for a reply to a callback query,
/// the user who pressed the button. As Telegram documents it, its `message_id` is 0, and it
/// carries its `receiver_user` and a minted `ephemeral_message_id`, one past the highest the
/// chat holds.
fn hold_ephemeral(
    s: &mut Store,
    chat: i64,
    mut m: Value,
    reply: Option<Value>,
    params: &Value,
) -> Outcome {
    let receiver = match (
        int(&params["receiver_user_id"]),
        params["callback_query_id"].as_str(),
    ) {
        (Some(user), _) => user,
        (None, Some(query)) => match s.callbacks.get(query).and_then(|q| q.from) {
            Some(user) => user,
            None => return Err(s.refusal("query_too_old")),
        },
        (None, None) => {
            return Err(s.malformed(
                "ephemeral_message_parameters",
                "neither receiver_user_id nor callback_query_id is given",
            ))
        }
    };
    let id = s
        .ephemeral
        .keys()
        .filter(|(c, _, _)| *c == chat)
        .map(|(_, _, id)| *id)
        .max()
        .unwrap_or(0)
        + 1;
    if let Some(reply) = reply {
        m["reply_to_message"] = reply;
    }
    m["message_id"] = json!(0);
    m["receiver_user"] = s.users.get(&receiver).cloned().unwrap_or_else(
        || json!({"id": receiver, "is_bot": false, "first_name": format!("User {receiver}")}),
    );
    m["ephemeral_message_id"] = json!(id);
    s.ephemeral.insert((chat, receiver, id), m.clone());
    Ok(m)
}

fn send_file(s: &mut Store, method: &str, p: &Map<String, Value>, files: &[SeenFile]) -> Outcome {
    let fields = file_fields(method);
    let chat = s.chat(&p["chat_id"])?;
    let caption = caption_of(s, method, p)?;
    let reply = replied(s, method, chat, p)?;
    let mut held = Vec::new();
    for field in fields {
        held.push(media_param(s, method, field, p, files)?);
    }
    let mut m = bot_message(s, method, chat);
    let kind = fields[0];
    m[kind] = file_object(s, kind, &held[0]);
    if method == "sendLivePhoto" {
        m[kind]["photo"] = photo_sizes(s, &held[1]);
    }
    if !caption.is_empty() {
        m["caption"] = json!(caption);
    }
    finish(s, chat, m, reply, p)
}

/// The ids a plural method takes, `message_ids`: a non-empty list of integers.
fn message_ids(s: &mut Store, method: &str, p: &Map<String, Value>) -> Result<Vec<i64>, Answer> {
    let ids: Option<Vec<i64>> = structured(&p["message_ids"])
        .as_array()
        .and_then(|ids| ids.iter().map(int).collect());
    match ids.filter(|ids| !ids.is_empty()) {
        Some(ids) => Ok(ids),
        None => Err(s.malformed(method, "message_ids is not a list of integers")),
    }
}

/// The chat to send to and the chat to take from, both ones the bot is in.
fn routes(s: &Store, p: &Map<String, Value>) -> Result<(i64, i64), Answer> {
    Ok((s.chat(&p["chat_id"])?, s.chat(&p["from_chat_id"])?))
}

/// The message `message_id` names in `from`, or Telegram's refusal of it as `refusal`.
fn held_message(
    s: &mut Store,
    method: &str,
    from: i64,
    p: &Map<String, Value>,
    refusal: &str,
) -> Result<Value, Answer> {
    let Some(id) = p.get("message_id").and_then(int) else {
        return Err(s.malformed(method, "message_id is not an integer"));
    };
    s.messages
        .get(&(from, id))
        .cloned()
        .ok_or_else(|| s.refusal(refusal))
}

/// What a message holds besides who sent it, where and when: what a forward or a copy keeps.
fn content_of(original: &Value) -> Map<String, Value> {
    const OWN: &[&str] = &[
        "message_id",
        "from",
        "chat",
        "date",
        "reply_to_message",
        "edit_date",
        "forward_origin",
        "media_group_id",
        "reply_markup",
    ];
    let mut content = original.as_object().cloned().unwrap_or_default();
    content.retain(|key, _| !OWN.contains(&key.as_str()));
    content
}

/// `original` forwarded to `chat` by the bot, held there.
fn forwarded(s: &mut Store, chat: i64, original: &Value) -> Value {
    let mut m = bot_message(s, "forwardMessage", chat);
    if let Some(m) = m.as_object_mut() {
        m.remove("text");
        m.extend(content_of(original));
    }
    m["forward_origin"] = if original["from"].is_object() {
        json!({"type": "user", "date": original["date"], "sender_user": original["from"]})
    } else {
        json!({"type": "chat", "date": original["date"], "sender_chat": original["chat"]})
    };
    hold(s, chat, m, None)
}

fn forward_message(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let (chat, from) = routes(s, p)?;
    let original = held_message(s, "forwardMessage", from, p, "forward_not_found")?;
    Ok(forwarded(s, chat, &original))
}

fn forward_messages(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let (chat, from) = routes(s, p)?;
    let ids = message_ids(s, "forwardMessages", p)?;
    // A message Telegram does not find is skipped; none found is its refusal.
    let mut sent = Vec::new();
    for id in ids {
        if let Some(original) = s.messages.get(&(from, id)).cloned() {
            let m = forwarded(s, chat, &original);
            sent.push(json!({"message_id": m["message_id"]}));
        }
    }
    if sent.is_empty() {
        return Err(s.refusal("forward_not_found"));
    }
    Ok(Value::Array(sent))
}

/// A copy of `original` sent to `chat` by the bot, held there: with `caption` in place of its
/// own where the message has one to replace, or with none when `remove_caption`. Its id.
fn copied(
    s: &mut Store,
    chat: i64,
    original: &Value,
    caption: Option<String>,
    remove_caption: bool,
) -> Value {
    let mut m = bot_message(s, "forwardMessage", chat);
    if let Some(m) = m.as_object_mut() {
        m.remove("text");
        m.remove("forward_origin");
        m.extend(content_of(original));
        if remove_caption {
            m.remove("caption");
        }
    }
    // A text has no caption to replace.
    if let Some(caption) = caption.filter(|_| original.get("text").is_none()) {
        if caption.is_empty() {
            if let Some(m) = m.as_object_mut() {
                m.remove("caption");
            }
        } else {
            m["caption"] = json!(caption);
        }
    }
    let m = hold(s, chat, m, None);
    json!({"message_id": m["message_id"]})
}

fn copy_message(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let (chat, from) = routes(s, p)?;
    let original = held_message(s, "copyMessage", from, p, "copy_not_found")?;
    let caption = match p.get("caption") {
        Some(_) => Some(caption_of(s, "copyMessage", p)?),
        None => None,
    };
    let reply = replied(s, "copyMessage", chat, p)?;
    let copy = copied(s, chat, &original, caption, false);
    let id = copy["message_id"].as_i64().unwrap_or_default();
    if let Some(m) = s.messages.get_mut(&(chat, id)) {
        if let Some(reply) = reply {
            m["reply_to_message"] = reply;
        }
        set_keyboard(m, keyboard(p));
    }
    Ok(copy)
}

fn copy_messages(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let (chat, from) = routes(s, p)?;
    let ids = message_ids(s, "copyMessages", p)?;
    let remove_caption = flag(p.get("remove_caption"));
    let mut sent = Vec::new();
    for id in ids {
        if let Some(original) = s.messages.get(&(from, id)).cloned() {
            sent.push(copied(s, chat, &original, None, remove_caption));
        }
    }
    if sent.is_empty() {
        return Err(s.refusal("copy_not_found"));
    }
    Ok(Value::Array(sent))
}

/// The widget `p` makes of its `html` and the data it carries.
fn widget_of(p: &Map<String, Value>) -> Value {
    let mut widget = json!({"html": p.get("html").and_then(text).unwrap_or_default()});
    for field in ["width", "height"] {
        if let Some(n) = p.get(field).and_then(int) {
            widget[field] = json!(n);
        }
    }
    for field in ["public_data", "chat_data"] {
        if let Some(data) = p.get(field).and_then(text) {
            widget[field] = json!(data);
        }
    }
    widget
}

fn send_widget(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    let caption = caption_of(s, "sendWidget", p)?;
    let reply = replied(s, "sendWidget", chat, p)?;
    let mut widget = widget_of(p);
    if flag(p.get("is_shared")) {
        s.minted += 1;
        let id = format!("shw-{}", s.minted);
        widget["id"] = json!(id);
        s.widgets.insert(id, widget.clone());
    }
    let mut m = bot_message(s, "sendWidget", chat);
    m["widget"] = widget;
    if !caption.is_empty() {
        m["caption"] = json!(caption);
    }
    finish(s, chat, m, reply, p)
}

fn send_shared_widget(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    let caption = caption_of(s, "sendSharedWidget", p)?;
    let reply = replied(s, "sendSharedWidget", chat, p)?;
    let id = p.get("widget_id").and_then(text).unwrap_or_default();
    let Some(mut widget) = s.widgets.get(&id).cloned() else {
        return Err(s.refusal("widget_not_found"));
    };
    if let Some(data) = p.get("chat_data").and_then(text) {
        widget["chat_data"] = json!(data);
    }
    let mut m = bot_message(s, "sendSharedWidget", chat);
    m["widget"] = widget;
    if !caption.is_empty() {
        m["caption"] = json!(caption);
    }
    finish(s, chat, m, reply, p)
}

/// The items of the list parameter `field`, each an object.
fn items(
    s: &mut Store,
    method: &str,
    p: &Map<String, Value>,
    field: &str,
) -> Result<Vec<Value>, Answer> {
    match structured(&p[field]) {
        Value::Array(items) if items.iter().all(Value::is_object) => Ok(items),
        _ => Err(s.malformed(method, &format!("{field} is not a list of objects"))),
    }
}

/// The file an item of a media list names in its `media` and holds it as a `kind` object:
/// `(kind, object)`.
fn media_item(
    s: &mut Store,
    method: &str,
    item: &Value,
    files: &[SeenFile],
) -> Result<(String, Value), Answer> {
    let Some(kind) = item["type"].as_str() else {
        return Err(s.malformed(method, "an item of media has no type"));
    };
    let Some(value) = item["media"].as_str() else {
        return Err(s.malformed(method, "an item of media has no media"));
    };
    if !matches!(
        kind,
        "photo" | "video" | "audio" | "document" | "animation" | "live_photo"
    ) {
        return Err(s.malformed(method, &format!("an item of media of type `{kind}`")));
    }
    let held = resolve(s, method, kind, value, files)?;
    let mut object = file_object(s, kind, &held);
    if kind == "live_photo" {
        if let Some(photo) = item["photo"].as_str() {
            let cover = resolve(s, method, "photo", photo, files)?;
            object["photo"] = photo_sizes(s, &cover);
        }
    }
    Ok((kind.to_string(), object))
}

fn send_paid_media(s: &mut Store, p: &Map<String, Value>, files: &[SeenFile]) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    let caption = caption_of(s, "sendPaidMedia", p)?;
    let list = items(s, "sendPaidMedia", p, "media")?;
    if !(1..=10).contains(&list.len()) {
        return Err(s.refusal("paid_media_size"));
    }
    let reply = replied(s, "sendPaidMedia", chat, p)?;
    let mut paid = Vec::new();
    for item in &list {
        let (kind, object) = media_item(s, "sendPaidMedia", item, files)?;
        paid.push(json!({"type": kind.as_str(), kind.clone(): object}));
    }
    let mut m = bot_message(s, "sendPaidMedia", chat);
    m["paid_media"] = json!({"star_count": p.get("star_count").and_then(int).unwrap_or(0),
                             "paid_media": paid});
    if !caption.is_empty() {
        m["caption"] = json!(caption);
    }
    finish(s, chat, m, reply, p)
}

fn send_media_group(s: &mut Store, p: &Map<String, Value>, files: &[SeenFile]) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    let list = items(s, "sendMediaGroup", p, "media")?;
    if !GROUP_ITEMS.contains(&list.len()) {
        return Err(s.refusal("media_group_size"));
    }
    let mut reply = replied(s, "sendMediaGroup", chat, p)?;
    s.minted += 1;
    let group = format!("13500000000{:06}", s.minted);
    let mut sent = Vec::new();
    for item in &list {
        let caption = item.get("caption").and_then(text).unwrap_or_default();
        if utf16_len(&caption) > 1024 {
            let why = format!("a caption of {} UTF-16 units", utf16_len(&caption));
            return Err(s.invalid("sendMediaGroup", "caption_too_long", &why));
        }
        let (kind, object) = media_item(s, "sendMediaGroup", item, files)?;
        let mut m = base_message(s, s.template("sendMediaGroup")[0].clone(), chat);
        if let Some(o) = m.as_object_mut() {
            for own in ["photo", "video", "audio", "document", "caption"] {
                o.remove(own);
            }
        }
        m["media_group_id"] = json!(group);
        m[kind] = object;
        if !caption.is_empty() {
            m["caption"] = json!(caption);
        }
        // Telegram replies with the first message of the group only.
        sent.push(hold(s, chat, m, reply.take()));
    }
    Ok(Value::Array(sent))
}

/// A number parameter: a JSON number, or a form's digits.
fn float(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

/// The location `p` gives by its coordinates and what it says of them.
fn location_of(s: &mut Store, method: &str, p: &Map<String, Value>) -> Result<Value, Answer> {
    let (Some(latitude), Some(longitude)) = (float(p.get("latitude")), float(p.get("longitude")))
    else {
        return Err(s.malformed(method, "latitude and longitude are not numbers"));
    };
    let mut location = json!({"latitude": latitude, "longitude": longitude});
    if let Some(accuracy) = float(p.get("horizontal_accuracy")) {
        location["horizontal_accuracy"] = json!(accuracy);
    }
    for field in ["live_period", "heading", "proximity_alert_radius"] {
        if let Some(n) = p.get(field).and_then(int) {
            location[field] = json!(n);
        }
    }
    Ok(location)
}

fn send_location(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    let location = location_of(s, "sendLocation", p)?;
    let reply = replied(s, "sendLocation", chat, p)?;
    let mut m = bot_message(s, "sendLocation", chat);
    m["location"] = location;
    finish(s, chat, m, reply, p)
}

fn send_venue(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    let location = location_of(s, "sendVenue", p)?;
    let reply = replied(s, "sendVenue", chat, p)?;
    let mut venue = json!({"location": location,
                           "title": p.get("title").and_then(text).unwrap_or_default(),
                           "address": p.get("address").and_then(text).unwrap_or_default()});
    for field in [
        "foursquare_id",
        "foursquare_type",
        "google_place_id",
        "google_place_type",
    ] {
        if let Some(value) = p.get(field).and_then(text) {
            venue[field] = json!(value);
        }
    }
    let mut m = bot_message(s, "sendVenue", chat);
    m["location"] = venue["location"].clone();
    m["venue"] = venue;
    finish(s, chat, m, reply, p)
}

fn send_contact(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    let reply = replied(s, "sendContact", chat, p)?;
    let mut contact = json!({"phone_number": p.get("phone_number").and_then(text).unwrap_or_default(),
                             "first_name": p.get("first_name").and_then(text).unwrap_or_default()});
    for field in ["last_name", "vcard"] {
        if let Some(value) = p.get(field).and_then(text) {
            contact[field] = json!(value);
        }
    }
    let mut m = bot_message(s, "sendContact", chat);
    m["contact"] = contact;
    finish(s, chat, m, reply, p)
}

/// The `PollMedia` an `InputPollMedia` or an `InputPollOptionMedia` is: the file it names held
/// under the field of its type, or the place, the venue or the link it is.
fn poll_media(
    s: &mut Store,
    method: &str,
    input: &Value,
    files: &[SeenFile],
) -> Result<Value, Answer> {
    let input = structured(input);
    let Some(kind) = input["type"].as_str() else {
        return Err(s.malformed(method, "a poll's media has no type"));
    };
    let place = |input: &Value| {
        let mut location = json!({"latitude": input["latitude"], "longitude": input["longitude"]});
        if !input["horizontal_accuracy"].is_null() {
            location["horizontal_accuracy"] = input["horizontal_accuracy"].clone();
        }
        location
    };
    let object = match kind {
        "location" => place(&input),
        "venue" => {
            let mut venue = json!({"location": place(&input), "title": input["title"],
                                   "address": input["address"]});
            for field in [
                "foursquare_id",
                "foursquare_type",
                "google_place_id",
                "google_place_type",
            ] {
                if !input[field].is_null() {
                    venue[field] = input[field].clone();
                }
            }
            venue
        }
        "link" => json!({"url": input["url"]}),
        "photo" | "video" | "animation" | "audio" | "document" | "live_photo" | "sticker" => {
            let Some(value) = input["media"].as_str() else {
                return Err(s.malformed(method, "a poll's media names no file"));
            };
            let held = resolve(s, method, kind, value, files)?;
            if kind == "sticker" {
                json!({"file_id": held.file_id, "file_unique_id": held.unique,
                       "type": "regular", "width": 512, "height": 512,
                       "is_animated": false, "is_video": false, "file_size": held.size})
            } else {
                let mut object = file_object(s, kind, &held);
                if let (Some(photo), "live_photo") = (input["photo"].as_str(), kind) {
                    let cover = resolve(s, method, "photo", photo, files)?;
                    object["photo"] = photo_sizes(s, &cover);
                }
                object
            }
        }
        other => {
            return Err(s.malformed(method, &format!("a poll's media of type `{other}`")));
        }
    };
    Ok(json!({ kind: object }))
}

fn send_poll(s: &mut Store, p: &Map<String, Value>, files: &[SeenFile]) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    let reply = replied(s, "sendPoll", chat, p)?;
    let options = match structured(&p["options"]) {
        Value::Array(options) => options,
        _ => return Err(s.malformed("sendPoll", "options is not a list")),
    };
    let mut held = Vec::new();
    for (n, option) in options.iter().enumerate() {
        // An option is an `InputPollOption`, or only its text.
        let (label, rest) = match option {
            Value::String(label) => (label.clone(), Value::Null),
            other => (
                other["text"].as_str().unwrap_or_default().to_string(),
                other.clone(),
            ),
        };
        let mut shown = json!({"persistent_id": n.to_string(), "text": label, "voter_count": 0});
        if !rest["text_entities"].is_null() {
            shown["text_entities"] = rest["text_entities"].clone();
        }
        if !rest["media"].is_null() {
            shown["media"] = poll_media(s, "sendPoll", &rest["media"], files)?;
        }
        held.push(shown);
    }
    s.minted += 1;
    let mut poll = json!({
        "id": format!("5195512738{:09}", s.minted),
        "question": p.get("question").and_then(text).unwrap_or_default(),
        "options": held,
        "total_voter_count": 0,
        "is_closed": flag(p.get("is_closed")),
        "is_anonymous": p.get("is_anonymous").is_none_or(|v| flag(Some(v))),
        "type": p.get("type").and_then(text).unwrap_or_else(|| "regular".into()),
        "allows_multiple_answers": flag(p.get("allows_multiple_answers")),
        "allows_revoting": flag(p.get("allows_revoting")),
        "members_only": flag(p.get("members_only")),
    });
    for field in [
        "question_entities",
        "country_codes",
        "correct_option_ids",
        "explanation_entities",
        "description_entities",
    ] {
        if let Some(value) = p.get(field) {
            poll[field] = structured(value);
        }
    }
    for field in ["explanation", "description"] {
        if let Some(value) = p.get(field).and_then(text) {
            poll[field] = json!(value);
        }
    }
    for field in ["open_period", "close_date"] {
        if let Some(n) = p.get(field).and_then(int) {
            poll[field] = json!(n);
        }
    }
    // The poll's own media and its explanation's are `PollMedia`, each holding the file by kind.
    for field in ["media", "explanation_media"] {
        if let Some(input) = p.get(field) {
            poll[field] = poll_media(s, "sendPoll", input, files)?;
        }
    }
    let mut m = bot_message(s, "sendPoll", chat);
    m["poll"] = poll;
    finish(s, chat, m, reply, p)
}

/// The `Checklist` an `InputChecklist` makes, which a send holds and an edit replaces.
fn checklist_of(s: &mut Store, method: &str, input: &Value) -> Result<Value, Answer> {
    let input = structured(input);
    let (Some(title), Some(tasks)) = (input["title"].as_str(), input["tasks"].as_array()) else {
        return Err(s.malformed(method, "checklist has no title or tasks"));
    };
    let mut checklist = json!({
        "title": title,
        "tasks": tasks.iter().map(|t| {
            let mut task = json!({"id": t["id"], "text": t["text"]});
            if !t["text_entities"].is_null() {
                task["text_entities"] = t["text_entities"].clone();
            }
            task
        }).collect::<Vec<_>>(),
    });
    for field in [
        "title_entities",
        "others_can_add_tasks",
        "others_can_mark_tasks_as_done",
    ] {
        if !input[field].is_null() {
            checklist[field] = input[field].clone();
        }
    }
    Ok(checklist)
}

fn send_checklist(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    let checklist = checklist_of(s, "sendChecklist", &p["checklist"])?;
    let reply = replied(s, "sendChecklist", chat, p)?;
    let mut m = bot_message(s, "sendChecklist", chat);
    m["checklist"] = checklist;
    finish(s, chat, m, reply, p)
}

fn send_dice(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    let emoji = p
        .get("emoji")
        .and_then(text)
        .unwrap_or_else(|| DICE[0].0.into());
    let Some((_, faces)) = DICE.iter().find(|(e, _)| *e == emoji) else {
        return Err(s.refusal("dice_emoji_invalid"));
    };
    let reply = replied(s, "sendDice", chat, p)?;
    let mut m = bot_message(s, "sendDice", chat);
    let value = 1 + m["message_id"].as_i64().unwrap_or_default() % faces;
    m["dice"] = json!({"emoji": emoji, "value": value});
    finish(s, chat, m, reply, p)
}

/// Hold the draft, the chat's own streaming of a message the bot has not sent.
fn send_message_draft(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    let Some(draft) = p.get("draft_id").and_then(int) else {
        return Err(s.malformed("sendMessageDraft", "draft_id is not an integer"));
    };
    s.drafts.insert((chat, draft), Value::Object(p.clone()));
    Ok(json!(true))
}

/// The chat a rich message goes to: `chat_id`, or else the chat of the callback query an
/// ephemeral reply answers.
fn rich_chat(s: &mut Store, p: &Map<String, Value>) -> Result<i64, Answer> {
    if let Some(chat) = p.get("chat_id") {
        return s.chat(chat);
    }
    let query = p
        .get("ephemeral_message_parameters")
        .map(structured)
        .and_then(|params| params["callback_query_id"].as_str().map(str::to_string));
    let Some(query) = query else {
        return Err(s.malformed(
            "sendRichMessage",
            "chat_id is required unless the message is an ephemeral reply to a callback query",
        ));
    };
    match s.callbacks.get(&query).and_then(|q| q.chat) {
        Some(chat) => Ok(chat),
        None => Err(s.refusal("query_too_old")),
    }
}

/// The `InputRichMessage` in `p`, refused unless it holds exactly one of `html`, `markdown` and
/// `blocks`, as Telegram refuses it.
fn rich_input_of(s: &mut Store, method: &str, p: &Map<String, Value>) -> Result<Value, Answer> {
    let rich = structured(&p["rich_message"]);
    let Some(fields) = rich.as_object() else {
        return Err(s.malformed(method, "rich_message is not an object"));
    };
    let given = ["html", "markdown", "blocks"]
        .into_iter()
        .filter(|field| fields.get(*field).is_some_and(|value| !value.is_null()))
        .count();
    if given != 1 {
        return Err(s.refusal("rich_message_invalid"));
    }
    Ok(rich)
}

/// Send a rich message: its `media` items resolved as files (an `attach://` part, a file id the
/// fake holds or a URL), the message held as any send is, and the `InputRichMessage` it was made
/// from kept beside it.
fn send_rich_message(s: &mut Store, p: &Map<String, Value>, files: &[SeenFile]) -> Outcome {
    let method = "sendRichMessage";
    let chat = rich_chat(s, p)?;
    let rich = rich_input_of(s, method, p)?;
    for item in rich["media"].as_array().into_iter().flatten() {
        let (Some(_), Some(kind), Some(value)) = (
            item["id"].as_str(),
            item["media"]["type"].as_str(),
            item["media"]["media"].as_str(),
        ) else {
            return Err(s.malformed(method, "a media item has no id, type or media"));
        };
        resolve(s, method, kind, value, files)?;
    }
    let reply = replied(s, method, chat, p)?;
    let mut m = bot_message(s, method, chat);
    if let Some(rtl) = rich.get("is_rtl") {
        m["rich_message"]["is_rtl"] = rtl.clone();
    }
    let sent = finish(s, chat, m, reply, p)?;
    let key = match sent["receiver_user"]["id"].as_i64() {
        Some(receiver) => (
            chat,
            receiver,
            sent["ephemeral_message_id"].as_i64().unwrap_or_default(),
        ),
        None => (chat, 0, sent["message_id"].as_i64().unwrap_or_default()),
    };
    s.rich_inputs.insert(key, rich);
    Ok(sent)
}

/// Hold the draft of a rich message, as `send_message_draft` holds one; Telegram refuses a
/// `draft_id` of 0.
fn send_rich_message_draft(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    let Some(draft) = p.get("draft_id").and_then(int) else {
        return Err(s.malformed("sendRichMessageDraft", "draft_id is not an integer"));
    };
    if draft == 0 {
        return Err(s.refusal("draft_id_invalid"));
    }
    s.drafts.insert((chat, draft), Value::Object(p.clone()));
    Ok(json!(true))
}

/// The hash fields a Passport error of each `source` must carry beside its `type` and
/// `message`.
const PASSPORT_SOURCES: &[(&str, &[&str])] = &[
    ("data", &["field_name", "data_hash"]),
    ("front_side", &["file_hash"]),
    ("reverse_side", &["file_hash"]),
    ("selfie", &["file_hash"]),
    ("file", &["file_hash"]),
    ("files", &["file_hashes"]),
    ("translation_file", &["file_hash"]),
    ("translation_files", &["file_hashes"]),
    ("unspecified", &["element_hash"]),
];

/// What is wrong with the Passport error `error`, if anything: it needs a known `source`, a
/// `type` and a `message`, and the hash fields its `source` takes.
fn passport_error_problem(error: &Value) -> Option<String> {
    let Some(source) = error["source"].as_str() else {
        return Some("has no source".into());
    };
    let Some((_, hashes)) = PASSPORT_SOURCES.iter().find(|(word, _)| *word == source) else {
        return Some(format!(
            "has the source `{source}`, which is none of Telegram's"
        ));
    };
    for field in ["type", "message"].iter().chain(hashes.iter()) {
        let given = match &error[*field] {
            Value::String(text) => !text.is_empty(),
            Value::Array(list) => !list.is_empty() && list.iter().all(Value::is_string),
            _ => false,
        };
        if !given {
            return Some(format!("of source `{source}` has no `{field}`"));
        }
    }
    None
}

/// Hold the Passport errors for a user the bot has met, which replace the ones held; one that is
/// not shaped as its kind says is recorded as invalid.
fn set_passport_data_errors(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let user = s.user(p.get("user_id"))?;
    let errors = structured(&p["errors"]);
    let Some(errors) = errors.as_array() else {
        return Err(s.malformed("setPassportDataErrors", "errors is not a list"));
    };
    for (n, error) in errors.iter().enumerate() {
        if let Some(why) = passport_error_problem(error) {
            return Err(s.malformed("setPassportDataErrors", &format!("errors[{n}] {why}")));
        }
    }
    s.passport_errors.insert(user, errors.clone());
    Ok(json!(true))
}

/// Send the game a test seeded under `game_short_name`. The first button of a keyboard must
/// launch it, with `callback_game`.
fn send_game(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    let game = p
        .get("game_short_name")
        .and_then(text)
        .and_then(|name| s.games.get(&name).cloned());
    let Some(game) = game else {
        return Err(s.refusal("game_short_name_invalid"));
    };
    if let Some(markup) = keyboard(p) {
        if markup["inline_keyboard"][0][0]["callback_game"].is_null() {
            return Err(s.refusal("button_type_invalid"));
        }
    }
    let reply = replied(s, "sendGame", chat, p)?;
    let mut m = bot_message(s, "sendGame", chat);
    m["game"] = game;
    finish(s, chat, m, reply, p)
}

/// The game message `p` names as `setGameScore` and `getGameHighScores` take it: one the bot
/// sent, by `chat_id` and `message_id`, or an inline one.
fn game_message(
    s: &mut Store,
    method: &str,
    p: &Map<String, Value>,
) -> Result<GameMessage, Answer> {
    match edit_target(s, method, p)? {
        Edited::Inline => Ok(GameMessage::Inline(
            p.get("inline_message_id")
                .and_then(text)
                .unwrap_or_default(),
        )),
        Edited::Held(chat, id) => {
            if editable(s, chat, id)?.get("game").is_none() {
                return Err(s.refusal("cant_be_edited"));
            }
            Ok(GameMessage::Held(chat, id))
        }
    }
}

/// The text a game message shows of its scoreboard: a row to a player, best first.
fn scoreboard(s: &Store, game: &GameMessage) -> String {
    s.ranking(game)
        .iter()
        .enumerate()
        .map(|(at, (user, score))| {
            let name = s.users[user]["first_name"].as_str().unwrap_or_default();
            format!("{}. {name} - {score}", at + 1)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Set a player's score. Telegram refuses one that is not greater than the player's current
/// score unless `force`, and a negative one is recorded as invalid. A held message is answered
/// with the scoreboard in its text, unless `disable_edit_message`; an inline one with `true`.
fn set_game_score(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let method = "setGameScore";
    let game = game_message(s, method, p)?;
    let user = s.user(p.get("user_id"))?;
    let Some(score) = p.get("score").and_then(int) else {
        return Err(s.malformed(method, "score is not an integer"));
    };
    if score < 0 {
        return Err(s.malformed(method, "score is negative"));
    }
    let current = s
        .game_scores
        .get(&game)
        .and_then(|scores| scores.get(&user))
        .copied();
    if !flag(p.get("force")) && current.is_some_and(|current| score <= current) {
        return Err(s.refusal("score_not_modified"));
    }
    s.game_scores
        .entry(game.clone())
        .or_default()
        .insert(user, score);
    let GameMessage::Held(chat, id) = game else {
        return Ok(json!(true));
    };
    let mut m = s.messages[&(chat, id)].clone();
    if !flag(p.get("disable_edit_message")) {
        m["game"]["text"] = json!(scoreboard(s, &GameMessage::Held(chat, id)));
        m["edit_date"] = json!(now_secs());
        s.messages.insert((chat, id), m.clone());
    }
    Ok(m)
}

/// A player's score with their two closest neighbours on each side, and the top three, each row
/// with its 1-based position, as the page says the method currently answers.
fn get_game_high_scores(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let game = game_message(s, "getGameHighScores", p)?;
    let user = s.user(p.get("user_id"))?;
    let ranked = s.ranking(&game);
    let mut shown: BTreeSet<usize> = (0..ranked.len().min(3)).collect();
    if let Some(at) = ranked.iter().position(|(who, _)| *who == user) {
        shown.extend(at.saturating_sub(2)..=(at + 2).min(ranked.len() - 1));
    }
    Ok(Value::Array(
        shown
            .into_iter()
            .map(|at| {
                let (who, score) = ranked[at];
                json!({"position": at + 1, "user": s.users[&who], "score": score})
            })
            .collect(),
    ))
}

fn send_chat_action(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    s.chat(&p["chat_id"])?;
    match p.get("action").and_then(text) {
        Some(action) if CHAT_ACTIONS.contains(&action.as_str()) => Ok(json!(true)),
        _ => Err(s.refusal("action_invalid")),
    }
}

/// What the fake holds of a user's profile, `photos` or `audios`, sliced by `offset` and
/// `limit` as Telegram does.
fn profile(s: &mut Store, method: &str, p: &Map<String, Value>, field: &str) -> Outcome {
    let user = s.user(p.get("user_id"))?;
    let held = if field == "photos" {
        &s.profile_photos
    } else {
        &s.profile_audios
    };
    let all = held.get(&user).cloned().unwrap_or_default();
    let offset = p.get("offset").and_then(int).unwrap_or(0).max(0) as usize;
    let limit = p.get("limit").and_then(int).unwrap_or(100);
    if !(1..=100).contains(&limit) {
        return Err(s.malformed(method, "limit is not between 1 and 100"));
    }
    let page: Vec<Value> = all
        .iter()
        .skip(offset)
        .take(limit as usize)
        .cloned()
        .collect();
    Ok(json!({"total_count": all.len(), field: page}))
}

fn set_emoji_status(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let user = s.user(p.get("user_id"))?;
    s.statuses.insert(user, Value::Object(p.clone()));
    Ok(json!(true))
}

/// Ban, unban, restrict or promote a user of a chat, or set its custom title or tag, on the
/// member the fake holds: a chat and a user it knows, or Telegram's refusal of either.
fn change_member(s: &mut Store, method: &str, p: &Map<String, Value>) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    let user = s.user(p.get("user_id"))?;
    let mut member = s.members.get(&(chat, user)).cloned().unwrap_or_default();
    match method {
        "banChatMember" => {
            member = Member::with_status("kicked");
            member.until_date = p.get("until_date").and_then(int);
            if flag(p.get("revoke_messages")) {
                s.messages
                    .retain(|(c, _), m| !(*c == chat && m["from"]["id"] == user));
            }
        }
        // A kicked user is let back to join; any other is removed, unless `only_if_banned`.
        "unbanChatMember" => {
            if member.status == "kicked" || !flag(p.get("only_if_banned")) {
                member = Member::with_status("left");
            }
        }
        "restrictChatMember" => {
            let permissions = structured(&p["permissions"]);
            if !permissions.is_object() {
                return Err(s.malformed(method, "permissions is not a ChatPermissions"));
            }
            member = Member::with_status("restricted");
            member.permissions = Some(permissions);
            member.until_date = p.get("until_date").and_then(int);
        }
        // Every right false is a demotion.
        "promoteChatMember" => {
            let rights: Map<String, Value> = RIGHTS
                .iter()
                .filter_map(|r| p.get(*r).map(|v| (r.to_string(), json!(flag(Some(v))))))
                .collect();
            if rights.values().any(|v| *v == true) {
                member.status = "administrator".into();
                member.rights = Some(Value::Object(rights));
                member.permissions = None;
                member.until_date = None;
            } else {
                member = Member::with_status("member");
            }
        }
        "setChatAdministratorCustomTitle" => member.custom_title = text(&p["custom_title"]),
        _ => member.tag = p.get("tag").and_then(text).filter(|t| !t.is_empty()),
    }
    s.members.insert((chat, user), member);
    Ok(s.template(method))
}

/// Ban or unban a sender chat (a channel that posts as itself) in a chat the bot is in.
fn sender_chat(s: &mut Store, method: &str, p: &Map<String, Value>) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    let Some(sender) = p.get("sender_chat_id").and_then(int) else {
        return Err(s.malformed(method, "sender_chat_id is not an integer"));
    };
    if method == "banChatSenderChat" {
        s.banned_senders.insert((chat, sender));
    } else {
        s.banned_senders.remove(&(chat, sender));
    }
    Ok(s.template(method))
}

fn set_chat_permissions(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    let permissions = structured(&p["permissions"]);
    if !permissions.is_object() {
        return Err(s.malformed("setChatPermissions", "permissions is not a ChatPermissions"));
    }
    s.permissions.insert(chat, permissions);
    Ok(s.template("setChatPermissions"))
}

/// A fresh invite link, in the form of the recorded one.
fn new_link_url(s: &mut Store) -> String {
    s.minted += 1;
    let sample = s.template("exportChatInviteLink");
    let head = sample
        .as_str()
        .and_then(|link| link.split_once('+'))
        .map_or("https://t.me/", |(head, _)| head);
    format!("{head}+Fk{:010}Qz", s.minted)
}

/// Set on `link` the values `p` carries: the name, the dates, the limits, whether it creates a
/// join request, and a subscription's period and price.
fn set_link_values(link: &mut Value, p: &Map<String, Value>) {
    if let Some(name) = p.get("name").and_then(text) {
        link["name"] = json!(name);
    }
    for field in [
        "expire_date",
        "member_limit",
        "subscription_period",
        "subscription_price",
    ] {
        if let Some(n) = p.get(field).and_then(int) {
            link[field] = json!(n);
        }
    }
    if let Some(v) = p.get("creates_join_request") {
        link["creates_join_request"] = json!(flag(Some(v)));
    }
}

/// Telegram refuses a link that has a member limit and also asks to approve its joiners.
fn check_link(s: &Store, link: &Value) -> Result<(), Answer> {
    if link["member_limit"].is_number() && link["creates_join_request"] == true {
        return Err(s.refusal("link_limit_with_request"));
    }
    Ok(())
}

/// Export, create, edit or revoke an invite link of a chat the bot is in. An export makes a new
/// primary link, revoking the one before it, and answers its URL; the others answer the
/// `ChatInviteLink`. A link the chat does not hold is Telegram's refusal.
fn invite_link(s: &mut Store, method: &str, p: &Map<String, Value>) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    match method {
        "exportChatInviteLink" => {
            let url = new_link_url(s);
            let mut link = s.template("createChatInviteLink");
            link["invite_link"] = json!(url);
            link["is_primary"] = json!(true);
            let links = s.links.entry(chat).or_default();
            for old in links.iter_mut().filter(|l| l["is_primary"] == true) {
                old["is_primary"] = json!(false);
                old["is_revoked"] = json!(true);
            }
            links.push(link);
            Ok(json!(url))
        }
        "createChatInviteLink" | "createChatSubscriptionInviteLink" => {
            let period = p.get("subscription_period").and_then(int);
            if method == "createChatSubscriptionInviteLink" && period != Some(SUBSCRIPTION_PERIOD) {
                return Err(s.refusal("subscription_period_invalid"));
            }
            let mut link = s.template(method);
            link["invite_link"] = json!(new_link_url(s));
            set_link_values(&mut link, p);
            check_link(s, &link)?;
            s.links.entry(chat).or_default().push(link.clone());
            Ok(link)
        }
        _ => {
            let wanted = text(&p["invite_link"]).unwrap_or_default();
            let held = s.links.get(&chat).and_then(|links| {
                links
                    .iter()
                    .position(|l| l["invite_link"] == wanted)
                    .map(|at| (at, links[at].clone()))
            });
            let Some((at, mut link)) = held else {
                return Err(s.refusal("invite_link_not_found"));
            };
            if method == "revokeChatInviteLink" {
                link["is_revoked"] = json!(true);
            } else {
                set_link_values(&mut link, p);
                check_link(s, &link)?;
            }
            if let Some(links) = s.links.get_mut(&chat) {
                links[at] = link.clone();
            }
            Ok(link)
        }
    }
}

/// Settle the join request `user` sent to `chat`, which must be pending: an approved user
/// becomes a member.
fn settle(s: &mut Store, chat: i64, user: i64, approve: bool) -> Result<(), Answer> {
    if s.join_requests.remove(&(chat, user)).is_none() {
        return Err(s.refusal("join_request_missing"));
    }
    if approve {
        s.members.insert((chat, user), Member::default());
    }
    Ok(())
}

fn decide_join_request(s: &mut Store, method: &str, p: &Map<String, Value>) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    let user = s.user(p.get("user_id"))?;
    settle(s, chat, user, method == "approveChatJoinRequest")?;
    Ok(s.template(method))
}

/// Answer a join request query the fake issued and has not had answered, or show a Mini App for
/// it. `approve` and `decline` settle its request, which must still be pending; `queue` leaves
/// it. Any other id, and an answer after the first, is Telegram's refusal.
fn join_query(s: &mut Store, method: &str, p: &Map<String, Value>) -> Outcome {
    let id = text(&p["chat_join_request_query_id"]).unwrap_or_default();
    let query = match s.join_queries.get(&id) {
        Some(q) if q.answer.is_none() => q.clone(),
        _ => return Err(s.refusal("join_query_invalid")),
    };
    if method == "sendChatJoinRequestWebApp" {
        if let Some(q) = s.join_queries.get_mut(&id) {
            q.web_app = text(&p["web_app_url"]);
        }
        return Ok(s.template(method));
    }
    match text(&p["result"]).unwrap_or_default().as_str() {
        "approve" => settle(s, query.chat, query.user, true)?,
        "decline" => settle(s, query.chat, query.user, false)?,
        "queue" => {}
        _ => return Err(s.malformed(method, "result is none of approve, decline and queue")),
    }
    if let Some(q) = s.join_queries.get_mut(&id) {
        q.answer = Some(Value::Object(p.clone()));
    }
    Ok(s.template(method))
}

/// Set a chat's photo, title, description or group sticker set, or take the photo or the sticker
/// set off, on a chat the bot is in. Telegram refuses to change the photo or the title of a
/// private chat. The photo is a plain `InputFile`, so only an upload is one; it is held twice, as
/// the small size and the big, under minted file ids.
fn chat_settings(
    s: &mut Store,
    method: &str,
    p: &Map<String, Value>,
    files: &[SeenFile],
) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    let private = s.chats[&chat]["type"] == "private";
    if private && matches!(method, "setChatPhoto" | "deleteChatPhoto") {
        return Err(s.refusal("chat_photo_private"));
    }
    if private && method == "setChatTitle" {
        return Err(s.refusal("chat_title_private"));
    }
    match method {
        "setChatPhoto" => {
            let Some(upload) = files.iter().find(|f| f.field == "photo") else {
                return Err(s.malformed(method, "photo is not an upload"));
            };
            let small = hold_upload(s, method, "photo", upload)?;
            let big = hold_upload(s, method, "photo", upload)?;
            let state = s.settings.entry(chat).or_default();
            state.photo = Some(upload.bytes.clone());
            state.photo_files = Some([small.file_id, small.unique, big.file_id, big.unique]);
        }
        "deleteChatPhoto" => {
            let state = s.settings.entry(chat).or_default();
            state.photo = None;
            state.photo_files = None;
        }
        "setChatTitle" => {
            let title = text(&p["title"]).unwrap_or_default();
            if !(1..=128).contains(&title.chars().count()) {
                return Err(s.malformed(method, "title is not 1-128 characters"));
            }
            if let Some(held) = s.chats.get_mut(&chat) {
                held["title"] = json!(title);
            }
            s.settings.entry(chat).or_default().title = Some(title);
        }
        "setChatDescription" => {
            let description = p.get("description").and_then(text).unwrap_or_default();
            if description.chars().count() > 255 {
                return Err(s.malformed(method, "description is over 255 characters"));
            }
            s.settings.entry(chat).or_default().description =
                (!description.is_empty()).then_some(description);
        }
        "setChatStickerSet" => {
            let name = text(&p["sticker_set_name"]).unwrap_or_default();
            if name.is_empty() {
                return Err(s.malformed(method, "sticker_set_name is empty"));
            }
            s.settings.entry(chat).or_default().sticker_set = Some(name);
        }
        _ => s.settings.entry(chat).or_default().sticker_set = None,
    }
    Ok(s.template(method))
}

/// Pin a message, unpin one or the latest, or clear a list of pins, in a chat the bot is in. A
/// message is pinned in the topic it is in, else in the chat, where the General topic's are.
/// Telegram refuses to pin a message it does not hold, and a topic it does not know.
fn pin(s: &mut Store, method: &str, p: &Map<String, Value>) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    match method {
        "pinChatMessage" => {
            let Some(id) = p.get("message_id").and_then(int) else {
                return Err(s.malformed(method, "message_id is not an integer"));
            };
            if !s.messages.contains_key(&(chat, id)) {
                return Err(s.refusal("pin_not_found"));
            }
            let thread = s.topic_of(chat, id);
            let list = s.pin_list(chat, thread);
            if !list.contains(&id) {
                list.push(id);
            }
        }
        "unpinChatMessage" => {
            let id = match p.get("message_id") {
                Some(value) => match int(value) {
                    Some(id) => Some(id),
                    None => return Err(s.malformed(method, "message_id is not an integer")),
                },
                None if p.contains_key("business_connection_id") => {
                    return Err(
                        s.malformed(method, "message_id is required with business_connection_id")
                    );
                }
                // The most recent pinned message, by sending date.
                None => s
                    .pins
                    .get(&chat)
                    .into_iter()
                    .flatten()
                    .copied()
                    .max_by_key(|id| {
                        let date = s
                            .messages
                            .get(&(chat, *id))
                            .and_then(|m| m["date"].as_i64());
                        (date.unwrap_or(0), *id)
                    }),
            };
            if let Some(id) = id {
                if let Some(list) = s.pins.get_mut(&chat) {
                    list.retain(|pinned| *pinned != id);
                }
                for ((c, _), topic) in s.topics.iter_mut() {
                    if *c == chat {
                        topic.pinned.retain(|pinned| *pinned != id);
                    }
                }
            }
        }
        "unpinAllForumTopicMessages" => {
            let thread = s.thread(chat, p.get("message_thread_id"))?;
            s.pin_list(chat, Some(thread)).clear();
        }
        _ => s.pin_list(chat, None).clear(),
    }
    Ok(s.template(method))
}

/// Leave a chat: the fake no longer holds it, nor what it held of its settings, pins and topics,
/// so a later call is `chat not found`.
fn leave_chat(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    s.chats.remove(&chat);
    s.settings.remove(&chat);
    s.pins.remove(&chat);
    s.generals.remove(&chat);
    s.topics.retain(|(c, _), _| *c != chat);
    Ok(s.template("leaveChat"))
}

/// The `ChatFullInfo` of a chat the bot is in: the recorded one for its id, type and names, with
/// what the bot set on it and its most recent pinned message.
fn get_chat(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    let own = s.chats[&chat].clone();
    let mut info = s.template("getChat");
    for field in ["title", "username", "first_name", "last_name", "is_forum"] {
        if let Some(info) = info.as_object_mut() {
            info.remove(field);
        }
        if !own[field].is_null() {
            info[field] = own[field].clone();
        }
    }
    info["id"] = own["id"].clone();
    info["type"] = own["type"].clone();
    let state = s.settings.get(&chat).cloned().unwrap_or_default();
    if let Some(title) = state.title {
        info["title"] = json!(title);
    }
    if let Some(description) = state.description {
        info["description"] = json!(description);
    }
    if let Some([small, small_unique, big, big_unique]) = state.photo_files {
        info["photo"] = json!({"small_file_id": small, "small_file_unique_id": small_unique,
                               "big_file_id": big, "big_file_unique_id": big_unique});
    }
    if let Some(name) = state.sticker_set {
        info["sticker_set_name"] = json!(name);
    }
    if let Some(permissions) = s.permissions.get(&chat) {
        info["permissions"] = permissions.clone();
    }
    let latest = s
        .pins
        .get(&chat)
        .into_iter()
        .flatten()
        .copied()
        .max_by_key(|id| {
            let date = s
                .messages
                .get(&(chat, *id))
                .and_then(|m| m["date"].as_i64());
            (date.unwrap_or(0), *id)
        });
    if let Some(message) = latest.and_then(|id| s.messages.get(&(chat, id))) {
        info["pinned_message"] = message.clone();
    }
    Ok(info)
}

/// The `ChatMember` of `user` in `chat` as the fake holds them: a status, the user, and what the
/// status carries (an administrator's rights, a restricted user's permissions, a ban's or a
/// restriction's `until_date`, a custom title, a tag), flattened as the Bot API writes it.
fn chat_member(s: &Store, chat: i64, user: i64) -> Value {
    let held = s.members.get(&(chat, user)).cloned().unwrap_or_default();
    let mut member = Map::new();
    member.insert("status".into(), json!(held.status));
    member.insert("user".into(), s.users[&user].clone());
    match held.status.as_str() {
        "creator" => {
            member.insert("is_anonymous".into(), json!(false));
        }
        "administrator" => {
            member.insert("can_be_edited".into(), json!(false));
            for right in RIGHTS {
                let set = held.rights.as_ref().is_some_and(|r| r[*right] == true);
                member.insert(right.to_string(), json!(set));
            }
        }
        "restricted" => {
            member.insert("is_member".into(), json!(true));
            if let Some(permissions) = held.permissions.as_ref().and_then(Value::as_object) {
                member.extend(permissions.clone());
            }
            member.insert("until_date".into(), json!(held.until_date.unwrap_or(0)));
        }
        "kicked" => {
            member.insert("until_date".into(), json!(held.until_date.unwrap_or(0)));
        }
        _ => {}
    }
    if let Some(title) = &held.custom_title {
        member.insert("custom_title".into(), json!(title));
    }
    if let Some(tag) = &held.tag {
        member.insert("tag".into(), json!(tag));
    }
    Value::Object(member)
}

/// The administrators of a chat the bot is in (the bots among them only if asked for, bar the
/// bot itself), one member of it, or how many members it has: the users the bot has met that
/// have not left or been kicked.
fn chat_members(s: &mut Store, method: &str, p: &Map<String, Value>) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    match method {
        "getChatMember" => {
            let user = s.user(p.get("user_id"))?;
            Ok(chat_member(s, chat, user))
        }
        "getChatMemberCount" => {
            let count = s
                .users
                .keys()
                .filter(|user| {
                    !matches!(
                        s.members.get(&(chat, **user)).map(|m| m.status.as_str()),
                        Some("left" | "kicked")
                    )
                })
                .count();
            Ok(json!(count))
        }
        _ => {
            let bots = flag(p.get("return_bots"));
            let mut admins: Vec<i64> = s
                .members
                .iter()
                .filter(|((c, _), m)| {
                    *c == chat && ["administrator", "creator"].contains(&m.status.as_str())
                })
                .map(|((_, user), _)| *user)
                .filter(|user| {
                    s.users
                        .get(user)
                        .is_some_and(|u| bots || u["is_bot"] != true || *user == BOT_ID)
                })
                .collect();
            admins.sort_unstable();
            Ok(Value::Array(
                admins
                    .into_iter()
                    .map(|user| chat_member(s, chat, user))
                    .collect(),
            ))
        }
    }
}

/// The messages of a user's personal chat the fake holds, the last `limit` of them, oldest first.
fn personal_chat(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let user = s.user(p.get("user_id"))?;
    let limit = p.get("limit").and_then(int).unwrap_or(0);
    if !(1..=20).contains(&limit) {
        return Err(s.malformed(
            "getUserPersonalChatMessages",
            "limit is not between 1 and 20",
        ));
    }
    let held = s.personal.get(&user).cloned().unwrap_or_default();
    let skip = held.len().saturating_sub(limit as usize);
    Ok(Value::Array(held[skip..].to_vec()))
}

/// The boosts a user added to a chat the bot is in.
fn user_boosts(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    let user = s.user(p.get("user_id"))?;
    let boosts = s.boosts.get(&(chat, user)).cloned().unwrap_or_default();
    Ok(json!({"boosts": boosts}))
}

/// Refuse a topic name Telegram would: one of 1-128 characters is the only kind it takes.
fn topic_name(s: &mut Store, method: &str, name: &str) -> Result<(), Answer> {
    if (1..=128).contains(&name.chars().count()) {
        Ok(())
    } else {
        Err(s.malformed(method, "name is not 1-128 characters"))
    }
}

/// Create a forum topic, or edit, close, reopen or delete one the chat holds. A new topic is
/// named by the id of the service message that announces it. Telegram refuses a color of its
/// icon outside the six, a topic it does not know, an edit of a closed topic, and a close,
/// reopen or edit that changes nothing.
fn forum_topic(s: &mut Store, method: &str, p: &Map<String, Value>) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    if method == "createForumTopic" {
        let name = text(&p["name"]).unwrap_or_default();
        topic_name(s, method, &name)?;
        let icon_color = match p.get("icon_color") {
            None => ICON_COLORS[0],
            Some(color) => match int(color).filter(|c| ICON_COLORS.contains(c)) {
                Some(color) => color,
                None => return Err(s.refusal("icon_color_invalid")),
            },
        };
        let emoji = p
            .get("icon_custom_emoji_id")
            .and_then(text)
            .filter(|e| !e.is_empty());
        let thread = s.next_message_id(chat);
        let mut created = json!({"name": name, "icon_color": icon_color});
        if let Some(emoji) = &emoji {
            created["icon_custom_emoji_id"] = json!(emoji);
        }
        let announcement = json!({
            "message_id": thread,
            "from": s.template("sendMessage")["from"].clone(),
            "chat": s.chats[&chat].clone(),
            "date": now_secs(),
            "forum_topic_created": created,
        });
        s.messages.insert((chat, thread), announcement);
        s.topics.insert(
            (chat, thread),
            Topic {
                name: name.clone(),
                icon_color,
                icon_custom_emoji_id: emoji.clone(),
                closed: false,
                pinned: Vec::new(),
            },
        );
        let mut topic = s.template("createForumTopic");
        topic["message_thread_id"] = json!(thread);
        topic["name"] = json!(name);
        topic["icon_color"] = json!(icon_color);
        match emoji {
            Some(emoji) => topic["icon_custom_emoji_id"] = json!(emoji),
            None => {
                if let Some(topic) = topic.as_object_mut() {
                    topic.remove("icon_custom_emoji_id");
                }
            }
        }
        return Ok(topic);
    }
    let thread = s.thread(chat, p.get("message_thread_id"))?;
    let held = s.topics[&(chat, thread)].clone();
    let mut changed = held.clone();
    match method {
        "editForumTopic" => {
            if held.closed {
                return Err(s.refusal("topic_closed"));
            }
            if let Some(name) = p.get("name").and_then(text).filter(|n| !n.is_empty()) {
                topic_name(s, method, &name)?;
                changed.name = name;
            }
            if let Some(emoji) = p.get("icon_custom_emoji_id").and_then(text) {
                changed.icon_custom_emoji_id = (!emoji.is_empty()).then_some(emoji);
            }
        }
        "closeForumTopic" => changed.closed = true,
        "reopenForumTopic" => changed.closed = false,
        _ => {
            s.topics.remove(&(chat, thread));
            s.messages.retain(|(c, id), m| {
                !(*c == chat && (*id == thread || m["message_thread_id"] == thread))
            });
            if let Some(list) = s.pins.get_mut(&chat) {
                list.retain(|id| s.messages.contains_key(&(chat, *id)));
            }
            return Ok(s.template(method));
        }
    }
    if changed == held {
        return Err(s.refusal("topic_not_modified"));
    }
    s.topics.insert((chat, thread), changed);
    Ok(s.template(method))
}

/// Edit, close, reopen, hide or unhide the General topic of a chat the bot is in. Hiding it closes
/// it and reopening it unhides it, as the page says; Telegram refuses an edit of a closed one and
/// a change that changes nothing.
fn general_topic(s: &mut Store, method: &str, p: &Map<String, Value>) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    let held = s.generals.get(&chat).cloned().unwrap_or_default();
    let mut changed = held.clone();
    match method {
        "editGeneralForumTopic" => {
            if held.closed {
                return Err(s.refusal("topic_closed"));
            }
            let name = text(&p["name"]).unwrap_or_default();
            topic_name(s, method, &name)?;
            changed.name = name;
        }
        "closeGeneralForumTopic" => changed.closed = true,
        "reopenGeneralForumTopic" => {
            changed.closed = false;
            changed.hidden = false;
        }
        "hideGeneralForumTopic" => {
            changed.hidden = true;
            changed.closed = true;
        }
        _ => changed.hidden = false,
    }
    if changed == held {
        return Err(s.refusal("topic_not_modified"));
    }
    s.generals.insert(chat, changed);
    Ok(s.template(method))
}

/// The bot as `getMe` gives it: the recorded `BotFullInfo`, with the settings `setMySettings`
/// changed. Only what `BotFullInfo` holds is reflected, and an empty inline placeholder is the
/// default one, which it leaves out.
fn bot_info(s: &Store) -> Value {
    let mut info = s.template("getMe");
    for (name, value) in &s.bot_settings {
        if name == "inline_query_placeholder" {
            match value.as_str() {
                Some(placeholder) if !placeholder.is_empty() => info[name.as_str()] = value.clone(),
                _ => {
                    if let Some(fields) = info.as_object_mut() {
                        fields.remove(name.as_str());
                    }
                }
            }
        } else if info.get(name.as_str()).is_some() {
            info[name.as_str()] = value.clone();
        }
    }
    info
}

/// The managed bot `user_id` names, one this bot manages, or the refusal for one it does not.
fn managed_user(s: &Store, p: &Map<String, Value>) -> Result<i64, Answer> {
    match p
        .get("user_id")
        .and_then(int)
        .filter(|id| s.managed.contains_key(id))
    {
        Some(id) => Ok(id),
        None => Err(s.refusal("managed_bot_not_found")),
    }
}

/// The token of a bot this bot manages.
fn get_managed_bot_token(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let user = managed_user(s, p)?;
    Ok(json!(s.managed[&user].token))
}

/// Revoke the token of a managed bot and mint another, which differs from every one before it.
fn replace_managed_bot_token(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let user = managed_user(s, p)?;
    s.minted += 1;
    let sample = s.template("replaceManagedBotToken");
    let secret = sample
        .as_str()
        .and_then(|token| token.split_once(':'))
        .map_or("", |(_, secret)| secret);
    let kept = secret.get(..secret.len().saturating_sub(8)).unwrap_or("");
    let token = format!("{user}:{kept}{:08}", s.minted);
    if let Some(bot) = s.managed.get_mut(&user) {
        bot.token = token.clone();
    }
    Ok(json!(token))
}

/// Who may use a managed bot, as a `BotAccessSettings`.
fn get_managed_bot_access_settings(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let user = managed_user(s, p)?;
    let bot = &s.managed[&user];
    let mut settings = s.template("getManagedBotAccessSettings");
    settings["is_access_restricted"] = json!(bot.is_access_restricted);
    if !bot.added_users.is_empty() {
        settings["added_users"] = json!(bot.added_users);
    }
    Ok(settings)
}

/// Restrict a managed bot to its owner and the users `added_user_ids` names, at most ten, each
/// one the bot has met. The list is ignored while the access is not restricted.
fn set_managed_bot_access_settings(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let user = managed_user(s, p)?;
    let restricted = flag(p.get("is_access_restricted"));
    let ids = p.get("added_user_ids").map(structured);
    let ids = ids.as_ref().and_then(Value::as_array).cloned();
    if ids.as_ref().is_some_and(|ids| ids.len() > MAX_ADDED_USERS) {
        return Err(s.refusal("added_users_too_many"));
    }
    let mut added = Vec::new();
    for id in ids.unwrap_or_default() {
        let id = s.user(Some(&id))?;
        added.push(s.users[&id].clone());
    }
    let bot = s.managed.get_mut(&user).expect("a managed bot");
    bot.is_access_restricted = restricted;
    if restricted {
        bot.added_users = added;
    }
    Ok(s.template("setManagedBotAccessSettings"))
}

/// Change the settings of the bot: the ones sent, the others staying. Telegram takes only 0, 1,
/// 10, 100 and 1000 as the share of chosen inline results, and the three words of the callback
/// query mode. A refusal changes nothing.
fn set_my_settings(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    if let Some(value) = p.get("inline_feedback_share_denominator") {
        match int(value) {
            Some(0 | 1 | 10 | 100 | 1000) => {}
            Some(_) => return Err(s.refusal("feedback_denominator_invalid")),
            None => {
                return Err(s.malformed(
                    "setMySettings",
                    "inline_feedback_share_denominator is no integer",
                ))
            }
        }
    }
    if let Some(mode) = p.get("callback_query_mode").and_then(Value::as_str) {
        if !matches!(mode, "default" | "auto" | "inline") {
            return Err(s.malformed(
                "setMySettings",
                "callback_query_mode is none of default, auto and inline",
            ));
        }
    }
    for (name, value) in p {
        let typed = match name.as_str() {
            n if MY_FLAGS.contains(&n) => json!(flag(Some(value))),
            "inline_feedback_share_denominator" => json!(int(value)),
            _ => json!(text(value)),
        };
        s.bot_settings.insert(name.clone(), typed);
    }
    Ok(s.template("setMySettings"))
}

/// A `BotCommandScope` as a key: its type with its chat and its user.
fn scope_key_of(scope: &Value) -> String {
    let part = |field: &str| match &scope[field] {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    format!(
        "{}|{}|{}",
        scope["type"].as_str().unwrap_or("default"),
        part("chat_id"),
        part("user_id")
    )
}

/// The scope a command call names, default when it names none: one of the seven kinds, with the
/// chat of a chat kind a chat the bot is in and the user of `chat_member`.
fn command_scope(s: &mut Store, method: &str, p: &Map<String, Value>) -> Result<Value, Answer> {
    let scope = p
        .get("scope")
        .map_or_else(|| json!({"type": "default"}), structured);
    let Some(kind) = scope["type"]
        .as_str()
        .filter(|kind| COMMAND_SCOPES.contains(kind))
    else {
        return Err(s.malformed(method, "scope.type is none of the seven kinds"));
    };
    if matches!(kind, "chat" | "chat_administrators" | "chat_member") {
        s.chat(&scope["chat_id"])?;
    }
    if kind == "chat_member" && int(&scope["user_id"]).is_none() {
        return Err(s.malformed(method, "scope.user_id is required for chat_member"));
    }
    Ok(scope)
}

/// The language code of a call: `""` for every language.
fn language_code(p: &Map<String, Value>) -> String {
    p.get("language_code").and_then(text).unwrap_or_default()
}

/// Set the bot's commands for a scope and a language. Telegram takes at most 100; an empty list
/// is none.
fn set_my_commands(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let scope = command_scope(s, "setMyCommands", p)?;
    let commands = structured(&p["commands"]);
    let Some(list) = commands.as_array() else {
        return Err(s.malformed("setMyCommands", "commands is no list"));
    };
    if list.len() > MAX_COMMANDS {
        return Err(s.refusal("commands_too_many"));
    }
    let sample = s.template("getMyCommands")[0].clone();
    let mut held = Vec::new();
    for command in list {
        let (Some(name), Some(description)) =
            (command["command"].as_str(), command["description"].as_str())
        else {
            return Err(s.malformed("setMyCommands", "a command has no command and description"));
        };
        let mut object = sample.clone();
        object["command"] = json!(name);
        object["description"] = json!(description);
        if let Some(ephemeral) = command.get("is_ephemeral") {
            object["is_ephemeral"] = ephemeral.clone();
        }
        held.push(object);
    }
    let key = (scope_key_of(&scope), language_code(p));
    if held.is_empty() {
        s.commands.remove(&key);
    } else {
        s.commands.insert(key, held);
    }
    Ok(s.template("setMyCommands"))
}

/// Delete the commands of a scope and a language.
fn delete_my_commands(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let scope = command_scope(s, "deleteMyCommands", p)?;
    s.commands.remove(&(scope_key_of(&scope), language_code(p)));
    Ok(s.template("deleteMyCommands"))
}

/// The commands of a scope and a language: the list set, empty if none is.
fn get_my_commands(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let scope = command_scope(s, "getMyCommands", p)?;
    let held = s
        .commands
        .get(&(scope_key_of(&scope), language_code(p)))
        .cloned()
        .unwrap_or_default();
    Ok(Value::Array(held))
}

/// The field of the bot's name, description or short description that a method sets or gets,
/// the most characters Telegram takes of it, and the refusal for more.
fn text_kind(method: &str) -> (&'static str, usize, &'static str) {
    match method {
        "setMyName" | "getMyName" => ("name", MAX_NAME, "name_too_long"),
        "setMyDescription" | "getMyDescription" => {
            ("description", MAX_DESCRIPTION, "description_too_long")
        }
        _ => (
            "short_description",
            MAX_SHORT_DESCRIPTION,
            "short_description_too_long",
        ),
    }
}

/// Set the name, description or short description of the bot for a language; an empty one
/// removes the dedicated text of that language.
fn set_my_text(s: &mut Store, method: &str, p: &Map<String, Value>) -> Outcome {
    let (field, most, refusal) = text_kind(method);
    let value = p.get(field).and_then(text).unwrap_or_default();
    if value.chars().count() > most {
        return Err(s.refusal(refusal));
    }
    let key = (field, language_code(p));
    if value.is_empty() {
        s.texts.remove(&key);
    } else {
        s.texts.insert(key, value);
    }
    Ok(s.template(method))
}

/// The name, description or short description of the bot for a language: the dedicated one, else
/// the one for every language, else the recorded one.
fn get_my_text(s: &mut Store, method: &str, p: &Map<String, Value>) -> Outcome {
    let (field, _, _) = text_kind(method);
    let held = s
        .texts
        .get(&(field, language_code(p)))
        .or_else(|| s.texts.get(&(field, String::new())))
        .cloned();
    let mut result = s.template(method);
    if let Some(held) = held {
        result[field] = json!(held);
    }
    Ok(result)
}

/// The profile photo the `photo` of `method` is: an `InputProfilePhotoStatic` or an
/// `InputProfilePhotoAnimated`, its file an `attach://` part, a file id the fake holds or a URL.
fn input_profile_photo(
    s: &mut Store,
    method: &str,
    p: &Map<String, Value>,
    files: &[SeenFile],
) -> Result<ProfilePhoto, Answer> {
    let photo = structured(&p["photo"]);
    let animated = match photo["type"].as_str() {
        Some("static") => false,
        Some("animated") => true,
        _ => {
            return Err(s.malformed(method, "photo.type is neither static nor animated"));
        }
    };
    let field = if animated { "animation" } else { "photo" };
    let Some(value) = photo[field].as_str() else {
        return Err(s.malformed(method, &format!("photo.{field} is no file")));
    };
    let held = resolve(s, method, field, value, files)?;
    let bytes = s
        .files
        .get(&held.file_id)
        .map(|f| f.bytes.clone())
        .unwrap_or_default();
    Ok(ProfilePhoto {
        animated,
        file_id: held.file_id,
        bytes,
        main_frame_timestamp: float(photo.get("main_frame_timestamp")),
    })
}

/// Set the bot's profile photo.
fn set_my_profile_photo(s: &mut Store, p: &Map<String, Value>, files: &[SeenFile]) -> Outcome {
    let method = "setMyProfilePhoto";
    s.profile_photo = Some(input_profile_photo(s, method, p, files)?);
    Ok(s.template(method))
}

/// Take the bot's profile photo off.
fn remove_my_profile_photo(s: &mut Store) -> Outcome {
    s.profile_photo = None;
    Ok(s.template("removeMyProfilePhoto"))
}

/// The private chat a menu button call names, or `None` for the default button. Telegram does not
/// know a chat that is no private chat of the bot.
fn menu_chat(s: &Store, p: &Map<String, Value>) -> Result<Option<i64>, Answer> {
    let Some(value) = p.get("chat_id") else {
        return Ok(None);
    };
    let chat = s.chat(value)?;
    if s.chats[&chat]["type"] == "private" {
        Ok(Some(chat))
    } else {
        Err(s.refusal("chat_not_found"))
    }
}

/// The menu button the bot shows in a chat: its own, else the default one, else the recorded one.
fn menu_button_of(s: &Store, chat: Option<i64>) -> Value {
    chat.and_then(|chat| s.menu_buttons.get(&Some(chat)))
        .or_else(|| s.menu_buttons.get(&None))
        .cloned()
        .unwrap_or_else(|| s.template("getChatMenuButton"))
}

/// Set the menu button of a private chat, or the default one, to a `MenuButton`: commands,
/// default, or a Mini App with its text and URL. None sent is the default button, which in a chat
/// is the bot's default one.
fn set_chat_menu_button(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let method = "setChatMenuButton";
    let chat = menu_chat(s, p)?;
    let button = match p.get("menu_button").map(structured) {
        None => json!({"type": "default"}),
        Some(button) => match button["type"].as_str() {
            Some(kind @ ("commands" | "default")) => json!({"type": kind}),
            Some("web_app") => {
                let (Some(label), Some(url)) =
                    (button["text"].as_str(), button["web_app"]["url"].as_str())
                else {
                    return Err(s.malformed(method, "a web_app button has no text and URL"));
                };
                json!({"type": "web_app", "text": label, "web_app": {"url": url}})
            }
            _ => {
                return Err(s.malformed(method, "menu_button.type is none of the three kinds"));
            }
        },
    };
    // A `MenuButtonDefault` for a chat is that chat showing the bot's default button again.
    if chat.is_some() && button["type"] == "default" {
        s.menu_buttons.remove(&chat);
    } else {
        s.menu_buttons.insert(chat, button);
    }
    Ok(s.template(method))
}

/// The menu button of a private chat, or the default one.
fn get_chat_menu_button(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let chat = menu_chat(s, p)?;
    Ok(menu_button_of(s, chat))
}

/// Set the default administrator rights the bot asks for in groups, or in channels, to the
/// rights sent over none granted; none sent clears them.
fn set_my_default_administrator_rights(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let method = "setMyDefaultAdministratorRights";
    let channels = flag(p.get("for_channels"));
    match p.get("rights").map(structured) {
        None => {
            s.admin_rights.remove(&channels);
        }
        Some(rights) => {
            let Some(given) = rights.as_object() else {
                return Err(s.malformed(method, "rights is no object"));
            };
            if let Some(name) = given.keys().find(|name| !RIGHTS.contains(&name.as_str())) {
                return Err(s.malformed(method, &format!("`{name}` is no administrator right")));
            }
            let mut held = s.template("getMyDefaultAdministratorRights");
            for (name, value) in given {
                held[name.as_str()] = json!(flag(Some(value)));
            }
            s.admin_rights.insert(channels, held);
        }
    }
    Ok(s.template(method))
}

/// The default administrator rights of the bot in groups, or in channels: none granted if it set
/// none.
fn get_my_default_administrator_rights(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let channels = flag(p.get("for_channels"));
    Ok(s.admin_rights
        .get(&channels)
        .cloned()
        .unwrap_or_else(|| s.template("getMyDefaultAdministratorRights")))
}

/// What a verification call carries.
fn verification_of(p: &Map<String, Value>) -> Verification {
    Verification {
        custom_description: p.get("custom_description").and_then(text),
        parse_mode: p.get("custom_description_parse_mode").and_then(text),
        entities: p.get("custom_description_entities").map(structured),
    }
}

/// Verify a user the bot has met.
fn verify_user(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let user = s.user(p.get("user_id"))?;
    s.verified.users.insert(user, verification_of(p));
    Ok(s.template("verifyUser"))
}

/// Verify a chat the bot is in.
fn verify_chat(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    s.verified.chats.insert(chat, verification_of(p));
    Ok(s.template("verifyChat"))
}

/// Remove the verification of a user.
fn remove_user_verification(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let user = s.user(p.get("user_id"))?;
    s.verified.users.remove(&user);
    Ok(s.template("removeUserVerification"))
}

/// Remove the verification of a chat.
fn remove_chat_verification(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    s.verified.chats.remove(&chat);
    Ok(s.template("removeChatVerification"))
}

/// Every `attach://<name>` in `value`, once each, in order.
fn attach_refs(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(text) => {
            if let Some(name) = text.strip_prefix("attach://") {
                if !out.iter().any(|n| n == name) {
                    out.push(name.to_string());
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|v| attach_refs(v, out)),
        Value::Object(fields) => fields.values().for_each(|v| attach_refs(v, out)),
        _ => {}
    }
}

/// A path on a disk, a string starting with `/`, in a media field of `value` at any depth.
fn disk_path(value: &Value) -> Option<String> {
    match value {
        Value::Array(items) => items.iter().find_map(disk_path),
        Value::Object(fields) => fields.iter().find_map(|(key, v)| match v {
            Value::String(path)
                if MEDIA_FIELDS.contains(&key.as_str()) && path.starts_with('/') =>
            {
                Some(path.clone())
            }
            other => disk_path(other),
        }),
        _ => None,
    }
}

fn set_reaction(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let (chat, id) = target(s, "setMessageReaction", p)?;
    if !s.messages.contains_key(&(chat, id)) {
        return Err(s.refusal("react_not_found"));
    }
    let reaction = p.get("reaction").map(structured).unwrap_or(json!([]));
    let Some(items) = reaction.as_array() else {
        return Err(s.malformed("setMessageReaction", "reaction is not an array"));
    };
    if items.len() > 1 {
        return Err(s.invalid(
            "setMessageReaction",
            "reactions_too_many",
            "more than one reaction",
        ));
    }
    let mut emoji = Vec::new();
    for item in items {
        match item["type"].as_str() {
            Some("emoji") => {
                let e = item["emoji"].as_str().unwrap_or_default().to_string();
                if !s.emoji.contains(&e) {
                    return Err(s.refusal("reaction_invalid"));
                }
                emoji.push(e);
            }
            Some("custom_emoji") => match item["custom_emoji_id"].as_str() {
                Some(custom) => emoji.push(format!("custom:{custom}")),
                None => {
                    return Err(s.malformed("setMessageReaction", "a custom emoji with no id"));
                }
            },
            Some("paid") => emoji.push("paid".to_string()),
            _ => {
                return Err(s.malformed("setMessageReaction", "a reaction of no known type"));
            }
        }
    }
    s.big.insert((chat, id), flag(p.get("is_big")));
    s.reactions.insert((chat, id), emoji);
    Ok(json!(true))
}

/// The bot's own message of `id` in `chat`, or the refusal an edit of it gets.
fn editable(s: &Store, chat: i64, id: i64) -> Result<Value, Answer> {
    let Some(m) = s.messages.get(&(chat, id)) else {
        return Err(s.refusal("edit_not_found"));
    };
    if m["from"]["id"] != BOT_ID {
        return Err(s.refusal("cant_be_edited"));
    }
    Ok(m.clone())
}

/// The message an edit names: one the bot sent, by its chat and id, or an inline one, which the
/// fake does not hold.
enum Edited {
    Held(i64, i64),
    Inline,
}

/// The message `p` names as Telegram takes it: `inline_message_id`, or `chat_id` with
/// `message_id`.
fn edit_target(s: &mut Store, method: &str, p: &Map<String, Value>) -> Result<Edited, Answer> {
    if p.get("inline_message_id").is_some() {
        return Ok(Edited::Inline);
    }
    if !p.contains_key("chat_id") || !p.contains_key("message_id") {
        return Err(s.malformed(
            method,
            "chat_id and message_id, or inline_message_id, are required",
        ));
    }
    let (chat, id) = target(s, method, p)?;
    Ok(Edited::Held(chat, id))
}

/// Hold the edited message `m` in `chat` as of now, or refuse the edit that changed nothing
/// of it, as Telegram does: `old` is what it was.
fn hold_edit(s: &mut Store, chat: i64, id: i64, old: &Value, mut m: Value) -> Outcome {
    if *old == m {
        return Err(s.refusal("not_modified"));
    }
    m["edit_date"] = json!(now_secs());
    s.messages.insert((chat, id), m.clone());
    Ok(m)
}

fn edit_text(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let target = edit_target(s, "editMessageText", p)?;
    let held = match target {
        Edited::Held(chat, id) => Some((chat, id, editable(s, chat, id)?)),
        Edited::Inline => None,
    };
    let body = text(&p["text"]).unwrap_or_default();
    if body.trim().is_empty() {
        return Err(s.invalid("editMessageText", "text_empty", "an empty text"));
    }
    if utf16_len(&body) > 4096 {
        let why = format!("a text of {} UTF-16 units", utf16_len(&body));
        return Err(s.invalid("editMessageText", "text_too_long", &why));
    }
    let Some((chat, id, old)) = held else {
        return Ok(json!(true));
    };
    if old.get("text").is_none() {
        return Err(s.refusal("no_text_to_edit"));
    }
    let mut m = old.clone();
    m["text"] = json!(body);
    set_keyboard(&mut m, keyboard(p));
    hold_edit(s, chat, id, &old, m)
}

/// The caption `p` carries, refused over the 1024 UTF-16 units Telegram takes.
fn edit_caption_of(s: &mut Store, method: &str, p: &Map<String, Value>) -> Result<String, Answer> {
    let caption = p.get("caption").and_then(text).unwrap_or_default();
    if utf16_len(&caption) > 1024 {
        let why = format!("a caption of {} UTF-16 units", utf16_len(&caption));
        return Err(s.invalid(method, "caption_too_long", &why));
    }
    Ok(caption)
}

/// `m` with the caption `p` gives it (none, if empty), shown above its media as `p` says, and
/// the keyboard `p` carries.
fn recaptioned(mut m: Value, caption: &str, p: &Map<String, Value>) -> Value {
    if let Some(o) = m.as_object_mut() {
        if caption.is_empty() {
            o.remove("caption");
        } else {
            o.insert("caption".into(), json!(caption));
        }
        if flag(p.get("show_caption_above_media")) {
            o.insert("show_caption_above_media".into(), json!(true));
        } else {
            o.remove("show_caption_above_media");
        }
    }
    set_keyboard(&mut m, keyboard(p));
    m
}

fn edit_caption(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let target = edit_target(s, "editMessageCaption", p)?;
    let held = match target {
        Edited::Held(chat, id) => Some((chat, id, editable(s, chat, id)?)),
        Edited::Inline => None,
    };
    let caption = edit_caption_of(s, "editMessageCaption", p)?;
    let Some((chat, id, old)) = held else {
        return Ok(json!(true));
    };
    if old.get("text").is_some() {
        return Err(s.refusal("no_caption_to_edit"));
    }
    let m = recaptioned(old.clone(), &caption, p);
    hold_edit(s, chat, id, &old, m)
}

/// The media of an `InputMedia` `input` held as the file it names: its type, and the object a
/// message holds it as, a part referred to as `attach://<name>` kept under a minted id.
fn edit_media_item(
    s: &mut Store,
    method: &str,
    input: &Value,
    files: &[SeenFile],
) -> Result<(String, Value), Answer> {
    let input = structured(input);
    if !input.is_object() {
        return Err(s.malformed(method, "media is not an object"));
    }
    media_item(s, method, &input, files)
}

/// `m` with the media `kind` and `object` in place of the one it held, and the caption of the
/// `input` that brought them, as Telegram takes it.
fn remedia(mut m: Value, kind: &str, object: Value, input: &Value) -> Value {
    if let Some(o) = m.as_object_mut() {
        for own in MEDIA_KINDS {
            o.remove(*own);
        }
        o.remove("caption");
        o.remove("show_caption_above_media");
        if let Some(caption) = input["caption"].as_str().filter(|c| !c.is_empty()) {
            o.insert("caption".into(), json!(caption));
        }
        if input["show_caption_above_media"] == true {
            o.insert("show_caption_above_media".into(), json!(true));
        }
        o.insert(kind.into(), object);
    }
    m
}

fn edit_media(s: &mut Store, p: &Map<String, Value>, files: &[SeenFile]) -> Outcome {
    let target = edit_target(s, "editMessageMedia", p)?;
    let held = match target {
        Edited::Held(chat, id) => Some((chat, id, editable(s, chat, id)?)),
        Edited::Inline => None,
    };
    let input = structured(&p["media"]);
    if utf16_len(input["caption"].as_str().unwrap_or("")) > 1024 {
        return Err(s.invalid(
            "editMessageMedia",
            "caption_too_long",
            "a caption over 1024",
        ));
    }
    let (kind, object) = edit_media_item(s, "editMessageMedia", &input, files)?;
    let Some((chat, id, old)) = held else {
        return Ok(json!(true));
    };
    if !MEDIA_KINDS.iter().any(|k| old.get(*k).is_some()) {
        return Err(s.refusal("no_media_to_edit"));
    }
    let mut m = remedia(old.clone(), &kind, object, &input);
    set_keyboard(&mut m, keyboard(p));
    hold_edit(s, chat, id, &old, m)
}

/// The live location of the message `m`, or `None` if it holds none, or one that was stopped.
fn live_location(m: &Value) -> Option<&Value> {
    Some(&m["location"]).filter(|l| l["live_period"].is_number() && m.get("venue").is_none())
}

fn edit_live_location(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let target = edit_target(s, "editMessageLiveLocation", p)?;
    let held = match target {
        Edited::Held(chat, id) => Some((chat, id, editable(s, chat, id)?)),
        Edited::Inline => None,
    };
    let location = location_of(s, "editMessageLiveLocation", p)?;
    let Some((chat, id, old)) = held else {
        return Ok(json!(true));
    };
    let Some(live) = live_location(&old) else {
        return Err(s.refusal("cant_be_edited"));
    };
    // What the edit does not say stays: the period, the accuracy, the heading and the radius.
    let mut new = live.clone();
    for (field, value) in location.as_object().into_iter().flatten() {
        new[field.as_str()] = value.clone();
    }
    let mut m = old.clone();
    m["location"] = new;
    set_keyboard(&mut m, keyboard(p));
    hold_edit(s, chat, id, &old, m)
}

fn stop_live_location(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let target = edit_target(s, "stopMessageLiveLocation", p)?;
    let held = match target {
        Edited::Held(chat, id) => Some((chat, id, editable(s, chat, id)?)),
        Edited::Inline => None,
    };
    let Some((chat, id, old)) = held else {
        return Ok(json!(true));
    };
    if live_location(&old).is_none() {
        return Err(s.refusal("live_location_not_found"));
    }
    let mut m = old.clone();
    if let Some(o) = m["location"].as_object_mut() {
        o.remove("live_period");
    }
    set_keyboard(&mut m, keyboard(p));
    hold_edit(s, chat, id, &old, m)
}

fn edit_checklist(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let (chat, id) = target(s, "editMessageChecklist", p)?;
    let old = editable(s, chat, id)?;
    let checklist = checklist_of(s, "editMessageChecklist", &p["checklist"])?;
    if old.get("checklist").is_none() {
        return Err(s.refusal("cant_be_edited"));
    }
    let mut m = old.clone();
    m["checklist"] = checklist;
    set_keyboard(&mut m, keyboard(p));
    hold_edit(s, chat, id, &old, m)
}

/// Change the data of `widget` as `p` says: a `public_data` or a `chat_data` given replaces it,
/// an empty one removes it, one left out leaves it.
fn change_widget_data(widget: &mut Value, p: &Map<String, Value>) {
    for field in ["public_data", "chat_data"] {
        match p.get(field).and_then(text) {
            Some(data) if data.is_empty() => {
                if let Some(o) = widget.as_object_mut() {
                    o.remove(field);
                }
            }
            Some(data) => widget[field] = json!(data),
            None => {}
        }
    }
}

fn edit_widget_data(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let target = edit_target(s, "editMessageWidgetData", p)?;
    let Edited::Held(chat, id) = target else {
        return Ok(json!(true));
    };
    let mut m = editable(s, chat, id)?;
    if !m["widget"].is_object() {
        return Err(s.refusal("cant_be_edited"));
    }
    change_widget_data(&mut m["widget"], p);
    // The public data of a shared widget is the widget's, wherever it was sent.
    if let (Some(widget), Some(public)) = (m["widget"]["id"].as_str(), p.get("public_data")) {
        let public = Map::from_iter([("public_data".to_string(), public.clone())]);
        let widget = widget.to_string();
        if let Some(held) = s.widgets.get_mut(&widget) {
            change_widget_data(held, &public);
        }
        for other in s.messages.values_mut() {
            if other["widget"]["id"] == widget.as_str() {
                change_widget_data(&mut other["widget"], &public);
            }
        }
    }
    s.messages.insert((chat, id), m);
    Ok(s.template("editMessageWidgetData"))
}

fn edit_shared_widget_data(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let id = p.get("widget_id").and_then(text).unwrap_or_default();
    if !s.widgets.contains_key(&id) {
        return Err(s.refusal("widget_not_found"));
    }
    let public = Map::from_iter([("public_data".to_string(), p["public_data"].clone())]);
    if let Some(widget) = s.widgets.get_mut(&id) {
        change_widget_data(widget, &public);
    }
    for m in s.messages.values_mut() {
        if m["widget"]["id"] == id.as_str() {
            change_widget_data(&mut m["widget"], &public);
        }
    }
    Ok(s.template("editSharedWidgetData"))
}

fn edit_reply_markup(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let target = edit_target(s, "editMessageReplyMarkup", p)?;
    let Edited::Held(chat, id) = target else {
        return Ok(json!(true));
    };
    let old = editable(s, chat, id)?;
    let mut m = old.clone();
    set_keyboard(&mut m, keyboard(p));
    hold_edit(s, chat, id, &old, m)
}

/// Close the poll of the message the bot sent, which `reply_markup` may give a new keyboard,
/// and answer the closed `Poll`.
fn stop_poll(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let (chat, id) = target(s, "stopPoll", p)?;
    let Some(old) = s.messages.get(&(chat, id)).cloned() else {
        return Err(s.refusal("poll_not_found"));
    };
    if old["from"]["id"] != BOT_ID || !old["poll"].is_object() {
        return Err(s.refusal("poll_not_found"));
    }
    if old["poll"]["is_closed"] == true {
        return Err(s.refusal("poll_closed"));
    }
    let mut m = old.clone();
    m["poll"]["is_closed"] = json!(true);
    set_keyboard(&mut m, keyboard(p));
    let poll = m["poll"].clone();
    hold_edit(s, chat, id, &old, m)?;
    Ok(poll)
}

/// The ephemeral message `p` names by its chat, its receiver and its id.
fn ephemeral_target(
    s: &mut Store,
    method: &str,
    p: &Map<String, Value>,
) -> Result<(i64, i64, i64), Answer> {
    let chat = s.chat(&p["chat_id"])?;
    let (Some(receiver), Some(id)) = (
        p.get("receiver_user_id").and_then(int),
        p.get("ephemeral_message_id").and_then(int),
    ) else {
        return Err(s.malformed(
            method,
            "receiver_user_id and ephemeral_message_id are not integers",
        ));
    };
    if !s.ephemeral.contains_key(&(chat, receiver, id)) {
        return Err(s.refusal("ephemeral_not_found"));
    }
    Ok((chat, receiver, id))
}

/// Edit an ephemeral message, as the same edit of a message of the chat does: its text, its
/// media, its caption or its keyboard. The fake holds what Telegram would show the receiver.
fn edit_ephemeral(
    s: &mut Store,
    method: &str,
    p: &Map<String, Value>,
    files: &[SeenFile],
) -> Outcome {
    let key = ephemeral_target(s, method, p)?;
    let old = s.ephemeral[&key].clone();
    let mut m = old.clone();
    match method {
        "editEphemeralMessageText" => {
            let body = text(&p["text"]).unwrap_or_default();
            if body.trim().is_empty() {
                return Err(s.invalid(method, "text_empty", "an empty text"));
            }
            if utf16_len(&body) > 4096 {
                let why = format!("a text of {} UTF-16 units", utf16_len(&body));
                return Err(s.invalid(method, "text_too_long", &why));
            }
            if old.get("text").is_none() {
                return Err(s.refusal("no_text_to_edit"));
            }
            m["text"] = json!(body);
            set_keyboard(&mut m, keyboard(p));
        }
        "editEphemeralMessageMedia" => {
            let input = structured(&p["media"]);
            if utf16_len(input["caption"].as_str().unwrap_or("")) > 1024 {
                return Err(s.invalid(method, "caption_too_long", "a caption over 1024"));
            }
            let (kind, object) = edit_media_item(s, method, &input, files)?;
            if !MEDIA_KINDS.iter().any(|k| old.get(*k).is_some()) {
                return Err(s.refusal("no_media_to_edit"));
            }
            m = remedia(m, &kind, object, &input);
            set_keyboard(&mut m, keyboard(p));
        }
        "editEphemeralMessageCaption" => {
            let caption = edit_caption_of(s, method, p)?;
            if old.get("text").is_some() {
                return Err(s.refusal("no_caption_to_edit"));
            }
            m = recaptioned(m, &caption, p);
        }
        _ => set_keyboard(&mut m, keyboard(p)),
    }
    if old == m {
        return Err(s.refusal("not_modified"));
    }
    m["edit_date"] = json!(now_secs());
    s.ephemeral.insert(key, m);
    Ok(s.template(method))
}

fn delete_ephemeral(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let key = ephemeral_target(s, "deleteEphemeralMessage", p)?;
    s.ephemeral.remove(&key);
    Ok(s.template("deleteEphemeralMessage"))
}

/// Approve or decline the suggested post of a message the fake holds.
fn review_suggested_post(s: &mut Store, method: &str, p: &Map<String, Value>) -> Outcome {
    let (chat, id) = target(s, method, p)?;
    if !s.messages.contains_key(&(chat, id)) {
        return Err(s.refusal("message_not_found"));
    }
    Ok(s.template(method))
}

/// Delete the 1-100 messages `message_ids` names that the fake holds; one it does not hold is
/// skipped, and none held is Telegram's refusal. A dice in a private chat is not deleted within
/// a day of being sent, which refuses the whole call.
fn delete_messages(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    let ids = message_ids(s, "deleteMessages", p)?;
    if ids.len() > 100 {
        return Err(s.refusal("delete_too_many"));
    }
    let held: Vec<i64> = ids
        .into_iter()
        .filter(|id| s.messages.contains_key(&(chat, *id)))
        .collect();
    if held.is_empty() {
        return Err(s.refusal("delete_not_found"));
    }
    let private = s.chats[&chat]["type"] == "private";
    let fresh = |m: &Value| {
        m["date"]
            .as_i64()
            .is_some_and(|d| now_secs() - d < 24 * 60 * 60)
    };
    if private
        && held.iter().any(|id| {
            s.messages[&(chat, *id)].get("dice").is_some() && fresh(&s.messages[&(chat, *id)])
        })
    {
        return Err(s.refusal("cant_be_deleted"));
    }
    for id in held {
        s.messages.remove(&(chat, id));
    }
    Ok(s.template("deleteMessages"))
}

fn delete_message_reaction(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let (chat, id) = target(s, "deleteMessageReaction", p)?;
    if !s.messages.contains_key(&(chat, id)) {
        return Err(s.refusal("react_not_found"));
    }
    s.reactions.remove(&(chat, id));
    s.big.remove(&(chat, id));
    Ok(s.template("deleteMessageReaction"))
}

fn delete_all_message_reactions(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let chat = s.chat(&p["chat_id"])?;
    s.reactions.retain(|(c, _), _| *c != chat);
    s.big.retain(|(c, _), _| *c != chat);
    Ok(s.template("deleteAllMessageReactions"))
}

/// Answer a query the fake issued (or, for a web app query, a test seeded) and has not had
/// answered, and hold the answer. Any other id, and a second answer, is Telegram's refusal. An
/// answer to a guest query or a web app query is the inline message it sent. The answer holds the
/// parameters it came with, the `result` of a guest or web app query and the `results` and
/// `button` of an inline query read as JSON.
fn answer_query(s: &mut Store, method: &str, p: &Map<String, Value>) -> Outcome {
    let field = match method {
        "answerCallbackQuery" => "callback_query_id",
        "answerWidgetQuery" => "widget_query_id",
        "answerInlineQuery" => "inline_query_id",
        "answerWebAppQuery" => "web_app_query_id",
        "answerShippingQuery" => "shipping_query_id",
        "answerPreCheckoutQuery" => "pre_checkout_query_id",
        _ => "guest_query_id",
    };
    let sends = matches!(method, "answerGuestQuery" | "answerWebAppQuery");
    let json_keys: &[&str] = match method {
        "answerGuestQuery" | "answerWebAppQuery" => &["result"],
        "answerInlineQuery" => &["results", "button"],
        "answerShippingQuery" => &["shipping_options"],
        _ => &[],
    };
    let id = p.get(field).and_then(text).unwrap_or_default();
    if sends {
        let result = structured(&p["result"]);
        if !result.is_object() || result["type"].as_str().is_none() {
            return Err(s.malformed(method, "result is not an InlineQueryResult"));
        }
    }
    let queries = match method {
        "answerCallbackQuery" => &mut s.callbacks,
        "answerWidgetQuery" => &mut s.widget_queries,
        "answerInlineQuery" => &mut s.inline_queries,
        "answerWebAppQuery" => &mut s.web_app_queries,
        "answerShippingQuery" => &mut s.shipping_queries,
        "answerPreCheckoutQuery" => &mut s.pre_checkout_queries,
        _ => &mut s.guest_queries,
    };
    match queries.get_mut(&id) {
        Some(query) if query.answer.is_none() => {
            let mut answer = Value::Object(p.clone());
            for key in json_keys {
                if let Some(value) = p.get(*key) {
                    answer[*key] = structured(value);
                }
            }
            query.answer = Some(answer);
        }
        _ => return Err(s.refusal("query_too_old")),
    }
    let mut result = s.template(method);
    if sends {
        s.minted += 1;
        result["inline_message_id"] = json!(format!("AgAAAFgqBwDu{:06}", s.minted));
    }
    Ok(result)
}

/// An `InlineQueryResult` of a request: an object with a `type` and an `id`, else the request is
/// not shaped as the page documents it.
fn inline_result(s: &mut Store, method: &str, result: &Value, what: &str) -> Result<(), Answer> {
    let id = result["id"].as_str().map_or(0, str::len);
    if !result.is_object() || result["type"].as_str().is_none() || !(1..=64).contains(&id) {
        let why = format!("{what} is not an InlineQueryResult with a type and an id of 1-64 bytes");
        return Err(s.malformed(method, &why));
    }
    Ok(())
}

/// Answer an inline query: at most 50 results, each an `InlineQueryResult`, a `next_offset` of at
/// most 64 bytes, and, once, a query the fake issued.
fn answer_inline_query(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let method = "answerInlineQuery";
    let results = structured(&p["results"]);
    let Some(items) = results.as_array() else {
        return Err(s.malformed(method, "results is not a list"));
    };
    if items.len() > MAX_RESULTS {
        return Err(s.refusal("results_too_much"));
    }
    for (n, item) in items.iter().enumerate() {
        inline_result(s, method, item, &format!("results[{n}]"))?;
    }
    if p.get("next_offset")
        .and_then(Value::as_str)
        .is_some_and(|offset| offset.len() > MAX_OFFSET_BYTES)
    {
        return Err(s.malformed(method, "next_offset is over 64 bytes"));
    }
    if let Some(button) = p.get("button").map(structured) {
        if button["text"].as_str().is_none() {
            return Err(s.malformed(method, "button is not an InlineQueryResultsButton"));
        }
    }
    answer_query(s, method, p)
}

/// Store an inline message a Mini App may send, for a user the bot has met: it gets a minted id
/// and an expiry an hour on, and is held with the parameters it came with.
fn save_prepared(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let method = "savePreparedInlineMessage";
    s.user(p.get("user_id"))?;
    let result = structured(&p["result"]);
    inline_result(s, method, &result, "result")?;
    s.minted += 1;
    let id = format!("PXtq3JmN{:08}", s.minted);
    let mut stored = Value::Object(p.clone());
    stored["result"] = result;
    s.prepared_messages.insert(id.clone(), stored);
    let mut reply = s.template(method);
    reply["id"] = json!(id);
    reply["expiration_date"] = json!(now_secs() + 3600);
    Ok(reply)
}

/// Store a keyboard button a Mini App may use, for a user the bot has met. Telegram takes only a
/// button that asks for users, a chat or a managed bot.
fn save_prepared_button(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let method = "savePreparedKeyboardButton";
    s.user(p.get("user_id"))?;
    let button = structured(&p["button"]);
    if button["text"].as_str().is_none() {
        return Err(s.malformed(method, "button is not a KeyboardButton"));
    }
    let asks = ["request_users", "request_chat", "request_managed_bot"]
        .iter()
        .any(|field| button[*field].is_object());
    if !asks {
        return Err(s.refusal("button_type_invalid"));
    }
    s.minted += 1;
    let id = format!("KbB9wLr2{:08}", s.minted);
    let mut stored = Value::Object(p.clone());
    stored["button"] = button;
    s.prepared_buttons.insert(id.clone(), stored);
    let mut reply = s.template(method);
    reply["id"] = json!(id);
    Ok(reply)
}

/// The custom emoji id Telegram would give the sticker of `file_id` in a custom emoji set: 19
/// digits, the same for the same file, which `getCustomEmojiStickers` and
/// `setCustomEmojiStickerSetThumbnail` take.
pub fn custom_emoji_id(file_id: &str) -> String {
    let h = file_id
        .bytes()
        .fold(0u64, |h, b| h.wrapping_mul(31).wrapping_add(u64::from(b)));
    format!("5{:018}", h % 1_000_000_000_000_000_000)
}

/// The username of the bot, which a sticker set's name ends in after `_by_`.
fn bot_username(s: &Store) -> String {
    s.template("getMe")["username"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

/// A list of strings, or `None` if `value` is anything else.
fn strings(value: &Value) -> Option<Vec<String>> {
    value
        .as_array()?
        .iter()
        .map(|v| v.as_str().map(str::to_string))
        .collect()
}

/// The set that holds the sticker of `file_id`, by name (the first by name if two do), and the
/// sticker's place in it.
fn locate(s: &Store, file_id: &str) -> Option<(String, usize)> {
    let mut names: Vec<&String> = s.sticker_sets.keys().collect();
    names.sort();
    names.into_iter().find_map(|name| {
        let at = s.sticker_sets[name]
            .stickers
            .iter()
            .position(|sticker| sticker.file_id == file_id)?;
        Some((name.clone(), at))
    })
}

/// The `Sticker` of a file just uploaded, or fetched from a URL: the recorded one, naming the
/// file and in no set.
fn file_sticker(s: &Store, held: &Held) -> Value {
    let mut sticker = s.template("sendSticker")["sticker"].clone();
    sticker["file_id"] = json!(held.file_id);
    sticker["file_unique_id"] = json!(held.unique);
    sticker["file_size"] = json!(held.size);
    if let Some(sticker) = sticker.as_object_mut() {
        sticker.remove("set_name");
    }
    sticker
}

/// The `Sticker` of `sticker` in the set `name`, as `getStickerSet` gives it: the recorded one,
/// with what the set holds of it.
fn sticker_object(s: &Store, name: &str, set: &StickerSet, sticker: &SetSticker) -> Value {
    let file = s.files.get(&sticker.file_id);
    let mut o = s.template("sendSticker")["sticker"].clone();
    o["file_id"] = json!(sticker.file_id);
    o["file_unique_id"] = json!(file.map_or("", |f| f.unique.as_str()));
    o["file_size"] = json!(file.map_or(0, |f| f.size));
    o["set_name"] = json!(name);
    o["type"] = json!(set.sticker_type);
    o["is_animated"] = json!(sticker.format == "animated");
    o["is_video"] = json!(sticker.format == "video");
    o["emoji"] = json!(sticker.emoji_list.first().cloned().unwrap_or_default());
    if let Some(mask) = &sticker.mask_position {
        o["mask_position"] = mask.clone();
    }
    if set.sticker_type == "custom_emoji" {
        o["custom_emoji_id"] = json!(custom_emoji_id(&sticker.file_id));
        if set.needs_repainting {
            o["needs_repainting"] = json!(true);
        }
    }
    o
}

/// Send a sticker: an upload (a plain `sticker` part), a file id the fake holds, or a URL. A
/// sticker of a set the bot made is sent as that set holds it; any other is a `Sticker` of the
/// file, with the `emoji` the call gave it.
fn send_sticker(s: &mut Store, p: &Map<String, Value>, files: &[SeenFile]) -> Outcome {
    let method = "sendSticker";
    let chat = s.chat(&p["chat_id"])?;
    let reply = replied(s, method, chat, p)?;
    let held = media_param(s, method, "sticker", p, files)?;
    let mut m = bot_message(s, method, chat);
    m["sticker"] = match locate(s, &held.file_id) {
        Some((name, at)) => {
            let set = &s.sticker_sets[&name];
            sticker_object(s, &name, set, &set.stickers[at])
        }
        None => {
            let mut sticker = file_sticker(s, &held);
            if let Some(emoji) = p.get("emoji").and_then(text) {
                sticker["emoji"] = json!(emoji);
            }
            sticker
        }
    };
    finish(s, chat, m, reply, p)
}

/// Hold the sticker file of an upload as a `File`; it is a plain `InputFile`, so never anything
/// but a part, and for a user the bot has met, in a format of Telegram's three.
fn upload_sticker_file(s: &mut Store, p: &Map<String, Value>, files: &[SeenFile]) -> Outcome {
    let method = "uploadStickerFile";
    s.user(p.get("user_id"))?;
    let format = p.get("sticker_format").and_then(Value::as_str);
    if !format.is_some_and(|f| STICKER_FORMATS.contains(&f)) {
        return Err(s.malformed(method, "sticker_format is not static, animated or video"));
    }
    let Some(upload) = files.iter().find(|f| f.field == "sticker") else {
        return Err(s.malformed(method, "sticker is no upload"));
    };
    let held = hold_upload(s, method, "sticker", upload)?;
    let mut file = s.template(method);
    file["file_id"] = json!(held.file_id);
    file["file_unique_id"] = json!(held.unique);
    file["file_size"] = json!(held.size);
    file["file_path"] = json!(s.files[&held.file_id].path);
    Ok(file)
}

/// A `MaskPosition`: one of the four points and three numbers.
fn mask_of(s: &mut Store, method: &str, value: &Value) -> Result<Value, Answer> {
    let point = value["point"].as_str().unwrap_or_default();
    let numbers = ["x_shift", "y_shift", "scale"]
        .iter()
        .all(|field| value[*field].is_number());
    if !MASK_POINTS.contains(&point) || !numbers {
        return Err(s.malformed(method, "mask_position is not a MaskPosition"));
    }
    Ok(value.clone())
}

/// The keywords of a sticker: at most 20, 64 characters in all; none given is none.
fn keywords_of(s: &mut Store, method: &str, value: Option<&Value>) -> Result<Vec<String>, Answer> {
    let Some(value) = value.map(structured).filter(|v| !v.is_null()) else {
        return Ok(Vec::new());
    };
    match strings(&value) {
        Some(words)
            if words.len() <= MAX_KEYWORDS
                && words.iter().map(|w| w.chars().count()).sum::<usize>() <= 64 =>
        {
            Ok(words)
        }
        _ => Err(s.malformed(
            method,
            "keywords is not a list of at most 20 words of 64 characters in all",
        )),
    }
}

/// The emoji of a sticker: a list of 1 to 20.
fn emoji_of(s: &mut Store, method: &str, value: &Value) -> Result<Vec<String>, Answer> {
    match strings(&structured(value)) {
        Some(emoji) if (1..=MAX_EMOJI).contains(&emoji.len()) => Ok(emoji),
        _ => Err(s.malformed(method, "emoji_list is not a list of 1-20 emoji")),
    }
}

/// An `InputSticker`: its `sticker` an `attach://` part, a file id the fake holds or a URL, its
/// `format` one of Telegram's three, 1 to 20 emoji, and a mask position and keywords if it has
/// them.
fn input_sticker(
    s: &mut Store,
    method: &str,
    value: &Value,
    files: &[SeenFile],
) -> Result<SetSticker, Answer> {
    let Some(file) = value["sticker"].as_str() else {
        return Err(s.malformed(method, "sticker.sticker is no file"));
    };
    let Some(format) = value["format"]
        .as_str()
        .filter(|f| STICKER_FORMATS.contains(f))
    else {
        return Err(s.malformed(method, "sticker.format is not static, animated or video"));
    };
    let emoji_list = emoji_of(s, method, &value["emoji_list"])?;
    let keywords = keywords_of(s, method, value.get("keywords"))?;
    let mask_position = match value.get("mask_position").filter(|m| !m.is_null()) {
        Some(mask) => Some(mask_of(s, method, mask)?),
        None => None,
    };
    let held = resolve(s, method, "sticker", file, files)?;
    Ok(SetSticker {
        file_id: held.file_id,
        format: format.to_string(),
        emoji_list,
        keywords,
        mask_position,
    })
}

/// A sticker set's title: 1 to 64 characters.
fn set_title(s: &mut Store, method: &str, title: &str) -> Result<(), Answer> {
    if (1..=MAX_SET_TITLE).contains(&title.chars().count()) {
        return Ok(());
    }
    Err(s.malformed(method, "a sticker set title is not 1-64 characters"))
}

/// Make a sticker set for a user the bot has met. Its name ends in `_by_<the bot's username>`
/// and is not one the bot holds, its title is 1 to 64 characters, its kind is `regular`, `mask` or
/// `custom_emoji`, and it takes 1 to 50 `InputSticker`s, each resolved as a file.
fn create_sticker_set(s: &mut Store, p: &Map<String, Value>, files: &[SeenFile]) -> Outcome {
    let method = "createNewStickerSet";
    let owner = s.user(p.get("user_id"))?;
    let name = text(&p["name"]).unwrap_or_default();
    let title = text(&p["title"]).unwrap_or_default();
    set_title(s, method, &title)?;
    let kind = p
        .get("sticker_type")
        .and_then(text)
        .unwrap_or_else(|| "regular".to_string());
    if !SET_TYPES.contains(&kind.as_str()) {
        return Err(s.malformed(method, "sticker_type is not regular, mask or custom_emoji"));
    }
    let suffix = format!("_by_{}", bot_username(s)).to_lowercase();
    if !name.to_lowercase().ends_with(&suffix) || name.len() == suffix.len() {
        return Err(s.refusal("sticker_set_name_suffix"));
    }
    if s.sticker_sets.contains_key(&name) {
        return Err(s.refusal("sticker_set_name_taken"));
    }
    let given = structured(&p["stickers"]);
    let Some(given) = given
        .as_array()
        .filter(|g| (1..=MAX_SET_STICKERS).contains(&g.len()))
    else {
        return Err(s.malformed(method, "stickers is not a list of 1-50 InputStickers"));
    };
    let mut stickers = Vec::new();
    for sticker in given {
        stickers.push(input_sticker(s, method, sticker, files)?);
    }
    s.sticker_sets.insert(
        name,
        StickerSet {
            owner,
            title,
            sticker_type: kind,
            needs_repainting: flag(p.get("needs_repainting")),
            thumbnail: None,
            stickers,
        },
    );
    Ok(s.template(method))
}

/// Change a sticker set the bot made. The methods that name the set (`name`) add or replace a
/// sticker, retitle it, set one of its two thumbnails or delete it; the ones that name a sticker
/// by its file id move it, delete it from its set, or change its emoji, keywords or mask. A set
/// that is not held is `STICKERSET_INVALID`, a sticker that is in no set `STICKER_INVALID`; the
/// last sticker deleted from a set takes the set with it.
fn change_sticker_set(
    s: &mut Store,
    method: &str,
    p: &Map<String, Value>,
    files: &[SeenFile],
) -> Outcome {
    if let Some(name) = p.get("name").and_then(text) {
        if !s.sticker_sets.contains_key(&name) {
            return Err(s.refusal("stickerset_invalid"));
        }
        if p.contains_key("user_id") {
            s.user(p.get("user_id"))?;
        }
        match method {
            "addStickerToSet" => {
                let sticker = input_sticker(s, method, &structured(&p["sticker"]), files)?;
                s.sticker_sets
                    .get_mut(&name)
                    .expect("a held set")
                    .stickers
                    .push(sticker);
            }
            "replaceStickerInSet" => {
                let old = text(&p["old_sticker"]).unwrap_or_default();
                let at = s.sticker_sets[&name]
                    .stickers
                    .iter()
                    .position(|sticker| sticker.file_id == old);
                let Some(at) = at else {
                    return Err(s.refusal("sticker_not_in_set"));
                };
                let sticker = input_sticker(s, method, &structured(&p["sticker"]), files)?;
                s.sticker_sets.get_mut(&name).expect("a held set").stickers[at] = sticker;
            }
            "setStickerSetTitle" => {
                let title = text(&p["title"]).unwrap_or_default();
                set_title(s, method, &title)?;
                s.sticker_sets.get_mut(&name).expect("a held set").title = title;
            }
            "setStickerSetThumbnail" => {
                let format = p.get("format").and_then(Value::as_str);
                if !format.is_some_and(|f| STICKER_FORMATS.contains(&f)) {
                    return Err(s.malformed(method, "format is not static, animated or video"));
                }
                // None given drops the thumbnail, and the first sticker stands in for it.
                let thumbnail = if p.contains_key("thumbnail")
                    || files.iter().any(|f| f.field == "thumbnail")
                {
                    Some(media_param(s, method, "thumbnail", p, files)?.file_id)
                } else {
                    None
                };
                s.sticker_sets.get_mut(&name).expect("a held set").thumbnail = thumbnail;
            }
            "setCustomEmojiStickerSetThumbnail" => {
                let thumbnail = match p.get("custom_emoji_id").and_then(Value::as_str) {
                    Some(id) => {
                        let found = s.sticker_sets[&name]
                            .stickers
                            .iter()
                            .find(|sticker| custom_emoji_id(&sticker.file_id) == id);
                        match found {
                            Some(sticker) => Some(sticker.file_id.clone()),
                            None => return Err(s.refusal("sticker_not_in_set")),
                        }
                    }
                    None => None,
                };
                s.sticker_sets.get_mut(&name).expect("a held set").thumbnail = thumbnail;
            }
            _ => {
                s.sticker_sets.remove(&name);
            }
        }
        return Ok(s.template(method));
    }
    let file_id = text(&p["sticker"]).unwrap_or_default();
    let Some((name, at)) = locate(s, &file_id) else {
        return Err(s.refusal("sticker_not_in_set"));
    };
    match method {
        "setStickerPositionInSet" => {
            let len = s.sticker_sets[&name].stickers.len();
            let Some(position) = p
                .get("position")
                .and_then(int)
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| *n < len)
            else {
                return Err(s.malformed(method, "position is not a place in the set"));
            };
            let set = s.sticker_sets.get_mut(&name).expect("a held set");
            let sticker = set.stickers.remove(at);
            set.stickers.insert(position, sticker);
        }
        "deleteStickerFromSet" => {
            let set = s.sticker_sets.get_mut(&name).expect("a held set");
            set.stickers.remove(at);
            if set.stickers.is_empty() {
                s.sticker_sets.remove(&name);
            }
        }
        "setStickerEmojiList" => {
            let emoji = emoji_of(s, method, &p["emoji_list"])?;
            s.sticker_sets.get_mut(&name).expect("a held set").stickers[at].emoji_list = emoji;
        }
        "setStickerKeywords" => {
            let keywords = keywords_of(s, method, p.get("keywords"))?;
            s.sticker_sets.get_mut(&name).expect("a held set").stickers[at].keywords = keywords;
        }
        _ => {
            let mask = match p
                .get("mask_position")
                .map(structured)
                .filter(|m| !m.is_null())
            {
                Some(mask) => Some(mask_of(s, method, &mask)?),
                None => None,
            };
            s.sticker_sets.get_mut(&name).expect("a held set").stickers[at].mask_position = mask;
        }
    }
    Ok(s.template(method))
}

/// A set's thumbnail as a `PhotoSize` of the file `file_id`.
fn set_thumbnail(s: &Store, file_id: &str) -> Value {
    let file = s.files.get(file_id);
    json!({
        "file_id": file_id,
        "file_unique_id": file.map_or("", |f| f.unique.as_str()),
        "file_size": file.map_or(0, |f| f.size),
        "width": 100,
        "height": 100,
    })
}

/// A sticker set the bot made, as a `StickerSet` of the stickers it holds, in order.
fn get_sticker_set(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let name = text(&p["name"]).unwrap_or_default();
    let Some(set) = s.sticker_sets.get(&name) else {
        return Err(s.refusal("stickerset_invalid"));
    };
    let mut result = s.template("getStickerSet");
    result["name"] = json!(name);
    result["title"] = json!(set.title);
    result["sticker_type"] = json!(set.sticker_type);
    result["stickers"] = Value::Array(
        set.stickers
            .iter()
            .map(|sticker| sticker_object(s, &name, set, sticker))
            .collect(),
    );
    match &set.thumbnail {
        Some(file_id) => result["thumbnail"] = set_thumbnail(s, file_id),
        None => {
            if let Some(result) = result.as_object_mut() {
                result.remove("thumbnail");
            }
        }
    }
    Ok(result)
}

/// The stickers of the custom emoji ids a call lists, at most 200, each one the fake holds in a
/// custom emoji set; an id it does not hold is left out, as Telegram leaves it out.
fn get_custom_emoji_stickers(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let method = "getCustomEmojiStickers";
    let ids = match strings(&structured(&p["custom_emoji_ids"])) {
        Some(ids) if ids.len() <= MAX_CUSTOM_EMOJI_IDS => ids,
        _ => {
            return Err(s.malformed(
                method,
                "custom_emoji_ids is not a list of at most 200 identifiers",
            ))
        }
    };
    let mut names: Vec<&String> = s.sticker_sets.keys().collect();
    names.sort();
    let mut found = Vec::new();
    for id in &ids {
        for name in &names {
            let set = &s.sticker_sets[*name];
            if set.sticker_type != "custom_emoji" {
                continue;
            }
            if let Some(sticker) = set
                .stickers
                .iter()
                .find(|sticker| custom_emoji_id(&sticker.file_id) == *id)
            {
                found.push(sticker_object(s, name, set, sticker));
                break;
            }
        }
    }
    Ok(Value::Array(found))
}

/// An invoice's parameters held to the page: a title of 1 to 32 characters, a description of 1 to
/// 255, a payload of 1 to 128 bytes, a three-letter currency, a list of `LabeledPrice`s, at most 4
/// suggested tips in strictly increasing order within `max_tip_amount`, and a business connection
/// only for Stars are recorded as invalid when not so. Telegram's own refusals follow: an invoice
/// in Stars with more than one price or with a `provider_token` that is not empty, and a
/// `subscription_period` without Stars or other than 30 days. Gives the total of the prices.
fn invoice_total(s: &mut Store, method: &str, p: &Map<String, Value>) -> Result<i64, Answer> {
    let within = |name: &str, most: usize, bytes: bool| {
        p.get(name).and_then(Value::as_str).is_some_and(|v| {
            let size = if bytes { v.len() } else { v.chars().count() };
            (1..=most).contains(&size)
        })
    };
    for (name, most, bytes) in [
        ("title", MAX_INVOICE_TITLE, false),
        ("description", MAX_INVOICE_DESCRIPTION, false),
        ("payload", MAX_INVOICE_PAYLOAD, true),
    ] {
        if !within(name, most, bytes) {
            let unit = if bytes { "bytes" } else { "characters" };
            return Err(s.malformed(method, &format!("{name} is not 1-{most} {unit}")));
        }
    }
    let currency = text(&p["currency"]).unwrap_or_default();
    if currency.len() != 3 || !currency.chars().all(|c| c.is_ascii_uppercase()) {
        return Err(s.malformed(method, "currency is not a three-letter code"));
    }
    let prices = structured(&p["prices"]);
    let mut total = 0;
    let items = prices.as_array().map(Vec::as_slice).unwrap_or_default();
    for item in items {
        match (item["label"].as_str(), item["amount"].as_i64()) {
            (Some(label), Some(amount)) if !label.is_empty() => total += amount,
            _ => return Err(s.malformed(method, "prices holds an item that is no LabeledPrice")),
        }
    }
    if items.is_empty() {
        return Err(s.malformed(method, "prices is not a non-empty list of LabeledPrice"));
    }
    if let Some(tips) = p.get("suggested_tip_amounts") {
        let amounts: Option<Vec<i64>> = structured(tips)
            .as_array()
            .and_then(|a| a.iter().map(Value::as_i64).collect());
        let max = p.get("max_tip_amount").and_then(int).unwrap_or(0);
        let fits = amounts.is_some_and(|a| {
            a.len() <= 4
                && a.iter().all(|tip| (1..=max).contains(tip))
                && a.windows(2).all(|pair| pair[0] < pair[1])
        });
        if !fits {
            let why = "suggested_tip_amounts is not at most 4 positive amounts, increasing, \
                       within max_tip_amount";
            return Err(s.malformed(method, why));
        }
    }
    if p.contains_key("business_connection_id") && currency != STARS {
        let why = "business_connection_id is for payments in Telegram Stars only";
        return Err(s.malformed(method, why));
    }
    if currency == STARS {
        if items.len() != 1 {
            return Err(s.refusal("stars_prices_count"));
        }
        if p.get("provider_token")
            .and_then(Value::as_str)
            .is_some_and(|token| !token.is_empty())
        {
            return Err(s.refusal("stars_provider_token"));
        }
    }
    if let Some(period) = p.get("subscription_period") {
        if currency != STARS {
            return Err(s.refusal("subscription_not_stars"));
        }
        if int(period) != Some(SUBSCRIPTION_PERIOD) {
            return Err(s.refusal("subscription_period_invalid"));
        }
    }
    Ok(total)
}

/// Send an invoice: a message of the chat, holding the `Invoice` the parameters make, whose
/// `total_amount` is the sum of the prices.
fn send_invoice(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let method = "sendInvoice";
    let chat = s.chat(&p["chat_id"])?;
    let total = invoice_total(s, method, p)?;
    let reply = replied(s, method, chat, p)?;
    let mut m = bot_message(s, method, chat);
    m["invoice"] = json!({"title": p["title"], "description": p["description"],
                          "start_parameter": p.get("start_parameter").and_then(text)
                              .unwrap_or_default(),
                          "currency": p["currency"], "total_amount": total});
    finish(s, chat, m, reply, p)
}

/// Mint a link to an invoice, and hold the parameters it was made with.
fn create_invoice_link(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    invoice_total(s, "createInvoiceLink", p)?;
    s.minted += 1;
    let link = format!("https://t.me/$fkInvoice{:010}", s.minted);
    let mut stored = Value::Object(p.clone());
    for key in ["prices", "suggested_tip_amounts"] {
        if let Some(value) = p.get(key) {
            stored[key] = structured(value);
        }
    }
    s.invoice_links.insert(link.clone(), stored);
    Ok(json!(link))
}

/// Answer a shipping query or a pre-checkout query the fake issued, once. A shipping query
/// answered `ok` needs `shipping_options`, one that is not needs an `error_message`, and so does
/// a pre-checkout query; Telegram refuses an answer without them. A `shipping_options` that is
/// not a list of `ShippingOption`s is recorded as invalid.
fn answer_payment_query(s: &mut Store, method: &str, p: &Map<String, Value>) -> Outcome {
    let ok = flag(p.get("ok"));
    if method == "answerShippingQuery" && ok {
        let options = structured(p.get("shipping_options").unwrap_or(&Value::Null));
        let Some(items) = options.as_array().filter(|items| !items.is_empty()) else {
            return Err(s.refusal("shipping_options_missing"));
        };
        let priced = |option: &Value| {
            option["prices"].as_array().is_some_and(|prices| {
                prices
                    .iter()
                    .all(|price| price["label"].is_string() && price["amount"].is_i64())
            })
        };
        if !items
            .iter()
            .all(|o| o["id"].is_string() && o["title"].is_string() && priced(o))
        {
            return Err(s.malformed(method, "shipping_options is not a list of ShippingOption"));
        }
    }
    if !ok
        && !p
            .get("error_message")
            .and_then(Value::as_str)
            .is_some_and(|message| !message.is_empty())
    {
        return Err(s.refusal("error_message_missing"));
    }
    answer_query(s, method, p)
}

/// The bot's Star balance.
fn get_my_star_balance(s: &mut Store) -> Outcome {
    let mut balance = s.template("getMyStarBalance");
    balance["amount"] = json!(s.stars);
    Ok(balance)
}

/// The bot's Star transactions, oldest first, from `offset` at most `limit` of them (1 to 100,
/// 100 by default).
fn get_star_transactions(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let method = "getStarTransactions";
    let offset = match p.get("offset").map(int) {
        None => 0,
        Some(Some(n)) if n >= 0 => n,
        Some(_) => return Err(s.malformed(method, "offset is not a number of transactions")),
    };
    let limit = match p.get("limit").map(int) {
        None => MAX_PAGE,
        Some(Some(n)) if (1..=MAX_PAGE).contains(&n) => n,
        Some(_) => return Err(s.malformed(method, "limit is not 1-100")),
    };
    let page: Vec<Value> = s
        .star_transactions
        .iter()
        .skip(offset as usize)
        .take(limit as usize)
        .cloned()
        .collect();
    Ok(json!({"transactions": page}))
}

/// The charge `p` names, one the bot received from the user `p` names, or Telegram's refusal of
/// a charge it does not hold.
fn charge_of(s: &Store, p: &Map<String, Value>) -> Result<String, Answer> {
    let id = p
        .get("telegram_payment_charge_id")
        .and_then(text)
        .unwrap_or_default();
    let user = p.get("user_id").and_then(int);
    match s.star_payments.get(&id) {
        Some(payment) if Some(payment.user) == user => Ok(id),
        _ => Err(s.refusal("charge_invalid")),
    }
}

/// Refund a payment in Stars once: the balance falls by it, and the refund is a transaction
/// under the id of the payment, to the user.
fn refund_star_payment(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let id = charge_of(s, p)?;
    let mut payment = s.star_payments[&id].clone();
    if payment.refunded {
        return Err(s.refusal("charge_refunded"));
    }
    payment.refunded = true;
    s.stars -= payment.amount;
    let user = s.users[&payment.user].clone();
    let receiver = json!({"type": "user", "transaction_type": "invoice_payment", "user": user});
    s.star_transactions.push(
        json!({"id": id, "amount": payment.amount, "date": now_secs(), "receiver": receiver}),
    );
    s.star_payments.insert(id, payment);
    Ok(s.template("refundStarPayment"))
}

/// Cancel or re-enable the extension of a subscription the bot received a payment for.
fn edit_user_star_subscription(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let id = charge_of(s, p)?;
    let (subscription, refunded) = {
        let payment = &s.star_payments[&id];
        (payment.subscription, payment.refunded)
    };
    if !subscription {
        return Err(s.refusal("charge_invalid"));
    }
    if refunded {
        return Err(s.refusal("charge_refunded"));
    }
    if let Some(payment) = s.star_payments.get_mut(&id) {
        payment.is_canceled = flag(p.get("is_canceled"));
    }
    Ok(s.template("editUserStarSubscription"))
}

/// The gifts the bot can send, as `getAvailableGifts` lists them.
fn catalogue(s: &Store) -> Vec<Value> {
    s.template("getAvailableGifts")["gifts"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

/// Take `cost` Stars from the bot's balance, or refuse as Telegram does when it is too low.
fn pay(s: &mut Store, cost: i64) -> Result<(), Answer> {
    if s.stars < cost {
        return Err(s.refusal("balance_too_low"));
    }
    s.stars -= cost;
    Ok(())
}

/// Hold an outgoing Star transaction of `cost` to `receiver`, under a minted id.
fn spend(s: &mut Store, cost: i64, receiver: Value) {
    s.minted += 1;
    let id = format!("stxn_fake_{:06}", s.minted);
    s.star_transactions
        .push(json!({"id": id, "amount": cost, "date": now_secs(), "receiver": receiver}));
}

/// The text of a gift, 0 to 128 characters, and its entities, as the fields an `OwnedGift`
/// holds them in; a text or entities not so are recorded as invalid.
fn gift_text(
    s: &mut Store,
    method: &str,
    p: &Map<String, Value>,
) -> Result<Map<String, Value>, Answer> {
    let mut fields = Map::new();
    if let Some(body) = p.get("text").and_then(Value::as_str) {
        if body.chars().count() > MAX_GIFT_TEXT {
            return Err(s.malformed(method, "text is over 128 characters"));
        }
        fields.insert("text".into(), json!(body));
    }
    if let Some(entities) = p.get("text_entities").map(structured) {
        if !entities.is_array() {
            return Err(s.malformed(method, "text_entities is not a list of MessageEntity"));
        }
        fields.insert("entities".into(), entities);
    }
    Ok(fields)
}

/// Send a gift of the catalogue to a user or a chat, exactly one of the two: the bot pays its
/// Stars (and its upgrade with `pay_for_upgrade`, where the gift has one), and the receiver owns
/// it, a regular gift with the text it came with.
fn send_gift(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let method = "sendGift";
    let (user, chat) = (p.get("user_id"), p.get("chat_id"));
    if user.is_some() == chat.is_some() {
        return Err(s.refusal("gift_receiver"));
    }
    let id = text(&p["gift_id"]).unwrap_or_default();
    let Some(gift) = catalogue(s).into_iter().find(|g| g["id"] == id) else {
        return Err(s.refusal("gift_invalid"));
    };
    let receiver = match (user, chat) {
        (Some(user), _) => s.user(Some(user))?,
        (_, Some(chat)) => s.chat(chat)?,
        _ => unreachable!("exactly one receiver"),
    };
    let extras = gift_text(s, method, p)?;
    let upgrade = if flag(p.get("pay_for_upgrade")) {
        gift["upgrade_star_count"].as_i64().unwrap_or(0)
    } else {
        0
    };
    let cost = gift["star_count"].as_i64().unwrap_or(0) + upgrade;
    pay(s, cost)?;
    let partner = if user.is_some() {
        json!({"type": "user", "transaction_type": "gift_purchase",
               "user": s.users[&receiver].clone(), "gift": gift})
    } else {
        json!({"type": "chat", "chat": s.chats[&receiver].clone(), "gift": gift})
    };
    spend(s, cost, partner);
    let mut owned = json!({"type": "regular", "gift": gift, "send_date": now_secs()});
    if upgrade > 0 {
        owned["prepaid_upgrade_star_count"] = json!(upgrade);
    }
    for (field, value) in extras {
        owned[field] = value;
    }
    s.gifts.entry(receiver).or_default().push(owned);
    Ok(s.template(method))
}

/// Gift a Telegram Premium subscription to a user: only 3 months for 1000 Stars, 6 for 1500 and
/// 12 for 2500, paid from the balance, and recorded with its text.
fn gift_premium_subscription(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let method = "giftPremiumSubscription";
    let user = s.user(p.get("user_id"))?;
    let months = p.get("month_count").and_then(int).unwrap_or_default();
    let stars = p.get("star_count").and_then(int).unwrap_or_default();
    if !PREMIUM_PAIRS.contains(&(months, stars)) {
        return Err(s.refusal("premium_pair_invalid"));
    }
    let extras = gift_text(s, method, p)?;
    pay(s, stars)?;
    let who = s.users[&user].clone();
    spend(
        s,
        stars,
        json!({"type": "user", "transaction_type": "premium_purchase", "user": who,
               "premium_subscription_duration": months}),
    );
    let mut gifted = json!({"user_id": user, "month_count": months, "star_count": stars});
    for (field, value) in extras {
        gifted[field] = value;
    }
    s.premium_gifts.push(gifted);
    Ok(s.template(method))
}

/// Whether the `OwnedGift` is kept by the `exclude_*` filters of `p`. A regular gift is unlimited
/// without a `total_count`, and else upgradable if it has an `upgrade_star_count`; a gift with no
/// `owned_gift_id` (not a business account's) is saved to the profile page.
fn gift_kept(owned: &Value, p: &Map<String, Value>) -> bool {
    let excluded = |name: &str| flag(p.get(name));
    let gift = &owned["gift"];
    let by_kind = if owned["type"] == "unique" {
        excluded("exclude_unique")
            || (excluded("exclude_from_blockchain") && gift["is_from_blockchain"] == true)
    } else {
        let limited = gift.get("total_count").is_some();
        let upgradable = gift.get("upgrade_star_count").is_some();
        (excluded("exclude_unlimited") && !limited)
            || (excluded("exclude_limited_upgradable") && limited && upgradable)
            || (excluded("exclude_limited_non_upgradable") && limited && !upgradable)
    };
    let saved = owned["is_saved"] == true || owned.get("owned_gift_id").is_none();
    !by_kind && !(excluded("exclude_saved") && saved) && !(excluded("exclude_unsaved") && !saved)
}

/// The gifts a user or a chat owns, paged by `gift_page`.
fn owned_gifts(s: &mut Store, method: &str, p: &Map<String, Value>) -> Outcome {
    let owner = if method == "getUserGifts" {
        s.user(p.get("user_id"))?
    } else {
        s.chat(&p["chat_id"])?
    };
    let held = s.gifts.get(&owner).cloned().unwrap_or_default();
    gift_page(s, method, p, held)
}

/// The `held` gifts (oldest first), newest first (or dearest first with `sort_by_price`, a unique
/// gift priced 0), without the ones the filters of `p` exclude, from `offset` (the empty string,
/// or the `next_offset` an earlier answer gave) at most `limit` of them (1 to 100, 100 by
/// default). `total_count` is the number kept by the filters.
fn gift_page(s: &mut Store, method: &str, p: &Map<String, Value>, held: Vec<Value>) -> Outcome {
    let offset = match p.get("offset") {
        None => 0,
        Some(v) if v.as_str() == Some("") => 0,
        Some(v) => match int(v).filter(|n| *n >= 0) {
            Some(n) => n as usize,
            None => return Err(s.malformed(method, "offset is not one an answer gave")),
        },
    };
    let limit = match p.get("limit").map(int) {
        None => MAX_PAGE as usize,
        Some(Some(n)) if (1..=MAX_PAGE).contains(&n) => n as usize,
        Some(_) => return Err(s.malformed(method, "limit is not 1-100")),
    };
    let mut kept: Vec<Value> = held.into_iter().rev().filter(|g| gift_kept(g, p)).collect();
    if flag(p.get("sort_by_price")) {
        let price = |g: &Value| g["gift"]["star_count"].as_i64().unwrap_or(0);
        kept.sort_by_key(|g| std::cmp::Reverse(price(g)));
    }
    let total = kept.len();
    let page: Vec<Value> = kept.into_iter().skip(offset).take(limit).collect();
    let mut result = json!({"total_count": total, "gifts": page});
    if offset + limit < total {
        result["next_offset"] = json!((offset + limit).to_string());
    }
    Ok(result)
}

/// The unique gift of the name `name`, held.
fn get_unique_gift(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let name = text(&p["name"]).unwrap_or_default();
    s.unique_gifts
        .get(&name)
        .cloned()
        .ok_or_else(|| s.refusal("unique_gift_not_found"))
}

/// The `UniqueGift` of `name`, from the recorded one: upgraded from the regular gift `gift_id`
/// (the recorded one's if it is empty), `base_name` the name of that, `number` its number.
fn unique_of(s: &Store, name: &str, base_name: &str, number: i64, gift_id: &str) -> Value {
    let mut gift = s.template("getUniqueGift");
    gift["name"] = json!(name);
    gift["base_name"] = json!(base_name);
    gift["number"] = json!(number);
    if !gift_id.is_empty() {
        gift["gift_id"] = json!(gift_id);
    }
    gift
}

/// The gift of a business account `p` names: the account's connection, which grants the business
/// bot right `right`, and where in its gifts the gift is. A connection nobody seeded is refused,
/// and one that lacks the right, both before the gift is looked for, and a gift the account does
/// not hold.
fn business_gift(
    s: &Store,
    p: &Map<String, Value>,
    right: &str,
) -> Result<(String, usize), Answer> {
    let connection = connection_with(s, p, right)?;
    let account = &s.business[&connection];
    let id = p.get("owned_gift_id").and_then(Value::as_str);
    match account
        .gifts
        .iter()
        .position(|g| g["owned_gift_id"].as_str() == id)
    {
        Some(at) => Ok((connection, at)),
        None => Err(s.refusal("owned_gift_not_found")),
    }
}

/// Convert a regular gift of a business account to Stars: the account no longer holds it, and
/// has the Stars the gift says it converts to. A connection without `can_convert_gifts_to_stars`
/// is refused, and a unique gift.
fn convert_gift_to_stars(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let (connection, at) = business_gift(s, p, "can_convert_gifts_to_stars")?;
    let gift = s.business[&connection].gifts[at].clone();
    if gift["type"] != "regular" {
        return Err(s.refusal("gift_not_regular"));
    }
    let account = account_mut(s, &connection);
    account.gifts.remove(at);
    account.stars += gift["convert_star_count"].as_i64().unwrap_or(0);
    Ok(s.template("convertGiftToStars"))
}

/// Upgrade a regular gift of a business account to a unique one, which keeps its id and its
/// place, is numbered and named by the fake, and is held for `getUniqueGift`; with
/// `keep_original_details` it keeps its sender. A connection without
/// `can_transfer_and_upgrade_gifts` is refused, and a unique gift. The Stars of a paid upgrade are
/// not taken from the account's balance.
fn upgrade_gift(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let (connection, at) = business_gift(s, p, "can_transfer_and_upgrade_gifts")?;
    let regular = s.business[&connection].gifts[at].clone();
    if regular["type"] != "regular" {
        return Err(s.refusal("gift_not_regular"));
    }
    s.minted += 1;
    let number = 1000 + s.minted as i64;
    let name = format!("Gift-{number}");
    let gift_id = regular["gift"]["id"].as_str().unwrap_or_default();
    let unique = unique_of(s, &name, "Gift", number, gift_id);
    let mut upgraded = json!({"type": "unique", "gift": unique,
                              "owned_gift_id": regular["owned_gift_id"],
                              "send_date": regular["send_date"], "can_be_transferred": true});
    let mut kept = vec!["is_saved"];
    if flag(p.get("keep_original_details")) {
        kept.push("sender_user");
    }
    for field in kept {
        if let Some(value) = regular.get(field) {
            upgraded[field] = value.clone();
        }
    }
    s.unique_gifts.insert(name, unique);
    account_mut(s, &connection).gifts[at] = upgraded;
    Ok(s.template("upgradeGift"))
}

/// Transfer a unique gift of a business account to a chat the bot knows: the account no longer
/// holds it, and the chat owns it. A connection without `can_transfer_and_upgrade_gifts` is
/// refused, and a regular gift. The Stars of a paid transfer are not taken from the account's
/// balance.
fn transfer_gift(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let (connection, at) = business_gift(s, p, "can_transfer_and_upgrade_gifts")?;
    if s.business[&connection].gifts[at]["type"] != "unique" {
        return Err(s.refusal("gift_not_unique"));
    }
    let owner = s.chat(&p["new_owner_chat_id"])?;
    let mut gift = account_mut(s, &connection).gifts.remove(at);
    if let Some(fields) = gift.as_object_mut() {
        for field in ["owned_gift_id", "is_saved", "can_be_transferred"] {
            fields.remove(field);
        }
    }
    s.gifts.entry(owner).or_default().push(gift);
    Ok(s.template("transferGift"))
}

/// The business account held under `connection`, which the caller has checked it holds.
fn account_mut<'a>(s: &'a mut Store, connection: &str) -> &'a mut BusinessAccount {
    s.business.get_mut(connection).expect("a held connection")
}

/// The connection `p` names, one the bot holds, that grants the business bot right `right`.
/// Telegram refuses a connection it does not hold, and one that lacks the right.
fn connection_with(s: &Store, p: &Map<String, Value>, right: &str) -> Result<String, Answer> {
    let connection = text(&p["business_connection_id"]).unwrap_or_default();
    match s.business.get(&connection) {
        None => Err(s.refusal("business_connection_invalid")),
        Some(account) if !account.grants(right) => Err(s.refusal("business_right_missing")),
        Some(_) => Ok(connection),
    }
}

/// The `BusinessConnection` of the connection `p` names, which needs no right.
fn get_business_connection(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let connection = text(&p["business_connection_id"]).unwrap_or_default();
    match s.business.get(&connection) {
        Some(account) => Ok(account.connection.clone()),
        None => Err(s.refusal("business_connection_invalid")),
    }
}

/// Mark a message of the account's chats as read: one held that carries the connection.
fn read_business_message(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let method = "readBusinessMessage";
    let connection = connection_with(s, p, "can_read_messages")?;
    let (chat, id) = target(s, method, p)?;
    let carries = s
        .messages
        .get(&(chat, id))
        .is_some_and(|m| m["business_connection_id"] == connection.as_str());
    if !carries {
        return Err(s.refusal("message_not_found"));
    }
    let account = account_mut(s, &connection);
    if !account.read.contains(&(chat, id)) {
        account.read.push((chat, id));
    }
    Ok(s.template(method))
}

/// Delete the messages of the connection whose ids are given, which are all of one chat. A
/// message the bot sent takes the right to delete those it sent or the right to delete any, any
/// other the second. The ids are recorded as invalid if they are not 1 to 100 or are of more than
/// one chat; a message the fake does not hold for the connection is not found.
fn delete_business_messages(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let method = "deleteBusinessMessages";
    let connection = text(&p["business_connection_id"]).unwrap_or_default();
    let Some(account) = s.business.get(&connection) else {
        return Err(s.refusal("business_connection_invalid"));
    };
    let (own, any) = (
        account.grants("can_delete_sent_messages"),
        account.grants("can_delete_all_messages"),
    );
    if !own && !any {
        return Err(s.refusal("business_right_missing"));
    }
    let ids: Option<Vec<i64>> = structured(&p["message_ids"])
        .as_array()
        .and_then(|ids| ids.iter().map(int).collect());
    let Some(ids) = ids.filter(|ids| (1..=MAX_DELETED_MESSAGES).contains(&ids.len())) else {
        return Err(s.malformed(method, "message_ids is not a list of 1-100 message ids"));
    };
    // The chats of the connection that hold every id so far.
    let mut chats: Option<Vec<i64>> = None;
    for id in &ids {
        let holding: Vec<i64> = s
            .messages
            .iter()
            .filter(|((_, held), m)| {
                held == id && m["business_connection_id"] == connection.as_str()
            })
            .map(|((chat, _), _)| *chat)
            .collect();
        if holding.is_empty() {
            return Err(s.refusal("delete_not_found"));
        }
        chats = Some(match chats {
            None => holding,
            Some(so_far) => so_far.into_iter().filter(|c| holding.contains(c)).collect(),
        });
    }
    let chats = chats.unwrap_or_default();
    let [chat] = chats.as_slice() else {
        return Err(s.malformed(method, "message_ids are not all of one chat"));
    };
    let sent_by_bot = |id: &i64| s.messages[&(*chat, *id)]["from"]["id"] == BOT_ID;
    if !any && !ids.iter().all(sent_by_bot) {
        return Err(s.refusal("business_right_missing"));
    }
    for id in &ids {
        s.messages.remove(&(*chat, *id));
    }
    Ok(s.template(method))
}

/// The optional text `field` of `p`, of at most `most` characters; one that is empty or left out
/// is `None`, one longer is recorded as invalid.
fn account_text(
    s: &mut Store,
    method: &str,
    p: &Map<String, Value>,
    field: &str,
    most: usize,
) -> Result<Option<String>, Answer> {
    let value = p.get(field).and_then(text).unwrap_or_default();
    if value.chars().count() > most {
        return Err(s.malformed(method, &format!("{field} is over {most} characters")));
    }
    Ok((!value.is_empty()).then_some(value))
}

/// Change the first and last name of the account: a first name of 1 to 64 characters, a last name
/// of at most 64 that an empty or missing one clears.
fn set_business_account_name(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let method = "setBusinessAccountName";
    let connection = connection_with(s, p, "can_edit_name")?;
    let Some(first) = account_text(s, method, p, "first_name", MAX_ACCOUNT_NAME)? else {
        return Err(s.malformed(method, "first_name is empty"));
    };
    let last = account_text(s, method, p, "last_name", MAX_ACCOUNT_NAME)?;
    let account = account_mut(s, &connection);
    account.first_name = first;
    account.last_name = last;
    Ok(s.template(method))
}

/// Change the username of the account, at most 32 characters; an empty or missing one clears it.
fn set_business_account_username(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let method = "setBusinessAccountUsername";
    let connection = connection_with(s, p, "can_edit_username")?;
    let username = account_text(s, method, p, "username", MAX_ACCOUNT_USERNAME)?;
    account_mut(s, &connection).username = username;
    Ok(s.template(method))
}

/// Change the bio of the account, at most 140 characters; an empty or missing one clears it.
fn set_business_account_bio(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let method = "setBusinessAccountBio";
    let connection = connection_with(s, p, "can_edit_bio")?;
    let bio = account_text(s, method, p, "bio", MAX_ACCOUNT_BIO)?;
    account_mut(s, &connection).bio = bio;
    Ok(s.template(method))
}

/// Set the main profile photo of the account, or with `is_public` its public one.
fn set_business_account_profile_photo(
    s: &mut Store,
    p: &Map<String, Value>,
    files: &[SeenFile],
) -> Outcome {
    let method = "setBusinessAccountProfilePhoto";
    let connection = connection_with(s, p, "can_edit_profile_photo")?;
    let photo = input_profile_photo(s, method, p, files)?;
    let account = account_mut(s, &connection);
    if flag(p.get("is_public")) {
        account.public_photo = Some(photo);
    } else {
        account.main_photo = Some(photo);
    }
    Ok(s.template(method))
}

/// Take off the main profile photo of the account, or with `is_public` its public one.
fn remove_business_account_profile_photo(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let method = "removeBusinessAccountProfilePhoto";
    let connection = connection_with(s, p, "can_edit_profile_photo")?;
    let account = account_mut(s, &connection);
    if flag(p.get("is_public")) {
        account.public_photo = None;
    } else {
        account.main_photo = None;
    }
    Ok(s.template(method))
}

/// Keep `show_gift_button` and the `AcceptedGiftTypes` on the account; one missing any of its five
/// flags is recorded as invalid.
fn set_business_account_gift_settings(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let method = "setBusinessAccountGiftSettings";
    let connection = connection_with(s, p, "can_change_gift_settings")?;
    let given = structured(&p["accepted_gift_types"]);
    let mut accepted = Map::new();
    for name in GIFT_TYPE_FLAGS {
        match given.get(*name) {
            Some(Value::Bool(on)) => accepted.insert((*name).to_string(), json!(on)),
            _ => {
                return Err(s.malformed(method, &format!("accepted_gift_types has no `{name}`")));
            }
        };
    }
    let account = account_mut(s, &connection);
    account.show_gift_button = flag(p.get("show_gift_button"));
    account.accepted_gift_types = Some(Value::Object(accepted));
    Ok(s.template(method))
}

/// The Stars the account owns, as a `StarAmount`.
fn get_business_account_star_balance(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let method = "getBusinessAccountStarBalance";
    let connection = connection_with(s, p, "can_view_gifts_and_stars")?;
    let mut balance = s.template(method);
    balance["amount"] = json!(s.business[&connection].stars);
    balance["nanostar_amount"] = json!(0);
    Ok(balance)
}

/// Move Stars from the account to the bot's balance, and hold the `StarTransaction` the bot
/// received. A count outside 1 to 10000 is recorded as invalid; more than the account owns is a
/// balance too low.
fn transfer_business_account_stars(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let method = "transferBusinessAccountStars";
    let connection = connection_with(s, p, "can_transfer_stars")?;
    let Some(count) = p
        .get("star_count")
        .and_then(int)
        .filter(|n| (1..=MAX_STAR_TRANSFER).contains(n))
    else {
        return Err(s.malformed(method, "star_count is not 1-10000"));
    };
    let account = &s.business[&connection];
    if account.stars < count {
        return Err(s.refusal("balance_too_low"));
    }
    let user = account.connection["user"].clone();
    account_mut(s, &connection).stars -= count;
    s.stars += count;
    s.minted += 1;
    let id = format!("stxn_fake_{:06}", s.minted);
    let source = json!({"type": "user", "transaction_type": "business_account_transfer",
                        "user": user});
    s.star_transactions
        .push(json!({"id": id, "amount": count, "date": now_secs(), "source": source}));
    Ok(s.template(method))
}

/// The gifts the account owns, paged as a user's are.
fn get_business_account_gifts(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let connection = connection_with(s, p, "can_view_gifts_and_stars")?;
    let held = s.business[&connection].gifts.clone();
    gift_page(s, "getBusinessAccountGifts", p, held)
}

/// Delete a regular gift of the account that is not limited and was not refunded, without Stars
/// for it. A connection without `can_convert_gifts_to_stars` is refused, and a unique gift, a
/// limited one and a refunded one.
fn delete_business_account_gift(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let (connection, at) = business_gift(s, p, "can_convert_gifts_to_stars")?;
    let gift = &s.business[&connection].gifts[at];
    if gift["type"] != "regular" {
        return Err(s.refusal("gift_not_regular"));
    }
    if gift["gift"].get("total_count").is_some() {
        return Err(s.refusal("gift_limited"));
    }
    if gift["was_refunded"] == true {
        return Err(s.refusal("gift_refunded"));
    }
    account_mut(s, &connection).gifts.remove(at);
    Ok(s.template("deleteBusinessAccountGift"))
}

/// The `active_period` of a story `p` asks for, one of the four Telegram takes.
fn story_period(s: &Store, p: &Map<String, Value>) -> Result<i64, Answer> {
    match p
        .get("active_period")
        .and_then(int)
        .filter(|n| STORY_PERIODS.contains(n))
    {
        Some(period) => Ok(period),
        None => Err(s.refusal("active_period_invalid")),
    }
}

/// The content `p` gives a story, an `InputStoryContent` of a photo or a video whose file is an
/// `attach://` part, a file id the fake holds or a URL.
fn story_content(
    s: &mut Store,
    method: &str,
    p: &Map<String, Value>,
    files: &[SeenFile],
) -> Result<StoryContent, Answer> {
    let content = structured(&p["content"]);
    let kind = match content["type"].as_str() {
        Some(kind @ ("photo" | "video")) => kind,
        _ => return Err(s.malformed(method, "content.type is neither photo nor video")),
    };
    let Some(value) = content[kind].as_str() else {
        return Err(s.malformed(method, &format!("content.{kind} is no file")));
    };
    let held = resolve(s, method, kind, value, files)?;
    let bytes = s
        .files
        .get(&held.file_id)
        .map(|f| f.bytes.clone())
        .unwrap_or_default();
    Ok(StoryContent {
        kind: kind.to_string(),
        file_id: held.file_id,
        bytes,
    })
}

/// Set the caption, its parse mode and entities and the areas of `story` to the ones `p` gives;
/// one it does not give is cleared.
fn set_story_caption_and_areas(story: &mut AccountStory, p: &Map<String, Value>) {
    story.caption = p.get("caption").and_then(text);
    story.parse_mode = p.get("parse_mode").and_then(text);
    story.entities = p.get("caption_entities").map(structured);
    story.areas = p.get("areas").map(structured);
}

/// The index of the story of the id `id` among those the account of `connection` holds, or
/// Telegram's refusal of a story it does not hold.
fn story_at(s: &Store, connection: &str, id: Option<&Value>) -> Result<usize, Answer> {
    let id = id.and_then(int);
    s.business[connection]
        .stories
        .iter()
        .position(|story| Some(story.id) == id)
        .ok_or_else(|| s.refusal("story_not_found"))
}

/// Hold `story` on the account of `connection` under a minted id, as a `Story` of the account's
/// private chat, from `method`'s recorded answer; returns that `Story`. The `id` and `story` it
/// comes with are overwritten.
fn add_story(s: &mut Store, connection: &str, method: &str, mut story: AccountStory) -> Value {
    s.minted += 1;
    story.id = s.minted as i64;
    let mut object = s.template(method);
    object["chat"] = s.chats[&s.business[connection].chat()].clone();
    object["id"] = json!(story.id);
    story.story = object.clone();
    account_mut(s, connection).stories.push(story);
    object
}

/// Post a story on the account.
fn post_story(s: &mut Store, p: &Map<String, Value>, files: &[SeenFile]) -> Outcome {
    let method = "postStory";
    let connection = connection_with(s, p, "can_manage_stories")?;
    let active_period = story_period(s, p)?;
    let content = story_content(s, method, p, files)?;
    let mut story = AccountStory {
        id: 0,
        story: Value::Null,
        content,
        caption: None,
        parse_mode: None,
        entities: None,
        areas: None,
        active_period,
        post_to_chat_page: flag(p.get("post_to_chat_page")),
        protect_content: flag(p.get("protect_content")),
    };
    set_story_caption_and_areas(&mut story, p);
    Ok(add_story(s, &connection, method, story))
}

/// Repost a story the bot posted, on the account of the chat `from_chat_id`, onto this account,
/// which both need the right to manage stories for.
fn repost_story(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let method = "repostStory";
    let connection = connection_with(s, p, "can_manage_stories")?;
    let active_period = story_period(s, p)?;
    let (from_chat, from_story) = (
        p.get("from_chat_id").and_then(int),
        p.get("from_story_id").and_then(int),
    );
    let Some(source) = s
        .business
        .iter()
        .find(|(_, account)| {
            Some(account.chat()) == from_chat
                && account
                    .stories
                    .iter()
                    .any(|story| Some(story.id) == from_story)
        })
        .map(|(id, _)| id.clone())
    else {
        return Err(s.refusal("story_not_found"));
    };
    if !s.business[&source].grants("can_manage_stories") {
        return Err(s.refusal("business_right_missing"));
    }
    let at = story_at(s, &source, p.get("from_story_id"))?;
    let mut story = s.business[&source].stories[at].clone();
    story.active_period = active_period;
    story.post_to_chat_page = flag(p.get("post_to_chat_page"));
    story.protect_content = flag(p.get("protect_content"));
    Ok(add_story(s, &connection, method, story))
}

/// Replace the content, the caption and the areas of a story the bot posted.
fn edit_story(s: &mut Store, p: &Map<String, Value>, files: &[SeenFile]) -> Outcome {
    let method = "editStory";
    let connection = connection_with(s, p, "can_manage_stories")?;
    let at = story_at(s, &connection, p.get("story_id"))?;
    let content = story_content(s, method, p, files)?;
    let story = &mut account_mut(s, &connection).stories[at];
    story.content = content;
    set_story_caption_and_areas(story, p);
    Ok(story.story.clone())
}

/// Delete a story the bot posted.
fn delete_story(s: &mut Store, p: &Map<String, Value>) -> Outcome {
    let connection = connection_with(s, p, "can_manage_stories")?;
    let at = story_at(s, &connection, p.get("story_id"))?;
    account_mut(s, &connection).stories.remove(at);
    Ok(s.template("deleteStory"))
}

/// A valid PNG of one black pixel that also holds every byte value: a private ancillary
/// chunk, `afKd`, carries 0 to 255 twice and a multipart-looking `--` line, so the bytes hold
/// NUL, CR LF, `0xFF` and invalid UTF-8. Each chunk carries its real CRC, so a decoder takes
/// it.
pub fn png() -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let crc = crc32(&out[start..]);
        out.extend_from_slice(&crc.to_be_bytes());
    }
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut png, b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0, 0, 0]);
    let mut every: Vec<u8> = (0..=255u8).chain(0..=255u8).collect();
    every.extend_from_slice(b"\r\n--afkd-telegram-boundary--\r\n");
    chunk(&mut png, b"afKd", &every);
    chunk(
        &mut png,
        b"IDAT",
        &[
            0x78, 0x01, 0x01, 0x02, 0x00, 0xfd, 0xff, 0x00, 0x00, 0x00, 0x02, 0x00, 0x01,
        ],
    );
    chunk(&mut png, b"IEND", &[]);
    png
}

/// The CRC-32 a PNG chunk carries (ISO 3309, reflected, `0xEDB88320`).
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}
