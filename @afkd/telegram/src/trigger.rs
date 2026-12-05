//! The `message` kind — `service(telegram)` in a config: a message the bot receives in a
//! chat the service lists, with a text, a file or both, handed over as one unit per run.
//!
//! **One reader.** Telegram keeps a bot's updates until they are confirmed, and confirms
//! every update below the `offset` a `getUpdates` asks with; two readers of one token get a
//! 409. So the trigger is the only thing that reads them, and never long-polls, since afkd
//! asks for a prompt `poll`.
//!
//! **At most once.** Before a message is handed over it is confirmed, with a
//! `getUpdates` at the offset past it, so a daemon restart never starts a second run for
//! it: missing one message on a crash costs less than an agent acting twice in a chat. A
//! confirm that fails hands nothing over, and the message comes back on the next poll.
//!
//! **Skipped messages move the offset on.** A message from a chat `chats` does not list, or
//! one with neither text nor file (a sticker, a service message), is skipped with one line
//! naming its chat, never its text. A batch with nothing to hand over moves the offset past
//! its last update, so the next poll confirms the batch: a skipped message is fetched and
//! said once, and a backlog of them never stands in front of one that matches.
//!
//! **Its files are downloaded.** Once a message is confirmed and before the poll replies,
//! each file it carries is downloaded ([`fetch_files`]) under the plugin's own directory,
//! `<state_dir>/task-files/<key>/`, within the poll's budget, and handed over as a file afkd
//! copies into the run's `task/` byte for byte on every attempt. The brief links each by its
//! relative name. A file that is not downloaded — too large, refused by Telegram, or any
//! file when afkd gave no `state_dir` — is said and left to `fetch_file`; it never stops the
//! message being handed over. The folder goes when the unit is finished or released, or
//! when its message is dropped.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::Value;

use crate::botapi::{ApiError, BotApi, TgMessage};
use crate::common::{Diag, ENV_API_URL, ENV_CHAT_ID, ENV_MESSAGE_ID, ENV_TOKEN};
use crate::file::{fetch_files, task_files_dir, FetchedFile};
use crate::message::{brief, files_of, has_content, key, thread, Handle};
use crate::settings::MessageConfig;
use crate::shape::shape;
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

    /// One beat: read the pending updates, skip what does not start a run, and hand over the
    /// first message that does, once it is confirmed.
    pub(crate) fn poll(&mut self, api: &dyn BotApi, diag: &dyn Diag) -> Polled {
        let updates = match api.get_updates(self.offset, BATCH) {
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
                    "Telegram will not hand this service the bot's messages ({description}): a \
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
            let Some(message) = &update.message else {
                diag.err(&format_args!(
                    "skipped update {}: it carries no message",
                    update.update_id
                ));
                continue;
            };
            let chat = message.chat.id.to_string();
            if !self.cfg.chats.contains(&chat) {
                diag.err(&format_args!(
                    "skipped message {} in chat {chat}, which `chats` does not list",
                    message.message_id
                ));
                continue;
            }
            if !has_content(message) {
                diag.err(&format_args!(
                    "skipped message {} in chat {chat}: it carries neither text nor a file",
                    message.message_id
                ));
                continue;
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
            if let Err(e) = api.get_updates(Some(next), 1) {
                diag.err(&format_args!(
                    "telegram poll: message {} in chat {chat} could not be confirmed, so it \
                     waits for the next poll: {e}",
                    message.message_id
                ));
                return Polled::Idle;
            }
            self.offset = Some(next);
            let unit_key = key(&self.cfg.bot_id, update.update_id);
            let fetched = match &self.state_dir {
                Some(state_dir) => {
                    fetch_files(api, message, &task_files_dir(state_dir, &unit_key), diag)
                }
                None => {
                    if !files_of(message).is_empty() {
                        diag.err(&format_args!(
                            "message {} in chat {chat}: its files are not downloaded, afkd gave \
                             this plugin no state_dir, so the brief keeps their file ids for \
                             fetch_file",
                            message.message_id
                        ));
                    }
                    Vec::new()
                }
            };
            let unit = self.unit(
                update.update_id,
                unit_key.clone(),
                fields,
                message,
                &fetched,
            );
            return match fire_line(&unit) {
                Some(line) => Polled::Fire(line),
                None => {
                    self.remove_task_files(&unit_key, diag);
                    diag.err(&format_args!(
                        "update {} (message {} in chat {chat}) is over afkd's 64 KiB plugin line \
                         and was dropped",
                        update.update_id, message.message_id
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

    /// The unit handing update `update_id`, whose `Update` is `fields`, over: its handle, the
    /// chat's thread, the env a run reaches Telegram and the message with, the brief of
    /// `message`, and each file of `fetched`, copied into `task/` from where it was
    /// downloaded.
    fn unit(
        &self,
        update_id: i64,
        key: String,
        fields: Value,
        message: &TgMessage,
        fetched: &[FetchedFile],
    ) -> WireUnit {
        let chat = message.chat.id.to_string();
        let creds = &self.cfg.credentials;
        let mut files = vec![WireFile::text(crate::TASK_FILE, brief(message, fetched))];
        files.extend(fetched.iter().map(|file| {
            WireFile::from_path(
                format!("{}/{}", crate::TASK_DIR, file.name),
                file.path.to_string_lossy(),
            )
        }));
        WireUnit {
            thread: thread(&chat),
            env: BTreeMap::from([
                (ENV_TOKEN.to_string(), creds.token.clone()),
                (ENV_API_URL.to_string(), creds.base_url.clone()),
                (ENV_CHAT_ID.to_string(), chat),
                (ENV_MESSAGE_ID.to_string(), message.message_id.to_string()),
            ]),
            files,
            handle: Handle {
                id: update_id.to_string(),
                key,
                fields,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::botapi::{Chat, FileKind, TgFileInfo, TgUpdate, Upload};
    use crate::settings::Credentials;
    use serde_json::json;
    use std::cell::RefCell;
    use std::fmt::Display;
    use std::time::Instant;

    /// A Bot API that hands one batch over and records the offsets it was asked at.
    struct Fake {
        batch: RefCell<Vec<TgUpdate>>,
        asked: RefCell<Vec<Option<i64>>>,
    }

    impl BotApi for Fake {
        fn set_deadline(&self, _: Option<Instant>) {}

        fn get_updates(&self, offset: Option<i64>, _: u32) -> Result<Vec<TgUpdate>, ApiError> {
            self.asked.borrow_mut().push(offset);
            Ok(std::mem::take(&mut *self.batch.borrow_mut()))
        }

        fn send_message(&self, _: Chat, _: &str, _: Option<i64>) -> Result<TgMessage, ApiError> {
            unreachable!("a poll sends nothing")
        }

        fn send_file(
            &self,
            _: Chat,
            _: FileKind,
            _: &Upload,
            _: &str,
        ) -> Result<TgMessage, ApiError> {
            unreachable!("a poll sends nothing")
        }

        fn set_reaction(&self, _: Chat, _: i64, _: Option<&str>) -> Result<(), ApiError> {
            unreachable!("a poll reacts to nothing")
        }

        fn edit_text(&self, _: Chat, _: i64, _: &str) -> Result<(), ApiError> {
            unreachable!("a poll edits nothing")
        }

        fn edit_caption(&self, _: Chat, _: i64, _: &str) -> Result<(), ApiError> {
            unreachable!("a poll edits nothing")
        }

        fn delete(&self, _: Chat, _: i64) -> Result<(), ApiError> {
            unreachable!("a poll deletes nothing")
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

    fn trigger(state_dir: PathBuf) -> Trigger {
        Trigger::new(
            MessageConfig {
                credentials: Credentials {
                    token: "7712345678:secret".into(),
                    base_url: "http://127.0.0.1:1".into(),
                },
                bot_id: "7712345678".into(),
                chats: vec!["-1001234567890".into()],
            },
            Some(state_dir),
        )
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

        let api = Fake {
            batch: RefCell::new(vec![update(&"\u{1}".repeat(4096))]),
            asked: RefCell::default(),
        };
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
        let api = Fake {
            batch: RefCell::new(vec![update(&"監".repeat(4096))]),
            asked: RefCell::default(),
        };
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
