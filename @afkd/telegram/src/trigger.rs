//! The `message` kind — `service(telegram)` in a config: an update of any kind the bot
//! receives that the service asks for (`allowed_updates`), from a chat or a sender it lists,
//! handed over as one unit per run.
//!
//! **One reader.** Telegram keeps a bot's updates until they are confirmed, and confirms
//! every update below the `offset` a `getUpdates` asks with; two readers of one token get a
//! 409. So the trigger is the only thing that reads them, and never long-polls, since afkd
//! asks for a prompt `poll`.
//!
//! **At most once.** Before an update is handed over it is confirmed, with a `getUpdates` at
//! the offset past it, so a daemon restart never starts a second run for it: missing one
//! update on a crash costs less than an agent acting twice in a chat. A confirm that fails
//! hands nothing over, and the update comes back on the next poll.
//!
//! **Placed by its kind.** What decides whether `chats` lists an update is the one id
//! [`crate::update`] reads off its kind: the chat where the kind has one, else the sender,
//! and an update with neither (a `poll`) is always taken, as is one of a kind the table
//! lacks, which a later Telegram sends. The service takes the update as it is: a sticker or a
//! service message in a listed chat starts a run, and `allowed_updates` is the operator's
//! filter of what kinds.
//!
//! **Skipped updates move the offset on.** An update whose chat or sender `chats` does not
//! list is skipped with one line naming its kind, its id and that chat or sender, never its
//! content. A batch with nothing to hand over moves the offset past its last update, so the
//! next poll confirms the batch: a skipped update is fetched and said once, and a backlog of
//! them never stands in front of one that matches.
//!
//! **A message's files are downloaded.** Once an update that carries a message is confirmed
//! and before the poll replies, each file the message carries is downloaded ([`fetch_files`])
//! under the plugin's own directory, `<state_dir>/task-files/<key>/`, within the poll's budget,
//! and handed over as a file afkd copies into the run's `task/` byte for byte on every
//! attempt. The brief links each by its relative name. A file that is not downloaded — too
//! large, refused by Telegram, or any file when afkd gave no `state_dir` — is said and left to
//! `get_file`; it never stops the update being handed over. The folder goes when the unit is
//! finished or released, or when its update is dropped. No other kind of update has a file
//! downloaded.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::Value;

use crate::botapi::{ApiError, BotApi, TgUpdate};
use crate::common::{Diag, ENV_API_URL, ENV_CHAT_ID, ENV_MESSAGE_ID, ENV_TOKEN};
use crate::file::{fetch_files, task_files_dir, FetchedFile};
use crate::message::{brief_of, files_of, key, thread, Handle};
use crate::settings::{bot_value, MessageConfig};
use crate::shape::shape;
use crate::update::{message_id, placed, Placed};
use crate::wire::{fire_line, WireFile, WireUnit};

/// The one kind this plugin provides, its main one: `service(telegram)` in a config.
pub(crate) const MESSAGE_KIND: &str = "message";

/// The most updates one poll reads, Telegram's own most.
const BATCH: u32 = 100;

/// What one poll comes to.
#[derive(Debug, PartialEq)]
pub(crate) enum Polled {
    /// Nothing to hand over.
    Idle,
    /// The reply line handing a message over.
    Fire(String),
    /// A fault no later poll can fix: the service ends, saying why.
    Fatal(String),
}

/// The armed kind: its settings, and where the next read starts.
pub(crate) struct Trigger {
    cfg: MessageConfig,
    /// The `offset` the next `getUpdates` asks with, `None` before the first read: then
    /// Telegram starts at the oldest update it holds.
    offset: Option<i64>,
    /// The plugin's own directory, where the files of a message are downloaded; `None` when
    /// afkd gave none, and then no file is.
    state_dir: Option<PathBuf>,
}

impl Trigger {
    pub(crate) fn new(cfg: MessageConfig, state_dir: Option<PathBuf>) -> Self {
        Self {
            cfg,
            offset: None,
            state_dir,
        }
    }

    /// Delete the folder of the files the unit under `key` was handed over with, if there is
    /// one. A folder that is not there is fine; one that cannot be deleted is said and left.
    pub(crate) fn remove_task_files(&self, key: &str, diag: &dyn Diag) {
        let Some(state_dir) = &self.state_dir else {
            return;
        };
        let dir = task_files_dir(state_dir, key);
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => diag.err(&format_args!("cannot delete {}: {e}", dir.display())),
        }
    }

    /// One beat: read the pending updates of the kinds asked for, skip what does not start a
    /// run, and hand over the first update that does, once it is confirmed.
    pub(crate) fn poll(&mut self, api: &dyn BotApi, diag: &dyn Diag) -> Polled {
        let updates = match api.get_updates(self.offset, BATCH, &self.cfg.allowed_updates) {
            Ok(updates) => updates,
            Err(ApiError::Refused { code: 401, .. }) => {
                return Polled::Fatal(
                    "Telegram refused the bot token (401 Unauthorized): check the service's \
                     `token`"
                        .into(),
                )
            }
            Err(ApiError::Refused {
                code: 409,
                description,
                ..
            }) => {
                return Polled::Fatal(format!(
                    "Telegram will not hand this service the bot's updates ({description}): a \
                     bot token has one reader, so run one service(telegram) per token and no \
                     webhook beside it"
                ))
            }
            Err(e) => {
                diag.err(&format_args!("telegram poll: {e}"));
                return Polled::Idle;
            }
        };
        for update in &updates {
            let kind = update.kind.as_deref();
            let name = kind.unwrap_or("none");
            // Where the kind places the update; one the table lacks, from a later Telegram,
            // is placed nowhere and taken.
            let at = kind.map_or_else(Placed::default, |kind| placed(kind, &update.raw));
            if let Some(id) = at.deciding() {
                if !self.cfg.chats.iter().any(|listed| listed == id) {
                    diag.err(&format_args!(
                        "skipped {name} update {}: its {} {id} is not listed in `chats`",
                        update.update_id,
                        at.deciding_is()
                    ));
                    continue;
                }
            }
            // The `Update` a config reads, made before the confirm: an update that does not
            // read is skipped, and said with the path that does not.
            let fields = match shape("Update", &update.raw) {
                Ok(fields) => fields,
                Err(problem) => {
                    diag.err(&format_args!(
                        "skipped update {}: it does not read as the Bot API's Update: {problem}",
                        update.update_id
                    ));
                    continue;
                }
            };
            // Confirm it, and every update before it, before afkd hears of it.
            let next = update.update_id + 1;
            if let Err(e) = api.get_updates(Some(next), 1, &self.cfg.allowed_updates) {
                diag.err(&format_args!(
                    "telegram poll: {name} update {} could not be confirmed, so it waits for \
                     the next poll: {e}",
                    update.update_id
                ));
                return Polled::Idle;
            }
            self.offset = Some(next);
            let unit_key = key(&self.cfg.bot_id, update.update_id);
            // Only an update that carries a message has files.
            let fetched = match (&update.message, &self.state_dir) {
                (Some(message), Some(state_dir)) => {
                    fetch_files(api, message, &task_files_dir(state_dir, &unit_key), diag)
                }
                (Some(message), None) => {
                    if !files_of(message).is_empty() {
                        diag.err(&format_args!(
                            "{name} update {}: its files are not downloaded, afkd gave this \
                             plugin no state_dir, so the brief keeps their file ids for get_file",
                            update.update_id
                        ));
                    }
                    Vec::new()
                }
                (None, _) => Vec::new(),
            };
            let unit = self.unit(update, &at, unit_key.clone(), fields, &fetched);
            return match fire_line(&unit) {
                Some(line) => Polled::Fire(line),
                None => {
                    self.remove_task_files(&unit_key, diag);
                    diag.err(&format_args!(
                        "update {} ({name}) is over afkd's 64 KiB plugin line and was dropped",
                        update.update_id
                    ));
                    Polled::Idle
                }
            };
        }
        if let Some(last) = updates.last() {
            self.offset = Some(last.update_id + 1);
        }
        Polled::Idle
    }

    /// The unit handing `update`, whose `Update` is `fields` and which is placed at `at`, over:
    /// its handle, the thread of its chat or sender (the bot's, for an update with neither),
    /// the env a run reaches Telegram with — and the chat and message the update is about,
    /// where it has them — the `bot` every slot is passed, the brief of the update, and each
    /// file of `fetched`, copied into `task/` from where it was downloaded.
    fn unit(
        &self,
        update: &TgUpdate,
        at: &Placed,
        key: String,
        fields: Value,
        fetched: &[FetchedFile],
    ) -> WireUnit {
        let creds = &self.cfg.credentials;
        let kind = update.kind.as_deref();
        let brief = brief_of(kind, &update.raw, at, update.message.as_ref(), fetched);
        let mut files = vec![WireFile::text(crate::TASK_FILE, brief)];
        files.extend(fetched.iter().map(|file| {
            WireFile::from_path(
                format!("{}/{}", crate::TASK_DIR, file.name),
                file.path.to_string_lossy(),
            )
        }));
        let mut env = BTreeMap::from([
            (ENV_TOKEN.to_string(), creds.token.clone()),
            (ENV_API_URL.to_string(), creds.base_url.clone()),
        ]);
        if let Some(id) = at.deciding() {
            env.insert(ENV_CHAT_ID.to_string(), id.to_string());
        }
        if let Some(id) = kind.and_then(|kind| message_id(kind, &update.raw)) {
            env.insert(ENV_MESSAGE_ID.to_string(), id);
        }
        WireUnit {
            thread: thread(at.deciding().unwrap_or(&self.cfg.bot_id)),
            env,
            args: serde_json::Map::from_iter([("bot".to_string(), bot_value(creds))]),
            files,
            handle: Handle {
                id: update.update_id.to_string(),
                key,
                fields,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::botapi::{Body, TgFileInfo};
    use crate::settings::Credentials;
    use serde_json::json;
    use std::cell::RefCell;
    use std::fmt::Display;
    use std::time::Instant;

    /// A Bot API that hands one batch over and records the offsets it was asked at, and the
    /// kinds it was asked for each time.
    struct Fake {
        batch: RefCell<Vec<TgUpdate>>,
        asked: RefCell<Vec<Option<i64>>>,
        kinds: RefCell<Vec<Vec<String>>>,
    }

    impl Fake {
        fn new(batch: Vec<TgUpdate>) -> Self {
            Self {
                batch: RefCell::new(batch),
                asked: RefCell::default(),
                kinds: RefCell::default(),
            }
        }
    }

    impl BotApi for Fake {
        fn set_deadline(&self, _: Option<Instant>) {}

        fn get_updates(
            &self,
            offset: Option<i64>,
            _: u32,
            allowed: &[String],
        ) -> Result<Vec<TgUpdate>, ApiError> {
            self.asked.borrow_mut().push(offset);
            self.kinds.borrow_mut().push(allowed.to_vec());
            Ok(std::mem::take(&mut *self.batch.borrow_mut()))
        }

        fn call(&self, _: &str, _: &Body) -> Result<Value, ApiError> {
            unreachable!("a poll calls no method but getUpdates")
        }

        fn get_file(&self, _: &str) -> Result<TgFileInfo, ApiError> {
            unreachable!("a text message has no file")
        }

        fn download(&self, _: &str, _: u64) -> Result<Vec<u8>, ApiError> {
            unreachable!("a text message has no file")
        }
    }

    /// A diagnostic sink that keeps its lines.
    #[derive(Default)]
    struct Lines(RefCell<Vec<String>>);

    impl Diag for Lines {
        fn err(&self, err: &dyn Display) {
            self.0.borrow_mut().push(err.to_string());
        }
    }

    /// `n` entities of a text, each a link, as Telegram sends them.
    fn entities(n: usize) -> Value {
        (0..n)
            .map(|i| {
                json!({"type": "text_link", "offset": i, "length": 1,
                       "url": format!("https://example.com/a/{i}")})
            })
            .collect()
    }

    /// An update of a text of `text`, replying to one of `text`, each with 20 entities.
    fn update(text: &str) -> TgUpdate {
        let chat = json!({"id": -1001234567890_i64, "title": "Drift", "type": "supergroup"});
        TgUpdate::from_raw(json!({"update_id": 9001, "message": {
            "message_id": 4711, "chat": chat, "date": 1794218280,
            "from": {"id": 111111111, "is_bot": false, "first_name": "Anna"},
            "text": text, "entities": entities(20),
            "reply_to_message": {
                "message_id": 4710, "chat": chat, "date": 1794218200,
                "from": {"id": 222222222, "is_bot": false, "first_name": "Bo"},
                "text": text, "entities": entities(20)}}}))
        .unwrap()
    }

    /// The service's settings: a chat and a sender listed, and the kinds the tests use asked
    /// for.
    fn config() -> MessageConfig {
        MessageConfig {
            credentials: Credentials {
                token: "7712345678:secret".into(),
                base_url: "http://127.0.0.1:1".into(),
            },
            bot_id: "7712345678".into(),
            chats: vec!["-1001234567890".into(), "111111111".into()],
            allowed_updates: [
                "message",
                "callback_query",
                "poll_answer",
                "inline_query",
                "poll",
            ]
            .map(String::from)
            .to_vec(),
        }
    }

    fn trigger(state_dir: PathBuf) -> Trigger {
        Trigger::new(config(), Some(state_dir))
    }

    /// One poll over the update `raw`, with no `state_dir`: what it came to, what it said, and
    /// the Bot API it asked, which a second poll then confirms the update with.
    fn poll_one(raw: Value) -> (Polled, Vec<String>, Fake) {
        let api = Fake::new(vec![TgUpdate::from_raw(raw).unwrap()]);
        let lines = Lines::default();
        let mut trigger = Trigger::new(config(), None);
        let polled = trigger.poll(&api, &lines);
        assert_eq!(trigger.poll(&api, &lines), Polled::Idle);
        let said = lines.0.borrow().clone();
        (polled, said, api)
    }

    /// The unit a poll handed over.
    fn handed(polled: &Polled, said: &[String]) -> Value {
        let Polled::Fire(line) = polled else {
            panic!("not handed over: {polled:?} {said:?}");
        };
        let reply: Value = serde_json::from_str(line).unwrap();
        reply["unit"].clone()
    }

    const CHAT: i64 = -1001234567890;

    /// A callback query from a button of a message in a listed chat is handed over: the
    /// chat's thread, the chat and the message in the env, the bot in `args`, its fields in
    /// the brief, and the kinds asked for each time.
    #[test]
    fn a_callback_query_from_a_listed_chat_is_handed_over() {
        let (polled, said, api) = poll_one(json!({"update_id": 9101, "callback_query": {
            "id": "4382", "chat_instance": "-5521", "data": "deploy:yes",
            "from": {"id": 555, "is_bot": false, "first_name": "Eve"},
            "message": {"message_id": 4711, "date": 1, "text": "Deploy?",
                        "chat": {"id": CHAT, "title": "Drift", "type": "supergroup"}}}}));
        let unit = handed(&polled, &said);
        assert!(said.is_empty(), "{said:?}");
        assert_eq!(unit["key"], "telegram:7712345678/9101");
        assert_eq!(unit["thread"], "telegram:-1001234567890");
        assert_eq!(unit["fields"]["callback_query"]["data"], "deploy:yes");
        assert_eq!(unit["env"]["TELEGRAM_CHAT_ID"], "-1001234567890");
        assert_eq!(unit["env"]["TELEGRAM_MESSAGE_ID"], "4711");
        assert_eq!(unit["env"]["TELEGRAM_BOT_TOKEN"], "7712345678:secret");
        assert_eq!(unit["env"]["TELEGRAM_API_URL"], "http://127.0.0.1:1");
        assert_eq!(unit["args"]["bot"]["token"], "7712345678:secret");
        assert_eq!(unit["args"]["bot"]["base_url"], "http://127.0.0.1:1");
        let brief = unit["files"][0]["text"].as_str().unwrap();
        assert!(
            brief.starts_with("# Telegram callback_query update 9101\n"),
            "{brief}"
        );
        assert!(brief.contains("\ndata: deploy:yes\n"), "{brief}");
        let asked = config().allowed_updates;
        assert_eq!(
            *api.kinds.borrow(),
            [asked.clone(), asked.clone(), asked],
            "the poll, its confirm and the next poll"
        );
        assert_eq!(*api.asked.borrow(), [None, Some(9102), Some(9102)]);
    }

    /// A poll answer and an inline query have no chat: a listed sender is theirs, and the
    /// sender is the thread and the `TELEGRAM_CHAT_ID`.
    #[test]
    fn a_poll_answer_and_an_inline_query_from_a_listed_sender_are_handed_over() {
        let user = json!({"id": 111111111, "is_bot": false, "first_name": "Anna"});
        for (id, raw) in [
            (
                9201,
                json!({"update_id": 9201, "poll_answer": {
                "poll_id": "5195", "user": user, "option_ids": [1],
                "option_persistent_ids": ["b"]}}),
            ),
            (
                9202,
                json!({"update_id": 9202, "inline_query": {
                "id": "77", "from": user, "query": "deploy", "offset": ""}}),
            ),
        ] {
            let (polled, said, _) = poll_one(raw);
            let unit = handed(&polled, &said);
            assert_eq!(unit["id"], id.to_string());
            assert_eq!(unit["thread"], "telegram:111111111");
            assert_eq!(unit["env"]["TELEGRAM_CHAT_ID"], "111111111");
            assert!(unit["env"].get("TELEGRAM_MESSAGE_ID").is_none(), "{unit}");
            assert!(said.is_empty(), "{said:?}");
        }
    }

    /// An update from a chat or a sender `chats` does not list is skipped, with one line naming
    /// its kind, its update id and that id and never its content, and the next poll confirms it.
    #[test]
    fn an_update_from_an_unlisted_chat_or_sender_is_skipped_and_confirmed() {
        let stranger = json!({"id": 999, "is_bot": false, "first_name": "Mallory"});
        for (id, kind, raw, listed) in [
            (
                9301,
                "callback_query",
                json!({"id": "1", "from": stranger, "data": "secret data",
                "message": {"message_id": 1, "date": 1, "text": "secret text",
                            "chat": {"id": -1009, "type": "supergroup"}}}),
                "chat -1009",
            ),
            (
                9302,
                "poll_answer",
                json!({"poll_id": "1", "user": stranger,
                "option_ids": [0], "option_persistent_ids": ["secret"]}),
                "sender 999",
            ),
            (
                9303,
                "inline_query",
                json!({"id": "1", "from": stranger, "offset": "",
                "query": "secret query"}),
                "sender 999",
            ),
            (
                9304,
                "callback_query",
                json!({"id": "1", "from": stranger,
                "data": "secret data", "chat_instance": "c"}),
                "sender 999",
            ),
        ] {
            let (polled, said, api) = poll_one(json!({"update_id": id, kind: raw}));
            assert_eq!(polled, Polled::Idle, "{kind}");
            assert_eq!(said.len(), 1, "{said:?}");
            assert!(
                said[0].contains(kind)
                    && said[0].contains(&id.to_string())
                    && said[0].contains(&format!("its {listed} is not listed in `chats`")),
                "{said:?}"
            );
            assert!(!said[0].contains("secret"), "never the content: {said:?}");
            assert_eq!(
                *api.asked.borrow(),
                [None, Some(id + 1)],
                "{kind}: the next poll confirms it"
            );
        }
    }

    /// A poll has neither chat nor sender and is always taken, its thread the bot's.
    #[test]
    fn a_poll_is_handed_over_whoever_sent_it() {
        let (polled, said, _) = poll_one(json!({"update_id": 9401, "poll": {
            "id": "5195", "question": "Ship it?", "options": [
                {"persistent_id": "a", "text": "Yes", "voter_count": 3}],
            "total_voter_count": 3, "is_closed": false, "is_anonymous": true,
            "type": "regular", "allows_multiple_answers": false, "allows_revoting": true,
            "members_only": false}}));
        let unit = handed(&polled, &said);
        assert_eq!(unit["thread"], "telegram:7712345678");
        assert!(unit["env"].get("TELEGRAM_CHAT_ID").is_none(), "{unit}");
        assert!(unit["env"].get("TELEGRAM_MESSAGE_ID").is_none(), "{unit}");
        assert_eq!(unit["env"]["TELEGRAM_BOT_TOKEN"], "7712345678:secret");
        assert_eq!(unit["env"]["TELEGRAM_API_URL"], "http://127.0.0.1:1");
        assert_eq!(unit["args"]["bot"]["token"], "7712345678:secret");
        let brief = unit["files"][0]["text"].as_str().unwrap();
        assert!(
            brief.starts_with("# Telegram poll update 9401\n\nid: 5195\n"),
            "{brief}"
        );
    }

    /// A kind a later Telegram sends is taken like a poll, and a sticker in a listed chat, which
    /// has neither text nor file, starts a run: `allowed_updates` is the operator's filter.
    #[test]
    fn an_unknown_kind_and_a_sticker_are_handed_over() {
        let (polled, said, _) = poll_one(json!({"update_id": 9501, "hologram": {"a": 1}}));
        let unit = handed(&polled, &said);
        assert_eq!(unit["thread"], "telegram:7712345678");
        assert_eq!(unit["fields"]["update_id"], 9501);

        let (polled, said, _) = poll_one(json!({"update_id": 9502, "message": {
            "message_id": 4712, "date": 1, "chat": {"id": CHAT, "title": "Drift",
                                                    "type": "supergroup"},
            "from": {"id": 111111111, "is_bot": false, "first_name": "Anna"},
            "sticker": {"file_id": "s", "file_unique_id": "u", "type": "regular", "width": 512,
                        "height": 512, "is_animated": false, "is_video": false}}}));
        let unit = handed(&polled, &said);
        assert!(said.is_empty(), "{said:?}");
        assert_eq!(unit["thread"], "telegram:-1001234567890");
        assert_eq!(unit["env"]["TELEGRAM_MESSAGE_ID"], "4712");
        let brief = unit["files"][0]["text"].as_str().unwrap();
        assert!(brief.contains("(no text)"), "{brief}");
    }

    /// An edited message is a message: its brief names the kind, and it is placed by its chat.
    #[test]
    fn an_edited_message_is_briefed_as_one_naming_its_kind() {
        let (polled, said, _) = poll_one(json!({"update_id": 9601, "edited_message": {
            "message_id": 4711, "date": 1, "text": "fixed",
            "chat": {"id": CHAT, "title": "Drift", "type": "supergroup"}}}));
        let unit = handed(&polled, &said);
        let brief = unit["files"][0]["text"].as_str().unwrap();
        assert!(
            brief.starts_with("# Telegram edited_message 4711 in chat -1001234567890 (Drift)\n"),
            "{brief}"
        );
        assert!(brief.contains("\nfixed\n"), "{brief}");
        assert_eq!(unit["env"]["TELEGRAM_MESSAGE_ID"], "4711");
    }

    /// A unit past afkd's line is dropped, not written: the poll says so in one line, removes
    /// the folder of the unit's files and reads on as an idle beat, its update confirmed.
    #[test]
    fn a_unit_past_the_cap_is_dropped_and_said() {
        let state =
            std::env::temp_dir().join(format!("afkd-telegram-trigger-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&state);
        let files = task_files_dir(&state, &key("7712345678", 9001));
        std::fs::create_dir_all(&files).unwrap();
        std::fs::write(files.join("photo.jpg"), b"bytes").unwrap();

        let api = Fake::new(vec![update(&"\u{1}".repeat(4096))]);
        let lines = Lines::default();
        let polled = trigger(state.clone()).poll(&api, &lines);

        assert_eq!(polled, Polled::Idle);
        let said = lines.0.borrow();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(
            said[0].contains("update 9001") && said[0].contains("dropped"),
            "{said:?}"
        );
        assert!(!files.exists(), "the unit's files are removed");
        assert_eq!(
            *api.asked.borrow(),
            vec![None, Some(9002)],
            "it was confirmed"
        );
        let _ = std::fs::remove_dir_all(&state);
    }

    /// The same update with a text that fits is handed over, and nothing is said.
    #[test]
    fn a_unit_within_the_cap_is_handed_over() {
        let state =
            std::env::temp_dir().join(format!("afkd-telegram-trigger-fit-{}", std::process::id()));
        let api = Fake::new(vec![update(&"監".repeat(4096))]);
        let lines = Lines::default();
        let polled = trigger(state.clone()).poll(&api, &lines);
        let Polled::Fire(line) = polled else {
            panic!("not handed over: {polled:?} {:?}", lines.0.borrow());
        };
        assert!(line.len() <= crate::wire::MAX_REPLY);
        assert!(line.contains("telegram:7712345678/9001"));
        assert!(lines.0.borrow().is_empty(), "{:?}", lines.0.borrow());
        let _ = std::fs::remove_dir_all(&state);
    }
}
